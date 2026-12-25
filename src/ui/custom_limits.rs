use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

use crate::config::AppConfig;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::power_limits::PowerLimitSpec;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, tr_plural};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    close_icon_button, get_pending_confirm, icon_button, mode_color, set_pending_confirm,
    status_badge, strong_text, take_escape_cancel, toggle_switch_labeled, well_frame,
    ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, TEXT_MUTED,
    TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum PowerLimitUiAction {
    SetFullSpeed(bool),
    OpenFanCurve,
    LoadBiosModePreset(PowerMode),
    LoadSavedPreset { name: String, apply_now: bool },
    SaveCurrentPreset { name: String },
    DeleteSavedPreset { name: String },
    ExportSelectedPreset { name: String },
    ImportPresets,
    ApplyLimit { spec: PowerLimitSpec, value: u32 },
    ApplyAll(Vec<(PowerLimitSpec, u32)>),
    ApplyFullProfile(Vec<(PowerLimitSpec, u32)>),
    ResetDefaults,
}

/// Renders the complete Custom Mode Power Limits, BIOS Preset Loader, and Saved Profiles
/// editor. Exposed exclusively while Custom Mode is active.
#[allow(clippy::too_many_arguments)]
pub fn render_custom_mode_editor(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    on_ac: bool,
    draft_limits: &mut BTreeMap<u32, u32>,
    new_preset_name: &mut String,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    let fs = hw.gamezone_state.fan_full_speed;
    let fs_supported = hw.capabilities.has_other_method || hw.gamezone_caps.fan_cooling_supported;
    let fs_enabled = fs_supported && (on_ac || fs);
    let is_custom_mode = hw.gamezone_state.power_mode == Some(PowerMode::Custom);
    let can_apply = on_ac && is_custom_mode;
    let apply_disabled_tip = if !on_ac && !is_custom_mode {
        tr(
            "Connect the charger (AC) and switch to Custom Mode to apply limits (you can still view, draft, save, export, and import profiles).",
            "Conectează încărcătorul (AC) și comută în Custom Mode pentru a aplica limitele (poți vedea, pregăti, salva, exporta și importa profiluri).",
        )
    } else if !on_ac {
        tr(
            "Connect the charger (AC) to apply power limits to hardware.",
            "Conectează încărcătorul (AC) pentru a aplica limitele de putere pe hardware.",
        )
    } else {
        tr(
            "Switch to Custom Mode to apply power limits (you can still view, load, draft, save, export, and import profiles).",
            "Comută în Custom Mode pentru a aplica limitele de putere (poți vedea, încărca, pregăti, salva, exporta și importa profiluri).",
        )
    };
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
    let narrow_top = ui.available_width() < 560.0;

    // Top bar: Full Speed toggle + optional badges + Fan Curve shortcut (non-wrapping split)
    ui.horizontal(|ui| {
        draw_icon(
            ui,
            IconKind::Fan,
            14.0,
            if fs {
                ACCENT_PERFORMANCE
            } else if fs_enabled {
                ACCENT_QUIET
            } else {
                TEXT_MUTED
            },
        );
        let fs_label_text = if !fs_supported {
            tr("Full Speed (Unavailable)", "Full Speed (Indisponibil)")
        } else if fs {
            tr("Full Speed (100%)", "Full Speed (100%)")
        } else {
            "Full Speed"
        };
        ui.label(strong_text(
            fs_label_text,
            12.5,
            if fs {
                ACCENT_PERFORMANCE
            } else if fs_enabled {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            },
        ))
        .on_hover_text(fs_tip);
        let fs_sw = toggle_switch_labeled(ui, "Full Speed", fs, fs_enabled)
            .on_hover_text(fs_tip)
            .on_disabled_hover_text(fs_disabled_tip);
        if fs_sw.clicked() && fs_enabled {
            actions.push(PowerLimitUiAction::SetFullSpeed(!fs));
        }

        if !narrow_top {
            if let Some(ref active) = config.active_preset {
                let badge = if is_ro() {
                    format!("Profil: {active}")
                } else {
                    format!("Profile: {active}")
                };
                status_badge(ui, &badge, ACCENT_CUSTOM);
            }
            if !on_ac {
                status_badge(ui, tr("Requires AC", "Necesită AC"), ACCENT_WARN);
            } else if !is_custom_mode {
                status_badge(
                    ui,
                    tr("Read/Draft (Custom Mode off)", "Previzualizare (fără Custom)"),
                    ACCENT_WARN,
                );
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(
                ui,
                IconKind::Fan,
                tr("Edit Fan Curve", "Editează Curba Ventilatoare"),
                Some(ACCENT_CUSTOM),
                true,
            )
            .clicked()
            {
                actions.push(PowerLimitUiAction::OpenFanCurve);
            }
        });
    });

    if narrow_top && (config.active_preset.is_some() || !on_ac || !is_custom_mode) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(ref active) = config.active_preset {
                let badge = if is_ro() {
                    format!("Profil: {active}")
                } else {
                    format!("Profile: {active}")
                };
                status_badge(ui, &badge, ACCENT_CUSTOM);
            }
            if !on_ac {
                status_badge(ui, tr("Requires AC", "Necesită AC"), ACCENT_WARN);
            } else if !is_custom_mode {
                status_badge(
                    ui,
                    tr("Read/Draft (Custom Mode off)", "Previzualizare (fără Custom)"),
                    ACCENT_WARN,
                );
            }
        });
    }

    if !can_apply {
        ui.add_space(6.0);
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
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    draw_icon(ui, IconKind::Info, 13.5, ACCENT_WARN);
                    let notice = if !on_ac && !is_custom_mode {
                        tr(
                            "Applying limits requires Custom Mode + AC power. You can still inspect, load, draft, save, export, and import profiles.",
                            "Aplicarea limitelor necesită Custom Mode + alimentare AC. Poți în continuare să inspectezi, încarci, pregătești, salvezi, exporți și imporți profiluri.",
                        )
                    } else if !on_ac {
                        tr(
                            "Applying limits requires AC power. You can still inspect, load, draft, save, export, and import profiles.",
                            "Aplicarea limitelor necesită alimentare AC. Poți în continuare să inspectezi, încarci, pregătești, salvezi, exporți și imporți profiluri.",
                        )
                    } else {
                        tr(
                            "Custom Mode is not active. Applying limits requires Custom Mode + AC, while viewing, loading, exporting, and importing profiles stay usable.",
                            "Custom Mode nu este activ. Aplicarea limitelor necesită Custom Mode + AC, dar vizualizarea, încărcarea, exportul și importul profilurilor rămân disponibile.",
                        )
                    };
                    ui.add(
                        egui::Label::new(RichText::new(notice).size(11.5).color(TEXT_MUTED))
                            .wrap(),
                    );
                });
            });
    }

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);

    let reset_confirm_id = ui.id().with("custom_limits_reset_bios_confirm");
    let delete_confirm_id = ui.id().with("custom_limits_delete_confirm");
    let mut reset_pending = get_pending_confirm::<bool>(ui, reset_confirm_id).unwrap_or(false);
    let mut pending_delete = get_pending_confirm::<String>(ui, delete_confirm_id);
    if !can_apply {
        reset_pending = false;
    }
    if (reset_pending || pending_delete.is_some()) && take_escape_cancel(ui) {
        reset_pending = false;
        pending_delete = None;
    }

    // Reserve footer height dynamically using last frame's measured height so wrapped RO
    // confirmation buttons never clip at 860x560.
    let footer_h_id = ui.id().with("custom_limits_footer_h");
    let footer_settle_id = footer_h_id.with("settle_streak");
    let default_footer_h = if ui.available_width() < 640.0 {
        112.0
    } else {
        68.0
    };
    let footer_h = if hw.power_limits.is_empty() {
        0.0
    } else {
        ui.data(|d| d.get_temp::<f32>(footer_h_id))
            .unwrap_or(default_footer_h)
    };
    let scroll_h = (ui.available_height() - footer_h).max(140.0);

    egui::ScrollArea::vertical()
        .id_salt("custom_mode_editor_scroll")
        .max_height(scroll_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Task order (design-spatial §5): Orient (Presets) -> Work (Sliders) -> Save / Confirm
            render_bios_and_profiles_section(
                ui,
                hw,
                config,
                can_apply,
                apply_disabled_tip,
                &mut pending_delete,
                actions,
            );
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            render_power_limit_sliders_section(
                ui,
                hw,
                can_apply,
                apply_disabled_tip,
                draft_limits,
                actions,
            );
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            render_save_profile_bar(ui, config, new_preset_name, actions);
        });

    if !hw.power_limits.is_empty() {
        let footer_resp = ui.vertical(|ui| {
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let build_batch = || -> Vec<(PowerLimitSpec, u32)> {
                    hw.power_limits
                        .iter()
                        .map(|s| {
                            let v = draft_limits.get(&s.id).copied().unwrap_or(s.current_value);
                            (s.clone(), v)
                        })
                        .collect()
                };

                if icon_button(
                    ui,
                    IconKind::Power,
                    tr(
                        "Apply Full Profile (Limits + Fans)",
                        "Aplică Profil Complet (Limite + Ventilatoare)",
                    ),
                    Some(ACCENT_CUSTOM),
                    can_apply,
                )
                .on_hover_text(tr(
                    "Apply all limits above and the Custom fan curve simultaneously.",
                    "Aplică simultan toate limitele de mai sus și curba de ventilatoare Custom.",
                ))
                .on_disabled_hover_text(apply_disabled_tip)
                .clicked()
                {
                    reset_pending = false;
                    actions.push(PowerLimitUiAction::ApplyFullProfile(build_batch()));
                }

                if icon_button(
                    ui,
                    IconKind::Check,
                    tr("Apply Limits Only", "Aplică Doar Limitele"),
                    Some(ACCENT_QUIET),
                    can_apply,
                )
                .on_hover_text(tr(
                    "Apply all power limits above without modifying the fan curve.",
                    "Aplică toate limitele de putere de mai sus fără a modifica curba de ventilatoare.",
                ))
                .on_disabled_hover_text(apply_disabled_tip)
                .clicked()
                {
                    reset_pending = false;
                    actions.push(PowerLimitUiAction::ApplyAll(build_batch()));
                }

                if reset_pending {
                    if icon_button(
                        ui,
                        IconKind::Warning,
                        tr("Confirm Reset BIOS?", "Confirmi resetarea BIOS?"),
                        Some(ACCENT_PERFORMANCE),
                        can_apply,
                    )
                    .on_hover_text(tr(
                        "Reset all BIOS power limits to factory defaults.",
                        "Resetează toate limitele BIOS la valorile din fabrică.",
                    ))
                    .on_disabled_hover_text(apply_disabled_tip)
                    .clicked()
                    {
                        reset_pending = false;
                        for s in &hw.power_limits {
                            draft_limits.insert(s.id, s.default_value);
                        }
                        actions.push(PowerLimitUiAction::ResetDefaults);
                    }
                    if icon_button(ui, IconKind::Close, tr("Cancel", "Anulează"), None, true)
                        .clicked()
                    {
                        reset_pending = false;
                    }
                } else if icon_button(
                    ui,
                    IconKind::Reset,
                    tr("Reset BIOS", "Resetează BIOS"),
                    None,
                    can_apply,
                )
                .on_hover_text(tr(
                    "Ask for confirmation before resetting all BIOS power limits to factory defaults.",
                    "Cere confirmare înainte de a reseta toate limitele BIOS la valorile din fabrică.",
                ))
                .on_disabled_hover_text(apply_disabled_tip)
                .clicked()
                {
                    reset_pending = true;
                }
            });
        });

        let measured_h = footer_resp.response.rect.height() + 4.0;
        let prev_h = ui.data(|d| d.get_temp::<f32>(footer_h_id));
        ui.data_mut(|d| d.insert_temp(footer_h_id, measured_h));
        if prev_h.is_none_or(|p| (p - measured_h).abs() > 2.0) {
            let streak: u8 = ui.data(|d| d.get_temp(footer_settle_id).unwrap_or(0));
            if streak < 3 {
                ui.data_mut(|d| d.insert_temp(footer_settle_id, streak + 1));
                ui.ctx().request_repaint();
            }
        } else {
            ui.data_mut(|d| d.insert_temp::<u8>(footer_settle_id, 0));
        }
    } else {
        ui.data_mut(|d| d.remove::<f32>(footer_h_id));
    }

    set_pending_confirm(ui, reset_confirm_id, reset_pending.then_some(true));
    set_pending_confirm(ui, delete_confirm_id, pending_delete);
}

fn render_bios_and_profiles_section(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    can_apply: bool,
    apply_disabled_tip: &str,
    pending_delete: &mut Option<String>,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    // 1. BIOS Presets (Quiet / Balanced / Performance / Default Custom)
    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Copy, 14.0, ACCENT_CUSTOM);
        ui.label(strong_text(
            tr(
                "Load BIOS Baseline into Custom Mode",
                "Încarcă Bază din BIOS în Custom Mode",
            ),
            13.0,
            TEXT_PRIMARY,
        ));
    });
    ui.add_space(2.0);
    ui.label(
        RichText::new(tr(
            "Load the real BIOS limits and fan curve of the selected mode.",
            "Încarcă limitele reale BIOS și curba de ventilatoare a modului ales.",
        ))
        .size(11.5)
        .color(TEXT_MUTED),
    );

    ui.add_space(7.0);
    let bios_choice_id = ui.id().with("custom_bios_preset_choice");
    let mut selected_bios: PowerMode = ui
        .data(|d| d.get_temp(bios_choice_id))
        .unwrap_or(PowerMode::Balanced);
    let bios_label = |m: PowerMode| -> String {
        if m == PowerMode::Custom {
            tr("Default Custom (BIOS)", "Custom implicit (BIOS)").to_string()
        } else {
            format!("{} (BIOS)", m.label())
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        egui::ComboBox::from_id_salt("custom_bios_baseline_combo")
            .width(195.0)
            .selected_text(
                RichText::new(bios_label(selected_bios))
                    .size(12.0)
                    .color(mode_color(selected_bios)),
            )
            .show_ui(ui, |ui| {
                for mode in [
                    PowerMode::Quiet,
                    PowerMode::Balanced,
                    PowerMode::Performance,
                    PowerMode::Custom,
                ] {
                    let resp = ui
                        .selectable_value(
                            &mut selected_bios,
                            mode,
                            RichText::new(bios_label(mode)).color(mode_color(mode)),
                        )
                        .on_hover_text(bios_mode_preset_tooltip(hw, mode));
                    let _ = resp;
                }
            });
        ui.data_mut(|d| d.insert_temp(bios_choice_id, selected_bios));

        let tip = bios_mode_preset_tooltip(hw, selected_bios);
        if icon_button(
            ui,
            IconKind::Copy,
            tr("Load Profile", "Încarcă Profil"),
            Some(mode_color(selected_bios)),
            true,
        )
        .on_hover_text(tip)
        .clicked()
        {
            actions.push(PowerLimitUiAction::LoadBiosModePreset(selected_bios));
        }
    });

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(8.0);

    // 2. Saved Custom Profiles Manager
    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Save, 14.0, ACCENT_QUIET);
        ui.label(strong_text(
            tr(
                "Your Saved Profiles (Limits + Fans)",
                "Profilurile Tale Salvate (Limite + Ventilatoare)",
            ),
            13.0,
            TEXT_PRIMARY,
        ));
        let n_saved = config.custom_presets.len();
        let saved_word = tr_plural(n_saved, "saved", "saved", "salvat", "salvate");
        let count_lbl = format!("{n_saved} {saved_word}");
        ui.label(RichText::new(count_lbl).size(11.5).color(TEXT_MUTED));
    });

    ui.add_space(6.0);

    if config.custom_presets.is_empty() {
        *pending_delete = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    "No saved profiles yet. Configure the limits and fan curve, then save below.",
                    "Nu există încă profiluri salvate. Configurează limitele și curba de ventilatoare, apoi salvează mai jos.",
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            );
            if icon_button(
                ui,
                IconKind::Upload,
                tr("Import", "Importă"),
                None,
                true,
            )
            .on_hover_text(tr(
                "Import profiles from a .toml file (merges with existing profiles).",
                "Importă profiluri dintr-un fișier .toml (le îmbină cu cele existente).",
            ))
            .clicked()
            {
                actions.push(PowerLimitUiAction::ImportPresets);
            }
        });
    } else {
        let saved_choice_id = ui.id().with("custom_saved_preset_choice");
        let default_name = config
            .active_preset
            .clone()
            .filter(|a| {
                config
                    .custom_presets
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(a))
            })
            .unwrap_or_else(|| config.custom_presets[0].name.clone());
        let mut selected_name: String = ui
            .data(|d| d.get_temp::<String>(saved_choice_id))
            .filter(|n| {
                config
                    .custom_presets
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(n))
            })
            .unwrap_or(default_name);

        let preset_summary = |preset: &crate::config::CustomPreset| -> String {
            if preset.fan_full_speed {
                format!("{} lim. · Full Speed", preset.power_limits.len())
            } else if !preset.power_limits.is_empty() {
                if is_ro() {
                    format!("{} lim. · Curbă", preset.power_limits.len())
                } else {
                    format!("{} lim. · Curve", preset.power_limits.len())
                }
            } else {
                tr("Curve only", "Doar curbă").to_string()
            }
        };

        let selected_preset = config
            .custom_presets
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&selected_name))
            .unwrap_or(&config.custom_presets[0]);
        selected_name = selected_preset.name.clone();

        let is_confirming = pending_delete
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(&selected_name));

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            egui::ComboBox::from_id_salt("custom_saved_profiles_combo")
                .width(235.0)
                .selected_text(
                    RichText::new(format!(
                        "{} ({})",
                        selected_preset.name,
                        preset_summary(selected_preset)
                    ))
                    .size(12.0)
                    .color(TEXT_PRIMARY),
                )
                .show_ui(ui, |ui| {
                    for preset in &config.custom_presets {
                        let label = format!("{} ({})", preset.name, preset_summary(preset));
                        if ui
                            .selectable_value(&mut selected_name, preset.name.clone(), label)
                            .clicked()
                        {
                            *pending_delete = None;
                        }
                    }
                });
            ui.data_mut(|d| d.insert_temp(saved_choice_id, selected_name.clone()));

            if icon_button(
                ui,
                IconKind::Copy,
                tr("Load", "Încarcă"),
                Some(ACCENT_QUIET),
                true,
            )
            .on_hover_text(tr(
                "Load profile values into the editor for review before applying.",
                "Încarcă valorile profilului în editor pentru revizuire înainte de aplicare.",
            ))
            .clicked()
            {
                *pending_delete = None;
                actions.push(PowerLimitUiAction::LoadSavedPreset {
                    name: selected_name.clone(),
                    apply_now: false,
                });
            }

            if icon_button(
                ui,
                IconKind::Power,
                tr("Apply", "Aplică"),
                Some(ACCENT_CUSTOM),
                can_apply,
            )
            .on_hover_text(tr(
                "Load and immediately apply in Custom Mode (limits + fans).",
                "Încarcă și aplică imediat în Custom Mode (limite + ventilatoare).",
            ))
            .on_disabled_hover_text(apply_disabled_tip)
            .clicked()
            {
                *pending_delete = None;
                actions.push(PowerLimitUiAction::LoadSavedPreset {
                    name: selected_name.clone(),
                    apply_now: true,
                });
            }

            if is_confirming {
                let confirm_resp = ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr("Delete?", "Șterge?"))
                                .size(11.5)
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
                        .min_size(Vec2::new(0.0, 26.0)),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(tr(
                        "Permanently delete the selected profile.",
                        "Șterge definitiv profilul selectat.",
                    ));
                if confirm_resp.has_focus() {
                    ui.painter().rect_stroke(
                        confirm_resp.rect.expand(1.5),
                        CornerRadius::same(6),
                        Stroke::new(1.5_f32, ACCENT_QUIET),
                        egui::StrokeKind::Middle,
                    );
                }
                if confirm_resp.clicked() {
                    *pending_delete = None;
                    actions.push(PowerLimitUiAction::DeleteSavedPreset {
                        name: selected_name.clone(),
                    });
                }
                if icon_button(ui, IconKind::Close, tr("Cancel", "Anulează"), None, true).clicked()
                {
                    *pending_delete = None;
                }
            } else {
                let del_tip = if is_ro() {
                    format!(
                        "Șterge profilul '{}' (cere confirmare)",
                        selected_name
                    )
                } else {
                    format!(
                        "Delete profile '{}' (asks for confirmation)",
                        selected_name
                    )
                };
                if close_icon_button(ui, &del_tip).clicked() {
                    *pending_delete = Some(selected_name.clone());
                }
            }

            if icon_button(
                ui,
                IconKind::Download,
                tr("Export", "Exportă"),
                None,
                true,
            )
            .on_hover_text(tr(
                "Export the selected profile to a .toml file.",
                "Exportă profilul selectat într-un fișier .toml.",
            ))
            .clicked()
            {
                *pending_delete = None;
                actions.push(PowerLimitUiAction::ExportSelectedPreset {
                    name: selected_name.clone(),
                });
            }

            if icon_button(
                ui,
                IconKind::Upload,
                tr("Import", "Importă"),
                None,
                true,
            )
            .on_hover_text(tr(
                "Import profiles from a .toml file (merges with existing profiles).",
                "Importă profiluri dintr-un fișier .toml (le îmbină cu cele existente).",
            ))
            .clicked()
            {
                *pending_delete = None;
                actions.push(PowerLimitUiAction::ImportPresets);
            }
        });
    }
}

fn render_save_profile_bar(
    ui: &mut Ui,
    config: &AppConfig,
    new_preset_name: &mut String,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    well_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    "Save current configuration:",
                    "Salvează configurația curentă:",
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            );
            let resp = ui.add(
                egui::TextEdit::singleline(new_preset_name)
                    .hint_text(tr("e.g. Gaming 45W Cool", "ex. Gaming 45W Rece"))
                    .desired_width(185.0),
            );
            let trimmed = new_preset_name.trim().to_string();
            let can_save = !trimmed.is_empty();
            let enter_pressed =
                can_save && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (icon_button(
                ui,
                IconKind::Save,
                tr("Save Profile", "Salvează Profil"),
                Some(ACCENT_QUIET),
                can_save,
            )
            .on_hover_text(tr(
                "Save all current limits + fan curve + Full Speed under the chosen name (updates if it already exists).",
                "Salvează toate limitele curente + curba de ventilatoare + Full Speed sub numele ales (dacă numele există, îl actualizează).",
            ))
            .on_disabled_hover_text(tr(
                "Enter a profile name first.",
                "Introdu mai întâi un nume pentru profil.",
            ))
            .clicked()
                || enter_pressed)
                && can_save
            {
                actions.push(PowerLimitUiAction::SaveCurrentPreset { name: trimmed });
                new_preset_name.clear();
            }

            if let Some(ref active_name) = config.active_preset {
                let update_lbl = if is_ro() {
                    format!("Actualizează '{active_name}'")
                } else {
                    format!("Update '{active_name}'")
                };
                if icon_button(
                    ui,
                    IconKind::Check,
                    &update_lbl,
                    Some(ACCENT_CUSTOM),
                    true,
                )
                .on_hover_text(tr(
                    "Overwrite the active profile with the current limits and curve from the editor.",
                    "Suprascrie profilul activ cu limitele și curba curentă din editor.",
                ))
                .clicked()
                {
                    actions.push(PowerLimitUiAction::SaveCurrentPreset {
                        name: active_name.clone(),
                    });
                }
            }
        });
    });
}

fn render_power_limit_sliders_section(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    can_apply: bool,
    apply_disabled_tip: &str,
    draft_limits: &mut BTreeMap<u32, u32>,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Sliders, 14.0, ACCENT_QUIET);
        ui.label(strong_text(
            tr(
                "BIOS Power & Thermal Limits",
                "Limite Putere & Temperatură BIOS",
            ),
            13.0,
            TEXT_PRIMARY,
        ));
        if !hw.power_limits.is_empty() {
            let n = hw.power_limits.len();
            let param_word = tr_plural(n, "parameter", "parameters", "parametru", "parametri");
            let count_lbl = format!("{n} {param_word}");
            ui.label(RichText::new(count_lbl).size(11.5).color(TEXT_MUTED));
        }
    });
    ui.add_space(6.0);

    if hw.power_limits.is_empty() {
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
                            "No configurable BIOS limits detected.",
                            "Nu s-au detectat limite configurabile în BIOS.",
                        ),
                        12.5,
                        ACCENT_WARN,
                    ));
                });
                ui.add_space(4.0);
                let hint = if hw.is_elevated {
                    tr(
                        "This model's BIOS does not expose configurable power limits (Custom Power Limits). You can still use the Custom fan curve.",
                        "BIOS-ul acestui model nu expune limite de putere configurabile (Custom Power Limits). Poți folosi în continuare curba de ventilatoare Custom.",
                    )
                } else {
                    tr(
                        "Make sure the app is running as Administrator (UAC), then click Refresh.",
                        "Asigură-te că aplicația rulează cu drepturi de Administrator (UAC), apoi apasă Reîmprospătează.",
                    )
                };
                ui.label(RichText::new(hint).size(12.0).color(TEXT_MUTED));
            });
        return;
    }

    // Individual BIOS Power & Temperature Limit Sliders (flat inside modal, zero nested cards)
    let count = hw.power_limits.len();
    for (idx, spec) in hw.power_limits.iter().enumerate() {
        let entry = draft_limits
            .entry(spec.id)
            .or_insert(spec.current_value);
        let dirty = *entry != spec.current_value;

        // Row 1: Capability name (+ Modified badge) on left, Current badge cleanly on right
        ui.horizontal(|ui| {
            ui.label(strong_text(&spec.name, 13.0, TEXT_PRIMARY));
            if dirty {
                status_badge(ui, tr("Modified", "Modificat"), ACCENT_QUIET);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                status_badge(
                    ui,
                    &format!(
                        "{} {}{}",
                        tr("Current", "Curent"),
                        spec.current_value,
                        spec.unit
                    ),
                    ACCENT_OK,
                );
            });
        });

        // Row 2: BIOS Q / B / P reference values on a muted line directly beneath spec.name
        let q_val = hw.bios_mode_presets.quiet.get(&spec.id).copied();
        let b_val = hw.bios_mode_presets.balanced.get(&spec.id).copied();
        let p_val = hw.bios_mode_presets.performance.get(&spec.id).copied();
        let ref_txt = if q_val.is_some() || b_val.is_some() || p_val.is_some() {
            format!(
                "BIOS Q:{} · B:{} · P:{}",
                q_val
                    .map(|v| format!("{v}{}", spec.unit))
                    .unwrap_or_else(|| "—".into()),
                b_val
                    .map(|v| format!("{v}{}", spec.unit))
                    .unwrap_or_else(|| "—".into()),
                p_val
                    .map(|v| format!("{v}{}", spec.unit))
                    .unwrap_or_else(|| "—".into()),
            )
        } else {
            format!("Default {}{}", spec.default_value, spec.unit)
        };
        ui.label(
            RichText::new(ref_txt)
                .monospace()
                .size(10.5)
                .color(TEXT_MUTED),
        );

        ui.add_space(4.0);
        let responsive_slider_w = (ui.available_width() * 0.44).clamp(140.0, 250.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = responsive_slider_w;
            let mut val = *entry;
            let slider = egui::Slider::new(&mut val, spec.min..=spec.max)
                .step_by(spec.step.max(1) as f64)
                .suffix(spec.unit);
            // Always allow adjusting draft sliders (even on battery) so user can prepare & save profiles
            if ui.add(slider).changed() {
                *entry = spec.snap_value(val);
            }

            let range_str = if spec.unit == "°C" {
                format!("[{}..{}°C]", spec.min, spec.max)
            } else {
                format!("[{}..{} {}]", spec.min, spec.max, spec.unit)
            };
            ui.label(
                RichText::new(range_str)
                    .monospace()
                    .size(11.0)
                    .color(TEXT_MUTED),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let apply_btn = icon_button(
                    ui,
                    IconKind::Check,
                    tr("Apply", "Aplică"),
                    if dirty && can_apply {
                        Some(ACCENT_QUIET)
                    } else {
                        None
                    },
                    can_apply,
                )
                .on_disabled_hover_text(apply_disabled_tip);
                if apply_btn.clicked() {
                    actions.push(PowerLimitUiAction::ApplyLimit {
                        spec: spec.clone(),
                        value: *entry,
                    });
                }
            });
        });

        if idx + 1 < count {
            ui.add_space(5.0);
            ui.separator();
            ui.add_space(5.0);
        }
    }
}

/// Formats a rich hover preview listing the real BIOS power/thermal limits that will be loaded
/// for `Quiet`, `Balanced`, `Performance`, or `Default Custom`.
pub fn bios_mode_preset_tooltip(hw: &FullHardwareSnapshot, mode: PowerMode) -> String {
    let mut lines = Vec::new();
    let header = if mode == PowerMode::Custom {
        tr(
            "Default BIOS values for Custom Mode:",
            "Valori implicite BIOS pentru Custom Mode:",
        )
    } else {
        match mode {
            PowerMode::Quiet => tr(
                "Actual BIOS values for Quiet Mode:",
                "Valori reale BIOS pentru Quiet Mode:",
            ),
            PowerMode::Balanced => tr(
                "Actual BIOS values for Balanced Mode:",
                "Valori reale BIOS pentru Balanced Mode:",
            ),
            PowerMode::Performance => tr(
                "Actual BIOS values for Performance Mode:",
                "Valori reale BIOS pentru Performance Mode:",
            ),
            PowerMode::Custom => unreachable!(),
        }
    };
    lines.push(header.to_string());

    let mode_map = hw.bios_mode_presets.for_mode(mode);
    for spec in &hw.power_limits {
        let val = mode_map
            .and_then(|m| m.get(&spec.id).copied())
            .unwrap_or(spec.default_value);
        lines.push(format!("• {}: {}{}", spec.name, val, spec.unit));
    }
    lines.push(
        tr(
            "• + Actual 10-step BIOS fan curve",
            "• + Curba reală de ventilatoare BIOS pe 10 trepte",
        )
        .to_string(),
    );
    lines.join("\n")
}
