//! FGA — FGO April Fools / Riyo Manga Edition reusable UI widgets & vector comic icons.
//!
//! Strictly adheres to `/DESIGN.md`:
//! - Subtle manga halftone dot-grid painted ONLY on canvas gutters (`paint_manga_halftone`)
//! - Spotless `#FFFDF8` comic panel cards with `1.8px #362620` espresso-ink borders & `3px` hard offset shadows
//! - 6 native Retina Riyo two-tone ink-outlined vector icons (`ComicIcon`)
//! - Tactile press-down comic buttons, Ahoge Butter Gold active nav pills & segmented switches,
//!   light comic skill dials (`1..=9`), crisp hairline sliders, and comic Battle HUD.

use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Rect, RichText, Sense,
    Shape, Stroke, Vec2, pos2, vec2,
};
use fgo_detect::BattleHudSnapshot;
use fgo_scene::TurnPlanSummary;

use crate::theme::{
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_BLUE_DEEP, ACCENT_BLUE_HOVER, ACCENT_BLUE_TEXT, ACCENT_GREEN,
    ACCENT_RED, ACCENT_RED_HOVER, AHOGE_GOLD, AMBER_BG, BG_ACTIVE, BG_ELEVATED, BG_HOVER,
    BG_SURFACE, BLUE_BG, BORDER_DIVIDER, BORDER_SUBTLE, CARD_ARTS, CARD_BUSTER, CARD_QUICK,
    GREEN_BG, INK_OUTLINE, RED_BG, SHADOW_BTN, SHADOW_HARD, TEXT_MUTED, TEXT_ON_ACCENT,
    TEXT_PRIMARY, TEXT_SECONDARY, TEXT_WHITE, alpha, heading_family, numeric_family, numeric_text,
    sans_job,
};

// ---------------------------------------------------------------------------
// Manga Halftone Dot Backdrop & Riyo Two-Tone Vector Icons
// ---------------------------------------------------------------------------

/// Paint a staggered manga halftone dot pattern across `rect` (canvas gutters only — never behind text).
pub fn paint_manga_halftone(
    painter: &egui::Painter,
    rect: Rect,
    spacing: f32,
    radius: f32,
    color: Color32,
) {
    let clipped = painter.with_clip_rect(rect);
    let step_y = spacing * 0.88;
    let mut row = 0usize;
    let mut y = rect.top() + 8.0;
    while y < rect.bottom() {
        let offset_x = if row % 2 == 0 { 8.0 } else { 8.0 + spacing * 0.5 };
        let mut x = rect.left() + offset_x;
        while x < rect.right() {
            clipped.circle_filled(pos2(x, y), radius, color);
            x += spacing;
        }
        y += step_y;
        row += 1;
    }
}

/// Six Riyo-style ink-outlined vector icons for sidebar navigation & comic card headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComicIcon {
    Console,
    Pipeline,
    AutoRaise,
    Replay,
    Config,
    Logs,
}

/// Paint a crisp 16×16 Riyo-style two-tone vector icon with `#362620` ink outline.
pub fn paint_comic_icon(painter: &egui::Painter, rect: Rect, icon: ComicIcon, accent_fill: Color32) {
    let ink = Stroke::new(1.5_f32, INK_OUTLINE);
    let w = rect.width();
    let h = rect.height();
    let p = |fx: f32, fy: f32| pos2(rect.left() + w * fx, rect.top() + h * fy);

    match icon {
        ComicIcon::Console => {
            let screen = Rect::from_min_max(p(0.06, 0.10), p(0.94, 0.74));
            painter.rect(screen, CornerRadius::same(2), accent_fill, ink, egui::StrokeKind::Middle);
            painter.line_segment([p(0.32, 0.88), p(0.68, 0.88)], ink);
            painter.line_segment([p(0.50, 0.74), p(0.50, 0.88)], ink);
        }
        ComicIcon::Pipeline => {
            let pts = vec![
                p(0.58, 0.06),
                p(0.18, 0.54),
                p(0.48, 0.54),
                p(0.40, 0.94),
                p(0.82, 0.44),
                p(0.52, 0.44),
            ];
            painter.add(Shape::convex_polygon(
                vec![pts[0], pts[1], pts[2]],
                accent_fill,
                Stroke::NONE,
            ));
            painter.add(Shape::convex_polygon(
                vec![pts[3], pts[4], pts[5]],
                accent_fill,
                Stroke::NONE,
            ));
            painter.add(Shape::convex_polygon(
                vec![pts[0], pts[2], pts[5]],
                accent_fill,
                Stroke::NONE,
            ));
            painter.add(Shape::closed_line(pts, ink));
        }
        ComicIcon::AutoRaise => {
            // Saint Quartz / 4-point comic diamond gem
            let pts = vec![p(0.50, 0.06), p(0.90, 0.50), p(0.50, 0.94), p(0.10, 0.50)];
            painter.add(Shape::convex_polygon(pts.clone(), accent_fill, ink));
            painter.circle_filled(p(0.50, 0.44), (w * 0.10).max(1.3), alpha(TEXT_WHITE, 190));
        }
        ComicIcon::Replay => {
            let box_r = Rect::from_min_max(p(0.08, 0.12), p(0.92, 0.88));
            painter.rect(box_r, CornerRadius::same(3), accent_fill, ink, egui::StrokeKind::Middle);
            let tri = vec![p(0.40, 0.31), p(0.70, 0.50), p(0.40, 0.69)];
            painter.add(Shape::convex_polygon(tri, TEXT_WHITE, Stroke::NONE));
        }
        ComicIcon::Config => {
            // Knight shield crest
            let pts = vec![
                p(0.50, 0.06),
                p(0.88, 0.22),
                p(0.84, 0.58),
                p(0.50, 0.94),
                p(0.16, 0.58),
                p(0.12, 0.22),
            ];
            painter.add(Shape::convex_polygon(pts, accent_fill, ink));
            painter.line_segment([p(0.50, 0.22), p(0.50, 0.76)], Stroke::new(1.1_f32, alpha(TEXT_WHITE, 160)));
        }
        ComicIcon::Logs => {
            let box_r = Rect::from_min_max(p(0.08, 0.12), p(0.92, 0.84));
            painter.rect(box_r, CornerRadius::same(2), accent_fill, ink, egui::StrokeKind::Middle);
            painter.line_segment([p(0.26, 0.38), p(0.74, 0.38)], Stroke::new(1.4_f32, INK_OUTLINE));
            painter.line_segment([p(0.26, 0.58), p(0.60, 0.58)], Stroke::new(1.4_f32, INK_OUTLINE));
        }
    }
}

// ---------------------------------------------------------------------------
// Comic Panel Cards, Titled Banner Cards & Hairline Dividers
// ---------------------------------------------------------------------------

/// Standard comic panel card (`#FFFDF8`, `1.8px #362620` ink outline, crisp `3px` hard shadow).
pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.8_f32, INK_OUTLINE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::same(14))
        .shadow(egui::epaint::Shadow {
            offset: [3, 3],
            blur: 0,
            spread: 0,
            color: SHADOW_HARD,
        })
}

/// Comic panel card with custom inner padding.
pub fn editorial_card<R>(
    ui: &mut egui::Ui,
    padding: Margin,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.8_f32, INK_OUTLINE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(padding)
        .shadow(egui::epaint::Shadow {
            offset: [3, 3],
            blur: 0,
            spread: 0,
            color: SHADOW_HARD,
        })
        .show(ui, add_contents)
}

/// Comic panel card featuring a tinted header banner (`header_bg`), Riyo `ComicIcon`,
/// bold title, optional right-aligned sticker badge, and clean ink rule above the `#FFFDF8` body.
pub fn comic_titled_card<R>(
    ui: &mut egui::Ui,
    icon: ComicIcon,
    icon_fill: Color32,
    title: &str,
    header_bg: Color32,
    badge: Option<(&str, Color32)>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.8_f32, INK_OUTLINE))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::ZERO)
        .shadow(egui::epaint::Shadow {
            offset: [3, 3],
            blur: 0,
            spread: 0,
            color: SHADOW_HARD,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Header banner with rounded top corners
            Frame::new()
                .fill(header_bg)
                .corner_radius(CornerRadius {
                    nw: 7,
                    ne: 7,
                    sw: 0,
                    se: 0,
                })
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_comic_icon(ui.painter(), ir, icon, icon_fill);
                        ui.add_space(4.0);
                        ui.label(sans_job(title, 13.5, 0.1, TEXT_PRIMARY, true));
                        if let Some((b_txt, b_fg)) = badge {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                sticker_badge(ui, b_txt, BG_SURFACE, b_fg);
                            });
                        }
                    });
                });

            // Crisp horizontal ink rule dividing header band from pure white body
            let (div_r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width().max(1.0), 1.4), Sense::hover());
            ui.painter().line_segment(
                [pos2(div_r.left(), div_r.center().y), pos2(div_r.right(), div_r.center().y)],
                Stroke::new(1.4_f32, INK_OUTLINE),
            );

            // Spotless comic white body
            Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    add_contents(ui)
                })
                .inner
        })
}

/// Crisp warm hairline divider inside cards and tables.
pub fn hairline_divider(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width().max(1.0), 1.0), Sense::hover());
    ui.painter().line_segment(
        [pos2(rect.left(), rect.center().y), pos2(rect.right(), rect.center().y)],
        Stroke::new(1.0_f32, BORDER_DIVIDER),
    );
}

/// Minimal horizontal separator.
pub fn flourish_divider(ui: &mut egui::Ui) {
    ui.add_space(2.0);
    hairline_divider(ui);
    ui.add_space(2.0);
}

// ---------------------------------------------------------------------------
// Left Navigation Rail Item (Ahoge Gold Active Sticker + Riyo Comic Icon)
// ---------------------------------------------------------------------------

pub fn nav_rail_item(
    ui: &mut egui::Ui,
    icon: ComicIcon,
    icon_tint: Color32,
    label: &str,
    active: bool,
    badge: Option<&str>,
    live_dot: Option<Color32>,
) -> bool {
    let desired = Vec2::new(ui.available_width(), 35.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = resp.hovered();
    let p = ui.painter();

    if active {
        // Hard comic offset shadow behind active Ahoge Gold sticker
        p.rect_filled(
            rect.translate(vec2(2.2, 2.2)),
            CornerRadius::same(7),
            SHADOW_HARD,
        );
        p.rect(
            rect,
            CornerRadius::same(7),
            AHOGE_GOLD,
            Stroke::new(1.6_f32, INK_OUTLINE),
            egui::StrokeKind::Inside,
        );
    } else if hovered {
        p.rect(
            rect,
            CornerRadius::same(7),
            BG_HOVER,
            Stroke::new(1.0_f32, BORDER_SUBTLE),
            egui::StrokeKind::Inside,
        );
    }

    let cy = rect.center().y;
    let icon_rect = Rect::from_center_size(pos2(rect.left() + 18.0, cy), Vec2::splat(16.0));
    let fill = if active {
        icon_tint
    } else if hovered {
        alpha(icon_tint, 170)
    } else {
        alpha(icon_tint, 105)
    };
    paint_comic_icon(p, icon_rect, icon, fill);

    let text_color = if active || hovered {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };
    let galley = ui.fonts(|f| f.layout_job(sans_job(label, 13.5, 0.0, text_color, active)));
    p.galley(pos2(rect.left() + 33.0, cy - galley.size().y * 0.5), galley, text_color);

    let mut right_cursor = rect.right() - 10.0;
    if let Some(dot_col) = live_dot {
        p.circle(
            pos2(right_cursor - 3.0, cy),
            3.5,
            dot_col,
            Stroke::new(1.0_f32, INK_OUTLINE),
        );
        right_cursor -= 14.0;
    }
    if let Some(b) = badge {
        p.text(
            pos2(right_cursor, cy),
            Align2::RIGHT_CENTER,
            b,
            FontId::new(11.5, numeric_family()),
            if active { TEXT_PRIMARY } else { TEXT_MUTED },
        );
    }

    resp.clicked()
}

// ---------------------------------------------------------------------------
// Tactile Comic Action Buttons (Ink Border + Hard Shadow + Press-Down Offset)
// ---------------------------------------------------------------------------

fn paint_comic_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    enabled: bool,
    bg_idle: Color32,
    bg_hover: Color32,
    bg_press: Color32,
    fg_enabled: Color32,
    semibold: bool,
    shadow_col: Color32,
) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(min_size, sense);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let p = ui.painter();

    let (bg, border, fg) = if !enabled {
        (BG_ELEVATED, BORDER_SUBTLE, TEXT_MUTED)
    } else if pressed {
        (bg_press, INK_OUTLINE, fg_enabled)
    } else if hovered {
        (bg_hover, INK_OUTLINE, fg_enabled)
    } else {
        (bg_idle, INK_OUTLINE, fg_enabled)
    };

    let draw_rect = if pressed {
        rect.translate(vec2(1.4, 1.4))
    } else {
        rect
    };

    if enabled && !pressed {
        let sh = if hovered { 1.6 } else { 2.2 };
        p.rect_filled(
            draw_rect.translate(vec2(sh, sh)),
            CornerRadius::same(7),
            shadow_col,
        );
    }

    p.rect(
        draw_rect,
        CornerRadius::same(7),
        bg,
        Stroke::new(if enabled { 1.6_f32 } else { 1.1_f32 }, border),
        egui::StrokeKind::Inside,
    );
    let galley = ui.fonts(|f| f.layout_job(sans_job(label, 12.5, 0.1, fg, semibold)));
    p.galley(
        pos2(
            draw_rect.center().x - galley.size().x * 0.5,
            draw_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );

    enabled && resp.clicked()
}

/// Primary CTA button — Saber Royal Blue (`#2654A6`) with crisp white text, ink border & hard shadow.
pub fn primary_button(ui: &mut egui::Ui, label: &str, min_size: Vec2, enabled: bool) -> bool {
    paint_comic_button(
        ui,
        label,
        min_size,
        enabled,
        ACCENT_BLUE,
        ACCENT_BLUE_HOVER,
        ACCENT_BLUE_DEEP,
        TEXT_ON_ACCENT,
        true,
        SHADOW_BTN,
    )
}

/// Destructive / Stop CTA button — Riyo Crimson (`#C9363D`) with crisp white text, ink border & hard shadow.
pub fn danger_button(ui: &mut egui::Ui, label: &str, min_size: Vec2, enabled: bool) -> bool {
    paint_comic_button(
        ui,
        label,
        min_size,
        enabled,
        ACCENT_RED,
        ACCENT_RED_HOVER,
        Color32::from_rgb(172, 42, 48),
        TEXT_WHITE,
        true,
        SHADOW_BTN,
    )
}

/// Secondary comic paper button (`#FFFDF8`) with ink outline & crisp shadow.
pub fn secondary_button(ui: &mut egui::Ui, label: &str, min_size: Vec2, enabled: bool) -> bool {
    paint_comic_button(
        ui,
        label,
        min_size,
        enabled,
        BG_SURFACE,
        AMBER_BG,
        BG_ACTIVE,
        TEXT_PRIMARY,
        true,
        SHADOW_HARD,
    )
}

/// Secondary comic button with a colored ink label (e.g. crimson `● 录制手打`).
pub fn accent_outline_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    fg: Color32,
    enabled: bool,
) -> bool {
    paint_comic_button(
        ui,
        label,
        min_size,
        enabled,
        BG_SURFACE,
        RED_BG,
        BG_ACTIVE,
        fg,
        true,
        SHADOW_HARD,
    )
}

pub fn bronze_gradient_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    enabled: bool,
) -> bool {
    primary_button(ui, label, min_size, enabled)
}

pub fn outline_bronze_button(
    ui: &mut egui::Ui,
    label: &str,
    min_size: Vec2,
    enabled: bool,
) -> bool {
    secondary_button(ui, label, min_size, enabled)
}

/// Compact comic segmented tab option inside a warm `#F4EDDE` recessed well.
pub fn segmented_option(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    width: f32,
    enabled: bool,
) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), sense);
    let hovered = enabled && resp.hovered();
    let bg = if selected {
        AHOGE_GOLD
    } else if hovered {
        BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if selected {
        Stroke::new(1.4_f32, INK_OUTLINE)
    } else {
        Stroke::NONE
    };
    let fg = if !enabled {
        TEXT_MUTED
    } else if selected || hovered {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };

    ui.painter()
        .rect(rect, CornerRadius::same(5), bg, stroke, egui::StrokeKind::Inside);
    let galley = ui.fonts(|f| f.layout_job(sans_job(label, 12.5, 0.0, fg, selected)));
    ui.painter().galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );
    enabled && resp.clicked()
}

// ---------------------------------------------------------------------------
// Comic Skill Target Dial (`1..=9`) & Hairline Slider
// ---------------------------------------------------------------------------

pub const fn step_skill_level(cur: u8, delta: i8) -> u8 {
    let clamped = if cur < 1 {
        1
    } else if cur > 9 {
        9
    } else {
        cur
    };
    let next = clamped as i16 + delta as i16;
    if next < 1 {
        1
    } else if next > 9 {
        9
    } else {
        next as u8
    }
}

pub const fn cycle_skill_level(cur: u8, forward: bool) -> u8 {
    let clamped = if cur < 1 {
        1
    } else if cur > 9 {
        9
    } else {
        cur
    };
    if forward {
        if clamped >= 9 { 1 } else { clamped + 1 }
    } else if clamped <= 1 {
        9
    } else {
        clamped - 1
    }
}

/// Riyo Manga light skill calibration dial (`1..=9`).
pub fn brass_skill_dial(
    ui: &mut egui::Ui,
    slot_idx: usize,
    level: &mut u8,
    enabled: bool,
) -> bool {
    *level = (*level).clamp(1, 9);
    let mut changed = false;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let dial_w = 64.0;
        let (lbl_rect, _) = ui.allocate_exact_size(Vec2::new(dial_w, 14.0), Sense::hover());
        ui.painter().text(
            lbl_rect.center(),
            Align2::CENTER_CENTER,
            format!("技能 {}", slot_idx + 1),
            FontId::new(11.5, FontFamily::Proportional),
            TEXT_SECONDARY,
        );

        let dial_size = Vec2::new(dial_w, 54.0);
        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(dial_size, sense);
        let hovered = enabled && resp.hovered();
        let center = rect.center();
        let radius = 25.0;
        let p = ui.painter();

        let face_fill = if !enabled {
            BG_ELEVATED
        } else if hovered {
            AMBER_BG
        } else {
            BG_SURFACE
        };
        let outer_ring = if !enabled {
            BORDER_SUBTLE
        } else if hovered {
            ACCENT_BLUE
        } else {
            INK_OUTLINE
        };
        if enabled {
            p.circle_filled(center + vec2(1.5, 1.5), radius, SHADOW_HARD);
        }
        p.circle_filled(center, radius, face_fill);
        p.circle_stroke(center, radius, Stroke::new(1.6_f32, outer_ring));

        let start_deg = 150.0_f32;
        let sweep_deg = 240.0_f32;
        for step in 1..=9u8 {
            let frac = (step - 1) as f32 / 8.0;
            let angle = (start_deg + frac * sweep_deg).to_radians();
            let dir = vec2(angle.cos(), angle.sin());
            let reached = step <= *level;
            let is_current = step == *level;
            let r_outer = radius - 3.5;
            let r_inner = if is_current { radius - 7.5 } else { radius - 6.2 };
            let tick_col = if !enabled {
                BORDER_SUBTLE
            } else if is_current {
                ACCENT_AMBER
            } else if reached {
                ACCENT_BLUE
            } else {
                BORDER_DIVIDER
            };
            let width = if is_current {
                2.2_f32
            } else if reached {
                1.5_f32
            } else {
                1.0_f32
            };
            p.line_segment(
                [center + dir * r_inner, center + dir * r_outer],
                Stroke::new(width, tick_col),
            );
        }

        p.text(
            pos2(center.x, center.y - 1.0),
            Align2::CENTER_CENTER,
            format!("{}", *level),
            FontId::new(18.0, numeric_family()),
            if enabled { TEXT_PRIMARY } else { TEXT_SECONDARY },
        );
        p.text(
            pos2(center.x, center.y + 13.5),
            Align2::CENTER_CENTER,
            "Lv",
            FontId::new(9.5, numeric_family()),
            if enabled { ACCENT_BLUE_TEXT } else { TEXT_MUTED },
        );

        if enabled {
            if resp.clicked() {
                *level = cycle_skill_level(*level, true);
                changed = true;
            } else if resp.secondary_clicked() {
                *level = cycle_skill_level(*level, false);
                changed = true;
            }
            if hovered {
                let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll_y > 12.0 {
                    let next = step_skill_level(*level, 1);
                    if next != *level {
                        *level = next;
                        changed = true;
                    }
                } else if scroll_y < -12.0 {
                    let next = step_skill_level(*level, -1);
                    if next != *level {
                        *level = next;
                        changed = true;
                    }
                }
            }
        }
        resp.on_hover_text(format!("技能 {} 目标等级（左键递增 / 右键递减，硬锁 ≤ 9）", slot_idx + 1));

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let step_btn = |ui: &mut egui::Ui, sym: &str, can_step: bool| -> bool {
                let s = if can_step { Sense::click() } else { Sense::hover() };
                let (b_rect, b_resp) = ui.allocate_exact_size(Vec2::new(30.0, 18.0), s);
                let hov = can_step && b_resp.hovered();
                ui.painter().rect(
                    b_rect,
                    CornerRadius::same(4),
                    if hov { AMBER_BG } else if can_step { BG_SURFACE } else { BG_ELEVATED },
                    Stroke::new(
                        1.2_f32,
                        if !can_step {
                            BORDER_SUBTLE
                        } else if hov {
                            ACCENT_BLUE
                        } else {
                            INK_OUTLINE
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(
                    b_rect.center(),
                    Align2::CENTER_CENTER,
                    sym,
                    FontId::new(12.0, numeric_family()),
                    if can_step { TEXT_PRIMARY } else { TEXT_MUTED },
                );
                can_step && b_resp.clicked()
            };

            if step_btn(ui, "−", enabled && *level > 1) {
                *level = step_skill_level(*level, -1);
                changed = true;
            }
            if step_btn(ui, "+", enabled && *level < 9) {
                *level = step_skill_level(*level, 1);
                changed = true;
            }
        });
    });

    changed
}

/// Crisp light comic slider with ink-outlined track, Saber Blue fill, and comic round handle.
pub fn bronze_hairline_slider_u32(
    ui: &mut egui::Ui,
    value: &mut u32,
    range: RangeInclusive<u32>,
    enabled: bool,
) -> bool {
    let min_v = *range.start();
    let max_v = (*range.end()).max(min_v);
    *value = (*value).clamp(min_v, max_v);

    let desired = Vec2::new(ui.available_width().max(120.0), 22.0);
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);
    let pad_x = 7.0;
    let x0 = rect.left() + pad_x;
    let x1 = (rect.right() - pad_x).max(x0 + 1.0);
    let cy = rect.center().y;

    let mut changed = false;
    if enabled && (resp.clicked() || resp.dragged()) {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
            let next = min_v + ((max_v - min_v) as f32 * t).round() as u32;
            let next = next.clamp(min_v, max_v);
            if next != *value {
                *value = next;
                changed = true;
            }
        }
    }

    let frac = if max_v > min_v {
        (*value - min_v) as f32 / (max_v - min_v) as f32
    } else {
        0.0
    };
    let knob_x = x0 + (x1 - x0) * frac;
    let p = ui.painter();

    let track_rect = Rect::from_min_max(pos2(x0, cy - 3.0), pos2(x1, cy + 3.0));
    p.rect(
        track_rect,
        CornerRadius::same(3),
        BG_ELEVATED,
        Stroke::new(1.0_f32, if enabled { INK_OUTLINE } else { BORDER_SUBTLE }),
        egui::StrokeKind::Inside,
    );

    let active_col = if enabled { ACCENT_BLUE } else { BORDER_SUBTLE };
    let active_rect = Rect::from_min_max(pos2(x0 + 0.8, cy - 2.2), pos2(knob_x, cy + 2.2));
    p.rect_filled(active_rect, CornerRadius::same(2), active_col);

    let hovered = enabled && (resp.hovered() || resp.dragged());
    let r = if hovered { 7.0 } else { 6.0 };
    if enabled {
        p.circle_filled(pos2(knob_x + 1.0, cy + 1.0), r, SHADOW_HARD);
    }
    p.circle(
        pos2(knob_x, cy),
        r,
        if hovered { AHOGE_GOLD } else { BG_SURFACE },
        Stroke::new(1.7_f32, if enabled { INK_OUTLINE } else { BORDER_SUBTLE }),
    );

    changed
}

// ---------------------------------------------------------------------------
// Comic Sticker Badges & Light Comic Battle HUD
// ---------------------------------------------------------------------------

/// Crisp comic sticker pill with ink outline (ideal for card header badges & status pills).
pub fn sticker_badge(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::new(11.0, heading_family()), fg);
    let pad = Vec2::new(8.0, 3.0);
    let desired = Vec2::new(galley.size().x + pad.x * 2.0, (galley.size().y + pad.y * 2.0).max(20.0));
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let p = ui.painter();
    p.rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::new(1.2_f32, INK_OUTLINE),
        egui::StrokeKind::Inside,
    );
    p.galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        fg,
    );
}

pub fn pill_badge(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), FontId::proportional(12.0), fg);
    let pad = Vec2::new(7.0, 2.5);
    let desired = galley.size() + pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let p = ui.painter();
    let border = if fg == TEXT_WHITE {
        INK_OUTLINE
    } else {
        alpha(fg, 115)
    };
    p.rect(
        rect,
        CornerRadius::same(5),
        fill,
        Stroke::new(1.1_f32, border),
        egui::StrokeKind::Inside,
    );
    p.galley(rect.min + pad, galley, fg);
}

pub fn status_dot_badge(ui: &mut egui::Ui, text: &str, dot: Color32, fill: Color32, fg: Color32) {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.4_f32, INK_OUTLINE))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(9, 3))
        .shadow(egui::epaint::Shadow {
            offset: [2, 2],
            blur: 0,
            spread: 0,
            color: SHADOW_HARD,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.3, dot);
                ui.add(egui::Label::new(RichText::new(text).size(12.0).strong().color(fg)).extend());
            });
        });
}

pub fn ui_battle_hud(ui: &mut egui::Ui, hud: &BattleHudSnapshot, plan: Option<&TurnPlanSummary>) {
    // Wave & Enemy status
    ui.horizontal_wrapped(|ui| {
        sticker_badge(
            ui,
            &format!("W {}/{}", hud.stage, hud.stage_total),
            BLUE_BG,
            ACCENT_BLUE_TEXT,
        );
        for (i, &hp) in hud.enemy_hp.iter().enumerate() {
            if hp >= 0 {
                let (filled, total) = hud.enemy_np[i];
                let label = if total > 0 {
                    format!("E{} {} · {}/{}", i + 1, hp, filled, total)
                } else {
                    format!("E{} {}", i + 1, hp)
                };
                pill_badge(ui, &label, BG_ELEVATED, TEXT_PRIMARY);
            }
        }
    });

    ui.add_space(10.0);
    ui.label(RichText::new("我方前排 NP 与宝具").size(12.0).strong().color(TEXT_SECONDARY));
    ui.add_space(4.0);
    ui.columns(3, |cols| {
        for i in 0..3 {
            let ready = hud.hougu_ready[i];
            let np = hud.servant_np[i];
            let frac = if np >= 0 {
                (np as f32 / 100.0).clamp(0.0, 1.0)
            } else if ready {
                1.0
            } else {
                0.0
            };
            let label = if np >= 0 {
                format!("S{} {}%", i + 1, np)
            } else if ready {
                format!("S{} 100%", i + 1)
            } else {
                format!("S{} --", i + 1)
            };
            let fill = if ready { AHOGE_GOLD } else { ACCENT_BLUE };
            let text_col = if ready {
                TEXT_PRIMARY
            } else if frac > 0.55 {
                TEXT_WHITE
            } else {
                TEXT_PRIMARY
            };
            cols[i].add(
                egui::ProgressBar::new(frac)
                    .desired_height(20.0)
                    .fill(fill)
                    .text(numeric_text(label, 11.5, text_col)),
            );
        }
    });

    ui.add_space(10.0);
    ui.label(RichText::new("技能冷却").size(12.0).strong().color(TEXT_SECONDARY));
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let mut any_cd = false;
        for s in 0..3 {
            for j in 0..3 {
                let cd = hud.skill_cooldowns[s][j];
                if cd > 0 {
                    any_cd = true;
                    pill_badge(
                        ui,
                        &format!("S{}-{} CD{}", s + 1, j + 1, cd),
                        RED_BG,
                        ACCENT_RED,
                    );
                }
            }
        }
        if !any_cd {
            pill_badge(ui, "全技能就绪", GREEN_BG, ACCENT_GREEN);
        }
    });

    ui.add_space(10.0);
    ui.label(RichText::new("指令卡色与归属").size(12.0).strong().color(TEXT_SECONDARY));
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (i, &c) in hud.card_colors.iter().enumerate() {
            let grp = hud.card_groups[i] + 1;
            let (label, bg, fg) = match c {
                0 => (format!("{} 蓝·S{}", i + 1, grp), CARD_ARTS, TEXT_WHITE),
                1 => (format!("{} 绿·S{}", i + 1, grp), CARD_QUICK, TEXT_WHITE),
                2 => (format!("{} 红·S{}", i + 1, grp), CARD_BUSTER, TEXT_WHITE),
                _ => (format!("{} ?·S{}", i + 1, grp), BG_ELEVATED, TEXT_PRIMARY),
            };
            pill_badge(ui, &label, bg, fg);
        }
    });

    if let Some(p) = plan {
        ui.add_space(10.0);
        Frame::new()
            .fill(BLUE_BG)
            .stroke(Stroke::new(1.3_f32, INK_OUTLINE))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("前瞻求解")
                            .font(FontId::new(12.0, heading_family()))
                            .color(ACCENT_BLUE_TEXT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(numeric_text(
                            format!("预计击杀 {}", p.expected_kills),
                            12.0,
                            ACCENT_GREEN,
                        ));
                    });
                });
                if !p.cards.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("推荐出卡: {}", p.cards))
                            .size(12.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                }
                if !p.chain_label.is_empty() || p.expected_damage > 0 {
                    ui.add_space(2.0);
                    let meta = if p.expected_damage > 0 && !p.chain_label.is_empty() {
                        format!("{} · 预计伤害 {}", p.chain_label, p.expected_damage)
                    } else if !p.chain_label.is_empty() {
                        p.chain_label.clone()
                    } else {
                        format!("预计伤害 {}", p.expected_damage)
                    };
                    ui.label(numeric_text(meta, 11.5, TEXT_SECONDARY));
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_dial_stepping_never_exceeds_nine_or_drops_below_one() {
        assert_eq!(step_skill_level(9, 1), 9);
        assert_eq!(step_skill_level(10, 1), 9);
        assert_eq!(step_skill_level(1, -1), 1);
        assert_eq!(step_skill_level(0, -1), 1);
        assert_eq!(step_skill_level(6, 1), 7);
        assert_eq!(step_skill_level(6, -1), 5);
    }

    #[test]
    fn skill_dial_cycle_wraps_cleanly_within_one_to_nine() {
        assert_eq!(cycle_skill_level(8, true), 9);
        assert_eq!(cycle_skill_level(9, true), 1);
        assert_eq!(cycle_skill_level(1, false), 9);
        assert_eq!(cycle_skill_level(5, false), 4);
    }
}
