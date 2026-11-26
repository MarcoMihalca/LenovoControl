use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};

use crate::automation::autostart::AutostartMode;
use crate::config::{AppConfig, PowerAutomationRule};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, page_header, section_heading, segmented_button, status_badge,
    toggle_switch, well_frame, ACCENT_OK, ACCENT_QUIET, ACCENT_WARN, BG_WELL, BORDER_SUBTLE,
    TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum AutomationUiAction {
    SaveConfig,
    SetAutostartMode(AutostartMode),
    TestRule { on_ac: bool },
    RefreshDiagnostic,
}

pub fn render_automation_tab(
    ui: &mut Ui,
    config: &mut AppConfig,
    autostart_mode: AutostartMode,
    hw: &FullHardwareSnapshot,
    diagnostic_text: &str,
    actions: &mut Vec<AutomationUiAction>,
) {
    page_header(
        ui,
        "Automatizări & Diagnostic",
        "Reguli automate la trecerea pe Baterie / Încărcător, System Tray și diagnostic BIOS",
    );

    let mut changed = false;

    // 1. App Behavior & Startup Mode
    card_frame().show(ui, |ui| {
        section_heading(ui, "Pornire & Comportament Aplicație");
        ui.add_space(6.0);

        // Unified Startup Mode (Disabled | Normal Window | Minimized to Tray) via Task Scheduler (no UAC popup)
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    RichText::new("Startup Mode (pornire automată cu Windows)")
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Task Scheduler elevat (fără UAC pop-up) — poți alege Dezactivat, Fereastră Normală sau Minimizat în Tray")
                        .size(11.0)
                        .color(TEXT_MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                well_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for mode in [
                            AutostartMode::Disabled,
                            AutostartMode::Normal,
                            AutostartMode::Minimized,
                        ] {
                            let selected = autostart_mode == mode;
                            let accent = if mode == AutostartMode::Disabled {
                                ACCENT_WARN
                            } else {
                                ACCENT_QUIET
                            };
                            if segmented_button(ui, mode.label(), selected, accent).clicked()
                                && !selected
                            {
                                config.ui.start_minimized = mode == AutostartMode::Minimized;
                                changed = true;
                                actions.push(AutomationUiAction::SetAutostartMode(mode));
                            }
                        }
                    });
                });
            });
        });

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    RichText::new("Power Mode la pornirea aplicației")
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Aplică automat un profil de putere la pornire, sau lasă Dezactivat pentru a păstra modul BIOS curent")
                        .size(11.0)
                        .color(TEXT_MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let startup_pm_lbl = config
                    .ui
                    .startup_power_mode
                    .map(PowerMode::label)
                    .unwrap_or("Dezactivat (păstrează BIOS)");
                egui::ComboBox::from_id_salt("startup_power_mode_combo")
                    .width(195.0)
                    .selected_text(startup_pm_lbl)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut config.ui.startup_power_mode,
                                None,
                                "Dezactivat (păstrează BIOS)",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        for mode in [
                            PowerMode::Quiet,
                            PowerMode::Balanced,
                            PowerMode::Performance,
                            PowerMode::Custom,
                        ] {
                            if ui
                                .selectable_value(
                                    &mut config.ui.startup_power_mode,
                                    Some(mode),
                                    mode.label(),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });
        });

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        if setting_toggle_row(
            ui,
            "Minimizează în System Tray la închiderea ferestrei (X)",
            "Păstrează telemetria, Fn+Q și regulile AC/DC active în fundal",
            config.ui.close_to_tray,
        ) {
            config.ui.close_to_tray = !config.ui.close_to_tray;
            changed = true;
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        if setting_toggle_row(
            ui,
            "Activează automatizările AC / Baterie",
            "Aplică profilurile de mai jos la conectarea sau deconectarea încărcătorului",
            config.automation.enabled,
        ) {
            config.automation.enabled = !config.automation.enabled;
            changed = true;
        }
    });

    ui.add_space(10.0);

    // 2. AC vs Battery Rule Editors (2 columns)
    ui.columns(2, |cols| {
        card_frame().show(&mut cols[0], |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Battery, 15.0, ACCENT_WARN);
                ui.label(
                    RichText::new("Pe Baterie (DC)")
                        .size(13.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Testează acum").clicked() {
                        actions.push(AutomationUiAction::TestRule { on_ac: false });
                    }
                });
            });
            ui.add_space(8.0);
            if edit_power_rule(
                ui,
                "dc",
                &mut config.automation.on_battery,
                &hw.display.supported_rates,
            ) {
                changed = true;
            }
        });

        card_frame().show(&mut cols[1], |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Bolt, 15.0, ACCENT_OK);
                ui.label(
                    RichText::new("Pe Încărcător (AC)")
                        .size(13.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Testează acum").clicked() {
                        actions.push(AutomationUiAction::TestRule { on_ac: true });
                    }
                });
            });
            ui.add_space(8.0);
            if edit_power_rule(
                ui,
                "ac",
                &mut config.automation.on_ac,
                &hw.display.supported_rates,
            ) {
                changed = true;
            }
        });
    });

    if changed {
        actions.push(AutomationUiAction::SaveConfig);
    }

    ui.add_space(10.0);

    // 3. Hardware Diagnostic Panel
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
            ui.label(
                RichText::new("Diagnostic Hardware & BIOS")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            if hw.is_elevated {
                status_badge(ui, "Administrator", ACCENT_OK);
            } else {
                status_badge(ui, "Ne-elevat", ACCENT_WARN);
            }
            status_badge(
                ui,
                &format!("{} limite BIOS", hw.power_limits.len()),
                ACCENT_QUIET,
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, IconKind::Refresh, "Reîncarcă", None, true).clicked() {
                    actions.push(AutomationUiAction::RefreshDiagnostic);
                }
                if icon_button(ui, IconKind::Copy, "Copiază Raport", None, true).clicked() {
                    ui.ctx().copy_text(diagnostic_text.to_string());
                }
            });
        });

        ui.add_space(8.0);
        Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("diag_scroll")
                    .max_height(210.0)
                    .show(ui, |ui| {
                        let mut text = diagnostic_text.to_string();
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .frame(false)
                                .desired_width(f32::INFINITY)
                                .interactive(false),
                        );
                    });
            });
    });
}

fn setting_toggle_row(ui: &mut Ui, title: &str, subtitle: &str, value: bool) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(title).size(12.5).color(TEXT_PRIMARY));
            ui.label(RichText::new(subtitle).size(11.0).color(TEXT_MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if toggle_switch(ui, value, true).clicked() {
                clicked = true;
            }
        });
    });
    clicked
}

fn edit_power_rule(
    ui: &mut Ui,
    id_salt: &str,
    rule: &mut PowerAutomationRule,
    supported_rates: &[u32],
) -> bool {
    let mut changed = false;

    ui.horizontal(|ui| {
        ui.label(RichText::new("Regulă activă").size(12.5).color(TEXT_PRIMARY));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if toggle_switch(ui, rule.enabled, true).clicked() {
                rule.enabled = !rule.enabled;
                changed = true;
            }
        });
    });

    ui.add_space(6.0);

    ui.add_enabled_ui(rule.enabled, |ui| {
        egui::Grid::new(("rule_grid", id_salt))
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                // Power Mode
                ui.label(RichText::new("Power Mode").size(12.0).color(TEXT_MUTED));
                let current_label = rule
                    .power_mode
                    .map(PowerMode::label)
                    .unwrap_or("Neschimbat");
                egui::ComboBox::from_id_salt((id_salt, "pm"))
                    .width(150.0)
                    .selected_text(current_label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(&mut rule.power_mode, None, "Neschimbat")
                            .changed()
                        {
                            changed = true;
                        }
                        for mode in [
                            PowerMode::Quiet,
                            PowerMode::Balanced,
                            PowerMode::Performance,
                            PowerMode::Custom,
                        ] {
                            if ui
                                .selectable_value(&mut rule.power_mode, Some(mode), mode.label())
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();

                // Refresh rate
                ui.label(RichText::new("Refresh Rate").size(12.0).color(TEXT_MUTED));
                let hz_label = rule
                    .refresh_rate_hz
                    .map(|hz| format!("{hz} Hz"))
                    .unwrap_or_else(|| "Neschimbat".into());
                egui::ComboBox::from_id_salt((id_salt, "hz"))
                    .width(150.0)
                    .selected_text(hz_label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(&mut rule.refresh_rate_hz, None, "Neschimbat")
                            .changed()
                        {
                            changed = true;
                        }
                        let rates: Vec<u32> = if supported_rates.is_empty() {
                            vec![60, 144]
                        } else {
                            supported_rates.to_vec()
                        };
                        for hz in rates {
                            if ui
                                .selectable_value(
                                    &mut rule.refresh_rate_hz,
                                    Some(hz),
                                    format!("{hz} Hz"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();

                // Overdrive Ecran (LCD pixel response time)
                ui.label(RichText::new("Overdrive Ecran").size(12.0).color(TEXT_MUTED))
                    .on_hover_text("Reduce timpul de răspuns al ecranului LCD (mai puțin ghosting în jocuri).");
                let od_label = match rule.overdrive {
                    None => "Neschimbat",
                    Some(true) => "Pornit",
                    Some(false) => "Oprit",
                };
                egui::ComboBox::from_id_salt((id_salt, "od"))
                    .width(150.0)
                    .selected_text(od_label)
                    .show_ui(ui, |ui| {
                        for (val, lbl) in [
                            (None, "Neschimbat"),
                            (Some(true), "Pornit"),
                            (Some(false), "Oprit"),
                        ] {
                            if ui.selectable_value(&mut rule.overdrive, val, lbl).changed() {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();

                // Keyboard brightness
                ui.label(RichText::new("Lumină Tastatură").size(12.0).color(TEXT_MUTED));
                let kb_label = match rule.keyboard_brightness {
                    None => "Neschimbat",
                    Some(0) => "Off",
                    Some(1) => "Low",
                    Some(_) => "High",
                };
                egui::ComboBox::from_id_salt((id_salt, "kb"))
                    .width(150.0)
                    .selected_text(kb_label)
                    .show_ui(ui, |ui| {
                        for (val, lbl) in [
                            (None, "Neschimbat"),
                            (Some(0), "Off"),
                            (Some(1), "Low"),
                            (Some(2), "High"),
                        ] {
                            if ui
                                .selectable_value(&mut rule.keyboard_brightness, val, lbl)
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.end_row();
            });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Oprește Full Speed automat")
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if toggle_switch(ui, rule.disable_full_speed, rule.enabled).clicked() {
                    rule.disable_full_speed = !rule.disable_full_speed;
                    changed = true;
                }
            });
        });
    });

    changed
}
