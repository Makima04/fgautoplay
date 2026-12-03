//! Online multi-wave lookahead battle policy (Closed-loop MPC + CRN Macro-Action Rollout).
//!
//! Instead of hand-coded single-turn thresholds, each turn builds a live `BattleSimEnv`
//! snapshot from `BattleVision` (real ATK/NP/CE/skill-lv/HP/CD + upcoming waves from
//! `QuestIntelBank`), generates 4–6 servant-agnostic Macro Plans (`SaveAll`, `SpendOne(slot)`,
//! `BurstAll`, `Survive`), and rolls each candidate forward across `K` shared random card-deal
//! seeds (Common Random Numbers) to maximize:
//!
//!   Score = win_rate * 1e6 - avg_turns * 1000 + avg_hp_ratio * 500 - skills_cast_t0 * 5

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use crate::mystic_codes::{MasterSkillEffect, master_skill_effect};
use crate::policy::{BattlePolicy, BattleVision, SkillAction, SkillKind, TurnPlanSummary};
use crate::servants_data::servant_spec;
use crate::sim_env::{BattleSimEnv, SimQuest, SimServant, TimedBuff, run_episode};
use crate::skill_effects::{SkillEffect, TargetMode, skill_effect_for_form};
use crate::turn::{ActiveBuffs, CardPlanHint, HeuristicPolicy, Turn, scale_by_skill_lv};

const CRN_SEEDS: [u64; 6] = [11, 29, 47, 71, 103, 137];
const DEFAULT_MAX_ROLLOUT_TURNS: u32 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroPlan {
    SaveAll,
    BuffsAndAuto,
    SpendOne(usize),
    BurstAll,
    Survive,
}

impl MacroPlan {
    pub fn label(self) -> &'static str {
        match self {
            MacroPlan::SaveAll => "SaveAll",
            MacroPlan::BuffsAndAuto => "BuffsAndAuto",
            MacroPlan::SpendOne(0) => "SpendOne(1)",
            MacroPlan::SpendOne(1) => "SpendOne(2)",
            MacroPlan::SpendOne(_) => "SpendOne(3)",
            MacroPlan::BurstAll => "BurstAll",
            MacroPlan::Survive => "Survive",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MacroEval {
    pub plan: MacroPlan,
    pub actions_label: String,
    pub win_rate: f64,
    pub avg_turns: f64,
    pub avg_hp_ratio: f64,
    pub score: f64,
}

fn format_atomic_actions(actions: &[SkillAction]) -> String {
    if actions.is_empty() {
        return "SaveAll".to_string();
    }
    actions
        .iter()
        .map(|a| match a.kind {
            SkillKind::Servant => {
                if a.target > 0 {
                    format!("S{}-{}(T{})", a.servant + 1, a.skill + 1, a.target)
                } else {
                    format!("S{}-{}", a.servant + 1, a.skill + 1)
                }
            }
            SkillKind::Master => {
                if a.target > 0 {
                    format!("M{}(T{})", a.skill + 1, a.target)
                } else {
                    format!("M{}", a.skill + 1)
                }
            }
            _ => "?".to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

pub struct LookaheadPolicy {
    turn: Turn,
    tracked_buffs: [Vec<TimedBuff>; 3],
    auto_master_skill: bool,
    rollout_seeds: usize,
    max_rollout_turns: u32,
    chosen_plan: MacroPlan,
    chosen_label: String,
    chosen_hint: CardPlanHint,
    last_evals: Vec<MacroEval>,
    last_elapsed_ms: f64,
    last_snapshot_summary: String,
    /// Cross-battle cache of winning atomic skill sequences keyed by setup fingerprint.
    /// Persists across `reset()` so identical setups prioritize proven paths first.
    path_cache: HashMap<u64, Vec<Vec<SkillAction>>>,
    /// Card-lock owner already activated earlier in the current turn (persists across `replan_skills`).
    active_card_lock_slot: Option<usize>,
}

impl Default for LookaheadPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl LookaheadPolicy {
    pub fn new() -> Self {
        Self {
            turn: Turn::new(),
            tracked_buffs: [Vec::new(), Vec::new(), Vec::new()],
            auto_master_skill: false,
            rollout_seeds: CRN_SEEDS.len(),
            max_rollout_turns: DEFAULT_MAX_ROLLOUT_TURNS,
            chosen_plan: MacroPlan::BurstAll,
            chosen_label: "BurstAll".to_string(),
            chosen_hint: CardPlanHint::Default,
            last_evals: Vec::new(),
            last_elapsed_ms: 0.0,
            last_snapshot_summary: String::new(),
            path_cache: HashMap::new(),
            active_card_lock_slot: None,
        }
    }

    pub fn with_auto_master_skill(mut self, enabled: bool) -> Self {
        self.auto_master_skill = enabled;
        self.turn.auto_master_skill = enabled;
        self
    }

    pub fn with_rollout_seeds(mut self, seeds: usize) -> Self {
        self.rollout_seeds = seeds.clamp(1, CRN_SEEDS.len());
        self
    }

    pub fn chosen_plan(&self) -> MacroPlan {
        self.chosen_plan
    }

    pub fn last_evals(&self) -> &[MacroEval] {
        &self.last_evals
    }

    fn tick_tracked_buffs(&mut self) {
        for list in &mut self.tracked_buffs {
            for b in list.iter_mut() {
                b.turns_left = b.turns_left.saturating_sub(1);
            }
            list.retain(|b| b.turns_left > 0);
        }
    }

    fn sync_turn_active_buffs(&mut self) {
        for i in 0..3 {
            self.turn.active_buffs[i] = active_buffs_from_timed(&self.tracked_buffs[i]);
        }
    }

    fn record_chosen_buffs(&mut self, actions: &[SkillAction]) {
        for act in actions {
            match act.kind {
                SkillKind::Servant => {
                    if act.servant >= 3 || act.skill >= 3 {
                        continue;
                    }
                    let eff = skill_effect_for_form(
                        self.turn.servants[act.servant],
                        act.skill,
                        self.turn.runtime_stats[act.servant].skill_form,
                    );
                    let sk_lv = self.turn.runtime_stats[act.servant]
                        .skill_levels
                        .map(|lvs| lvs[act.skill]);
                    let scaled_np_gain = scale_by_skill_lv(eff.np_gain_up, sk_lv);
                    if eff.np_gain_party && scaled_np_gain > 0 {
                        let party_gain = TimedBuff {
                            np_gain_up: scaled_np_gain,
                            turns_left: eff.buff_turns.max(1),
                            ..Default::default()
                        };
                        for i in 0..3 {
                            if self.turn.servants[i].id != 0 {
                                self.tracked_buffs[i].push(party_gain);
                            }
                        }
                    }
                    let tb = TimedBuff {
                        atk_up: scale_by_skill_lv(eff.atk_up, sk_lv),
                        card_up: [
                            scale_by_skill_lv(eff.card_up[0], sk_lv),
                            scale_by_skill_lv(eff.card_up[1], sk_lv),
                            scale_by_skill_lv(eff.card_up[2], sk_lv),
                        ],
                        extra_up: scale_by_skill_lv(eff.extra_up, sk_lv),
                        np_dmg_up: scale_by_skill_lv(eff.np_dmg_up, sk_lv),
                        crit_up: scale_by_skill_lv(eff.crit_up, sk_lv),
                        np_gain_up: if eff.np_gain_party { 0 } else { scaled_np_gain },
                        def_up: scale_by_skill_lv(eff.def_up, sk_lv),
                        np_per_turn: scale_by_skill_lv(eff.np_per_turn, sk_lv),
                        turns_left: eff.buff_turns.max(1),
                    };
                    if tb.atk_up == 0
                        && tb.card_up == [0, 0, 0]
                        && tb.extra_up == 0
                        && tb.np_dmg_up == 0
                        && tb.crit_up == 0
                        && tb.np_gain_up == 0
                        && tb.def_up == 0
                        && tb.np_per_turn == 0
                    {
                        continue;
                    }
                    match eff.target {
                        TargetMode::Party | TargetMode::Enemy => {
                            for i in 0..3 {
                                if self.turn.servants[i].id != 0 {
                                    self.tracked_buffs[i].push(tb);
                                }
                            }
                        }
                        TargetMode::OtherAllies => {
                            for i in 0..3 {
                                if i != act.servant && self.turn.servants[i].id != 0 {
                                    self.tracked_buffs[i].push(tb);
                                }
                            }
                        }
                        TargetMode::SingleAlly => {
                            let r = act.target.saturating_sub(1).min(2);
                            self.tracked_buffs[r].push(tb);
                        }
                        TargetMode::SelfOnly => {
                            self.tracked_buffs[act.servant].push(tb);
                        }
                    }
                }
                SkillKind::Master => {
                    if let Some((mc_id, lv)) = self.turn.mystic_code {
                        if let Some(eff) = master_skill_effect(mc_id, lv, act.skill) {
                            let tb = TimedBuff {
                                atk_up: eff.atk_up,
                                card_up: eff.card_up,
                                np_dmg_up: eff.np_dmg_up,
                                crit_up: eff.crit_up,
                                np_gain_up: eff.np_gain_up,
                                turns_left: eff.buff_turns.max(1),
                                ..Default::default()
                            };
                            if tb.atk_up > 0
                                || tb.card_up != [0, 0, 0]
                                || tb.np_dmg_up > 0
                                || tb.crit_up > 0
                                || tb.np_gain_up > 0
                            {
                                match eff.target {
                                    TargetMode::Party | TargetMode::Enemy => {
                                        for i in 0..3 {
                                            if self.turn.servants[i].id != 0 {
                                                self.tracked_buffs[i].push(tb);
                                            }
                                        }
                                    }
                                    TargetMode::SingleAlly | TargetMode::SelfOnly => {
                                        let r = act.target.saturating_sub(1).min(2);
                                        self.tracked_buffs[r].push(tb);
                                    }
                                    TargetMode::OtherAllies => {
                                        for i in 0..3 {
                                            if self.turn.servants[i].id != 0 {
                                                self.tracked_buffs[i].push(tb);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let r = act.target.saturating_sub(1).min(2);
                        self.tracked_buffs[r].push(TimedBuff {
                            atk_up: 30,
                            np_dmg_up: 20,
                            turns_left: 1,
                            ..Default::default()
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn can_slot_fire_np_this_turn(&self, vision: &dyn BattleVision, slot: usize) -> bool {
        if slot >= 3
            || self.turn.servants[slot].id == 0
            || self.turn.servants[slot].np_type == 2
            || vision.is_hougu_sealed()[slot]
        {
            return false;
        }
        let hougu_ready = vision.is_hougu_ready();
        let mut max_np = vision.get_field_servant_np(slot);
        if max_np < 0 {
            max_np = if hougu_ready[slot] { 100 } else { 0 };
        }
        if max_np >= 100 {
            return true;
        }
        for pos in 0..3 {
            let spec = self.turn.servants[pos];
            if spec.id == 0 || vision.get_field_servant_hp(pos) == 0 {
                continue;
            }
            for skill in 0..3 {
                if self.turn.countdown[pos][skill] > 0 || !vision.is_skill_ready(pos, skill) {
                    continue;
                }
                let eff = skill_effect_for_form(spec, skill, self.turn.runtime_stats[pos].skill_form);
                if eff.np_charge <= 0 {
                    continue;
                }
                let hits_slot = match eff.target {
                    TargetMode::Party | TargetMode::SingleAlly => true,
                    TargetMode::OtherAllies => pos != slot,
                    TargetMode::SelfOnly => pos == slot,
                    TargetMode::Enemy => false,
                };
                if hits_slot {
                    max_np += scale_by_skill_lv(
                        eff.np_charge,
                        self.turn.runtime_stats[pos].skill_levels.map(|l| l[skill]),
                    );
                }
            }
        }
        if self.auto_master_skill {
            if let Some((mc_id, lv)) = vision.get_mystic_code() {
                for k in 0..3 {
                    if !vision.is_master_skill_ready(k) {
                        continue;
                    }
                    if let Some(eff) = master_skill_effect(mc_id, lv, k) {
                        if eff.np_charge > 0 {
                            max_np += eff.np_charge;
                        }
                    }
                }
            }
        }
        max_np >= 100
    }

    fn candidate_plans(&self, vision: &dyn BattleVision) -> Vec<MacroPlan> {
        let mut plans = Vec::with_capacity(7);
        plans.push(MacroPlan::SaveAll);
        if self.turn.stage < self.turn.stage_total {
            plans.push(MacroPlan::BuffsAndAuto);
        }
        for slot in 0..3 {
            let spec = self.turn.servants[slot];
            if spec.id != 0
                && spec.np_type != 2
                && vision.get_field_servant_hp(slot) != 0
                && self.can_slot_fire_np_this_turn(vision, slot)
            {
                plans.push(MacroPlan::SpendOne(slot));
            }
        }
        plans.push(MacroPlan::BurstAll);
        plans.push(MacroPlan::Survive);
        plans
    }

    fn build_macro_actions(
        &self,
        vision: &dyn BattleVision,
        plan: MacroPlan,
    ) -> (Vec<SkillAction>, CardPlanHint) {
        let mut ready = [[None::<SkillEffect>; 3]; 3];
        for pos in 0..3 {
            let spec = self.turn.servants[pos];
            if spec.id == 0 || vision.get_field_servant_hp(pos) == 0 {
                continue;
            }
            for skill in 0..3 {
                if self.turn.countdown[pos][skill] > 0 || !vision.is_skill_ready(pos, skill) {
                    continue;
                }
                let eff = skill_effect_for_form(spec, skill, self.turn.runtime_stats[pos].skill_form);
                if !eff.is_empty() {
                    ready[pos][skill] = Some(eff);
                }
            }
        }

        let hougu_ready = vision.is_hougu_ready();
        let mut sim_np = [0i32; 3];
        let mut np_known = [false; 3];
        let mut hps = [0i32; 3];
        for i in 0..3 {
            if self.turn.servants[i].id != 0 {
                let np = vision.get_field_servant_np(i);
                if np >= 0 {
                    sim_np[i] = np;
                    np_known[i] = true;
                } else if hougu_ready[i] {
                    sim_np[i] = 100;
                    np_known[i] = true;
                }
                hps[i] = vision.get_field_servant_hp(i);
            }
        }

        let primary_dps = (0..3)
            .filter(|&i| self.turn.servants[i].id != 0 && self.turn.servants[i].np_type != 2)
            .max_by_key(|&i| {
                let atk = self.turn.runtime_stats[i].real_atk.unwrap_or(10_000);
                (sim_np[i].clamp(0, 100), atk)
            })
            .unwrap_or(0);

        let mut actions = Vec::new();
        let mut used = [[false; 3]; 3];
        let mut master_ready = [None::<MasterSkillEffect>; 3];
        let mut master_used = [false; 3];
        if self.auto_master_skill {
            if let Some((mc_id, lv)) = vision.get_mystic_code() {
                for k in 0..3 {
                    if vision.is_master_skill_ready(k) {
                        if let Some(eff) = master_skill_effect(mc_id, lv, k) {
                            if !eff.is_order_change && !eff.is_card_shuffle {
                                master_ready[k] = Some(eff);
                            }
                        }
                    }
                }
            }
        }

        let is_final_wave = self.turn.stage >= self.turn.stage_total;
        let total_enemy_hp: i64 = self.turn.enemy.iter().filter(|&&h| h > 0).map(|&h| h as i64).sum();
        let final_wave_low_hp = is_final_wave && total_enemy_hp > 0 && total_enemy_hp <= 60_000;

        let initial_np = sim_np;
        let (raw_actions, hint) = match plan {
            MacroPlan::SaveAll => {
                // Only cast long-duration (>=5T) or pure NP-per-turn regen skills;
                // skip regen on a low-HP final wave that is about to be cleared.
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.card_lock || eff.np_charge >= 20 {
                            continue;
                        }
                        if final_wave_low_hp && eff.np_per_turn > 0 && !eff.has_offense() {
                            continue;
                        }
                        if eff.buff_turns >= 5 || eff.np_per_turn > 0 {
                            let tgt = if eff.target == TargetMode::SingleAlly {
                                primary_dps + 1
                            } else {
                                0
                            };
                            actions.push(SkillAction::servant(pos, skill, tgt));
                            used[pos][skill] = true;
                        }
                    }
                }
                (actions, CardPlanHint::ConserveNp)
            }
            MacroPlan::BuffsAndAuto => {
                // Pre-pop 3T+ sustained offensive, NP-gain-rate, or regen buffs to accelerate
                // early-wave facecard clearing & NP charging while carrying remaining turns into
                // later waves. Preserves pure 1T bursts, pure NP batteries, card-locks, and NPs.
                let primary_color = self.turn.servants[primary_dps].np_color as usize;
                let any_attacker_needs_np = (0..3).any(|i| {
                    self.turn.servants[i].id != 0
                        && self.turn.servants[i].np_type != 2
                        && np_known[i]
                        && sim_np[i] < 100
                });
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.card_lock {
                            continue;
                        }
                        let is_sustained_offense =
                            eff.buff_turns >= 3 && eff.offense_value(primary_color) > 0;
                        let is_sustained_np_gain =
                            eff.buff_turns >= 3 && eff.has_np_gain_buff() && any_attacker_needs_np;
                        let is_regen = eff.np_per_turn > 0 && eff.np_charge < 20;
                        if !is_sustained_offense && !is_sustained_np_gain && !is_regen {
                            continue;
                        }
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            if is_sustained_np_gain && !is_sustained_offense {
                                let need_slot = if np_known[primary_dps] && sim_np[primary_dps] < 100 {
                                    primary_dps
                                } else {
                                    (0..3)
                                        .filter(|&i| {
                                            self.turn.servants[i].id != 0
                                                && self.turn.servants[i].np_type != 2
                                                && np_known[i]
                                                && sim_np[i] < 100
                                        })
                                        .max_by_key(|&i| sim_np[i])
                                        .unwrap_or(primary_dps)
                                };
                                need_slot + 1
                            } else {
                                primary_dps + 1
                            }
                        } else {
                            0
                        };
                        actions.push(SkillAction::servant(pos, skill, tgt));
                        used[pos][skill] = true;
                    }
                }
                (actions, CardPlanHint::ConserveNp)
            }
            MacroPlan::SpendOne(focus) => {
                let focus_color = self.turn.servants[focus].np_color as usize;
                let is_final_wave = self.turn.stage >= self.turn.stage_total;
                // 1. Cast offensive skills that benefit `focus` first (including hybrid
                //    offense+charge skills like Castoria S1), updating `sim_np[focus]`.
                //    On non-final waves, preserve pure 1T burst buffs (buff_turns <= 1 && np_charge == 0)
                //    for the final wave; `BurstAll` still explores spending them early.
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.card_lock || !eff.has_offense() {
                            continue;
                        }
                        if !is_final_wave && eff.buff_turns <= 1 && eff.np_charge == 0 {
                            continue;
                        }
                        if eff.offense_value(focus_color) <= 0 {
                            continue;
                        }
                        let tgt = match eff.target {
                            TargetMode::Party | TargetMode::Enemy => Some(0),
                            TargetMode::OtherAllies if pos != focus => Some(0),
                            TargetMode::SingleAlly => Some(focus + 1),
                            TargetMode::SelfOnly if pos == focus => Some(0),
                            _ => None,
                        };
                        if let Some(t) = tgt {
                            if eff.np_charge > 0 && np_known[focus] {
                                let chg = scale_by_skill_lv(
                                    eff.np_charge,
                                    self.turn.runtime_stats[pos].skill_levels.map(|l| l[skill]),
                                );
                                sim_np[focus] += chg;
                            }
                            actions.push(SkillAction::servant(pos, skill, t));
                            used[pos][skill] = true;
                        }
                    }
                }
                for k in 0..3 {
                    let Some(eff) = master_ready[k] else { continue };
                    if eff.offense_value(focus_color) <= 0 {
                        continue;
                    }
                    if !is_final_wave && eff.buff_turns <= 1 && eff.np_charge == 0 {
                        continue;
                    }
                    let t = match eff.target {
                        TargetMode::SingleAlly => focus + 1,
                        _ => 0,
                    };
                    if eff.np_charge > 0 && np_known[focus] {
                        sim_np[focus] += eff.np_charge;
                    }
                    actions.push(SkillAction::master(k, t));
                    master_used[k] = true;
                }
                // 2. Minimum-overflow subset selection for remaining pure NP chargers
                //    so we never overshoot 100% into dead 101..199% OC territory.
                if np_known[focus] && sim_np[focus] < 100 {
                    let deficit = 100 - sim_np[focus];
                    let mut chargers: Vec<(usize, usize, usize, i32)> = Vec::new();
                    for pos in 0..3 {
                        for skill in 0..3 {
                            if used[pos][skill] {
                                continue;
                            }
                            let Some(eff) = ready[pos][skill] else { continue };
                            if eff.np_charge <= 0 || eff.card_lock {
                                continue;
                            }
                            let tgt = match eff.target {
                                TargetMode::Party => Some(0),
                                TargetMode::SingleAlly => Some(focus + 1),
                                TargetMode::OtherAllies if pos != focus => Some(0),
                                TargetMode::SelfOnly if pos == focus => Some(0),
                                _ => None,
                            };
                            if let Some(t) = tgt {
                                let chg = scale_by_skill_lv(
                                    eff.np_charge,
                                    self.turn.runtime_stats[pos].skill_levels.map(|l| l[skill]),
                                );
                                if chg > 0 {
                                    chargers.push((pos, skill, t, chg));
                                }
                            }
                        }
                    }
                    for k in 0..3 {
                        if master_used[k] {
                            continue;
                        }
                        let Some(eff) = master_ready[k] else { continue };
                        if eff.np_charge > 0 {
                            let t = if eff.target == TargetMode::SingleAlly {
                                focus + 1
                            } else {
                                0
                            };
                            chargers.push((3, k, t, eff.np_charge));
                        }
                    }
                    for &(pos, skill, t, chg) in &select_min_overflow_chargers(&chargers, deficit) {
                        sim_np[focus] += chg;
                        if pos == 3 {
                            actions.push(SkillAction::master(skill, t));
                            master_used[skill] = true;
                        } else {
                            actions.push(SkillAction::servant(pos, skill, t));
                            used[pos][skill] = true;
                        }
                    }
                }
                // 3. Allow `focus`'s own card-lock if it brings `focus` online, and Atlas CD-2.
                for skill in 0..3 {
                    if used[focus][skill] {
                        continue;
                    }
                    let Some(eff) = ready[focus][skill] else { continue };
                    if eff.card_lock && sim_np[focus] + eff.np_charge >= 100 {
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            focus + 1
                        } else {
                            0
                        };
                        actions.push(SkillAction::servant(focus, skill, tgt));
                        used[focus][skill] = true;
                    }
                }
                for k in 0..3 {
                    if master_used[k] {
                        continue;
                    }
                    let Some(eff) = master_ready[k] else { continue };
                    if eff.cd_reduce > 0 {
                        let cd_count = (0..3)
                            .filter(|&sk| !vision.is_skill_ready(focus, sk) && self.turn.countdown[focus][sk] == 0)
                            .count();
                        if cd_count >= 2 {
                            actions.push(SkillAction::master(k, focus + 1));
                            master_used[k] = true;
                        }
                    }
                }
                (actions, CardPlanHint::PrioritizeSlot(focus))
            }
            MacroPlan::BurstAll => {
                // 1. Cast offensive buffs & card locks first (crediting hybrid offense+charge NP).
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if !eff.has_offense() && !eff.card_lock {
                            continue;
                        }
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            primary_dps + 1
                        } else {
                            0
                        };
                        if eff.np_charge > 0 {
                            let chg = scale_by_skill_lv(
                                eff.np_charge,
                                self.turn.runtime_stats[pos].skill_levels.map(|l| l[skill]),
                            );
                            match eff.target {
                                TargetMode::Party => {
                                    for i in 0..3 {
                                        if np_known[i] {
                                            sim_np[i] += chg;
                                        }
                                    }
                                }
                                TargetMode::OtherAllies => {
                                    for i in 0..3 {
                                        if i != pos && np_known[i] {
                                            sim_np[i] += chg;
                                        }
                                    }
                                }
                                TargetMode::SingleAlly => {
                                    if np_known[primary_dps] {
                                        sim_np[primary_dps] += chg;
                                    }
                                }
                                TargetMode::SelfOnly => {
                                    if np_known[pos] {
                                        sim_np[pos] += chg;
                                    }
                                }
                                _ => {}
                            }
                        }
                        actions.push(SkillAction::servant(pos, skill, tgt));
                        used[pos][skill] = true;
                    }
                }
                for k in 0..3 {
                    let Some(eff) = master_ready[k] else { continue };
                    if !eff.has_offense() {
                        continue;
                    }
                    let tgt = if eff.target == TargetMode::SingleAlly {
                        primary_dps + 1
                    } else {
                        0
                    };
                    if eff.np_charge > 0 {
                        match eff.target {
                            TargetMode::Party => {
                                for i in 0..3 {
                                    if np_known[i] {
                                        sim_np[i] += eff.np_charge;
                                    }
                                }
                            }
                            _ => {
                                if np_known[primary_dps] {
                                    sim_np[primary_dps] += eff.np_charge;
                                }
                            }
                        }
                    }
                    actions.push(SkillAction::master(k, tgt));
                    master_used[k] = true;
                }
                // 2. Minimum-overflow pure charging for primary_dps first, then remaining allies <100%.
                if np_known[primary_dps] && sim_np[primary_dps] < 100 {
                    let deficit = 100 - sim_np[primary_dps];
                    let mut chargers: Vec<(usize, usize, usize, i32)> = Vec::new();
                    for pos in 0..3 {
                        for skill in 0..3 {
                            if used[pos][skill] {
                                continue;
                            }
                            let Some(eff) = ready[pos][skill] else { continue };
                            if eff.np_charge <= 0 || eff.card_lock {
                                continue;
                            }
                            let tgt = match eff.target {
                                TargetMode::Party => Some(0),
                                TargetMode::SingleAlly => Some(primary_dps + 1),
                                TargetMode::OtherAllies if pos != primary_dps => Some(0),
                                TargetMode::SelfOnly if pos == primary_dps => Some(0),
                                _ => None,
                            };
                            if let Some(t) = tgt {
                                let chg = scale_by_skill_lv(
                                    eff.np_charge,
                                    self.turn.runtime_stats[pos].skill_levels.map(|l| l[skill]),
                                );
                                if chg > 0 {
                                    chargers.push((pos, skill, t, chg));
                                }
                            }
                        }
                    }
                    for k in 0..3 {
                        if master_used[k] {
                            continue;
                        }
                        let Some(eff) = master_ready[k] else { continue };
                        if eff.np_charge > 0 {
                            let t = if eff.target == TargetMode::SingleAlly {
                                primary_dps + 1
                            } else {
                                0
                            };
                            chargers.push((3, k, t, eff.np_charge));
                        }
                    }
                    for &(pos, skill, t, chg) in &select_min_overflow_chargers(&chargers, deficit) {
                        if pos == 3 {
                            if let Some(eff) = master_ready[skill] {
                                if eff.target == TargetMode::Party {
                                    for i in 0..3 {
                                        if np_known[i] {
                                            sim_np[i] += chg;
                                        }
                                    }
                                } else {
                                    sim_np[primary_dps] += chg;
                                }
                            }
                            actions.push(SkillAction::master(skill, t));
                            master_used[skill] = true;
                        } else {
                            if let Some(eff) = ready[pos][skill] {
                                match eff.target {
                                    TargetMode::Party => {
                                        for i in 0..3 {
                                            if np_known[i] {
                                                sim_np[i] += chg;
                                            }
                                        }
                                    }
                                    TargetMode::OtherAllies => {
                                        for i in 0..3 {
                                            if i != pos && np_known[i] {
                                                sim_np[i] += chg;
                                            }
                                        }
                                    }
                                    _ => sim_np[primary_dps] += chg,
                                }
                            }
                            actions.push(SkillAction::servant(pos, skill, t));
                            used[pos][skill] = true;
                        }
                    }
                }
                // 3. Top off any secondary ally still <100% with unused pure chargers.
                //    Only filter dead sub-100% pure chargers on the final wave when they lack
                //    NP-gain-rate buffs; on earlier waves or with `np_gain_up` (e.g. Castoria S2),
                //    let the rollout + counterfactual pruner evaluate multi-turn charging value.
                for pos in 0..3 {
                    for skill in 0..3 {
                        if used[pos][skill] {
                            continue;
                        }
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.np_charge <= 0 || eff.card_lock {
                            continue;
                        }
                        let chg = scale_by_skill_lv(
                            eff.np_charge,
                            self.turn.runtime_stats[pos].skill_levels.map(|l| l[skill]),
                        );
                        let require_threshold = is_final_wave && !eff.has_np_gain_buff();
                        let eligible = |i: usize| {
                            self.turn.servants[i].id != 0
                                && np_known[i]
                                && sim_np[i] < 100
                                && (!require_threshold || sim_np[i] + chg >= 100)
                        };
                        let tgt = match eff.target {
                            TargetMode::Party if (0..3).any(eligible) => {
                                for i in 0..3 {
                                    if np_known[i] {
                                        sim_np[i] += chg;
                                    }
                                }
                                Some(0)
                            }
                            TargetMode::SingleAlly => (0..3)
                                .filter(|&i| eligible(i))
                                .max_by_key(|&i| sim_np[i])
                                .map(|idx| {
                                    sim_np[idx] += chg;
                                    idx + 1
                                }),
                            TargetMode::OtherAllies if (0..3).any(|i| i != pos && eligible(i)) => {
                                for i in 0..3 {
                                    if i != pos && np_known[i] {
                                        sim_np[i] += chg;
                                    }
                                }
                                Some(0)
                            }
                            TargetMode::SelfOnly if eligible(pos) => {
                                sim_np[pos] += chg;
                                Some(0)
                            }
                            _ => None,
                        };
                        if let Some(t) = tgt {
                            actions.push(SkillAction::servant(pos, skill, t));
                            used[pos][skill] = true;
                        }
                    }
                }
                for k in 0..3 {
                    if master_used[k] {
                        continue;
                    }
                    let Some(eff) = master_ready[k] else { continue };
                    if eff.np_charge <= 0 {
                        continue;
                    }
                    let require_threshold = is_final_wave && eff.np_gain_up <= 0;
                    let eligible = |i: usize| {
                        self.turn.servants[i].id != 0
                            && np_known[i]
                            && sim_np[i] < 100
                            && (!require_threshold || sim_np[i] + eff.np_charge >= 100)
                    };
                    let tgt = match eff.target {
                        TargetMode::Party if (0..3).any(eligible) => {
                            for i in 0..3 {
                                if np_known[i] {
                                    sim_np[i] += eff.np_charge;
                                }
                            }
                            Some(0)
                        }
                        TargetMode::SingleAlly => (0..3)
                            .filter(|&i| eligible(i))
                            .max_by_key(|&i| sim_np[i])
                            .map(|idx| {
                                sim_np[idx] += eff.np_charge;
                                idx + 1
                            }),
                        _ => None,
                    };
                    if let Some(t) = tgt {
                        actions.push(SkillAction::master(k, t));
                        master_used[k] = true;
                    }
                }
                if self.auto_master_skill
                    && vision.get_mystic_code().is_none()
                    && !self.turn.master_used[0]
                    && self.turn.servants[primary_dps].id != 0
                {
                    actions.push(SkillAction::master(0, primary_dps + 1));
                }
                (actions, CardPlanHint::BurstAll)
            }
            MacroPlan::Survive => {
                // Threat-gated survival: only heal if an ally <65% HP; only cast evade/invul/
                // taunt/def-up/stun/drain if enemy NP is imminent (cur+1 >= max) or ally <55% HP.
                let any_ally_need_heal = (0..3).any(|i| {
                    if self.turn.servants[i].id == 0 || hps[i] <= 0 {
                        return false;
                    }
                    let init = self.turn.initial_ally_hp[i];
                    if init > 0 {
                        (hps[i] as i64) * 100 < (init as i64) * 65
                    } else {
                        hps[i] < 5_000
                    }
                });
                let any_ally_low_hp = (0..3).any(|i| {
                    if self.turn.servants[i].id == 0 || hps[i] <= 0 {
                        return false;
                    }
                    let init = self.turn.initial_ally_hp[i];
                    if init > 0 {
                        (hps[i] as i64) * 100 < (init as i64) * 55
                    } else {
                        hps[i] < 4_000
                    }
                });
                let enemy_np_imminent = (0..6).any(|i| {
                    let (cur, mx) = vision.get_enemy_np(i);
                    mx > 0 && cur + 1 >= mx
                });
                let defense_threat = enemy_np_imminent || any_ally_low_hp;
                let lowest_hp_slot = (0..3)
                    .filter(|&i| self.turn.servants[i].id != 0 && hps[i] > 0)
                    .min_by_key(|&i| hps[i])
                    .unwrap_or(primary_dps);
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        let want_heal = eff.heal && any_ally_need_heal;
                        let want_def = (eff.defense
                            || eff.taunt_turns > 0
                            || eff.invul_turns > 0
                            || eff.guts_hp > 0
                            || eff.def_up > 0)
                            && defense_threat;
                        let want_regen = eff.np_per_turn > 0 && !final_wave_low_hp;
                        if want_heal || want_def || want_regen {
                            let tgt = if eff.target == TargetMode::SingleAlly {
                                if eff.heal {
                                    lowest_hp_slot + 1
                                } else {
                                    primary_dps + 1
                                }
                            } else {
                                0
                            };
                            actions.push(SkillAction::servant(pos, skill, tgt));
                            used[pos][skill] = true;
                        }
                    }
                }
                for k in 0..3 {
                    let Some(eff) = master_ready[k] else { continue };
                    let want_heal = eff.heal_hp > 0 && any_ally_need_heal;
                    let want_def = (eff.invul_turns > 0
                        || eff.guts_hp > 0
                        || eff.enemy_stun
                        || eff.enemy_np_drain > 0)
                        && defense_threat;
                    if want_heal || want_def {
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            if eff.heal_hp > 0 {
                                lowest_hp_slot + 1
                            } else {
                                primary_dps + 1
                            }
                        } else {
                            0
                        };
                        actions.push(SkillAction::master(k, tgt));
                        master_used[k] = true;
                    }
                }
                let hint = if is_final_wave {
                    CardPlanHint::Default
                } else {
                    CardPlanHint::ConserveNp
                };
                (actions, hint)
            }
        };

        // Universal objective physics guard: drop any skill whose `np_cost` cannot be
        // afforded given sequential simulated NP (e.g. #444 S3 requires >= 100% NP,
        // Summer Artoria S2 requires >= 10% NP), so the runner never clicks an unusable skill.
        let mut run_np = initial_np;
        let mut filtered = Vec::with_capacity(raw_actions.len());
        for act in raw_actions {
            match act.kind {
                SkillKind::Servant if act.servant < 3 && act.skill < 3 => {
                    let eff = skill_effect_for_form(
                        self.turn.servants[act.servant],
                        act.skill,
                        self.turn.runtime_stats[act.servant].skill_form,
                    );
                    if eff.np_cost > 0 && (!np_known[act.servant] || run_np[act.servant] < eff.np_cost) {
                        continue;
                    }
                    if eff.drains_self_np {
                        run_np[act.servant] = 0;
                    } else if eff.np_cost > 0 {
                        run_np[act.servant] = (run_np[act.servant] - eff.np_cost).max(0);
                    }
                    let sk_lv = self.turn.runtime_stats[act.servant]
                        .skill_levels
                        .map(|l| l[act.skill]);
                    let chg = scale_by_skill_lv(eff.np_charge, sk_lv);
                    let self_chg = scale_by_skill_lv(eff.self_np_charge, sk_lv);
                    if chg > 0 {
                        match eff.target {
                            TargetMode::Party => {
                                for np in &mut run_np {
                                    *np = (*np + chg).min(300);
                                }
                            }
                            TargetMode::OtherAllies => {
                                for (i, np) in run_np.iter_mut().enumerate() {
                                    if i != act.servant {
                                        *np = (*np + chg).min(300);
                                    }
                                }
                            }
                            TargetMode::SingleAlly if act.target >= 1 && act.target <= 3 => {
                                run_np[act.target - 1] = (run_np[act.target - 1] + chg).min(300);
                            }
                            TargetMode::SelfOnly => {
                                run_np[act.servant] = (run_np[act.servant] + chg).min(300);
                            }
                            _ => {}
                        }
                    }
                    if self_chg > 0 {
                        run_np[act.servant] = (run_np[act.servant] + self_chg).min(300);
                    }
                    filtered.push(act);
                }
                SkillKind::Master => {
                    if let Some((mc_id, lv)) = vision.get_mystic_code() {
                        if let Some(eff) = master_skill_effect(mc_id, lv, act.skill) {
                            if eff.np_charge > 0 {
                                match eff.target {
                                    TargetMode::Party => {
                                        for np in &mut run_np {
                                            *np = (*np + eff.np_charge).min(300);
                                        }
                                    }
                                    TargetMode::SingleAlly if act.target >= 1 && act.target <= 3 => {
                                        run_np[act.target - 1] =
                                            (run_np[act.target - 1] + eff.np_charge).min(300);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    filtered.push(act);
                }
                _ => filtered.push(act),
            }
        }
        (filtered, hint)
    }

    fn evaluate_candidate(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        plan: MacroPlan,
        actions: &[SkillAction],
        card_hint: CardPlanHint,
    ) -> MacroEval {
        let k = self.rollout_seeds.max(1);
        let mut clears = 0u32;
        let mut total_turns = 0u32;
        let mut total_hp_ratio = 0.0_f64;
        let mut total_seed_score = 0.0_f64;
        let mut wasted_np_t0 = 0i32;

        for (idx, &seed) in CRN_SEEDS.iter().take(k).enumerate() {
            let mut env = base_env.clone_with_seed(seed, keep_initial_hand);
            let np_before: [i32; 3] = std::array::from_fn(|i| env.party[i].np);
            // Step 1: Execute the candidate macro plan on the current turn.
            env.turn += 1;
            for &act in actions {
                env.apply_skill_action(act);
            }
            if idx == 0 {
                // Penalize NP overflow trapped in 101..199% (no OC2 breakpoint benefit).
                for i in 0..3 {
                    let after = env.party[i].np;
                    let gained = (after - np_before[i]).max(0);
                    if gained > 0 && after > 100 && after < 200 {
                        wasted_np_t0 += (after - 100).min(gained);
                    }
                }
            }
            let mut t0 = Turn::new();
            t0.auto_master_skill = self.auto_master_skill;
            t0.begin_turn(&env, 1);
            for i in 0..3 {
                t0.active_buffs[i] = active_buffs_from_timed(&env.party[i].buffs);
            }
            let keys = t0.select_cards_with_hint(&env, card_hint);
            let tgt = t0.target;
            env.execute_cards(&keys, tgt);
            env.finish_turn_phase();

            // Step 2: Roll out remaining turns to quest clear using fast `HeuristicPolicy`.
            let mut rollout_policy =
                HeuristicPolicy::new().with_auto_master_skill(self.auto_master_skill);
            rollout_policy.reset();
            while !env.is_cleared() && !env.is_defeated() && env.turn < self.max_rollout_turns {
                env.step_turn(&mut rollout_policy);
            }
            if env.is_cleared() {
                clears += 1;
                total_hp_ratio += env.party_hp_ratio();
                // Minimalist terminal objective: clear win_rate >> -turns (no servant HP bonus
                // so sacrifice/taunt-cycling and HP-cost skills are never penalized).
                total_seed_score += 1_000_000.0 - (env.turn as f64) * 1_000.0;
            } else {
                // Losing rollout: rank strictly by wave progress and damage dealt — never reward stalling.
                let dmg_ratio = env
                    .quest
                    .waves
                    .get(env.wave_idx)
                    .map(|w| {
                        let max_sum: i64 = w.iter().map(|e| e.max_hp.max(1) as i64).sum();
                        let cur_sum: i64 = w.iter().map(|e| e.hp.max(0) as i64).sum();
                        if max_sum > 0 {
                            ((max_sum - cur_sum).max(0) as f64) / (max_sum as f64)
                        } else {
                            0.0
                        }
                    })
                    .unwrap_or(0.0);
                total_seed_score += (env.wave_idx as f64) * 50_000.0 + dmg_ratio * 20_000.0;
            }
            total_turns += env.turn;
        }

        let kf = k as f64;
        let win_rate = (clears as f64) / kf;
        let avg_turns = (total_turns as f64) / kf;
        let avg_hp_ratio = (total_hp_ratio) / kf;
        let skill_cost_t0: f64 = actions.iter().map(|&a| self.skill_opportunity_cost(a)).sum();
        let score = (total_seed_score / kf)
            - skill_cost_t0
            - (wasted_np_t0 as f64) * 2.0;

        MacroEval {
            plan,
            actions_label: format_atomic_actions(actions),
            win_rate,
            avg_turns,
            avg_hp_ratio,
            score,
        }
    }

    fn skill_opportunity_cost(&self, act: SkillAction) -> f64 {
        match act.kind {
            SkillKind::Master => 80.0,
            SkillKind::Servant if act.servant < 3 && act.skill < 3 => {
                let eff = skill_effect_for_form(
                    self.turn.servants[act.servant],
                    act.skill,
                    self.turn.runtime_stats[act.servant].skill_form,
                );
                if eff.card_lock || (eff.has_offense() && eff.buff_turns <= 1 && eff.np_charge == 0) {
                    80.0
                } else {
                    40.0
                }
            }
            _ => 40.0,
        }
    }

    fn prune_priority(&self, act: SkillAction) -> u8 {
        match act.kind {
            SkillKind::Master => 0,
            SkillKind::Servant if act.servant < 3 && act.skill < 3 => {
                let eff = skill_effect_for_form(
                    self.turn.servants[act.servant],
                    act.skill,
                    self.turn.runtime_stats[act.servant].skill_form,
                );
                if eff.has_offense() && eff.buff_turns <= 1 && eff.np_charge == 0 {
                    0
                } else if eff.np_charge > 0 && !eff.has_offense() && !eff.has_np_gain_buff() {
                    1
                } else if eff.card_lock {
                    2
                } else {
                    3
                }
            }
            _ => 3,
        }
    }

    /// Counterfactual backward elimination: test dropping each chosen skill in priority order
    /// (`1T burst / Master -> pure charger -> card_lock -> 3T buff / np_gain_up`) and remove any
    /// skill whose omission keeps `win_rate` non-decreasing and total `avg_turns` drift `<= 0.25T`.
    fn prune_redundant_actions(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        plan: MacroPlan,
        actions: Vec<SkillAction>,
        hint: CardPlanHint,
    ) -> Vec<SkillAction> {
        if actions.is_empty() {
            return actions;
        }
        let saved_seeds = self.rollout_seeds;
        let prune_k = saved_seeds.min(4);
        let eval_with_k = |acts: &[SkillAction]| -> MacroEval {
            let tmp = LookaheadPolicy {
                turn: self.turn.clone(),
                tracked_buffs: self.tracked_buffs.clone(),
                auto_master_skill: self.auto_master_skill,
                rollout_seeds: prune_k,
                max_rollout_turns: self.max_rollout_turns,
                chosen_plan: self.chosen_plan,
                chosen_label: self.chosen_label.clone(),
                chosen_hint: self.chosen_hint,
                last_evals: Vec::new(),
                last_elapsed_ms: 0.0,
                last_snapshot_summary: String::new(),
                path_cache: HashMap::new(),
                active_card_lock_slot: self.active_card_lock_slot,
            };
            tmp.evaluate_candidate(base_env, keep_initial_hand, plan, acts, hint)
        };

        let baseline = eval_with_k(&actions);
        let mut cur = actions;
        let mut cur_eval = baseline.clone();
        let mut order: Vec<SkillAction> = cur.clone();
        order.sort_by_key(|&a| self.prune_priority(a));

        for target_act in order.into_iter().take(6) {
            let Some(pos) = cur.iter().position(|&a| a == target_act) else {
                continue;
            };
            let mut trial = cur.clone();
            trial.remove(pos);
            let trial_eval = eval_with_k(&trial);
            let acceptable = if baseline.win_rate > 0.0 {
                trial_eval.win_rate >= baseline.win_rate
                    && trial_eval.avg_turns <= baseline.avg_turns + 0.25
            } else {
                trial_eval.score >= cur_eval.score
            };
            if acceptable {
                cur = trial;
                cur_eval = trial_eval;
            }
        }
        cur
    }

    fn evaluate_card_candidate(
        &self,
        base_env: &BattleSimEnv,
        keys: &str,
        initial_target: i32,
        seeds: usize,
    ) -> f64 {
        let k = seeds.max(1).min(CRN_SEEDS.len());
        let mut total_seed_score = 0.0_f64;
        for &seed in CRN_SEEDS.iter().take(k) {
            let mut env = base_env.clone_with_seed(seed, true);
            env.turn += 1;
            env.execute_cards(keys, initial_target);
            env.finish_turn_phase();

            let mut rollout_policy =
                HeuristicPolicy::new().with_auto_master_skill(self.auto_master_skill);
            rollout_policy.reset();
            while !env.is_cleared() && !env.is_defeated() && env.turn < self.max_rollout_turns {
                env.step_turn(&mut rollout_policy);
            }
            if env.is_cleared() {
                total_seed_score += 1_000_000.0 - (env.turn as f64) * 1_000.0;
            } else {
                let dmg_ratio = env
                    .quest
                    .waves
                    .get(env.wave_idx)
                    .map(|w| {
                        let max_sum: i64 = w.iter().map(|e| e.max_hp.max(1) as i64).sum();
                        let cur_sum: i64 = w.iter().map(|e| e.hp.max(0) as i64).sum();
                        if max_sum > 0 {
                            ((max_sum - cur_sum).max(0) as f64) / (max_sum as f64)
                        } else {
                            0.0
                        }
                    })
                    .unwrap_or(0.0);
                total_seed_score += (env.wave_idx as f64) * 50_000.0 + dmg_ratio * 20_000.0;
            }
        }
        let np_count = keys.chars().take(3).filter(|c| matches!(c, '6' | '7' | '8')).count() as f64;
        total_seed_score / (k as f64) - np_count * 50.0
    }
}

/// Choose a subset of pure NP chargers that reaches `deficit` with minimal overflow
/// (avoiding dead 101..199% NP waste); tie-break by fewer skills cast.
/// Returns empty if no subset can cover `deficit`, preserving chargers for a later turn.
fn select_min_overflow_chargers(
    chargers: &[(usize, usize, usize, i32)],
    deficit: i32,
) -> Vec<(usize, usize, usize, i32)> {
    if deficit <= 0 || chargers.is_empty() {
        return Vec::new();
    }
    let n = chargers.len().min(8);
    let mut best_mask: Option<usize> = None;
    let mut best_key: (i32, u32) = (i32::MAX, u32::MAX);

    for mask in 1usize..(1usize << n) {
        let mut sum = 0i32;
        for (i, c) in chargers.iter().take(n).enumerate() {
            if (mask & (1 << i)) != 0 {
                sum += c.3;
            }
        }
        if sum >= deficit {
            let overflow = sum - deficit;
            let count = mask.count_ones();
            let key = (overflow, count);
            if key < best_key {
                best_key = key;
                best_mask = Some(mask);
            }
        }
    }

    let Some(mask) = best_mask else {
        return Vec::new();
    };
    chargers
        .iter()
        .take(n)
        .enumerate()
        .filter(|&(i, _)| (mask & (1 << i)) != 0)
        .map(|(_, &c)| c)
        .collect()
}

fn active_buffs_from_timed(buffs: &[TimedBuff]) -> ActiveBuffs {
    let mut out = ActiveBuffs::default();
    for b in buffs {
        if b.turns_left == 0 {
            continue;
        }
        out.atk_up += b.atk_up;
        out.card_up[0] += b.card_up[0];
        out.card_up[1] += b.card_up[1];
        out.card_up[2] += b.card_up[2];
        out.extra_up += b.extra_up;
        out.np_dmg_up += b.np_dmg_up;
        out.crit_up += b.crit_up;
        out.np_gain_up += b.np_gain_up;
        out.turns_left = out.turns_left.max(b.turns_left);
    }
    out
}

/// Canonical physical state fingerprint for order-independent skill deduplication.
/// Order-independent buffs produce identical hashes; order-sensitive actions
/// (`drains_self_np`, `cd_reduce`, `card_lock`) produce distinct hashes.
fn state_fingerprint(env: &BattleSimEnv) -> u64 {
    let mut h = DefaultHasher::new();
    env.stars.hash(&mut h);
    env.master_skill_cd.hash(&mut h);
    for s in &env.party {
        (s.hp > 0).hash(&mut h);
        s.np.hash(&mut h);
        s.skill_cd.hash(&mut h);
        s.card_lock_turns.hash(&mut h);
        s.invul_turns.hash(&mut h);
        s.taunt_turns.hash(&mut h);
        s.guts_hp.hash(&mut h);
        s.sleep_turns.hash(&mut h);
        s.np_sealed_turns.hash(&mut h);
        s.total_atk_up().hash(&mut h);
        s.total_card_up(0).hash(&mut h);
        s.total_card_up(1).hash(&mut h);
        s.total_card_up(2).hash(&mut h);
        s.total_extra_up().hash(&mut h);
        s.total_np_dmg_up().hash(&mut h);
        s.total_crit_up().hash(&mut h);
        s.total_np_gain_up().hash(&mut h);
    }
    for en in env.current_enemies() {
        en.hp.hash(&mut h);
        en.np_sealed_turns.hash(&mut h);
        en.stunned_turns.hash(&mut h);
    }
    h.finish()
}

/// Stepping-stone potential score used ONLY to keep promising non-monotonic intermediate
/// states alive inside the secondary beam track (e.g. #444 S3 draining NP before S2 refills
/// to 300%, or 40%->70%->90% NP charging steps). NEVER used for final candidate selection.
fn intermediate_potential(env: &BattleSimEnv) -> f64 {
    let mut pot = (env.stars as f64) * 2.0;
    for s in &env.party {
        if s.hp <= 0 || s.id == 0 {
            continue;
        }
        let is_attacker = s.np_type() != 2;
        if is_attacker {
            pot += (s.np.min(100) as f64) * 2.0;
            if s.np_sealed_turns == 0 {
                if s.np >= 100 {
                    pot += 80.0;
                }
                if s.np >= 200 {
                    pot += 40.0;
                }
            }
        }
        let max_card = s.total_card_up(0).max(s.total_card_up(1)).max(s.total_card_up(2));
        pot += (s.total_atk_up()
            + max_card
            + s.total_np_dmg_up()
            + s.total_extra_up() / 2
            + s.total_crit_up() / 2) as f64
            * 2.5;
        if s.card_lock_turns > 0 {
            pot += 150.0;
        }
    }
    pot
}

/// Enumerate all physically legal atomic skill actions from the current `BattleSimEnv` state.
fn legal_atomic_actions(env: &BattleSimEnv, auto_master_skill: bool) -> Vec<SkillAction> {
    let mut out = Vec::new();
    let living_slots: Vec<usize> = (0..3)
        .filter(|&i| env.party[i].hp > 0 && env.party[i].id > 0)
        .collect();
    for pos in 0..3 {
        let s = &env.party[pos];
        if s.hp <= 0 || s.id == 0 || s.sleep_turns > 0 {
            continue;
        }
        let spec = servant_spec(s.id);
        for skill in 0..3 {
            if s.skill_cd[skill] > 0 {
                continue;
            }
            let eff = skill_effect_for_form(spec, skill, s.runtime.skill_form);
            if eff.is_empty() {
                continue;
            }
            if eff.np_cost > 0 && s.np < eff.np_cost {
                continue;
            }
            if eff.target == TargetMode::SingleAlly {
                for &t in &living_slots {
                    out.push(SkillAction::servant(pos, skill, t + 1));
                }
            } else {
                out.push(SkillAction::servant(pos, skill, 0));
            }
        }
    }
    if auto_master_skill {
        if let Some((mc_id, lv)) = env.mystic_code {
            for k in 0..3 {
                if env.master_skill_cd[k] > 0 {
                    continue;
                }
                let Some(eff) = master_skill_effect(mc_id, lv, k) else {
                    continue;
                };
                if eff.is_order_change || eff.is_card_shuffle {
                    continue;
                }
                if eff.target == TargetMode::SingleAlly {
                    for &t in &living_slots {
                        out.push(SkillAction::master(k, t + 1));
                    }
                } else {
                    out.push(SkillAction::master(k, 0));
                }
            }
        }
    }
    out
}

struct BfNode {
    /// Exact admissible lower bound: `turns_spent + remaining_waves` (each remaining wave >= 1T).
    f_bound: u32,
    wave_idx: usize,
    skills_cast: u32,
    env: BattleSimEnv,
}

impl PartialEq for BfNode {
    fn eq(&self, other: &Self) -> bool {
        self.f_bound == other.f_bound
            && self.wave_idx == other.wave_idx
            && self.skills_cast == other.skills_cast
    }
}
impl Eq for BfNode {}
impl PartialOrd for BfNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for BfNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_bound
            .cmp(&self.f_bound)
            .then_with(|| self.wave_idx.cmp(&other.wave_idx))
            .then_with(|| other.skills_cast.cmp(&self.skills_cast))
    }
}

fn step_one_turn(env: &mut BattleSimEnv, spend_skills: bool, auto_master_skill: bool) {
    let mut pol = HeuristicPolicy::new().with_auto_master_skill(auto_master_skill);
    env.turn += 1;
    pol.begin_turn(env, env.turn);
    if spend_skills {
        for act in pol.skill_actions(env) {
            env.apply_skill_action(act);
        }
    }
    let keys = pol.select_cards(env);
    let tgt = pol.target();
    env.execute_cards(&keys, tgt);
    env.finish_turn_phase();
}

/// Best-First Branch-and-Bound multi-wave rollout evaluator.
/// Always expands the path with the lowest admissible total-turn bound (`turns + remaining_waves`),
/// automatically backtracking to 2-turn wave clears whenever a greedy 1-turn clear stalls on Wave 3.
pub(crate) fn rollout_best_first_turns(
    mut turn0_env: BattleSimEnv,
    turn0_actions: &[SkillAction],
    auto_master_skill: bool,
    max_turns: u32,
) -> (bool, u32, usize, f64) {
    turn0_env.turn += 1;
    for &act in turn0_actions {
        turn0_env.apply_skill_action(act);
    }
    let mut t0_pol = HeuristicPolicy::new().with_auto_master_skill(auto_master_skill);
    t0_pol.begin_turn(&turn0_env, turn0_env.turn);
    let keys = t0_pol.select_cards(&turn0_env);
    let tgt = t0_pol.target();
    turn0_env.execute_cards(&keys, tgt);
    turn0_env.finish_turn_phase();

    if turn0_env.is_cleared() {
        return (true, turn0_env.turn, turn0_env.wave_idx, 1.0);
    }
    if turn0_env.is_defeated() {
        return (false, turn0_env.turn, turn0_env.wave_idx, 0.0);
    }

    let total_waves = turn0_env.quest.waves.len();
    let rem0 = total_waves.saturating_sub(turn0_env.wave_idx) as u32;
    let mut heap = BinaryHeap::new();
    heap.push(BfNode {
        f_bound: turn0_env.turn + rem0,
        wave_idx: turn0_env.wave_idx,
        skills_cast: turn0_env.total_skills_cast,
        env: turn0_env,
    });

    let mut best_clear_turns = max_turns + 1;
    let mut best_fail_wave = 0usize;
    let mut best_fail_dmg = 0.0_f64;
    let mut expansions = 0u32;
    const MAX_BF_EXPANSIONS: u32 = 24;

    while let Some(node) = heap.pop() {
        if node.f_bound >= best_clear_turns {
            break;
        }
        if node.env.turn >= max_turns || expansions >= MAX_BF_EXPANSIONS {
            continue;
        }
        expansions += 1;

        let is_final_wave = node.env.wave_idx + 1 >= total_waves;
        let modes: &[bool] = if is_final_wave { &[true] } else { &[true, false] };
        let mut prev_fp: Option<u64> = None;

        for &spend in modes {
            let mut next_env = node.env.clone();
            step_one_turn(&mut next_env, spend, auto_master_skill);
            let fp = state_fingerprint(&next_env) ^ ((next_env.wave_idx as u64) << 48);
            if prev_fp == Some(fp) {
                continue;
            }
            prev_fp = Some(fp);

            if next_env.is_cleared() {
                if next_env.turn < best_clear_turns {
                    best_clear_turns = next_env.turn;
                }
                continue;
            }
            if next_env.is_defeated() {
                continue;
            }
            let rem = total_waves.saturating_sub(next_env.wave_idx) as u32;
            let f = next_env.turn + rem;
            if f < best_clear_turns && next_env.turn < max_turns {
                heap.push(BfNode {
                    f_bound: f,
                    wave_idx: next_env.wave_idx,
                    skills_cast: next_env.total_skills_cast,
                    env: next_env,
                });
            } else if best_clear_turns > max_turns {
                let dmg_ratio = next_env
                    .quest
                    .waves
                    .get(next_env.wave_idx)
                    .map(|w| {
                        let max_sum: i64 = w.iter().map(|e| e.max_hp.max(1) as i64).sum();
                        let cur_sum: i64 = w.iter().map(|e| e.hp.max(0) as i64).sum();
                        if max_sum > 0 {
                            ((max_sum - cur_sum).max(0) as f64) / (max_sum as f64)
                        } else {
                            0.0
                        }
                    })
                    .unwrap_or(0.0);
                if (next_env.wave_idx, (dmg_ratio * 1000.0) as i64)
                    > (best_fail_wave, (best_fail_dmg * 1000.0) as i64)
                {
                    best_fail_wave = next_env.wave_idx;
                    best_fail_dmg = dmg_ratio;
                }
            }
        }
    }

    if best_clear_turns <= max_turns {
        (true, best_clear_turns, total_waves, 1.0)
    } else {
        (false, max_turns, best_fail_wave, best_fail_dmg)
    }
}

impl LookaheadPolicy {
    /// Evaluate an arbitrary atomic skill sequence across `k` CRN seeds using Best-First
    /// Multi-Wave Branch-and-Bound, scored strictly by `win_rate >> -avg_turns >> -skills`.
    fn evaluate_atomic_sequence(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        actions: &[SkillAction],
        k_seeds: usize,
    ) -> MacroEval {
        let k = k_seeds.clamp(1, CRN_SEEDS.len());
        let mut clears = 0u32;
        let mut total_turns = 0u32;
        let mut total_seed_score = 0.0_f64;

        for &seed in &CRN_SEEDS[..k] {
            let env = base_env.clone_with_seed(seed, keep_initial_hand);
            let (cleared, turns, wave_idx, dmg_ratio) = rollout_best_first_turns(
                env,
                actions,
                self.auto_master_skill,
                DEFAULT_MAX_ROLLOUT_TURNS,
            );
            if cleared {
                clears += 1;
                total_seed_score += 1_000_000.0 - (turns as f64) * 1_000.0;
            } else {
                total_seed_score += (wave_idx as f64) * 50_000.0 + dmg_ratio * 20_000.0;
            }
            total_turns += turns;
        }
        let win_rate = (clears as f64) / (k as f64);
        let avg_turns = (total_turns as f64) / (k as f64);
        let mut cd_probe = base_env.clone();
        for &act in actions {
            cd_probe.apply_skill_action(act);
        }
        let remaining_cd_t0: i32 = cd_probe
            .party
            .iter()
            .filter(|s| s.hp > 0 && s.id > 0)
            .flat_map(|s| s.skill_cd)
            .map(|c| c as i32)
            .sum();
        // Tiny last-place tie-breaker: fewer skill taps, then lower remaining CD (so
        // cooldown-consuming skills fire before `cd_reduce` on exact win_rate+turns ties).
        let score = total_seed_score / (k as f64)
            - (actions.len() as f64) * 5.0
            - (remaining_cd_t0 as f64) * 0.05;
        let plan = if actions.is_empty() {
            MacroPlan::SaveAll
        } else {
            MacroPlan::BurstAll
        };
        MacroEval {
            plan,
            actions_label: format_atomic_actions(actions),
            win_rate,
            avg_turns,
            avg_hp_ratio: 1.0,
            score,
        }
    }

    /// Canonical setup key for cross-battle path caching (party IDs/forms, mystic code,
    /// wave index/count, and current wave enemy HP buckets).
    fn strategy_cache_key(&self, base_env: &BattleSimEnv) -> u64 {
        let mut h = DefaultHasher::new();
        for s in &base_env.party {
            s.id.hash(&mut h);
            s.runtime.skill_form.hash(&mut h);
            (s.np >= 100).hash(&mut h);
        }
        base_env.mystic_code.map(|(id, _)| id).hash(&mut h);
        self.turn.stage.hash(&mut h);
        base_env.quest.waves.len().hash(&mut h);
        for en in base_env.current_enemies() {
            (en.hp / 2_000).hash(&mut h);
        }
        h.finish()
    }

    fn record_cached_path(&mut self, key: u64, seq: &[SkillAction]) {
        if seq.is_empty() {
            return;
        }
        if self.path_cache.len() >= 64 && !self.path_cache.contains_key(&key) {
            if let Some(&old_k) = self.path_cache.keys().next() {
                self.path_cache.remove(&old_k);
            }
        }
        let entry = self.path_cache.entry(key).or_default();
        entry.retain(|s| s != seq);
        entry.insert(0, seq.to_vec());
        entry.truncate(3);
    }

    /// Dual-Track State-Deduped Atomic Skill Beam Search (Depth 0..=8, time-budgeted,
    /// W = 4 score + 2 stepping-stone) seeded with cross-battle cached winning paths.
    fn search_atomic_skill_plan(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        cache_key: u64,
        t_start: Instant,
    ) -> (Vec<SkillAction>, MacroEval, Vec<MacroEval>) {
        const MAX_DEPTH: usize = 8;
        const W_SCORE: usize = 4;
        const W_STEPPING: usize = 2;
        const SEARCH_BUDGET_MS: f64 = 180.0;

        let remaining_waves = base_env
            .quest
            .waves
            .len()
            .saturating_sub(base_env.wave_idx)
            .max(1) as f64;
        let fast_k = self.rollout_seeds.min(2).max(1);

        let mut visited_fps: HashSet<u64> = HashSet::new();
        visited_fps.insert(state_fingerprint(base_env));

        let eval0 = self.evaluate_atomic_sequence(base_env, keep_initial_hand, &[], fast_k);
        let mut all_candidates: Vec<(Vec<SkillAction>, MacroEval)> =
            vec![(Vec::new(), eval0.clone())];
        let mut frontier: Vec<(Vec<SkillAction>, BattleSimEnv, MacroEval, f64)> = vec![(
            Vec::new(),
            base_env.clone(),
            eval0,
            intermediate_potential(base_env),
        )];

        // Priority-seed proven winning paths from prior battles with the same setup.
        if let Some(cached_paths) = self.path_cache.get(&cache_key) {
            for cached_seq in cached_paths {
                let mut cur_env = base_env.clone();
                let mut valid_seq = Vec::new();
                for &act in cached_seq {
                    if legal_atomic_actions(&cur_env, self.auto_master_skill).contains(&act) {
                        cur_env.apply_skill_action(act);
                        valid_seq.push(act);
                    } else {
                        break;
                    }
                }
                if !valid_seq.is_empty() && visited_fps.insert(state_fingerprint(&cur_env)) {
                    let eval = self.evaluate_atomic_sequence(
                        base_env,
                        keep_initial_hand,
                        &valid_seq,
                        fast_k,
                    );
                    let pot = intermediate_potential(&cur_env);
                    all_candidates.push((valid_seq.clone(), eval.clone()));
                    frontier.push((valid_seq, cur_env, eval, pot));
                }
            }
        }

        // Only early-stop at the exact physical lower bound: 100% clear in `remaining_waves` turns.
        let hits_physical_lower_bound = |e: &MacroEval| -> bool {
            e.win_rate >= 1.0 && e.avg_turns <= remaining_waves + 0.01
        };

        let already_optimal = all_candidates
            .iter()
            .any(|(_, e)| hits_physical_lower_bound(e));

        if !already_optimal {
            for depth in 1..=MAX_DEPTH {
                if depth > 1 && t_start.elapsed().as_secs_f64() * 1000.0 >= SEARCH_BUDGET_MS {
                    break;
                }
                let mut next_layer: Vec<(Vec<SkillAction>, BattleSimEnv, MacroEval, f64)> =
                    Vec::new();
                for (seq, env, _, _) in &frontier {
                    for act in legal_atomic_actions(env, self.auto_master_skill) {
                        let mut next_env = env.clone();
                        next_env.apply_skill_action(act);
                        let fp = state_fingerprint(&next_env);
                        if !visited_fps.insert(fp) {
                            continue;
                        }
                        let mut next_seq = seq.clone();
                        next_seq.push(act);
                        let eval = self.evaluate_atomic_sequence(
                            base_env,
                            keep_initial_hand,
                            &next_seq,
                            fast_k,
                        );
                        let pot = intermediate_potential(&next_env);
                        all_candidates.push((next_seq.clone(), eval.clone()));
                        next_layer.push((next_seq, next_env, eval, pot));
                    }
                }
                if next_layer.is_empty() {
                    break;
                }
                // Check if we already achieved the exact physical lower bound (`remaining_waves` turns).
                if next_layer.iter().any(|(_, _, e, _)| hits_physical_lower_bound(e)) {
                    break;
                }

                // Dual-Track Beam selection:
                // Track 1 (W_SCORE = 4): best real multi-wave outcome (`win_rate >> -avg_turns`).
                // Track 2 (W_STEPPING = 2): highest intermediate potential (keeps non-monotonic
                // stepping stones like #444 S3 drain or 40%->70%->90% NP charging alive!).
                next_layer.sort_by(|a, b| {
                    b.2.score
                        .partial_cmp(&a.2.score)
                        .unwrap_or(Ordering::Equal)
                });
                let mut chosen_indices: Vec<usize> = Vec::with_capacity(W_SCORE + W_STEPPING);
                for i in 0..next_layer.len().min(W_SCORE) {
                    chosen_indices.push(i);
                }
                let mut rem_by_pot: Vec<usize> = (W_SCORE..next_layer.len()).collect();
                rem_by_pot.sort_by(|&a, &b| {
                    next_layer[b]
                        .3
                        .partial_cmp(&next_layer[a].3)
                        .unwrap_or(Ordering::Equal)
                });
                for i in rem_by_pot.into_iter().take(W_STEPPING) {
                    chosen_indices.push(i);
                }
                frontier = chosen_indices
                    .into_iter()
                    .map(|i| next_layer[i].clone())
                    .collect();
            }
        }

        // Finalists: re-verify Top 5 unique sequences across all depths with full CRN seeds,
        // ranking 100% strictly by `win_rate >> -avg_turns >> -skills_cast` (no intermediate potential).
        all_candidates.sort_by(|a, b| {
            b.1.score
                .partial_cmp(&a.1.score)
                .unwrap_or(Ordering::Equal)
        });
        let mut finalists: Vec<Vec<SkillAction>> = Vec::new();
        for (seq, _) in all_candidates {
            if !finalists.contains(&seq) {
                finalists.push(seq);
                if finalists.len() >= 5 {
                    break;
                }
            }
        }
        if !finalists.iter().any(|s| s.is_empty()) {
            finalists.push(Vec::new());
        }

        let mut best_seq = Vec::new();
        let mut best_eval: Option<MacroEval> = None;
        let mut summary_evals = Vec::with_capacity(finalists.len());
        for seq in finalists {
            let eval =
                self.evaluate_atomic_sequence(base_env, keep_initial_hand, &seq, self.rollout_seeds);
            if best_eval.as_ref().is_none_or(|b| eval.score > b.score) {
                best_eval = Some(eval.clone());
                best_seq = seq;
            }
            summary_evals.push(eval);
        }
        let best_eval = best_eval.unwrap_or_else(|| {
            self.evaluate_atomic_sequence(base_env, keep_initial_hand, &[], self.rollout_seeds)
        });
        (best_seq, best_eval, summary_evals)
    }
}

impl BattlePolicy for LookaheadPolicy {
    fn reset(&mut self) {
        self.turn = Turn::new();
        self.turn.auto_master_skill = self.auto_master_skill;
        self.tracked_buffs = [Vec::new(), Vec::new(), Vec::new()];
        self.chosen_plan = MacroPlan::BurstAll;
        self.chosen_label = "BurstAll".to_string();
        self.chosen_hint = CardPlanHint::Default;
        self.last_evals.clear();
        self.active_card_lock_slot = None;
    }

    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32) {
        self.active_card_lock_slot = None;
        if turn > 1 {
            self.tick_tracked_buffs();
        } else {
            self.tracked_buffs = [Vec::new(), Vec::new(), Vec::new()];
        }
        self.turn.begin_turn(vision, turn);
        self.sync_turn_active_buffs();
    }

    fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction> {
        let t0 = Instant::now();
        // Fast path when no field servants are identified yet (e.g. blank test frames).
        if self.turn.servants.iter().all(|s| s.id == 0) {
            self.chosen_plan = MacroPlan::BurstAll;
            self.chosen_hint = CardPlanHint::Default;
            self.last_elapsed_ms = 0.0;
            return Vec::new();
        }

        // Build the live simulation snapshot ONCE per turn so `BattleVision` (and Vision OCR)
        // is never re-queried across the `candidates × CRN_SEEDS` rollout matrix.
        let v_cols = vision.get_card_color();
        let keep_initial_hand = v_cols.iter().all(|&c| (0..=2).contains(&c));
        let mut base_env = BattleSimEnv::from_vision(
            vision,
            &self.tracked_buffs,
            &self.turn.initial_ally_hp,
            CRN_SEEDS[0],
        );
        if let Some(lock_slot) = self.active_card_lock_slot {
            if lock_slot < 3 && base_env.party[lock_slot].hp > 0 {
                base_env.party[lock_slot].card_lock_turns = 1;
            }
        }
        let cur_hps: Vec<i32> = base_env
            .quest
            .waves
            .first()
            .map(|w| w.iter().filter(|e| e.is_alive()).map(|e| e.hp).collect())
            .unwrap_or_default();
        let cur_bbs: Vec<u8> = base_env
            .quest
            .waves
            .first()
            .map(|w| {
                w.iter()
                    .filter(|e| e.is_alive())
                    .map(|e| e.break_bars)
                    .collect()
            })
            .unwrap_or_default();
        let rem_reserves = base_env.wave_reserves.first().map_or(0, Vec::len);
        let forms = [
            base_env.party[0].runtime.skill_form,
            base_env.party[1].runtime.skill_form,
            base_env.party[2].runtime.skill_form,
        ];
        let rem_str = if rem_reserves > 0 {
            format!(" rem={rem_reserves}")
        } else {
            String::new()
        };
        let form_str = if forms.iter().any(|&f| f > 0) {
            format!(" f={forms:?}")
        } else {
            String::new()
        };
        self.last_snapshot_summary = format!(
            "W{}/{} hp={cur_hps:?}{rem_str} bb={cur_bbs:?}{form_str}",
            self.turn.stage,
            base_env.quest.waves.len()
        );

        // State-deduped Dual-Track Atomic Skill Beam Search + Best-First Multi-Wave
        // Branch-and-Bound, seeded by prior-battle cached winning paths for the same setup.
        let cache_key = self.strategy_cache_key(&base_env);
        let (mut best_actions, best_eval, evals) =
            self.search_atomic_skill_plan(&base_env, keep_initial_hand, cache_key, t0);
        self.last_evals = evals;
        self.chosen_plan = best_eval.plan;
        self.chosen_hint = CardPlanHint::Default;
        if !best_actions.is_empty() {
            best_actions = self.prune_redundant_actions(
                &base_env,
                keep_initial_hand,
                best_eval.plan,
                best_actions,
                CardPlanHint::Default,
            );
            self.record_cached_path(cache_key, &best_actions);
        }
        self.chosen_label = format_atomic_actions(&best_actions);
        for act in &best_actions {
            if act.kind == SkillKind::Servant && act.servant < 3 && act.skill < 3 {
                self.turn.countdown[act.servant][act.skill] = 1;
                let eff = skill_effect_for_form(
                    self.turn.servants[act.servant],
                    act.skill,
                    self.turn.runtime_stats[act.servant].skill_form,
                );
                if eff.card_lock {
                    self.active_card_lock_slot = Some(act.servant);
                }
            } else if act.kind == SkillKind::Master && act.skill < 3 {
                self.turn.master_used[act.skill] = true;
            }
        }
        self.record_chosen_buffs(&best_actions);
        self.sync_turn_active_buffs();
        self.last_elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        best_actions
    }

    fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
        self.sync_turn_active_buffs();
        let mut candidates = self.turn.top_card_candidates(vision, self.chosen_hint, 6);
        if self.chosen_hint != CardPlanHint::Default {
            for extra in self.turn.top_card_candidates(vision, CardPlanHint::Default, 2) {
                if candidates.len() >= 6 {
                    break;
                }
                if !candidates
                    .iter()
                    .any(|(k, _)| k.chars().take(3).eq(extra.0.chars().take(3)))
                {
                    candidates.push(extra);
                }
            }
        }

        let v_cols = vision.get_card_color();
        let has_real_hand = v_cols.iter().all(|&c| (0..=2).contains(&c));
        let last_stage = self.turn.stage > 0 && self.turn.stage >= self.turn.stage_total;
        let has_clean_wave_clear = candidates.iter().any(|(k, s)| {
            if !s.wave_cleared {
                return false;
            }
            if last_stage {
                return true;
            }
            let np_cnt = k.chars().take(3).filter(|c| matches!(c, '6' | '7' | '8')).count();
            np_cnt <= 1
        });
        let chosen = if candidates.len() > 1
            && has_real_hand
            && self.turn.servants.iter().any(|s| s.id != 0)
        {
            let base_env = BattleSimEnv::from_vision(
                vision,
                &self.tracked_buffs,
                &self.turn.initial_ally_hp,
                CRN_SEEDS[0],
            );
            let phase2_seeds = self.rollout_seeds.min(4);
            let n = candidates.len();
            let mut best_idx = 0usize;
            let mut best_score = f64::NEG_INFINITY;
            for (rank, (cand_keys, summary)) in candidates.iter().enumerate() {
                // Never override a guaranteed 1T wave clear (`<= 1` NP, or any clear on the
                // final wave) with a non-clearing hand based on noisy guessed future waves.
                if has_clean_wave_clear && !summary.wave_cleared {
                    continue;
                }
                let rollout_score = self.evaluate_card_candidate(
                    &base_env,
                    cand_keys,
                    self.turn.target,
                    phase2_seeds,
                );
                // Small rank tie-breaker preserves `card_eval` preferences (safety margin,
                // Arts Chain, fewer NPs) when multi-turn outcomes tie.
                let score = rollout_score + ((n - rank) as f64) * 2.0;
                if score > best_score {
                    best_score = score;
                    best_idx = rank;
                }
            }
            candidates.swap_remove(best_idx)
        } else {
            candidates
                .into_iter()
                .next()
                .unwrap_or_else(|| ("12345".into(), TurnPlanSummary::default()))
        };

        let (keys, summary) = chosen;
        self.turn.last_plan = Some(summary);
        // Record party-wide buffs granted by support NPs (e.g. Castoria NP: +30% ATK 3T)
        // so subsequent turns' lookahead and damage predictions reflect them.
        for ch in keys.chars().take(3) {
            let slot = match ch {
                '6' => Some(0),
                '7' => Some(1),
                '8' => Some(2),
                _ => None,
            };
            if let Some(s) = slot {
                if self.turn.servants[s].id != 0 && self.turn.servants[s].np_type == 2 {
                    for i in 0..3 {
                        if self.turn.servants[i].id != 0 {
                            self.tracked_buffs[i].push(TimedBuff {
                                atk_up: 30,
                                turns_left: 3,
                                ..Default::default()
                            });
                        }
                    }
                }
            }
        }
        keys
    }

    fn target(&self) -> i32 {
        self.turn.target
    }

    fn plan_summary(&self) -> Option<TurnPlanSummary> {
        let mut summary = self.turn.last_plan.clone()?;
        summary.chain_label = format!("[{}] {}", self.chosen_plan.label(), summary.chain_label);
        Some(summary)
    }

    fn eval_report(&self) -> Option<String> {
        if self.last_evals.is_empty() {
            return None;
        }
        let items: Vec<String> = self
            .last_evals
            .iter()
            .map(|e| {
                format!(
                    "{}:{:.0}%/{:.1}T",
                    e.actions_label,
                    e.win_rate * 100.0,
                    e.avg_turns
                )
            })
            .collect();
        Some(format!(
            "lookahead={:.1}ms snap=({}) best={} [{}]",
            self.last_elapsed_ms,
            self.last_snapshot_summary,
            self.chosen_label,
            items.join(", ")
        ))
    }
}

#[derive(Debug, Clone)]
pub struct MysticCodeScore {
    pub mc_id: u32,
    pub level: u8,
    pub win_rate: f64,
    pub avg_turns: f64,
    pub avg_hp_ratio: f64,
    pub score: f64,
}

/// Evaluate candidate `(mc_id, level)` Mystic Codes for a quest + frontline party using
/// multi-wave `LookaheadPolicy` rollouts. Sorted best-first by `win_rate -> avg_turns -> hp_ratio`.
pub fn evaluate_mystic_codes(
    quest: &SimQuest,
    party: &[SimServant; 3],
    candidates: &[(u32, u8)],
    seeds: &[u64],
) -> Vec<MysticCodeScore> {
    let run_seeds: &[u64] = if seeds.is_empty() { &[11, 29] } else { seeds };
    let k = run_seeds.len() as f64;
    let mut scores = Vec::with_capacity(candidates.len());

    for &(mc_id, level) in candidates {
        let mut clears = 0u32;
        let mut total_turns = 0u32;
        let mut total_hp_ratio = 0.0_f64;
        let mut total_seed_score = 0.0_f64;

        for &seed in run_seeds {
            let mut env = BattleSimEnv::new(quest.clone(), party.clone(), seed)
                .with_mystic_code(Some((mc_id, level)));
            let mut policy = LookaheadPolicy::new()
                .with_auto_master_skill(true)
                .with_rollout_seeds(2);
            let res = run_episode(&mut env, &mut policy, DEFAULT_MAX_ROLLOUT_TURNS);
            if res.cleared {
                clears += 1;
                total_hp_ratio += res.hp_ratio;
                total_seed_score += 1_000_000.0 - (res.turns as f64) * 1_000.0;
            } else {
                total_seed_score += (env.wave_idx as f64) * 50_000.0;
            }
            total_turns += res.turns;
        }

        scores.push(MysticCodeScore {
            mc_id,
            level,
            win_rate: (clears as f64) / k,
            avg_turns: (total_turns as f64) / k,
            avg_hp_ratio: total_hp_ratio / k,
            score: total_seed_score / k,
        });
    }

    scores.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.level.cmp(&a.level))
    });
    scores
}

#[derive(Debug, Clone, Copy)]
pub struct SupportSimCandidate {
    pub servant_id: i32,
    pub level: Option<u32>,
    pub np_level: Option<u32>,
    pub skill_levels: Option<[u32; 3]>,
    pub skill_form: u8,
    pub start_np: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct SupportSimScore {
    pub candidate_idx: usize,
    pub servant_id: i32,
    pub skill_form: u8,
    pub win_rate: f64,
    pub avg_turns: f64,
    pub score: f64,
}

/// Evaluate candidate Support servants by plugging each into Slot 2 alongside the user's
/// own frontline (`my_frontline[0..2]`) on the current quest in `BattleSimEnv`.
/// Ranks purely by minimalist terminal objective (`win_rate >> -avg_turns`), zero hardcoded rules.
pub fn evaluate_support_candidates(
    quest: &SimQuest,
    my_frontline: &[SimServant; 2],
    candidates: &[SupportSimCandidate],
    mystic_code: Option<(u32, u8)>,
    seeds: &[u64],
) -> Vec<SupportSimScore> {
    let run_seeds: &[u64] = if seeds.is_empty() { &[11, 29] } else { seeds };
    let k = run_seeds.len() as f64;
    let mut scores = Vec::with_capacity(candidates.len());

    for (idx, cand) in candidates.iter().enumerate() {
        let mut sup = SimServant::new(cand.servant_id, cand.start_np);
        let base_atk = crate::skill_effects::find_exact_profile(cand.servant_id)
            .map_or(11_000, |p| p.atk_max);
        let lv = cand.level.unwrap_or(90);
        let grail_mul = if lv >= 120 {
            1.28
        } else if lv >= 100 {
            1.12
        } else if lv < 80 {
            (lv as f64 / 90.0).clamp(0.45, 0.95)
        } else {
            1.0
        };
        sup.runtime = crate::policy::ServantRuntimeStats {
            real_atk: Some(((base_atk as f64) * grail_mul) as i32 + 1_000),
            np_level: cand.np_level,
            skill_levels: cand.skill_levels,
            ce_effect: crate::policy::CePassiveEffect::default(),
            skill_form: cand.skill_form,
        };
        let party = [my_frontline[0].clone(), my_frontline[1].clone(), sup];

        let mut clears = 0u32;
        let mut total_turns = 0u32;
        let mut total_seed_score = 0.0_f64;

        for &seed in run_seeds {
            let mut env = BattleSimEnv::new(quest.clone(), party.clone(), seed)
                .with_mystic_code(mystic_code);
            let mut policy = LookaheadPolicy::new()
                .with_auto_master_skill(mystic_code.is_some())
                .with_rollout_seeds(2);
            let res = run_episode(&mut env, &mut policy, DEFAULT_MAX_ROLLOUT_TURNS);
            if res.cleared {
                clears += 1;
                total_seed_score += 1_000_000.0 - (res.turns as f64) * 1_000.0;
            } else {
                total_seed_score += (env.wave_idx as f64) * 50_000.0;
            }
            total_turns += res.turns;
        }

        scores.push(SupportSimScore {
            candidate_idx: idx,
            servant_id: cand.servant_id,
            skill_form: cand.skill_form,
            win_rate: (clears as f64) / k,
            avg_turns: (total_turns as f64) / k,
            score: total_seed_score / k,
        });
    }

    scores.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let na = candidates[a.candidate_idx].np_level.unwrap_or(1);
                let nb = candidates[b.candidate_idx].np_level.unwrap_or(1);
                nb.cmp(&na)
            })
    });
    scores
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{ServantRuntimeStats, ce_passive_by_name};
    use crate::sim_env::{SimEnemy, SimQuest, SimServant, run_episode};
    use std::time::Instant;

    fn ozymandias_three_wave_quest() -> SimQuest {
        SimQuest {
            name: "神王奥斯曼狄斯 3/3".into(),
            waves: vec![
                vec![
                    SimEnemy::new("肃正骑士A", 1, 14_000, 3),
                    SimEnemy::new("肃正骑士B", 1, 14_000, 3),
                ],
                vec![
                    SimEnemy::new("斯芬克斯", 4, 38_000, 4),
                    SimEnemy::new("守卫兵", 4, 18_000, 3),
                ],
                vec![SimEnemy::new("神王奥斯曼狄斯", 4, 210_000, 4)],
            ],
        }
    }

    #[test]
    fn multi_core_team_clears_ozymandias_efficiently_and_conserves_early_burst() {
        let party = [
            SimServant::new(418, 50).with_runtime(ServantRuntimeStats {
                real_atk: Some(14_647),
                np_level: Some(2),
                skill_levels: Some([10, 10, 10]),
                ce_effect: Default::default(),
                ..Default::default()
            }),
            SimServant::new(284, 50),
            SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                real_atk: Some(19_687),
                np_level: Some(2),
                skill_levels: Some([10, 10, 10]),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
        ];

        let mut env_lookahead = BattleSimEnv::new(ozymandias_three_wave_quest(), party.clone(), 42);
        let mut lookahead = LookaheadPolicy::new();
        let res_la = run_episode(&mut env_lookahead, &mut lookahead, 15);

        let mut env_heur = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 42);
        let mut heur = HeuristicPolicy::new();
        let res_h = run_episode(&mut env_heur, &mut heur, 15);

        assert!(res_la.cleared, "LookaheadPolicy failed to clear Ozymandias 3/3: {res_la:?}");
        assert!(
            res_la.turns <= res_h.turns,
            "LookaheadPolicy ({}T) should be <= HeuristicPolicy ({}T)",
            res_la.turns,
            res_h.turns
        );
    }

    #[test]
    fn new_account_support_carry_uses_survival_and_clears_high_damage_boss() {
        // New account: Waver (#37, low HP) + Georgios (#24, Taunt+Def+Guts) + Friend Heracles (#47, NP5 Lv100).
        let quest = SimQuest {
            name: "新号抱大腿3面本".into(),
            waves: vec![
                vec![
                    SimEnemy::new("强敌小怪A", 1, 22_000, 3),
                    SimEnemy::new("强敌小怪B", 1, 22_000, 3),
                ],
                vec![
                    SimEnemy::new("精英骑兵", 4, 48_000, 3),
                ],
                vec![SimEnemy::new("关底强敌", 1, 145_000, 3)],
            ],
        };
        let party = [
            SimServant::new(37, 0).with_hp(8_500, 8_500),  // 孔明
            SimServant::new(24, 0).with_hp(9_500, 9_500),  // 乔尔乔斯
            SimServant::new(47, 50)
                .with_hp(14_500, 14_500)
                .with_runtime(ServantRuntimeStats {
                    real_atk: Some(14_200),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: Default::default(),
                    ..Default::default()
                }),
        ];

        let mut env_la = BattleSimEnv::new(quest, party, 19);
        let mut lookahead = LookaheadPolicy::new();
        let res_la = run_episode(&mut env_la, &mut lookahead, 15);
        assert!(
            res_la.cleared,
            "LookaheadPolicy should clear 3-wave quest with Waver+Georgios+Heracles: {res_la:?}"
        );
    }

    #[test]
    fn single_turn_lookahead_runs_within_realtime_budget() {
        let party = [
            SimServant::new(418, 50),
            SimServant::new(284, 50),
            SimServant::new(355, 50),
        ];
        let env = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 7);
        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&env, 1);

        let t0 = Instant::now();
        let _actions = policy.skill_actions(&env);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        // Debug builds are ~5-10x slower than release; keep generous bound for debug CI (< 250ms).
        assert!(
            elapsed_ms < 250.0,
            "LookaheadPolicy single turn took too long: {elapsed_ms:.1}ms"
        );
        assert!(!policy.last_evals().is_empty());
    }

    #[test]
    fn min_overflow_charger_saves_castoria_s2_when_ibuki_s3_covers_deficit() {
        // Reproduces live log [T089]/[T288]: Ibuki starts at 50% NP, Castoria S1 (Lv6 = +25%)
        // leaves deficit=25%. Between Castoria S2 (Lv7 = +16%) and Ibuki S3 (Lv10 = +50%),
        // must NOT cast both (141% overflow) — only Ibuki S3 should fire, saving Castoria S2.
        let party = [
            SimServant::new(418, 50),
            SimServant::new(284, 100).with_runtime(ServantRuntimeStats {
                skill_levels: Some([6, 7, 3]),
                ..Default::default()
            }),
            SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                real_atk: Some(19_687),
                np_level: Some(5),
                skill_levels: Some([10, 10, 10]),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
        ];
        let env = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 11);
        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&env, 1);
        let (actions, _) = policy.build_macro_actions(&env, MacroPlan::SpendOne(2));

        let cast_castoria_s2 = actions.iter().any(|a| a.servant == 1 && a.skill == 1);
        let cast_ibuki_s3 = actions.iter().any(|a| a.servant == 2 && a.skill == 2);
        assert!(cast_ibuki_s3, "should cast Ibuki S3 to cover 25% deficit: {actions:?}");
        assert!(
            !cast_castoria_s2,
            "should save Castoria S2 instead of overflowing Ibuki to 141%: {actions:?}"
        );
    }

    #[test]
    fn mystic_code_mages_association_tops_up_80_np_and_chaldea_casts_s2_not_blind_s1() {
        let quest = SimQuest {
            name: "Boss 1T".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 140_000, 4)]],
        };
        // 1. Mages Association Uniform (30, Lv3): S2 +20% NP brings Ibuki from 80% -> 100%.
        let party = [
            SimServant::new(418, 0).with_skill_cd([5, 5, 5]),
            SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
            SimServant::new(355, 80)
                .with_skill_cd([5, 5, 5])
                .with_runtime(ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(5),
                    ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }),
        ];
        let env = BattleSimEnv::new(quest.clone(), party.clone(), 11).with_mystic_code(Some((30, 3)));
        let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
        policy.begin_turn(&env, 1);
        let actions = policy.skill_actions(&env);
        assert!(
            actions.iter().any(|a| a.kind == SkillKind::Master && a.skill == 1 && a.target == 3),
            "Mages Association should cast M2 (灵子转让 +20% NP) on Ibuki (slot 3): {actions:?}"
        );

        // 2. Chaldea Uniform (1, Lv4): must NOT cast M1 heal at full HP; should cast M2 ATK up on 100% NP Boss turn.
        let mut party_full = party;
        party_full[2].np = 100;
        let env2 = BattleSimEnv::new(quest, party_full, 11).with_mystic_code(Some((1, 4)));
        let mut policy2 = LookaheadPolicy::new().with_auto_master_skill(true);
        policy2.begin_turn(&env2, 1);
        let actions2 = policy2.skill_actions(&env2);
        assert!(
            !actions2.iter().any(|a| a.kind == SkillKind::Master && a.skill == 0),
            "Chaldea Uniform must NOT waste M1 heal at full HP: {actions2:?}"
        );
        assert!(
            actions2.iter().any(|a| a.kind == SkillKind::Master && a.skill == 1 && a.target == 3),
            "Chaldea Uniform should cast M2 (瞬间强化) on Ibuki: {actions2:?}"
        );
    }

    #[test]
    fn evaluate_mystic_codes_ranks_mages_association_above_atlas_when_needing_20_np() {
        let quest = SimQuest {
            name: "80NP Boss".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 130_000, 3)]],
        };
        let party = [
            SimServant::new(418, 0).with_skill_cd([5, 5, 5]),
            SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
            SimServant::new(355, 80)
                .with_skill_cd([5, 5, 5])
                .with_runtime(ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(5),
                    ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }),
        ];
        // Compare 30 (魔术协会 +20% NP) vs 40 (阿特拉斯院 CD-2 while skills at CD=5) vs 1 (初始服).
        let ranked = evaluate_mystic_codes(&quest, &party, &[(40, 1), (1, 4), (30, 3)], &[11, 29]);
        assert_eq!(ranked.len(), 3);
        assert_eq!(
            ranked[0].mc_id, 30,
            "Mages Association (+20% NP) should rank #1 for 80% NP Turn-1 clear: {ranked:?}"
        );
    }

    #[test]
    fn calibrated_weak_facecards_and_strong_np_shifts_lookahead_off_save_all() {
        let quest = SimQuest {
            name: "2面校准测试".into(),
            waves: vec![
                vec![
                    SimEnemy::new("小怪A", 1, 28_000, 3),
                    SimEnemy::new("小怪B", 1, 28_000, 3),
                    SimEnemy::new("小怪C", 1, 28_000, 3),
                ],
                vec![SimEnemy::new("Boss", 1, 140_000, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 50),
            SimServant::new(284, 50),
            SimServant::new(355, 100),
        ];
        let mut env = BattleSimEnv::new(quest, party, 11);
        env.facecard_dmg_scale = 0.55;
        env.np_dmg_scales = [1.0, 1.0, 2.0];
        env.np_refund_scales = [1.0, 1.0, 1.6];

        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&env, 1);
        let _actions = policy.skill_actions(&env);
        assert_ne!(
            policy.chosen_plan(),
            MacroPlan::SaveAll,
            "with weak facecards (0.55x) and strong refunded AoE NP (2.0x/1.6x), Lookahead should fire NP instead of SaveAll"
        );
    }

    #[test]
    fn healthy_one_turn_clear_never_picks_survive_to_waste_heal_master_skill() {
        // Reproduces live log [T1465]: healthy party (~90% HP) with ready AoE NP that
        // clears W3/1 in 1 turn must NOT pick `Survive` just to top off HP with M1 heal.
        let quest = SimQuest {
            name: "W3 1T清场".into(),
            waves: vec![vec![
                SimEnemy::new("E1", 1, 78_000, 4),
                SimEnemy::new("E2", 1, 54_000, 4),
                SimEnemy::new("E3", 1, 54_000, 4),
            ]],
        };
        let party = [
            SimServant::new(418, 100).with_hp(13_000, 14_000).with_skill_cd([5, 5, 5]),
            SimServant::new(284, 0).with_hp(10_500, 11_500).with_skill_cd([5, 5, 5]),
            SimServant::new(355, 100)
                .with_hp(15_000, 16_500)
                .with_skill_cd([5, 5, 5])
                .with_runtime(ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(5),
                    ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }),
        ];
        let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((30, 3)));
        let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
        policy.begin_turn(&env, 1);
        let actions = policy.skill_actions(&env);
        assert_ne!(
            policy.chosen_plan(),
            MacroPlan::Survive,
            "healthy 1T clear should not waste Survive/heal M1: {actions:?}"
        );
        assert!(actions.is_empty(), "expected 0 skills wasted on guaranteed 1T clear: {actions:?}");
    }

    #[test]
    fn prunes_unachievable_spend_one_when_slot_cannot_reach_100_np() {
        // Reproduces live log [T124]: Ciel at 107% NP, Castoria at 100% NP, Zerk Castoria (#386) at 18% NP
        // with all skills on CD. SpendOne(2) must NOT be generated so it can never mask Ciel's ready NP.
        let quest = SimQuest {
            name: "T124 复现".into(),
            waves: vec![
                vec![SimEnemy::new("W2", 1, 182_253, 4)],
                vec![SimEnemy::new("W3", 1, 181_674, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 107).with_skill_cd([5, 5, 5]),
            SimServant::new(284, 100).with_skill_cd([5, 5, 5]),
            SimServant::new(386, 18).with_skill_cd([5, 5, 5]),
        ];
        let env = BattleSimEnv::new(quest, party, 11);
        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&env, 1);
        let plans = policy.candidate_plans(&env);
        assert!(
            plans.contains(&MacroPlan::SpendOne(0)),
            "Ciel at 107% NP should have SpendOne(0): {plans:?}"
        );
        assert!(
            !plans.contains(&MacroPlan::SpendOne(2)),
            "slot 2 at 18% NP with all skills on CD must NOT generate SpendOne(2): {plans:?}"
        );
    }

    #[test]
    fn wave1_avoids_seven_skill_dump_and_wasted_master_skill_t042() {
        // Reproduces live log [T042]: W1/3 131,405 HP with [418 Ciel, 284 Castoria, 386 Zerktoria]
        // at np=[50, 100, 70] and Chaldea Uniform. Must not dump 7 skills or waste M2 on W1.
        let quest = SimQuest {
            name: "T042 复现 3面本".into(),
            waves: vec![
                vec![SimEnemy::new("W1强敌", 1, 131_405, 4)],
                vec![SimEnemy::new("W2强敌", 1, 180_000, 4)],
                vec![SimEnemy::new("W3Boss", 1, 240_000, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 50).with_runtime(ServantRuntimeStats {
                real_atk: Some(14_647),
                np_level: Some(2),
                skill_levels: Some([10, 10, 10]),
                ce_effect: Default::default(),
                ..Default::default()
            }),
            SimServant::new(284, 100).with_runtime(ServantRuntimeStats {
                skill_levels: Some([10, 10, 10]),
                ..Default::default()
            }),
            SimServant::new(386, 70).with_runtime(ServantRuntimeStats {
                real_atk: Some(17_976),
                np_level: Some(5),
                skill_levels: Some([10, 10, 10]),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
        ];
        let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((1, 10)));
        let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
        policy.begin_turn(&env, 1);
        let actions = policy.skill_actions(&env);
        assert!(
            actions.len() <= 5,
            "T042 W1/3 should not dump 7 skills on a 131k first wave: {actions:?}"
        );
        assert!(
            !actions.iter().any(|a| a.kind == SkillKind::Master && a.skill == 1),
            "T042 W1/3 should not waste Chaldea M2 (1T ATK) on Wave 1: {actions:?}"
        );
    }

    #[test]
    fn low_hp_wave_prunes_wasted_card_lock_and_master_skills_t171() {
        // Reproduces live log [T171]: W1/2 41,178 HP with np=[105, 100, 61].
        // Must not waste Ciel S3 card-lock or Master skills on a 41k mob.
        let quest = SimQuest {
            name: "T171 复现 2面本".into(),
            waves: vec![
                vec![SimEnemy::new("W1残血", 1, 41_178, 3)],
                vec![SimEnemy::new("W2Boss", 1, 160_000, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 105).with_runtime(ServantRuntimeStats {
                real_atk: Some(14_647),
                np_level: Some(2),
                skill_levels: Some([10, 10, 10]),
                ce_effect: Default::default(),
                ..Default::default()
            }),
            SimServant::new(284, 100),
            SimServant::new(386, 61).with_runtime(ServantRuntimeStats {
                real_atk: Some(17_976),
                np_level: Some(5),
                skill_levels: Some([10, 10, 10]),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
        ];
        let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((1, 10)));
        let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
        policy.begin_turn(&env, 1);
        let actions = policy.skill_actions(&env);
        assert!(
            !actions.iter().any(|a| a.kind == SkillKind::Servant && a.servant == 0 && a.skill == 2),
            "T171 should not waste Ciel S3 card-lock on 41k W1 enemy: {actions:?}"
        );
        assert!(
            !actions.iter().any(|a| a.kind == SkillKind::Master),
            "T171 should not waste Master skills on 41k W1 enemy: {actions:?}"
        );
    }

    #[test]
    fn early_wave_preserves_castoria_s2_with_np_gain_up_buff() {
        // Castoria (#284) S2 grants 20% NP + 30% party NP Gain Up for 3T.
        // On non-final waves when attackers are <100% NP, BuffsAndAuto must allow it.
        let quest = SimQuest {
            name: "早面黄金律评估".into(),
            waves: vec![
                vec![
                    SimEnemy::new("小怪A", 1, 28_000, 3),
                    SimEnemy::new("小怪B", 1, 28_000, 3),
                ],
                vec![SimEnemy::new("中Boss", 1, 100_000, 4)],
                vec![SimEnemy::new("关底Boss", 1, 220_000, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 50).with_skill_cd([5, 5, 5]),
            SimServant::new(284, 0).with_skill_cd([5, 0, 5]), // only S2 ready
            SimServant::new(386, 40).with_skill_cd([5, 5, 5]),
        ];
        let env = BattleSimEnv::new(quest, party, 11);
        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&env, 1);
        let (actions, _) = policy.build_macro_actions(&env, MacroPlan::BuffsAndAuto);
        assert!(
            actions.iter().any(|a| a.servant == 1 && a.skill == 1),
            "early-wave BuffsAndAuto should allow Castoria S2 (3T party np_gain_up): {actions:?}"
        );
    }

    #[test]
    fn survive_and_save_all_gate_ungated_heal_evade_and_final_low_hp_regen() {
        // Reproduces live log [T164] (Survive casting M1 heal + M3 evade un-gated)
        // and [T240] (SaveAll casting S1-1 np_per_turn on final-wave 53k enemy).
        let quest = SimQuest {
            name: "T164/T240 门控".into(),
            waves: vec![vec![SimEnemy::new("残血Boss", 1, 53_815, 4)]],
        };
        let party = [
            SimServant::new(418, 80).with_hp(13_500, 14_000),
            SimServant::new(284, 100).with_hp(10_800, 11_000),
            SimServant::new(386, 70).with_hp(15_200, 15_500),
        ];
        let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((1, 10)));
        let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
        policy.begin_turn(&env, 1);

        let (surv_actions, _) = policy.build_macro_actions(&env, MacroPlan::Survive);
        assert!(
            !surv_actions.iter().any(|a| a.kind == SkillKind::Master && (a.skill == 0 || a.skill == 2)),
            "Survive must NOT cast M1 heal or M3 evade when party is healthy and enemy NP is 0/4: {surv_actions:?}"
        );

        let (save_actions, _) = policy.build_macro_actions(&env, MacroPlan::SaveAll);
        assert!(
            !save_actions.iter().any(|a| a.kind == SkillKind::Servant && a.servant == 0 && a.skill == 0),
            "SaveAll must NOT cast Ciel S1-1 (np_per_turn) on final-wave 53k enemy: {save_actions:?}"
        );
    }

    #[test]
    fn atomic_beam_discovers_olga_form0_s3_s2_s1_sequence_on_single_boss() {
        // 1-wave high-HP boss where 1/2-Asc #444 U-Olga Marie starts at 100% NP.
        // Without any hardcoded servant rule, Dual-Track Atomic Beam Search must discover
        // the non-monotonic sequence `S3 (drain NP to 0%) -> S2 (refill to 300%)` (and S1
        // card-lock + 50 stars) to 1-turn clear the boss.
        let quest = SimQuest {
            name: "一面单体Boss检验所长S3-S2-S1".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 220_000, 4)]],
        };
        let mut olga = SimServant::new(444, 100);
        olga.runtime = ServantRuntimeStats {
            real_atk: Some(15_000),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            skill_form: 0, // Form 0: 1/2 Ascension
            ..Default::default()
        };
        let mut env = BattleSimEnv::new(
            quest,
            [SimServant::new(284, 0), SimServant::new(0, 0), olga],
            11,
        );
        env.party[0].skill_cd = [5, 5, 5]; // isolate #444's own S1/S2/S3 sequence
        let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
        policy.begin_turn(&env, 1);
        let actions = policy.skill_actions(&env);
        let s3_pos = actions.iter().position(|a| a.servant == 2 && a.skill == 2);
        let s2_pos = actions.iter().position(|a| a.servant == 2 && a.skill == 1);
        assert!(
            s3_pos.is_some() && s2_pos.is_some() && s3_pos.unwrap() < s2_pos.unwrap(),
            "Atomic beam should discover S3 -> S2 ordering for 1/2-Asc #444: {actions:?}"
        );
    }

    #[test]
    fn best_first_rollout_clears_3_wave_quest_and_prunes_by_turn_bound() {
        let quest = SimQuest {
            name: "三面最优优先分支定界校验".into(),
            waves: vec![
                vec![SimEnemy::new("W1A", 1, 18_000, 3), SimEnemy::new("W1B", 1, 18_000, 3)],
                vec![SimEnemy::new("W2A", 1, 28_000, 3), SimEnemy::new("W2B", 1, 28_000, 3)],
                vec![SimEnemy::new("W3Boss", 1, 95_000, 4)],
            ],
        };
        let env = BattleSimEnv::new(
            quest,
            [SimServant::new(418, 50), SimServant::new(284, 50), SimServant::new(355, 50)],
            11,
        );
        let (cleared, turns, _, _) = rollout_best_first_turns(env, &[], false, 12);
        assert!(cleared, "Best-First multi-wave rollout should clear 3-wave quest");
        assert!(turns <= 5, "Expected fast clear via Best-First search, got {turns}T");
    }

    #[test]
    fn cached_path_seeds_subsequent_battle_with_same_setup() {
        let quest = SimQuest {
            name: "同配置策略路径缓存校验".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 220_000, 4)]],
        };
        let mut olga = SimServant::new(444, 100);
        olga.runtime = ServantRuntimeStats {
            real_atk: Some(15_000),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            skill_form: 0,
            ..Default::default()
        };
        let env = BattleSimEnv::new(
            quest,
            [SimServant::new(284, 0), SimServant::new(0, 0), olga],
            11,
        );
        let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);

        // Battle 1: discovers and caches the winning sequence.
        policy.begin_turn(&env, 1);
        let acts1 = policy.skill_actions(&env);
        assert!(!acts1.is_empty());
        assert!(!policy.path_cache.is_empty(), "winning path should be cached");

        // Battle 2 (after reset): cache persists and seeds the same setup immediately.
        policy.reset();
        assert!(!policy.path_cache.is_empty(), "reset() must preserve path_cache across battles");
        policy.begin_turn(&env, 1);
        let acts2 = policy.skill_actions(&env);
        assert_eq!(acts1, acts2, "second battle with identical setup should reuse cached path");
    }

    #[test]
    fn select_cards_reproduces_l64253_and_clears_w2_without_wasting_ciel_np() {
        // Reproduces L64247-L64253: W2/3 with slot 0 dead, slot 1 = 27,204 HP, slot 2 = 1,645 HP.
        // Olga (#444) has S3-1 active (all 5 cards locked to slot 2, 100% crit), Ciel (#418) has
        // 138% NP, Castoria (#284) has 100% NP. Olga's 0-NP crit Brave Chain clears W2 cleanly
        // and saves Ciel's NP for W3.
        struct L64253Vision;
        impl BattleVision for L64253Vision {
            fn get_stage(&self) -> i32 { 2 }
            fn get_stage_total(&self) -> i32 { 3 }
            fn get_enemy_hp(&self, pos: usize) -> i32 {
                [0, 27_204, 1_645].get(pos).copied().unwrap_or(0)
            }
            fn get_enemy_class(&self, pos: usize) -> Option<u8> {
                if pos == 1 || pos == 2 { Some(6) } else { None }
            }
            fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
            fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
                match pos {
                    0 => ServantRuntimeStats {
                        real_atk: Some(14_727),
                        np_level: Some(3),
                        ..Default::default()
                    },
                    2 => ServantRuntimeStats {
                        real_atk: Some(18_896),
                        np_level: Some(5),
                        skill_levels: Some([10, 10, 10]),
                        ..Default::default()
                    },
                    _ => ServantRuntimeStats::default(),
                }
            }
            fn get_field_servant_np(&self, pos: usize) -> i32 { [138, 100, 59][pos] }
            fn is_hougu_ready(&self) -> [bool; 3] { [true, true, false] }
            fn get_card_color(&self) -> [i32; 5] { [0, 2, 2, 1, 0] }
            fn get_card_groups(&self) -> [usize; 5] { [2, 2, 2, 2, 2] }
            fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 10, 10] }
            fn get_stars(&self) -> i32 { 50 }
            fn get_facecard_dmg_scale(&self) -> f64 { 1.31 }
            fn upcoming_waves(&self) -> Vec<[i32; 3]> { vec![[65_958, 100_500, 65_958]] }
        }

        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&L64253Vision, 1);
        policy.begin_turn(&L64253Vision, 4);
        let keys = policy.select_cards(&L64253Vision);
        let first_three: String = keys.chars().take(3).collect();
        assert!(
            !first_three.contains('6') && !first_three.contains('7'),
            "L64253 should clear [27204, 1645] with Olga 0-NP crit Brave Chain without wasting Ciel/Castoria NP, got {keys}"
        );
        assert_eq!(policy.target(), 1);
    }

    #[test]
    fn select_cards_never_overrides_1t_wave_clear_with_zero_kill_support_np() {
        // Reproduces L63735-L63746: W1/3 hp=[27565, 34005], Ciel (#418) has S1-3 card-lock active
        // and 109% NP, Castoria (#284) has 100% NP. Ciel NP + 2 Busters (`615`) 1T-clears W1,
        // and must NOT be overridden by `731` (Castoria NP + Q + B, 0 kills).
        struct L63746Vision;
        impl BattleVision for L63746Vision {
            fn get_stage(&self) -> i32 { 1 }
            fn get_stage_total(&self) -> i32 { 3 }
            fn get_enemy_hp(&self, pos: usize) -> i32 {
                [27_565, 34_005].get(pos).copied().unwrap_or(0)
            }
            fn get_enemy_class(&self, pos: usize) -> Option<u8> {
                if pos < 2 { Some(6) } else { None }
            }
            fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
            fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
                match pos {
                    0 => ServantRuntimeStats {
                        real_atk: Some(14_727),
                        np_level: Some(3),
                        ..Default::default()
                    },
                    2 => ServantRuntimeStats {
                        real_atk: Some(18_896),
                        np_level: Some(5),
                        skill_levels: Some([10, 10, 10]),
                        ..Default::default()
                    },
                    _ => ServantRuntimeStats::default(),
                }
            }
            fn get_field_servant_np(&self, pos: usize) -> i32 { [109, 100, 97][pos] }
            fn is_hougu_ready(&self) -> [bool; 3] { [true, true, false] }
            fn get_card_color(&self) -> [i32; 5] { [2, 0, 1, 0, 2] }
            fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 0, 0] }
            fn get_facecard_dmg_scale(&self) -> f64 { 1.25 }
            fn get_np_dmg_scale(&self, servant_id: i32) -> f64 {
                if servant_id == 418 { 1.86 } else { 1.0 }
            }
        }

        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&L63746Vision, 1);
        let keys = policy.select_cards(&L63746Vision);
        let first_three: String = keys.chars().take(3).collect();
        assert!(
            first_three.contains('6') && !first_three.contains('7'),
            "L63746 should pick Ciel NP 1T clear instead of Castoria NP 0-kill `731`, got {keys}"
        );
    }

    #[test]
    fn beam_search_casts_cd_skills_before_cd_reduce_on_short_quest_tie() {
        // On a short 1-wave quest where #444's S2 + S1 clears in 1-2T (so S2 won't cycle back),
        // `S3-2 -> S3-1` and `S3-1 -> S3-2` tie on win_rate and avg_turns. The microscopic CD
        // tie-breaker must strictly prefer casting S2 before S1 (`cd[1]=5` instead of `7`).
        let quest = SimQuest {
            name: "短线减CD顺序消歧".into(),
            waves: vec![vec![
                SimEnemy::new("MobA", 1, 90_000, 4),
                SimEnemy::new("MobB", 1, 90_000, 4),
            ]],
        };
        let mut olga = SimServant::new(444, 0);
        olga.runtime = ServantRuntimeStats {
            real_atk: Some(18_896),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            skill_form: 0,
            ..Default::default()
        };
        let base_env = BattleSimEnv::new(
            quest,
            [
                SimServant::new(418, 0).with_skill_cd([5, 5, 5]),
                SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
                olga,
            ],
            11,
        );
        let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
        policy.begin_turn(&base_env, 1);
        let s2_then_s1 = vec![
            SkillAction::servant(2, 1, 0),
            SkillAction::servant(2, 0, 0),
        ];
        let s1_then_s2 = vec![
            SkillAction::servant(2, 0, 0),
            SkillAction::servant(2, 1, 0),
        ];
        let e21 = policy.evaluate_atomic_sequence(&base_env, false, &s2_then_s1, 2);
        let e12 = policy.evaluate_atomic_sequence(&base_env, false, &s1_then_s2, 2);
        assert_eq!(e21.win_rate, e12.win_rate);
        assert_eq!(e21.avg_turns, e12.avg_turns);
        assert!(
            e21.score > e12.score,
            "S3-2 -> S3-1 ({:.3}) must strictly outscore S3-1 -> S3-2 ({:.3}) via lower remaining CD",
            e21.score,
            e12.score
        );
    }

    #[test]
    fn sealed_ally_np_forces_skills_instead_of_false_save_all() {
        struct SealedBossVision {
            sealed: [bool; 3],
        }
        impl BattleVision for SealedBossVision {
            fn get_stage(&self) -> i32 { 1 }
            fn get_stage_total(&self) -> i32 { 1 }
            fn get_field_servant(&self, pos: usize) -> i32 {
                [418, 284, 444].get(pos).copied().unwrap_or(0)
            }
            fn get_enemy_hp(&self, pos: usize) -> i32 {
                if pos == 0 { 83_172 } else { 0 }
            }
            fn get_field_servant_np(&self, pos: usize) -> i32 {
                [116, 71, 231].get(pos).copied().unwrap_or(0)
            }
            fn get_field_servant_runtime(&self, _pos: usize) -> ServantRuntimeStats {
                ServantRuntimeStats {
                    real_atk: Some(18_000),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }
            }
            fn get_field_servant_hp(&self, _pos: usize) -> i32 { 15_000 }
            fn is_skill_ready(&self, servant: usize, _skill: usize) -> bool {
                matches!(servant, 0 | 2)
            }
            fn is_hougu_ready(&self) -> [bool; 3] {
                [!self.sealed[0], false, !self.sealed[2]]
            }
            fn is_hougu_sealed(&self) -> [bool; 3] {
                self.sealed
            }
            fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 1, 0] }
            fn get_card_groups(&self) -> [usize; 5] { [0, 2, 0, 1, 2] }
            fn get_card_critical_rate(&self) -> [i32; 5] { [0; 5] }
        }

        let unsealed = SealedBossVision { sealed: [false, false, false] };
        let env_unsealed = BattleSimEnv::from_vision(&unsealed, &[Vec::new(), Vec::new(), Vec::new()], &[15_000; 3], 11);
        assert_eq!(env_unsealed.party[0].np_sealed_turns, 0);

        let sealed_vis = SealedBossVision { sealed: [true, false, true] };
        let mut env_sealed = BattleSimEnv::from_vision(&sealed_vis, &[Vec::new(), Vec::new(), Vec::new()], &[15_000; 3], 11);
        assert_eq!(env_sealed.party[0].np_sealed_turns, 1);
        assert_eq!(env_sealed.party[2].np_sealed_turns, 1);
        assert_eq!(env_sealed.is_hougu_ready(), [false, false, false]);
        // Sealed NP card slot `'6'` / `'8'` must deal 0 NP damage in BattleSimEnv even at >=100% NP.
        let before_hp = env_sealed.current_enemies()[0].hp;
        env_sealed.hand_colors = [2, 2, 0, 1, 0];
        env_sealed.hand_groups = [0, 2, 0, 1, 2];
        env_sealed.execute_cards("681", 0);
        assert_eq!(env_sealed.party[0].np, 116, "sealed NP must not drain NP gauge");
        assert_eq!(env_sealed.party[2].np, 231, "sealed NP must not drain NP gauge");
        assert!(before_hp - env_sealed.current_enemies()[0].hp < 40_000);

        let mut unsealed_policy = LookaheadPolicy::new().with_rollout_seeds(4);
        unsealed_policy.begin_turn(&unsealed, 1);
        let unsealed_acts = unsealed_policy.skill_actions(&unsealed);
        assert!(
            unsealed_acts.is_empty(),
            "Unsealed 116%/231% NPs vs 83k boss clears cleanly in 1T with SaveAll; got={unsealed_acts:?}"
        );

        // LookaheadPolicy on BattleSkill must see sealed NPs cannot fire -> must cast offense/star skills instead of SaveAll.
        let mut policy = LookaheadPolicy::new().with_rollout_seeds(4);
        policy.begin_turn(&sealed_vis, 1);
        let acts = policy.skill_actions(&sealed_vis);
        assert!(
            !acts.is_empty(),
            "When both ready NPs are sealed vs 83k HP boss, lookahead must spend skills instead of SaveAll; evals={:?}",
            policy.last_evals
        );
    }
}
