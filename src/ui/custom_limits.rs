use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

use crate::config::AppConfig;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::power_limits::PowerLimitSpec;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, mode_color, status_badge, toggle_switch, well_frame, ACCENT_CUSTOM,
    ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, BG_WELL, BORDER_SUBTLE, TEXT_MUTED,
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
    // Top bar: Full Speed toggle + Active profile badge + Fan Curve shortcut
    ui.horizontal_wrapped(|ui| {
        let fs = hw.gamezone_state.fan_full_speed;
        let fs_enabled = on_ac || fs;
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
            actions.push(PowerLimitUiAction::SetFullSpeed(!fs));
        }

        if let Some(ref active) = config.active_preset {
            status_badge(ui, &format!("Profil: {active}"), ACCENT_CUSTOM);
        }
        if !on_ac {
            status_badge(ui, "Necesită AC", ACCENT_WARN);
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
                actions.push(PowerLimitUiAction::OpenFanCurve);
            }
        });
    });

    ui.add_space(8.0);
    ui.separator();
    ui.add_space(8.0);

    egui::ScrollArea::vertical()
        .id_salt("custom_mode_editor_scroll")
        .max_height(445.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            render_bios_and_profiles_card(ui, hw, config, on_ac, new_preset_name, actions);
            ui.add_space(10.0);
            render_power_limit_sliders_card(ui, hw, on_ac, draft_limits, actions);
        });

    if !hw.power_limits.is_empty() {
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
                "Aplică Profil Complet (Limite + Ventilatoare)",
                Some(ACCENT_CUSTOM),
                on_ac,
            )
            .on_hover_text(
                "Aplică simultan toate limitele de mai sus și curba de ventilatoare Custom.",
            )
            .clicked()
            {
                actions.push(PowerLimitUiAction::ApplyFullProfile(build_batch()));
            }

            if icon_button(
                ui,
                IconKind::Check,
                "Aplică Doar Limitele",
                Some(ACCENT_QUIET),
                on_ac,
            )
            .clicked()
            {
                actions.push(PowerLimitUiAction::ApplyAll(build_batch()));
            }

            if icon_button(ui, IconKind::Reset, "Reset Default BIOS", None, on_ac).clicked() {
                for s in &hw.power_limits {
                    draft_limits.insert(s.id, s.default_value);
                }
                actions.push(PowerLimitUiAction::ResetDefaults);
            }
        });
    }
}

fn render_bios_and_profiles_card(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    on_ac: bool,
    new_preset_name: &mut String,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    // 1. BIOS Presets (Quiet / Balanced / Performance / Custom Default) + Saved Custom Profiles Manager
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Copy, 14.5, ACCENT_CUSTOM);
            ui.label(
                RichText::new("Încarcă Bază din BIOS în Custom Mode")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new("Încarcă limitele reale BIOS + curba de ventilatoare a modului ales")
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for mode in [
                PowerMode::Quiet,
                PowerMode::Balanced,
                PowerMode::Performance,
                PowerMode::Custom,
            ] {
                let label = if mode == PowerMode::Custom {
                    "Default Custom".to_string()
                } else {
                    format!("Încarcă {}", mode.label())
                };
                let tip = bios_mode_preset_tooltip(hw, mode);
                if icon_button(ui, IconKind::Copy, &label, Some(mode_color(mode)), true)
                    .on_hover_text(tip)
                    .clicked()
                {
                    actions.push(PowerLimitUiAction::LoadBiosModePreset(mode));
                }
            }
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Save, 14.0, ACCENT_QUIET);
            ui.label(
                RichText::new("Profilurile Tale Salvate (Limite + Ventilatoare)")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(format!("{} salvate", config.custom_presets.len()))
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        });

        ui.add_space(6.0);
        if config.custom_presets.is_empty() {
            ui.label(
                RichText::new(
                    "Nu există încă profiluri salvate. Configurează limitele și curba de ventilatoare, apoi salvează mai jos.",
                )
                .size(12.0)
                .color(TEXT_MUTED),
            );
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                for preset in &config.custom_presets {
                    let is_active = config
                        .active_preset
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&preset.name));
                    let stroke_col = if is_active {
                        ACCENT_CUSTOM
                    } else {
                        BORDER_SUBTLE
                    };
                    let fill_col = if is_active {
                        Color32::from_rgba_unmultiplied(168, 85, 247, 22)
                    } else {
                        BG_WELL
                    };

                    Frame::new()
                        .fill(fill_col)
                        .stroke(Stroke::new(1.0_f32, stroke_col))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(9, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let summary = if preset.fan_full_speed {
                                    format!("{} lim. · Full Speed", preset.power_limits.len())
                                } else if !preset.power_limits.is_empty() {
                                    format!("{} lim. · Curbă", preset.power_limits.len())
                                } else {
                                    "Doar curbă".to_string()
                                };
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.label(
                                        RichText::new(&preset.name)
                                            .size(12.0)
                                            .strong()
                                            .color(if is_active {
                                                TEXT_PRIMARY
                                            } else {
                                                Color32::from_rgb(203, 213, 225)
                                            }),
                                    );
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
                                            RichText::new("Încarcă")
                                                .size(11.0)
                                                .color(ACCENT_QUIET),
                                        )
                                        .small(),
                                    )
                                    .on_hover_text(
                                        "Încarcă valorile profilului în editor pentru revizuire înainte de aplicare.",
                                    )
                                    .clicked()
                                {
                                    actions.push(PowerLimitUiAction::LoadSavedPreset {
                                        name: preset.name.clone(),
                                        apply_now: false,
                                    });
                                }

                                if ui
                                    .add_enabled(
                                        on_ac,
                                        egui::Button::new(
                                            RichText::new("Aplică")
                                                .size(11.0)
                                                .strong()
                                                .color(if on_ac {
                                                    ACCENT_CUSTOM
                                                } else {
                                                    TEXT_MUTED
                                                }),
                                        )
                                        .small(),
                                    )
                                    .on_hover_text(
                                        "Încarcă și aplică imediat în Custom Mode (limite + ventilatoare).",
                                    )
                                    .clicked()
                                {
                                    actions.push(PowerLimitUiAction::LoadSavedPreset {
                                        name: preset.name.clone(),
                                        apply_now: true,
                                    });
                                }

                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×")
                                                .size(12.5)
                                                .color(ACCENT_PERFORMANCE),
                                        )
                                        .frame(false),
                                    )
                                    .on_hover_text(format!("Șterge profilul '{}'", preset.name))
                                    .clicked()
                                {
                                    actions.push(PowerLimitUiAction::DeleteSavedPreset {
                                        name: preset.name.clone(),
                                    });
                                }
                            });
                        });
                }
            });
        }

        ui.add_space(10.0);
        well_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Salvează configurația curentă:")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
                let resp = ui.add(
                    egui::TextEdit::singleline(new_preset_name)
                        .hint_text("ex. Gaming 45W Rece")
                        .desired_width(190.0),
                );
                let trimmed = new_preset_name.trim().to_string();
                let can_save = !trimmed.is_empty();
                let enter_pressed =
                    can_save && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (icon_button(ui, IconKind::Save, "Salvează Profil", Some(ACCENT_QUIET), can_save)
                    .on_hover_text(
                        "Salvează toate limitele curente + curba de ventilatoare + Full Speed sub numele ales (dacă numele există, îl actualizează).",
                    )
                    .clicked()
                    || enter_pressed)
                    && can_save
                {
                    actions.push(PowerLimitUiAction::SaveCurrentPreset { name: trimmed });
                    new_preset_name.clear();
                }

                if let Some(ref active_name) = config.active_preset {
                    if icon_button(
                        ui,
                        IconKind::Check,
                        &format!("Actualizează '{active_name}'"),
                        Some(ACCENT_CUSTOM),
                        true,
                    )
                    .on_hover_text(
                        "Suprascrie profilul activ cu limitele și curba curentă din editor.",
                    )
                    .clicked()
                    {
                        actions.push(PowerLimitUiAction::SaveCurrentPreset {
                            name: active_name.clone(),
                        });
                    }
                }
            });
        });
    });
}

fn render_power_limit_sliders_card(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    on_ac: bool,
    draft_limits: &mut BTreeMap<u32, u32>,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    if hw.power_limits.is_empty() {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Warning, 15.0, ACCENT_WARN);
                ui.label(
                    RichText::new(
                        "Nu s-au detectat limite configurabile în LENOVO_CAPABILITY_DATA_01.",
                    )
                    .strong()
                    .color(ACCENT_WARN),
                );
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Asigură-te că aplicația rulează cu drepturi de Administrator (UAC), apoi apasă Reîmprospătează.",
                )
                .size(12.0)
                .color(TEXT_MUTED),
            );
        });
        return;
    }

    // 3. Individual BIOS Power & Temperature Limit Sliders
    card_frame().show(ui, |ui| {
        let count = hw.power_limits.len();
        for (idx, spec) in hw.power_limits.iter().enumerate() {
            let entry = draft_limits
                .entry(spec.id)
                .or_insert(spec.current_value);
            let dirty = *entry != spec.current_value;

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(&spec.name)
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                if dirty {
                    status_badge(ui, "Modificat", ACCENT_QUIET);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Show real BIOS Q / B / P reference values when available
                    let q_val = hw.bios_mode_presets.quiet.get(&spec.id).copied();
                    let b_val = hw.bios_mode_presets.balanced.get(&spec.id).copied();
                    let p_val = hw.bios_mode_presets.performance.get(&spec.id).copied();
                    if q_val.is_some() || b_val.is_some() || p_val.is_some() {
                        let ref_txt = format!(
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
                        );
                        ui.label(
                            RichText::new(ref_txt)
                                .monospace()
                                .size(10.5)
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(6.0);
                    } else {
                        ui.label(
                            RichText::new(format!("Default {}{}", spec.default_value, spec.unit))
                                .monospace()
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(6.0);
                    }
                    status_badge(
                        ui,
                        &format!("Curent {}{}", spec.current_value, spec.unit),
                        ACCENT_OK,
                    );
                });
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let mut val = *entry;
                let slider = egui::Slider::new(&mut val, spec.min..=spec.max)
                    .step_by(spec.step.max(1) as f64)
                    .suffix(spec.unit);
                // Always allow adjusting draft sliders (even on battery) so user can prepare & save profiles
                if ui.add(slider).changed() {
                    *entry = spec.snap_value(val);
                }

                ui.label(
                    RichText::new(format!("[{}..{} {}]", spec.min, spec.max, spec.unit))
                        .monospace()
                        .size(11.0)
                        .color(TEXT_MUTED),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        IconKind::Check,
                        "Aplică",
                        if dirty { Some(ACCENT_QUIET) } else { None },
                        on_ac,
                    )
                    .clicked()
                    {
                        actions.push(PowerLimitUiAction::ApplyLimit {
                            spec: spec.clone(),
                            value: *entry,
                        });
                    }
                });
            });

            if idx + 1 < count {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
        }
    });
}

/// Formats a rich hover preview listing the real BIOS power/thermal limits that will be loaded
/// for `Quiet`, `Balanced`, `Performance`, or `Default Custom`.
pub fn bios_mode_preset_tooltip(hw: &FullHardwareSnapshot, mode: PowerMode) -> String {
    let mut lines = Vec::new();
    let header = if mode == PowerMode::Custom {
        "Valori implicite BIOS pentru Custom Mode:"
    } else {
        match mode {
            PowerMode::Quiet => "Valori reale BIOS pentru Quiet Mode:",
            PowerMode::Balanced => "Valori reale BIOS pentru Balanced Mode:",
            PowerMode::Performance => "Valori reale BIOS pentru Performance Mode:",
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
    lines.push("• + Curba reală de ventilatoare BIOS pe 10 trepte".to_string());
    lines.join("\n")
}
