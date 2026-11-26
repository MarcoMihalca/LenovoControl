use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use egui::ViewportCommand;
use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use parking_lot::RwLock;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_TIP, NIM_MODIFY, NOTIFYICONDATAW};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, DispatchMessageW, EnumThreadWindows, FindWindowW, GetClassNameW,
    GetWindowLongPtrW, IsIconic, IsWindowVisible, PeekMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindowAsync, TranslateMessage, GWL_EXSTYLE, MSG,
    PM_REMOVE, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::{TelemetrySnapshot, TelemetryStore};
use crate::hardware::{trigger_windows_shutdown, HardwareController};
use crate::ui::dashboard::preferred_low_refresh_rate;

pub const MAIN_WINDOW_TITLE: &str = "LOQControl — Lenovo LOQ 15APH8";
pub const COOL_SHUTDOWN_PRESET_MINS: [u64; 6] = [1, 2, 3, 5, 10, 15];

#[derive(Debug, Clone, Copy)]
pub struct CoolShutdownState {
    pub deadline: Instant,
    pub total: Duration,
}

/// Windows `NOTIFYICONDATAW.szTip` full capacity (127 UTF-16 code units + trailing NUL).
/// Note: `tray-icon 0.19` leaves `NOTIFYICONDATAW.cbSize == 0`, causing Windows to truncate at 63
/// chars; we update `szTip` directly with full `cbSize` so all 127 characters display cleanly.
const TRAY_TOOLTIP_MAX_CHARS: usize = 127;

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
    pub cool_shutdown_state: Arc<RwLock<Option<CoolShutdownState>>>,
    pub cool_shutdown_default_mins: Arc<AtomicU64>,
    pub supported_rates: Vec<u32>,
    pub window_visible: Arc<AtomicBool>,
    pub stop_flag: Arc<AtomicBool>,
    pub ui_tx: Sender<TrayUiNotification>,
    pub ai_wake: Sender<()>,
}

/// Starts (or reschedules) Cool Shutdown: enables Fan Full Speed (best-effort) and sets a
/// Windows shutdown timer for `minutes` (clamped to `1..=60`).
pub fn start_cool_shutdown(
    hw: &HardwareController,
    current_mode: &RwLock<Option<PowerMode>>,
    state_lock: &RwLock<Option<CoolShutdownState>>,
    minutes: u64,
) -> (String, bool) {
    let mins = minutes.clamp(1, 60);
    let total = Duration::from_secs(mins * 60);
    let fan_res = hw.set_fan_full_speed(true);
    if matches!(fan_res, Ok(true)) {
        *current_mode.write() = Some(PowerMode::Custom);
    }
    *state_lock.write() = Some(CoolShutdownState {
        deadline: Instant::now() + total,
        total,
    });

    match fan_res {
        Ok(true) => (
            format!("Cool Shutdown pornit: Full Speed activ, oprire Windows în {mins:02}:00."),
            false,
        ),
        Ok(false) => (
            format!("Cool Shutdown pornit ({mins:02}:00), dar BIOS nu a confirmat Full Speed."),
            true,
        ),
        Err(e) => (
            format!("Cool Shutdown pornit ({mins:02}:00); Full Speed indisponibil: {e}"),
            true,
        ),
    }
}

/// Cancels an active Cool Shutdown countdown and turns Fan Full Speed back off.
pub fn cancel_cool_shutdown(
    hw: &HardwareController,
    state_lock: &RwLock<Option<CoolShutdownState>>,
) -> String {
    *state_lock.write() = None;
    let _ = hw.set_fan_full_speed(false);
    "Cool Shutdown anulat — ventilatoarele au revenit la normal.".into()
}

fn format_battery_badge(bat: &crate::hardware::telemetry::BatteryTelemetry) -> String {
    if bat.on_ac {
        match bat.power_watts {
            Some(w) if w >= 0.5 => format!("Bat {}% (+{:.0}W)", bat.percent, w),
            Some(w) if w <= -0.5 => format!("Bat {}% ({:.0}W)", bat.percent, w),
            _ => format!("Bat {}% (AC)", bat.percent),
        }
    } else {
        match bat.power_watts {
            Some(w) if w.abs() >= 0.5 => format!("Bat {}% ({:+.0}W)", bat.percent, w),
            _ => format!("Bat {}% (DC)", bat.percent),
        }
    }
}

/// Formats a rich, clearly labeled 4-line Windows tray hover tooltip guaranteed to stay within
/// the 127-character Win32 `NOTIFYICONDATAW.szTip` capacity.
pub fn format_tray_tooltip(
    mode: Option<PowerMode>,
    tel: &TelemetrySnapshot,
    cool_remaining: Option<Duration>,
) -> String {
    let bat_str = format_battery_badge(&tel.battery);

    let gpu_temp = tel.dgpu.temp_c.unwrap_or(tel.gpu_temp_c);
    let gpu_str = if gpu_temp > 0 {
        format!("{gpu_temp}°C")
    } else {
        "Sleep".to_string()
    };

    let ram_str = if tel.ram_total_gb > 0.0 {
        let pct = ((tel.ram_used_gb / tel.ram_total_gb) * 100.0).clamp(0.0, 100.0);
        format!("RAM {:.1}/{:.1} GB ({:.0}%)", tel.ram_used_gb, tel.ram_total_gb, pct)
    } else {
        "RAM —".to_string()
    };

    let disk_str = match tel.disk.temp_c {
        Some(t) => format!("SSD {t}°C"),
        None => format!("Disk {:.0}%", tel.disk.utilization_pct),
    };

    let header = if let Some(rem) = cool_remaining {
        let secs = rem.as_secs();
        format!("COOL SHUTDOWN {:02}:{:02} | {bat_str}", secs / 60, secs % 60)
    } else {
        let mode_lbl = match mode {
            Some(PowerMode::Quiet) => "Quiet",
            Some(PowerMode::Balanced) => "Balanced",
            Some(PowerMode::Performance) => "Performance",
            Some(PowerMode::Custom) => "Custom",
            None => "Auto",
        };
        format!("LOQ · {mode_lbl} | {bat_str}")
    };

    let full = format!(
        "{header}\nCPU {}°C ({:.0}%) | GPU {gpu_str}\n{ram_str} | {disk_str}\nFan {} / {} RPM",
        tel.cpu_temp_c, tel.cpu_usage_pct, tel.fan1_rpm, tel.fan2_rpm
    );
    clamp_tooltip(&full)
}

fn clamp_tooltip(s: &str) -> String {
    if s.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS {
        s.to_string()
    } else {
        let mut out = String::new();
        let mut units = 0usize;
        for ch in s.chars() {
            let n = ch.len_utf16();
            if units + n > TRAY_TOOLTIP_MAX_CHARS {
                break;
            }
            out.push(ch);
            units += n;
        }
        out
    }
}

/// Finds the hidden `"tray_icon_app"` HWND created by `tray-icon` on the current `loq-tray` thread.
fn find_current_thread_tray_hwnd() -> Option<HWND> {
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class_buf);
        if len > 0 {
            let name = String::from_utf16_lossy(&class_buf[..len as usize]);
            if name == "tray_icon_app" {
                let out = &mut *(lparam.0 as *mut Option<HWND>);
                *out = Some(hwnd);
                return BOOL(0);
            }
        }
        BOOL(1)
    }

    let mut found: Option<HWND> = None;
    unsafe {
        let tid = GetCurrentThreadId();
        let _ = EnumThreadWindows(
            tid,
            Some(enum_proc),
            LPARAM(&mut found as *mut Option<HWND> as isize),
        );
    }
    found
}

/// Sets the full 127-character tooltip using a proper `NOTIFYICONDATAW.cbSize`, working around
/// `tray-icon 0.19`'s zeroed `cbSize` (which causes Windows to truncate tooltips at 63 chars).
fn apply_tray_tooltip(tray: &tray_icon::TrayIcon, tray_hwnd: Option<HWND>, tooltip: &str) {
    if let Some(hwnd) = tray_hwnd {
        let mut sz_tip = [0u16; 128];
        for (dst, unit) in sz_tip
            .iter_mut()
            .take(TRAY_TOOLTIP_MAX_CHARS)
            .zip(tooltip.encode_utf16())
        {
            *dst = unit;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_TIP,
            szTip: sz_tip,
            ..Default::default()
        };
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() } {
            return;
        }
    }
    let _ = tray.set_tooltip(Some(tooltip));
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
            let item_show = MenuItem::new("Deschide LOQControl", true, None);
            let item_quiet = MenuItem::new("Power Mode: Quiet (Albastru)", true, None);
            let item_balanced = MenuItem::new("Power Mode: Balanced (Alb)", true, None);
            let item_perf = MenuItem::new("Power Mode: Performance (Roșu, AC)", true, None);
            let item_custom = MenuItem::new("Power Mode: Custom (Violet, AC)", true, None);
            let item_full_speed = MenuItem::new("Comută Fan Full Speed (AC)", true, None);
            let item_conservation = MenuItem::new("Comută Battery Conservation", true, None);
            let item_hz_low = MenuItem::new(format!("Refresh Rate: {low_hz} Hz"), true, None);
            let item_hz_max = MenuItem::new(format!("Refresh Rate: {max_hz} Hz"), true, None);
            let init_cool_mins = cfg.cool_shutdown_default_mins.load(Ordering::Relaxed).clamp(1, 60);
            let item_cool_shutdown = MenuItem::new(
                format!("Cool Shutdown (Full Speed + Oprire {init_cool_mins} min)"),
                true,
                None,
            );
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

            let tray_hwnd = find_current_thread_tray_hwnd();
            let mut last_mode = initial_mode;
            let mut last_tooltip_refresh = Instant::now() - Duration::from_secs(10);
            let mut last_toggle_click = Instant::now() - Duration::from_secs(5);
            let mut full_speed_cached = false;
            let mut conservation_cached = false;
            let mut cool_label_active = false;
            let mut last_cool_mins = init_cool_mins;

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
                    let state = *cfg.cool_shutdown_state.read();
                    match state {
                        Some(st) => {
                            let now = Instant::now();
                            if now >= st.deadline {
                                *cfg.cool_shutdown_state.write() = None;
                                trigger_windows_shutdown();
                                None
                            } else {
                                Some(st.deadline.saturating_duration_since(now))
                            }
                        }
                        None => None,
                    }
                };

                let is_cool_active = cool_remaining.is_some();
                let current_cool_mins =
                    cfg.cool_shutdown_default_mins.load(Ordering::Relaxed).clamp(1, 60);
                if is_cool_active != cool_label_active || current_cool_mins != last_cool_mins {
                    cool_label_active = is_cool_active;
                    last_cool_mins = current_cool_mins;
                    item_cool_shutdown.set_text(if is_cool_active {
                        "Anulează Cool Shutdown".to_string()
                    } else {
                        format!("Cool Shutdown (Full Speed + Oprire {current_cool_mins} min)")
                    });
                }

                // Handle tray icon left-click (debounced so rapid double-clicks never flicker open->hide)
                let mut left_clicked = false;
                while let Ok(evt) = TrayIconEvent::receiver().try_recv() {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = evt
                    {
                        left_clicked = true;
                    }
                }
                if left_clicked && last_toggle_click.elapsed() >= Duration::from_millis(250) {
                    last_toggle_click = Instant::now();
                    toggle_main_window(&cfg);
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
                        last_toggle_click = Instant::now();
                        show_main_window(&cfg);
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
                        if cfg.cool_shutdown_state.read().is_some() {
                            let msg = cancel_cool_shutdown(&cfg.hw, &cfg.cool_shutdown_state);
                            full_speed_cached = false;
                            notify_ui(&cfg, &msg, false);
                        } else {
                            let mins = cfg
                                .cool_shutdown_default_mins
                                .load(Ordering::Relaxed)
                                .clamp(1, 60);
                            let (msg, is_err) = start_cool_shutdown(
                                &cfg.hw,
                                &cfg.current_mode,
                                &cfg.cool_shutdown_state,
                                mins,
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
                    apply_tray_tooltip(&tray, tray_hwnd, &tooltip);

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

pub fn find_main_window_hwnd() -> Option<HWND> {
    let title_w: Vec<u16> = MAIN_WINDOW_TITLE
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title_w.as_ptr())).ok() }
}

/// Returns `true` when the real Win32 window is currently visible and not minimized to the taskbar.
pub fn is_window_shown_on_os(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

/// Temporarily marks the window as `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` during `--minimized`
/// startup so `eframe 0.31`'s unconditional Frame-1 `post_rendering()` `window.set_visible(true)`
/// never steals focus or blinks in the taskbar before `ViewportCommand::Visible(false)` hides it
/// in the exact same frame (avoiding `WS_EX_LAYERED` which can interfere with OpenGL/WGL).
pub fn cloak_window_for_hidden_startup(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let cloak_bits = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | cloak_bits);
    }
}

/// Restores normal window style and taskbar button before showing a window that was
/// cloaked during `--minimized` startup.
pub fn uncloak_window_for_show(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let cloak_bits = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        if (ex & cloak_bits) != 0 {
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !cloak_bits);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_FRAMECHANGED
                    | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

/// Explicitly shows, restores, and focuses the LOQControl window.
/// Uses `ShowWindowAsync` (never cross-thread blocking `ShowWindow` and never queues stale
/// `ViewportCommand::Visible` into egui while hidden, which previously caused white flicker + re-hide).
fn show_main_window(cfg: &TraySpawnConfig) {
    cfg.window_visible.store(true, Ordering::SeqCst);
    let _ = cfg.ui_tx.send(TrayUiNotification::VisibilityChanged(true));

    if let Some(hwnd) = find_main_window_hwnd() {
        uncloak_window_for_show(hwnd);
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            }
            // Give the owning GUI thread's message loop a brief beat to process SW_SHOW
            // before activating foreground focus, avoiding cross-thread ShowWindow deadlocks.
            std::thread::sleep(Duration::from_millis(15));
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
    }
    cfg.ctx.request_repaint();
}

fn hide_main_window(cfg: &TraySpawnConfig) {
    cfg.window_visible.store(false, Ordering::SeqCst);
    let _ = cfg.ui_tx.send(TrayUiNotification::VisibilityChanged(false));

    if let Some(hwnd) = find_main_window_hwnd() {
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
    }
}

fn toggle_main_window(cfg: &TraySpawnConfig) {
    // Query authoritative OS window state instead of relying solely on a cached boolean
    let shown = find_main_window_hwnd()
        .map(is_window_shown_on_os)
        .unwrap_or_else(|| cfg.window_visible.load(Ordering::SeqCst));

    if shown {
        hide_main_window(cfg);
    } else {
        show_main_window(cfg);
    }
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
    use crate::hardware::telemetry::{BatteryTelemetry, DiskTelemetry, GpuTelemetry};

    #[test]
    fn tray_tooltip_contains_metrics_and_fits_win32_limit() {
        let snap = TelemetrySnapshot {
            cpu_temp_c: 98,
            gpu_temp_c: 87,
            fan1_rpm: 5200,
            fan2_rpm: 5200,
            cpu_usage_pct: 100.0,
            ram_used_gb: 15.2,
            ram_total_gb: 15.2,
            disk: DiskTelemetry {
                temp_c: Some(68),
                utilization_pct: 100.0,
                ..Default::default()
            },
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
                tip.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS,
                "tooltip exceeds 127 UTF-16 units ({}): {tip:?}",
                tip.encode_utf16().count()
            );
            assert!(tip.contains("Bat 100% (+112W)"));
            assert!(tip.contains("CPU 98°C (100%)"));
            assert!(tip.contains("GPU 87°C"));
            assert!(tip.contains("RAM 15.2/15.2 GB (100%)"));
            assert!(tip.contains("SSD 68°C"));
            assert!(tip.contains("Fan 5200 / 5200 RPM"));
        }

        // Plugged in at 100% with 0W must display clean "(AC)" instead of confusing "+0W"
        let mut idle_ac = snap.clone();
        idle_ac.battery.power_watts = Some(0.0);
        let idle_tip = format_tray_tooltip(Some(PowerMode::Balanced), &idle_ac, None);
        assert!(idle_tip.contains("Bat 100% (AC)"));
        assert!(!idle_tip.contains("+0W"));

        let cool_tip = format_tray_tooltip(
            Some(PowerMode::Custom),
            &snap,
            Some(Duration::from_secs(165)),
        );
        assert!(cool_tip.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS);
        assert!(cool_tip.contains("COOL SHUTDOWN 02:45"));
    }
}
