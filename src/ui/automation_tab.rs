use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

use crate::automation::autostart::AutostartMode;
use crate::config::{AppConfig, PowerAutomationRule};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, Language};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, page_header, section_heading, segmented_button, status_badge,
    strong_text, toggle_switch, well_frame, ACCENT_OK, ACCENT_QUIET, ACCENT_WARN, BG_WELL,
    BORDER_SUBTLE, TEXT_DISABLED, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::updater::{UpdateState, CURRENT_VERSION};

#[derive(Debug, Clone)]
pub enum AutomationUiAction {
    SaveConfig,
    SetLanguage(Language),
    SetAutostartMode(AutostartMode),
    TestRule { on_ac: bool },
    RefreshDiagnostic,
    NotifyCopied,
    CheckForUpdates,
    OpenReleaseUrl(String),
}

#[allow(clippy::too_many_arguments)]
pub fn render_automation_tab(
    ui: &mut Ui,
    config: &mut AppConfig,
    autostart_mode: AutostartMode,
    hw: &FullHardwareSnapshot,
    diagnostic_text: &str,
    update_state: &UpdateState,
    scroll_to_dc_rule: bool,
    actions: &mut Vec<AutomationUiAction>,
) {
    page_header(
        ui,
        tr("Automation & Diagnostics", "Automatizări & Diagnostic"),
        tr(
            "Automatic rules on Battery / Charger switch, System Tray, and BIOS diagnostics",
            "Reguli automate la trecerea pe Baterie / Încărcător, System Tray și diagnostic BIOS",
        ),
    );

    let mut changed = false;

    // 1. App Behavior & Startup Mode
    card_frame().show(ui, |ui| {
        section_heading(
            ui,
            tr("Startup & App Behavior", "Pornire & Comportament Aplicație"),
        );
        ui.add_space(6.0);

        // Language selector
        let lang_right_w = 180.0_f32;
        let lang_label_w = (ui.available_width() - lang_right_w - 16.0).max(160.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(lang_label_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(lang_label_w);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(
                        RichText::new(tr("Language", "Limbă"))
                            .size(12.5)
                            .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(tr(
                            "Interface language (applied immediately)",
                            "Limba interfeței (se aplică imediat)",
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                well_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for lang in Language::ALL {
                            let selected = config.ui.language == lang;
                            if segmented_button(ui, lang.label(), selected, ACCENT_QUIET).clicked()
                                && !selected
                            {
                                config.ui.language = lang;
                                changed = true;
                                actions.push(AutomationUiAction::SetLanguage(lang));
                            }
                        }
                    });
                });
            });
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        // Unified Startup Mode (Disabled | Normal Window | Minimized to Tray) stacked cleanly
        // beneath its description so it never collides at 860px.
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(tr(
                    "Start automatically with Windows",
                    "Pornire automată cu Windows",
                ))
                .size(12.5)
                .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(tr(
                    "Elevated Task Scheduler (no UAC prompt) — choose Disabled, Normal Window, or Minimized to Tray",
                    "Task Scheduler elevat (fără UAC pop-up) — poți alege Dezactivat, Fereastră Normală sau Minimizat în Tray",
                ))
                .size(11.0)
                .color(TEXT_MUTED),
            );
            ui.add_space(4.0);
            well_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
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

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        let combo_w = 195.0_f32;
        let right_w = combo_w + 16.0;
        let label_w = (ui.available_width() - right_w - 16.0).max(160.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(label_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(label_w);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(
                        RichText::new(tr(
                            "Power Mode on app startup",
                            "Power Mode la pornirea aplicației",
                        ))
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(tr(
                            "Automatically apply a power profile on startup, or leave Disabled to keep the current BIOS mode",
                            "Aplică automat un profil de putere la pornire, sau lasă Dezactivat pentru a păstra modul BIOS curent",
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(hw.gamezone_caps.smart_fan_supported, |ui| {
                    let disabled_bios_lbl = tr("Disabled (keep BIOS)", "Dezactivat (păstrează BIOS)");
                    let startup_pm_lbl = if !hw.gamezone_caps.smart_fan_supported {
                        tr("Unavailable", "Indisponibil")
                    } else {
                        config
                            .ui
                            .startup_power_mode
                            .map(PowerMode::label)
                            .unwrap_or(disabled_bios_lbl)
                    };
                    egui::ComboBox::from_id_salt("startup_power_mode_combo")
                        .width(combo_w)
                        .selected_text(startup_pm_lbl)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(
                                    &mut config.ui.startup_power_mode,
                                    None,
                                    disabled_bios_lbl,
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
        });

        if config.ui.startup_power_mode.is_some()
            && config.automation.enabled
            && config.automation.run_on_startup
        {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                draw_icon(ui, IconKind::Warning, 13.0, ACCENT_WARN);
                ui.label(
                    RichText::new(tr(
                        "Note: the fixed startup power mode takes priority over the AC / Battery rule when the app opens.",
                        "Notă: modul de putere fix la pornire are prioritate față de regula AC / Baterie la deschiderea aplicației.",
                    ))
                    .size(11.0)
                    .color(ACCENT_WARN),
                );
            });
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        if setting_toggle_row(
            ui,
            tr(
                "Minimize to System Tray on close (X)",
                "Minimizează în System Tray la închiderea ferestrei (X)",
            ),
            tr(
                "Keeps telemetry, Fn+Q, and AC/DC rules active in the background",
                "Păstrează telemetria, Fn+Q și regulile AC/DC active în fundal",
            ),
            config.ui.close_to_tray,
            true,
            None,
        ) {
            config.ui.close_to_tray = !config.ui.close_to_tray;
            changed = true;
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        if setting_toggle_row(
            ui,
            tr(
                "Enable AC / Battery automation",
                "Activează automatizările AC / Baterie",
            ),
            tr(
                "Applies the profiles below when connecting or disconnecting the charger",
                "Aplică profilurile de mai jos la conectarea sau deconectarea încărcătorului",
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
                "Sincronizează automat profilul (ex. Quiet pe baterie / Balanced pe AC) imediat la boot, fără să aștepte schimbarea încărcătorului",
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

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(6.0);

        // App Updates (GitHub Releases)
        let has_download_btn = matches!(update_state, UpdateState::Available(_));
        let updates_sub = match update_state {
            UpdateState::Idle => {
                if is_ro() {
                    format!("Versiune curentă: v{CURRENT_VERSION}")
                } else {
                    format!("Current version: v{CURRENT_VERSION}")
                }
            }
            UpdateState::Checking => tr(
                "Checking GitHub Releases...",
                "Se verifică GitHub Releases...",
            )
            .to_string(),
            UpdateState::UpToDate => {
                if is_ro() {
                    format!("Ești la zi (v{CURRENT_VERSION})")
                } else {
                    format!("You are up to date (v{CURRENT_VERSION})")
                }
            }
            UpdateState::Available(info) => {
                if is_ro() {
                    format!(
                        "Versiune nouă disponibilă: {} (curentă: v{CURRENT_VERSION})",
                        info.tag_name
                    )
                } else {
                    format!(
                        "New version available: {} (current: v{CURRENT_VERSION})",
                        info.tag_name
                    )
                }
            }
            UpdateState::Error(err) => {
                if is_ro() {
                    format!("Verificare eșuată: {err}")
                } else {
                    format!("Check failed: {err}")
                }
            }
        };
        let updates_sub_col = match update_state {
            UpdateState::Available(_) => ACCENT_OK,
            UpdateState::Error(_) => ACCENT_WARN,
            _ => TEXT_MUTED,
        };
        let updates_right_w = if has_download_btn { 286.0_f32 } else { 176.0_f32 };
        let updates_wide = ui.available_width() >= updates_right_w + 220.0;
        let checking = matches!(update_state, UpdateState::Checking);

        if updates_wide {
            let label_w = (ui.available_width() - updates_right_w - 16.0).max(160.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(label_w);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(tr("App Updates", "Actualizări Aplicație"))
                                .size(12.5)
                                .color(TEXT_PRIMARY),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&updates_sub)
                                    .size(11.0)
                                    .color(updates_sub_col),
                            )
                            .wrap(),
                        );
                    },
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        IconKind::Refresh,
                        if checking {
                            tr("Checking...", "Se verifică...")
                        } else {
                            tr("Check for Updates", "Verifică actualizări")
                        },
                        Some(ACCENT_QUIET),
                        !checking,
                    )
                    .clicked()
                    {
                        actions.push(AutomationUiAction::CheckForUpdates);
                    }

                    if let UpdateState::Available(info) = update_state {
                        if icon_button(
                            ui,
                            IconKind::Bolt,
                            tr("Download", "Descarcă"),
                            Some(ACCENT_OK),
                            true,
                        )
                        .on_hover_text(&info.html_url)
                        .clicked()
                        {
                            actions.push(AutomationUiAction::OpenReleaseUrl(info.html_url.clone()));
                        }
                    }
                });
            });
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    RichText::new(tr("App Updates", "Actualizări Aplicație"))
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(&updates_sub)
                            .size(11.0)
                            .color(updates_sub_col),
                    )
                    .wrap(),
                );
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if let UpdateState::Available(info) = update_state {
                    if icon_button(
                        ui,
                        IconKind::Bolt,
                        tr("Download", "Descarcă"),
                        Some(ACCENT_OK),
                        true,
                    )
                    .on_hover_text(&info.html_url)
                    .clicked()
                    {
                        actions.push(AutomationUiAction::OpenReleaseUrl(info.html_url.clone()));
                    }
                }
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    if checking {
                        tr("Checking...", "Se verifică...")
                    } else {
                        tr("Check for Updates", "Verifică actualizări")
                    },
                    Some(ACCENT_QUIET),
                    !checking,
                )
                .clicked()
                {
                    actions.push(AutomationUiAction::CheckForUpdates);
                }
            });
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

    ui.add_space(10.0);

    // 3. Hardware Diagnostic Panel
    card_frame().show(ui, |ui| {
        let diag_wide = ui.available_width() >= 660.0;
        let limits_badge = if is_ro() {
            format!("{} limite BIOS", hw.power_limits.len())
        } else {
            format!("{} BIOS limits", hw.power_limits.len())
        };
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("Hardware & BIOS Diagnostics", "Diagnostic Hardware & BIOS"),
                13.5,
                TEXT_PRIMARY,
            ));
            if diag_wide {
                if hw.is_elevated {
                    status_badge(ui, "Administrator", ACCENT_OK);
                } else {
                    status_badge(ui, tr("Not Admin", "Fără Admin"), ACCENT_WARN);
                }
                status_badge(ui, &limits_badge, ACCENT_QUIET);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    tr("Reload", "Reîncarcă"),
                    None,
                    true,
                )
                .clicked()
                {
                    actions.push(AutomationUiAction::RefreshDiagnostic);
                }
                if icon_button(
                    ui,
                    IconKind::Copy,
                    tr("Copy Report", "Copiază Raport"),
                    None,
                    true,
                )
                .clicked()
                {
                    ui.ctx().copy_text(diagnostic_text.to_string());
                    actions.push(AutomationUiAction::NotifyCopied);
                }
            });
        });

        if !diag_wide {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if hw.is_elevated {
                    status_badge(ui, "Administrator", ACCENT_OK);
                } else {
                    status_badge(ui, tr("Not Admin", "Fără Admin"), ACCENT_WARN);
                }
                status_badge(ui, &limits_badge, ACCENT_QUIET);
            });
        }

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

fn setting_toggle_row(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    value: bool,
    enabled: bool,
    disabled_tip: Option<&str>,
) -> bool {
    let right_w = 40.0_f32;
    let label_w = (ui.available_width() - right_w - 16.0).max(160.0);
    let title_col = if enabled { TEXT_PRIMARY } else { TEXT_DISABLED };
    let sub_col = if enabled { TEXT_MUTED } else { TEXT_DISABLED };
    let row_resp = ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(label_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(label_w);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(title).size(12.5).color(title_col));
                ui.label(RichText::new(subtitle).size(11.0).color(sub_col));
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Paint using the shared theme toggle (9.07:1 WCAG 1.4.11 knob contrast) so the entire row is one focus stop
            let (rect, _) = ui.allocate_exact_size(Vec2::new(34.0, 18.0), egui::Sense::hover());
            if ui.is_rect_visible(rect) {
                crate::ui::theme::paint_toggle_switch(
                    ui,
                    rect,
                    ui.id().with(("setting_pill_anim", title)),
                    value,
                    enabled,
                    false,
                    false,
                );
            }
        });
    });
    let interact = ui.interact(
        row_resp.response.rect,
        ui.id().with(("setting_row", title)),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    if enabled {
        if interact.has_focus() {
            ui.painter().rect_stroke(
                row_resp.response.rect.expand(2.0),
                CornerRadius::same(6),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Outside,
            );
        }
        if interact.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        interact.clicked()
    } else {
        if let Some(tip) = disabled_tip {
            interact.on_hover_text(tip);
        }
        false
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
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let resp = icon_button(
                        ui,
                        IconKind::Bolt,
                        tr("Test now", "Testează acum"),
                        if can_test { Some(ACCENT_QUIET) } else { None },
                        can_test,
                    );
                    let resp = if !global_enabled {
                        resp.on_disabled_hover_text(tr(
                            "Enable AC / Battery automation to test this rule.",
                            "Activează automatizările AC / Baterie pentru a testa regula.",
                        ))
                    } else if !rule.enabled {
                        resp.on_hover_text(tr(
                            "Enable this rule to test it.",
                            "Activează această regulă pentru a o testa.",
                        ))
                    } else {
                        resp.on_hover_text(tr(
                            "Immediately apply the settings in this rule.",
                            "Aplică imediat setările din această regulă.",
                        ))
                    };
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

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr("Rule enabled", "Regulă activă"))
                .size(12.5)
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if toggle_switch(ui, rule.enabled, global_enabled).clicked() && global_enabled {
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
            ui.label(RichText::new("Power Mode").size(12.0).color(TEXT_MUTED));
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
                        });
                });
            });
        });

        // Refresh Rate
        ui.horizontal(|ui| {
            ui.label(RichText::new("Refresh Rate").size(12.0).color(TEXT_MUTED));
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
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(toggle_label_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(toggle_label_w);
                    ui.label(
                        RichText::new(tr(
                            "Auto-disable Full Speed",
                            "Oprește Full Speed automat",
                        ))
                        .size(12.0)
                        .color(if fs_ok { TEXT_MUTED } else { TEXT_DISABLED }),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if toggle_switch(ui, rule.disable_full_speed, fs_fields_enabled).clicked()
                    && fs_fields_enabled
                {
                    rule.disable_full_speed = !rule.disable_full_speed;
                    changed = true;
                }
            });
        });
    });

    changed
}
