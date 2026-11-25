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

use crossbeam_channel::{unbounded, Receiver};
use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2, ViewportCommand,
};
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
use crate::ui::icons::{draw_icon, paint_icon, IconKind};
use crate::ui::theme::{
    apply_loq_theme, icon_button, mode_color, status_badge, toggle_switch, ACCENT_CUSTOM,
    ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, BG_ACTIVE, BG_CANVAS, BG_CARD,
    BG_HOVER, BG_SIDEBAR, BG_WELL, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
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
    viewed_fan_mode: PowerMode,
    fan_curve: FanCurve,
    new_preset_name: String,
    draft_limits: BTreeMap<u32, u32>,
    diagnostic_text: String,
    pending_gpu_reboot_mode: Option<GpuWorkingMode>,
    show_custom_editor: bool,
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

        let viewed_fan_mode = snap.gamezone_state.power_mode.unwrap_or(PowerMode::Balanced);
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
            viewed_fan_mode,
            fan_curve,
            new_preset_name: String::new(),
            draft_limits,
            diagnostic_text,
            pending_gpu_reboot_mode: None,
            show_custom_editor: false,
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
        let prev_mode = self.snap.gamezone_state.power_mode;
        self.snap = self.hw.refresh_all();
        *self.shared_power_mode.write() = self.snap.gamezone_state.power_mode;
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
                    self.viewed_fan_mode = mode;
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Intercept window close button (X) to minimize to tray
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.config.ui.close_to_tray
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.set_visible(ctx, false);
        }

        self.process_background_events();

        // Low-overhead polling when hidden in tray (tray thread handles clicks/Quit/tooltips)
        if !self.window_visible.load(Ordering::Relaxed) {
            return;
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
                // Brand mark + hardware identity
                let mode_accent = self
                    .snap
                    .gamezone_state
                    .power_mode
                    .map(mode_color)
                    .unwrap_or(ACCENT_QUIET);

                ui.horizontal(|ui| {
                    let (emblem_rect, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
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
                                .size(16.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(RichText::new("LOQ 15APH8").size(11.0).color(TEXT_MUTED));
                    });
                });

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

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    if sidebar_action_row(ui, IconKind::MinimizeTray, "Ascunde în Tray").clicked() {
                        self.set_visible(ctx, false);
                    }
                    ui.add_space(2.0);
                    if sidebar_action_row(ui, IconKind::Refresh, "Reîmprospătează").clicked() {
                        self.refresh_hardware();
                        self.notify("Stare hardware reîncărcată.", false);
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

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Dashboard => {
                            let mut actions = Vec::new();
                            render_dashboard(
                                ui,
                                &self.snap,
                                &tel_snapshot,
                                self.config.ai_engine_balanced,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
                                    DashboardAction::SetPowerMode(m) => {
                                        match self.hw.set_power_mode(m) {
                                            Ok(actual) => {
                                                self.snap.gamezone_state.power_mode = Some(actual);
                                                self.viewed_fan_mode = actual;
                                                if actual == PowerMode::Balanced
                                                    && self.config.ai_engine_balanced
                                                    && self.snap.gamezone_caps.ai_mode_supported
                                                {
                                                    if let Ok(sub) = self.hw.set_ai_engine(true) {
                                                        self.snap.gamezone_state.intelligent_submode = sub;
                                                    }
                                                }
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
                                        match self.hw.set_ai_engine(enabled) {
                                            Ok(sub) => {
                                                self.snap.gamezone_state.intelligent_submode = sub;
                                                self.config.ai_engine_balanced = enabled;
                                                let _ = self.config.save();
                                                self.notify(
                                                    if enabled {
                                                        "AI Engine (Balanced) -> PORNIT"
                                                    } else {
                                                        "AI Engine (Balanced) -> Oprit"
                                                    },
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                self.notify(format!("Eroare AI Engine: {e}"), true)
                                            }
                                        }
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
                            render_fans_tab(
                                ui,
                                &self.snap,
                                &tel_snapshot,
                                &mut self.viewed_fan_mode,
                                &mut self.fan_curve,
                                &self.config,
                                &mut self.new_preset_name,
                                &mut actions,
                            );
                            for act in actions {
                                match act {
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
                            render_hardware_tab(ui, &self.snap, &tel_snapshot, &mut actions);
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
                                            match self.hw.set_gpu_mode(target) {
                                                Ok(()) => {
                                                    self.snap.gamezone_state.gpu_mode = Some(target);
                                                    self.notify(
                                                        format!("Mod GPU -> {}", target.label()),
                                                        false,
                                                    );
                                                }
                                                Err(e) => self
                                                    .notify(format!("Eroare Mod GPU: {e}"), true),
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
                                        Err(e) => {
                                            self.notify(format!("Eroare salvare: {e}"), true)
                                        }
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
                                            Err(e) => {
                                                self.notify(format!("Eroare Autostart: {e}"), true)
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
