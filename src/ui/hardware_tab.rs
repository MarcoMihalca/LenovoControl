use egui::{RichText, Ui};

use crate::hardware::energy_drv::{AlwaysOnUsbMode, BatteryChargeMode};
use crate::hardware::gamezone::GpuWorkingMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::theme::{
    card_frame, pill, section_title, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN,
    TEXT_MUTED,
};

#[derive(Debug, Clone)]
pub enum HardwareUiAction {
    SetBatteryMode(BatteryChargeMode),
    SetFnLock(bool),
    SetAlwaysOnUsb(AlwaysOnUsbMode),
    SetWinKeyLock(bool),
    SetTouchpadLock(bool),
    SetKeyboardBacklight(WhiteKeyboardBacklight),
    SetRefreshRate(u32),
    SetOverdrive(bool),
    RequestGpuMode(GpuWorkingMode),
}

pub fn render_hardware_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    actions: &mut Vec<HardwareUiAction>,
) {
    section_title(
        ui,
        "Baterie, Hardware, Display & Iluminare",
        "Control nativ prin ACPIVPC (EnergyDrv), GameZone, Lenovo Lighting și Win32 Display",
    );

    // 1. Battery & EnergyDrv Card
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Baterie & Mod de Încărcare (ACPIVPC / EnergyDrv)").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if hw.energy_state.available {
                    pill(ui, "ACPIVPC Conectat", ACCENT_OK);
                } else {
                    pill(ui, "Necesită Administrator", ACCENT_WARN);
                }
            });
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let cur = hw.energy_state.battery_mode;
            for mode in [
                BatteryChargeMode::Normal,
                BatteryChargeMode::Conservation,
                BatteryChargeMode::RapidCharge,
            ] {
                let selected = cur == Some(mode);
                if ui.selectable_label(selected, mode.label()).clicked() && !selected {
                    actions.push(HardwareUiAction::SetBatteryMode(mode));
                }
            }
        });

        let bat = &telemetry.latest.battery;
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "Nivel: {}%  |  Tensiune: {}  |  Putere: {}  |  Capacitate: {} / {} mWh  |  Health: {}",
                    bat.percent,
                    bat.voltage_v
                        .map(|v| format!("{v:.2} V"))
                        .unwrap_or_else(|| "—".into()),
                    bat.power_watts
                        .map(|w| format!("{w:+.1} W"))
                        .unwrap_or_else(|| "—".into()),
                    bat.full_charge_capacity_mwh
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| "—".into()),
                    bat.design_capacity_mwh
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| "—".into()),
                    bat.health_percent
                        .map(|h| format!("{h:.1}%"))
                        .unwrap_or_else(|| "—".into()),
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            );
        });
    });

    ui.add_space(10.0);

    // 2. Lenovo Hardware Switches & Input
    card_frame().show(ui, |ui| {
        ui.label(RichText::new("Comutatoare Hardware & Input").strong());
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            let fn_lock = hw.energy_state.fn_lock.unwrap_or(false);
            if ui
                .selectable_label(
                    fn_lock,
                    if fn_lock { "Fn Lock: PORNIT" } else { "Fn Lock: Oprit" },
                )
                .clicked()
            {
                actions.push(HardwareUiAction::SetFnLock(!fn_lock));
            }

            let win_lock = hw.gamezone_state.win_key_locked;
            if ui
                .selectable_label(
                    win_lock,
                    if win_lock {
                        "Win Key: BLOCAT"
                    } else {
                        "Win Key: Activ"
                    },
                )
                .clicked()
            {
                actions.push(HardwareUiAction::SetWinKeyLock(!win_lock));
            }

            let tp_lock = hw.gamezone_state.touchpad_locked;
            if ui
                .selectable_label(
                    tp_lock,
                    if tp_lock {
                        "Touchpad: BLOCAT"
                    } else {
                        "Touchpad: Activ"
                    },
                )
                .clicked()
            {
                actions.push(HardwareUiAction::SetTouchpadLock(!tp_lock));
            }
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Always-On USB:").color(TEXT_MUTED));
            let cur_usb = hw.energy_state.always_on_usb;
            for mode in [
                AlwaysOnUsbMode::Off,
                AlwaysOnUsbMode::WhenSleeping,
                AlwaysOnUsbMode::WhenSleepingAndHibernating,
            ] {
                let selected = cur_usb == Some(mode);
                if ui.selectable_label(selected, mode.label()).clicked() && !selected {
                    actions.push(HardwareUiAction::SetAlwaysOnUsb(mode));
                }
            }
        });
    });

    ui.add_space(10.0);

    // 3. Display & GPU Working Mode
    card_frame().show(ui, |ui| {
        ui.label(RichText::new("Display & Mod GPU (Hybrid / MUX)").strong());
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "Ecran ({}x{}) — Refresh Rate:",
                    hw.display.width, hw.display.height
                ))
                .color(TEXT_MUTED),
            );
            for &hz in &hw.display.supported_rates {
                let selected = hw.display.current_hz == hz;
                if ui
                    .selectable_label(selected, format!("{hz} Hz"))
                    .clicked()
                    && !selected
                {
                    actions.push(HardwareUiAction::SetRefreshRate(hz));
                }
            }

            ui.separator();
            let od = hw.gamezone_state.overdrive;
            if ui
                .selectable_label(
                    od,
                    if od {
                        "Panel Overdrive: PORNIT"
                    } else {
                        "Panel Overdrive: Oprit"
                    },
                )
                .clicked()
            {
                actions.push(HardwareUiAction::SetOverdrive(!od));
            }
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Mod GPU:").color(TEXT_MUTED));
            let cur_gpu = hw.gamezone_state.gpu_mode;
            for mode in [
                GpuWorkingMode::Hybrid,
                GpuWorkingMode::HybridIGpuOnly,
                GpuWorkingMode::HybridAuto,
                GpuWorkingMode::DGpuOnly,
            ] {
                let selected = cur_gpu == Some(mode);
                if ui.selectable_label(selected, mode.label()).clicked() && !selected {
                    actions.push(HardwareUiAction::RequestGpuMode(mode));
                }
            }
        });
        ui.label(
            RichText::new(
                "Notă: Trecerea către sau dinspre dGPU Only (MUX) necesită repornirea Windows pentru a intra în efect.",
            )
            .size(11.0)
            .color(ACCENT_PERFORMANCE),
        );
    });

    ui.add_space(10.0);

    // 4. White Keyboard Backlight (Off / Low / High)
    if hw.keyboard_backlight.supported {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Iluminare Tastatură").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cur_lbl = hw
                        .keyboard_backlight
                        .state
                        .map(WhiteKeyboardBacklight::label)
                        .unwrap_or("—");
                    pill(ui, cur_lbl, ACCENT_QUIET);
                });
            });
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                let cur = hw.keyboard_backlight.state;
                for state in [
                    WhiteKeyboardBacklight::Off,
                    WhiteKeyboardBacklight::Low,
                    WhiteKeyboardBacklight::High,
                ] {
                    let selected = cur == Some(state);
                    if ui.selectable_label(selected, state.label()).clicked() && !selected {
                        actions.push(HardwareUiAction::SetKeyboardBacklight(state));
                    }
                }
            });
        });
    }
}
