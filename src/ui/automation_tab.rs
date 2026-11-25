use egui::{RichText, Ui};

use crate::config::{AppConfig, PowerAutomationRule};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::theme::{
    card_frame, pill, section_title, ACCENT_OK, ACCENT_QUIET, ACCENT_WARN, TEXT_MUTED,
};

#[derive(Debug, Clone)]
pub enum AutomationUiAction {
    SaveConfig,
    SetAutostart(bool),
    TestRule { on_ac: bool },
    RefreshDiagnostic,
}

pub fn render_automation_tab(
    ui: &mut Ui,
    config: &mut AppConfig,
    autostart_enabled: bool,
    hw: &FullHardwareSnapshot,
    diagnostic_text: &str,
    actions: &mut Vec<AutomationUiAction>,
) {
    section_title(
        ui,
        "Automatizări, Tray & Diagnostic BIOS",
        "Reguli automate la trecerea pe Baterie / Încărcător și pornire silențioasă cu Windows",
    );

    let mut changed = false;

    // 1. App Behavior & Autostart
    card_frame().show(ui, |ui| {
        ui.label(RichText::new("Pornire & Comportament Aplicație").strong());
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            let mut auto_flag = autostart_enabled;
            if ui
                .checkbox(
                    &mut auto_flag,
                    "Pornește automat cu Windows minimizat în System Tray (Task Scheduler, fără UAC pop-up)",
                )
                .changed()
            {
                actions.push(AutomationUiAction::SetAutostart(auto_flag));
            }
        });

        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(
                    &mut config.ui.close_to_tray,
                    "Minimizează în System Tray la închiderea ferestrei (X)",
                )
                .changed()
            {
                changed = true;
            }
            if ui
                .checkbox(
                    &mut config.automation.enabled,
                    "Activează automatizările AC / Baterie",
                )
                .changed()
            {
                changed = true;
            }
        });
    });

    ui.add_space(10.0);

    // 2. AC vs Battery Rule Editors (2 columns)
    ui.columns(2, |cols| {
        card_frame().show(&mut cols[0], |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔋 Când trec Pe Baterie (DC)").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Testează acum").clicked() {
                        actions.push(AutomationUiAction::TestRule { on_ac: false });
                    }
                });
            });
            ui.add_space(4.0);
            if edit_power_rule(ui, "dc", &mut config.automation.on_battery, &hw.display.supported_rates) {
                changed = true;
            }
        });

        card_frame().show(&mut cols[1], |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("🔌 Când conectez Încărcătorul (AC)").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Testează acum").clicked() {
                        actions.push(AutomationUiAction::TestRule { on_ac: true });
                    }
                });
            });
            ui.add_space(4.0);
            if edit_power_rule(ui, "ac", &mut config.automation.on_ac, &hw.display.supported_rates) {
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
        ui.horizontal(|ui| {
            ui.label(RichText::new("Diagnostic Hardware & BIOS (Read-Only)").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("↻ Reîncarcă Diagnostic").clicked() {
                    actions.push(AutomationUiAction::RefreshDiagnostic);
                }
                if ui.button("📋 Copiază Raport").clicked() {
                    ui.ctx().copy_text(diagnostic_text.to_string());
                }
                if hw.is_elevated {
                    pill(ui, "Administrator", ACCENT_OK);
                } else {
                    pill(ui, "Ne-elevat", ACCENT_WARN);
                }
                pill(
                    ui,
                    &format!("{} limite BIOS", hw.power_limits.len()),
                    ACCENT_QUIET,
                );
            });
        });

        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("diag_scroll")
            .max_height(210.0)
            .show(ui, |ui| {
                let mut text = diagnostic_text.to_string();
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .interactive(false),
                );
            });
    });
}

fn edit_power_rule(
    ui: &mut Ui,
    id_salt: &str,
    rule: &mut PowerAutomationRule,
    supported_rates: &[u32],
) -> bool {
    let mut changed = false;

    if ui.checkbox(&mut rule.enabled, "Regulă activă").changed() {
        changed = true;
    }

    ui.add_enabled_ui(rule.enabled, |ui| {
        // Power Mode combo
        ui.horizontal(|ui| {
            ui.label(RichText::new("Power Mode:").color(TEXT_MUTED));
            let current_label = rule
                .power_mode
                .map(PowerMode::label)
                .unwrap_or("Neschimbat");
            egui::ComboBox::from_id_salt((id_salt, "pm"))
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
        });

        // Refresh rate combo
        ui.horizontal(|ui| {
            ui.label(RichText::new("Refresh Rate:").color(TEXT_MUTED));
            let hz_label = rule
                .refresh_rate_hz
                .map(|hz| format!("{hz} Hz"))
                .unwrap_or_else(|| "Neschimbat".into());
            egui::ComboBox::from_id_salt((id_salt, "hz"))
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
        });

        // Overdrive combo
        ui.horizontal(|ui| {
            ui.label(RichText::new("Panel Overdrive:").color(TEXT_MUTED));
            let od_label = match rule.overdrive {
                None => "Neschimbat",
                Some(true) => "Pornit",
                Some(false) => "Oprit",
            };
            egui::ComboBox::from_id_salt((id_salt, "od"))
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
        });

        // Keyboard brightness combo
        ui.horizontal(|ui| {
            ui.label(RichText::new("Lumină Tastatură:").color(TEXT_MUTED));
            let kb_label = match rule.keyboard_brightness {
                None => "Neschimbat".into(),
                Some(0) => "Oprit".into(),
                Some(n) => format!("Nivel {n}"),
            };
            egui::ComboBox::from_id_salt((id_salt, "kb"))
                .selected_text(kb_label)
                .show_ui(ui, |ui| {
                    for (val, lbl) in [
                        (None, "Neschimbat"),
                        (Some(0), "Oprit"),
                        (Some(1), "Nivel 1"),
                        (Some(2), "Nivel 2"),
                    ] {
                        if ui
                            .selectable_value(&mut rule.keyboard_brightness, val, lbl)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
        });

        if ui
            .checkbox(&mut rule.disable_full_speed, "Oprește Full Speed automat")
            .changed()
        {
            changed = true;
        }
    });

    changed
}
