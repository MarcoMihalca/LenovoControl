use egui::{Color32, RichText, Ui, Vec2};

use crate::config::{AppConfig, PowerAutomationRule};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::tr;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, page_header, section_heading, setting_toggle_row, status_badge,
    strong_text, toggle_switch_labeled, ACCENT_OK, ACCENT_QUIET, ACCENT_WARN, TEXT_DISABLED,
    TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum AutomationUiAction {
    SaveConfig,
    TestRule { on_ac: bool },
}

pub fn render_automation_tab(
    ui: &mut Ui,
    config: &mut AppConfig,
    hw: &FullHardwareSnapshot,
    scroll_to_dc_rule: bool,
    actions: &mut Vec<AutomationUiAction>,
) {
    page_header(
        ui,
        tr("Automation", "Automatizări"),
        tr(
            "Automatic rules applied when switching between Battery and Charger",
            "Reguli automate aplicate la trecerea între Baterie și Încărcător",
        ),
    );

    let mut changed = false;

    // 1. Master Automation Controls
    card_frame().show(ui, |ui| {
        section_heading(
            ui,
            tr("Automation Rules", "Reguli de Automatizare"),
        );
        ui.add_space(6.0);

        if setting_toggle_row(
            ui,
            tr(
                "Enable AC / Battery automation",
                "Activează automatizările AC / Baterie",
            ),
            tr(
                "Applies the profiles below when connecting or disconnecting the charger, including while minimized to tray",
                "Aplică profilurile de mai jos la conectarea sau deconectarea încărcătorului, inclusiv când aplicația este în tray",
            ),
            config.automation.enabled,
            true,
            None,
        ) {
            config.automation.enabled = !config.automation.enabled;
            changed = true;
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        if setting_toggle_row(
            ui,
            tr(
                "Apply AC / Battery rule on startup",
                "Aplică regula AC / Baterie la pornirea aplicației",
            ),
            tr(
                "Automatically syncs the matching profile (e.g. Quiet on battery / Balanced on AC) right at startup without waiting for a charger change",
                "Sincronizează automat profilul (ex. Quiet pe baterie / Balanced pe AC) imediat la pornire, fără să aștepte schimbarea încărcătorului",
            ),
            config.automation.run_on_startup,
            config.automation.enabled,
            Some(tr(
                "Enable AC / Battery automation above first.",
                "Activează mai întâi automatizările AC / Baterie de mai sus.",
            )),
        ) {
            config.automation.run_on_startup = !config.automation.run_on_startup;
            changed = true;
        }
    });

    ui.add_space(10.0);

    // 2. AC vs Battery Rule Editors (2 columns, or stacked below 680px to prevent combo overflow)
    let global_enabled = config.automation.enabled;
    let dc_title = tr("On Battery (DC)", "Pe Baterie (DC)");
    let ac_title = tr("On Charger (AC)", "Pe Încărcător (AC)");
    if ui.available_width() < 680.0 {
        if render_rule_card(
            ui,
            "dc",
            IconKind::Battery,
            ACCENT_WARN,
            dc_title,
            global_enabled,
            &mut config.automation.on_battery,
            hw,
            false,
            scroll_to_dc_rule,
            actions,
        ) {
            changed = true;
        }
        ui.add_space(10.0);
        if render_rule_card(
            ui,
            "ac",
            IconKind::Bolt,
            ACCENT_OK,
            ac_title,
            global_enabled,
            &mut config.automation.on_ac,
            hw,
            true,
            false,
            actions,
        ) {
            changed = true;
        }
    } else {
        ui.columns(2, |cols| {
            if render_rule_card(
                &mut cols[0],
                "dc",
                IconKind::Battery,
                ACCENT_WARN,
                dc_title,
                global_enabled,
                &mut config.automation.on_battery,
                hw,
                false,
                scroll_to_dc_rule,
                actions,
            ) {
                changed = true;
            }
            if render_rule_card(
                &mut cols[1],
                "ac",
                IconKind::Bolt,
                ACCENT_OK,
                ac_title,
                global_enabled,
                &mut config.automation.on_ac,
                hw,
                true,
                false,
                actions,
            ) {
                changed = true;
            }
        });
    }

    if changed {
        actions.push(AutomationUiAction::SaveConfig);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_rule_card(
    ui: &mut Ui,
    id_salt: &str,
    icon: IconKind,
    icon_accent: Color32,
    title: &str,
    global_enabled: bool,
    rule: &mut PowerAutomationRule,
    hw: &FullHardwareSnapshot,
    on_ac: bool,
    scroll_into_view: bool,
    actions: &mut Vec<AutomationUiAction>,
) -> bool {
    let mut changed = false;
    let card_resp = card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(
                ui,
                icon,
                15.0,
                if global_enabled {
                    icon_accent
                } else {
                    TEXT_MUTED
                },
            );
            ui.label(strong_text(
                title,
                13.5,
                if global_enabled {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                },
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !global_enabled {
                    status_badge(ui, tr("Disabled globally", "Oprit global"), ACCENT_WARN);
                } else if !rule.enabled {
                    status_badge(ui, tr("Disabled", "Oprit"), TEXT_MUTED);
                } else if on_ac == hw.on_ac {
                    status_badge(ui, tr("Active · Current", "Activ · Curent"), ACCENT_OK);
                } else {
                    status_badge(ui, tr("Armed", "Armat"), ACCENT_QUIET);
                }
            });
        });

        ui.add_space(8.0);

        ui.add_enabled_ui(global_enabled, |ui| {
            if edit_power_rule(ui, id_salt, rule, hw, global_enabled, on_ac) {
                changed = true;
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            let can_test = global_enabled && rule.enabled;
            let disabled_tip = if !global_enabled {
                tr(
                    "Enable AC / Battery automation above to test this rule.",
                    "Activează mai întâi automatizările AC / Baterie de sus pentru a testa regula.",
                )
            } else {
                tr(
                    "Enable this rule first to test it.",
                    "Activează mai întâi această regulă pentru a o testa.",
                )
            };
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let resp = icon_button(
                        ui,
                        IconKind::Bolt,
                        tr("Test now", "Testează acum"),
                        if can_test { Some(ACCENT_QUIET) } else { None },
                        can_test,
                    )
                    .on_disabled_hover_text(disabled_tip)
                    .on_hover_text(tr(
                        "Immediately apply the settings in this rule.",
                        "Aplică imediat setările din această regulă.",
                    ));
                    if can_test && resp.clicked() {
                        actions.push(AutomationUiAction::TestRule { on_ac });
                    }
                });
            });
        });
    });
    if scroll_into_view {
        card_resp.response.scroll_to_me(Some(egui::Align::TOP));
    }
    changed
}

fn edit_power_rule(
    ui: &mut Ui,
    id_salt: &str,
    rule: &mut PowerAutomationRule,
    hw: &FullHardwareSnapshot,
    global_enabled: bool,
    is_ac: bool,
) -> bool {
    let mut changed = false;
    let supported_rates = &hw.display.supported_rates;
    let smart_fan_ok = hw.gamezone_caps.smart_fan_supported;
    let od_ok = hw.gamezone_caps.overdrive_supported;
    let kb_ok = hw.keyboard_backlight.supported;
    let fs_ok = hw.capabilities.has_other_method || hw.gamezone_caps.fan_cooling_supported;
    let card_w = ui.available_width();
    let combo_w = (card_w * 0.45).clamp(100.0, 175.0);
    let unchanged_lbl = tr("Unchanged", "Neschimbat");
    let unavail_lbl = tr("Unavailable", "Indisponibil");

    let rule_enabled_lbl = tr("Rule enabled", "Regulă activă");
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(rule_enabled_lbl)
                .size(12.5)
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let sw = toggle_switch_labeled(ui, rule_enabled_lbl, rule.enabled, global_enabled)
                .on_disabled_hover_text(tr(
                    "Enable AC / Battery automation above to edit this rule.",
                    "Activează mai întâi automatizările AC / Baterie de sus pentru a edita regula.",
                ));
            if sw.clicked() && global_enabled {
                rule.enabled = !rule.enabled;
                changed = true;
            }
        });
    });

    ui.add_space(6.0);

    let fields_enabled = global_enabled && rule.enabled;
    ui.add_enabled_ui(rule.enabled, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        // Power Mode (omit AC-only Performance/Custom on DC battery rules)
        let allowed_modes: &[PowerMode] = if is_ac {
            &[
                PowerMode::Quiet,
                PowerMode::Balanced,
                PowerMode::Performance,
                PowerMode::Custom,
            ]
        } else {
            &[PowerMode::Quiet, PowerMode::Balanced]
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr("Power Mode", "Mod de Putere"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(smart_fan_ok, |ui| {
                    let current_label = if !smart_fan_ok {
                        unavail_lbl
                    } else {
                        rule.power_mode.map(PowerMode::label).unwrap_or(unchanged_lbl)
                    };
                    egui::ComboBox::from_id_salt((id_salt, "pm"))
                        .width(combo_w)
                        .selected_text(current_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(&mut rule.power_mode, None, unchanged_lbl)
                                .changed()
                            {
                                changed = true;
                            }
                            for &mode in allowed_modes {
                                if ui
                                    .selectable_value(&mut rule.power_mode, Some(mode), mode.label())
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        })
                        .response
                        .on_disabled_hover_text(if !smart_fan_ok {
                            tr(
                                "Power Mode control is not reported as supported by BIOS.",
                                "Controlul modului de putere nu este raportat ca suportat de BIOS.",
                            )
                        } else {
                            tr(
                                "Enable this rule to edit Power Mode.",
                                "Activează această regulă pentru a edita Modul de Putere.",
                            )
                        });
                });
            });
        });

        // Refresh Rate
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr("Refresh Rate", "Rată de Refresh"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if supported_rates.is_empty() {
                    let resp = ui
                        .add_enabled(
                            false,
                            egui::Button::new(RichText::new(unavail_lbl).size(11.5))
                                .min_size(Vec2::new(combo_w, 22.0)),
                        )
                        .on_disabled_hover_text(tr(
                            "Display refresh rates could not be detected.",
                            "Ratele de refresh ale ecranului nu au putut fi detectate.",
                        ));
                    let _ = resp;
                } else {
                    let hz_label = rule
                        .refresh_rate_hz
                        .map(|hz| format!("{hz} Hz"))
                        .unwrap_or_else(|| unchanged_lbl.into());
                    egui::ComboBox::from_id_salt((id_salt, "hz"))
                        .width(combo_w)
                        .selected_text(hz_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(&mut rule.refresh_rate_hz, None, unchanged_lbl)
                                .changed()
                            {
                                changed = true;
                            }
                            for &hz in supported_rates {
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
                }
            });
        });

        // Screen Overdrive (LCD pixel response time)
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr("Screen Overdrive", "Overdrive Ecran"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            )
            .on_hover_text(tr(
                "Reduces LCD pixel response time (less ghosting in games).",
                "Reduce timpul de răspuns al ecranului LCD (mai puțin ghosting în jocuri).",
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(od_ok, |ui| {
                    let on_lbl = tr("On", "Pornit");
                    let off_lbl = tr("Off", "Oprit");
                    let od_label = if !od_ok {
                        unavail_lbl
                    } else {
                        match rule.overdrive {
                            None => unchanged_lbl,
                            Some(true) => on_lbl,
                            Some(false) => off_lbl,
                        }
                    };
                    egui::ComboBox::from_id_salt((id_salt, "od"))
                        .width(combo_w)
                        .selected_text(od_label)
                        .show_ui(ui, |ui| {
                            for (val, lbl) in [
                                (None, unchanged_lbl),
                                (Some(true), on_lbl),
                                (Some(false), off_lbl),
                            ] {
                                if ui.selectable_value(&mut rule.overdrive, val, lbl).changed() {
                                    changed = true;
                                }
                            }
                        });
                });
            });
        });

        // Keyboard Backlight
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr("Keyboard Backlight", "Iluminare Tastatură"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(kb_ok, |ui| {
                    let kb_label = if !kb_ok {
                        unavail_lbl
                    } else {
                        match rule.keyboard_brightness {
                            None => unchanged_lbl,
                            Some(level) => WhiteKeyboardBacklight::from_level_index(level).label(),
                        }
                    };
                    egui::ComboBox::from_id_salt((id_salt, "kb"))
                        .width(combo_w)
                        .selected_text(kb_label)
                        .show_ui(ui, |ui| {
                            for (val, lbl) in [
                                (None, unchanged_lbl),
                                (Some(0), WhiteKeyboardBacklight::Off.label()),
                                (Some(1), WhiteKeyboardBacklight::Low.label()),
                                (Some(2), WhiteKeyboardBacklight::High.label()),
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
            });
        });

        ui.add_space(2.0);
        let toggle_label_w = (card_w - 40.0 - 12.0).max(120.0);
        let fs_fields_enabled = fields_enabled && fs_ok;
        let fs_rule_lbl = tr("Auto-disable Full Speed", "Oprește Full Speed automat");
        let fs_disabled_tip = if !fs_ok {
            tr(
                "Unavailable: BIOS does not expose Full Speed control on this laptop.",
                "Indisponibil: BIOS-ul nu expune controlul Full Speed pe acest laptop.",
            )
        } else if !global_enabled {
            tr(
                "Enable AC / Battery automation above first.",
                "Activează mai întâi automatizările AC / Baterie de sus.",
            )
        } else {
            tr(
                "Enable this rule first.",
                "Activează mai întâi această regulă.",
            )
        };
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(toggle_label_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(toggle_label_w);
                    ui.label(
                        RichText::new(fs_rule_lbl)
                            .size(12.0)
                            .color(if fs_ok { TEXT_MUTED } else { TEXT_DISABLED }),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let sw = toggle_switch_labeled(
                    ui,
                    fs_rule_lbl,
                    rule.disable_full_speed,
                    fs_fields_enabled,
                )
                .on_disabled_hover_text(fs_disabled_tip);
                if sw.clicked() && fs_fields_enabled {
                    rule.disable_full_speed = !rule.disable_full_speed;
                    changed = true;
                }
            });
        });
    });

    changed
}
