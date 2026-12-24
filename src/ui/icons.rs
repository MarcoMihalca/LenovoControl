use std::f32::consts::{PI, TAU};

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, Ui, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Dashboard,
    Fan,
    Sliders,
    Hardware,
    Automation,
    Power,
    Battery,
    Bolt,
    Monitor,
    Keyboard,
    Lock,
    Refresh,
    MinimizeTray,
    Check,
    Warning,
    Copy,
    Reset,
    Save,
    Moon,
    Memory,
    Disk,
    Info,
    Snowflake,
    Grip,
    Close,
    ChevronLeft,
    ChevronRight,
    Settings,
    Download,
    Upload,
}

/// Allocates a crisp square icon slot and paints a uniform 1.5px vector icon.
pub fn draw_icon(ui: &mut Ui, kind: IconKind, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    paint_icon(ui.painter(), rect, kind, color);
}

pub fn paint_icon(painter: &egui::Painter, rect: Rect, kind: IconKind, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    let stroke = Stroke::new(1.5_f32, color);

    match kind {
        IconKind::Dashboard => {
            let gap = r * 0.18;
            let boxes = [
                Rect::from_min_max(
                    Pos2::new(c.x - r, c.y - r),
                    Pos2::new(c.x - gap * 0.5, c.y - gap * 0.5),
                ),
                Rect::from_min_max(
                    Pos2::new(c.x + gap * 0.5, c.y - r),
                    Pos2::new(c.x + r, c.y - gap * 0.5),
                ),
                Rect::from_min_max(
                    Pos2::new(c.x - r, c.y + gap * 0.5),
                    Pos2::new(c.x - gap * 0.5, c.y + r),
                ),
                Rect::from_min_max(
                    Pos2::new(c.x + gap * 0.5, c.y + gap * 0.5),
                    Pos2::new(c.x + r, c.y + r),
                ),
            ];
            for b in boxes {
                painter.rect_stroke(b, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            }
        }

        IconKind::Fan => {
            painter.circle_stroke(c, r, stroke);
            painter.circle_filled(c, r * 0.22, color);
            for k in 0..3 {
                let a = (k as f32) * (TAU / 3.0) - 0.5;
                let a2 = a + 0.55;
                let p1 = Pos2::new(c.x + a.cos() * r * 0.25, c.y + a.sin() * r * 0.25);
                let p2 = Pos2::new(c.x + a.cos() * r * 0.78, c.y + a.sin() * r * 0.78);
                let p3 = Pos2::new(c.x + a2.cos() * r * 0.65, c.y + a2.sin() * r * 0.65);
                painter.line_segment([p1, p2], stroke);
                painter.line_segment([p2, p3], stroke);
            }
        }

        IconKind::Sliders => {
            let ys = [c.y - r * 0.62, c.y, c.y + r * 0.62];
            let knobs = [c.x - r * 0.25, c.x + r * 0.3, c.x - r * 0.05];
            for (y, kx) in ys.into_iter().zip(knobs) {
                painter.line_segment([Pos2::new(c.x - r, y), Pos2::new(c.x + r, y)], stroke);
                painter.circle_filled(Pos2::new(kx, y), r * 0.22, color);
            }
        }

        IconKind::Hardware => {
            let chip = Rect::from_center_size(c, Vec2::splat(r * 1.25));
            painter.rect_stroke(chip, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            let inner = Rect::from_center_size(c, Vec2::splat(r * 0.5));
            painter.rect_filled(inner, CornerRadius::same(1), color);
            for offset in [-r * 0.3, r * 0.3] {
                painter.line_segment(
                    [Pos2::new(c.x + offset, chip.top()), Pos2::new(c.x + offset, c.y - r)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(c.x + offset, chip.bottom()), Pos2::new(c.x + offset, c.y + r)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(chip.left(), c.y + offset), Pos2::new(c.x - r, c.y + offset)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(chip.right(), c.y + offset), Pos2::new(c.x + r, c.y + offset)],
                    stroke,
                );
            }
        }

        IconKind::Automation => {
            painter.circle_stroke(c, r * 0.42, stroke);
            for k in 0..6 {
                let a = (k as f32) * (TAU / 6.0);
                let p1 = Pos2::new(c.x + a.cos() * r * 0.55, c.y + a.sin() * r * 0.55);
                let p2 = Pos2::new(c.x + a.cos() * r * 0.95, c.y + a.sin() * r * 0.95);
                painter.line_segment([p1, p2], stroke);
            }
        }

        IconKind::Power => {
            // Open circle arc + vertical bar
            let segs = 16;
            let start = -std::f32::consts::FRAC_PI_2 + 0.55;
            let end = start + TAU - 1.1;
            let mut pts = Vec::with_capacity(segs + 1);
            for i in 0..=segs {
                let t = i as f32 / segs as f32;
                let a = start + t * (end - start);
                pts.push(Pos2::new(c.x + a.cos() * r * 0.85, c.y + a.sin() * r * 0.85));
            }
            painter.add(egui::Shape::line(pts, stroke));
            painter.line_segment(
                [Pos2::new(c.x, c.y - r), Pos2::new(c.x, c.y - r * 0.05)],
                stroke,
            );
        }

        IconKind::Battery => {
            let body = Rect::from_min_max(
                Pos2::new(c.x - r, c.y - r * 0.55),
                Pos2::new(c.x + r * 0.78, c.y + r * 0.55),
            );
            painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            let tip = Rect::from_min_max(
                Pos2::new(c.x + r * 0.82, c.y - r * 0.24),
                Pos2::new(c.x + r, c.y + r * 0.24),
            );
            painter.rect_filled(tip, CornerRadius::same(1), color);
            let inset = r * 0.28;
            let fill = Rect::from_min_max(
                Pos2::new(body.left() + inset, body.top() + inset),
                Pos2::new(
                    (body.left() + body.width() * 0.65).max(body.left() + inset + 1.0),
                    body.bottom() - inset,
                ),
            );
            painter.rect_filled(fill, CornerRadius::same(1), color);
        }

        IconKind::Bolt => {
            let pts = vec![
                Pos2::new(c.x + r * 0.15, c.y - r),
                Pos2::new(c.x - r * 0.55, c.y + r * 0.08),
                Pos2::new(c.x + r * 0.05, c.y + r * 0.08),
                Pos2::new(c.x - r * 0.18, c.y + r),
                Pos2::new(c.x + r * 0.55, c.y - r * 0.08),
                Pos2::new(c.x - r * 0.05, c.y - r * 0.08),
            ];
            painter.add(egui::Shape::closed_line(pts, stroke));
        }

        IconKind::Monitor => {
            let screen = Rect::from_min_max(
                Pos2::new(c.x - r, c.y - r * 0.75),
                Pos2::new(c.x + r, c.y + r * 0.45),
            );
            painter.rect_stroke(screen, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [Pos2::new(c.x, c.y + r * 0.45), Pos2::new(c.x, c.y + r * 0.85)],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.45, c.y + r * 0.85),
                    Pos2::new(c.x + r * 0.45, c.y + r * 0.85),
                ],
                stroke,
            );
        }

        IconKind::Keyboard => {
            let body = Rect::from_min_max(
                Pos2::new(c.x - r, c.y - r * 0.58),
                Pos2::new(c.x + r, c.y + r * 0.58),
            );
            painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            for gx in [-0.55, -0.18, 0.18, 0.55] {
                painter.circle_filled(Pos2::new(c.x + r * gx, c.y - r * 0.15), 1.1, color);
            }
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.45, c.y + r * 0.22),
                    Pos2::new(c.x + r * 0.45, c.y + r * 0.22),
                ],
                stroke,
            );
        }

        IconKind::Lock => {
            let body = Rect::from_min_max(
                Pos2::new(c.x - r * 0.7, c.y - r * 0.1),
                Pos2::new(c.x + r * 0.7, c.y + r * 0.85),
            );
            painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            let arch_r = r * 0.4;
            let arch_cy = c.y - r * 0.45;
            let segs = 10;
            let mut shackle = Vec::with_capacity(segs + 3);
            shackle.push(Pos2::new(c.x - arch_r, body.top()));
            for i in 0..=segs {
                let t = i as f32 / segs as f32;
                let a = PI + t * PI;
                shackle.push(Pos2::new(c.x + a.cos() * arch_r, arch_cy + a.sin() * arch_r));
            }
            shackle.push(Pos2::new(c.x + arch_r, body.top()));
            painter.add(egui::Shape::line(shackle, stroke));
        }

        IconKind::Refresh => {
            let segs = 14;
            let start = -0.3_f32;
            let end = start + TAU * 0.78;
            let mut pts = Vec::with_capacity(segs + 1);
            for i in 0..=segs {
                let t = i as f32 / segs as f32;
                let a = start + t * (end - start);
                pts.push(Pos2::new(c.x + a.cos() * r * 0.82, c.y + a.sin() * r * 0.82));
            }
            painter.add(egui::Shape::line(pts, stroke));
            let tip = Pos2::new(c.x + start.cos() * r * 0.82, c.y + start.sin() * r * 0.82);
            painter.line_segment([tip, Pos2::new(tip.x - r * 0.42, tip.y - r * 0.12)], stroke);
            painter.line_segment([tip, Pos2::new(tip.x + r * 0.08, tip.y - r * 0.42)], stroke);
        }

        IconKind::MinimizeTray => {
            painter.line_segment(
                [Pos2::new(c.x, c.y - r * 0.75), Pos2::new(c.x, c.y + r * 0.35)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.42, c.y - r * 0.05), Pos2::new(c.x, c.y + r * 0.38)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + r * 0.42, c.y - r * 0.05), Pos2::new(c.x, c.y + r * 0.38)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x - r * 0.8, c.y + r * 0.78), Pos2::new(c.x + r * 0.8, c.y + r * 0.78)],
                stroke,
            );
        }

        IconKind::Check => {
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.05),
                    Pos2::new(c.x - r * 0.18, c.y + r * 0.62),
                    Pos2::new(c.x + r * 0.8, c.y - r * 0.55),
                ],
                stroke,
            ));
        }

        IconKind::Warning => {
            let tri = vec![
                Pos2::new(c.x, c.y - r * 0.88),
                Pos2::new(c.x + r * 0.9, c.y + r * 0.78),
                Pos2::new(c.x - r * 0.9, c.y + r * 0.78),
            ];
            painter.add(egui::Shape::closed_line(tri, stroke));
            painter.line_segment(
                [Pos2::new(c.x, c.y - r * 0.25), Pos2::new(c.x, c.y + r * 0.28)],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + r * 0.52), 1.1, color);
        }

        IconKind::Copy => {
            let front = Rect::from_min_max(
                Pos2::new(c.x - r * 0.35, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.85, c.y + r * 0.85),
            );
            painter.rect_stroke(front, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            let back = vec![
                Pos2::new(c.x - r * 0.35, c.y + r * 0.35),
                Pos2::new(c.x - r * 0.85, c.y + r * 0.35),
                Pos2::new(c.x - r * 0.85, c.y - r * 0.85),
                Pos2::new(c.x + r * 0.35, c.y - r * 0.85),
                Pos2::new(c.x + r * 0.35, c.y - r * 0.35),
            ];
            painter.add(egui::Shape::line(back, stroke));
        }

        IconKind::Reset => {
            let segs = 14;
            let start = -2.6_f32;
            let end = 1.6_f32;
            let mut pts = Vec::with_capacity(segs + 1);
            for i in 0..=segs {
                let t = i as f32 / segs as f32;
                let a = start + t * (end - start);
                pts.push(Pos2::new(c.x + a.cos() * r * 0.8, c.y + a.sin() * r * 0.8));
            }
            painter.add(egui::Shape::line(pts, stroke));
            let tip = Pos2::new(c.x + start.cos() * r * 0.8, c.y + start.sin() * r * 0.8);
            painter.line_segment([tip, Pos2::new(tip.x + r * 0.45, tip.y - r * 0.05)], stroke);
            painter.line_segment([tip, Pos2::new(tip.x + r * 0.05, tip.y + r * 0.45)], stroke);
        }

        IconKind::Save => {
            let body = Rect::from_center_size(c, Vec2::splat(r * 1.65));
            painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            let top_slot = Rect::from_min_max(
                Pos2::new(body.left() + r * 0.35, body.top()),
                Pos2::new(body.right() - r * 0.35, body.top() + r * 0.55),
            );
            painter.rect_stroke(top_slot, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
            let bot_slot = Rect::from_min_max(
                Pos2::new(body.left() + r * 0.3, body.bottom() - r * 0.55),
                Pos2::new(body.right() - r * 0.3, body.bottom()),
            );
            painter.rect_stroke(bot_slot, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
        }

        IconKind::Moon => {
            let outer_r = r * 0.85;
            let outer_segs = 14;
            let inner_segs = 10;
            let start = -1.1_f32;
            let end = 2.6_f32;
            let p_start = Pos2::new(c.x + start.cos() * outer_r, c.y + start.sin() * outer_r);
            let p_end = Pos2::new(c.x + end.cos() * outer_r, c.y + end.sin() * outer_r);
            let mid_a = (start + end) * 0.5;
            let c_in = Pos2::new(
                c.x - mid_a.cos() * outer_r * 0.50,
                c.y - mid_a.sin() * outer_r * 0.50,
            );
            let r_in = (p_start - c_in).length();
            let a_end = (p_end.y - c_in.y).atan2(p_end.x - c_in.x);
            let a_start = (p_start.y - c_in.y).atan2(p_start.x - c_in.x);

            let mut pts = Vec::with_capacity(outer_segs + inner_segs + 1);
            for i in 0..=outer_segs {
                let t = i as f32 / outer_segs as f32;
                let a = start + t * (end - start);
                pts.push(Pos2::new(c.x + a.cos() * outer_r, c.y + a.sin() * outer_r));
            }
            for j in 1..inner_segs {
                let t = j as f32 / inner_segs as f32;
                let a = a_end + t * (a_start - a_end);
                pts.push(Pos2::new(c_in.x + a.cos() * r_in, c_in.y + a.sin() * r_in));
            }
            painter.add(egui::Shape::closed_line(pts, stroke));
        }

        IconKind::Memory => {
            let stick = Rect::from_min_max(
                Pos2::new(c.x - r, c.y - r * 0.48),
                Pos2::new(c.x + r, c.y + r * 0.42),
            );
            painter.rect_stroke(stick, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            for ox in [-0.48, 0.0, 0.48] {
                let chip = Rect::from_center_size(
                    Pos2::new(c.x + r * ox, c.y - r * 0.03),
                    Vec2::new(r * 0.28, r * 0.4),
                );
                painter.rect_filled(chip, CornerRadius::same(1), color);
                painter.line_segment(
                    [
                        Pos2::new(c.x + r * ox, stick.bottom()),
                        Pos2::new(c.x + r * ox, c.y + r * 0.82),
                    ],
                    stroke,
                );
            }
        }

        IconKind::Disk => {
            let body = Rect::from_min_max(
                Pos2::new(c.x - r * 0.88, c.y - r * 0.78),
                Pos2::new(c.x + r * 0.88, c.y + r * 0.78),
            );
            painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(body.left(), c.y + r * 0.25),
                    Pos2::new(body.right(), c.y + r * 0.25),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x + r * 0.45, c.y + r * 0.52), 1.3, color);
        }

        IconKind::Info => {
            painter.circle_stroke(c, r * 0.88, stroke);
            painter.circle_filled(Pos2::new(c.x, c.y - r * 0.36), 1.2, color);
            painter.line_segment(
                [Pos2::new(c.x, c.y - r * 0.05), Pos2::new(c.x, c.y + r * 0.48)],
                stroke,
            );
        }

        IconKind::Snowflake => {
            for k in 0..3 {
                let a = (k as f32) * (TAU / 6.0);
                let dx = a.cos() * r * 0.92;
                let dy = a.sin() * r * 0.92;
                painter.line_segment(
                    [Pos2::new(c.x - dx, c.y - dy), Pos2::new(c.x + dx, c.y + dy)],
                    stroke,
                );
            }
            painter.circle_filled(c, r * 0.2, color);
        }

        IconKind::Grip => {
            let dot_r = (r * 0.19).clamp(1.0, 1.5);
            for gx in [-0.36_f32, 0.36_f32] {
                for gy in [-0.65_f32, 0.0_f32, 0.65_f32] {
                    painter.circle_filled(Pos2::new(c.x + r * gx, c.y + r * gy), dot_r, color);
                }
            }
        }

        IconKind::Close => {
            let d = r * 0.72;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                stroke,
            );
        }

        IconKind::ChevronLeft => {
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x + r * 0.28, c.y - r * 0.68),
                    Pos2::new(c.x - r * 0.38, c.y),
                    Pos2::new(c.x + r * 0.28, c.y + r * 0.68),
                ],
                stroke,
            ));
        }

        IconKind::ChevronRight => {
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.28, c.y - r * 0.68),
                    Pos2::new(c.x + r * 0.38, c.y),
                    Pos2::new(c.x - r * 0.28, c.y + r * 0.68),
                ],
                stroke,
            ));
        }

        IconKind::Settings => {
            painter.circle_stroke(c, r * 0.36, stroke);
            painter.circle_stroke(c, r * 0.72, stroke);
            for k in 0..8 {
                let a = (k as f32) * (TAU / 8.0);
                let p1 = Pos2::new(c.x + a.cos() * r * 0.72, c.y + a.sin() * r * 0.72);
                let p2 = Pos2::new(c.x + a.cos() * r * 0.98, c.y + a.sin() * r * 0.98);
                painter.line_segment([p1, p2], stroke);
            }
        }

        IconKind::Download => {
            painter.line_segment(
                [Pos2::new(c.x, c.y - r * 0.85), Pos2::new(c.x, c.y + r * 0.35)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.48, c.y - r * 0.08),
                    Pos2::new(c.x, c.y + r * 0.42),
                    Pos2::new(c.x + r * 0.48, c.y - r * 0.08),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.82, c.y + r * 0.45),
                    Pos2::new(c.x - r * 0.82, c.y + r * 0.82),
                    Pos2::new(c.x + r * 0.82, c.y + r * 0.82),
                    Pos2::new(c.x + r * 0.82, c.y + r * 0.45),
                ],
                stroke,
            ));
        }

        IconKind::Upload => {
            painter.line_segment(
                [Pos2::new(c.x, c.y + r * 0.42), Pos2::new(c.x, c.y - r * 0.78)],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.48, c.y - r * 0.32),
                    Pos2::new(c.x, c.y - r * 0.82),
                    Pos2::new(c.x + r * 0.48, c.y - r * 0.32),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.82, c.y + r * 0.45),
                    Pos2::new(c.x - r * 0.82, c.y + r * 0.82),
                    Pos2::new(c.x + r * 0.82, c.y + r * 0.82),
                    Pos2::new(c.x + r * 0.82, c.y + r * 0.45),
                ],
                stroke,
            ));
        }
    }
}
