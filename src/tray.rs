use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use egui::ViewportCommand;
use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use parking_lot::RwLock;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::core::PCWSTR;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, PeekMessageW, SetForegroundWindow, ShowWindow,
    TranslateMessage, MSG, PM_REMOVE, SW_HIDE, SW_RESTORE, SW_SHOW,
};

use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::{TelemetrySnapshot, TelemetryStore};
use crate::hardware::HardwareController;
use crate::ui::dashboard::preferred_low_refresh_rate;

pub const MAIN_WINDOW_TITLE: &str = "LOQControl — Lenovo LOQ 15APH8";

#[derive(Debug, Clone)]
pub enum TrayUiNotification {
    RefreshHardware,
    Toast { message: String, is_err: bool },
    VisibilityChanged(bool),
}

pub struct TraySpawnConfig {
    pub ctx: egui::Context,
    pub hw: Arc<HardwareController>,
    pub telemetry: Arc<RwLock<TelemetryStore>>,
    pub current_mode: Arc<RwLock<Option<PowerMode>>>,
    pub supported_rates: Vec<u32>,
    pub window_visible: Arc<AtomicBool>,
    pub stop_flag: Arc<AtomicBool>,
    pub ui_tx: Sender<TrayUiNotification>,
}

/// Formats a rich, multi-line Windows tray hover tooltip guaranteed to stay within
/// the Win32 `NOTIFYICONDATAW.szTip` 127-character limit.
pub fn format_tray_tooltip(mode: Option<PowerMode>, tel: &TelemetrySnapshot) -> String {
    let mode_lbl = mode.map(PowerMode::label).unwrap_or("—");
    let gpu_temp = tel.dgpu.temp_c.unwrap_or(tel.gpu_temp_c);
    let gpu_str = if gpu_temp > 0 {
        format!("{gpu_temp}°C")
    } else {
        "Sleep".to_string()
    };
    let bat = &tel.battery;
    let src = if bat.on_ac { "AC" } else { "DC" };
    let bat_str = match bat.power_watts {
        Some(w) => format!("{}% ({w:+.1}W, {src})", bat.percent),
        None => format!("{}% ({src})", bat.percent),
    };

    let full = format!(
        "LOQControl • {mode_lbl}\nCPU: {}°C ({:.0}%) | GPU: {gpu_str}\nFans: {} / {} RPM\nBat: {bat_str}",
        tel.cpu_temp_c, tel.cpu_usage_pct, tel.fan1_rpm, tel.fan2_rpm
    );
    if full.chars().count() <= 126 {
        full
    } else {
        full.chars().take(126).collect()
    }
}

/// Spawns a dedicated Win32 message-pump thread that owns the `TrayIcon` and context menu.
/// Running on its own message loop ensures tray clicks, Quit, quick toggles, and live hover
/// tooltips continue working instantaneously even while the `eframe` window is hidden.
pub fn spawn_tray_thread(cfg: TraySpawnConfig) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("loq-tray".into())
        .spawn(move || {
            let max_hz = cfg.supported_rates.last().copied().unwrap_or(144);
            let low_hz = preferred_low_refresh_rate(&cfg.supported_rates);

            let menu = Menu::new();
            let item_show = MenuItem::new("Deschide / Ascunde LOQControl", true, None);
            let item_quiet = MenuItem::new("Power Mode: Quiet (Albastru)", true, None);
            let item_balanced = MenuItem::new("Power Mode: Balanced (Alb)", true, None);
            let item_perf = MenuItem::new("Power Mode: Performance (Roșu, AC)", true, None);
            let item_custom = MenuItem::new("Power Mode: Custom (Violet, AC)", true, None);
            let item_full_speed = MenuItem::new("Comută Fan Full Speed (100%, AC)", true, None);
            let item_conservation = MenuItem::new("Comută Battery Conservation", true, None);
            let item_hz_low = MenuItem::new(format!("Refresh Rate: {low_hz} Hz"), true, None);
            let item_hz_max = MenuItem::new(format!("Refresh Rate: {max_hz} Hz"), true, None);
            let item_quit = MenuItem::new("Ieșire LOQControl", true, None);

            let ids = TrayMenuIds {
                show: item_show.id().clone(),
                quiet: item_quiet.id().clone(),
                balanced: item_balanced.id().clone(),
                perf: item_perf.id().clone(),
                custom: item_custom.id().clone(),
                full_speed: item_full_speed.id().clone(),
                conservation: item_conservation.id().clone(),
                hz_low: item_hz_low.id().clone(),
                hz_max: item_hz_max.id().clone(),
                quit: item_quit.id().clone(),
            };

            if menu
                .append_items(&[
                    &item_show,
                    &PredefinedMenuItem::separator(),
                    &item_quiet,
                    &item_balanced,
                    &item_perf,
                    &item_custom,
                    &PredefinedMenuItem::separator(),
                    &item_full_speed,
                    &item_conservation,
                    &PredefinedMenuItem::separator(),
                    &item_hz_low,
                    &item_hz_max,
                    &PredefinedMenuItem::separator(),
                    &item_quit,
                ])
                .is_err()
            {
                tracing::warn!("Failed to build tray context menu");
                return;
            }

            let initial_mode = *cfg.current_mode.read();
            let Ok(icon) = build_mode_icon(initial_mode) else {
                tracing::warn!("Failed to build tray icon RGBA");
                return;
            };

            let tray = match TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("LOQControl — Lenovo LOQ 15APH8")
                .with_icon(icon)
                .build()
            {
                Ok(t) => t,
                Err(err) => {
                    tracing::warn!("Tray init failed: {err}");
                    return;
                }
            };

            let mut last_mode = initial_mode;
            let mut last_tooltip_refresh = Instant::now() - Duration::from_secs(10);
            let mut full_speed_cached = false;
            let mut conservation_cached = false;

            while !cfg.stop_flag.load(Ordering::Relaxed) {
                // Pump Win32 messages for the tray icon & popup menu
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                // Handle tray icon left-click (show/hide window immediately)
                while let Ok(evt) = TrayIconEvent::receiver().try_recv() {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = evt
                    {
                        toggle_main_window(&cfg);
                    }
                }

                // Handle tray menu selections immediately (works even while window is hidden!)
                while let Ok(evt) = MenuEvent::receiver().try_recv() {
                    let id = evt.id;
                    if id == ids.quit {
                        cfg.stop_flag.store(true, Ordering::Relaxed);
                        // Drop tray BEFORE exiting so Windows removes the icon immediately
                        drop(tray);
                        cfg.ctx.send_viewport_cmd(ViewportCommand::Close);
                        cfg.ctx.request_repaint();
                        std::thread::sleep(Duration::from_millis(80));
                        std::process::exit(0);
                    } else if id == ids.show {
                        toggle_main_window(&cfg);
                    } else if id == ids.quiet {
                        apply_tray_power_mode(&cfg, PowerMode::Quiet);
                    } else if id == ids.balanced {
                        apply_tray_power_mode(&cfg, PowerMode::Balanced);
                    } else if id == ids.perf {
                        apply_tray_power_mode(&cfg, PowerMode::Performance);
                    } else if id == ids.custom {
                        apply_tray_power_mode(&cfg, PowerMode::Custom);
                    } else if id == ids.full_speed {
                        let next = !full_speed_cached;
                        match cfg.hw.set_fan_full_speed(next) {
                            Ok(actual) => {
                                full_speed_cached = actual;
                                if actual {
                                    *cfg.current_mode.write() = Some(PowerMode::Custom);
                                }
                                notify_ui(
                                    &cfg,
                                    if actual {
                                        "Full Speed PORNIT"
                                    } else {
                                        "Full Speed oprit"
                                    },
                                    false,
                                );
                            }
                            Err(e) => notify_ui(&cfg, &format!("Full Speed: {e}"), true),
                        }
                    } else if id == ids.conservation {
                        let next_on = !conservation_cached;
                        let target = if next_on {
                            BatteryChargeMode::Conservation
                        } else {
                            BatteryChargeMode::Normal
                        };
                        match cfg.hw.set_battery_charge_mode(target) {
                            Ok(()) => {
                                conservation_cached = next_on;
                                notify_ui(&cfg, &format!("Baterie -> {}", target.label()), false);
                            }
                            Err(e) => notify_ui(&cfg, &format!("Baterie: {e}"), true),
                        }
                    } else if id == ids.hz_low {
                        match cfg.hw.set_refresh_rate(low_hz) {
                            Ok(()) => notify_ui(&cfg, &format!("Refresh Rate -> {low_hz} Hz"), false),
                            Err(e) => notify_ui(&cfg, &format!("Refresh Rate: {e}"), true),
                        }
                    } else if id == ids.hz_max {
                        match cfg.hw.set_refresh_rate(max_hz) {
                            Ok(()) => notify_ui(&cfg, &format!("Refresh Rate -> {max_hz} Hz"), false),
                            Err(e) => notify_ui(&cfg, &format!("Refresh Rate: {e}"), true),
                        }
                    }
                }

                // Refresh live hover tooltip & mode-colored icon every 1.5s (even when hidden!)
                if last_tooltip_refresh.elapsed() >= Duration::from_millis(1500) {
                    last_tooltip_refresh = Instant::now();
                    let mode = *cfg.current_mode.read();
                    let tel = cfg.telemetry.read().latest.clone();
                    let tooltip = format_tray_tooltip(mode, &tel);
                    let _ = tray.set_tooltip(Some(&tooltip));

                    if mode != last_mode {
                        if let Ok(new_icon) = build_mode_icon(mode) {
                            let _ = tray.set_icon(Some(new_icon));
                            last_mode = mode;
                        }
                    }
                }

                std::thread::sleep(Duration::from_millis(35));
            }
        })
        .expect("spawn tray thread")
}

struct TrayMenuIds {
    show: MenuId,
    quiet: MenuId,
    balanced: MenuId,
    perf: MenuId,
    custom: MenuId,
    full_speed: MenuId,
    conservation: MenuId,
    hz_low: MenuId,
    hz_max: MenuId,
    quit: MenuId,
}

fn toggle_main_window(cfg: &TraySpawnConfig) {
    let currently_visible = cfg.window_visible.load(Ordering::Relaxed);
    let next = !currently_visible;
    cfg.window_visible.store(next, Ordering::Relaxed);

    // Direct Win32 ShowWindow guarantees immediate wake even when eframe isn't repainting!
    let title_w: Vec<u16> = MAIN_WINDOW_TITLE
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title_w.as_ptr())) {
            if next {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            } else {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    cfg.ctx.send_viewport_cmd(ViewportCommand::Visible(next));
    if next {
        cfg.ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        cfg.ctx.send_viewport_cmd(ViewportCommand::Focus);
    }
    let _ = cfg.ui_tx.send(TrayUiNotification::VisibilityChanged(next));
    cfg.ctx.request_repaint();
}

fn apply_tray_power_mode(cfg: &TraySpawnConfig, mode: PowerMode) {
    match cfg.hw.set_power_mode(mode) {
        Ok(actual) => {
            *cfg.current_mode.write() = Some(actual);
            notify_ui(cfg, &format!("Power Mode -> {}", actual.label()), false);
        }
        Err(e) => notify_ui(cfg, &format!("Power Mode: {e}"), true),
    }
}

fn notify_ui(cfg: &TraySpawnConfig, msg: &str, is_err: bool) {
    let _ = cfg.ui_tx.send(TrayUiNotification::RefreshHardware);
    let _ = cfg.ui_tx.send(TrayUiNotification::Toast {
        message: msg.to_string(),
        is_err,
    });
    cfg.ctx.request_repaint();
}

/// Generates a crisp 32x32 RGBA ring icon matching the Lenovo LOQ power button LED color.
pub fn generate_icon_rgba(mode: Option<PowerMode>) -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let (r, g, b) = match mode {
        Some(PowerMode::Quiet) => (56u8, 189u8, 248u8),       // Sky blue
        Some(PowerMode::Balanced) => (226u8, 232u8, 240u8),   // Crisp white
        Some(PowerMode::Performance) => (244u8, 63u8, 94u8),  // Rose red
        Some(PowerMode::Custom) => (168u8, 85u8, 247u8),      // Vivid violet
        None => (148u8, 163u8, 184u8),
    };

    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) * 0.5;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;

            if dist <= 14.5 {
                // Dark background disc
                rgba[idx] = 15;
                rgba[idx + 1] = 23;
                rgba[idx + 2] = 42;
                rgba[idx + 3] = 255;

                // Glowing Lenovo power ring
                if (7.5..=12.0).contains(&dist) {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
                // Center dot
                if dist <= 3.2 {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    (rgba, size, size)
}

fn build_mode_icon(mode: Option<PowerMode>) -> Result<Icon, Box<dyn std::error::Error>> {
    let (rgba, w, h) = generate_icon_rgba(mode);
    Ok(Icon::from_rgba(rgba, w, h)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::telemetry::{BatteryTelemetry, GpuTelemetry};

    #[test]
    fn tray_tooltip_contains_metrics_and_fits_win32_limit() {
        let snap = TelemetrySnapshot {
            cpu_temp_c: 48,
            gpu_temp_c: 42,
            fan1_rpm: 2200,
            fan2_rpm: 2100,
            cpu_usage_pct: 14.3,
            battery: BatteryTelemetry {
                on_ac: false,
                percent: 64,
                power_watts: Some(-11.4),
                ..Default::default()
            },
            dgpu: GpuTelemetry::default(),
            ..Default::default()
        };
        let tip = format_tray_tooltip(Some(PowerMode::Quiet), &snap);
        assert!(tip.chars().count() <= 126, "tooltip too long: {}", tip.len());
        assert!(tip.contains("Quiet"));
        assert!(tip.contains("48°C"));
        assert!(tip.contains("42°C"));
        assert!(tip.contains("2200"));
        assert!(tip.contains("64%"));
        assert!(tip.contains("-11.4W"));
    }
}
