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
use crate::hardware::{trigger_windows_shutdown, HardwareController};
use crate::ui::dashboard::preferred_low_refresh_rate;

pub const MAIN_WINDOW_TITLE: &str = "LOQControl — Lenovo LOQ 15APH8";
pub const COOL_SHUTDOWN_DURATION: Duration = Duration::from_secs(180);

/// Legacy Win32 `NOTIFYICONDATAW.szTip` safe length (63 UTF-16 code units before NUL)
/// enforced by `tray-icon` on Windows so tooltips are never truncated mid-line.
const TRAY_TOOLTIP_MAX_CHARS: usize = 63;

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
    pub cool_shutdown_deadline: Arc<RwLock<Option<Instant>>>,
    pub supported_rates: Vec<u32>,
    pub window_visible: Arc<AtomicBool>,
    pub stop_flag: Arc<AtomicBool>,
    pub ui_tx: Sender<TrayUiNotification>,
    pub ai_wake: Sender<()>,
}

/// Starts Cool Shutdown: enables Fan Full Speed (best-effort) and sets a 3-minute shutdown timer.
pub fn start_cool_shutdown(
    hw: &HardwareController,
    current_mode: &RwLock<Option<PowerMode>>,
    deadline_lock: &RwLock<Option<Instant>>,
) -> (String, bool) {
    let fan_res = hw.set_fan_full_speed(true);
    if matches!(fan_res, Ok(true)) {
        *current_mode.write() = Some(PowerMode::Custom);
    }
    *deadline_lock.write() = Some(Instant::now() + COOL_SHUTDOWN_DURATION);

    match fan_res {
        Ok(true) => (
            "Cool Shutdown pornit: Full Speed activ, oprire Windows în 3:00.".into(),
            false,
        ),
        Ok(false) => (
            "Cool Shutdown pornit (3:00), dar BIOS nu a confirmat Full Speed.".into(),
            true,
        ),
        Err(e) => (
            format!("Cool Shutdown pornit (3:00); Full Speed indisponibil: {e}"),
            true,
        ),
    }
}

/// Cancels an active Cool Shutdown countdown and turns Fan Full Speed back off.
pub fn cancel_cool_shutdown(
    hw: &HardwareController,
    deadline_lock: &RwLock<Option<Instant>>,
) -> String {
    *deadline_lock.write() = None;
    let _ = hw.set_fan_full_speed(false);
    "Cool Shutdown anulat — ventilatoarele au revenit la normal.".into()
}

/// Formats a compact, multi-line Windows tray hover tooltip guaranteed to stay within
/// the 63-character limit used by `tray-icon` on Windows so every metric stays intact.
pub fn format_tray_tooltip(
    mode: Option<PowerMode>,
    tel: &TelemetrySnapshot,
    cool_remaining: Option<Duration>,
) -> String {
    if let Some(rem) = cool_remaining {
        let secs = rem.as_secs();
        let mm = secs / 60;
        let ss = secs % 60;
        let gpu_temp = tel.dgpu.temp_c.unwrap_or(tel.gpu_temp_c);
        let gpu_str = if gpu_temp > 0 {
            format!("{gpu_temp}°")
        } else {
            "Off".to_string()
        };
        let tip = format!(
            "COOL SHUTDOWN {mm:02}:{ss:02}\nCPU {}° | GPU {gpu_str}\nFan {}/{}",
            tel.cpu_temp_c, tel.fan1_rpm, tel.fan2_rpm
        );
        return clamp_tooltip(&tip);
    }

    let mode_lbl = match mode {
        Some(PowerMode::Quiet) => "Quiet",
        Some(PowerMode::Balanced) => "Balanced",
        Some(PowerMode::Performance) => "Perf",
        Some(PowerMode::Custom) => "Custom",
        None => "LOQ",
    };

    let gpu_temp = tel.dgpu.temp_c.unwrap_or(tel.gpu_temp_c);
    let gpu_str = if gpu_temp > 0 {
        format!("{gpu_temp}°")
    } else {
        "Sleep".to_string()
    };

    let bat = &tel.battery;
    let bat_str = match bat.power_watts {
        Some(w) => format!("{}% {:+.0}W", bat.percent, w),
        None => format!("{}% {}", bat.percent, if bat.on_ac { "AC" } else { "DC" }),
    };

    let full = format!(
        "{mode_lbl} · {bat_str}\nCPU {}° {:.0}% | GPU {gpu_str}\nFan {}/{}",
        tel.cpu_temp_c, tel.cpu_usage_pct, tel.fan1_rpm, tel.fan2_rpm
    );
    clamp_tooltip(&full)
}

fn clamp_tooltip(s: &str) -> String {
    if s.chars().count() <= TRAY_TOOLTIP_MAX_CHARS {
        s.to_string()
    } else {
        s.chars().take(TRAY_TOOLTIP_MAX_CHARS).collect()
    }
}

/// Spawns a dedicated Win32 message-pump thread that owns the `TrayIcon` and context menu.
/// Running on its own message loop ensures tray clicks, Quit, Cool Shutdown countdown,
/// quick toggles, and live hover tooltips continue working even while the GUI is hidden.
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
            let item_full_speed = MenuItem::new("Comută Fan Full Speed (AC)", true, None);
            let item_conservation = MenuItem::new("Comută Battery Conservation", true, None);
            let item_hz_low = MenuItem::new(format!("Refresh Rate: {low_hz} Hz"), true, None);
            let item_hz_max = MenuItem::new(format!("Refresh Rate: {max_hz} Hz"), true, None);
            let item_cool_shutdown =
                MenuItem::new("Cool Shutdown (Full Speed + Oprire 3 min)", true, None);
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
                cool_shutdown: item_cool_shutdown.id().clone(),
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
                    &item_cool_shutdown,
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
                .with_menu_on_left_click(false)
                .with_tooltip("LOQControl")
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
            let mut cool_label_active = false;

            while !cfg.stop_flag.load(Ordering::Relaxed) {
                // Pump Win32 messages for the tray icon & popup menu
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                // Monitor Cool Shutdown countdown even while the main window is hidden
                let cool_remaining = {
                    let deadline = *cfg.cool_shutdown_deadline.read();
                    match deadline {
                        Some(dl) => {
                            let now = Instant::now();
                            if now >= dl {
                                *cfg.cool_shutdown_deadline.write() = None;
                                trigger_windows_shutdown();
                                None
                            } else {
                                Some(dl.saturating_duration_since(now))
                            }
                        }
                        None => None,
                    }
                };

                let is_cool_active = cool_remaining.is_some();
                if is_cool_active != cool_label_active {
                    cool_label_active = is_cool_active;
                    item_cool_shutdown.set_text(if is_cool_active {
                        "Anulează Cool Shutdown"
                    } else {
                        "Cool Shutdown (Full Speed + Oprire 3 min)"
                    });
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
                            Ok(()) => {
                                notify_ui(&cfg, &format!("Refresh Rate -> {low_hz} Hz"), false)
                            }
                            Err(e) => notify_ui(&cfg, &format!("Refresh Rate: {e}"), true),
                        }
                    } else if id == ids.hz_max {
                        match cfg.hw.set_refresh_rate(max_hz) {
                            Ok(()) => {
                                notify_ui(&cfg, &format!("Refresh Rate -> {max_hz} Hz"), false)
                            }
                            Err(e) => notify_ui(&cfg, &format!("Refresh Rate: {e}"), true),
                        }
                    } else if id == ids.cool_shutdown {
                        if cfg.cool_shutdown_deadline.read().is_some() {
                            let msg = cancel_cool_shutdown(&cfg.hw, &cfg.cool_shutdown_deadline);
                            full_speed_cached = false;
                            notify_ui(&cfg, &msg, false);
                        } else {
                            let (msg, is_err) = start_cool_shutdown(
                                &cfg.hw,
                                &cfg.current_mode,
                                &cfg.cool_shutdown_deadline,
                            );
                            full_speed_cached = !is_err;
                            notify_ui(&cfg, &msg, is_err);
                        }
                    }
                }

                // Refresh live hover tooltip & mode-colored icon every 1s (faster during Cool Shutdown)
                let refresh_period = if is_cool_active {
                    Duration::from_millis(900)
                } else {
                    Duration::from_millis(1500)
                };
                if last_tooltip_refresh.elapsed() >= refresh_period {
                    last_tooltip_refresh = Instant::now();
                    let mode = *cfg.current_mode.read();
                    let tel = cfg.telemetry.read().latest.clone();
                    let tooltip = format_tray_tooltip(mode, &tel, cool_remaining);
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
    cool_shutdown: MenuId,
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
            let _ = cfg.ai_wake.try_send(());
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
                rgba[idx] = 15;
                rgba[idx + 1] = 23;
                rgba[idx + 2] = 42;
                rgba[idx + 3] = 255;

                if (7.5..=12.0).contains(&dist) {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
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
            cpu_temp_c: 98,
            gpu_temp_c: 87,
            fan1_rpm: 5200,
            fan2_rpm: 5200,
            cpu_usage_pct: 100.0,
            battery: BatteryTelemetry {
                on_ac: true,
                percent: 100,
                power_watts: Some(112.4),
                ..Default::default()
            },
            dgpu: GpuTelemetry::default(),
            ..Default::default()
        };
        for mode in [
            Some(PowerMode::Quiet),
            Some(PowerMode::Balanced),
            Some(PowerMode::Performance),
            Some(PowerMode::Custom),
        ] {
            let tip = format_tray_tooltip(mode, &snap, None);
            assert!(
                tip.chars().count() <= TRAY_TOOLTIP_MAX_CHARS,
                "tooltip exceeds 63 chars ({}): {tip:?}",
                tip.chars().count()
            );
            assert!(tip.contains("98°"));
            assert!(tip.contains("87°"));
            assert!(tip.contains("5200/5200"));
            assert!(tip.contains("100%"));
        }

        let cool_tip = format_tray_tooltip(
            Some(PowerMode::Custom),
            &snap,
            Some(Duration::from_secs(165)),
        );
        assert!(cool_tip.chars().count() <= TRAY_TOOLTIP_MAX_CHARS);
        assert!(cool_tip.contains("02:45"));
    }
}
