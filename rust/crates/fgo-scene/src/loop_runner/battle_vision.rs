//! Per-frame `BattleVision` implementation and predicted-vs-actual damage calibration helpers.

use std::cell::Cell;

use fgo_battle::{
    BattleCalibration, BattleVision, ServantRuntimeStats, UNKNOWN, reconcile_np_observation,
};
use fgo_detect::{BuffIconFlags, Detect};
use image::RgbImage;

use crate::ocr_rois::OcrRoiConfig;
use crate::quest_intel::{EnemyIntel, QuestIntelBank};
use crate::vision_ocr::{
    BattleNumericHudOcr, NumericOcrMode, OcrBox, ocr_roi, read_int_roi_with_mode,
    read_np_roi_with_mode, read_stage_pair_with_mode,
};

pub(super) struct FrameBattleVision<'a> {
    detect: &'a Detect,
    frame: &'a RgbImage,
    ocr_rois: &'a OcrRoiConfig,
    field_servants: [i32; 3],
    runtime_stats: [ServantRuntimeStats; 3],
    skill_cd: [[u8; 3]; 3],
    backline_servants: Vec<i32>,
    backline_runtime: Vec<ServantRuntimeStats>,
    backline_np: Vec<i32>,
    backline_hp: Vec<i32>,
    upcoming_max_hp: Option<i32>,
    upcoming_waves: Vec<[i32; 3]>,
    upcoming_wave_enemies: Vec<Vec<fgo_battle::UpcomingEnemySpec>>,
    cached_hougu_ready: Option<[bool; 3]>,
    on_command_screen: bool,
    np_seal_scanned: bool,
    turn_sealed_np: [bool; 3],
    enemy_np_resist: (u8, u8),
    enemy_pierce_nuke: bool,
    peeked_hand: Option<([i32; 5], [usize; 5], [i32; 5])>,
    reuse_peeked_on_command: bool,
    enemy_class: Option<u8>,
    fallback_np: [i32; 3],
    numeric_ocr_mode: NumericOcrMode,
    mystic_code: Option<(u32, u8)>,
    master_skill_cd: [u8; 3],
    calibration: Option<&'a BattleCalibration>,
    quest_intel: Option<(&'a QuestIntelBank, String)>,
    battle_turn: u32,
    stage_cache: Cell<Option<(i32, i32)>>,
    field: Option<fgo_battle::policy::FieldDamageBonus>,
    np_cache: [Cell<Option<i32>>; 3],
    enemy_hp_cache: [Cell<Option<i32>>; 3],
    servant_hp_cache: [Cell<Option<i32>>; 3],
    stars_cache: Cell<Option<i32>>,
    wave_rem_cache: Cell<Option<i32>>,
    enemy_class_cache: [Cell<Option<Option<u8>>>; 3],
    enemy_buffs_cache: [Cell<Option<BuffIconFlags>>; 3],
    ally_buffs_cache: [Cell<Option<BuffIconFlags>>; 3],
    hougu_sealed_cache: Cell<Option<[bool; 3]>>,
    card_color_cache: Cell<Option<[i32; 5]>>,
    card_groups_cache: Cell<Option<[usize; 5]>>,
    card_crit_cache: Cell<Option<[i32; 5]>>,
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
            backline_servants: Vec::new(),
            backline_runtime: Vec::new(),
            backline_np: Vec::new(),
            backline_hp: Vec::new(),
            upcoming_max_hp,
            upcoming_waves,
            upcoming_wave_enemies: Vec::new(),
            cached_hougu_ready: None,
            on_command_screen: false,
            np_seal_scanned: false,
            turn_sealed_np: [false; 3],
            enemy_np_resist: (0, 0),
            enemy_pierce_nuke: false,
            peeked_hand: None,
            reuse_peeked_on_command: false,
            enemy_class: None,
            fallback_np: [UNKNOWN; 3],
            numeric_ocr_mode: NumericOcrMode::Accurate,
            mystic_code: None,
            master_skill_cd: [0; 3],
            calibration: None,
            quest_intel: None,
            battle_turn: 0,
            stage_cache: Cell::new(None),
            field: None,
            np_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            enemy_hp_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            servant_hp_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            stars_cache: Cell::new(None),
            wave_rem_cache: Cell::new(None),
            enemy_class_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            enemy_buffs_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            ally_buffs_cache: [Cell::new(None), Cell::new(None), Cell::new(None)],
            hougu_sealed_cache: Cell::new(None),
            card_color_cache: Cell::new(None),
            card_groups_cache: Cell::new(None),
            card_crit_cache: Cell::new(None),
        }
    }

    pub(super) fn with_backline(
        mut self,
        servants: Vec<i32>,
        runtime: Vec<ServantRuntimeStats>,
        np: Vec<i32>,
        hp: Vec<i32>,
    ) -> Self {
        self.backline_servants = servants;
        self.backline_runtime = runtime;
        self.backline_np = np;
        self.backline_hp = hp;
        self
    }

    pub(super) fn with_quest_intel(
        mut self,
        bank: &'a QuestIntelBank,
        quest_key: impl Into<String>,
    ) -> Self {
        self.quest_intel = Some((bank, quest_key.into()));
        self
    }

    pub(super) fn with_upcoming_wave_enemies(
        mut self,
        waves: Vec<Vec<fgo_battle::UpcomingEnemySpec>>,
    ) -> Self {
        self.upcoming_wave_enemies = waves;
        self
    }

    pub(super) fn with_battle_turn(mut self, battle_turn: u32) -> Self {
        self.battle_turn = battle_turn;
        self
    }

    fn enemy_buffs(&self, pos: usize) -> BuffIconFlags {
        if pos >= 3 {
            return BuffIconFlags::default();
        }
        if let Some(cached) = self.enemy_buffs_cache[pos].get() {
            return cached;
        }
        let flags = if self.get_enemy_hp(pos) > 0 {
            self.detect.get_enemy_buff_icons(self.frame, pos)
        } else {
            BuffIconFlags::default()
        };
        self.enemy_buffs_cache[pos].set(Some(flags));
        flags
    }

    fn ally_buffs(&self, pos: usize) -> BuffIconFlags {
        if pos >= 3 || self.on_command_screen {
            return BuffIconFlags::default();
        }
        if let Some(cached) = self.ally_buffs_cache[pos].get() {
            return cached;
        }
        let flags = if self.field_servants[pos] > 0 {
            self.detect.get_ally_buff_icons(self.frame, pos)
        } else {
            BuffIconFlags::default()
        };
        self.ally_buffs_cache[pos].set(Some(flags));
        flags
    }

    fn enemy_world_intel(&self, pos: usize) -> Option<EnemyIntel> {
        let (bank, key) = self.quest_intel.as_ref()?;
        let hp = self.get_enemy_hp(pos);
        if hp <= 0 {
            return None;
        }
        let stage = self.get_stage();
        let cls = self.get_enemy_class(pos);
        let bb = self.get_enemy_break_bars(pos);
        bank.match_enemy_world_intel(key, stage, hp, cls, bb)
    }

    pub(super) fn with_fallback_np(mut self, fallback_np: [i32; 3]) -> Self {
        self.fallback_np = fallback_np;
        self
    }

    pub(super) fn with_numeric_ocr_mode(mut self, mode: NumericOcrMode) -> Self {
        self.numeric_ocr_mode = mode;
        self
    }

    pub(super) fn with_numeric_hud(self, hud: BattleNumericHudOcr) -> Self {
        self.stage_cache.set(Some(hud.stage_pair_or_default()));
        for i in 0..3 {
            self.enemy_hp_cache[i].set(Some(hud.enemy_hp[i].unwrap_or(UNKNOWN)));
        }
        if hud.has_bottom_hud {
            for i in 0..3 {
                self.servant_hp_cache[i].set(Some(hud.servant_hp[i].unwrap_or(UNKNOWN)));
                // Store raw OCR reading (`UNKNOWN` when unread); `get_field_servant_np` applies
                // `self.fallback_np[i]` dynamically so builder order never matters.
                self.np_cache[i].set(Some(hud.servant_np[i].unwrap_or(UNKNOWN)));
            }
            self.stars_cache.set(Some(hud.crit_stars.unwrap_or(0)));
        }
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

    pub(super) fn with_np_seal_scanned(mut self, scanned: bool) -> Self {
        self.np_seal_scanned = scanned;
        self
    }

    pub(super) fn with_turn_sealed_np(mut self, turn_sealed_np: [bool; 3]) -> Self {
        self.turn_sealed_np = turn_sealed_np;
        self
    }

    pub(super) fn with_enemy_np_resist(mut self, enemy_np_resist: (u8, u8)) -> Self {
        self.enemy_np_resist = enemy_np_resist;
        self
    }

    pub(super) fn with_enemy_pierce_nuke(mut self, enemy_pierce_nuke: bool) -> Self {
        self.enemy_pierce_nuke = enemy_pierce_nuke;
        self
    }

    pub(super) fn with_peeked_hand(
        mut self,
        peeked: Option<([i32; 5], [usize; 5], [i32; 5])>,
    ) -> Self {
        self.peeked_hand = peeked;
        self
    }

    pub(super) fn with_reused_command_hand(
        mut self,
        peeked: Option<([i32; 5], [usize; 5], [i32; 5])>,
    ) -> Self {
        self.peeked_hand = peeked;
        self.reuse_peeked_on_command = peeked.is_some();
        self
    }

    pub(super) fn with_card_owners(self, slots: [usize; 5]) -> Self {
        self.card_groups_cache.set(Some(slots));
        self
    }

    pub(super) fn with_enemy_class(mut self, enemy_class: Option<u8>) -> Self {
        self.enemy_class = enemy_class.filter(|&c| c > 0);
        self
    }

    pub(super) fn with_field(mut self, field: Option<fgo_battle::policy::FieldDamageBonus>) -> Self {
        self.field = field;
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
    fn field_damage_bonus(&self) -> Option<fgo_battle::policy::FieldDamageBonus> {
        self.field.filter(|_| self.stage_pair() == (1, 1))
    }

    fn get_stage(&self) -> i32 {
        self.stage_pair().0
    }

    fn get_stage_total(&self) -> i32 {
        self.stage_pair().1
    }

    fn get_field_servant(&self, pos: usize) -> i32 {
        if pos < 3 { self.field_servants[pos] } else { 0 }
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
        if self.field_servants[pos] == 0 && self.field_servants.iter().any(|&id| id > 0) {
            return UNKNOWN;
        }
        let raw = if let Some(cached) = self.np_cache[pos].get() {
            cached
        } else if self.on_command_screen {
            // Command cards cover the bottom NP HUD on `BattleCommand`; avoid wasted OCR.
            UNKNOWN
        } else {
            let r = self.ocr_rois.servant_np[pos];
            let v = read_np_roi_with_mode(self.frame, r, self.numeric_ocr_mode).unwrap_or(UNKNOWN);
            self.np_cache[pos].set(Some(v));
            v
        };
        let pixel_ready = match self.cached_hougu_ready {
            Some(ready) if self.on_command_screen => {
                ready[pos] || self.detect.is_hougu_ready(self.frame)[pos]
            }
            Some(ready) => ready[pos],
            None => self.detect.is_hougu_ready(self.frame)[pos],
        };
        let sealed = self.is_hougu_sealed()[pos];
        reconcile_np_observation(raw, self.fallback_np[pos], pixel_ready, sealed)
    }

    fn get_field_servant_hp(&self, pos: usize) -> i32 {
        if pos >= 3 {
            return UNKNOWN;
        }
        if self.field_servants[pos] == 0 && self.field_servants.iter().any(|&id| id > 0) {
            return 0;
        }
        if let Some(cached) = self.servant_hp_cache[pos].get() {
            return cached;
        }
        if self.on_command_screen {
            // Command cards cover the bottom servant HP HUD on `BattleCommand`; avoid wasted OCR.
            return UNKNOWN;
        }
        let r = self.ocr_rois.servant_hp[pos];
        let v = read_int_roi_with_mode(self.frame, r, 0, 9_999_999, self.numeric_ocr_mode)
            .unwrap_or(UNKNOWN);
        self.servant_hp_cache[pos].set(Some(v));
        v
    }

    fn skill_cooldown(&self, slot: usize, skill: usize) -> Option<u8> {
        let cd = *self.skill_cd.get(slot)?.get(skill)?;
        (cd > 0 || self.is_skill_ready(slot, skill)).then_some(cd)
    }

    fn master_cooldown(&self, skill: usize) -> Option<u8> {
        self.master_skill_cd.get(skill).copied()
    }

    fn is_skill_ready(&self, servant: usize, skill: usize) -> bool {
        if servant >= 3 || skill >= 3 || self.skill_cd[servant][skill] > 0 {
            return false;
        }
        if self.field_servants[servant] == 0 && self.field_servants.iter().any(|&id| id > 0) {
            return false;
        }
        if self.on_command_screen {
            return true;
        }
        self.detect.is_skill_ready(self.frame, servant, skill)
    }

    fn is_hougu_ready(&self) -> [bool; 3] {
        // On `BattleCommand`, prefer the unobstructed `BattleSkill` pre-attack snapshot when
        // available, while merging live bottom-bar readiness (`pre[i] || live[i]`) as a
        // defense-in-depth recovery if a post-skill transition frame missed a ready slot.
        let mut out = if let Some(pre) = self.cached_hougu_ready {
            if self.on_command_screen {
                let live = self.detect.is_hougu_ready(self.frame);
                std::array::from_fn(|i| pre[i] || live[i])
            } else {
                pre
            }
        } else {
            let pixel_ready = self.detect.is_hougu_ready(self.frame);
            std::array::from_fn(|i| self.get_field_servant_np(i) >= 100 || pixel_ready[i])
        };
        let has_known_frontline = self.field_servants.iter().any(|&id| id > 0);
        // Always apply per-turn sealed-NP blacklist; on `BattleCommand` frames that have NOT
        // already been scanned by `scan_and_record_sealed_np_slots`, run cached NP-seal checks.
        if self.on_command_screen && !self.np_seal_scanned {
            let sealed = self.is_hougu_sealed();
            for i in 0..3 {
                if sealed[i] || (has_known_frontline && self.field_servants[i] == 0) {
                    out[i] = false;
                }
            }
        } else {
            for i in 0..3 {
                if self.turn_sealed_np[i] || (has_known_frontline && self.field_servants[i] == 0) {
                    out[i] = false;
                }
            }
        }
        out
    }

    fn is_hougu_sealed(&self) -> [bool; 3] {
        if !self.on_command_screen || self.np_seal_scanned {
            return self.turn_sealed_np;
        }
        if let Some(cached) = self.hougu_sealed_cache.get() {
            return cached;
        }
        let sealed = std::array::from_fn(|i| {
            self.turn_sealed_np[i]
                || is_hougu_sealed_ocr(self.frame, i)
                || self.detect.is_hougu_sealed(self.frame, i)
        });
        self.hougu_sealed_cache.set(Some(sealed));
        sealed
    }

    fn get_enemy_np_resist(&self) -> (u8, u8) {
        self.enemy_np_resist
    }

    fn has_enemy_pierce_nuke_this_turn(&self) -> bool {
        self.enemy_pierce_nuke
    }

    fn get_card_color(&self) -> [i32; 5] {
        if !self.on_command_screen || self.reuse_peeked_on_command {
            if let Some((cols, _, _)) = self.peeked_hand {
                return cols;
            }
        }
        if let Some(cached) = self.card_color_cache.get() {
            return cached;
        }
        let cols = self.detect.get_card_color(self.frame);
        self.card_color_cache.set(Some(cols));
        cols
    }

    fn get_card_groups(&self) -> [usize; 5] {
        if !self.on_command_screen || self.reuse_peeked_on_command {
            if let Some((_, grps, _)) = self.peeked_hand {
                return grps;
            }
        }
        self.card_groups_cache.get().unwrap_or_else(|| self.detect.get_card_groups(self.frame))
    }

    fn is_card_sealed(&self) -> [bool; 5] {
        self.detect.is_card_sealed(self.frame)
    }

    fn get_card_resist(&self) -> [i32; 8] {
        self.detect.get_card_resist(self.frame)
    }

    fn get_card_critical_rate(&self) -> [i32; 5] {
        if !self.on_command_screen || self.reuse_peeked_on_command {
            if let Some((_, _, crit)) = self.peeked_hand {
                return crit;
            }
        }
        if let Some(cached) = self.card_crit_cache.get() {
            return cached;
        }
        let crits = self.detect.get_card_critical_rate(self.frame);
        self.card_crit_cache.set(Some(crits));
        crits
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

    fn upcoming_wave_enemies(&self) -> Vec<Vec<fgo_battle::UpcomingEnemySpec>> {
        self.upcoming_wave_enemies.clone()
    }

    fn get_enemy_class(&self, pos: usize) -> Option<u8> {
        if let Some(c) = self.enemy_class {
            return Some(c);
        }
        if pos >= 3 {
            return None;
        }
        if let Some(cached) = self.enemy_class_cache[pos].get() {
            return cached;
        }
        let detected = if self.get_enemy_hp(pos) > 0 {
            ocr_enemy_class_slot(self.frame, pos)
        } else {
            None
        };
        self.enemy_class_cache[pos].set(Some(detected));
        detected
    }

    fn get_enemy_bar_hps(&self, pos: usize) -> Vec<i32> {
        let bb = self.get_enemy_break_bars(pos);
        if bb == 0 {
            return Vec::new();
        }
        self.enemy_world_intel(pos)
            .map(|en| en.remaining_bar_hps(bb))
            .unwrap_or_default()
    }

    fn get_enemy_break_triggers(&self, pos: usize) -> Vec<Vec<fgo_battle::BreakTrigger>> {
        let bb = self.get_enemy_break_bars(pos);
        if bb == 0 {
            return Vec::new();
        }
        self.enemy_world_intel(pos)
            .map(|en| en.remaining_break_triggers(bb))
            .unwrap_or_default()
    }

    fn get_enemy_np_is_aoe(&self, pos: usize) -> bool {
        self.enemy_world_intel(pos).is_some_and(|en| en.np_is_aoe)
    }

    fn get_enemy_np_pre_buff_clear(&self, pos: usize) -> bool {
        self.enemy_world_intel(pos)
            .is_some_and(|en| en.np_pre_buff_clear)
    }

    fn get_enemy_t1_pre_attack_buff_clear(&self, pos: usize) -> u8 {
        if self.battle_turn <= 1 {
            self.enemy_world_intel(pos)
                .map_or(0, |en| en.t1_pre_attack_buff_clear)
        } else {
            0
        }
    }

    fn get_enemy_base_atk(&self, pos: usize) -> i32 {
        self.enemy_world_intel(pos).map_or(0, |en| en.atk)
    }

    fn get_enemy_attribute(&self, pos: usize) -> u8 {
        self.enemy_world_intel(pos).map_or(0, |en| en.attribute)
    }

    fn get_enemy_traits(&self, pos: usize) -> u64 {
        self.enemy_world_intel(pos).map_or(0, |en| en.traits)
    }

    fn get_enemy_invul_turns(&self, pos: usize) -> u8 {
        if self.enemy_buffs(pos).invincible {
            1
        } else {
            0
        }
    }

    fn get_enemy_evade_turns(&self, pos: usize) -> u8 {
        if self.enemy_buffs(pos).evade { 1 } else { 0 }
    }

    fn get_enemy_def_up_pct(&self, pos: usize) -> i32 {
        if self.enemy_buffs(pos).def_up { 30 } else { 0 }
    }

    fn get_enemy_guts(&self, pos: usize) -> i32 {
        if self.enemy_buffs(pos).guts {
            10_000
        } else {
            0
        }
    }

    fn get_ally_observed_defense(&self, pos: usize) -> (bool, bool, bool) {
        let b = self.ally_buffs(pos);
        (b.solemn_def, b.invincible, b.evade)
    }

    fn get_ally_pierce_invul(&self, pos: usize) -> bool {
        self.ally_buffs(pos).pierce_invul
    }

    fn get_ally_sure_hit(&self, pos: usize) -> bool {
        self.ally_buffs(pos).sure_hit
    }

    fn get_mystic_code(&self) -> Option<(u32, u8)> {
        self.mystic_code
    }

    fn is_master_skill_ready(&self, skill: usize) -> bool {
        skill < 3 && self.master_skill_cd[skill] == 0
    }

    fn get_backline_len(&self) -> usize {
        self.backline_servants.len()
    }

    fn get_backline_servant(&self, idx: usize) -> i32 {
        self.backline_servants.get(idx).copied().unwrap_or(0)
    }

    fn get_backline_servant_np(&self, idx: usize) -> i32 {
        self.backline_np.get(idx).copied().unwrap_or(0)
    }

    fn get_backline_servant_hp(&self, idx: usize) -> i32 {
        self.backline_hp.get(idx).copied().unwrap_or(UNKNOWN)
    }

    fn get_backline_servant_runtime(&self, idx: usize) -> ServantRuntimeStats {
        self.backline_runtime
            .get(idx)
            .copied()
            .unwrap_or_default()
    }

    fn get_np_dmg_scale(&self, servant_id: i32) -> f64 {
        self.calibration.map_or(1.0, |c| c.np_dmg_scale(servant_id))
    }

    fn get_facecard_dmg_scale(&self) -> f64 {
        self.calibration
            .map_or(1.0, BattleCalibration::facecard_scale)
    }

    fn get_facecard_dmg_scale_for(&self, servant_id: i32) -> f64 {
        self.calibration
            .map_or(1.0, |c| c.facecard_scale_for(servant_id))
    }

    fn get_np_refund_scale(&self, servant_id: i32) -> f64 {
        self.calibration
            .map_or(1.0, |c| c.np_refund_scale(servant_id))
    }
}

/// Upscaled OCR check for live enemy class text printed beneath enemy `pos` (`0..=2`)'s
/// class diamond (e.g. `骑兵` / `剑兵` / `暗匿者`).
///
/// Handles both standard 3-enemy slots (`x ≈ 10 + 250*pos .. +95, y = 62..100`) and
/// giant Boss panels where the large class badge shifts slightly right (`x ≈ 240..365, y = 60..98`).
pub(crate) fn ocr_enemy_class_slot(frame: &RgbImage, pos: usize) -> Option<u8> {
    if pos >= 3 {
        return None;
    }
    let x0 = (250 * pos) as u32;
    let x1 = (x0 + 115).min(frame.width());
    for (y0, y1, scale) in [(62u32, 98u32, 3u32), (56u32, 108u32, 2u32)] {
        let boxes = ocr_roi(frame, x0, y0, x1, y1, scale);
        let combined: String = boxes.iter().map(|b| b.text.trim()).collect();
        if let Some(cid) = fgo_battle::parse_class_id(&combined) {
            return Some(cid);
        }
        if let Some(cid) = boxes
            .iter()
            .find_map(|b| fgo_battle::parse_class_id(b.text.trim()))
        {
            return Some(cid);
        }
    }
    // Also check slightly right-shifted giant boss label under the HP bar's left edge.
    let gx0 = (250 * pos + 15) as u32;
    let gx1 = (gx0 + 100).min(frame.width());
    let boxes = ocr_roi(frame, gx0, 62, gx1, 95, 4);
    let combined: String = boxes.iter().map(|b| b.text.trim()).collect();
    fgo_battle::parse_class_id(&combined).or_else(|| {
        boxes
            .iter()
            .find_map(|b| fgo_battle::parse_class_id(b.text.trim()))
    })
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
                "伤害校验(实测={actual_eff}/预测={pred_eff} 比值={ratio:.2}x 识别={tot}/裸伤={pred_raw})"
            ),
            None => format!("伤害校验(实测={actual_eff}/预测={pred_eff} 比值={ratio:.2}x)"),
        }
    } else if let Some(tot) = ocr_total {
        let ratio = if pred_raw > 0 {
            (tot as f64) / (pred_raw as f64)
        } else {
            0.0
        };
        format!("伤害校验(识别={tot}/裸伤={pred_raw} 比值={ratio:.2}x 已清>={before_sum})")
    } else {
        format!("伤害校验(已清>={before_sum}/裸伤={pred_raw})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_battle_vision_with_numeric_hud_respects_fallback_np_order_independently() {
        let detect = Detect::from_bank(std::collections::HashMap::new());
        let blank = RgbImage::new(1280, 720);
        let rois = OcrRoiConfig::default();
        let hud = BattleNumericHudOcr {
            enemy_hp: [Some(12_345), Some(67_890), None],
            servant_hp: [Some(15_000), Some(12_000), Some(11_000)],
            servant_np: [Some(100), None, Some(50)],
            stage_pair: Some((2, 3)),
            crit_stars: Some(27),
            has_bottom_hud: true,
        };

        // Builder order A: fallback_np first, then numeric_hud.
        let v_a = FrameBattleVision::new(
            &detect,
            &blank,
            &rois,
            [312, 284, 150],
            [ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_fallback_np([15, 80, 30])
        .with_numeric_hud(hud);

        // Builder order B: numeric_hud first, then fallback_np.
        let v_b = FrameBattleVision::new(
            &detect,
            &blank,
            &rois,
            [312, 284, 150],
            [ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_numeric_hud(hud)
        .with_fallback_np([15, 80, 30]);

        for v in [&v_a, &v_b] {
            assert_eq!(v.get_stage(), 2);
            assert_eq!(v.get_stage_total(), 3);
            assert_eq!(v.get_enemy_hp(0), 12_345);
            assert_eq!(v.get_enemy_hp(1), 67_890);
            assert_eq!(v.get_enemy_hp(2), UNKNOWN);
            assert_eq!(v.get_field_servant_hp(0), 15_000);
            assert_eq!(v.get_field_servant_hp(1), 12_000);
            assert_eq!(v.get_field_servant_hp(2), 11_000);
            assert_eq!(v.get_field_servant_np(0), 100);
            assert_eq!(v.get_field_servant_np(1), 80);
            assert_eq!(v.get_field_servant_np(2), 50);
            assert_eq!(v.get_stars(), 27);
        }

        // Top-bar only HUD on BattleCommand must never OCR covered bottom servant HP/NP.
        let cmd_hud = BattleNumericHudOcr {
            enemy_hp: [Some(9_399), None, None],
            stage_pair: Some((1, 2)),
            has_bottom_hud: false,
            ..Default::default()
        };
        let v_cmd = FrameBattleVision::new(
            &detect,
            &blank,
            &rois,
            [312, 284, 150],
            [ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_fallback_np([100, 65, UNKNOWN])
        .with_numeric_hud(cmd_hud)
        .with_command_screen(Some([true, false, false]), [false; 3]);
        assert_eq!(v_cmd.get_stage(), 1);
        assert_eq!(v_cmd.get_stage_total(), 2);
        assert_eq!(v_cmd.get_enemy_hp(0), 9_399);
        assert_eq!(v_cmd.get_field_servant_hp(0), UNKNOWN);
        assert_eq!(v_cmd.get_field_servant_np(0), 100);
        assert_eq!(v_cmd.get_field_servant_np(1), 65);
        assert_eq!(v_cmd.get_field_servant_np(2), UNKNOWN);
    }

    #[test]
    fn command_screen_uses_cached_skill_cooldown_instead_of_occluded_icons() {
        let detect = Detect::from_bank(std::collections::HashMap::new());
        let blank = RgbImage::new(1280, 720);
        let rois = OcrRoiConfig::default();
        let vision = FrameBattleVision::new(
            &detect,
            &blank,
            &rois,
            [312, 284, 150],
            [ServantRuntimeStats::default(); 3],
            [[0, 2, 0]; 3],
            None,
            Vec::new(),
        )
        .with_command_screen(Some([false; 3]), [false; 3]);

        assert!(vision.is_skill_ready(0, 0));
        assert!(!vision.is_skill_ready(0, 1));
        assert!(vision.is_skill_ready(1, 2));
    }

    #[test]
    fn command_screen_np_merge_keeps_overcharge_when_ready_pixel_conflicts_with_ocr() {
        let detect = Detect::from_bank(std::collections::HashMap::new());
        let blank = RgbImage::new(1280, 720);
        let rois = OcrRoiConfig::default();
        let hud = BattleNumericHudOcr {
            servant_np: [Some(0), None, None],
            ..Default::default()
        };
        let vision = FrameBattleVision::new(
            &detect,
            &blank,
            &rois,
            [312, 284, 150],
            [ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_fallback_np([300, UNKNOWN, UNKNOWN])
        .with_numeric_hud(hud)
        .with_command_screen(Some([true, false, false]), [false; 3]);

        assert_eq!(vision.get_field_servant_np(0), 300);
    }

    #[test]
    fn command_screen_recovers_live_np_bar_readiness_while_respecting_seals() {
        let detect = Detect::from_bank(std::collections::HashMap::new());
        let mut frame = RgbImage::new(1280, 720);
        // Paint slot 2's right-end NP bar bright white (`x: 245+319*2..262+319*2, y: 678..684`)
        // to simulate a settled BattleCommand frame after a stale pre-ATTACK snapshot missed slot 2.
        for y in 678..684u32 {
            for x in (245 + 319 * 2)..(262 + 319 * 2) {
                frame.put_pixel(x, y, image::Rgb([240, 230, 140]));
            }
        }
        let rois = OcrRoiConfig::default();
        let vision = FrameBattleVision::new(
            &detect,
            &frame,
            &rois,
            [284, 37, 385],
            [ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_fallback_np([100, UNKNOWN, UNKNOWN])
        .with_command_screen(Some([true, false, false]), [false; 3])
        .with_np_seal_scanned(true);

        assert_eq!(vision.is_hougu_ready(), [true, false, true]);
        assert_eq!(vision.get_field_servant_np(2), 100);

        // Sealed slot 2 must still be masked to `false` even when the NP bar is bright.
        let sealed_vision = FrameBattleVision::new(
            &detect,
            &frame,
            &rois,
            [284, 37, 385],
            [ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_fallback_np([100, UNKNOWN, UNKNOWN])
        .with_command_screen(Some([true, false, false]), [false, false, true])
        .with_np_seal_scanned(true);

        assert_eq!(sealed_vision.is_hougu_ready(), [true, false, false]);
    }
}
