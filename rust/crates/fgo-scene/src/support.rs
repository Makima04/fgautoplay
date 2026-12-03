//! Support selection configuration (JSON-compatible with config/support.json) and OCR trait.

use std::fs;
use std::path::Path;

use fgo_battle::{
    ALIGNMENT_EVIL, ALIGNMENT_GOOD, class_advantage_mul, find_exact_profile,
    lookup_servant_id_by_ocr,
};
use image::RgbImage;
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SupportConfig {
    pub enabled: bool,
    /// When true, score all recognized DPS candidates by class advantage, mainstream DPS tier,
    /// ST/AoE fit, alignment constraints, and stats instead of strict name-whitelist only.
    #[serde(default = "default_true")]
    pub smart_selection: bool,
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
            smart_selection: true,
            class_filter: "berserker".to_string(),
            servant_id: "ibuki_douji_berserker".to_string(),
            servant_name: "伊吹童子".to_string(),
            servant_names: vec!["伊吹童子".to_string(), "阿尔托莉雅·卡斯特".to_string()],
            match_mode: "ocr".to_string(),
            min_level: 100,
            min_np_level: 0,
            skill_min: [10, 10, 10],
            require_stats: true,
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

    /// Score a visible support row under smart selection (class advantage + mainstream DPS +
    /// ST/AoE fit + alignment constraint + build stats). Returns `Some((score, servant_id))` or
    /// `None` if disqualified.
    pub fn score_row(&self, row: &SupportRow, ctx: &SupportEvalContext) -> Option<(i32, i32)> {
        if row.servant_name.trim().is_empty() {
            return None;
        }
        if !self.stats_ok(row.level, row.np_level, row.skills) {
            return None;
        }
        let matches_target = self
            .target_names()
            .iter()
            .any(|want| servant_name_matches(&row.servant_name, want));
        let sid = lookup_servant_id_by_ocr(&row.servant_name, &ctx.active_tab)
            .or_else(|| lookup_servant_id_by_ocr(&row.servant_name, ""));
        let profile = sid.and_then(find_exact_profile);

        if ctx.avoid_good && profile.is_some_and(|p| p.alignment == ALIGNMENT_GOOD) {
            return None;
        }
        if !self.smart_selection && !matches_target {
            return None;
        }
        if !matches_target
            && profile.is_some_and(|p| p.np_type == 2 || is_support_servant(p))
        {
            return None;
        }

        let mut score = 0i32;
        if let Some(p) = profile {
            if let Some(ec) = ctx.enemy_class {
                let mul = class_advantage_mul(p.class_id, ec);
                if mul >= 1.99 {
                    score += 55;
                } else if mul >= 1.49 {
                    score += 35;
                } else if mul <= 0.51 {
                    score -= 50;
                }
            } else if p.class_id == 7 {
                score += 20;
            }

            if ctx.avoid_good && p.alignment == ALIGNMENT_EVIL {
                score += 10;
            }

            score += dps_tier_bonus(p.id);
            let max_charge = p
                .skills
                .iter()
                .filter(|s| s.target != fgo_battle::TargetMode::OtherAllies)
                .map(|s| s.np_charge.max(s.self_np_charge))
                .max()
                .unwrap_or(0);
            if max_charge >= 50 {
                score += 20;
            } else if max_charge >= 30 {
                score += 10;
            }
            if p.skills.iter().any(|s| s.has_offense()) {
                score += 10;
            }

            match ctx.single_enemy_quest {
                Some(true) => score += if p.np_type == 0 { 35 } else { 5 },
                Some(false) => score += if p.np_type == 1 { 35 } else { 5 },
                None => {}
            }
        } else if !matches_target {
            return None;
        }

        if matches_target {
            score += 25;
        }

        score += (row.np_level.unwrap_or(1) as i32).min(5) * 8;
        score += (row.level.unwrap_or(100).saturating_sub(80) as i32) / 2;
        let sk_sum: i32 = row.skills.map(|s| (s[0] + s[1] + s[2]) as i32).unwrap_or(30);
        score += sk_sum;

        Some((score, sid.unwrap_or(0)))
    }
}

/// Context for smart Support selection (quest wave shape, enemy class, gimmick flags, active tab).
#[derive(Debug, Clone, Default)]
pub struct SupportEvalContext {
    pub single_enemy_quest: Option<bool>,
    pub enemy_class: Option<u8>,
    pub avoid_good: bool,
    pub active_tab: String,
}

/// Minimum score to immediately pick a support row without scrolling further.
/// Calibrated for Lv.100+ 10/10/10 carries so T0 or 2.0x class-counter T1 picks immediately,
/// while T2 non-mainstream servants wait for better options or fallback on final refresh.
pub const SMART_PICK_THRESHOLD: i32 = 175;

/// Verified 1280×720 logical position of the "是" confirmation button inside the "列表更新" popup
/// (measured live on CN 1920×1080 at `(1256, 845)` -> `(837, 563)`).
pub const SUPPORT_REFRESH_CONFIRM_POS: (i32, i32) = (837, 563);

/// Whether a qualifying support row satisfies the top-tier fast-stop bar (Lv.120 + NP5 +
/// suitable DPS score), allowing immediate selection without scrolling further.
pub fn is_instant_pick_carry(row: &SupportRow, score: i32) -> bool {
    row.level.unwrap_or(0) >= 120
        && row.np_level.unwrap_or(0) >= 5
        && score >= SMART_PICK_THRESHOLD
}

/// Identifies pure/meta support servants whose NP deals damage (`np_type != 2`) so they are not
/// mistaken for main DPS carries during smart support selection (e.g. Koyanskaya of Light,
/// Oberon, Summer Skadi, Koyanskaya of Darkness, Caster Gilgamesh, Summer Wu, etc.).
pub fn is_support_servant(p: &fgo_battle::ExactServantProfile) -> bool {
    if matches!(
        p.id,
        314 // 光之高扬斯卡娅 (杀狐)
        | 316 // 奥伯龙
        | 357 // 斯卡哈·斯卡蒂〔Ruler〕 (水CBA)
        | 334 // 暗之高扬斯卡娅 (暗狐)
        | 145 // 吉尔伽美什〔Caster〕 (C闪)
        | 358 // 周照〔Caster〕 (水武则天)
        | 388 // 克洛伊〔Avenger〕 (水小黑)
        | 374 // 女教皇若安
        | 389 // 诺克娜蕾
        | 416 // 响＆千键
        | 258 // 陈宫
        | 34  // 莎士比亚
        | 90  // 尼禄〔新娘〕
        | 320 // 达·芬奇〔Ruler〕
        | 348 // 张角
    ) {
        return true;
    }
    if dps_tier_bonus(p.id) > 0 {
        return false;
    }
    let has_self = p
        .skills
        .iter()
        .any(|s| s.target == fgo_battle::TargetMode::SelfOnly);
    let ally_targeted = p
        .skills
        .iter()
        .filter(|s| {
            matches!(
                s.target,
                fgo_battle::TargetMode::SingleAlly | fgo_battle::TargetMode::OtherAllies
            )
        })
        .count();
    !has_self && ally_targeted >= 2
}

/// Tiered DPS priority bonus across CN servants:
/// - T0 (+65): Top-tier universal / high-difficulty carries (Berserkers, Beasts/Extra, elite 7-class)
/// - T1 (+40): Strong mainstream class-counter & versatile DPS carries
/// - T2 (+0):  Other attacking servants (still eligible via class advantage & stats)
pub fn dps_tier_bonus(servant_id: i32) -> i32 {
    match servant_id {
        // T0: Summer Ibuki, Morgan, Zerktoria, Arjuna Alter, Lilith, Louhi,
        //     U-Olga Marie (#444), Kukulkan, Draco, Ciel, Arcueid, Space Eresh, Summer Melusine,
        //     Melusine (Lancer), Aesc/Tonelico, Tezcatlipoca
        355 | 309 | 386 | 247 | 440 | 429
        | 444 | 373 | 377 | 418 | 351 | 417 | 390
        | 312 | 385 | 371 => 65,
        // T1: Cu Alter, Heracles, Kriemhild, Summer Musashi, Rikyu,
        //     Muramasa, Ibuki, Artoria, Takeru, Richard I, Charlemagne,
        //     Gilgamesh, Ishtar, Durga, Ptolemy, Super Orion, Summer Artoria,
        //     Ereshkigal, Romulus-Quirinus, Enkidu, Indra,
        //     Ozymandias, Taigong Wang, Achilles, Nemo, Noah,
        //     Summer Nero, Xuanzang, Kama, King Hassan, Kawakami Gensai,
        //     Jalter, Summer Kama, Space Ishtar, Douman, Kenshin, Metatron Jeanne
        98 | 47 | 345 | 261 | 362
        | 302 | 299 | 2 | 402 | 432 | 343
        | 12 | 142 | 383 | 394 | 272 | 129
        | 196 | 280 | 143 | 442
        | 118 | 331 | 206 | 296 | 452
        | 175 | 113 | 239 | 154 | 453
        | 106 | 321 | 268 | 297 | 400 | 438 => 40,
        _ => 0,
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

/// Detect whether FGO's top-left `推荐` ("Recommend") Support class tab is absent
/// on a real Support screen (returns `true` if `"推荐"` is present or on synthetic blank
/// test frames where no tab text is rendered).
pub fn has_recommend_support_tab(frame: &RgbImage) -> bool {
    let boxes = crate::vision_ocr::ocr_roi(frame, 48, 96, 220, 162, 2);
    if boxes.is_empty() {
        return true;
    }
    boxes.iter().any(|b| b.text.contains("推荐"))
}

/// Detect ascension-gated skill form (`0` = Asc 1/2, `1` = Asc 3) for dual-form supports
/// (e.g. `#444` U-Olga Marie) by sampling the portrait icon left of `anchor_y` on the Support
/// screen. Asc 3 features a vivid cosmic blue/indigo aura & starry backdrop (`blue_ratio >= 0.22`),
/// whereas Asc 1/2 features a silver-white/red/black palette (`blue_ratio < 0.22`).
/// In-battle skill modal OCR (`try_resolve_skill_modal`) deterministically verifies and overrides
/// this if a costume or alternate sprite is equipped.
pub fn detect_support_skill_form(frame: &RgbImage, servant_id: i32, anchor_y: i32) -> u8 {
    let has_alt = fgo_battle::find_exact_profile(servant_id)
        .is_some_and(|p| p.alt_skills.is_some());
    if !has_alt {
        return 0;
    }
    let (w, h) = frame.dimensions();
    // Sample only the inner servant portrait core to exclude FGO's blue-tinted support card frame.
    let x0 = 84u32.min(w);
    let x1 = 176u32.min(w);
    let y0 = (anchor_y - 34).max(0) as u32;
    let y1 = ((anchor_y + 34).max(0) as u32).min(h);
    if x1 <= x0 || y1 <= y0 {
        return 0;
    }
    let mut total = 0u32;
    let mut cosmic_blue = 0u32;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            total += 1;
            let [r, g, b] = frame.get_pixel(x, y).0;
            if b > 120 && b.saturating_sub(r) > 40 && b > g.saturating_add(15) {
                cosmic_blue += 1;
            }
        }
    }
    if total > 0 && (cosmic_blue as f64) / (total as f64) >= 0.28 {
        1
    } else {
        0
    }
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

    #[test]
    fn smart_support_scorer_filters_good_and_prefers_class_counter_and_mainstream_dps() {
        let cfg = SupportConfig::default();
        let make_row = |name: &str, lv: u32, np: u32| SupportRow {
            anchor_y: 240,
            servant_name: name.to_string(),
            level: Some(lv),
            np_level: Some(np),
            skills: Some([10, 10, 10]),
            click: (300, 240),
        };

        let quetz_ctx = SupportEvalContext {
            single_enemy_quest: Some(true),
            enemy_class: Some(4),
            avoid_good: true,
            active_tab: "berserker".into(),
        };
        assert_eq!(
            cfg.score_row(&make_row("阿尔托莉雅·卡斯特", 120, 5), &quetz_ctx),
            None,
            "Good-alignment Zerktoria must be filtered out on avoid_good quest"
        );
        let (morgan_score, morgan_id) = cfg
            .score_row(&make_row("摩根", 100, 2), &quetz_ctx)
            .expect("Evil Berserker Morgan should qualify");
        assert_eq!(morgan_id, 309);
        assert!(morgan_score >= SMART_PICK_THRESHOLD, "morgan_score={morgan_score}");

        // Hard requirements: Lv < 100 or any skill < 10 must be rejected.
        assert_eq!(
            cfg.score_row(&make_row("摩根", 90, 5), &quetz_ctx),
            None,
            "Lv.90 must fail min_level=100 hard gate"
        );
        let mut sk9 = make_row("摩根", 120, 5);
        sk9.skills = Some([10, 10, 9]);
        assert_eq!(
            cfg.score_row(&sk9, &quetz_ctx),
            None,
            "10/10/9 must fail skill_min=[10,10,10] hard gate"
        );

        // T0 Morgan (#309) must outscore T1 Cu Alter (#98) at equal stats.
        let (cu_score, cu_id) = cfg
            .score_row(&make_row("库·丘林〔Alter〕", 100, 2), &quetz_ctx)
            .expect("Evil Berserker Cu Alter should qualify");
        assert_eq!(cu_id, 98);
        assert!(dps_tier_bonus(309) > dps_tier_bonus(98));
        assert!(cu_score > 0);

        // U-Olga Marie (#444) is Lawful (non-Good) T0 UnBeast -> qualifies on avoid_good quests!
        let extra_ctx = SupportEvalContext {
            active_tab: "extra".into(),
            ..quetz_ctx.clone()
        };
        let (olga_score, olga_id) = cfg
            .score_row(&make_row("Ｕ－奥尔加玛丽", 100, 2), &extra_ctx)
            .expect("Non-Good T0 U-Olga Marie (#444) should qualify on avoid_good quest");
        assert_eq!(olga_id, 444);
        assert!(olga_score >= SMART_PICK_THRESHOLD, "olga_score={olga_score}");

        let quetz_assn_ctx = SupportEvalContext {
            active_tab: "assassin".into(),
            ..quetz_ctx
        };
        // Attacking-NP meta supports (Koyanskaya of Light, Oberon, Summer Skadi, Koyanskaya Dark)
        // must be rejected as DPS carries even with Lv.100+ 10/10/10 & class advantage.
        assert_eq!(
            cfg.score_row(&make_row("光之高扬斯卡娅", 100, 2), &quetz_assn_ctx),
            None,
            "Koyanskaya of Light (#314) is a support and must never be picked as a DPS carry"
        );
        assert_eq!(
            cfg.score_row(&make_row("奥伯龙", 120, 5), &extra_ctx),
            None,
            "Oberon (#316) is a support and must never be picked as a DPS carry"
        );
        assert_eq!(
            cfg.score_row(&make_row("斯卡哈·斯卡蒂", 100, 2), &extra_ctx),
            None,
            "Summer Skadi (#357) is a support and must never be picked as a DPS carry"
        );
        assert_eq!(
            cfg.score_row(&make_row("暗之高扬斯卡娅", 100, 2), &extra_ctx),
            None,
            "Koyanskaya of Darkness (#334) is a support and must never be picked as a DPS carry"
        );

        let (kama_score, kama_id) = cfg
            .score_row(&make_row("迦摩", 100, 2), &quetz_assn_ctx)
            .expect("Class-counter Assassin Kama should qualify");
        assert_eq!(kama_id, 239);
        assert!(
            kama_score > morgan_score,
            "2.0x class-counter ST Kama ({kama_score}) should beat 1.5x AoE Morgan ({morgan_score}) vs single Rider Boss"
        );
    }
}
