use egui::{
    Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2,
};

use crate::config::AppConfig;
use crate::hardware::fan::{FanCurve, FanTableEncoding};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, tr_plural};
use crate::tray::COOL_SHUTDOWN_PRESET_MINS;
use crate::ui::icons::{draw_icon, paint_icon, IconKind};
use crate::ui::theme::{
    card_frame, close_icon_button, get_pending_confirm, icon_button, mode_color, mono_strong,
    optical_galley_y, page_header, segmented_button, set_pending_confirm, status_badge,
    strong_text, take_escape_cancel, toggle_switch_labeled, well_frame, ACCENT_CUSTOM, ACCENT_OK,
    ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, BG_CARD, BG_HOVER, BG_WELL, BORDER_STRONG,
    BORDER_SUBTLE, TEXT_DISABLED, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone, Copy)]
pub enum CoolShutdownMenuChoice {
    SelectMinutes(u64),
    StartNow(u64),
    Cancel,
}

/// Reusable right-click interval picker for Cool Shutdown buttons (Sidebar & Fans tab).
pub fn cool_shutdown_context_menu(
    ui: &mut Ui,
    selected_mins: u64,
    active: bool,
) -> Option<CoolShutdownMenuChoice> {
    let mut choice = None;
    ui.set_min_width(210.0);
    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Snowflake, 13.0, ACCENT_QUIET);
        ui.label(strong_text(
            tr("Cool Shutdown Interval", "Interval Cool Shutdown"),
            12.0,
            TEXT_PRIMARY,
        ));
    });
    ui.separator();

    let custom_id = ui.id().with("cool_shutdown_custom_min");
    for mins in COOL_SHUTDOWN_PRESET_MINS {
        let is_selected = mins == selected_mins;
        let unit = tr_plural(mins as usize, "minute", "minutes", "minut", "minute");
        let label = format!("{mins} {unit}");
        let leading = is_selected.then_some((IconKind::Check, ACCENT_QUIET));
        let color = if is_selected {
            ACCENT_QUIET
        } else {
            TEXT_PRIMARY
        };
        if context_menu_row_highlighted(ui, &label, leading, color, is_selected).clicked() {
            // Keep popup open, sync custom input, and highlight the chosen preset.
            ui.data_mut(|d| d.insert_temp(custom_id, mins));
            choice = Some(CoolShutdownMenuChoice::SelectMinutes(mins));
        }
    }

    ui.separator();
    let mut custom_val: u64 = ui.data(|d| d.get_temp(custom_id).unwrap_or(selected_mins));
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr("Other:", "Altul:"))
                .size(11.5)
                .color(TEXT_MUTED),
        );
        let dv_resp = ui.add(
            egui::DragValue::new(&mut custom_val)
                .range(1..=60)
                .speed(0.2)
                .suffix(" min"),
        );
        dv_resp.widget_info(|| {
            let mut info = egui::WidgetInfo::drag_value(true, custom_val as f64);
            info.label = Some(
                tr(
                    "Custom Cool Shutdown delay in minutes",
                    "Întârziere personalizată Cool Shutdown în minute",
                )
                .to_owned(),
            );
            info
        });
        if ui
            .small_button(tr("Set", "Setează"))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            let clamped = custom_val.clamp(1, 60);
            custom_val = clamped;
            choice = Some(CoolShutdownMenuChoice::SelectMinutes(clamped));
        }
    });
    ui.data_mut(|d| d.insert_temp(custom_id, custom_val));

    ui.separator();
    if active {
        let reschedule_lbl = if is_ro() {
            format!("Reprogramează ({selected_mins}m)")
        } else {
            format!("Reschedule ({selected_mins}m)")
        };
        if icon_button(
            ui,
            IconKind::Snowflake,
            &reschedule_lbl,
            Some(ACCENT_QUIET),
            true,
        )
        .clicked()
        {
            choice = Some(CoolShutdownMenuChoice::StartNow(selected_mins));
            ui.close_menu();
        }
        ui.add_space(4.0);
        if context_menu_row(
            ui,
            tr("Cancel shutdown", "Anulează oprirea"),
            Some((IconKind::Close, ACCENT_PERFORMANCE)),
            ACCENT_PERFORMANCE,
        )
        .clicked()
        {
            choice = Some(CoolShutdownMenuChoice::Cancel);
            ui.close_menu();
        }
    } else {
        let start_lbl = if is_ro() {
            format!("Pornește ({selected_mins}m)")
        } else {
            format!("Start ({selected_mins}m)")
        };
        if icon_button(ui, IconKind::Power, &start_lbl, Some(ACCENT_QUIET), true).clicked() {
            choice = Some(CoolShutdownMenuChoice::StartNow(selected_mins));
            ui.close_menu();
        }
    }

    choice
}

fn context_menu_row(
    ui: &mut Ui,
    label: &str,
    leading_icon: Option<(IconKind, Color32)>,
    text_color: Color32,
) -> egui::Response {
    context_menu_row_highlighted(ui, label, leading_icon, text_color, false)
}

fn context_menu_row_highlighted(
    ui: &mut Ui,
    label: &str,
    leading_icon: Option<(IconKind, Color32)>,
    text_color: Color32,
    selected: bool,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width().max(190.0), 26.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if selected {
            p.rect_filled(
                rect,
                CornerRadius::same(5),
                Color32::from_rgba_unmultiplied(
                    ACCENT_QUIET.r(),
                    ACCENT_QUIET.g(),
                    ACCENT_QUIET.b(),
                    28,
                ),
            );
            p.rect_stroke(
                rect,
                CornerRadius::same(5),
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        ACCENT_QUIET.r(),
                        ACCENT_QUIET.g(),
                        ACCENT_QUIET.b(),
                        120,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        } else if response.hovered() {
            p.rect_filled(rect, CornerRadius::same(5), BG_HOVER);
        }
        if response.has_focus() {
            p.rect_stroke(
                rect.expand(1.0),
                CornerRadius::same(6),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Inside,
            );
        }
        let icon_slot_x = rect.left() + 14.0;
        if let Some((icon, icon_col)) = leading_icon {
            let icon_rect =
                Rect::from_center_size(Pos2::new(icon_slot_x, rect.center().y), Vec2::splat(13.0));
            paint_icon(p, icon_rect, icon, icon_col);
        }
        let galley = p.layout_no_wrap(
            label.to_owned(),
            FontId::new(12.0, FontFamily::Proportional),
            text_color,
        );
        p.galley(
            Pos2::new(rect.left() + 28.0, optical_galley_y(&galley, rect.center().y)),
            galley,
            text_color,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Debug, Clone)]
pub enum FanUiAction {
    SetFullSpeed(bool),
    SetFanCoolingBoost(bool),
    ToggleCoolShutdown,
    SetCoolShutdownMinutes(u64),
    StartCoolShutdownMinutes(u64),
    ApplyCurve(FanCurve),
    OpenCustomLimitsEditor,
    LoadBiosModePreset(PowerMode),
    LoadSavedPreset { name: String },
    SavePreset { name: String, rpm: [u16; 10] },
    DeleteSavedPreset { name: String },
    ResetToBiosDefault,
}

#[allow(clippy::too_many_arguments)]
pub fn render_fans_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    viewed_mode: &mut PowerMode,
    custom_curve: &mut FanCurve,
    config: &AppConfig,
    new_preset_name: &mut String,
    cool_shutdown_active: bool,
    actions: &mut Vec<FanUiAction>,
) {
    render_fans_content(
        ui,
        hw,
        telemetry,
        viewed_mode,
        custom_curve,
        config,
        new_preset_name,
        cool_shutdown_active,
        false,
        actions,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn render_fans_content(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    viewed_mode: &mut PowerMode,
    custom_curve: &mut FanCurve,
    config: &AppConfig,
    new_preset_name: &mut String,
    cool_shutdown_active: bool,
    embedded: bool,
    actions: &mut Vec<FanUiAction>,
) {
    if !embedded {
        page_header(
            ui,
            tr("Fans & Curves", "Ventilatoare & Curbe"),
            tr(
                "Inspect real BIOS curves for each mode or customize the curve in Custom Mode",
                "Inspectează curbele reale din BIOS pentru fiecare mod sau personalizează curba în Custom Mode",
            ),
        );
    }

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // 1. Live Fan & Thermal Strip (Row 1) + Fan Speed & Cool Shutdown Controls (Row 2)
    let has_sensors = hw.capabilities.sensors_backend
        != crate::hardware::compatibility::SensorsBackend::None;
    let fs_supported = hw.capabilities.has_other_method || hw.gamezone_caps.fan_cooling_supported;
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            let fan1_str = if has_sensors {
                format!("{} RPM", telemetry.latest.fan1_rpm)
            } else {
                "— RPM".to_string()
            };
            let fan2_str = if has_sensors {
                format!("{} RPM", telemetry.latest.fan2_rpm)
            } else {
                "— RPM".to_string()
            };
            let cpu_t_str = if has_sensors || telemetry.latest.cpu_temp_c > 0 {
                format!("{}°C", telemetry.latest.cpu_temp_c)
            } else {
                "—°C".to_string()
            };
            let gpu_t_str = if has_sensors || telemetry.latest.gpu_temp_c > 0 {
                format!("{}°C", telemetry.latest.gpu_temp_c)
            } else {
                "—°C".to_string()
            };
            metric_chip(ui, "Fan 1", &fan1_str, ACCENT_QUIET);
            metric_chip(ui, "Fan 2", &fan2_str, ACCENT_QUIET);
            metric_chip(ui, "CPU", &cpu_t_str, ACCENT_WARN);
            metric_chip(ui, "GPU", &gpu_t_str, ACCENT_CUSTOM);
            if let Some(ssd_temp) = telemetry.latest.disk.temp_c {
                metric_chip(ui, "SSD", &format!("{ssd_temp}°C"), ACCENT_OK);
            }
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        let split_controls = (hw.gamezone_caps.fan_cooling_supported && ui.available_width() < 590.0)
            || ui.available_width() < 430.0;

        let render_fan_toggles = |ui: &mut Ui, actions: &mut Vec<FanUiAction>| {
            if !embedded {
                let fs = hw.gamezone_state.fan_full_speed;
                let enabled = fs_supported && (on_ac || fs);
                let fs_tip = tr(
                    "Sets fans to maximum speed. On supported laptops this temporarily switches to Custom Mode while preserving your power limits.",
                    "Setează ventilatoarele la turație maximă. Pe laptopurile suportate comută temporar în Custom Mode păstrând limitele de putere.",
                );
                let fs_disabled_tip = if !fs_supported {
                    tr(
                        "Unavailable: BIOS does not expose Full Speed control on this laptop.",
                        "Indisponibil: BIOS-ul nu expune controlul Full Speed pe acest laptop.",
                    )
                } else {
                    tr(
                        "Connect the charger (AC) to enable Full Speed.",
                        "Conectează încărcătorul (AC) pentru a porni Full Speed.",
                    )
                };
                draw_icon(
                    ui,
                    IconKind::Fan,
                    14.0,
                    if fs {
                        ACCENT_PERFORMANCE
                    } else if enabled {
                        ACCENT_QUIET
                    } else {
                        TEXT_DISABLED
                    },
                );
                ui.label(strong_text(
                    "Full Speed",
                    12.5,
                    if fs {
                        ACCENT_PERFORMANCE
                    } else if enabled {
                        TEXT_PRIMARY
                    } else {
                        TEXT_DISABLED
                    },
                ))
                .on_hover_text(fs_tip);
                let status_hint = if !fs_supported {
                    Some(tr("Unavailable", "Indisponibil"))
                } else if fs {
                    Some(tr("Active (100%)", "Activ (100%)"))
                } else if !on_ac {
                    Some(tr("Requires AC", "Necesită AC"))
                } else {
                    None
                };
                if let Some(hint) = status_hint {
                    ui.label(
                        RichText::new(format!("({hint})"))
                            .size(11.0)
                            .color(if fs { ACCENT_PERFORMANCE } else { TEXT_MUTED }),
                    )
                    .on_hover_text(if enabled { fs_tip } else { fs_disabled_tip });
                }
                let fs_sw = toggle_switch_labeled(ui, "Full Speed", fs, enabled)
                    .on_hover_text(fs_tip)
                    .on_disabled_hover_text(fs_disabled_tip);
                if fs_sw.clicked() && enabled {
                    actions.push(FanUiAction::SetFullSpeed(!fs));
                }
            }

            if hw.gamezone_caps.fan_cooling_supported {
                if !embedded {
                    ui.add_space(12.0);
                }
                let boost = hw.gamezone_state.fan_cooling_boost;
                let b_enabled = on_ac || boost;
                let boost_lbl = tr("Max Boost (BIOS)", "Boost Maxim (BIOS)");
                let boost_tip = tr(
                    "Hardware maximum cooling / dust-clearing mode provided directly by BIOS",
                    "Mod hardware de răcire maximă / degajare praf oferit direct de BIOS",
                );
                let boost_disabled_tip = tr(
                    "Connect the charger (AC) to enable Max Boost (BIOS).",
                    "Conectează încărcătorul (AC) pentru a porni Boost Maxim (BIOS).",
                );
                ui.label(
                    RichText::new(boost_lbl)
                        .size(12.0)
                        .color(if boost {
                            ACCENT_PERFORMANCE
                        } else if b_enabled {
                            TEXT_MUTED
                        } else {
                            TEXT_DISABLED
                        }),
                )
                .on_hover_text(boost_tip);
                if !b_enabled {
                    ui.label(
                        RichText::new(format!("({})", tr("Requires AC", "Necesită AC")))
                            .size(10.5)
                            .color(TEXT_MUTED),
                    );
                }
                let sw = toggle_switch_labeled(ui, boost_lbl, boost, b_enabled)
                    .on_hover_text(boost_tip)
                    .on_disabled_hover_text(boost_disabled_tip);
                if sw.clicked() && b_enabled {
                    actions.push(FanUiAction::SetFanCoolingBoost(!boost));
                }
            }
        };

        let render_cool_btn = |ui: &mut Ui, actions: &mut Vec<FanUiAction>| {
            let cool_mins = config.ui.cool_shutdown_minutes_clamped();
            let cool_can_start = cool_shutdown_active || (fs_supported && on_ac);
            let cool_btn_label = if cool_shutdown_active {
                tr("Cancel Cool Shutdown", "Anulează Cool Shutdown").to_string()
            } else {
                format!("Cool Shutdown ({cool_mins}m)")
            };
            let cool_tip = if !fs_supported && !cool_shutdown_active {
                tr(
                    "Unavailable: requires BIOS support for Full Speed.",
                    "Indisponibil: necesită suport BIOS pentru Full Speed.",
                )
                .to_string()
            } else if !on_ac && !cool_shutdown_active {
                tr(
                    "Connect the charger (AC) to start Cool Shutdown with fans at maximum speed.",
                    "Conectează încărcătorul (AC) pentru a porni Cool Shutdown cu ventilatoarele la turație maximă.",
                )
                .to_string()
            } else if is_ro() {
                format!(
                    "Pornește ventilatoarele la turație maximă și oprește Windows automat după {cool_mins} min.\nClick pentru a alege durata și a confirma."
                )
            } else {
                format!(
                    "Runs fans at maximum speed and automatically shuts down Windows after {cool_mins} min.\nClick to pick duration and confirm."
                )
            };
            let cool_popup_id = ui.id().with("fans_cool_shutdown_popup");
            let cool_btn = icon_button(
                ui,
                IconKind::Snowflake,
                &cool_btn_label,
                if cool_shutdown_active {
                    Some(ACCENT_PERFORMANCE)
                } else if cool_can_start {
                    Some(ACCENT_QUIET)
                } else {
                    None
                },
                cool_can_start,
            )
            .on_hover_text(&cool_tip)
            .on_disabled_hover_text(&cool_tip);
            if cool_can_start && cool_btn.clicked() {
                if cool_shutdown_active {
                    actions.push(FanUiAction::ToggleCoolShutdown);
                } else {
                    ui.memory_mut(|m| m.toggle_popup(cool_popup_id));
                }
            }
            egui::popup_below_widget(
                ui,
                cool_popup_id,
                &cool_btn,
                egui::PopupCloseBehavior::CloseOnClickOutside,
                |ui| {
                    ui.set_min_width(210.0);
                    if let Some(choice) =
                        cool_shutdown_context_menu(ui, cool_mins, cool_shutdown_active)
                    {
                        match choice {
                            CoolShutdownMenuChoice::SelectMinutes(m) => {
                                actions.push(FanUiAction::SetCoolShutdownMinutes(m));
                            }
                            CoolShutdownMenuChoice::StartNow(m) => {
                                actions.push(FanUiAction::StartCoolShutdownMinutes(m));
                                ui.memory_mut(|m| m.close_popup());
                            }
                            CoolShutdownMenuChoice::Cancel => {
                                actions.push(FanUiAction::ToggleCoolShutdown);
                                ui.memory_mut(|m| m.close_popup());
                            }
                        }
                    }
                },
            );
            cool_btn.context_menu(|ui| {
                if let Some(choice) =
                    cool_shutdown_context_menu(ui, cool_mins, cool_shutdown_active)
                {
                    match choice {
                        CoolShutdownMenuChoice::SelectMinutes(m) => {
                            actions.push(FanUiAction::SetCoolShutdownMinutes(m));
                        }
                        CoolShutdownMenuChoice::StartNow(m) => {
                            actions.push(FanUiAction::StartCoolShutdownMinutes(m));
                        }
                        CoolShutdownMenuChoice::Cancel => {
                            actions.push(FanUiAction::ToggleCoolShutdown);
                        }
                    }
                }
            });
        };

        if split_controls {
            ui.horizontal_wrapped(|ui| {
                render_fan_toggles(ui, actions);
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                render_cool_btn(ui, actions);
            });
        } else {
            ui.horizontal(|ui| {
                render_fan_toggles(ui, actions);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_cool_btn(ui, actions);
                });
            });
        }
    });

    ui.add_space(10.0);

    // 2. Curve Viewer (BIOS per-mode) & Custom Mode Draggable Editor
    let fan_tables_supported =
        !hw.fan_tables.is_empty() && hw.fan_encoding != FanTableEncoding::Unsupported;
    let active_mode = hw.gamezone_state.power_mode;
    let is_custom_view = *viewed_mode == PowerMode::Custom;
    let curve_accent = mode_color(*viewed_mode);

    let mut bios_preview = if is_custom_view {
        None
    } else {
        Some(FanCurve::for_power_mode(
            &hw.fan_tables,
            *viewed_mode,
            hw.gamezone_caps.custom_mode_code,
        ))
    };

    card_frame().show(ui, |ui| {
        if !fan_tables_supported {
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(
                    ACCENT_WARN.r(),
                    ACCENT_WARN.g(),
                    ACCENT_WARN.b(),
                    18,
                ))
                .stroke(Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        ACCENT_WARN.r(),
                        ACCENT_WARN.g(),
                        ACCENT_WARN.b(),
                        110,
                    ),
                ))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        draw_icon(ui, IconKind::Warning, 15.0, ACCENT_WARN);
                        ui.label(strong_text(
                            tr(
                                "Custom fan curves are not available on this model",
                                "Curbele personalizate de ventilatoare nu sunt disponibile pe acest model",
                            ),
                            12.5,
                            ACCENT_WARN,
                        ));
                    });
                    ui.add_space(4.0);
                    let reason = if !hw.is_elevated {
                        tr(
                            "Launch the app as Administrator (UAC), then click Refresh.",
                            "Pornește aplicația cu drepturi de Administrator (UAC), apoi apasă Reîmprospătează.",
                        )
                    } else {
                        tr(
                            "This device's BIOS does not expose Lenovo fan tables — RPM reading remains available above, but curve writing is disabled for safety.",
                            "BIOS-ul acestui dispozitiv nu expune tabelele de ventilatoare Lenovo — citirea turației rămâne disponibilă mai sus, dar scrierea curbei este dezactivată pentru siguranță.",
                        )
                    };
                    ui.label(RichText::new(reason).size(11.5).color(TEXT_MUTED));
                });
            return;
        }
        // Non-wrapping flex split for Curve Title + Mode Selector
        let stack_mode_selector = ui.available_width() < 540.0;
        let render_mode_selector = |ui: &mut Ui, viewed_mode: &mut PowerMode| {
            well_frame().show(ui, |ui| {
                // Force left-to-right order even when hosted inside a right-to-left header strip
                // so modes always match Dashboard order: Quiet -> Balanced -> Performance -> Custom.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for mode in [
                        PowerMode::Quiet,
                        PowerMode::Balanced,
                        PowerMode::Performance,
                        PowerMode::Custom,
                    ] {
                        let selected = *viewed_mode == mode;
                        if segmented_button(ui, mode.label(), selected, mode_color(mode)).clicked()
                        {
                            *viewed_mode = mode;
                        }
                    }
                });
            });
        };

        if stack_mode_selector {
            ui.label(strong_text(
                format!(
                    "{} — {}",
                    tr("Fan Curve", "Curbă Ventilatoare"),
                    viewed_mode.label()
                ),
                13.5,
                TEXT_PRIMARY,
            ));
            ui.add_space(6.0);
            render_mode_selector(ui, viewed_mode);
        } else {
            ui.horizontal(|ui| {
                ui.label(strong_text(
                    format!(
                        "{} — {}",
                        tr("Fan Curve", "Curbă Ventilatoare"),
                        viewed_mode.label()
                    ),
                    13.5,
                    TEXT_PRIMARY,
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_mode_selector(ui, viewed_mode);
                });
            });
        }

        // Status badges + mode caption on clean second strip (zero collision at 860px)
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if active_mode == Some(*viewed_mode) {
                status_badge(ui, tr("Active Mode", "Mod Activ"), curve_accent);
            }
            if is_custom_view {
                if !on_ac {
                    status_badge(
                        ui,
                        tr("Applying requires AC", "Aplicarea necesită AC"),
                        ACCENT_WARN,
                    );
                } else if active_mode != Some(PowerMode::Custom) {
                    status_badge(
                        ui,
                        tr(
                            "Auto-switches to Custom Mode",
                            "Comută automat în Custom Mode",
                        ),
                        ACCENT_WARN,
                    );
                }
            } else {
                status_badge(ui, tr("BIOS Read-Only", "BIOS Doar Citire"), TEXT_MUTED);
            }
        });

        ui.add_space(4.0);
        if is_custom_view {
            let desc = if is_ro() {
                format!(
                    "Trage orice punct vertical sau editează direct valorile RPM din tabel (trepte BIOS 1..10, {}–{} RPM). Protecție termică automată la {}–{}°C.",
                    custom_curve.min_rpm,
                    custom_curve.max_rpm.max(1000),
                    custom_curve.cpu_temps[8],
                    custom_curve.cpu_temps[9],
                )
            } else {
                format!(
                    "Drag any point vertically or edit RPM values directly in the table (BIOS steps 1..10, {}–{} RPM). Automatic thermal protection at {}–{}°C.",
                    custom_curve.min_rpm,
                    custom_curve.max_rpm.max(1000),
                    custom_curve.cpu_temps[8],
                    custom_curve.cpu_temps[9],
                )
            };
            ui.label(RichText::new(desc).size(11.5).color(TEXT_MUTED));
        } else {
            let desc = if is_ro() {
                format!(
                    "Curba reală citită din firmware-ul BIOS pentru modul {}. Firmware-ul Lenovo permite editarea curbei doar în Custom Mode.",
                    viewed_mode.label()
                )
            } else {
                format!(
                    "Actual curve read from BIOS firmware for {} mode. Lenovo firmware only allows editing the curve in Custom Mode.",
                    viewed_mode.label()
                )
            };
            ui.label(RichText::new(desc).size(11.5).color(TEXT_MUTED));
        }

        ui.add_space(10.0);

        if let Some(ref mut ro_curve) = bios_preview {
            draw_fan_curve_plot(
                ui,
                ro_curve,
                telemetry.latest.cpu_temp_c,
                curve_accent,
                false,
            );
        } else {
            draw_fan_curve_plot(
                ui,
                custom_curve,
                telemetry.latest.cpu_temp_c,
                curve_accent,
                true,
            );
        }

        ui.add_space(10.0);

        // Snapshot read-only fields for table header/temp rows; RPM row edits `custom_curve` directly when editable
        let (cpu_temps, gpu_temps, ic_temps, ro_rpms) = if let Some(ref ro) = bios_preview {
            (ro.cpu_temps, ro.gpu_temps, ro.ic_temps, Some(ro.rpm_points))
        } else {
            (
                custom_curve.cpu_temps,
                custom_curve.gpu_temps,
                custom_curve.ic_temps,
                None,
            )
        };

        let col_gap = if ui.available_width() < 640.0 { 4.0 } else { 8.0 };
        let cell_w = ((ui.available_width() - 96.0 - 10.0 * col_gap) / 10.0).max(40.0);

        // Numeric table readout of all 10 points wrapped in horizontal ScrollArea so 10 columns
        // never clip on 860x560 or high-DPI viewports.
        egui::ScrollArea::horizontal()
            .id_salt("fan_table_hscroll")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Grid::new("fan_table_grid")
                    .striped(true)
                    .spacing([col_gap, 5.0])
                    .show(ui, |ui| {
                        ui.label(strong_text(tr("Step", "Treaptă"), 11.5, TEXT_MUTED));
                        for i in 0..10 {
                            ui.label(
                                RichText::new(format!("#{:<2}", i + 1))
                                    .monospace()
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        }
                        ui.end_row();

                        ui.label(RichText::new("CPU (°C)").size(11.5).color(ACCENT_WARN));
                        for t in cpu_temps {
                            ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                        }
                        ui.end_row();

                        ui.label(RichText::new("GPU (°C)").size(11.5).color(ACCENT_CUSTOM));
                        for t in gpu_temps {
                            ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                        }
                        ui.end_row();

                        ui.label(RichText::new("IC / VRM (°C)").size(11.5).color(ACCENT_OK));
                        for t in ic_temps {
                            ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                        }
                        ui.end_row();

                        ui.label(strong_text(
                            tr("Target RPM", "Țintă RPM"),
                            11.5,
                            curve_accent,
                        ));
                        if let Some(rpms) = ro_rpms {
                            for rpm in rpms {
                                ui.label(mono_strong(format!("{rpm:4}"), 11.5, TEXT_PRIMARY));
                            }
                        } else {
                            let min_rpm = custom_curve.min_rpm;
                            let max_rpm = custom_curve.max_rpm.max(1000);
                            for i in 0..10 {
                                let raw_id = ui.id().with(("fan_rpm_drag", i));
                                let mut raw: u16 = ui
                                    .data(|d| d.get_temp(raw_id))
                                    .unwrap_or(custom_curve.rpm_points[i]);
                                let step_tip = if is_ro() {
                                    format!(
                                        "Treapta #{} (CPU {}°C) — trage sau tastează RPM (pas {} RPM)",
                                        i + 1,
                                        cpu_temps[i],
                                        custom_curve.rpm_step.max(100)
                                    )
                                } else {
                                    format!(
                                        "Step #{} (CPU {}°C) — drag or type RPM ({} RPM step)",
                                        i + 1,
                                        cpu_temps[i],
                                        custom_curve.rpm_step.max(100)
                                    )
                                };
                                let a11y_label = if is_ro() {
                                    format!(
                                        "Treapta #{} (CPU {}°C), țintă RPM",
                                        i + 1,
                                        cpu_temps[i]
                                    )
                                } else {
                                    format!(
                                        "Step #{} (CPU {}°C), target RPM",
                                        i + 1,
                                        cpu_temps[i]
                                    )
                                };
                                let resp = ui
                                    .add_sized(
                                        Vec2::new(cell_w, 20.0),
                                        egui::DragValue::new(&mut raw)
                                            .range(min_rpm..=max_rpm)
                                            .speed(10.0),
                                    )
                                    .on_hover_text(step_tip);
                                resp.widget_info(|| {
                                    let mut info = egui::WidgetInfo::drag_value(true, raw as f64);
                                    info.label = Some(a11y_label.clone());
                                    info
                                });

                                if resp.dragged() {
                                    ui.data_mut(|d| d.insert_temp(raw_id, raw));
                                    let snapped = custom_curve.snap_rpm(raw);
                                    if snapped != custom_curve.rpm_points[i] {
                                        custom_curve.rpm_points[i] = snapped;
                                        custom_curve.sanitize_after_drag(i);
                                    }
                                } else if resp.drag_stopped() {
                                    custom_curve.rpm_points[i] = raw;
                                    custom_curve.sanitize_after_drag(i);
                                    ui.data_mut(|d| d.remove::<u16>(raw_id));
                                } else if resp.lost_focus() {
                                    if !ui.input(|inp| inp.key_pressed(egui::Key::Escape)) {
                                        custom_curve.rpm_points[i] = raw;
                                        custom_curve.sanitize_after_drag(i);
                                    }
                                    ui.data_mut(|d| d.remove::<u16>(raw_id));
                                } else if resp.has_focus() {
                                    ui.data_mut(|d| d.insert_temp(raw_id, raw));
                                } else {
                                    ui.data_mut(|d| d.remove::<u16>(raw_id));
                                }
                            }
                        }
                        ui.end_row();
                    });
            });

        ui.add_space(6.0);
        let rpm_step2 = ro_rpms.map_or(custom_curve.rpm_points[1], |r| r[1]);
        let table_note = if is_ro() {
            format!(
                "Valori citite direct din tabela BIOS. EC-ul folosește cel mai cald dintre cei 3 senzori (CPU, GPU, IC/VRM) — ex. când IC/VRM depășește {}°C, ventilatoarele urcă în treapta #2 ({} RPM).",
                ic_temps[0], rpm_step2
            )
        } else {
            format!(
                "Values read directly from the BIOS table. The EC uses the hottest of the 3 sensors (CPU, GPU, IC/VRM) — e.g. when IC/VRM exceeds {}°C, fans step up to #2 ({} RPM).",
                ic_temps[0], rpm_step2
            )
        };
        ui.label(RichText::new(table_note).size(11.0).color(TEXT_MUTED));

        ui.add_space(12.0);

        if let Some(ref ro_curve) = bios_preview {
            // Read-only BIOS mode footer: offer 1-click copy into Custom editor (fan curve + BIOS limits)
            ui.horizontal_wrapped(|ui| {
                let copy_lbl = if is_ro() {
                    format!("Copiază '{}' ca bază în Custom", viewed_mode.label())
                } else {
                    format!("Copy '{}' as Custom Base", viewed_mode.label())
                };
                let copy_tip = if is_ro() {
                    format!(
                        "Copiază atât curba de ventilatoare cât și limitele de putere BIOS din '{}' în editorul Custom Mode.",
                        viewed_mode.label()
                    )
                } else {
                    format!(
                        "Copies both the fan curve and BIOS power limits from '{}' into the Custom Mode editor.",
                        viewed_mode.label()
                    )
                };
                if icon_button(
                    ui,
                    IconKind::Copy,
                    &copy_lbl,
                    Some(ACCENT_CUSTOM),
                    true,
                )
                .on_hover_text(copy_tip)
                .clicked()
                {
                    let src_mode = *viewed_mode;
                    custom_curve.rpm_points = ro_curve.rpm_points;
                    custom_curve.sanitize_all();
                    actions.push(FanUiAction::LoadBiosModePreset(src_mode));
                    *viewed_mode = PowerMode::Custom;
                }
                if icon_button(
                    ui,
                    IconKind::Sliders,
                    tr("Open Custom Editor", "Deschide Editor Custom"),
                    None,
                    true,
                )
                .clicked()
                {
                    *viewed_mode = PowerMode::Custom;
                }
            });
        } else {
            render_custom_mode_footer(
                ui,
                active_mode,
                on_ac,
                custom_curve,
                config,
                new_preset_name,
                embedded,
                actions,
            );
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_custom_mode_footer(
    ui: &mut Ui,
    active_mode: Option<PowerMode>,
    on_ac: bool,
    custom_curve: &FanCurve,
    config: &AppConfig,
    new_preset_name: &mut String,
    embedded: bool,
    actions: &mut Vec<FanUiAction>,
) {
    let reset_confirm_id = ui.id().with("fans_reset_bios_confirm");
    let delete_confirm_id = ui.id().with("fans_preset_delete_confirm");
    let mut reset_pending: bool =
        get_pending_confirm::<bool>(ui, reset_confirm_id).unwrap_or(false);
    let mut pending_delete: Option<String> = get_pending_confirm::<String>(ui, delete_confirm_id);
    if !on_ac {
        reset_pending = false;
    }
    if (reset_pending || pending_delete.is_some()) && take_escape_cancel(ui) {
        reset_pending = false;
        pending_delete = None;
    }
    let ac_disabled_tip = tr(
        "Connect the charger (AC) to apply or reset the Custom Mode fan curve.",
        "Conectează încărcătorul (AC) pentru a aplica sau reseta curba Custom Mode.",
    );

    // 1. Secondary curve actions + compact BIOS base loader strip
    // (When embedded inside Custom Mode, applying runs through the single shared footer bar.)
    ui.horizontal_wrapped(|ui| {
        if !embedded
            && icon_button(
                ui,
                IconKind::Check,
                tr("Apply Curve", "Aplică Curba în Custom Mode"),
                Some(ACCENT_CUSTOM),
                on_ac,
            )
            .on_disabled_hover_text(ac_disabled_tip)
            .clicked()
        {
            reset_pending = false;
            actions.push(FanUiAction::ApplyCurve(custom_curve.clone()));
        }

        if reset_pending {
            if icon_button(
                ui,
                IconKind::Warning,
                tr("Confirm Reset BIOS?", "Confirmi resetarea BIOS?"),
                Some(ACCENT_PERFORMANCE),
                on_ac,
            )
            .on_hover_text(tr(
                "Reset the Custom fan curve to BIOS defaults.",
                "Resetează curba Custom la valorile din fabrică.",
            ))
            .on_disabled_hover_text(ac_disabled_tip)
            .clicked()
            {
                reset_pending = false;
                actions.push(FanUiAction::ResetToBiosDefault);
            }
            if icon_button(ui, IconKind::Close, tr("Cancel", "Anulează"), None, true).clicked() {
                reset_pending = false;
            }
        } else if icon_button(
            ui,
            IconKind::Reset,
            tr("Reset BIOS", "Resetează BIOS"),
            None,
            on_ac,
        )
        .on_hover_text(tr(
            "Ask for confirmation before resetting the Custom fan curve to BIOS defaults.",
            "Cere confirmare înainte de a reseta curba Custom la valorile din fabrică.",
        ))
        .on_disabled_hover_text(ac_disabled_tip)
        .clicked()
        {
            reset_pending = true;
            pending_delete = None;
        }

        let _ = active_mode;
        if !embedded
            && icon_button(
                ui,
                IconKind::Sliders,
                tr("Power Limits & Profiles", "Limite Putere & Profiluri"),
                Some(ACCENT_CUSTOM),
                true,
            )
            .on_hover_text(tr(
                "Open the power limits, BIOS presets, and saved profiles editor.",
                "Deschide editorul de limite putere, preseturi BIOS și profiluri salvate.",
            ))
            .clicked()
        {
            actions.push(FanUiAction::OpenCustomLimitsEditor);
        }
    });

    ui.add_space(8.0);

    // Compact BIOS preset loader in a single well_frame strip
    well_frame().show(ui, |ui| {
        let fan_bios_choice_id = ui.id().with("fans_bios_preset_choice");
        let mut selected_mode: PowerMode = ui
            .data(|d| d.get_temp(fan_bios_choice_id))
            .unwrap_or(PowerMode::Balanced);
        let mode_display = |m: PowerMode| -> String {
            if m == PowerMode::Custom {
                tr("Default Custom (BIOS)", "Custom implicit (BIOS)").to_string()
            } else {
                format!("{} (BIOS)", m.label())
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(2.0);
            draw_icon(ui, IconKind::Copy, 13.0, TEXT_MUTED);
            ui.label(
                RichText::new(tr("Load BIOS profile:", "Încarcă profil BIOS:"))
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
            egui::ComboBox::from_id_salt("fans_bios_baseline_combo")
                .width(185.0)
                .selected_text(
                    RichText::new(mode_display(selected_mode))
                        .size(11.5)
                        .color(mode_color(selected_mode)),
                )
                .show_ui(ui, |ui| {
                    for mode in [
                        PowerMode::Quiet,
                        PowerMode::Balanced,
                        PowerMode::Performance,
                        PowerMode::Custom,
                    ] {
                        ui.selectable_value(
                            &mut selected_mode,
                            mode,
                            RichText::new(mode_display(mode)).color(mode_color(mode)),
                        );
                    }
                });
            ui.data_mut(|d| d.insert_temp(fan_bios_choice_id, selected_mode));

            let col = mode_color(selected_mode);
            let tip = if is_ro() {
                format!(
                    "Încarcă în Custom Mode curba de ventilatoare și limitele BIOS din '{}'.",
                    mode_display(selected_mode)
                )
            } else {
                format!(
                    "Load the fan curve and BIOS limits from '{}' into Custom Mode.",
                    mode_display(selected_mode)
                )
            };
            let btn = ui
                .add(
                    egui::Button::new(
                        RichText::new(tr("Load", "Încarcă")).size(11.5).color(col),
                    )
                    .fill(Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 18))
                    .stroke(Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 95),
                    ))
                    .corner_radius(CornerRadius::same(5))
                    .min_size(Vec2::new(0.0, 24.0)),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip);
            if btn.clicked() {
                actions.push(FanUiAction::LoadBiosModePreset(selected_mode));
            }
        });
    });

    // 2. Saved Custom Profiles (matching custom_limits.rs chip grammar + non-timed confirm)
    if !config.custom_presets.is_empty() {
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(
                RichText::new(tr("Saved profiles:", "Profiluri salvate:"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            for preset in &config.custom_presets {
                let is_active = config
                    .active_preset
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(&preset.name));
                let is_confirming = pending_delete
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&preset.name));
                let stroke_col = if is_confirming {
                    ACCENT_PERFORMANCE
                } else if is_active {
                    ACCENT_CUSTOM
                } else {
                    BORDER_SUBTLE
                };
                let fill_col = if is_active {
                    Color32::from_rgba_unmultiplied(
                        ACCENT_CUSTOM.r(),
                        ACCENT_CUSTOM.g(),
                        ACCENT_CUSTOM.b(),
                        22,
                    )
                } else {
                    BG_WELL
                };

                Frame::new()
                    .fill(fill_col)
                    .stroke(Stroke::new(1.0_f32, stroke_col))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(9, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let summary = if preset.fan_full_speed {
                                format!("{} lim. · Full Speed", preset.power_limits.len())
                            } else if !preset.power_limits.is_empty() {
                                if is_ro() {
                                    format!("{} lim. · Curbă", preset.power_limits.len())
                                } else {
                                    format!("{} lim. · Curve", preset.power_limits.len())
                                }
                            } else {
                                tr("Curve only", "Doar curbă").to_string()
                            };
                            ui.vertical(|ui| {
                                ui.set_max_width(145.0);
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.add(
                                    egui::Label::new(strong_text(&preset.name, 12.0, TEXT_PRIMARY))
                                        .truncate(),
                                )
                                .on_hover_text(&preset.name);
                                ui.label(
                                    RichText::new(summary)
                                        .monospace()
                                        .size(10.0)
                                        .color(TEXT_MUTED),
                                );
                            });

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr("Load", "Încarcă"))
                                            .size(11.0)
                                            .color(ACCENT_QUIET),
                                    )
                                    .small(),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(tr(
                                    "Load the fan curve (and saved power limits, if any) from this profile.",
                                    "Încarcă curba de ventilatoare (și limitele de putere salvate, dacă există) din acest profil.",
                                ))
                                .clicked()
                            {
                                pending_delete = None;
                                actions.push(FanUiAction::LoadSavedPreset {
                                    name: preset.name.clone(),
                                });
                            }

                            ui.add_space(4.0);
                            if is_confirming {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr("Delete?", "Șterge?"))
                                                .size(11.0)
                                                .strong()
                                                .color(ACCENT_PERFORMANCE),
                                        )
                                        .fill(Color32::from_rgba_unmultiplied(
                                            ACCENT_PERFORMANCE.r(),
                                            ACCENT_PERFORMANCE.g(),
                                            ACCENT_PERFORMANCE.b(),
                                            28,
                                        ))
                                        .stroke(Stroke::new(1.0_f32, ACCENT_PERFORMANCE))
                                        .corner_radius(CornerRadius::same(5))
                                        .small(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(tr(
                                        "Permanently delete this profile.",
                                        "Șterge definitiv acest profil.",
                                    ))
                                    .clicked()
                                {
                                    pending_delete = None;
                                    actions.push(FanUiAction::DeleteSavedPreset {
                                        name: preset.name.clone(),
                                    });
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr("Cancel", "Anulează"))
                                                .size(11.0)
                                                .color(TEXT_MUTED),
                                        )
                                        .small(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    pending_delete = None;
                                }
                            } else {
                                let del_tip = if is_ro() {
                                    format!(
                                        "Șterge profilul '{}' (cere confirmare)",
                                        preset.name
                                    )
                                } else {
                                    format!(
                                        "Delete profile '{}' (asks for confirmation)",
                                        preset.name
                                    )
                                };
                                if close_icon_button(ui, &del_tip).clicked() {
                                    pending_delete = Some(preset.name.clone());
                                    reset_pending = false;
                                }
                            }
                        });
                    });
            }
        });
    } else {
        pending_delete = None;
    }

    set_pending_confirm(ui, reset_confirm_id, reset_pending.then_some(true));
    set_pending_confirm(ui, delete_confirm_id, pending_delete);

    // 3. Inline Save strip
    ui.add_space(8.0);
    well_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(2.0);
            ui.label(
                RichText::new(tr(
                    "Save profile (curve + limits):",
                    "Salvează profil (curbă + limite):",
                ))
                .size(11.5)
                .color(TEXT_MUTED),
            );
            let resp = ui.add(
                egui::TextEdit::singleline(new_preset_name)
                    .hint_text(tr("e.g. Quiet Gaming", "ex. Gaming Silențios"))
                    .desired_width(175.0),
            );
            let trimmed = new_preset_name.trim().to_string();
            let can_save = !trimmed.is_empty();
            let enter_pressed =
                can_save && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (icon_button(
                ui,
                IconKind::Save,
                tr("Save", "Salvează"),
                Some(ACCENT_QUIET),
                can_save,
            )
            .on_disabled_hover_text(tr(
                "Enter a profile name first.",
                "Introdu mai întâi un nume pentru profil.",
            ))
            .clicked()
                || enter_pressed)
                && can_save
            {
                actions.push(FanUiAction::SavePreset {
                    name: trimmed,
                    rpm: custom_curve.rpm_points,
                });
                new_preset_name.clear();
            }
            if let Some(ref active) = config.active_preset {
                let update_lbl = if is_ro() {
                    format!("Actualizează '{active}'")
                } else {
                    format!("Update '{active}'")
                };
                if icon_button(
                    ui,
                    IconKind::Check,
                    &update_lbl,
                    Some(ACCENT_CUSTOM),
                    true,
                )
                .clicked()
                {
                    actions.push(FanUiAction::SavePreset {
                        name: active.clone(),
                        rpm: custom_curve.rpm_points,
                    });
                }
            }
        });
    });

    // 4. Validation feedback: prominent warning only on failure; quiet muted caption when valid
    ui.add_space(6.0);
    if let Err(err) = custom_curve.validate() {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Warning, 14.0, ACCENT_PERFORMANCE);
            ui.label(
                RichText::new(err.to_string())
                    .size(12.0)
                    .color(ACCENT_PERFORMANCE),
            );
        });
    } else {
        ui.label(
            RichText::new(tr(
                "Valid and thermally safe curve.",
                "Curbă validă și sigură termic.",
            ))
            .size(11.0)
            .color(TEXT_MUTED),
        );
    }
}

/// Renders an optically centered telemetry pill using `galley.mesh_bounds` so dot, proportional
/// Segoe UI label, and monospace Consolas reading share the exact same visual vertical center.
fn metric_chip(ui: &mut Ui, label: &str, value: &str, dot_color: Color32) {
    let painter = ui.painter();
    let label_galley =
        painter.layout_no_wrap(label.to_owned(), FontId::proportional(11.5), TEXT_MUTED);
    let value_galley =
        painter.layout_no_wrap(value.trim().to_owned(), FontId::monospace(12.0), TEXT_PRIMARY);

    let pad_x = 10.0;
    let dot_d = 6.0;
    let gap1 = 6.0;
    let gap2 = 7.0;
    let height = 26.0;
    let width =
        pad_x * 2.0 + dot_d + gap1 + label_galley.size().x + gap2 + value_galley.size().x;

    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(6), BG_WELL);
        p.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0_f32, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );

        let cy = rect.center().y;
        let mut x = rect.left() + pad_x;
        p.circle_filled(Pos2::new(x + dot_d * 0.5, cy), dot_d * 0.5, dot_color);
        x += dot_d + gap1;

        let lbl_w = label_galley.size().x;
        p.galley(
            Pos2::new(x, optical_galley_y(&label_galley, cy)),
            label_galley,
            TEXT_MUTED,
        );
        x += lbl_w + gap2;

        p.galley(
            Pos2::new(x, optical_galley_y(&value_galley, cy)),
            value_galley,
            TEXT_PRIMARY,
        );
    }
}

/// Piecewise linear mapping from a CPU temperature (°C) to X coordinate on the 10-step curve,
/// aligning the live temperature indicator accurately with the non-uniform BIOS temperature ticks.
fn interpolate_temp_to_x(temp: f32, temps: &[u16; 10], pts: &[Pos2; 10]) -> f32 {
    if temp <= temps[0] as f32 {
        return pts[0].x;
    }
    if temp >= temps[9] as f32 {
        return pts[9].x;
    }
    for i in 0..9 {
        let t0 = temps[i] as f32;
        let t1 = temps[i + 1] as f32;
        if temp <= t1 {
            let span = t1 - t0;
            if span <= f32::EPSILON {
                return pts[i].x;
            }
            let frac = ((temp - t0) / span).clamp(0.0, 1.0);
            return egui::lerp(pts[i].x..=pts[i + 1].x, frac);
        }
    }
    pts[9].x
}

fn draw_fan_curve_plot(
    ui: &mut Ui,
    curve: &mut FanCurve,
    live_cpu_temp: u32,
    accent: Color32,
    editable: bool,
) {
    let plot_h = (ui.available_height() * 0.36).clamp(185.0, 220.0);
    let desired = Vec2::new(ui.available_width().max(420.0), plot_h);
    let sense = if editable {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(desired, sense);
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(8), BG_WELL);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    if editable && response.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(9),
            Stroke::new(1.5_f32, ACCENT_QUIET),
            egui::StrokeKind::Inside,
        );
    }

    let left_pad = 54.0;
    let right_pad = 24.0;
    let top_pad = 26.0;
    let bottom_pad = 30.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + left_pad, rect.top() + top_pad),
        Pos2::new(rect.right() - right_pad, rect.bottom() - bottom_pad),
    );

    let max_rpm = curve.max_rpm.max(1000) as f32;

    // Y-axis unit label ("RPM")
    painter.text(
        Pos2::new(rect.left() + 8.0, plot.top() - 12.0),
        egui::Align2::LEFT_CENTER,
        "RPM",
        FontId::monospace(10.0),
        TEXT_MUTED,
    );

    // Horizontal grid lines (RPM)
    for step in 0..=5 {
        let frac = step as f32 / 5.0;
        let y = plot.bottom() - frac * plot.height();
        let rpm_val = (frac * max_rpm) as u32;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, BORDER_SUBTLE),
        );
        painter.text(
            Pos2::new(rect.left() + 8.0, y),
            egui::Align2::LEFT_CENTER,
            format!("{rpm_val:>4}"),
            FontId::monospace(10.5),
            TEXT_MUTED,
        );
    }

    // Compute 10 screen positions
    let mut pts = [Pos2::ZERO; 10];
    for i in 0..10 {
        let fx = i as f32 / 9.0;
        let fy = (curve.rpm_points[i] as f32 / max_rpm).clamp(0.0, 1.0);
        let x = plot.left() + fx * plot.width();
        let y = plot.bottom() - fy * plot.height();
        pts[i] = Pos2::new(x, y);

        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgb(24, 31, 44)),
        );
        painter.text(
            Pos2::new(x, plot.bottom() + 14.0),
            egui::Align2::CENTER_CENTER,
            format!("{}°C", curve.cpu_temps[i]),
            FontId::monospace(10.5),
            TEXT_MUTED,
        );
    }

    // Translucent thermal safety floor zones under points #9 (65%) and #10 (80%) when editable
    if editable {
        let floor8_rpm = curve.snap_rpm_ceil(((curve.max_rpm as u32 * 65) / 100) as u16) as f32;
        let floor9_rpm = curve.snap_rpm_ceil(((curve.max_rpm as u32 * 80) / 100) as u16) as f32;
        let y_floor8 = plot.bottom() - (floor8_rpm / max_rpm).clamp(0.0, 1.0) * plot.height();
        let y_floor9 = plot.bottom() - (floor9_rpm / max_rpm).clamp(0.0, 1.0) * plot.height();
        let half_step = (pts[9].x - pts[8].x) * 0.5;
        let zone8 = Rect::from_min_max(
            Pos2::new(pts[8].x - half_step, y_floor8),
            Pos2::new(pts[8].x + half_step, plot.bottom()),
        );
        let zone9 = Rect::from_min_max(
            Pos2::new(pts[8].x + half_step, y_floor9),
            Pos2::new(plot.right(), plot.bottom()),
        );
        let floor_fill = Color32::from_rgba_unmultiplied(
            ACCENT_PERFORMANCE.r(),
            ACCENT_PERFORMANCE.g(),
            ACCENT_PERFORMANCE.b(),
            20,
        );
        let floor_cap = Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(
                ACCENT_PERFORMANCE.r(),
                ACCENT_PERFORMANCE.g(),
                ACCENT_PERFORMANCE.b(),
                125,
            ),
        );
        for (zone, cap_lbl) in [(zone8, "≥65%"), (zone9, "≥80%")] {
            painter.rect_filled(zone, CornerRadius::ZERO, floor_fill);
            painter.line_segment(
                [Pos2::new(zone.left(), zone.top()), Pos2::new(zone.right(), zone.top())],
                floor_cap,
            );
            let pill_rect = Rect::from_center_size(
                Pos2::new(zone.center().x, zone.bottom() - 10.0),
                Vec2::new(34.0, 14.0),
            );
            painter.rect_filled(
                pill_rect,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(BG_WELL.r(), BG_WELL.g(), BG_WELL.b(), 220),
            );
            painter.text(
                pill_rect.center(),
                egui::Align2::CENTER_CENTER,
                cap_lbl,
                FontId::monospace(9.5),
                TEXT_PRIMARY,
            );
        }
    }

    // Live CPU temperature vertical indicator (piecewise interpolated across BIOS temp ticks)
    if live_cpu_temp > 0 {
        let live_x = interpolate_temp_to_x(live_cpu_temp as f32, &curve.cpu_temps, &pts);
        painter.line_segment(
            [Pos2::new(live_x, plot.top()), Pos2::new(live_x, plot.bottom())],
            Stroke::new(
                1.5_f32,
                Color32::from_rgba_unmultiplied(
                    ACCENT_WARN.r(),
                    ACCENT_WARN.g(),
                    ACCENT_WARN.b(),
                    185,
                ),
            ),
        );
        let (badge_pos, badge_align) = if live_x > plot.right() - 78.0 {
            (Pos2::new(live_x - 4.0, plot.top() - 12.0), egui::Align2::RIGHT_CENTER)
        } else {
            (Pos2::new(live_x + 4.0, plot.top() - 12.0), egui::Align2::LEFT_CENTER)
        };
        painter.text(
            badge_pos,
            badge_align,
            format!("Live {live_cpu_temp}°C"),
            FontId::monospace(10.5),
            ACCENT_WARN,
        );
    }

    // Shaded area under curve tinted to the mode accent
    let area_fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 24);
    for w in pts.windows(2) {
        let quad = vec![
            w[0],
            w[1],
            Pos2::new(w[1].x, plot.bottom()),
            Pos2::new(w[0].x, plot.bottom()),
        ];
        painter.add(egui::Shape::convex_polygon(quad, area_fill, Stroke::NONE));
    }

    // Curve polyline
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(2.0_f32, accent)));

    // Handle drag & keyboard arrow-key interaction when editable (Custom Mode)
    let drag_id = ui.id().with("fan_curve_active_idx");
    let kbd_id = ui.id().with("fan_curve_kbd_idx");
    let mut active_idx: Option<usize> = if editable {
        ui.data(|d| d.get_temp(drag_id))
    } else {
        None
    };
    let mut kbd_idx: usize = if editable {
        ui.data(|d| d.get_temp(kbd_id)).unwrap_or(0usize).min(9)
    } else {
        0
    };

    if editable {
        if response.drag_started() || response.clicked() {
            response.request_focus();
            if let Some(pos) = response.interact_pointer_pos() {
                let mut best = None;
                let mut best_dist = 28.0_f32;
                for (i, &p) in pts.iter().enumerate() {
                    let d = p.distance(pos);
                    if d < best_dist {
                        best_dist = d;
                        best = Some(i);
                    }
                }
                active_idx = best;
                if let Some(idx) = best {
                    kbd_idx = idx;
                }
                ui.data_mut(|d| {
                    d.insert_temp(drag_id, active_idx);
                    d.insert_temp(kbd_id, kbd_idx);
                });
            }
        }

        if (response.dragged() || response.clicked()) && active_idx.is_some() {
            if let (Some(idx), Some(pos)) = (active_idx, response.interact_pointer_pos()) {
                let norm_y = ((plot.bottom() - pos.y) / plot.height()).clamp(0.0, 1.0);
                let raw_rpm = (norm_y * max_rpm).round() as u16;
                curve.rpm_points[idx] = raw_rpm;
                curve.sanitize_after_drag(idx);
            }
        }

        if response.drag_stopped() || !response.dragged() {
            ui.data_mut(|d| d.remove::<Option<usize>>(drag_id));
        }

        if response.has_focus() {
            let mut move_left = false;
            let mut move_right = false;
            let mut inc_rpm = false;
            let mut dec_rpm = false;
            let mut fast = false;
            ui.input_mut(|inp| {
                fast = inp.modifiers.shift;
                if inp.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                    || inp.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowLeft)
                {
                    move_left = true;
                }
                if inp.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                    || inp.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowRight)
                {
                    move_right = true;
                }
                if inp.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                    || inp.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowUp)
                {
                    inc_rpm = true;
                }
                if inp.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                    || inp.consume_key(egui::Modifiers::SHIFT, egui::Key::ArrowDown)
                {
                    dec_rpm = true;
                }
            });
            if move_left {
                kbd_idx = kbd_idx.saturating_sub(1);
            }
            if move_right {
                kbd_idx = (kbd_idx + 1).min(9);
            }
            let step = curve.rpm_step.max(100) * if fast { 2 } else { 1 };
            if inc_rpm {
                let target = curve.rpm_points[kbd_idx]
                    .saturating_add(step)
                    .clamp(curve.min_rpm, curve.max_rpm.max(1000));
                curve.rpm_points[kbd_idx] = target;
                curve.sanitize_after_drag(kbd_idx);
            } else if dec_rpm {
                let target = curve.rpm_points[kbd_idx]
                    .saturating_sub(step)
                    .clamp(curve.min_rpm, curve.max_rpm.max(1000));
                curve.rpm_points[kbd_idx] = target;
                curve.sanitize_after_drag(kbd_idx);
            }
            ui.data_mut(|d| d.insert_temp(kbd_id, kbd_idx));
        }

        let plot_a11y = if is_ro() {
            format!(
                "Editor grafic curbă ventilatoare. Treapta #{} CPU {}°C, {} RPM. Folosește săgețile Stânga/Dreapta pentru treaptă și Sus/Jos pentru RPM.",
                kbd_idx + 1,
                curve.cpu_temps[kbd_idx],
                curve.rpm_points[kbd_idx]
            )
        } else {
            format!(
                "Fan curve graph editor. Step #{} CPU {}°C, {} RPM. Use Left/Right arrows to select a step and Up/Down arrows to adjust RPM.",
                kbd_idx + 1,
                curve.cpu_temps[kbd_idx],
                curve.rpm_points[kbd_idx]
            )
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, true, plot_a11y.clone())
        });
    }

    // Hover crosshair & point inspection works in BOTH read-only and editable modes
    let hover_pos = response.hover_pos();
    let hovered_idx = hover_pos.and_then(|h| {
        pts.iter()
            .enumerate()
            .filter_map(|(i, &p)| {
                let d = h.distance(p);
                (d < 20.0).then_some((i, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    });
    let focus_idx = active_idx
        .or(hovered_idx)
        .or((editable && response.has_focus()).then_some(kbd_idx));

    if let Some(idx) = focus_idx {
        let p = pts[idx];
        if editable && (active_idx.is_some() || hovered_idx.is_some()) {
            ui.ctx().set_cursor_icon(if active_idx.is_some() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }

        let guide = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(150, 163, 184, 70));
        painter.line_segment([Pos2::new(p.x, plot.top()), Pos2::new(p.x, plot.bottom())], guide);
        painter.line_segment([Pos2::new(plot.left(), p.y), Pos2::new(plot.right(), p.y)], guide);
    }

    // Draw control points
    for (i, &p) in pts.iter().enumerate() {
        let is_active = active_idx == Some(i) || (editable && response.has_focus() && kbd_idx == i);
        let is_hovered = hovered_idx == Some(i);
        let radius = if is_active || is_hovered {
            6.5
        } else if editable {
            5.0
        } else {
            4.2
        };
        let fill = if is_active || is_hovered {
            TEXT_PRIMARY
        } else {
            accent
        };

        painter.circle_filled(p, radius, fill);
        painter.circle_stroke(p, radius, Stroke::new(1.5_f32, BG_WELL));
    }

    // Floating precision callout for focused point (clamped inside canvas)
    if let Some(idx) = focus_idx {
        let p = pts[idx];
        let text = format!(
            "#{} · {} RPM · CPU {}°C / GPU {}°C / IC {}°C",
            idx + 1,
            curve.rpm_points[idx],
            curve.cpu_temps[idx],
            curve.gpu_temps[idx],
            curve.ic_temps[idx]
        );
        let galley = painter.layout_no_wrap(text, FontId::monospace(11.0), TEXT_PRIMARY);
        let box_size = galley.size() + Vec2::new(14.0, 8.0);
        let cx = p
            .x
            .clamp(plot.left() + box_size.x * 0.5, plot.right() - box_size.x * 0.5);
        let cy = if p.y - 24.0 - box_size.y * 0.5 > rect.top() + 4.0 {
            p.y - 16.0 - box_size.y * 0.5
        } else {
            p.y + 16.0 + box_size.y * 0.5
        };
        let tip_rect = Rect::from_center_size(Pos2::new(cx, cy), box_size);
        painter.rect_filled(tip_rect, CornerRadius::same(6), BG_CARD);
        painter.rect_stroke(
            tip_rect,
            CornerRadius::same(6),
            Stroke::new(1.0_f32, BORDER_STRONG),
            egui::StrokeKind::Inside,
        );
        painter.galley(tip_rect.min + Vec2::new(7.0, 4.0), galley, TEXT_PRIMARY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_temp_piecewise_interpolation_aligns_with_bios_ticks() {
        let temps = [60, 70, 73, 77, 79, 82, 85, 92, 97, 100];
        let mut pts = [Pos2::ZERO; 10];
        for (i, p) in pts.iter_mut().enumerate() {
            *p = Pos2::new(i as f32 * 100.0, 0.0);
        }

        // Exact match on non-uniform ticks (73°C is at index 2 -> x = 200.0, NOT linear 325.0)
        assert!((interpolate_temp_to_x(73.0, &temps, &pts) - 200.0).abs() < 1e-4);
        // Midpoint between 73°C (x=200) and 77°C (x=300) -> 75°C at x=250
        assert!((interpolate_temp_to_x(75.0, &temps, &pts) - 250.0).abs() < 1e-4);
        // Clamped below min and above max
        assert!((interpolate_temp_to_x(40.0, &temps, &pts) - 0.0).abs() < 1e-4);
        assert!((interpolate_temp_to_x(105.0, &temps, &pts) - 900.0).abs() < 1e-4);

        // Handles duplicate adjacent BIOS temperatures without NaN/division by zero
        let dup_temps = [70, 73, 77, 80, 84, 84, 92, 95, 99, 100];
        let x84 = interpolate_temp_to_x(84.0, &dup_temps, &pts);
        assert!(x84.is_finite());
        assert!((x84 - 400.0).abs() < 1e-4);
        let x88 = interpolate_temp_to_x(88.0, &dup_temps, &pts);
        assert!((x88 - 550.0).abs() < 1e-4);
    }
}
