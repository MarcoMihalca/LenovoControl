use egui::{
    Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2,
};

use crate::config::AppConfig;
use crate::hardware::fan::FanCurve;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::tray::COOL_SHUTDOWN_PRESET_MINS;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, mode_color, page_header, segmented_button, status_badge,
    toggle_switch, well_frame, ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET,
    ACCENT_WARN, BG_CARD, BG_WELL, BORDER_STRONG, BORDER_SUBTLE, TEXT_DISABLED, TEXT_MUTED,
    TEXT_PRIMARY,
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
    ui.set_min_width(196.0);
    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Snowflake, 13.0, ACCENT_QUIET);
        ui.label(
            RichText::new("Interval Cool Shutdown")
                .size(12.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
    });
    ui.separator();

    for mins in COOL_SHUTDOWN_PRESET_MINS {
        let is_selected = mins == selected_mins;
        let label = if mins == 1 {
            if is_selected {
                "1 minut  (selectat)".to_string()
            } else {
                "1 minut".to_string()
            }
        } else if is_selected {
            format!("{mins} minute  (selectat)")
        } else {
            format!("{mins} minute")
        };
        let text = if is_selected {
            RichText::new(label).strong().color(ACCENT_QUIET)
        } else {
            RichText::new(label).color(TEXT_PRIMARY)
        };
        if ui.button(text).clicked() {
            choice = Some(CoolShutdownMenuChoice::SelectMinutes(mins));
            ui.close_menu();
        }
    }

    ui.separator();
    let custom_id = ui.id().with("cool_shutdown_custom_min");
    let mut custom_val: u64 = ui.data(|d| d.get_temp(custom_id).unwrap_or(selected_mins));
    ui.horizontal(|ui| {
        ui.label(RichText::new("Altul:").size(11.5).color(TEXT_MUTED));
        ui.add(
            egui::DragValue::new(&mut custom_val)
                .range(1..=60)
                .speed(0.2)
                .suffix(" min"),
        );
        if ui.small_button("Setează").clicked() {
            choice = Some(CoolShutdownMenuChoice::SelectMinutes(custom_val.clamp(1, 60)));
            ui.close_menu();
        }
    });
    ui.data_mut(|d| d.insert_temp(custom_id, custom_val));

    ui.separator();
    if active {
        if ui
            .button(
                RichText::new(format!("Reprogramează ({selected_mins} min)"))
                    .color(ACCENT_QUIET),
            )
            .clicked()
        {
            choice = Some(CoolShutdownMenuChoice::StartNow(selected_mins));
            ui.close_menu();
        }
        if ui
            .button(RichText::new("Anulează oprirea").color(ACCENT_PERFORMANCE))
            .clicked()
        {
            choice = Some(CoolShutdownMenuChoice::Cancel);
            ui.close_menu();
        }
    } else if ui
        .button(
            RichText::new(format!("Pornește acum ({selected_mins} min)"))
                .strong()
                .color(ACCENT_QUIET),
        )
        .clicked()
    {
        choice = Some(CoolShutdownMenuChoice::StartNow(selected_mins));
        ui.close_menu();
    }

    choice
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
    page_header(
        ui,
        "Ventilatoare & Curbe",
        "Inspectează curbele reale din BIOS pentru fiecare mod sau personalizează curba în Custom Mode",
    );

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // 1. Live Fan & Thermal Strip (Row 1) + Fan Speed & Cool Shutdown Controls (Row 2)
    // Kept on two clean rows so controls can never overlap the telemetry chips at any window width.
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            metric_chip(
                ui,
                "Fan 1",
                &format!("{} RPM", telemetry.latest.fan1_rpm),
                ACCENT_QUIET,
            );
            metric_chip(
                ui,
                "Fan 2",
                &format!("{} RPM", telemetry.latest.fan2_rpm),
                ACCENT_QUIET,
            );
            metric_chip(
                ui,
                "CPU",
                &format!("{} °C", telemetry.latest.cpu_temp_c),
                ACCENT_WARN,
            );
            metric_chip(
                ui,
                "GPU",
                &format!("{} °C", telemetry.latest.gpu_temp_c),
                ACCENT_CUSTOM,
            );
            if let Some(ssd_temp) = telemetry.latest.disk.temp_c {
                metric_chip(ui, "SSD", &format!("{ssd_temp} °C"), ACCENT_OK);
            }
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            let fs = hw.gamezone_state.fan_full_speed;
            let enabled = on_ac || fs;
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
            let label = if fs {
                "Full Speed (100%)"
            } else if !on_ac {
                "Full Speed (Necesită AC)"
            } else {
                "Full Speed"
            };
            ui.label(
                RichText::new(label)
                    .size(12.5)
                    .strong()
                    .color(if fs {
                        ACCENT_PERFORMANCE
                    } else if enabled {
                        TEXT_PRIMARY
                    } else {
                        TEXT_DISABLED
                    }),
            );
            if toggle_switch(ui, fs, enabled).clicked() && enabled {
                actions.push(FanUiAction::SetFullSpeed(!fs));
            }

            // Optional GameZone SetFanCooling boost (if BIOS reports IsSupportFanCooling)
            if hw.gamezone_caps.fan_cooling_supported {
                ui.add_space(12.0);
                let boost = hw.gamezone_state.fan_cooling_boost;
                let b_enabled = on_ac || boost;
                ui.label(
                    RichText::new("Max Boost (BIOS)")
                        .size(12.0)
                        .color(if boost {
                            ACCENT_PERFORMANCE
                        } else if b_enabled {
                            TEXT_MUTED
                        } else {
                            TEXT_DISABLED
                        }),
                );
                let sw = toggle_switch(ui, boost, b_enabled).on_hover_text(
                    "LENOVO_GAMEZONE_DATA::SetFanCooling — mod hardware de răcire maximă / degajare praf (independent de 0x04020000)",
                );
                if sw.clicked() && b_enabled {
                    actions.push(FanUiAction::SetFanCoolingBoost(!boost));
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let cool_mins = config.ui.cool_shutdown_minutes_clamped();
                let cool_btn_label = if cool_shutdown_active {
                    "Anulează Cool Shutdown".to_string()
                } else {
                    format!("Cool Shutdown ({cool_mins}m)")
                };
                let cool_btn = icon_button(
                    ui,
                    IconKind::Snowflake,
                    &cool_btn_label,
                    Some(if cool_shutdown_active {
                        ACCENT_PERFORMANCE
                    } else {
                        ACCENT_QUIET
                    }),
                    true,
                )
                .on_hover_text(format!(
                    "Pornește ventilatoarele la turație maximă și oprește Windows automat după {cool_mins} min.\nClick-dreapta pentru a selecta alt interval."
                ));
                if cool_btn.clicked() {
                    actions.push(FanUiAction::ToggleCoolShutdown);
                }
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
            });
        });
    });

    ui.add_space(10.0);

    // 2. Curve Viewer (BIOS per-mode) & Custom Mode Draggable Editor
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
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Curbă Ventilatoare — {}", viewed_mode.label()))
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );

            if active_mode == Some(*viewed_mode) {
                status_badge(ui, "Mod Activ", curve_accent);
            }

            if is_custom_view {
                if !on_ac {
                    status_badge(ui, "Aplicarea necesită AC", ACCENT_WARN);
                } else if active_mode != Some(PowerMode::Custom) {
                    status_badge(ui, "Comută automat în Custom Mode", ACCENT_WARN);
                }
            } else {
                status_badge(ui, "BIOS Read-Only", TEXT_MUTED);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                well_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for mode in [
                            PowerMode::Quiet,
                            PowerMode::Balanced,
                            PowerMode::Performance,
                            PowerMode::Custom,
                        ] {
                            let selected = *viewed_mode == mode;
                            if segmented_button(ui, mode.label(), selected, mode_color(mode))
                                .clicked()
                            {
                                *viewed_mode = mode;
                            }
                        }
                    });
                });
            });
        });

        ui.add_space(3.0);
        if is_custom_view {
            ui.label(
                RichText::new(
                    "Trage orice punct vertical (trepte BIOS 1..10, 0–5200 RPM). Validare automată: curbă crescătoare + protecție termică la 97–100 °C.",
                )
                .size(11.5)
                .color(TEXT_MUTED),
            );
        } else {
            ui.label(
                RichText::new(format!(
                    "Curba reală citită din firmware-ul BIOS pentru modul {}. Firmware-ul Lenovo permite editarea curbei doar în Custom Mode.",
                    viewed_mode.label()
                ))
                .size(11.5)
                .color(TEXT_MUTED),
            );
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

        let displayed_curve: &FanCurve = bios_preview.as_ref().unwrap_or(custom_curve);

        // Numeric table readout of all 10 points (Consolas tabular alignment)
        egui::Grid::new("fan_table_grid")
            .striped(true)
            .spacing([14.0, 5.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Treaptă").size(11.5).strong().color(TEXT_MUTED));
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
                for t in displayed_curve.cpu_temps {
                    ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                }
                ui.end_row();

                ui.label(RichText::new("GPU (°C)").size(11.5).color(ACCENT_CUSTOM));
                for t in displayed_curve.gpu_temps {
                    ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                }
                ui.end_row();

                ui.label(RichText::new("IC / VRM (°C)").size(11.5).color(ACCENT_OK));
                for t in displayed_curve.ic_temps {
                    ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                }
                ui.end_row();

                ui.label(
                    RichText::new("Țintă RPM")
                        .size(11.5)
                        .strong()
                        .color(curve_accent),
                );
                for rpm in displayed_curve.rpm_points {
                    ui.label(
                        RichText::new(format!("{rpm:4}"))
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    );
                }
                ui.end_row();
            });

        ui.add_space(6.0);
        ui.label(
            RichText::new(format!(
                "Valori citite direct din tabela BIOS LENOVO_FAN_TABLE_DATA. EC-ul folosește cel mai cald dintre cei 3 senzori (CPU, GPU, IC/VRM) — ex. când IC/VRM depășește {} °C, ventilatoarele urcă în treapta #2 ({} RPM).",
                displayed_curve.ic_temps[0], displayed_curve.rpm_points[1]
            ))
            .size(11.0)
            .color(TEXT_MUTED),
        );

        ui.add_space(12.0);

        if let Some(ref ro_curve) = bios_preview {
            // Read-only BIOS mode footer: offer 1-click copy into Custom editor (fan curve + BIOS limits)
            ui.horizontal_wrapped(|ui| {
                if icon_button(
                    ui,
                    IconKind::Copy,
                    &format!("Copiază '{}' ca bază în Custom", viewed_mode.label()),
                    Some(ACCENT_CUSTOM),
                    true,
                )
                .on_hover_text(format!(
                    "Copiază atât curba de ventilatoare cât și limitele de putere BIOS din '{}' în editorul Custom Mode.",
                    viewed_mode.label()
                ))
                .clicked()
                {
                    let src_mode = *viewed_mode;
                    custom_curve.rpm_points = ro_curve.rpm_points;
                    custom_curve.sanitize_after_drag(9);
                    actions.push(FanUiAction::LoadBiosModePreset(src_mode));
                    *viewed_mode = PowerMode::Custom;
                }
                if icon_button(ui, IconKind::Sliders, "Deschide Editor Custom", None, true)
                    .clicked()
                {
                    *viewed_mode = PowerMode::Custom;
                }
            });
        } else {
            // Custom Mode Action Bar + BIOS Mode Loader + Saved Presets
            ui.horizontal_wrapped(|ui| {
                if icon_button(
                    ui,
                    IconKind::Check,
                    "Aplică Curba în Custom Mode",
                    Some(ACCENT_CUSTOM),
                    on_ac,
                )
                .clicked()
                {
                    actions.push(FanUiAction::ApplyCurve(custom_curve.clone()));
                }

                if icon_button(ui, IconKind::Reset, "Reset Default BIOS", None, on_ac).clicked() {
                    actions.push(FanUiAction::ResetToBiosDefault);
                }

                if active_mode == Some(PowerMode::Custom)
                    && icon_button(
                        ui,
                        IconKind::Sliders,
                        "Limite Putere & Profiluri",
                        Some(ACCENT_CUSTOM),
                        true,
                    )
                    .on_hover_text(
                        "Deschide editorul de limite putere, preseturi BIOS și profiluri salvate pentru Custom Mode.",
                    )
                    .clicked()
                {
                    actions.push(FanUiAction::OpenCustomLimitsEditor);
                }

                ui.separator();
                ui.label(RichText::new("Bază BIOS:").size(12.0).color(TEXT_MUTED));
                for mode in [PowerMode::Quiet, PowerMode::Balanced, PowerMode::Performance] {
                    if icon_button(ui, IconKind::Copy, mode.label(), Some(mode_color(mode)), true)
                        .on_hover_text(format!(
                            "Încarcă în Custom Mode curba de ventilatoare și limitele BIOS din '{}'.",
                            mode.label()
                        ))
                        .clicked()
                    {
                        actions.push(FanUiAction::LoadBiosModePreset(mode));
                    }
                }
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Profiluri salvate:").size(12.0).color(TEXT_MUTED));
                for preset in &config.custom_presets {
                    let is_active = config
                        .active_preset
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&preset.name));
                    let btn_text = if is_active {
                        RichText::new(&preset.name).strong().color(ACCENT_CUSTOM)
                    } else {
                        RichText::new(&preset.name).color(TEXT_PRIMARY)
                    };
                    if ui
                        .button(btn_text)
                        .on_hover_text(
                            "Încarcă curba de ventilatoare (și limitele de putere salvate, dacă există) din acest profil.",
                        )
                        .clicked()
                    {
                        actions.push(FanUiAction::LoadSavedPreset {
                            name: preset.name.clone(),
                        });
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("×").size(11.5).color(ACCENT_PERFORMANCE),
                            )
                            .frame(false),
                        )
                        .on_hover_text(format!("Șterge profilul '{}'", preset.name))
                        .clicked()
                    {
                        actions.push(FanUiAction::DeleteSavedPreset {
                            name: preset.name.clone(),
                        });
                    }
                }
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Salvează profil custom (curbă + limite):")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
                ui.add(
                    egui::TextEdit::singleline(new_preset_name)
                        .hint_text("ex. Gaming Silențios")
                        .desired_width(180.0),
                );
                let can_save = !new_preset_name.trim().is_empty();
                if icon_button(ui, IconKind::Save, "Salvează", Some(ACCENT_QUIET), can_save)
                    .clicked()
                {
                    actions.push(FanUiAction::SavePreset {
                        name: new_preset_name.trim().to_string(),
                        rpm: custom_curve.rpm_points,
                    });
                    new_preset_name.clear();
                }
                if let Some(ref active) = config.active_preset {
                    if icon_button(
                        ui,
                        IconKind::Check,
                        &format!("Actualizează '{active}'"),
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

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Err(err) = custom_curve.validate() {
                    draw_icon(ui, IconKind::Warning, 14.0, ACCENT_PERFORMANCE);
                    ui.label(
                        RichText::new(err.to_string())
                            .size(12.0)
                            .color(ACCENT_PERFORMANCE),
                    );
                } else {
                    draw_icon(ui, IconKind::Check, 14.0, ACCENT_OK);
                    ui.label(
                        RichText::new("Curbă validă și sigură termic.")
                            .size(12.0)
                            .color(ACCENT_OK),
                    );
                }
            });
        }
    });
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
        let lbl_cy = if label_galley.mesh_bounds.is_finite() {
            label_galley.mesh_bounds.center().y
        } else {
            label_galley.size().y * 0.5
        };
        p.galley(Pos2::new(x, (cy - lbl_cy).round()), label_galley, TEXT_MUTED);
        x += lbl_w + gap2;

        let val_cy = if value_galley.mesh_bounds.is_finite() {
            value_galley.mesh_bounds.center().y
        } else {
            value_galley.size().y * 0.5
        };
        p.galley(
            Pos2::new(x, (cy - val_cy).round()),
            value_galley,
            TEXT_PRIMARY,
        );
    }
}

fn draw_fan_curve_plot(
    ui: &mut Ui,
    curve: &mut FanCurve,
    live_cpu_temp: u32,
    accent: Color32,
    editable: bool,
) {
    let desired = Vec2::new(ui.available_width().max(420.0), 260.0);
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

    let left_pad = 54.0;
    let right_pad = 24.0;
    let top_pad = 24.0;
    let bottom_pad = 30.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + left_pad, rect.top() + top_pad),
        Pos2::new(rect.right() - right_pad, rect.bottom() - bottom_pad),
    );

    let max_rpm = curve.max_rpm.max(5200) as f32;

    // Horizontal grid lines (RPM)
    for step in 0..=5 {
        let frac = step as f32 / 5.0;
        let y = plot.bottom() - frac * plot.height();
        let rpm_val = (frac * max_rpm) as u32;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, Color32::from_rgb(24, 31, 44)),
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
            Stroke::new(1.0_f32, Color32::from_rgb(20, 26, 38)),
        );
        painter.text(
            Pos2::new(x, plot.bottom() + 14.0),
            egui::Align2::CENTER_CENTER,
            format!("{}°C", curve.cpu_temps[i]),
            FontId::monospace(10.5),
            TEXT_MUTED,
        );
    }

    // Live CPU temperature vertical indicator
    if live_cpu_temp > 0 {
        let t_min = curve.cpu_temps[0] as f32;
        let t_max = curve.cpu_temps[9].max(curve.cpu_temps[0] + 1) as f32;
        let norm_t = ((live_cpu_temp as f32 - t_min) / (t_max - t_min)).clamp(0.0, 1.0);
        let live_x = plot.left() + norm_t * plot.width();
        painter.line_segment(
            [Pos2::new(live_x, plot.top()), Pos2::new(live_x, plot.bottom())],
            Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(245, 158, 11, 180)),
        );
        let badge_x = live_x.clamp(plot.left() + 36.0, plot.right() - 36.0);
        painter.text(
            Pos2::new(badge_x, plot.top() - 10.0),
            egui::Align2::CENTER_CENTER,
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

    // Handle drag interaction only when editable (Custom Mode)
    let drag_id = ui.id().with("fan_curve_active_idx");
    let mut active_idx: Option<usize> = if editable {
        ui.data(|d| d.get_temp(drag_id))
    } else {
        None
    };

    if editable {
        if response.drag_started() || response.clicked() {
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
                ui.data_mut(|d| d.insert_temp(drag_id, active_idx));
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

        if response.drag_stopped() {
            ui.data_mut(|d| d.remove::<Option<usize>>(drag_id));
        }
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
    let focus_idx = active_idx.or(hovered_idx);

    if let Some(idx) = focus_idx {
        let p = pts[idx];
        if editable {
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
        let is_active = active_idx == Some(i);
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
            "#{} · {} RPM · CPU {}° / GPU {}° / IC {}°",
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
