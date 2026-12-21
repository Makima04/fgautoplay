//! Support selection configuration (JSON-compatible with config/support.json) and OCR trait.

use std::fs;
use std::path::Path;

use fgo_battle::{
    ALIGNMENT_EVIL, ALIGNMENT_GOOD, CLASS_ARCHER, CLASS_ASSASSIN, CLASS_BERSERKER, CLASS_CASTER,
    CLASS_LANCER, CLASS_RIDER, CLASS_SABER, class_advantage_mul, defensive_class_mul,
    find_exact_profile, lookup_servant_id_by_ocr,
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
            scroll_start: (467, 575),
            scroll_end: (467, 305),
            scroll_duration_ms: 800,
            max_scrolls_per_refresh: 24,
            max_list_refresh: 5,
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

    /// Build a strict, class-tab-auto-resolved `SupportConfig` for targeted Free/Event farming.
    /// Accepts CN names or common community nicknames (e.g. `"C呆"`, `"杀狐"`, `"奥伯龙"`, `"水伊吹"`),
    /// separated by commas/slashes. Automatically switches `class_filter` to the resolved servant's
    /// class tab, disables `smart_selection` (so meta supports like Castoria/Oberon/Koyanskaya are
    /// never filtered out), and relaxes `min_level` to `<= 90` / `min_np_level = 0` for pure supports.
    pub fn with_farm_override(&self, support_query: &str) -> Self {
        let tokens: Vec<&str> = support_query
            .split([',', '，', '/', '|', '、'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.is_empty() {
            return self.clone();
        }
        let mut resolved_names: Vec<String> = Vec::with_capacity(tokens.len() * 2);
        let mut resolved_tab: Option<&'static str> = None;
        let mut primary_is_support = false;
        let mut push_unique = |s: String| {
            if !s.is_empty() && !resolved_names.iter().any(|existing| existing == &s) {
                resolved_names.push(s);
            }
        };
        for (idx, tok) in tokens.iter().enumerate() {
            let (name, tab) = resolve_support_alias_and_class(tok);
            if resolved_tab.is_none() {
                resolved_tab = tab;
            }
            let matched_profile = lookup_servant_id_by_ocr(&name, tab.unwrap_or(""))
                .or_else(|| lookup_servant_id_by_ocr(&name, ""))
                .and_then(find_exact_profile);
            if idx == 0 {
                if let Some(p) = matched_profile {
                    primary_is_support = p.np_type == 2 || is_support_servant(p);
                }
            }
            push_unique(name);
            if let Some(p) = matched_profile {
                push_unique(p.name.to_string());
                for &alias in p.aliases {
                    // A shortened shared name can point to an entirely different servant.
                    if !p.name.starts_with(alias) || alias == p.name {
                        push_unique(alias.to_string());
                    }
                }
            }
        }
        let mut out = self.clone();
        out.enabled = true;
        out.smart_selection = false;
        out.class_filter = resolved_tab.unwrap_or("all").to_string();
        out.servant_name = resolved_names[0].clone();
        out.servant_names = resolved_names;
        if primary_is_support {
            out.min_level = out.min_level.min(90);
            out.min_np_level = 0;
        }
        out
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
        let matches_tactic_pref = ctx
            .prefer_servants
            .iter()
            .any(|want| servant_name_matches(&row.servant_name, want));
        if matches_tactic_pref {
            // For explicit tactic-preferred servants (e.g. `SoloAnchor` Heracles), tolerate a
            // missing skill/level read on partially edge-clipped rows as long as at least one stat
            // is read and no read stat explicitly fails minimums.
            let any_stat = row.level.is_some() || row.np_level.is_some() || row.skills.is_some();
            if self.require_stats && !any_stat {
                return None;
            }
            if self.min_level > 0 && row.level.is_some_and(|lv| lv < self.min_level) {
                return None;
            }
            if self.min_np_level > 0 && row.np_level.is_some_and(|np| np < self.min_np_level) {
                return None;
            }
            if let Some(sk) = row.skills {
                for i in 0..3 {
                    if self.skill_min[i] > 0 && sk[i] < self.skill_min[i] {
                        return None;
                    }
                }
            }
        } else {
            let script_wants_pure_support = ctx
                .script_hint
                .as_ref()
                .is_some_and(|h| h.allow_support_servant && !h.uses_np);
            let stats_pass = if script_wants_pure_support {
                let mut relaxed = self.clone();
                relaxed.min_level = relaxed.min_level.min(90);
                relaxed.min_np_level = 0;
                relaxed.stats_ok(row.level, row.np_level, row.skills)
            } else {
                self.stats_ok(row.level, row.np_level, row.skills)
            };
            if !stats_pass {
                return None;
            }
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
        if !self.smart_selection && !matches_target && !matches_tactic_pref {
            return None;
        }
        if let Some(hint) = &ctx.script_hint {
            if let Some(p) = profile {
                if !fgo_battle::profile_matches_script_hint(p, hint) {
                    return None;
                }
            }
        }
        let script_allows_support = ctx
            .script_hint
            .as_ref()
            .is_some_and(|h| h.allow_support_servant);
        if !matches_target
            && !matches_tactic_pref
            && !script_allows_support
            && profile.is_some_and(|p| p.np_type == 2 || is_support_servant(p))
        {
            return None;
        }

        let mut score = 0i32;
        if let Some(p) = profile {
            if let Some(ec) = ctx.enemy_class {
                let off_mul = class_advantage_mul(p.class_id, ec);
                if off_mul >= 1.99 {
                    score += 55;
                } else if off_mul >= 1.49 {
                    score += 35;
                } else if off_mul >= 1.19 {
                    score += 15;
                } else if off_mul <= 0.51 {
                    score -= 65;
                }

                // Defensive affinity check: penalize servants who take weakness damage from
                // the boss (excluding Berserkers whose universal 2.0x incoming damage is inherent).
                let def_mul = defensive_class_mul(p.class_id, ec);
                if p.class_id != CLASS_BERSERKER {
                    if def_mul >= 1.99 {
                        score -= 45;
                    } else if def_mul >= 1.49 {
                        score -= 35;
                    } else if def_mul <= 0.51 {
                        score += 20;
                    }
                }
            } else if p.class_id == CLASS_BERSERKER {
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
        if matches_tactic_pref {
            score += 120;
        }
        if ctx
            .script_hint
            .as_ref()
            .is_some_and(|h| h.allow_support_servant && !h.uses_np)
            && profile.is_some_and(|p| p.np_type == 2 || is_support_servant(p))
        {
            score += 110;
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
    /// Optional quest-tactic preferred servant names (e.g. `["赫拉克勒斯"]` for `SoloAnchor`).
    pub prefer_servants: Vec<String>,
    /// Optional FGA battle-script support signature constraint (skills targeting + NP usage).
    pub script_hint: Option<fgo_battle::BattleScriptSupportHint>,
}

/// Minimum score to immediately pick a support row without scrolling further.
/// Calibrated for Lv.100+ 10/10/10 carries so T0 or 2.0x class-counter T1 picks immediately,
/// while T2 non-mainstream servants wait for better options or fallback on final refresh.
pub const SMART_PICK_THRESHOLD: i32 = 175;

/// Verified 1280×720 logical position of the "是" confirmation button inside the "列表更新" popup
/// (measured live on CN 1920×1080 at `(1256, 845)` -> `(837, 563)`).
pub const SUPPORT_REFRESH_CONFIRM_POS: (i32, i32) = (837, 563);

/// Whether a qualifying support row satisfies the top-tier fast-stop bar (Plan A: Lv.115+ & NP5
/// & suitable DPS score, so Lv.118 NP5 carries like U-Olga Marie pick immediately without wasting
/// a full list refresh).
pub fn is_instant_pick_carry(row: &SupportRow, score: i32) -> bool {
    row.level.unwrap_or(0) >= 115
        && row.np_level.unwrap_or(0) >= 5
        && score >= SMART_PICK_THRESHOLD
}

/// Evaluate whether a support row satisfies a quest-tactic strict servant search (e.g.
/// `SoloAnchor` Heracles) at the given minimum level/NP/skill tier:
/// - Servant MUST match `prefer_servants` (never swaps to a different servant).
/// - `level` and `np_level` MUST be explicitly read and meet `min_level` / `min_np_level`.
/// - `skills`, when read, MUST meet `skill_min`; `None` on bottom-clipped edge rows is tolerated.
pub fn strict_tactic_row_qualifies(
    row: &SupportRow,
    prefer_servants: &[String],
    min_level: u32,
    min_np_level: u32,
    skill_min: [u32; 3],
) -> bool {
    if prefer_servants.is_empty()
        || !prefer_servants
            .iter()
            .any(|want| servant_name_matches(&row.servant_name, want))
    {
        return false;
    }
    if min_level > 0 && !row.level.is_some_and(|lv| lv >= min_level) {
        return false;
    }
    if min_np_level > 0 && !row.np_level.is_some_and(|np| np >= min_np_level) {
        return false;
    }
    if let Some(sk) = row.skills {
        for i in 0..3 {
            if skill_min[i] > 0 && sk[i] < skill_min[i] {
                return false;
            }
        }
    }
    true
}

/// Detect whether the FGO Support screen's right-edge vertical scrollbar thumb has reached the
/// bottom of its track (verified on CN 1280×720 & 1920×1080: track `x∈[1245..1264], y∈[175..705]`,
/// white/cream thumb `rgb≥(180,180,170)`).
///
/// Returns:
/// - `Some(true)` when a visible scrollbar thumb reaches the true bottom (`max_thumb_ly >= 696`),
/// - `Some(false)` when a visible scrollbar thumb is still above the bottom,
/// - `None` when no scrollbar thumb is rendered (e.g. <=3 supports or synthetic blank test frames).
pub fn support_scrollbar_at_bottom(frame: &RgbImage) -> Option<bool> {
    let (w, h) = frame.dimensions();
    if w < 320 || h < 180 {
        return None;
    }
    let sx = w as f64 / 1280.0;
    let sy = h as f64 / 720.0;
    let mut thumb_rows = 0u32;
    let mut max_thumb_ly = 0u32;

    for ly in 175..=705u32 {
        let py = ((ly as f64 * sy).round() as u32).min(h - 1);
        let mut bright_px = 0u32;
        for lx in 1247..=1262u32 {
            let px = ((lx as f64 * sx).round() as u32).min(w - 1);
            let [r, g, b] = frame.get_pixel(px, py).0;
            if r >= 180 && g >= 180 && b >= 170 {
                bright_px += 1;
            }
        }
        if bright_px >= 8 {
            thumb_rows += 1;
            max_thumb_ly = ly;
        }
    }

    if thumb_rows < 10 {
        return None;
    }
    Some(max_thumb_ly >= 696)
}

/// Mean absolute RGB difference across the static left half of Support cards (`x∈[60..680],
/// y∈[200..690]`) between consecutive scroll frames. Returns `None` on flat synthetic test frames
/// so unit tests never false-trigger bottom stagnation.
pub fn support_list_card_diff(prev: &RgbImage, cur: &RgbImage) -> Option<f64> {
    let (pw, ph) = prev.dimensions();
    let (cw, ch) = cur.dimensions();
    if pw < 320 || ph < 180 || cw < 320 || ch < 180 {
        return None;
    }
    let psx = pw as f64 / 1280.0;
    let psy = ph as f64 / 720.0;
    let csx = cw as f64 / 1280.0;
    let csy = ch as f64 / 720.0;

    let mut sum_luma = 0.0f64;
    let mut samples = Vec::new();
    let mut diff_sum = 0.0f64;
    let mut count = 0u64;

    for ly in (200..690u32).step_by(8) {
        let ppy = ((ly as f64 * psy).round() as u32).min(ph - 1);
        let cpy = ((ly as f64 * csy).round() as u32).min(ch - 1);
        for lx in (60..680u32).step_by(8) {
            let ppx = ((lx as f64 * psx).round() as u32).min(pw - 1);
            let cpx = ((lx as f64 * csx).round() as u32).min(cw - 1);
            let p = prev.get_pixel(ppx, ppy).0;
            let c = cur.get_pixel(cpx, cpy).0;
            let luma = (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
            sum_luma += luma;
            samples.push(luma);
            diff_sum += ((p[0] as i32 - c[0] as i32).abs()
                + (p[1] as i32 - c[1] as i32).abs()
                + (p[2] as i32 - c[2] as i32).abs()) as f64
                / 3.0;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let mean_luma = sum_luma / (count as f64);
    let mad = samples
        .iter()
        .map(|&v| (v - mean_luma).abs())
        .sum::<f64>()
        / (count as f64);
    if mad < 6.0 {
        return None;
    }
    Some(diff_sum / (count as f64))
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

impl SupportRow {
    /// Returns `"clipped_top"` when the portrait level badge is cut off by the class-filter bar
    /// (`anchor_y < 270`), or `"clipped_bot"` when the 3 skill icons are cut off by the bottom
    /// viewport edge (`anchor_y > 650` at 1280×720).
    pub fn edge_clip_tag(&self) -> Option<&'static str> {
        if self.anchor_y < 270 && self.level.is_none() {
            Some("clipped_top")
        } else if self.anchor_y > 650 && self.skills.is_none() {
            Some("clipped_bot")
        } else {
            None
        }
    }

    pub fn is_edge_clipped(&self) -> bool {
        self.edge_clip_tag().is_some()
    }
}

/// Pluggable OCR backend (macOS Vision or ONNX PaddleOCR) for support rows.
pub trait SupportOcr: Send {
    fn read_rows(&mut self, frame: &RgbImage) -> Vec<SupportRow>;

    /// Resolution-aware entry point that reuses already-computed full-frame `OcrBox`es and
    /// reads crisp skill/level badges directly from the `1920×1080` HD frame when available.
    fn read_rows_with_context(
        &mut self,
        frame: &RgbImage,
        _hd_frame: Option<&RgbImage>,
        _full_ocr: &[crate::vision_ocr::OcrBox],
    ) -> Vec<SupportRow> {
        self.read_rows(frame)
    }
}

/// Map an Atlas Academy `class_id` to FGO CN's Support screen class-filter tab key.
pub fn class_id_to_support_tab(class_id: u8) -> &'static str {
    match class_id {
        CLASS_SABER => "saber",
        CLASS_ARCHER => "archer",
        CLASS_LANCER => "lancer",
        CLASS_RIDER => "rider",
        CLASS_CASTER => "caster",
        CLASS_ASSASSIN => "assassin",
        CLASS_BERSERKER => "berserker",
        _ => "extra",
    }
}

/// Resolve a user-entered CN servant name or common community nickname into
/// `(canonical_match_name, inferred_support_class_tab)`.
pub fn resolve_support_alias_and_class(input: &str) -> (String, Option<&'static str>) {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    let key = normalize_servant_name(trimmed);
    let alias: Option<(&'static str, &'static str)> = match key.as_str() {
        "c呆" | "术呆" | "术傻" | "c傻" | "卡斯特呆" => Some(("阿尔托莉雅·卡斯特", "caster")),
        "汇呆" | "狂呆" | "泳装c呆" | "水c呆" | "狂卡斯特" => {
            Some(("阿尔托莉雅·卡斯特", "berserker"))
        }
        "杀狐" | "光狐" | "光高扬" | "光之高扬斯卡娅" => Some(("光之高扬斯卡娅", "assassin")),
        "暗狐" | "暗高扬" | "暗之高扬斯卡娅" => Some(("暗之高扬斯卡娅", "extra")),
        "奥伯龙" | "奥宝" | "蛾子" => Some(("奥伯龙", "extra")),
        "cba" | "斯卡蒂" | "术cba" | "术斯卡蒂" => Some(("斯卡哈·斯卡蒂", "caster")),
        "水cba" | "泳装cba" | "尺cba" | "泳装斯卡蒂" | "水斯卡蒂" => {
            Some(("斯卡哈·斯卡蒂", "extra"))
        }
        "孔明" | "诸葛孔明" | "韦伯" => Some(("诸葛孔明", "caster")),
        "梅林" | "旧梅" => Some(("梅林", "caster")),
        "旧剑梅林" | "女梅林" | "阿瓦隆女士" | "阿瓦隆" => Some(("阿瓦隆女士", "extra")),
        "水伊吹" | "狂伊吹" | "泳装伊吹" => Some(("伊吹童子", "berserker")),
        "剑伊吹" => Some(("伊吹童子", "saber")),
        "摩根" => Some(("摩根", "berserker")),
        "所长" | "奥尔加玛丽" | "u奥尔加玛丽" => Some(("Ｕ－奥尔加玛丽", "extra")),
        "公主" | "爱尔奎特" | "月姬" => Some(("爱尔奎特", "extra")),
        "库库尔坎" | "库库" => Some(("库库尔坎", "extra")),
        "希耶尔" | "学姐" | "ciel" => Some(("希耶尔", "extra")),
        "b叔" | "海叔" | "赫拉克勒斯" => Some(("赫拉克勒斯", "berserker")),
        "狂娜" | "阿周那alter" => Some(("阿周那〔Alter〕", "berserker")),
        "烟雾镜" | "特斯卡特利波卡" => Some(("特斯卡特利波卡", "assassin")),
        "妖兰" | "美露莘" => Some(("美露莘", "lancer")),
        "水妖兰" | "泳装妖兰" => Some(("美露莘", "extra")),
        "道满" | "芦屋道满" => Some(("芦屋道满", "extra")),
        "太公望" => Some(("太公望", "rider")),
        "梣" | "水妃" | "水妃摩根" | "救世主梣" | "雨之魔女" | "雨之魔女梣" => {
            Some(("雨之魔女梣", "caster"))
        }
        _ => None,
    };
    if let Some((canon, tab)) = alias {
        return (canon.to_string(), Some(tab));
    }
    if let Some(sid) = lookup_servant_id_by_ocr(trimmed, "") {
        if let Some(p) = find_exact_profile(sid) {
            return (trimmed.to_string(), Some(class_id_to_support_tab(p.class_id)));
        }
    }
    (trimmed.to_string(), None)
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

/// Layout-aware Support class tab coordinates (`11`-tab bar with leading `推荐` vs `10`-tab bar
/// without `推荐`, as used on Grand Duel / class-restricted quests where the 10-tab strip starts
/// after the left arrow with measured 61px spacing: `all=124, saber=185, ..., caster=429, ..., mix=673`).
pub fn support_class_tab_pos_with_layout(class_filter: &str, has_recommend: bool) -> Option<(i32, i32)> {
    if has_recommend {
        return support_class_tab_pos(class_filter);
    }
    match class_filter.trim().to_ascii_lowercase().as_str() {
        "all" => Some((124, 128)),
        "saber" => Some((185, 128)),
        "archer" => Some((246, 128)),
        "lancer" => Some((307, 128)),
        "rider" => Some((368, 128)),
        "caster" => Some((429, 128)),
        "assassin" => Some((490, 128)),
        "berserker" => Some((551, 128)),
        "extra" => Some((612, 128)),
        "mix" => Some((673, 128)),
        _ => None,
    }
}

fn parse_restricted_class_banner_text(banner: &str) -> Option<&'static str> {
    if !banner.contains("只可编入") && !banner.contains("编制限制") && !banner.contains("可编入") {
        return None;
    }
    if banner.contains("魔术师")
        || banner.contains("魔水师")
        || banner.contains("魔木师")
        || banner.contains("术阶")
    {
        Some("caster")
    } else if banner.contains("剑士") || banner.contains("剑阶") {
        Some("saber")
    } else if banner.contains("弓兵") || banner.contains("弓阶") {
        Some("archer")
    } else if banner.contains("枪兵") || banner.contains("枪阶") {
        Some("lancer")
    } else if banner.contains("骑兵") || banner.contains("骑阶") {
        Some("rider")
    } else if banner.contains("暗匿者") || banner.contains("杀阶") {
        Some("assassin")
    } else if banner.contains("狂战士") || banner.contains("狂阶") {
        Some("berserker")
    } else if banner.contains("额外职阶") || banner.contains("额外") {
        Some("extra")
    } else {
        None
    }
}

/// Parse class restriction banner on Support selection (e.g. `「编制限制」只可编入魔术师` on Grand Duel)
/// and return the canonical Support tab key (`"caster"`, `"saber"`, etc.).
pub fn detect_support_restricted_class(full_ocr: &[crate::vision_ocr::OcrBox]) -> Option<&'static str> {
    let banner: String = full_ocr
        .iter()
        .filter(|b| b.cy() < 120.0 && 0.5 * (b.x0 + b.x1) >= 160.0 && 0.5 * (b.x0 + b.x1) <= 720.0)
        .map(|b| b.text.trim())
        .collect();
    parse_restricted_class_banner_text(&banner)
}

/// Detect class restriction banner from `full_ocr`, falling back to a fast targeted ROI OCR
/// (`x=180..680, y=10..105`) directly on `frame` when `Screen::Support` was matched by template
/// (Tier 2) and `full_ocr` is empty.
/// Crop strictly the 8-class icon strip (`x=158..640, y=108..148`, cleanly excluding `ALL` at
/// `x≈124` on the left and `Mix/合` at `x≈673` on the right) and run a 1D sliding-window
/// brightness peak finder to locate the exact pixel center `(cx, 128)` of the sole enabled/lit
/// class icon on class-restricted quests (e.g. Grand Duel), with zero hardcoded per-class coords.
pub fn find_sole_lit_class_tab_pos(frame: &RgbImage) -> Option<(i32, i32)> {
    const STRIP_X0: u32 = 158;
    const STRIP_X1: u32 = 640;
    const STRIP_Y0: u32 = 108;
    const STRIP_Y1: u32 = 148;
    const WIN_HALF: usize = 18;
    const MIN_PEAK_SEP: usize = 52;

    let (w, h) = frame.dimensions();
    if w < STRIP_X1 || h < STRIP_Y1 {
        return None;
    }
    let strip_w = (STRIP_X1 - STRIP_X0) as usize;
    let mut col_bright = vec![0u32; strip_w];
    for x in STRIP_X0..STRIP_X1 {
        let mut cnt = 0u32;
        for y in STRIP_Y0..STRIP_Y1 {
            let [r, g, b] = frame.get_pixel(x, y).0;
            if r.max(g).max(b) >= 150 {
                cnt += 1;
            }
        }
        col_bright[(x - STRIP_X0) as usize] = cnt;
    }

    // Prefix sums for O(N) 36px sliding-window brightness score at every candidate center.
    let mut prefix = vec![0u32; strip_w + 1];
    for i in 0..strip_w {
        prefix[i + 1] = prefix[i] + col_bright[i];
    }
    let mut win_scores = vec![0u32; strip_w];
    for c in WIN_HALF..(strip_w - WIN_HALF) {
        win_scores[c] = prefix[c + WIN_HALF] - prefix[c - WIN_HALF];
    }

    let (right, &best_score) = win_scores.iter().enumerate().max_by_key(|&(_, s)| s)?;
    // Center a flat maximum instead of picking the right edge of the lit icon.
    let left = win_scores[..right].iter().rposition(|&s| s != best_score).map_or(0, |i| i+1);
    let best_c = (left + right) / 2;
    let second_score = win_scores
        .iter()
        .enumerate()
        .filter(|&(c, _)| c.abs_diff(best_c) >= MIN_PEAK_SEP)
        .map(|(_, &s)| s)
        .max()
        .unwrap_or(0);

    if best_score >= 30 && best_score >= second_score.saturating_mul(2).max(second_score + 25) {
        Some((STRIP_X0 as i32 + best_c as i32, 128))
    } else {
        None
    }
}

/// Map a detected class-tab center `cx` back to its human-readable class name for logging.
pub fn nearest_10_tab_class_name(cx: i32) -> &'static str {
    const SLOTS: [(&str, i32); 8] = [
        ("saber", 185),
        ("archer", 246),
        ("lancer", 307),
        ("rider", 368),
        ("caster", 429),
        ("assassin", 490),
        ("berserker", 551),
        ("extra", 612),
    ];
    SLOTS
        .iter()
        .min_by_key(|&&(_, sx)| (cx - sx).abs())
        .map_or("restricted", |&(name, _)| name)
}

pub fn detect_sole_enabled_support_class(
    frame: &RgbImage,
    _has_recommend: bool,
) -> Option<&'static str> {
    find_sole_lit_class_tab_pos(frame).map(|(cx, _)| nearest_10_tab_class_name(cx))
}

pub fn detect_support_restricted_class_on_frame(
    frame: &RgbImage,
    full_ocr: &[crate::vision_ocr::OcrBox],
    has_recommend: bool,
) -> Option<&'static str> {
    if let Some(tab) = detect_support_restricted_class(full_ocr) {
        return Some(tab);
    }
    if let Some(tab) = detect_sole_enabled_support_class(frame, has_recommend) {
        return Some(tab);
    }
    if full_ocr.is_empty() {
        let boxes = crate::vision_ocr::ocr_roi(frame, 180, 10, 680, 105, 2);
        let banner: String = boxes.iter().map(|b| b.text.trim()).collect();
        return parse_restricted_class_banner_text(&banner);
    }
    None
}

/// Detect whether the class-filter diamond tab at logical `pos` currently shows FGO's active
/// cyan/blue selection glow. Sampling only the lower half (`y in [cy..cy+31]`) cleanly avoids
/// class-advantage arrows placed at the top-left of unselected tabs (measured on CN 1280×720:
/// active ≈ 217px, inactive = 0px).
pub fn is_support_class_selected_at(frame: &RgbImage, pos: (i32, i32)) -> bool {
    let (cx, cy) = pos;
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

pub fn is_support_class_selected(frame: &RgbImage, class_filter: &str) -> bool {
    let Some(pos) = support_class_tab_pos(class_filter) else {
        return true;
    };
    is_support_class_selected_at(frame, pos)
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

/// OCR-assisted check for the 11-tab (`推荐` present) vs 10-tab (`推荐` absent) Support header.
pub fn has_recommend_support_tab_in_ocr(
    frame: &RgbImage,
    full_ocr: &[crate::vision_ocr::OcrBox],
) -> bool {
    if full_ocr.iter().any(|b| {
        b.cy() >= 95.0
            && b.cy() <= 165.0
            && 0.5 * (b.x0 + b.x1) <= 160.0
            && b.text.contains("推荐")
    }) {
        return true;
    }
    if detect_support_restricted_class(full_ocr).is_some() {
        return false;
    }
    // In the 10-tab layout (no `推荐`), the `合` (Mix) tab sits at x≈637 instead of x≈698.
    if full_ocr.iter().any(|b| {
        b.cy() >= 95.0
            && b.cy() <= 165.0
            && 0.5 * (b.x0 + b.x1) >= 595.0
            && 0.5 * (b.x0 + b.x1) <= 668.0
            && b.text.trim() == "合"
    }) {
        return false;
    }
    has_recommend_support_tab(frame)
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
    // Sample only the inner servant portrait core (`card_top+55..card_top+125`) to exclude both
    // FGO's blue-tinted support card frame and the bottom Craft Essence icon even on Friend cards
    // with Master comments where `anchor_y` shifts down by +14px.
    let x0 = 84u32.min(w);
    let x1 = 176u32.min(w);
    let y0 = (anchor_y - 44).max(0) as u32;
    let y1 = ((anchor_y + 18).max(0) as u32).min(h);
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
                    '·' | '・' | '。' | '.' | '-' | '—' | '_' | '\'' | '"' | '“' | '”' | '/' | '／' | ':' | '：'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn within_one_edit(a: &str, b: &str) -> bool {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len() < 3 || bc.len() < 3 || ac.len().abs_diff(bc.len()) > 1 {
        return false;
    }
    if ac.len() == bc.len() {
        return ac.iter().zip(&bc).filter(|(x, y)| x != y).count() <= 1;
    }
    let (short, long) = if ac.len() < bc.len() {
        (&ac, &bc)
    } else {
        (&bc, &ac)
    };
    let (mut i, mut j, mut edits) = (0usize, 0usize, 0usize);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            j += 1;
        }
    }
    true
}

pub fn servant_name_matches(got: &str, want: &str) -> bool {
    let a = normalize_servant_name(got);
    let b = normalize_servant_name(want);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b
        || a.contains(&b)
        || (b.contains(&a) && a.chars().count() + 1 >= b.chars().count())
        || within_one_edit(&a, &b)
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
            ..Default::default()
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

    #[test]
    fn beast_i_penalizes_unbeast_and_knights_while_solo_anchor_prefers_heracles() {
        let cfg = SupportConfig::default();
        let make_row = |name: &str, lv: u32, np: u32| SupportRow {
            anchor_y: 240,
            servant_name: name.to_string(),
            level: Some(lv),
            np_level: Some(np),
            skills: Some([10, 10, 10]),
            click: (300, 240),
        };

        let goetia_ctx = SupportEvalContext {
            single_enemy_quest: Some(true),
            enemy_class: Some(fgo_battle::CLASS_BEAST_I),
            avoid_good: false,
            active_tab: "extra".into(),
            ..Default::default()
        };
        let olga_row = make_row("Ｕ－奥尔加玛丽", 120, 5);
        let (olga_sc, olga_id) = cfg.score_row(&olga_row, &goetia_ctx).unwrap();
        assert_eq!(olga_id, 444);
        assert!(
            olga_sc < SMART_PICK_THRESHOLD && !is_instant_pick_carry(&olga_row, olga_sc),
            "Lv.120 NP5 UnBeast U-Olga Marie ({olga_sc}) must NOT instant-pick vs Beast I Goetia"
        );

        let saber_ctx = SupportEvalContext {
            active_tab: "saber".into(),
            ..goetia_ctx.clone()
        };
        let artoria_row = make_row("阿尔托莉雅·潘德拉贡", 120, 5);
        let (saber_sc, _) = cfg.score_row(&artoria_row, &saber_ctx).unwrap();
        assert!(
            saber_sc < SMART_PICK_THRESHOLD,
            "Knight class taking 2.0x from Beast I ({saber_sc}) must be penalized below threshold"
        );

        let rider_ctx = SupportEvalContext {
            active_tab: "rider".into(),
            ..goetia_ctx.clone()
        };
        let (ozy_sc, ozy_id) = cfg
            .score_row(&make_row("奥斯曼狄斯", 100, 2), &rider_ctx)
            .unwrap();
        assert_eq!(ozy_id, 118);
        assert!(
            ozy_sc >= SMART_PICK_THRESHOLD && ozy_sc > olga_sc,
            "2.0x Cavalry ST Ozymandias ({ozy_sc}) should easily beat UnBeast ({olga_sc}) vs Beast I"
        );

        // SoloAnchor tactic preferring Heracles on Berserker tab.
        let solo_ctx = SupportEvalContext {
            active_tab: "berserker".into(),
            prefer_servants: vec!["赫拉克勒斯".into()],
            ..goetia_ctx
        };
        let herc_row = make_row("赫拉克勒斯", 120, 5);
        let ibuki_row = make_row("伊吹童子", 120, 5);
        let (herc_sc, herc_id) = cfg.score_row(&herc_row, &solo_ctx).unwrap();
        let (ibuki_sc, _) = cfg.score_row(&ibuki_row, &solo_ctx).unwrap();
        assert_eq!(herc_id, 47);
        assert!(
            herc_sc > ibuki_sc && is_instant_pick_carry(&herc_row, herc_sc),
            "SoloAnchor preferred Heracles ({herc_sc}) must beat non-preferred Berserker ({ibuki_sc})"
        );

        // Live regression: bottom-clipped edge rows can leave `skills: None` on the exact frame
        // of `赫拉克勒斯(lv120/np5/sk?)`; tactic-preferred servant must still qualify instead of
        // being discarded!
        let mut clipped_herc = make_row("赫拉克勒斯", 120, 5);
        clipped_herc.skills = None;
        let (rot_sc, rot_id) = cfg
            .score_row(&clipped_herc, &solo_ctx)
            .expect("Tactic-preferred Lv.120 NP5 Heracles must tolerate edge-clipped skills=None frame");
        assert_eq!(rot_id, 47);
        assert!(rot_sc >= SMART_PICK_THRESHOLD, "rot_sc={rot_sc}");

        // Still reject explicitly underleveled Heracles (e.g. Lv.80 < min_level 100).
        let mut low_herc = make_row("赫拉克勒斯", 80, 5);
        low_herc.skills = None;
        assert_eq!(cfg.score_row(&low_herc, &solo_ctx), None);
    }

    #[test]
    fn scrollbar_bottom_detection_handles_real_support_screenshot_and_synthetic_bottom() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([20, 30, 50]));
        assert_eq!(support_scrollbar_at_bottom(&blank), None);

        // Synthetic scrollbar thumb at top (`y=180..240`).
        let mut top_bar = blank.clone();
        for y in 180..=240u32 {
            for x in 1246..=1263u32 {
                top_bar.put_pixel(x, y, Rgb([245, 245, 248]));
            }
        }
        assert_eq!(support_scrollbar_at_bottom(&top_bar), Some(false));

        // Synthetic scrollbar thumb at bottom (`y=640..700`).
        let mut bot_bar = blank.clone();
        for y in 640..=700u32 {
            for x in 1246..=1263u32 {
                bot_bar.put_pixel(x, y, Rgb([245, 245, 248]));
            }
        }
        assert_eq!(support_scrollbar_at_bottom(&bot_bar), Some(true));

        // Real CN Support screenshot regression (`artifacts/raw/08_support.png` has scrollbar at top).
        let sample_path =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/08_support.png");
        if let Ok(img) = image::open(&sample_path) {
            let rgb = img.to_rgb8();
            assert_eq!(
                support_scrollbar_at_bottom(&rgb),
                Some(false),
                "08_support.png scrollbar at top must NOT be reported as bottom"
            );
        }
    }

    #[test]
    fn strict_tactic_row_qualifies_enforces_same_servant_and_tiered_level_bar() {
        let prefs = vec!["赫拉克勒斯".to_string()];
        let mk = |name: &str, lv: Option<u32>, np: Option<u32>, skills: Option<[u32; 3]>| SupportRow {
            anchor_y: 240,
            servant_name: name.into(),
            level: lv,
            np_level: np,
            skills,
            click: (480, 240),
        };

        let herc_120 = mk("赫拉克勒斯", Some(120), Some(5), Some([10, 10, 10]));
        let herc_100 = mk("赫拉克勒斯", Some(100), Some(5), Some([10, 10, 10]));
        let herc_100_rot = mk("赫拉克勒斯", Some(100), Some(5), None);
        let herc_100_np4 = mk("赫拉克勒斯", Some(100), Some(4), Some([10, 10, 10]));
        let herc_100_sk9 = mk("赫拉克勒斯", Some(100), Some(5), Some([10, 9, 10]));
        let ibuki_120 = mk("伊吹童子", Some(120), Some(5), Some([10, 10, 10]));

        // Pass 0 (strict Lv.120 NP5 10/10/10)
        assert!(strict_tactic_row_qualifies(&herc_120, &prefs, 120, 5, [10, 10, 10]));
        assert!(!strict_tactic_row_qualifies(&herc_100, &prefs, 120, 5, [10, 10, 10]));
        assert!(!strict_tactic_row_qualifies(&ibuki_120, &prefs, 120, 5, [10, 10, 10]));

        // Refresh >= 1 (relaxed Lv.100 NP5 10/10/10, STILL same servant only!)
        assert!(strict_tactic_row_qualifies(&herc_100, &prefs, 100, 5, [10, 10, 10]));
        assert!(strict_tactic_row_qualifies(&herc_100_rot, &prefs, 100, 5, [10, 10, 10]));
        assert!(!strict_tactic_row_qualifies(&herc_100_np4, &prefs, 100, 5, [10, 10, 10]));
        assert!(!strict_tactic_row_qualifies(&herc_100_sk9, &prefs, 100, 5, [10, 10, 10]));
        assert!(!strict_tactic_row_qualifies(&ibuki_120, &prefs, 100, 5, [10, 10, 10]));
    }

    #[test]
    fn plan_a_instant_pick_edge_clipping_and_single_char_ocr_typo_tolerance() {
        assert!(servant_name_matches("伊吹童于", "伊吹童子"));
        assert!(!servant_name_matches("梅芙", "梅林"));

        let mk = |ay: i32, lv: Option<u32>, np: Option<u32>, sk: Option<[u32; 3]>| SupportRow {
            anchor_y: ay,
            servant_name: "U-奥尔加玛丽".into(),
            level: lv,
            np_level: np,
            skills: sk,
            click: (480, ay),
        };
        // Plan A fast-stop bar accepts Lv.118 NP5 carry immediately, rejects Lv.110 NP5 or NP2.
        assert!(is_instant_pick_carry(&mk(300, Some(118), Some(5), Some([10, 10, 10])), 232));
        assert!(!is_instant_pick_carry(&mk(300, Some(110), Some(5), Some([10, 10, 10])), 228));
        assert!(!is_instant_pick_carry(&mk(300, Some(120), Some(2), Some([10, 10, 10])), 246));

        // Edge clipping detection triggers only when the corresponding stat is missing at edge.
        assert_eq!(mk(230, None, Some(5), Some([10, 10, 10])).edge_clip_tag(), Some("clipped_top"));
        assert_eq!(mk(230, Some(120), Some(5), Some([10, 10, 10])).edge_clip_tag(), None);
        assert_eq!(mk(693, Some(64), None, None).edge_clip_tag(), Some("clipped_bot"));
        assert_eq!(mk(499, Some(55), Some(3), Some([6, 5, 3])).edge_clip_tag(), None);
    }

    #[test]
    fn farm_support_override_resolves_aliases_and_auto_selects_class_tab() {
        assert_eq!(
            resolve_support_alias_and_class("C呆"),
            ("阿尔托莉雅·卡斯特".to_string(), Some("caster"))
        );
        assert_eq!(
            resolve_support_alias_and_class("杀狐"),
            ("光之高扬斯卡娅".to_string(), Some("assassin"))
        );
        assert_eq!(
            resolve_support_alias_and_class("奥伯龙"),
            ("奥伯龙".to_string(), Some("extra"))
        );
        assert_eq!(
            resolve_support_alias_and_class("水伊吹"),
            ("伊吹童子".to_string(), Some("berserker"))
        );

        let base = SupportConfig {
            min_level: 100,
            min_np_level: 3,
            skill_min: [10, 10, 10],
            ..Default::default()
        };
        let castoria_cfg = base.with_farm_override("C呆");
        assert!(!castoria_cfg.smart_selection);
        assert_eq!(castoria_cfg.class_filter, "caster");
        assert_eq!(castoria_cfg.servant_names, vec!["阿尔托莉雅·卡斯特"]);
        assert_eq!(castoria_cfg.min_level, 90);
        assert_eq!(castoria_cfg.min_np_level, 0);
        assert!(castoria_cfg.stats_ok(Some(90), Some(1), Some([10, 10, 10])));
    }

    #[test]
    fn grand_duel_class_restriction_selects_10_tab_caster_coordinate() {
        let ocr = vec![
            crate::vision_ocr::OcrBox {
                text: "「编制限制」".into(),
                x0: 290.0,
                y0: 24.0,
                x1: 420.0,
                y1: 52.0,
                score: 0.98,
            },
            crate::vision_ocr::OcrBox {
                text: "只可编入魔术师".into(),
                x0: 290.0,
                y0: 54.0,
                x1: 440.0,
                y1: 82.0,
                score: 0.98,
            },
            crate::vision_ocr::OcrBox {
                text: "合".into(),
                x0: 620.0,
                y0: 112.0,
                x1: 654.0,
                y1: 144.0,
                score: 0.98,
            },
        ];
        let blank = RgbImage::new(1280, 720);
        assert_eq!(detect_support_restricted_class(&ocr), Some("caster"));
        assert!(!has_recommend_support_tab_in_ocr(&blank, &ocr));
        assert_eq!(
            support_class_tab_pos_with_layout("caster", false),
            Some((429, 128))
        );
        assert_eq!(
            support_class_tab_pos_with_layout("caster", true),
            Some((455, 128))
        );
    }

    #[test]
    fn sole_lit_class_tab_finder_locates_exact_center_without_hardcoded_coords() {
        let mut frame = RgbImage::from_pixel(1280, 720, image::Rgb([40, 45, 55]));
        // Paint bright ALL (x=124) and Mix/合 (x=673) outside the 8-class strip, plus one lit icon at x=429.
        for cx in [124u32, 429, 673] {
            for y in 114..142 {
                for x in (cx - 22)..(cx + 22) {
                    frame.put_pixel(x, y, image::Rgb([235, 240, 250]));
                }
            }
        }
        let pos = find_sole_lit_class_tab_pos(&frame).expect("must detect sole lit icon");
        assert!((pos.0 - 429).abs() <= 2, "got pos={pos:?}");
        assert_eq!(pos.1, 128);
        assert_eq!(nearest_10_tab_class_name(pos.0), "caster");

        // Selected state with wide cyan glow around Caster (x=429) must STILL resolve to 429
        // so `is_support_class_selected_at` immediately passes instead of falling back to retries.
        for y in 108..156u32 {
            for x in (429 - 28)..(429 + 29) {
                frame.put_pixel(x, y, image::Rgb([70, 200, 250]));
            }
        }
        let selected_pos = find_sole_lit_class_tab_pos(&frame)
            .expect("must still detect sole lit icon after selection glow");
        assert!((selected_pos.0 - 429).abs() <= 2, "got selected_pos={selected_pos:?}");
        assert!(is_support_class_selected_at(&frame, selected_pos));
    }

    #[test]
    fn farm_override_expands_multi_ascension_aliases_for_aesc() {
        let cfg = SupportConfig::default().with_farm_override("雨之魔女梣");
        assert_eq!(cfg.class_filter, "caster");
        assert!(!cfg.smart_selection);
        let targets = cfg.target_names();
        assert!(targets.contains(&"雨之魔女梣"), "targets={targets:?}");
        assert!(targets.contains(&"救世主梣"), "targets={targets:?}");
        assert!(targets.contains(&"水妃摩根"), "targets={targets:?}");

        let ctx = SupportEvalContext {
            active_tab: "caster".into(),
            ..Default::default()
        };
        let row = SupportRow {
            anchor_y: 240,
            servant_name: "水妃摩根".to_string(),
            level: Some(120),
            np_level: Some(5),
            skills: Some([10, 10, 10]),
            click: (300, 240),
        };
        let (_score, sid) = cfg
            .score_row(&row, &ctx)
            .expect("水妃摩根 must match 雨之魔女梣 override");
        assert_eq!(sid, 385);
    }

    #[test]
    fn script_hint_allows_pure_support_and_enforces_skill_targeting() {
        let cfg = SupportConfig::default();
        let make_row = |name: &str, lv: u32, np: u32| SupportRow {
            anchor_y: 240,
            servant_name: name.to_string(),
            level: Some(lv),
            np_level: Some(np),
            skills: Some([10, 10, 10]),
            click: (300, 240),
        };

        // Pure-support script for Castoria: slot 2 casts S1 (no target), S2->slot1, S3->slot1, no NP.
        let sup_script = fgo_battle::parse_battle_script("gh1i14").expect("valid");
        let sup_hint = fgo_battle::infer_script_support_hint(&sup_script, 2);
        let sup_ctx = SupportEvalContext {
            active_tab: "caster".into(),
            script_hint: Some(sup_hint),
            ..Default::default()
        };
        let (castoria_sc, castoria_id) = cfg
            .score_row(&make_row("阿尔托莉雅·卡斯特", 90, 1), &sup_ctx)
            .expect("Lv.90 NP1 Castoria must qualify under pure-support script hint");
        assert_eq!(castoria_id, 284);
        assert!(castoria_sc >= SMART_PICK_THRESHOLD, "castoria_sc={castoria_sc}");
        assert_eq!(
            cfg.score_row(&make_row("水妃摩根", 120, 5), &sup_ctx),
            None,
            "Aesc must be rejected when script requires single-ally S2/S3"
        );

        // DPS script for Aesc: slot 2 casts S1/S2/S3 (all non-single-ally) + NP.
        let dps_script = fgo_battle::parse_battle_script("hgf3deajx22fd36,ib3e6").expect("valid");
        let dps_hint = fgo_battle::infer_script_support_hint(&dps_script, 2);
        let dps_ctx = SupportEvalContext {
            active_tab: "caster".into(),
            script_hint: Some(dps_hint),
            ..Default::default()
        };
        let (_aesc_sc, aesc_id) = cfg
            .score_row(&make_row("水妃摩根", 120, 5), &dps_ctx)
            .expect("Aesc must match DPS script hint");
        assert_eq!(aesc_id, 385);
        assert_eq!(
            cfg.score_row(&make_row("阿尔托莉雅·卡斯特", 120, 5), &dps_ctx),
            None,
            "Castoria must be rejected under Aesc DPS script hint"
        );
    }
}
