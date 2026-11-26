use egui::{RichText, Ui};

use crate::hardware::dgpu::DgpuPowerState;
use crate::hardware::energy_drv::{AlwaysOnUsbMode, BatteryChargeMode};
use crate::hardware::gamezone::GpuWorkingMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, labeled_toggle, page_header, segmented_button, status_badge,
    toggle_switch, well_frame, ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET,
    ACCENT_WARN, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum HardwareUiAction {
    SetBatteryMode(BatteryChargeMode),
    SetNightCharge(bool),
    SetFnLock(bool),
    SetAlwaysOnUsb(AlwaysOnUsbMode),
    SetWinKeyLock(bool),
    SetTouchpadLock(bool),
    SetKeyboardBacklight(WhiteKeyboardBacklight),
    SetRefreshRate(u32),
    SetOverdrive(bool),
    RequestGpuMode(GpuWorkingMode),
    KillAllDgpuApps,
    KillDgpuProcess { pid: u32, name: String },
    RestartDgpu,
}

pub fn render_hardware_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    dgpu_restarting: bool,
    gpu_mode_switching: bool,
    actions: &mut Vec<HardwareUiAction>,
) {
    page_header(
        ui,
        "Hardware & Display",
        "Control nativ prin ACPIVPC (EnergyDrv), GameZone, Lenovo Lighting și Win32 Display",
    );

    // 1. Battery & EnergyDrv Card
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Battery, 15.0, ACCENT_OK);
            ui.label(
                RichText::new("Baterie & Mod de Încărcare")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(RichText::new("ACPIVPC / EnergyDrv").size(11.5).color(TEXT_MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if hw.energy_state.available {
                    status_badge(ui, "ACPIVPC Conectat", ACCENT_OK);
                } else {
                    status_badge(ui, "Necesită Administrator", ACCENT_WARN);
                }
            });
        });

        ui.add_space(10.0);
        well_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let cur = hw.energy_state.battery_mode;
                for mode in [
                    BatteryChargeMode::Normal,
                    BatteryChargeMode::Conservation,
                    BatteryChargeMode::RapidCharge,
                ] {
                    let selected = cur == Some(mode);
                    let accent = match mode {
                        BatteryChargeMode::Conservation => ACCENT_OK,
                        BatteryChargeMode::RapidCharge => ACCENT_WARN,
                        BatteryChargeMode::Normal => ACCENT_QUIET,
                    };
                    if segmented_button(ui, mode.label(), selected, accent).clicked() && !selected {
                        actions.push(HardwareUiAction::SetBatteryMode(mode));
                    }
                }
            });
        });

        let bat = &telemetry.latest.battery;
        ui.add_space(10.0);
        ui.columns(5, |cols| {
            kv_stat(&mut cols[0], "Nivel", &format!("{}%", bat.percent));
            kv_stat(
                &mut cols[1],
                "Putere",
                &bat.power_watts
                    .map(|w| format!("{w:+.1} W"))
                    .unwrap_or_else(|| "—".into()),
            );
            kv_stat(
                &mut cols[2],
                "Tensiune",
                &bat.voltage_v
                    .map(|v| format!("{v:.2} V"))
                    .unwrap_or_else(|| "—".into()),
            );
            kv_stat(
                &mut cols[3],
                "Capacitate",
                &match (bat.full_charge_capacity_mwh, bat.design_capacity_mwh) {
                    (Some(f), Some(d)) => format!("{f} / {d} mWh"),
                    _ => "—".into(),
                },
            );
            kv_stat(
                &mut cols[4],
                "Health",
                &bat.health_percent
                    .map(|h| format!("{h:.1}%"))
                    .unwrap_or_else(|| "—".into()),
            );
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        let night_supported = hw.energy_state.night_charge_enabled.is_some();
        let night_on = hw.energy_state.night_charge_enabled.unwrap_or(false);
        let night_sub = if !hw.energy_state.available {
            "Necesită driver ACPIVPC (Administrator)"
        } else if !night_supported {
            "Raportat nesuportat de firmware-ul bateriei"
        } else if night_on {
            "Încărcare lentă și protecție pe timpul nopții (Pornit)"
        } else {
            "Reduce stresul bateriei când laptopul rămâne la priză peste noapte"
        };
        if labeled_toggle(
            ui,
            IconKind::Moon,
            "Overnight Battery Charging (Încărcare de Noapte)",
            Some(night_sub),
            night_on,
            hw.energy_state.available && night_supported,
        ) {
            actions.push(HardwareUiAction::SetNightCharge(!night_on));
        }
    });

    ui.add_space(10.0);

    // 2. Lenovo Hardware Switches & Input
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
            ui.label(
                RichText::new("Comutatoare Hardware & Input")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
        });
        ui.add_space(10.0);

        ui.columns(3, |cols| {
            let fn_lock = hw.energy_state.fn_lock.unwrap_or(false);
            if labeled_toggle(
                &mut cols[0],
                IconKind::Keyboard,
                "Fn Lock",
                Some(if fn_lock { "Taste F1–F12 directe" } else { "Multimedia implicit" }),
                fn_lock,
                hw.energy_state.available,
            ) {
                actions.push(HardwareUiAction::SetFnLock(!fn_lock));
            }

            let win_lock = hw.gamezone_state.win_key_locked;
            if labeled_toggle(
                &mut cols[1],
                IconKind::Lock,
                "Win Key Lock",
                Some(if win_lock { "Tasta Windows blocată" } else { "Activă" }),
                win_lock,
                true,
            ) {
                actions.push(HardwareUiAction::SetWinKeyLock(!win_lock));
            }

            let tp_lock = hw.gamezone_state.touchpad_locked;
            if labeled_toggle(
                &mut cols[2],
                IconKind::Lock,
                "Touchpad Lock",
                Some(if tp_lock { "Touchpad dezactivat" } else { "Activ" }),
                tp_lock,
                true,
            ) {
                actions.push(HardwareUiAction::SetTouchpadLock(!tp_lock));
            }
        });

        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Always-On USB").size(12.5).color(TEXT_MUTED));
            ui.add_space(6.0);
            well_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let cur_usb = hw.energy_state.always_on_usb;
                    for mode in [
                        AlwaysOnUsbMode::Off,
                        AlwaysOnUsbMode::WhenSleeping,
                        AlwaysOnUsbMode::WhenSleepingAndHibernating,
                    ] {
                        let selected = cur_usb == Some(mode);
                        if segmented_button(ui, mode.label(), selected, ACCENT_QUIET).clicked()
                            && !selected
                        {
                            actions.push(HardwareUiAction::SetAlwaysOnUsb(mode));
                        }
                    }
                });
            });
        });
    });

    ui.add_space(10.0);

    // 3. Display & GPU Working Mode
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Monitor, 15.0, ACCENT_QUIET);
            ui.label(
                RichText::new("Display & Mod GPU (Hybrid / MUX)")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(format!("{}x{}", hw.display.width, hw.display.height))
                    .monospace()
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let od = hw.gamezone_state.overdrive;
                let od_tip = "Overdrive Ecran (LCD Response Time): reduce timpul de răspuns al pixelilor ecranului pentru mai puțin ghosting/blur în jocuri rapide. Este o setare hardware a display-ului, nu deschide un panou nou.";
                if toggle_switch(ui, od, true).on_hover_text(od_tip).clicked() {
                    actions.push(HardwareUiAction::SetOverdrive(!od));
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Overdrive Ecran")
                        .size(12.0)
                        .color(if od { TEXT_PRIMARY } else { TEXT_MUTED }),
                )
                .on_hover_text(od_tip);
            });
        });

        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Refresh Rate").size(12.5).color(TEXT_MUTED));
            ui.add_space(6.0);
            well_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for &hz in &hw.display.supported_rates {
                        let selected = hw.display.current_hz == hz;
                        if segmented_button(ui, &format!("{hz} Hz"), selected, ACCENT_QUIET)
                            .clicked()
                            && !selected
                        {
                            actions.push(HardwareUiAction::SetRefreshRate(hz));
                        }
                    }
                });
            });
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Mod GPU").size(12.5).color(TEXT_MUTED));
            ui.add_space(26.0);
            well_frame().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let cur_gpu = hw.gamezone_state.gpu_mode;
                    for mode in [
                        GpuWorkingMode::Hybrid,
                        GpuWorkingMode::HybridIGpuOnly,
                        GpuWorkingMode::HybridAuto,
                        GpuWorkingMode::DGpuOnly,
                    ] {
                        let selected = cur_gpu == Some(mode);
                        let accent = if mode == GpuWorkingMode::DGpuOnly {
                            ACCENT_PERFORMANCE
                        } else {
                            ACCENT_QUIET
                        };
                        let mode_tip = match mode {
                            GpuWorkingMode::Hybrid => {
                                "Hybrid Mode: dGPU NVIDIA stă în D3Cold sleep (0 W) când nu rulează aplicații 3D și pornește automat la jocuri."
                            }
                            GpuWorkingMode::HybridIGpuOnly => {
                                "Hybrid-iGPU Only: deconectează complet dGPU NVIDIA de pe magistrala PCIe (0 W). Necesită lipsa unui monitor extern pe dGPU și închiderea aplicațiilor care țin placa activă."
                            }
                            GpuWorkingMode::HybridAuto => {
                                "Hybrid-Auto: deconectează automat dGPU doar pe baterie (DC) și îl reconectează automat când laptopul este pe încărcător (AC)."
                            }
                            GpuWorkingMode::DGpuOnly => {
                                "dGPU Only (MUX): conectează ecranul laptopului direct la RTX 4060 (necesită repornirea Windows)."
                            }
                        };
                        let resp = ui
                            .add_enabled_ui(!gpu_mode_switching, |ui| {
                                segmented_button(ui, mode.label(), selected, accent)
                            })
                            .inner
                            .on_hover_text(mode_tip);
                        if resp.clicked() && !selected {
                            actions.push(HardwareUiAction::RequestGpuMode(mode));
                        }
                    }
                });
            });
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Warning, 13.0, ACCENT_WARN);
            ui.label(
                RichText::new(
                    "Trecerea către sau dinspre dGPU Only (MUX) necesită repornirea Windows pentru a intra în efect.",
                )
                .size(11.5)
                .color(TEXT_MUTED),
            );
        });
    });

    ui.add_space(10.0);

    // 4. Dedicated GPU (dGPU) Live State, Running Apps & Restart / Kill Controls
    let dgpu = &telemetry.latest.dgpu;
    let is_mux_only = hw.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly);
    let killable_count = dgpu.processes.iter().filter(|p| p.killable).count();
    let (dgpu_badge, dgpu_col, dgpu_desc) = match dgpu.state {
        DgpuPowerState::PoweredOff => {
            if !dgpu.pnp_present {
                (
                    "Oprit (iGPU Only)".to_string(),
                    ACCENT_OK,
                    "Placa video dedicată NVIDIA este deconectată electric (0 W consum).",
                )
            } else {
                (
                    "Oprit (D3 Sleep)".to_string(),
                    ACCENT_OK,
                    "Placa video dedicată este în sleep D3Cold (0 W) — nicio aplicație activă.",
                )
            }
        }
        DgpuPowerState::Inactive => (
            "Inactiv (Fără aplicații)".to_string(),
            ACCENT_QUIET,
            "dGPU este alimentat (D0), dar nicio aplicație nu îl folosește. Poți folosi Restart dGPU dacă rămâne treaz.",
        ),
        DgpuPowerState::Active => (
            format!("Activ ({} aplicații)", dgpu.processes.len()),
            ACCENT_CUSTOM,
            "Placa video dedicată rulează aplicațiile de mai jos. Oprește-le sau dă Restart dGPU pentru a economisi baterie.",
        ),
        DgpuPowerState::MonitorConnected => (
            "Monitor extern conectat".to_string(),
            ACCENT_WARN,
            "Un monitor extern este conectat direct la ieșirea dGPU, deci placa rămâne activă.",
        ),
    };

    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Power, 15.0, dgpu_col);
            ui.label(
                RichText::new(format!(
                    "Control dGPU — {}",
                    dgpu.name.as_deref().unwrap_or("NVIDIA GeForce RTX")
                ))
                .size(13.5)
                .strong()
                .color(TEXT_PRIMARY),
            );
            status_badge(ui, &dgpu_badge, dgpu_col);
            if dgpu.active {
                if let Some(t) = dgpu.temp_c {
                    status_badge(ui, &format!("{t} °C"), TEXT_MUTED);
                }
                if let Some(w) = dgpu.power_watts {
                    status_badge(ui, &format!("{w:.1} W"), TEXT_MUTED);
                }
            }
        });

        ui.add_space(4.0);
        ui.label(RichText::new(dgpu_desc).size(11.5).color(TEXT_MUTED));
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            let kill_lbl = if killable_count > 0 {
                format!("Oprește aplicații dGPU ({killable_count})")
            } else {
                "Oprește aplicații dGPU".to_string()
            };
            if icon_button(
                ui,
                IconKind::Power,
                &kill_lbl,
                if killable_count > 0 {
                    Some(ACCENT_PERFORMANCE)
                } else {
                    None
                },
                killable_count > 0 && !dgpu_restarting,
            )
            .on_hover_text(
                "Închide toate aplicațiile utilizator care folosesc dGPU (procesele critice de sistem Windows sunt protejate).",
            )
            .clicked()
            {
                actions.push(HardwareUiAction::KillAllDgpuApps);
            }

            let can_restart = dgpu.pnp_present && !is_mux_only && !dgpu_restarting;
            let restart_lbl = if dgpu_restarting {
                "Se repornește dGPU..."
            } else {
                "Restart dGPU"
            };
            if icon_button(
                ui,
                IconKind::Refresh,
                restart_lbl,
                if can_restart { Some(ACCENT_QUIET) } else { None },
                can_restart,
            )
            .on_hover_text(if is_mux_only {
                "Indisponibil în modul dGPU Only (MUX) — placa NVIDIA controlează ecranul principal."
            } else if !dgpu.pnp_present {
                "dGPU este deja oprit electric (Hybrid-iGPU Only)."
            } else {
                "Dezactivează și reactivează placa NVIDIA (exact ca Legion Toolkit) pentru a elibera procesele blocate și a intra în D3 Sleep."
            })
            .clicked()
            {
                actions.push(HardwareUiAction::RestartDgpu);
            }
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        if dgpu.processes.is_empty() {
            ui.label(
                RichText::new("Nicio aplicație nu rulează momentan pe placa video dedicată.")
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        } else {
            ui.label(
                RichText::new("Aplicații active pe dGPU:")
                    .size(12.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            egui::Grid::new("dgpu_processes_grid")
                .striped(true)
                .num_columns(4)
                .spacing([14.0, 5.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Aplicație").size(11.0).color(TEXT_MUTED));
                    ui.label(RichText::new("PID").size(11.0).color(TEXT_MUTED));
                    ui.label(RichText::new("VRAM").size(11.0).color(TEXT_MUTED));
                    ui.label(RichText::new("Acțiune").size(11.0).color(TEXT_MUTED));
                    ui.end_row();

                    for proc in &dgpu.processes {
                        ui.label(
                            RichText::new(&proc.name)
                                .size(12.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(proc.pid.to_string())
                                .monospace()
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        let vram_str = proc
                            .vram_mb
                            .map(|m| format!("{m} MB"))
                            .unwrap_or_else(|| "—".into());
                        ui.label(
                            RichText::new(vram_str)
                                .monospace()
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        if proc.killable {
                            if ui
                                .add_enabled(
                                    !dgpu_restarting,
                                    egui::Button::new(
                                        RichText::new("Oprește").color(ACCENT_PERFORMANCE),
                                    )
                                    .small(),
                                )
                                .clicked()
                            {
                                actions.push(HardwareUiAction::KillDgpuProcess {
                                    pid: proc.pid,
                                    name: proc.name.clone(),
                                });
                            }
                        } else {
                            status_badge(ui, "Sistem", TEXT_MUTED);
                        }
                        ui.end_row();
                    }
                });
        }
    });

    ui.add_space(10.0);

    // 5. White Keyboard Backlight (Off / Low / High) — only shown when hardware supports it
    if hw.keyboard_backlight.supported {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Keyboard, 15.0, ACCENT_QUIET);
                ui.label(
                    RichText::new("Iluminare Tastatură")
                        .size(13.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cur_lbl = hw
                        .keyboard_backlight
                        .state
                        .map(WhiteKeyboardBacklight::label)
                        .unwrap_or("—");
                    status_badge(ui, cur_lbl, ACCENT_QUIET);
                });
            });
            ui.add_space(8.0);

            well_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let cur = hw.keyboard_backlight.state;
                    for state in [
                        WhiteKeyboardBacklight::Off,
                        WhiteKeyboardBacklight::Low,
                        WhiteKeyboardBacklight::High,
                    ] {
                        let selected = cur == Some(state);
                        if segmented_button(ui, state.label(), selected, ACCENT_QUIET).clicked()
                            && !selected
                        {
                            actions.push(HardwareUiAction::SetKeyboardBacklight(state));
                        }
                    }
                });
            });
        });
    }
}

fn kv_stat(ui: &mut Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(RichText::new(label).size(11.0).color(TEXT_MUTED));
        ui.label(
            RichText::new(value)
                .monospace()
                .size(13.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
    });
}
