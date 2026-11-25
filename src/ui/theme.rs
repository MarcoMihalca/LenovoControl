use egui::{Color32, CornerRadius, Frame, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2};

use crate::hardware::gamezone::PowerMode;

pub const BG_CANVAS: Color32 = Color32::from_rgb(11, 15, 23);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(15, 20, 31);
pub const BG_CARD: Color32 = Color32::from_rgb(20, 27, 41);
pub const BG_CARD_ALT: Color32 = Color32::from_rgb(26, 35, 52);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(38, 49, 71);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 241, 248);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(142, 156, 179);

pub const ACCENT_QUIET: Color32 = Color32::from_rgb(56, 189, 248);
pub const ACCENT_BALANCED: Color32 = Color32::from_rgb(226, 232, 240);
pub const ACCENT_PERFORMANCE: Color32 = Color32::from_rgb(244, 63, 94);
pub const ACCENT_CUSTOM: Color32 = Color32::from_rgb(168, 85, 247);
pub const ACCENT_OK: Color32 = Color32::from_rgb(34, 197, 94);
pub const ACCENT_WARN: Color32 = Color32::from_rgb(245, 158, 11);

pub fn mode_color(mode: PowerMode) -> Color32 {
    match mode {
        PowerMode::Quiet => ACCENT_QUIET,
        PowerMode::Balanced => ACCENT_BALANCED,
        PowerMode::Performance => ACCENT_PERFORMANCE,
        PowerMode::Custom => ACCENT_CUSTOM,
    }
}

pub fn apply_loq_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_CARD;
    visuals.faint_bg_color = BG_CARD_ALT;
    visuals.extreme_bg_color = Color32::from_rgb(8, 11, 17);
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = BG_CARD_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(35, 48, 72);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_QUIET);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);
    visuals.widgets.active.bg_fill = Color32::from_rgb(44, 60, 88);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 55);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_QUIET);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.slider_width = 220.0;
    ctx.set_style(style);
}

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

pub fn accent_card_frame(accent: Color32, active: bool) -> Frame {
    let stroke = if active {
        Stroke::new(1.8_f32, accent)
    } else {
        Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    let fill = if active {
        Color32::from_rgb(24, 33, 51)
    } else {
        BG_CARD
    };
    Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

pub fn section_title(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.label(
        egui::RichText::new(title)
            .size(18.0)
            .strong()
            .color(TEXT_PRIMARY),
    );
    if !subtitle.is_empty() {
        ui.label(egui::RichText::new(subtitle).size(12.0).color(TEXT_MUTED));
    }
    ui.add_space(6.0);
}

pub fn pill(ui: &mut Ui, text: &str, color: Color32) {
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 30);
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.5).strong().color(color));
        });
}

/// Compact custom-painted sparkline for live telemetry cards.
pub fn sparkline(ui: &mut Ui, values: &[f32], min_v: f32, max_v: f32, color: Color32, height: f32) {
    let desired = Vec2::new(ui.available_width().max(80.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(13, 18, 28));
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, Color32::from_rgb(28, 37, 54)),
        egui::StrokeKind::Inside,
    );

    if values.len() < 2 {
        return;
    }

    let pad = 4.0;
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.top() + pad),
        Pos2::new(rect.right() - pad, rect.bottom() - pad),
    );
    let span = (max_v - min_v).max(1.0);
    let step_x = inner.width() / (values.len() - 1) as f32;

    let mut pts = Vec::with_capacity(values.len());
    for (i, &v) in values.iter().enumerate() {
        let norm = ((v - min_v) / span).clamp(0.0, 1.0);
        let x = inner.left() + i as f32 * step_x;
        let y = inner.bottom() - norm * inner.height();
        pts.push(Pos2::new(x, y));
    }

    // Subtle shaded area under curve
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    for w in pts.windows(2) {
        let quad = vec![
            w[0],
            w[1],
            Pos2::new(w[1].x, inner.bottom()),
            Pos2::new(w[0].x, inner.bottom()),
        ];
        painter.add(egui::Shape::convex_polygon(quad, fill, Stroke::NONE));
    }

    painter.add(egui::Shape::line(pts, Stroke::new(1.8_f32, color)));
}
