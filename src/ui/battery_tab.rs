use egui::{Align, Layout, RichText, Ui};

use crate::config::AutomationConfig;
use crate::hardware::energy_drv::{AlwaysOnUsbMode, BatteryChargeMode};
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, labeled_toggle, meter_bar, mono_strong, multi_sparkline, page_header,
    segmented_button, status_badge, strong_text, well_frame, SparklineSeries, ACCENT_OK,
    ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum BatteryUiAction {
    SetBatteryMode(BatteryChargeMode),
    SetNightCharge(bool),
    SetAlwaysOnUsb(AlwaysOnUsbMode),
    OpenAutomation,
}

fn power_driver_unavailable_tip(is_elevated: bool) -> &'static str {
    if is_elevated {
        tr(
            "Unavailable: the Lenovo Power Driver was not detected on this device.",
            "Indisponibil: driverul Lenovo Power nu a fost detectat pe acest dispozitiv.",
        )
    } else {
        tr(
            "Unavailable: requires the Lenovo Power Driver and Administrator privileges.",
            "Indisponibil: necesită driverul Lenovo Power și drepturi de Administrator.",
        )
    }
}

pub fn render_battery_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    automation: &AutomationConfig,
    actions: &mut Vec<BatteryUiAction>,
) {
    page_header(
        ui,
        tr("Battery & Power", "Baterie & Alimentare"),
        tr(
            "Live battery telemetry, charging protection, USB power delivery, and battery automation",
            "Telemetrie baterie în timp real, protecție la încărcare, alimentare USB și automatizare pe baterie",
        ),
    );

    let bat = &telemetry.latest.battery;
    let energy_avail = hw.energy_state.available;
    let driver_tip = power_driver_unavailable_tip(hw.is_elevated);
    let driver_sub_unavail = if hw.is_elevated {
        tr(
            "Lenovo Power Driver not detected on this system",
            "Driverul Lenovo Power nu a fost detectat pe acest sistem",
        )
    } else {
        tr(
            "Requires Lenovo Power Driver and Administrator privileges",
            "Necesită driverul Lenovo Power și drepturi de Administrator",
        )
    };

    // Card 1: Live Battery Telemetry & Health
    card_frame().show(ui, |ui| {
        let state_col = if bat.on_ac {
            ACCENT_OK
        } else if bat.percent <= 20 {
            ACCENT_PERFORMANCE
        } else {
            ACCENT_WARN
        };

        ui.horizontal(|ui| {
            draw_icon(
                ui,
                if bat.on_ac {
                    IconKind::Bolt
                } else {
                    IconKind::Battery
                },
                15.0,
                state_col,
            );
            ui.label(strong_text(
                tr("Live Telemetry & Health", "Telemetrie Live & Sănătate"),
                13.5,
                TEXT_PRIMARY,
            ));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (src_lbl, src_col) = if bat.on_ac && bat.charging {
                    (tr("Charging (AC)", "Se încarcă (AC)"), ACCENT_OK)
                } else if bat.on_ac {
                    (tr("On AC Power", "Pe Încărcător (AC)"), ACCENT_OK)
                } else {
                    (tr("On Battery (DC)", "Pe Baterie (DC)"), ACCENT_WARN)
                };
                status_badge(ui, src_lbl, src_col);
                if let Some(cycles) = bat.cycle_count {
                    let cycle_lbl = if is_ro() {
                        format!("{cycles} cicluri")
                    } else {
                        format!("{cycles} cycles")
                    };
                    status_badge(ui, &cycle_lbl, TEXT_MUTED);
                }
            });
        });

        ui.add_space(10.0);

        // Hero percentage + live progress bar
        let pwr_str = bat
            .power_watts
            .map(|w| format!("{w:+.1} W"))
            .unwrap_or_else(|| "—".into());
        let frac = (bat.percent as f32 / 100.0).clamp(0.0, 1.0);

        ui.horizontal(|ui| {
            ui.label(mono_strong(format!("{}%", bat.percent), 20.0, TEXT_PRIMARY));
            ui.add_space(6.0);
            let charge_detail = if bat.on_ac && bat.charging {
                tr("Charging", "Se încarcă")
            } else if bat.on_ac {
                tr("Plugged in", "Conectat la priză")
            } else {
                tr("Discharging", "Se descarcă")
            };
            ui.label(
                RichText::new(format!("{charge_detail} ·"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.label(
                RichText::new(&pwr_str)
                    .monospace()
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
        });
        ui.add_space(4.0);
        meter_bar(ui, frac, state_col);

        ui.add_space(12.0);

        let cap_str = match (bat.full_charge_capacity_mwh, bat.design_capacity_mwh) {
            (Some(f), Some(d)) => format!("{f} / {d} mWh"),
            _ => "—".into(),
        };
        let bat_stats = [
            (
                tr("Voltage", "Tensiune"),
                bat.voltage_v
                    .map(|v| format!("{v:.2} V"))
                    .unwrap_or_else(|| "—".into()),
            ),
            (tr("Capacity", "Capacitate"), cap_str),
            (
                tr("Health", "Sănătate"),
                bat.health_percent
                    .map(|h| format!("{h:.1}%"))
                    .unwrap_or_else(|| "—".into()),
            ),
        ];
        if ui.available_width() < 460.0 {
            for (idx, (label, value)) in bat_stats.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(6.0);
                }
                kv_stat(ui, label, value);
            }
        } else {
            ui.columns(3, |cols| {
                for (i, (label, value)) in bat_stats.iter().enumerate() {
                    kv_stat(&mut cols[i], label, value);
                }
            });
        }

        ui.add_space(12.0);

        // Live history sparkline from TelemetryStore
        let pct_hist: Vec<f32> = telemetry
            .history
            .iter()
            .map(|s| s.battery.percent as f32)
            .collect();
        let watts_hist: Vec<f32> = telemetry
            .history
            .iter()
            .map(|s| s.battery.power_watts.unwrap_or(0.0).abs())
            .collect();
        let max_w = watts_hist
            .iter()
            .copied()
            .fold(60.0_f32, f32::max)
            .ceil();
        let scale_lbl = format!("0–100%  |  0–{max_w:.0} W");
        let tip = if is_ro() {
            format!("Istoric baterie: {}%  ·  Putere: {pwr_str}", bat.percent)
        } else {
            format!("Battery history: {}%  ·  Power: {pwr_str}", bat.percent)
        };
        let level_series = SparklineSeries {
            label: tr("Level", "Nivel"),
            values: &pct_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: state_col,
            current_text: format!("{}%", bat.percent),
        };
        let power_series = SparklineSeries {
            label: tr("Power", "Putere"),
            values: &watts_hist,
            min_v: 0.0,
            max_v: max_w,
            color: ACCENT_QUIET,
            current_text: pwr_str,
        };
        multi_sparkline(
            ui,
            &[&level_series, &power_series],
            52.0,
            Some(&scale_lbl),
            Some(&tip),
        );
    });

    ui.add_space(10.0);

    // Card 2: Charging Mode, Overnight Charging & Always-On USB
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(
                ui,
                IconKind::Battery,
                15.0,
                if energy_avail { ACCENT_OK } else { ACCENT_WARN },
            );
            ui.label(strong_text(
                tr("Charging & USB Power", "Încărcare & Alimentare USB"),
                13.5,
                TEXT_PRIMARY,
            ));
            ui.label(
                RichText::new(tr("Lenovo Power Driver", "Driver Lenovo Power"))
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if energy_avail {
                    status_badge(ui, tr("Connected", "Conectat"), ACCENT_OK);
                } else if hw.is_elevated {
                    status_badge(
                        ui,
                        tr("Driver Not Detected", "Driver nedetectat"),
                        ACCENT_WARN,
                    );
                } else {
                    status_badge(
                        ui,
                        tr("Requires Administrator", "Necesită Administrator"),
                        ACCENT_WARN,
                    );
                }
            });
        });

        ui.add_space(10.0);

        let charge_supported = hw.energy_state.battery_mode.is_some();
        let charge_avail = energy_avail && charge_supported;
        let charge_tip = if !energy_avail {
            driver_tip
        } else {
            tr(
                "Unavailable: battery firmware did not report a supported charging mode.",
                "Indisponibil: firmware-ul bateriei nu a raportat un mod de încărcare suportat.",
            )
        };

        egui::Grid::new("battery_charge_mode_grid")
            .num_columns(2)
            .min_col_width(115.0)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                let charge_lbl = ui.label(
                    RichText::new(tr("Charging Mode", "Mod de Încărcare"))
                        .size(12.5)
                        .color(TEXT_MUTED),
                );
                if !charge_avail {
                    charge_lbl.on_hover_text(charge_tip);
                }
                ui.add_enabled_ui(charge_avail, |ui| {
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
                                let resp = segmented_button(ui, mode.label(), selected, accent)
                                    .on_disabled_hover_text(charge_tip);
                                if resp.clicked() && !selected {
                                    actions.push(BatteryUiAction::SetBatteryMode(mode));
                                }
                            }
                        });
                    });
                });
                ui.end_row();
            });

        ui.add_space(6.0);
        let mode_hint = if !energy_avail {
            driver_sub_unavail
        } else {
            match hw.energy_state.battery_mode {
                Some(BatteryChargeMode::Conservation) => tr(
                    "Conservation caps charge around 75–80% to extend long-term battery lifespan while plugged in.",
                    "Conservarea limitează încărcarea la ~75–80% pentru a prelungi durata de viață a bateriei la priză.",
                ),
                Some(BatteryChargeMode::RapidCharge) => tr(
                    "Rapid Charge delivers faster charging at higher current when you need a quick top-up.",
                    "Încărcarea Rapidă livrează curent mărit când ai nevoie de autonomie rapid.",
                ),
                Some(BatteryChargeMode::Normal) => tr(
                    "Normal mode charges the battery to 100% at standard speed.",
                    "Modul Normal încarcă bateria la 100% la viteză standard.",
                ),
                None => tr(
                    "Charging mode could not be read from battery firmware.",
                    "Modul de încărcare nu a putut fi citit din firmware-ul bateriei.",
                ),
            }
        };
        ui.label(RichText::new(mode_hint).size(11.5).color(TEXT_MUTED));

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        let night_supported = hw.energy_state.night_charge_enabled.is_some();
        let night_on = hw.energy_state.night_charge_enabled.unwrap_or(false);
        let night_sub = if !energy_avail {
            driver_sub_unavail
        } else if !night_supported {
            tr(
                "Reported unsupported by battery firmware",
                "Raportat nesuportat de firmware-ul bateriei",
            )
        } else if night_on {
            tr(
                "Slow charging and overnight protection (On)",
                "Încărcare lentă și protecție pe timpul nopții (Pornit)",
            )
        } else {
            tr(
                "Reduces battery wear when plugged in overnight",
                "Reduce stresul bateriei când laptopul rămâne la priză peste noapte",
            )
        };
        if labeled_toggle(
            ui,
            IconKind::Moon,
            tr("Overnight Charging", "Încărcare de Noapte"),
            Some(night_sub),
            night_on,
            energy_avail && night_supported,
        ) {
            actions.push(BatteryUiAction::SetNightCharge(!night_on));
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        let usb_supported = hw.energy_state.always_on_usb.is_some();
        let usb_avail = energy_avail && usb_supported;
        let usb_tip = if !energy_avail {
            driver_tip
        } else {
            tr(
                "Unavailable: firmware did not report Always-On USB state.",
                "Indisponibil: firmware-ul nu a raportat starea Always-On USB.",
            )
        };
        egui::Grid::new("battery_always_on_usb_grid")
            .num_columns(2)
            .min_col_width(115.0)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                let usb_lbl =
                    ui.label(RichText::new("Always-On USB").size(12.5).color(TEXT_MUTED));
                if !usb_avail {
                    usb_lbl.on_hover_text(usb_tip);
                }
                ui.add_enabled_ui(usb_avail, |ui| {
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
                                let resp =
                                    segmented_button(ui, mode.label(), selected, ACCENT_QUIET)
                                        .on_disabled_hover_text(usb_tip);
                                if resp.clicked() && !selected {
                                    actions.push(BatteryUiAction::SetAlwaysOnUsb(mode));
                                }
                            }
                        });
                    });
                });
                ui.end_row();
            });
        ui.add_space(6.0);
        let usb_sub = if !usb_avail {
            usb_tip
        } else {
            tr(
                "Controls whether USB ports keep charging external devices during Sleep or Shutdown.",
                "Controlează dacă porturile USB continuă să încarce dispozitive externe în Sleep sau Shutdown.",
            )
        };
        ui.label(RichText::new(usb_sub).size(11.5).color(TEXT_MUTED));
    });

    ui.add_space(10.0);

    // Card 3: Compact Battery Automation Summary Strip
    let dc_rule_active = automation.enabled && automation.on_battery.enabled;
    card_frame().show(ui, |ui| {
        let wide_strip = ui.available_width() >= 650.0;
        let render_header_and_badge = |ui: &mut Ui| {
            draw_icon(
                ui,
                IconKind::Automation,
                15.0,
                if dc_rule_active {
                    ACCENT_OK
                } else {
                    TEXT_MUTED
                },
            );
            ui.label(strong_text(
                tr("Battery Automation", "Automatizare Baterie"),
                13.5,
                TEXT_PRIMARY,
            ));
            if dc_rule_active {
                status_badge(
                    ui,
                    tr("On Battery (DC) Active", "Regulă pe Baterie (DC) Activă"),
                    ACCENT_OK,
                );
            } else if !automation.enabled {
                status_badge(
                    ui,
                    tr("Automation Paused", "Automatizări Oprite"),
                    TEXT_MUTED,
                );
            } else {
                status_badge(
                    ui,
                    tr(
                        "On Battery (DC) Disabled",
                        "Regulă pe Baterie (DC) Dezactivată",
                    ),
                    TEXT_MUTED,
                );
            }
        };

        if wide_strip {
            ui.horizontal(|ui| {
                render_header_and_badge(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(
                        ui,
                        IconKind::Automation,
                        tr("Configure Battery Rules", "Configurează Reguli Baterie"),
                        Some(ACCENT_QUIET),
                        true,
                    )
                    .clicked()
                    {
                        actions.push(BatteryUiAction::OpenAutomation);
                    }
                });
            });
            ui.add_space(6.0);
            let summary_text = format_dc_rule_summary(automation);
            ui.label(RichText::new(summary_text).size(11.5).color(TEXT_MUTED));
        } else {
            ui.horizontal_wrapped(|ui| {
                render_header_and_badge(ui);
            });
            ui.add_space(6.0);
            let summary_text = format_dc_rule_summary(automation);
            ui.label(RichText::new(summary_text).size(11.5).color(TEXT_MUTED));
            ui.add_space(8.0);
            if icon_button(
                ui,
                IconKind::Automation,
                tr("Configure Battery Rules", "Configurează Reguli Baterie"),
                Some(ACCENT_QUIET),
                true,
            )
            .clicked()
            {
                actions.push(BatteryUiAction::OpenAutomation);
            }
        }
    });
}

fn format_dc_rule_summary(automation: &AutomationConfig) -> String {
    if !automation.enabled {
        return tr(
            "Power-source automation is currently paused. Enable it in Automation to automatically switch power mode, refresh rate, or lighting on battery.",
            "Automatizarea pe sursă de alimentare este oprită momentan. Activeaz-o în Automatizări pentru a schimba automat modul de putere, rata de refresh sau iluminarea pe baterie.",
        )
        .to_string();
    }
    if !automation.on_battery.enabled {
        return tr(
            "The On Battery (DC) automation rule is disabled. Enable it in Automation to save battery automatically when unplugged.",
            "Regula de automatizare Pe Baterie (DC) este dezactivată. Activeaz-o în Automatizări pentru a economisi baterie automat când scoți încărcătorul.",
        )
        .to_string();
    }

    let rule = &automation.on_battery;
    let mut parts: Vec<String> = Vec::new();
    if let Some(mode) = rule.power_mode {
        parts.push(if is_ro() {
            format!("Mod: {}", mode.label())
        } else {
            format!("Mode: {}", mode.label())
        });
    }
    if let Some(hz) = rule.refresh_rate_hz {
        parts.push(format!("{hz} Hz"));
    }
    if let Some(od) = rule.overdrive {
        parts.push(if od {
            tr("Overdrive On", "Overdrive Pornit").to_string()
        } else {
            tr("Overdrive Off", "Overdrive Oprit").to_string()
        });
    }
    if let Some(kb) = rule.keyboard_brightness {
        let lvl = match kb {
            0 => tr("Off", "Oprit"),
            1 => tr("Low", "Scăzut"),
            _ => tr("High", "Ridicat"),
        };
        parts.push(if is_ro() {
            format!("Tastatură: {lvl}")
        } else {
            format!("Keyboard: {lvl}")
        });
    }
    if rule.disable_full_speed {
        parts.push(tr("Disable Full Speed", "Oprește Full Speed").to_string());
    }

    if parts.is_empty() {
        tr(
            "On Battery (DC) rule is enabled with no actions configured yet.",
            "Regula Pe Baterie (DC) este activă, fără acțiuni configurate momentan.",
        )
        .to_string()
    } else if is_ro() {
        format!("La trecerea pe baterie: {}", parts.join(" · "))
    } else {
        format!("When unplugged: {}", parts.join(" · "))
    }
}

fn kv_stat(ui: &mut Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(RichText::new(label).size(11.0).color(TEXT_MUTED));
        ui.label(mono_strong(value, 13.0, TEXT_PRIMARY));
    });
}
