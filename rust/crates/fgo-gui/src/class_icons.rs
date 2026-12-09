//! 9 bespoke SVG-path FGO class crests, rarity/class filter enums, and minted antique
//! class-emblem medallions rendered natively via `egui::Painter` at full Retina vector precision.

use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, pos2};

use crate::theme::{BRONZE_CORE, alpha};

// ---------------------------------------------------------------------------
// Tier-1 Rarity Filter (全部 / ★5 / ★4 / ★3 / ★1-2)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RarityFilter {
    #[default]
    All,
    Star5,
    Star4,
    Star3,
    Star1To2,
}

impl RarityFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Star5,
        Self::Star4,
        Self::Star3,
        Self::Star1To2,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Star5 => "★5",
            Self::Star4 => "★4",
            Self::Star3 => "★3",
            Self::Star1To2 => "★1-2",
        }
    }

    pub const fn matches(self, rarity: u8) -> bool {
        match self {
            Self::All => true,
            Self::Star5 => rarity == 5,
            Self::Star4 => rarity == 4,
            Self::Star3 => rarity == 3,
            Self::Star1To2 => rarity <= 2,
        }
    }
}

// ---------------------------------------------------------------------------
// Tier-2 9-Class Filter (全部 / 剑 / 弓 / 枪 / 骑 / 术 / 杀 / 狂 / 特殊)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClassFilter {
    #[default]
    All,
    Saber,
    Archer,
    Lancer,
    Rider,
    Caster,
    Assassin,
    Berserker,
    Extra,
}

impl ClassFilter {
    pub const ALL: [Self; 9] = [
        Self::All,
        Self::Saber,
        Self::Archer,
        Self::Lancer,
        Self::Rider,
        Self::Caster,
        Self::Assassin,
        Self::Berserker,
        Self::Extra,
    ];

    pub const fn short_cn(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Saber => "剑",
            Self::Archer => "弓",
            Self::Lancer => "枪",
            Self::Rider => "骑",
            Self::Caster => "术",
            Self::Assassin => "杀",
            Self::Berserker => "狂",
            Self::Extra => "特殊",
        }
    }

    pub const fn title_en(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::Saber => "SABER",
            Self::Archer => "ARCHER",
            Self::Lancer => "LANCER",
            Self::Rider => "RIDER",
            Self::Caster => "CASTER",
            Self::Assassin => "ASSASSIN",
            Self::Berserker => "BERSERKER",
            Self::Extra => "EXTRA",
        }
    }

    /// Map an Atlas `class_name` (or CN class label) into its canonical 8-class bucket.
    pub fn from_class_name(class_name: &str) -> Self {
        match class_name.trim().to_ascii_lowercase().as_str() {
            "saber" | "剑士" => Self::Saber,
            "archer" | "弓兵" => Self::Archer,
            "lancer" | "枪兵" => Self::Lancer,
            "rider" | "骑兵" => Self::Rider,
            "caster" | "魔术师" => Self::Caster,
            "assassin" | "暗匿者" => Self::Assassin,
            "berserker" | "狂战士" => Self::Berserker,
            "" => Self::All,
            // shielder, ruler, avenger, moonCancer, alterEgo, foreigner, pretender, beast, ...
            _ => Self::Extra,
        }
    }

    pub fn matches(self, class_name: &str) -> bool {
        match self {
            Self::All => true,
            other => Self::from_class_name(class_name) == other,
        }
    }
}

// ---------------------------------------------------------------------------
// Minimal Zero-Dependency SVG Path Tessellator (viewBox 0 0 24 24)
// Supports M, L, Q, C, Z absolute commands.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SvgSubpath {
    points: Vec<[f32; 2]>,
    closed: bool,
}

fn tokenize_svg_path(d: &str) -> Vec<&str> {
    d.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_svg_subpaths(d: &str) -> Vec<SvgSubpath> {
    let tokens = tokenize_svg_path(d);
    let mut subpaths: Vec<SvgSubpath> = Vec::new();
    let mut cur_pts: Vec<[f32; 2]> = Vec::new();
    let mut cur = [0.0f32, 0.0f32];
    let mut i = 0usize;

    let read_pair = |tokens: &[&str], idx: &mut usize| -> Option<[f32; 2]> {
        if *idx + 1 >= tokens.len() {
            return None;
        }
        let x: f32 = tokens[*idx].parse().ok()?;
        let y: f32 = tokens[*idx + 1].parse().ok()?;
        *idx += 2;
        Some([x, y])
    };

    while i < tokens.len() {
        let tok = tokens[i];
        match tok {
            "M" => {
                i += 1;
                if !cur_pts.is_empty() {
                    subpaths.push(SvgSubpath {
                        points: std::mem::take(&mut cur_pts),
                        closed: false,
                    });
                }
                if let Some(p) = read_pair(&tokens, &mut i) {
                    cur = p;
                    cur_pts.push(p);
                }
            }
            "L" => {
                i += 1;
                if let Some(p) = read_pair(&tokens, &mut i) {
                    cur = p;
                    cur_pts.push(p);
                }
            }
            "Q" => {
                i += 1;
                if let (Some(ctrl), Some(end)) = (read_pair(&tokens, &mut i), read_pair(&tokens, &mut i)) {
                    let p0 = cur;
                    let steps = 10;
                    for s in 1..=steps {
                        let t = s as f32 / steps as f32;
                        let u = 1.0 - t;
                        let x = u * u * p0[0] + 2.0 * u * t * ctrl[0] + t * t * end[0];
                        let y = u * u * p0[1] + 2.0 * u * t * ctrl[1] + t * t * end[1];
                        cur_pts.push([x, y]);
                    }
                    cur = end;
                }
            }
            "C" => {
                i += 1;
                if let (Some(c1), Some(c2), Some(end)) = (
                    read_pair(&tokens, &mut i),
                    read_pair(&tokens, &mut i),
                    read_pair(&tokens, &mut i),
                ) {
                    let p0 = cur;
                    let steps = 12;
                    for s in 1..=steps {
                        let t = s as f32 / steps as f32;
                        let u = 1.0 - t;
                        let x = u * u * u * p0[0]
                            + 3.0 * u * u * t * c1[0]
                            + 3.0 * u * t * t * c2[0]
                            + t * t * t * end[0];
                        let y = u * u * u * p0[1]
                            + 3.0 * u * u * t * c1[1]
                            + 3.0 * u * t * t * c2[1]
                            + t * t * t * end[1];
                        cur_pts.push([x, y]);
                    }
                    cur = end;
                }
            }
            "Z" => {
                i += 1;
                if !cur_pts.is_empty() {
                    subpaths.push(SvgSubpath {
                        points: std::mem::take(&mut cur_pts),
                        closed: true,
                    });
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    if !cur_pts.is_empty() {
        subpaths.push(SvgSubpath {
            points: cur_pts,
            closed: false,
        });
    }
    subpaths
}

#[derive(Clone, Copy)]
struct SvgLayer {
    path: &'static str,
    fill_alpha: u8,
    stroke_scale: f32,
}

#[derive(Clone, Copy)]
struct SvgCircle {
    cx: f32,
    cy: f32,
    r: f32,
    fill_alpha: u8,
    stroke_scale: f32,
}

struct ClassSvgSpec {
    layers: &'static [SvgLayer],
    circles: &'static [SvgCircle],
}

// 1. ALL — 8-Pointed Atlas Astrolabe Star
const ALL_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Vertical & horizontal convex astral diamonds
        SvgLayer {
            path: "M 12 2.2 L 13.8 12 L 12 21.8 L 10.2 12 Z M 2.2 12 L 12 10.2 L 21.8 12 L 12 13.8 Z",
            fill_alpha: 54,
            stroke_scale: 0.92,
        },
        // Secondary diagonal astral needles
        SvgLayer {
            path: "M 6.5 6.5 L 17.5 17.5 M 17.5 6.5 L 6.5 17.5",
            fill_alpha: 0,
            stroke_scale: 0.72,
        },
    ],
    circles: &[
        SvgCircle { cx: 12.0, cy: 12.0, r: 7.4, fill_alpha: 0, stroke_scale: 0.75 },
        SvgCircle { cx: 12.0, cy: 12.0, r: 1.6, fill_alpha: 220, stroke_scale: 0.0 },
    ],
};

// 2. SABER — Noble Broadsword (Excalibur silhouette)
const SABER_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Tapered double-edged blade (convex pentagon)
        SvgLayer {
            path: "M 12 2.2 L 14.3 5.8 L 13.8 16.0 L 10.2 16.0 L 9.7 5.8 Z",
            fill_alpha: 42,
            stroke_scale: 1.0,
        },
        // Central fuller groove
        SvgLayer {
            path: "M 12 5.2 L 12 15.6",
            fill_alpha: 0,
            stroke_scale: 0.75,
        },
        // Flared heraldic crossguard (clean curved double bar)
        SvgLayer {
            path: "M 5.8 15.2 Q 12 17.5 18.2 15.2 M 6.6 16.7 Q 12 18.5 17.4 16.7",
            fill_alpha: 0,
            stroke_scale: 1.12,
        },
        // Hilt & diamond pommel
        SvgLayer {
            path: "M 12 17.4 L 12 20.4 M 12 20.0 L 13.5 21.4 L 12 22.5 L 10.5 21.4 Z",
            fill_alpha: 75,
            stroke_scale: 1.0,
        },
    ],
    circles: &[],
};

// 3. ARCHER — Recurve War Bow & Nocked Arrow
const ARCHER_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Double-curved recurve bow stave
        SvgLayer {
            path: "M 5.4 7.0 C 8.5 3.6 13.8 4.4 15.6 8.4 C 17.4 12.4 19.2 15.5 16.8 18.8",
            fill_alpha: 0,
            stroke_scale: 1.25,
        },
        // Taut bowstring
        SvgLayer {
            path: "M 5.6 7.2 L 7.8 16.0 L 16.6 18.6",
            fill_alpha: 0,
            stroke_scale: 0.75,
        },
        // Diagonal arrow shaft
        SvgLayer {
            path: "M 4.4 19.6 L 18.6 5.4",
            fill_alpha: 0,
            stroke_scale: 1.05,
        },
        // Broadhead arrow point (convex triangle)
        SvgLayer {
            path: "M 19.8 4.2 L 15.2 5.4 L 18.6 8.8 Z",
            fill_alpha: 135,
            stroke_scale: 0.85,
        },
        // Fletching feathers
        SvgLayer {
            path: "M 4.4 19.6 L 4.6 16.6 M 4.4 19.6 L 7.4 19.4 M 6.4 17.6 L 6.6 15.2 M 6.4 17.6 L 8.8 17.4",
            fill_alpha: 0,
            stroke_scale: 0.8,
        },
    ],
    circles: &[],
};

// 4. LANCER — Twin-Barbed Spear (Gae Bolg / Knight's Lance)
const LANCER_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Elongated diamond spearhead (convex)
        SvgLayer {
            path: "M 12 2.0 L 14.4 7.4 L 12 10.6 L 9.6 7.4 Z",
            fill_alpha: 62,
            stroke_scale: 1.0,
        },
        // Swept twin side-barbs (two separate convex triangles)
        SvgLayer {
            path: "M 12 9.8 L 17.4 11.8 L 15.2 13.0 Z M 12 9.8 L 6.6 11.8 L 8.8 13.0 Z",
            fill_alpha: 52,
            stroke_scale: 0.88,
        },
        // Lance shaft & butt collar
        SvgLayer {
            path: "M 12 6.0 L 12 21.8 M 10.2 18.8 L 13.8 18.8",
            fill_alpha: 0,
            stroke_scale: 1.05,
        },
    ],
    circles: &[],
};

// 5. RIDER — Winged Chariot Wheel
const RIDER_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Wheel spokes
        SvgLayer {
            path: "M 9.6 10.4 L 9.6 19.8 M 4.9 15.1 L 14.3 15.1 M 6.3 11.8 L 12.9 18.4 M 12.9 11.8 L 6.3 18.4",
            fill_alpha: 0,
            stroke_scale: 0.72,
        },
        // Sweeping triple-feather chariot wing
        SvgLayer {
            path: "M 11.4 12.4 C 13.4 8.2 16.8 5.2 21.0 3.8 C 19.4 7.0 17.2 8.8 14.4 10.2 M 13.0 13.6 C 15.8 11.0 18.2 9.4 20.6 8.4 M 13.8 15.4 C 16.2 14.2 18.0 13.2 19.4 12.4",
            fill_alpha: 0,
            stroke_scale: 1.08,
        },
    ],
    circles: &[
        SvgCircle { cx: 9.6, cy: 15.1, r: 4.8, fill_alpha: 24, stroke_scale: 1.15 },
        SvgCircle { cx: 9.6, cy: 15.1, r: 1.5, fill_alpha: 150, stroke_scale: 0.0 },
    ],
};

// 6. CASTER — Arcane Crescent & Star Staff
const CASTER_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Ornate double-line crescent cradle (stroke-only so inner arch stays crisp)
        SvgLayer {
            path: "M 6.8 5.4 C 5.6 9.6 8.2 12.6 12.0 12.6 C 15.8 12.6 18.4 9.6 17.2 5.4 M 7.8 6.4 C 7.4 9.2 9.4 10.8 12.0 10.8 C 14.6 10.8 16.6 9.2 16.2 6.4",
            fill_alpha: 0,
            stroke_scale: 1.15,
        },
        // Floating 4-pointed arcane star (two convex diamonds)
        SvgLayer {
            path: "M 12 2.6 L 13.1 6.2 L 12 9.8 L 10.9 6.2 Z M 8.4 6.2 L 12 5.1 L 15.6 6.2 L 12 7.3 Z",
            fill_alpha: 115,
            stroke_scale: 0.65,
        },
        // Staff shaft & collar ornament
        SvgLayer {
            path: "M 12 12.6 L 12 21.8 M 9.4 14.8 L 14.6 14.8 M 10.2 16.6 L 13.8 16.6",
            fill_alpha: 0,
            stroke_scale: 1.05,
        },
    ],
    circles: &[],
};

// 7. ASSASSIN — Veiled Skull-Mask & Twin Daggers
const ASSASSIN_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Pointed cowl & tapered bone mask silhouette (convex)
        SvgLayer {
            path: "M 12 2.6 C 16.8 4.4 18.2 8.4 17.2 12.8 L 14.8 16.8 L 12 18.4 L 9.2 16.8 L 6.8 12.8 C 5.8 8.4 7.2 4.4 12 2.6 Z",
            fill_alpha: 34,
            stroke_scale: 1.05,
        },
        // Piercing angled eye slits (convex triangles)
        SvgLayer {
            path: "M 8.4 9.6 L 11.0 10.9 L 8.9 11.5 Z M 15.6 9.6 L 13.0 10.9 L 15.1 11.5 Z",
            fill_alpha: 195,
            stroke_scale: 0.55,
        },
        // Crossed twin curved daggers beneath the mask
        SvgLayer {
            path: "M 5.2 21.4 L 12.0 16.2 L 18.8 21.4 M 10.4 13.8 L 12.0 15.6 L 13.6 13.8",
            fill_alpha: 0,
            stroke_scale: 0.92,
        },
    ],
    circles: &[],
};

// 8. BERSERKER — Horned War Helm & Jagged Visor
const BERSERKER_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Sweeping battle horns (crisp double-edge strokes)
        SvgLayer {
            path: "M 4.4 4.0 C 4.2 8.6 6.4 11.2 8.8 11.6 M 4.4 4.0 C 6.4 7.0 8.6 7.8 12.0 7.0 M 19.6 4.0 C 19.8 8.6 17.6 11.2 15.2 11.6 M 19.6 4.0 C 17.6 7.0 15.4 7.8 12.0 7.0",
            fill_alpha: 0,
            stroke_scale: 1.18,
        },
        // Heavy angular faceguard (convex)
        SvgLayer {
            path: "M 7.4 11.2 L 16.6 11.2 L 15.8 18.4 L 12 21.4 L 8.2 18.4 Z",
            fill_alpha: 38,
            stroke_scale: 1.05,
        },
        // Fierce T-visor & fangs
        SvgLayer {
            path: "M 8.6 13.6 L 15.4 13.6 M 12 13.6 L 12 19.6 M 9.8 16.4 L 10.6 17.8 M 14.2 16.4 L 13.4 17.8",
            fill_alpha: 0,
            stroke_scale: 0.92,
        },
    ],
    circles: &[],
};

// 9. EXTRA — Ruler's Celestial Scales & Astral Crown
const EXTRA_SPEC: ClassSvgSpec = ClassSvgSpec {
    layers: &[
        // Central pillar & base
        SvgLayer {
            path: "M 12 5.4 L 12 20.6 M 8.0 20.6 L 16.0 20.6 M 9.6 19.0 L 14.4 19.0",
            fill_alpha: 0,
            stroke_scale: 1.05,
        },
        // Balance beam
        SvgLayer {
            path: "M 4.4 9.0 Q 12 7.2 19.6 9.0",
            fill_alpha: 0,
            stroke_scale: 1.05,
        },
        // Left suspended scale pan
        SvgLayer {
            path: "M 5.4 9.0 L 3.4 14.4 L 7.4 14.4 Z M 3.0 14.4 Q 5.4 16.8 7.8 14.4 Z",
            fill_alpha: 46,
            stroke_scale: 0.85,
        },
        // Right suspended scale pan
        SvgLayer {
            path: "M 18.6 9.0 L 16.6 14.4 L 20.6 14.4 Z M 16.2 14.4 Q 18.6 16.8 21.0 14.4 Z",
            fill_alpha: 46,
            stroke_scale: 0.85,
        },
        // Crown diamond star
        SvgLayer {
            path: "M 12 2.2 L 13.3 4.0 L 12 5.8 L 10.7 4.0 Z",
            fill_alpha: 150,
            stroke_scale: 0.75,
        },
    ],
    circles: &[],
};

fn spec_for_class(class: ClassFilter) -> &'static ClassSvgSpec {
    match class {
        ClassFilter::All => &ALL_SPEC,
        ClassFilter::Saber => &SABER_SPEC,
        ClassFilter::Archer => &ARCHER_SPEC,
        ClassFilter::Lancer => &LANCER_SPEC,
        ClassFilter::Rider => &RIDER_SPEC,
        ClassFilter::Caster => &CASTER_SPEC,
        ClassFilter::Assassin => &ASSASSIN_SPEC,
        ClassFilter::Berserker => &BERSERKER_SPEC,
        ClassFilter::Extra => &EXTRA_SPEC,
    }
}

/// Paint one of the 9 crisp SVG vector class crests inside `rect`.
pub fn paint_class_svg(painter: &egui::Painter, rect: Rect, class: ClassFilter, color: Color32) {
    let spec = spec_for_class(class);
    let side = rect.width().min(rect.height());
    let origin = pos2(rect.center().x - side * 0.5, rect.center().y - side * 0.5);
    let scale = side / 24.0;
    let base_stroke = (side * 0.068).clamp(1.05, 1.9);

    let map_pt = |p: [f32; 2]| -> Pos2 { pos2(origin.x + p[0] * scale, origin.y + p[1] * scale) };

    for layer in spec.layers {
        let subpaths = parse_svg_subpaths(layer.path);
        for sp in subpaths {
            if sp.points.len() < 2 {
                continue;
            }
            let pts: Vec<Pos2> = sp.points.iter().copied().map(map_pt).collect();
            let stroke = if layer.stroke_scale > 0.0 {
                Stroke::new((base_stroke * layer.stroke_scale).max(0.85), color)
            } else {
                Stroke::NONE
            };
            if sp.closed {
                if layer.fill_alpha > 0 {
                    let fill = alpha(color, layer.fill_alpha);
                    painter.add(Shape::convex_polygon(pts.clone(), fill, Stroke::NONE));
                }
                if stroke.width > 0.0 {
                    painter.add(Shape::closed_line(pts, stroke));
                }
            } else if stroke.width > 0.0 {
                painter.add(Shape::line(pts, stroke));
            }
        }
    }

    for c in spec.circles {
        let center = map_pt([c.cx, c.cy]);
        let radius = c.r * scale;
        if c.fill_alpha > 0 {
            painter.circle_filled(center, radius, alpha(color, c.fill_alpha));
        }
        if c.stroke_scale > 0.0 {
            painter.circle_stroke(
                center,
                radius,
                Stroke::new((base_stroke * c.stroke_scale).max(0.85), color),
            );
        }
    }
}

/// Paint a minted antique coin medallion (`职阶徽章头像`) tinted subtly by servant rarity.
pub fn paint_class_medallion(
    painter: &egui::Painter,
    rect: Rect,
    class_name: &str,
    rarity: u8,
    selected: bool,
) {
    let center = rect.center();
    let r = (rect.width().min(rect.height()) * 0.5).max(8.0);
    let class = ClassFilter::from_class_name(class_name);

    let (rim, fill, ink) = match rarity {
        5 => (
            if selected { BRONZE_CORE } else { Color32::from_rgb(229, 169, 59) },
            Color32::from_rgb(31, 36, 48),
            Color32::from_rgb(229, 169, 59),
        ),
        4 => (
            if selected { BRONZE_CORE } else { Color32::from_rgb(148, 163, 184) },
            Color32::from_rgb(24, 33, 48),
            Color32::from_rgb(203, 213, 225),
        ),
        3 => (
            if selected { BRONZE_CORE } else { Color32::from_rgb(100, 116, 139) },
            Color32::from_rgb(20, 28, 40),
            Color32::from_rgb(148, 163, 184),
        ),
        _ => (
            if selected { BRONZE_CORE } else { Color32::from_rgb(156, 120, 92) },
            Color32::from_rgb(24, 28, 38),
            Color32::from_rgb(184, 146, 116),
        ),
    };

    painter.circle_filled(center, r, fill);
    painter.circle_stroke(center, r, Stroke::new(if selected { 1.35_f32 } else { 1.0_f32 }, rim));
    painter.circle_stroke(center, (r - 2.6).max(4.0), Stroke::new(0.7_f32, alpha(rim, 95)));

    let icon_rect = Rect::from_center_size(center, egui::vec2(r * 1.24, r * 1.24));
    paint_class_svg(painter, icon_rect, class, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rarity_filter_covers_all_five_tiers() {
        for r in 1..=5 {
            assert!(RarityFilter::All.matches(r));
        }
        assert!(RarityFilter::Star5.matches(5));
        assert!(!RarityFilter::Star5.matches(4));
        assert!(RarityFilter::Star4.matches(4));
        assert!(!RarityFilter::Star4.matches(5));
        assert!(RarityFilter::Star3.matches(3));
        assert!(!RarityFilter::Star3.matches(2));
        assert!(RarityFilter::Star1To2.matches(1));
        assert!(RarityFilter::Star1To2.matches(2));
        assert!(!RarityFilter::Star1To2.matches(3));
    }

    #[test]
    fn class_filter_maps_standard_and_all_extra_classes() {
        assert_eq!(ClassFilter::from_class_name("saber"), ClassFilter::Saber);
        assert_eq!(ClassFilter::from_class_name("archer"), ClassFilter::Archer);
        assert_eq!(ClassFilter::from_class_name("lancer"), ClassFilter::Lancer);
        assert_eq!(ClassFilter::from_class_name("rider"), ClassFilter::Rider);
        assert_eq!(ClassFilter::from_class_name("caster"), ClassFilter::Caster);
        assert_eq!(ClassFilter::from_class_name("assassin"), ClassFilter::Assassin);
        assert_eq!(ClassFilter::from_class_name("berserker"), ClassFilter::Berserker);

        for extra in [
            "shielder",
            "ruler",
            "avenger",
            "moonCancer",
            "alterEgo",
            "foreigner",
            "pretender",
            "beast",
            "beastEresh",
            "unBeastOlgaMarie",
        ] {
            assert_eq!(
                ClassFilter::from_class_name(extra),
                ClassFilter::Extra,
                "{extra} should map to Extra"
            );
            assert!(ClassFilter::Extra.matches(extra));
            assert!(ClassFilter::All.matches(extra));
            assert!(!ClassFilter::Caster.matches(extra));
        }
    }

    #[test]
    fn all_nine_class_svg_specs_parse_within_viewbox() {
        for cls in ClassFilter::ALL {
            let spec = spec_for_class(cls);
            assert!(
                !spec.layers.is_empty() || !spec.circles.is_empty(),
                "class {cls:?} must have vector geometry"
            );
            for layer in spec.layers {
                let subs = parse_svg_subpaths(layer.path);
                assert!(!subs.is_empty(), "empty parsed path for {cls:?}");
                for sp in subs {
                    assert!(sp.points.len() >= 2);
                    for [x, y] in sp.points {
                        assert!((0.0..=24.0).contains(&x), "{cls:?} x={x} out of viewBox");
                        assert!((0.0..=24.0).contains(&y), "{cls:?} y={y} out of viewBox");
                    }
                }
            }
        }
    }
}
