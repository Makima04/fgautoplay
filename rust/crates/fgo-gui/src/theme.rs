//! FGA — FGO April Fools / Riyo Manga Edition ("愚人节四格漫画风") visual design system.
//!
//! Design tokens are authored in `/DESIGN.md`:
//! - Warm comic paper canvas (`#F9F3E6`) with subtle halftone dots in gutters only
//! - Crisp spotless panel cards (`#FFFDF8`) framed with espresso-ink outlines (`#362620`) & hard comic shadows
//! - Q-Saber color triad: Saber Royal Blue (`#2654A6`), Ahoge Butter Gold (`#FCDC80`),
//!   Emerald Eye Green (`#217A5B`), Riyo Crimson (`#C9363D`)
//! - Native macOS modern Sans (`PingFang SC` / `SF Pro`) + tabular Mono (`.SF NS Mono`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak,
    RichText, Stroke, Vec2, text::LayoutJob,
};

// ---------------------------------------------------------------------------
// FGO April Fools / Riyo Manga Light Palette (see DESIGN.md §2)
// ---------------------------------------------------------------------------

/// Warm comic paper backdrop (#F9F3E6)
pub const BG_CANVAS: Color32 = Color32::from_rgb(249, 243, 230);
/// Dark slate 16:9 cinema stage framing live emulator video (#1C212C)
pub const BG_VIEWPORT: Color32 = Color32::from_rgb(28, 33, 44);
/// Warm cream sidebar rail (#F3EAD6)
pub const BG_CHROME: Color32 = Color32::from_rgb(243, 234, 214);
/// Crisp spotless comic panel white (#FFFDF8)
pub const BG_SURFACE: Color32 = Color32::from_rgb(255, 253, 248);
/// Recessed wells, inactive pills & secondary inputs (#F4EDDE)
pub const BG_ELEVATED: Color32 = Color32::from_rgb(244, 237, 222);
/// Warm tactile hover wash (#EFE3CA)
pub const BG_HOVER: Color32 = Color32::from_rgb(239, 227, 202);
/// Pressed control wash (#E6D5B4)
pub const BG_ACTIVE: Color32 = Color32::from_rgb(230, 213, 180);
/// Soft sky-blue tint for selected cards/header bands (#E2EDFF)
pub const BG_ACCENT_TINT: Color32 = Color32::from_rgb(226, 237, 255);
/// Subtle canvas halftone dot tint (#A08666 @ ~14% alpha, premultiplied)
pub const HALFTONE_DOT: Color32 = Color32::from_rgba_premultiplied(23, 19, 14, 36);

// Structural borders & comic ink
/// Riyo espresso-ink outline for comic panels & buttons (#362620)
pub const INK_OUTLINE: Color32 = Color32::from_rgb(54, 38, 32);
/// Crisp zero-blur hard comic shadow for panels (#362620 @ ~19% alpha, premultiplied)
pub const SHADOW_HARD: Color32 = Color32::from_rgba_premultiplied(10, 7, 6, 48);
/// Stronger hard comic shadow for primary CTA buttons (#362620 @ ~30% alpha, premultiplied)
pub const SHADOW_BTN: Color32 = Color32::from_rgba_premultiplied(16, 11, 10, 76);
/// Subtle warm border for nested controls & inputs (#C9B89D)
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(201, 184, 157);
/// Hairline row divider inside tables/lists (#E2D5BE)
pub const BORDER_DIVIDER: Color32 = Color32::from_rgb(226, 213, 190);

// Typography ink (high contrast on light comic paper)
/// Primary deep espresso ink (#362620 — >12:1 contrast on #FFFDF8)
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(54, 38, 32);
/// Secondary descriptions & table headers (#6B594F)
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(107, 89, 79);
/// Captions, group labels, empty placeholders (#8F7D71)
pub const TEXT_MUTED: Color32 = Color32::from_rgb(143, 125, 113);
/// Pure white ink on saturated Saber Blue / Crimson / Command Card fills (#FFFFFF)
pub const TEXT_ON_ACCENT: Color32 = Color32::from_rgb(255, 255, 255);
/// Pure white ink strictly for dark/saturated fills (#FFFFFF)
pub const TEXT_WHITE: Color32 = Color32::from_rgb(255, 255, 255);

// Q-Saber April Fools Signal Palette
/// Primary action — Saber Royal Blue (#2654A6)
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(38, 84, 166);
pub const ACCENT_BLUE_HOVER: Color32 = Color32::from_rgb(29, 70, 144);
pub const ACCENT_BLUE_DEEP: Color32 = Color32::from_rgb(22, 54, 116);
pub const ACCENT_BLUE_TEXT: Color32 = Color32::from_rgb(30, 72, 150);
pub const BLUE_BG: Color32 = BG_ACCENT_TINT;

/// Ahoge Butter Gold — active nav sticker, active segment, NP 100% (#FCDC80)
pub const AHOGE_GOLD: Color32 = Color32::from_rgb(252, 220, 128);
/// High-contrast gold-amber text/border on light paper (#A35B0A)
pub const ACCENT_AMBER: Color32 = Color32::from_rgb(163, 91, 10);
/// Soft buttercream header/badge fill (#FEF4CE)
pub const AMBER_BG: Color32 = Color32::from_rgb(254, 244, 206);

/// Running / healthy / buyable — Saber Emerald Eye Green (#217A5B)
pub const ACCENT_GREEN: Color32 = Color32::from_rgb(33, 122, 91);
pub const GREEN_BG: Color32 = Color32::from_rgb(220, 244, 232);

/// Stop / REC / non-buyable / alert — Riyo Crimson (#C9363D)
pub const ACCENT_RED: Color32 = Color32::from_rgb(201, 54, 61);
pub const ACCENT_RED_HOVER: Color32 = Color32::from_rgb(218, 68, 75);
pub const RED_BG: Color32 = Color32::from_rgb(253, 232, 232);

/// Auxiliary royal violet for [INIT] logs & external strategy badges (#6B4AC2)
pub const ACCENT_PURPLE: Color32 = Color32::from_rgb(107, 74, 194);
pub const PURPLE_BG: Color32 = Color32::from_rgb(237, 231, 250);

// FGO Command Card colors (crisp comic ink contrast with white text)
pub const CARD_ARTS: Color32 = Color32::from_rgb(38, 84, 166);
pub const CARD_QUICK: Color32 = Color32::from_rgb(33, 134, 98);
pub const CARD_BUSTER: Color32 = Color32::from_rgb(206, 54, 62);

// Legacy aliases routed cleanly to Riyo Manga Light tokens
pub const BG_IVORY: Color32 = BG_SURFACE;
pub const BG_GILT_TINT: Color32 = AMBER_BG;
pub const BRONZE_CORE: Color32 = ACCENT_BLUE;
pub const BRONZE_TEXT: Color32 = ACCENT_BLUE_TEXT;
pub const MALACHITE_FG: Color32 = ACCENT_GREEN;
pub const MALACHITE_BG: Color32 = GREEN_BG;
pub const CINNABAR_FG: Color32 = ACCENT_RED;
pub const CINNABAR_BG: Color32 = RED_BG;
pub const ACCENT_GOLD: Color32 = ACCENT_AMBER;
pub const ACCENT_CYAN: Color32 = ACCENT_BLUE_TEXT;

pub fn alpha(color: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// Accent border helper (`ACCENT_BLUE` at requested opacity `0.0..=1.0`).
pub fn accent_alpha(opacity: f32) -> Color32 {
    let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    alpha(ACCENT_BLUE, a)
}

pub fn bronze_alpha(opacity: f32) -> Color32 {
    accent_alpha(opacity)
}

// ---------------------------------------------------------------------------
// Modern macOS Sans & Tabular Mono Font Families
// ---------------------------------------------------------------------------

pub fn heading_family() -> FontFamily {
    FontFamily::Name("heading".into())
}

pub fn numeric_family() -> FontFamily {
    FontFamily::Name("numeric".into())
}

pub fn serif_family() -> FontFamily {
    FontFamily::Proportional
}

/// Clean modern sans `LayoutJob` with restrained tracking.
pub fn sans_job(
    text: &str,
    size: f32,
    tracking: f32,
    color: Color32,
    semibold: bool,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let family = if semibold {
        heading_family()
    } else {
        FontFamily::Proportional
    };
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: FontId::new(size, family),
            extra_letter_spacing: tracking,
            color,
            ..Default::default()
        },
    );
    job
}

pub fn serif_job(
    text: &str,
    size: f32,
    tracking: f32,
    color: Color32,
    bold: bool,
) -> LayoutJob {
    sans_job(text, size, (tracking * 0.35).min(0.45), color, bold)
}

/// Section/page semibold heading in crisp modern sans-serif.
pub fn serif_heading(text: &str, size: f32, color: Color32) -> LayoutJob {
    sans_job(text, size, 0.2, color, true)
}

/// Clean modern sans label.
pub fn serif_text(text: &str, size: f32, color: Color32) -> LayoutJob {
    sans_job(text, size, 0.0, color, false)
}

/// Tabular-nums monospace `RichText` for IDs (`#284`), Lv, HP/NP/QP, frame timings & logs.
pub fn numeric_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text.into())
        .font(FontId::new(size, numeric_family()))
        .color(color)
}

// ---------------------------------------------------------------------------
// Global Riyo Manga Light Visuals & Font Loader
// ---------------------------------------------------------------------------

pub fn apply_chaldea_theme(ctx: &egui::Context) {
    let mut initial_fonts = FontDefinitions::default();
    let prop_default = initial_fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_default = initial_fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    initial_fonts
        .families
        .insert(heading_family(), prop_default);
    initial_fonts
        .families
        .insert(numeric_family(), mono_default);
    ctx.set_fonts(initial_fonts);

    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_SURFACE;
    visuals.extreme_bg_color = BG_SURFACE;
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: [3, 3],
        blur: 0,
        spread: 0,
        color: SHADOW_HARD,
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [3, 3],
        blur: 0,
        spread: 0,
        color: SHADOW_HARD,
    };
    visuals.window_stroke = Stroke::new(1.6_f32, INK_OUTLINE);
    visuals.window_corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = AHOGE_GOLD;
    visuals.selection.stroke = Stroke::new(1.2_f32, INK_OUTLINE);

    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.2_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.2_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = AMBER_BG;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.4_f32, INK_OUTLINE);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.4_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = AHOGE_GOLD;
    visuals.widgets.active.weak_bg_fill = AHOGE_GOLD;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, INK_OUTLINE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, TEXT_PRIMARY);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.widgets.open.bg_fill = AMBER_BG;
    visuals.widgets.open.weak_bg_fill = AMBER_BG;
    visuals.widgets.open.bg_stroke = Stroke::new(1.4_f32, INK_OUTLINE);
    visuals.widgets.open.fg_stroke = Stroke::new(1.4_f32, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 7.0);
    style.spacing.button_padding = Vec2::new(11.0, 5.5);
    style.spacing.slider_width = 160.0;
    style.visuals.text_cursor.stroke = Stroke::new(1.6_f32, ACCENT_BLUE);
    ctx.set_style(style);
}

#[derive(Clone)]
struct FontCandidate {
    path: PathBuf,
    index: u32,
    tweak: FontTweak,
}

fn load_first_candidate(candidates: &[FontCandidate]) -> Option<FontData> {
    for c in candidates {
        if let Ok(bytes) = std::fs::read(&c.path) {
            let mut fd = FontData::from_owned(bytes);
            fd.index = c.index;
            fd.tweak = c.tweak;
            return Some(fd);
        }
    }
    None
}

fn user_font_roots(project_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![project_root.join("assets").join("fonts")];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join("Library").join("Fonts"));
    }
    roots.push(PathBuf::from("/Library/Fonts"));
    roots
}

fn build_terminal_fonts(project_root: &Path) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let user_roots = user_font_roots(project_root);

    let with_user = |names: &[&str], fallbacks: &[(&str, u32, FontTweak)]| -> Vec<FontCandidate> {
        let mut out = Vec::new();
        for root in &user_roots {
            for &name in names {
                out.push(FontCandidate {
                    path: root.join(name),
                    index: 0,
                    tweak: FontTweak::default(),
                });
            }
        }
        for &(path, index, tweak) in fallbacks {
            out.push(FontCandidate {
                path: PathBuf::from(path),
                index,
                tweak,
            });
        }
        out
    };

    let latin_reg = load_first_candidate(&with_user(
        &["Inter-Regular.ttf", "Inter-Variable.ttf"],
        &[
            ("/System/Library/Fonts/SFNS.ttf", 0, FontTweak::default()),
            ("/System/Library/Fonts/HelveticaNeue.ttc", 0, FontTweak::default()),
        ],
    ));
    let latin_semi = load_first_candidate(&with_user(
        &["Inter-SemiBold.ttf", "Inter-Medium.ttf"],
        &[
            ("/System/Library/Fonts/HelveticaNeue.ttc", 10, FontTweak::default()),
            ("/System/Library/Fonts/HelveticaNeue.ttc", 1, FontTweak::default()),
            ("/System/Library/Fonts/SFNS.ttf", 0, FontTweak::default()),
        ],
    ));

    let cjk_reg = load_first_candidate(&with_user(
        &["NotoSansSC-Regular.otf", "NotoSansSC-Regular.ttf"],
        &[
            ("/System/Library/Fonts/PingFang.ttc", 0, FontTweak::default()),
            (
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                0,
                FontTweak {
                    scale: 0.90,
                    y_offset_factor: 0.08,
                    ..Default::default()
                },
            ),
            ("/System/Library/Fonts/STHeiti Light.ttc", 1, FontTweak::default()),
        ],
    ));
    let cjk_semi = load_first_candidate(&with_user(
        &["NotoSansSC-SemiBold.otf", "NotoSansSC-Medium.otf"],
        &[
            ("/System/Library/Fonts/PingFang.ttc", 8, FontTweak::default()),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 2, FontTweak::default()),
            ("/System/Library/Fonts/STHeiti Medium.ttc", 1, FontTweak::default()),
        ],
    ));

    let tabular_mono = load_first_candidate(&with_user(
        &["JetBrainsMono-Regular.ttf"],
        &[
            (
                "/System/Library/Fonts/SFNSMono.ttf",
                0,
                FontTweak {
                    scale: 0.96,
                    ..Default::default()
                },
            ),
            ("/System/Library/Fonts/Menlo.ttc", 0, FontTweak::default()),
        ],
    ));

    let symbols = load_first_candidate(&[FontCandidate {
        path: PathBuf::from("/System/Library/Fonts/Apple Symbols.ttf"),
        index: 0,
        tweak: FontTweak::default(),
    }]);

    let mut insert = |key: &str, fd: Option<FontData>| -> bool {
        if let Some(data) = fd {
            fonts.font_data.insert(key.to_owned(), Arc::new(data));
            true
        } else {
            false
        }
    };

    let has_lat_reg = insert("latin_reg", latin_reg);
    let has_lat_semi = insert("latin_semi", latin_semi);
    let has_cjk_reg = insert("cjk_reg", cjk_reg);
    let has_cjk_semi = insert("cjk_semi", cjk_semi);
    let has_mono = insert("tabular_mono", tabular_mono);
    let has_symbols = insert("apple_symbols", symbols);

    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let mut prop = Vec::new();
    if has_lat_reg {
        prop.push("latin_reg".to_owned());
    }
    if has_cjk_reg {
        prop.push("cjk_reg".to_owned());
    }
    if has_symbols {
        prop.push("apple_symbols".to_owned());
    }
    prop.extend(default_prop.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop);

    let mut head = Vec::new();
    if has_lat_semi {
        head.push("latin_semi".to_owned());
    } else if has_lat_reg {
        head.push("latin_reg".to_owned());
    }
    if has_cjk_semi {
        head.push("cjk_semi".to_owned());
    } else if has_cjk_reg {
        head.push("cjk_reg".to_owned());
    }
    if has_symbols {
        head.push("apple_symbols".to_owned());
    }
    head.extend(default_prop.iter().cloned());
    fonts.families.insert(heading_family(), head);

    let mut num = Vec::new();
    if has_mono {
        num.push("tabular_mono".to_owned());
    }
    if has_cjk_reg {
        num.push("cjk_reg".to_owned());
    }
    if has_symbols {
        num.push("apple_symbols".to_owned());
    }
    num.extend(default_mono.iter().cloned());
    fonts.families.insert(numeric_family(), num.clone());
    fonts.families.insert(FontFamily::Monospace, num);

    fonts
}

/// Load native macOS Sans + CJK + Tabular Mono fonts on a background thread and swap them in.
pub fn install_cjk_font(ctx: &egui::Context, project_root: PathBuf) -> Arc<AtomicBool> {
    let ready = Arc::new(AtomicBool::new(false));
    let ready_bg = Arc::clone(&ready);
    let ctx = ctx.clone();
    thread::spawn(move || {
        let fonts = build_terminal_fonts(&project_root);
        ctx.set_fonts(fonts);
        ready_bg.store(true, Ordering::SeqCst);
        ctx.request_repaint();
    });
    ready
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_fonts_register_all_named_families() {
        let fonts = build_terminal_fonts(Path::new("."));
        assert!(fonts.families.contains_key(&heading_family()));
        assert!(fonts.families.contains_key(&numeric_family()));
        assert!(!fonts.families[&heading_family()].is_empty());
        assert!(!fonts.families[&numeric_family()].is_empty());
    }

    #[test]
    fn light_comic_surfaces_maintain_clean_paper_hierarchy_and_ink_contrast() {
        let luma = |c: Color32| {
            (77u32 * c.r() as u32 + 150u32 * c.g() as u32 + 29u32 * c.b() as u32) >> 8
        };
        // Dark cinema stage stays deep; paper surfaces ascend cleanly to panel white
        assert!(luma(BG_VIEWPORT) < 55);
        assert!(luma(BG_CHROME) < luma(BG_CANVAS));
        assert!(luma(BG_CANVAS) < luma(BG_SURFACE));
        assert!(luma(BG_SURFACE) >= 250);
        // Primary espresso ink provides strong dark-on-light readability
        assert!(luma(TEXT_PRIMARY) < 55);
        assert!(luma(TEXT_SECONDARY) < 115);
    }
}
