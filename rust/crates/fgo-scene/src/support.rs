//! Support selection configuration (JSON-compatible with config/support.json) and OCR trait.

use std::fs;
use std::path::Path;

use image::RgbImage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SupportConfig {
    pub enabled: bool,
    pub class_filter: String,
    pub servant_id: String,
    pub servant_name: String,
    pub servant_names: Vec<String>,
    pub match_mode: String,
    pub min_level: u32,
    pub min_np_level: u32,
    pub skill_min: [u32; 3],
    pub require_stats: bool,
    pub fallback: String,
    pub first_click: (i32, i32),
    pub scroll_start: (i32, i32),
    pub scroll_end: (i32, i32),
    pub scroll_duration_ms: u32,
    pub max_scrolls_per_refresh: u32,
    pub max_list_refresh: u32,
}

impl Default for SupportConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            class_filter: "berserker".to_string(),
            servant_id: "ibuki_douji_berserker".to_string(),
            servant_name: "伊吹童子".to_string(),
            servant_names: vec!["伊吹童子".to_string(), "阿尔托莉雅·卡斯特".to_string()],
            match_mode: "ocr".to_string(),
            min_level: 80,
            min_np_level: 0,
            skill_min: [6, 6, 6],
            require_stats: false,
            fallback: "first".to_string(),
            first_click: (120, 240),
            scroll_start: (467, 547),
            scroll_end: (467, 280),
            scroll_duration_ms: 950,
            max_scrolls_per_refresh: 8,
            max_list_refresh: 3,
        }
    }
}

impl SupportConfig {
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        fs::write(path, body)
    }

    pub fn target_names(&self) -> Vec<&str> {
        if !self.servant_names.is_empty() {
            self.servant_names
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        } else if !self.servant_name.trim().is_empty() {
            vec![self.servant_name.trim()]
        } else {
            Vec::new()
        }
    }

    pub fn stats_ok(
        &self,
        level: Option<u32>,
        np_level: Option<u32>,
        skills: Option<[u32; 3]>,
    ) -> bool {
        if self.min_level > 0 {
            match level {
                None if self.require_stats => return false,
                Some(lv) if lv < self.min_level => return false,
                _ => {}
            }
        }
        if self.min_np_level > 0 {
            match np_level {
                None if self.require_stats => return false,
                Some(np) if np < self.min_np_level => return false,
                _ => {}
            }
        }
        if self.skill_min.iter().any(|&v| v > 0) {
            match skills {
                None if self.require_stats => return false,
                Some(sk) => {
                    for i in 0..3 {
                        if self.skill_min[i] > 0 && sk[i] < self.skill_min[i] {
                            return false;
                        }
                    }
                }
                None => {}
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SupportRow {
    pub anchor_y: i32,
    pub servant_name: String,
    pub level: Option<u32>,
    pub np_level: Option<u32>,
    pub skills: Option<[u32; 3]>,
    pub click: (i32, i32),
}

/// Pluggable OCR backend (macOS Vision or ONNX PaddleOCR) for support rows.
pub trait SupportOcr: Send {
    fn read_rows(&mut self, frame: &RgbImage) -> Vec<SupportRow>;
}

/// Verified 1280×720 logical position of the "列表更新" (Refresh List) button on FGO CN Support screen.
pub const SUPPORT_REFRESH_POS: (i32, i32) = (932, 128);

/// Verified 1280×720 logical coordinates of the 11 top class-filter diamond tabs on FGO CN Support screen.
pub fn support_class_tab_pos(class_filter: &str) -> Option<(i32, i32)> {
    match class_filter.trim().to_ascii_lowercase().as_str() {
        "recommend" => Some((90, 128)),
        "all" => Some((150, 128)),
        "saber" => Some((211, 128)),
        "archer" => Some((272, 128)),
        "lancer" => Some((333, 128)),
        "rider" => Some((394, 128)),
        "caster" => Some((455, 128)),
        "assassin" => Some((515, 128)),
        "berserker" => Some((576, 128)),
        "extra" => Some((637, 128)),
        "mix" => Some((698, 128)),
        _ => None,
    }
}

/// Detect whether the configured class-filter diamond tab currently shows FGO's active cyan/blue
/// selection glow. Sampling only the lower half (`y in [cy..cy+31]`) cleanly avoids class-advantage
/// arrows placed at the top-left of unselected tabs (measured on CN 1280×720: active ≈ 217px,
/// inactive = 0px).
pub fn is_support_class_selected(frame: &RgbImage, class_filter: &str) -> bool {
    let Some((cx, cy)) = support_class_tab_pos(class_filter) else {
        return true;
    };
    let (w, h) = frame.dimensions();
    let x0 = (cx - 28).max(0) as u32;
    let x1 = ((cx + 29) as u32).min(w);
    let y0 = cy.max(0) as u32;
    let y1 = ((cy + 31) as u32).min(h);

    let mut cyan_px = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let [r, g, b] = frame.get_pixel(x, y).0;
            if b > 160 && g > 105 && b.saturating_sub(r) > 40 {
                cyan_px += 1;
            }
        }
    }
    cyan_px >= 25
}

pub fn normalize_servant_name(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '·' | '・' | '。' | '.' | '-' | '—' | '_' | '\'' | '"' | '“' | '”'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn servant_name_matches(got: &str, want: &str) -> bool {
    let a = normalize_servant_name(got);
    let b = normalize_servant_name(want);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.contains(&b) || (b.contains(&a) && a.chars().count() + 1 >= b.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn fuzzy_name_and_stats_filter() {
        assert!(servant_name_matches("阿尔托莉雅。卡斯特", "阿尔托莉雅·卡斯特"));
        assert!(!servant_name_matches("罗宾汉", "伊吹童子"));

        let cfg = SupportConfig {
            min_level: 100,
            min_np_level: 4,
            skill_min: [10, 10, 10],
            require_stats: true,
            ..Default::default()
        };
        assert!(cfg.stats_ok(Some(110), Some(5), Some([10, 10, 10])));
        assert!(!cfg.stats_ok(Some(120), Some(3), Some([10, 10, 10])));
        assert!(!cfg.stats_ok(None, Some(5), Some([10, 10, 10])));
    }

    #[test]
    fn class_tabs_are_monotonic_and_in_bounds() {
        let tabs = ["recommend", "all", "saber", "archer", "lancer", "rider", "caster", "assassin", "berserker", "extra", "mix"];
        let mut prev_x = 0;
        for t in tabs {
            let (x, y) = support_class_tab_pos(t).expect(t);
            assert!(x > prev_x && x < 1280 && y == 128);
            prev_x = x;
        }
    }

    #[test]
    fn detects_active_support_class_cyan_glow() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([30, 35, 50]));
        assert!(!is_support_class_selected(&frame, "berserker"));

        // Paint cyan highlight along the lower diamond border of berserker (cx=576, cy=128).
        for y in 132..152u32 {
            for x in 566..586u32 {
                frame.put_pixel(x, y, Rgb([70, 195, 250]));
            }
        }
        assert!(is_support_class_selected(&frame, "berserker"));
        assert!(!is_support_class_selected(&frame, "assassin"));
    }
}
