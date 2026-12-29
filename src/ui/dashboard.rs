use egui::{
    Align, Color32, CornerRadius, Frame, Id, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke,
    Ui, Vec2,
};

use crate::automation::ai_engine::AiEngineStatus;
use crate::config::{default_dashboard_cards, CardGraphMode, DashboardCardId, DashboardCardSlot};
use crate::hardware::compatibility::{short_cpu_label, short_gpu_label};
use crate::hardware::dgpu::DgpuPowerState;
use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::{GpuWorkingMode, PowerMode};
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, tr_plural};
use crate::ui::icons::{draw_icon, paint_icon, IconKind};
use crate::ui::theme::{
    card_frame, get_pending_confirm, icon_button, labeled_toggle_response, mode_color, mono_strong,
    multi_meter_bar, multi_sparkline, optical_galley_y, page_header_with_action, segmented_button,
    set_pending_confirm, status_badge, strong_text, take_escape_cancel, well_frame, BarSeries,
    SparklineSeries, ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN,
    BG_ACTIVE, BG_CARD, BG_HOVER, BG_WELL, BORDER_STRONG, BORDER_SUBTLE, TEXT_DISABLED, TEXT_MUTED,
    TEXT_PRIMARY,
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
    let root_avail_w = ui.available_width();
    ui.set_max_width(root_avail_w);

    // Page header with inline Customize Dashboard Cards toggle
    page_header_with_action(
        ui,
        "Dashboard",
        tr(
            "Quick power mode control, live telemetry, and hardware toggles",
            "Control rapid moduri de putere, telemetrie live și comutatoare hardware",
        ),
        |ui| {
            let label = if *customize_cards {
                tr("Done", "Finalizează")
            } else {
                tr("Customize", "Personalizează")
            };
            let accent = if *customize_cards {
                Some(ACCENT_QUIET)
            } else {
                None
            };
            if icon_button(ui, IconKind::Sliders, label, accent, true).clicked() {
                *customize_cards = !*customize_cards;
            }
        },
    );

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // 1. Directly Clickable Power Mode Strip (4 columns wide, 2x2 below 680px)
    let smart_fan_ok = hw.gamezone_caps.smart_fan_supported;
    let custom_mode_ok = hw.capabilities.custom_mode_backend
        != crate::hardware::compatibility::CustomModeBackend::Unsupported;
    let modes = [
        (
            PowerMode::Quiet,
            tr("Silent & battery life", "Silențios & autonomie"),
            false,
        ),
        (
            PowerMode::Balanced,
            tr("Daily balanced", "Echilibrat zilnic"),
            false,
        ),
        (
            PowerMode::Performance,
            tr("Max gaming power", "Putere maximă jocuri"),
            true,
        ),
        (
            PowerMode::Custom,
            tr("Custom curves & limits", "Curbe & limite proprii"),
            true,
        ),
    ];
    let mut render_mode_tile = |col: &mut Ui, mode: PowerMode, desc: &str, needs_ac: bool| {
        let active = hw.gamezone_state.power_mode == Some(mode);
        let block_reason = if !smart_fan_ok || (mode == PowerMode::Custom && !custom_mode_ok) {
            Some(TileBlockReason::Unsupported)
        } else if needs_ac && !on_ac {
            Some(TileBlockReason::NeedsAc)
        } else {
            None
        };
        let outcome = power_mode_tile(col, mode, desc, active, block_reason, on_ac, ai_status);
        match outcome {
            TileOutcome::SelectMode => actions.push(DashboardAction::SetPowerMode(mode)),
            TileOutcome::ToggleAiEngine => {
                actions.push(DashboardAction::SetAiEngine(!ai_status.enabled))
            }
            TileOutcome::OpenCustomEditor => actions.push(DashboardAction::OpenCustomEditor),
            TileOutcome::None => {}
        }
    };
    if power_strip_cols(root_avail_w) == 2 {
        for (row_idx, pair) in modes.chunks(2).enumerate() {
            if row_idx > 0 {
                ui.add_space(8.0);
            }
            ui.columns(2, |cols| {
                for (i, &(mode, desc, needs_ac)) in pair.iter().enumerate() {
                    render_mode_tile(&mut cols[i], mode, desc, needs_ac);
                }
            });
        }
    } else {
        ui.columns(4, |cols| {
            for (idx, &(mode, desc, needs_ac)) in modes.iter().enumerate() {
                render_mode_tile(&mut cols[idx], mode, desc, needs_ac);
            }
        });
    }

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
                // Non-wrapped top row: title + non-timed 2-click Reset confirmation
                let reset_confirm_id = ui.id().with("dash_customize_reset_confirm");
                let mut reset_pending =
                    get_pending_confirm::<bool>(ui, reset_confirm_id).unwrap_or(false);
                if reset_pending && take_escape_cancel(ui) {
                    reset_pending = false;
                }
                ui.horizontal_wrapped(|ui| {
                    draw_icon(ui, IconKind::Sliders, 14.0, ACCENT_QUIET);
                    ui.label(strong_text(
                        tr("Dashboard Cards", "Carduri Dashboard"),
                        12.5,
                        TEXT_PRIMARY,
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if reset_pending {
                            if icon_button(
                                ui,
                                IconKind::Close,
                                tr("Cancel", "Anulează"),
                                None,
                                true,
                            )
                            .clicked()
                            {
                                reset_pending = false;
                            }
                            if icon_button(
                                ui,
                                IconKind::Warning,
                                tr("Confirm Reset?", "Confirmi resetarea?"),
                                Some(ACCENT_PERFORMANCE),
                                true,
                            )
                            .on_hover_text(tr(
                                "Restore default card order, visibility, bar, and graph settings.",
                                "Restabilește ordinea, vizibilitatea, barele și graficele implicite.",
                            ))
                            .clicked()
                            {
                                reset_pending = false;
                                *dashboard_cards = default_dashboard_cards();
                                layout_changed = true;
                            }
                        } else if icon_button(
                            ui,
                            IconKind::Reset,
                            tr("Reset", "Resetează"),
                            None,
                            true,
                        )
                        .on_hover_text(tr(
                            "Ask for confirmation before resetting the Dashboard layout.",
                            "Cere confirmare înainte de a reseta aspectul Dashboard.",
                        ))
                        .clicked()
                        {
                            reset_pending = true;
                        }
                    });
                });
                set_pending_confirm(ui, reset_confirm_id, reset_pending.then_some(true));
                ui.add_space(6.0);
                // Compact short-label visibility chips
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    for slot in dashboard_cards.iter_mut() {
                        if segmented_button(
                            ui,
                            short_card_label(slot.id),
                            slot.visible,
                            ACCENT_QUIET,
                        )
                        .on_hover_text(slot.id.label())
                        .clicked()
                        {
                            slot.visible = !slot.visible;
                            layout_changed = true;
                        }
                    }
                });
                ui.add_space(6.0);
                // Uniform ACCENT_QUIET global quick toggles
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    let any_bar = dashboard_cards.iter().any(|c| c.show_bar);
                    let all_bars = dashboard_cards.iter().all(|c| c.show_bar);
                    let any_graph = dashboard_cards.iter().any(|c| c.show_graph);
                    let all_graphs = dashboard_cards.iter().all(|c| c.show_graph);

                    ui.label(strong_text("Global:", 11.5, TEXT_MUTED));
                    if mini_pill_button(
                        ui,
                        tr("All Bars ON", "Toate Barele ON"),
                        all_bars,
                        ACCENT_QUIET,
                    )
                    .clicked()
                    {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_bar = true;
                        }
                        layout_changed = true;
                    }
                    if mini_pill_button(
                        ui,
                        tr("All Bars OFF", "Toate Barele OFF"),
                        !any_bar,
                        ACCENT_QUIET,
                    )
                    .clicked()
                    {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_bar = false;
                        }
                        layout_changed = true;
                    }
                    ui.add_space(4.0);
                    if mini_pill_button(
                        ui,
                        tr("All Graphs ON", "Toate Graficele ON"),
                        all_graphs,
                        ACCENT_QUIET,
                    )
                    .clicked()
                    {
                        for slot in dashboard_cards.iter_mut() {
                            slot.show_graph = true;
                        }
                        layout_changed = true;
                    }
                    if mini_pill_button(
                        ui,
                        tr("All Graphs OFF", "Toate Graficele OFF"),
                        !any_graph,
                        ACCENT_QUIET,
                    )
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
                    RichText::new(tr(
                        "On each card you can choose 1 or 2 progress bars, 1 or 2 graph lines, or hide them. Drag cards or use the arrows to reorder.",
                        "Pe fiecare card poți alege 1 sau 2 bare de progres, 1 sau 2 linii pe grafic, sau să le ascunzi. Trage cardurile ori folosește săgețile pentru a reordona.",
                    ))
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

    let drag_state_id = Id::new("lenovo_dash_card_drag_src");
    if !*customize_cards || visible_indices.is_empty() {
        ui.data_mut(|d| d.remove::<usize>(drag_state_id));
    }

    if visible_indices.is_empty() {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Info, 15.0, TEXT_MUTED);
                ui.label(
                    RichText::new(tr(
                        "All telemetry cards are hidden. Click 'Customize' to enable the cards you want.",
                        "Toate cardurile de telemetrie sunt ascunse. Apasă 'Personalizează' pentru a activa cardurile dorite.",
                    ))
                    .color(TEXT_MUTED),
                );
            });
        });
    } else {
        let mut pending_reorder: Option<(usize, usize)> = None;
        let mut pending_slot_updates: Vec<(usize, DashboardCardSlot)> = Vec::new();
        let drag_cancelled = *customize_cards && ui.input(|i| i.key_pressed(egui::Key::Escape));
        if drag_cancelled {
            ui.data_mut(|d| d.remove::<usize>(drag_state_id));
        }
        let mut dragged_slot: Option<usize> = if *customize_cards && !drag_cancelled {
            ui.data(|d| d.get_temp::<usize>(drag_state_id))
                .filter(|&i| i < dashboard_cards.len())
        } else {
            None
        };
        let mut card_rects: Vec<(usize, Rect)> = Vec::with_capacity(visible_indices.len());

        let total_vis = visible_indices.len();
        let chunk_size = telemetry_grid_cols(root_avail_w);
        for (row_idx, chunk) in visible_indices.chunks(chunk_size).enumerate() {
            if row_idx > 0 {
                ui.add_space(10.0);
            }
            if chunk.len() == 2 {
                let row_h_id = Id::new((
                    "lenovo_dash_row_h",
                    row_idx,
                    dashboard_cards[chunk[0]].id,
                    dashboard_cards[chunk[1]].id,
                    *customize_cards,
                ));
                let stored_row_h: Option<f32> = ui.data(|d| d.get_temp::<f32>(row_h_id));
                let mut row_natural_max = 0.0_f32;
                ui.columns(2, |cols| {
                    for (col_pos, &slot_idx) in chunk.iter().enumerate() {
                        let vis_pos = row_idx * 2 + col_pos;
                        let slot = dashboard_cards[slot_idx].clone();
                        let (rect, natural_h, move_req, started_drag, updated_slot) =
                            render_card_slot(
                                &mut cols[col_pos],
                                &slot,
                                hw,
                                telemetry,
                                dgpu_restarting,
                                *customize_cards,
                                vis_pos > 0,
                                vis_pos + 1 < total_vis,
                                dragged_slot == Some(slot_idx),
                                dragged_slot.is_some(),
                                stored_row_h,
                                actions,
                            );
                        row_natural_max = row_natural_max.max(natural_h);
                        card_rects.push((slot_idx, rect));
                        if let Some(u) = updated_slot {
                            pending_slot_updates.push((slot_idx, u));
                        }
                        if started_drag && *customize_cards && dragged_slot.is_none() {
                            dragged_slot = Some(slot_idx);
                        }
                        if let Some(dir) = move_req {
                            let target_vis = if dir < 0 {
                                vis_pos.saturating_sub(1)
                            } else {
                                (vis_pos + 1).min(total_vis - 1)
                            };
                            pending_reorder = Some((slot_idx, visible_indices[target_vis]));
                        }
                    }
                });
                if row_natural_max > 0.0 {
                    let settle_id = row_h_id.with("settle_streak");
                    let changed_h =
                        stored_row_h.is_none_or(|prev| (prev - row_natural_max).abs() > 1.0);
                    ui.data_mut(|d| d.insert_temp::<f32>(row_h_id, row_natural_max));
                    if changed_h {
                        let streak: u8 = ui.data(|d| d.get_temp(settle_id).unwrap_or(0));
                        // Cap consecutive layout-settle repaints so rounding oscillations can never spin.
                        if streak < 3 {
                            ui.data_mut(|d| d.insert_temp::<u8>(settle_id, streak + 1));
                            ui.ctx().request_repaint();
                        }
                    } else {
                        ui.data_mut(|d| d.insert_temp::<u8>(settle_id, 0));
                    }
                }
            } else {
                let slot_idx = chunk[0];
                let vis_pos = row_idx * chunk_size;
                let slot = dashboard_cards[slot_idx].clone();
                let (rect, _natural_h, move_req, started_drag, updated_slot) = render_card_slot(
                    ui,
                    &slot,
                    hw,
                    telemetry,
                    dgpu_restarting,
                    *customize_cards,
                    vis_pos > 0,
                    vis_pos + 1 < total_vis,
                    dragged_slot == Some(slot_idx),
                    dragged_slot.is_some(),
                    None,
                    actions,
                );
                card_rects.push((slot_idx, rect));
                if let Some(u) = updated_slot {
                    pending_slot_updates.push((slot_idx, u));
                }
                if started_drag && *customize_cards && dragged_slot.is_none() {
                    dragged_slot = Some(slot_idx);
                }
                if let Some(dir) = move_req {
                    let target_vis = if dir < 0 {
                        vis_pos.saturating_sub(1)
                    } else {
                        (vis_pos + 1).min(total_vis - 1)
                    };
                    pending_reorder = Some((slot_idx, visible_indices[target_vis]));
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

        // Visual feedback + completion for drag-and-drop reordering (strictly in Customize mode)
        let active_drag_src = (*customize_cards).then_some(dragged_slot).flatten();
        if let Some(src_idx) = active_drag_src {
            let pointer_pos = ui.ctx().pointer_latest_pos();
            let (pointer_down, pointer_released) =
                ui.input(|i| (i.pointer.primary_down(), i.pointer.any_released()));
            let is_releasing = !pointer_down || pointer_released;

            // Detect hovered drop target (exact rect first, then slight gutter expansion)
            let hover_target = pointer_pos.and_then(|pos| {
                card_rects
                    .iter()
                    .copied()
                    .find(|&(dst_idx, rect)| dst_idx != src_idx && rect.contains(pos))
                    .or_else(|| {
                        card_rects
                            .iter()
                            .copied()
                            .find(|&(dst_idx, rect)| {
                                dst_idx != src_idx && rect.expand(4.0).contains(pos)
                            })
                    })
            });

            if is_releasing {
                if let Some((dst_idx, _)) = hover_target {
                    pending_reorder = Some((src_idx, dst_idx));
                }
                ui.data_mut(|d| d.remove::<usize>(drag_state_id));
                ui.ctx().request_repaint();
            } else {
                // 1. Source card dimmed veil + dashed muted outline
                if let Some(&(_, src_rect)) = card_rects.iter().find(|&&(idx, _)| idx == src_idx) {
                    ui.painter().rect_filled(
                        src_rect,
                        CornerRadius::same(8),
                        Color32::from_rgba_unmultiplied(12, 15, 20, 125),
                    );
                    paint_dashed_rect(
                        ui.painter(),
                        src_rect.shrink(1.0),
                        Stroke::new(
                            1.5_f32,
                            Color32::from_rgba_unmultiplied(
                                ACCENT_QUIET.r(),
                                ACCENT_QUIET.g(),
                                ACCENT_QUIET.b(),
                                150,
                            ),
                        ),
                    );
                }

                // 2. Target card highlight + centered "Plasează aici" badge (never overlaps controls)
                if let Some((_, dst_rect)) = hover_target {
                    ui.painter().rect_filled(
                        dst_rect,
                        CornerRadius::same(8),
                        Color32::from_rgba_unmultiplied(
                            ACCENT_QUIET.r(),
                            ACCENT_QUIET.g(),
                            ACCENT_QUIET.b(),
                            22,
                        ),
                    );
                    ui.painter().rect_stroke(
                        dst_rect,
                        CornerRadius::same(8),
                        Stroke::new(2.0_f32, ACCENT_QUIET),
                        egui::StrokeKind::Inside,
                    );
                    let badge_galley = ui.painter().layout_no_wrap(
                        tr("Drop here", "Plasează aici").to_owned(),
                        egui::FontId::proportional(11.5),
                        Color32::from_rgb(10, 14, 20),
                    );
                    let badge_size = badge_galley.size() + Vec2::new(18.0, 8.0);
                    let badge_rect = Rect::from_center_size(dst_rect.center(), badge_size);
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(12), ACCENT_QUIET);
                    ui.painter().galley(
                        Pos2::new(
                            badge_rect.center().x - badge_galley.size().x * 0.5,
                            optical_galley_y(&badge_galley, badge_rect.center().y),
                        ),
                        badge_galley,
                        Color32::from_rgb(10, 14, 20),
                    );
                }

                // 3. Floating drag ghost pill on Tooltip layer clamped inside screen_rect
                if let Some(pos) = pointer_pos {
                    let ghost_layer =
                        egui::LayerId::new(egui::Order::Tooltip, Id::new("lenovo_drag_ghost"));
                    let ghost_painter = ui.ctx().layer_painter(ghost_layer);
                    let galley = ghost_painter.layout_no_wrap(
                        dashboard_cards[src_idx].id.label().to_owned(),
                        egui::FontId::proportional(12.5),
                        TEXT_PRIMARY,
                    );
                    let grip_sz = 13.0_f32;
                    let pad_x = 10.0_f32;
                    let gap = 7.0_f32;
                    let pill_size = Vec2::new(
                        pad_x * 2.0 + grip_sz + gap + galley.size().x,
                        (galley.size().y + 12.0).max(28.0),
                    );
                    let bounds = ui.ctx().screen_rect().shrink(8.0);
                    let max_x = (bounds.right() - pill_size.x).max(bounds.left());
                    let max_y = (bounds.bottom() - pill_size.y).max(bounds.top());
                    let clamped_pos = Pos2::new(
                        (pos.x + 14.0).clamp(bounds.left(), max_x),
                        (pos.y - pill_size.y * 0.5).clamp(bounds.top(), max_y),
                    );
                    let pill_rect = Rect::from_min_size(clamped_pos, pill_size);
                    let shadow_rect = pill_rect.translate(Vec2::new(0.0, 3.0)).expand(1.0);
                    ghost_painter.rect_filled(
                        shadow_rect,
                        CornerRadius::same(8),
                        Color32::from_black_alpha(115),
                    );
                    ghost_painter.rect_filled(
                        pill_rect,
                        CornerRadius::same(7),
                        Color32::from_rgba_unmultiplied(20, 25, 35, 244),
                    );
                    ghost_painter.rect_stroke(
                        pill_rect,
                        CornerRadius::same(7),
                        Stroke::new(1.5_f32, ACCENT_QUIET),
                        egui::StrokeKind::Inside,
                    );
                    let icon_rect = Rect::from_center_size(
                        Pos2::new(pill_rect.left() + pad_x + grip_sz * 0.5, pill_rect.center().y),
                        Vec2::splat(grip_sz),
                    );
                    paint_icon(&ghost_painter, icon_rect, IconKind::Grip, ACCENT_QUIET);
                    ghost_painter.galley(
                        Pos2::new(
                            pill_rect.left() + pad_x + grip_sz + gap,
                            optical_galley_y(&galley, pill_rect.center().y),
                        ),
                        galley,
                        TEXT_PRIMARY,
                    );
                }

                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                ui.data_mut(|d| d.insert_temp::<usize>(drag_state_id, src_idx));
                ui.ctx().request_repaint();
            }
        }

        if let Some((src, dst)) = pending_reorder.filter(|&(s, d)| {
            s != d && s < dashboard_cards.len() && d < dashboard_cards.len()
        }) {
            let item = dashboard_cards.remove(src);
            dashboard_cards.insert(dst, item);
            actions.push(DashboardAction::SaveDashboardLayout);
        }
    }

    ui.add_space(12.0);

    // 3. Unified Quick Controls Panel
    card_frame().show(ui, |ui| {
        let header_avail = ui.available_width();
        let render_refresh_btn = |ui: &mut Ui, actions: &mut Vec<DashboardAction>| {
            if let Some(&max_hz) = hw.display.supported_rates.last() {
                let low_hz = preferred_low_refresh_rate(&hw.display.supported_rates);
                if low_hz != max_hz {
                    let cur = hw.display.current_hz;
                    let target = if cur == max_hz { low_hz } else { max_hz };
                    if icon_button(
                        ui,
                        IconKind::Monitor,
                        &format!("{cur} Hz → {target} Hz"),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        actions.push(DashboardAction::SetRefreshRate(target));
                    }
                }
            }
        };
        let render_backlight_well = |ui: &mut Ui, actions: &mut Vec<DashboardAction>| {
            if hw.keyboard_backlight.supported {
                let cur = hw.keyboard_backlight.state;
                well_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        ui.add_space(4.0);
                        let (kb_rect, kb_resp) =
                            ui.allocate_exact_size(Vec2::splat(13.5), Sense::hover());
                        paint_icon(ui.painter(), kb_rect, IconKind::Keyboard, TEXT_MUTED);
                        kb_resp.on_hover_text(tr("Keyboard Backlight", "Iluminare Tastatură"));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(tr("Backlight", "Iluminare"))
                                .size(11.5)
                                .color(TEXT_MUTED),
                        )
                        .on_hover_text(tr("Keyboard Backlight", "Iluminare Tastatură"));
                        ui.add_space(4.0);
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
        };

        if header_avail >= 560.0 {
            ui.horizontal(|ui| {
                ui.label(strong_text(
                    tr("Quick Controls", "Comutatoare Rapide"),
                    13.0,
                    TEXT_PRIMARY,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_refresh_btn(ui, actions);
                    render_backlight_well(ui, actions);
                });
            });
        } else {
            ui.label(strong_text(
                tr("Quick Controls", "Comutatoare Rapide"),
                13.0,
                TEXT_PRIMARY,
            ));
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                render_backlight_well(ui, actions);
                render_refresh_btn(ui, actions);
            });
        }

        ui.add_space(8.0);

        let show_night = hw.energy_state.night_charge_enabled.is_some();
        let fs_supported = hw.capabilities.has_other_method || hw.gamezone_caps.fan_cooling_supported;
        let win_key_supported = hw.gamezone_caps.win_key_supported;
        let energy_avail = hw.energy_state.available;
        let energy_off_sub = if !energy_avail {
            if hw.is_elevated {
                tr("Unavailable", "Indisponibil")
            } else {
                tr("Requires Admin", "Necesită Admin")
            }
        } else {
            tr("Off", "Oprit")
        };
        let fs = hw.gamezone_state.fan_full_speed;
        let fs_sub = if !fs_supported {
            tr("Unavailable", "Indisponibil")
        } else if fs {
            tr("Active (100%)", "Activ (100%)")
        } else if !on_ac {
            tr("Requires AC", "Necesită AC")
        } else {
            tr("Off", "Oprit")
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
        let energy_disabled_tip = if hw.is_elevated {
            tr(
                "Unavailable: the Lenovo Power Driver was not detected on this system.",
                "Indisponibil: driverul Lenovo Power nu a fost detectat pe acest sistem.",
            )
        } else {
            tr(
                "Requires Administrator privileges and the Lenovo Power Driver.",
                "Necesită drepturi de Administrator și driverul Lenovo Power.",
            )
        };
        let cons = hw.energy_state.battery_mode == Some(BatteryChargeMode::Conservation);
        let rapid = hw.energy_state.battery_mode == Some(BatteryChargeMode::RapidCharge);
        let win_locked = hw.gamezone_state.win_key_locked;
        let night = hw.energy_state.night_charge_enabled.unwrap_or(false);

        struct QuickToggle<'a> {
            icon: IconKind,
            label: &'a str,
            sub: &'a str,
            on: bool,
            enabled: bool,
            hover_tip: Option<&'a str>,
            disabled_tip: Option<&'a str>,
            action: DashboardAction,
        }

        let mut toggle_items = vec![
            QuickToggle {
                icon: IconKind::Fan,
                label: "Full Speed",
                sub: fs_sub,
                on: fs,
                enabled: fs_supported && (on_ac || fs),
                hover_tip: Some(fs_tip),
                disabled_tip: Some(fs_disabled_tip),
                action: DashboardAction::SetFullSpeed(!fs),
            },
            QuickToggle {
                icon: IconKind::Battery,
                label: BatteryChargeMode::Conservation.label(),
                sub: if cons {
                    tr("Active", "Activ")
                } else {
                    energy_off_sub
                },
                on: cons,
                enabled: energy_avail,
                hover_tip: None,
                disabled_tip: Some(energy_disabled_tip),
                action: DashboardAction::SetBatteryMode(if cons {
                    BatteryChargeMode::Normal
                } else {
                    BatteryChargeMode::Conservation
                }),
            },
            QuickToggle {
                icon: IconKind::Bolt,
                label: BatteryChargeMode::RapidCharge.label(),
                sub: if rapid {
                    tr("Fast", "Rapidă")
                } else {
                    energy_off_sub
                },
                on: rapid,
                enabled: energy_avail,
                hover_tip: None,
                disabled_tip: Some(energy_disabled_tip),
                action: DashboardAction::SetBatteryMode(if rapid {
                    BatteryChargeMode::Normal
                } else {
                    BatteryChargeMode::RapidCharge
                }),
            },
            QuickToggle {
                icon: IconKind::Lock,
                label: tr("Win Key", "Tasta Win"),
                sub: if !win_key_supported {
                    tr("Unavailable", "Indisponibil")
                } else if win_locked {
                    tr("Locked", "Blocat")
                } else {
                    tr("Active", "Activ")
                },
                on: win_locked,
                enabled: win_key_supported,
                hover_tip: None,
                disabled_tip: Some(tr(
                    "Unavailable: not reported as supported by BIOS.",
                    "Indisponibil: nu este raportat ca suportat de BIOS.",
                )),
                action: DashboardAction::SetWinKeyLock(!win_locked),
            },
        ];
        if show_night {
            toggle_items.push(QuickToggle {
                icon: IconKind::Moon,
                label: tr("Overnight Charging", "Încărcare de Noapte"),
                sub: if night {
                    tr("On", "Pornit")
                } else {
                    energy_off_sub
                },
                on: night,
                enabled: energy_avail,
                hover_tip: None,
                disabled_tip: Some(energy_disabled_tip),
                action: DashboardAction::SetNightCharge(!night),
            });
        }

        let num_cols = toggle_items.len();
        let responsive_cols = quick_toggle_cols(root_avail_w, num_cols);

        for (row_i, row) in toggle_items.chunks(responsive_cols).enumerate() {
            if row_i > 0 {
                ui.add_space(6.0);
            }
            ui.columns(responsive_cols, |cols| {
                for (col_i, item) in row.iter().enumerate() {
                    let mut resp = labeled_toggle_response(
                        &mut cols[col_i],
                        item.icon,
                        item.label,
                        Some(item.sub),
                        item.on,
                        item.enabled,
                    );
                    if let Some(tip) = item.hover_tip {
                        resp = resp.on_hover_text(tip);
                    }
                    if let Some(dtip) = item.disabled_tip {
                        resp = resp.on_disabled_hover_text(dtip);
                    }
                    if item.enabled && resp.clicked() {
                        actions.push(item.action.clone());
                    }
                }
            });
        }
    });
}

fn short_card_label(id: DashboardCardId) -> &'static str {
    match id {
        DashboardCardId::Cpu => "CPU",
        DashboardCardId::IGpu => "iGPU",
        DashboardCardId::Gpu => "dGPU",
        DashboardCardId::Fans => tr("Fans", "Ventilatoare"),
        DashboardCardId::Battery => tr("Battery", "Baterie"),
        DashboardCardId::Ram => "RAM",
        DashboardCardId::Disk => "Disk",
    }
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
    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(10.5).color(text_col))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(0.0, 20.0)),
    );
    if resp.has_focus() {
        ui.painter().rect_stroke(
            resp.rect.expand(1.5),
            CornerRadius::same(5),
            Stroke::new(1.5_f32, ACCENT_QUIET),
            egui::StrokeKind::Middle,
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    if resp.hovered() {
        let cursor = if ui.is_enabled() {
            egui::CursorIcon::PointingHand
        } else {
            egui::CursorIcon::Default
        };
        ui.ctx().set_cursor_icon(cursor);
    }
    resp
}

fn icon_nudge_button(
    ui: &mut Ui,
    icon: IconKind,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(24.0, 24.0), sense);
    if ui.is_rect_visible(rect) {
        let hovered = enabled && resp.hovered();
        let active = enabled && resp.is_pointer_button_down_on();
        let (fill, border, icon_col) = if !enabled {
            (BG_WELL, BORDER_SUBTLE, TEXT_DISABLED)
        } else if active {
            (BG_ACTIVE, ACCENT_QUIET, TEXT_PRIMARY)
        } else if hovered {
            (BG_HOVER, BORDER_STRONG, TEXT_PRIMARY)
        } else {
            (BG_WELL, BORDER_SUBTLE, TEXT_MUTED)
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(5), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(5),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        if enabled && resp.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(6),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Outside,
            );
        }
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(13.0));
        paint_icon(painter, icon_rect, icon, icon_col);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip)
    });
    if resp.hovered() {
        ui.ctx().set_cursor_icon(if enabled {
            egui::CursorIcon::PointingHand
        } else {
            egui::CursorIcon::Default
        });
    }
    resp.on_hover_text(tooltip)
}

fn hero_metric_slot(ui: &mut Ui, text: &str, color: Color32) {
    ui.allocate_ui_with_layout(
        Vec2::new(78.0, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(mono_strong(text, 20.0, color));
        },
    );
}

fn paint_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let inset = 6.0_f32;
    let dash = 6.0_f32;
    let gap = 4.0_f32;
    let step = dash + gap;

    let draw_edge = |a: Pos2, b: Pos2| {
        let delta = b - a;
        let total = delta.length();
        if total <= 1.0 {
            return;
        }
        let dir = delta / total;
        let mut t = 0.0_f32;
        while t < total {
            let end = (t + dash).min(total);
            painter.line_segment([a + dir * t, a + dir * end], stroke);
            t += step;
        }
    };

    draw_edge(
        Pos2::new(rect.left() + inset, rect.top()),
        Pos2::new(rect.right() - inset, rect.top()),
    );
    draw_edge(
        Pos2::new(rect.left() + inset, rect.bottom()),
        Pos2::new(rect.right() - inset, rect.bottom()),
    );
    draw_edge(
        Pos2::new(rect.left(), rect.top() + inset),
        Pos2::new(rect.left(), rect.bottom() - inset),
    );
    draw_edge(
        Pos2::new(rect.right(), rect.top() + inset),
        Pos2::new(rect.right(), rect.bottom() - inset),
    );
}

fn render_card_bars(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    primary: BarSeries<'_>,
    secondary: BarSeries<'_>,
) {
    if !slot.show_bar {
        return;
    }
    ui.add_space(5.0);
    match slot.bar_mode {
        CardGraphMode::PrimaryOnly => {
            let show_labels = !slot.show_graph || slot.graph_mode == CardGraphMode::SecondaryOnly;
            multi_meter_bar(ui, &[&primary], show_labels);
        }
        CardGraphMode::SecondaryOnly => {
            multi_meter_bar(ui, &[&secondary], true);
        }
        CardGraphMode::Both => {
            multi_meter_bar(ui, &[&primary, &secondary], true);
        }
    }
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
    any_drag_active: bool,
    row_min_content_h: Option<f32>,
    actions: &mut Vec<DashboardAction>,
) -> (Rect, f32, Option<i32>, bool, Option<DashboardCardSlot>) {
    ui.push_id(slot.id, |ui| {
        let mut move_dir = None;
        let mut started_drag = false;
        let mut edited = slot.clone();
        let mut changed = false;
        let mut natural_content_h = 0.0_f32;

        let card_rect_id = Id::new(("lenovo_card_rect", slot.id));
        let card_drag_id = Id::new(("lenovo_card_body_drag", slot.id));

        // Register background drag sensor BEFORE child controls so non-button card regions can
        // initiate dragging without stealing clicks or tooltips from inner buttons.
        // Inner buttons explicitly set PointingHand/Default on hover so Grab never leaks.
        let prev_rect = customize
            .then(|| ui.data(|d| d.get_temp::<Rect>(card_rect_id)))
            .flatten();
        if let Some(prev_rect) = prev_rect {
            let bg_resp = ui.interact(prev_rect, card_drag_id, Sense::drag());
            let moved_enough = ui.input(|i| {
                i.pointer
                    .press_origin()
                    .zip(i.pointer.interact_pos())
                    .is_some_and(|(origin, pos)| origin.distance(pos) >= 5.0)
            });
            if bg_resp.dragged() && moved_enough {
                started_drag = true;
            } else if bg_resp.hovered() && !any_drag_active {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }

        let frame = if is_dragging {
            Frame::new()
                .fill(BG_WELL)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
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
            let content_top = ui.min_rect().top();
            if customize {
                // Full-width 24px top drag header bar left of matched 24px vector chevron buttons
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 24.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if icon_nudge_button(
                            ui,
                            IconKind::ChevronRight,
                            can_move_next,
                            tr("Move card forward", "Mută cardul înainte"),
                        )
                        .clicked()
                        {
                            move_dir = Some(1);
                        }
                        if icon_nudge_button(
                            ui,
                            IconKind::ChevronLeft,
                            can_move_prev,
                            tr("Move card back", "Mută cardul înapoi"),
                        )
                        .clicked()
                        {
                            move_dir = Some(-1);
                        }
                        ui.add_space(4.0);

                        let handle_w = ui.available_width().max(78.0);
                        let (grip_rect, grip_resp) = ui.allocate_exact_size(
                            Vec2::new(handle_w, 24.0),
                            Sense::click_and_drag(),
                        );
                        let grip_active = is_dragging
                            || grip_resp.is_pointer_button_down_on()
                            || grip_resp.dragged();
                        let grip_hot = grip_resp.hovered() || grip_active;

                        if grip_active {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        } else if grip_resp.hovered() && !any_drag_active {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        let grip_moved_enough = ui.input(|i| {
                            i.pointer
                                .press_origin()
                                .zip(i.pointer.interact_pos())
                                .is_some_and(|(origin, pos)| origin.distance(pos) >= 3.0)
                        });
                        if grip_resp.dragged() && grip_moved_enough {
                            started_drag = true;
                        }

                        let handle_fill = if grip_hot {
                            Color32::from_rgba_unmultiplied(
                                ACCENT_QUIET.r(),
                                ACCENT_QUIET.g(),
                                ACCENT_QUIET.b(),
                                28,
                            )
                        } else {
                            BG_WELL
                        };
                        let handle_border = if grip_hot {
                            Color32::from_rgba_unmultiplied(
                                ACCENT_QUIET.r(),
                                ACCENT_QUIET.g(),
                                ACCENT_QUIET.b(),
                                140,
                            )
                        } else {
                            BORDER_SUBTLE
                        };
                        let grip_col = if grip_hot { ACCENT_QUIET } else { TEXT_MUTED };

                        let painter = ui.painter();
                        painter.rect_filled(grip_rect, CornerRadius::same(5), handle_fill);
                        painter.rect_stroke(
                            grip_rect,
                            CornerRadius::same(5),
                            Stroke::new(1.0_f32, handle_border),
                            egui::StrokeKind::Inside,
                        );
                        let icon_rect = Rect::from_center_size(
                            Pos2::new(grip_rect.left() + 14.0, grip_rect.center().y),
                            Vec2::splat(13.0),
                        );
                        paint_icon(painter, icon_rect, IconKind::Grip, grip_col);
                        let label_galley = painter.layout_no_wrap(
                            tr("Drag card", "Mută cardul").to_owned(),
                            egui::FontId::proportional(11.0),
                            grip_col,
                        );
                        painter.galley(
                            Pos2::new(
                                grip_rect.left() + 26.0,
                                optical_galley_y(&label_galley, grip_rect.center().y),
                            ),
                            label_galley,
                            grip_col,
                        );
                    },
                );

                // Tidy per-card Bară: / Grafic: mode strips (uniform ACCENT_QUIET active accent)
                ui.add_space(5.0);
                let (pri_lbl, sec_lbl) = edited.id.graph_series_labels();

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(42.0, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new(tr("Bar:", "Bară:"))
                                    .size(10.5)
                                    .color(TEXT_MUTED),
                            );
                        },
                    );
                    if mini_pill_button(ui, tr("Off", "Oprit"), !edited.show_bar, ACCENT_QUIET)
                        .on_hover_text(tr(
                            "Hide the progress bar on this card",
                            "Ascunde bara de progres pe acest card",
                        ))
                        .clicked()
                        && edited.show_bar
                    {
                        edited.show_bar = false;
                        changed = true;
                    }
                    for (mode, lbl) in [
                        (CardGraphMode::PrimaryOnly, pri_lbl),
                        (CardGraphMode::SecondaryOnly, sec_lbl),
                        (CardGraphMode::Both, tr("Both", "Ambele")),
                    ] {
                        let selected = edited.show_bar && edited.bar_mode == mode;
                        if mini_pill_button(ui, lbl, selected, ACCENT_QUIET).clicked() && !selected
                        {
                            edited.show_bar = true;
                            edited.bar_mode = mode;
                            changed = true;
                        }
                    }
                });

                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(42.0, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new(tr("Graph:", "Grafic:"))
                                    .size(10.5)
                                    .color(TEXT_MUTED),
                            );
                        },
                    );
                    if mini_pill_button(ui, tr("Off", "Oprit"), !edited.show_graph, ACCENT_QUIET)
                        .on_hover_text(tr(
                            "Hide the live graph on this card",
                            "Ascunde graficul live pe acest card",
                        ))
                        .clicked()
                        && edited.show_graph
                    {
                        edited.show_graph = false;
                        changed = true;
                    }
                    for (mode, lbl) in [
                        (CardGraphMode::PrimaryOnly, pri_lbl),
                        (CardGraphMode::SecondaryOnly, sec_lbl),
                        (CardGraphMode::Both, tr("Both", "Ambele")),
                    ] {
                        let selected = edited.show_graph && edited.graph_mode == mode;
                        if mini_pill_button(ui, lbl, selected, ACCENT_QUIET).clicked() && !selected
                        {
                            edited.show_graph = true;
                            edited.graph_mode = mode;
                            changed = true;
                        }
                    }
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
            }

            match edited.id {
                DashboardCardId::Cpu => render_cpu_card(ui, &edited, hw, telemetry),
                DashboardCardId::IGpu => render_igpu_card(ui, &edited, hw, telemetry),
                DashboardCardId::Gpu => {
                    render_gpu_card(ui, &edited, hw, telemetry, dgpu_restarting, actions)
                }
                DashboardCardId::Fans => render_fans_card(ui, &edited, hw, telemetry),
                DashboardCardId::Battery => render_battery_card(ui, &edited, hw, telemetry),
                DashboardCardId::Ram => render_ram_card(ui, &edited, telemetry),
                DashboardCardId::Disk => render_disk_card(ui, &edited, telemetry),
            }

            // Record natural content height BEFORE matching sibling card height so rows shrink cleanly.
            // Use expand_to_include_y(content_top + min_h) instead of ui.set_min_height(min_h) because
            // egui's set_min_height adds from cursor().min.y (doubling the card height when called at the end).
            natural_content_h = (ui.min_rect().bottom() - content_top).max(0.0);
            if let Some(min_h) = row_min_content_h {
                let target_bottom = content_top + min_h;
                if target_bottom > ui.min_rect().bottom() + 0.5 {
                    ui.expand_to_include_y(target_bottom);
                }
            }
        });

        let rect = resp.response.rect;
        if customize {
            ui.data_mut(|d| d.insert_temp::<Rect>(card_rect_id, rect));
        } else {
            ui.data_mut(|d| d.remove::<Rect>(card_rect_id));
        }

        (
            rect,
            natural_content_h,
            move_dir,
            started_drag,
            changed.then_some(edited),
        )
    })
    .inner
}

fn render_cpu_card(
    ui: &mut Ui,
    slot: &DashboardCardSlot,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
) {
    let latest = &telemetry.latest;
    let cpu_usage_hist: Vec<f32> = telemetry.history.iter().map(|s| s.cpu_usage_pct).collect();
    let cpu_temps: Vec<f32> = telemetry
        .history
        .iter()
        .map(|s| s.cpu_temp_c as f32)
        .collect();
    let temp_color = temp_badge_color(latest.cpu_temp_c);
    let cpu_full = if hw.machine.cpu_brand.is_empty() {
        tr("Processor", "Procesor")
    } else {
        hw.machine.cpu_brand.as_str()
    };
    let cpu_short = short_cpu_label(&hw.machine.cpu_brand);

    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Hardware, 14.0, ACCENT_QUIET);
        ui.label(strong_text(
            tr("Processor", "Procesor"),
            13.0,
            TEXT_PRIMARY,
        ))
        .on_hover_text(cpu_full);
        if !cpu_short.is_empty() && ui.available_width() >= 210.0 {
            ui.add(
                egui::Label::new(RichText::new(&cpu_short).size(11.0).color(TEXT_MUTED)).truncate(),
            )
            .on_hover_text(cpu_full);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            status_badge(ui, &format!("{}°C", latest.cpu_temp_c), temp_color);
        });
    });

    ui.add_space(6.0);
    let card_w = ui.available_width();
    let sep = if card_w < 330.0 { " · " } else { "   ·   " };
    ui.allocate_ui_with_layout(
        Vec2::new(card_w, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            hero_metric_slot(ui, &format!("{:.1}%", latest.cpu_usage_pct), TEXT_PRIMARY);
            ui.add_space(4.0);
            let cpu_meta = match latest.cpu_power_watts {
                Some(w) => format!("{} MHz{sep}{:.1} W", latest.cpu_freq_mhz, w),
                None => format!("{} MHz", latest.cpu_freq_mhz),
            };
            ui.add(
                egui::Label::new(
                    RichText::new(cpu_meta)
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                )
                .truncate(),
            );
        },
    );

    render_card_bars(
        ui,
        slot,
        BarSeries {
            label: "CPU",
            fraction: (latest.cpu_usage_pct / 100.0).clamp(0.0, 1.0),
            color: ACCENT_QUIET,
            value_text: format!("{:.0}%", latest.cpu_usage_pct),
        },
        BarSeries {
            label: "Temp",
            fraction: ((latest.cpu_temp_c as f32 - 30.0) / 70.0).clamp(0.0, 1.0),
            color: temp_color,
            value_text: format!("{}°C", latest.cpu_temp_c),
        },
    );

    let tip = format!(
        "CPU: {:.1}%   ·   Temp: {}°C   ·   {} MHz",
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
        36.0,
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
    let igpu_name = igpu
        .name
        .as_deref()
        .unwrap_or_else(|| tr("Integrated GPU", "GPU Integrat"));
    let igpu_short = igpu.name.as_deref().map(short_gpu_label).unwrap_or_default();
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

    let igpu_active = igpu.available && !is_mux_only;
    ui.horizontal(|ui| {
        draw_icon(
            ui,
            IconKind::Monitor,
            14.0,
            if igpu_active { ACCENT_OK } else { TEXT_MUTED },
        );
        ui.label(strong_text(
            tr("Integrated GPU", "GPU Integrat"),
            13.0,
            TEXT_PRIMARY,
        ))
        .on_hover_text(igpu_name);
        if !igpu_short.is_empty() && ui.available_width() >= 260.0 {
            ui.add(
                egui::Label::new(RichText::new(&igpu_short).size(11.0).color(TEXT_MUTED))
                    .truncate(),
            )
            .on_hover_text(igpu_name);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(t) = igpu.temp_c {
                status_badge(ui, &format!("{t}°C"), temp_badge_color(t));
            }
            if !igpu_active {
                status_badge(
                    ui,
                    if is_mux_only {
                        tr("Inactive (MUX)", "Inactiv (MUX)")
                    } else {
                        tr("Unavailable", "Indisponibil")
                    },
                    TEXT_MUTED,
                );
            } else {
                status_badge(ui, tr("iGPU Active", "iGPU Activ"), ACCENT_OK);
            }
        });
    });

    ui.add_space(6.0);
    if igpu_active {
        let card_w = ui.available_width();
        let sep = if card_w < 330.0 { " · " } else { "   ·   " };
        let util = igpu.utilization_pct.unwrap_or(0.0);
        let vram_pct = igpu_vram_usage_pct(igpu);
        let vram_str = match (igpu.dedicated_used_mb, igpu.dedicated_total_mb) {
            (Some(u), Some(t)) if t > 0 => format!("VRAM {u}/{t} MB"),
            (Some(u), _) => format!("VRAM {u} MB"),
            _ => "VRAM —".into(),
        };
        let pwr_prefix = igpu
            .power_watts
            .map(|w| format!("{w:.1} W{sep}"))
            .unwrap_or_default();
        let shared_str = igpu
            .shared_used_mb
            .map(|s| format!("{sep}{} {s} MB", tr("Shared", "Partajat")))
            .unwrap_or_default();

        ui.allocate_ui_with_layout(
            Vec2::new(card_w, 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                hero_metric_slot(ui, &format!("{util:.1}%"), TEXT_PRIMARY);
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{pwr_prefix}{vram_str}{shared_str}"))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    )
                    .truncate(),
                );
            },
        );
        render_card_bars(
            ui,
            slot,
            BarSeries {
                label: "GPU",
                fraction: (util / 100.0).clamp(0.0, 1.0),
                color: ACCENT_OK,
                value_text: format!("{util:.0}%"),
            },
            BarSeries {
                label: "VRAM",
                fraction: (vram_pct / 100.0).clamp(0.0, 1.0),
                color: ACCENT_QUIET,
                value_text: format!("{vram_pct:.0}%"),
            },
        );
        let tip = format!("iGPU: {util:.1}%   ·   {pwr_prefix}{vram_str} ({vram_pct:.0}%){shared_str}");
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
            36.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            Some(&tip),
        );
    } else {
        let dgpu_short = latest
            .dgpu
            .name
            .as_deref()
            .map(short_gpu_label)
            .filter(|s| !s.is_empty());
        let mux_note = if is_mux_only {
            match dgpu_short {
                Some(ref name) => {
                    if is_ro() {
                        format!("Ecranul este conectat direct la {name}. iGPU rămâne listat în Windows, dar este inactiv.")
                    } else {
                        format!("Display is connected directly to {name}. The iGPU stays listed in Windows but is idle.")
                    }
                }
                None => tr(
                    "Display is connected directly to the dedicated GPU. The iGPU stays listed in Windows but is idle.",
                    "Ecranul este conectat direct la placa video dedicată. iGPU rămâne listat în Windows, dar este inactiv.",
                )
                .to_string(),
            }
        } else {
            tr(
                "No active integrated GPU was detected.",
                "Nu a fost detectat un GPU integrat activ.",
            )
            .to_string()
        };
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(strong_text(
                    if is_mux_only {
                        tr("Off (dGPU MUX)", "Oprit (dGPU MUX)")
                    } else {
                        tr("iGPU Unavailable", "iGPU Indisponibil")
                    },
                    18.0,
                    TEXT_MUTED,
                ));
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(RichText::new(mux_note).size(11.5).color(TEXT_MUTED))
                        .truncate(),
                );
            },
        );
        render_card_bars(
            ui,
            slot,
            BarSeries {
                label: "GPU",
                fraction: 0.0,
                color: TEXT_MUTED,
                value_text: "0%".into(),
            },
            BarSeries {
                label: "VRAM",
                fraction: 0.0,
                color: TEXT_DISABLED,
                value_text: "0%".into(),
            },
        );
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
            36.0,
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
    let gpu_label = dgpu
        .name
        .as_deref()
        .unwrap_or_else(|| tr("Dedicated GPU", "GPU Dedicat"));
    let gpu_short = dgpu.name.as_deref().map(short_gpu_label).unwrap_or_default();
    let gpu_temp = dgpu.temp_c.unwrap_or(latest.gpu_temp_c);
    let killable_count = dgpu.processes.iter().filter(|p| p.killable).count();
    let is_mux_only = hw.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly);
    let no_dgpu = !hw.capabilities.has_nvidia_dgpu && !dgpu.pnp_present;

    let (state_text, state_col) = if no_dgpu {
        (tr("No dGPU", "Fără dGPU").to_string(), TEXT_MUTED)
    } else {
        match dgpu.state {
            DgpuPowerState::PoweredOff => {
                if !dgpu.pnp_present {
                    (
                        tr("Off (iGPU Only)", "Oprit (iGPU Only)").to_string(),
                        ACCENT_OK,
                    )
                } else {
                    (
                        tr("Off (D3 Sleep)", "Oprit (D3 Sleep)").to_string(),
                        ACCENT_OK,
                    )
                }
            }
            DgpuPowerState::Inactive => (
                tr("Inactive (0 apps)", "Inactiv (0 apl.)").to_string(),
                ACCENT_QUIET,
            ),
            DgpuPowerState::Active => (
                {
                    let n = dgpu.processes.len();
                    let unit = tr_plural(n, "app", "apps", "apl.", "apl.");
                    if is_ro() {
                        format!("Activ ({n} {unit})")
                    } else {
                        format!("Active ({n} {unit})")
                    }
                },
                ACCENT_CUSTOM,
            ),
            DgpuPowerState::MonitorConnected => (
                tr("External display", "Monitor extern").to_string(),
                ACCENT_WARN,
            ),
        }
    };

    if ui.available_width() < 340.0 {
        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Bolt, 14.0, state_col);
            ui.label(strong_text(
                tr("Dedicated GPU", "GPU Dedicat"),
                13.0,
                TEXT_PRIMARY,
            ))
            .on_hover_text(gpu_label);
            status_badge(ui, &state_text, state_col);
            if dgpu.active && gpu_temp > 0 {
                status_badge(ui, &format!("{gpu_temp}°C"), temp_badge_color(gpu_temp));
            }
        });
    } else {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Bolt, 14.0, state_col);
            ui.label(strong_text(
                tr("Dedicated GPU", "GPU Dedicat"),
                13.0,
                TEXT_PRIMARY,
            ))
            .on_hover_text(gpu_label);
            if !gpu_short.is_empty() && ui.available_width() >= 270.0 {
                ui.add(
                    egui::Label::new(RichText::new(&gpu_short).size(11.0).color(TEXT_MUTED))
                        .truncate(),
                )
                .on_hover_text(gpu_label);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if dgpu.active && gpu_temp > 0 {
                    status_badge(ui, &format!("{gpu_temp}°C"), temp_badge_color(gpu_temp));
                }
                status_badge(ui, &state_text, state_col);
            });
        });
    }

    ui.add_space(6.0);
    if dgpu.active {
        let card_w = ui.available_width();
        let sep = if card_w < 330.0 { " · " } else { "   ·   " };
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
            Vec2::new(card_w, 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                hero_metric_slot(ui, &format!("{load_u}%"), TEXT_PRIMARY);
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{pwr}{sep}{vram_label}"))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    )
                    .truncate(),
                );
            },
        );
        render_card_bars(
            ui,
            slot,
            BarSeries {
                label: "GPU",
                fraction: (load_u as f32 / 100.0).clamp(0.0, 1.0),
                color: ACCENT_CUSTOM,
                value_text: format!("{load_u}%"),
            },
            BarSeries {
                label: "VRAM",
                fraction: (vram_pct / 100.0).clamp(0.0, 1.0),
                color: ACCENT_QUIET,
                value_text: format!("{vram_pct:.0}%"),
            },
        );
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
            36.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            Some(&tip),
        );

        // Dedicated non-colliding footer row with non-timed Cancel/Confirm on Kill (N)
        let kill_confirm_id = ui.id().with("dash_kill_all_dgpu_confirm");
        let mut kill_pending = get_pending_confirm::<bool>(ui, kill_confirm_id).unwrap_or(false);
        if killable_count == 0 || dgpu_restarting {
            kill_pending = false;
        }
        if kill_pending && take_escape_cancel(ui) {
            kill_pending = false;
        }

        ui.add_space(5.0);
        let can_restart = dgpu.pnp_present && !is_mux_only && !dgpu_restarting;
        let restart_lbl = if dgpu_restarting {
            tr("Restarting...", "Repornește...")
        } else {
            "Restart dGPU"
        };
        let restart_tip = if dgpu_restarting {
            tr(
                "Restarting dGPU — please wait for the operation to finish.",
                "Se repornește dGPU — așteaptă finalizarea operațiunii.",
            )
        } else if is_mux_only {
            tr(
                "Unavailable in dGPU Only (MUX) mode.",
                "Indisponibil în modul dGPU Only (MUX).",
            )
        } else {
            tr(
                "Disables and re-enables the NVIDIA GPU to return it to D3 sleep.",
                "Dezactivează și reactivează placa NVIDIA pentru a o readuce în sleep D3.",
            )
        };

        if kill_pending {
            let app_unit = tr_plural(killable_count, "app", "apps", "aplicație", "aplicații");
            let confirm_lbl = if is_ro() {
                format!("Confirmi ({killable_count} {app_unit})?")
            } else {
                format!("Confirm ({killable_count} {app_unit})?")
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                if mini_pill_button(ui, &confirm_lbl, true, ACCENT_PERFORMANCE)
                    .on_hover_text(tr(
                        "Close all user applications running on the NVIDIA GPU (critical Windows system processes are protected).",
                        "Închide toate aplicațiile utilizator de pe placa NVIDIA (procesele critice de sistem Windows sunt protejate).",
                    ))
                    .clicked()
                {
                    kill_pending = false;
                    actions.push(DashboardAction::KillAllDgpuApps);
                }
                if mini_pill_button(ui, tr("Cancel", "Anulează"), false, TEXT_MUTED).clicked() {
                    kill_pending = false;
                }
                ui.add_enabled_ui(can_restart, |ui| {
                    if mini_pill_button(ui, restart_lbl, false, ACCENT_QUIET)
                        .on_hover_text(restart_tip)
                        .on_disabled_hover_text(restart_tip)
                        .clicked()
                    {
                        actions.push(DashboardAction::RestartDgpu);
                    }
                });
            });
        } else {
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 22.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.add_enabled_ui(can_restart, |ui| {
                        if mini_pill_button(ui, restart_lbl, false, ACCENT_QUIET)
                            .on_hover_text(restart_tip)
                            .on_disabled_hover_text(restart_tip)
                            .clicked()
                        {
                            actions.push(DashboardAction::RestartDgpu);
                        }
                    });

                    if killable_count > 0
                        && mini_pill_button(
                            ui,
                            &if is_ro() {
                                format!("Oprește ({killable_count})")
                            } else {
                                format!("Kill ({killable_count})")
                            },
                            true,
                            ACCENT_PERFORMANCE,
                        )
                        .on_hover_text(tr(
                            "Ask for confirmation before closing all user applications running on the NVIDIA GPU.",
                            "Cere confirmare înainte de a închide toate aplicațiile utilizator care rulează pe placa video NVIDIA.",
                        ))
                        .clicked()
                    {
                        kill_pending = true;
                    }

                    // Remaining left width holds app preview without overlapping buttons
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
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
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{preview}{more}"))
                                        .size(10.5)
                                        .color(TEXT_MUTED),
                                )
                                .truncate(),
                            )
                            .on_hover_text(full_tip);
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr("No active apps", "Fără aplicații active"))
                                        .size(10.5)
                                        .color(TEXT_MUTED),
                                )
                                .truncate(),
                            );
                        }
                    });
                },
            );
        }

        set_pending_confirm(ui, kill_confirm_id, kill_pending.then_some(true));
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
                if no_dgpu {
                    ui.label(strong_text(
                        tr("No dGPU", "Fără dGPU"),
                        18.0,
                        TEXT_MUTED,
                    ));
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(
                                "This laptop does not have a dedicated NVIDIA GPU.",
                                "Acest laptop nu are placă video dedicată NVIDIA.",
                            ))
                            .size(11.5)
                            .color(TEXT_MUTED),
                        )
                        .truncate(),
                    );
                } else {
                    ui.label(strong_text(
                        tr("dGPU Off", "dGPU Oprit"),
                        18.0,
                        ACCENT_OK,
                    ));
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(if is_ro() {
                                format!("0 W · iGPU activ · {mode_str}")
                            } else {
                                format!("0 W · iGPU active · {mode_str}")
                            })
                            .size(11.5)
                            .color(TEXT_MUTED),
                        )
                        .truncate(),
                    );
                }
            },
        );
        render_card_bars(
            ui,
            slot,
            BarSeries {
                label: "GPU",
                fraction: 0.0,
                color: ACCENT_CUSTOM,
                value_text: "0%".into(),
            },
            BarSeries {
                label: "VRAM",
                fraction: 0.0,
                color: ACCENT_QUIET,
                value_text: "0%".into(),
            },
        );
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
            36.0,
            Some("0–100%"),
            Some("0–100%"),
            Some("0–100%"),
            Some(if no_dgpu {
                tr(
                    "System without a dedicated NVIDIA GPU",
                    "Sistem fără placă video dedicată NVIDIA",
                )
            } else {
                tr(
                    "dGPU off (D3 Sleep / iGPU Only) — GPU % and VRAM % history",
                    "dGPU oprit (D3 Sleep / iGPU Only) — istoric GPU % și VRAM %",
                )
            }),
        );

        // Compact single-line footer matching active dGPU card height so card never jumps
        ui.add_space(5.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 22.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                let sleep_note = if no_dgpu {
                    tr(
                        "Integrated graphics only (iGPU) system",
                        "Sistem doar cu grafică integrată (iGPU)",
                    )
                } else if !dgpu.pnp_present {
                    tr(
                        "PCIe disconnected (iGPU Only) · 0 apps on NVIDIA",
                        "Deconectat PCIe (iGPU Only) · 0 aplicații pe NVIDIA",
                    )
                } else {
                    tr(
                        "D3 Cold Sleep active · 0 apps on NVIDIA",
                        "D3 Cold Sleep activ · 0 aplicații pe NVIDIA",
                    )
                };
                ui.add(
                    egui::Label::new(RichText::new(sleep_note).size(10.5).color(TEXT_MUTED))
                        .truncate(),
                );
            },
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
    let has_fan_sensors = hw.capabilities.sensors_backend
        != crate::hardware::compatibility::SensorsBackend::None;
    let bios_table_max = hw.gamezone_caps.fan_max_speed.max(1000);
    let scale_max = bios_table_max.max(peak_rpm).max(hist_peak);

    ui.horizontal(|ui| {
        draw_icon(ui, IconKind::Fan, 14.0, ACCENT_QUIET);
        ui.label(strong_text(tr("Fans", "Ventilatoare"), 13.0, TEXT_PRIMARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !has_fan_sensors {
                status_badge(
                    ui,
                    tr("Sensors unavailable", "Senzori indisponibili"),
                    TEXT_MUTED,
                );
            } else if hw.gamezone_state.fan_cooling_boost {
                status_badge(
                    ui,
                    tr("Max Boost (BIOS)", "Boost Maxim (BIOS)"),
                    ACCENT_PERFORMANCE,
                );
            } else if hw.gamezone_state.fan_full_speed {
                status_badge(
                    ui,
                    tr("Full Speed (100%)", "Full Speed (100%)"),
                    ACCENT_PERFORMANCE,
                );
            } else if hw.gamezone_caps.fan_max_speed > 0 {
                status_badge(
                    ui,
                    &if is_ro() {
                        format!("Curbă {bios_table_max} RPM")
                    } else {
                        format!("Curve {bios_table_max} RPM")
                    },
                    TEXT_MUTED,
                );
            } else {
                status_badge(ui, tr("BIOS Control", "Control BIOS"), TEXT_MUTED);
            }
        });
    });

    ui.add_space(6.0);
    let rpm_font_sz = if ui.available_width() < 320.0 {
        14.5
    } else {
        17.0
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
        ui.label(RichText::new("CPU").size(11.5).color(TEXT_MUTED));
        let fan1_txt = if has_fan_sensors {
            format!("{:4} RPM", latest.fan1_rpm)
        } else {
            "   — RPM".to_string()
        };
        ui.label(mono_strong(
            fan1_txt,
            rpm_font_sz,
            if has_fan_sensors { TEXT_PRIMARY } else { TEXT_MUTED },
        ));
        ui.add_space(8.0);
        ui.label(RichText::new("GPU").size(11.5).color(TEXT_MUTED));
        let fan2_txt = if has_fan_sensors {
            format!("{:4} RPM", latest.fan2_rpm)
        } else {
            "   — RPM".to_string()
        };
        ui.label(mono_strong(
            fan2_txt,
            rpm_font_sz,
            if has_fan_sensors { TEXT_PRIMARY } else { TEXT_MUTED },
        ));
    });

    let fan_boost = hw.gamezone_state.fan_full_speed || hw.gamezone_state.fan_cooling_boost;
    render_card_bars(
        ui,
        slot,
        BarSeries {
            label: "Fan CPU",
            fraction: (latest.fan1_rpm as f32 / scale_max as f32).clamp(0.0, 1.0),
            color: if fan_boost {
                ACCENT_PERFORMANCE
            } else {
                ACCENT_QUIET
            },
            value_text: format!("{} RPM", latest.fan1_rpm),
        },
        BarSeries {
            label: "Fan GPU",
            fraction: (latest.fan2_rpm as f32 / scale_max as f32).clamp(0.0, 1.0),
            color: if fan_boost {
                ACCENT_PERFORMANCE
            } else {
                ACCENT_CUSTOM
            },
            value_text: format!("{} RPM", latest.fan2_rpm),
        },
    );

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
        36.0,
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

    let bat_narrow = ui.available_width() < 350.0;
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
        ui.label(strong_text(
            tr("Battery & Power", "Baterie & Alimentare"),
            13.0,
            TEXT_PRIMARY,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if bat.on_ac {
                status_badge(
                    ui,
                    if bat_narrow {
                        "AC"
                    } else {
                        tr("On AC Power", "Pe Încărcător (AC)")
                    },
                    ACCENT_OK,
                );
            } else {
                status_badge(
                    ui,
                    if bat_narrow {
                        tr("Battery", "Baterie")
                    } else {
                        tr("On Battery (DC)", "Pe Baterie (DC)")
                    },
                    ACCENT_WARN,
                );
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
        .map(|h| {
            if is_ro() {
                format!("Sănătate {h:.1}%")
            } else {
                format!("Health {h:.1}%")
            }
        })
        .unwrap_or_else(|| tr("Health —", "Sănătate —").to_string());

    let card_w = ui.available_width();
    let sep = if card_w < 330.0 { " · " } else { "   ·   " };
    ui.allocate_ui_with_layout(
        Vec2::new(card_w, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            hero_metric_slot(ui, &format!("{}%", bat.percent), TEXT_PRIMARY);
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{pwr_str}{sep}{health_str}"))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                )
                .truncate(),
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

    let power_frac = (bat.power_watts.unwrap_or(0.0).abs() / max_w.max(1.0)).clamp(0.0, 1.0);
    render_card_bars(
        ui,
        slot,
        BarSeries {
            label: tr("Level", "Nivel"),
            fraction: frac,
            color: bar_col,
            value_text: format!("{}%", bat.percent),
        },
        BarSeries {
            label: tr("Power", "Putere"),
            fraction: power_frac,
            color: ACCENT_QUIET,
            value_text: pwr_str.clone(),
        },
    );

    let w_scale = format!("0–{max_w:.0} W");
    let tip = if is_ro() {
        format!(
            "Baterie: {}%   ·   Putere: {pwr_str}   ·   {health_str}",
            bat.percent
        )
    } else {
        format!(
            "Battery: {}%   ·   Power: {pwr_str}   ·   {health_str}",
            bat.percent
        )
    };
    render_card_graph(
        ui,
        slot,
        SparklineSeries {
            label: tr("Level", "Nivel"),
            values: &pct_hist,
            min_v: 0.0,
            max_v: 100.0,
            color: bar_col,
            current_text: format!("{}%", bat.percent),
        },
        SparklineSeries {
            label: tr("Power", "Putere"),
            values: &watts_hist,
            min_v: 0.0,
            max_v: max_w,
            color: ACCENT_QUIET,
            current_text: pwr_str.clone(),
        },
        36.0,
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
        .unwrap_or_else(|| tr("Unavailable", "Indisponibil"));
    let cap_str = match (bat.full_charge_capacity_mwh, bat.design_capacity_mwh) {
        (Some(f), Some(d)) => format!("   ·   {f}/{d} mWh"),
        _ => String::new(),
    };
    ui.add(
        egui::Label::new(
            RichText::new(if is_ro() {
                format!("Mod încărcare: {mode_text}{cap_str}")
            } else {
                format!("Charge mode: {mode_text}{cap_str}")
            })
            .size(11.0)
            .color(TEXT_MUTED),
        )
        .wrap(),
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
        ui.label(strong_text(
            tr("RAM Memory", "Memorie RAM"),
            13.0,
            TEXT_PRIMARY,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            status_badge(
                ui,
                &format!("{:.1} / {:.1} GB", latest.ram_used_gb, latest.ram_total_gb),
                accent,
            );
        });
    });

    ui.add_space(6.0);
    let card_w = ui.available_width();
    let sep = if card_w < 330.0 { " · " } else { "   ·   " };
    ui.allocate_ui_with_layout(
        Vec2::new(card_w, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            hero_metric_slot(ui, &format!("{ram_pct:.1}%"), TEXT_PRIMARY);
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(if is_ro() {
                        format!(
                            "Liber {:.1} GB{sep}Swap {:.1}/{:.1} GB",
                            latest.ram_available_gb, latest.swap_used_gb, latest.swap_total_gb
                        )
                    } else {
                        format!(
                            "Free {:.1} GB{sep}Swap {:.1}/{:.1} GB",
                            latest.ram_available_gb, latest.swap_used_gb, latest.swap_total_gb
                        )
                    })
                    .monospace()
                    .size(11.5)
                    .color(TEXT_MUTED),
                )
                .truncate(),
            );
        },
    );

    render_card_bars(
        ui,
        slot,
        BarSeries {
            label: "RAM",
            fraction: (ram_pct / 100.0).clamp(0.0, 1.0),
            color: accent,
            value_text: format!("{ram_pct:.0}%"),
        },
        BarSeries {
            label: "Swap",
            fraction: (swap_pct / 100.0).clamp(0.0, 1.0),
            color: ACCENT_CUSTOM,
            value_text: format!("{swap_pct:.0}%"),
        },
    );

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
        36.0,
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
        ui.label(strong_text(
            tr("Disk & Storage", "Disk & Stocare"),
            13.0,
            TEXT_PRIMARY,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(t) = disk.temp_c {
                status_badge(ui, &format!("{t}°C"), temp_col);
            } else {
                status_badge(ui, "SSD —°C", TEXT_MUTED);
            }
        });
    });

    ui.add_space(6.0);
    let card_w = ui.available_width();
    let sep = if card_w < 330.0 { " · " } else { "   ·   " };
    ui.allocate_ui_with_layout(
        Vec2::new(card_w, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            hero_metric_slot(ui, &format!("{:.1}%", disk.utilization_pct), TEXT_PRIMARY);
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "R {:.1} · W {:.1} MB/s{sep}{:.0}/{:.0} GB",
                        disk.read_mb_s, disk.write_mb_s, disk.total_used_gb, disk.total_capacity_gb
                    ))
                    .monospace()
                    .size(11.5)
                    .color(TEXT_MUTED),
                )
                .truncate(),
            );
        },
    );

    let temp_txt = disk
        .temp_c
        .map(|t| format!("{t}°C"))
        .unwrap_or_else(|| "—".into());
    let temp_frac = disk
        .temp_c
        .map(|t| ((t as f32 - 20.0) / 65.0).clamp(0.0, 1.0))
        .unwrap_or(0.0);
    render_card_bars(
        ui,
        slot,
        BarSeries {
            label: "I/O",
            fraction: (disk.utilization_pct / 100.0).clamp(0.0, 1.0),
            color: ACCENT_QUIET,
            value_text: format!("{:.0}%", disk.utilization_pct),
        },
        BarSeries {
            label: "Temp",
            fraction: temp_frac,
            color: temp_col,
            value_text: temp_txt.clone(),
        },
    );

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
        36.0,
        None,
        Some("0–100%"),
        Some("20–85°C"),
        Some(&tip),
    );

    // Partition summary placed cleanly below sparkline (matching Battery/GPU footer anatomy)
    if !disk.drives.is_empty() {
        ui.add_space(5.0);
        let summary: String = disk
            .drives
            .iter()
            .map(|d| {
                format!(
                    "{} {:.0}/{:.0} GB ({:.0}%)",
                    d.letter,
                    d.used_gb,
                    d.total_gb,
                    d.used_pct()
                )
            })
            .collect::<Vec<_>>()
            .join("   ·   ");
        ui.add(
            egui::Label::new(
                RichText::new(summary)
                    .monospace()
                    .size(10.5)
                    .color(TEXT_MUTED),
            )
            .wrap(),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TileBlockReason {
    NeedsAc,
    Unsupported,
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
    block_reason: Option<TileBlockReason>,
    on_ac: bool,
    ai_status: &AiEngineStatus,
) -> TileOutcome {
    let blocked = block_reason.is_some();
    let accent = if blocked {
        TEXT_DISABLED
    } else {
        mode_color(mode)
    };
    let clickable = !active && !blocked;

    let id = ui.id().with(("pm_tile", mode.label()));
    let hovered = clickable && ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let active_t = crate::ui::motion::animate_t(
        ui.ctx(),
        id.with("active_anim"),
        if active { 1.0 } else { 0.0 },
        crate::ui::motion::DUR_EXPRESSIVE,
    );
    let active_ease = crate::ui::motion::ease_out_cubic(active_t);
    let hover_t = crate::ui::motion::ease_out_cubic(crate::ui::motion::animate_t(
        ui.ctx(),
        id.with("hover_anim"),
        if hovered { 1.0 } else { 0.0 },
        crate::ui::motion::DUR_FAST,
    ));

    let tint_strength = if mode == PowerMode::Balanced {
        0.06
    } else {
        0.11
    };
    let active_fill = crate::ui::theme::tint_surface(BG_CARD, accent, tint_strength);
    let base_fill = crate::ui::motion::lerp_color(BG_CARD, BG_HOVER, hover_t);
    let fill = crate::ui::motion::lerp_color(base_fill, active_fill, active_ease);

    let active_border_col =
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 190);
    let base_border_col = crate::ui::motion::lerp_color(BORDER_SUBTLE, BORDER_STRONG, hover_t);
    let border_col = crate::ui::motion::lerp_color(base_border_col, active_border_col, active_ease);
    let border = Stroke::new(1.0_f32 + 0.5_f32 * active_ease, border_col);

    let mut inner_outcome = TileOutcome::None;

    let frame_resp = Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_height(112.0);
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                let dot_color = if blocked { TEXT_DISABLED } else { accent };
                ui.painter().circle_filled(dot_rect.center(), 4.0, dot_color);
                if active_t > 0.01 {
                    let halo_eased = crate::ui::motion::ease_out_back(active_t);
                    let halo_r = 4.0 + 2.4 * halo_eased;
                    let halo_a = (110.0 * active_ease).round() as u8;
                    ui.painter().circle_stroke(
                        dot_rect.center(),
                        halo_r,
                        Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                accent.r(),
                                accent.g(),
                                accent.b(),
                                halo_a,
                            ),
                        ),
                    );
                }

                let badge_reserve = if active { 66.0 } else { 0.0 };
                let label_w = (ui.available_width() - badge_reserve).max(40.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(label_w, 20.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(strong_text(
                                mode.label(),
                                14.5,
                                if blocked { TEXT_DISABLED } else { TEXT_PRIMARY },
                            ))
                            .truncate(),
                        );
                    },
                );

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if active {
                        status_badge(ui, tr("ACTIVE", "ACTIV"), accent);
                    }
                });
            });

            ui.add_space(5.0);
            ui.add(
                egui::Label::new(
                    RichText::new(desc)
                        .size(11.5)
                        .color(if blocked { TEXT_DISABLED } else { TEXT_MUTED }),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(mode.led_hint())
                        .size(10.5)
                        .color(if blocked { TEXT_DISABLED } else { TEXT_MUTED }),
                )
                .wrap(),
            );

            if let Some(reason) = block_reason {
                ui.add_space(6.0);
                match reason {
                    TileBlockReason::NeedsAc => {
                        status_badge(ui, tr("AC Only", "Doar AC"), ACCENT_WARN);
                    }
                    TileBlockReason::Unsupported => {
                        status_badge(ui, tr("Unsupported", "Nesuportat"), TEXT_MUTED);
                    }
                }
            } else if active && mode == PowerMode::Balanced && ai_status.supported {
                ui.add_space(6.0);
                let (label, btn_accent, tooltip) = if ai_status.enabled {
                    if ai_status.active_submode > 0 {
                        let game = ai_status
                            .detected_game
                            .as_deref()
                            .unwrap_or_else(|| tr("Active game", "Joc activ"));
                        (
                            format!("AI Engine: SM {}", ai_status.active_submode),
                            Some(ACCENT_OK),
                            if is_ro() {
                                format!(
                                    "Lenovo AI Engine ACTIV în BIOS (SubMode {}) pentru '{game}'. Apasă pentru a opri.",
                                    ai_status.active_submode
                                )
                            } else {
                                format!(
                                    "Lenovo AI Engine ACTIVE in BIOS (SubMode {}) for '{game}'. Click to disable.",
                                    ai_status.active_submode
                                )
                            },
                        )
                    } else if !on_ac {
                        (
                            tr("AI Engine: On", "AI Engine: Pornit").to_string(),
                            Some(ACCENT_QUIET),
                            tr(
                                "AI Engine is on (same as Legion Toolkit), but only applies SubMode 1–4 on AC power when a game is running.",
                                "AI Engine este pornit (identic cu Legion Toolkit), dar aplică SubMode 1–4 doar pe încărcător (AC) când rulează un joc.",
                            )
                            .to_string(),
                        )
                    } else {
                        let sync_note = if ai_status.synced_with_llt {
                            tr(" Synced with Legion Toolkit.", " Sincronizat cu Legion Toolkit.")
                        } else {
                            ""
                        };
                        (
                            tr("AI Engine: On", "AI Engine: Pornit").to_string(),
                            Some(ACCENT_QUIET),
                            if is_ro() {
                                format!(
                                    "AI Engine activ în fundal ({} jocuri BIOS + {} GameConfigStore). Aplică automat SubMode 1–4 când pornești un joc pe AC.{sync_note}",
                                    ai_status.op_list_count, ai_status.game_store_count
                                )
                            } else {
                                format!(
                                    "AI Engine active in background ({} BIOS games + {} GameConfigStore). Automatically applies SubMode 1–4 when launching a game on AC.{sync_note}",
                                    ai_status.op_list_count, ai_status.game_store_count
                                )
                            },
                        )
                    }
                } else {
                    (
                        tr("AI Engine: Off", "AI Engine: Oprit").to_string(),
                        None,
                        tr(
                            "Enables Lenovo AI Engine for Balanced mode — automatically optimizes power and fans when a game is detected on AC.",
                            "Activează Lenovo AI Engine pentru modul Balanced — optimizează automat puterea și ventilatoarele când detectează un joc pe AC.",
                        )
                        .to_string(),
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
                if icon_button(
                    ui,
                    IconKind::Sliders,
                    tr("Open Editor", "Editor Custom"),
                    Some(ACCENT_CUSTOM),
                    true,
                )
                .on_hover_text(tr(
                    "Open Custom Mode power limits, fan curves, and saved profiles.",
                    "Deschide limitele de putere, curbele de ventilatoare și profilurile din Custom Mode.",
                ))
                .clicked()
                {
                    inner_outcome = TileOutcome::OpenCustomEditor;
                }
            } else if !active && mode == PowerMode::Balanced && ai_status.supported {
                ui.add_space(8.0);
                let (tag, col) = if ai_status.enabled {
                    (tr("AI Engine: On", "AI Engine: Pornit"), ACCENT_QUIET)
                } else {
                    (tr("AI Engine", "AI Engine"), TEXT_MUTED)
                };
                ui.label(RichText::new(tag).size(10.5).color(col));
            }
        });

    let tile_a11y = format!(
        "{}. {desc}. {}",
        mode.label(),
        match block_reason {
            Some(TileBlockReason::NeedsAc) => tr("AC Only", "Doar AC"),
            Some(TileBlockReason::Unsupported) => tr("Unsupported", "Nesuportat"),
            None if active => tr("Active", "Activ"),
            None => tr("Inactive", "Inactiv"),
        }
    );
    if clickable {
        let interact = ui.interact(frame_resp.response.rect, id, Sense::click());
        interact.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                true,
                active,
                tile_a11y.clone(),
            )
        });
        ui.data_mut(|d| d.insert_temp(id, interact.hovered()));
        if interact.has_focus() {
            ui.painter().rect_stroke(
                frame_resp.response.rect.expand(1.5),
                CornerRadius::same(9),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Outside,
            );
        }
        if interact.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if interact.clicked() {
            return TileOutcome::SelectMode;
        }
    } else {
        ui.data_mut(|d| d.insert_temp(id, false));
        let hover_resp = ui.interact(frame_resp.response.rect, id, Sense::hover());
        hover_resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                !blocked,
                active,
                tile_a11y.clone(),
            )
        });
        if let Some(reason) = block_reason {
            let tip = match reason {
                TileBlockReason::NeedsAc => tr(
                    "This power mode requires the laptop to be connected to AC power.",
                    "Acest mod de putere necesită conectarea laptopului la încărcător (AC).",
                ),
                TileBlockReason::Unsupported => tr(
                    "Lenovo power profiles are not reported as supported by this device's BIOS.",
                    "Profilurile de putere Lenovo nu sunt raportate ca suportate de BIOS-ul acestui dispozitiv.",
                ),
            };
            hover_resp.on_hover_text(tip);
        }
    }

    inner_outcome
}

fn power_strip_cols(avail_w: f32) -> usize {
    if avail_w < 860.0 {
        2
    } else {
        4
    }
}

fn telemetry_grid_cols(avail_w: f32) -> usize {
    if avail_w < 640.0 {
        1
    } else {
        2
    }
}

fn quick_toggle_cols(avail_w: f32, item_count: usize) -> usize {
    if avail_w < 720.0 {
        2
    } else if avail_w < 940.0 {
        3
    } else {
        item_count.max(1)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_responsive_breakpoints_avoid_narrow_overflow() {
        // Min window width (860px - 214px sidebar - ~36px margins ≈ 610px)
        assert_eq!(power_strip_cols(610.0), 2);
        assert_eq!(telemetry_grid_cols(610.0), 1);
        assert_eq!(quick_toggle_cols(610.0, 5), 2);

        // Mid width (e.g. ~934px window ≈ 684px content)
        assert_eq!(power_strip_cols(684.0), 2);
        assert_eq!(telemetry_grid_cols(684.0), 2);
        assert_eq!(quick_toggle_cols(684.0, 5), 2);

        // Default launch width (1040px - 214px - ~36px ≈ 790px)
        assert_eq!(power_strip_cols(790.0), 2);
        assert_eq!(telemetry_grid_cols(790.0), 2);
        assert_eq!(quick_toggle_cols(790.0, 5), 3);

        // Wide window (>= 1110px ≈ 860px+ content)
        assert_eq!(power_strip_cols(860.0), 4);
        assert_eq!(telemetry_grid_cols(860.0), 2);
        assert_eq!(quick_toggle_cols(940.0, 5), 5);
    }
}
