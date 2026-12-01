pub mod battle_vision;
pub mod cardstrip;
pub mod portraits;
pub mod probes;
pub mod screens;
pub mod template;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::RgbImage;

pub use battle_vision::{
    BattleHudSnapshot, SKILL_ICON_CENTERS, capture_skill_patch, cluster_card_portraits,
    skill_patch_diff,
};
pub use portraits::PortraitBank;
pub use probes::{CLOSE_PROBES, PROBES, Probe, probe_by_name};
pub use screens::{SCREEN_PRIORITY, Screen, UNIMPLEMENTED};
pub use template::{DEFAULT_THRESHOLD, Hit, Rect, Template, load_templates, match_template};

/// Priority-short-circuit screen classifier backed by a template bank.
pub struct Detect {
    bank: HashMap<String, Template>,
    assets_dir: Option<PathBuf>,
    portraits: OnceLock<PortraitBank>,
    next_node_tip: OnceLock<Option<Template>>,
}

impl Detect {
    pub fn from_dir(assets_dir: &Path) -> Self {
        Self {
            bank: load_templates(assets_dir),
            assets_dir: Some(assets_dir.to_path_buf()),
            portraits: OnceLock::new(),
            next_node_tip: OnceLock::new(),
        }
    }

    pub fn from_bank(bank: HashMap<String, Template>) -> Self {
        Self {
            bank,
            assets_dir: None,
            portraits: OnceLock::new(),
            next_node_tip: OnceLock::new(),
        }
    }

    pub fn template_count(&self) -> usize {
        self.bank.len()
    }

    pub fn template(&self, name: &str) -> Option<&Template> {
        self.bank.get(name)
    }

    /// Lazily load and query the local servant portrait bank for field slot `pos` (`0..=2`).
    pub fn get_field_servant(&self, frame: &RgbImage, pos: usize) -> i32 {
        let bank = self.portraits.get_or_init(|| match &self.assets_dir {
            Some(dir) => PortraitBank::load(dir),
            None => PortraitBank::empty(),
        });
        bank.identify_field_servant(frame, pos)
    }

    /// Lazily load and match the field servant's class icon in slot `pos` (`0..=2`).
    pub fn get_field_class(&self, frame: &RgbImage, pos: usize) -> Option<i32> {
        let bank = self.portraits.get_or_init(|| match &self.assets_dir {
            Some(dir) => PortraitBank::load(dir),
            None => PortraitBank::empty(),
        });
        bank.match_field_class(frame, pos)
    }

    pub fn hit(&self, frame: &RgbImage, name: &str) -> Hit {
        let Some(probe) = probe_by_name(name) else {
            return Hit::missing(name, DEFAULT_THRESHOLD);
        };
        let Some(tmpl) = self.bank.get(probe.template) else {
            return Hit::missing(probe.name, probe.threshold);
        };
        match_template(frame, tmpl, probe.rect, probe.threshold)
    }

    /// Classify the frame by `SCREEN_PRIORITY`.
    /// When `full == false`, short-circuits on the first matching screen and skips locators.
    pub fn inspect(&self, frame: &RgbImage, full: bool) -> (Screen, HashMap<&'static str, Hit>) {
        if full {
            let mut hits = HashMap::with_capacity(PROBES.len());
            for probe in PROBES {
                hits.insert(probe.name, self.hit(frame, probe.name));
            }
            for &screen in SCREEN_PRIORITY {
                if screen == Screen::BattleCommand && cardstrip::has_command_cards(frame) {
                    return (Screen::BattleCommand, hits);
                }
                if PROBES
                    .iter()
                    .any(|p| p.screen == Some(screen) && hits.get(p.name).is_some_and(Hit::found))
                {
                    return (screen, hits);
                }
            }
            return (Screen::Unknown, hits);
        }

        self.inspect_allowed(frame, SCREEN_PRIORITY)
    }

    /// Classify the frame by `SCREEN_PRIORITY`, evaluating ONLY screens permitted by the
    /// caller's current FSM state (`allowed`). Prevents cross-phase false positives
    /// (e.g. Support list blue cards can never match `BattleCommand` while in `SelectingSupport`).
    pub fn inspect_allowed(
        &self,
        frame: &RgbImage,
        allowed: &[Screen],
    ) -> (Screen, HashMap<&'static str, Hit>) {
        let mut hits = HashMap::new();
        for &screen in SCREEN_PRIORITY {
            if !allowed.contains(&screen) {
                continue;
            }
            if screen == Screen::BattleCommand && cardstrip::has_command_cards(frame) {
                return (Screen::BattleCommand, hits);
            }
            for probe in PROBES
                .iter()
                .filter(|p| p.screen == Some(screen) && p.validated)
            {
                let h = self.hit(frame, probe.name);
                let found = h.found();
                hits.insert(probe.name, h);
                if found {
                    return (screen, hits);
                }
            }
        }
        (Screen::Unknown, hits)
    }

    pub fn classify(&self, frame: &RgbImage) -> Screen {
        self.inspect(frame, false).0
    }

    /// Diagnostic summary for `UNKNOWN` frames: cardstrip metrics + top 3 closest probe scores.
    pub fn diagnose_unknown(&self, frame: &RgbImage) -> String {
        let diag = cardstrip::diagnose_command_cards(frame);
        let mut scores: Vec<(&'static str, f64, f64)> = PROBES
            .iter()
            .filter(|p| p.validated && p.screen.is_some())
            .filter_map(|p| {
                let h = self.hit(frame, p.name);
                if h.missing { None } else { Some((p.name, h.score, p.threshold)) }
            })
            .collect();
        scores.sort_by(|a, b| a.1.total_cmp(&b.1));
        let top: Vec<String> = scores
            .into_iter()
            .take(3)
            .map(|(n, s, t)| format!("{n}={s:.3}(<{t:.2})"))
            .collect();
        format!(
            "cmd(strip={} dense={}/5 cyan={:.2} col={:?}) top=[{}]",
            diag.has_strip,
            diag.dense_slots,
            diag.back_cyan_frac,
            diag.colors,
            top.join(", ")
        )
    }

    pub fn find_center(&self, frame: &RgbImage, name: &str) -> Option<(i32, i32)> {
        let h = self.hit(frame, name);
        if h.found() { h.center } else { None }
    }

    pub fn find_skip(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_center(frame, "skip")
    }

    pub fn find_confirm(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_center(frame, "confirm_yes")
            .or_else(|| self.find_center(frame, "confirm_exit"))
            .or_else(|| self.find_center(frame, "confirm_close"))
    }

    pub fn find_close(&self, frame: &RgbImage, threshold: Option<f64>) -> Option<(i32, i32)> {
        let mut best: Option<(f64, (i32, i32))> = None;
        for &name in CLOSE_PROBES {
            let h = self.hit(frame, name);
            let Some(center) = h.center else {
                continue;
            };
            let limit = threshold.unwrap_or(h.threshold);
            if h.score >= limit {
                continue;
            }
            if best.is_none_or(|(s, _)| h.score < s) {
                best = Some((h.score, center));
            }
        }
        best.map(|(_, c)| c)
    }

    pub fn find_chapter_next(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_center(frame, "chapter_next")
    }

    pub fn find_next_node(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_center(frame, "next_node")
    }

    /// Fallback `next_node` matcher using only the bottom half (golden V-tip) of `next_node.png`
    /// so sandstorm/fog overlays obscuring the upper "下一个" text still locate the story arrow.
    pub fn find_next_node_tip(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        let probe = probe_by_name("next_node")?;
        let full = self.bank.get(probe.template)?;
        let tip = self
            .next_node_tip
            .get_or_init(|| full.crop_bottom_half())
            .as_ref()?;
        let hit = match_template(frame, tip, probe.rect, (probe.threshold + 0.02).min(0.32));
        if hit.found() {
            hit.center.map(|(cx, cy)| (cx, (cy - (full.height as i32) / 4).max(0)))
        } else {
            None
        }
    }

    pub fn find_quest(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_center(frame, "quest")
    }

    pub fn find_start(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_center(frame, "formation")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn short_circuit_stops_on_ap_empty() {
        let mut bank = HashMap::new();
        let apple_rgb = vec![200u8; 20 * 20 * 3];
        bank.insert("apple".to_string(), Template::from_rgb("apple", 20, 20, apple_rgb));
        let detect = Detect::from_bank(bank);

        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        for y in 20..40 {
            for x in 500..520 {
                frame.put_pixel(x, y, Rgb([200, 200, 200]));
            }
        }
        let (screen, hits) = detect.inspect(&frame, false);
        assert_eq!(screen, Screen::ApEmpty);
        assert!(hits.contains_key("apple"));
        assert!(!hits.contains_key("home"));
        assert!(!hits.contains_key("next_node"));
    }

    #[test]
    fn inspect_allowed_blocks_disallowed_screens() {
        let detect = Detect::from_bank(HashMap::new());
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for slot in 0..5usize {
            let x0 = (55 + 257 * slot) as u32;
            for y in 520..592u32 {
                for x in x0..(x0 + 60) {
                    frame.put_pixel(x, y, Rgb([20, 80, 240]));
                }
            }
        }
        for y in 640..675u32 {
            for x in 1080..1210u32 {
                frame.put_pixel(x, y, Rgb([40, 180, 245]));
            }
        }
        // Allowed when BattleCommand is permitted
        assert_eq!(detect.inspect_allowed(&frame, &[Screen::BattleCommand]).0, Screen::BattleCommand);
        // Blocked when FSM is in SelectingSupport (only Support/Formation/Dialog/ApEmpty allowed)
        assert_eq!(
            detect.inspect_allowed(&frame, &[Screen::Support, Screen::Formation, Screen::Dialog]).0,
            Screen::Unknown
        );
    }

    #[test]
    fn diagnose_unknown_skips_locators_and_masked_next_node_matches_fast() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("fgo/assets/cn");
        let sample = root.join("artifacts/raw/04_new_node.png");
        if !assets.is_dir() || !sample.is_file() {
            return;
        }
        let detect = Detect::from_dir(&assets);
        let frame = image::open(&sample).expect("open 04_new_node.png").to_rgb8();

        let t0 = std::time::Instant::now();
        let diag = detect.diagnose_unknown(&frame);
        let diag_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!diag.contains("next_node="), "diag={diag}");
        assert!(!diag.contains("chapter_next="), "diag={diag}");

        let t1 = std::time::Instant::now();
        let node = detect.find_next_node(&frame);
        let node_ms = t1.elapsed().as_secs_f64() * 1000.0;
        assert!(node.is_some(), "expected next_node hit on 04_new_node.png");
        println!("diag={diag_ms:.1}ms next_node={node_ms:.1}ms pos={node:?}");
    }
}
