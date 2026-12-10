//! FGO unified utility-based Battle Solver:
//! - Wave-aware servant skill planner backed by 440+ Atlas Academy servant specs (`skill_effects.rs`)
//! - Unified 8-choose-3 card + NP combat simulator (`P(8,3) <= 336`, <0.1ms) modeling:
//!   * Free NP/command-card ordering (e.g. Buster-NP-Buster / Arts-NP-Arts first-card bonuses)
//!   * Turn-count reward (wave-clear bonus) vs cross-wave NP opportunity cost (AoE > ST > Support)
//!   * Relative ally HP emergency detection (avoids false positives on low-level supports)
//!   * Corpse-locking, pure-color / Mighty / Brave chains, class ATK bonus, Berserker advantage & 0.90 min-roll

mod card_eval;
#[cfg(test)]
mod tests;

use crate::mystic_codes::master_skill_effect;
use crate::policy::{
    BattlePolicy, BattleVision, ServantRuntimeStats, SkillAction, TurnPlanSummary, UNKNOWN,
    reconcile_np_observation,
};
use crate::servants_data::{DEFAULT_SERVANT, ServantSpec, servant_spec};
use crate::skill_effects::{
    PassiveEffect, SkillEffect, TargetMode, find_exact_profile, skill_effect_for_form,
};

use self::card_eval::{
    BASE_CARD_DMG, MIN_ROLL, SimOutcome, estimate_np_dmg, estimate_np_dmg_with_resist,
    infer_resist_mul, is_better_outcome, scale_charge_by_skill_lv, simulate_hand,
};
pub(crate) use self::card_eval::{NP_LV_SCALE, class_atk_bonus, effective_atk, scale_by_skill_lv};

/// Optional card-selection intent passed from a macro lookahead planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardPlanHint {
    #[default]
    Default,
    /// Conserve all attacking NPs on non-final waves (facecards only for NP charging).
    ConserveNp,
    /// Allow only `slot` (0..=2) to fire an attacking NP on non-final waves.
    PrioritizeSlot(usize),
    /// Full burst: allow all ready NPs with reduced cross-wave conservation penalty.
    BurstAll,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActiveBuffs {
    pub atk_up: i32,
    pub card_up: [i32; 3],
    pub extra_up: i32,
    pub np_dmg_up: i32,
    pub crit_up: i32,
    pub np_gain_up: i32,
    pub turns_left: u8,
}

impl ActiveBuffs {
    fn tick_turn(&mut self) {
        if self.turns_left > 0 {
            self.turns_left -= 1;
            if self.turns_left == 0 {
                *self = Self::default();
            }
        }
    }

    fn add_scaled(&mut self, eff: SkillEffect, skill_lv: Option<u32>, duration: u8) {
        self.atk_up += scale_by_skill_lv(eff.atk_up, skill_lv);
        for c in 0..3 {
            self.card_up[c] += scale_by_skill_lv(eff.card_up[c], skill_lv);
        }
        self.extra_up += scale_by_skill_lv(eff.extra_up, skill_lv);
        self.np_dmg_up += scale_by_skill_lv(eff.np_dmg_up, skill_lv);
        self.crit_up += scale_by_skill_lv(eff.crit_up, skill_lv);
        if !eff.np_gain_party {
            self.np_gain_up += scale_by_skill_lv(eff.np_gain_up, skill_lv);
        }
        if eff.has_offense() || eff.has_np_gain_buff() {
            self.turns_left = self.turns_left.max(duration);
        }
    }
}

#[derive(Debug, Clone)]
pub struct Turn {
    pub stage: i32,
    pub stage_turn: u32,
    pub stage_total: i32,
    pub servants: [ServantSpec; 3],
    pub enemy: [i32; 6],
    pub target: i32,
    pub countdown: [[u8; 3]; 3],
    pub master_used: [bool; 3],
    pub master_countdown: [u8; 3],
    pub mystic_code: Option<(u32, u8)>,
    /// Whether to auto-cast Master Mystic Code skills intelligently.
    pub auto_master_skill: bool,
    pub runtime_stats: [ServantRuntimeStats; 3],
    pub active_buffs: [ActiveBuffs; 3],
    /// Turn-1 observed starting HP per frontline slot so low-HP checks are relative (< 45%)
    /// instead of false-firing on full-HP low-level supports (e.g. Lv60 Castoria).
    pub initial_ally_hp: [i32; 3],
    pub last_plan: Option<TurnPlanSummary>,
    upcoming_max_hp: Option<i32>,
}

impl Default for Turn {
    fn default() -> Self {
        Self::new()
    }
}

impl Turn {
    pub fn new() -> Self {
        Self {
            stage: 0,
            stage_turn: 0,
            stage_total: 1,
            servants: [DEFAULT_SERVANT; 3],
            enemy: [0; 6],
            target: UNKNOWN,
            countdown: [[0; 3]; 3],
            master_used: [false; 3],
            master_countdown: [0; 3],
            mystic_code: None,
            auto_master_skill: false,
            runtime_stats: [ServantRuntimeStats::default(); 3],
            active_buffs: [ActiveBuffs::default(); 3],
            initial_ally_hp: [0; 3],
            last_plan: None,
            upcoming_max_hp: None,
        }
    }

    pub fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32) {
        let stage = vision.get_stage().max(1);
        self.stage_turn = if self.stage == stage {
            self.stage_turn + 1
        } else {
            1
        };
        self.stage = stage;
        self.stage_total = vision.get_stage_total().max(stage);
        if turn == 1 {
            self.active_buffs = [ActiveBuffs::default(); 3];
            self.initial_ally_hp = [0; 3];
            for i in 0..3 {
                self.servants[i] = servant_spec(vision.get_field_servant(i));
                self.runtime_stats[i] = vision.get_field_servant_runtime(i);
                let hp = vision.get_field_servant_hp(i);
                if hp > 0 {
                    self.initial_ally_hp[i] = hp;
                }
            }
        } else {
            for b in &mut self.active_buffs {
                b.tick_turn();
            }
            for i in 0..3 {
                let live_id = vision.get_field_servant(i);
                if live_id != self.servants[i].id {
                    self.servants[i] = servant_spec(live_id);
                    self.runtime_stats[i] = vision.get_field_servant_runtime(i);
                    self.active_buffs[i] = ActiveBuffs::default();
                    self.countdown[i] = [0; 3];
                    let hp = vision.get_field_servant_hp(i);
                    self.initial_ally_hp[i] = if hp > 0 { hp } else { 0 };
                } else if self.initial_ally_hp[i] == 0 {
                    let hp = vision.get_field_servant_hp(i);
                    if hp > 0 {
                        self.initial_ally_hp[i] = hp;
                    }
                }
            }
        }
        for i in 0..6 {
            self.enemy[i] = vision.get_enemy_hp(i);
        }
        self.upcoming_max_hp = vision.upcoming_wave_max_hp();
        self.mystic_code = vision.get_mystic_code();
        for row in &mut self.countdown {
            for cd in row.iter_mut() {
                *cd = cd.saturating_sub(1);
            }
        }
        for cd in &mut self.master_countdown {
            *cd = cd.saturating_sub(1);
        }
        self.target = self
            .enemy
            .iter()
            .enumerate()
            .filter(|&(_, &hp)| hp > 0)
            .max_by_key(|&(_, &hp)| hp)
            .map(|(i, _)| i as i32)
            .unwrap_or(UNKNOWN);
    }

    fn is_ally_low_hp(&self, pos: usize, cur_hp: i32) -> bool {
        if cur_hp <= 0 {
            return false;
        }
        let init = self.initial_ally_hp[pos];
        if init > 0 {
            (cur_hp as i64) * 100 < (init as i64) * 45
        } else {
            cur_hp < 4_000
        }
    }

    fn is_weak_mob_wave(&self) -> bool {
        let last_stage = self.stage > 0 && self.stage >= self.stage_total;
        if last_stage {
            return false;
        }
        let living: Vec<i32> = self.enemy.iter().copied().filter(|&hp| hp > 0).collect();
        if living.is_empty() {
            return false;
        }
        let max_hp = living.iter().copied().max().unwrap_or(0);
        let sum_hp: i64 = living.iter().map(|&hp| hp as i64).sum();
        let boss_ahead = self.upcoming_max_hp.is_none_or(|hp| hp >= 25_000);
        let single_leftover = living.len() == 1 && max_hp <= 26_000;
        boss_ahead && ((max_hp <= 15_000 && sum_hp <= 28_000) || single_leftover)
    }

    /// Pick the primary DPS slot (0..=2) for NP funneling and single-target buff stacking.
    fn pick_primary_dps(&self, sim_np: &[i32; 3], living_enemies: usize) -> usize {
        let mut best_pos = 0usize;
        let mut best_score = i32::MIN;
        for pos in 0..3 {
            let spec = self.servants[pos];
            if spec.id == 0 {
                continue;
            }
            let type_score = if living_enemies == 1 {
                match spec.np_type {
                    0 => 300, // Single-target boss killer (e.g. Ciel #418)
                    1 => 200, // AoE DPS
                    _ => 0,   // Support NP (e.g. Castoria #284)
                }
            } else {
                match spec.np_type {
                    1 => 300, // AoE wave clearer (e.g. Summer Ibuki #355)
                    0 => 200, // Single-target DPS
                    _ => 0,
                }
            };
            let np_bonus = sim_np[pos].clamp(0, 100);
            let score = type_score + np_bonus;
            if score > best_score {
                best_score = score;
                best_pos = pos;
            }
        }
        best_pos
    }

    /// Wave-aware skill planner:
    /// 1. Emergency survival (enemy full NP / relative ally HP < 45%)
    /// 2. NP funneling onto `primary_dps` until >= 100% NP
    /// 3. Offensive buffs (multi-turn buffs covering all remaining waves fire early; short bursts wait)
    /// 4. Card-lock skills (skip on weak waves or when a ready AoE NP already clears the wave)
    pub fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction> {
        let mut actions = Vec::new();
        let save_damage_buffs = self.is_weak_mob_wave();
        let enemy_np_full = (0..6).any(|i| {
            let (cur, mx) = vision.get_enemy_np(i);
            mx > 0 && cur >= mx
        });
        let living_enemies = self.enemy.iter().filter(|&&hp| hp > 0).count();

        let mut sim_np = [0i32; 3];
        let mut np_known = [false; 3];
        let mut hps = [UNKNOWN; 3];
        let hougu_ready = vision.is_hougu_ready();
        for i in 0..3 {
            if self.servants[i].id != 0 {
                let np = reconcile_np_observation(
                    vision.get_field_servant_np(i),
                    UNKNOWN,
                    hougu_ready[i],
                    vision.is_hougu_sealed()[i],
                );
                if np >= 0 {
                    sim_np[i] = np;
                    np_known[i] = true;
                } else {
                    sim_np[i] = 0;
                    np_known[i] = false;
                }
                hps[i] = vision.get_field_servant_hp(i);
            }
        }

        let pierce_nuke_incoming = vision.has_enemy_pierce_nuke_this_turn();
        let solemn_slot = if pierce_nuke_incoming {
            (0..3).find(|&i| {
                self.servants[i].id != 0
                    && crate::sim_env::grants_solemn_defense_np(self.servants[i].id)
            })
        } else {
            None
        };
        let dps = self.pick_primary_dps(&sim_np, living_enemies);
        let charge_priority = solemn_slot.unwrap_or(dps);
        let dps_color = self.servants[dps].np_color as usize;

        let mut ready = [[None::<SkillEffect>; 3]; 3];
        for pos in 0..3 {
            let spec = self.servants[pos];
            if spec.id == 0 {
                continue;
            }
            for skill in 0..3 {
                if self.countdown[pos][skill] > 0 || !vision.is_skill_ready(pos, skill) {
                    continue;
                }
                let eff = skill_effect_for_form(spec, skill, self.runtime_stats[pos].skill_form);
                if !eff.is_empty() {
                    ready[pos][skill] = Some(eff);
                }
            }
        }

        let mut used = [[false; 3]; 3];

        // Phase 1: Emergency survival (defense on full enemy NP, heal on relative HP < 45%).
        for pos in 0..3 {
            for skill in 0..3 {
                let Some(eff) = ready[pos][skill] else {
                    continue;
                };
                if eff.defense && enemy_np_full && !eff.has_offense() {
                    let tgt = if eff.target == TargetMode::SingleAlly {
                        dps + 1
                    } else {
                        0
                    };
                    actions.push(SkillAction::servant(pos, skill, tgt));
                    used[pos][skill] = true;
                    self.countdown[pos][skill] = 1;
                } else if eff.heal {
                    let low = hps
                        .iter()
                        .enumerate()
                        .filter(|&(i, &h)| self.is_ally_low_hp(i, h))
                        .min_by_key(|&(_, &h)| h);
                    if let Some((low_i, _)) = low {
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            low_i + 1
                        } else {
                            0
                        };
                        actions.push(SkillAction::servant(pos, skill, tgt));
                        used[pos][skill] = true;
                        self.countdown[pos][skill] = 1;
                    }
                }
            }
        }

        // Phase 2: NP Funneling — push primary DPS to >= 100% NP first, then charge remaining allies.
        for pos in 0..3 {
            for skill in 0..3 {
                if used[pos][skill] {
                    continue;
                }
                let Some(eff) = ready[pos][skill] else {
                    continue;
                };
                if (eff.np_charge <= 0 && eff.self_np_charge <= 0)
                    || eff.card_lock
                    || eff.np_cost > 0
                {
                    continue;
                }
                let sk_lv = self.runtime_stats[pos].skill_levels.map(|lvs| lvs[skill]);
                let eff_charge = scale_charge_by_skill_lv(eff.np_charge, sk_lv);
                let eff_self_charge = scale_charge_by_skill_lv(eff.self_np_charge, sk_lv);
                let target_opt = if eff_charge == 0 && eff_self_charge > 0 {
                    let save_big_charge =
                        save_damage_buffs && sim_np[pos] >= 90 && eff_self_charge >= 30;
                    if np_known[pos] && sim_np[pos] < 100 && !save_big_charge {
                        sim_np[pos] += eff_self_charge;
                        Some(0)
                    } else {
                        None
                    }
                } else {
                    match eff.target {
                        TargetMode::Party => {
                            if (np_known[charge_priority] && sim_np[charge_priority] < 100)
                                || (0..3).any(|i| {
                                    self.servants[i].id != 0 && np_known[i] && sim_np[i] < 100
                                })
                            {
                                for i in 0..3 {
                                    if self.servants[i].id != 0 && np_known[i] {
                                        sim_np[i] += eff_charge;
                                    }
                                }
                                if eff_self_charge > 0 && np_known[pos] {
                                    sim_np[pos] += eff_self_charge;
                                }
                                Some(0)
                            } else {
                                None
                            }
                        }
                        TargetMode::SingleAlly => {
                            let recipient = if np_known[charge_priority]
                                && sim_np[charge_priority] < 100
                            {
                                Some(charge_priority)
                            } else if np_known[dps] && sim_np[dps] < 100 {
                                Some(dps)
                            } else {
                                (0..3)
                                    .filter(|&i| {
                                        self.servants[i].id != 0 && np_known[i] && sim_np[i] < 100
                                    })
                                    .min_by_key(|&i| sim_np[i])
                            };
                            if let Some(r) = recipient {
                                sim_np[r] += eff_charge;
                                if eff_self_charge > 0 && np_known[pos] {
                                    sim_np[pos] += eff_self_charge;
                                }
                                Some(r + 1)
                            } else {
                                None
                            }
                        }
                        TargetMode::OtherAllies => {
                            if (0..3).any(|i| {
                                i != pos
                                    && self.servants[i].id != 0
                                    && np_known[i]
                                    && sim_np[i] < 100
                            }) {
                                for i in 0..3 {
                                    if i != pos && self.servants[i].id != 0 && np_known[i] {
                                        sim_np[i] += eff_charge;
                                    }
                                }
                                if eff_self_charge > 0 && np_known[pos] {
                                    sim_np[pos] += eff_self_charge;
                                }
                                Some(0)
                            } else {
                                None
                            }
                        }
                        TargetMode::SelfOnly => {
                            let save_big_charge =
                                save_damage_buffs && sim_np[pos] >= 90 && eff_charge >= 30;
                            if np_known[pos] && sim_np[pos] < 100 && !save_big_charge {
                                sim_np[pos] += eff_charge + eff_self_charge;
                                Some(0)
                            } else {
                                None
                            }
                        }
                        TargetMode::Enemy => None,
                    }
                };
                if let Some(tgt) = target_opt {
                    actions.push(SkillAction::servant(pos, skill, tgt));
                    used[pos][skill] = true;
                    self.countdown[pos][skill] = 1;
                }
            }
        }

        // Phase 3: Offensive Buff Stacking.
        // Multi-turn buffs whose Atlas `buff_turns` covers all remaining waves fire early;
        // 1T/2T bursts are conserved on weak waves.
        let remaining_waves = (self.stage_total - self.stage + 1).max(1) as u8;
        for pos in 0..3 {
            for skill in 0..3 {
                if used[pos][skill] {
                    continue;
                }
                let Some(eff) = ready[pos][skill] else {
                    continue;
                };
                if eff.card_lock || !eff.has_offense() {
                    continue;
                }
                if save_damage_buffs && eff.buff_turns < remaining_waves {
                    continue;
                }
                let val = eff.offense_value(dps_color);
                let any_offense = eff.atk_up
                    + eff.np_dmg_up
                    + eff.crit_up
                    + eff.card_up[0].max(eff.card_up[1]).max(eff.card_up[2]);
                if val <= 0 && any_offense <= 0 {
                    continue;
                }
                let tgt = match eff.target {
                    TargetMode::SingleAlly => {
                        // Match color-specific single-ally buffs (e.g. pure Arts up) to the highest-value
                        // attacking ally, breaking ties in favor of `dps`.
                        let mut best_ally = dps;
                        let mut best_val = eff.offense_value(self.servants[dps].np_color as usize);
                        for i in 0..3 {
                            if i == dps || self.servants[i].id == 0 || self.servants[i].np_type == 2
                            {
                                continue;
                            }
                            let v = eff.offense_value(self.servants[i].np_color as usize);
                            if v > best_val {
                                best_val = v;
                                best_ally = i;
                            }
                        }
                        best_ally + 1
                    }
                    _ => 0,
                };
                actions.push(SkillAction::servant(pos, skill, tgt));
                used[pos][skill] = true;
                self.countdown[pos][skill] = 1;
            }
        }

        // Apply planned Phase 1-3 offensive buffs to `self.active_buffs` BEFORE checking
        // `aoe_already_wipes` so Phase 4 sees the true post-buff AoE NP damage.
        let pre_phase4_len = actions.len();
        self.apply_planned_buffs(&actions);

        // Phase 4: Card-Lock / Card-Replace Skills (e.g. Ciel #418 S3).
        // Cast ONLY when against a single Boss (<= 1 enemy) OR when this servant reaches >= 100% NP
        // AND no ready AoE NP already clears the wave.
        let max_enemy_hp = self
            .enemy
            .iter()
            .copied()
            .filter(|&hp| hp > 0)
            .max()
            .unwrap_or(0);
        let aoe_already_wipes = living_enemies > 1
            && max_enemy_hp > 0
            && (0..3).any(|i| {
                if self.servants[i].id == 0 || self.servants[i].np_type != 1 || sim_np[i] < 100 {
                    return false;
                }
                let est = estimate_np_dmg(
                    self.servants[i],
                    self.runtime_stats[i],
                    self.active_buffs[i],
                    true,
                );
                let scaled =
                    ((est as f64) * vision.get_np_dmg_scale(self.servants[i].id)).round() as i32;
                scaled >= max_enemy_hp
            });
        if !save_damage_buffs && !aoe_already_wipes {
            for pos in 0..3 {
                for skill in 0..3 {
                    if used[pos][skill] {
                        continue;
                    }
                    let Some(eff) = ready[pos][skill] else {
                        continue;
                    };
                    if !eff.card_lock {
                        continue;
                    }
                    let is_single_boss = living_enemies == 1 && max_enemy_hp >= 40_000;
                    if is_single_boss || sim_np[pos] + eff.np_charge >= 100 {
                        sim_np[pos] += eff.np_charge;
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            dps + 1
                        } else {
                            0
                        };
                        actions.push(SkillAction::servant(pos, skill, tgt));
                        used[pos][skill] = true;
                        self.countdown[pos][skill] = 1;
                    }
                }
            }
        }

        // Phase 5: Master Mystic Code skills (using real Lv.1..=10 effects when Mystic Code is known).
        let is_boss_wave =
            (self.stage > 0 && self.stage >= self.stage_total) || max_enemy_hp >= 50_000;
        if self.auto_master_skill {
            if let Some((mc_id, lv)) = self.mystic_code {
                let mut m_used = [false; 3];
                for k in 0..3 {
                    if self.master_countdown[k] > 0 || !vision.is_master_skill_ready(k) {
                        continue;
                    }
                    let Some(eff) = master_skill_effect(mc_id, lv, k) else {
                        continue;
                    };
                    if eff.is_order_change || eff.is_card_shuffle {
                        continue;
                    }

                    // 1. NP charge to push an attacker from <100% to >=100% NP.
                    if eff.np_charge > 0 && (!save_damage_buffs || is_boss_wave) {
                        let need_slot = std::iter::once(dps)
                            .chain((0..3).filter(|&i| i != dps))
                            .find(|&i| {
                                self.servants[i].id != 0
                                    && self.servants[i].np_type != 2
                                    && np_known[i]
                                    && sim_np[i] < 100
                                    && sim_np[i] + eff.np_charge >= 100
                            });
                        if let Some(slot) = need_slot {
                            let tgt = match eff.target {
                                TargetMode::Party => {
                                    for i in 0..3 {
                                        if np_known[i] {
                                            sim_np[i] += eff.np_charge;
                                        }
                                    }
                                    0
                                }
                                TargetMode::SingleAlly => {
                                    sim_np[slot] += eff.np_charge;
                                    slot + 1
                                }
                                _ => 0,
                            };
                            actions.push(SkillAction::master(k, tgt));
                            m_used[k] = true;
                            self.master_used[k] = true;
                            self.master_countdown[k] = 1;
                            continue;
                        }
                    }

                    // 2. Survival: defense on full enemy NP or heal on low ally HP.
                    if enemy_np_full
                        && (eff.invul_turns > 0
                            || eff.guts_hp > 0
                            || eff.enemy_stun
                            || eff.enemy_np_drain > 0)
                    {
                        let tgt = if eff.target == TargetMode::SingleAlly {
                            dps + 1
                        } else {
                            0
                        };
                        actions.push(SkillAction::master(k, tgt));
                        m_used[k] = true;
                        self.master_used[k] = true;
                        self.master_countdown[k] = 1;
                        continue;
                    }
                    if eff.heal_hp > 0 {
                        if let Some((low_i, _)) = hps
                            .iter()
                            .enumerate()
                            .filter(|&(i, &h)| self.is_ally_low_hp(i, h))
                            .min_by_key(|&(_, &h)| h)
                        {
                            let tgt = if eff.target == TargetMode::SingleAlly {
                                low_i + 1
                            } else {
                                0
                            };
                            actions.push(SkillAction::master(k, tgt));
                            m_used[k] = true;
                            self.master_used[k] = true;
                            self.master_countdown[k] = 1;
                            continue;
                        }
                    }

                    // 3. Offensive burst on Boss / final wave.
                    if is_boss_wave
                        && !save_damage_buffs
                        && !m_used[k]
                        && self.servants[dps].id != 0
                    {
                        if eff.offense_value(dps_color) > 0 {
                            let tgt = if eff.target == TargetMode::SingleAlly {
                                dps + 1
                            } else {
                                0
                            };
                            actions.push(SkillAction::master(k, tgt));
                            m_used[k] = true;
                            self.master_used[k] = true;
                            self.master_countdown[k] = 1;
                            continue;
                        }
                        if eff.cd_reduce > 0 {
                            let cd_count = (0..3)
                                .filter(|&sk| {
                                    !vision.is_skill_ready(dps, sk) && self.countdown[dps][sk] == 0
                                })
                                .count();
                            if cd_count >= 2 {
                                actions.push(SkillAction::master(k, dps + 1));
                                m_used[k] = true;
                                self.master_used[k] = true;
                                self.master_countdown[k] = 1;
                            }
                        }
                    }
                }
            } else if is_boss_wave
                && !save_damage_buffs
                && !self.master_used[0]
                && self.servants[dps].id != 0
            {
                actions.push(SkillAction::master(0, dps + 1));
                self.master_used[0] = true;
                self.master_countdown[0] = 1;
            }
        }

        if actions.len() > pre_phase4_len {
            self.apply_planned_buffs(&actions[pre_phase4_len..]);
        }

        actions
    }

    fn apply_planned_buffs(&mut self, actions: &[SkillAction]) {
        for act in actions {
            match act.kind {
                crate::policy::SkillKind::Servant => {
                    if act.servant >= 3 || act.skill >= 3 {
                        continue;
                    }
                    let eff = skill_effect_for_form(
                        self.servants[act.servant],
                        act.skill,
                        self.runtime_stats[act.servant].skill_form,
                    );
                    if !eff.has_offense() && !eff.has_np_gain_buff() {
                        continue;
                    }
                    let dur = eff.buff_turns.max(1);
                    let sk_lv = self.runtime_stats[act.servant]
                        .skill_levels
                        .map(|lvs| lvs[act.skill]);
                    if eff.np_gain_party && eff.np_gain_up > 0 {
                        let scaled_gain = scale_by_skill_lv(eff.np_gain_up, sk_lv);
                        for i in 0..3 {
                            if self.servants[i].id != 0 {
                                self.active_buffs[i].np_gain_up += scaled_gain;
                                self.active_buffs[i].turns_left =
                                    self.active_buffs[i].turns_left.max(dur);
                            }
                        }
                    }
                    match eff.target {
                        TargetMode::Party | TargetMode::Enemy => {
                            for i in 0..3 {
                                if self.servants[i].id != 0 {
                                    self.active_buffs[i].add_scaled(eff, sk_lv, dur);
                                }
                            }
                        }
                        TargetMode::OtherAllies => {
                            for i in 0..3 {
                                if i != act.servant && self.servants[i].id != 0 {
                                    self.active_buffs[i].add_scaled(eff, sk_lv, dur);
                                }
                            }
                        }
                        TargetMode::SingleAlly => {
                            let r = act.target.saturating_sub(1).min(2);
                            self.active_buffs[r].add_scaled(eff, sk_lv, dur);
                        }
                        TargetMode::SelfOnly => {
                            self.active_buffs[act.servant].add_scaled(eff, sk_lv, dur);
                        }
                    }
                }
                crate::policy::SkillKind::Master => {
                    if let Some((mc_id, lv)) = self.mystic_code {
                        if let Some(eff) = master_skill_effect(mc_id, lv, act.skill) {
                            let dur = eff.buff_turns.max(1);
                            let apply_one = |b: &mut ActiveBuffs| {
                                b.atk_up += eff.atk_up;
                                for c in 0..3 {
                                    b.card_up[c] += eff.card_up[c];
                                }
                                b.np_dmg_up += eff.np_dmg_up;
                                b.crit_up += eff.crit_up;
                                b.np_gain_up += eff.np_gain_up;
                                if eff.has_offense() || eff.np_gain_up > 0 {
                                    b.turns_left = b.turns_left.max(dur);
                                }
                            };
                            match eff.target {
                                TargetMode::Party | TargetMode::Enemy => {
                                    for i in 0..3 {
                                        if self.servants[i].id != 0 {
                                            apply_one(&mut self.active_buffs[i]);
                                        }
                                    }
                                }
                                TargetMode::SingleAlly | TargetMode::SelfOnly => {
                                    let r = act.target.saturating_sub(1).min(2);
                                    apply_one(&mut self.active_buffs[r]);
                                }
                                TargetMode::OtherAllies => {
                                    for i in 0..3 {
                                        if self.servants[i].id != 0 {
                                            apply_one(&mut self.active_buffs[i]);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        let r = act.target.saturating_sub(1).min(2);
                        self.active_buffs[r].atk_up += 30;
                        self.active_buffs[r].np_dmg_up += 20;
                        self.active_buffs[r].turns_left = self.active_buffs[r].turns_left.max(1);
                    }
                }
                _ => {}
            }
        }
    }

    /// Unified 8-choose-3 card + NP planner:
    /// Places all 5 command cards and up to 3 ready NPs into one exact 3-card permutation search
    /// (`P(8, 3) <= 336`), optimizing kills + wave-clear (-1 turn) - cross-wave NP opportunity cost.
    pub fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
        self.select_cards_with_hint(vision, CardPlanHint::Default)
    }

    /// Same unified 8-choose-3 card + NP planner, constrained by a macro-plan `CardPlanHint`.
    pub fn select_cards_with_hint(
        &mut self,
        vision: &dyn BattleVision,
        hint: CardPlanHint,
    ) -> String {
        let candidates = self.top_card_candidates(vision, hint, 1);
        if let Some((keys, summary)) = candidates.into_iter().next() {
            self.last_plan = Some(summary);
            keys
        } else {
            "12345".into()
        }
    }

    /// Return up to `limit` diverse top-ranked 3-card hands (always including the overall best
    /// hand first, plus the best hand for each distinct NP subset mask) so Phase-2 real-hand
    /// lookahead can evaluate alternative NP/chain lines under the full multi-turn objective.
    pub(crate) fn top_card_candidates(
        &mut self,
        vision: &dyn BattleVision,
        hint: CardPlanHint,
        limit: usize,
    ) -> Vec<(String, TurnPlanSummary)> {
        let cmd_colors = vision.get_card_color();
        let sealed = vision.is_card_sealed();
        let mut ready = vision.is_hougu_ready();
        let resist_raw = vision.get_card_resist();
        let crit_raw = vision.get_card_critical_rate();
        let cmd_groups = vision.get_card_groups();
        let needs_np = [
            (0..100).contains(&vision.get_field_servant_np(0)),
            (0..100).contains(&vision.get_field_servant_np(1)),
            (0..100).contains(&vision.get_field_servant_np(2)),
        ];

        let mut color = [UNKNOWN; 8];
        color[..5].copy_from_slice(&cmd_colors);
        for i in 0..3 {
            color[5 + i] = self.servants[i].np_color as i32;
        }
        let mut group = [0usize; 8];
        group[..5].copy_from_slice(&cmd_groups);
        group[5] = 0;
        group[6] = 1;
        group[7] = 2;

        let mut critical = [0.0; 5];
        for i in 0..5 {
            critical[i] = (crit_raw[i].max(0) as f64) / 10.0;
        }

        let last_stage = self.stage > 0 && self.stage >= self.stage_total;
        let enemy_np_full = (0..6).any(|i| {
            let (cur, mx) = vision.get_enemy_np(i);
            mx > 0 && cur >= mx
        }) || vision.has_enemy_pierce_nuke_this_turn();
        let any_ally_low_hp = (0..3).any(|i| {
            let hp = vision.get_field_servant_hp(i);
            self.is_ally_low_hp(i, hp)
        });
        let survival_emergency = enemy_np_full || any_ally_low_hp;
        if !last_stage {
            match hint {
                CardPlanHint::ConserveNp => {
                    for i in 0..3 {
                        if self.servants[i].np_type != 2 || !survival_emergency {
                            ready[i] = false;
                        }
                    }
                }
                CardPlanHint::PrioritizeSlot(slot) => {
                    if slot < 3 && ready[slot] {
                        for i in 0..3 {
                            if i != slot && self.servants[i].np_type != 2 {
                                ready[i] = false;
                            }
                        }
                    }
                }
                CardPlanHint::Default | CardPlanHint::BurstAll => {}
            }
        }
        let remaining_after = if hint == CardPlanHint::BurstAll {
            0.0
        } else {
            (self.stage_total - self.stage).max(0) as f64
        };
        let living_count = self.enemy.iter().filter(|&&hp| hp > 0).count() as u8;
        let max_hp = self
            .enemy
            .iter()
            .copied()
            .filter(|&hp| hp > 0)
            .max()
            .unwrap_or(0);
        let support_np_useful =
            (last_stage && max_hp >= 50_000) || max_hp >= 80_000 || survival_emergency;

        // Pick initial enemy target: highest HP living enemy.
        if self.stage_turn == 1
            || ready.iter().any(|&r| r)
            || (self.target >= 0 && self.enemy[self.target as usize] == 0)
        {
            self.target = self
                .enemy
                .iter()
                .enumerate()
                .filter(|&(_, &hp)| hp > 0)
                .max_by_key(|&(_, &hp)| hp)
                .map(|(i, _)| i as i32)
                .unwrap_or(UNKNOWN);
        }

        let mut break_bars = [0u8; 6];
        for (i, bb) in break_bars.iter_mut().enumerate() {
            *bb = vision.get_enemy_break_bars(i);
        }

        let enemy_classes: [Option<u8>; 6] = std::array::from_fn(|p| vision.get_enemy_class(p));
        let cur_enemy_class = if self.target >= 0 {
            enemy_classes.get(self.target as usize).copied().flatten()
        } else {
            None
        };

        // Per-servant conservative normal card damage: `0.23 * ATK * classAtkBonus * 0.90 * fc_scale`.
        let mut card_base_dmg = [BASE_CARD_DMG * vision.get_facecard_dmg_scale(); 3];
        let mut class_ids = [0u8; 3];
        let mut passives = [PassiveEffect::EMPTY; 3];
        let mut extra_aoe = [false; 3];
        let mut np_types = [1u8; 3];
        let grants_solemn: [bool; 3] =
            std::array::from_fn(|i| crate::sim_env::grants_solemn_defense_np(self.servants[i].id));
        let support_np_party_atk: [f64; 3] = std::array::from_fn(|i| {
            let Some(p) = find_exact_profile(self.servants[i].id) else {
                return 0.0;
            };
            let e = p.np_effect;
            let mut bonus = 0.0;
            if e.atk_up_party && e.atk_up > 0 {
                bonus += e.atk_up as f64 / 100.0;
            }
            if e.enemy_def_down > 0 {
                bonus += e.enemy_def_down as f64 / 100.0;
            }
            bonus
        });
        let mut np_dmgs = [0i32; 3];
        let mut np_resist_loss = [0i32; 3];
        let (quest_np_res_pct, quest_np_res_turns) = vision.get_enemy_np_resist();
        let quest_np_mul = if quest_np_res_turns > 0 && quest_np_res_pct > 0 {
            (100u8.saturating_sub(quest_np_res_pct)) as f64 / 100.0
        } else {
            1.0
        };
        let living_indices: Vec<usize> = (0..6).filter(|&p| self.enemy[p] > 0).collect();
        let target_idx = if self.target >= 0 && (self.target as usize) < 6 {
            Some(self.target as usize)
        } else {
            living_indices.first().copied()
        };
        let target_invul = target_idx.is_some_and(|t| vision.get_enemy_invul_turns(t) > 0);
        let target_evade = target_idx.is_some_and(|t| vision.get_enemy_evade_turns(t) > 0);
        let all_living_invul = !living_indices.is_empty()
            && living_indices
                .iter()
                .all(|&p| vision.get_enemy_invul_turns(p) > 0);
        let all_living_evade = !living_indices.is_empty()
            && living_indices
                .iter()
                .all(|&p| vision.get_enemy_evade_turns(p) > 0);
        for i in 0..3 {
            let profile = find_exact_profile(self.servants[i].id);
            let fc_scale = vision.get_facecard_dmg_scale_for(self.servants[i].id);
            let ally_pierce_invul =
                self.runtime_stats[i].ce_effect.pierce_invul || vision.get_ally_pierce_invul(i);
            let ally_sure_hit = ally_pierce_invul
                || self.runtime_stats[i].ce_effect.sure_hit
                || vision.get_ally_sure_hit(i);
            let card_blocked =
                (target_invul && !ally_pierce_invul) || (target_evade && !ally_sure_hit);
            card_base_dmg[i] = if card_blocked {
                0.0
            } else {
                BASE_CARD_DMG * fc_scale
            };
            class_ids[i] = profile.map_or(0, |p| p.class_id);
            passives[i] = profile.map_or(PassiveEffect::EMPTY, |p| p.passive);
            extra_aoe[i] = profile.is_some_and(|p| p.extra_aoe);
            if !card_blocked {
                if let Some(a) = effective_atk(self.runtime_stats[i], profile) {
                    let class_mul = profile.map_or(1.0, |p| class_atk_bonus(p.class_id));
                    card_base_dmg[i] = 0.23 * (a as f64) * class_mul * MIN_ROLL * fc_scale;
                }
            }
            np_types[i] = if self.servants[i].id != 0 {
                self.servants[i].np_type
            } else {
                1
            };
            if ready[i] && np_types[i] != 2 {
                let np_pierce_invul =
                    ally_pierce_invul || profile.is_some_and(|p| p.np_effect.pierce_invul);
                let np_sure_hit = np_pierce_invul || ally_sure_hit;
                let np_blocked = if np_types[i] == 1 {
                    (all_living_invul && !np_pierce_invul) || (all_living_evade && !np_sure_hit)
                } else {
                    (target_invul && !np_pierce_invul) || (target_evade && !np_sure_hit)
                };
                let np_res_mul = infer_resist_mul(class_ids[i], resist_raw[5 + i], cur_enemy_class);
                let raw_np = estimate_np_dmg_with_resist(
                    self.servants[i],
                    self.runtime_stats[i],
                    self.active_buffs[i],
                    np_types[i] == 1,
                    np_res_mul,
                );
                let unresisted =
                    ((raw_np as f64) * vision.get_np_dmg_scale(self.servants[i].id)).round() as i32;
                let resisted = if np_blocked {
                    0
                } else {
                    ((unresisted as f64) * quest_np_mul).round() as i32
                };
                np_dmgs[i] = resisted;
                np_resist_loss[i] = unresisted.saturating_sub(resisted);
            }
        }

        // Unified candidate pool: 5 command cards (0..5) + any ready NPs (5..8).
        let mut pool: Vec<usize> = (0..5).collect();
        for i in 0..3 {
            if ready[i] {
                pool.push(5 + i);
            }
        }

        let final_boss_wave = last_stage && max_hp >= 25_000;
        let support_np_survival = enemy_np_full || any_ally_low_hp;
        let mut any_corpse_lock_avoided = false;
        let mut best_overall: Option<([usize; 3], SimOutcome)> = None;
        let mut best_pure_dmg: Option<([usize; 3], SimOutcome)> = None;
        let mut best_by_np_mask: [Option<([usize; 3], SimOutcome)>; 8] = Default::default();

        for a_idx in 0..pool.len() {
            for b_idx in 0..pool.len() {
                if b_idx == a_idx {
                    continue;
                }
                for c_idx in 0..pool.len() {
                    if c_idx == a_idx || c_idx == b_idx {
                        continue;
                    }
                    let trio = [pool[a_idx], pool[b_idx], pool[c_idx]];
                    let outcome = simulate_hand(
                        &trio,
                        &color,
                        &group,
                        &sealed,
                        &resist_raw,
                        &critical,
                        &needs_np,
                        &card_base_dmg,
                        &class_ids,
                        &enemy_classes,
                        &passives,
                        &extra_aoe,
                        &np_types,
                        &grants_solemn,
                        &support_np_party_atk,
                        &np_dmgs,
                        &np_resist_loss,
                        &self.active_buffs,
                        &self.runtime_stats,
                        self.enemy,
                        &break_bars,
                        self.target,
                        living_count,
                        remaining_after,
                        support_np_useful,
                        support_np_survival,
                    );
                    if outcome.corpse_locked {
                        any_corpse_lock_avoided = true;
                    }
                    let mut np_mask = 0usize;
                    for &idx in &trio {
                        if idx >= 5 {
                            np_mask |= 1 << (idx - 5);
                        }
                    }
                    if best_overall
                        .as_ref()
                        .is_none_or(|(_, b)| is_better_outcome(&outcome, b, final_boss_wave))
                    {
                        best_overall = Some((trio, outcome.clone()));
                    }
                    if limit > 1 {
                        if best_pure_dmg.as_ref().is_none_or(|(_, b)| {
                            outcome.kills > b.kills
                                || (outcome.kills == b.kills
                                    && outcome.effective_dmg > b.effective_dmg)
                        }) {
                            best_pure_dmg = Some((trio, outcome.clone()));
                        }
                        let slot_best = &mut best_by_np_mask[np_mask];
                        if slot_best
                            .as_ref()
                            .is_none_or(|(_, b)| is_better_outcome(&outcome, b, final_boss_wave))
                        {
                            *slot_best = Some((trio, outcome));
                        }
                    }
                }
            }
        }

        const KEYS: [char; 8] = ['1', '2', '3', '4', '5', '6', '7', '8'];
        let build_entry = |trio: [usize; 3], ev: SimOutcome| -> (String, TurnPlanSummary) {
            let mut order = Vec::with_capacity(5);
            order.extend_from_slice(&trio);
            for i in 0..5 {
                if !trio.contains(&i) {
                    order.push(i);
                }
            }
            let keys: String = order.into_iter().take(5).map(|i| KEYS[i]).collect();
            let summary = TurnPlanSummary {
                cards: keys.chars().take(3).collect(),
                expected_kills: ev.kills,
                chain_label: ev.chain_label,
                avoided_corpse_lock: any_corpse_lock_avoided && !ev.corpse_locked,
                expected_damage: ev.raw_dmg.round() as i32,
                expected_effective_damage: ev.effective_dmg.round() as i32,
                wave_cleared: ev.wave_cleared,
                ..Default::default()
            };
            (keys, summary)
        };

        let mut out = Vec::new();
        if let Some((trio, ev)) = best_overall {
            out.push(build_entry(trio, ev));
        }
        if limit > 1 {
            // Always expose the pure highest effective-damage hand to Phase-2 multi-turn
            // lookahead so high-HP fights can objectively compare DPS facecards vs Arts Chains.
            if let Some((trio, ev)) = best_pure_dmg {
                let entry = build_entry(trio, ev);
                if !out
                    .iter()
                    .any(|(k, _)| k.chars().take(3).eq(entry.0.chars().take(3)))
                {
                    out.push(entry);
                }
            }
            let mut extras: Vec<([usize; 3], SimOutcome)> =
                best_by_np_mask.into_iter().flatten().collect();
            extras.sort_by(|(_, a), (_, b)| {
                if is_better_outcome(a, b, final_boss_wave) {
                    std::cmp::Ordering::Less
                } else if is_better_outcome(b, a, final_boss_wave) {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            });
            for (trio, ev) in extras {
                if out.len() >= limit {
                    break;
                }
                let entry = build_entry(trio, ev);
                if !out
                    .iter()
                    .any(|(k, _)| k.chars().take(3).eq(entry.0.chars().take(3)))
                {
                    out.push(entry);
                }
            }
        }
        out
    }
}

pub struct HeuristicPolicy {
    turn: Turn,
    auto_master_skill: bool,
}

impl Default for HeuristicPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl HeuristicPolicy {
    pub fn new() -> Self {
        Self {
            turn: Turn::new(),
            auto_master_skill: false,
        }
    }

    pub fn with_auto_master_skill(mut self, enabled: bool) -> Self {
        self.auto_master_skill = enabled;
        self.turn.auto_master_skill = enabled;
        self
    }

    /// Synchronize active combat buffs from a `BattleSimEnv` snapshot so card-selection
    /// evaluation accounts for Turn-0 skills and ongoing multi-turn buffs.
    pub(crate) fn sync_active_buffs_from_env(&mut self, env: &crate::sim_env::BattleSimEnv) {
        for i in 0..3 {
            let mut out = ActiveBuffs::default();
            for b in &env.party[i].buffs {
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
            self.turn.active_buffs[i] = out;
        }
    }
}

impl BattlePolicy for HeuristicPolicy {
    fn reset(&mut self) {
        self.turn = Turn::new();
        self.turn.auto_master_skill = self.auto_master_skill;
    }

    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32) {
        self.turn.begin_turn(vision, turn);
    }

    fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction> {
        self.turn.skill_actions(vision)
    }

    fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
        self.turn.select_cards(vision)
    }

    fn target(&self) -> i32 {
        self.turn.target
    }

    fn plan_summary(&self) -> Option<TurnPlanSummary> {
        self.turn.last_plan.clone()
    }
}
