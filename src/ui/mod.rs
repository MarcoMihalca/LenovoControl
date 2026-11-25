pub mod automation_tab;
pub mod custom_limits;
pub mod dashboard;
pub mod fans;
pub mod hardware_tab;
pub mod theme;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver};
use egui::{Color32, RichText, ViewportCommand};
use parking_lot::RwLock;

use crate::automation::autostart;
use crate::config::{AppConfig, CustomPreset};
use crate::hardware::events::HardwareEvent;
use crate::hardware::fan::FanCurve;
use crate::hardware::gamezone::{GpuWorkingMode, PowerMode};
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::{relaunch_as_admin, FullHardwareSnapshot, HardwareController};
use crate::tray::{spawn_tray_thread, TraySpawnConfig, TrayUiNotification};
use crate::ui::automation_tab::{render_automation_tab, AutomationUiAction};
use crate::ui::custom_limits::{render_custom_limits_tab, PowerLimitUiAction};
use crate::ui::dashboard::{render_dashboard, DashboardAction};
use crate::ui::fans::{render_fans_tab, FanUiAction};
use crate::ui::hardware_tab::{render_hardware_tab, HardwareUiAction};
use crate::ui::theme::{
    apply_loq_theme, mode_color, pill, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN,
    BG_SIDEBAR, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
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
    event_rx: Receiver<HardwareEvent>,
    tray_rx: Receiver<TrayUiNotification>,
    shared_power_mode: Arc<RwLock<Option<PowerMode>>>,
    stop_flag: Arc<AtomicBool>,
    config: AppConfig,
    autostart_enabled: bool,
    window_visible: Arc<AtomicBool>,
    allow_close: bool,
    fan_curve: FanCurve,
    new_preset_name: String,
    draft_limits: BTreeMap<u32, u32>,
    diagnostic_text: String,
    pending_gpu_reboot_mode: Option<GpuWorkingMode>,
    status_toast: Option<(String, bool, Instant)>,
}

impl LoqApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        hw: Arc<HardwareController>,
        telemetry: Arc<RwLock<TelemetryStore>>,
        telemetry_interval_ms: Arc<AtomicU64>,
        event_rx: Receiver<HardwareEvent>,
        stop_flag: Arc<AtomicBool>,
        start_minimized: bool,
    ) -> Self {
        apply_loq_theme(&cc.egui_ctx);

        let config = AppConfig::load_or_default();
        let snap = hw.refresh_all();
        let shared_power_mode = Arc::new(RwLock::new(snap.gamezone_state.power_mode));
        let window_visible = Arc::new(AtomicBool::new(!start_minimized));
        let (tray_tx, tray_rx) = unbounded();

        let _tray_thread = spawn_tray_thread(TraySpawnConfig {
            ctx: cc.egui_ctx.clone(),
            hw: Arc::clone(&hw),
            telemetry: Arc::clone(&telemetry),
            current_mode: Arc::clone(&shared_power_mode),
            supported_rates: snap.display.supported_rates.clone(),
            window_visible: Arc::clone(&window_visible),
            stop_flag: Arc::clone(&stop_flag),
            ui_tx: tray_tx,
        });

        let mut draft_limits = BTreeMap::new();
        for spec in &snap.power_limits {
            draft_limits.insert(spec.id, spec.current_value);
        }

        let fan_curve = snap.active_fan_curve.clone();
        let autostart_enabled = autostart::is_autostart_enabled();
        let diagnostic_text = hw.build_probe_report();

        if start_minimized {
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            telemetry_interval_ms.store(config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
        }

        Self {
            tab: Tab::Dashboard,
            hw,
            snap,
            telemetry,
            telemetry_interval_ms,
            event_rx,
            tray_rx,
            shared_power_mode,
            stop_flag,
            config,
            autostart_enabled,
            window_visible,
            allow_close: false,
            fan_curve,
            new_preset_name: String::new(),
            draft_limits,
            diagnostic_text,
            pending_gpu_reboot_mode: None,
            status_toast: None,
        }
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

    fn refresh_hardware(&mut self) {
        self.snap = self.hw.refresh_all();
        *self.shared_power_mode.write() = self.snap.gamezone_state.power_mode;
        for spec in &self.snap.power_limits {
            self.draft_limits
                .entry(spec.id)
                .and_modify(|v| *v = spec.current_value)
                .or_insert(spec.current_value);
        }
    }

    fn set_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.window_visible.store(visible, Ordering::Relaxed);
        ctx.send_viewport_cmd(ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.telemetry_interval_ms
                .store(self.config.ui.telemetry_interval_ms, Ordering::Relaxed);
            self.refresh_hardware();
        } else {
            self.telemetry_interval_ms
                .store(self.config.ui.tray_telemetry_interval_ms, Ordering::Relaxed);
        }
    }

    fn process_background_events(&mut self) {
        // 1. Hardware events (Fn+Q & AC/DC transition)
        while let Ok(evt) = self.event_rx.try_recv() {
            match evt {
                HardwareEvent::PowerModeChanged(mode) => {
                    self.snap.gamezone_state.power_mode = Some(mode);
                    *self.shared_power_mode.write() = Some(mode);
                    self.notify(format!("Fn+Q detectat -> {}", mode.label()), false);
                }
                HardwareEvent::PowerSourceChanged { on_ac } => {
                    self.snap.on_ac = on_ac;
                    if let Some(summary) = crate::automation::apply_power_source_rule(
                        &self.config.automation,
                        &self.hw,
                        on_ac,
                    ) {
                        self.refresh_hardware();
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
            }
        }

        // 2. Notifications from the dedicated System Tray thread
        while let Ok(notif) = self.tray_rx.try_recv() {
            match notif {
                TrayUiNotification::RefreshHardware => self.refresh_hardware(),
                TrayUiNotification::Toast { message, is_err } => self.notify(message, is_err),
                TrayUiNotification::VisibilityChanged(visible) => {
                    if visible {
                        self.telemetry_interval_ms
                            .store(self.config.ui.telemetry_interval_ms, Ordering::Relaxed);
                        self.refresh_hardware();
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

impl eframe::App for LoqApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Intercept window close button (X) to minimize to tray
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.config.ui.close_to_tray {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.set_visible(ctx, false);
        }

        self.process_background_events();

        // Low-overhead polling when hidden in tray (tray thread handles clicks/Quit/tooltips)
        if !self.window_visible.load(Ordering::Relaxed) {
            return;
        }

        ctx.request_repaint_after(Duration::from_millis(500));

        // Left Sidebar Navigation
        egui::SidePanel::left("loq_sidebar")
            .resizable(false)
            .exact_width(196.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("LOQControl")
                        .size(21.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Lenovo LOQ 15APH8 • Rust")
                        .size(11.0)
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);

                if let Some(mode) = self.snap.gamezone_state.power_mode {
                    pill(ui, &format!("● {}", mode.label()), mode_color(mode));
                }

                ui.add_space(16.0);
                let nav_items = [
                    (Tab::Dashboard, "📊  Dashboard"),
                    (Tab::Fans, "🌀  Ventilatoare"),
                    (Tab::PowerLimits, "⚡  Limite Putere"),
                    (Tab::Hardware, "🔋  Hardware & Display"),
                    (Tab::Automation, "⚙  Automatizări"),
                ];
                for (tab, label) in nav_items {
                    let selected = self.tab == tab;
                    let btn = egui::Button::new(
                        RichText::new(label)
                            .size(13.5)
                            .color(if selected { TEXT_PRIMARY } else { TEXT_MUTED }),
                    )
                    .fill(if selected {
                        Color32::from_rgb(28, 39, 59)
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(if selected {
                        egui::Stroke::new(1.0_f32, ACCENT_QUIET)
                    } else {
                        egui::Stroke::NONE
                    })
                    .min_size(egui::vec2(ui.available_width(), 34.0));
                    if ui.add(btn).clicked() {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if ui
                        .button("⬇ Minimizează în Tray")
                        .clicked()
                    {
                        self.set_visible(ctx, false);
                    }
                    ui.add_space(4.0);
                    if ui.button("↻ Reîmprospătează").clicked() {
                        self.refresh_hardware();
                        self.notify("Stare hardware reîncărcată.", false);
                    }
                });
            });

        // Main Central Panel
        egui::CentralPanel::default().show(ctx, |ui| {
            // Non-elevated UAC warning banner
            if !self.snap.is_elevated {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(245, 158, 11, 28))
                    .stroke(egui::Stroke::new(1.0_f32, ACCENT_WARN))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(
                                    "⚠ Aplicația nu rulează ca Administrator — controalele Lenovo WMI & EnergyDrv cer UAC.",
                                )
                                .strong()
                                .color(ACCENT_WARN),
                            );
                            if ui.button("Repornește ca Administrator").clicked() && relaunch_as_admin() {
                                self.allow_close = true;
                                self.stop_flag.store(true, Ordering::Relaxed);
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                        });
                    });
                ui.add_space(8.0);
            }

            // Transient Status Toast (6 seconds)
            if let Some((ref msg, is_err, ts)) = self.status_toast.clone() {
                if ts.elapsed() < Duration::from_secs(6) {
                    let color = if is_err { ACCENT_PERFORMANCE } else { ACCENT_OK };
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 25))
                        .stroke(egui::Stroke::new(1.0_f32, color))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).color(color));
                        });
                    ui.add_space(8.0);
                } else {
                    self.status_toast = None;
                }
            }

            let tel_snapshot = self.telemetry.read().clone();

            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Dashboard => {
                    let mut actions = Vec::new();
                    render_dashboard(ui, &self.snap, &tel_snapshot, &mut actions);
                    for act in actions {
                        match act {
                            DashboardAction::SetPowerMode(m) => match self.hw.set_power_mode(m) {
                                Ok(actual) => {
                                    self.snap.gamezone_state.power_mode = Some(actual);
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
                                        self.notify(format!("Power Mode -> {}", actual.label()), false);
                                    }
                                }
                                Err(e) => self.notify(format!("Eroare Power Mode: {e}"), true),
                            },
                            DashboardAction::SetFullSpeed(v) => match self.hw.set_fan_full_speed(v) {
                                Ok(actual) => {
                                    self.snap.gamezone_state.fan_full_speed = actual;
                                    if actual {
                                        self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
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
                            },
                            DashboardAction::SetBatteryMode(m) => {
                                match self.hw.set_battery_charge_mode(m) {
                                    Ok(()) => {
                                        self.snap.energy_state.battery_mode = Some(m);
                                        self.notify(format!("Baterie -> {}", m.label()), false);
                                    }
                                    Err(e) => self.notify(format!("Eroare Baterie: {e}"), true),
                                }
                            }
                            DashboardAction::SetRefreshRate(hz) => {
                                match self.hw.set_refresh_rate(hz) {
                                    Ok(()) => {
                                        self.snap.display.current_hz = hz;
                                        self.notify(format!("Refresh Rate -> {hz} Hz"), false);
                                    }
                                    Err(e) => self.notify(format!("Eroare Refresh Rate: {e}"), true),
                                }
                            }
                            DashboardAction::SetWinKeyLock(v) => match self.hw.set_win_key_lock(v) {
                                Ok(()) => {
                                    self.snap.gamezone_state.win_key_locked = v;
                                    self.notify(
                                        if v { "Win Key BLOCAT" } else { "Win Key activ" },
                                        false,
                                    );
                                }
                                Err(e) => self.notify(format!("Eroare Win Key: {e}"), true),
                            },
                            DashboardAction::SetKeyboardBacklight(state) => {
                                match self.hw.set_keyboard_backlight(state) {
                                    Ok(actual) => {
                                        self.snap.keyboard_backlight.state = Some(actual);
                                        self.notify(
                                            format!("Lumină tastatură -> {}", actual.label()),
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare Tastatură: {e}"), true),
                                }
                            }
                        }
                    }
                }

                Tab::Fans => {
                    let mut actions = Vec::new();
                    render_fans_tab(
                        ui,
                        &self.snap,
                        &tel_snapshot,
                        &mut self.fan_curve,
                        &self.config,
                        &mut self.new_preset_name,
                        &mut actions,
                    );
                    for act in actions {
                        match act {
                            FanUiAction::SetFullSpeed(v) => match self.hw.set_fan_full_speed(v) {
                                Ok(actual) => {
                                    self.snap.gamezone_state.fan_full_speed = actual;
                                    if actual {
                                        self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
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
                            },
                            FanUiAction::ApplyCurve(curve) => {
                                match self.hw.apply_custom_fan_curve(&curve) {
                                    Ok(()) => {
                                        self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
                                        self.snap.active_fan_curve = curve;
                                        self.notify(
                                            "Curba de ventilatoare a fost aplicată în Custom Mode!",
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare aplicare curbă: {e}"), true),
                                }
                            }
                            FanUiAction::SavePreset { name, rpm } => {
                                if let Some(existing) =
                                    self.config.custom_presets.iter_mut().find(|p| p.name == name)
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
                                    Ok(_) => self.notify(format!("Preset '{name}' salvat."), false),
                                    Err(e) => self.notify(format!("Eroare salvare config: {e}"), true),
                                }
                            }
                            FanUiAction::ResetToBiosDefault => {
                                self.fan_curve = self.snap.bios_default_curve.clone();
                                match self.hw.apply_custom_fan_curve(&self.fan_curve) {
                                    Ok(()) => self.notify(
                                        "Curba a fost resetată la valorile implicite BIOS.",
                                        false,
                                    ),
                                    Err(e) => self.notify(format!("Reset UI OK (WMI: {e})"), true),
                                }
                            }
                        }
                    }
                }

                Tab::PowerLimits => {
                    let on_ac = if tel_snapshot.history.is_empty() {
                        self.snap.on_ac
                    } else {
                        tel_snapshot.latest.battery.on_ac
                    };
                    let mut actions = Vec::new();
                    render_custom_limits_tab(
                        ui,
                        &self.snap,
                        on_ac,
                        &mut self.draft_limits,
                        &mut actions,
                    );
                    for act in actions {
                        match act {
                            PowerLimitUiAction::ActivateCustomMode => {
                                match self.hw.set_power_mode(PowerMode::Custom) {
                                    Ok(actual) => {
                                        self.snap.gamezone_state.power_mode = Some(actual);
                                        self.notify(
                                            format!("Power Mode -> {}", actual.label()),
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare Custom Mode: {e}"), true),
                                }
                            }
                            PowerLimitUiAction::ApplyLimit { spec, value } => {
                                match self.hw.set_power_limit(&spec, value) {
                                    Ok(applied) => {
                                        self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
                                        if let Some(s) =
                                            self.snap.power_limits.iter_mut().find(|s| s.id == spec.id)
                                        {
                                            s.current_value = applied;
                                        }
                                        self.notify(
                                            format!("{} -> {}{}", spec.name, applied, spec.unit),
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare limită: {e}"), true),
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
                                self.snap.gamezone_state.power_mode = Some(PowerMode::Custom);
                                if let Some(err) = last_err {
                                    self.notify(
                                        format!("Aplicat {ok_count} limite; eroare: {err}"),
                                        true,
                                    );
                                } else {
                                    self.notify(
                                        format!("Toate cele {ok_count} limite au fost aplicate!"),
                                        false,
                                    );
                                }
                            }
                            PowerLimitUiAction::ResetDefaults => {
                                let specs = self.snap.power_limits.clone();
                                for spec in specs {
                                    let _ = self.hw.set_power_limit(&spec, spec.default_value);
                                }
                                self.refresh_hardware();
                                self.notify("Limitele au fost resetate la Default BIOS.", false);
                            }
                        }
                    }
                }

                Tab::Hardware => {
                    let mut actions = Vec::new();
                    render_hardware_tab(ui, &self.snap, &tel_snapshot, &mut actions);
                    for act in actions {
                        match act {
                            HardwareUiAction::SetBatteryMode(m) => {
                                match self.hw.set_battery_charge_mode(m) {
                                    Ok(()) => {
                                        self.snap.energy_state.battery_mode = Some(m);
                                        self.notify(format!("Baterie -> {}", m.label()), false);
                                    }
                                    Err(e) => self.notify(format!("Eroare Baterie: {e}"), true),
                                }
                            }
                            HardwareUiAction::SetFnLock(v) => match self.hw.set_fn_lock(v) {
                                Ok(()) => {
                                    self.snap.energy_state.fn_lock = Some(v);
                                    self.notify(
                                        if v { "Fn Lock PORNIT" } else { "Fn Lock oprit" },
                                        false,
                                    );
                                }
                                Err(e) => self.notify(format!("Eroare Fn Lock: {e}"), true),
                            },
                            HardwareUiAction::SetAlwaysOnUsb(m) => {
                                match self.hw.set_always_on_usb(m) {
                                    Ok(()) => {
                                        self.snap.energy_state.always_on_usb = Some(m);
                                        self.notify(format!("Always-On USB -> {}", m.label()), false);
                                    }
                                    Err(e) => self.notify(format!("Eroare Always-On USB: {e}"), true),
                                }
                            }
                            HardwareUiAction::SetWinKeyLock(v) => match self.hw.set_win_key_lock(v) {
                                Ok(()) => {
                                    self.snap.gamezone_state.win_key_locked = v;
                                    self.notify(
                                        if v { "Win Key BLOCAT" } else { "Win Key activ" },
                                        false,
                                    );
                                }
                                Err(e) => self.notify(format!("Eroare Win Key: {e}"), true),
                            },
                            HardwareUiAction::SetTouchpadLock(v) => {
                                match self.hw.set_touchpad_lock(v) {
                                    Ok(()) => {
                                        self.snap.gamezone_state.touchpad_locked = v;
                                        self.notify(
                                            if v { "Touchpad BLOCAT" } else { "Touchpad activ" },
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare Touchpad: {e}"), true),
                                }
                            }
                            HardwareUiAction::SetKeyboardBacklight(state) => {
                                match self.hw.set_keyboard_backlight(state) {
                                    Ok(actual) => {
                                        self.snap.keyboard_backlight.state = Some(actual);
                                        self.notify(
                                            format!("Iluminare tastatură -> {}", actual.label()),
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare Iluminare: {e}"), true),
                                }
                            }
                            HardwareUiAction::SetRefreshRate(hz) => {
                                match self.hw.set_refresh_rate(hz) {
                                    Ok(()) => {
                                        self.snap.display.current_hz = hz;
                                        self.notify(format!("Refresh Rate -> {hz} Hz"), false);
                                    }
                                    Err(e) => self.notify(format!("Eroare Refresh Rate: {e}"), true),
                                }
                            }
                            HardwareUiAction::SetOverdrive(v) => match self.hw.set_overdrive(v) {
                                Ok(()) => {
                                    self.snap.gamezone_state.overdrive = v;
                                    self.notify(
                                        if v { "Overdrive PORNIT" } else { "Overdrive oprit" },
                                        false,
                                    );
                                }
                                Err(e) => self.notify(format!("Eroare Overdrive: {e}"), true),
                            },
                            HardwareUiAction::RequestGpuMode(target) => {
                                let cur = self.snap.gamezone_state.gpu_mode.unwrap_or(GpuWorkingMode::Hybrid);
                                if target.requires_reboot_from(cur) {
                                    self.pending_gpu_reboot_mode = Some(target);
                                } else {
                                    match self.hw.set_gpu_mode(target) {
                                        Ok(()) => {
                                            self.snap.gamezone_state.gpu_mode = Some(target);
                                            self.notify(format!("Mod GPU -> {}", target.label()), false);
                                        }
                                        Err(e) => self.notify(format!("Eroare Mod GPU: {e}"), true),
                                    }
                                }
                            }
                        }
                    }
                }

                Tab::Automation => {
                    let mut actions = Vec::new();
                    render_automation_tab(
                        ui,
                        &mut self.config,
                        self.autostart_enabled,
                        &self.snap,
                        &self.diagnostic_text,
                        &mut actions,
                    );
                    for act in actions {
                        match act {
                            AutomationUiAction::SaveConfig => match self.config.save() {
                                Ok(_) => self.notify("Configurație salvată.", false),
                                Err(e) => self.notify(format!("Eroare salvare: {e}"), true),
                            },
                            AutomationUiAction::SetAutostart(enable) => {
                                match autostart::set_autostart(enable) {
                                    Ok(()) => {
                                        self.autostart_enabled = enable;
                                        self.notify(
                                            if enable {
                                                "Autostart elevat activat (Task Scheduler)."
                                            } else {
                                                "Autostart dezactivat."
                                            },
                                            false,
                                        );
                                    }
                                    Err(e) => self.notify(format!("Eroare Autostart: {e}"), true),
                                }
                            }
                            AutomationUiAction::TestRule { on_ac } => {
                                if let Some(summary) = crate::automation::apply_power_source_rule(
                                    &self.config.automation,
                                    &self.hw,
                                    on_ac,
                                ) {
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
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Trecerea în '{}' modifică configurația MUX din BIOS și necesită repornirea Windows pentru a intra în efect.",
                        target_mode.label()
                    ));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Aplică (voi reporni ulterior)").clicked() {
                            match self.hw.set_gpu_mode(target_mode) {
                                Ok(()) => {
                                    self.snap.gamezone_state.gpu_mode = Some(target_mode);
                                    self.notify(
                                        format!(
                                            "Mod GPU setat la '{}' — repornește Windows pentru aplicare.",
                                            target_mode.label()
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
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}
