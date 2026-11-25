use egui::{
    Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2,
};

use crate::config::AppConfig;
use crate::hardware::fan::FanCurve;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, icon_button, page_header, status_badge, toggle_switch, ACCENT_CUSTOM, ACCENT_OK,
    ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, BG_CARD, BG_WELL, BORDER_STRONG, BORDER_SUBTLE,
    TEXT_DISABLED, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum FanUiAction {
    SetFullSpeed(bool),
    ApplyCurve(FanCurve),
    SavePreset { name: String, rpm: [u16; 10] },
    ResetToBiosDefault,
}

pub fn render_fans_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    curve: &mut FanCurve,
    config: &AppConfig,
    new_preset_name: &mut String,
    actions: &mut Vec<FanUiAction>,
) {
    page_header(
        ui,
        "Ventilatoare & Curbe Custom",
        "Trage cu mouse-ul cele 10 puncte de turație (0–5200 RPM) și aplică în Custom Mode",
    );

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // 1. Live Fan & Thermal Strip + Full Speed Switch
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            metric_chip(
                ui,
                "Fan 1",
                &format!("{:4} RPM", telemetry.latest.fan1_rpm),
                ACCENT_QUIET,
            );
            ui.add_space(6.0);
            metric_chip(
                ui,
                "Fan 2",
                &format!("{:4} RPM", telemetry.latest.fan2_rpm),
                ACCENT_QUIET,
            );
            ui.add_space(6.0);
            metric_chip(
                ui,
                "CPU",
                &format!("{:2} °C", telemetry.latest.cpu_temp_c),
                ACCENT_WARN,
            );
            ui.add_space(6.0);
            metric_chip(
                ui,
                "GPU",
                &format!("{:2} °C", telemetry.latest.gpu_temp_c),
                ACCENT_CUSTOM,
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let fs = hw.gamezone_state.fan_full_speed;
                let enabled = on_ac || fs;
                if toggle_switch(ui, fs, enabled).clicked() && enabled {
                    actions.push(FanUiAction::SetFullSpeed(!fs));
                }
                ui.add_space(4.0);
                let label = if fs {
                    "Full Speed (100%)"
                } else if !on_ac {
                    "Full Speed (Necesită AC)"
                } else {
                    "Full Speed"
                };
                ui.label(
                    RichText::new(label)
                        .size(12.5)
                        .strong()
                        .color(if fs {
                            ACCENT_PERFORMANCE
                        } else if enabled {
                            TEXT_PRIMARY
                        } else {
                            TEXT_DISABLED
                        }),
                );
                draw_icon(
                    ui,
                    IconKind::Fan,
                    14.0,
                    if fs {
                        ACCENT_PERFORMANCE
                    } else if enabled {
                        ACCENT_QUIET
                    } else {
                        TEXT_DISABLED
                    },
                );
            });
        });
    });

    ui.add_space(10.0);

    // 2. Interactive 10-point draggable curve editor
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Editor Vizual Curbă Ventilatoare (10 Trepte)")
                    .size(13.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !on_ac {
                    status_badge(ui, "Necesită Încărcător (AC)", ACCENT_WARN);
                } else if hw.gamezone_state.power_mode == Some(PowerMode::Custom) {
                    status_badge(ui, "Custom Mode Activ", ACCENT_CUSTOM);
                } else {
                    status_badge(ui, "Comută automat în Custom Mode", ACCENT_WARN);
                }
            });
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(
                "Trage orice punct vertical. Validare automată: curbă monoton crescătoare + protecție termică la 97–100 °C.",
            )
            .size(11.5)
            .color(TEXT_MUTED),
        );
        ui.add_space(10.0);

        draw_draggable_fan_curve(ui, curve, telemetry.latest.cpu_temp_c);

        ui.add_space(10.0);

        // Numeric table readout of all 10 points (Consolas tabular alignment)
        egui::Grid::new("fan_table_grid")
            .striped(true)
            .spacing([14.0, 5.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Treaptă").size(11.5).strong().color(TEXT_MUTED));
                for i in 0..10 {
                    ui.label(
                        RichText::new(format!("#{:<2}", i + 1))
                            .monospace()
                            .size(11.5)
                            .color(TEXT_MUTED),
                    );
                }
                ui.end_row();

                ui.label(RichText::new("CPU (°C)").size(11.5).color(ACCENT_WARN));
                for t in curve.cpu_temps {
                    ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                }
                ui.end_row();

                ui.label(RichText::new("GPU (°C)").size(11.5).color(ACCENT_CUSTOM));
                for t in curve.gpu_temps {
                    ui.label(RichText::new(format!("{t:3}°")).monospace().size(11.5));
                }
                ui.end_row();

                ui.label(
                    RichText::new("Țintă RPM")
                        .size(11.5)
                        .strong()
                        .color(ACCENT_QUIET),
                );
                for rpm in curve.rpm_points {
                    ui.label(
                        RichText::new(format!("{rpm:4}"))
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(TEXT_PRIMARY),
                    );
                }
                ui.end_row();
            });

        ui.add_space(12.0);

        // Action Bar + Presets
        ui.horizontal_wrapped(|ui| {
            if icon_button(
                ui,
                IconKind::Check,
                "Aplică Curba în Custom Mode",
                Some(ACCENT_CUSTOM),
                on_ac,
            )
            .clicked()
            {
                actions.push(FanUiAction::ApplyCurve(curve.clone()));
            }

            if icon_button(ui, IconKind::Reset, "Reset Default BIOS", None, on_ac).clicked() {
                actions.push(FanUiAction::ResetToBiosDefault);
            }

            ui.separator();
            ui.label(RichText::new("Preseturi:").size(12.0).color(TEXT_MUTED));
            for preset in &config.custom_presets {
                if ui.button(&preset.name).clicked() {
                    curve.rpm_points = preset.fan_rpm;
                    curve.sanitize_after_drag(9);
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Salvează curba ca preset:")
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            ui.add(
                egui::TextEdit::singleline(new_preset_name)
                    .hint_text("ex. Gaming Silențios")
                    .desired_width(180.0),
            );
            let can_save = !new_preset_name.trim().is_empty();
            if icon_button(ui, IconKind::Save, "Salvează", None, can_save).clicked() {
                actions.push(FanUiAction::SavePreset {
                    name: new_preset_name.trim().to_string(),
                    rpm: curve.rpm_points,
                });
                new_preset_name.clear();
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if let Err(err) = curve.validate() {
                draw_icon(ui, IconKind::Warning, 14.0, ACCENT_PERFORMANCE);
                ui.label(
                    RichText::new(err.to_string())
                        .size(12.0)
                        .color(ACCENT_PERFORMANCE),
                );
            } else {
                draw_icon(ui, IconKind::Check, 14.0, ACCENT_OK);
                ui.label(
                    RichText::new("Curbă validă și sigură termic.")
                        .size(12.0)
                        .color(ACCENT_OK),
                );
            }
        });
    });
}

fn metric_chip(ui: &mut Ui, label: &str, value: &str, dot_color: Color32) {
    egui::Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(9, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dr, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 3.0, dot_color);
                ui.label(RichText::new(label).size(11.5).color(TEXT_MUTED));
                ui.label(
                    RichText::new(value)
                        .monospace()
                        .size(12.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
            });
        });
}

fn draw_draggable_fan_curve(ui: &mut Ui, curve: &mut FanCurve, live_cpu_temp: u32) {
    let desired = Vec2::new(ui.available_width().max(420.0), 260.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(8), BG_WELL);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let left_pad = 54.0;
    let right_pad = 24.0;
    let top_pad = 24.0;
    let bottom_pad = 30.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + left_pad, rect.top() + top_pad),
        Pos2::new(rect.right() - right_pad, rect.bottom() - bottom_pad),
    );

    let max_rpm = curve.max_rpm.max(5200) as f32;

    // Horizontal grid lines (RPM)
    for step in 0..=5 {
        let frac = step as f32 / 5.0;
        let y = plot.bottom() - frac * plot.height();
        let rpm_val = (frac * max_rpm) as u32;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, Color32::from_rgb(24, 31, 44)),
        );
        painter.text(
            Pos2::new(rect.left() + 8.0, y),
            egui::Align2::LEFT_CENTER,
            format!("{rpm_val:>4}"),
            FontId::monospace(10.5),
            TEXT_MUTED,
        );
    }

    // Compute 10 screen positions
    let mut pts = [Pos2::ZERO; 10];
    for i in 0..10 {
        let fx = i as f32 / 9.0;
        let fy = (curve.rpm_points[i] as f32 / max_rpm).clamp(0.0, 1.0);
        let x = plot.left() + fx * plot.width();
        let y = plot.bottom() - fy * plot.height();
        pts[i] = Pos2::new(x, y);

        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgb(20, 26, 38)),
        );
        painter.text(
            Pos2::new(x, plot.bottom() + 14.0),
            egui::Align2::CENTER_CENTER,
            format!("{}°C", curve.cpu_temps[i]),
            FontId::monospace(10.5),
            TEXT_MUTED,
        );
    }

    // Live CPU temperature vertical indicator
    if live_cpu_temp > 0 {
        let t_min = curve.cpu_temps[0] as f32;
        let t_max = curve.cpu_temps[9].max(curve.cpu_temps[0] + 1) as f32;
        let norm_t = ((live_cpu_temp as f32 - t_min) / (t_max - t_min)).clamp(0.0, 1.0);
        let live_x = plot.left() + norm_t * plot.width();
        painter.line_segment(
            [Pos2::new(live_x, plot.top()), Pos2::new(live_x, plot.bottom())],
            Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(245, 158, 11, 180)),
        );
        let badge_x = live_x.clamp(plot.left() + 36.0, plot.right() - 36.0);
        painter.text(
            Pos2::new(badge_x, plot.top() - 10.0),
            egui::Align2::CENTER_CENTER,
            format!("Live {live_cpu_temp}°C"),
            FontId::monospace(10.5),
            ACCENT_WARN,
        );
    }

    // Shaded area under curve
    let area_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 24);
    for w in pts.windows(2) {
        let quad = vec![
            w[0],
            w[1],
            Pos2::new(w[1].x, plot.bottom()),
            Pos2::new(w[0].x, plot.bottom()),
        ];
        painter.add(egui::Shape::convex_polygon(quad, area_fill, Stroke::NONE));
    }

    // Curve polyline
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(2.0_f32, ACCENT_QUIET)));

    // Handle drag interaction on closest point
    let drag_id = ui.id().with("fan_curve_active_idx");
    let mut active_idx: Option<usize> = ui.data(|d| d.get_temp(drag_id));

    if response.drag_started() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let mut best = None;
            let mut best_dist = 28.0_f32;
            for (i, &p) in pts.iter().enumerate() {
                let d = p.distance(pos);
                if d < best_dist {
                    best_dist = d;
                    best = Some(i);
                }
            }
            active_idx = best;
            ui.data_mut(|d| d.insert_temp(drag_id, active_idx));
        }
    }

    if (response.dragged() || response.clicked()) && active_idx.is_some() {
        if let (Some(idx), Some(pos)) = (active_idx, response.interact_pointer_pos()) {
            let norm_y = ((plot.bottom() - pos.y) / plot.height()).clamp(0.0, 1.0);
            let raw_rpm = (norm_y * max_rpm).round() as u16;
            curve.rpm_points[idx] = raw_rpm;
            curve.sanitize_after_drag(idx);
        }
    }

    if response.drag_stopped() {
        ui.data_mut(|d| d.remove::<Option<usize>>(drag_id));
    }

    // Determine focused point for crosshair & callout
    let hover_pos = response.hover_pos();
    let hovered_idx = hover_pos.and_then(|h| {
        pts.iter()
            .enumerate()
            .filter_map(|(i, &p)| {
                let d = h.distance(p);
                (d < 18.0).then_some((i, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    });
    let focus_idx = active_idx.or(hovered_idx);

    if let Some(idx) = focus_idx {
        let p = pts[idx];
        ui.ctx().set_cursor_icon(if active_idx.is_some() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });

        let guide = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(150, 163, 184, 70));
        painter.line_segment([Pos2::new(p.x, plot.top()), Pos2::new(p.x, plot.bottom())], guide);
        painter.line_segment([Pos2::new(plot.left(), p.y), Pos2::new(plot.right(), p.y)], guide);
    }

    // Draw interactive control points
    for (i, &p) in pts.iter().enumerate() {
        let is_active = active_idx == Some(i);
        let is_hovered = hovered_idx == Some(i);
        let radius = if is_active || is_hovered { 7.0 } else { 5.0 };
        let fill = if is_active {
            ACCENT_CUSTOM
        } else if is_hovered {
            TEXT_PRIMARY
        } else {
            ACCENT_QUIET
        };

        painter.circle_filled(p, radius, fill);
        painter.circle_stroke(p, radius, Stroke::new(1.5_f32, BG_WELL));
    }

    // Floating precision callout for focused point (clamped inside canvas)
    if let Some(idx) = focus_idx {
        let p = pts[idx];
        let text = format!(
            "#{} · {} RPM · CPU {}° / GPU {}°",
            idx + 1,
            curve.rpm_points[idx],
            curve.cpu_temps[idx],
            curve.gpu_temps[idx]
        );
        let galley = painter.layout_no_wrap(text, FontId::monospace(11.0), TEXT_PRIMARY);
        let box_size = galley.size() + Vec2::new(14.0, 8.0);
        let cx = p
            .x
            .clamp(plot.left() + box_size.x * 0.5, plot.right() - box_size.x * 0.5);
        let cy = if p.y - 24.0 - box_size.y * 0.5 > rect.top() + 4.0 {
            p.y - 16.0 - box_size.y * 0.5
        } else {
            p.y + 16.0 + box_size.y * 0.5
        };
        let tip_rect = Rect::from_center_size(Pos2::new(cx, cy), box_size);
        painter.rect_filled(tip_rect, CornerRadius::same(6), BG_CARD);
        painter.rect_stroke(
            tip_rect,
            CornerRadius::same(6),
            Stroke::new(1.0_f32, BORDER_STRONG),
            egui::StrokeKind::Inside,
        );
        painter.galley(tip_rect.min + Vec2::new(7.0, 4.0), galley, TEXT_PRIMARY);
    }
}
