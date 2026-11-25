use egui::{Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui, Vec2};

use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, labeled_toggle, meter_bar, mode_color, page_header, segmented_button,
    sparkline, status_badge, well_frame, ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE,
    ACCENT_QUIET, ACCENT_WARN, BG_CARD, BG_HOVER, BORDER_STRONG, BORDER_SUBTLE, TEXT_DISABLED,
    TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum DashboardAction {
    SetPowerMode(PowerMode),
    SetAiEngine(bool),
    OpenCustomEditor,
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
    ai_engine_pref: bool,
    actions: &mut Vec<DashboardAction>,
) {
    page_header(
        ui,
        "Dashboard",
        "Control rapid moduri de putere, telemetrie live și comutatoare hardware",
    );

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    let ai_active = hw.gamezone_state.intelligent_submode > 0 || ai_engine_pref;

    // 1. Directly Clickable 4-Tile Power Mode Strip
    //    - Balanced (when active): inline AI Engine toggle button
    //    - Custom (when active): inline Edit button to configure limits & curve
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
            let outcome = power_mode_tile(
                &mut cols[idx],
                mode,
                desc,
                active,
                blocked_by_battery,
                hw.gamezone_caps.ai_mode_supported,
                ai_active,
            );
            match outcome {
                TileOutcome::SelectMode => actions.push(DashboardAction::SetPowerMode(mode)),
                TileOutcome::ToggleAiEngine => actions.push(DashboardAction::SetAiEngine(!ai_active)),
                TileOutcome::OpenCustomEditor => actions.push(DashboardAction::OpenCustomEditor),
                TileOutcome::None => {}
            }
        }
    });

    ui.add_space(12.0);

    // 2. Live Precision Telemetry Grid (2x2)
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

    ui.columns(2, |cols| {
        // CPU Card
        card_frame().show(&mut cols[0], |ui| {
            let temp_color = temp_badge_color(latest.cpu_temp_c);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Procesor")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(RichText::new("Ryzen 5 7640HS").size(11.5).color(TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    status_badge(ui, &format!("{} °C", latest.cpu_temp_c), temp_color);
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:5.1}%", latest.cpu_usage_pct))
                        .monospace()
                        .size(22.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{} MHz   ·   RAM {:.1} / {:.1} GB",
                        latest.cpu_freq_mhz, latest.ram_used_gb, latest.ram_total_gb
                    ))
                    .monospace()
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
            });

            ui.add_space(6.0);
            meter_bar(ui, (latest.cpu_usage_pct / 100.0).clamp(0.0, 1.0), ACCENT_QUIET);
            ui.add_space(6.0);
            sparkline(ui, &cpu_temps, 30.0, 100.0, temp_color, 34.0);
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
                ui.label(RichText::new(gpu_label).size(13.0).strong().color(TEXT_PRIMARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if latest.dgpu.active || gpu_temp > 0 {
                        status_badge(ui, &format!("{gpu_temp} °C"), temp_color);
                    } else {
                        status_badge(ui, "dGPU Sleep", TEXT_MUTED);
                    }
                });
            });

            ui.add_space(6.0);
            if latest.dgpu.active {
                let pwr = latest
                    .dgpu
                    .power_watts
                    .map(|w| format!("{w:.1} W"))
                    .unwrap_or_else(|| "— W".into());
                let load_u = latest.dgpu.utilization_pct.unwrap_or(0);
                let vram = match (latest.dgpu.vram_used_mb, latest.dgpu.vram_total_mb) {
                    (Some(u), Some(t)) => format!("   ·   VRAM {u} / {t} MB"),
                    _ => String::new(),
                };
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{load_u:3}%"))
                            .monospace()
                            .size(22.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("{pwr}{vram}"))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
                ui.add_space(6.0);
                meter_bar(ui, (load_u as f32 / 100.0).clamp(0.0, 1.0), ACCENT_CUSTOM);
            } else {
                let mode_str = hw
                    .gamezone_state
                    .gpu_mode
                    .map(|m| m.label())
                    .unwrap_or("Hybrid");
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("iGPU Activ")
                            .size(20.0)
                            .strong()
                            .color(ACCENT_OK),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("dGPU oprit · {mode_str}"))
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                });
                ui.add_space(8.0);
                meter_bar(ui, 0.0, ACCENT_OK);
            }

            ui.add_space(6.0);
            sparkline(ui, &gpu_temps, 30.0, 95.0, ACCENT_CUSTOM, 34.0);
        });
    });

    ui.add_space(10.0);

    ui.columns(2, |cols| {
        // Fans Card (dynamically scales above 5200 RPM if hardware spins higher)
        let peak_rpm = latest.fan1_rpm.max(latest.fan2_rpm);
        let hist_peak = fan1_hist.iter().copied().fold(0.0_f32, f32::max) as u32;
        let bios_table_max = hw.gamezone_caps.fan_max_speed.max(5200);
        let scale_max = bios_table_max.max(peak_rpm).max(hist_peak);

        card_frame().show(&mut cols[0], |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Fan, 14.0, ACCENT_QUIET);
                ui.label(
                    RichText::new("Ventilatoare")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if hw.gamezone_state.fan_cooling_boost {
                        status_badge(ui, "MAX BOOST", ACCENT_PERFORMANCE);
                    } else if hw.gamezone_state.fan_full_speed {
                        status_badge(ui, "FULL SPEED", ACCENT_PERFORMANCE);
                    } else {
                        status_badge(ui, &format!("Curbă {bios_table_max} RPM"), TEXT_MUTED);
                    }
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("CPU").size(11.5).color(TEXT_MUTED));
                ui.label(
                    RichText::new(format!("{:4} RPM", latest.fan1_rpm))
                        .monospace()
                        .size(17.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(14.0);
                ui.label(RichText::new("GPU").size(11.5).color(TEXT_MUTED));
                ui.label(
                    RichText::new(format!("{:4} RPM", latest.fan2_rpm))
                        .monospace()
                        .size(17.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });

            ui.add_space(6.0);
            meter_bar(
                ui,
                (peak_rpm as f32 / scale_max as f32).clamp(0.0, 1.0),
                if hw.gamezone_state.fan_full_speed || hw.gamezone_state.fan_cooling_boost {
                    ACCENT_PERFORMANCE
                } else {
                    ACCENT_QUIET
                },
            );
            ui.add_space(6.0);
            sparkline(ui, &fan1_hist, 0.0, scale_max as f32, ACCENT_QUIET, 32.0);
        });

        // Battery Card
        card_frame().show(&mut cols[1], |ui| {
            let bat = &latest.battery;
            ui.horizontal(|ui| {
                draw_icon(
                    ui,
                    if bat.on_ac {
                        IconKind::Bolt
                    } else {
                        IconKind::Battery
                    },
                    14.0,
                    if bat.on_ac { ACCENT_OK } else { ACCENT_WARN },
                );
                ui.label(
                    RichText::new("Baterie & Alimentare")
                        .size(13.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if bat.on_ac {
                        status_badge(ui, "Pe Încărcător (AC)", ACCENT_OK);
                    } else {
                        status_badge(ui, "Pe Baterie (DC)", ACCENT_WARN);
                    }
                });
            });

            ui.add_space(6.0);
            let pwr_str = bat
                .power_watts
                .map(|w| format!("{w:+.1} W"))
                .unwrap_or_else(|| "— W".into());
            let health_str = bat
                .health_percent
                .map(|h| format!("Health {h:.1}%"))
                .unwrap_or_else(|| "Health —".into());

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:3}%", bat.percent))
                        .monospace()
                        .size(22.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{pwr_str}   ·   {health_str}"))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            });

            ui.add_space(6.0);
            let frac = (bat.percent as f32 / 100.0).clamp(0.0, 1.0);
            let bar_col = if bat.on_ac {
                ACCENT_OK
            } else if bat.percent <= 20 {
                ACCENT_PERFORMANCE
            } else {
                ACCENT_WARN
            };
            meter_bar(ui, frac, bar_col);

            ui.add_space(8.0);
            let mode_text = hw
                .energy_state
                .battery_mode
                .map(BatteryChargeMode::label)
                .unwrap_or("Indisponibil");
            let cap_str = match (bat.full_charge_capacity_mwh, bat.design_capacity_mwh) {
                (Some(f), Some(d)) => format!("   ·   {f}/{d} mWh"),
                _ => String::new(),
            };
            ui.label(
                RichText::new(format!("Mod încărcare: {mode_text}{cap_str}"))
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        });
    });

    ui.add_space(12.0);

    // 3. Unified Quick Controls Panel
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Comutatoare Rapide")
                    .size(13.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Quick Refresh Rate toggle (prefer 60 Hz <-> Max Hz)
                if let Some(&max_hz) = hw.display.supported_rates.last() {
                    let low_hz = preferred_low_refresh_rate(&hw.display.supported_rates);
                    if low_hz != max_hz {
                        let cur = hw.display.current_hz;
                        let target = if cur == max_hz { low_hz } else { max_hz };
                        if icon_button(
                            ui,
                            IconKind::Monitor,
                            &format!("{cur} Hz -> {target} Hz"),
                            None,
                            true,
                        )
                        .clicked()
                        {
                            actions.push(DashboardAction::SetRefreshRate(target));
                        }
                    }
                }

                // Segmented White Keyboard Backlight (Off | Low | High)
                if hw.keyboard_backlight.supported {
                    let cur = hw.keyboard_backlight.state;
                    well_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            ui.add_space(4.0);
                            draw_icon(ui, IconKind::Keyboard, 13.5, TEXT_MUTED);
                            ui.add_space(3.0);
                            for state in [
                                WhiteKeyboardBacklight::Off,
                                WhiteKeyboardBacklight::Low,
                                WhiteKeyboardBacklight::High,
                            ] {
                                let selected = cur == Some(state);
                                if segmented_button(ui, state.label(), selected, ACCENT_QUIET)
                                    .clicked()
                                    && !selected
                                {
                                    actions.push(DashboardAction::SetKeyboardBacklight(state));
                                }
                            }
                        });
                    });
                }
            });
        });

        ui.add_space(8.0);

        ui.columns(4, |cols| {
            let fs = hw.gamezone_state.fan_full_speed;
            let fs_sub = if fs {
                Some("Activ (EC Max)")
            } else if !on_ac {
                Some("Necesită AC")
            } else {
                Some("Oprit")
            };
            if labeled_toggle(
                &mut cols[0],
                IconKind::Fan,
                "Full Speed",
                fs_sub,
                fs,
                on_ac || fs,
            ) {
                actions.push(DashboardAction::SetFullSpeed(!fs));
            }

            let cons = hw.energy_state.battery_mode == Some(BatteryChargeMode::Conservation);
            if labeled_toggle(
                &mut cols[1],
                IconKind::Battery,
                "Conservation",
                Some(if cons { "Limită 75–80%" } else { "Oprit" }),
                cons,
                hw.energy_state.available,
            ) {
                let next = if cons {
                    BatteryChargeMode::Normal
                } else {
                    BatteryChargeMode::Conservation
                };
                actions.push(DashboardAction::SetBatteryMode(next));
            }

            let rapid = hw.energy_state.battery_mode == Some(BatteryChargeMode::RapidCharge);
            if labeled_toggle(
                &mut cols[2],
                IconKind::Bolt,
                "Rapid Charge",
                Some(if rapid { "Încărcare rapidă" } else { "Oprit" }),
                rapid,
                hw.energy_state.available,
            ) {
                let next = if rapid {
                    BatteryChargeMode::Normal
                } else {
                    BatteryChargeMode::RapidCharge
                };
                actions.push(DashboardAction::SetBatteryMode(next));
            }

            let win_locked = hw.gamezone_state.win_key_locked;
            if labeled_toggle(
                &mut cols[3],
                IconKind::Lock,
                "Win Key Lock",
                Some(if win_locked { "Blocat" } else { "Activ" }),
                win_locked,
                true,
            ) {
                actions.push(DashboardAction::SetWinKeyLock(!win_locked));
            }
        });
    });
}

enum TileOutcome {
    None,
    SelectMode,
    ToggleAiEngine,
    OpenCustomEditor,
}

fn power_mode_tile(
    ui: &mut Ui,
    mode: PowerMode,
    desc: &str,
    active: bool,
    blocked: bool,
    ai_supported: bool,
    ai_active: bool,
) -> TileOutcome {
    let accent = if blocked {
        TEXT_DISABLED
    } else {
        mode_color(mode)
    };
    let clickable = !active && !blocked;

    let id = ui.id().with(("pm_tile", mode.label()));
    let hovered = clickable && ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));

    let fill = if active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 20)
    } else if hovered {
        BG_HOVER
    } else {
        BG_CARD
    };

    let border = if active {
        Stroke::new(
            1.5_f32,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 190),
        )
    } else if hovered {
        Stroke::new(1.0_f32, BORDER_STRONG)
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };

    let mut inner_outcome = TileOutcome::None;

    let frame_resp = Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_height(98.0);
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                let dot_color = if blocked { TEXT_DISABLED } else { accent };
                ui.painter().circle_filled(dot_rect.center(), 4.0, dot_color);
                if active {
                    ui.painter().circle_stroke(
                        dot_rect.center(),
                        6.0,
                        Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                accent.r(),
                                accent.g(),
                                accent.b(),
                                100,
                            ),
                        ),
                    );
                }

                ui.label(
                    RichText::new(mode.label())
                        .size(14.5)
                        .strong()
                        .color(if blocked { TEXT_DISABLED } else { TEXT_PRIMARY }),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if active {
                        status_badge(ui, "ACTIV", accent);
                    } else if blocked {
                        status_badge(ui, "Necesită AC", ACCENT_WARN);
                    }
                });
            });

            ui.add_space(5.0);
            ui.label(
                RichText::new(desc)
                    .size(11.5)
                    .color(if blocked { TEXT_DISABLED } else { TEXT_MUTED }),
            );
            ui.label(
                RichText::new(mode.led_hint())
                    .size(10.5)
                    .color(TEXT_DISABLED),
            );

            // Contextual footer actions inside Balanced (AI Engine) and Custom (Edit) tiles
            if active && mode == PowerMode::Balanced && ai_supported {
                ui.add_space(6.0);
                let label = if ai_active {
                    "AI Engine: Pornit"
                } else {
                    "AI Engine: Oprit"
                };
                let btn_accent = if ai_active { Some(ACCENT_QUIET) } else { None };
                if icon_button(ui, IconKind::Bolt, label, btn_accent, true).clicked() {
                    inner_outcome = TileOutcome::ToggleAiEngine;
                }
            } else if active && mode == PowerMode::Custom {
                ui.add_space(6.0);
                if icon_button(ui, IconKind::Sliders, "Editează", Some(ACCENT_CUSTOM), true)
                    .clicked()
                {
                    inner_outcome = TileOutcome::OpenCustomEditor;
                }
            } else if !active && mode == PowerMode::Balanced && ai_supported && ai_active {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("AI Engine: activat")
                        .size(10.5)
                        .color(ACCENT_QUIET),
                );
            }
        });

    // Only attach whole-tile click sensor when the tile is actually selectable
    // so inner buttons on active Balanced / Custom cards get clean click focus.
    if clickable {
        let interact = ui.interact(frame_resp.response.rect, id, Sense::click());
        ui.data_mut(|d| d.insert_temp(id, interact.hovered()));
        if interact.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if interact.clicked() {
            return TileOutcome::SelectMode;
        }
    } else {
        ui.data_mut(|d| d.insert_temp(id, false));
    }

    inner_outcome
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
