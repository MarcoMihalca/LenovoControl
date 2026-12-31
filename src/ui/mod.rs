pub mod automation_tab;
pub mod battery_tab;
pub mod custom_limits;
pub mod dashboard;
pub mod fans;
pub mod hardware_tab;
pub mod icons;
pub mod motion;
pub mod settings_tab;
pub mod theme;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2, ViewportCommand,
};
use parking_lot::{Mutex, RwLock};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SetClassLongPtrW, GCLP_HBRBACKGROUND, WM_NULL};

use crate::automation::ai_engine::{self, AiEngineHandle};
use crate::automation::autostart::{self, AutostartMode};
use crate::automation::smart_fn_lock::{self, SmartFnLockHandle};
use crate::automation::{AutomationCapabilities, AutomationSummary};
use crate::config::{AppConfig, AutomationConfig, CustomPreset};
use crate::config_io;
use crate::hardware::compatibility::SupportTier;
use crate::hardware::events::{spawn_event_watchers, HardwareEvent};
use crate::hardware::fan::{FanCurve, FanTableEncoding};
use crate::hardware::gamezone::{GpuWorkingMode, PowerMode};
use crate::hardware::power_limits::{BiosModePresets, PowerLimitSpec};
use crate::hardware::services::{self, ManagedServiceId, ServiceStatus};
use crate::hardware::specs::SystemSpecs;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::{relaunch_as_admin, FullHardwareSnapshot, HardwareController};
use crate::i18n::{is_ro, set_language, tr, tr_plural, Language};
use crate::tray::{
    cancel_cool_shutdown, cloak_window_for_hidden_startup, find_main_window_hwnd,
    hide_window_cloaked, is_window_iconic, is_window_shown_on_os, request_repaint_if_active,
    show_window_on_gui_thread, spawn_tray_thread, start_cool_shutdown, uncloak_window_for_show,
    CoolShutdownState, TrayCommand, TraySpawnConfig, TrayUiNotification,
};
use crate::ui::automation_tab::{render_automation_tab, AutomationUiAction};
use crate::ui::battery_tab::{render_battery_tab, BatteryUiAction};
use crate::ui::custom_limits::{
    count_dirty_limits, render_custom_limits_view, render_custom_mode_footer_bar,
    render_custom_mode_header, render_custom_profiles_view, CustomModeSection, PowerLimitUiAction,
};
use crate::ui::dashboard::{render_dashboard, DashboardAction};
use crate::ui::fans::{
    cool_shutdown_context_menu, render_fans_content, CoolShutdownMenuChoice, FanUiAction,
};
use crate::ui::hardware_tab::{render_hardware_tab, HardwareUiAction};
use crate::ui::icons::{draw_icon, paint_icon, IconKind};
use crate::ui::settings_tab::{
    format_mb, render_settings_tab, PendingConfigImport, ServicesViewState, SettingsUiAction,
    PENDING_CONFIG_IMPORT_TTL,
};
use crate::ui::theme::{
    apply_lenovo_theme, close_icon_button, font_semibold, icon_button, meter_bar, mode_color,
    optical_galley_y, status_badge, strong_text, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET,
    ACCENT_WARN, BG_ACTIVE, BG_CANVAS, BG_CARD, BG_HOVER, BG_SIDEBAR, BG_WELL, BORDER_STRONG,
    BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::updater::{self, ReleaseInfo, UpdateState};

/// Reference-counted RAII guard that pauses telemetry NVML polling while any dGPU mode switch,
/// PCIe eject retry loop, or SetupAPI dGPU restart is in flight.
struct NvmlPauseGuard {
    counter: Arc<AtomicUsize>,
    force_refresh: Arc<AtomicBool>,
}

impl NvmlPauseGuard {
    fn acquire(counter: Arc<AtomicUsize>, force_refresh: Arc<AtomicBool>) -> Self {
        let guard = Self::acquire_deferred(counter, force_refresh);
        guard.wait_idle();
        guard
    }

    fn acquire_deferred(counter: Arc<AtomicUsize>, force_refresh: Arc<AtomicBool>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        force_refresh.store(true, Ordering::Release);
        Self {
            counter,
            force_refresh,
        }
    }

    fn wait_idle(&self) {
        if !crate::hardware::telemetry::wait_for_nvml_idle(Duration::from_secs(3)) {
            tracing::warn!("Timed out waiting for telemetry NVML poll to release handle");
        }
    }
}

/// Translates common low-level WMI/IOCTL/AC/Admin errors into plain EN/RO user guidance
/// while keeping the raw technical error logged for Diagnostics.
fn friendly_hw_error(raw: &str) -> String {
    let low = raw.to_ascii_lowercase();
    let mapped = if low.contains("requires ac") || low.contains("necesită alimentare") {
        Some(tr(
            "Plug in the AC charger to use this control.",
            "Conectează încărcătorul AC pentru a folosi acest control.",
        ))
    } else if low.contains("access is denied")
        || low.contains("0x80070005")
        || low.contains("e_accessdenied")
        || low.contains("administrator")
    {
        Some(tr(
            "Administrator privileges are required. Use Restart as Admin above.",
            "Sunt necesare drepturi de Administrator. Folosește Repornește ca Admin de sus.",
        ))
    } else if low.contains("energydrv")
        || low.contains("acpivpc")
        || low.contains("error_file_not_found")
        || low.contains("0x80070002")
    {
        Some(tr(
            "Lenovo Energy Management driver (EnergyDrv) was not found. Reinstall Lenovo Energy Management and restart.",
            "Driverul Lenovo Energy Management (EnergyDrv) nu a fost găsit. Reinstalează Lenovo Energy Management și repornește.",
        ))
    } else if low.contains("busy") || low.contains("in use") || low.contains("0x80070020") {
        Some(tr(
            "Hardware interface is busy. Close conflicting apps (e.g. Vantage / Toolkit) and try again.",
            "Interfața hardware este ocupată. Închide aplicațiile concurente (ex. Vantage / Toolkit) și reîncearcă.",
        ))
    } else if low.contains("unsupported rate") || low.contains("refresh rate") && low.contains("not supported") {
        Some(tr(
            "This refresh rate is not supported by the active display mode.",
            "Această rată de refresh nu este suportată de modul curent al ecranului.",
        ))
    } else if low.contains("wmi") || low.contains("0x800410") || low.contains("rpc") {
        Some(tr(
            "Firmware interface did not respond. Refresh hardware state or check Diagnostics in Settings.",
            "Interfața firmware nu a răspuns. Reîmprospătează starea hardware sau verifică Diagnostic în Setări.",
        ))
    } else {
        None
    };
    if let Some(msg) = mapped {
        tracing::warn!("Raw hardware error: {raw}");
        msg.to_string()
    } else {
        raw.to_string()
    }
}

impl Drop for NvmlPauseGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
        self.force_refresh.store(true, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
struct StatusToast {
    message: String,
    is_err: bool,
    remaining: Duration,
    created_at: Instant,
    last_tick: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Fans,
    Battery,
    Hardware,
    Automation,
    Settings,
}

enum ServicesEvent {
    Refreshed(Result<Vec<ServiceStatus>, String>),
    Toggled {
        id: ManagedServiceId,
        result: Result<ServiceStatus, String>,
    },
}

enum UiHardwareNotification {
    Raw(HardwareEvent),
    PowerSourceHandled {
        on_ac: bool,
        summary: Option<AutomationSummary>,
        fallback_mode: Option<PowerMode>,
    },
}

pub struct LenovoControlApp {
    tab: Tab,
    last_rendered_tab: Tab,
    tab_changed_at: Instant,
    hw: Arc<HardwareController>,
    snap: FullHardwareSnapshot,
    telemetry: Arc<RwLock<TelemetryStore>>,
    cached_telemetry: TelemetryStore,
    cached_telemetry_gen: u64,
    telemetry_interval_ms: Arc<AtomicU64>,
    dgpu_force_refresh: Arc<AtomicBool>,
    dgpu_nvml_paused: Arc<AtomicUsize>,
    dgpu_restarting: Arc<AtomicBool>,
    gpu_mode_switching: Arc<AtomicBool>,
    dgpu_eject_gen: Arc<AtomicU64>,
    dgpu_action_tx: Sender<(String, bool)>,
    dgpu_action_rx: Receiver<(String, bool)>,
    gpu_mode_tx: Sender<GpuWorkingMode>,
    gpu_mode_rx: Receiver<GpuWorkingMode>,
    event_rx: Receiver<UiHardwareNotification>,
    shared_automation_cfg: Arc<RwLock<AutomationConfig>>,
    shared_automation_caps: Arc<RwLock<AutomationCapabilities>>,
    tray_rx: Receiver<TrayUiNotification>,
    tray_cmd_tx: Sender<TrayCommand>,
    tray_wake_hwnd: Arc<Mutex<isize>>,
    tray_thread: Option<std::thread::JoinHandle<()>>,
    refresh_tx: Sender<FullHardwareSnapshot>,
    refresh_rx: Receiver<FullHardwareSnapshot>,
    refresh_in_flight: Arc<AtomicBool>,
    specs_tx: Sender<SystemSpecs>,
    specs_rx: Receiver<SystemSpecs>,
    specs_loading: Arc<AtomicBool>,
    diag_tx: Sender<String>,
    diag_rx: Receiver<String>,
    diag_loading: Arc<AtomicBool>,
    update_tx: Sender<(u64, UpdateState, bool)>,
    update_rx: Receiver<(u64, UpdateState, bool)>,
    update_gen: u64,
    update_cancel: Arc<AtomicBool>,
    update_state: UpdateState,
    update_banner_dismissed: bool,
    has_uninstaller: bool,
    pending_config_import: Option<PendingConfigImport>,
    services_state: ServicesViewState,
    services_tx: Sender<ServicesEvent>,
    services_rx: Receiver<ServicesEvent>,
    diag_expanded: bool,
    dark_surface_applied: bool,
    shared_power_mode: Arc<RwLock<Option<PowerMode>>>,
    cool_shutdown_state: Arc<RwLock<Option<CoolShutdownState>>>,
    cool_shutdown_default_mins: Arc<AtomicU64>,
    ai_engine: AiEngineHandle,
    smart_fn_lock: SmartFnLockHandle,
    stop_flag: Arc<AtomicBool>,
    config: AppConfig,
    autostart_mode: AutostartMode,
    window_visible: Arc<AtomicBool>,
    display_on: Arc<AtomicBool>,
    system_suspended: Arc<AtomicBool>,
    allow_close: bool,
    quit_requested_at: Option<Instant>,
    viewed_fan_mode: PowerMode,
    fan_curve: FanCurve,
    new_preset_name: String,
    draft_limits: BTreeMap<u32, u32>,
    last_applied_custom_limits: Vec<(u32, u32)>,
    full_speed_prev_mode: Option<PowerMode>,
    full_speed_saved_custom_limits: Vec<(PowerLimitSpec, u32)>,
    diagnostic_text: String,
    pending_gpu_reboot_mode: Option<GpuWorkingMode>,
    custom_mode_section: CustomModeSection,
    customize_dashboard: bool,
    show_specs_modal: bool,
    prev_any_modal: bool,
    modal_needs_initial_focus: bool,
    last_modal_trigger_id: Option<egui::Id>,
    reveal_serial: bool,
    compat_banner_dismissed: bool,
    scroll_to_dc_rule: bool,
    system_specs: Option<SystemSpecs>,
    status_toast: Option<StatusToast>,
}

impl LenovoControlApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        hw: Arc<HardwareController>,
        telemetry: Arc<RwLock<TelemetryStore>>,
        telemetry_interval_ms: Arc<AtomicU64>,
        window_visible: Arc<AtomicBool>,
        display_on: Arc<AtomicBool>,
        system_suspended: Arc<AtomicBool>,
        dgpu_force_refresh: Arc<AtomicBool>,
        dgpu_nvml_paused: Arc<AtomicUsize>,
        stop_flag: Arc<AtomicBool>,
        start_minimized: bool,
    ) -> Self {
        apply_lenovo_theme(&cc.egui_ctx);

        let mut config = AppConfig::load_or_default();
        set_language(config.ui.language);
        config.ui.ensure_all_cards();
        // Sync initial AI Engine preference with Lenovo Legion Toolkit's balancemode.json if installed
        if let Some(llt_ai) = ai_engine::read_llt_ai_mode() {
            config.ai_engine_balanced = llt_ai;
        }
        let mut snap = hw.refresh_all();

        // 1. Apply matching AC / Battery automation rule on startup (LLT RunOnStartup parity)
        let mut startup_hw_changed = false;
        if config.automation.enabled && config.automation.run_on_startup {
            if let Some(summary) = crate::automation::apply_power_source_rule(
                &config.automation,
                &hw,
                &snap,
                snap.on_ac,
            ) {
                if !summary.actions.is_empty() {
                    startup_hw_changed = true;
                }
                tracing::info!(
                    "Startup automation [{}]: actions={:?} errors={:?}",
                    summary.trigger,
                    summary.actions,
                    summary.errors
                );
            }
        }

        // 2. Apply explicit Startup Power Mode override (if configured and allowed on current AC/DC)
        if let Some(startup_mode) = config.ui.startup_power_mode {
            if let Ok(actual) = hw.set_power_mode(startup_mode) {
                snap.gamezone_state.power_mode = Some(actual);
                startup_hw_changed = true;
            }
        }

        if startup_hw_changed {
            snap = hw.refresh_all();
        }

        // 3. Battery guard: if BIOS WMI GetSmartFanMode() is still stuck on an AC-only mode
        //    (Custom/Performance) after booting on battery (e.g. following Cool Shutdown on AC),
        //    explicitly switch firmware & UI to a battery-safe mode.
        if let Some(fallback_mode) = crate::automation::resolve_battery_fallback_power_mode(
            snap.gamezone_state.power_mode,
            snap.on_ac,
            config.automation.on_battery.power_mode,
        ) {
            if let Ok(res) = hw.set_power_mode_detailed(fallback_mode) {
                tracing::info!(
                    "Battery startup guard: BIOS reported {:?} on DC -> switched to {:?}",
                    snap.gamezone_state.power_mode,
                    res.mode
                );
                snap.gamezone_state.power_mode = Some(res.mode);
                snap.gamezone_state.fan_full_speed = res.fan_full_speed;
            }
        }

        // Spawn event watchers AFTER startup automation completes so initial mode changes never
        // emit a spurious "Fn+Q detectat" toast on launch.
        let (raw_evt_tx, raw_evt_rx) = unbounded();
        let _evt_handles = spawn_event_watchers(
            raw_evt_tx,
            cc.egui_ctx.clone(),
            Arc::clone(&window_visible),
            Arc::clone(&display_on),
            Arc::clone(&system_suspended),
            Arc::clone(&stop_flag),
        );

        let shared_power_mode = Arc::new(RwLock::new(snap.gamezone_state.power_mode));
        let shared_automation_cfg = Arc::new(RwLock::new(config.automation.clone()));
        let shared_automation_caps = Arc::new(RwLock::new(AutomationCapabilities::from_snapshot(
            &snap,
        )));
        let cool_shutdown_state = Arc::new(RwLock::new(None));
        let cool_shutdown_default_mins =
            Arc::new(AtomicU64::new(config.ui.cool_shutdown_minutes_clamped()));
        let ai_engine = ai_engine::spawn_ai_engine(
            Arc::clone(&hw),
            Arc::clone(&shared_power_mode),
            Arc::clone(&system_suspended),
            Arc::clone(&stop_flag),
            snap.gamezone_caps.ai_mode_supported,
            config.ai_engine_balanced,
            snap.gamezone_state.intelligent_submode,
        );
        let smart_fn_lock =
            smart_fn_lock::spawn_smart_fn_lock(config.smart_fn_lock, Arc::clone(&stop_flag));
        ai_engine.set_custom_mode_enabled(config.ai_engine_custom_mode);
        window_visible.store(!start_minimized, Ordering::SeqCst);
        let (tray_tx, tray_rx) = unbounded();
        let (tray_cmd_tx, tray_cmd_rx) = unbounded();
        let tray_wake_hwnd = Arc::new(Mutex::new(0isize));
        let resume_gen = Arc::new(AtomicU64::new(0));
        let (refresh_tx, refresh_rx) = unbounded();
        let refresh_in_flight = Arc::new(AtomicBool::new(false));
        let (specs_tx, specs_rx) = unbounded();
        let specs_loading = Arc::new(AtomicBool::new(false));
        let (diag_tx, diag_rx) = unbounded();
        let diag_loading = Arc::new(AtomicBool::new(false));
        let (update_tx, update_rx) = unbounded();
        let (services_tx, services_rx) = unbounded();
        let has_uninstaller = updater::installed_uninstaller_path().is_some();
        // Silent background update check at startup (2s delay so launch stays instant; offline errors stay quiet)
        {
            let tx_upd = update_tx.clone();
            let ctx_upd = cc.egui_ctx.clone();
            let vis_upd = Arc::clone(&window_visible);
            let disp_upd = Arc::clone(&display_on);
            let susp_upd = Arc::clone(&system_suspended);
            let stop_upd = Arc::clone(&stop_flag);
            if let Err(err) = std::thread::Builder::new()
                .name("lenovo-update-check-startup".into())
                .spawn(move || {
                    for _ in 0..8 {
                        if stop_upd.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }
                    if let Ok(Some(info)) = updater::check_latest_release() {
                        let _ = tx_upd.send((0, UpdateState::Available(info), false));
                        request_repaint_if_active(&ctx_upd, &vis_upd, &disp_upd, &susp_upd);
                    }
                })
            {
                tracing::warn!("Failed to spawn startup update check thread: {err}");
            }
        }
        let dgpu_restarting = Arc::new(AtomicBool::new(false));
        let gpu_mode_switching = Arc::new(AtomicBool::new(false));
        let dgpu_eject_gen = Arc::new(AtomicU64::new(0));
        let (dgpu_action_tx, dgpu_action_rx) = unbounded();
        let (gpu_mode_tx, gpu_mode_rx) = unbounded();

        // Dedicated background automation dispatcher: processes AC/DC automation rules,
        // battery-safe power mode fallback, dGPU eject/notify, and Fn+Q AI Engine sync
        // immediately — even while the eframe UI window is hidden in the system tray!
        let (ui_evt_tx, event_rx) = unbounded();
        {
            let hw_bg = Arc::clone(&hw);
            let cfg_bg = Arc::clone(&shared_automation_cfg);
            let caps_bg = Arc::clone(&shared_automation_caps);
            let power_mode_bg = Arc::clone(&shared_power_mode);
            let ai_bg = ai_engine.clone();
            let eject_gen_bg = Arc::clone(&dgpu_eject_gen);
            let nvml_paused_bg = Arc::clone(&dgpu_nvml_paused);
            let force_refresh_bg = Arc::clone(&dgpu_force_refresh);
            let dgpu_action_bg = dgpu_action_tx.clone();
            let stop_bg = Arc::clone(&stop_flag);
            let vis_bg = Arc::clone(&window_visible);
            let disp_bg = Arc::clone(&display_on);
            let susp_bg = Arc::clone(&system_suspended);
            let ctx_bg = cc.egui_ctx.clone();
            if let Err(err) = std::thread::Builder::new()
                .name("lenovo-automation-worker".into())
                .spawn(move || {
                    while !stop_bg.load(Ordering::Relaxed) {
                        match raw_evt_rx.recv_timeout(Duration::from_millis(250)) {
                            Ok(HardwareEvent::PowerSourceChanged { on_ac }) => {
                                ai_bg.notify_state_changed();
                                let caps = caps_bg.read().clone();
                                let cfg = cfg_bg.read().clone();

                                // LLT PowerStateListener + HybridModeFeature parity:
                                // on battery in Hybrid-Auto / Hybrid-iGPU Only, run the eject loop;
                                // otherwise cancel any in-flight eject and notify BIOS after 5s.
                                let gen = eject_gen_bg.fetch_add(1, Ordering::AcqRel) + 1;
                                if should_eject_dgpu(caps.gpu_mode, on_ac)
                                    && crate::hardware::dgpu::is_dgpu_display_interface_available()
                                {
                                    spawn_ensure_dgpu_ejected(
                                        Arc::clone(&hw_bg),
                                        Arc::clone(&eject_gen_bg),
                                        gen,
                                        caps.gpu_mode,
                                        Arc::clone(&nvml_paused_bg),
                                        Arc::clone(&force_refresh_bg),
                                        Arc::clone(&stop_bg),
                                        dgpu_action_bg.clone(),
                                        ctx_bg.clone(),
                                        Arc::clone(&vis_bg),
                                        Arc::clone(&disp_bg),
                                        Arc::clone(&susp_bg),
                                        None,
                                        false,
                                    );
                                } else {
                                    spawn_notify_dgpu_later(
                                        Arc::clone(&hw_bg),
                                        Arc::clone(&eject_gen_bg),
                                        gen,
                                        Arc::clone(&force_refresh_bg),
                                        Arc::clone(&stop_bg),
                                    );
                                }

                                let summary = crate::automation::apply_power_source_rule_with_caps(
                                    &cfg, &hw_bg, &caps, on_ac,
                                );
                                if let Ok(Some(live_pm)) = hw_bg.get_power_mode_live() {
                                    *power_mode_bg.write() = Some(live_pm);
                                    ai_bg.notify_state_changed();
                                }

                                // Guard against BIOS GetSmartFanMode staying stuck on Custom/Performance on DC
                                let mut fallback_mode = None;
                                if !on_ac {
                                    let live_mode = hw_bg
                                        .get_power_mode_live()
                                        .ok()
                                        .flatten()
                                        .or(*power_mode_bg.read());
                                    if let Some(fallback) =
                                        crate::automation::resolve_battery_fallback_power_mode(
                                            live_mode,
                                            false,
                                            cfg.on_battery.power_mode,
                                        )
                                    {
                                        if let Ok(actual) = hw_bg.set_power_mode(fallback) {
                                            *power_mode_bg.write() = Some(actual);
                                            ai_bg.notify_state_changed();
                                            fallback_mode = Some(actual);
                                        }
                                    }
                                }

                                let _ = ui_evt_tx.send(UiHardwareNotification::PowerSourceHandled {
                                    on_ac,
                                    summary,
                                    fallback_mode,
                                });
                                request_repaint_if_active(&ctx_bg, &vis_bg, &disp_bg, &susp_bg);
                            }
                            Ok(HardwareEvent::PowerModeChanged(mode)) => {
                                *power_mode_bg.write() = Some(mode);
                                ai_bg.notify_state_changed();
                                let _ = ui_evt_tx.send(UiHardwareNotification::Raw(
                                    HardwareEvent::PowerModeChanged(mode),
                                ));
                                request_repaint_if_active(&ctx_bg, &vis_bg, &disp_bg, &susp_bg);
                            }
                            Ok(other) => {
                                let _ = ui_evt_tx.send(UiHardwareNotification::Raw(other));
                                request_repaint_if_active(&ctx_bg, &vis_bg, &disp_bg, &susp_bg);
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
            {
                tracing::warn!("Failed to spawn automation worker thread: {err}");
            }
        }

        let tray_thread = match spawn_tray_thread(TraySpawnConfig {
            ctx: cc.egui_ctx.clone(),
            hw: Arc::clone(&hw),
            telemetry: Arc::clone(&telemetry),
            current_mode: Arc::clone(&shared_power_mode),
            cool_shutdown_state: Arc::clone(&cool_shutdown_state),
            cool_shutdown_default_mins: Arc::clone(&cool_shutdown_default_mins),
            supported_rates: snap.display.supported_rates.clone(),
            window_visible: Arc::clone(&window_visible),
            display_on: Arc::clone(&display_on),
            system_suspended: Arc::clone(&system_suspended),
            resume_gen: Arc::clone(&resume_gen),
            dgpu_force_refresh: Arc::clone(&dgpu_force_refresh),
            stop_flag: Arc::clone(&stop_flag),
            tray_wake_hwnd: Arc::clone(&tray_wake_hwnd),
            cmd_rx: tray_cmd_rx,
            ui_tx: tray_tx,
            ai_wake: ai_engine.wake_sender(),
        }) {
            Ok(h) => Some(h),
            Err(err) => {
                tracing::warn!("Failed to spawn system tray thread: {err}");
                None
            }
        };

        let mut draft_limits = BTreeMap::new();
        let mut last_applied_custom_limits = Vec::with_capacity(snap.power_limits.len());
        for spec in &snap.power_limits {
            draft_limits.insert(spec.id, spec.current_value);
            last_applied_custom_limits.push((spec.id, spec.current_value));
        }

        let viewed_fan_mode = snap.gamezone_state.power_mode.unwrap_or(PowerMode::Balanced);
        let fan_curve = snap.active_fan_curve.clone();
        if snap.is_elevated {
            autostart::upgrade_legacy_task_if_needed();
        }
        let autostart_mode = autostart::current_autostart_mode();

        if start_minimized {
            telemetry_interval_ms.store(config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
        }

        // Exact LLT App.InitHybridModeAsync() parity: if BIOS is in Hybrid-iGPU Only (or
        // Hybrid-Auto while on battery) at startup but Windows still sees the dGPU on PCIe,
        // run the NotifyDGPUStatus / eject retry loop!
        if should_eject_dgpu(snap.gamezone_state.gpu_mode, snap.on_ac)
            && crate::hardware::dgpu::is_dgpu_display_interface_available()
        {
            let gen = dgpu_eject_gen.fetch_add(1, Ordering::AcqRel) + 1;
            spawn_ensure_dgpu_ejected(
                Arc::clone(&hw),
                Arc::clone(&dgpu_eject_gen),
                gen,
                snap.gamezone_state.gpu_mode,
                Arc::clone(&dgpu_nvml_paused),
                Arc::clone(&dgpu_force_refresh),
                Arc::clone(&stop_flag),
                dgpu_action_tx.clone(),
                cc.egui_ctx.clone(),
                Arc::clone(&window_visible),
                Arc::clone(&display_on),
                Arc::clone(&system_suspended),
                None,
                false,
            );
        }

        let mut app = Self {
            tab: Tab::Dashboard,
            last_rendered_tab: Tab::Dashboard,
            tab_changed_at: Instant::now() - Duration::from_secs(1),
            hw,
            snap,
            telemetry,
            cached_telemetry: TelemetryStore::default(),
            cached_telemetry_gen: u64::MAX,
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
            shared_automation_cfg,
            shared_automation_caps,
            tray_rx,
            tray_cmd_tx,
            tray_wake_hwnd,
            tray_thread,
            refresh_tx,
            refresh_rx,
            refresh_in_flight,
            specs_tx,
            specs_rx,
            specs_loading,
            diag_tx,
            diag_rx,
            diag_loading,
            update_tx,
            update_rx,
            update_gen: 1,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_state: UpdateState::Idle,
            update_banner_dismissed: false,
            has_uninstaller,
            pending_config_import: None,
            services_state: ServicesViewState::default(),
            services_tx,
            services_rx,
            diag_expanded: false,
            dark_surface_applied: false,
            shared_power_mode,
            cool_shutdown_state,
            cool_shutdown_default_mins,
            ai_engine,
            smart_fn_lock,
            stop_flag,
            config,
            autostart_mode,
            window_visible,
            display_on,
            system_suspended,
            allow_close: false,
            quit_requested_at: None,
            viewed_fan_mode,
            fan_curve,
            new_preset_name: String::new(),
            draft_limits,
            last_applied_custom_limits,
            full_speed_prev_mode: None,
            full_speed_saved_custom_limits: Vec::new(),
            diagnostic_text: String::new(),
            pending_gpu_reboot_mode: None,
            custom_mode_section: CustomModeSection::default(),
            customize_dashboard: false,
            show_specs_modal: false,
            prev_any_modal: false,
            modal_needs_initial_focus: false,
            last_modal_trigger_id: None,
            reveal_serial: false,
            compat_banner_dismissed: false,
            scroll_to_dc_rule: false,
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

    fn switch_language(&mut self, lang: Language) {
        set_language(lang);
        self.config.ui.language = lang;
        if let Err(e) = self.config.save() {
            let msg = if is_ro() {
                format!("Eroare salvare config: {e}")
            } else {
                format!("Config save error: {e}")
            };
            self.notify(msg, true);
        } else {
            self.notify(
                tr(
                    "Language switched to English",
                    "Limba a fost schimbată în Română",
                ),
                false,
            );
        }
    }

    fn set_cool_shutdown_minutes(&mut self, minutes: u64) {
        let mins = minutes.clamp(1, 60);
        self.config.ui.cool_shutdown_minutes = mins;
        self.cool_shutdown_default_mins.store(mins, Ordering::Relaxed);
        let _ = self.config.save();
        let msg = if is_ro() {
            format!("Interval Cool Shutdown setat la {mins} min.")
        } else {
            format!("Cool Shutdown interval set to {mins} min.")
        };
        self.notify(msg, false);
    }

    fn on_mode_transitioned(&mut self, mode: PowerMode, full_speed: bool) {
        self.full_speed_prev_mode = None;
        self.full_speed_saved_custom_limits.clear();
        self.snap.gamezone_state.power_mode = Some(mode);
        self.snap.gamezone_state.fan_full_speed = full_speed;
        if !full_speed {
            self.snap.gamezone_state.fan_cooling_boost = false;
        }
        self.viewed_fan_mode = mode;
        *self.shared_power_mode.write() = Some(mode);
        self.ai_engine.notify_state_changed();
    }

    fn update_last_applied_limit(&mut self, id: u32, actual: u32) {
        if let Some((_, slot)) = self
            .last_applied_custom_limits
            .iter_mut()
            .find(|(lid, _)| *lid == id)
        {
            *slot = actual;
        } else {
            self.last_applied_custom_limits.push((id, actual));
        }
    }

    /// Resolves the Custom Mode fan curve to restore when disabling Full Speed while staying in
    /// Custom Mode (prefers the active session curve; falls back to `config.active_preset` when
    /// the app launched after a Full Speed shutdown/reboot with BIOS defaults loaded).
    fn custom_curve_for_restore(&self) -> Option<(FanCurve, [u16; 10])> {
        let ladder = self.snap.bios_default_curve.rpm_points;
        if self.snap.fan_encoding == FanTableEncoding::Unsupported
            || self.snap.fan_tables.is_empty()
        {
            return None;
        }
        if self.snap.active_fan_curve.rpm_points != ladder {
            return Some((self.snap.active_fan_curve.clone(), ladder));
        }
        if let Some(preset) = self.config.active_preset.as_deref().and_then(|active_name| {
            self.config
                .custom_presets
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(active_name))
        }) {
            let mut c = self.snap.bios_default_curve.clone();
            c.rpm_points = preset.fan_rpm;
            c.sanitize_all();
            return Some((c, ladder));
        }
        Some((self.snap.active_fan_curve.clone(), ladder))
    }

    fn trigger_cool_shutdown_for(&mut self, minutes: u64) {
        let mins = minutes.clamp(1, 60);
        self.config.ui.cool_shutdown_minutes = mins;
        self.cool_shutdown_default_mins.store(mins, Ordering::Relaxed);
        let _ = self.config.save();
        let restore_curve = self.custom_curve_for_restore();
        let (msg, is_err) = start_cool_shutdown(
            &self.hw,
            &self.shared_power_mode,
            &self.cool_shutdown_state,
            mins,
            restore_curve,
        );
        if !is_err {
            let mode = self
                .shared_power_mode
                .read()
                .unwrap_or(PowerMode::Custom);
            self.on_mode_transitioned(mode, true);
        }
        self.notify(msg, is_err);
    }

    fn stop_cool_shutdown(&mut self) {
        let (msg, is_err) = cancel_cool_shutdown(&self.hw, &self.cool_shutdown_state);
        if !is_err {
            if let Ok(Some(live_pm)) = self.hw.get_power_mode_live() {
                self.on_mode_transitioned(live_pm, false);
            } else {
                self.snap.gamezone_state.fan_full_speed = false;
                self.snap.gamezone_state.fan_cooling_boost = false;
            }
        }
        self.notify(msg, is_err);
    }

    fn kill_all_dgpu_apps(&mut self) {
        let procs = self.telemetry.read().latest.dgpu.processes.clone();
        let (killed, skipped_sys, errors) = crate::hardware::dgpu::kill_all_dgpu_processes(&procs);
        self.dgpu_force_refresh.store(true, Ordering::Release);
        if killed == 0 && errors.is_empty() {
            if skipped_sys > 0 {
                let msg = if is_ro() {
                    format!(
                        "Nu există aplicații utilizator de oprit ({skipped_sys} procese critice Windows protejate)."
                    )
                } else {
                    format!(
                        "No user apps to close ({skipped_sys} protected Windows system processes)."
                    )
                };
                self.notify(msg, false);
            } else {
                self.notify(
                    tr(
                        "No applications are running on the dGPU.",
                        "Nicio aplicație nu rulează pe dGPU.",
                    ),
                    false,
                );
            }
        } else if errors.is_empty() {
            let msg = if is_ro() {
                format!("Oprite {killed} aplicații dGPU — placa video poate intra acum în D3 Sleep.")
            } else {
                format!("Closed {killed} dGPU apps — GPU can now enter D3 Sleep.")
            };
            self.notify(msg, false);
        } else {
            let msg = if is_ro() {
                format!(
                    "Oprite {killed} aplicații dGPU; erori: {}",
                    errors.join("; ")
                )
            } else {
                format!(
                    "Closed {killed} dGPU apps; errors: {}",
                    errors.join("; ")
                )
            };
            self.notify(msg, true);
        }
    }

    fn kill_single_dgpu_app(&mut self, pid: u32, name: &str) {
        match crate::hardware::dgpu::kill_process_by_pid(pid, name) {
            Ok(()) => {
                self.dgpu_force_refresh.store(true, Ordering::Release);
                let msg = if is_ro() {
                    format!("Proces oprit: {name} (PID {pid})")
                } else {
                    format!("Process terminated: {name} (PID {pid})")
                };
                self.notify(msg, false);
            }
            Err(e) => self.notify(e, true),
        }
    }

    fn trigger_restart_dgpu(&mut self, ctx: &egui::Context) {
        if self.snap.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly) {
            self.notify(
                tr(
                    "Restart dGPU is disabled in dGPU Only (MUX) mode.",
                    "Restart dGPU este dezactivat în modul dGPU Only (MUX).",
                ),
                true,
            );
            return;
        }
        if self.dgpu_restarting.swap(true, Ordering::AcqRel) {
            return;
        }
        self.notify(
            tr(
                "Restarting NVIDIA GPU (dGPU)...",
                "Se repornește placa video NVIDIA (dGPU)...",
            ),
            false,
        );
        let flag = Arc::clone(&self.dgpu_restarting);
        let force_ref = Arc::clone(&self.dgpu_force_refresh);
        let nvml_paused = Arc::clone(&self.dgpu_nvml_paused);
        let tx = self.dgpu_action_tx.clone();
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-dgpu-restart".into())
            .spawn(move || {
                // Wait deterministically for telemetry NVML poll to drop its handle before SetupAPI disable/enable
                let _pause = NvmlPauseGuard::acquire(nvml_paused, Arc::clone(&force_ref));

                let res = crate::hardware::dgpu::restart_nvidia_dgpu();

                flag.store(false, Ordering::Release);
                match res {
                    Ok(msg) => {
                        let _ = tx.send((msg, false));
                    }
                    Err(err) => {
                        let _ = tx.send((err, true));
                    }
                }
                request_repaint_if_active(&ctx, &vis, &disp, &susp);
            })
        {
            self.dgpu_restarting.store(false, Ordering::Release);
            let msg = if is_ro() {
                format!("Nu s-a putut porni repornirea dGPU: {err}")
            } else {
                format!("Could not start dGPU restart: {err}")
            };
            self.notify(msg, true);
        }
    }

    /// Switches between Hybrid / Hybrid-iGPU Only / Hybrid-Auto with full Lenovo Legion Toolkit
    /// parity: drops NVML handles first, executes `SetIGPUModeStatus` without redundant
    /// `SetGSyncStatus`, and runs `NotifyDGPUStatus` / `EnsureDGPUEjectedIfNeeded` handshakes.
    fn trigger_gpu_mode_switch(&mut self, target: GpuWorkingMode, ctx: &egui::Context) {
        if self.gpu_mode_switching.swap(true, Ordering::AcqRel) {
            return;
        }
        let gen = self.dgpu_eject_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let start_msg = if is_ro() {
            format!("Se aplică modul GPU → {}...", target.label())
        } else {
            format!("Applying GPU mode → {}...", target.label())
        };
        self.notify(start_msg, false);

        let hw = Arc::clone(&self.hw);
        let switching = Arc::clone(&self.gpu_mode_switching);
        let nvml_paused = Arc::clone(&self.dgpu_nvml_paused);
        let force_ref = Arc::clone(&self.dgpu_force_refresh);
        let eject_gen = Arc::clone(&self.dgpu_eject_gen);
        let stop_flag = Arc::clone(&self.stop_flag);
        let toast_tx = self.dgpu_action_tx.clone();
        let mode_tx = self.gpu_mode_tx.clone();
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx = ctx.clone();

        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-gpu-mode-switch".into())
            .spawn(move || {
                // Pause telemetry NVML and wait deterministically for handle drop BEFORE Lenovo BIOS WMI
                // so LenovoControl itself never vetoes Windows ACPI PCIe hot-eject!
                let pause =
                    NvmlPauseGuard::acquire(Arc::clone(&nvml_paused), Arc::clone(&force_ref));

                let set_res = hw.set_gpu_mode(target);
                switching.store(false, Ordering::Release);

                match set_res {
                    Ok(actual) => {
                        let _ = mode_tx.send(actual);
                        let on_ac = crate::hardware::telemetry::read_ac_online();
                        if should_eject_dgpu(Some(actual), on_ac) {
                            let msg = if is_ro() {
                                format!(
                                    "Mod GPU → {} (se finalizează deconectarea dGPU...)",
                                    actual.label()
                                )
                            } else {
                                format!(
                                    "GPU Mode → {} (finishing dGPU disconnection...)",
                                    actual.label()
                                )
                            };
                            let _ = toast_tx.send((msg, false));
                            // Hand off our active NvmlPauseGuard so there is zero gap before eject retries
                            spawn_ensure_dgpu_ejected(
                                hw,
                                eject_gen,
                                gen,
                                Some(actual),
                                nvml_paused,
                                force_ref,
                                stop_flag,
                                toast_tx,
                                ctx.clone(),
                                Arc::clone(&vis),
                                Arc::clone(&disp),
                                Arc::clone(&susp),
                                Some(pause),
                                true,
                            );
                        } else {
                            let msg = if actual == GpuWorkingMode::HybridAuto && on_ac {
                                tr(
                                    "GPU Mode → Hybrid-Auto (dGPU disconnects automatically on battery; remains available on AC)",
                                    "Mod GPU → Hybrid-Auto (dGPU se deconectează automat pe baterie; pe AC rămâne disponibil)",
                                )
                                .into()
                            } else if is_ro() {
                                format!("Mod GPU → {}", actual.label())
                            } else {
                                format!("GPU Mode → {}", actual.label())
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
                        let friendly = friendly_hw_error(&err.to_string());
                        let msg = if is_ro() {
                            format!("Eroare Mod GPU: {friendly}")
                        } else {
                            format!("GPU Mode error: {friendly}")
                        };
                        let _ = toast_tx.send((msg, true));
                    }
                }
                request_repaint_if_active(&ctx, &vis, &disp, &susp);
            })
        {
            self.gpu_mode_switching.store(false, Ordering::Release);
            let msg = if is_ro() {
                format!("Nu s-a putut porni schimbarea modului GPU: {err}")
            } else {
                format!("Could not start GPU mode switch: {err}")
            };
            self.notify(msg, true);
        }
    }

    fn notify(&mut self, msg: impl Into<String>, is_err: bool) {
        let m = msg.into();
        if is_err {
            tracing::warn!("{m}");
        } else {
            tracing::info!("{m}");
        }
        // Skip queueing UI toasts while hidden in tray so stale messages never flash on reopen.
        if !self.window_visible.load(Ordering::Relaxed) {
            return;
        }
        let duration = if is_err {
            Duration::from_secs(8)
        } else {
            Duration::from_millis(4500)
        };
        let now = Instant::now();
        self.status_toast = Some(StatusToast {
            message: m,
            is_err,
            remaining: duration,
            created_at: now,
            last_tick: now,
        });
    }

    /// Loads real BIOS defaults for `Quiet`, `Balanced`, `Performance`, or `Default Custom`
    /// (both power/thermal limits from `LENOVO_CAPABILITY_DATA_01` and the 10-step fan curve
    /// from `LENOVO_FAN_TABLE_DATA`) into the Custom Mode draft editors.
    fn load_bios_mode_into_custom(&mut self, mode: PowerMode, from_fans: bool) {
        let mode_map = self.snap.bios_mode_presets.for_mode(mode);
        let mut loaded_limits = 0usize;
        for spec in &self.snap.power_limits {
            let val = mode_map
                .and_then(|m| m.get(&spec.id).copied())
                .map(|v| spec.snap_value(v))
                .unwrap_or(spec.default_value);
            self.draft_limits.insert(spec.id, val);
            loaded_limits += 1;
        }

        let bios_curve = FanCurve::for_power_mode(
            &self.snap.fan_tables,
            mode,
            self.snap.gamezone_caps.custom_mode_code,
        );
        self.fan_curve.rpm_points = bios_curve.rpm_points;
        self.fan_curve.sanitize_all();
        self.config.active_preset = None;

        let apply_btn = if from_fans {
            tr("'Apply Curve'", "'Aplică Curba în Custom Mode'")
        } else {
            tr("'Apply'", "'Aplică'")
        };
        if mode == PowerMode::Custom {
            let msg = if is_ro() {
                format!(
                    "Încărcat Default Custom BIOS ({loaded_limits} limite + curbă ventilatoare) — apasă {apply_btn} sau salvează ca profil."
                )
            } else {
                format!(
                    "Loaded BIOS Default Custom ({loaded_limits} limits + fan curve) — click {apply_btn} or save as a profile."
                )
            };
            self.notify(msg, false);
        } else {
            let msg = if is_ro() {
                format!(
                    "Încărcat preset BIOS '{}' ({loaded_limits} limite + curbă ventilatoare) în Custom Mode — apasă {apply_btn} sau salvează ca profil.",
                    mode.label()
                )
            } else {
                format!(
                    "Loaded BIOS '{}' preset ({loaded_limits} limits + fan curve) into Custom Mode — click {apply_btn} or save as a profile.",
                    mode.label()
                )
            };
            self.notify(msg, false);
        }
    }

    /// Loads a saved Custom Mode profile from `config.toml` into `draft_limits` and `fan_curve`,
    /// optionally applying it immediately to hardware via `apply_custom_profile`.
    fn load_saved_custom_preset(&mut self, name: &str, apply_now: bool) {
        let Some(preset) = self
            .config
            .custom_presets
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .cloned()
        else {
            let msg = if is_ro() {
                format!("Profilul '{name}' nu a fost găsit.")
            } else {
                format!("Profile '{name}' not found.")
            };
            self.notify(msg, true);
            return;
        };

        self.fan_curve.rpm_points = preset.fan_rpm;
        self.fan_curve.sanitize_all();

        let limit_map = preset.limits_to_id_map();
        let mut loaded_limits = 0usize;
        if !limit_map.is_empty() {
            for spec in &self.snap.power_limits {
                if let Some(&val) = limit_map.get(&spec.id) {
                    self.draft_limits.insert(spec.id, spec.snap_value(val));
                    loaded_limits += 1;
                }
            }
        }

        self.config.active_preset = Some(preset.name.clone());
        let _ = self.config.save();

        if apply_now {
            let batch: Vec<(PowerLimitSpec, u32)> = if loaded_limits > 0 {
                self.snap
                    .power_limits
                    .iter()
                    .map(|s| {
                        let v = self
                            .draft_limits
                            .get(&s.id)
                            .copied()
                            .unwrap_or(s.current_value);
                        (s.clone(), v)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            self.apply_custom_profile_batch(batch, true, Some(preset.fan_full_speed));
        } else if loaded_limits > 0 {
            let msg = if is_ro() {
                format!(
                    "Profilul '{}' a fost încărcat ({loaded_limits} limite + curbă ventilatoare).",
                    preset.name
                )
            } else {
                format!(
                    "Profile '{}' loaded ({loaded_limits} limits + fan curve).",
                    preset.name
                )
            };
            self.notify(msg, false);
        } else {
            let msg = if is_ro() {
                format!(
                    "Profilul '{}' a fost încărcat (curbă ventilatoare; fără limite salvate încă).",
                    preset.name
                )
            } else {
                format!(
                    "Profile '{}' loaded (fan curve; no saved limits yet).",
                    preset.name
                )
            };
            self.notify(msg, false);
        }
    }

    /// Saves or updates a complete Custom Mode profile (all current draft power limits +
    /// 10-step fan curve + Fan Full Speed state) into `config.toml`.
    fn save_current_custom_preset(&mut self, name: String, fan_rpm: [u16; 10]) {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            self.notify(
                tr(
                    "Enter a valid name for the custom profile.",
                    "Introdu un nume valid pentru profilul custom.",
                ),
                true,
            );
            return;
        }

        let mut full_limit_map = BTreeMap::new();
        for spec in &self.snap.power_limits {
            let val = self
                .draft_limits
                .get(&spec.id)
                .copied()
                .unwrap_or(spec.current_value);
            full_limit_map.insert(spec.id, spec.snap_value(val));
        }
        let saved_limit_count = full_limit_map.len();

        let preset = CustomPreset {
            name: trimmed.clone(),
            fan_rpm,
            power_limits: CustomPreset::limits_from_id_map(&full_limit_map),
            fan_full_speed: self.snap.gamezone_state.fan_full_speed,
        };
        self.config.upsert_custom_preset(preset);

        match self.config.save() {
            Ok(_) => {
                let msg = if is_ro() {
                    format!(
                        "Profilul custom '{trimmed}' a fost salvat ({saved_limit_count} limite + curbă ventilatoare)."
                    )
                } else {
                    format!(
                        "Custom profile '{trimmed}' saved ({saved_limit_count} limits + fan curve)."
                    )
                };
                self.notify(msg, false);
            }
            Err(e) => {
                let msg = if is_ro() {
                    format!("Eroare salvare config: {e}")
                } else {
                    format!("Config save error: {e}")
                };
                self.notify(msg, true);
            }
        }
    }

    /// Deletes a saved Custom Mode profile from `config.toml`.
    fn delete_saved_custom_preset(&mut self, name: &str) {
        if self.config.delete_custom_preset(name) {
            match self.config.save() {
                Ok(_) => {
                    let msg = if is_ro() {
                        format!("Profilul '{name}' a fost șters.")
                    } else {
                        format!("Profile '{name}' deleted.")
                    };
                    self.notify(msg, false);
                }
                Err(e) => {
                    let msg = if is_ro() {
                        format!("Profil șters local, eroare salvare config: {e}")
                    } else {
                        format!("Profile deleted locally, config save error: {e}")
                    };
                    self.notify(msg, true);
                }
            }
        }
    }

    /// Applies a batch of power limits and/or custom fan curve atomically via
    /// `HardwareController::apply_custom_profile` and syncs local UI/AI state.
    /// Toggles Fan Full Speed. On Gen 8+ laptops where BIOS `0x04020000` requires Custom mode,
    /// preserves the active Quiet/Balanced/Performance BIOS power limits when enabling, and
    /// restores the user's saved Custom limits + previous Power Mode when disabling.
    fn toggle_fan_full_speed(&mut self, enabled: bool) {
        if enabled {
            let cur_mode = self
                .hw
                .get_power_mode_live()
                .ok()
                .flatten()
                .or(self.snap.gamezone_state.power_mode);
            let non_custom_mode = match cur_mode {
                Some(m @ (PowerMode::Quiet | PowerMode::Balanced | PowerMode::Performance)) => {
                    Some(m)
                }
                _ => None,
            };
            let has_other = self.snap.capabilities.has_other_method;
            let (limits_to_apply, saved_custom) = match (non_custom_mode, has_other) {
                (Some(prev_mode), true) => {
                    let mode_limits = build_mode_limit_overrides(
                        &self.snap.power_limits,
                        &self.snap.bios_mode_presets,
                        prev_mode,
                    );
                    let saved: Vec<(PowerLimitSpec, u32)> = self
                        .snap
                        .power_limits
                        .iter()
                        .map(|spec| {
                            // Restore last *applied* Custom limits (never unsaved draft_limits).
                            let val = self
                                .last_applied_custom_limits
                                .iter()
                                .find(|(id, _)| *id == spec.id)
                                .map(|(_, v)| *v)
                                .unwrap_or(spec.current_value);
                            (spec.clone(), val)
                        })
                        .collect();
                    (mode_limits, saved)
                }
                (None, true) if cur_mode == Some(PowerMode::Custom) => {
                    // Snapshot applied Custom limits so disabling Full Speed restores them if EC reset them.
                    let saved: Vec<(PowerLimitSpec, u32)> = self
                        .snap
                        .power_limits
                        .iter()
                        .map(|spec| {
                            let val = self
                                .last_applied_custom_limits
                                .iter()
                                .find(|(id, _)| *id == spec.id)
                                .map(|(_, v)| *v)
                                .unwrap_or(spec.current_value);
                            (spec.clone(), val)
                        })
                        .collect();
                    (Vec::new(), saved)
                }
                _ => (Vec::new(), Vec::new()),
            };
            let missing_bios_limits =
                non_custom_mode.is_some() && has_other && limits_to_apply.is_empty();

            match self
                .hw
                .set_fan_full_speed_with_limits(true, &limits_to_apply, None, None)
            {
                Ok(res) => {
                    self.snap.gamezone_state.fan_full_speed = res.full_speed;
                    for (id, actual) in &res.applied_limits {
                        if let Some(s) = self.snap.power_limits.iter_mut().find(|s| s.id == *id) {
                            s.current_value = *actual;
                        }
                    }
                    if res.full_speed {
                        if let Some(pm) = res.power_mode {
                            self.on_mode_transitioned(pm, true);
                        }
                        if let Some(prev) = non_custom_mode {
                            if res.power_mode == Some(PowerMode::Custom) {
                                self.full_speed_prev_mode = Some(prev);
                                self.full_speed_saved_custom_limits = saved_custom;
                                if !res.failed_limits.is_empty() {
                                    let list = res.failed_limits.join(", ");
                                    let msg = if is_ro() {
                                        format!(
                                            "Full Speed pornit în Custom temporar, dar nu s-au putut aplica limitele {}: {list}.",
                                            prev.label()
                                        )
                                    } else {
                                        format!(
                                            "Full Speed enabled in temporary Custom Mode, but failed to apply {} limits: {list}.",
                                            prev.label()
                                        )
                                    };
                                    self.notify(msg, true);
                                    return;
                                }
                                if missing_bios_limits {
                                    let msg = if is_ro() {
                                        format!(
                                            "Full Speed pornit în Custom temporar, dar valorile BIOS implicite pentru {} lipsesc (limitele Custom anterioare pot rămâne active).",
                                            prev.label()
                                        )
                                    } else {
                                        format!(
                                            "Full Speed enabled in temporary Custom Mode, but BIOS defaults for {} were unavailable (previous Custom limits may remain active).",
                                            prev.label()
                                        )
                                    };
                                    self.notify(msg, true);
                                    return;
                                }
                                let msg = if is_ro() {
                                    format!(
                                        "Full Speed pornit: mod Custom temporar cu limitele {} păstrate (revin automat la oprire).",
                                        prev.label()
                                    )
                                } else {
                                    format!(
                                        "Full Speed enabled: temporary Custom Mode with {} limits preserved (restored when disabled).",
                                        prev.label()
                                    )
                                };
                                self.notify(msg, false);
                                return;
                            }
                        } else if res.power_mode == Some(PowerMode::Custom) {
                            self.full_speed_saved_custom_limits = saved_custom;
                        }
                        self.notify(tr("Full Speed enabled", "Full Speed pornit"), false);
                    } else {
                        self.full_speed_prev_mode = None;
                        self.full_speed_saved_custom_limits.clear();
                        self.notify(
                            tr(
                                "BIOS did not confirm Full Speed (requires AC power and hardware support).",
                                "BIOS nu a confirmat activarea Full Speed (necesită alimentare AC și suport hardware).",
                            ),
                            true,
                        );
                    }
                }
                Err(e) => {
                    let friendly = friendly_hw_error(&e.to_string());
                    let msg = if is_ro() {
                        format!("Eroare Full Speed: {friendly}")
                    } else {
                        format!("Full Speed error: {friendly}")
                    };
                    self.notify(msg, true);
                }
            }
        } else {
            let restore_mode = self.full_speed_prev_mode.take();
            let restore_custom = std::mem::take(&mut self.full_speed_saved_custom_limits);
            let limits_to_restore: Vec<(PowerLimitSpec, u32)> =
                if crate::hardware::telemetry::read_ac_online() {
                    restore_custom.clone()
                } else {
                    Vec::new()
                };
            let curve_to_restore = restore_mode
                .is_none()
                .then(|| self.custom_curve_for_restore())
                .flatten();
            let curve_ref = curve_to_restore.as_ref().map(|(c, l)| (c, l));
            match self.hw.set_fan_full_speed_with_limits(
                false,
                &limits_to_restore,
                restore_mode,
                curve_ref,
            ) {
                Ok(res) => {
                    self.snap.gamezone_state.fan_full_speed = res.full_speed;
                    if !res.full_speed {
                        self.snap.gamezone_state.fan_cooling_boost = false;
                    }
                    for (id, actual) in &res.applied_limits {
                        if let Some(s) = self.snap.power_limits.iter_mut().find(|s| s.id == *id) {
                            s.current_value = *actual;
                        }
                        if res.power_mode == Some(PowerMode::Custom) {
                            self.update_last_applied_limit(*id, *actual);
                        }
                    }
                    if let Some(pm) = res.power_mode {
                        self.on_mode_transitioned(pm, res.full_speed);
                    }
                    if let Some(prev) = restore_mode {
                        if res.power_mode == Some(prev) {
                            if !res.failed_limits.is_empty() {
                                let list = res.failed_limits.join(", ");
                                let msg = if is_ro() {
                                    format!(
                                        "Full Speed oprit — revenire la {}, dar limitele Custom nu s-au restaurat complet: {list}.",
                                        prev.label()
                                    )
                                } else {
                                    format!(
                                        "Full Speed disabled — restored {} mode, but some Custom limits could not be restored: {list}.",
                                        prev.label()
                                    )
                                };
                                self.notify(msg, true);
                            } else {
                                let msg = if is_ro() {
                                    format!("Full Speed oprit — revenire la modul {}", prev.label())
                                } else {
                                    format!("Full Speed disabled — restored {} mode", prev.label())
                                };
                                self.notify(msg, false);
                            }
                            return;
                        }
                    }
                    if !res.full_speed && res.power_mode == Some(PowerMode::Custom) {
                        if let Some(warn) = res.curve_warning {
                            let msg = if is_ro() {
                                format!(
                                    "Full Speed oprit, dar curba Custom nu s-a restaurat: {warn}"
                                )
                            } else {
                                format!(
                                    "Full Speed disabled, but re-applying the Custom fan curve failed: {warn}"
                                )
                            };
                            self.notify(msg, true);
                            return;
                        }
                        if let Some((restored_curve, _)) = curve_to_restore {
                            self.snap.active_fan_curve = restored_curve;
                            self.notify(
                                tr(
                                    "Full Speed disabled — Custom fan curve restored.",
                                    "Full Speed oprit — curba Custom a fost restaurată.",
                                ),
                                false,
                            );
                            return;
                        }
                    }
                    self.notify(tr("Full Speed disabled", "Full Speed oprit"), false);
                }
                Err(e) => {
                    self.full_speed_prev_mode = restore_mode;
                    self.full_speed_saved_custom_limits = restore_custom;
                    let friendly = friendly_hw_error(&e.to_string());
                    let msg = if is_ro() {
                        format!("Eroare Full Speed: {friendly}")
                    } else {
                        format!("Full Speed error: {friendly}")
                    };
                    self.notify(msg, true);
                }
            }
        }
    }

    fn apply_custom_profile_batch(
        &mut self,
        batch: Vec<(PowerLimitSpec, u32)>,
        apply_fans: bool,
        fan_full_speed: Option<bool>,
    ) {
        let ladder = self.snap.bios_default_curve.rpm_points;
        let curve_ref = apply_fans.then_some(&self.fan_curve);
        match self
            .hw
            .apply_custom_profile(&batch, curve_ref, &ladder, fan_full_speed)
        {
            Ok(res) => {
                let applied_limits = res.applied_limits;
                let final_fs = res.fan_full_speed;
                let warnings = res.warnings;
                let next_fs = final_fs.unwrap_or(self.snap.gamezone_state.fan_full_speed);
                self.on_mode_transitioned(PowerMode::Custom, next_fs);

                let ok_count = applied_limits.len();
                for (id, actual) in applied_limits {
                    if let Some(s) = self.snap.power_limits.iter_mut().find(|s| s.id == id) {
                        s.current_value = actual;
                    }
                    self.draft_limits.insert(id, actual);
                    self.update_last_applied_limit(id, actual);
                }
                let fan_curve_warned = warnings.iter().any(|w| {
                    let low = w.to_ascii_lowercase();
                    low.contains("curb") || low.contains("fan curve") || low.contains("fan table")
                });
                if apply_fans && !fan_curve_warned {
                    self.snap.active_fan_curve = self.fan_curve.clone();
                }

                let summary = match (ok_count > 0, apply_fans) {
                    (true, true) => {
                        if is_ro() {
                            format!("Profil Custom aplicat ({ok_count} limite + curbă ventilatoare).")
                        } else {
                            format!("Custom profile applied ({ok_count} limits + fan curve).")
                        }
                    }
                    (true, false) => {
                        if is_ro() {
                            format!("Toate cele {ok_count} limite au fost aplicate.")
                        } else {
                            format!("All {ok_count} limits applied.")
                        }
                    }
                    (false, true) => tr(
                        "Custom fan curve applied.",
                        "Curba de ventilatoare Custom a fost aplicată.",
                    )
                    .to_string(),
                    (false, false) => tr("Custom Mode enabled.", "Custom Mode activat.").to_string(),
                };

                if warnings.is_empty() {
                    self.notify(summary, false);
                } else {
                    let msg = if is_ro() {
                        format!("{summary} Avertismente: {}", warnings.join("; "))
                    } else {
                        format!("{summary} Warnings: {}", warnings.join("; "))
                    };
                    self.notify(msg, true);
                }
            }
            Err(e) => {
                let friendly = friendly_hw_error(&e.to_string());
                let msg = if is_ro() {
                    format!("Eroare aplicare profil Custom: {friendly}")
                } else {
                    format!("Custom profile apply error: {friendly}")
                };
                self.notify(msg, true);
            }
        }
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
        let is_custom = self.snap.gamezone_state.power_mode == Some(PowerMode::Custom);
        if self.full_speed_prev_mode.is_some()
            && (!is_custom || !self.snap.gamezone_state.fan_full_speed)
        {
            self.full_speed_prev_mode = None;
            self.full_speed_saved_custom_limits.clear();
        }
        if (is_custom && self.full_speed_prev_mode.is_none())
            || self.last_applied_custom_limits.is_empty()
        {
            self.last_applied_custom_limits = self
                .snap
                .power_limits
                .iter()
                .map(|s| (s.id, s.current_value))
                .collect();
        }
        for spec in &self.snap.power_limits {
            // Preserve user draft_limits across background refreshes so switching between
            // Custom Mode Editor and Fans never silently wipes unsaved slider changes.
            self.draft_limits
                .entry(spec.id)
                .or_insert(spec.current_value);
        }
    }

    /// Triggers a non-blocking hardware refresh on a short background thread so reopening the
    /// window from System Tray paints the dark frame immediately (<2ms) without freezing/flickering.
    fn request_async_refresh(&mut self, ctx: &egui::Context) {
        if self.refresh_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let hw = Arc::clone(&self.hw);
        let tx = self.refresh_tx.clone();
        let flag = Arc::clone(&self.refresh_in_flight);
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-hw-refresh".into())
            .spawn(move || {
                let snap = hw.refresh_all();
                let _ = tx.send(snap);
                flag.store(false, Ordering::Release);
                request_repaint_if_active(&ctx, &vis, &disp, &susp);
            })
        {
            self.refresh_in_flight.store(false, Ordering::Release);
            let msg = if is_ro() {
                format!("Nu s-a putut porni reîmprospătarea hardware: {err}")
            } else {
                format!("Could not start hardware refresh: {err}")
            };
            self.notify(msg, true);
        }
    }

    fn request_async_specs(&mut self, ctx: &egui::Context) {
        if self.specs_loading.swap(true, Ordering::AcqRel) {
            return;
        }
        let hw = Arc::clone(&self.hw);
        let tx = self.specs_tx.clone();
        let flag = Arc::clone(&self.specs_loading);
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-specs-load".into())
            .spawn(move || {
                let specs = hw.read_system_specs();
                let _ = tx.send(specs);
                flag.store(false, Ordering::Release);
                request_repaint_if_active(&ctx, &vis, &disp, &susp);
            })
        {
            self.specs_loading.store(false, Ordering::Release);
            let msg = if is_ro() {
                format!("Nu s-a putut porni citirea specificațiilor: {err}")
            } else {
                format!("Could not start system specs load: {err}")
            };
            self.notify(msg, true);
        }
    }

    fn request_async_diagnostic(&mut self, ctx: &egui::Context) {
        if self.diag_loading.swap(true, Ordering::AcqRel) {
            return;
        }
        let hw = Arc::clone(&self.hw);
        let tx = self.diag_tx.clone();
        let flag = Arc::clone(&self.diag_loading);
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-diag-probe".into())
            .spawn(move || {
                let report = hw.build_probe_report();
                let _ = tx.send(report);
                flag.store(false, Ordering::Release);
                request_repaint_if_active(&ctx, &vis, &disp, &susp);
            })
        {
            self.diag_loading.store(false, Ordering::Release);
            let msg = if is_ro() {
                format!("Nu s-a putut porni raportul de diagnostic: {err}")
            } else {
                format!("Could not start diagnostic probe: {err}")
            };
            self.notify(msg, true);
        }
    }

    fn request_async_services(&mut self, ctx: &egui::Context) {
        if self.services_state.loading {
            return;
        }
        self.services_state.loading = true;
        self.services_state.error = None;
        let tx = self.services_tx.clone();
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx_c = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-services-query".into())
            .spawn(move || {
                let res = services::query_all_services();
                let _ = tx.send(ServicesEvent::Refreshed(res));
                request_repaint_if_active(&ctx_c, &vis, &disp, &susp);
            })
        {
            self.services_state.loading = false;
            self.services_state.error = Some(err.to_string());
            let msg = if is_ro() {
                format!("Nu s-a putut porni interogarea serviciilor: {err}")
            } else {
                format!("Could not start services query: {err}")
            };
            self.notify(msg, true);
        }
    }

    fn toggle_managed_service(&mut self, id: ManagedServiceId, enable: bool, ctx: &egui::Context) {
        if self.services_state.busy.contains(&id) {
            return;
        }
        self.services_state.busy.insert(id);
        let tx = self.services_tx.clone();
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx_c = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-services-toggle".into())
            .spawn(move || {
                let result = if enable {
                    services::enable_and_start(id)
                } else {
                    services::disable_and_stop(id)
                };
                let _ = tx.send(ServicesEvent::Toggled { id, result });
                request_repaint_if_active(&ctx_c, &vis, &disp, &susp);
            })
        {
            self.services_state.busy.remove(&id);
            self.notify(format!("{}: {err}", id.display_name()), true);
        }
    }

    fn start_update_check(&mut self, ctx: &egui::Context) {
        if matches!(
            self.update_state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Verifying(_) | UpdateState::Applying
        ) {
            return;
        }
        self.update_gen = self.update_gen.wrapping_add(1).max(1);
        let gen = self.update_gen;
        self.update_state = UpdateState::Checking;
        let tx = self.update_tx.clone();
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx_c = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-update-check-manual".into())
            .spawn(move || {
                let state = match updater::check_latest_release() {
                    Ok(Some(info)) => UpdateState::Available(info),
                    Ok(None) => UpdateState::UpToDate,
                    Err(message) => UpdateState::Error {
                        message,
                        fallback_url: Some(
                            "https://github.com/MarcoMihalca/LenovoControl/releases/latest".into(),
                        ),
                    },
                };
                let _ = tx.send((gen, state, true));
                request_repaint_if_active(&ctx_c, &vis, &disp, &susp);
            })
        {
            let message = err.to_string();
            self.update_state = UpdateState::Error {
                message: message.clone(),
                fallback_url: Some(
                    "https://github.com/MarcoMihalca/LenovoControl/releases/latest".into(),
                ),
            };
            let msg = if is_ro() {
                format!("Nu s-a putut porni verificarea actualizărilor: {message}")
            } else {
                format!("Could not start update check: {message}")
            };
            self.notify(msg, true);
        }
    }

    fn start_update_download(&mut self, info: ReleaseInfo, ctx: &egui::Context) {
        if !self.snap.is_elevated
            || matches!(
                self.update_state,
                UpdateState::Downloading { .. } | UpdateState::Verifying(_) | UpdateState::Applying
            )
        {
            return;
        }
        self.update_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Arc::clone(&cancel);
        self.update_gen = self.update_gen.wrapping_add(1).max(1);
        let gen = self.update_gen;
        self.update_banner_dismissed = false;
        let info_fallback = info.clone();
        self.update_state = UpdateState::Downloading {
            info: info.clone(),
            downloaded: 0,
            total: None,
        };
        let tx = self.update_tx.clone();
        let vis = Arc::clone(&self.window_visible);
        let disp = Arc::clone(&self.display_on);
        let susp = Arc::clone(&self.system_suspended);
        let ctx_c = ctx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("lenovo-update-download".into())
            .spawn(move || {
                let tx_prog = tx.clone();
                let ctx_prog = ctx_c.clone();
                let vis_prog = Arc::clone(&vis);
                let disp_prog = Arc::clone(&disp);
                let susp_prog = Arc::clone(&susp);
                let final_state = updater::download_and_verify_release(&info, &cancel, move |st| {
                    let _ = tx_prog.send((gen, st, false));
                    request_repaint_if_active(&ctx_prog, &vis_prog, &disp_prog, &susp_prog);
                });
                let notify_user = matches!(
                    final_state,
                    UpdateState::ReadyToInstall { .. } | UpdateState::Error { .. }
                );
                let _ = tx.send((gen, final_state, notify_user));
                request_repaint_if_active(&ctx_c, &vis, &disp, &susp);
            })
        {
            self.update_state = UpdateState::Available(info_fallback);
            let msg = if is_ro() {
                format!("Nu s-a putut porni descărcarea actualizării: {err}")
            } else {
                format!("Could not start update download: {err}")
            };
            self.notify(msg, true);
        }
    }

    fn cancel_update_download(&mut self) {
        self.update_cancel.store(true, Ordering::Relaxed);
        self.update_gen = self.update_gen.wrapping_add(1).max(1);
        if let UpdateState::Downloading { info, .. } = &self.update_state {
            self.update_state = UpdateState::Available(info.clone());
        }
        self.notify(
            tr("Update download cancelled.", "Descărcarea actualizării a fost anulată."),
            false,
        );
    }

    fn apply_staged_update(&mut self, ctx: &egui::Context) {
        if !self.snap.is_elevated {
            return;
        }
        let UpdateState::ReadyToInstall { info, staged_path } = self.update_state.clone() else {
            return;
        };
        match updater::spawn_apply_update(&staged_path) {
            Ok(()) => {
                self.update_state = UpdateState::Applying;
                self.update_cancel.store(true, Ordering::Relaxed);
                self.allow_close = true;
                self.stop_flag.store(true, Ordering::SeqCst);
                self.smart_fn_lock.request_stop();
                self.ai_engine.notify_state_changed();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Err(message) => {
                self.notify(message.clone(), true);
                self.update_state = UpdateState::Error {
                    message,
                    fallback_url: Some(info.html_url),
                };
            }
        }
    }

    fn export_full_config(&mut self) {
        let owner = find_main_window_hwnd().unwrap_or_default();
        let title = tr(
            "Export LenovoControl Configuration",
            "Exportă configurația LenovoControl",
        );
        let Some(path) = config_io::pick_save_toml_path(owner, title, "lenovocontrol-config.toml")
        else {
            return;
        };
        match config_io::export_config_to_path(&self.config, &path) {
            Ok(()) => self.notify(
                tr(
                    "Configuration exported successfully.",
                    "Configurația a fost exportată cu succes.",
                ),
                false,
            ),
            Err(e) => self.notify(e, true),
        }
    }

    fn pick_import_full_config(&mut self) {
        let owner = find_main_window_hwnd().unwrap_or_default();
        let title = tr(
            "Import LenovoControl Configuration",
            "Importă configurația LenovoControl",
        );
        let Some(path) = config_io::pick_open_toml_path(owner, title) else {
            return;
        };
        match config_io::import_config_from_path(&path) {
            Ok(imported) => {
                let filename = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "config.toml".into());
                self.pending_config_import = Some(PendingConfigImport {
                    filename,
                    config: imported.config,
                    from_legacy: imported.from_legacy,
                    created_at: Instant::now(),
                });
            }
            Err(e) => {
                self.pending_config_import = None;
                self.notify(e, true);
            }
        }
    }

    fn confirm_import_full_config(&mut self) {
        let Some(pending) = self.pending_config_import.take() else {
            return;
        };
        let mut cfg = pending.config;
        cfg.ui.ensure_all_cards();
        let lang = cfg.ui.language;
        let ai_on = cfg.ai_engine_balanced;
        let smart_fn = cfg.smart_fn_lock;
        let cool_mins = cfg.ui.cool_shutdown_minutes_clamped();
        let interval = if self.window_visible.load(Ordering::Relaxed) {
            cfg.ui.telemetry_interval_ms
        } else {
            cfg.ui.tray_telemetry_interval_ms
        };
        self.config = cfg;
        set_language(lang);
        *self.shared_automation_cfg.write() = self.config.automation.clone();
        self.ai_engine.set_enabled(ai_on);
        self.smart_fn_lock.set_enabled(smart_fn);
        self.cool_shutdown_default_mins
            .store(cool_mins, Ordering::Relaxed);
        self.telemetry_interval_ms.store(interval, Ordering::Relaxed);
        match self.config.save() {
            Ok(_) => self.notify(
                tr(
                    "Configuration imported and saved.",
                    "Configurația a fost importată și salvată.",
                ),
                false,
            ),
            Err(e) => self.notify(
                if is_ro() {
                    format!("Configurația a fost aplicată, dar salvarea a eșuat: {e}")
                } else {
                    format!("Configuration applied, but saving failed: {e}")
                },
                true,
            ),
        }
    }

    fn export_profiles_dialog(&mut self, presets: &[CustomPreset], default_name: &str) {
        if presets.is_empty() {
            return;
        }
        let owner = find_main_window_hwnd().unwrap_or_default();
        let title = tr(
            "Export Custom Profiles",
            "Exportă profiluri custom",
        );
        let Some(path) = config_io::pick_save_toml_path(owner, title, default_name) else {
            return;
        };
        match config_io::export_profiles_to_path(presets, &path) {
            Ok(()) => {
                let count = presets.len();
                let noun = tr_plural(count, "profile", "profiles", "profil", "profiluri");
                let verb = tr_plural(count, "Exported", "Exported", "Exportat", "Exportate");
                let msg = if is_ro() {
                    format!("{verb} {count} {noun} cu succes.")
                } else {
                    format!("{verb} {count} {noun} successfully.")
                };
                self.notify(msg, false);
            }
            Err(e) => self.notify(e, true),
        }
    }

    fn import_profiles_dialog(&mut self) {
        let owner = find_main_window_hwnd().unwrap_or_default();
        let title = tr(
            "Import Custom Profiles",
            "Importă profiluri custom",
        );
        let Some(path) = config_io::pick_open_toml_path(owner, title) else {
            return;
        };
        match config_io::import_profiles_from_path(&path) {
            Ok(incoming) => {
                let report = config_io::merge_profiles_into(&mut self.config, incoming);
                let _ = self.config.save();
                let total = report.added + report.updated;
                let noun = tr_plural(total, "profile", "profiles", "profil", "profiluri");
                let imp_v = tr_plural(total, "Imported", "Imported", "Importat", "Importate");
                let add_v = tr_plural(report.added, "added", "added", "adăugat", "adăugate");
                let upd_v = tr_plural(report.updated, "updated", "updated", "actualizat", "actualizate");
                let msg = format!(
                    "{imp_v} {total} {noun} ({} {add_v}, {} {upd_v}).",
                    report.added, report.updated
                );
                self.notify(msg, false);
            }
            Err(e) => self.notify(e, true),
        }
    }

    fn hide_to_tray(&mut self, _ctx: &egui::Context) {
        self.window_visible.store(false, Ordering::SeqCst);
        self.telemetry_interval_ms
            .store(self.config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
        self.status_toast = None;
        if !self.config.ui.tray_hint_shown {
            self.config.ui.tray_hint_shown = true;
            if let Err(e) = self.config.save() {
                tracing::warn!("Could not persist tray_hint_shown: {e}");
            }
            let _ = self.tray_cmd_tx.try_send(TrayCommand::ShowBalloon {
                title: "LenovoControl".to_string(),
                body: tr(
                    "Still running in the system tray. Click the icon to reopen, or right-click to quit.",
                    "Rulează în continuare în system tray. Click pe pictogramă pentru a redeschide, sau click dreapta pentru ieșire.",
                )
                .to_string(),
            });
        }
        // Keep IsWindowVisible TRUE while cloaked so Windows keeps delivering WM_PAINT and
        // winit 0.30 / eframe 0.31 cleanly enters ControlFlow::Wait (0% CPU) instead of
        // spinning forever on RDW_INTERNALPAINT after WM_KILLFOCUS.
        if let Some(hwnd) = find_main_window_hwnd() {
            hide_window_cloaked(hwnd);
        }
    }

    /// Configures Windows 11 dark titlebar (DWM) + `#0C0F14` class background brush once so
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
            // COLORREF is 0x00BBGGRR for BG_CANVAS (#0C0F14 -> R=0x0C, G=0x0F, B=0x14)
            let dark_brush = CreateSolidBrush(COLORREF(0x0014_0F0C));
            if !dark_brush.is_invalid() {
                let prev = SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, dark_brush.0 as isize);
                // Values <= 32 are Windows system COLOR_*+1 pseudo-brushes and must not be deleted
                if prev > 32 {
                    let _ = DeleteObject(HBRUSH(prev as *mut _));
                }
            }
        }
        self.dark_surface_applied = true;
    }

    fn process_background_events(&mut self, ctx: &egui::Context) {
        // 0. Completed async hardware refreshes, specs & diagnostics
        let mut latest_snap = None;
        while let Ok(snap) = self.refresh_rx.try_recv() {
            latest_snap = Some(snap);
        }
        if let Some(snap) = latest_snap {
            *self.shared_automation_caps.write() = AutomationCapabilities::from_snapshot(&snap);
            self.apply_hardware_snapshot(snap);
        }
        while let Ok(specs) = self.specs_rx.try_recv() {
            self.system_specs = Some(specs);
        }
        while let Ok(report) = self.diag_rx.try_recv() {
            self.diagnostic_text = report;
        }
        if self.stop_flag.load(Ordering::Relaxed) {
            self.update_cancel.store(true, Ordering::Relaxed);
        }
        if let Some(ref pending) = self.pending_config_import {
            if pending.created_at.elapsed() > PENDING_CONFIG_IMPORT_TTL {
                self.pending_config_import = None;
            }
        }
        while let Ok((gen, state, manual)) = self.update_rx.try_recv() {
            if gen != 0 && gen != self.update_gen {
                continue;
            }
            if gen == 0 && !matches!(self.update_state, UpdateState::Idle | UpdateState::UpToDate) {
                continue;
            }
            if matches!(state, UpdateState::Available(_)) {
                self.update_banner_dismissed = false;
            }
            if manual {
                match &state {
                    UpdateState::UpToDate => self.notify(
                        if is_ro() {
                            format!("Ești deja la ultima versiune (v{}).", updater::CURRENT_VERSION)
                        } else {
                            format!("You are already on the latest version (v{}).", updater::CURRENT_VERSION)
                        },
                        false,
                    ),
                    UpdateState::Available(info) => self.notify(
                        if is_ro() {
                            format!("Actualizare disponibilă: {}", info.tag_name)
                        } else {
                            format!("Update available: {}", info.tag_name)
                        },
                        false,
                    ),
                    UpdateState::ReadyToInstall { info, .. } => self.notify(
                        if is_ro() {
                            format!(
                                "{} a fost verificată (SHA-256). Apasă Repornește & Actualizează.",
                                info.tag_name
                            )
                        } else {
                            format!(
                                "{} verified (SHA-256). Click Restart & Update when ready.",
                                info.tag_name
                            )
                        },
                        false,
                    ),
                    UpdateState::Error { message, .. } => self.notify(
                        if is_ro() {
                            format!("Actualizare eșuată: {message}")
                        } else {
                            format!("Update failed: {message}")
                        },
                        true,
                    ),
                    _ => {}
                }
            }
            self.update_state = state;
        }
        while let Ok(ev) = self.services_rx.try_recv() {
            match ev {
                ServicesEvent::Refreshed(Ok(items)) => {
                    self.services_state.loading = false;
                    self.services_state.loaded = true;
                    self.services_state.error = None;
                    self.services_state.items = items;
                }
                ServicesEvent::Refreshed(Err(err)) => {
                    self.services_state.loading = false;
                    self.services_state.loaded = true;
                    self.services_state.error = Some(err);
                }
                ServicesEvent::Toggled { id, result } => {
                    self.services_state.busy.remove(&id);
                    match result {
                        Ok(updated) => {
                            if let Some(slot) =
                                self.services_state.items.iter_mut().find(|s| s.id == id)
                            {
                                *slot = updated.clone();
                            }
                            self.notify(
                                format!("{}: {}", id.display_name(), updated.state.label()),
                                false,
                            );
                        }
                        Err(err) => {
                            self.notify(format!("{}: {err}", id.display_name()), true);
                            self.request_async_services(ctx);
                        }
                    }
                }
            }
        }

        // 0b. Completed background dGPU actions (Restart dGPU / GPU Mode switch)
        while let Ok((msg, is_err)) = self.dgpu_action_rx.try_recv() {
            self.notify(msg, is_err);
        }
        while let Ok(mode) = self.gpu_mode_rx.try_recv() {
            self.snap.gamezone_state.gpu_mode = Some(mode);
            self.shared_automation_caps.write().gpu_mode = Some(mode);
        }

        // 1. Hardware events (Fn+Q & AC/DC transition — automation already ran in background)
        while let Ok(notif) = self.event_rx.try_recv() {
            match notif {
                UiHardwareNotification::PowerSourceHandled {
                    on_ac,
                    summary,
                    fallback_mode,
                } => {
                    self.snap.on_ac = on_ac;
                    if let Some(actual) = fallback_mode {
                        self.on_mode_transitioned(actual, false);
                    } else if !on_ac {
                        self.full_speed_prev_mode = None;
                        self.full_speed_saved_custom_limits.clear();
                    }
                    if let Some(summary) = summary {
                        if summary.errors.is_empty() {
                            let msg = if is_ro() {
                                format!(
                                    "Automatizare [{}]: {}",
                                    summary.trigger,
                                    summary.actions.join(", ")
                                )
                            } else {
                                format!(
                                    "Automation [{}]: {}",
                                    summary.trigger,
                                    summary.actions.join(", ")
                                )
                            };
                            self.notify(msg, false);
                        } else {
                            let msg = if is_ro() {
                                format!(
                                    "Automatizare [{}] cu erori: {}",
                                    summary.trigger,
                                    summary.errors.join("; ")
                                )
                            } else {
                                format!(
                                    "Automation [{}] with errors: {}",
                                    summary.trigger,
                                    summary.errors.join("; ")
                                )
                            };
                            self.notify(msg, true);
                        }
                    }
                    self.request_async_refresh(ctx);
                }
                UiHardwareNotification::Raw(evt) => match evt {
                    HardwareEvent::PowerModeChanged(mode) => {
                        let fs = if mode == PowerMode::Custom {
                            self.hw
                                .get_fan_full_speed()
                                .unwrap_or(self.snap.gamezone_state.fan_full_speed)
                        } else {
                            false
                        };
                        self.on_mode_transitioned(mode, fs);
                        let msg = if is_ro() {
                            format!("Fn+Q detectat → {}", mode.label())
                        } else {
                            format!("Fn+Q detected → {}", mode.label())
                        };
                        self.notify(msg, false);
                    }
                    HardwareEvent::PowerSourceChanged { on_ac } => {
                        self.snap.on_ac = on_ac;
                        self.request_async_refresh(ctx);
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
                },
            }
        }

        // 2. Notifications from the dedicated System Tray thread
        let mut tray_visibility_changed = false;
        while let Ok(notif) = self.tray_rx.try_recv() {
            match notif {
                TrayUiNotification::RefreshHardware => self.request_async_refresh(ctx),
                TrayUiNotification::DisplaySettingsChanged => {
                    if let Ok(info) = crate::hardware::display::get_display_info() {
                        self.snap.display = info;
                    }
                }
                TrayUiNotification::DisplayPowerChanged { on } => {
                    if on && self.window_visible.load(Ordering::Relaxed) {
                        self.request_async_refresh(ctx);
                    }
                }
                TrayUiNotification::SystemSuspendedChanged(suspended) => {
                    if !suspended && self.window_visible.load(Ordering::Relaxed) {
                        self.request_async_refresh(ctx);
                    }
                }
                TrayUiNotification::ShowRequested => {
                    self.window_visible.store(true, Ordering::SeqCst);
                    if let Some(hwnd) = find_main_window_hwnd() {
                        show_window_on_gui_thread(hwnd);
                    }
                    tray_visibility_changed = true;
                    self.request_async_refresh(ctx);
                }
                TrayUiNotification::HideRequested => {
                    self.hide_to_tray(ctx);
                    tray_visibility_changed = true;
                }
                TrayUiNotification::QuitRequested => {
                    self.quit_requested_at.get_or_insert_with(Instant::now);
                    self.stop_flag.store(true, Ordering::SeqCst);
                    self.update_cancel.store(true, Ordering::Relaxed);
                    self.smart_fn_lock.request_stop();
                    self.ai_engine.notify_state_changed();
                }
                TrayUiNotification::ToggleFullSpeedRequested => {
                    let live_full = self
                        .hw
                        .get_fan_full_speed()
                        .unwrap_or(self.snap.gamezone_state.fan_full_speed);
                    self.toggle_fan_full_speed(!live_full);
                }
                TrayUiNotification::PowerModeChanged {
                    mode,
                    fan_full_speed,
                } => {
                    self.on_mode_transitioned(mode, fan_full_speed);
                }
                TrayUiNotification::CoolShutdownStarted(mode) => {
                    self.on_mode_transitioned(mode, true);
                }
                TrayUiNotification::Toast { message, is_err } => self.notify(message, is_err),
                TrayUiNotification::VisibilityChanged(visible) => {
                    tray_visibility_changed = true;
                    if visible && self.window_visible.load(Ordering::SeqCst) {
                        self.request_async_refresh(ctx);
                    }
                }
            }
        }
        if tray_visibility_changed {
            let interval = if self.window_visible.load(Ordering::SeqCst) {
                self.config.ui.telemetry_interval_ms
            } else {
                self.config.ui.tray_telemetry_interval_ms
            };
            self.telemetry_interval_ms.store(interval, Ordering::Relaxed);
        }
    }
}

fn sidebar_nav_item(ui: &mut Ui, icon: IconKind, label: &str, selected: bool) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 32.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let sel_t = motion::ease_out_cubic(motion::animate_t(
            ui.ctx(),
            response.id.with("nav_sel"),
            if selected { 1.0 } else { 0.0 },
            motion::DUR_NORMAL,
        ));
        let hov_t = motion::ease_out_cubic(motion::animate_t(
            ui.ctx(),
            response.id.with("nav_hov"),
            if hovered && !selected { 1.0 } else { 0.0 },
            motion::DUR_FAST,
        ));

        let hover_fill = motion::lerp_color(Color32::TRANSPARENT, BG_HOVER, hov_t);
        let fill = motion::lerp_color(hover_fill, BG_ACTIVE, sel_t);
        let border_alpha = (BORDER_STRONG.a() as f32 * sel_t).round() as u8;

        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(7), fill);
        if border_alpha > 2 {
            painter.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        BORDER_STRONG.r(),
                        BORDER_STRONG.g(),
                        BORDER_STRONG.b(),
                        border_alpha,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        }

        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(8),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Inside,
            );
        }

        let icon_base = motion::lerp_color(TEXT_MUTED, TEXT_PRIMARY, hov_t);
        let icon_color = motion::lerp_color(icon_base, ACCENT_QUIET, sel_t);
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Vec2::splat(15.0),
        );
        paint_icon(painter, icon_rect, icon, icon_color);

        let text_color = motion::lerp_color(TEXT_MUTED, TEXT_PRIMARY, sel_t.max(hov_t));
        let galley = painter.layout_no_wrap(
            label.to_owned(),
            FontId::new(13.0, FontFamily::Proportional),
            text_color,
        );
        painter.galley(
            Pos2::new(rect.left() + 34.0, optical_galley_y(&galley, rect.center().y)),
            galley,
            text_color,
        );
    }

    let lbl_owned = label.to_owned();
    response.widget_info(move || {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, &lbl_owned)
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
fn sidebar_action_row(
    ui: &mut Ui,
    icon: IconKind,
    label: &str,
    accent: Option<Color32>,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), 28.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let painter = ui.painter();
        let color = if let Some(c) = accent {
            let fill_alpha = if hovered { 38 } else { 24 };
            let border_alpha = if hovered { 205 } else { 140 };
            painter.rect_filled(
                rect,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), fill_alpha),
            );
            painter.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), border_alpha),
                ),
                egui::StrokeKind::Inside,
            );
            c
        } else {
            if hovered {
                painter.rect_filled(rect, CornerRadius::same(6), BG_HOVER);
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(6),
                    Stroke::new(1.0_f32, BORDER_SUBTLE),
                    egui::StrokeKind::Inside,
                );
            }
            if hovered { TEXT_PRIMARY } else { TEXT_MUTED }
        };

        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(7),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Inside,
            );
        }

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
            Pos2::new(rect.left() + 30.0, optical_galley_y(&galley, rect.center().y)),
            galley,
            color,
        );
    }

    let lbl_owned = label.to_owned();
    response.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &lbl_owned)
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn sidebar_lang_pill(ui: &mut Ui, current: Language) -> egui::Response {
    let desired = Vec2::new(66.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());

    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(11), BG_WELL);
        p.rect_stroke(
            rect,
            CornerRadius::same(11),
            Stroke::new(1.0_f32, if hovered { BORDER_STRONG } else { BORDER_SUBTLE }),
            egui::StrokeKind::Inside,
        );

        if response.has_focus() {
            p.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(12),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Inside,
            );
        }

        let inner = rect.shrink(2.0);
        let half_w = inner.width() * 0.5;
        let en_rect = Rect::from_min_size(inner.min, Vec2::new(half_w, inner.height()));
        let ro_rect = Rect::from_min_size(
            Pos2::new(inner.min.x + half_w, inner.min.y),
            Vec2::new(half_w, inner.height()),
        );

        for (seg_rect, code, active) in [
            (en_rect, "EN", current == Language::English),
            (ro_rect, "RO", current == Language::Romanian),
        ] {
            if active {
                p.rect_filled(
                    seg_rect,
                    CornerRadius::same(9),
                    Color32::from_rgba_unmultiplied(
                        ACCENT_QUIET.r(),
                        ACCENT_QUIET.g(),
                        ACCENT_QUIET.b(),
                        34,
                    ),
                );
                p.rect_stroke(
                    seg_rect,
                    CornerRadius::same(9),
                    Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(
                            ACCENT_QUIET.r(),
                            ACCENT_QUIET.g(),
                            ACCENT_QUIET.b(),
                            150,
                        ),
                    ),
                    egui::StrokeKind::Inside,
                );
            }
            let text_col = if active || hovered {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            };
            let galley = p.layout_no_wrap(
                code.to_owned(),
                FontId::new(10.5, font_semibold()),
                text_col,
            );
            p.galley(
                Pos2::new(
                    seg_rect.center().x - galley.size().x * 0.5,
                    optical_galley_y(&galley, seg_rect.center().y),
                ),
                galley,
                text_col,
            );
        }
    }

    let lang_a11y = format!("{} ({})", tr("Switch language", "Schimbă limba"), current.short_code());
    response.widget_info(move || {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &lang_a11y)
    });
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr(
            "Switch language (EN / RO)",
            "Schimbă limba (EN / RO)",
        ))
}

impl eframe::App for LenovoControlApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG_CANVAS.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ensure_dark_win32_surface();

        self.process_background_events(ctx);

        // Clean tray-requested shutdown: defer ViewportCommand::Close briefly while dGPU SetupAPI
        // restart is active (bounded at 4s) so we never leave the NVIDIA adapter disabled.
        if let Some(started) = self.quit_requested_at {
            if !self.dgpu_restarting.load(Ordering::Acquire)
                || started.elapsed() >= Duration::from_secs(4)
            {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            return;
        }

        // Intercept window close button (X) to minimize to tray
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.config.ui.close_to_tray
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }

        // Auto-heal visibility flag if OS restored/uncloaked the window (e.g. single-instance relaunch)
        let os_hwnd = find_main_window_hwnd();
        if !self.window_visible.load(Ordering::SeqCst) {
            let os_shown = os_hwnd.is_some_and(is_window_shown_on_os);
            if os_shown {
                if let Some(hwnd) = os_hwnd {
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

        // Skip rendering while displays are off (Modern Standby), suspending, or minimized.
        if !self.display_on.load(Ordering::Relaxed)
            || self.system_suspended.load(Ordering::Relaxed)
            || os_hwnd.is_some_and(is_window_iconic)
        {
            return;
        }

        ctx.request_repaint_after(Duration::from_millis(500));

        {
            let guard = self.telemetry.read();
            if guard.generation != self.cached_telemetry_gen {
                self.cached_telemetry = guard.clone();
                self.cached_telemetry_gen = guard.generation;
            }
        }
        let tel_snapshot = self.cached_telemetry.clone();
        let live_on_ac = if tel_snapshot.history.is_empty() {
            self.snap.on_ac
        } else {
            tel_snapshot.latest.battery.on_ac
        };

        // Compute modal state before rendering background panels so Tab focus stays contained
        // inside any open modal and returns to the triggering control on close.
        let any_modal_open = self.pending_gpu_reboot_mode.is_some() || self.show_specs_modal;
        if any_modal_open && !self.prev_any_modal {
            self.last_modal_trigger_id = ctx.memory(|m| m.focused());
            self.modal_needs_initial_focus = true;
        } else if !any_modal_open && self.prev_any_modal {
            self.modal_needs_initial_focus = false;
            if let Some(id) = self.last_modal_trigger_id.take() {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        self.prev_any_modal = any_modal_open;

        // Left Navigation Rail (right-edge divider only, no 4-sided border)
        let side_resp = egui::SidePanel::left("lenovo_sidebar")
            .resizable(false)
            .exact_width(214.0)
            .frame(
                Frame::new()
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::symmetric(12, 12)),
            )
            .show(ctx, |ui| {
                if any_modal_open {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 5.0;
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
                            let model_sub = if self.snap.machine.model_name.trim().is_empty() {
                                tr("System Specs", "Specificații sistem")
                            } else {
                                self.snap.machine.model_name.trim()
                            };
                            ui.vertical(|ui| {
                                ui.set_max_width(124.0);
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.add(
                                    egui::Label::new(strong_text(
                                        "LenovoControl",
                                        14.0,
                                        TEXT_PRIMARY,
                                    ))
                                    .truncate(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(model_sub)
                                            .size(10.5)
                                            .color(if header_hov { ACCENT_QUIET } else { TEXT_MUTED }),
                                    )
                                    .truncate(),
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
                let header_hover = if is_ro() {
                    format!(
                        "{} — clic pentru specificațiile complete (CPU, GPU, RAM, SSD, BIOS)",
                        self.snap.machine.model_name
                    )
                } else {
                    format!(
                        "{} — click for full system specs (CPU, GPU, RAM, SSD, BIOS)",
                        self.snap.machine.model_name
                    )
                };
                let header_click = ui
                    .interact(header_frame.response.rect, header_id, Sense::click())
                    .on_hover_text(header_hover);
                let header_a11y = if self.snap.machine.model_name.trim().is_empty() {
                    tr("System Specs", "Specificații sistem").to_string()
                } else {
                    format!(
                        "{} — {}",
                        self.snap.machine.model_name.trim(),
                        tr("System Specs", "Specificații sistem")
                    )
                };
                header_click.widget_info(move || {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &header_a11y)
                });
                if header_click.has_focus() {
                    ui.painter().rect_stroke(
                        header_frame.response.rect.expand(1.5),
                        CornerRadius::same(9),
                        Stroke::new(1.5_f32, ACCENT_QUIET),
                        egui::StrokeKind::Inside,
                    );
                }
                ui.data_mut(|d| d.insert_temp(header_id, header_click.hovered()));
                if header_click.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if header_click.clicked() {
                    if self.system_specs.is_none() {
                        self.request_async_specs(ctx);
                    }
                    self.reveal_serial = false;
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
                                .unwrap_or_else(|| tr("Unknown", "Necunoscut"));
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

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                let nav_items = [
                    (Tab::Dashboard, IconKind::Dashboard, "Dashboard", "Ctrl+1"),
                    (
                        Tab::Fans,
                        IconKind::Sliders,
                        tr("Custom Mode", "Mod Custom"),
                        "Ctrl+2",
                    ),
                    (
                        Tab::Battery,
                        IconKind::Battery,
                        tr("Battery", "Baterie"),
                        "Ctrl+3",
                    ),
                    (
                        Tab::Hardware,
                        IconKind::Hardware,
                        "Hardware & Display",
                        "Ctrl+4",
                    ),
                    (
                        Tab::Automation,
                        IconKind::Automation,
                        tr("Automation", "Automatizări"),
                        "Ctrl+5",
                    ),
                    (
                        Tab::Settings,
                        IconKind::Settings,
                        tr("Settings", "Setări"),
                        "Ctrl+6",
                    ),
                ];
                let has_update_dot = matches!(
                    self.update_state,
                    UpdateState::Available(_) | UpdateState::ReadyToInstall { .. }
                );
                let mut active_nav_rect: Option<Rect> = None;
                for (tab, icon, label, shortcut) in nav_items {
                    let tip = if tab == Tab::Settings && has_update_dot {
                        format!(
                            "{label} ({shortcut}) · {}",
                            tr("Update available", "Actualizare disponibilă")
                        )
                    } else {
                        format!("{label} ({shortcut})")
                    };
                    let resp = sidebar_nav_item(ui, icon, label, self.tab == tab)
                        .on_hover_text(tip);
                    if tab == Tab::Settings && has_update_dot && ui.is_rect_visible(resp.rect) {
                        let pill_lbl = tr("Update", "Nou");
                        let galley = ui.painter().layout_no_wrap(
                            pill_lbl.to_owned(),
                            FontId::new(9.5, font_semibold()),
                            ACCENT_OK,
                        );
                        let pill_w = galley.size().x + 10.0;
                        let pill_rect = Rect::from_center_size(
                            Pos2::new(resp.rect.right() - 6.0 - pill_w * 0.5, resp.rect.center().y),
                            Vec2::new(pill_w, 16.0),
                        );
                        ui.painter().rect_filled(
                            pill_rect,
                            CornerRadius::same(8),
                            Color32::from_rgba_unmultiplied(
                                ACCENT_OK.r(),
                                ACCENT_OK.g(),
                                ACCENT_OK.b(),
                                32,
                            ),
                        );
                        ui.painter().rect_stroke(
                            pill_rect,
                            CornerRadius::same(8),
                            Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(
                                    ACCENT_OK.r(),
                                    ACCENT_OK.g(),
                                    ACCENT_OK.b(),
                                    145,
                                ),
                            ),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().galley(
                            Pos2::new(
                                pill_rect.center().x - galley.size().x * 0.5,
                                optical_galley_y(&galley, pill_rect.center().y),
                            ),
                            galley,
                            ACCENT_OK,
                        );
                    }
                    if self.tab == tab {
                        active_nav_rect = Some(resp.rect);
                    }
                    if resp.clicked() {
                        self.tab = tab;
                        if tab == Tab::Settings {
                            self.autostart_mode = autostart::current_autostart_mode();
                            if !self.services_state.loaded && !self.services_state.loading {
                                self.request_async_services(ctx);
                            }
                        }
                    }
                    ui.add_space(2.0);
                }
                // Gliding 3x18px active rail indicator across the 5 sidebar tabs
                if let Some(target_rect) = active_nav_rect {
                    let rail_y = motion::animate_t(
                        ctx,
                        egui::Id::new("lenovo_sidebar_active_rail_y"),
                        target_rect.center().y,
                        motion::DUR_NORMAL,
                    );
                    let rail = Rect::from_center_size(
                        Pos2::new(target_rect.left() + 2.5, rail_y),
                        Vec2::new(3.0, 18.0),
                    );
                    ui.painter()
                        .rect_filled(rail, CornerRadius::same(2), ACCENT_QUIET);
                }

                let cool_remaining = self
                    .cool_shutdown_state
                    .read()
                    .as_ref()
                    .map(|st| st.deadline.saturating_duration_since(Instant::now()));
                let cool_mins = self.config.ui.cool_shutdown_minutes_clamped();

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if sidebar_action_row(
                        ui,
                        IconKind::MinimizeTray,
                        tr("Hide to Tray", "Ascunde în Tray"),
                        None,
                    )
                    .clicked()
                    {
                        self.hide_to_tray(ctx);
                    }
                    ui.add_space(2.0);
                    if sidebar_action_row(
                        ui,
                        IconKind::Refresh,
                        tr("Refresh", "Reîmprospătează"),
                        None,
                    )
                    .on_hover_text(tr("Refresh hardware state (F5)", "Reîmprospătează starea hardware (F5)"))
                    .clicked()
                    {
                        self.request_async_refresh(ctx);
                        self.notify(
                            tr(
                                "Refreshing hardware state...",
                                "Se reîmprospătează starea hardware...",
                            ),
                            false,
                        );
                    }
                    ui.add_space(2.0);
                    let cool_label = if let Some(rem) = cool_remaining {
                        let s = rem.as_secs();
                        if is_ro() {
                            format!("Anulează ({:02}:{:02})", s / 60, s % 60)
                        } else {
                            format!("Cancel ({:02}:{:02})", s / 60, s % 60)
                        }
                    } else {
                        format!("Cool Shutdown ({cool_mins}m)")
                    };
                    let cool_accent = cool_remaining.map(|_| ACCENT_PERFORMANCE);
                    let cool_hover = if is_ro() {
                        format!(
                            "Pornește Full Speed și oprește Windows automat după {cool_mins} min.\nClick pentru a alege durata și a confirma."
                        )
                    } else {
                        format!(
                            "Runs fans at Full Speed and shuts down Windows automatically after {cool_mins} min.\nClick to pick duration and confirm."
                        )
                    };
                    let sidebar_cool_popup_id = ui.id().with("sidebar_cool_shutdown_popup");
                    let cool_resp =
                        sidebar_action_row(ui, IconKind::Snowflake, &cool_label, cool_accent)
                            .on_hover_text(cool_hover);
                    if cool_resp.clicked() {
                        if cool_remaining.is_some() {
                            self.stop_cool_shutdown();
                        } else {
                            ui.memory_mut(|m| m.toggle_popup(sidebar_cool_popup_id));
                        }
                    }
                    let mut sidebar_menu_choice = None;
                    egui::popup_above_or_below_widget(
                        ui,
                        sidebar_cool_popup_id,
                        &cool_resp,
                        egui::AboveOrBelow::Above,
                        egui::PopupCloseBehavior::CloseOnClickOutside,
                        |ui| {
                            ui.set_min_width(210.0);
                            sidebar_menu_choice =
                                cool_shutdown_context_menu(ui, cool_mins, cool_remaining.is_some());
                        },
                    );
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
                                ui.memory_mut(|m| m.close_popup());
                            }
                            CoolShutdownMenuChoice::Cancel => {
                                self.stop_cool_shutdown();
                                ui.memory_mut(|m| m.close_popup());
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr("Language", "Limbă"))
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let cur_lang = self.config.ui.language;
                            if sidebar_lang_pill(ui, cur_lang).clicked() {
                                let next = if cur_lang == Language::English {
                                    Language::Romanian
                                } else {
                                    Language::English
                                };
                                self.switch_language(next);
                            }
                        });
                    });
                });
            });
        let side_rect = side_resp.response.rect;
        ctx.layer_painter(side_resp.response.layer_id).line_segment(
            [
                Pos2::new(side_rect.right() - 0.5, side_rect.top()),
                Pos2::new(side_rect.right() - 0.5, side_rect.bottom()),
            ],
            Stroke::new(1.0_f32, BORDER_SUBTLE),
        );

        // Main Central Panel
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG_CANVAS)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ctx, |ui| {
                if any_modal_open {
                    ui.disable();
                }
                // Non-elevated UAC warning banner
                if !self.snap.is_elevated {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            ACCENT_WARN.r(),
                            ACCENT_WARN.g(),
                            ACCENT_WARN.b(),
                            22,
                        ))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                ACCENT_WARN.r(),
                                ACCENT_WARN.g(),
                                ACCENT_WARN.b(),
                                130,
                            ),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                draw_icon(ui, IconKind::Warning, 15.0, ACCENT_WARN);
                                let text_w = (ui.available_width() - 180.0).max(160.0);
                                ui.add_sized(
                                    Vec2::new(text_w, 0.0),
                                    egui::Label::new(
                                        RichText::new(tr(
                                            "Running in standard mode — fan, battery, and hardware controls require Administrator privileges.",
                                            "Rulează în mod standard — controlul ventilatoarelor, bateriei și hardware-ului necesită drepturi de Administrator.",
                                        ))
                                        .size(12.5)
                                        .color(ACCENT_WARN),
                                    )
                                    .wrap(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_button(
                                            ui,
                                            IconKind::Lock,
                                            tr("Restart as Admin", "Repornește ca Admin"),
                                            Some(ACCENT_WARN),
                                            true,
                                        )
                                        .clicked()
                                            && relaunch_as_admin()
                                        {
                                            self.allow_close = true;
                                            self.stop_flag.store(true, Ordering::SeqCst);
                                            self.smart_fn_lock.request_stop();
                                            self.ai_engine.notify_state_changed();
                                            ctx.send_viewport_cmd(ViewportCommand::Close);
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(10.0);
                }

                // Non-blocking compatibility notice on machines without Lenovo GameZone WMI
                if self.snap.machine.support_tier == SupportTier::Unsupported
                    && !self.compat_banner_dismissed
                {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            ACCENT_QUIET.r(),
                            ACCENT_QUIET.g(),
                            ACCENT_QUIET.b(),
                            18,
                        ))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                ACCENT_QUIET.r(),
                                ACCENT_QUIET.g(),
                                ACCENT_QUIET.b(),
                                110,
                            ),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                draw_icon(ui, IconKind::Info, 15.0, ACCENT_QUIET);
                                let text_w = (ui.available_width() - 48.0).max(160.0);
                                let compat_msg = if is_ro() {
                                    format!(
                                        "{} nu expune interfața Lenovo WMI GameZone — telemetria live rămâne activă, iar controalele specifice Lenovo sunt dezactivate.",
                                        self.snap.machine.model_name
                                    )
                                } else {
                                    format!(
                                        "{} does not expose the Lenovo WMI GameZone interface — live telemetry remains active, while Lenovo-specific controls are disabled.",
                                        self.snap.machine.model_name
                                    )
                                };
                                ui.add_sized(
                                    Vec2::new(text_w, 0.0),
                                    egui::Label::new(
                                        RichText::new(compat_msg)
                                            .size(12.0)
                                            .color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if close_icon_button(
                                            ui,
                                            tr("Dismiss message", "Ascunde mesajul"),
                                        )
                                        .clicked()
                                        {
                                            self.compat_banner_dismissed = true;
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(10.0);
                }

                // Update banner (Available, Downloading, Verifying, ReadyToInstall; dismissible only while Available)
                let show_update_banner = match &self.update_state {
                    UpdateState::Available(_) => !self.update_banner_dismissed,
                    UpdateState::Downloading { .. }
                    | UpdateState::Verifying(_)
                    | UpdateState::ReadyToInstall { .. } => true,
                    _ => false,
                };
                if show_update_banner {
                    let upd_snapshot = self.update_state.clone();
                    let accent = match upd_snapshot {
                        UpdateState::Downloading { .. } | UpdateState::Verifying(_) => ACCENT_QUIET,
                        _ => ACCENT_OK,
                    };
                    let is_elev = self.snap.is_elevated;
                    let admin_tip = tr(
                        "Requires Administrator privileges — use Restart as Admin above.",
                        "Necesită drepturi de Administrator — folosește butonul Restart ca Admin de sus.",
                    );
                    let mut start_dl: Option<ReleaseInfo> = None;
                    let mut cancel_dl = false;
                    let mut apply_now = false;
                    let mut open_url: Option<String> = None;

                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            accent.r(),
                            accent.g(),
                            accent.b(),
                            20,
                        ))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                accent.r(),
                                accent.g(),
                                accent.b(),
                                135,
                            ),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                draw_icon(ui, IconKind::Download, 15.0, accent);
                                let msg = match &upd_snapshot {
                                    UpdateState::Available(info) => {
                                        if is_ro() {
                                            format!(
                                                "Versiune nouă disponibilă: {} (ai v{})",
                                                info.tag_name,
                                                updater::CURRENT_VERSION
                                            )
                                        } else {
                                            format!(
                                                "New update available: {} (current v{})",
                                                info.tag_name,
                                                updater::CURRENT_VERSION
                                            )
                                        }
                                    }
                                    UpdateState::Downloading {
                                        info,
                                        downloaded,
                                        total,
                                    } => {
                                        let detail = if let Some(tot) = total.filter(|&t| t > 0) {
                                            let pct = ((*downloaded as f64 / tot as f64) * 100.0)
                                                .clamp(0.0, 100.0);
                                            format!(
                                                "{} / {} ({pct:.0}%)",
                                                format_mb(*downloaded),
                                                format_mb(tot)
                                            )
                                        } else {
                                            format_mb(*downloaded)
                                        };
                                        if is_ro() {
                                            format!("Se descarcă {} — {detail}", info.tag_name)
                                        } else {
                                            format!("Downloading {} — {detail}", info.tag_name)
                                        }
                                    }
                                    UpdateState::Verifying(info) => {
                                        if is_ro() {
                                            format!(
                                                "Se verifică SHA-256 pentru {}...",
                                                info.tag_name
                                            )
                                        } else {
                                            format!(
                                                "Verifying SHA-256 for {}...",
                                                info.tag_name
                                            )
                                        }
                                    }
                                    UpdateState::ReadyToInstall { info, .. } => {
                                        if is_ro() {
                                            format!(
                                                "{} verificată și gata de instalat.",
                                                info.tag_name
                                            )
                                        } else {
                                            format!(
                                                "{} verified and ready to install.",
                                                info.tag_name
                                            )
                                        }
                                    }
                                    _ => String::new(),
                                };
                                let reserve_w = match &upd_snapshot {
                                    UpdateState::Available(_) if !is_elev => 310.0,
                                    UpdateState::ReadyToInstall { .. } => 210.0,
                                    _ => 185.0,
                                };
                                let text_w = (ui.available_width() - reserve_w).max(140.0);
                                ui.add_sized(
                                    Vec2::new(text_w, 0.0),
                                    egui::Label::new(strong_text(msg, 12.5, TEXT_PRIMARY)).wrap(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| match &upd_snapshot {
                                        UpdateState::Available(info) => {
                                            if close_icon_button(ui, tr("Dismiss", "Ascunde"))
                                                .clicked()
                                            {
                                                self.update_banner_dismissed = true;
                                            }
                                            let btn = icon_button(
                                                ui,
                                                IconKind::Download,
                                                tr("Update Now", "Actualizează"),
                                                Some(ACCENT_OK),
                                                is_elev,
                                            )
                                            .on_disabled_hover_text(admin_tip);
                                            if is_elev && btn.clicked() {
                                                start_dl = Some(info.clone());
                                            }
                                            if !is_elev
                                                && icon_button(
                                                    ui,
                                                    IconKind::Info,
                                                    tr("Release Page", "Pagina Release"),
                                                    None,
                                                    true,
                                                )
                                                .clicked()
                                            {
                                                open_url = Some(info.html_url.clone());
                                            }
                                        }
                                        UpdateState::Downloading { .. } => {
                                            if icon_button(
                                                ui,
                                                IconKind::Close,
                                                tr("Cancel", "Anulează"),
                                                Some(ACCENT_WARN),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                cancel_dl = true;
                                            }
                                        }
                                        UpdateState::Verifying(_) => {}
                                        UpdateState::ReadyToInstall { .. } => {
                                            let btn = icon_button(
                                                ui,
                                                IconKind::Bolt,
                                                tr("Restart & Update", "Repornește & Actualizează"),
                                                Some(ACCENT_OK),
                                                is_elev,
                                            )
                                            .on_disabled_hover_text(admin_tip);
                                            if is_elev && btn.clicked() {
                                                apply_now = true;
                                            }
                                        }
                                        _ => {}
                                    },
                                );
                            });
                            if let UpdateState::Downloading {
                                downloaded, total, ..
                            } = &upd_snapshot
                            {
                                ui.add_space(6.0);
                                let frac = match total.filter(|&t| t > 0) {
                                    Some(tot) => (*downloaded as f32 / tot as f32).clamp(0.02, 1.0),
                                    None => 0.35,
                                };
                                meter_bar(ui, frac, ACCENT_QUIET);
                            } else if matches!(upd_snapshot, UpdateState::Verifying(_)) {
                                ui.add_space(6.0);
                                meter_bar(ui, 0.96, ACCENT_QUIET);
                            }
                        });

                    if let Some(info) = start_dl {
                        self.start_update_download(info, ctx);
                    }
                    if cancel_dl {
                        self.cancel_update_download();
                    }
                    if apply_now {
                        self.apply_staged_update(ctx);
                    }
                    if let Some(url) = open_url {
                        if !updater::open_release_url(&url) {
                            self.notify(
                                tr(
                                    "Could not open release page in browser.",
                                    "Nu s-a putut deschide pagina de release în browser.",
                                ),
                                true,
                            );
                        }
                    }
                    ui.add_space(10.0);
                }

                // Active Cool Shutdown countdown banner with instant Cancel button
                let active_cool = self.cool_shutdown_state.read().clone();
                if let Some(st) = active_cool {
                    let rem = st.deadline.saturating_duration_since(Instant::now());
                    let secs = rem.as_secs();
                    let total_secs = st.total.as_secs().max(1);
                    let frac = (secs as f32 / total_secs as f32).clamp(0.0, 1.0);
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(
                            ACCENT_PERFORMANCE.r(),
                            ACCENT_PERFORMANCE.g(),
                            ACCENT_PERFORMANCE.b(),
                            24,
                        ))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                ACCENT_PERFORMANCE.r(),
                                ACCENT_PERFORMANCE.g(),
                                ACCENT_PERFORMANCE.b(),
                                150,
                            ),
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(12, 9))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                draw_icon(ui, IconKind::Snowflake, 15.0, ACCENT_PERFORMANCE);
                                let text_w = (ui.available_width() - 165.0).max(160.0);
                                let banner_txt = if is_ro() {
                                    format!(
                                        "Cool Shutdown activ — ventilatoare la maxim · Oprire Windows în {:02}:{:02}",
                                        secs / 60,
                                        secs % 60
                                    )
                                } else {
                                    format!(
                                        "Cool Shutdown active — fans at max · Windows shutdown in {:02}:{:02}",
                                        secs / 60,
                                        secs % 60
                                    )
                                };
                                ui.add_sized(
                                    Vec2::new(text_w, 0.0),
                                    egui::Label::new(
                                        RichText::new(banner_txt)
                                            .monospace()
                                            .size(12.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if icon_button(
                                            ui,
                                            IconKind::Reset,
                                            tr("Cancel", "Anulează"),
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

                if self.tab != self.last_rendered_tab {
                    self.last_rendered_tab = self.tab;
                    self.tab_changed_at = Instant::now();
                }
                let tab_anim_t = if motion::animations_enabled() {
                    let elapsed = self.tab_changed_at.elapsed().as_secs_f32();
                    if elapsed < 0.22 {
                        ctx.request_repaint();
                        motion::ease_out_cubic(elapsed / 0.22)
                    } else {
                        1.0
                    }
                } else {
                    1.0
                };

                let viewport_w = ui.available_width();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(viewport_w);
                        if tab_anim_t < 0.999 {
                            ui.add_space((1.0 - tab_anim_t) * 9.0);
                            ui.multiply_opacity(0.35 + 0.65 * tab_anim_t);
                        }
                        match self.tab {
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
                                        if m != PowerMode::Custom
                                            && self.full_speed_prev_mode.is_some()
                                        {
                                            let prev_mode = self.full_speed_prev_mode.take();
                                            let restore_custom = std::mem::take(
                                                &mut self.full_speed_saved_custom_limits,
                                            );
                                            let limits_to_restore: Vec<(PowerLimitSpec, u32)> =
                                                if crate::hardware::telemetry::read_ac_online() {
                                                    restore_custom.clone()
                                                } else {
                                                    Vec::new()
                                                };
                                            match self.hw.set_fan_full_speed_with_limits(
                                                false,
                                                &limits_to_restore,
                                                Some(m),
                                                None,
                                            ) {
                                                Ok(res) => {
                                                    let actual = res.power_mode.unwrap_or(m);
                                                    for (id, val) in &res.applied_limits {
                                                        if let Some(s) = self
                                                            .snap
                                                            .power_limits
                                                            .iter_mut()
                                                            .find(|s| s.id == *id)
                                                        {
                                                            s.current_value = *val;
                                                        }
                                                        self.update_last_applied_limit(*id, *val);
                                                    }
                                                    self.on_mode_transitioned(
                                                        actual,
                                                        res.full_speed,
                                                    );
                                                    if actual != m {
                                                        let msg = if is_ro() {
                                                            format!(
                                                                "BIOS-ul a păstrat modul {} (modul {} indisponibil acum)",
                                                                actual.label(),
                                                                m.label()
                                                            )
                                                        } else {
                                                            format!(
                                                                "BIOS kept {} mode ({} mode unavailable right now)",
                                                                actual.label(),
                                                                m.label()
                                                            )
                                                        };
                                                        self.notify(msg, true);
                                                    } else if !res.failed_limits.is_empty() {
                                                        let list = res.failed_limits.join(", ");
                                                        let msg = if is_ro() {
                                                            format!(
                                                                "Mod Putere → {} (Full Speed oprit), dar unele limite Custom nu s-au restaurat: {list}.",
                                                                actual.label()
                                                            )
                                                        } else {
                                                            format!(
                                                                "Power Mode → {} (Full Speed disabled), but some Custom limits could not be restored: {list}.",
                                                                actual.label()
                                                            )
                                                        };
                                                        self.notify(msg, true);
                                                    } else {
                                                        self.notify(
                                                            format!(
                                                                "{} → {}",
                                                                tr("Power Mode", "Mod Putere"),
                                                                actual.label()
                                                            ),
                                                            false,
                                                        );
                                                    }
                                                }
                                                Err(e) => {
                                                    self.full_speed_prev_mode = prev_mode;
                                                    self.full_speed_saved_custom_limits =
                                                        restore_custom;
                                                    let friendly =
                                                        friendly_hw_error(&e.to_string());
                                                    let msg = if is_ro() {
                                                        format!("Eroare Mod Putere: {friendly}")
                                                    } else {
                                                        format!("Power Mode error: {friendly}")
                                                    };
                                                    self.notify(msg, true);
                                                }
                                            }
                                            continue;
                                        }
                                        match self.hw.set_power_mode_detailed(m) {
                                            Ok(res) => {
                                                let actual = res.mode;
                                                let mut fan_full_speed = res.fan_full_speed;
                                                if res.cleared_stale_full_speed
                                                    && actual == PowerMode::Custom
                                                {
                                                    if let Some((curve, ladder)) = self
                                                        .custom_curve_for_restore()
                                                        .filter(|(c, l)| c.rpm_points != *l)
                                                    {
                                                        if self
                                                            .hw
                                                            .apply_custom_fan_curve(
                                                                &curve, &ladder,
                                                            )
                                                            .is_ok()
                                                        {
                                                            self.snap.active_fan_curve = curve;
                                                            fan_full_speed = false;
                                                        }
                                                    }
                                                }
                                                self.on_mode_transitioned(actual, fan_full_speed);
                                                if actual != m {
                                                    let msg = if is_ro() {
                                                        format!(
                                                            "BIOS-ul a păstrat modul {} (modul {} indisponibil acum)",
                                                            actual.label(),
                                                            m.label()
                                                        )
                                                    } else {
                                                        format!(
                                                            "BIOS kept {} mode ({} mode unavailable right now)",
                                                            actual.label(),
                                                            m.label()
                                                        )
                                                    };
                                                    self.notify(msg, true);
                                                } else {
                                                    self.notify(
                                                        format!(
                                                            "{} → {}",
                                                            tr("Power Mode", "Mod Putere"),
                                                            actual.label()
                                                        ),
                                                        false,
                                                    );
                                                }
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Mod Putere: {friendly}")
                                                } else {
                                                    format!("Power Mode error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    DashboardAction::SetAiEngine(enabled) => {
                                        let synced_llt = self.ai_engine.set_enabled(enabled);
                                        self.config.ai_engine_balanced = enabled;
                                        let _ = self.config.save();
                                        let sync_hint = if synced_llt {
                                            tr(
                                                " (synced with Legion Toolkit)",
                                                " (sincronizat cu Legion Toolkit)",
                                            )
                                        } else {
                                            ""
                                        };
                                        let msg = if enabled {
                                            if is_ro() {
                                                format!(
                                                    "AI Engine (Balanced) pornit — detectează jocurile pe AC{sync_hint}"
                                                )
                                            } else {
                                                format!(
                                                    "AI Engine (Balanced) enabled — detects games on AC{sync_hint}"
                                                )
                                            }
                                        } else if is_ro() {
                                            format!(
                                                "AI Engine (Balanced) oprit — SubMode resetat la 0{sync_hint}"
                                            )
                                        } else {
                                            format!(
                                                "AI Engine (Balanced) disabled — SubMode reset to 0{sync_hint}"
                                            )
                                        };
                                        self.notify(msg, false);
                                    }
                                    DashboardAction::OpenCustomEditor => {
                                        self.tab = Tab::Fans;
                                        self.custom_mode_section = CustomModeSection::Limits;
                                    }
                                    DashboardAction::SetFullSpeed(v) => {
                                        self.toggle_fan_full_speed(v);
                                    }
                                    DashboardAction::SetBatteryMode(m) => {
                                        match self.hw.set_battery_charge_mode(m) {
                                            Ok(()) => {
                                                self.snap.energy_state.battery_mode = Some(m);
                                                let msg = if is_ro() {
                                                    format!("Baterie → {}", m.label())
                                                } else {
                                                    format!("Battery → {}", m.label())
                                                };
                                                self.notify(msg, false);
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Baterie: {friendly}")
                                                } else {
                                                    format!("Battery error: {friendly}")
                                                };
                                                self.notify(msg, true);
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
                                                        tr(
                                                            "Overnight Charging enabled",
                                                            "Încărcare de Noapte pornită",
                                                        )
                                                    } else {
                                                        tr(
                                                            "Overnight Charging disabled",
                                                            "Încărcare de Noapte oprită",
                                                        )
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Încărcare de Noapte: {friendly}")
                                                } else {
                                                    format!("Overnight Charging error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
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
                                            let msg = if is_ro() {
                                                format!("Eroare salvare layout Dashboard: {e}")
                                            } else {
                                                format!("Dashboard layout save error: {e}")
                                            };
                                            self.notify(msg, true);
                                        }
                                    }
                                    DashboardAction::SetRefreshRate(hz) => {
                                        match self.hw.set_refresh_rate(hz) {
                                            Ok(()) => {
                                                self.snap.display.current_hz = hz;
                                                self.notify(
                                                    format!(
                                                        "{} → {hz} Hz",
                                                        tr("Refresh Rate", "Rată refresh")
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Rată refresh: {friendly}")
                                                } else {
                                                    format!("Refresh Rate error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    DashboardAction::SetWinKeyLock(v) => {
                                        match self.hw.set_win_key_lock(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.win_key_locked = v;
                                                self.notify(
                                                    if v {
                                                        tr("Win Key locked", "Win Key blocat")
                                                    } else {
                                                        tr("Win Key unlocked", "Win Key activ")
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Win Key: {friendly}")
                                                } else {
                                                    format!("Win Key error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    DashboardAction::SetKeyboardBacklight(state) => {
                                        match self.hw.set_keyboard_backlight(state) {
                                            Ok(actual) => {
                                                self.snap.keyboard_backlight.state = Some(actual);
                                                let msg = if is_ro() {
                                                    format!(
                                                        "Iluminare Tastatură → {}",
                                                        actual.label()
                                                    )
                                                } else {
                                                    format!(
                                                        "Keyboard Backlight → {}",
                                                        actual.label()
                                                    )
                                                };
                                                self.notify(msg, false);
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Iluminare Tastatură: {friendly}")
                                                } else {
                                                    format!("Keyboard Backlight error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Tab::Fans => {
                            let mut limit_actions = Vec::new();
                            let dirty_count =
                                count_dirty_limits(&self.snap.power_limits, &self.draft_limits);
                            let fan_curve_dirty =
                                self.fan_curve.rpm_points != self.snap.active_fan_curve.rpm_points;
                            render_custom_mode_header(
                                ui,
                                &self.snap,
                                &self.config,
                                live_on_ac,
                                self.full_speed_prev_mode,
                                &mut self.custom_mode_section,
                                dirty_count,
                                fan_curve_dirty,
                                &mut limit_actions,
                            );

                            match self.custom_mode_section {
                                CustomModeSection::Limits => {
                                    render_custom_limits_view(
                                        ui,
                                        &self.snap,
                                        &self.config,
                                        live_on_ac,
                                        self.full_speed_prev_mode,
                                        &mut self.draft_limits,
                                    );
                                }
                                CustomModeSection::FanCurve => {
                                    let mut actions = Vec::new();
                                    let cool_active = self.cool_shutdown_state.read().is_some();
                                    render_fans_content(
                                        ui,
                                        &self.snap,
                                        &tel_snapshot,
                                        &mut self.viewed_fan_mode,
                                        &mut self.fan_curve,
                                        &self.config,
                                        &mut self.new_preset_name,
                                        cool_active,
                                        true,
                                        &mut actions,
                                    );
                                    for act in actions {
                                        match act {
                                            FanUiAction::ToggleCoolShutdown => {
                                                if self.cool_shutdown_state.read().is_some() {
                                                    self.stop_cool_shutdown();
                                                } else {
                                                    let mins = self
                                                        .config
                                                        .ui
                                                        .cool_shutdown_minutes_clamped();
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
                                                self.toggle_fan_full_speed(v);
                                            }
                                            FanUiAction::SetFanCoolingBoost(v) => {
                                                match self.hw.set_fan_cooling_boost(v) {
                                                    Ok(actual) => {
                                                        self.snap.gamezone_state.fan_cooling_boost =
                                                            actual;
                                                        self.notify(
                                                            if actual {
                                                                tr(
                                                                    "Max Boost (BIOS) enabled",
                                                                    "Max Boost (BIOS) pornit",
                                                                )
                                                            } else {
                                                                tr(
                                                                    "Max Boost (BIOS) disabled",
                                                                    "Max Boost (BIOS) oprit",
                                                                )
                                                            },
                                                            false,
                                                        );
                                                    }
                                                    Err(e) => {
                                                        let friendly =
                                                            friendly_hw_error(&e.to_string());
                                                        let msg = if is_ro() {
                                                            format!("Eroare Max Boost: {friendly}")
                                                        } else {
                                                            format!("Max Boost error: {friendly}")
                                                        };
                                                        self.notify(msg, true);
                                                    }
                                                }
                                            }
                                            FanUiAction::ApplyCurve(curve) => {
                                                let ladder = self.snap.bios_default_curve.rpm_points;
                                                match self
                                                    .hw
                                                    .apply_custom_fan_curve(&curve, &ladder)
                                                {
                                                    Ok(()) => {
                                                        self.on_mode_transitioned(
                                                            PowerMode::Custom,
                                                            false,
                                                        );
                                                        self.snap.active_fan_curve = curve;
                                                        self.notify(
                                                            tr(
                                                                "Fan curve applied in Custom Mode.",
                                                                "Curba de ventilatoare a fost aplicată în Custom Mode.",
                                                            ),
                                                            false,
                                                        );
                                                    }
                                                    Err(e) => {
                                                        let friendly =
                                                            friendly_hw_error(&e.to_string());
                                                        let msg = if is_ro() {
                                                            format!(
                                                                "Eroare aplicare curbă: {friendly}"
                                                            )
                                                        } else {
                                                            format!(
                                                                "Fan curve apply error: {friendly}"
                                                            )
                                                        };
                                                        self.notify(msg, true);
                                                    }
                                                }
                                            }
                                            FanUiAction::OpenCustomLimitsEditor => {
                                                self.custom_mode_section =
                                                    CustomModeSection::Limits;
                                            }
                                            FanUiAction::LoadBiosModePreset(mode) => {
                                                self.load_bios_mode_into_custom(mode, true);
                                            }
                                            FanUiAction::LoadSavedPreset { name } => {
                                                self.load_saved_custom_preset(&name, false);
                                            }
                                            FanUiAction::SavePreset { name, rpm } => {
                                                self.save_current_custom_preset(name, rpm);
                                            }
                                            FanUiAction::DeleteSavedPreset { name } => {
                                                self.delete_saved_custom_preset(&name);
                                            }
                                            FanUiAction::ResetToBiosDefault => {
                                                self.fan_curve =
                                                    self.snap.bios_default_curve.clone();
                                                let ladder = self.snap.bios_default_curve.rpm_points;
                                                match self
                                                    .hw
                                                    .apply_custom_fan_curve(&self.fan_curve, &ladder)
                                                {
                                                    Ok(()) => {
                                                        self.on_mode_transitioned(
                                                            PowerMode::Custom,
                                                            false,
                                                        );
                                                        self.snap.active_fan_curve =
                                                            self.fan_curve.clone();
                                                        self.notify(
                                                            tr(
                                                                "Fan curve reset to BIOS defaults.",
                                                                "Curba a fost resetată la valorile implicite BIOS.",
                                                            ),
                                                            false,
                                                        );
                                                    }
                                                    Err(e) => {
                                                        let friendly =
                                                            friendly_hw_error(&e.to_string());
                                                        let msg = if is_ro() {
                                                            format!("Reset UI OK (WMI: {friendly})")
                                                        } else {
                                                            format!("UI reset OK (WMI: {friendly})")
                                                        };
                                                        self.notify(msg, true);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                CustomModeSection::Profiles => {
                                    render_custom_profiles_view(
                                        ui,
                                        &self.snap,
                                        &self.config,
                                        live_on_ac,
                                        &mut self.new_preset_name,
                                        &mut limit_actions,
                                    );
                                }
                            }

                            if matches!(
                                self.custom_mode_section,
                                CustomModeSection::Limits | CustomModeSection::FanCurve
                            ) {
                                ui.add_space(10.0);
                                let fan_curve_dirty = self.fan_curve.rpm_points
                                    != self.snap.active_fan_curve.rpm_points;
                                render_custom_mode_footer_bar(
                                    ui,
                                    &self.snap,
                                    &self.config,
                                    live_on_ac,
                                    self.full_speed_prev_mode,
                                    &self.draft_limits,
                                    dirty_count,
                                    fan_curve_dirty,
                                    &mut limit_actions,
                                );
                            }

                            for act in limit_actions {
                                match act {
                                    PowerLimitUiAction::SetFullSpeed(v) => {
                                        self.toggle_fan_full_speed(v);
                                    }
                                    PowerLimitUiAction::SetAiMode(enabled) => {
                                        self.config.ai_engine_custom_mode = enabled;
                                        self.ai_engine.set_custom_mode_enabled(enabled);
                                        let _ = self.config.save();
                                        self.notify(
                                            if enabled {
                                                tr(
                                                    "Custom Mode AI Mode ON — power & thermal limits are managed dynamically (greyed out).",
                                                    "AI Mode în Custom Mode PORNIT — limitele de putere și temperatură sunt gestionate dinamic (dezactivate).",
                                                )
                                            } else {
                                                tr(
                                                    "Custom Mode AI Mode OFF — manual power & thermal limits unlocked.",
                                                    "AI Mode în Custom Mode OPRIT — limitele manuale de putere și temperatură au fost deblocate.",
                                                )
                                            },
                                            false,
                                        );
                                    }
                                    PowerLimitUiAction::OpenFanCurve => {
                                        self.viewed_fan_mode = PowerMode::Custom;
                                        self.custom_mode_section = CustomModeSection::FanCurve;
                                    }
                                    PowerLimitUiAction::DiscardDrafts => {
                                        let ai_custom_on = self.snap.gamezone_caps.ai_mode_supported
                                            && self.config.ai_engine_custom_mode;
                                        if !ai_custom_on {
                                            for spec in &self.snap.power_limits {
                                                self.draft_limits
                                                    .insert(spec.id, spec.current_value);
                                            }
                                        }
                                        self.fan_curve.rpm_points =
                                            self.snap.active_fan_curve.rpm_points;
                                        self.notify(
                                            tr(
                                                "Unsaved changes discarded.",
                                                "Modificările nesalvate au fost anulate.",
                                            ),
                                            false,
                                        );
                                    }
                                    PowerLimitUiAction::LoadBiosModePreset(mode) => {
                                        self.load_bios_mode_into_custom(mode, false);
                                        self.custom_mode_section = CustomModeSection::Limits;
                                    }
                                    PowerLimitUiAction::LoadSavedPreset { name, apply_now } => {
                                        self.load_saved_custom_preset(&name, apply_now);
                                        if !apply_now {
                                            self.custom_mode_section = CustomModeSection::Limits;
                                        }
                                    }
                                    PowerLimitUiAction::SaveCurrentPreset { name } => {
                                        let rpm = self.fan_curve.rpm_points;
                                        self.save_current_custom_preset(name, rpm);
                                    }
                                    PowerLimitUiAction::DeleteSavedPreset { name } => {
                                        self.delete_saved_custom_preset(&name);
                                    }
                                    PowerLimitUiAction::ExportSelectedPreset { name } => {
                                        if let Some(preset) = self
                                            .config
                                            .custom_presets
                                            .iter()
                                            .find(|p| p.name.eq_ignore_ascii_case(&name))
                                            .cloned()
                                        {
                                            let stem = config_io::sanitize_filename_stem(
                                                &preset.name,
                                                "profile",
                                            );
                                            self.export_profiles_dialog(
                                                &[preset],
                                                &format!("{stem}.toml"),
                                            );
                                        }
                                    }
                                    PowerLimitUiAction::ImportPresets => {
                                        self.import_profiles_dialog();
                                    }
                                    PowerLimitUiAction::ApplyLimit { spec, value } => {
                                        match self.hw.set_power_limit(&spec, value) {
                                            Ok(applied) => {
                                                let live_fs = self
                                                    .hw
                                                    .get_fan_full_speed()
                                                    .unwrap_or(self.snap.gamezone_state.fan_full_speed);
                                                self.on_mode_transitioned(
                                                    PowerMode::Custom,
                                                    live_fs,
                                                );
                                                if let Some(s) = self
                                                    .snap
                                                    .power_limits
                                                    .iter_mut()
                                                    .find(|s| s.id == spec.id)
                                                {
                                                    s.current_value = applied;
                                                }
                                                self.draft_limits.insert(spec.id, applied);
                                                self.update_last_applied_limit(spec.id, applied);
                                                self.notify(
                                                    format!(
                                                        "{} → {}{}",
                                                        spec.name, applied, spec.unit
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare limită: {friendly}")
                                                } else {
                                                    format!("Limit error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    PowerLimitUiAction::ApplyChanges { limits, apply_fans } => {
                                        let exiting_temp_fs = self.full_speed_prev_mode.is_some();
                                        let can_apply_curve =
                                            self.snap.fan_encoding != FanTableEncoding::Unsupported
                                                && !self.snap.fan_tables.is_empty();
                                        let (effective_apply_fans, target_fs) =
                                            resolve_custom_apply_fan_action(
                                                apply_fans,
                                                exiting_temp_fs,
                                                can_apply_curve,
                                            );
                                        self.apply_custom_profile_batch(
                                            limits,
                                            effective_apply_fans,
                                            target_fs,
                                        );
                                    }
                                    PowerLimitUiAction::ResetDefaults => {
                                        let batch: Vec<(PowerLimitSpec, u32)> = self
                                            .snap
                                            .power_limits
                                            .iter()
                                            .map(|s| (s.clone(), s.default_value))
                                            .collect();
                                        self.config.active_preset = None;
                                        let exiting_temp_fs = self.full_speed_prev_mode.is_some();
                                        let can_apply_curve =
                                            self.snap.fan_encoding != FanTableEncoding::Unsupported
                                                && !self.snap.fan_tables.is_empty();
                                        let (effective_apply_fans, target_fs) =
                                            resolve_custom_apply_fan_action(
                                                false,
                                                exiting_temp_fs,
                                                can_apply_curve,
                                            );
                                        self.apply_custom_profile_batch(
                                            batch,
                                            effective_apply_fans,
                                            target_fs,
                                        );
                                    }
                                }
                            }
                        }

                        Tab::Battery => {
                            let mut actions = Vec::new();
                            render_battery_tab(
                                ui,
                                &self.snap,
                                &tel_snapshot,
                                &self.config.automation,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    BatteryUiAction::SetBatteryMode(m) => {
                                        match self.hw.set_battery_charge_mode(m) {
                                            Ok(()) => {
                                                self.snap.energy_state.battery_mode = Some(m);
                                                let msg = if is_ro() {
                                                    format!("Baterie → {}", m.label())
                                                } else {
                                                    format!("Battery → {}", m.label())
                                                };
                                                self.notify(msg, false);
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Baterie: {friendly}")
                                                } else {
                                                    format!("Battery error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    BatteryUiAction::SetNightCharge(v) => {
                                        match self.hw.set_battery_night_charge(v) {
                                            Ok(()) => {
                                                self.snap.energy_state.night_charge_enabled =
                                                    Some(v);
                                                self.notify(
                                                    if v {
                                                        tr(
                                                            "Overnight Charging enabled",
                                                            "Încărcare de Noapte pornită",
                                                        )
                                                    } else {
                                                        tr(
                                                            "Overnight Charging disabled",
                                                            "Încărcare de Noapte oprită",
                                                        )
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Încărcare de Noapte: {friendly}")
                                                } else {
                                                    format!("Overnight Charging error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    BatteryUiAction::SetAlwaysOnUsb(m) => {
                                        match self.hw.set_always_on_usb(m) {
                                            Ok(()) => {
                                                self.snap.energy_state.always_on_usb = Some(m);
                                                self.notify(
                                                    format!("Always-On USB → {}", m.label()),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Always-On USB: {friendly}")
                                                } else {
                                                    format!("Always-On USB error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    BatteryUiAction::OpenAutomation => {
                                        self.tab = Tab::Automation;
                                        self.scroll_to_dc_rule = true;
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
                                self.config.smart_fn_lock,
                                dgpu_busy,
                                gpu_switching,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    HardwareUiAction::SetSmartFnLock(v) => {
                                        self.config.smart_fn_lock = v;
                                        self.smart_fn_lock.set_enabled(v);
                                        let _ = self.config.save();
                                        self.notify(
                                            if v {
                                                tr(
                                                    "Smart Fn Lock enabled (hold Ctrl/Shift/Alt to temporarily disable Fn Lock)",
                                                    "Smart Fn Lock pornit (ține Ctrl/Shift/Alt pentru a dezactiva temporar Fn Lock)",
                                                )
                                            } else {
                                                tr(
                                                    "Smart Fn Lock disabled",
                                                    "Smart Fn Lock oprit",
                                                )
                                            },
                                            false,
                                        );
                                    }
                                    HardwareUiAction::SetFnLock(v) => {
                                        match self.hw.set_fn_lock(v) {
                                            Ok(()) => {
                                                self.snap.energy_state.fn_lock = Some(v);
                                                self.notify(
                                                    if v {
                                                        tr("Fn Lock enabled", "Fn Lock pornit")
                                                    } else {
                                                        tr("Fn Lock disabled", "Fn Lock oprit")
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Fn Lock: {friendly}")
                                                } else {
                                                    format!("Fn Lock error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetWinKeyLock(v) => {
                                        match self.hw.set_win_key_lock(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.win_key_locked = v;
                                                self.notify(
                                                    if v {
                                                        tr("Win Key locked", "Win Key blocat")
                                                    } else {
                                                        tr("Win Key unlocked", "Win Key activ")
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Win Key: {friendly}")
                                                } else {
                                                    format!("Win Key error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetTouchpadLock(v) => {
                                        match self.hw.set_touchpad_lock(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.touchpad_locked = v;
                                                self.notify(
                                                    if v {
                                                        tr("Touchpad locked", "Touchpad blocat")
                                                    } else {
                                                        tr("Touchpad unlocked", "Touchpad activ")
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Touchpad: {friendly}")
                                                } else {
                                                    format!("Touchpad error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetKeyboardBacklight(state) => {
                                        match self.hw.set_keyboard_backlight(state) {
                                            Ok(actual) => {
                                                self.snap.keyboard_backlight.state = Some(actual);
                                                let msg = if is_ro() {
                                                    format!(
                                                        "Iluminare Tastatură → {}",
                                                        actual.label()
                                                    )
                                                } else {
                                                    format!(
                                                        "Keyboard Backlight → {}",
                                                        actual.label()
                                                    )
                                                };
                                                self.notify(msg, false);
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Iluminare Tastatură: {friendly}")
                                                } else {
                                                    format!("Keyboard Backlight error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetRefreshRate(hz) => {
                                        match self.hw.set_refresh_rate(hz) {
                                            Ok(()) => {
                                                self.snap.display.current_hz = hz;
                                                self.notify(
                                                    format!(
                                                        "{} → {hz} Hz",
                                                        tr("Refresh Rate", "Rată refresh")
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Rată refresh: {friendly}")
                                                } else {
                                                    format!("Refresh Rate error: {friendly}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    HardwareUiAction::SetOverdrive(v) => {
                                        match self.hw.set_overdrive(v) {
                                            Ok(()) => {
                                                self.snap.gamezone_state.overdrive = v;
                                                self.notify(
                                                    if v {
                                                        tr("Overdrive enabled", "Overdrive pornit")
                                                    } else {
                                                        tr("Overdrive disabled", "Overdrive oprit")
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let friendly = friendly_hw_error(&e.to_string());
                                                let msg = if is_ro() {
                                                    format!("Eroare Overdrive: {friendly}")
                                                } else {
                                                    format!("Overdrive error: {friendly}")
                                                };
                                                self.notify(msg, true);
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
                            let scroll_dc = std::mem::take(&mut self.scroll_to_dc_rule);
                            render_automation_tab(
                                ui,
                                &mut self.config,
                                &self.snap,
                                scroll_dc,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    AutomationUiAction::SaveConfig => match self.config.save() {
                                        Ok(_) => {
                                            *self.shared_automation_cfg.write() =
                                                self.config.automation.clone();
                                            self.notify(
                                                tr("Configuration saved.", "Configurație salvată."),
                                                false,
                                            );
                                        }
                                        Err(e) => {
                                            let msg = if is_ro() {
                                                format!("Eroare salvare: {e}")
                                            } else {
                                                format!("Save error: {e}")
                                            };
                                            self.notify(msg, true);
                                        }
                                    },
                                    AutomationUiAction::TestRule { on_ac } => {
                                        if let Some(summary) =
                                            crate::automation::apply_power_source_rule(
                                                &self.config.automation,
                                                &self.hw,
                                                &self.snap,
                                                on_ac,
                                            )
                                        {
                                            self.request_async_refresh(ctx);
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
                                                let msg = if is_ro() {
                                                    format!(
                                                        "Test [{}] erori: {}",
                                                        summary.trigger,
                                                        summary.errors.join("; ")
                                                    )
                                                } else {
                                                    format!(
                                                        "Test [{}] errors: {}",
                                                        summary.trigger,
                                                        summary.errors.join("; ")
                                                    )
                                                };
                                                self.notify(msg, true);
                                            }
                                        } else {
                                            self.notify(
                                                tr(
                                                    "Selected rule is disabled.",
                                                    "Regula selectată este dezactivată.",
                                                ),
                                                true,
                                            );
                                        }
                                    }
                                }
                            }
                        }

                        Tab::Settings => {
                            if !self.services_state.loaded && !self.services_state.loading {
                                self.request_async_services(ctx);
                            }
                            let diag_view = if self.diagnostic_text.is_empty()
                                && self.diag_loading.load(Ordering::Acquire)
                            {
                                tr(
                                    "Collecting hardware diagnostic report (read-only)...",
                                    "Se colectează raportul de diagnostic hardware (read-only)...",
                                )
                            } else {
                                &self.diagnostic_text
                            };
                            let mut actions = Vec::new();
                            let expanded = render_settings_tab(
                                ui,
                                &mut self.config,
                                self.autostart_mode,
                                &self.snap,
                                &self.update_state,
                                self.pending_config_import.as_ref(),
                                &self.services_state,
                                self.has_uninstaller,
                                diag_view,
                                &mut self.diag_expanded,
                                &mut actions,
                            );
                            if expanded && self.diagnostic_text.is_empty() {
                                self.request_async_diagnostic(ctx);
                            }
                            for act in actions {
                                match act {
                                    SettingsUiAction::SaveConfig => match self.config.save() {
                                        Ok(_) => self.notify(
                                            tr("Configuration saved.", "Configurație salvată."),
                                            false,
                                        ),
                                        Err(e) => {
                                            let msg = if is_ro() {
                                                format!("Eroare salvare: {e}")
                                            } else {
                                                format!("Save error: {e}")
                                            };
                                            self.notify(msg, true);
                                        }
                                    },
                                    SettingsUiAction::SetLanguage(lang) => {
                                        self.switch_language(lang);
                                    }
                                    SettingsUiAction::SetAutostartMode(mode) => {
                                        match autostart::set_autostart_mode(mode) {
                                            Ok(()) => {
                                                self.autostart_mode = mode;
                                                self.notify(
                                                    format!(
                                                        "{} → {}",
                                                        tr("Startup Mode", "Mod pornire"),
                                                        mode.label()
                                                    ),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                let msg = if is_ro() {
                                                    format!("Eroare Mod pornire: {e}")
                                                } else {
                                                    format!("Startup Mode error: {e}")
                                                };
                                                self.notify(msg, true);
                                            }
                                        }
                                    }
                                    SettingsUiAction::CheckForUpdates => {
                                        self.start_update_check(ctx);
                                    }
                                    SettingsUiAction::StartUpdateDownload(info) => {
                                        self.start_update_download(info, ctx);
                                    }
                                    SettingsUiAction::CancelUpdateDownload => {
                                        self.cancel_update_download();
                                    }
                                    SettingsUiAction::ApplyUpdate => {
                                        self.apply_staged_update(ctx);
                                    }
                                    SettingsUiAction::OpenReleaseUrl(url) => {
                                        if !updater::open_release_url(&url) {
                                            self.notify(
                                                tr(
                                                    "Could not open release page in browser.",
                                                    "Nu s-a putut deschide pagina de release în browser.",
                                                ),
                                                true,
                                            );
                                        }
                                    }
                                    SettingsUiAction::ExportFullConfig => {
                                        self.export_full_config();
                                    }
                                    SettingsUiAction::PickImportFullConfig => {
                                        self.pick_import_full_config();
                                    }
                                    SettingsUiAction::ConfirmImportFullConfig => {
                                        self.confirm_import_full_config();
                                    }
                                    SettingsUiAction::CancelImportFullConfig => {
                                        self.pending_config_import = None;
                                    }
                                    SettingsUiAction::ExportAllProfiles => {
                                        let presets = self.config.custom_presets.clone();
                                        self.export_profiles_dialog(
                                            &presets,
                                            "lenovocontrol-profiles.toml",
                                        );
                                    }
                                    SettingsUiAction::ImportProfiles => {
                                        self.import_profiles_dialog();
                                    }
                                    SettingsUiAction::RefreshServices => {
                                        self.request_async_services(ctx);
                                    }
                                    SettingsUiAction::DisableService(id) => {
                                        self.toggle_managed_service(id, false, ctx);
                                    }
                                    SettingsUiAction::EnableService(id) => {
                                        self.toggle_managed_service(id, true, ctx);
                                    }
                                    SettingsUiAction::RefreshDiagnostic => {
                                        self.request_async_refresh(ctx);
                                        self.request_async_diagnostic(ctx);
                                        self.notify(
                                            tr(
                                                "Refreshing diagnostic report...",
                                                "Se actualizează raportul de diagnostic...",
                                            ),
                                            false,
                                        );
                                    }
                                    SettingsUiAction::NotifyCopied => {
                                        self.notify(
                                            tr(
                                                "Diagnostic report copied to clipboard.",
                                                "Raportul de diagnostic a fost copiat în clipboard.",
                                            ),
                                            false,
                                        );
                                    }
                                    SettingsUiAction::UninstallApp => {
                                        if self.snap.is_elevated {
                                            match updater::launch_uninstaller() {
                                                Ok(()) => {
                                                    self.update_cancel
                                                        .store(true, Ordering::Relaxed);
                                                    self.allow_close = true;
                                                    self.stop_flag.store(true, Ordering::SeqCst);
                                                    self.smart_fn_lock.request_stop();
                                                    self.ai_engine.notify_state_changed();
                                                    ctx.send_viewport_cmd(ViewportCommand::Close);
                                                }
                                                Err(e) => self.notify(e, true),
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    });
            });

        // Escape closes any open modal dialog (unless a text input currently holds keyboard focus)
        if (self.pending_gpu_reboot_mode.is_some() || self.show_specs_modal)
            && !ctx.wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            if self.pending_gpu_reboot_mode.is_some() {
                self.pending_gpu_reboot_mode = None;
            } else if self.show_specs_modal {
                self.show_specs_modal = false;
                self.reveal_serial = false;
            }
        }

        let any_modal_open = self.pending_gpu_reboot_mode.is_some() || self.show_specs_modal;

        // Global desktop shortcuts when no modal or text field owns focus (Ctrl+1..6, F5)
        if !any_modal_open && !ctx.wants_keyboard_input() {
            let (switch_tab, trigger_refresh) = ctx.input(|i| {
                let tab = if i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift {
                    if i.key_pressed(egui::Key::Num1) {
                        Some(Tab::Dashboard)
                    } else if i.key_pressed(egui::Key::Num2) {
                        Some(Tab::Fans)
                    } else if i.key_pressed(egui::Key::Num3) {
                        Some(Tab::Battery)
                    } else if i.key_pressed(egui::Key::Num4) {
                        Some(Tab::Hardware)
                    } else if i.key_pressed(egui::Key::Num5) {
                        Some(Tab::Automation)
                    } else if i.key_pressed(egui::Key::Num6) {
                        Some(Tab::Settings)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let refresh = i.key_pressed(egui::Key::F5);
                (tab, refresh)
            });
            if let Some(t) = switch_tab {
                self.tab = t;
                if t == Tab::Settings {
                    self.autostart_mode = autostart::current_autostart_mode();
                    if !self.services_state.loaded && !self.services_state.loading {
                        self.request_async_services(ctx);
                    }
                }
            }
            if trigger_refresh {
                self.request_async_refresh(ctx);
                self.notify(
                    tr(
                        "Refreshing hardware state...",
                        "Se reîmprospătează starea hardware...",
                    ),
                    false,
                );
            }
        }
        let screen_rect = ctx.screen_rect();
        let screen_size = screen_rect.size();

        // Blocking backdrop scrim behind any open modal (swallows clicks to background panels;
        // smoothly fades in/out without blocking background clicks once closed)
        let scrim_t = motion::ease_out_cubic(motion::animate_t(
            ctx,
            egui::Id::new("lenovo_modal_scrim_anim"),
            if any_modal_open { 1.0 } else { 0.0 },
            motion::DUR_FAST,
        ));
        if any_modal_open || scrim_t > 0.01 {
            let scrim_alpha = (135.0 * scrim_t).round() as u8;
            egui::Area::new(egui::Id::new("lenovo_modal_backdrop_scrim"))
                .order(egui::Order::Middle)
                .fixed_pos(screen_rect.min)
                .interactable(any_modal_open)
                .show(ctx, |ui| {
                    let sense = if any_modal_open {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let (rect, scrim_resp) = ui.allocate_exact_size(screen_size, sense);
                    ui.painter().rect_filled(
                        rect,
                        CornerRadius::ZERO,
                        Color32::from_black_alpha(scrim_alpha),
                    );
                    if any_modal_open
                        && scrim_resp.clicked()
                        && self.pending_gpu_reboot_mode.is_none()
                        && self.show_specs_modal
                    {
                        self.show_specs_modal = false;
                        self.reveal_serial = false;
                    }
                });
        }

        // Confirmation dialog for GPU MUX mode changes requiring reboot
        if let Some(target_mode) = self.pending_gpu_reboot_mode {
            let mux_max_w = (screen_size.x - 48.0).clamp(280.0, 440.0);
            let mux_max_h = (screen_size.y - 68.0).max(180.0);
            egui::Window::new(tr(
                "Confirm GPU Mode Change (MUX)",
                "Confirmare Schimbare Mod GPU (MUX)",
            ))
                .id(egui::Id::new("lenovo_gpu_mux_confirm_modal"))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .constrain(true)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .max_width(mux_max_w)
                .max_height(mux_max_h)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        draw_icon(ui, IconKind::Warning, 18.0, ACCENT_WARN);
                        ui.label(strong_text(
                            tr(
                                "Hardware MUX change (requires restart)",
                                "Modificare hardware MUX (necesită restart)",
                            ),
                            13.0,
                            TEXT_PRIMARY,
                        ));
                    });
                    ui.add_space(6.0);
                    let mux_body = if is_ro() {
                        format!(
                            "Trecerea în '{}' modifică configurația MUX din BIOS și necesită repornirea Windows pentru a intra în efect.",
                            target_mode.label()
                        )
                    } else {
                        format!(
                            "Switching to '{}' changes the BIOS MUX configuration and requires a Windows restart to take effect.",
                            target_mode.label()
                        )
                    };
                    ui.label(RichText::new(mux_body).color(TEXT_MUTED));
                    ui.add_space(12.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(
                            ui,
                            IconKind::Check,
                            tr("Apply (restart later)", "Aplică (repornesc ulterior)"),
                            Some(ACCENT_PERFORMANCE),
                            true,
                        )
                        .clicked()
                        {
                            match self.hw.set_gpu_mode(target_mode) {
                                Ok(actual) => {
                                    self.snap.gamezone_state.gpu_mode = Some(actual);
                                    self.shared_automation_caps.write().gpu_mode = Some(actual);
                                    let msg = if is_ro() {
                                        format!(
                                            "Mod GPU setat la '{}' — repornește Windows pentru aplicare.",
                                            actual.label()
                                        )
                                    } else {
                                        format!(
                                            "GPU Mode set to '{}' — restart Windows to apply.",
                                            actual.label()
                                        )
                                    };
                                    self.notify(msg, false);
                                }
                                Err(e) => {
                                    let friendly = friendly_hw_error(&e.to_string());
                                    let msg = if is_ro() {
                                        format!("Eroare Mod GPU: {friendly}")
                                    } else {
                                        format!("GPU Mode error: {friendly}")
                                    };
                                    self.notify(msg, true);
                                }
                            }
                            self.pending_gpu_reboot_mode = None;
                        }
                        let cancel_resp = icon_button(
                            ui,
                            IconKind::Close,
                            tr("Cancel", "Anulează"),
                            None,
                            true,
                        );
                        if self.modal_needs_initial_focus {
                            cancel_resp.request_focus();
                            self.modal_needs_initial_focus = false;
                        }
                        if cancel_resp.clicked() {
                            self.pending_gpu_reboot_mode = None;
                        }
                    });
                });
        }

        // Full Device Specifications Popup Window (opened by clicking top-left device header)
        if self.show_specs_modal {
            let mut open = self.show_specs_modal;
            let mut reload_specs = false;
            let mut copy_specs = false;
            let specs_sz = clamped_modal_size(screen_size, 580.0, 480.0, 440.0, 320.0);
            let specs_title = self
                .system_specs
                .as_ref()
                .and_then(|s| {
                    let model = s.model_name.trim();
                    if model.is_empty() {
                        None
                    } else {
                        let vendor = s.vendor.trim();
                        if vendor.is_empty()
                            || model
                                .to_ascii_lowercase()
                                .contains(&vendor.to_ascii_lowercase())
                        {
                            Some(if is_ro() {
                                format!("Specificații Sistem — {model}")
                            } else {
                                format!("System Specs — {model}")
                            })
                        } else {
                            Some(if is_ro() {
                                format!("Specificații Sistem — {vendor} {model}")
                            } else {
                                format!("System Specs — {vendor} {model}")
                            })
                        }
                    }
                })
                .unwrap_or_else(|| tr("System Specs", "Specificații Sistem").to_string());

            egui::Window::new(specs_title)
                .id(egui::Id::new("lenovo_specs_modal"))
                .order(egui::Order::Foreground)
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .constrain(true)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .fixed_size(specs_sz)
                .show(ctx, |ui| {
                    let narrow_specs_hdr = ui.available_width() < 520.0;
                    if narrow_specs_hdr {
                        ui.horizontal(|ui| {
                            draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr(
                                        "Read natively from Windows CIM / NVML",
                                        "Citit nativ din Windows CIM / NVML",
                                    ))
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let reload_resp = icon_button(
                                ui,
                                IconKind::Refresh,
                                tr("Reload", "Reîncarcă"),
                                None,
                                true,
                            );
                            if self.modal_needs_initial_focus {
                                reload_resp.request_focus();
                                self.modal_needs_initial_focus = false;
                            }
                            if reload_resp.clicked() {
                                reload_specs = true;
                            }
                            if icon_button(
                                ui,
                                IconKind::Copy,
                                tr("Copy Specs (no serial)", "Copiază Specificații (fără serial)"),
                                Some(ACCENT_QUIET),
                                self.system_specs.is_some(),
                            )
                            .on_hover_text(tr(
                                "Copy full specifications summary to clipboard.",
                                "Copiază rezumatul complet al specificațiilor în clipboard.",
                            ))
                            .clicked()
                            {
                                copy_specs = true;
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
                            ui.label(
                                RichText::new(tr(
                                    "Read natively from Windows CIM / NVML",
                                    "Citit nativ din Windows CIM / NVML",
                                ))
                                .size(12.0)
                                .color(TEXT_MUTED),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let reload_resp = icon_button(
                                    ui,
                                    IconKind::Refresh,
                                    tr("Reload", "Reîncarcă"),
                                    None,
                                    true,
                                );
                                if self.modal_needs_initial_focus {
                                    reload_resp.request_focus();
                                    self.modal_needs_initial_focus = false;
                                }
                                if reload_resp.clicked() {
                                    reload_specs = true;
                                }
                                if icon_button(
                                    ui,
                                    IconKind::Copy,
                                    tr(
                                        "Copy Specs (no serial)",
                                        "Copiază Specificații (fără serial)",
                                    ),
                                    Some(ACCENT_QUIET),
                                    self.system_specs.is_some(),
                                )
                                .on_hover_text(tr(
                                    "Copy full specifications summary to clipboard.",
                                    "Copiază rezumatul complet al specificațiilor în clipboard.",
                                ))
                                .clicked()
                                {
                                    copy_specs = true;
                                }
                            });
                        });
                    }
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    let scroll_h = (ui.available_height() - 4.0).max(160.0);
                    if let Some(ref specs) = self.system_specs {
                        egui::ScrollArea::vertical()
                            .id_salt("specs_modal_scroll")
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                specs_section(
                                    ui,
                                    "specs_grid_device",
                                    IconKind::Info,
                                    tr("Device & BIOS", "Dispozitiv & BIOS"),
                                    |ui| {
                                        let model_line = if specs.product_code.trim().is_empty() {
                                            format!("{} {}", specs.vendor, specs.model_name)
                                                .trim()
                                                .to_string()
                                        } else {
                                            format!(
                                                "{} {} ({})",
                                                specs.vendor, specs.model_name, specs.product_code
                                            )
                                            .trim()
                                            .to_string()
                                        };
                                        spec_row(ui, "Model", &model_line);
                                        spec_row(
                                            ui,
                                            tr("Compatibility", "Compatibilitate"),
                                            &format!(
                                                "{} ({})",
                                                self.snap.machine.support_tier.label(),
                                                self.snap.machine.generation.label()
                                            ),
                                        );
                                        if !specs.serial_number.trim().is_empty() {
                                            ui.label(
                                                RichText::new("Serial")
                                                    .size(11.5)
                                                    .color(TEXT_MUTED),
                                            );
                                            ui.horizontal(|ui| {
                                                let serial_display = if self.reveal_serial {
                                                    specs.serial_number.trim().to_string()
                                                } else {
                                                    specs.masked_serial()
                                                };
                                                ui.label(
                                                    RichText::new(serial_display)
                                                        .monospace()
                                                        .size(11.5)
                                                        .color(TEXT_PRIMARY),
                                                );
                                                let toggle_lbl = if self.reveal_serial {
                                                    tr("Hide", "Ascunde")
                                                } else {
                                                    tr("Show", "Arată")
                                                };
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(toggle_lbl)
                                                                .size(10.5)
                                                                .color(ACCENT_QUIET),
                                                        )
                                                        .small(),
                                                    )
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .on_hover_text(tr(
                                                        "Serial is masked by default and excluded from Copy / --probe.",
                                                        "Serialul este mascat implicit și nu este inclus în Copiază / --probe.",
                                                    ))
                                                    .clicked()
                                                {
                                                    self.reveal_serial = !self.reveal_serial;
                                                }
                                            });
                                            ui.end_row();
                                        }
                                        let bios_str = if specs.bios_date.trim().is_empty() {
                                            specs.bios_version.clone()
                                        } else {
                                            format!("{} ({})", specs.bios_version, specs.bios_date)
                                        };
                                        spec_row(ui, "BIOS", &bios_str);
                                        let os_str = if specs.os_build.trim().is_empty() {
                                            specs.os_caption.clone()
                                        } else {
                                            format!("{} (Build {})", specs.os_caption, specs.os_build)
                                        };
                                        spec_row(ui, tr("OS", "Sistem OS"), &os_str);
                                    },
                                );

                                ui.add_space(8.0);
                                specs_section(
                                    ui,
                                    "specs_grid_cpu",
                                    IconKind::Hardware,
                                    tr("Processor (CPU)", "Procesor (CPU)"),
                                    |ui| {
                                        spec_row(ui, "Model", &specs.cpu_name);
                                        let cpu_cfg = if is_ro() {
                                            format!(
                                                "{} nuclee / {} fire · Frecvență bază {} MHz",
                                                specs.cpu_cores,
                                                specs.cpu_threads,
                                                specs.cpu_max_mhz
                                            )
                                        } else {
                                            format!(
                                                "{} cores / {} threads · Base clock {} MHz",
                                                specs.cpu_cores,
                                                specs.cpu_threads,
                                                specs.cpu_max_mhz
                                            )
                                        };
                                        spec_row(
                                            ui,
                                            tr("Configuration", "Configurație"),
                                            &cpu_cfg,
                                        );
                                    },
                                );

                                ui.add_space(8.0);
                                specs_section(
                                    ui,
                                    "specs_grid_gpu",
                                    IconKind::Monitor,
                                    tr("Graphics (GPU) & Display", "Plăci Video (GPU) & Ecran"),
                                    |ui| {
                                        if specs.gpus.is_empty() {
                                            spec_row(
                                                ui,
                                                "GPU",
                                                tr("Not detected", "Nedetectat"),
                                            );
                                        } else {
                                            for (idx, gpu) in specs.gpus.iter().enumerate() {
                                                let mut detail = gpu.name.clone();
                                                if gpu.name.contains("NVIDIA") {
                                                    if let Some(total_mb) =
                                                        tel_snapshot.latest.dgpu.vram_total_mb
                                                    {
                                                        detail.push_str(&format!(
                                                            " ({:.0} GB VRAM)",
                                                            total_mb as f32 / 1024.0
                                                        ));
                                                    }
                                                } else if let Some(vram) = gpu.vram_gb {
                                                    detail.push_str(&format!(" ({vram:.1} GB)"));
                                                }
                                                if !gpu.driver_version.is_empty() {
                                                    detail.push_str(&format!(
                                                        " · drv {}",
                                                        gpu.driver_version
                                                    ));
                                                }
                                                spec_row(ui, &format!("GPU #{}", idx + 1), &detail);
                                            }
                                        }
                                        let rates: Vec<String> = self
                                            .snap
                                            .display
                                            .supported_rates
                                            .iter()
                                            .map(|r| format!("{r}"))
                                            .collect();
                                        let rates_str = if rates.is_empty() {
                                            "—".to_string()
                                        } else {
                                            format!("{} Hz", rates.join("/"))
                                        };
                                        let disp_str = if is_ro() {
                                            format!(
                                                "{}x{} @ {} Hz (suportat: {rates_str})",
                                                self.snap.display.width,
                                                self.snap.display.height,
                                                self.snap.display.current_hz,
                                            )
                                        } else {
                                            format!(
                                                "{}x{} @ {} Hz (supported: {rates_str})",
                                                self.snap.display.width,
                                                self.snap.display.height,
                                                self.snap.display.current_hz,
                                            )
                                        };
                                        spec_row(ui, "Display", &disp_str);
                                    },
                                );

                                ui.add_space(8.0);
                                specs_section(
                                    ui,
                                    "specs_grid_ram",
                                    IconKind::Memory,
                                    tr("Memory (RAM)", "Memorie (RAM)"),
                                    |ui| {
                                        let total = if specs.ram_total_gb > 0.0 {
                                            specs.ram_total_gb
                                        } else {
                                            tel_snapshot.latest.ram_total_gb
                                        };
                                        let ram_str = if is_ro() {
                                            format!(
                                                "{total:.0} GB ({} module) · utilizat {:.1} GB",
                                                specs.ram_modules.len(),
                                                tel_snapshot.latest.ram_used_gb
                                            )
                                        } else {
                                            format!(
                                                "{total:.0} GB ({} modules) · used {:.1} GB",
                                                specs.ram_modules.len(),
                                                tel_snapshot.latest.ram_used_gb
                                            )
                                        };
                                        spec_row(
                                            ui,
                                            tr("Total installed", "Total instalat"),
                                            &ram_str,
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
                                    },
                                );

                                ui.add_space(8.0);
                                specs_section(
                                    ui,
                                    "specs_grid_disk",
                                    IconKind::Disk,
                                    tr("Storage (SSD / Partitions)", "Stocare (SSD / Partiții)"),
                                    |ui| {
                                        if specs.disks.is_empty() && specs.partitions.is_empty() {
                                            spec_row(
                                                ui,
                                                tr("Storage", "Stocare"),
                                                tr("Not detected", "Nedetectată"),
                                            );
                                        } else {
                                            for (idx, d) in specs.disks.iter().enumerate() {
                                                let temp_s = tel_snapshot
                                                    .latest
                                                    .disk
                                                    .temp_c
                                                    .or(specs.disk_temp_c)
                                                    .map(|t| format!(" · {t}°C"))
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
                                                spec_row(ui, tr("Partition", "Partiție"), p);
                                            }
                                        }
                                    },
                                );

                                ui.add_space(8.0);
                                specs_section(
                                    ui,
                                    "specs_grid_bat_net",
                                    IconKind::Battery,
                                    tr("Battery & Network", "Baterie & Rețea"),
                                    |ui| {
                                        let bat = &tel_snapshot.latest.battery;
                                        let bat_cap = match (
                                            bat.full_charge_capacity_mwh,
                                            bat.design_capacity_mwh,
                                            bat.health_percent,
                                        ) {
                                            (Some(f), Some(d), Some(h)) => {
                                                if is_ro() {
                                                    format!("{f} / {d} mWh (Sănătate {h:.1}%)")
                                                } else {
                                                    format!("{f} / {d} mWh (Health {h:.1}%)")
                                                }
                                            }
                                            _ => format!("{}%", bat.percent),
                                        };
                                        spec_row(ui, tr("Battery", "Baterie"), &bat_cap);
                                        if specs.network_adapters.is_empty() {
                                            spec_row(
                                                ui,
                                                tr("Network", "Rețea"),
                                                tr("Not detected", "Nedetectată"),
                                            );
                                        } else {
                                            for (idx, nic) in
                                                specs.network_adapters.iter().enumerate()
                                            {
                                                let key = if is_ro() {
                                                    format!("Rețea #{}", idx + 1)
                                                } else {
                                                    format!("Network #{}", idx + 1)
                                                };
                                                spec_row(ui, &key, nic);
                                            }
                                        }
                                    },
                                );
                            });
                    } else if self.specs_loading.load(Ordering::Acquire) {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.add_space(8.0);
                            ui.label(strong_text(
                                tr(
                                    "Reading system specifications...",
                                    "Se citesc specificațiile sistemului...",
                                ),
                                13.0,
                                TEXT_PRIMARY,
                            ));
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr(
                                    "Querying Windows CIM / NVML in background.",
                                    "Interogare Windows CIM / NVML în fundal.",
                                ))
                                .size(11.5)
                                .color(TEXT_MUTED),
                            );
                        });
                    } else {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            draw_icon(ui, IconKind::Info, 22.0, TEXT_MUTED);
                            ui.add_space(8.0);
                            ui.label(strong_text(
                                tr(
                                    "Could not load system specifications.",
                                    "Nu s-au putut încărca specificațiile sistemului.",
                                ),
                                13.0,
                                TEXT_PRIMARY,
                            ));
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr(
                                    "Click 'Reload' to query Windows CIM.",
                                    "Apasă 'Reîncarcă' pentru a interoga Windows CIM.",
                                ))
                                .size(11.5)
                                .color(TEXT_MUTED),
                            );
                        });
                    }
                });

            self.show_specs_modal = open;
            if !open {
                self.reveal_serial = false;
            }
            if copy_specs {
                if let Some(ref specs) = self.system_specs {
                    let summary =
                        format_system_specs_summary(specs, &self.snap, &tel_snapshot);
                    ctx.copy_text(summary);
                    self.notify(
                        tr(
                            "System specs copied to clipboard (without serial).",
                            "Specificațiile sistemului au fost copiate în clipboard (fără serial).",
                        ),
                        false,
                    );
                }
            }
            if reload_specs {
                self.request_async_specs(ctx);
            }
        }

        // Floating Bottom-Right Status Toast Overlay (8s errors, 4.5s info, pauses while hovered)
        let now = Instant::now();
        if let Some(mut toast) = self.status_toast.take() {
            let dt = now.saturating_duration_since(toast.last_tick);
            toast.last_tick = now;

            let color = if toast.is_err {
                ACCENT_PERFORMANCE
            } else {
                ACCENT_OK
            };
            let icon = if toast.is_err {
                IconKind::Warning
            } else {
                IconKind::Check
            };
            let mut dismiss = false;
            let mut hovered = false;

            let (toast_alpha, toast_y_off, toast_animating) = if motion::animations_enabled() {
                let age = now.saturating_duration_since(toast.created_at).as_secs_f32();
                let in_raw = (age / motion::DUR_NORMAL).clamp(0.0, 1.0);
                let in_t = motion::ease_out_cubic(in_raw);
                let rem_s = toast.remaining.as_secs_f32();
                let out_t = if rem_s < 0.34 {
                    (rem_s / 0.34).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let animating = in_raw < 1.0 || rem_s < 0.34;
                (in_t * out_t, -18.0 + (1.0 - in_t) * 14.0, animating)
            } else {
                (1.0, -18.0, false)
            };

            let area_resp = egui::Area::new(egui::Id::new("lenovo_bottom_right_toast"))
                .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-18.0, toast_y_off))
                .order(egui::Order::Foreground)
                .interactable(true)
                .show(ctx, |ui| {
                    ui.multiply_opacity(toast_alpha);
                    let frame_resp = Frame::new()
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
                            ui.set_max_width(380.0);
                            ui.horizontal(|ui| {
                                draw_icon(ui, icon, 15.0, color);
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&toast.message)
                                            .size(12.5)
                                            .color(TEXT_PRIMARY),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                                let (close_rect, close_resp) =
                                    ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                                if ui.is_rect_visible(close_rect) {
                                    let p = ui.painter();
                                    let c_hov = close_resp.hovered();
                                    if c_hov {
                                        p.rect_filled(close_rect, CornerRadius::same(5), BG_HOVER);
                                    }
                                    if close_resp.has_focus() {
                                        p.rect_stroke(
                                            close_rect.expand(1.0),
                                            CornerRadius::same(6),
                                            Stroke::new(1.5_f32, ACCENT_QUIET),
                                            egui::StrokeKind::Outside,
                                        );
                                    }
                                    paint_icon(
                                        p,
                                        Rect::from_center_size(
                                            close_rect.center(),
                                            Vec2::splat(11.0),
                                        ),
                                        IconKind::Close,
                                        if c_hov { TEXT_PRIMARY } else { TEXT_MUTED },
                                    );
                                }
                                if close_resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(tr(
                                        "Dismiss notification",
                                        "Închide notificarea",
                                    ))
                                    .clicked()
                                {
                                    dismiss = true;
                                }
                            });
                        });
                    hovered = frame_resp.response.hovered()
                        || ui.rect_contains_pointer(frame_resp.response.rect);
                });
            ctx.move_to_top(area_resp.response.layer_id);

            if !hovered {
                toast.remaining = toast.remaining.saturating_sub(dt);
            }
            if !dismiss && !toast.remaining.is_zero() {
                if toast_animating {
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(toast.remaining.min(Duration::from_millis(200)));
                }
                self.status_toast = Some(toast);
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.update_cancel.store(true, Ordering::Relaxed);
        self.smart_fn_lock.request_stop();
        self.ai_engine.notify_state_changed();
        let hwnd_val = *self.tray_wake_hwnd.lock();
        if hwnd_val != 0 {
            unsafe {
                let _ = PostMessageW(HWND(hwnd_val as *mut _), WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.tray_thread.take() {
            let _ = handle.join();
        }
    }
}

fn clamped_modal_size(screen: Vec2, pref_w: f32, pref_h: f32, min_w: f32, min_h: f32) -> Vec2 {
    let max_w = (screen.x - 48.0).max(280.0);
    let max_h = (screen.y - 68.0).max(240.0);
    Vec2::new(
        pref_w.min(max_w).max(min_w.min(max_w)),
        pref_h.min(max_h).max(min_h.min(max_h)),
    )
}

fn format_system_specs_summary(
    specs: &SystemSpecs,
    snap: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
) -> String {
    // Base summary intentionally omits Serial Number via SystemSpecs::format_redacted_summary()
    let mut out = vec![
        tr("=== System Specs ===", "=== Specificații Sistem ===").to_string(),
        specs.format_redacted_summary().trim_end().to_string(),
        if is_ro() {
            format!(
                "Compatibilitate: {} ({})",
                snap.machine.support_tier.label(),
                snap.machine.generation.label()
            )
        } else {
            format!(
                "Compatibility: {} ({})",
                snap.machine.support_tier.label(),
                snap.machine.generation.label()
            )
        },
    ];
    let rates: Vec<String> = snap
        .display
        .supported_rates
        .iter()
        .map(|r| format!("{r}"))
        .collect();
    out.push(if is_ro() {
        format!(
            "Display: {}x{} @ {} Hz (suportat: {} Hz)",
            snap.display.width,
            snap.display.height,
            snap.display.current_hz,
            rates.join("/")
        )
    } else {
        format!(
            "Display: {}x{} @ {} Hz (supported: {} Hz)",
            snap.display.width,
            snap.display.height,
            snap.display.current_hz,
            rates.join("/")
        )
    });
    for p in &specs.partitions {
        out.push(if is_ro() {
            format!("  Partiție: {p}")
        } else {
            format!("  Partition: {p}")
        });
    }
    let bat = &telemetry.latest.battery;
    let bat_cap = match (
        bat.full_charge_capacity_mwh,
        bat.design_capacity_mwh,
        bat.health_percent,
    ) {
        (Some(f), Some(d), Some(h)) => {
            if is_ro() {
                format!("{f} / {d} mWh (Sănătate {h:.1}%)")
            } else {
                format!("{f} / {d} mWh (Health {h:.1}%)")
            }
        }
        _ => format!("{}%", bat.percent),
    };
    out.push(if is_ro() {
        format!("Baterie: {bat_cap}")
    } else {
        format!("Battery: {bat_cap}")
    });
    for (idx, nic) in specs.network_adapters.iter().enumerate() {
        out.push(if is_ro() {
            format!("Rețea #{}: {nic}", idx + 1)
        } else {
            format!("Network #{}: {nic}", idx + 1)
        });
    }
    out.join("\n")
}

fn specs_section(
    ui: &mut Ui,
    id_salt: &str,
    icon: IconKind,
    title: &str,
    body: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                draw_icon(ui, icon, 14.0, ACCENT_QUIET);
                ui.label(strong_text(title, 12.5, TEXT_PRIMARY));
            });
            ui.add_space(6.0);
            egui::Grid::new(id_salt)
                .num_columns(2)
                .min_col_width(108.0)
                .spacing([12.0, 5.0])
                .show(ui, |ui| {
                    body(ui);
                });
        });
}

fn spec_row(ui: &mut Ui, key: &str, val: &str) {
    ui.label(RichText::new(key).size(11.5).color(TEXT_MUTED));
    let display = if val.trim().is_empty() { "—" } else { val };
    ui.add(
        egui::Label::new(
            RichText::new(display)
                .monospace()
                .size(11.5)
                .color(TEXT_PRIMARY),
        )
        .wrap(),
    );
    ui.end_row();
}

/// Returns `true` when the active GPU Working Mode + AC/DC state requires the dGPU to be
/// physically ejected off the PCIe bus (`Hybrid-iGPU Only` always, or `Hybrid-Auto` on battery).
pub fn should_eject_dgpu(gpu_mode: Option<GpuWorkingMode>, on_ac: bool) -> bool {
    matches!(gpu_mode, Some(GpuWorkingMode::HybridIGpuOnly))
        || (gpu_mode == Some(GpuWorkingMode::HybridAuto) && !on_ac)
}

/// Exact Lenovo Legion Toolkit `HybridModeFeature.EnsureDGPUEjectedIfNeededAsync` parity:
/// retries up to 5 times every 5s calling `NotifyDGPUStatus` (and re-triggering `SetIGPUModeStatus`
/// once if BIOS missed the boot-on-battery ACPI eject) while in `Hybrid-iGPU Only` or
/// `Hybrid-Auto` on battery until Windows cleanly ejects the dGPU PCIe device.
#[allow(clippy::too_many_arguments)]
fn spawn_ensure_dgpu_ejected(
    hw: Arc<HardwareController>,
    eject_gen: Arc<AtomicU64>,
    my_gen: u64,
    initial_mode: Option<GpuWorkingMode>,
    nvml_paused: Arc<AtomicUsize>,
    force_refresh: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    toast_tx: Sender<(String, bool)>,
    ctx: egui::Context,
    window_visible: Arc<AtomicBool>,
    display_on: Arc<AtomicBool>,
    system_suspended: Arc<AtomicBool>,
    existing_pause: Option<NvmlPauseGuard>,
    report_outcome: bool,
) {
    // Acquire refcounted pause synchronously (non-blocking) so no new NVML poll starts in the gap;
    // the spawned thread waits deterministically for any in-flight handle to drop.
    let already_waited = existing_pause.is_some();
    let pause_guard = existing_pause
        .unwrap_or_else(|| NvmlPauseGuard::acquire_deferred(nvml_paused, Arc::clone(&force_refresh)));
    if let Err(err) = std::thread::Builder::new()
        .name("lenovo-dgpu-eject".into())
        .spawn(move || {
            let _pause = pause_guard;
            if !already_waited {
                _pause.wait_idle();
            }
            if stop_flag.load(Ordering::Relaxed)
                || system_suspended.load(Ordering::Relaxed)
                || eject_gen.load(Ordering::Acquire) != my_gen
            {
                return;
            }

            let mut ejected = !crate::hardware::dgpu::is_dgpu_display_interface_available();
            let mut active_mode_lbl = initial_mode
                .map(GpuWorkingMode::label)
                .unwrap_or("Hybrid-iGPU Only");

            if ejected {
                let _ = hw.notify_dgpu_status();
            } else {
                const MAX_RETRIES: usize = 5;
                for retry in 1..=MAX_RETRIES {
                    for _ in 0..25 {
                        if stop_flag.load(Ordering::Relaxed)
                            || system_suspended.load(Ordering::Relaxed)
                            || eject_gen.load(Ordering::Acquire) != my_gen
                        {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    if system_suspended.load(Ordering::Relaxed) {
                        return;
                    }

                    let live_mode = hw.get_gpu_mode_live().ok().flatten();
                    let live_on_ac = crate::hardware::telemetry::read_ac_online();
                    if !should_eject_dgpu(live_mode, live_on_ac) {
                        break;
                    }
                    if let Some(m) = live_mode {
                        active_mode_lbl = m.label();
                    }

                    if !crate::hardware::dgpu::is_dgpu_display_interface_available() {
                        let _ = hw.notify_dgpu_status();
                        ejected = true;
                        break;
                    }

                    if retry == 2 {
                        if let Some(m) = live_mode {
                            tracing::info!(
                                "EnsureDGPUEjected retry {retry}/{MAX_RETRIES}: retriggering SetIGPUModeStatus({m:?}) + NotifyDGPUStatus"
                            );
                            let _ = hw.retrigger_igpu_mode(m);
                        }
                    } else {
                        tracing::info!(
                            "EnsureDGPUEjected retry {retry}/{MAX_RETRIES}: calling NotifyDGPUStatus"
                        );
                    }
                    let _ = hw.notify_dgpu_status();
                }

                if !ejected
                    && !system_suspended.load(Ordering::Relaxed)
                    && !crate::hardware::dgpu::is_dgpu_display_interface_available()
                {
                    let _ = hw.notify_dgpu_status();
                    ejected = true;
                }
            }

            if !system_suspended.load(Ordering::Relaxed)
                && eject_gen.load(Ordering::Acquire) == my_gen
                && report_outcome
            {
                if ejected {
                    let msg = if is_ro() {
                        format!("dGPU deconectat complet ({active_mode_lbl} · 0 W).")
                    } else {
                        format!("dGPU completely disconnected ({active_mode_lbl} · 0 W).")
                    };
                    let _ = toast_tx.send((msg, false));
                } else {
                    let msg = if is_ro() {
                        format!(
                            "{active_mode_lbl} setat în BIOS, dar o aplicație (ex. NVIDIA Overlay) sau un monitor extern împiedică deconectarea dGPU."
                        )
                    } else {
                        format!(
                            "{active_mode_lbl} set in BIOS, but an app (e.g. NVIDIA Overlay) or an external monitor is preventing dGPU disconnection."
                        )
                    };
                    let _ = toast_tx.send((msg, true));
                }
                request_repaint_if_active(&ctx, &window_visible, &display_on, &system_suspended);
            }
        })
    {
        tracing::warn!("Failed to spawn lenovo-dgpu-eject thread: {err}");
    }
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
    if let Err(err) = std::thread::Builder::new()
        .name("lenovo-dgpu-notify-later".into())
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
        })
    {
        tracing::warn!("Failed to spawn lenovo-dgpu-notify-later thread: {err}");
    }
}

/// Builds the list of `(PowerLimitSpec, value)` pairs needed to mirror a non-Custom BIOS power
/// mode's limits (Quiet / Balanced / Performance) inside Custom mode when enabling Fan Full Speed.
fn build_mode_limit_overrides(
    specs: &[PowerLimitSpec],
    presets: &BiosModePresets,
    mode: PowerMode,
) -> Vec<(PowerLimitSpec, u32)> {
    let Some(mode_map) = presets.for_mode(mode) else {
        return Vec::new();
    };
    specs
        .iter()
        .filter_map(|spec| {
            mode_map
                .get(&spec.id)
                .map(|&val| (spec.clone(), spec.snap_value(val)))
        })
        .collect()
}

/// Resolves `(effective_apply_fans, target_full_speed)` when clicking `Apply Changes` or
/// `Reset Defaults` in Custom Mode. Exiting temporary non-Custom Full Speed explicitly clears
/// Full Speed and re-applies the Custom fan curve when supported by BIOS.
fn resolve_custom_apply_fan_action(
    apply_fans: bool,
    exiting_temp_full_speed: bool,
    can_apply_curve: bool,
) -> (bool, Option<bool>) {
    let effective_apply_fans = apply_fans || (exiting_temp_full_speed && can_apply_curve);
    let target_fs = exiting_temp_full_speed.then_some(false);
    (effective_apply_fans, target_fs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_apply_fan_action_exits_temp_full_speed_cleanly() {
        // Normal limits-only apply: leaves fan curve & Full Speed preference alone
        assert_eq!(resolve_custom_apply_fan_action(false, false, true), (false, None));
        // Normal fan-curve apply: writes fan curve
        assert_eq!(resolve_custom_apply_fan_action(true, false, true), (true, None));
        // Exiting temporary non-Custom Full Speed with supported fan table: clears Full Speed + restores curve
        assert_eq!(resolve_custom_apply_fan_action(false, true, true), (true, Some(false)));
        // Exiting temporary non-Custom Full Speed without fan table support: clears Full Speed without curve error
        assert_eq!(resolve_custom_apply_fan_action(false, true, false), (false, Some(false)));
    }

    #[test]
    fn dgpu_eject_policy_covers_igpu_only_and_hybrid_auto_on_battery() {
        assert!(should_eject_dgpu(Some(GpuWorkingMode::HybridIGpuOnly), true));
        assert!(should_eject_dgpu(Some(GpuWorkingMode::HybridIGpuOnly), false));
        assert!(should_eject_dgpu(Some(GpuWorkingMode::HybridAuto), false));
        assert!(!should_eject_dgpu(Some(GpuWorkingMode::HybridAuto), true));
        assert!(!should_eject_dgpu(Some(GpuWorkingMode::Hybrid), false));
        assert!(!should_eject_dgpu(Some(GpuWorkingMode::Hybrid), true));
        assert!(!should_eject_dgpu(Some(GpuWorkingMode::DGpuOnly), false));
        assert!(!should_eject_dgpu(None, false));
    }

    #[test]
    fn mode_limit_overrides_preserve_active_bios_mode_limits() {
        let specs = vec![
            PowerLimitSpec {
                id: 0x0101_FF00,
                name: "CPU PL2".into(),
                unit: "W",
                min: 45,
                max: 100,
                step: 1,
                default_value: 54,
                current_value: 65,
            },
            PowerLimitSpec {
                id: 0x0202_FF00,
                name: "GPU cTGP".into(),
                unit: "W",
                min: 60,
                max: 115,
                step: 1,
                default_value: 60,
                current_value: 70,
            },
        ];
        let mut presets = BiosModePresets::default();
        presets.quiet.insert(0x0101_FF00, 50);
        presets.quiet.insert(0x0202_FF00, 60);
        presets.performance.insert(0x0101_FF00, 100);
        presets.performance.insert(0x0202_FF00, 90);

        let perf = build_mode_limit_overrides(&specs, &presets, PowerMode::Performance);
        assert_eq!(perf.len(), 2);
        assert_eq!(perf[0].1, 100);
        assert_eq!(perf[1].1, 90);

        let quiet = build_mode_limit_overrides(&specs, &presets, PowerMode::Quiet);
        assert_eq!(quiet.len(), 2);
        assert_eq!(quiet[0].1, 50);
        assert_eq!(quiet[1].1, 60);

        assert!(build_mode_limit_overrides(&specs, &presets, PowerMode::Custom).is_empty());
    }
}
