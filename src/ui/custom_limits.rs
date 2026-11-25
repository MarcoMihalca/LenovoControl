use std::collections::BTreeMap;

use egui::{Color32, RichText, Ui};

use crate::hardware::gamezone::PowerMode;
use crate::hardware::power_limits::PowerLimitSpec;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::theme::{
    card_frame, pill, section_title, ACCENT_CUSTOM, ACCENT_OK, ACCENT_WARN, TEXT_MUTED,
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
    section_title(
        ui,
        "Limite Putere & Temperatură (Custom Mode)",
        "Slidere generate dinamic din LENOVO_CAPABILITY_DATA_01, strict în limitele BIOS LYCN50WW",
    );

    // Custom Mode gate banner
    let is_custom = hw.gamezone_state.power_mode == Some(PowerMode::Custom);
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if !on_ac {
                pill(ui, "Necesită Încărcător (AC)", ACCENT_WARN);
                ui.label("Modul Custom și limitele de putere sunt disponibile doar când laptopul este conectat la priză.");
            } else if is_custom {
                pill(ui, "Custom Mode ACTIV", ACCENT_CUSTOM);
                ui.label("Modificările aplicate prin LENOVO_OTHER_METHOD intră în efect imediat.");
            } else {
                pill(ui, "Custom Mode INACTIV", ACCENT_WARN);
                ui.label(
                    "Firmware-ul Lenovo aplică limitele custom doar când profilul activ este Custom.",
                );
                if ui.button("Activează Custom Mode").clicked() {
                    actions.push(PowerLimitUiAction::ActivateCustomMode);
                }
            }
        });
    });

    ui.add_space(10.0);

    if hw.power_limits.is_empty() {
        card_frame().show(ui, |ui| {
            ui.label(
                RichText::new(
                    "Nu s-au detectat limite configurabile în LENOVO_CAPABILITY_DATA_01.",
                )
                .strong()
                .color(ACCENT_WARN),
            );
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
        for spec in &hw.power_limits {
            let entry = draft_limits
                .entry(spec.id)
                .or_insert(spec.current_value);

            ui.horizontal(|ui| {
                ui.label(RichText::new(&spec.name).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pill(
                        ui,
                        &format!("Default BIOS: {}{}", spec.default_value, spec.unit),
                        TEXT_MUTED,
                    );
                    pill(
                        ui,
                        &format!("Curent: {}{}", spec.current_value, spec.unit),
                        ACCENT_OK,
                    );
                });
            });

            ui.horizontal(|ui| {
                let mut val = *entry;
                let slider = egui::Slider::new(&mut val, spec.min..=spec.max)
                    .step_by(spec.step.max(1) as f64)
                    .suffix(spec.unit);
                if ui.add(slider).changed() {
                    *entry = spec.snap_value(val);
                }

                ui.label(
                    RichText::new(format!("[{}..{} {}]", spec.min, spec.max, spec.unit))
                        .size(11.0)
                        .color(TEXT_MUTED),
                );

                if ui.add_enabled(on_ac, egui::Button::new("Aplică")).clicked() {
                    actions.push(PowerLimitUiAction::ApplyLimit {
                        spec: spec.clone(),
                        value: *entry,
                    });
                }
            });

            ui.separator();
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    on_ac,
                    egui::Button::new(RichText::new("✔ Aplică Toate Limitele").strong())
                        .fill(Color32::from_rgba_unmultiplied(168, 85, 247, 70)),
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

            if ui.add_enabled(on_ac, egui::Button::new("↺ Reset la Default BIOS")).clicked() {
                for s in &hw.power_limits {
                    draft_limits.insert(s.id, s.default_value);
                }
                actions.push(PowerLimitUiAction::ResetDefaults);
            }
        });
    });
}
