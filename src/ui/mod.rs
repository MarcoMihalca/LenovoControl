pub mod automation_tab;
pub mod custom_limits;
pub mod dashboard;
pub mod fans;
pub mod hardware_tab;
pub mod icons;
pub mod theme;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2, ViewportCommand,
};
use parking_lot::RwLock;
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::UI::WindowsAndMessaging::{
    SetClassLongPtrW, ShowWindow, GCLP_HBRBACKGROUND, SW_HIDE,
};

use crate::automation::ai_engine::{self, AiEngineHandle};
use crate::automation::autostart::{self, AutostartMode};
use crate::config::{AppConfig, CustomPreset};
use crate::hardware::events::{spawn_event_watchers, HardwareEvent};
use crate::hardware::fan::FanCurve;
use crate::hardware::gamezone::{GpuWorkingMode, PowerMode};
use crate::hardware::specs::SystemSpecs;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::{relaunch_as_admin, FullHardwareSnapshot, HardwareController};
use crate::tray::{
    cancel_cool_shutdown, cloak_window_for_hidden_startup, find_main_window_hwnd,
    is_window_shown_on_os, spawn_tray_thread, start_cool_shutdown, uncloak_window_for_show,
    CoolShutdownState, TraySpawnConfig, TrayUiNotification,
};
use crate::ui::automation_tab::{render_automation_tab, AutomationUiAction};
use crate::ui::custom_limits::{render_custom_limits_tab, PowerLimitUiAction};
use crate::ui::dashboard::{render_dashboard, DashboardAction};
use crate::ui::fans::{
    cool_shutdown_context_menu, render_fans_tab, CoolShutdownMenuChoice, FanUiAction,
};
use crate::ui::hardware_tab::{render_hardware_tab, HardwareUiAction};
use crate::ui::icons::{draw_icon, paint_icon, IconKind};
use crate::ui::theme::{
    apply_loq_theme, icon_button, meter_bar, mode_color, status_badge, toggle_switch,
    ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, BG_ACTIVE, BG_CANVAS,
    BG_CARD, BG_HOVER, BG_SIDEBAR, BG_WELL, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Fans,
    PowerLimits,
    Hardware,
    Automation,
}

pub struct LoqApp {
    tab: Tab,
    hw: Arc<HardwareController>,
    snap: FullHardwareSnapshot,
    telemetry: Arc<RwLock<TelemetryStore>>,
    telemetry_interval_ms: Arc<AtomicU64>,
    dgpu_force_refresh: Arc<AtomicBool>,
    dgpu_nvml_paused: Arc<AtomicBool>,
    dgpu_restarting: Arc<AtomicBool>,
    gpu_mode_switching: Arc<AtomicBool>,
    dgpu_eject_gen: Arc<AtomicU64>,
    dgpu_action_tx: Sender<(String, bool)>,
    dgpu_action_rx: Receiver<(String, bool)>,
    gpu_mode_tx: Sender<GpuWorkingMode>,
    gpu_mode_rx: Receiver<GpuWorkingMode>,
    event_rx: Receiver<HardwareEvent>,
    tray_rx: Receiver<TrayUiNotification>,
    refresh_tx: Sender<FullHardwareSnapshot>,
    refresh_rx: Receiver<FullHardwareSnapshot>,
    refresh_in_flight: Arc<AtomicBool>,
    dark_surface_applied: bool,
    pending_start_minimized: bool,
    shared_power_mode: Arc<RwLock<Option<PowerMode>>>,
    cool_shutdown_state: Arc<RwLock<Option<CoolShutdownState>>>,
    cool_shutdown_default_mins: Arc<AtomicU64>,
    ai_engine: AiEngineHandle,
    stop_flag: Arc<AtomicBool>,
    config: AppConfig,
    autostart_mode: AutostartMode,
    window_visible: Arc<AtomicBool>,
    allow_close: bool,
    viewed_fan_mode: PowerMode,
    fan_curve: FanCurve,
    new_preset_name: String,
    draft_limits: BTreeMap<u32, u32>,
    diagnostic_text: String,
    pending_gpu_reboot_mode: Option<GpuWorkingMode>,
    show_custom_editor: bool,
    customize_dashboard: bool,
    show_specs_modal: bool,
    system_specs: Option<SystemSpecs>,
    status_toast: Option<(String, bool, Instant)>,
}

impl LoqApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        hw: Arc<HardwareController>,
        telemetry: Arc<RwLock<TelemetryStore>>,
        telemetry_interval_ms: Arc<AtomicU64>,
        window_visible: Arc<AtomicBool>,
        dgpu_force_refresh: Arc<AtomicBool>,
        dgpu_nvml_paused: Arc<AtomicBool>,
        stop_flag: Arc<AtomicBool>,
        start_minimized: bool,
    ) -> Self {
        apply_loq_theme(&cc.egui_ctx);

        let (evt_tx, event_rx) = unbounded();
        let _evt_handles = spawn_event_watchers(
            evt_tx,
            cc.egui_ctx.clone(),
            Arc::clone(&window_visible),
            Arc::clone(&stop_flag),
        );

        let mut config = AppConfig::load_or_default();
        config.ui.ensure_all_cards();
        // Sync initial AI Engine preference with Lenovo Legion Toolkit's balancemode.json if installed
        if let Some(llt_ai) = ai_engine::read_llt_ai_mode() {
            config.ai_engine_balanced = llt_ai;
        }
        let mut snap = hw.refresh_all();

        // Apply configured Startup Power Mode (if set and allowed on current AC/DC power state)
        if let Some(startup_mode) = config.ui.startup_power_mode {
            if let Ok(actual) = hw.set_power_mode(startup_mode) {
                snap.gamezone_state.power_mode = Some(actual);
            }
        }

        let shared_power_mode = Arc::new(RwLock::new(snap.gamezone_state.power_mode));
        let cool_shutdown_state = Arc::new(RwLock::new(None));
        let cool_shutdown_default_mins =
            Arc::new(AtomicU64::new(config.ui.cool_shutdown_minutes_clamped()));
        let ai_engine = ai_engine::spawn_ai_engine(
            Arc::clone(&hw),
            Arc::clone(&shared_power_mode),
            Arc::clone(&stop_flag),
            snap.gamezone_caps.ai_mode_supported,
            config.ai_engine_balanced,
            snap.gamezone_state.intelligent_submode,
        );
        window_visible.store(!start_minimized, Ordering::SeqCst);
        let (tray_tx, tray_rx) = unbounded();
        let (refresh_tx, refresh_rx) = unbounded();
        let refresh_in_flight = Arc::new(AtomicBool::new(false));
        let dgpu_restarting = Arc::new(AtomicBool::new(false));
        let gpu_mode_switching = Arc::new(AtomicBool::new(false));
        let dgpu_eject_gen = Arc::new(AtomicU64::new(0));
        let (dgpu_action_tx, dgpu_action_rx) = unbounded();
        let (gpu_mode_tx, gpu_mode_rx) = unbounded();

        let _tray_thread = spawn_tray_thread(TraySpawnConfig {
            ctx: cc.egui_ctx.clone(),
            hw: Arc::clone(&hw),
            telemetry: Arc::clone(&telemetry),
            current_mode: Arc::clone(&shared_power_mode),
            cool_shutdown_state: Arc::clone(&cool_shutdown_state),
            cool_shutdown_default_mins: Arc::clone(&cool_shutdown_default_mins),
            supported_rates: snap.display.supported_rates.clone(),
            window_visible: Arc::clone(&window_visible),
            dgpu_force_refresh: Arc::clone(&dgpu_force_refresh),
            stop_flag: Arc::clone(&stop_flag),
            ui_tx: tray_tx,
            ai_wake: ai_engine.wake_sender(),
        });

        let mut draft_limits = BTreeMap::new();
        for spec in &snap.power_limits {
            draft_limits.insert(spec.id, spec.current_value);
        }

        let viewed_fan_mode = snap.gamezone_state.power_mode.unwrap_or(PowerMode::Balanced);
        let fan_curve = snap.active_fan_curve.clone();
        if snap.is_elevated {
            autostart::upgrade_legacy_task_if_needed();
        }
        let autostart_mode = autostart::current_autostart_mode();
        let diagnostic_text = hw.build_probe_report();

        if start_minimized {
            telemetry_interval_ms.store(config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
        }

        // Exact LLT App.InitHybridModeAsync() parity: if BIOS is already in Hybrid-iGPU Only
        // on startup but Windows still sees the dGPU on PCIe, run the NotifyDGPUStatus retry loop!
        if snap.gamezone_state.gpu_mode == Some(GpuWorkingMode::HybridIGpuOnly)
            && crate::hardware::dgpu::is_dgpu_display_interface_available()
        {
            let gen = dgpu_eject_gen.fetch_add(1, Ordering::AcqRel) + 1;
            spawn_ensure_dgpu_ejected(
                Arc::clone(&hw),
                Arc::clone(&dgpu_eject_gen),
                gen,
                Arc::clone(&dgpu_nvml_paused),
                Arc::clone(&dgpu_force_refresh),
                Arc::clone(&stop_flag),
                dgpu_action_tx.clone(),
                cc.egui_ctx.clone(),
                false,
            );
        }

        let mut app = Self {
            tab: Tab::Dashboard,
            hw,
            snap,
            telemetry,
            telemetry_interval_ms,
            dgpu_force_refresh,
            dgpu_nvml_paused,
            dgpu_restarting,
            gpu_mode_switching,
            dgpu_eject_gen,
            dgpu_action_tx,
            dgpu_action_rx,
            gpu_mode_tx,
            gpu_mode_rx,
            event_rx,
            tray_rx,
            refresh_tx,
            refresh_rx,
            refresh_in_flight,
            dark_surface_applied: false,
            pending_start_minimized: start_minimized,
            shared_power_mode,
            cool_shutdown_state,
            cool_shutdown_default_mins,
            ai_engine,
            stop_flag,
            config,
            autostart_mode,
            window_visible,
            allow_close: false,
            viewed_fan_mode,
            fan_curve,
            new_preset_name: String::new(),
            draft_limits,
            diagnostic_text,
            pending_gpu_reboot_mode: None,
            show_custom_editor: false,
            customize_dashboard: false,
            show_specs_modal: false,
            system_specs: None,
            status_toast: None,
        };
        app.ensure_dark_win32_surface();
        if start_minimized {
            if let Some(hwnd) = find_main_window_hwnd() {
                cloak_window_for_hidden_startup(hwnd);
            }
        }
        app
    }

    fn set_cool_shutdown_minutes(&mut self, minutes: u64) {
        let mins = minutes.clamp(1, 60);
        self.config.ui.cool_shutdown_minutes = mins;
        self.cool_shutdown_default_mins.store(mins, Ordering::Relaxed);
        let _ = self.config.save();
        self.notify(format!("Interval Cool Shutdown setat la {mins} min."), false);
    }

    fn trigger_cool_shutdown_for(&mut self, minutes: u64) {
        let mins = minutes.clamp(1, 60);
        self.config.ui.cool_shutdown_minutes = mins;
        self.cool_shutdown_default_mins.store(mins, Ordering::Relaxed);
        let _ = self.config.save();
        let (msg, is_err) = start_cool_shutdown(
            &self.hw,
            &self.shared_power_mode,
            &self.cool_shutdown_state,
            mins,
        );
        if !is_err {
            self.snap.gamezone_state.fan_full_speed = true;
            self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
            self.viewed_fan_mode = PowerMode::Custom;
        }
        self.notify(msg, is_err);
    }

    fn stop_cool_shutdown(&mut self) {
        let msg = cancel_cool_shutdown(&self.hw, &self.cool_shutdown_state);
        self.snap.gamezone_state.fan_full_speed = false;
        self.notify(msg, false);
    }

    fn kill_all_dgpu_apps(&mut self) {
        let procs = self.telemetry.read().latest.dgpu.processes.clone();
        let (killed, skipped_sys, errors) = crate::hardware::dgpu::kill_all_dgpu_processes(&procs);
        self.dgpu_force_refresh.store(true, Ordering::Release);
        if killed == 0 && errors.is_empty() {
            if skipped_sys > 0 {
                self.notify(
                    format!(
                        "Nu există aplicații utilizator de oprit ({skipped_sys} procese critice Windows protejate)."
                    ),
                    false,
                );
            } else {
                self.notify("Nicio aplicație nu rulează pe dGPU.", false);
            }
        } else if errors.is_empty() {
            self.notify(
                format!(
                    "Oprite {killed} aplicații dGPU — placa video poate intra acum în D3 Sleep."
                ),
                false,
            );
        } else {
            self.notify(
                format!(
                    "Oprite {killed} aplicații dGPU; erori: {}",
                    errors.join("; ")
                ),
                true,
            );
        }
    }

    fn kill_single_dgpu_app(&mut self, pid: u32, name: &str) {
        match crate::hardware::dgpu::kill_process_by_pid(pid, name) {
            Ok(()) => {
                self.dgpu_force_refresh.store(true, Ordering::Release);
                self.notify(format!("Proces oprit: {name} (PID {pid})"), false);
            }
            Err(e) => self.notify(e, true),
        }
    }

    fn trigger_restart_dgpu(&mut self, ctx: &egui::Context) {
        if self.snap.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly) {
            self.notify(
                "Restart dGPU este dezactivat în modul dGPU Only (MUX).",
                true,
            );
            return;
        }
        if self.dgpu_restarting.swap(true, Ordering::AcqRel) {
            return;
        }
        self.notify("Se repornește placa video NVIDIA (dGPU)...", false);
        let flag = Arc::clone(&self.dgpu_restarting);
        let force_ref = Arc::clone(&self.dgpu_force_refresh);
        let nvml_paused = Arc::clone(&self.dgpu_nvml_paused);
        let tx = self.dgpu_action_tx.clone();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("loq-dgpu-restart".into())
            .spawn(move || {
                // Release LOQControl's own NVML handle cleanly before SetupAPI disable/enable
                nvml_paused.store(true, Ordering::Release);
                force_ref.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(250));

                let res = crate::hardware::dgpu::restart_nvidia_dgpu();

                nvml_paused.store(false, Ordering::Release);
                force_ref.store(true, Ordering::Release);
                flag.store(false, Ordering::Release);
                match res {
                    Ok(msg) => {
                        let _ = tx.send((msg, false));
                    }
                    Err(err) => {
                        let _ = tx.send((err, true));
                    }
                }
                ctx.request_repaint();
            });
    }

    /// Switches between Hybrid / Hybrid-iGPU Only / Hybrid-Auto with full Lenovo Legion Toolkit
    /// parity: drops NVML handles first, executes `SetIGPUModeStatus` without redundant
    /// `SetGSyncStatus`, and runs `NotifyDGPUStatus` / `EnsureDGPUEjectedIfNeeded` handshakes.
    fn trigger_gpu_mode_switch(&mut self, target: GpuWorkingMode, ctx: &egui::Context) {
        if self.gpu_mode_switching.swap(true, Ordering::AcqRel) {
            return;
        }
        let gen = self.dgpu_eject_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.notify(format!("Se aplică modul GPU -> {}...", target.label()), false);

        let hw = Arc::clone(&self.hw);
        let switching = Arc::clone(&self.gpu_mode_switching);
        let nvml_paused = Arc::clone(&self.dgpu_nvml_paused);
        let force_ref = Arc::clone(&self.dgpu_force_refresh);
        let eject_gen = Arc::clone(&self.dgpu_eject_gen);
        let stop_flag = Arc::clone(&self.stop_flag);
        let toast_tx = self.dgpu_action_tx.clone();
        let mode_tx = self.gpu_mode_tx.clone();
        let ctx = ctx.clone();

        let _ = std::thread::Builder::new()
            .name("loq-gpu-mode-switch".into())
            .spawn(move || {
                // Pause telemetry NVML and drop any open handle BEFORE calling Lenovo BIOS WMI
                // so LOQControl itself never vetoes Windows ACPI PCIe hot-eject!
                nvml_paused.store(true, Ordering::Release);
                force_ref.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(300));

                let set_res = hw.set_gpu_mode(target);
                switching.store(false, Ordering::Release);

                match set_res {
                    Ok(actual) => {
                        let _ = mode_tx.send(actual);
                        if actual == GpuWorkingMode::HybridIGpuOnly {
                            let _ = toast_tx.send((
                                "Mod GPU -> Hybrid-iGPU Only (se finalizează deconectarea dGPU...)".into(),
                                false,
                            ));
                            // Keep NVML paused while LLT EnsureDGPUEjectedIfNeeded retry loop completes
                            spawn_ensure_dgpu_ejected(
                                hw,
                                eject_gen,
                                gen,
                                nvml_paused,
                                force_ref,
                                stop_flag,
                                toast_tx,
                                ctx.clone(),
                                true,
                            );
                        } else {
                            nvml_paused.store(false, Ordering::Release);
                            force_ref.store(true, Ordering::Release);
                            let on_ac = crate::hardware::telemetry::read_ac_online();
                            let msg = if actual == GpuWorkingMode::HybridAuto && on_ac {
                                "Mod GPU -> Hybrid-Auto (dGPU se deconectează automat pe baterie; pe AC rămâne disponibil)".into()
                            } else {
                                format!("Mod GPU -> {}", actual.label())
                            };
                            let _ = toast_tx.send((msg, false));
                            spawn_notify_dgpu_later(
                                hw,
                                eject_gen,
                                gen,
                                force_ref,
                                stop_flag,
                            );
                        }
                    }
                    Err(err) => {
                        nvml_paused.store(false, Ordering::Release);
                        force_ref.store(true, Ordering::Release);
                        let _ = toast_tx.send((format!("Eroare Mod GPU: {err}"), true));
                    }
                }
                ctx.request_repaint();
            });
    }

    fn notify(&mut self, msg: impl Into<String>, is_err: bool) {
        let m = msg.into();
        if is_err {
            tracing::warn!("{m}");
        } else {
            tracing::info!("{m}");
        }
        self.status_toast = Some((m, is_err, Instant::now()));
    }

    fn apply_hardware_snapshot(&mut self, snap: FullHardwareSnapshot) {
        let prev_mode = self.snap.gamezone_state.power_mode;
        self.snap = snap;
        *self.shared_power_mode.write() = self.snap.gamezone_state.power_mode;
        self.ai_engine.notify_state_changed();
        if let Some(m) = self.snap.gamezone_state.power_mode {
            if prev_mode != Some(m) {
                self.viewed_fan_mode = m;
            }
        }
        for spec in &self.snap.power_limits {
            self.draft_limits
                .entry(spec.id)
                .and_modify(|v| *v = spec.current_value)
                .or_insert(spec.current_value);
        }
    }

    fn refresh_hardware(&mut self) {
        let snap = self.hw.refresh_all();
        self.apply_hardware_snapshot(snap);
    }

    /// Triggers a non-blocking hardware refresh on a short background thread so reopening the
    /// window from System Tray paints the dark frame immediately (<2ms) without freezing/flickering.
    fn request_async_refresh(&self, ctx: &egui::Context) {
        if self.refresh_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let hw = Arc::clone(&self.hw);
        let tx = self.refresh_tx.clone();
        let flag = Arc::clone(&self.refresh_in_flight);
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("loq-hw-refresh".into())
            .spawn(move || {
                let snap = hw.refresh_all();
                let _ = tx.send(snap);
                flag.store(false, Ordering::Release);
                ctx.request_repaint();
            });
    }

    fn hide_to_tray(&mut self) {
        self.window_visible.store(false, Ordering::SeqCst);
        self.telemetry_interval_ms
            .store(self.config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
        // Hide directly on the owning GUI thread via Win32 SW_HIDE (never queues stale
        // ViewportCommand::Visible(false) that could fire on the next reopen and cause flicker).
        if let Some(hwnd) = find_main_window_hwnd() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    /// Configures Windows 11 dark titlebar (DWM) + `#0B0F17` class background brush once so
    /// showing/restoring the Win32 HWND never flashes a white background before OpenGL swaps.
    fn ensure_dark_win32_surface(&mut self) {
        if self.dark_surface_applied {
            return;
        }
        let Some(hwnd) = find_main_window_hwnd() else {
            return;
        };
        unsafe {
            let dark_val: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            // COLORREF is 0x00BBGGRR for BG_CANVAS (#0B0F17 -> R=0x0B, G=0x0F, B=0x17)
            let dark_brush = CreateSolidBrush(COLORREF(0x0017_0F0B));
            if !dark_brush.is_invalid() {
                let _ = SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, dark_brush.0 as isize);
            }
        }
        self.dark_surface_applied = true;
    }

    fn process_background_events(&mut self, ctx: &egui::Context) {
        // 0. Completed async hardware refreshes
        let mut latest_snap = None;
        while let Ok(snap) = self.refresh_rx.try_recv() {
            latest_snap = Some(snap);
        }
        if let Some(snap) = latest_snap {
            self.apply_hardware_snapshot(snap);
        }

        // 0b. Completed background dGPU actions (Restart dGPU / GPU Mode switch)
        while let Ok((msg, is_err)) = self.dgpu_action_rx.try_recv() {
            self.notify(msg, is_err);
        }
        while let Ok(mode) = self.gpu_mode_rx.try_recv() {
            self.snap.gamezone_state.gpu_mode = Some(mode);
        }

        // 1. Hardware events (Fn+Q & AC/DC transition)
        while let Ok(evt) = self.event_rx.try_recv() {
            match evt {
                HardwareEvent::PowerModeChanged(mode) => {
                    self.snap.gamezone_state.power_mode = Some(mode);
                    self.viewed_fan_mode = mode;
                    *self.shared_power_mode.write() = Some(mode);
                    self.ai_engine.notify_state_changed();
                    self.notify(format!("Fn+Q detectat -> {}", mode.label()), false);
                }
                HardwareEvent::PowerSourceChanged { on_ac } => {
                    self.snap.on_ac = on_ac;
                    self.ai_engine.notify_state_changed();
                    // LLT PowerStateListener parity: notify BIOS dGPU status 5s after AC/DC transition
                    // so Hybrid-Auto / Hybrid-iGPU Only completes PCIe attach/eject cleanly.
                    let gen = self.dgpu_eject_gen.load(Ordering::Acquire);
                    spawn_notify_dgpu_later(
                        Arc::clone(&self.hw),
                        Arc::clone(&self.dgpu_eject_gen),
                        gen,
                        Arc::clone(&self.dgpu_force_refresh),
                        Arc::clone(&self.stop_flag),
                    );
                    if let Some(summary) = crate::automation::apply_power_source_rule(
                        &self.config.automation,
                        &self.hw,
                        on_ac,
                    ) {
                        self.request_async_refresh(ctx);
                        if summary.errors.is_empty() {
                            self.notify(
                                format!(
                                    "Automatizare [{}]: {}",
                                    summary.trigger,
                                    summary.actions.join(", ")
                                ),
                                false,
                            );
                        } else {
                            self.notify(
                                format!(
                                    "Automatizare [{}] cu erori: {}",
                                    summary.trigger,
                                    summary.errors.join("; ")
                                ),
                                true,
                            );
                        }
                    }
                }
                HardwareEvent::KeyboardBacklightChanged(state) => {
                    self.snap.keyboard_backlight.supported = true;
                    self.snap.keyboard_backlight.state = Some(state);
                }
                HardwareEvent::KeyboardBacklightRefreshNeeded => {
                    let info = self.hw.get_keyboard_backlight_live();
                    if info.supported {
                        self.snap.keyboard_backlight = info;
                    }
                }
                HardwareEvent::FnLockChanged(locked) => {
                    self.snap.energy_state.fn_lock = Some(locked);
                }
                HardwareEvent::TouchpadLockRefreshNeeded => {
                    if let Some(locked) = self.hw.get_touchpad_lock_live() {
                        self.snap.gamezone_state.touchpad_locked = locked;
                    }
                }
                HardwareEvent::DisplaySettingsChanged => {
                    if let Ok(info) = crate::hardware::display::get_display_info() {
                        self.snap.display = info;
                    }
                }
                HardwareEvent::LiveControlsSynced {
                    energy,
                    display,
                    keyboard,
                } => {
                    if let Some(e) = energy {
                        self.snap.energy_state = e;
                    }
                    if let Some(d) = display {
                        self.snap.display = d;
                    }
                    if let Some(kb) = keyboard {
                        self.snap.keyboard_backlight.supported = true;
                        self.snap.keyboard_backlight.state = Some(kb);
                    }
                }
            }
        }

        // 2. Notifications from the dedicated System Tray thread
        while let Ok(notif) = self.tray_rx.try_recv() {
            match notif {
                TrayUiNotification::RefreshHardware => self.request_async_refresh(ctx),
                TrayUiNotification::DisplaySettingsChanged => {
                    if let Ok(info) = crate::hardware::display::get_display_info() {
                        self.snap.display = info;
                    }
                }
                TrayUiNotification::Toast { message, is_err } => self.notify(message, is_err),
                TrayUiNotification::VisibilityChanged(visible) => {
                    if visible {
                        self.telemetry_interval_ms
                            .store(self.config.ui.telemetry_interval_ms, Ordering::Relaxed);
                        self.request_async_refresh(ctx);
                    } else {
                        self.telemetry_interval_ms
                            .store(self.config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
                    }
                }
            }
        }

        *self.shared_power_mode.write() = self.snap.gamezone_state.power_mode;
    }
}

fn sidebar_nav_item(ui: &mut Ui, icon: IconKind, label: &str, selected: bool) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 34.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let fill = if selected {
            BG_ACTIVE
        } else if hovered {
            BG_HOVER
        } else {
            Color32::TRANSPARENT
        };
        let border = if selected {
            Stroke::new(1.0_f32, BORDER_STRONG)
        } else {
            Stroke::NONE
        };

        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(7), fill);
        if border != Stroke::NONE {
            painter.rect_stroke(rect, CornerRadius::same(7), border, egui::StrokeKind::Inside);
        }

        let icon_color = if selected {
            ACCENT_QUIET
        } else if hovered {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        };
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Vec2::splat(15.0),
        );
        paint_icon(painter, icon_rect, icon, icon_color);

        let text_color = if selected || hovered {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        };
        let galley = painter.layout_no_wrap(
            label.to_owned(),
            FontId::new(13.0, FontFamily::Proportional),
            text_color,
        );
        painter.galley(
            Pos2::new(rect.left() + 34.0, rect.center().y - galley.size().y * 0.5),
            galley,
            text_color,
        );
    }

    response
}

fn sidebar_action_row(ui: &mut Ui, icon: IconKind, label: &str) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 30.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(rect, CornerRadius::same(6), BG_HOVER);
            painter.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, BORDER_SUBTLE),
                egui::StrokeKind::Inside,
            );
        }
        let color = if hovered { TEXT_PRIMARY } else { TEXT_MUTED };
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 15.0, rect.center().y),
            Vec2::splat(13.5),
        );
        paint_icon(painter, icon_rect, icon, color);

        let galley = painter.layout_no_wrap(
            label.to_owned(),
            FontId::new(12.0, FontFamily::Proportional),
            color,
        );
        painter.galley(
            Pos2::new(rect.left() + 30.0, rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
    }

    response
}

impl eframe::App for LoqApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG_CANVAS.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ensure_dark_win32_surface();

        // eframe 0.31 unconditionally calls window.set_visible(true) inside
        // epi_integration::post_rendering() on Frame 1 right BEFORE flushing viewport commands.
        // Cloak keeps Frame 1 100% invisible & off-taskbar, and emitting Visible(false) here
        // guarantees eframe consumes it immediately at the end of Frame 1 and stays hidden in Tray.
        if self.pending_start_minimized {
            self.pending_start_minimized = false;
            self.window_visible.store(false, Ordering::SeqCst);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            return;
        }

        // Intercept window close button (X) to minimize to tray
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.config.ui.close_to_tray
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_to_tray();
        }

        self.process_background_events(ctx);

        // Auto-heal visibility flag if OS restored the window (e.g. single-instance relaunch / Alt+Tab)
        if !self.window_visible.load(Ordering::SeqCst) {
            let os_shown = find_main_window_hwnd().is_some_and(is_window_shown_on_os);
            if os_shown {
                if let Some(hwnd) = find_main_window_hwnd() {
                    uncloak_window_for_show(hwnd);
                }
                self.window_visible.store(true, Ordering::SeqCst);
                self.telemetry_interval_ms
                    .store(self.config.ui.telemetry_interval_ms, Ordering::Relaxed);
                self.request_async_refresh(ctx);
            } else {
                return;
            }
        }

        ctx.request_repaint_after(Duration::from_millis(500));

        let tel_snapshot = self.telemetry.read().clone();
        let live_on_ac = if tel_snapshot.history.is_empty() {
            self.snap.on_ac
        } else {
            tel_snapshot.latest.battery.on_ac
        };

        // Left Navigation Rail
        egui::SidePanel::left("loq_sidebar")
            .resizable(false)
            .exact_width(214.0)
            .frame(
                Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(Margin::symmetric(12, 16)),
            )
            .show(ctx, |ui| {
                // Clickable top-left device header (opens full Hardware Specs popup)
                let mode_accent = self
                    .snap
                    .gamezone_state
                    .power_mode
                    .map(mode_color)
                    .unwrap_or(ACCENT_QUIET);

                let header_id = ui.id().with("device_specs_header");
                let header_hov = ui.data(|d| d.get_temp::<bool>(header_id).unwrap_or(false));
                let header_frame = Frame::new()
                    .fill(if header_hov { BG_HOVER } else { Color32::TRANSPARENT })
                    .stroke(if header_hov {
                        Stroke::new(1.0_f32, BORDER_STRONG)
                    } else {
                        Stroke::NONE
                    })
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(6, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (emblem_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                            let p = ui.painter();
                            p.rect_filled(
                                emblem_rect,
                                CornerRadius::same(8),
                                Color32::from_rgba_unmultiplied(
                                    mode_accent.r(),
                                    mode_accent.g(),
                                    mode_accent.b(),
                                    24,
                                ),
                            );
                            p.rect_stroke(
                                emblem_rect,
                                CornerRadius::same(8),
                                Stroke::new(
                                    1.0_f32,
                                    Color32::from_rgba_unmultiplied(
                                        mode_accent.r(),
                                        mode_accent.g(),
                                        mode_accent.b(),
                                        120,
                                    ),
                                ),
                                egui::StrokeKind::Inside,
                            );
                            paint_icon(p, emblem_rect.shrink(6.0), IconKind::Power, mode_accent);

                            ui.add_space(2.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(
                                    RichText::new("LOQControl")
                                        .size(15.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new("LOQ 15APH8 · Specificații")
                                        .size(10.5)
                                        .color(if header_hov { ACCENT_QUIET } else { TEXT_MUTED }),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    draw_icon(
                                        ui,
                                        IconKind::Info,
                                        13.0,
                                        if header_hov { ACCENT_QUIET } else { TEXT_MUTED },
                                    );
                                },
                            );
                        });
                    });
                let header_click = ui
                    .interact(header_frame.response.rect, header_id, Sense::click())
                    .on_hover_text("Vezi specificațiile complete (CPU, GPU, RAM, SSD, BIOS)");
                ui.data_mut(|d| d.insert_temp(header_id, header_click.hovered()));
                if header_click.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if header_click.clicked() {
                    if self.system_specs.is_none() {
                        self.system_specs = Some(self.hw.read_system_specs());
                    }
                    self.show_specs_modal = true;
                }

                ui.add_space(12.0);

                // Compact live mode + AC/DC status strip
                Frame::new()
                    .fill(BG_WELL)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 3.5, mode_accent);
                            let mode_lbl = self
                                .snap
                                .gamezone_state
                                .power_mode
                                .map(PowerMode::label)
                                .unwrap_or("Necunoscut");
                            ui.label(RichText::new(mode_lbl).size(12.0).strong().color(TEXT_PRIMARY));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let (src_lbl, src_col) = if live_on_ac {
                                    ("AC", ACCENT_OK)
                                } else {
                                    ("DC", ACCENT_WARN)
                                };
                                status_badge(ui, src_lbl, src_col);
                            });
                        });
                    });

                ui.add_space(14.0);
                ui.label(RichText::new("NAVIGARE").size(10.0).color(TEXT_MUTED));
                ui.add_space(4.0);

                let nav_items = [
                    (Tab::Dashboard, IconKind::Dashboard, "Dashboard"),
                    (Tab::Fans, IconKind::Fan, "Ventilatoare"),
                    (Tab::PowerLimits, IconKind::Sliders, "Limite Putere"),
                    (Tab::Hardware, IconKind::Hardware, "Hardware & Display"),
                    (Tab::Automation, IconKind::Automation, "Automatizări"),
                ];
                for (tab, icon, label) in nav_items {
                    if sidebar_nav_item(ui, icon, label, self.tab == tab).clicked() {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                let cool_remaining = self
                    .cool_shutdown_state
                    .read()
                    .map(|st| st.deadline.saturating_duration_since(Instant::now()));
                let cool_mins = self.config.ui.cool_shutdown_minutes_clamped();

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if sidebar_action_row(ui, IconKind::MinimizeTray, "Ascunde în Tray").clicked() {
                        self.hide_to_tray();
                    }
                    ui.add_space(2.0);
                    if sidebar_action_row(ui, IconKind::Refresh, "Reîmprospătează").clicked() {
                        self.refresh_hardware();
                        self.notify("Stare hardware reîncărcată.", false);
                    }
                    ui.add_space(2.0);
                    let cool_label = if let Some(rem) = cool_remaining {
                        let s = rem.as_secs();
                        format!("Anulează ({:02}:{:02})", s / 60, s % 60)
                    } else {
                        format!("Cool Shutdown ({cool_mins}m)")
                    };
                    let cool_resp = sidebar_action_row(ui, IconKind::Snowflake, &cool_label)
                        .on_hover_text(format!(
                            "Pornește Full Speed și oprește Windows automat după {cool_mins} min.\nClick-dreapta pentru a alege alt interval."
                        ));
                    if cool_resp.clicked() {
                        if cool_remaining.is_some() {
                            self.stop_cool_shutdown();
                        } else {
                            self.trigger_cool_shutdown_for(cool_mins);
                        }
                    }
                    let mut sidebar_menu_choice = None;
                    cool_resp.context_menu(|ui| {
                        sidebar_menu_choice =
                            cool_shutdown_context_menu(ui, cool_mins, cool_remaining.is_some());
                    });
                    if let Some(choice) = sidebar_menu_choice {
                        match choice {
                            CoolShutdownMenuChoice::SelectMinutes(m) => {
                                self.set_cool_shutdown_minutes(m);
                            }
                            CoolShutdownMenuChoice::StartNow(m) => {
                                self.trigger_cool_shutdown_for(m);
                            }
                            CoolShutdownMenuChoice::Cancel => {
                                self.stop_cool_shutdown();
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.separator();
                });
            });

        // Main Central Panel
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ctx, |ui| {
                // Non-elevated UAC warning banner
                if !self.snap.is_elevated {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(245, 158, 11, 22))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(245, 158, 11, 130),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                draw_icon(ui, IconKind::Warning, 15.0, ACCENT_WARN);
                                ui.label(
                                    RichText::new(
                                        "Aplicația nu rulează ca Administrator — controalele Lenovo WMI & EnergyDrv cer UAC.",
                                    )
                                    .size(12.5)
                                    .color(ACCENT_WARN),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_button(
                                            ui,
                                            IconKind::Lock,
                                            "Repornește ca Admin",
                                            Some(ACCENT_WARN),
                                            true,
                                        )
                                        .clicked()
                                            && relaunch_as_admin()
                                        {
                                            self.allow_close = true;
                                            self.stop_flag.store(true, Ordering::Relaxed);
                                            ctx.send_viewport_cmd(ViewportCommand::Close);
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(10.0);
                }

                // Active Cool Shutdown countdown banner with instant Cancel button
                let active_cool = *self.cool_shutdown_state.read();
                if let Some(st) = active_cool {
                    let rem = st.deadline.saturating_duration_since(Instant::now());
                    let secs = rem.as_secs();
                    let total_secs = st.total.as_secs().max(1);
                    let frac = (secs as f32 / total_secs as f32).clamp(0.0, 1.0);
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(244, 63, 94, 24))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(244, 63, 94, 150),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 9))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                draw_icon(ui, IconKind::Snowflake, 15.0, ACCENT_PERFORMANCE);
                                ui.label(
                                    RichText::new(format!(
                                        "Cool Shutdown activ — ventilatoare la maxim · Oprire Windows în {:02}:{:02}",
                                        secs / 60,
                                        secs % 60
                                    ))
                                    .monospace()
                                    .size(12.5)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_button(
                                            ui,
                                            IconKind::Reset,
                                            "Anulează oprirea",
                                            Some(ACCENT_PERFORMANCE),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            self.stop_cool_shutdown();
                                        }
                                    },
                                );
                            });
                            ui.add_space(5.0);
                            meter_bar(ui, 1.0 - frac, ACCENT_PERFORMANCE);
                        });
                    ui.add_space(10.0);
                }

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Dashboard => {
                            let mut actions = Vec::new();
                            let ai_status = self.ai_engine.status();
                            self.config.ai_engine_balanced = ai_status.enabled;
                            self.snap.gamezone_state.intelligent_submode = ai_status.active_submode;
                            let dgpu_busy = self.dgpu_restarting.load(Ordering::Acquire);
                            render_dashboard(
                                ui,
                                &self.snap,
                                &tel_snapshot,
                                &ai_status,
                                dgpu_busy,
                                &mut self.customize_dashboard,
                                &mut self.config.ui.dashboard_cards,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    DashboardAction::SetPowerMode(m) => {
                                        match self.hw.set_power_mode(m) {
                                            Ok(actual) => {
                                                self.snap.gamezone_state.power_mode = Some(actual);
                                                self.viewed_fan_mode = actual;
                                                *self.shared_power_mode.write() = Some(actual);
                                                self.ai_engine.notify_state_changed();
                                                if actual != m {
                                                    self.notify(
                                                        format!(
                                                            "BIOS-ul a păstrat modul {} (modul {} indisponibil acum)",
                                                            actual.label(),
                                                            m.label()
                                                        ),
                                                        true,
                                                    );
                                                } else {
                                                    self.notify(
                                                        format!("Power Mode -> {}", actual.label()),
                                                        false,
                                                    );
                                                }
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Power Mode: {e}"), true)
                                            }
                                        }
                                    }
                                    DashboardAction::SetAiEngine(enabled) => {
                                        let synced_llt = self.ai_engine.set_enabled(enabled);
                                        self.config.ai_engine_balanced = enabled;
                                        let _ = self.config.save();
                                        let sync_hint = if synced_llt {
                                            " (sincronizat cu Legion Toolkit)"
                                        } else {
                                            ""
                                        };
                                        self.notify(
                                            if enabled {
                                                format!(
                                                    "AI Engine (Balanced) PORNIT — detectează jocurile pe AC{sync_hint}"
                                                )
                                            } else {
                                                format!(
                                                    "AI Engine (Balanced) OPRIT — SubMode resetat la 0{sync_hint}"
                                                )
                                            },
                                            false,
                                        );
                                    }
                                    DashboardAction::OpenCustomEditor => {
                                        self.show_custom_editor = true;
                                    }
                                    DashboardAction::SetFullSpeed(v) => {
                                        match self.hw.set_fan_full_speed(v) {
                                            Ok(actual) => {
                                                self.snap.gamezone_state.fan_full_speed = actual;
                                                if actual {
                                                    self.snap.gamezone_state.power_mode =
                                                        Some(PowerMode::Custom);
                                                    self.viewed_fan_mode = PowerMode::Custom;
                                                } else {
                                                    self.snap.gamezone_state.fan_cooling_boost = false;
                                                }
                                                self.notify(
                                                    if actual {
                                                        "Full Speed PORNIT"
                                                    } else {
                                                        "Full Speed oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Full Speed: {e}"), true)
                                            }
                                        }
                                    }
                                    DashboardAction::SetBatteryMode(m) => {
                                        match self.hw.set_battery_charge_mode(m) {
                                            Ok(()) => {
                                                self.snap.energy_state.battery_mode = Some(m);
                                                self.notify(
                                                    format!("Baterie -> {}", m.label()),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Baterie: {e}"), true)
                                            }
                                        }
                                    }
                                    DashboardAction::SetNightCharge(v) => {
                                        match self.hw.set_battery_night_charge(v) {
                                            Ok(()) => {
                                                self.snap.energy_state.night_charge_enabled =
                                                    Some(v);
                                                self.notify(
                                                    if v {
                                                        "Overnight Battery Charging PORNIT"
                                                    } else {
                                                        "Overnight Battery Charging oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare Overnight Charging: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    DashboardAction::KillAllDgpuApps => {
                                        self.kill_all_dgpu_apps();
                                    }
                                    DashboardAction::KillDgpuProcess { pid, name } => {
                                        self.kill_single_dgpu_app(pid, &name);
                                    }
                                    DashboardAction::RestartDgpu => {
                                        self.trigger_restart_dgpu(ctx);
                                    }
                                    DashboardAction::SaveDashboardLayout => {
                                        if let Err(e) = self.config.save() {
                                            self.notify(
                                                format!("Eroare salvare layout Dashboard: {e}"),
                                                true,
                                            );
                                        }
                                    }
                                    DashboardAction::SetRefreshRate(hz) => {
                                        match self.hw.set_refresh_rate(hz) {
                                            Ok(()) => {
                                                self.snap.display.current_hz = hz;
                                                self.notify(
                                                    format!("Refresh Rate -> {hz} Hz"),
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare Refresh Rate: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    DashboardAction::SetWinKeyLock(v) => {
                                        match self.hw.set_win_key_lock(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.win_key_locked = v;
                                                self.notify(
                                                    if v {
                                                        "Win Key BLOCAT"
                                                    } else {
                                                        "Win Key activ"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Win Key: {e}"), true)
                                            }
                                        }
                                    }
                                    DashboardAction::SetKeyboardBacklight(state) => {
                                        match self.hw.set_keyboard_backlight(state) {
                                            Ok(actual) => {
                                                self.snap.keyboard_backlight.state = Some(actual);
                                                self.notify(
                                                    format!(
                                                        "Lumină tastatură -> {}",
                                                        actual.label()
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Tastatură: {e}"), true)
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Tab::Fans => {
                            let mut actions = Vec::new();
                            let cool_active = self.cool_shutdown_state.read().is_some();
                            render_fans_tab(
                                ui,
                                &self.snap,
                                &tel_snapshot,
                                &mut self.viewed_fan_mode,
                                &mut self.fan_curve,
                                &self.config,
                                &mut self.new_preset_name,
                                cool_active,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    FanUiAction::ToggleCoolShutdown => {
                                        if self.cool_shutdown_state.read().is_some() {
                                            self.stop_cool_shutdown();
                                        } else {
                                            let mins = self.config.ui.cool_shutdown_minutes_clamped();
                                            self.trigger_cool_shutdown_for(mins);
                                        }
                                    }
                                    FanUiAction::SetCoolShutdownMinutes(m) => {
                                        self.set_cool_shutdown_minutes(m);
                                    }
                                    FanUiAction::StartCoolShutdownMinutes(m) => {
                                        self.trigger_cool_shutdown_for(m);
                                    }
                                    FanUiAction::SetFullSpeed(v) => {
                                        match self.hw.set_fan_full_speed(v) {
                                            Ok(actual) => {
                                                self.snap.gamezone_state.fan_full_speed = actual;
                                                if actual {
                                                    self.snap.gamezone_state.power_mode =
                                                        Some(PowerMode::Custom);
                                                    self.viewed_fan_mode = PowerMode::Custom;
                                                } else {
                                                    self.snap.gamezone_state.fan_cooling_boost =
                                                        false;
                                                }
                                                self.notify(
                                                    if actual {
                                                        "Full Speed PORNIT"
                                                    } else {
                                                        "Full Speed oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Full Speed: {e}"), true)
                                            }
                                        }
                                    }
                                    FanUiAction::SetFanCoolingBoost(v) => {
                                        match self.hw.set_fan_cooling_boost(v) {
                                            Ok(actual) => {
                                                self.snap.gamezone_state.fan_cooling_boost = actual;
                                                self.notify(
                                                    if actual {
                                                        "Max Boost (BIOS SetFanCooling) PORNIT"
                                                    } else {
                                                        "Max Boost (BIOS) oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Max Boost: {e}"), true)
                                            }
                                        }
                                    }
                                    FanUiAction::ApplyCurve(curve) => {
                                        let ladder = self.snap.bios_default_curve.rpm_points;
                                        match self.hw.apply_custom_fan_curve(&curve, &ladder) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.power_mode =
                                                    Some(PowerMode::Custom);
                                                self.snap.gamezone_state.fan_full_speed = false;
                                                self.snap.active_fan_curve = curve;
                                                self.notify(
                                                    "Curba de ventilatoare a fost aplicată în Custom Mode.",
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare aplicare curbă: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    FanUiAction::SavePreset { name, rpm } => {
                                        if let Some(existing) = self
                                            .config
                                            .custom_presets
                                            .iter_mut()
                                            .find(|p| p.name == name)
                                        {
                                            existing.fan_rpm = rpm;
                                        } else {
                                            self.config.custom_presets.push(CustomPreset {
                                                name: name.clone(),
                                                fan_rpm: rpm,
                                                power_limits: BTreeMap::new(),
                                            });
                                        }
                                        match self.config.save() {
                                            Ok(_) => {
                                                self.notify(format!("Preset '{name}' salvat."), false)
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare salvare config: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    FanUiAction::ResetToBiosDefault => {
                                        self.fan_curve = self.snap.bios_default_curve.clone();
                                        let ladder = self.snap.bios_default_curve.rpm_points;
                                        match self
                                            .hw
                                            .apply_custom_fan_curve(&self.fan_curve, &ladder)
                                        {
                                            Ok(()) => self.notify(
                                                "Curba a fost resetată la valorile implicite BIOS.",
                                                false,
                                            ),
                                            Err(e) => {
                                                self.notify(format!("Reset UI OK (WMI: {e})"), true)
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Tab::PowerLimits => {
                            let mut actions = Vec::new();
                            render_custom_limits_tab(
                                ui,
                                &self.snap,
                                live_on_ac,
                                &mut self.draft_limits,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    PowerLimitUiAction::ActivateCustomMode => {
                                        match self.hw.set_power_mode(PowerMode::Custom) {
                                            Ok(actual) => {
                                                self.snap.gamezone_state.power_mode = Some(actual);
                                                self.viewed_fan_mode = actual;
                                                self.notify(
                                                    format!("Power Mode -> {}", actual.label()),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Custom Mode: {e}"), true)
                                            }
                                        }
                                    }
                                    PowerLimitUiAction::ApplyLimit { spec, value } => {
                                        match self.hw.set_power_limit(&spec, value) {
                                            Ok(applied) => {
                                                self.snap.gamezone_state.power_mode =
                                                    Some(PowerMode::Custom);
                                                if let Some(s) = self
                                                    .snap
                                                    .power_limits
                                                    .iter_mut()
                                                    .find(|s| s.id == spec.id)
                                                {
                                                    s.current_value = applied;
                                                }
                                                self.notify(
                                                    format!(
                                                        "{} -> {}{}",
                                                        spec.name, applied, spec.unit
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare limită: {e}"), true)
                                            }
                                        }
                                    }
                                    PowerLimitUiAction::ApplyAll(batch) => {
                                        let mut ok_count = 0usize;
                                        let mut last_err = None;
                                        for (spec, val) in batch {
                                            match self.hw.set_power_limit(&spec, val) {
                                                Ok(applied) => {
                                                    ok_count += 1;
                                                    if let Some(s) = self
                                                        .snap
                                                        .power_limits
                                                        .iter_mut()
                                                        .find(|s| s.id == spec.id)
                                                    {
                                                        s.current_value = applied;
                                                    }
                                                }
                                                Err(e) => last_err = Some(e.to_string()),
                                            }
                                        }
                                        self.snap.gamezone_state.power_mode =
                                            Some(PowerMode::Custom);
                                        if let Some(err) = last_err {
                                            self.notify(
                                                format!("Aplicat {ok_count} limite; eroare: {err}"),
                                                true,
                                            );
                                        } else {
                                            self.notify(
                                                format!(
                                                    "Toate cele {ok_count} limite au fost aplicate."
                                                ),
                                                false,
                                            );
                                        }
                                    }
                                    PowerLimitUiAction::ResetDefaults => {
                                        let specs = self.snap.power_limits.clone();
                                        for spec in specs {
                                            let _ =
                                                self.hw.set_power_limit(&spec, spec.default_value);
                                        }
                                        self.refresh_hardware();
                                        self.notify(
                                            "Limitele au fost resetate la Default BIOS.",
                                            false,
                                        );
                                    }
                                }
                            }
                        }

                        Tab::Hardware => {
                            let mut actions = Vec::new();
                            let dgpu_busy = self.dgpu_restarting.load(Ordering::Acquire);
                            let gpu_switching = self.gpu_mode_switching.load(Ordering::Acquire);
                            render_hardware_tab(
                                ui,
                                &self.snap,
                                &tel_snapshot,
                                dgpu_busy,
                                gpu_switching,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    HardwareUiAction::SetBatteryMode(m) => {
                                        match self.hw.set_battery_charge_mode(m) {
                                            Ok(()) => {
                                                self.snap.energy_state.battery_mode = Some(m);
                                                self.notify(
                                                    format!("Baterie -> {}", m.label()),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Baterie: {e}"), true)
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetNightCharge(v) => {
                                        match self.hw.set_battery_night_charge(v) {
                                            Ok(()) => {
                                                self.snap.energy_state.night_charge_enabled =
                                                    Some(v);
                                                self.notify(
                                                    if v {
                                                        "Overnight Battery Charging PORNIT"
                                                    } else {
                                                        "Overnight Battery Charging oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare Overnight Charging: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    HardwareUiAction::SetFnLock(v) => {
                                        match self.hw.set_fn_lock(v) {
                                            Ok(()) => {
                                                self.snap.energy_state.fn_lock = Some(v);
                                                self.notify(
                                                    if v {
                                                        "Fn Lock PORNIT"
                                                    } else {
                                                        "Fn Lock oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Fn Lock: {e}"), true)
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetAlwaysOnUsb(m) => {
                                        match self.hw.set_always_on_usb(m) {
                                            Ok(()) => {
                                                self.snap.energy_state.always_on_usb = Some(m);
                                                self.notify(
                                                    format!("Always-On USB -> {}", m.label()),
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare Always-On USB: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    HardwareUiAction::SetWinKeyLock(v) => {
                                        match self.hw.set_win_key_lock(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.win_key_locked = v;
                                                self.notify(
                                                    if v {
                                                        "Win Key BLOCAT"
                                                    } else {
                                                        "Win Key activ"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Win Key: {e}"), true)
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetTouchpadLock(v) => {
                                        match self.hw.set_touchpad_lock(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.touchpad_locked = v;
                                                self.notify(
                                                    if v {
                                                        "Touchpad BLOCAT"
                                                    } else {
                                                        "Touchpad activ"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Touchpad: {e}"), true)
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetKeyboardBacklight(state) => {
                                        match self.hw.set_keyboard_backlight(state) {
                                            Ok(actual) => {
                                                self.snap.keyboard_backlight.state = Some(actual);
                                                self.notify(
                                                    format!(
                                                        "Iluminare tastatură -> {}",
                                                        actual.label()
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Iluminare: {e}"), true)
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetRefreshRate(hz) => {
                                        match self.hw.set_refresh_rate(hz) {
                                            Ok(()) => {
                                                self.snap.display.current_hz = hz;
                                                self.notify(
                                                    format!("Refresh Rate -> {hz} Hz"),
                                                    false,
                                                );
                                            }
                                            Err(e) => self.notify(
                                                format!("Eroare Refresh Rate: {e}"),
                                                true,
                                            ),
                                        }
                                    }
                                    HardwareUiAction::SetOverdrive(v) => {
                                        match self.hw.set_overdrive(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.overdrive = v;
                                                self.notify(
                                                    if v {
                                                        "Overdrive PORNIT"
                                                    } else {
                                                        "Overdrive oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Overdrive: {e}"), true)
                                            }
                                        }
                                    }
                                    HardwareUiAction::RequestGpuMode(target) => {
                                        let cur = self
                                            .snap
                                            .gamezone_state
                                            .gpu_mode
                                            .unwrap_or(GpuWorkingMode::Hybrid);
                                        if target.requires_reboot_from(cur) {
                                            self.pending_gpu_reboot_mode = Some(target);
                                        } else {
                                            self.trigger_gpu_mode_switch(target, ctx);
                                        }
                                    }
                                    HardwareUiAction::KillAllDgpuApps => {
                                        self.kill_all_dgpu_apps();
                                    }
                                    HardwareUiAction::KillDgpuProcess { pid, name } => {
                                        self.kill_single_dgpu_app(pid, &name);
                                    }
                                    HardwareUiAction::RestartDgpu => {
                                        self.trigger_restart_dgpu(ctx);
                                    }
                                }
                            }
                        }

                        Tab::Automation => {
                            let mut actions = Vec::new();
                            render_automation_tab(
                                ui,
                                &mut self.config,
                                self.autostart_mode,
                                &self.snap,
                                &self.diagnostic_text,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    AutomationUiAction::SaveConfig => match self.config.save() {
                                        Ok(_) => self.notify("Configurație salvată.", false),
                                        Err(e) => {
                                            self.notify(format!("Eroare salvare: {e}"), true)
                                        }
                                    },
                                    AutomationUiAction::SetAutostartMode(mode) => {
                                        match autostart::set_autostart_mode(mode) {
                                            Ok(()) => {
                                                self.autostart_mode = mode;
                                                self.notify(
                                                    format!("Startup Mode -> {}", mode.label()),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare Startup Mode: {e}"), true)
                                            }
                                        }
                                    }
                                    AutomationUiAction::TestRule { on_ac } => {
                                        if let Some(summary) =
                                            crate::automation::apply_power_source_rule(
                                                &self.config.automation,
                                                &self.hw,
                                                on_ac,
                                            )
                                        {
                                            self.refresh_hardware();
                                            if summary.errors.is_empty() {
                                                self.notify(
                                                    format!(
                                                        "Test [{}]: {}",
                                                        summary.trigger,
                                                        summary.actions.join(", ")
                                                    ),
                                                    false,
                                                );
                                            } else {
                                                self.notify(
                                                    format!(
                                                        "Test [{}] erori: {}",
                                                        summary.trigger,
                                                        summary.errors.join("; ")
                                                    ),
                                                    true,
                                                );
                                            }
                                        } else {
                                            self.notify("Regula selectată este dezactivată.", true);
                                        }
                                    }
                                    AutomationUiAction::RefreshDiagnostic => {
                                        self.refresh_hardware();
                                        self.diagnostic_text = self.hw.build_probe_report();
                                        self.notify("Raport diagnostic actualizat.", false);
                                    }
                                }
                            }
                        }
                    });
            });

        // Confirmation dialog for GPU MUX mode changes requiring reboot
        if let Some(target_mode) = self.pending_gpu_reboot_mode {
            egui::Window::new("Confirmare Schimbare Mod GPU (MUX)")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .max_width(420.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        draw_icon(ui, IconKind::Warning, 18.0, ACCENT_WARN);
                        ui.label(
                            RichText::new("Modificare hardware MUX (necesită restart)")
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Trecerea în '{}' modifică configurația MUX din BIOS și necesită repornirea Windows pentru a intra în efect.",
                            target_mode.label()
                        ))
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if icon_button(
                            ui,
                            IconKind::Check,
                            "Aplică (repornesc ulterior)",
                            Some(ACCENT_PERFORMANCE),
                            true,
                        )
                        .clicked()
                        {
                            match self.hw.set_gpu_mode(target_mode) {
                                Ok(actual) => {
                                    self.snap.gamezone_state.gpu_mode = Some(actual);
                                    self.notify(
                                        format!(
                                            "Mod GPU setat la '{}' — repornește Windows pentru aplicare.",
                                            actual.label()
                                        ),
                                        false,
                                    );
                                }
                                Err(e) => self.notify(format!("Eroare Mod GPU: {e}"), true),
                            }
                            self.pending_gpu_reboot_mode = None;
                        }
                        if ui.button("Anulează").clicked() {
                            self.pending_gpu_reboot_mode = None;
                        }
                    });
                });
        }

        // Quick Custom Mode Editor modal (opened from Custom card "Editează" button)
        if self.show_custom_editor {
            let mut open = self.show_custom_editor;
            let mut open_fans = false;
            let mut toggle_fs: Option<bool> = None;
            let mut apply_all = false;
            let mut reset_defaults = false;

            egui::Window::new("Configurare Mod Custom")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(560.0, 440.0))
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let fs = self.snap.gamezone_state.fan_full_speed;
                        let fs_enabled = live_on_ac || fs;
                        draw_icon(
                            ui,
                            IconKind::Fan,
                            14.0,
                            if fs { ACCENT_PERFORMANCE } else { ACCENT_QUIET },
                        );
                        ui.label(
                            RichText::new("Full Speed")
                                .size(12.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        if toggle_switch(ui, fs, fs_enabled).clicked() && fs_enabled {
                            toggle_fs = Some(!fs);
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(
                                ui,
                                IconKind::Fan,
                                "Editează Curba Ventilatoare",
                                Some(ACCENT_CUSTOM),
                                true,
                            )
                            .clicked()
                            {
                                open_fans = true;
                            }
                        });
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    if self.snap.power_limits.is_empty() {
                        ui.label(
                            RichText::new(
                                "Nu s-au detectat limite configurabile în LENOVO_CAPABILITY_DATA_01.",
                            )
                            .color(ACCENT_WARN),
                        );
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("custom_modal_limits")
                            .max_height(315.0)
                            .show(ui, |ui| {
                                for spec in &self.snap.power_limits {
                                    let entry = self
                                        .draft_limits
                                        .entry(spec.id)
                                        .or_insert(spec.current_value);
                                    let dirty = *entry != spec.current_value;
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&spec.name)
                                                .size(12.5)
                                                .strong()
                                                .color(TEXT_PRIMARY),
                                        );
                                        if dirty {
                                            status_badge(ui, "Modificat", ACCENT_QUIET);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "Curent {}{}  ·  Def {}{}",
                                                        spec.current_value,
                                                        spec.unit,
                                                        spec.default_value,
                                                        spec.unit
                                                    ))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(TEXT_MUTED),
                                                );
                                            },
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        let mut val = *entry;
                                        let slider = egui::Slider::new(&mut val, spec.min..=spec.max)
                                            .step_by(spec.step.max(1) as f64)
                                            .suffix(spec.unit);
                                        if ui.add_enabled(live_on_ac, slider).changed() {
                                            *entry = spec.snap_value(val);
                                        }
                                        ui.label(
                                            RichText::new(format!(
                                                "[{}..{} {}]",
                                                spec.min, spec.max, spec.unit
                                            ))
                                            .monospace()
                                            .size(10.5)
                                            .color(TEXT_MUTED),
                                        );
                                    });
                                    ui.add_space(4.0);
                                }
                            });

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if icon_button(
                                ui,
                                IconKind::Check,
                                "Aplică Toate Limitele",
                                Some(ACCENT_CUSTOM),
                                live_on_ac,
                            )
                            .clicked()
                            {
                                apply_all = true;
                            }
                            if icon_button(
                                ui,
                                IconKind::Reset,
                                "Reset Default BIOS",
                                None,
                                live_on_ac,
                            )
                            .clicked()
                            {
                                reset_defaults = true;
                            }
                        });
                    }
                });

            self.show_custom_editor = open;
            if open_fans {
                self.show_custom_editor = false;
                self.viewed_fan_mode = PowerMode::Custom;
                self.tab = Tab::Fans;
            }
            if let Some(v) = toggle_fs {
                match self.hw.set_fan_full_speed(v) {
                    Ok(actual) => {
                        self.snap.gamezone_state.fan_full_speed = actual;
                        if actual {
                            self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
                            self.viewed_fan_mode = PowerMode::Custom;
                        } else {
                            self.snap.gamezone_state.fan_cooling_boost = false;
                        }
                        self.notify(
                            if actual {
                                "Full Speed PORNIT"
                            } else {
                                "Full Speed oprit"
                            },
                            false,
                        );
                    }
                    Err(e) => self.notify(format!("Eroare Full Speed: {e}"), true),
                }
            }
            if apply_all {
                let specs = self.snap.power_limits.clone();
                let mut ok_count = 0usize;
                let mut last_err = None;
                for spec in specs {
                    let val = self
                        .draft_limits
                        .get(&spec.id)
                        .copied()
                        .unwrap_or(spec.current_value);
                    match self.hw.set_power_limit(&spec, val) {
                        Ok(applied) => {
                            ok_count += 1;
                            if let Some(s) =
                                self.snap.power_limits.iter_mut().find(|s| s.id == spec.id)
                            {
                                s.current_value = applied;
                            }
                        }
                        Err(e) => last_err = Some(e.to_string()),
                    }
                }
                self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
                if let Some(err) = last_err {
                    self.notify(format!("Aplicat {ok_count} limite; eroare: {err}"), true);
                } else {
                    self.notify(format!("Toate cele {ok_count} limite au fost aplicate."), false);
                }
            }
            if reset_defaults {
                let specs = self.snap.power_limits.clone();
                for spec in specs {
                    self.draft_limits.insert(spec.id, spec.default_value);
                    let _ = self.hw.set_power_limit(&spec, spec.default_value);
                }
                self.refresh_hardware();
                self.notify("Limitele au fost resetate la Default BIOS.", false);
            }
        }

        // Full Device Specifications Popup Window (opened by clicking top-left device header)
        if self.show_specs_modal {
            let mut open = self.show_specs_modal;
            let mut reload_specs = false;

            egui::Window::new("Specificații Sistem — Lenovo LOQ 15APH8")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(Vec2::new(580.0, 480.0))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
                        ui.label(
                            RichText::new("Informații hardware citite nativ din Windows CIM / NVML")
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, IconKind::Refresh, "Reîncarcă", None, true).clicked()
                            {
                                reload_specs = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    if let Some(ref specs) = self.system_specs {
                        egui::ScrollArea::vertical()
                            .id_salt("specs_modal_scroll")
                            .max_height(415.0)
                            .show(ui, |ui| {
                                specs_section(ui, IconKind::Info, "Dispozitiv & BIOS", |ui| {
                                    spec_row(
                                        ui,
                                        "Model",
                                        &format!(
                                            "{} {} ({})",
                                            specs.vendor, specs.model_name, specs.product_code
                                        ),
                                    );
                                    if !specs.serial_number.is_empty() {
                                        spec_row(ui, "Serial", &specs.serial_number);
                                    }
                                    let bios_str = if specs.bios_date.is_empty() {
                                        specs.bios_version.clone()
                                    } else {
                                        format!("{} ({})", specs.bios_version, specs.bios_date)
                                    };
                                    spec_row(ui, "BIOS", &bios_str);
                                    spec_row(
                                        ui,
                                        "Sistem OS",
                                        &format!("{} (Build {})", specs.os_caption, specs.os_build),
                                    );
                                });

                                ui.add_space(8.0);
                                specs_section(ui, IconKind::Hardware, "Procesor (CPU)", |ui| {
                                    spec_row(ui, "Model", &specs.cpu_name);
                                    spec_row(
                                        ui,
                                        "Configurație",
                                        &format!(
                                            "{} nuclee / {} fire  ·  Base {} MHz",
                                            specs.cpu_cores, specs.cpu_threads, specs.cpu_max_mhz
                                        ),
                                    );
                                });

                                ui.add_space(8.0);
                                specs_section(ui, IconKind::Monitor, "Plăci Video (GPU) & Ecran", |ui| {
                                    for (idx, gpu) in specs.gpus.iter().enumerate() {
                                        let mut detail = gpu.name.clone();
                                        if gpu.name.contains("NVIDIA") {
                                            if let Some(total_mb) = tel_snapshot.latest.dgpu.vram_total_mb {
                                                detail.push_str(&format!(
                                                    " ({:.0} GB VRAM)",
                                                    total_mb as f32 / 1024.0
                                                ));
                                            }
                                        } else if let Some(vram) = gpu.vram_gb {
                                            detail.push_str(&format!(" ({vram:.1} GB)"));
                                        }
                                        if !gpu.driver_version.is_empty() {
                                            detail.push_str(&format!(" · drv {}", gpu.driver_version));
                                        }
                                        spec_row(ui, &format!("GPU #{}", idx + 1), &detail);
                                    }
                                    let rates: Vec<String> = self
                                        .snap
                                        .display
                                        .supported_rates
                                        .iter()
                                        .map(|r| format!("{r}"))
                                        .collect();
                                    spec_row(
                                        ui,
                                        "Display",
                                        &format!(
                                            "{}x{} @ {} Hz (suportat: {} Hz)",
                                            self.snap.display.width,
                                            self.snap.display.height,
                                            self.snap.display.current_hz,
                                            rates.join("/")
                                        ),
                                    );
                                });

                                ui.add_space(8.0);
                                specs_section(ui, IconKind::Memory, "Memorie (RAM)", |ui| {
                                    let total = if specs.ram_total_gb > 0.0 {
                                        specs.ram_total_gb
                                    } else {
                                        tel_snapshot.latest.ram_total_gb
                                    };
                                    spec_row(
                                        ui,
                                        "Total instalat",
                                        &format!(
                                            "{total:.0} GB ({} module) · utilizat {:.1} GB",
                                            specs.ram_modules.len(),
                                            tel_snapshot.latest.ram_used_gb
                                        ),
                                    );
                                    for (idx, m) in specs.ram_modules.iter().enumerate() {
                                        spec_row(
                                            ui,
                                            &format!("Slot #{}", idx + 1),
                                            &format!(
                                                "{:.0} GB {} @ {} MHz ({})",
                                                m.capacity_gb,
                                                m.manufacturer,
                                                m.speed_mhz,
                                                m.part_number
                                            ),
                                        );
                                    }
                                });

                                ui.add_space(8.0);
                                specs_section(ui, IconKind::Disk, "Stocare (SSD / Partiții)", |ui| {
                                    for (idx, d) in specs.disks.iter().enumerate() {
                                        let temp_s = tel_snapshot
                                            .latest
                                            .disk
                                            .temp_c
                                            .or(specs.disk_temp_c)
                                            .map(|t| format!(" · {t} °C"))
                                            .unwrap_or_default();
                                        spec_row(
                                            ui,
                                            &format!("Disk #{}", idx + 1),
                                            &format!(
                                                "{} ({:.0} GB, {}){temp_s}",
                                                d.model, d.size_gb, d.interface
                                            ),
                                        );
                                    }
                                    for p in &specs.partitions {
                                        spec_row(ui, "Partiție", p);
                                    }
                                });

                                ui.add_space(8.0);
                                specs_section(ui, IconKind::Battery, "Baterie & Rețea", |ui| {
                                    let bat = &tel_snapshot.latest.battery;
                                    let bat_cap = match (
                                        bat.full_charge_capacity_mwh,
                                        bat.design_capacity_mwh,
                                        bat.health_percent,
                                    ) {
                                        (Some(f), Some(d), Some(h)) => {
                                            format!("{f} / {d} mWh (Health {h:.1}%)")
                                        }
                                        _ => format!("{}%", bat.percent),
                                    };
                                    spec_row(ui, "Baterie", &bat_cap);
                                    for (idx, nic) in specs.network_adapters.iter().enumerate() {
                                        spec_row(ui, &format!("Rețea #{}", idx + 1), nic);
                                    }
                                });
                            });
                    }
                });

            self.show_specs_modal = open;
            if reload_specs {
                self.system_specs = Some(self.hw.read_system_specs());
            }
        }

        // Floating Bottom-Right Status Toast Overlay (non-disruptive, zero layout shift)
        if let Some((ref msg, is_err, ts)) = self.status_toast.clone() {
            let elapsed = ts.elapsed();
            let total = Duration::from_millis(4500);
            if elapsed < total {
                let remaining = total.saturating_sub(elapsed);
                ctx.request_repaint_after(remaining.min(Duration::from_millis(200)));

                let color = if is_err { ACCENT_PERFORMANCE } else { ACCENT_OK };
                let icon = if is_err {
                    IconKind::Warning
                } else {
                    IconKind::Check
                };
                let mut dismiss = false;

                egui::Area::new(egui::Id::new("loq_bottom_right_toast"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-18.0, -18.0))
                    .order(egui::Order::Foreground)
                    .interactable(true)
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(BG_CARD)
                            .stroke(Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 165),
                            ))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(12, 9))
                            .shadow(egui::Shadow {
                                offset: [0, 6],
                                blur: 18,
                                spread: 0,
                                color: Color32::from_black_alpha(130),
                            })
                            .show(ui, |ui| {
                                ui.set_max_width(360.0);
                                ui.horizontal(|ui| {
                                    draw_icon(ui, icon, 15.0, color);
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(msg)
                                            .size(12.5)
                                            .color(TEXT_PRIMARY),
                                    );
                                    ui.add_space(6.0);
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("×").size(13.0).color(TEXT_MUTED),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        dismiss = true;
                                    }
                                });
                            });
                    });

                if dismiss {
                    self.status_toast = None;
                }
            } else {
                self.status_toast = None;
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

fn specs_section(ui: &mut Ui, icon: IconKind, title: &str, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, icon, 14.0, ACCENT_QUIET);
                ui.label(
                    RichText::new(title)
                        .size(12.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });
            ui.add_space(5.0);
            body(ui);
        });
}

fn spec_row(ui: &mut Ui, key: &str, val: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.add_sized(
            Vec2::new(98.0, 16.0),
            egui::Label::new(RichText::new(key).size(11.5).color(TEXT_MUTED)),
        );
        ui.label(
            RichText::new(val)
                .monospace()
                .size(11.5)
                .color(TEXT_PRIMARY),
        );
    });
}

/// Exact Lenovo Legion Toolkit `HybridModeFeature.EnsureDGPUEjectedIfNeededAsync` parity:
/// retries up to 5 times every 5s calling `NotifyDGPUStatus` while in `Hybrid-iGPU Only`
/// until Windows cleanly ejects the dGPU PCIe device (releasing NVML pause afterwards).
#[allow(clippy::too_many_arguments)]
fn spawn_ensure_dgpu_ejected(
    hw: Arc<HardwareController>,
    eject_gen: Arc<AtomicU64>,
    my_gen: u64,
    nvml_paused: Arc<AtomicBool>,
    force_refresh: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    toast_tx: Sender<(String, bool)>,
    ctx: egui::Context,
    report_outcome: bool,
) {
    let _ = std::thread::Builder::new()
        .name("loq-dgpu-eject".into())
        .spawn(move || {
            nvml_paused.store(true, Ordering::Release);
            let mut ejected = !crate::hardware::dgpu::is_dgpu_display_interface_available();

            if ejected {
                let _ = hw.notify_dgpu_status();
            } else {
                const MAX_RETRIES: usize = 5;
                for retry in 1..=MAX_RETRIES {
                    for _ in 0..25 {
                        if stop_flag.load(Ordering::Relaxed)
                            || eject_gen.load(Ordering::Acquire) != my_gen
                        {
                            nvml_paused.store(false, Ordering::Release);
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }

                    if hw.get_gpu_mode_live().ok().flatten() != Some(GpuWorkingMode::HybridIGpuOnly)
                    {
                        break;
                    }

                    if !crate::hardware::dgpu::is_dgpu_display_interface_available() {
                        let _ = hw.notify_dgpu_status();
                        ejected = true;
                        break;
                    }

                    tracing::info!(
                        "EnsureDGPUEjected retry {retry}/{MAX_RETRIES}: calling NotifyDGPUStatus"
                    );
                    let _ = hw.notify_dgpu_status();
                }

                if !ejected && !crate::hardware::dgpu::is_dgpu_display_interface_available() {
                    let _ = hw.notify_dgpu_status();
                    ejected = true;
                }
            }

            if eject_gen.load(Ordering::Acquire) == my_gen {
                nvml_paused.store(false, Ordering::Release);
                force_refresh.store(true, Ordering::Release);
                if report_outcome {
                    if ejected {
                        let _ = toast_tx.send((
                            "dGPU deconectat complet (Hybrid-iGPU Only · 0 W).".into(),
                            false,
                        ));
                    } else {
                        let _ = toast_tx.send((
                            "Hybrid-iGPU Only setat în BIOS, dar o aplicație (ex. NVIDIA Overlay) sau un monitor extern împiedică deconectarea dGPU.".into(),
                            true,
                        ));
                    }
                    ctx.request_repaint();
                }
            }
        });
}

/// Exact Lenovo Legion Toolkit `AbstractDGPUNotify.NotifyLaterIfNeededAsync` parity:
/// waits 5 seconds and sends `NotifyDGPUStatus(is_available)` so BIOS/EC stays synchronized
/// after Hybrid / Hybrid-Auto transitions or AC/DC power source changes.
fn spawn_notify_dgpu_later(
    hw: Arc<HardwareController>,
    eject_gen: Arc<AtomicU64>,
    my_gen: u64,
    force_refresh: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("loq-dgpu-notify-later".into())
        .spawn(move || {
            for _ in 0..25 {
                if stop_flag.load(Ordering::Relaxed)
                    || eject_gen.load(Ordering::Acquire) != my_gen
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if let Ok(avail) = hw.notify_dgpu_status() {
                tracing::info!("NotifyLaterIfNeeded -> NotifyDGPUStatus({avail})");
            }
            force_refresh.store(true, Ordering::Release);
        });
}
