pub mod battle_vision;
pub mod buff_icons;
pub mod card_faces;
pub mod cardstrip;
pub mod class_icon;
pub mod portraits;
pub mod probes;
pub mod screens;
pub mod template;
pub mod tutorial;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::RgbImage;

pub use battle_vision::{
    BattleHudSnapshot, CARD_PORTRAIT_DIM, SKILL_ICON_CENTERS, capture_field_servant_portraits,
    capture_skill_patch, cluster_card_portraits, has_similar_field_portraits,
    match_card_groups_to_slots, match_card_groups_to_slots_with_support, skill_patch_diff,
};
pub use buff_icons::{BuffIconBank, BuffIconFlags, BuffIconKind};
pub use portraits::PortraitBank;
pub use probes::{CLOSE_PROBES, PROBES, Probe, probe_by_name};
pub use screens::{SCREEN_PRIORITY, Screen, UNIMPLEMENTED};
pub use template::{DEFAULT_THRESHOLD, Hit, Rect, Template, load_templates, match_template};
pub use tutorial::{
    ArrowDir, TutorialSpotlight, detect_tutorial_spotlight, detect_tutorial_spotlights,
    measure_dark_mask,
};

/// Priority-short-circuit screen classifier backed by a template bank.
pub struct Detect {
    bank: HashMap<String, Template>,
    assets_dir: Option<PathBuf>,
    portraits: OnceLock<PortraitBank>,
    buff_icons: OnceLock<BuffIconBank>,
    next_node_tip: OnceLock<Option<Template>>,
    chapter_next_tip: OnceLock<Option<Template>>,
}

impl Detect {
    pub fn from_dir(assets_dir: &Path) -> Self {
        Self {
            bank: load_templates(assets_dir),
            assets_dir: Some(assets_dir.to_path_buf()),
            portraits: OnceLock::new(),
            buff_icons: OnceLock::new(),
            next_node_tip: OnceLock::new(),
            chapter_next_tip: OnceLock::new(),
        }
    }

    pub fn from_bank(bank: HashMap<String, Template>) -> Self {
        Self {
            bank,
            assets_dir: None,
            portraits: OnceLock::new(),
            buff_icons: OnceLock::new(),
            next_node_tip: OnceLock::new(),
            chapter_next_tip: OnceLock::new(),
        }
    }

    pub fn template_count(&self) -> usize {
        self.bank.len()
    }

    pub fn assets_dir(&self) -> Option<&Path> {
        self.assets_dir.as_deref()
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

    fn buff_bank(&self) -> &BuffIconBank {
        self.buff_icons.get_or_init(|| match &self.assets_dir {
            Some(dir) => BuffIconBank::load_from_assets_dir(dir),
            None => BuffIconBank::empty(),
        })
    }

    /// Detect standardized Atlas buff/debuff icons under enemy slot `pos` (`0..=2`).
    pub fn get_enemy_buff_icons(&self, frame: &RgbImage, pos: usize) -> BuffIconFlags {
        self.buff_bank().detect_enemy_buffs(frame, pos)
    }

    /// Detect standardized Atlas buff/debuff icons above ally slot `pos` (`0..=2`).
    pub fn get_ally_buff_icons(&self, frame: &RgbImage, pos: usize) -> BuffIconFlags {
        self.buff_bank().detect_ally_buffs(frame, pos)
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

    /// Fallback `chapter_next` matcher using the bottom half (golden V-chevron base) of
    /// `chapter_next.png` with a slightly relaxed threshold so glowing/bobbing `下一个` frames
    /// on `Home` still locate the active chapter banner.
    pub fn find_chapter_next_tip(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        let probe = probe_by_name("chapter_next")?;
        let full = self.bank.get(probe.template)?;
        let tip = self
            .chapter_next_tip
            .get_or_init(|| full.crop_bottom_half())
            .as_ref()?;
        let hit = match_template(frame, tip, probe.rect, (probe.threshold + 0.04).min(0.26));
        if hit.found() {
            hit.center.map(|(cx, cy)| (cx, (cy - (full.height as i32) / 4).max(0)))
        } else {
            None
        }
    }

    pub fn find_next_node(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        self.find_next_node_min_x(frame, 0)
    }

    pub fn find_next_node_min_x(&self, frame: &RgbImage, min_x: u32) -> Option<(i32, i32)> {
        let probe = probe_by_name("next_node")?;
        let tmpl = self.bank.get(probe.template)?;
        let mut rect = probe.rect;
        rect.x1 = rect.x1.max(min_x);
        if rect.x2 <= rect.x1 {
            return None;
        }
        let hit = match_template(frame, tmpl, rect, probe.threshold);
        if hit.found() { hit.center } else { None }
    }

    /// Fallback `next_node` matcher using only the bottom half (golden V-tip) of `next_node.png`
    /// so sandstorm/fog overlays obscuring the upper "下一个" text still locate the story arrow.
    pub fn find_next_node_tip_min_x(&self, frame: &RgbImage, min_x: u32) -> Option<(i32, i32)> {
        let probe = probe_by_name("next_node")?;
        let full = self.bank.get(probe.template)?;
        let tip = self
            .next_node_tip
            .get_or_init(|| full.crop_bottom_half())
            .as_ref()?;
        let mut rect = probe.rect;
        rect.x1 = rect.x1.max(min_x);
        if rect.x2 <= rect.x1 {
            return None;
        }
        let hit = match_template(frame, tip, rect, (probe.threshold + 0.02).min(0.32));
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

    /// Detect FGO's standard top-right rotated-diamond `×` close badge used on
    /// tutorial/announcement modals (centered near `(1245, 32)` in 1280×720).
    pub fn find_banner_close(&self, frame: &RgbImage) -> Option<(i32, i32)> {
        find_banner_close(frame)
    }
}

/// Pure-graphic detector for FGO's standard top-right diamond `×` close button
/// (`cx ∈ 1215..=1260, cy ∈ 22..=58` in 1280×720): dark `×` strokes along both
/// diagonals surrounded by bright white triangles in all four cardinal directions.
pub fn find_banner_close(frame: &RgbImage) -> Option<(i32, i32)> {
    let w = frame.width() as i32;
    let h = frame.height() as i32;
    if w < 1280 || h < 720 {
        return None;
    }

    let lum = |x: i32, y: i32| -> u16 {
        let p = frame.get_pixel(x as u32, y as u32).0;
        u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])
    };

    let mut best: Option<(u32, (i32, i32))> = None;
    for cy in 22..=58 {
        for cx in 1215..=1260 {
            if cx - 15 < 0 || cx + 15 >= w || cy - 15 < 0 || cy + 15 >= h {
                continue;
            }
            let mut diag_main = 0u32;
            let mut diag_anti = 0u32;
            for d in -10..=10 {
                if lum(cx + d, cy + d) < 360 {
                    diag_main += 1;
                }
                if lum(cx + d, cy - d) < 360 {
                    diag_anti += 1;
                }
            }
            if diag_main < 18 || diag_anti < 18 {
                continue;
            }

            let mut top = 0u32;
            let mut bot = 0u32;
            let mut left = 0u32;
            let mut right = 0u32;
            for d in 9..=15 {
                if lum(cx, cy - d) > 585 {
                    top += 1;
                }
                if lum(cx, cy + d) > 585 {
                    bot += 1;
                }
                if lum(cx - d, cy) > 585 {
                    left += 1;
                }
                if lum(cx + d, cy) > 585 {
                    right += 1;
                }
            }
            if top < 6 || bot < 6 || left < 6 || right < 6 {
                continue;
            }

            let score = diag_main + diag_anti + (top + bot + left + right) * 2;
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, (cx, cy)));
            }
        }
    }
    best.map(|(_, pos)| pos)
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
        let assets = root.join("assets/cn");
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

    #[test]
    fn banner_close_detects_diamond_x_and_rejects_normal_screens() {
        // Synthetic standard FGO top-right rotated-diamond `×` badge centered at (1245, 32).
        let mut synth = RgbImage::from_pixel(1280, 720, Rgb([40, 50, 70]));
        let (cx, cy) = (1245i32, 32i32);
        for y in (cy - 20)..=(cy + 20) {
            for x in (cx - 20)..=(cx + 20) {
                if (x - cx).abs() + (y - cy).abs() <= 20 {
                    synth.put_pixel(x as u32, y as u32, Rgb([235, 238, 245]));
                }
            }
        }
        for d in -11..=11 {
            for dy in -2..=2 {
                synth.put_pixel((cx + d) as u32, (cy + d + dy) as u32, Rgb([20, 35, 65]));
                synth.put_pixel((cx + d) as u32, (cy - d + dy) as u32, Rgb([20, 35, 65]));
            }
        }
        let hit = find_banner_close(&synth).expect("synthetic diamond X must match");
        assert!((hit.0 - cx).abs() <= 2 && (hit.1 - cy).abs() <= 2, "hit={hit:?}");

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let special = root.join("artifacts/raw/26_banner_special_ascension.png");
        if special.is_file() {
            let raw = image::open(&special).expect("open 26_banner_special_ascension.png").to_rgb8();
            let logical = image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle);
            let s_hit = find_banner_close(&logical).expect("expected diamond X on 26_banner_special_ascension.png");
            assert!((s_hit.0 - 1245).abs() <= 3 && (s_hit.1 - 31).abs() <= 3, "s_hit={s_hit:?}");
        }
        for rel in [
            "artifacts/raw/01_home.png",
            "artifacts/raw/03_map.png",
            "artifacts/raw/05_skip.png",
            "artifacts/raw/07_quest.png",
            "artifacts/raw/08_support.png",
            "artifacts/raw/09_formation.png",
            "artifacts/raw/10_attack.png",
            "artifacts/raw/11_result.png",
            "artifacts/raw/13_master_equip.png",
        ] {
            let p = root.join(rel);
            if p.is_file() {
                let im = image::open(&p).expect("open raw sample").to_rgb8();
                assert_eq!(find_banner_close(&im), None, "false positive on {rel}");
            }
        }
    }

    #[test]
    fn real_support_and_lostbelt_snow_command_classify_correctly() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        if !assets.is_dir() {
            return;
        }
        let detect = Detect::from_dir(&assets);

        let support_sample = root.join("artifacts/raw/08_support.png");
        if support_sample.is_file() {
            let im = image::open(&support_sample).expect("open 08_support.png").to_rgb8();
            assert_eq!(detect.classify(&im), Screen::Support);
        }

        let cmd_sample = root.join("artifacts/regression/1796484661_unknown/frame.png");
        if cmd_sample.is_file() {
            let im = image::open(&cmd_sample)
                .expect("open 1796484661_unknown/frame.png")
                .to_rgb8();
            assert_eq!(detect.classify(&im), Screen::BattleCommand);
        }
    }

    #[test]
    fn masked_chapter_next_matches_all_five_home_crests_and_rejects_non_home() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        if !assets.is_dir() {
            return;
        }
        let detect = Detect::from_dir(&assets);
        let tmpl = detect.template("chapter_next").expect("chapter_next template missing");
        assert!(tmpl.mask.is_some(), "chapter_next must carry a foreground alpha mask");

        let cases = [
            ("artifacts/raw/01_home.png", (768, 621)),
            ("artifacts/raw/02_chapter.png", (768, 277)),
            ("artifacts/raw/32_login_shop_home.png", (1102, 449)),
            ("artifacts/raw/home_grand_duel.png", (1104, 153)),
            ("artifacts/raw/33_home_septem_next.png", (1102, 480)),
        ];
        for (rel, (ex, ey)) in cases {
            let raw = image::open(root.join(rel)).expect(rel).to_rgb8();
            let logical = if raw.dimensions() == (1280, 720) {
                raw
            } else {
                image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle)
            };
            let t0 = std::time::Instant::now();
            let hit = detect.hit(&logical, "chapter_next");
            let dt = t0.elapsed();
            let (cx, cy) = hit.center.expect("missing center");
            assert!(
                hit.found() && (cx - ex).abs() <= 4 && (cy - ey).abs() <= 4,
                "{rel}: score={:.4} thresh={} center=({cx},{cy}) expected=({ex},{ey}) dt={dt:?}",
                hit.score,
                hit.threshold
            );
            eprintln!("chapter_next {rel}: score={:.4} center=({cx},{cy}) dt={dt:?}", hit.score);
        }

        for rel in [
            "artifacts/raw/08_support.png",
            "artifacts/raw/10_attack.png",
            "artifacts/raw/11_result.png",
        ] {
            let raw = image::open(root.join(rel)).expect(rel).to_rgb8();
            let logical = if raw.dimensions() == (1280, 720) {
                raw
            } else {
                image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle)
            };
            let hit = detect.hit(&logical, "chapter_next");
            assert!(
                !hit.found(),
                "false positive on {rel}: score={:.4} center={:?}",
                hit.score,
                hit.center
            );
        }
    }
}
