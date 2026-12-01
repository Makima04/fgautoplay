//! Online multi-wave lookahead battle policy (Closed-loop MPC + CRN Macro-Action Rollout).
//!
//! Instead of hand-coded single-turn thresholds, each turn builds a live `BattleSimEnv`
//! snapshot from `BattleVision` (real ATK/NP/CE/skill-lv/HP/CD + upcoming waves from
//! `QuestIntelBank`), generates 4–6 servant-agnostic Macro Plans (`SaveAll`, `SpendOne(slot)`,
//! `BurstAll`, `Survive`), and rolls each candidate forward across `K` shared random card-deal
//! seeds (Common Random Numbers) to maximize:
//!
//!   Score = win_rate * 1e6 - avg_turns * 1000 + avg_hp_ratio * 500 - skills_cast_t0 * 5

use std::time::Instant;

use crate::mystic_codes::{MasterSkillEffect, master_skill_effect};
use crate::policy::{BattlePolicy, BattleVision, SkillAction, SkillKind, TurnPlanSummary};
use crate::sim_env::{BattleSimEnv, SimQuest, SimServant, TimedBuff, run_episode};
use crate::skill_effects::{SkillEffect, TargetMode, skill_effect_for};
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
    pub win_rate: f64,
    pub avg_turns: f64,
    pub avg_hp_ratio: f64,
    pub score: f64,
}

pub struct LookaheadPolicy {
    turn: Turn,
    tracked_buffs: [Vec<TimedBuff>; 3],
    auto_master_skill: bool,
    rollout_seeds: usize,
    max_rollout_turns: u32,
    chosen_plan: MacroPlan,
    chosen_hint: CardPlanHint,
    last_evals: Vec<MacroEval>,
    last_elapsed_ms: f64,
    last_snapshot_summary: String,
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
            chosen_hint: CardPlanHint::Default,
            last_evals: Vec::new(),
            last_elapsed_ms: 0.0,
            last_snapshot_summary: String::new(),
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
                    let eff = skill_effect_for(self.turn.servants[act.servant], act.skill);
                    let sk_lv = self.turn.runtime_stats[act.servant]
                        .skill_levels
                        .map(|lvs| lvs[act.skill]);
                    let tb = TimedBuff {
                        atk_up: scale_by_skill_lv(eff.atk_up, sk_lv),
                        card_up: [
                            scale_by_skill_lv(eff.card_up[0], sk_lv),
                            scale_by_skill_lv(eff.card_up[1], sk_lv),
                            scale_by_skill_lv(eff.card_up[2], sk_lv),
                        ],
                        np_dmg_up: scale_by_skill_lv(eff.np_dmg_up, sk_lv),
                        crit_up: scale_by_skill_lv(eff.crit_up, sk_lv),
                        np_gain_up: 0,
                        def_up: scale_by_skill_lv(eff.def_up, sk_lv),
                        np_per_turn: scale_by_skill_lv(eff.np_per_turn, sk_lv),
                        turns_left: eff.buff_turns.max(1),
                    };
                    if tb.atk_up == 0
                        && tb.card_up == [0, 0, 0]
                        && tb.np_dmg_up == 0
                        && tb.crit_up == 0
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

    fn candidate_plans(&self, vision: &dyn BattleVision) -> Vec<MacroPlan> {
        let mut plans = Vec::with_capacity(7);
        plans.push(MacroPlan::SaveAll);
        if self.turn.stage < self.turn.stage_total {
            plans.push(MacroPlan::BuffsAndAuto);
        }
        for slot in 0..3 {
            let spec = self.turn.servants[slot];
            if spec.id != 0 && spec.np_type != 2 && vision.get_field_servant_hp(slot) != 0 {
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
                let eff = skill_effect_for(spec, skill);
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

        match plan {
            MacroPlan::SaveAll => {
                // Only cast long-duration (>=5T) or pure NP-per-turn regen skills.
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.card_lock || eff.np_charge >= 20 {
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
                // Pre-pop 3T+ sustained offensive/regen buffs to accelerate early-wave facecard
                // clearing while carrying remaining turns into the final-wave NP nuke.
                // Preserves pure 1T bursts, pure NP batteries, card-locks, and NPs.
                let primary_color = self.turn.servants[primary_dps].np_color as usize;
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.card_lock {
                            continue;
                        }
                        let is_sustained_offense =
                            eff.buff_turns >= 3 && eff.offense_value(primary_color) > 0;
                        let is_regen = eff.np_per_turn > 0 && eff.np_charge < 20;
                        if !is_sustained_offense && !is_regen {
                            continue;
                        }
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            primary_dps + 1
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
                        let tgt = match eff.target {
                            TargetMode::Party
                                if (0..3).any(|i| self.turn.servants[i].id != 0 && np_known[i] && sim_np[i] < 100) =>
                            {
                                for i in 0..3 {
                                    if np_known[i] {
                                        sim_np[i] += chg;
                                    }
                                }
                                Some(0)
                            }
                            TargetMode::SingleAlly => {
                                (0..3)
                                    .filter(|&i| self.turn.servants[i].id != 0 && np_known[i] && sim_np[i] < 100)
                                    .max_by_key(|&i| sim_np[i])
                                    .map(|idx| {
                                        sim_np[idx] += chg;
                                        idx + 1
                                    })
                            }
                            TargetMode::OtherAllies
                                if (0..3).any(|i| i != pos && self.turn.servants[i].id != 0 && np_known[i] && sim_np[i] < 100) =>
                            {
                                for i in 0..3 {
                                    if i != pos && np_known[i] {
                                        sim_np[i] += chg;
                                    }
                                }
                                Some(0)
                            }
                            TargetMode::SelfOnly if np_known[pos] && sim_np[pos] < 100 => {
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
                    let tgt = match eff.target {
                        TargetMode::Party
                            if (0..3).any(|i| self.turn.servants[i].id != 0 && np_known[i] && sim_np[i] < 100) =>
                        {
                            for i in 0..3 {
                                if np_known[i] {
                                    sim_np[i] += eff.np_charge;
                                }
                            }
                            Some(0)
                        }
                        TargetMode::SingleAlly => (0..3)
                            .filter(|&i| self.turn.servants[i].id != 0 && np_known[i] && sim_np[i] < 100)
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
                // Prioritize taunt, evade/invul, guts, def up, and heals, plus long-duration regen.
                let lowest_hp_slot = (0..3)
                    .filter(|&i| self.turn.servants[i].id != 0 && hps[i] > 0)
                    .min_by_key(|&i| hps[i])
                    .unwrap_or(primary_dps);
                for pos in 0..3 {
                    for skill in 0..3 {
                        let Some(eff) = ready[pos][skill] else { continue };
                        if eff.has_survival() || eff.np_per_turn > 0 {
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
                    if eff.has_survival() {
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
                let hint = if self.turn.stage >= self.turn.stage_total {
                    CardPlanHint::Default
                } else {
                    CardPlanHint::ConserveNp
                };
                (actions, hint)
            }
        }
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
                let hp_r = env.party_hp_ratio();
                total_hp_ratio += hp_r;
                total_seed_score +=
                    1_000_000.0 - (env.turn as f64) * 1_000.0 + hp_r * 500.0;
            } else {
                // Losing rollout: reward progress (waves cleared, enemy HP removed, survival
                // turns) instead of subtracting turns (which would reward dying faster!).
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
                total_seed_score += (env.wave_idx as f64) * 50_000.0
                    + dmg_ratio * 20_000.0
                    + (env.turn as f64) * 200.0
                    + env.party_hp_ratio() * 500.0;
            }
            total_turns += env.turn;
        }

        let kf = k as f64;
        let win_rate = (clears as f64) / kf;
        let avg_turns = (total_turns as f64) / kf;
        let avg_hp_ratio = (total_hp_ratio) / kf;
        let score = (total_seed_score / kf)
            - (actions.len() as f64) * 5.0
            - (wasted_np_t0 as f64) * 0.5;

        MacroEval {
            plan,
            win_rate,
            avg_turns,
            avg_hp_ratio,
            score,
        }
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
        out.np_dmg_up += b.np_dmg_up;
        out.crit_up += b.crit_up;
        out.turns_left = out.turns_left.max(b.turns_left);
    }
    out
}

impl BattlePolicy for LookaheadPolicy {
    fn reset(&mut self) {
        self.turn = Turn::new();
        self.turn.auto_master_skill = self.auto_master_skill;
        self.tracked_buffs = [Vec::new(), Vec::new(), Vec::new()];
        self.chosen_plan = MacroPlan::BurstAll;
        self.chosen_hint = CardPlanHint::Default;
        self.last_evals.clear();
    }

    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32) {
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
        let base_env = BattleSimEnv::from_vision(
            vision,
            &self.tracked_buffs,
            &self.turn.initial_ally_hp,
            CRN_SEEDS[0],
        );
        let cur_hps: Vec<i32> = base_env
            .quest
            .waves
            .first()
            .map(|w| w.iter().map(|e| e.hp).collect())
            .unwrap_or_default();
        let cur_bbs: Vec<u8> = base_env
            .quest
            .waves
            .first()
            .map(|w| w.iter().map(|e| e.break_bars).collect())
            .unwrap_or_default();
        self.last_snapshot_summary = format!(
            "W{}/{} hp={cur_hps:?} bb={cur_bbs:?}",
            self.turn.stage,
            base_env.quest.waves.len()
        );

        let plans = self.candidate_plans(vision);
        let mut best_eval: Option<MacroEval> = None;
        let mut best_actions: Vec<SkillAction> = Vec::new();
        let mut best_hint = CardPlanHint::Default;
        let mut seen: Vec<(Vec<SkillAction>, CardPlanHint)> = Vec::new();
        self.last_evals.clear();

        for plan in plans {
            let (actions, hint) = self.build_macro_actions(vision, plan);
            if seen.iter().any(|(a, h)| *a == actions && *h == hint) {
                continue;
            }
            let eval = self.evaluate_candidate(&base_env, keep_initial_hand, plan, &actions, hint);
            let is_better = best_eval
                .as_ref()
                .is_none_or(|b| eval.score > b.score);
            if is_better {
                best_eval = Some(eval.clone());
                best_actions = actions.clone();
                best_hint = hint;
            }
            seen.push((actions, hint));
            self.last_evals.push(eval);
        }

        if let Some(best) = best_eval {
            self.chosen_plan = best.plan;
            self.chosen_hint = best_hint;
        }
        for act in &best_actions {
            if act.kind == SkillKind::Servant && act.servant < 3 && act.skill < 3 {
                self.turn.countdown[act.servant][act.skill] = 1;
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
        let keys = self.turn.select_cards_with_hint(vision, self.chosen_hint);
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
                    e.plan.label(),
                    e.win_rate * 100.0,
                    e.avg_turns
                )
            })
            .collect();
        Some(format!(
            "lookahead={:.1}ms snap=({}) best={} [{}]",
            self.last_elapsed_ms,
            self.last_snapshot_summary,
            self.chosen_plan.label(),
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
                total_seed_score +=
                    1_000_000.0 - (res.turns as f64) * 1_000.0 + res.hp_ratio * 500.0;
            } else {
                total_seed_score += (env.wave_idx as f64) * 50_000.0 + res.hp_ratio * 500.0;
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
            }),
            SimServant::new(284, 50),
            SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                real_atk: Some(19_687),
                np_level: Some(2),
                skill_levels: Some([10, 10, 10]),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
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
}
