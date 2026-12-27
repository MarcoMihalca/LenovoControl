use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Frame, Id,
    Margin, Pos2, Rect, Response, RichText, Sense, Stroke, TextStyle, Ui, Vec2,
};

use crate::hardware::gamezone::PowerMode;
use crate::ui::icons::{paint_icon, IconKind};
use crate::ui::motion::{animate_t, ease_out_cubic, lerp_color, DUR_FAST, DUR_METER, DUR_NORMAL};

// Restrained Slate Surface System (DESIGN.md)
pub const BG_CANVAS: Color32 = Color32::from_rgb(12, 15, 20);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(16, 20, 28);
pub const BG_CARD: Color32 = Color32::from_rgb(20, 25, 35);
pub const BG_WELL: Color32 = Color32::from_rgb(14, 18, 25);
pub const BG_HOVER: Color32 = Color32::from_rgb(28, 35, 49);
pub const BG_ACTIVE: Color32 = Color32::from_rgb(35, 44, 61);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(42, 52, 69);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(56, 69, 91);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(237, 242, 247);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(150, 163, 184);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(91, 103, 123);

// Semantic & Hardware Accents (WCAG AA compliant on BG_CARD, badges, and buttons)
pub const ACCENT_QUIET: Color32 = Color32::from_rgb(56, 189, 248);
pub const ACCENT_BALANCED: Color32 = Color32::from_rgb(226, 232, 240);
pub const ACCENT_PERFORMANCE: Color32 = Color32::from_rgb(251, 113, 133);
pub const ACCENT_CUSTOM: Color32 = Color32::from_rgb(192, 132, 252);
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

/// Computes an opaque tinted surface by blending `accent` into `base` by `factor` (`0.0..=1.0`).
/// Prevents sRGB alpha wash-out on near-white accents (like `ACCENT_BALANCED`) over dark slate.
pub fn tint_surface(base: Color32, accent: Color32, factor: f32) -> Color32 {
    let t = factor.clamp(0.0, 1.0);
    let lerp = |a: u8, b: u8| -> u8 { ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8 };
    Color32::from_rgb(
        lerp(base.r(), accent.r()),
        lerp(base.g(), accent.g()),
        lerp(base.b(), accent.b()),
    )
}

/// Dedicated proportional semibold font family backed by Windows `Segoe UI Semibold`.
pub fn font_semibold() -> FontFamily {
    FontFamily::Name(Arc::from("semibold"))
}

/// Dedicated tabular bold monospace font family backed by Windows `Consolas Bold`.
pub fn font_mono_bold() -> FontFamily {
    FontFamily::Name(Arc::from("mono_bold"))
}

/// Crisp semibold proportional text with safe fallback to regular proportional font.
pub fn strong_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(size, font_semibold()))
        .color(color)
}

/// Crisp bold tabular monospace text with safe fallback to regular monospace font.
pub fn mono_strong(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::new(size, font_mono_bold()))
        .color(color)
}

/// Returns the Y origin that places a galley's optical ink center at `target_cy`.
pub fn optical_galley_y(galley: &egui::Galley, target_cy: f32) -> f32 {
    if galley.mesh_bounds.is_finite() && galley.mesh_bounds.height() > 0.0 {
        target_cy - galley.mesh_bounds.center().y
    } else {
        target_cy - galley.size().y * 0.5
    }
}

/// Compact 24x24 close/delete icon button with hover highlight, focus ring, and pointing hand cursor.
pub fn close_icon_button(ui: &mut Ui, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let p = ui.painter();
        if hovered {
            p.rect_filled(rect, CornerRadius::same(4), BG_HOVER);
            p.rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0_f32, BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
        }
        if response.has_focus() {
            p.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(5),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Middle,
            );
        }
        let icon_col = if hovered {
            ACCENT_PERFORMANCE
        } else {
            TEXT_MUTED
        };
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(11.0));
        paint_icon(p, icon_rect, IconKind::Close, icon_col);
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tooltip)
    });
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

const CONFIRM_TAB_ID: &str = "lenovo_confirm_active_tab";
const CONFIRM_GEN_ID: &str = "lenovo_confirm_tab_gen";

fn record_active_page(ui: &Ui, title: &str) {
    let tab_id = Id::new(CONFIRM_TAB_ID);
    let gen_id = Id::new(CONFIRM_GEN_ID);
    let prev: Option<String> = ui.data(|d| d.get_temp(tab_id));
    if prev.as_deref() != Some(title) {
        let next_gen: u64 = ui
            .data(|d| d.get_temp::<u64>(gen_id))
            .unwrap_or(0)
            .wrapping_add(1);
        ui.data_mut(|d| {
            d.insert_temp(tab_id, title.to_owned());
            d.insert_temp(gen_id, next_gen);
        });
    }
}

/// Returns the current navigation tab generation counter (increments whenever the active
/// page header changes) so pending destructive confirmations clear automatically when
/// navigating away, without any silent auto-expiry timer.
pub fn current_confirm_tab_gen(ui: &Ui) -> u64 {
    ui.data(|d| d.get_temp::<u64>(Id::new(CONFIRM_GEN_ID)))
        .unwrap_or(0)
}

/// Reads a tab-scoped pending confirmation payload (`T`) if it was armed on the current tab.
/// Automatically clears stale entries when the user navigates to another tab.
pub fn get_pending_confirm<T: Clone + Send + Sync + 'static>(ui: &Ui, id: Id) -> Option<T> {
    let cur_gen = current_confirm_tab_gen(ui);
    let stored: Option<(u64, T)> = ui.data(|d| d.get_temp(id));
    match stored {
        Some((g, val)) if g == cur_gen => Some(val),
        Some(_) => {
            ui.data_mut(|d| d.remove::<(u64, T)>(id));
            None
        }
        None => None,
    }
}

/// Stores or clears a tab-scoped pending confirmation payload (`T`).
pub fn set_pending_confirm<T: Clone + Send + Sync + 'static>(ui: &Ui, id: Id, val: Option<T>) {
    if let Some(v) = val {
        let cur_gen = current_confirm_tab_gen(ui);
        ui.data_mut(|d| d.insert_temp(id, (cur_gen, v)));
    } else {
        ui.data_mut(|d| d.remove::<(u64, T)>(id));
    }
}

/// Returns `true` and consumes `Escape` when no text input currently holds focus.
pub fn take_escape_cancel(ui: &Ui) -> bool {
    if !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
        });
        true
    } else {
        false
    }
}

pub fn apply_lenovo_theme(ctx: &egui::Context) {
    install_native_windows_fonts(ctx);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_CARD;
    visuals.faint_bg_color = BG_WELL;
    visuals.extreme_bg_color = Color32::from_rgb(9, 12, 17);
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(95),
    };

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = BG_WELL;
    visuals.widgets.inactive.weak_bg_fill = BG_WELL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = BG_ACTIVE;
    visuals.widgets.active.weak_bg_fill = BG_ACTIVE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_QUIET);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.widgets.open.bg_fill = BG_ACTIVE;
    visuals.widgets.open.weak_bg_fill = BG_ACTIVE;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT_QUIET);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = CornerRadius::same(6);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 38);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_QUIET);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    // Fixed, restrained Operate typographic scale (1.15-1.2 ratio)
    style.text_styles = [
        (TextStyle::Heading, FontId::new(19.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(12.5, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(11.5, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.0);
    style.spacing.slider_width = 230.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 6.0,
        handle_min_length: 28.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        ..egui::style::ScrollStyle::solid()
    };
    ctx.set_style(style);
}

/// Loads native Windows 11 fonts (`Segoe UI`, `Segoe UI Semibold`, `Consolas`, `Consolas Bold`)
/// directly from `%WINDIR%\Fonts` for crisp diacritics, true 600/700 weight hierarchy, and
/// tabular numeric stability without bloating the executable.
fn install_native_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fonts_dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"))
        .join("Fonts");

    let mut has_segoe = false;
    if let Ok(bytes) = std::fs::read(fonts_dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
        has_segoe = true;
    }

    let mut has_consolas = false;
    if let Ok(bytes) = std::fs::read(fonts_dir.join("consola.ttf")) {
        fonts
            .font_data
            .insert("consolas".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_owned());
        has_consolas = true;
    }

    let mut semibold_chain = Vec::new();
    if let Ok(bytes) = std::fs::read(fonts_dir.join("seguisb.ttf")) {
        fonts.font_data.insert(
            "segoe_ui_semibold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        semibold_chain.push("segoe_ui_semibold".to_owned());
    }
    if has_segoe {
        semibold_chain.push("segoe_ui".to_owned());
    }
    if let Some(prop_defaults) = fonts.families.get(&FontFamily::Proportional) {
        for name in prop_defaults {
            if !semibold_chain.contains(name) {
                semibold_chain.push(name.clone());
            }
        }
    }
    fonts.families.insert(font_semibold(), semibold_chain);

    let mut mono_bold_chain = Vec::new();
    if let Ok(bytes) = std::fs::read(fonts_dir.join("consolab.ttf")) {
        fonts.font_data.insert(
            "consolas_bold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        mono_bold_chain.push("consolas_bold".to_owned());
    }
    if has_consolas {
        mono_bold_chain.push("consolas".to_owned());
    }
    if let Some(mono_defaults) = fonts.families.get(&FontFamily::Monospace) {
        for name in mono_defaults {
            if !mono_bold_chain.contains(name) {
                mono_bold_chain.push(name.clone());
            }
        }
    }
    fonts.families.insert(font_mono_bold(), mono_bold_chain);

    ctx.set_fonts(fonts);
}

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
}

pub fn well_frame() -> Frame {
    Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(4))
}

pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str) {
    record_active_page(ui, title);
    ui.label(strong_text(title, 19.0, TEXT_PRIMARY));
    if !subtitle.is_empty() {
        ui.add_space(1.0);
        ui.label(RichText::new(subtitle).size(12.0).color(TEXT_MUTED));
    }
    ui.add_space(10.0);
}

/// Shared page header with a right-aligned action slot on the same top row.
pub fn page_header_with_action(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    add_action: impl FnOnce(&mut Ui),
) {
    record_active_page(ui, title);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(strong_text(title, 19.0, TEXT_PRIMARY));
            if !subtitle.is_empty() {
                ui.label(RichText::new(subtitle).size(12.0).color(TEXT_MUTED));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            add_action(ui);
        });
    });
    ui.add_space(10.0);
}

pub fn section_heading(ui: &mut Ui, title: &str) {
    ui.add_space(4.0);
    ui.label(strong_text(title, 13.5, TEXT_PRIMARY));
    ui.add_space(2.0);
}

pub fn status_badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let font = FontId::new(11.0, font_semibold());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let pad_x = 8.0_f32;
    let height = (galley.size().y + 4.0).max(18.0);
    let width = galley.size().x + pad_x * 2.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    if ui.is_rect_visible(rect) {
        let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 24);
        let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 120);
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(10), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        let text_pos = Pos2::new(
            rect.left() + pad_x,
            optical_galley_y(&galley, rect.center().y),
        );
        painter.galley(text_pos, galley, color);
    }
    resp
}

/// Unified Windows-11-style toggle switch (34x18px) for consistent binary controls.
pub fn toggle_switch(ui: &mut Ui, on: bool, enabled: bool) -> Response {
    toggle_switch_labeled(ui, "", on, enabled)
}

/// Unified toggle switch with an explicit accessibility label for screen readers.
pub fn toggle_switch_labeled(ui: &mut Ui, label: &str, on: bool, enabled: bool) -> Response {
    let desired = Vec2::new(34.0, 18.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(desired, sense);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, label)
    });
    let response = if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    };

    if ui.is_rect_visible(rect) {
        paint_toggle_switch(
            ui,
            rect,
            response.id,
            on,
            enabled,
            enabled && response.hovered(),
            response.has_focus(),
        );
    }

    response
}

pub(crate) fn paint_toggle_switch(
    ui: &mut Ui,
    rect: Rect,
    anim_id: Id,
    on: bool,
    enabled: bool,
    hovered: bool,
    focused: bool,
) {
    let how_on = ui.ctx().animate_bool_responsive(anim_id, on);
    let radius = rect.height() * 0.5;
    let bg = if !enabled {
        BG_WELL
    } else if on {
        if hovered {
            Color32::from_rgb(76, 200, 252)
        } else {
            ACCENT_QUIET
        }
    } else if hovered {
        BG_HOVER
    } else {
        BG_WELL
    };
    let border = if !enabled {
        BORDER_SUBTLE
    } else if on {
        bg
    } else if hovered {
        BORDER_STRONG
    } else {
        BORDER_SUBTLE
    };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(radius as u8), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );

    if focused {
        let focus_rect = rect.expand(1.5);
        painter.rect_stroke(
            focus_rect,
            CornerRadius::same((focus_rect.height() * 0.5) as u8),
            Stroke::new(1.5_f32, ACCENT_QUIET),
            egui::StrokeKind::Middle,
        );
    }

    let knob_r = radius - 3.0;
    let min_x = rect.left() + radius;
    let max_x = rect.right() - radius;
    let kx = egui::lerp(min_x..=max_x, how_on);
    let knob_color = if !enabled {
        Color32::from_rgb(108, 120, 140)
    } else if on {
        Color32::from_rgb(10, 14, 20)
    } else {
        TEXT_PRIMARY
    };
    painter.circle_filled(Pos2::new(kx, rect.center().y), knob_r, knob_color);
}

/// Uniform segmented option button intended to sit inside `well_frame()`.
pub fn segmented_button(ui: &mut Ui, label: &str, selected: bool, accent: Color32) -> Response {
    let enabled = ui.is_enabled();
    let sel_id = ui.id().with(("seg_sel_anim", label));
    let sel_t = ease_out_cubic(animate_t(
        ui.ctx(),
        sel_id,
        if selected { 1.0 } else { 0.0 },
        DUR_NORMAL,
    ));
    let target_fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 32);
    let fill = lerp_color(Color32::TRANSPARENT, target_fill, sel_t);
    let border_alpha = (155.0 * sel_t).round() as u8;
    let stroke = if border_alpha > 2 {
        Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), border_alpha),
        )
    } else {
        Stroke::NONE
    };
    let text_color = if !enabled {
        TEXT_DISABLED
    } else {
        lerp_color(TEXT_MUTED, TEXT_PRIMARY, sel_t)
    };

    let resp = ui.add(
        egui::Button::new(RichText::new(label).size(12.0).color(text_color))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(0.0, 26.0)),
    );
    if resp.has_focus() {
        ui.painter().rect_stroke(
            resp.rect.expand(1.5),
            CornerRadius::same(6),
            Stroke::new(1.5_f32, ACCENT_QUIET),
            egui::StrokeKind::Middle,
        );
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, enabled, selected, label)
    });
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Subtle horizontal telemetry bar (5px tall) with framed track and smooth value glide.
pub fn meter_bar(ui: &mut Ui, fraction: f32, color: Color32) {
    let desired = Vec2::new(ui.available_width().max(40.0), 5.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());
    let target = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let anim_frac = animate_t(ui.ctx(), resp.id.with("meter_bar"), target, DUR_METER);
    paint_bar_track_and_fill(ui.painter(), rect, anim_frac, color);
}

/// One telemetry series rendered inside `multi_meter_bar`.
#[derive(Debug, Clone)]
pub struct BarSeries<'a> {
    pub label: &'a str,
    pub fraction: f32,
    pub color: Color32,
    pub value_text: String,
}

/// Renders either 1 full-width telemetry progress bar or 2 equal-width side-by-side bars,
/// each with an optional split micro-label row (muted label left, primary value right)
/// above a 5px framed rounded bar and hover tooltip.
pub fn multi_meter_bar(ui: &mut Ui, bars: &[&BarSeries<'_>], show_labels: bool) {
    match bars {
        [] => {}
        [single] => {
            let width = ui.available_width().max(40.0);
            paint_meter_bar_slot(ui, width, single, show_labels);
        }
        [first, second, ..] => {
            let gap = 10.0_f32;
            let total_w = ui.available_width().max(80.0);
            let half_w = ((total_w - gap) * 0.5).max(32.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.spacing_mut().interact_size.y = 0.0;
                paint_meter_bar_slot(ui, half_w, first, show_labels);
                paint_meter_bar_slot(ui, half_w, second, show_labels);
            });
        }
    }
}

fn paint_meter_bar_slot(ui: &mut Ui, width: f32, bar: &BarSeries<'_>, show_labels: bool) {
    let width = width.max(32.0);
    let bar_h = 5.0_f32;
    let gap_y = 2.0_f32;
    let dot_r = 2.5_f32;
    let font = FontId::new(10.5, FontFamily::Monospace);

    if show_labels {
        let lbl_galley = ui
            .painter()
            .layout_no_wrap(bar.label.to_owned(), font.clone(), TEXT_MUTED);
        let val_galley = ui
            .painter()
            .layout_no_wrap(bar.value_text.clone(), font, TEXT_PRIMARY);

        let row_h = lbl_galley.size().y.max(val_galley.size().y).max(11.0);
        let total_h = row_h + gap_y + bar_h;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());

        if ui.is_rect_visible(rect) {
            let painter = ui.painter_at(rect);
            let row_cy = rect.top() + row_h * 0.5;
            let dot_center = Pos2::new(rect.left() + dot_r + 0.5, row_cy);
            painter.circle_filled(dot_center, dot_r, bar.color);

            let label_x = rect.left() + dot_r * 2.0 + 4.5;
            let label_y = optical_galley_y(&lbl_galley, row_cy);
            let val_x = (rect.right() - val_galley.size().x).max(label_x);
            let val_y = optical_galley_y(&val_galley, row_cy);

            let label_max_x = (val_x - 4.0).max(label_x);
            if label_max_x > label_x + 1.0 {
                let clip = Rect::from_min_max(
                    Pos2::new(label_x, rect.top()),
                    Pos2::new(label_max_x, rect.top() + row_h),
                )
                .intersect(painter.clip_rect());
                painter
                    .with_clip_rect(clip)
                    .galley(Pos2::new(label_x, label_y), lbl_galley, TEXT_MUTED);
            }
            painter.galley(Pos2::new(val_x, val_y), val_galley, TEXT_PRIMARY);

            let bar_rect = Rect::from_min_size(
                Pos2::new(rect.left(), rect.bottom() - bar_h),
                Vec2::new(rect.width(), bar_h),
            );
            let target = if bar.fraction.is_finite() {
                bar.fraction.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let anim_frac = animate_t(
                ui.ctx(),
                resp.id.with(("meter_slot", bar.label)),
                target,
                DUR_METER,
            );
            paint_bar_track_and_fill(&painter, bar_rect, anim_frac, bar.color);
        }

        resp.on_hover_text(format!("{}: {}", bar.label, bar.value_text));
    } else {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, bar_h), Sense::hover());
        if ui.is_rect_visible(rect) {
            let target = if bar.fraction.is_finite() {
                bar.fraction.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let anim_frac = animate_t(
                ui.ctx(),
                resp.id.with(("meter_slot_compact", bar.label)),
                target,
                DUR_METER,
            );
            paint_bar_track_and_fill(ui.painter(), rect, anim_frac, bar.color);
        }
        resp.on_hover_text(format!("{}: {}", bar.label, bar.value_text));
    }
}

fn paint_bar_track_and_fill(painter: &egui::Painter, rect: Rect, fraction: f32, color: Color32) {
    let radius = CornerRadius::same(2);
    painter.rect_filled(rect, radius, BG_WELL);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );
    let clamped = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let fill_w = (rect.width() * clamped).max(0.0);
    if fill_w > 0.5 {
        let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(fill_rect, radius, color);
    }
}

/// One series in a single or dual telemetry sparkline chart.
pub struct SparklineSeries<'a> {
    pub label: &'a str,
    pub values: &'a [f32],
    pub min_v: f32,
    pub max_v: f32,
    pub color: Color32,
    pub current_text: String,
}

/// Renders either 1 or 2 telemetry series on a clean, uniform sparkline canvas with a
/// non-overlapping micro-legend above the chart, subtle 50% horizontal guide, translucent
/// area fills, anti-aliased strokes, and live trailing endpoint dots.
pub fn multi_sparkline(
    ui: &mut Ui,
    series: &[&SparklineSeries<'_>],
    height: f32,
    scale_label: Option<&str>,
    tooltip: Option<&str>,
) {
    if series.is_empty() {
        return;
    }

    // Non-overlapping micro-legend strip above the canvas
    let show_scale = !(ui.available_width() < 295.0 && series.len() > 1);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let mono = FontId::new(10.5, FontFamily::Monospace);
        for (idx, s) in series.iter().enumerate() {
            if idx > 0 {
                ui.add_space(6.0);
            }
            let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
            ui.painter()
                .circle_filled(dot_rect.center(), 3.0, s.color);
            let mut job = LayoutJob::default();
            job.append(
                &format!("{} ", s.label),
                0.0,
                TextFormat {
                    font_id: mono.clone(),
                    color: TEXT_MUTED,
                    ..Default::default()
                },
            );
            job.append(
                &s.current_text,
                0.0,
                TextFormat {
                    font_id: mono.clone(),
                    color: TEXT_PRIMARY,
                    ..Default::default()
                },
            );
            ui.label(job);
        }
        if show_scale {
            if let Some(scale) = scale_label.filter(|s| !s.is_empty()) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(scale)
                            .monospace()
                            .size(10.0)
                            .color(TEXT_MUTED),
                    );
                });
            }
        }
    });

    ui.add_space(2.0);

    let desired = Vec2::new(ui.available_width().max(80.0), height);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::hover());
    if let Some(tip) = tooltip {
        resp.on_hover_text(tip);
    }
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(5), BG_WELL);
    painter.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let pad = 3.0;
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.top() + pad),
        Pos2::new(rect.right() - pad, rect.bottom() - pad),
    );

    let has_drawable_series = series.iter().any(|s| s.values.len() >= 2);
    if !has_drawable_series {
        let galley = painter.layout_no_wrap(
            crate::i18n::tr("Collecting...", "Colectare...").to_owned(),
            FontId::new(10.5, FontFamily::Proportional),
            TEXT_MUTED,
        );
        let pos = Pos2::new(
            inner.center().x - galley.size().x * 0.5,
            optical_galley_y(&galley, inner.center().y),
        );
        painter.galley(pos, galley, TEXT_MUTED);
        return;
    }

    // Subtle 50% horizontal reference guide
    let mid_y = inner.center().y;
    painter.line_segment(
        [Pos2::new(inner.left(), mid_y), Pos2::new(inner.right(), mid_y)],
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(148, 163, 184, 36)),
    );

    // Draw back-to-front so series[0] (primary) sits crisply on top
    for (rev_idx, s) in series.iter().enumerate().rev() {
        if s.values.len() < 2 {
            continue;
        }
        let span = (s.max_v - s.min_v).max(1.0);
        let step_x = inner.width() / (s.values.len() - 1) as f32;
        let mut pts = Vec::with_capacity(s.values.len());
        for (i, &v) in s.values.iter().enumerate() {
            let norm = ((v - s.min_v) / span).clamp(0.0, 1.0);
            let x = inner.left() + i as f32 * step_x;
            let y = inner.bottom() - norm * inner.height();
            pts.push(Pos2::new(x, y));
        }
        let (fill_alpha, stroke_w, dot_r) = if rev_idx == 0 {
            (20u8, 1.6_f32, 2.4_f32)
        } else {
            (14u8, 1.4_f32, 2.1_f32)
        };
        let fill =
            Color32::from_rgba_unmultiplied(s.color.r(), s.color.g(), s.color.b(), fill_alpha);
        for w in pts.windows(2) {
            let quad = vec![
                w[0],
                w[1],
                Pos2::new(w[1].x, inner.bottom()),
                Pos2::new(w[0].x, inner.bottom()),
            ];
            painter.add(egui::Shape::convex_polygon(quad, fill, Stroke::NONE));
        }
        if let Some(&last_pt) = pts.last() {
            painter.add(egui::Shape::line(pts, Stroke::new(stroke_w, s.color)));
            painter.circle_filled(last_pt, dot_r, s.color);
        }
    }
}

/// Crisp button with leading vector icon and optional semantic accent tint.
pub fn icon_button(
    ui: &mut Ui,
    icon: IconKind,
    label: &str,
    accent: Option<Color32>,
    enabled: bool,
) -> Response {
    let text_color = if !enabled {
        TEXT_DISABLED
    } else if let Some(c) = accent {
        c
    } else {
        TEXT_PRIMARY
    };

    let font = FontId::new(12.5, FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_color);

    let icon_sz = 14.0;
    let gap = 7.0;
    let pad_x = 11.0;
    let height = 28.0;
    let width = pad_x * 2.0 + icon_sz + gap + galley.size().x;

    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let response = if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    };

    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let active = enabled && response.is_pointer_button_down_on();
        let hover_t = ease_out_cubic(animate_t(
            ui.ctx(),
            response.id.with("icon_btn_hover"),
            if hovered { 1.0 } else { 0.0 },
            DUR_FAST,
        ));
        let press_t = animate_t(
            ui.ctx(),
            response.id.with("icon_btn_press"),
            if active { 1.0 } else { 0.0 },
            0.07,
        );

        let (fill, border_color) = if !enabled {
            (BG_WELL, BORDER_SUBTLE)
        } else if let Some(c) = accent {
            let alpha = (26.0 + 14.0 * hover_t + 14.0 * press_t).round() as u8;
            let b_alpha = (140.0 + 70.0 * hover_t).round() as u8;
            (
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha),
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), b_alpha),
            )
        } else {
            let base_fill = lerp_color(BG_WELL, BG_HOVER, hover_t);
            let final_fill = lerp_color(base_fill, BG_ACTIVE, press_t);
            let final_border = lerp_color(BORDER_SUBTLE, BORDER_STRONG, hover_t.max(press_t));
            (final_fill, final_border)
        };

        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(6), fill);
        painter.rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.0_f32, border_color),
            egui::StrokeKind::Inside,
        );

        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(1.5),
                CornerRadius::same(7),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Middle,
            );
        }

        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + pad_x + icon_sz * 0.5, rect.center().y),
            Vec2::splat(icon_sz),
        );
        paint_icon(painter, icon_rect, icon, text_color);

        let text_pos = Pos2::new(
            rect.left() + pad_x + icon_sz + gap,
            optical_galley_y(&galley, rect.center().y),
        );
        painter.galley(text_pos, galley, text_color);
    }

    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label)
    });
    response
}

/// Compact inline switch item with vector icon, title, optional subtext, and toggle pill.
/// Clicking anywhere on the row toggles it and returns `true`.
pub fn labeled_toggle(
    ui: &mut Ui,
    icon: IconKind,
    label: &str,
    sublabel: Option<&str>,
    on: bool,
    enabled: bool,
) -> bool {
    let resp = labeled_toggle_response(ui, icon, label, sublabel, on, enabled);
    enabled && resp.clicked()
}

/// Same visual switch card as [`labeled_toggle`], returning the `Response` so callers can attach
/// hover tooltips and `.on_disabled_hover_text(...)` explanations.
pub fn labeled_toggle_response(
    ui: &mut Ui,
    icon: IconKind,
    label: &str,
    sublabel: Option<&str>,
    on: bool,
    enabled: bool,
) -> Response {
    let row_id = ui.id().with(("labeled_toggle", label));
    let was_hovered = enabled && ui.data(|d| d.get_temp::<bool>(row_id).unwrap_or(false));

    let frame = Frame::new()
        .fill(if was_hovered { BG_HOVER } else { BG_WELL })
        .stroke(Stroke::new(
            1.0_f32,
            if was_hovered {
                BORDER_STRONG
            } else {
                BORDER_SUBTLE
            },
        ))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(10, 7));

    let frame_resp = frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            let icon_color = if !enabled {
                TEXT_DISABLED
            } else if on {
                ACCENT_QUIET
            } else {
                TEXT_MUTED
            };
            let (irec, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            paint_icon(ui.painter(), irec, icon, icon_color);
            ui.add_space(2.0);
            let text_w = (ui.available_width() - 44.0).max(80.0);
            ui.allocate_ui_with_layout(
                Vec2::new(text_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(text_w);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(label)
                                .size(12.5)
                                .color(if enabled { TEXT_PRIMARY } else { TEXT_DISABLED }),
                        )
                        .wrap()
                        .selectable(false),
                    );
                    if let Some(sub) = sublabel {
                        // Keep explanatory disabled sublabels ("Requires AC" / "Unavailable")
                        // in TEXT_MUTED so they remain comfortably readable (>= 4.5:1).
                        ui.add(
                            egui::Label::new(
                                RichText::new(sub).size(10.5).color(TEXT_MUTED),
                            )
                            .wrap()
                            .selectable(false),
                        );
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (sw_rect, sw_resp) =
                    ui.allocate_exact_size(Vec2::new(34.0, 18.0), Sense::hover());
                if ui.is_rect_visible(sw_rect) {
                    paint_toggle_switch(ui, sw_rect, sw_resp.id, on, enabled, was_hovered, false);
                }
            });
        });
    });

    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let row_resp = ui.interact(frame_resp.response.rect, row_id, sense);
    row_resp.widget_info(|| {
        let a11y_label = match sublabel {
            Some(sub) if !sub.is_empty() => format!("{label}. {sub}"),
            _ => label.to_owned(),
        };
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, a11y_label)
    });
    let row_resp = if enabled {
        row_resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        row_resp
    };

    let now_hovered = enabled && row_resp.hovered();
    ui.data_mut(|d| d.insert_temp(row_id, now_hovered));

    if row_resp.has_focus() {
        ui.painter().rect_stroke(
            frame_resp.response.rect.expand(1.5),
            CornerRadius::same(8),
            Stroke::new(1.5_f32, ACCENT_QUIET),
            egui::StrokeKind::Middle,
        );
    }

    row_resp
}

/// Shared full-width toggle row with title, subtitle, and right-aligned animated switch (single
/// keyboard focus stop). Used across `Automation` and `Settings`.
pub fn setting_toggle_row(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    value: bool,
    enabled: bool,
    disabled_tip: Option<&str>,
) -> bool {
    let right_w = 40.0_f32;
    let label_w = (ui.available_width() - right_w - 16.0).max(160.0);
    let title_col = if enabled { TEXT_PRIMARY } else { TEXT_DISABLED };
    let sub_col = TEXT_MUTED;
    let row_resp = ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(label_w, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(label_w);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new(title).size(12.5).color(title_col));
                ui.label(RichText::new(subtitle).size(11.0).color(sub_col));
            },
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(34.0, 18.0), Sense::hover());
            if ui.is_rect_visible(rect) {
                paint_toggle_switch(
                    ui,
                    rect,
                    ui.id().with(("setting_pill_anim", title)),
                    value,
                    enabled,
                    false,
                    false,
                );
            }
        });
    });
    let interact = ui.interact(
        row_resp.response.rect,
        ui.id().with(("setting_row", title)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    interact.widget_info(|| {
        let a11y_label = if subtitle.is_empty() {
            title.to_owned()
        } else {
            format!("{title}. {subtitle}")
        };
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, value, a11y_label)
    });
    if enabled {
        if interact.has_focus() {
            ui.painter().rect_stroke(
                row_resp.response.rect.expand(2.0),
                CornerRadius::same(6),
                Stroke::new(1.5_f32, ACCENT_QUIET),
                egui::StrokeKind::Outside,
            );
        }
        if interact.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        interact.clicked()
    } else {
        if let Some(tip) = disabled_tip {
            interact.on_hover_text(tip);
        }
        false
    }
}
