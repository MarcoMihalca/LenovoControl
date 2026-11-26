use egui::{
    Align, Color32, CornerRadius, Frame, Id, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2,
};

use crate::automation::ai_engine::AiEngineStatus;
use crate::config::{default_dashboard_cards, CardGraphMode, DashboardCardId, DashboardCardSlot};
use crate::hardware::dgpu::DgpuPowerState;
use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::{GpuWorkingMode, PowerMode};
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, labeled_toggle, meter_bar, mode_color, multi_sparkline,
    segmented_button, status_badge, well_frame, SparklineSeries, ACCENT_CUSTOM, ACCENT_OK,
    ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, BG_CARD, BG_HOVER, BG_WELL, BORDER_STRONG,
    BORDER_SUBTLE, TEXT_DISABLED, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum DashboardAction {
    SetPowerMode(PowerMode),
    SetAiEngine(bool),
    OpenCustomEditor,
    SetFullSpeed(bool),
    SetBatteryMode(BatteryChargeMode),
    SetNightCharge(bool),
    SetRefreshRate(u32),
    SetWinKeyLock(bool),
    SetKeyboardBacklight(WhiteKeyboardBacklight),
    KillAllDgpuApps,
    KillDgpuProcess { pid: u32, name: String },
    RestartDgpu,
    SaveDashboardLayout,
}

pub fn preferred_low_refresh_rate(rates: &[u32]) -> u32 {
    if rates.contains(&60) {
        60
    } else {
        rates.first().copied().unwrap_or(60)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_dashboard(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    ai_status: &AiEngineStatus,
    dgpu_restarting: bool,
    customize_cards: &mut bool,
    dashboard_cards: &mut Vec<DashboardCardSlot>,
    actions: &mut Vec<DashboardAction>,
) {
    // Page header with inline Customize Dashboard Cards toggle
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(
                RichText::new("Dashboard")
                    .size(19.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(
                    "Control rapid moduri de putere, telemetrie live și comutatoare hardware",
                )
                .size(12.0)
                .color(TEXT_MUTED),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if *customize_cards {
                "Finalizează"
            } else {
                "Personalizează"
            };
            let accent = if *customize_cards {
                Some(ACCENT_QUIET)
            } else {
                None
            };
            if icon_button(ui, IconKind::Sliders, label, accent, true).clicked() {
                *customize_cards = !*customize_cards;
            }
        });
    });
    ui.add_space(10.0);

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // 1. Directly Clickable 4-Tile Power Mode Strip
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
                on_ac,
                ai_status,
            );
            match outcome {
                TileOutcome::SelectMode => actions.push(DashboardAction::SetPowerMode(mode)),
                TileOutcome::ToggleAiEngine => {
                    actions.push(DashboardAction::SetAiEngine(!ai_status.enabled))
                }
                TileOutcome::OpenCustomEditor => actions.push(DashboardAction::OpenCustomEditor),
                TileOutcome::None => {}
            }
        }
    });

    ui.add_space(10.0);

    // Optional inline Dashboard Card Customization Bar (Toggle ON/OFF + Drag/Move info + Reset)
    if *customize_cards {
        let mut layout_changed = false;
        Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(56, 189, 248, 120),
            ))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    draw_icon(ui, IconKind::Sliders, 14.0, ACCENT_QUIET);
                    ui.label(
                        RichText::new("Carduri Dashboard:")
                            .size(12.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    for slot in dashboard_cards.iter_mut() {
                        if segmented_button(ui, slot.id.label(), slot.visible, ACCENT_QUIET)
                            .clicked()
                        {
                            slot.visible = !slot.visible;
                            layout_changed = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, IconKind::Reset, "Reset", None, true).clicked() {
                            *dashboard_cards = default_dashboard_cards();
                            layout_changed = true;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    let any_bar = dashboard_cards.iter().any(|c| c.show_bar);
                    let all_bars = dashboard_cards.iter().all(|c| c.show_bar);
                    let any_graph = dashboard_cards.iter().any(|c| c.show_graph);
                    let all_graphs = dashboard_cards.iter().all(|c| c.show_graph);

                    ui.label(
                        RichText::new("Global:")
                            .size(11.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    if mini_pill_button(ui, "Toate Barele ON", all_bars, ACCENT_QUIET).clicked() {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_bar = true;
                        }
                        layout_changed = true;
                    }
                    if mini_pill_button(ui, "Toate Barele OFF", !any_bar, ACCENT_QUIET).clicked() {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_bar = false;
                        }
                        layout_changed = true;
                    }
                    ui.add_space(4.0);
                    if mini_pill_button(ui, "Toate Graficele ON", all_graphs, ACCENT_OK).clicked() {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_graph = true;
                        }
                        layout_changed = true;
                    }
                    if mini_pill_button(ui, "Toate Graficele OFF", !any_graph, ACCENT_WARN)
                        .clicked()
                    {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_graph = false;
                        }
                        layout_changed = true;
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Pe fiecare card poți activa/dezactiva Bara, Graficul și liniile afișate (un singur grafic sau ambele). Trage sau folosește ‹ › pentru a reordona.",
                    )
                    .size(11.0)
                    .color(TEXT_MUTED),
                );
            });
        if layout_changed {
            actions.push(DashboardAction::SaveDashboardLayout);
        }
        ui.add_space(10.0);
    }

    // 2. Modular Reorderable & Toggleable Telemetry Grid (2 columns per row)
    let visible_indices: Vec<usize> = dashboard_cards
        .iter()
        .enumerate()
        .filter_map(|(idx, slot)| slot.visible.then_some(idx))
        .collect();

    if visible_indices.is_empty() {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Info, 15.0, TEXT_MUTED);
                ui.label(
                    RichText::new(
                        "Toate cardurile de telemetrie sunt ascunse. Apasă 'Personalizează' pentru a activa cardurile dorite.",
                    )
                    .color(TEXT_MUTED),
                );
            });
        });
    } else {
        let mut pending_swap: Option<(usize, usize)> = None;
        let mut pending_slot_updates: Vec<(usize, DashboardCardSlot)> = Vec::new();
        let drag_state_id = Id::new("loq_dash_card_drag_src");
        let mut dragged_slot: Option<usize> = if *customize_cards {
            ui.data(|d| d.get_temp(drag_state_id))
        } else {
            None
        };
        let mut card_rects: Vec<(usize, Rect)> = Vec::with_capacity(visible_indices.len());

        let total_vis = visible_indices.len();
        for (row_idx, chunk) in visible_indices.chunks(2).enumerate() {
            if row_idx > 0 {
                ui.add_space(10.0);
            }
            if chunk.len() == 2 {
                ui.columns(2, |cols| {
                    for (col_pos, &slot_idx) in chunk.iter().enumerate() {
                        let vis_pos = row_idx * 2 + col_pos;
                        let slot = dashboard_cards[slot_idx].clone();
                        let (rect, move_req, started_drag, updated_slot) = render_card_slot(
                            &mut cols[col_pos],
                            &slot,
                            hw,
                            telemetry,
                            dgpu_restarting,
                            *customize_cards,
                            vis_pos > 0,
                            vis_pos + 1 < total_vis,
                            dragged_slot == Some(slot_idx),
                            actions,
                        );
                        card_rects.push((slot_idx, rect));
                        if let Some(u) = updated_slot {
                            pending_slot_updates.push((slot_idx, u));
                        }
                        if started_drag {
                            dragged_slot = Some(slot_idx);
                        }
                        if let Some(dir) = move_req {
                            let target_vis = if dir < 0 {
                                vis_pos.saturating_sub(1)
                            } else {
                                (vis_pos + 1).min(total_vis - 1)
                            };
                            pending_swap = Some((slot_idx, visible_indices[target_vis]));
                        }
                    }
                });
            } else {
                let slot_idx = chunk[0];
                let vis_pos = row_idx * 2;
                let slot = dashboard_cards[slot_idx].clone();
                let (rect, move_req, started_drag, updated_slot) = render_card_slot(
                    ui,
                    &slot,
                    hw,
                    telemetry,
                    dgpu_restarting,
                    *customize_cards,
                    vis_pos > 0,
                    false,
                    dragged_slot == Some(slot_idx),
                    actions,
                );
                card_rects.push((slot_idx, rect));
                if let Some(u) = updated_slot {
                    pending_slot_updates.push((slot_idx, u));
                }
                if started_drag {
                    dragged_slot = Some(slot_idx);
                }
                if let Some(dir) = move_req {
                    let target_vis = if dir < 0 {
                        vis_pos.saturating_sub(1)
                    } else {
                        vis_pos
                    };
                    pending_swap = Some((slot_idx, visible_indices[target_vis]));
                }
            }
        }

        if !pending_slot_updates.is_empty() {
            for (idx, updated) in pending_slot_updates {
                if let Some(s) = dashboard_cards.get_mut(idx) {
                    *s = updated;
                }
            }
            actions.push(DashboardAction::SaveDashboardLayout);
        }

        // Complete drag-and-drop swap when pointer is released over another card
        if *customize_cards {
            if let Some(src_idx) = dragged_slot {
                let pointer_pos = ui.ctx().pointer_latest_pos();
                let pointer_down = ui.input(|i| i.pointer.primary_down());

                if let Some(pos) = pointer_pos {
                    for &(dst_idx, rect) in &card_rects {
                        if dst_idx != src_idx && rect.contains(pos) {
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(8),
                                Stroke::new(1.5_f32, ACCENT_QUIET),
                                egui::StrokeKind::Inside,
                            );
                            if !pointer_down {
                                pending_swap = Some((src_idx, dst_idx));
                            }
                        }
                    }
                }

                if pointer_down {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    ui.data_mut(|d| d.insert_temp(drag_state_id, Some(src_idx)));
                } else {
                    ui.data_mut(|d| d.remove::<Option<usize>>(drag_state_id));
                }
            }
        }

        if let Some((a, b)) = pending_swap {
            if a != b && a < dashboard_cards.len() && b < dashboard_cards.len() {
                dashboard_cards.swap(a, b);
                actions.push(DashboardAction::SaveDashboardLayout);
            }
        }
    }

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
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

        let show_night = hw.energy_state.night_charge_enabled.is_some();
        let num_cols = if show_night { 5 } else { 4 };
        ui.columns(num_cols, |cols| {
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
                Some(if rapid { "Rapidă" } else { "Oprit" }),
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
                "Win Key",
                Some(if win_locked { "Blocat" } else { "Activ" }),
                win_locked,
                true,
            ) {
                actions.push(DashboardAction::SetWinKeyLock(!win_locked));
            }

            if show_night {
                let night = hw.energy_state.night_charge_enabled.unwrap_or(false);
                if labeled_toggle(
                    &mut cols[4],
                    IconKind::Moon,
                    "Overnight",
                    Some(if night { "Pornit" } else { "Oprit" }),
                    night,
                    hw.energy_state.available,
                ) {
                    actions.push(DashboardAction::SetNightCharge(!night));
                }
            }
        });
    });
}

fn mini_pill_button(ui: &mut Ui, label: &str, selected: bool, accent: Color32) -> egui::Response {
    let fill = if selected {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 30)
    } else {
        BG_WELL
    };
    let stroke = if selected {
        Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 155),
        )
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    let text_col = if selected { TEXT_PRIMARY } else { TEXT_MUTED };
    ui.add(
        egui::Button::new(RichText::new(label).size(10.5).color(text_col))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(0.0, 20.0)),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_card_graph(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    primary: SparklineSeries<'_>,
    secondary: SparklineSeries<'_>,
    height: f32,
    both_scale: Option<&str>,
    primary_scale: Option<&str>,
    secondary_scale: Option<&str>,
    tooltip: Option<&str>,
) {
    if !slot.show_graph {
        return;
    }
    ui.add_space(5.0);
    match slot.graph_mode {
        CardGraphMode::Both => {
            multi_sparkline(ui, &[&primary, &secondary], height, both_scale, tooltip);
        }
        CardGraphMode::PrimaryOnly => {
            multi_sparkline(ui, &[&primary], height, primary_scale, tooltip);
        }
        CardGraphMode::SecondaryOnly => {
            multi_sparkline(ui, &[&secondary], height, secondary_scale, tooltip);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_card_slot(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    dgpu_restarting: bool,
    customize: bool,
    can_move_prev: bool,
    can_move_next: bool,
    is_dragging: bool,
    actions: &mut Vec<DashboardAction>,
) -> (Rect, Option<i32>, bool, Option<DashboardCardSlot>) {
    let mut move_dir = None;
    let mut started_drag = false;
    let mut edited = slot.clone();
    let mut changed = false;

    let frame = if is_dragging {
        Frame::new()
            .fill(BG_HOVER)
            .stroke(Stroke::new(1.5_f32, ACCENT_QUIET))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(14))
    } else if customize {
        Frame::new()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, BORDER_STRONG))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(14))
    } else {
        card_frame()
    };

    let resp = frame.show(ui, |ui| {
        if customize {
            ui.horizontal(|ui| {
                let (grip_rect, grip_resp) =
                    ui.allocate_exact_size(Vec2::new(78.0, 20.0), Sense::drag());
                let grip_col = if grip_resp.hovered() || is_dragging {
                    ACCENT_QUIET
                } else {
                    TEXT_MUTED
                };
                if grip_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                if grip_resp.drag_started() {
                    started_drag = true;
                }
                ui.painter().text(
                    Pos2::new(grip_rect.left(), grip_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    "::: Mută",
                    egui::FontId::proportional(11.0),
                    grip_col,
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(can_move_next, egui::Button::new("›").small())
                        .clicked()
                    {
                        move_dir = Some(1);
                    }
                    if ui
                        .add_enabled(can_move_prev, egui::Button::new("‹").small())
                        .clicked()
                    {
                        move_dir = Some(-1);
                    }
                });
            });

            // Per-card visualization toggles: Bar ON/OFF, Graph ON/OFF, Single vs Dual series
            ui.add_space(4.0);
            let (pri_lbl, sec_lbl) = edited.id.graph_series_labels();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                if mini_pill_button(ui, "Bară", edited.show_bar, ACCENT_QUIET)
                    .on_hover_text("Afișează sau ascunde bara de progres pe acest card")
                    .clicked()
                {
                    edited.show_bar = !edited.show_bar;
                    changed = true;
                }
                if mini_pill_button(ui, "Grafic", edited.show_graph, ACCENT_OK)
                    .on_hover_text("Afișează sau ascunde graficul live pe acest card")
                    .clicked()
                {
                    edited.show_graph = !edited.show_graph;
                    changed = true;
                }
                if edited.show_graph {
                    ui.label(RichText::new("·").size(11.0).color(TEXT_DISABLED));
                    for (mode, lbl) in [
                        (CardGraphMode::PrimaryOnly, pri_lbl),
                        (CardGraphMode::SecondaryOnly, sec_lbl),
                        (CardGraphMode::Both, "Ambele"),
                    ] {
                        if mini_pill_button(ui, lbl, edited.graph_mode == mode, ACCENT_CUSTOM)
                            .clicked()
                            && edited.graph_mode != mode
                        {
                            edited.graph_mode = mode;
                            changed = true;
                        }
                    }
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
        }

        match edited.id {
            DashboardCardId::Cpu => render_cpu_card(ui, &edited, telemetry),
            DashboardCardId::IGpu => render_igpu_card(ui, &edited, hw, telemetry),
            DashboardCardId::Gpu => {
                render_gpu_card(ui, &edited, hw, telemetry, dgpu_restarting, actions)
            }
            DashboardCardId::Fans => render_fans_card(ui, &edited, hw, telemetry),
            DashboardCardId::Battery => render_battery_card(ui, &edited, hw, telemetry),
            DashboardCardId::Ram => render_ram_card(ui, &edited, telemetry),
            DashboardCardId::Disk => render_disk_card(ui, &edited, telemetry),
        }
    });

    (resp.response.rect, move_dir, started_drag, changed.then_some(edited))
}

fn render_cpu_card(ui: &mut Ui, slot: &DashboardCardSlot, telemetry: &TelemetryStore) {
    let latest = &telemetry.latest;
    let cpu_usage_hist: Vec<f32> = telemetry.history.iter().map(|s| s.cpu_usage_pct).collect();
    let cpu_temps: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.cpu_temp_c as f32)
        .collect();
    let temp_color = temp_badge_color(latest.cpu_temp_c);

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Procesor")
                .size(13.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.label(RichText::new("Ryzen 5 7640HS").size(11.5).color(TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            status_badge(ui, &format!("{} °C", latest.cpu_temp_c), temp_color);
        });
    });

    ui.add_space(6.0);
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(format!("{:5.1}%", latest.cpu_usage_pct))
                    .monospace()
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            let cpu_meta = match latest.cpu_power_watts {
                Some(w) => format!("{} MHz   ·   {:.1} W", latest.cpu_freq_mhz, w),
                None => format!("{} MHz", latest.cpu_freq_mhz),
            };
            ui.label(
                RichText::new(cpu_meta)
                    .monospace()
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        },
    );

    if slot.show_bar {
        ui.add_space(5.0);
        meter_bar(ui, (latest.cpu_usage_pct / 100.0).clamp(0.0, 1.0), ACCENT_QUIET);
    }

    let tip = format!(
        "CPU: {:.1}%   ·   Temp: {} °C   ·   {} MHz",
        latest.cpu_usage_pct, latest.cpu_temp_c, latest.cpu_freq_mhz
    );
    render_card_graph(
        ui,
        slot,
        SparklineSeries {
            label: "CPU",
            values: &cpu_usage_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: ACCENT_QUIET,
            current_text: format!("{:.0}%", latest.cpu_usage_pct),
        },
        SparklineSeries {
            label: "Temp",
            values: &cpu_temps,
            min_v: 30.0,
            max_v: 100.0,
            color: temp_color,
            current_text: format!("{}°C", latest.cpu_temp_c),
        },
        40.0,
        None,
        Some("0–100%"),
        Some("30–100°C"),
        Some(&tip),
    );
}

fn vram_usage_pct(used: Option<u64>, total: Option<u64>) -> f32 {
    match (used, total) {
        (Some(u), Some(t)) if t > 0 => ((u as f64 / t as f64) * 100.0).clamp(0.0, 100.0) as f32,
        _ => 0.0,
    }
}

fn igpu_vram_usage_pct(igpu: &crate::hardware::igpu::IgpuTelemetry) -> f32 {
    match (igpu.dedicated_used_mb, igpu.dedicated_total_mb) {
        (Some(u), Some(t)) if t > 0 => ((u as f64 / t as f64) * 100.0).clamp(0.0, 100.0) as f32,
        _ => vram_usage_pct(igpu.shared_used_mb, igpu.shared_total_mb),
    }
}

fn render_igpu_card(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
) {
    let latest = &telemetry.latest;
    let igpu = &latest.igpu;
    let is_mux_only = hw.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly);
    let igpu_name = igpu.name.as_deref().unwrap_or("AMD Radeon 760M (iGPU)");
    let util_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.igpu.utilization_pct.unwrap_or(0.0))
        .collect();
    let vram_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| igpu_vram_usage_pct(&s.igpu))
        .collect();

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(igpu_name)
                .size(13.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(t) = igpu.temp_c {
                status_badge(ui, &format!("{t} °C"), temp_badge_color(t));
            }
            if is_mux_only || !igpu.available {
                status_badge(ui, "Inactiv (MUX)", TEXT_MUTED);
            } else {
                status_badge(ui, "iGPU Activ", ACCENT_OK);
            }
        });
    });

    ui.add_space(6.0);
    if igpu.available && !is_mux_only {
        let util = igpu.utilization_pct.unwrap_or(0.0);
        let vram_pct = igpu_vram_usage_pct(igpu);
        let vram_str = match (igpu.dedicated_used_mb, igpu.dedicated_total_mb) {
            (Some(u), Some(t)) if t > 0 => format!("VRAM {u}/{t} MB"),
            (Some(u), _) => format!("VRAM {u} MB"),
            _ => "VRAM —".into(),
        };
        let shared_str = igpu
            .shared_used_mb
            .map(|s| format!("   ·   Shared {s} MB"))
            .unwrap_or_default();

        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(format!("{util:5.1}%"))
                        .monospace()
                        .size(21.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{vram_str}{shared_str}"))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            },
        );
        if slot.show_bar {
            ui.add_space(5.0);
            meter_bar(ui, (util / 100.0).clamp(0.0, 1.0), ACCENT_OK);
        }
        let tip = format!("iGPU: {util:.1}%   ·   {vram_str} ({vram_pct:.0}%){shared_str}");
        render_card_graph(
            ui,
            slot,
            SparklineSeries {
                label: "GPU",
                values: &util_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: ACCENT_OK,
                current_text: format!("{util:.0}%"),
            },
            SparklineSeries {
                label: "VRAM",
                values: &vram_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: ACCENT_QUIET,
                current_text: format!("{vram_pct:.0}%"),
            },
            40.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            Some(&tip),
        );
    } else {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new("Oprit (dGPU MUX)")
                        .size(18.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Ecranul este conectat direct la RTX 4060")
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            },
        );
        if slot.show_bar {
            ui.add_space(5.0);
            meter_bar(ui, 0.0, TEXT_MUTED);
        }
        render_card_graph(
            ui,
            slot,
            SparklineSeries {
                label: "GPU",
                values: &util_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: TEXT_MUTED,
                current_text: "0%".into(),
            },
            SparklineSeries {
                label: "VRAM",
                values: &vram_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: TEXT_DISABLED,
                current_text: "0%".into(),
            },
            40.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            None,
        );
    }
}

fn render_gpu_card(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    dgpu_restarting: bool,
    actions: &mut Vec<DashboardAction>,
) {
    let latest = &telemetry.latest;
    let dgpu = &latest.dgpu;
    let util_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| {
            if s.dgpu.active {
                s.dgpu.utilization_pct.unwrap_or(0) as f32
            } else {
                0.0
            }
        })
        .collect();
    let vram_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| {
            if s.dgpu.active {
                vram_usage_pct(s.dgpu.vram_used_mb, s.dgpu.vram_total_mb)
            } else {
                0.0
            }
        })
        .collect();
    let gpu_label = dgpu.name.as_deref().unwrap_or("GPU (NVIDIA RTX 4060)");
    let gpu_temp = dgpu.temp_c.unwrap_or(latest.gpu_temp_c);
    let killable_count = dgpu.processes.iter().filter(|p| p.killable).count();
    let is_mux_only = hw.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly);

    let (state_text, state_col) = match dgpu.state {
        DgpuPowerState::PoweredOff => {
            if !dgpu.pnp_present {
                ("Oprit (iGPU Only)".to_string(), ACCENT_OK)
            } else {
                ("Oprit (D3 Sleep)".to_string(), ACCENT_OK)
            }
        }
        DgpuPowerState::Inactive => ("Inactiv (0 apl.)".to_string(), ACCENT_QUIET),
        DgpuPowerState::Active => (
            format!("Activ ({} apl.)", dgpu.processes.len()),
            ACCENT_CUSTOM,
        ),
        DgpuPowerState::MonitorConnected => ("Monitor extern".to_string(), ACCENT_WARN),
    };

    ui.horizontal(|ui| {
        ui.label(RichText::new(gpu_label).size(13.0).strong().color(TEXT_PRIMARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if dgpu.active && gpu_temp > 0 {
                status_badge(ui, &format!("{gpu_temp} °C"), temp_badge_color(gpu_temp));
            }
            status_badge(ui, &state_text, state_col);
        });
    });

    ui.add_space(6.0);
    if dgpu.active {
        let pwr = dgpu
            .power_watts
            .map(|w| format!("{w:.1} W"))
            .unwrap_or_else(|| "— W".into());
        let load_u = dgpu.utilization_pct.unwrap_or(0);
        let vram_pct = vram_usage_pct(dgpu.vram_used_mb, dgpu.vram_total_mb);
        let vram_label = match (dgpu.vram_used_mb, dgpu.vram_total_mb) {
            (Some(u), Some(t)) => format!("VRAM {u}/{t} MB"),
            _ => "VRAM —".into(),
        };
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(format!("{load_u:3}%"))
                        .monospace()
                        .size(21.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{pwr}   ·   {vram_label}"))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            },
        );
        if slot.show_bar {
            ui.add_space(5.0);
            meter_bar(ui, (load_u as f32 / 100.0).clamp(0.0, 1.0), ACCENT_CUSTOM);
        }
        let tip = format!("dGPU: {load_u}%   ·   {vram_label} ({vram_pct:.0}%)   ·   {pwr}");
        render_card_graph(
            ui,
            slot,
            SparklineSeries {
                label: "GPU",
                values: &util_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: ACCENT_CUSTOM,
                current_text: format!("{load_u}%"),
            },
            SparklineSeries {
                label: "VRAM",
                values: &vram_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: ACCENT_QUIET,
                current_text: format!("{vram_pct:.0}%"),
            },
            34.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            Some(&tip),
        );

        // Quick dGPU app preview + Kill Apps / Restart dGPU inline controls
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
            if !dgpu.processes.is_empty() {
                let preview: String = dgpu
                    .processes
                    .iter()
                    .take(2)
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let more = if dgpu.processes.len() > 2 {
                    format!(" +{}", dgpu.processes.len() - 2)
                } else {
                    String::new()
                };
                let full_tip: String = dgpu
                    .processes
                    .iter()
                    .map(|p| {
                        let mem = p
                            .vram_mb
                            .map(|m| format!(" ({m} MB)"))
                            .unwrap_or_default();
                        format!("• {} [PID {}]{mem}", p.name, p.pid)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                ui.label(
                    RichText::new(format!("{preview}{more}"))
                        .size(10.5)
                        .color(TEXT_MUTED),
                )
                .on_hover_text(full_tip);
            } else {
                ui.label(
                    RichText::new("Fără aplicații active")
                        .size(10.5)
                        .color(TEXT_MUTED),
                );
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_restart = dgpu.pnp_present && !is_mux_only && !dgpu_restarting;
                let restart_lbl = if dgpu_restarting {
                    "Repornește..."
                } else {
                    "Restart dGPU"
                };
                if ui
                    .add_enabled(can_restart, egui::Button::new(restart_lbl).small())
                    .on_hover_text(if is_mux_only {
                        "Indisponibil în modul dGPU Only (MUX)."
                    } else {
                        "Dezactivează și reactivează placa NVIDIA pentru a o readuce în sleep D3."
                    })
                    .clicked()
                {
                    actions.push(DashboardAction::RestartDgpu);
                }

                if killable_count > 0
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new(format!("Oprește ({killable_count})"))
                                    .color(ACCENT_PERFORMANCE),
                            )
                            .small(),
                        )
                        .on_hover_text(
                            "Oprește toate aplicațiile utilizator care rulează pe placa video NVIDIA",
                        )
                        .clicked()
                {
                    actions.push(DashboardAction::KillAllDgpuApps);
                }
            });
        });
    } else {
        let mode_str = hw
            .gamezone_state
            .gpu_mode
            .map(|m| m.label())
            .unwrap_or("Hybrid");
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new("dGPU Oprit")
                        .size(19.0)
                        .strong()
                        .color(ACCENT_OK),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("0 W · iGPU activ · {mode_str}"))
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            },
        );
        if slot.show_bar {
            ui.add_space(5.0);
            meter_bar(ui, 0.0, ACCENT_OK);
        }
        render_card_graph(
            ui,
            slot,
            SparklineSeries {
                label: "GPU",
                values: &util_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: ACCENT_CUSTOM,
                current_text: "0%".into(),
            },
            SparklineSeries {
                label: "VRAM",
                values: &vram_hist,
                min_v: 0.0,
                max_v: 100.0,
                color: ACCENT_QUIET,
                current_text: "0%".into(),
            },
            40.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            Some("dGPU oprit (D3 Sleep / iGPU Only) — istoric GPU % și VRAM %"),
        );
    }
}

fn render_fans_card(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
) {
    let latest = &telemetry.latest;
    let fan1_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.fan1_rpm as f32)
        .collect();
    let fan2_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.fan2_rpm as f32)
        .collect();
    let peak_rpm = latest.fan1_rpm.max(latest.fan2_rpm);
    let hist_peak = fan1_hist
        .iter()
        .chain(fan2_hist.iter())
        .copied()
        .fold(0.0_f32, f32::max) as u32;
    let bios_table_max = hw.gamezone_caps.fan_max_speed.max(5200);
    let scale_max = bios_table_max.max(peak_rpm).max(hist_peak);

    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Fan, 14.0, ACCENT_QUIET);
        ui.label(
            RichText::new("Ventilatoare")
                .size(13.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(RichText::new("CPU").size(11.5).color(TEXT_MUTED));
            ui.label(
                RichText::new(format!("{:4} RPM", latest.fan1_rpm))
                    .monospace()
                    .size(16.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(14.0);
            ui.label(RichText::new("GPU").size(11.5).color(TEXT_MUTED));
            ui.label(
                RichText::new(format!("{:4} RPM", latest.fan2_rpm))
                    .monospace()
                    .size(16.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
        },
    );

    if slot.show_bar {
        ui.add_space(5.0);
        meter_bar(
            ui,
            (peak_rpm as f32 / scale_max as f32).clamp(0.0, 1.0),
            if hw.gamezone_state.fan_full_speed || hw.gamezone_state.fan_cooling_boost {
                ACCENT_PERFORMANCE
            } else {
                ACCENT_QUIET
            },
        );
    }

    let scale_str = format!("0–{scale_max} RPM");
    let tip = format!("Fan CPU: {} RPM   ·   Fan GPU: {} RPM", latest.fan1_rpm, latest.fan2_rpm);
    render_card_graph(
        ui,
        slot,
        SparklineSeries {
            label: "Fan CPU",
            values: &fan1_hist,
            min_v: 0.0,
            max_v: scale_max as f32,
            color: ACCENT_QUIET,
            current_text: format!("{} RPM", latest.fan1_rpm),
        },
        SparklineSeries {
            label: "Fan GPU",
            values: &fan2_hist,
            min_v: 0.0,
            max_v: scale_max as f32,
            color: ACCENT_CUSTOM,
            current_text: format!("{} RPM", latest.fan2_rpm),
        },
        40.0,
        Some(&scale_str),
        Some(&scale_str),
        Some(&scale_str),
        Some(&tip),
    );
}

fn render_battery_card(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
) {
    let bat = &telemetry.latest.battery;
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
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(format!("{:3}%", bat.percent))
                    .monospace()
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("{pwr_str}   ·   {health_str}"))
                    .monospace()
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        },
    );

    let frac = (bat.percent as f32 / 100.0).clamp(0.0, 1.0);
    let bar_col = if bat.on_ac {
        ACCENT_OK
    } else if bat.percent <= 20 {
        ACCENT_PERFORMANCE
    } else {
        ACCENT_WARN
    };

    if slot.show_bar {
        ui.add_space(5.0);
        meter_bar(ui, frac, bar_col);
    }

    let w_scale = format!("0–{max_w:.0} W");
    let tip = format!("Baterie: {}%   ·   Putere: {pwr_str}   ·   {health_str}", bat.percent);
    render_card_graph(
        ui,
        slot,
        SparklineSeries {
            label: "Nivel",
            values: &pct_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: bar_col,
            current_text: format!("{}%", bat.percent),
        },
        SparklineSeries {
            label: "Putere",
            values: &watts_hist,
            min_v: 0.0,
            max_v: max_w,
            color: ACCENT_QUIET,
            current_text: pwr_str.clone(),
        },
        32.0,
        None,
        Some("0–100%"),
        Some(&w_scale),
        Some(&tip),
    );

    ui.add_space(5.0);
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
            .size(11.0)
            .color(TEXT_MUTED),
    );
}

fn render_ram_card(ui: &mut Ui, slot: &DashboardCardSlot, telemetry: &TelemetryStore) {
    let latest = &telemetry.latest;
    let ram_pct = if latest.ram_total_gb > 0.0 {
        ((latest.ram_used_gb / latest.ram_total_gb) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let swap_pct = if latest.swap_total_gb > 0.0 {
        ((latest.swap_used_gb / latest.swap_total_gb) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let ram_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| {
            if s.ram_total_gb > 0.0 {
                (s.ram_used_gb / s.ram_total_gb) * 100.0
            } else {
                0.0
            }
        })
        .collect();
    let swap_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| {
            if s.swap_total_gb > 0.0 {
                (s.swap_used_gb / s.swap_total_gb) * 100.0
            } else {
                0.0
            }
        })
        .collect();

    let accent = if ram_pct >= 88.0 {
        ACCENT_PERFORMANCE
    } else if ram_pct >= 72.0 {
        ACCENT_WARN
    } else {
        ACCENT_QUIET
    };

    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Memory, 14.0, accent);
        ui.label(
            RichText::new("Memorie RAM")
                .size(13.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            status_badge(
                ui,
                &format!("{:.1} / {:.1} GB", latest.ram_used_gb, latest.ram_total_gb),
                accent,
            );
        });
    });

    ui.add_space(6.0);
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(format!("{:5.1}%", ram_pct))
                    .monospace()
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Liber {:.1} GB   ·   Swap {:.1}/{:.1} GB",
                    latest.ram_available_gb, latest.swap_used_gb, latest.swap_total_gb
                ))
                .monospace()
                .size(11.5)
                .color(TEXT_MUTED),
            );
        },
    );

    if slot.show_bar {
        ui.add_space(5.0);
        meter_bar(ui, (ram_pct / 100.0).clamp(0.0, 1.0), accent);
    }

    let tip = format!(
        "RAM: {:.1}/{:.1} GB ({ram_pct:.0}%)   ·   Swap: {:.1}/{:.1} GB ({swap_pct:.0}%)",
        latest.ram_used_gb, latest.ram_total_gb, latest.swap_used_gb, latest.swap_total_gb
    );
    render_card_graph(
        ui,
        slot,
        SparklineSeries {
            label: "RAM",
            values: &ram_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: accent,
            current_text: format!("{ram_pct:.0}%"),
        },
        SparklineSeries {
            label: "Swap",
            values: &swap_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: ACCENT_CUSTOM,
            current_text: format!("{swap_pct:.0}%"),
        },
        40.0,
        Some("0–100%"),
        Some("0–100%"),
        Some("0–100%"),
        Some(&tip),
    );
}

fn render_disk_card(ui: &mut Ui, slot: &DashboardCardSlot, telemetry: &TelemetryStore) {
    let disk = &telemetry.latest.disk;
    let util_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.disk.utilization_pct)
        .collect();
    let temp_hist: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.disk.temp_c.unwrap_or(0) as f32)
        .collect();

    let temp_col = match disk.temp_c {
        Some(t) if t >= 68 => ACCENT_PERFORMANCE,
        Some(t) if t >= 55 => ACCENT_WARN,
        Some(_) => ACCENT_OK,
        None => TEXT_MUTED,
    };

    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Disk, 14.0, ACCENT_QUIET);
        ui.label(
            RichText::new("Disk & Stocare")
                .size(13.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(t) = disk.temp_c {
                status_badge(ui, &format!("{t} °C"), temp_col);
            } else {
                status_badge(ui, "SSD — °C", TEXT_MUTED);
            }
        });
    });

    ui.add_space(6.0);
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(
                RichText::new(format!("{:5.1}%", disk.utilization_pct))
                    .monospace()
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "R {:.1} · W {:.1} MB/s   ·   {:.0}/{:.0} GB",
                    disk.read_mb_s, disk.write_mb_s, disk.total_used_gb, disk.total_capacity_gb
                ))
                .monospace()
                .size(11.5)
                .color(TEXT_MUTED),
            );
        },
    );

    if slot.show_bar {
        ui.add_space(5.0);
        let space_frac = if disk.total_capacity_gb > 0.0 {
            (disk.total_used_gb / disk.total_capacity_gb).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let space_col = if space_frac >= 0.90 {
            ACCENT_PERFORMANCE
        } else if space_frac >= 0.78 {
            ACCENT_WARN
        } else {
            ACCENT_OK
        };
        meter_bar(ui, space_frac, space_col);
    }

    if !disk.drives.is_empty() {
        ui.add_space(4.0);
        let summary: String = disk
            .drives
            .iter()
            .map(|d| format!("{} {:.0}/{:.0} GB ({:.0}%)", d.letter, d.used_gb, d.total_gb, d.used_pct()))
            .collect::<Vec<_>>()
            .join("   ·   ");
        ui.label(RichText::new(summary).monospace().size(10.5).color(TEXT_MUTED));
    }

    let temp_txt = disk
        .temp_c
        .map(|t| format!("{t}°C"))
        .unwrap_or_else(|| "—".into());
    let tip = format!(
        "Disk I/O: {:.1}% (R {:.1} / W {:.1} MB/s)   ·   SSD Temp: {temp_txt}",
        disk.utilization_pct, disk.read_mb_s, disk.write_mb_s
    );
    render_card_graph(
        ui,
        slot,
        SparklineSeries {
            label: "I/O",
            values: &util_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: ACCENT_QUIET,
            current_text: format!("{:.0}%", disk.utilization_pct),
        },
        SparklineSeries {
            label: "Temp",
            values: &temp_hist,
            min_v: 20.0,
            max_v: 85.0,
            color: temp_col,
            current_text: temp_txt,
        },
        28.0,
        None,
        Some("0–100%"),
        Some("20–85°C"),
        Some(&tip),
    );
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
    on_ac: bool,
    ai_status: &AiEngineStatus,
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

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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

            if active && mode == PowerMode::Balanced && ai_status.supported {
                ui.add_space(6.0);
                let (label, btn_accent, tooltip) = if ai_status.enabled {
                    if ai_status.active_submode > 0 {
                        let game = ai_status.detected_game.as_deref().unwrap_or("Joc activ");
                        (
                            format!("AI Engine: SM {}", ai_status.active_submode),
                            Some(ACCENT_OK),
                            format!(
                                "Lenovo AI Engine ACTIV în BIOS (SubMode {}) pentru '{game}'. Apasă pentru a opri.",
                                ai_status.active_submode
                            ),
                        )
                    } else if !on_ac {
                        (
                            "AI Engine: Pornit".to_string(),
                            Some(ACCENT_QUIET),
                            "AI Engine este PORNIT (identic cu Legion Toolkit), dar aplică SubMode 1–4 doar pe încărcător (AC) când rulează un joc.".to_string(),
                        )
                    } else {
                        let sync_note = if ai_status.synced_with_llt {
                            " Sincronizat cu Legion Toolkit."
                        } else {
                            ""
                        };
                        (
                            "AI Engine: Pornit".to_string(),
                            Some(ACCENT_QUIET),
                            format!(
                                "AI Engine activ în fundal ({} jocuri BIOS + {} GameConfigStore). Aplică automat SubMode 1–4 când pornești un joc pe AC.{sync_note}",
                                ai_status.op_list_count, ai_status.game_store_count
                            ),
                        )
                    }
                } else {
                    (
                        "AI Engine: Oprit".to_string(),
                        None,
                        "Activează Lenovo AI Engine pentru modul Balanced — optimizează automat puterea și ventilatoarele când detectează un joc pe AC.".to_string(),
                    )
                };
                if icon_button(ui, IconKind::Bolt, &label, btn_accent, true)
                    .on_hover_text(tooltip)
                    .clicked()
                {
                    inner_outcome = TileOutcome::ToggleAiEngine;
                }
            } else if active && mode == PowerMode::Custom {
                ui.add_space(6.0);
                if icon_button(ui, IconKind::Sliders, "Editează", Some(ACCENT_CUSTOM), true)
                    .clicked()
                {
                    inner_outcome = TileOutcome::OpenCustomEditor;
                }
            } else if !active && mode == PowerMode::Balanced && ai_status.supported && ai_status.enabled {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("AI Engine: pornit")
                        .size(10.5)
                        .color(ACCENT_QUIET),
                );
            }
        });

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
