//! Visual language: a fine, neutral dark theme (small type, thin borders), one indigo accent,
//! traffic-light status colours.

use crate::core::health::Level;
use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals};

pub const BG: Color32 = Color32::from_rgb(0x0F, 0x10, 0x13);
pub const SIDEBAR: Color32 = Color32::from_rgb(0x13, 0x14, 0x18);
pub const CARD: Color32 = Color32::from_rgb(0x17, 0x19, 0x1E);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x1E, 0x21, 0x28);
pub const BORDER: Color32 = Color32::from_rgb(0x26, 0x29, 0x31);
pub const TEXT: Color32 = Color32::from_rgb(0xE4, 0xE6, 0xEB);
pub const MUTED: Color32 = Color32::from_rgb(0x86, 0x8C, 0x99);
pub const ACCENT: Color32 = Color32::from_rgb(0x7C, 0x8C, 0xFF);
pub const OK: Color32 = Color32::from_rgb(0x3D, 0xD6, 0x8C);
pub const WARN: Color32 = Color32::from_rgb(0xFF, 0xB5, 0x47);
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0x5C, 0x6C);
pub const INFO: Color32 = Color32::from_rgb(0x5A, 0xB0, 0xFF);

pub const RADIUS: u8 = 8;
pub const CARD_PAD: i8 = 14;

pub fn level_color(level: Level) -> Color32 {
    match level {
        Level::Ok => OK,
        Level::Info => INFO,
        Level::Warn => WARN,
        Level::Error => ERROR,
        Level::Pending => MUTED,
    }
}

/// Same hue, low alpha — for pill and banner backgrounds.
pub fn tint(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

pub fn apply(ctx: &egui::Context) {
    // egui keeps one style per theme and follows the OS theme by default; on a light Windows
    // desktop it would switch to its light style, whose black strong text is invisible on the
    // dark panels painted here.
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Heading, FontId::new(17.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(12.5, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    style.spacing.button_padding = egui::vec2(10.0, 4.0);
    style.spacing.interact_size.y = 24.0;
    style.visuals = visuals();
    ctx.set_style(style);
}

fn visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = Color32::from_rgb(0x0B, 0x0E, 0x14);
    v.faint_bg_color = CARD_HOVER;
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = ACCENT;
    v.selection.bg_fill = tint(ACCENT, 90);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.window_corner_radius = CornerRadius::same(RADIUS);
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    let w = &mut v.widgets;
    for (state, fill) in [
        (&mut w.inactive, Color32::from_rgb(0x22, 0x25, 0x2D)),
        (&mut w.hovered, Color32::from_rgb(0x2A, 0x2E, 0x38)),
        (&mut w.active, Color32::from_rgb(0x32, 0x37, 0x44)),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.corner_radius = CornerRadius::same(6);
        state.bg_stroke = Stroke::new(1.0_f32, BORDER);
        state.fg_stroke = Stroke::new(1.0_f32, TEXT);
    }
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    w.noninteractive.corner_radius = CornerRadius::same(6);
    v
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(CARD_PAD))
}
