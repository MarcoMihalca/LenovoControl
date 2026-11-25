use std::collections::BTreeMap;

use egui::{RichText, Ui};

use crate::hardware::gamezone::PowerMode;
use crate::hardware::power_limits::PowerLimitSpec;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, page_header, status_badge, ACCENT_CUSTOM, ACCENT_OK, ACCENT_QUIET,
    ACCENT_WARN, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum PowerLimitUiAction {
    ActivateCustomMode,
    ApplyLimit { spec: PowerLimitSpec, value: u32 },
    ApplyAll(Vec<(PowerLimitSpec, u32)>),
    ResetDefaults,
}

pub fn render_custom_limits_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    on_ac: bool,
    draft_limits: &mut BTreeMap<u32, u32>,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    page_header(
        ui,
        "Limite Putere & Temperatură",
        "Slidere generate dinamic din LENOVO_CAPABILITY_DATA_01, strict în limitele BIOS",
    );

    // Custom Mode gate banner
    let is_custom = hw.gamezone_state.power_mode == Some(PowerMode::Custom);
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if !on_ac {
                draw_icon(ui, IconKind::Warning, 15.0, ACCENT_WARN);
                status_badge(ui, "Necesită AC", ACCENT_WARN);
                ui.label(
                    RichText::new(
                        "Modul Custom și limitele de putere sunt disponibile doar când laptopul este conectat la priză.",
                    )
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
            } else if is_custom {
                draw_icon(ui, IconKind::Sliders, 15.0, ACCENT_CUSTOM);
                status_badge(ui, "Custom Mode ACTIV", ACCENT_CUSTOM);
                ui.label(
                    RichText::new(
                        "Modificările aplicate prin LENOVO_OTHER_METHOD intră în efect imediat.",
                    )
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
            } else {
                draw_icon(ui, IconKind::Sliders, 15.0, ACCENT_WARN);
                status_badge(ui, "Custom Mode INACTIV", ACCENT_WARN);
                ui.label(
                    RichText::new(
                        "Firmware-ul Lenovo aplică limitele custom doar când profilul activ este Custom.",
                    )
                    .size(12.5)
                    .color(TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(
                        ui,
                        IconKind::Power,
                        "Activează Custom Mode",
                        Some(ACCENT_CUSTOM),
                        true,
                    )
                    .clicked()
                    {
                        actions.push(PowerLimitUiAction::ActivateCustomMode);
                    }
                });
            }
        });
    });

    ui.add_space(10.0);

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

    card_frame().show(ui, |ui| {
        let count = hw.power_limits.len();
        for (idx, spec) in hw.power_limits.iter().enumerate() {
            let entry = draft_limits
                .entry(spec.id)
                .or_insert(spec.current_value);
            let dirty = *entry != spec.current_value;

            ui.horizontal(|ui| {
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
                    ui.label(
                        RichText::new(format!("Default {}{}", spec.default_value, spec.unit))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(8.0);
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
                if ui.add_enabled(on_ac, slider).changed() {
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

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if icon_button(
                ui,
                IconKind::Check,
                "Aplică Toate Limitele",
                Some(ACCENT_CUSTOM),
                on_ac,
            )
            .clicked()
            {
                let batch = hw
                    .power_limits
                    .iter()
                    .map(|s| {
                        let v = draft_limits.get(&s.id).copied().unwrap_or(s.current_value);
                        (s.clone(), v)
                    })
                    .collect();
                actions.push(PowerLimitUiAction::ApplyAll(batch));
            }

            if icon_button(ui, IconKind::Reset, "Reset Default BIOS", None, on_ac).clicked() {
                for s in &hw.power_limits {
                    draft_limits.insert(s.id, s.default_value);
                }
                actions.push(PowerLimitUiAction::ResetDefaults);
            }
        });
    });
}
