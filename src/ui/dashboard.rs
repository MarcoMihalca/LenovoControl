use egui::{Color32, RichText, Ui};

use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::theme::{
    accent_card_frame, card_frame, mode_color, pill, section_title, sparkline, ACCENT_CUSTOM,
    ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum DashboardAction {
    SetPowerMode(PowerMode),
    SetFullSpeed(bool),
    SetBatteryMode(BatteryChargeMode),
    SetRefreshRate(u32),
    SetWinKeyLock(bool),
    SetKeyboardBacklight(WhiteKeyboardBacklight),
}

pub fn preferred_low_refresh_rate(rates: &[u32]) -> u32 {
    if rates.contains(&60) {
        60
    } else {
        rates.first().copied().unwrap_or(60)
    }
}

pub fn render_dashboard(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    actions: &mut Vec<DashboardAction>,
) {
    section_title(
        ui,
        "Dashboard — Lenovo LOQ 15APH8",
        "Control rapid moduri de putere, telemetrie live și comutatoare hardware",
    );

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // 1. Power Mode Selector Cards (4 columns)
    ui.columns(4, |cols| {
        let modes = [
            (PowerMode::Quiet, "Silențios & autonomie", false),
            (PowerMode::Balanced, "Echilibrat zilnic", false),
            (PowerMode::Performance, "Putere maximă jocuri", true),
            (PowerMode::Custom, "Curbe & limite proprii", true),
        ];
        for (idx, (mode, desc, needs_ac)) in modes.into_iter().enumerate() {
            let active = hw.gamezone_state.power_mode == Some(mode);
            let blocked_by_battery = needs_ac && !on_ac;
            let accent = if blocked_by_battery {
                TEXT_MUTED
            } else {
                mode_color(mode)
            };
            accent_card_frame(accent, active).show(&mut cols[idx], |ui| {
                ui.set_min_height(92.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(mode.label()).size(16.0).strong().color(accent));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if active {
                            pill(ui, "ACTIV", accent);
                        } else if blocked_by_battery {
                            pill(ui, "Necesită AC", ACCENT_WARN);
                        }
                    });
                });
                ui.label(RichText::new(desc).size(11.5).color(TEXT_MUTED));
                ui.label(RichText::new(mode.led_hint()).size(10.5).color(TEXT_MUTED));
                ui.add_space(6.0);
                let btn_label = if active {
                    "Selectat"
                } else if blocked_by_battery {
                    "Conectează AC"
                } else {
                    "Activează"
                };
                if ui
                    .add_enabled(
                        !active && !blocked_by_battery,
                        egui::Button::new(btn_label)
                            .min_size(egui::vec2(ui.available_width(), 26.0)),
                    )
                    .clicked()
                {
                    actions.push(DashboardAction::SetPowerMode(mode));
                }
            });
        }
    });

    ui.add_space(12.0);

    // 2. Live Telemetry Grid (2x2)
    let latest = &telemetry.latest;
    let cpu_temps: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.cpu_temp_c as f32)
        .collect();
    let gpu_temps: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.gpu_temp_c as f32)
        .collect();
    let fan1_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.fan1_rpm as f32)
        .collect();
    let cpu_load_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.cpu_usage_pct)
        .collect();

    ui.columns(2, |cols| {
        // CPU Card
        card_frame().show(&mut cols[0], |ui| {
            let temp_color = temp_badge_color(latest.cpu_temp_c);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Procesor (Ryzen 5 7640HS)").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pill(ui, &format!("{} °C", latest.cpu_temp_c), temp_color);
                });
            });
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:.1}%", latest.cpu_usage_pct))
                        .size(22.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "@ {} MHz  |  RAM: {:.1} / {:.1} GB",
                        latest.cpu_freq_mhz, latest.ram_used_gb, latest.ram_total_gb
                    ))
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
            });
            ui.add_space(4.0);
            sparkline(ui, &cpu_temps, 30.0, 100.0, temp_color, 44.0);
            ui.add_space(3.0);
            sparkline(ui, &cpu_load_hist, 0.0, 100.0, ACCENT_QUIET, 24.0);
        });

        // GPU Card
        card_frame().show(&mut cols[1], |ui| {
            let gpu_label = latest
                .dgpu
                .name
                .as_deref()
                .unwrap_or("GPU (Hybrid / iGPU)");
            let gpu_temp = latest.dgpu.temp_c.unwrap_or(latest.gpu_temp_c);
            let temp_color = if latest.dgpu.active || gpu_temp > 0 {
                temp_badge_color(gpu_temp)
            } else {
                TEXT_MUTED
            };

            ui.horizontal(|ui| {
                ui.label(RichText::new(gpu_label).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if latest.dgpu.active || gpu_temp > 0 {
                        pill(ui, &format!("{gpu_temp} °C"), temp_color);
                    } else {
                        pill(ui, "dGPU Sleep", TEXT_MUTED);
                    }
                });
            });

            if latest.dgpu.active {
                let pwr = latest
                    .dgpu
                    .power_watts
                    .map(|w| format!("{w:.1} W"))
                    .unwrap_or_else(|| "—".into());
                let load = latest
                    .dgpu
                    .utilization_pct
                    .map(|u| format!("{u}%"))
                    .unwrap_or_else(|| "—".into());
                let vram = match (latest.dgpu.vram_used_mb, latest.dgpu.vram_total_mb) {
                    (Some(u), Some(t)) => format!("{u} / {t} MB VRAM"),
                    _ => String::new(),
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(load).size(22.0).strong());
                    ui.label(
                        RichText::new(format!("Putere: {pwr}  {vram}"))
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("iGPU Activ").size(20.0).strong().color(ACCENT_OK));
                    ui.label(
                        RichText::new("dGPU oprit pentru economie de energie")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                });
            }
            ui.add_space(4.0);
            sparkline(ui, &gpu_temps, 30.0, 95.0, ACCENT_CUSTOM, 71.0);
        });
    });

    ui.add_space(10.0);

    ui.columns(2, |cols| {
        // Fans Card
        card_frame().show(&mut cols[0], |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Ventilatoare Sistem").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if hw.gamezone_state.fan_full_speed {
                        pill(ui, "FULL SPEED", ACCENT_PERFORMANCE);
                    } else {
                        pill(
                            ui,
                            &format!("Max {} RPM", hw.gamezone_caps.fan_max_speed.max(5200)),
                            ACCENT_QUIET,
                        );
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Fan 1: {} RPM", latest.fan1_rpm))
                        .size(17.0)
                        .strong(),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new(format!("Fan 2: {} RPM", latest.fan2_rpm))
                        .size(17.0)
                        .strong(),
                );
            });
            ui.add_space(4.0);
            sparkline(
                ui,
                &fan1_hist,
                0.0,
                hw.gamezone_caps.fan_max_speed.max(5200) as f32,
                ACCENT_QUIET,
                42.0,
            );
        });

        // Battery Card
        card_frame().show(&mut cols[1], |ui| {
            let bat = &latest.battery;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Baterie & Alimentare").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if bat.on_ac {
                        pill(ui, "Pe Încărcător (AC)", ACCENT_OK);
                    } else {
                        pill(ui, "Pe Baterie (DC)", ACCENT_WARN);
                    }
                });
            });
            let pwr_str = bat
                .power_watts
                .map(|w| format!("{w:+.1} W"))
                .unwrap_or_else(|| "— W".into());
            let health_str = bat
                .health_percent
                .map(|h| format!("Health: {h:.1}%"))
                .unwrap_or_else(|| "Health: —".into());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{}%", bat.percent))
                        .size(22.0)
                        .strong(),
                );
                ui.label(
                    RichText::new(format!("{pwr_str}  |  {health_str}"))
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
            });
            ui.add_space(4.0);
            let mode_text = hw
                .energy_state
                .battery_mode
                .map(BatteryChargeMode::label)
                .unwrap_or("Indisponibil");
            ui.label(RichText::new(format!("Mod încărcare: {mode_text}")).size(12.0).color(TEXT_MUTED));
            let frac = (bat.percent as f32 / 100.0).clamp(0.0, 1.0);
            ui.add(egui::ProgressBar::new(frac).desired_height(10.0));
        });
    });

    ui.add_space(12.0);

    // 3. Quick Toggles Row
    card_frame().show(ui, |ui| {
        ui.label(RichText::new("Comutatoare Rapide").strong());
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let fs = hw.gamezone_state.fan_full_speed;
            let fs_resp = ui.add_enabled(
                on_ac || fs,
                egui::SelectableLabel::new(
                    fs,
                    if fs {
                        "🌀 Full Speed: PORNIT"
                    } else if !on_ac {
                        "🌀 Full Speed (Necesită AC)"
                    } else {
                        "🌀 Full Speed: Oprit"
                    },
                ),
            );
            if fs_resp.clicked() {
                actions.push(DashboardAction::SetFullSpeed(!fs));
            }

            let cons = hw.energy_state.battery_mode == Some(BatteryChargeMode::Conservation);
            if ui
                .selectable_label(
                    cons,
                    if cons {
                        "🔋 Conservation: PORNIT"
                    } else {
                        "🔋 Conservation: Oprit"
                    },
                )
                .clicked()
            {
                let next = if cons {
                    BatteryChargeMode::Normal
                } else {
                    BatteryChargeMode::Conservation
                };
                actions.push(DashboardAction::SetBatteryMode(next));
            }

            let rapid = hw.energy_state.battery_mode == Some(BatteryChargeMode::RapidCharge);
            if ui
                .selectable_label(
                    rapid,
                    if rapid {
                        "⚡ Rapid Charge: PORNIT"
                    } else {
                        "⚡ Rapid Charge: Oprit"
                    },
                )
                .clicked()
            {
                let next = if rapid {
                    BatteryChargeMode::Normal
                } else {
                    BatteryChargeMode::RapidCharge
                };
                actions.push(DashboardAction::SetBatteryMode(next));
            }

            let win_locked = hw.gamezone_state.win_key_locked;
            if ui
                .selectable_label(
                    win_locked,
                    if win_locked {
                        "🔒 Win Key: BLOCAT"
                    } else {
                        "🔓 Win Key: Activ"
                    },
                )
                .clicked()
            {
                actions.push(DashboardAction::SetWinKeyLock(!win_locked));
            }

            // Quick Refresh Rate toggle (prefer 60 Hz <-> Max Hz)
            if let Some(&max_hz) = hw.display.supported_rates.last() {
                let low_hz = preferred_low_refresh_rate(&hw.display.supported_rates);
                if low_hz != max_hz {
                    let cur = hw.display.current_hz;
                    let target = if cur == max_hz { low_hz } else { max_hz };
                    if ui.button(format!("🖥 {cur} Hz -> {target} Hz")).clicked() {
                        actions.push(DashboardAction::SetRefreshRate(target));
                    }
                }
            }

            // Quick Keyboard Backlight cycle (Off -> Low -> High -> Off)
            if hw.keyboard_backlight.supported {
                let cur = hw
                    .keyboard_backlight
                    .state
                    .unwrap_or(WhiteKeyboardBacklight::Off);
                let next = cur.next_cycle();
                if ui
                    .button(format!("⌨ Tastatură: {}", cur.label()))
                    .clicked()
                {
                    actions.push(DashboardAction::SetKeyboardBacklight(next));
                }
            }
        });
    });
}

fn temp_badge_color(temp: u32) -> Color32 {
    if temp >= 88 {
        ACCENT_PERFORMANCE
    } else if temp >= 72 {
        ACCENT_WARN
    } else {
        ACCENT_OK
    }
}
