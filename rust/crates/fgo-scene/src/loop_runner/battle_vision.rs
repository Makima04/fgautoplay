//! Per-frame `BattleVision` implementation and predicted-vs-actual damage calibration helpers.

use std::cell::Cell;

use fgo_battle::{BattleCalibration, BattleVision, ServantRuntimeStats, UNKNOWN};
use fgo_detect::Detect;
use image::RgbImage;

use crate::ocr_rois::OcrRoiConfig;
use crate::vision_ocr::{
    NumericOcrMode, OcrBox, ocr_roi, read_int_roi_with_mode, read_np_roi_with_mode,
    read_stage_pair_with_mode,
};

pub(super) struct FrameBattleVision<'a> {
    detect: &'a Detect,
    frame: &'a RgbImage,
    ocr_rois: &'a OcrRoiConfig,
    field_servants: [i32; 3],
    runtime_stats: [ServantRuntimeStats; 3],
    skill_cd: [[u8; 3]; 3],
    upcoming_max_hp: Option<i32>,
    upcoming_waves: Vec<[i32; 3]>,
    cached_hougu_ready: Option<[bool; 3]>,
    on_command_screen: bool,
    turn_sealed_np: [bool; 3],
    peeked_hand: Option<([i32; 5], [usize; 5], [i32; 5])>,
    field_portraits: [Option<[f64; fgo_detect::CARD_PORTRAIT_DIM]>; 3],
    card_lock_slot: Option<usize>,
    enemy_class: Option<u8>,
    fallback_np: [i32; 3],
    numeric_ocr_mode: NumericOcrMode,
    mystic_code: Option<(u32, u8)>,
    master_skill_cd: [u8; 3],
    calibration: Option<&'a BattleCalibration>,
    stage_cache: Cell<Option<(i32, i32)>>,
    np_cache: [Cell<Option<i32>>; 3],
    enemy_hp_cache: [Cell<Option<i32>>; 3],
    servant_hp_cache: [Cell<Option<i32>>; 3],
    stars_cache: Cell<Option<i32>>,
    wave_rem_cache: Cell<Option<i32>>,
}

impl<'a> FrameBattleVision<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        detect: &'a Detect,
        frame: &'a RgbImage,
        ocr_rois: &'a OcrRoiConfig,
        field_servants: [i32; 3],
        runtime_stats: [ServantRuntimeStats; 3],
        skill_cd: [[u8; 3]; 3],
        upcoming_max_hp: Option<i32>,
        upcoming_waves: Vec<[i32; 3]>,
    ) -> Self {
        Self {
            detect,
            frame,
            ocr_rois,
            field_servants,
            runtime_stats,
            skill_cd,
            upcoming_max_hp,
            upcoming_waves,
            cached_hougu_ready: None,
            on_command_screen: false,
            turn_sealed_np: [false; 3],
            peeked_hand: None,
            field_portraits: [None, None, None],
            card_lock_slot: None,
            enemy_class: None,
            fallback_np: [UNKNOWN; 3],
            numeric_ocr_mode: NumericOcrMode::Accurate,
            mystic_code: None,
            master_skill_cd: [0; 3],
            calibration: None,
            stage_cache: Cell::new(None),
            np_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            enemy_hp_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            servant_hp_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            stars_cache: Cell::new(None),
            wave_rem_cache: Cell::new(None),
        }
    }

    pub(super) fn with_fallback_np(mut self, fallback_np: [i32; 3]) -> Self {
        self.fallback_np = fallback_np;
        self
    }

    pub(super) fn with_numeric_ocr_mode(mut self, mode: NumericOcrMode) -> Self {
        self.numeric_ocr_mode = mode;
        self
    }

    pub(super) fn with_mystic_code(
        mut self,
        mystic_code: Option<(u32, u8)>,
        master_skill_cd: [u8; 3],
    ) -> Self {
        self.mystic_code = mystic_code;
        self.master_skill_cd = master_skill_cd;
        self
    }

    pub(super) fn with_calibration(mut self, calibration: &'a BattleCalibration) -> Self {
        self.calibration = Some(calibration);
        self
    }

    pub(super) fn with_command_screen(
        mut self,
        cached: Option<[bool; 3]>,
        turn_sealed_np: [bool; 3],
    ) -> Self {
        self.cached_hougu_ready = cached;
        self.on_command_screen = true;
        self.turn_sealed_np = turn_sealed_np;
        self
    }

    pub(super) fn with_turn_sealed_np(mut self, turn_sealed_np: [bool; 3]) -> Self {
        self.turn_sealed_np = turn_sealed_np;
        self
    }

    pub(super) fn with_peeked_hand(
        mut self,
        peeked: Option<([i32; 5], [usize; 5], [i32; 5])>,
    ) -> Self {
        self.peeked_hand = peeked;
        self
    }

    pub(super) fn with_field_portraits(
        mut self,
        portraits: [Option<[f64; fgo_detect::CARD_PORTRAIT_DIM]>; 3],
    ) -> Self {
        self.field_portraits = portraits;
        self
    }

    pub(super) fn with_card_lock_slot(mut self, slot: Option<usize>) -> Self {
        self.card_lock_slot = slot;
        self
    }

    pub(super) fn with_enemy_class(mut self, enemy_class: Option<u8>) -> Self {
        self.enemy_class = enemy_class.filter(|&c| c > 0);
        self
    }

    fn stage_pair(&self) -> (i32, i32) {
        if let Some(pair) = self.stage_cache.get() {
            return pair;
        }
        let pair =
            read_stage_pair_with_mode(self.frame, self.ocr_rois.stage_pair, self.numeric_ocr_mode);
        self.stage_cache.set(Some(pair));
        pair
    }
}

impl<'a> BattleVision for FrameBattleVision<'a> {
    fn get_stage(&self) -> i32 {
        self.stage_pair().0
    }

    fn get_stage_total(&self) -> i32 {
        self.stage_pair().1
    }

    fn get_field_servant(&self, pos: usize) -> i32 {
        if pos < 3 {
            self.field_servants[pos]
        } else {
            0
        }
    }

    fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
        if pos < 3 {
            self.runtime_stats[pos]
        } else {
            ServantRuntimeStats::default()
        }
    }

    fn get_enemy_hp(&self, pos: usize) -> i32 {
        if pos >= 3 {
            return 0;
        }
        if let Some(cached) = self.enemy_hp_cache[pos].get() {
            return cached;
        }
        let r = self.ocr_rois.enemy_hp[pos];
        let v = read_int_roi_with_mode(self.frame, r, 0, 9_999_999, self.numeric_ocr_mode)
            .unwrap_or(UNKNOWN);
        self.enemy_hp_cache[pos].set(Some(v));
        v
    }

    fn get_enemy_np(&self, pos: usize) -> (i32, i32) {
        self.detect.get_enemy_np(self.frame, pos)
    }

    fn get_enemy_break_bars(&self, pos: usize) -> u8 {
        self.detect.get_enemy_break_bars(self.frame, pos)
    }

    fn get_field_servant_np(&self, pos: usize) -> i32 {
        if pos >= 3 {
            return UNKNOWN;
        }
        if let Some(cached) = self.np_cache[pos].get() {
            return cached;
        }
        let r = self.ocr_rois.servant_np[pos];
        let v = read_np_roi_with_mode(self.frame, r, self.numeric_ocr_mode).unwrap_or_else(|| {
            if self.fallback_np[pos] >= 0 {
                self.fallback_np[pos]
            } else {
                UNKNOWN
            }
        });
        self.np_cache[pos].set(Some(v));
        v
    }

    fn get_field_servant_hp(&self, pos: usize) -> i32 {
        if pos >= 3 {
            return UNKNOWN;
        }
        if let Some(cached) = self.servant_hp_cache[pos].get() {
            return cached;
        }
        let r = self.ocr_rois.servant_hp[pos];
        let v = read_int_roi_with_mode(self.frame, r, 0, 9_999_999, self.numeric_ocr_mode)
            .unwrap_or(UNKNOWN);
        self.servant_hp_cache[pos].set(Some(v));
        v
    }

    fn is_skill_ready(&self, servant: usize, skill: usize) -> bool {
        if servant >= 3 || skill >= 3 || self.skill_cd[servant][skill] > 0 {
            return false;
        }
        self.detect.is_skill_ready(self.frame, servant, skill)
    }

    fn is_hougu_ready(&self) -> [bool; 3] {
        // On `BattleCommand`, prefer the unobstructed `BattleSkill` pre-attack snapshot when
        // available, falling back to OCR/pixel readiness on mid-battle takeovers (`turn=0`).
        let mut out = if let Some(pre) = self.cached_hougu_ready {
            pre
        } else {
            let pixel_ready = self.detect.is_hougu_ready(self.frame);
            std::array::from_fn(|i| self.get_field_servant_np(i) >= 100 || pixel_ready[i])
        };
        // Always apply per-turn sealed-NP blacklist, and on `BattleCommand` frames also run
        // NP-seal OCR/template checks (NP cards do not exist on `BattleSkill` frames).
        if self.on_command_screen {
            for i in 0..3 {
                if out[i] {
                    let sealed = self.turn_sealed_np[i]
                        || is_hougu_sealed_ocr(self.frame, i)
                        || self.detect.is_hougu_sealed(self.frame, i);
                    out[i] = !sealed;
                }
            }
        } else {
            for i in 0..3 {
                if self.turn_sealed_np[i] {
                    out[i] = false;
                }
            }
        }
        out
    }

    fn is_hougu_sealed(&self) -> [bool; 3] {
        if self.on_command_screen {
            std::array::from_fn(|i| {
                self.turn_sealed_np[i]
                    || is_hougu_sealed_ocr(self.frame, i)
                    || self.detect.is_hougu_sealed(self.frame, i)
            })
        } else {
            self.turn_sealed_np
        }
    }

    fn get_card_color(&self) -> [i32; 5] {
        if !self.on_command_screen {
            if let Some((cols, _, _)) = self.peeked_hand {
                return cols;
            }
        }
        self.detect.get_card_color(self.frame)
    }

    fn get_card_groups(&self) -> [usize; 5] {
        if !self.on_command_screen {
            if let Some((_, grps, _)) = self.peeked_hand {
                return grps;
            }
        }
        if let Some(slot) = self.card_lock_slot {
            return [slot.min(2); 5];
        }
        fgo_detect::match_card_groups_to_slots(self.frame, &self.field_portraits)
    }

    fn is_card_sealed(&self) -> [bool; 5] {
        self.detect.is_card_sealed(self.frame)
    }

    fn get_card_resist(&self) -> [i32; 8] {
        self.detect.get_card_resist(self.frame)
    }

    fn get_card_critical_rate(&self) -> [i32; 5] {
        if !self.on_command_screen {
            if let Some((_, _, crit)) = self.peeked_hand {
                return crit;
            }
        }
        self.detect.get_card_critical_rate(self.frame)
    }

    fn get_stars(&self) -> i32 {
        if self.on_command_screen {
            return 0;
        }
        if let Some(cached) = self.stars_cache.get() {
            return cached;
        }
        let v = read_int_roi_with_mode(
            self.frame,
            self.ocr_rois.crit_stars,
            0,
            99,
            self.numeric_ocr_mode,
        )
        .unwrap_or(0);
        self.stars_cache.set(Some(v));
        v
    }

    fn get_wave_remaining_enemies(&self) -> i32 {
        if self.on_command_screen {
            return UNKNOWN;
        }
        if let Some(cached) = self.wave_rem_cache.get() {
            return cached;
        }
        let [x0, y0, x1, y1] = self.ocr_rois.wave_remaining;
        let text: String = ocr_roi(self.frame, x0, y0, x1, y1, 2)
            .into_iter()
            .map(|b| b.text)
            .collect();
        // Require explicit Chinese reinforcement anchor (`还剩` / `剩` / `名`) so normal
        // single-boss waves never misread unrelated top-bar digits as giant reserves.
        let v = if text.contains("还剩") || text.contains("剩") || text.contains("名") {
            let tail = text
                .split_once("还剩")
                .or_else(|| text.split_once("剩"))
                .map(|(_, r)| r)
                .unwrap_or(text.as_str());
            let digits: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
            digits
                .parse::<i32>()
                .ok()
                .filter(|&n| (1..=99).contains(&n))
                .unwrap_or(UNKNOWN)
        } else {
            UNKNOWN
        };
        self.wave_rem_cache.set(Some(v));
        v
    }

    fn upcoming_wave_max_hp(&self) -> Option<i32> {
        self.upcoming_max_hp
    }

    fn upcoming_waves(&self) -> Vec<[i32; 3]> {
        self.upcoming_waves.clone()
    }

    fn get_enemy_class(&self, _pos: usize) -> Option<u8> {
        self.enemy_class
    }

    fn get_mystic_code(&self) -> Option<(u32, u8)> {
        self.mystic_code
    }

    fn is_master_skill_ready(&self, skill: usize) -> bool {
        skill < 3 && self.master_skill_cd[skill] == 0
    }

    fn get_np_dmg_scale(&self, servant_id: i32) -> f64 {
        self.calibration.map_or(1.0, |c| c.np_dmg_scale(servant_id))
    }

    fn get_facecard_dmg_scale(&self) -> f64 {
        self.calibration.map_or(1.0, BattleCalibration::facecard_scale)
    }

    fn get_facecard_dmg_scale_for(&self, servant_id: i32) -> f64 {
        self.calibration
            .map_or(1.0, |c| c.facecard_scale_for(servant_id))
    }

    fn get_np_refund_scale(&self, servant_id: i32) -> f64 {
        self.calibration.map_or(1.0, |c| c.np_refund_scale(servant_id))
    }
}

/// Upscaled OCR check for `宝具封印` / `无法行动` on NP card slot `pos` (`0..=2`) during `BattleCommand`.
pub(super) fn is_hougu_sealed_ocr(frame: &RgbImage, pos: usize) -> bool {
    if pos >= 3 {
        return true;
    }
    let x0 = 315 + (225 * pos) as u32;
    let x1 = x0 + 235;
    ocr_roi(frame, x0, 120, x1, 305, 2).iter().any(|b| {
        let t = b.text.trim();
        t.contains("封印")
            || t.contains("具封印")
            || t.contains("无法行动")
            || t.contains("宝具封")
            || t.contains("宝具不")
            || t.contains("无法行")
            || t.contains("行动不能")
            || t.contains("无法使用")
    })
}

/// Extract FGO total damage banner value (`总伤害：xxx`) from `Battle:Anim` OCR boxes.
/// Handles both inline (`总伤害 249236`) and split-box (`总伤害` + `340.005` / `579,398`).
pub fn parse_total_damage_from_ocr(boxes: &[OcrBox]) -> Option<i32> {
    fn parse_dmg_digits(s: &str) -> Option<i32> {
        let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() < 3 || digits.len() > 8 {
            return None;
        }
        let v: i32 = digits.parse().ok()?;
        (100..=50_000_000).contains(&v).then_some(v)
    }

    for (i, b) in boxes.iter().enumerate() {
        let t = b.text.trim();
        if !t.contains("总伤害") && !t.contains("总伤") {
            continue;
        }
        if let Some((_, tail)) = t.split_once("总伤害").or_else(|| t.split_once("总伤")) {
            if let Some(v) = parse_dmg_digits(tail) {
                return Some(v);
            }
        }
        if let Some(next) = boxes.get(i + 1) {
            if let Some(v) = parse_dmg_digits(&next.text) {
                return Some(v);
            }
        }
    }
    None
}

/// Format a compact predicted-vs-actual damage calibration line for `latest.log`.
pub(super) fn format_damage_check(
    pred_raw: i32,
    pred_eff: i32,
    before_hp: [i32; 3],
    after_wave: Option<(i32, [i32; 3])>,
    before_stage: i32,
    ocr_total: Option<i32>,
) -> String {
    let before_sum: i32 = before_hp.iter().filter(|&&h| h > 0).sum();
    let same_wave = after_wave.is_some_and(|(st, _)| st == before_stage);
    if same_wave {
        let after_hp = after_wave.unwrap().1;
        let after_sum: i32 = after_hp.iter().filter(|&&h| h > 0).sum();
        let actual_eff = (before_sum - after_sum).max(0);
        let ratio = if pred_eff > 0 {
            (actual_eff as f64) / (pred_eff as f64)
        } else {
            0.0
        };
        match ocr_total {
            Some(tot) => format!(
                "dmg_check(hp={actual_eff}/pred={pred_eff} r={ratio:.2}x ocr={tot}/raw={pred_raw})"
            ),
            None => format!("dmg_check(hp={actual_eff}/pred={pred_eff} r={ratio:.2}x)"),
        }
    } else if let Some(tot) = ocr_total {
        let ratio = if pred_raw > 0 {
            (tot as f64) / (pred_raw as f64)
        } else {
            0.0
        };
        format!("dmg_check(ocr={tot}/raw={pred_raw} r={ratio:.2}x cleared>={before_sum})")
    } else {
        format!("dmg_check(cleared>={before_sum}/raw={pred_raw})")
    }
}
