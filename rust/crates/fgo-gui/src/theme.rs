//! Chaldea Dark visual design system and macOS CJK font setup for `fgo-gui`.

use std::path::Path;
use std::sync::Arc;
use std::thread;

use eframe::egui::{self, Color32, CornerRadius, Stroke, Vec2};

// 3-tier dark surface hierarchy (Canvas < Panel < Surface < Elevated)
pub const BG_CANVAS: Color32 = Color32::from_rgb(11, 15, 20);
pub const BG_PANEL: Color32 = Color32::from_rgb(16, 21, 29);
pub const BG_SURFACE: Color32 = Color32::from_rgb(22, 28, 38);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(31, 39, 53);
pub const BG_HOVER: Color32 = Color32::from_rgb(41, 51, 68);

pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(38, 48, 65);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(56, 70, 92);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(238, 242, 246);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(156, 168, 184);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(104, 118, 138);

pub const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
pub const ACCENT_GOLD: Color32 = Color32::from_rgb(245, 158, 11);
pub const ACCENT_GREEN: Color32 = Color32::from_rgb(16, 185, 129);
pub const ACCENT_RED: Color32 = Color32::from_rgb(244, 63, 94);
pub const ACCENT_PURPLE: Color32 = Color32::from_rgb(167, 139, 250);

pub const CARD_ARTS: Color32 = Color32::from_rgb(59, 130, 246);
pub const CARD_QUICK: Color32 = Color32::from_rgb(34, 197, 94);
pub const CARD_BUSTER: Color32 = Color32::from_rgb(239, 68, 68);

pub fn alpha(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

pub fn apply_chaldea_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_SURFACE;
    visuals.extreme_bg_color = Color32::from_rgb(9, 12, 17);
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = alpha(ACCENT_CYAN, 56);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_CYAN);

    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_CYAN);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = Color32::from_rgb(48, 61, 80);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_CYAN);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.slider_width = 148.0;
    ctx.set_style(style);
}

/// Load a macOS CJK font on a background thread and append it as fallback after egui's crisp
/// built-in Latin/symbol fonts so ASCII, numerals, and geometric glyphs never turn into tofu (`□`).
pub fn install_cjk_font(ctx: &egui::Context) {
    let ctx = ctx.clone();
    thread::spawn(move || {
        let candidates = [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Medium.ttc",
        ];
        for path in candidates {
            if let Ok(bytes) = std::fs::read(Path::new(path)) {
                let mut fonts = egui::FontDefinitions::default();
                fonts
                    .font_data
                    .insert("cjk".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
                if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                    fam.push("cjk".to_owned());
                }
                if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                    fam.push("cjk".to_owned());
                }
                ctx.set_fonts(fonts);
                ctx.request_repaint();
                break;
            }
        }
    });
}
