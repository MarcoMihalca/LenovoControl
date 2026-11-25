use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::config::AppConfig;
use crate::hardware::fan::FanCurve;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::ui::theme::{
    card_frame, pill, section_title, ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET,
    ACCENT_WARN, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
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
    section_title(
        ui,
        "Control Ventilatoare & Curbe Custom",
        "Trage cu mouse-ul cele 10 puncte de turație (0–5200 RPM) și aplică în Custom Mode",
    );

    let on_ac = if telemetry.history.is_empty() {
        hw.on_ac
    } else {
        telemetry.latest.battery.on_ac
    };

    // Top live telemetry & Full Speed bar
    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            pill(
                ui,
                &format!("Fan 1: {} RPM", telemetry.latest.fan1_rpm),
                ACCENT_QUIET,
            );
            pill(
                ui,
                &format!("Fan 2: {} RPM", telemetry.latest.fan2_rpm),
                ACCENT_QUIET,
            );
            pill(
                ui,
                &format!("CPU: {} °C", telemetry.latest.cpu_temp_c),
                ACCENT_WARN,
            );
            pill(
                ui,
                &format!("GPU: {} °C", telemetry.latest.gpu_temp_c),
                ACCENT_CUSTOM,
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let fs = hw.gamezone_state.fan_full_speed;
                let label = if fs {
                    "🌀 Full Speed ACTIV (Oprește)"
                } else if !on_ac {
                    "🌀 Full Speed (Necesită AC)"
                } else {
                    "🌀 Activează Full Speed (100%)"
                };
                let btn = egui::Button::new(RichText::new(label).strong()).fill(if fs {
                    Color32::from_rgba_unmultiplied(244, 63, 94, 70)
                } else {
                    Color32::from_rgb(26, 35, 52)
                });
                if ui.add_enabled(on_ac || fs, btn).clicked() {
                    actions.push(FanUiAction::SetFullSpeed(!fs));
                }
            });
        });
    });

    ui.add_space(10.0);

    // Interactive 10-point draggable curve editor
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Editor Vizual Curbă Ventilatoare (10 Trepte)").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !on_ac {
                    pill(ui, "Necesită Încărcător (AC)", ACCENT_WARN);
                } else if hw.gamezone_state.power_mode == Some(PowerMode::Custom) {
                    pill(ui, "Custom Mode Activ", ACCENT_CUSTOM);
                } else {
                    pill(
                        ui,
                        "Aplicarea va comuta automat în Custom Mode",
                        ACCENT_WARN,
                    );
                }
            });
        });
        ui.label(
            RichText::new(
                "Trage orice punct sus/jos. Validare automată: curbă crescătoare + protecție termică la 97–100°C.",
            )
            .size(11.5)
            .color(TEXT_MUTED),
        );
        ui.add_space(8.0);

        draw_draggable_fan_curve(ui, curve, telemetry.latest.cpu_temp_c);

        ui.add_space(8.0);

        // Numeric table readout of all 10 points
        egui::Grid::new("fan_table_grid")
            .striped(true)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Treaptă").strong().size(11.5));
                for i in 0..10 {
                    ui.label(RichText::new(format!("#{}", i + 1)).size(11.0).color(TEXT_MUTED));
                }
                ui.end_row();

                ui.label(RichText::new("CPU (°C)").size(11.5).color(ACCENT_WARN));
                for t in curve.cpu_temps {
                    ui.label(RichText::new(format!("{t}°")).size(11.5));
                }
                ui.end_row();

                ui.label(RichText::new("GPU (°C)").size(11.5).color(ACCENT_CUSTOM));
                for t in curve.gpu_temps {
                    ui.label(RichText::new(format!("{t}°")).size(11.5));
                }
                ui.end_row();

                ui.label(RichText::new("Țintă RPM").strong().size(11.5).color(ACCENT_QUIET));
                for rpm in curve.rpm_points {
                    ui.label(RichText::new(format!("{rpm}")).strong().size(11.5));
                }
                ui.end_row();
            });

        ui.add_space(10.0);

        // Action Buttons + Presets
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    on_ac,
                    egui::Button::new(RichText::new("✔ Aplică Curba în Custom Mode").strong())
                        .fill(Color32::from_rgba_unmultiplied(168, 85, 247, 70)),
                )
                .clicked()
            {
                actions.push(FanUiAction::ApplyCurve(curve.clone()));
            }

            if ui.add_enabled(on_ac, egui::Button::new("↺ Reset la Default BIOS")).clicked() {
                actions.push(FanUiAction::ResetToBiosDefault);
            }

            ui.separator();
            ui.label(RichText::new("Preseturi:").color(TEXT_MUTED));
            for preset in &config.custom_presets {
                if ui.button(&preset.name).clicked() {
                    curve.rpm_points = preset.fan_rpm;
                    curve.sanitize_after_drag(9);
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Salvează curba ca preset:").size(12.0).color(TEXT_MUTED));
            ui.add(
                egui::TextEdit::singleline(new_preset_name)
                    .hint_text("ex. Gaming Silențios")
                    .desired_width(170.0),
            );
            if ui
                .add_enabled(!new_preset_name.trim().is_empty(), egui::Button::new("💾 Salvează"))
                .clicked()
            {
                actions.push(FanUiAction::SavePreset {
                    name: new_preset_name.trim().to_string(),
                    rpm: curve.rpm_points,
                });
                new_preset_name.clear();
            }
        });

        if let Err(err) = curve.validate() {
            ui.add_space(4.0);
            ui.label(RichText::new(format!("⚠ {err}")).color(ACCENT_PERFORMANCE));
        } else {
            ui.add_space(4.0);
            ui.label(
                RichText::new("✔ Curbă validă și sigură termic.")
                    .size(11.5)
                    .color(ACCENT_OK),
            );
        }
    });
}

fn draw_draggable_fan_curve(ui: &mut Ui, curve: &mut FanCurve, live_cpu_temp: u32) {
    let desired = Vec2::new(ui.available_width().max(420.0), 250.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_rgb(12, 17, 26));
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let left_pad = 54.0;
    let right_pad = 22.0;
    let top_pad = 18.0;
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
            Stroke::new(1.0_f32, Color32::from_rgb(27, 36, 52)),
        );
        painter.text(
            Pos2::new(rect.left() + 8.0, y),
            egui::Align2::LEFT_CENTER,
            format!("{rpm_val}"),
            egui::FontId::proportional(10.5),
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

        // Vertical grid & temp label
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgb(23, 30, 44)),
        );
        painter.text(
            Pos2::new(x, plot.bottom() + 14.0),
            egui::Align2::CENTER_CENTER,
            format!("{}°C", curve.cpu_temps[i]),
            egui::FontId::proportional(10.5),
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
            Stroke::new(1.5_f32, ACCENT_WARN),
        );
        painter.text(
            Pos2::new(live_x, plot.top() - 8.0),
            egui::Align2::CENTER_CENTER,
            format!("Live {live_cpu_temp}°C"),
            egui::FontId::proportional(10.5),
            ACCENT_WARN,
        );
    }

    // Shaded area under curve
    let area_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 32);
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
    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(2.4_f32, ACCENT_QUIET)));

    // Handle drag interaction on closest point
    let drag_id = ui.id().with("fan_curve_active_idx");
    let mut active_idx: Option<usize> = ui.data(|d| d.get_temp(drag_id));

    if response.drag_started() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let mut best = None;
            let mut best_dist = 28.0f32;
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

    // Draw interactive control points
    let hover_pos = response.hover_pos();
    for (i, &p) in pts.iter().enumerate() {
        let is_active = active_idx == Some(i);
        let is_hovered = hover_pos.map(|h| h.distance(p) < 14.0).unwrap_or(false);
        let radius = if is_active || is_hovered { 7.5 } else { 5.5 };
        let fill = if is_active {
            ACCENT_CUSTOM
        } else if is_hovered {
            TEXT_PRIMARY
        } else {
            ACCENT_QUIET
        };

        painter.circle_filled(p, radius, fill);
        painter.circle_stroke(p, radius, Stroke::new(1.5_f32, Color32::from_rgb(11, 15, 23)));

        if is_active || is_hovered {
            painter.text(
                Pos2::new(p.x, p.y - 14.0),
                egui::Align2::CENTER_BOTTOM,
                format!("{} RPM", curve.rpm_points[i]),
                egui::FontId::proportional(11.0),
                TEXT_PRIMARY,
            );
        }
    }
}
