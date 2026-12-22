//! High-speed pure-Rust in-memory FGO multi-turn battle simulator.
//!
//! Designed for online multi-wave lookahead search (MPC / Rollout), Determinized MCTS,
//! offline policy benchmarking, and future RL (PPO) training.
//! Models:
//! - 447-servant exact ATK, NP multipliers, NP types/colors, attributes, traits, 5-card decks, and structured skills
//! - Live `ServantRuntimeStats` (real ATK with plausibility fallback, NP1..5 scaling, skill-lv scaling, CE passives)
//! - Full 15-class + Beast/UnBeast affinity matrix, Sky/Earth/Man/Star/Beast attributes & trait SE
//! - 6-servant party (`party` + frozen `backline`), automatic sub-in, and Combat Uniform `OrderChange`
//! - Survival mechanics: Taunt redirection, Evade/Invul/Solemn Defense, Defense Up, Guts revival
//! - Structured multi-bar Break HPs, `BreakTrigger` hooks, and `DamageRollMode::{Expected, MinRoll, Random}`

mod stars;
use stars::Hits;
mod types;
mod vision;
#[cfg(test)]
mod tests;

use crate::mystic_codes::master_skill_effect;
use crate::policy::{BattlePolicy, SkillAction, SkillKind};
use crate::servants_data::servant_spec;
use crate::skill_effects::{
    NpCommandKind, NpEffect, PowerMod, TargetMode, attribute_advantage_mul, find_exact_profile,
    skill_effect_for_form,
};
pub(crate) use self::types::{NP_LV_SCALE, class_atk_bonus, effective_atk, scale_by_skill_lv};

pub use self::types::{
    BreakTrigger, DamageRollMode, EnemyDebuff, SimEnemy, SimQuest, SimResult, SimServant,
    TimedBuff, class_affinity, grants_solemn_defense_np,
};

/// Quick's first-card bonus is independent of the stars allocated to a card.
fn face_card_crit_rate(allocated_stars: i32, first_quick: bool) -> f64 {
    (allocated_stars.clamp(0, 10) + if first_quick { 2 } else { 0 }).min(10) as f64 / 10.0
}

fn scale_charge_exact(lv10: i32, lv1: i32, skill_lv: Option<u32>) -> i32 {
    if lv10 <= 0 {
        return 0;
    }
    let Some(lv) = skill_lv else { return lv10 };
    if lv == 0 {
        return 0;
    }
    if lv >= 10 || lv1 <= 0 || lv1 >= lv10 {
        return lv10;
    }
    let frac = (lv.clamp(1, 10) - 1) as f64 / 9.0;
    (lv1 as f64 + (lv10 - lv1) as f64 * frac).round() as i32
}

/// Per-hit NP gain, rounded down to hundredths before and after the Overkill multiplier.
#[allow(clippy::too_many_arguments)]
fn compute_per_hit_np_gain(
    hits: Hits,
    np_rate_pct: f64,
    card_np_mod: f64,
    first_arts_add: f64,
    card_mul: f64,
    np_gain_mul: f64,
    enemy_td_mod: f64,
    crit_np_mul: f64,
) -> f64 {
    if np_rate_pct <= 0.0 {
        return 0.0;
    }
    let eff_card_mod = card_np_mod * card_mul + first_arts_add;
    if eff_card_mod <= 0.0 {
        return 0.0;
    }
    let base_hit = (np_rate_pct * eff_card_mod * np_gain_mul * enemy_td_mod * crit_np_mul * 100.0).floor();
    let ok_hit = (base_hit * 1.5).floor();
    (hits.normal as f64 * base_hit + hits.overkill as f64 * ok_hit) / 100.0
}

#[derive(Debug, Clone)]
pub struct BattleSimEnv {
    pub quest: SimQuest,
    pub wave_reserves: Vec<Vec<SimEnemy>>,
    pub party: [SimServant; 3],
    /// Backline reserve servants (up to 3, slots 3..5). Buffs & cooldowns stay frozen while in backline.
    pub backline: Vec<SimServant>,
    pub wave_idx: usize,
    pub turn: u32,
    pub hand_colors: [i32; 5],
    pub hand_groups: [usize; 5],
    pub hand_crit: [i32; 5],
    pub stars: i32,
    pub mystic_code: Option<(u32, u8)>,
    pub master_skill_cd: [u8; 3],
    pub roll_mode: DamageRollMode,
    pub field_damage_bonus: Option<crate::policy::FieldDamageBonus>,
    pub facecard_dmg_scale: f64,
    pub facecard_dmg_scales: [f64; 3],
    pub np_dmg_scales: [f64; 3],
    pub np_refund_scales: [f64; 3],
    deck_cursor: usize,
    rng_state: u64,
    star_seed: u64,
    pub total_skills_cast: u32,
    /// Total Noble Phantasms fired across all simulated turns.
    pub total_nps_cast: u32,
    /// Total raw damage (including overkill) dealt during the most recent `execute_cards()` call.
    pub last_execute_raw_dmg: i32,
}

impl BattleSimEnv {
    pub fn new(quest: SimQuest, party: [SimServant; 3], seed: u64) -> Self {
        let reserve_len = quest.waves.len();
        let mut env = Self {
            quest,
            wave_reserves: vec![Vec::new(); reserve_len],
            party,
            backline: Vec::new(),
            wave_idx: 0,
            turn: 0,
            hand_colors: [0, 1, 2, 0, 2],
            hand_groups: [0, 1, 2, 0, 1],
            hand_crit: [0; 5],
            stars: 0,
            mystic_code: None,
            master_skill_cd: [0; 3],
            roll_mode: DamageRollMode::Expected,
            field_damage_bonus: None,
            facecard_dmg_scale: 1.0,
            facecard_dmg_scales: [1.0; 3],
            np_dmg_scales: [1.0; 3],
            np_refund_scales: [1.0; 3],
            deck_cursor: 0,
            rng_state: seed.max(1),
            star_seed: seed,
            total_skills_cast: 0,
            total_nps_cast: 0,
            last_execute_raw_dmg: 0,
        };
        env.deal_hand();
        env
    }

    pub fn with_backline(mut self, mut backline: Vec<SimServant>) -> Self {
        backline.truncate(3);
        self.backline = backline;
        self
    }

    pub fn with_roll_mode(mut self, mode: DamageRollMode) -> Self {
        self.roll_mode = mode;
        self
    }

    pub fn with_mystic_code(mut self, mc: Option<(u32, u8)>) -> Self {
        self.mystic_code = mc;
        self
    }

    pub fn with_master_skill_cd(mut self, cds: [u8; 3]) -> Self {
        self.master_skill_cd = cds;
        self
    }


    /// Clone an existing snapshot with a fresh CRN seed without re-querying `BattleVision`.
    pub fn clone_with_seed(&self, seed: u64, keep_initial_hand: bool) -> Self {
        let mut env = self.clone();
        env.rng_state = seed.max(1);
        env.star_seed = seed;
        env.deck_cursor = 0;
        if !keep_initial_hand {
            env.deal_hand();
        }
        env
    }

    fn next_rand(&mut self) -> u64 {
        // Fast deterministic xorshift64* PRNG for reproducible offline benchmarks & MPC rollouts.
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    fn deal_hand(&mut self) {
        self.star_seed = self.star_seed.wrapping_add(0x9e3779b97f4a7c15);
        // Check if any alive servant has an active card-lock buff (e.g. Ciel S3).
        if let Some(lock_pos) = self
            .party
            .iter()
            .position(|s| s.hp > 0 && s.card_lock_turns > 0)
        {
            self.hand_groups = [lock_pos; 5];
            self.hand_colors = self.party[lock_pos].deck_cards();
            self.apply_stars_to_hand_crit();
            return;
        }
        // Build deterministic 15-card deck from each alive servant's real 5-card distribution.
        let mut deck: Vec<(usize, i32)> = Vec::with_capacity(15);
        for (pos, s) in self.party.iter().enumerate() {
            if s.hp <= 0 || s.id == 0 {
                continue;
            }
            for c in s.deck_cards() {
                deck.push((pos, c));
            }
        }
        if deck.is_empty() {
            return;
        }
        for i in (1..deck.len()).rev() {
            let j = (self.next_rand() as usize) % (i + 1);
            deck.swap(i, j);
        }
        let start = (self.deck_cursor * 5) % deck.len();
        self.deck_cursor = (self.deck_cursor + 1) % 3;
        for i in 0..5 {
            let (g, c) = deck[(start + i) % deck.len()];
            self.hand_groups[i] = g;
            self.hand_colors[i] = c;
        }
        self.apply_stars_to_hand_crit();
    }

    pub fn is_cleared(&self) -> bool {
        self.wave_idx >= self.quest.waves.len()
    }

    pub fn is_defeated(&self) -> bool {
        self.party.iter().all(|s| s.id == 0 || s.hp <= 0)
            && self.backline.iter().all(|s| s.id == 0 || s.hp <= 0)
    }

    pub fn damage_roll_mul(&mut self) -> f64 {
        match self.roll_mode {
            DamageRollMode::Expected => 1.0,
            DamageRollMode::MinRoll => 0.9,
            DamageRollMode::Random => 0.9 + ((self.next_rand() % 201) as f64) / 1000.0,
        }
    }

    /// Automatically replace dead frontline servants from `backline` in order (FGO sub-in rule).
    /// Returns `true` if at least one backline servant entered the frontline.
    pub fn sub_in_from_backline(&mut self) -> bool {
        let mut changed = false;
        for slot in 0..3 {
            if (self.party[slot].id != 0 && self.party[slot].hp <= 0)
                || self.party[slot].vacated_for_sub
            {
                if let Some(b_idx) = self
                    .backline
                    .iter()
                    .position(|b| b.id != 0 && b.hp > 0)
                {
                    let sub = self.backline.remove(b_idx);
                    self.party[slot] = sub;
                    changed = true;
                }
            }
        }
        if changed {
            self.deck_cursor = 0;
        }
        changed
    }

    /// Trigger on-death Craft Essence party NP charge (`deadFunction`, e.g. Battle of Camlann / Merciless One).
    fn trigger_on_death_ce(&mut self, dead_slot: usize) {
        if dead_slot >= 3 {
            return;
        }
        let bonus = self.party[dead_slot].runtime.ce_effect.on_death_party_np;
        if bonus > 0 {
            for (j, s) in self.party.iter_mut().enumerate() {
                if j != dead_slot && s.id != 0 && s.hp > 0 {
                    s.add_np(bonus);
                }
            }
        }
    }

    /// Move a living frontline servant to the end of `backline` and mark their frontline slot vacated
    /// so end-of-turn `sub_in_from_backline()` refills all dead & retreated slots in FGO left-to-right order.
    fn vacate_to_backline(&mut self, slot: usize) {
        if slot >= 3 || self.party[slot].id == 0 || self.party[slot].hp <= 0 {
            return;
        }
        if self.backline.iter().any(|b| b.id != 0 && b.hp > 0) {
            let mut empty = SimServant::new(0, 0);
            empty.hp = 0;
            empty.vacated_for_sub = true;
            let retreating = std::mem::replace(&mut self.party[slot], empty);
            self.backline.push(retreating);
        }
    }

    pub fn party_hp_ratio(&self) -> f64 {
        let mut cur = 0i64;
        let mut max = 0i64;
        for s in &self.party {
            if s.id != 0 {
                cur += s.hp.max(0) as i64;
                max += s.max_hp.max(1) as i64;
            }
        }
        if max <= 0 { 0.0 } else { (cur as f64) / (max as f64) }
    }

    pub fn current_enemies(&self) -> &[SimEnemy] {
        self.quest.waves.get(self.wave_idx).map_or(&[], Vec::as_slice)
    }

    pub fn apply_skill_action(&mut self, act: SkillAction) {
        match act.kind {
            SkillKind::Servant => {
                if act.servant >= 3
                    || act.skill >= 3
                    || self.party[act.servant].hp <= 0
                    || self.party[act.servant].sleep_turns > 0
                    || self.party[act.servant].skill_cd[act.skill] > 0
                {
                    return;
                }
                let spec = servant_spec(self.party[act.servant].id);
                let eff = skill_effect_for_form(
                    spec,
                    act.skill,
                    self.party[act.servant].runtime.skill_form,
                );
                if eff.is_empty() {
                    return;
                }
                // Enforce objective NP-cost prerequisite (e.g. skills requiring >= 100% NP).
                if eff.np_cost > 0 && self.party[act.servant].np < eff.np_cost {
                    return;
                }
                if eff.drains_self_np {
                    self.party[act.servant].np = 0;
                    self.party[act.servant].np_frac = 0;
                } else if eff.np_cost > 0 {
                    self.party[act.servant].np = (self.party[act.servant].np - eff.np_cost).max(0);
                    if self.party[act.servant].np == 0 {
                        self.party[act.servant].np_frac = 0;
                    }
                }
                let sk_lv = self.party[act.servant]
                    .runtime
                    .skill_levels
                    .map(|lvs| lvs[act.skill]);
                let mut cd = eff.cooldown_at_lv(sk_lv);
                // Append Skill 5 (技能再装填): reduces CD by 1 on first cast of each skill (bounded by charges).
                if cd > 0
                    && self.party[act.servant].append5_charges > 0
                    && !self.party[act.servant].append5_used[act.skill]
                {
                    self.party[act.servant].append5_used[act.skill] = true;
                    self.party[act.servant].append5_charges -= 1;
                    cd = cd.saturating_sub(1);
                }
                self.party[act.servant].skill_cd[act.skill] = cd;
                self.total_skills_cast += 1;

                if eff.transforms_form {
                    let cur_form = self.party[act.servant].runtime.skill_form;
                    self.party[act.servant].runtime.skill_form = if cur_form == 0 { 1 } else { 0 };
                }

                let recipients: Vec<usize> = match eff.target {
                    TargetMode::Party => (0..3).filter(|&i| self.party[i].hp > 0).collect(),
                    TargetMode::SingleAlly => {
                        let t = act.target.saturating_sub(1).min(2);
                        if self.party[t].hp > 0 { vec![t] } else { vec![] }
                    }
                    TargetMode::OtherAllies => (0..3)
                        .filter(|&i| i != act.servant && self.party[i].hp > 0)
                        .collect(),
                    TargetMode::SelfOnly => vec![act.servant],
                    TargetMode::Enemy => (0..3).filter(|&i| self.party[i].hp > 0).collect(),
                };

                let scaled_charge = scale_charge_exact(eff.np_charge, eff.np_charge_lv1, sk_lv);
                let scaled_self_charge =
                    scale_charge_exact(eff.self_np_charge, eff.self_np_charge_lv1, sk_lv);
                let scaled_regen = scale_by_skill_lv(eff.np_per_turn, sk_lv);
                let scaled_np_gain = scale_by_skill_lv(eff.np_gain_up, sk_lv);
                let scaled_atk = scale_by_skill_lv(eff.atk_up, sk_lv);
                let scaled_card = [
                    scale_by_skill_lv(eff.card_up[0], sk_lv),
                    scale_by_skill_lv(eff.card_up[1], sk_lv),
                    scale_by_skill_lv(eff.card_up[2], sk_lv),
                ];
                let scaled_extra = scale_by_skill_lv(eff.extra_up, sk_lv);
                let scaled_np_dmg = scale_by_skill_lv(eff.np_dmg_up, sk_lv);
                let scaled_np_dmg_boost = scale_by_skill_lv(eff.np_dmg_boost, sk_lv);
                let scaled_crit = scale_by_skill_lv(eff.crit_up, sk_lv);
                let scaled_def = scale_by_skill_lv(eff.def_up, sk_lv);
                let scaled_pms = eff.powermods.map(|pm| PowerMod {
                    trait_mask: pm.trait_mask,
                    pct: scale_by_skill_lv(pm.pct, sk_lv),
                });
                let has_pm = scaled_pms[0].pct > 0 || scaled_pms[1].pct > 0;
                let dur = eff.buff_turns.max(1);
                let atk_dur = if eff.atk_turns > 0 { eff.atk_turns } else { dur };
                let card_dur = if eff.card_turns > 0 { eff.card_turns } else { dur };
                let np_dmg_dur = if eff.np_dmg_turns > 0 { eff.np_dmg_turns } else { dur };
                let crit_dur = if eff.crit_up_turns > 0 { eff.crit_up_turns } else { dur };
                let pm_dur = if eff.powermod_turns > 0 { eff.powermod_turns } else { dur };

                if scaled_self_charge > 0 {
                    self.party[act.servant].add_np(scaled_self_charge);
                }
                if eff.np_multiply {
                    let cur = self.party[act.servant].np;
                    if cur > 0 {
                        self.party[act.servant].add_np(cur);
                    }
                }
                if eff.np_per_enemy > 0 {
                    let living_enemies = self
                        .current_enemies()
                        .iter()
                        .filter(|e| e.is_alive())
                        .count() as i32;
                    let gain = scale_by_skill_lv(eff.np_per_enemy, sk_lv) * living_enemies;
                    self.party[act.servant].add_np(gain);
                }
                if eff.np_per_stack > 0 {
                    let per_stack = scale_by_skill_lv(eff.np_per_stack, sk_lv);
                    for &r in &recipients {
                        let stacks = self.party[r].attack_stacks as i32;
                        if stacks > 0 {
                            self.party[r].add_np(per_stack * stacks);
                            self.party[r].attack_stacks = 0;
                        }
                    }
                }
                if eff.on_attack_stack_turns > 0 {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.on_attack_stack_turns =
                                s.on_attack_stack_turns.max(eff.on_attack_stack_turns);
                        }
                    }
                }
                if eff.party_np_per_turn > 0 {
                    let p_regen = scale_by_skill_lv(eff.party_np_per_turn, sk_lv);
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.buffs.push(TimedBuff {
                                np_per_turn: p_regen,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                    }
                }
                if eff.np_drain_allies_per_turn > 0 {
                    self.party[act.servant].np_drain_allies_per_turn =
                        self.party[act.servant].np_drain_allies_per_turn.max(eff.np_drain_allies_per_turn);
                    self.party[act.servant].np_drain_allies_turns =
                        self.party[act.servant].np_drain_allies_turns.max(dur);
                }

                // Independent self-only offense buffs on a Party/SingleAlly skill (e.g. Aesc S1, U-Olga S3).
                let s_atk = scale_by_skill_lv(eff.self_atk_up, sk_lv);
                let s_card = [
                    scale_by_skill_lv(eff.self_card_up[0], sk_lv),
                    scale_by_skill_lv(eff.self_card_up[1], sk_lv),
                    scale_by_skill_lv(eff.self_card_up[2], sk_lv),
                ];
                let s_np_dmg = scale_by_skill_lv(eff.self_np_dmg_up, sk_lv);
                let self_pm = if eff.powermod_self && has_pm {
                    scaled_pms
                } else {
                    [PowerMod::ZERO; 2]
                };
                let has_self_pm = eff.powermod_self && has_pm;
                if s_atk > 0 || s_card != [0, 0, 0] || s_np_dmg > 0 || has_self_pm {
                    if atk_dur == dur && card_dur == dur && np_dmg_dur == dur && pm_dur == dur {
                        self.party[act.servant].buffs.push(TimedBuff {
                            atk_up: s_atk,
                            card_up: s_card,
                            np_dmg_up: s_np_dmg,
                            powermods: self_pm,
                            turns_left: dur,
                            ..Default::default()
                        });
                    } else {
                        if s_atk > 0 {
                            self.party[act.servant].buffs.push(TimedBuff {
                                atk_up: s_atk,
                                turns_left: atk_dur,
                                ..Default::default()
                            });
                        }
                        if s_card != [0, 0, 0] {
                            self.party[act.servant].buffs.push(TimedBuff {
                                card_up: s_card,
                                turns_left: card_dur,
                                ..Default::default()
                            });
                        }
                        if s_np_dmg > 0 {
                            self.party[act.servant].buffs.push(TimedBuff {
                                np_dmg_up: s_np_dmg,
                                turns_left: np_dmg_dur,
                                ..Default::default()
                            });
                        }
                        if has_self_pm {
                            self.party[act.servant].buffs.push(TimedBuff {
                                powermods: self_pm,
                                turns_left: pm_dur,
                                ..Default::default()
                            });
                        }
                    }
                }

                // Independent party-wide offense buffs on a SingleAlly/SelfOnly skill.
                let p_atk = scale_by_skill_lv(eff.party_atk_up, sk_lv);
                let p_card = [
                    scale_by_skill_lv(eff.party_card_up[0], sk_lv),
                    scale_by_skill_lv(eff.party_card_up[1], sk_lv),
                    scale_by_skill_lv(eff.party_card_up[2], sk_lv),
                ];
                let p_np_dmg = scale_by_skill_lv(eff.party_np_dmg_up, sk_lv);
                if p_atk > 0 || p_card != [0, 0, 0] || p_np_dmg > 0 {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            if atk_dur == dur && card_dur == dur && np_dmg_dur == dur {
                                s.buffs.push(TimedBuff {
                                    atk_up: p_atk,
                                    card_up: p_card,
                                    np_dmg_up: p_np_dmg,
                                    turns_left: dur,
                                    ..Default::default()
                                });
                            } else {
                                if p_atk > 0 {
                                    s.buffs.push(TimedBuff {
                                        atk_up: p_atk,
                                        turns_left: atk_dur,
                                        ..Default::default()
                                    });
                                }
                                if p_card != [0, 0, 0] {
                                    s.buffs.push(TimedBuff {
                                        card_up: p_card,
                                        turns_left: card_dur,
                                        ..Default::default()
                                    });
                                }
                                if p_np_dmg > 0 {
                                    s.buffs.push(TimedBuff {
                                        np_dmg_up: p_np_dmg,
                                        turns_left: np_dmg_dur,
                                        ..Default::default()
                                    });
                                }
                            }
                        }
                    }
                }

                // Enemy DEF down, card resist down, stun, and generic negative status debuffs.
                let en_def_down = scale_by_skill_lv(eff.enemy_def_down, sk_lv);
                let en_res_down = [
                    scale_by_skill_lv(eff.enemy_card_res_down[0], sk_lv),
                    scale_by_skill_lv(eff.enemy_card_res_down[1], sk_lv),
                    scale_by_skill_lv(eff.enemy_card_res_down[2], sk_lv),
                ];
                if en_def_down > 0
                    || en_res_down != [0, 0, 0]
                    || eff.enemy_stun_turns > 0
                    || eff.applies_enemy_debuff
                {
                    if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                        for en in wave.iter_mut().filter(|e| e.is_alive()) {
                            if en_def_down > 0 || en_res_down != [0, 0, 0] {
                                en.debuffs.push(EnemyDebuff {
                                    def_down: en_def_down,
                                    card_res_down: en_res_down,
                                    turns_left: dur,
                                });
                            }
                            if eff.enemy_stun_turns > 0 {
                                en.stunned_turns = en.stunned_turns.max(eff.enemy_stun_turns);
                            }
                            if eff.applies_enemy_debuff {
                                en.debuffed_turns = en.debuffed_turns.max(dur.max(3));
                            }
                        }
                    }
                }
                if eff.star_per_turn > 0 {
                    self.party[act.servant].buffs.push(TimedBuff {
                        star_per_turn: eff.star_per_turn,
                        turns_left: dur,
                        ..Default::default()
                    });
                }
                // Trait-conditioned ally buffs & NP batteries (e.g. Summer Ibuki S1 Summer +30% NP gain,
                // Medb S1 Male/Fae +30% NP, Tezcatlipoca S1 Guts +20% ATK, Mary Anning S1 Female buffs).
                if eff.cond_trait_mask != 0 {
                    let c_np = scale_by_skill_lv(eff.cond_np_charge, sk_lv);
                    let c_atk = scale_by_skill_lv(eff.cond_atk_up, sk_lv);
                    let c_card = [
                        scale_by_skill_lv(eff.cond_card_up[0], sk_lv),
                        scale_by_skill_lv(eff.cond_card_up[1], sk_lv),
                        scale_by_skill_lv(eff.cond_card_up[2], sk_lv),
                    ];
                    let c_npg = scale_by_skill_lv(eff.cond_np_gain_up, sk_lv);
                    for s in &mut self.party {
                        if s.hp > 0 && (s.effective_traits() & eff.cond_trait_mask) != 0 {
                            if c_np > 0 {
                                s.add_np(c_np);
                            }
                            if c_atk > 0 || c_card != [0, 0, 0] || c_npg > 0 {
                                s.buffs.push(TimedBuff {
                                    atk_up: c_atk,
                                    card_up: c_card,
                                    np_gain_up: c_npg,
                                    turns_left: dur,
                                    ..Default::default()
                                });
                            }
                        }
                    }
                }

                let local_np_gain = if eff.np_gain_party { 0 } else { scaled_np_gain };
                if eff.np_gain_party && scaled_np_gain > 0 {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.buffs.push(TimedBuff {
                                np_gain_up: scaled_np_gain,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                    }
                }

                let recip_pms = if !eff.powermod_self && has_pm {
                    scaled_pms
                } else {
                    [PowerMod::ZERO; 2]
                };
                let has_recip_pm = recip_pms[0].pct > 0 || recip_pms[1].pct > 0;
                let uniform_dur = atk_dur == dur
                    && card_dur == dur
                    && np_dmg_dur == dur
                    && crit_dur == dur
                    && pm_dur == dur;
                for &r in &recipients {
                    let s = &mut self.party[r];
                    s.add_np(scaled_charge);
                    if uniform_dur {
                        if scaled_atk > 0
                            || scaled_card != [0, 0, 0]
                            || scaled_extra > 0
                            || scaled_np_dmg > 0
                            || scaled_np_dmg_boost > 0
                            || scaled_crit > 0
                            || has_recip_pm
                            || local_np_gain > 0
                            || scaled_def > 0
                            || scaled_regen > 0
                            || eff.oc_up > 0
                            || eff.on_card_np_charge != [0, 0, 0]
                            || eff.on_attack_np_charge != [0, 0, 0]
                        {
                            s.buffs.push(TimedBuff {
                                atk_up: scaled_atk,
                                card_up: scaled_card,
                                extra_up: scaled_extra,
                                np_dmg_up: scaled_np_dmg,
                                np_dmg_boost: scaled_np_dmg_boost,
                                crit_up: scaled_crit,
                                powermods: recip_pms,
                                np_gain_up: local_np_gain,
                                def_up: scaled_def,
                                np_per_turn: scaled_regen,
                                oc_up: eff.oc_up,
                                on_card_np_charge: eff.on_card_np_charge,
                                on_attack_np_charge: eff.on_attack_np_charge,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                    } else {
                        let base_atk = if atk_dur == dur { scaled_atk } else { 0 };
                        let base_card = if card_dur == dur { scaled_card } else { [0, 0, 0] };
                        let base_extra = if card_dur == dur { scaled_extra } else { 0 };
                        let base_np_dmg = if np_dmg_dur == dur { scaled_np_dmg } else { 0 };
                        let base_crit = if crit_dur == dur { scaled_crit } else { 0 };
                        let base_pms = if pm_dur == dur { recip_pms } else { [PowerMod::ZERO; 2] };
                        if base_atk > 0
                            || base_card != [0, 0, 0]
                            || base_extra > 0
                            || base_np_dmg > 0
                            || scaled_np_dmg_boost > 0
                            || base_crit > 0
                            || base_pms[0].pct > 0
                            || base_pms[1].pct > 0
                            || local_np_gain > 0
                            || scaled_def > 0
                            || scaled_regen > 0
                            || eff.oc_up > 0
                            || eff.on_card_np_charge != [0, 0, 0]
                            || eff.on_attack_np_charge != [0, 0, 0]
                        {
                            s.buffs.push(TimedBuff {
                                atk_up: base_atk,
                                card_up: base_card,
                                extra_up: base_extra,
                                np_dmg_up: base_np_dmg,
                                np_dmg_boost: scaled_np_dmg_boost,
                                crit_up: base_crit,
                                powermods: base_pms,
                                np_gain_up: local_np_gain,
                                def_up: scaled_def,
                                np_per_turn: scaled_regen,
                                oc_up: eff.oc_up,
                                on_card_np_charge: eff.on_card_np_charge,
                                on_attack_np_charge: eff.on_attack_np_charge,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                        if atk_dur != dur && scaled_atk > 0 {
                            s.buffs.push(TimedBuff {
                                atk_up: scaled_atk,
                                turns_left: atk_dur,
                                ..Default::default()
                            });
                        }
                        if card_dur != dur && (scaled_card != [0, 0, 0] || scaled_extra > 0) {
                            s.buffs.push(TimedBuff {
                                card_up: scaled_card,
                                extra_up: scaled_extra,
                                turns_left: card_dur,
                                ..Default::default()
                            });
                        }
                        if np_dmg_dur != dur && scaled_np_dmg > 0 {
                            s.buffs.push(TimedBuff {
                                np_dmg_up: scaled_np_dmg,
                                turns_left: np_dmg_dur,
                                ..Default::default()
                            });
                        }
                        if crit_dur != dur && scaled_crit > 0 {
                            s.buffs.push(TimedBuff {
                                crit_up: scaled_crit,
                                turns_left: crit_dur,
                                ..Default::default()
                            });
                        }
                        if pm_dur != dur && has_recip_pm {
                            s.buffs.push(TimedBuff {
                                powermods: recip_pms,
                                turns_left: pm_dur,
                                ..Default::default()
                            });
                        }
                    }
                    if eff.pierce_invul_turns > 0 {
                        s.pierce_invul_turns = s.pierce_invul_turns.max(eff.pierce_invul_turns);
                    }
                    if eff.sure_hit_turns > 0 {
                        s.sure_hit_turns = s.sure_hit_turns.max(eff.sure_hit_turns);
                    }
                    if eff.heal {
                        s.hp = (s.hp + 3_000).min(s.max_hp);
                    }
                    if eff.taunt_turns > 0 {
                        s.taunt_turns = s.taunt_turns.max(eff.taunt_turns);
                    }
                    if eff.invul_turns > 0 {
                        s.invul_turns = s.invul_turns.max(eff.invul_turns);
                    }
                    if eff.guts_hp > 0 && s.guts_turns == 0 {
                        s.guts_hp = eff.guts_hp;
                        s.guts_turns = eff.buff_turns.max(3);
                    }
                    if eff.end_turn_sleep {
                        s.pending_sleep = true;
                    }
                }
                // Delayed triggers & end-of-turn self-sacrifice/retreat always apply to the caster.
                // Note: In FGO, `delayFunction` NP charges (e.g. Cu Caster S3 +80%) are flat across Lv.1..10.
                self.party[act.servant].delayed_card_lock |= eff.delayed_card_lock;
                if eff.delayed_np > 0 {
                    self.party[act.servant].delayed_np += eff.delayed_np;
                }
                if eff.delayed_atk > 0 {
                    self.party[act.servant].delayed_atk += scale_by_skill_lv(eff.delayed_atk, sk_lv);
                }
                if eff.delayed_np_dmg > 0 {
                    self.party[act.servant].delayed_np_dmg +=
                        scale_by_skill_lv(eff.delayed_np_dmg, sk_lv);
                }
                if eff.delayed_card_up != [0, 0, 0] {
                    for c in 0..3 {
                        self.party[act.servant].delayed_card_up[c] +=
                            scale_by_skill_lv(eff.delayed_card_up[c], sk_lv);
                    }
                }
                if eff.end_turn_sacrifice {
                    self.party[act.servant].pending_sacrifice = true;
                }
                if eff.end_turn_retreat {
                    self.party[act.servant].pending_retreat = true;
                }
                if eff.cd_reduce > 0 {
                    // In FGO, skill cooldown is set first and then `shortenSkill` executes on ALL skills
                    // of the target (including the cast skill itself when targeting self, e.g. Ibuki S2 / U-Olga S1).
                    if eff.cd_reduce_self {
                        for k in 0..3 {
                            self.party[act.servant].skill_cd[k] =
                                self.party[act.servant].skill_cd[k].saturating_sub(eff.cd_reduce);
                        }
                    } else {
                        for &r in &recipients {
                            for k in 0..3 {
                                self.party[r].skill_cd[k] =
                                    self.party[r].skill_cd[k].saturating_sub(eff.cd_reduce);
                            }
                        }
                    }
                }
                if eff.np_seal_turns > 0 {
                    if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                        for en in wave.iter_mut().filter(|e| e.is_alive()) {
                            en.np_sealed_turns = en.np_sealed_turns.max(eff.np_seal_turns);
                        }
                    }
                }
                self.apply_star_skill(act, eff, sk_lv);
                if eff.card_lock {
                    self.party[act.servant].card_lock_turns = 1;
                    self.deal_hand();
                }
            }
            SkillKind::Master => {
                if act.skill >= 3 || self.master_skill_cd[act.skill] > 0 {
                    return;
                }
                if let Some((mc_id, lv)) = self.mystic_code {
                    let Some(eff) = master_skill_effect(mc_id, lv, act.skill) else {
                        return;
                    };
                    if eff.is_order_change {
                        return;
                    }
                    self.master_skill_cd[act.skill] = eff.cooldown;
                    self.total_skills_cast += 1;

                    let recipients: Vec<usize> = match eff.target {
                        TargetMode::Party | TargetMode::Enemy => {
                            (0..3).filter(|&i| self.party[i].hp > 0).collect()
                        }
                        TargetMode::SingleAlly => {
                            let t = act.target.saturating_sub(1).min(2);
                            if self.party[t].hp > 0 { vec![t] } else { vec![] }
                        }
                        TargetMode::OtherAllies => {
                            (0..3).filter(|&i| self.party[i].hp > 0).collect()
                        }
                        TargetMode::SelfOnly => {
                            let t = act.target.saturating_sub(1).min(2);
                            if self.party[t].hp > 0 { vec![t] } else { vec![0] }
                        }
                    };

                    let dur = eff.buff_turns.max(1);
                    for r in recipients {
                        let s = &mut self.party[r];
                        s.add_np(eff.np_charge);
                        if eff.atk_up > 0
                            || eff.card_up != [0, 0, 0]
                            || eff.np_dmg_up > 0
                            || eff.crit_up > 0
                            || eff.np_gain_up > 0
                        {
                            s.buffs.push(TimedBuff {
                                atk_up: eff.atk_up,
                                card_up: eff.card_up,
                                np_dmg_up: eff.np_dmg_up,
                                crit_up: eff.crit_up,
                                np_gain_up: eff.np_gain_up,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                        if eff.heal_hp > 0 {
                            s.hp = (s.hp + eff.heal_hp).min(s.max_hp);
                        }
                        if eff.invul_turns > 0 {
                            s.invul_turns = s.invul_turns.max(eff.invul_turns);
                        }
                        if eff.guts_hp > 0 && s.guts_turns == 0 {
                            s.guts_hp = eff.guts_hp;
                            s.guts_turns = dur;
                        }
                        if eff.cd_reduce > 0 {
                            for cd in &mut s.skill_cd {
                                *cd = cd.saturating_sub(eff.cd_reduce);
                            }
                        }
                    }
                    if eff.stars > 0 {
                        self.grant_stars(eff.stars);
                    }
                    if eff.enemy_stun {
                        if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                            if let Some(en) = wave.iter_mut().filter(|e| e.is_alive()).max_by_key(|e| e.hp) {
                                en.stunned_turns = en.stunned_turns.max(1);
                            }
                        }
                    }
                    if eff.enemy_np_drain > 0 {
                        if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                            for en in wave.iter_mut().filter(|e| e.is_alive()) {
                                en.np = (en.np - eff.enemy_np_drain).max(0);
                            }
                        }
                    }
                    if eff.is_card_shuffle {
                        self.deal_hand();
                    }
                }
            }
            SkillKind::OrderChange => {
                if act.skill >= 3 || self.master_skill_cd[act.skill] > 0 {
                    return;
                }
                let Some((mc_id, lv)) = self.mystic_code else {
                    return;
                };
                let Some(eff) = master_skill_effect(mc_id, lv, act.skill) else {
                    return;
                };
                if !eff.is_order_change {
                    return;
                }
                let Some((front_idx, back_idx)) = act.swap else {
                    return;
                };
                if front_idx >= 3
                    || back_idx >= self.backline.len()
                    || self.party[front_idx].id == 0
                    || self.party[front_idx].hp <= 0
                    || self.backline[back_idx].id == 0
                    || self.backline[back_idx].hp <= 0
                {
                    return;
                }
                std::mem::swap(&mut self.party[front_idx], &mut self.backline[back_idx]);
                self.master_skill_cd[act.skill] = eff.cooldown;
                self.total_skills_cast += 1;
                self.deck_cursor = 0;
                self.deal_hand();
            }
            _ => {}
        }
    }

    fn deal_damage_to_enemy(&mut self, enemy_idx: usize, dmg: i32) {
        let Some(wave) = self.quest.waves.get_mut(self.wave_idx) else {
            return;
        };
        let Some(en) = wave.get_mut(enemy_idx) else {
            return;
        };
        if en.hp <= 0 || dmg <= 0 {
            return;
        }
        self.last_execute_raw_dmg = self.last_execute_raw_dmg.saturating_add(dmg);
        en.hp = (en.hp - dmg).max(0);
        // Enemy Guts revival triggers on final-bar lethal hit.
        if en.hp == 0 && en.break_bars == 0 && en.guts_hp > 0 {
            en.hp = en.guts_hp.min(en.max_hp).max(1);
            en.guts_hp = 0;
        }
    }

    fn apply_np_command_buffs(&mut self, caster: usize, np: &NpEffect, oc: u8, pre: bool) {
        let level = self.party[caster].runtime.np_level.unwrap_or(1).clamp(1, 5) as usize;
        for effect in np.command_buffs.iter().filter(|effect| effect.pre == pre) {
            let value = effect.values[oc.clamp(1, 5) as usize - 1][level - 1];
            let mut buff = TimedBuff { turns_left: effect.turns, ..Default::default() };
            match effect.kind {
                NpCommandKind::Cards(colors) => {
                    for (i, enabled) in colors.into_iter().enumerate() {
                        if enabled {
                            buff.card_up[i] = value / 10;
                            buff.command_remainder[i] = (value % 10) as u8;
                        }
                    }
                }
                NpCommandKind::Critical => {
                    buff.crit_up = value / 10;
                    buff.command_remainder[3] = (value % 10) as u8;
                }
            }
            for (slot, ally) in self.party.iter_mut().enumerate() {
                let receives = match effect.target {
                    TargetMode::SelfOnly => slot == caster,
                    TargetMode::Party => true,
                    TargetMode::OtherAllies => slot != caster,
                    TargetMode::SingleAlly | TargetMode::Enemy => false,
                };
                if receives && ally.hp > 0 {
                    ally.buffs.push(buff);
                }
            }
        }
    }

    fn field_damage_mul(&self, class_id: u8) -> f64 {
        self.field_damage_bonus
            .filter(|bonus| bonus.applies_to(class_id))
            .map_or(1.0, |bonus| (1.0 + bonus.per_mille as f64 / 1000.0).max(0.001))
    }

    pub fn execute_cards(&mut self, keys: &str, initial_target: i32) {
        self.last_execute_raw_dmg = 0;
        let chosen: Vec<usize> = keys
            .chars()
            .take(3)
            .filter_map(|c| match c {
                '1'..='5' => Some((c as usize) - ('1' as usize)),
                '6'..='8' => Some(5 + (c as usize) - ('6' as usize)),
                _ => None,
            })
            .collect();
        if chosen.is_empty() {
            return;
        }

        let mut cur_target = if initial_target >= 0
            && self
                .current_enemies()
                .get(initial_target as usize)
                .is_some_and(SimEnemy::is_alive)
        {
            initial_target as usize
        } else {
            self.current_enemies()
                .iter()
                .position(SimEnemy::is_alive)
                .unwrap_or(0)
        };

        let colors: Vec<i32> = chosen
            .iter()
            .map(|&idx| {
                if idx < 5 {
                    self.hand_colors[idx]
                } else {
                    self.party[idx - 5].np_color() as i32
                }
            })
            .collect();
        let groups: Vec<usize> = chosen
            .iter()
            .map(|&idx| if idx < 5 { self.hand_groups[idx] } else { idx - 5 })
            .collect();

        let is_mighty =
            colors.len() == 3 && colors.contains(&0) && colors.contains(&1) && colors.contains(&2);
        let is_buster_chain = colors.len() == 3 && colors.iter().all(|&c| c == 2);
        let is_arts_chain = colors.len() == 3 && colors.iter().all(|&c| c == 0);
        let is_quick_chain = colors.len() == 3 && colors.iter().all(|&c| c == 1);
        let first_buster = is_mighty || colors.first() == Some(&2);
        let first_arts = is_mighty || colors.first() == Some(&0);
        let first_quick = is_mighty || colors.first() == Some(&1);

        let mut prev_servant: Option<usize> = None;
        let mut np_chain_count: u8 = 0;
        let mut wave_terminated = false;
        // Current turn's stars were already distributed into `hand_crit`; accumulate next turn's stars.
        let mut next_stars = 0i32;
        let mut drop_millis = 0i32;

        for (pos, &idx) in chosen.iter().enumerate() {
            if idx >= 5 {
                // In FGO, once all enemies in the wave are already dead, the wave ends immediately:
                // trailing NPs never fire, keep their NP gauge, and grant no post-NP charge/buffs.
                if !self.current_enemies().iter().any(SimEnemy::is_alive) {
                    wave_terminated = true;
                    break;
                }
                let s_idx = idx - 5;
                if self.party[s_idx].np < 100
                    || self.party[s_idx].hp <= 0
                    || self.party[s_idx].sleep_turns > 0
                    || self.party[s_idx].np_sealed_turns > 0
                {
                    continue;
                }
                // FGO Overcharge (OC): base 1..=3 from NP gauge + preceding NPs in chain + OC-up buffs (max 5).
                let base_oc = (self.party[s_idx].np / 100).clamp(1, 3) as u8;
                let oc_bonus = self.party[s_idx].total_oc_up();
                let oc_level = (base_oc + np_chain_count + oc_bonus).clamp(1, 5);
                let oc_steps = oc_level.saturating_sub(1) as i32;
                self.party[s_idx].consume_oc_up();
                np_chain_count = np_chain_count.saturating_add(1);
                self.total_nps_cast = self.total_nps_cast.saturating_add(1);
                self.party[s_idx].np = 0;
                self.party[s_idx].np_frac = 0;
                prev_servant = None;
                let active_np = self.party[s_idx].active_np();
                let np_type = self.party[s_idx].np_type();
                let np_col = self.party[s_idx].np_color();
                let np_eff = self.party[s_idx].np_effect();

                // Apply data-driven pre-damage / support NP buffs (extracted from Atlas Academy JSON).
                self.apply_np_command_buffs(s_idx, &np_eff, oc_level, true);
                let eff_atk_up = np_eff.atk_up + np_eff.atk_up_oc_step * oc_steps;
                if np_eff.atk_up_pre && eff_atk_up > 0 {
                    let b = TimedBuff {
                        atk_up: eff_atk_up,
                        turns_left: np_eff.buff_turns.max(1),
                        ..Default::default()
                    };
                    if np_eff.atk_up_party {
                        for s in &mut self.party {
                            if s.hp > 0 {
                                s.buffs.push(b);
                            }
                        }
                    } else {
                        self.party[s_idx].buffs.push(b);
                    }
                }
                let eff_np_dmg_up = np_eff.np_dmg_up + np_eff.np_dmg_up_oc_step * oc_steps;
                let eff_card_up = [
                    np_eff.card_up[0] + np_eff.card_up_oc_step[0] * oc_steps,
                    np_eff.card_up[1] + np_eff.card_up_oc_step[1] * oc_steps,
                    np_eff.card_up[2] + np_eff.card_up_oc_step[2] * oc_steps,
                ];
                let eff_pms = np_eff.powermods.map(|pm| PowerMod {
                    trait_mask: pm.trait_mask,
                    pct: if pm.pct > 0 {
                        pm.pct + np_eff.powermod_oc_step * oc_steps
                    } else {
                        0
                    },
                });
                let pre_np_dmg_up = if np_eff.np_dmg_up_pre { eff_np_dmg_up } else { 0 };
                let pre_card_up = if np_eff.card_up_pre { eff_card_up } else { [0, 0, 0] };
                let pre_pms = if np_eff.powermod_pre { eff_pms } else { [PowerMod::ZERO; 2] };
                let pre_np_gain = if np_eff.np_gain_up_pre && !np_eff.np_gain_up_party {
                    np_eff.np_gain_up
                } else {
                    0
                };
                if np_eff.np_gain_up_pre && np_eff.np_gain_up_party && np_eff.np_gain_up > 0 {
                    let g_b = TimedBuff {
                        np_gain_up: np_eff.np_gain_up,
                        turns_left: np_eff.buff_turns.max(1),
                        ..Default::default()
                    };
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.buffs.push(g_b);
                        }
                    }
                }
                if pre_np_dmg_up > 0
                    || pre_card_up != [0, 0, 0]
                    || pre_pms[0].pct > 0
                    || pre_pms[1].pct > 0
                    || pre_np_gain > 0
                {
                    self.party[s_idx].buffs.push(TimedBuff {
                        np_dmg_up: pre_np_dmg_up,
                        card_up: pre_card_up,
                        powermods: pre_pms,
                        np_gain_up: pre_np_gain,
                        turns_left: np_eff.buff_turns.max(1),
                        ..Default::default()
                    });
                }
                // Pre-damage enemy debuffs (e.g. U-Olga -20% all card resist before damage).
                let pre_def_down = if np_eff.enemy_def_down_pre { np_eff.enemy_def_down } else { 0 };
                let pre_res_down = if np_eff.enemy_card_res_down_pre {
                    np_eff.enemy_card_res_down
                } else {
                    [0, 0, 0]
                };
                if pre_def_down > 0 || pre_res_down != [0, 0, 0] || np_eff.applies_enemy_debuff_pre {
                    let dur = np_eff.buff_turns.max(1);
                    if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                        if np_type == 1 {
                            for en in wave.iter_mut().filter(|e| e.is_alive()) {
                                if pre_def_down > 0 || pre_res_down != [0, 0, 0] {
                                    en.debuffs.push(EnemyDebuff {
                                        def_down: pre_def_down,
                                        card_res_down: pre_res_down,
                                        turns_left: dur,
                                    });
                                }
                                if np_eff.applies_enemy_debuff_pre {
                                    en.debuffed_turns = en.debuffed_turns.max(dur.max(3));
                                }
                            }
                        } else if let Some(en) = wave.get_mut(cur_target).filter(|e| e.is_alive()) {
                            if pre_def_down > 0 || pre_res_down != [0, 0, 0] {
                                en.debuffs.push(EnemyDebuff {
                                    def_down: pre_def_down,
                                    card_res_down: pre_res_down,
                                    turns_left: dur,
                                });
                            }
                            if np_eff.applies_enemy_debuff_pre {
                                en.debuffed_turns = en.debuffed_turns.max(dur.max(3));
                            }
                        }
                    }
                }
                if np_eff.solemn_defense {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.solemn_def_turns = s.solemn_def_turns.max(3);
                            s.solemn_def_hits = s.solemn_def_hits.max(oc_level);
                        }
                    }
                }
                if np_eff.party_invul_turns > 0 {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.invul_turns = s.invul_turns.max(np_eff.party_invul_turns);
                        }
                    }
                }
                if np_eff.party_np_per_turn > 0 || np_eff.party_hp_per_turn > 0 {
                    let regen_b = TimedBuff {
                        np_per_turn: np_eff.party_np_per_turn,
                        hp_per_turn: np_eff.party_hp_per_turn,
                        turns_left: np_eff.regen_turns.max(1),
                        ..Default::default()
                    };
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.buffs.push(regen_b);
                        }
                    }
                }
                if np_eff.star_per_turn > 0 {
                    let st = np_eff.star_per_turn + np_eff.star_per_turn_oc_step * oc_steps;
                    self.party[s_idx].buffs.push(TimedBuff {
                        star_per_turn: st,
                        turns_left: np_eff.regen_turns.max(1),
                        ..Default::default()
                    });
                }
                if np_eff.star_gain > 0 {
                    next_stars += np_eff.star_gain;
                }

                if np_type != 2 {
                let s = &self.party[s_idx];
                let atk_class = s.class_id();
                let atk_attr = s.attribute();
                let col_mod = [1.0, 0.8, 1.5][np_col.min(2)];
                let s_atk_up = s.total_atk_up();
                let s_card_up = s.card_up_per_mille(np_col);
                let s_np_dmg_up = s.total_np_dmg_up();
                let s_np_dmg_boost = s.total_np_dmg_boost();
                let eff_np_dmg_up_total =
                    (s_np_dmg_up as f64) * (1.0 + (s_np_dmg_boost as f64) / 100.0);
                let s_np_gain_mul = 1.0 + (s.total_np_gain_up() as f64) / 100.0;
                let base_pre_brackets = 0.23
                    * s.atk_effective()
                    * s.np_mul_scaled()
                    * col_mod
                    * class_atk_bonus(atk_class)
                    * self.np_dmg_scales[s_idx];

                let mut hits_alive = 0usize;
                let mut total_np_refund = 0.0_f64;
                let np_hits: &[u8] = active_np.map_or(&[100], |n| n.np_hits);
                let np_rate_pct = active_np.map_or(0.0, |n| n.np_gain_np as f64 / 100.0);
                let np_card_np_mod = [3.0, 1.0, 0.0][np_col.min(2)];
                let flat_dmg = s.flat_dmg();
                let np_pierce_invul = np_eff.pierce_invul || s.has_pierce_invul();
                let np_sure_hit = np_pierce_invul || np_eff.sure_hit || s.has_sure_hit();

                let target_indices: Vec<usize> = if np_type == 1 {
                    (0..self.current_enemies().len())
                        .filter(|&e| self.current_enemies()[e].is_alive())
                        .collect()
                } else {
                    if !self
                        .current_enemies()
                        .get(cur_target)
                        .is_some_and(SimEnemy::is_alive)
                    {
                        if let Some(nt) = self.current_enemies().iter().position(SimEnemy::is_alive)
                        {
                            cur_target = nt;
                        }
                    }
                    if self
                        .current_enemies()
                        .get(cur_target)
                        .is_some_and(SimEnemy::is_alive)
                    {
                        vec![cur_target]
                    } else {
                        Vec::new()
                    }
                };

                for e in target_indices {
                    let (
                        hp_before,
                        def_class,
                        def_attr,
                        def_traits,
                        np_res_mul,
                        en_def_up,
                        en_def_down,
                        en_card_res_down,
                        en_td_mod,
                        blocked,
                    ) = {
                        let en = &self.current_enemies()[e];
                        let blocked = (en.invul_turns > 0 && !np_pierce_invul)
                            || (en.evade_turns > 0 && !np_sure_hit);
                        (
                            en.hp,
                            en.class_id,
                            en.attribute,
                            en.effective_traits(),
                            en.np_damage_mul(),
                            if np_eff.pierce_def { 0 } else { en.active_def_up() },
                            en.total_def_down(),
                            en.total_card_res_down(np_col),
                            en.np_gain_class_mod(),
                            blocked,
                        )
                    };
                    if blocked {
                        continue;
                    }
                    let roll = self.damage_roll_mul();
                    let attr_mul = attribute_advantage_mul(atk_attr, def_attr);
                    let atk_mul =
                        (1.0 + (s_atk_up + en_def_down - en_def_up) as f64 / 100.0).max(0.05);
                    let card_mul =
                        (1.0 + (s_card_up + 10 * en_card_res_down) as f64 / 1000.0).max(0.1);
                    let powermod = self.party[s_idx].total_powermod(def_traits);
                    let power_mul =
                        (1.0 + (eff_np_dmg_up_total + powermod as f64) / 100.0).max(0.1);
                    let se_mul = self.party[s_idx].np_super_effective_mul_oc(def_traits, oc_level);
                    let dmg = ((base_pre_brackets
                        * class_affinity(atk_class, def_class)
                        * attr_mul
                        * atk_mul
                        * card_mul
                        * power_mul
                        * se_mul
                        * self.field_damage_mul(atk_class)
                        * roll
                        + flat_dmg as f64)
                        * np_res_mul) as i32;
                    let hits = Hits::new(hp_before, dmg, np_hits);
                    if dmg > 0 {
                        hits_alive += 1;
                        drop_millis += hits.drops(&self.party[s_idx], np_col, 0, card_mul, false, 0.0);
                    }
                    self.deal_damage_to_enemy(e, dmg);
                    if np_card_np_mod > 0.0 {
                        if np_rate_pct > 0.0 {
                            total_np_refund += compute_per_hit_np_gain(
                                hits,
                                np_rate_pct,
                                np_card_np_mod,
                                0.0,
                                card_mul,
                                s_np_gain_mul,
                                en_td_mod,
                                1.0,
                            );
                        } else {
                            let fallback = if np_col == 0 { 14.0 } else { 7.0 };
                            total_np_refund += fallback * card_mul * s_np_gain_mul;
                        }
                    }
                }

                // Arts / Quick NP refund & NP crit-star drop.
                if hits_alive > 0 {
                    if total_np_refund > 0.0 {
                        self.party[s_idx]
                            .add_np_exact((total_np_refund * self.np_refund_scales[s_idx]).min(300.0));
                    }
                    let on_np_atk = self.party[s_idx].total_on_np_attack_charge(np_col);
                    if on_np_atk > 0 {
                        self.party[s_idx].add_np(on_np_atk);
                    }
                    if self.party[s_idx].on_attack_stack_turns > 0 {
                        self.party[s_idx].attack_stacks =
                            (self.party[s_idx].attack_stacks + 1).min(3);
                    }
                }
                }
                // Post-NP flat NP refund/battery (e.g. Tezcatlipoca +10% party, Artoria/C.I.E.L/Phantasmoon +20% self).
                self.apply_np_command_buffs(s_idx, &np_eff, oc_level, false);
                if np_eff.self_np_charge > 0 {
                    self.party[s_idx].add_np(np_eff.self_np_charge);
                }
                if np_eff.party_np_charge > 0 {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.add_np(np_eff.party_np_charge);
                        }
                    }
                }
                if np_eff.other_ally_np_charge > 0 {
                    for (j, s) in self.party.iter_mut().enumerate() {
                        if j != s_idx && s.hp > 0 {
                            s.add_np(np_eff.other_ally_np_charge);
                        }
                    }
                }
                if np_eff.cond_party_np_charge > 0 && np_eff.cond_trait_mask != 0 {
                    let chg = np_eff.cond_party_np_charge + np_eff.cond_party_np_oc_step * oc_steps;
                    for (j, s) in self.party.iter_mut().enumerate() {
                        if (!np_eff.cond_party_np_other_only || j != s_idx)
                            && s.hp > 0
                            && (s.effective_traits() & np_eff.cond_trait_mask) != 0
                        {
                            s.add_np(chg);
                        }
                    }
                }
                // Post-damage / support NP debuffs / buffs / OC / CD reduce / sacrifice / retreat.
                if !np_eff.atk_up_pre && eff_atk_up > 0 {
                    let b = TimedBuff {
                        atk_up: eff_atk_up,
                        turns_left: np_eff.buff_turns.max(1),
                        ..Default::default()
                    };
                    if np_eff.atk_up_party {
                        for s in &mut self.party {
                            if s.hp > 0 {
                                s.buffs.push(b);
                            }
                        }
                    } else {
                        self.party[s_idx].buffs.push(b);
                    }
                }
                let post_np_dmg_up = if !np_eff.np_dmg_up_pre { eff_np_dmg_up } else { 0 };
                let post_card_up = if !np_eff.card_up_pre { eff_card_up } else { [0, 0, 0] };
                let post_pms = if !np_eff.powermod_pre { eff_pms } else { [PowerMod::ZERO; 2] };
                if post_np_dmg_up > 0
                    || post_card_up != [0, 0, 0]
                    || post_pms[0].pct > 0
                    || post_pms[1].pct > 0
                {
                    self.party[s_idx].buffs.push(TimedBuff {
                        np_dmg_up: post_np_dmg_up,
                        card_up: post_card_up,
                        powermods: post_pms,
                        turns_left: np_eff.buff_turns.max(1),
                        ..Default::default()
                    });
                }
                if !np_eff.np_gain_up_pre && np_eff.np_gain_up > 0 {
                    let g_b = TimedBuff {
                        np_gain_up: np_eff.np_gain_up,
                        turns_left: np_eff.buff_turns.max(1),
                        ..Default::default()
                    };
                    if np_eff.np_gain_up_party {
                        for s in &mut self.party {
                            if s.hp > 0 {
                                s.buffs.push(g_b);
                            }
                        }
                    } else {
                        self.party[s_idx].buffs.push(g_b);
                    }
                }
                let post_def = if !np_eff.enemy_def_down_pre { np_eff.enemy_def_down } else { 0 };
                let post_res = if !np_eff.enemy_card_res_down_pre {
                    np_eff.enemy_card_res_down
                } else {
                    [0, 0, 0]
                };
                if post_def > 0 || post_res != [0, 0, 0] || np_eff.applies_enemy_debuff {
                    let dur = np_eff.buff_turns.max(1);
                    if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                        for en in wave.iter_mut().filter(|e| e.is_alive()) {
                            if post_def > 0 || post_res != [0, 0, 0] {
                                en.debuffs.push(EnemyDebuff {
                                    def_down: post_def,
                                    card_res_down: post_res,
                                    turns_left: dur,
                                });
                            }
                            if np_eff.applies_enemy_debuff {
                                en.debuffed_turns = en.debuffed_turns.max(dur.max(3));
                            }
                        }
                    }
                }
                if np_eff.oc_up > 0 {
                    let oc_b = TimedBuff {
                        oc_up: np_eff.oc_up,
                        turns_left: np_eff.buff_turns.max(3),
                        ..Default::default()
                    };
                    if np_eff.oc_up_party {
                        for s in &mut self.party {
                            if s.hp > 0 {
                                s.buffs.push(oc_b);
                            }
                        }
                    } else {
                        self.party[s_idx].buffs.push(oc_b);
                    }
                }
                if np_eff.cd_reduce > 0 {
                    if np_eff.cd_reduce_party {
                        for s in &mut self.party {
                            if s.hp > 0 {
                                for cd in &mut s.skill_cd {
                                    *cd = cd.saturating_sub(np_eff.cd_reduce);
                                }
                            }
                        }
                    } else {
                        for cd in &mut self.party[s_idx].skill_cd {
                            *cd = cd.saturating_sub(np_eff.cd_reduce);
                        }
                    }
                }
                if np_eff.transforms_form {
                    let cur = self.party[s_idx].runtime.skill_form;
                    self.party[s_idx].runtime.skill_form = if cur == 0 { 1 } else { 0 };
                }
                if np_eff.self_sacrifice {
                    self.party[s_idx].hp = 0;
                    self.trigger_on_death_ce(s_idx);
                } else if np_eff.ally_sacrifice {
                    // Chen Gong sacrifices the leftmost living ally != caster.
                    if let Some(victim) = (0..3).find(|&j| j != s_idx && self.party[j].hp > 0) {
                        self.party[victim].hp = 0;
                        self.trigger_on_death_ce(victim);
                    }
                } else if np_eff.retreat_to_back {
                    self.vacate_to_backline(s_idx);
                }
                continue;
            }

            let srv = self.hand_groups[idx];
            if self.party[srv].hp <= 0 || self.party[srv].sleep_turns > 0 {
                continue;
            }
            // Exact FGO corpse-locking vs target-switching rule.
            let target_dead = !self
                .current_enemies()
                .get(cur_target)
                .is_some_and(SimEnemy::is_alive);
            let mut corpse_locked = false;
            if target_dead {
                if prev_servant != Some(srv) {
                    if let Some(nt) = self.current_enemies().iter().position(SimEnemy::is_alive) {
                        cur_target = nt;
                    } else {
                        // In FGO, after an NP or a different servant wipes the last living enemy,
                        // the wave terminates immediately: trailing facecards never execute
                        // (0 overkill NP, 0 stars, and no Extra attack).
                        wave_terminated = true;
                        break;
                    }
                } else {
                    corpse_locked = true;
                }
            }
            prev_servant = Some(srv);

            let col = self.hand_colors[idx].clamp(0, 2) as usize;
            let pos_mul = [1.0, 1.2, 1.4][pos.min(2)];
            let col_atk = [1.0, 0.8, 1.5][col];
            let roll = self.damage_roll_mul();
            let s = &self.party[srv];
            let atk_class = s.class_id();
            let atk_attr = s.attribute();
            let card_pierce_invul = s.has_pierce_invul();
            let card_sure_hit = s.has_sure_hit();
            let (hp_before, def_class, def_attr, def_traits, en_def_up, en_def_down, en_res_down, en_td_mod, blocked) =
                self.current_enemies()
                    .get(cur_target)
                    .map_or((0, 0, 0, 0, 0, 0, 0, 1.0, false), |e| {
                        let b = (e.invul_turns > 0 && !card_pierce_invul)
                            || (e.evade_turns > 0 && !card_sure_hit);
                        (
                            e.hp,
                            e.class_id,
                            e.attribute,
                            e.effective_traits(),
                            e.active_def_up(),
                            e.total_def_down(),
                            e.total_card_res_down(col),
                            e.np_gain_class_mod(),
                            b,
                        )
                    });
            let attr_mul = attribute_advantage_mul(atk_attr, def_attr);
            let atk_mul =
                (1.0 + (s.total_atk_up() + en_def_down - en_def_up) as f64 / 100.0).max(0.05);
            let card_mul = (1.0 + (s.card_up_per_mille(col) + 10 * en_res_down) as f64 / 1000.0).max(0.1);
            let powermod = s.total_powermod(def_traits) as f64 / 100.0;
            let crit_up = s.crit_up_per_mille() as f64 / 1000.0;
            let crit_rate = face_card_crit_rate(self.hand_crit[idx], first_quick);
            // Exact FGO crit + powermod expectation: (1-p)*(1+pm) + p*2*(1+pm+crit_up).
            let crit_power_mul =
                (1.0 - crit_rate) * (1.0 + powermod) + crit_rate * 2.0 * (1.0 + powermod + crit_up);
            let first_add = if first_buster { 0.5 } else { 0.0 };
            let buster_chain_bonus = if is_buster_chain && col == 2 {
                0.2 * s.atk_effective()
            } else {
                0.0
            };
            let dmg = if blocked {
                0
            } else {
                (0.23
                    * s.atk_effective()
                    * class_atk_bonus(atk_class)
                    * class_affinity(atk_class, def_class)
                    * attr_mul
                    * roll
                    * (pos_mul * col_atk * card_mul + first_add)
                    * atk_mul
                    * crit_power_mul
                    * self.field_damage_mul(atk_class)
                    * self.facecard_dmg_scales[srv]
                    + buster_chain_bonus) as i32
                    + s.flat_dmg()
            };

            let np_gain_mul = 1.0 + (s.total_np_gain_up() as f64) / 100.0;
            let on_card_bonus = s.total_on_card_np_charge(col);
            let profile = find_exact_profile(s.id);
            let weights = profile.map_or(&[100][..], |p| p.hit_weights[col]);
            let hits = Hits::new(if corpse_locked { 0 } else { hp_before }, dmg, weights);
            if !blocked {
                drop_millis += hits.drops(s, col, pos, card_mul, first_quick, crit_rate);
            }
            // NiceCard.adjustTdGauge has its own position progression, independent of damage.
            let card_np_mod = [3.0, 1.0, 0.0][col] * [1.0, 1.5, 2.0][pos];
            let np_gain = if blocked {
                0.0
            } else if let Some(prof) = profile.filter(|p| p.np_gain_atk[col] > 0) {
                let np_rate_pct = prof.np_gain_atk[col] as f64 / 100.0;
                let first_arts_add = if first_arts { 1.0 } else { 0.0 };
                let crit_np_mul = 1.0 + crit_rate;
                compute_per_hit_np_gain(
                    hits,
                    np_rate_pct,
                    card_np_mod,
                    first_arts_add,
                    card_mul,
                    np_gain_mul,
                    en_td_mod,
                    crit_np_mul,
                )
            } else {
                (card_np_mod + if first_arts { 1.0 } else { 0.0 })
                    * 4.5
                    * card_mul
                    * np_gain_mul
            };

            if !corpse_locked && !blocked {
                self.deal_damage_to_enemy(cur_target, dmg);
            }
            if np_gain > 0.0 {
                self.party[srv].add_np_exact(np_gain);
            }
            if !blocked && on_card_bonus > 0 {
                self.party[srv].add_np(on_card_bonus);
            }
            if !blocked && self.party[srv].on_attack_stack_turns > 0 {
                self.party[srv].attack_stacks = (self.party[srv].attack_stacks + 1).min(3);
            }
        }

        // Brave Chain Extra attack:
        // - Skipped when the wave already terminated early or when Card 3 was an NP that wiped
        //   the final living enemy (no Extra animation and no Extra star drop in FGO).
        // - Servants with `extra_aoe` (e.g. U-Olga Marie passive "额外攻击全体攻击化") strike
        //   ALL living enemies independently (0.5x per target when >=2 alive, 1.0x when 1 alive).
        // - Normal servants retarget only if Card 3 was an NP (`prev_servant.is_none()`);
        //   after a normal Card 3 kill, Extra corpse-locks onto the dead target.
        let skip_extra_after_wipe = wave_terminated
            || (prev_servant.is_none() && !self.current_enemies().iter().any(SimEnemy::is_alive));
        if !skip_extra_after_wipe
            && groups.len() == 3
            && groups[0] == groups[1]
            && groups[1] == groups[2]
        {
            let srv = groups[0];
            if self.party[srv].hp > 0 && self.party[srv].sleep_turns == 0 {
                let extra_mul = if is_buster_chain || is_arts_chain || is_quick_chain {
                    3.5
                } else {
                    2.0
                };
                let s = &self.party[srv];
                let is_extra_aoe = s.extra_aoe();
                let atk_class = s.class_id();
                let atk_attr = s.attribute();
                let extra_pierce_invul = s.has_pierce_invul();
                let extra_sure_hit = s.has_sure_hit();
                let atk_effective = s.atk_effective();
                let s_atk_up = s.total_atk_up();
                let extra_buff_mul = 1.0 + (s.total_extra_up() as f64) / 100.0;
                let s_np_gain_mul = 1.0 + (s.total_np_gain_up() as f64) / 100.0;
                let first_add = if first_buster { 0.5 } else { 0.0 };
                let flat_dmg = s.flat_dmg();
                let base_extra = 0.23
                    * atk_effective
                    * class_atk_bonus(atk_class)
                    * (1.0 + first_add)
                    * extra_mul
                    * extra_buff_mul
                    * self.field_damage_mul(atk_class)
                    * self.facecard_dmg_scales[srv];
                let extra_profile = find_exact_profile(s.id);
                let extra_weights = extra_profile.map_or(&[100][..], |p| p.hit_weights[3]);
                let extra_rate = extra_profile.map_or(0., |p| p.np_gain_atk[3] as f64 / 100.);
                let first_arts_add = if first_arts { 1.0 } else { 0.0 };
                let mut extra_np_total = 0.0_f64;

                if is_extra_aoe {
                    let count = self.current_enemies().len();
                    let living = self
                        .current_enemies()
                        .iter()
                        .filter(|e| e.is_alive())
                        .count();
                    if living > 0 {
                        let aoe_scale = if living > 1 { 0.5 } else { 1.0 };
                        for e in 0..count {
                            if self.current_enemies()[e].is_alive() {
                                let roll = self.damage_roll_mul();
                                let (hp_before, def_class, def_attr, def_traits, en_def_up, en_def_down, en_td_mod, blocked) = {
                                    let en = &self.current_enemies()[e];
                                    let b = (en.invul_turns > 0 && !extra_pierce_invul)
                                        || (en.evade_turns > 0 && !extra_sure_hit);
                                    (
                                        en.hp,
                                        en.class_id,
                                        en.attribute,
                                        en.effective_traits(),
                                        en.active_def_up(),
                                        en.total_def_down(),
                                        en.np_gain_class_mod(),
                                        b,
                                    )
                                };
                                if blocked {
                                    continue;
                                }
                                let attr_mul = attribute_advantage_mul(atk_attr, def_attr);
                                let atk_mul = (1.0 + (s_atk_up + en_def_down - en_def_up) as f64 / 100.0).max(0.05);
                                let pm_mul = 1.0 + self.party[srv].total_powermod(def_traits) as f64 / 100.0;
                                let dmg = (base_extra
                                    * aoe_scale
                                    * class_affinity(atk_class, def_class)
                                    * attr_mul
                                    * atk_mul
                                    * pm_mul
                                    * roll)
                                    as i32
                                    + flat_dmg;
                                self.deal_damage_to_enemy(e, dmg);
                                let hits = Hits::new(hp_before, dmg, extra_weights);
                                drop_millis += hits.drops(&self.party[srv], 3, 0, 1.0, first_quick, 0.);
                                extra_np_total += compute_per_hit_np_gain(
                                    hits, extra_rate, 1.0, first_arts_add, 1.0, s_np_gain_mul, en_td_mod, 1.0,
                                );
                            }
                        }
                    }
                } else {
                    if prev_servant.is_none()
                        && !self
                            .current_enemies()
                            .get(cur_target)
                            .is_some_and(SimEnemy::is_alive)
                    {
                        if let Some(nt) = self.current_enemies().iter().position(SimEnemy::is_alive)
                        {
                            cur_target = nt;
                        }
                    }
                    let target_info = self
                        .current_enemies()
                        .get(cur_target)
                        .filter(|e| e.is_alive())
                        .map(|e| {
                            let b = (e.invul_turns > 0 && !extra_pierce_invul)
                                || (e.evade_turns > 0 && !extra_sure_hit);
                            (
                                e.hp,
                                e.class_id,
                                e.attribute,
                                e.effective_traits(),
                                e.active_def_up(),
                                e.total_def_down(),
                                e.np_gain_class_mod(),
                                b,
                            )
                        });
                    if let Some((hp_before, def_class, def_attr, def_traits, en_def_up, en_def_down, en_td_mod, blocked)) = target_info {
                        if !blocked {
                            let roll = self.damage_roll_mul();
                            let attr_mul = attribute_advantage_mul(atk_attr, def_attr);
                            let atk_mul = (1.0 + (s_atk_up + en_def_down - en_def_up) as f64 / 100.0).max(0.05);
                            let pm_mul = 1.0 + self.party[srv].total_powermod(def_traits) as f64 / 100.0;
                            let dmg = (base_extra
                                * class_affinity(atk_class, def_class)
                                * attr_mul
                                * atk_mul
                                * pm_mul
                                * roll) as i32
                                + flat_dmg;
                            self.deal_damage_to_enemy(cur_target, dmg);
                            let hits = Hits::new(hp_before, dmg, extra_weights);
                            drop_millis += hits.drops(&self.party[srv], 3, 0, 1.0, first_quick, 0.);
                            extra_np_total += compute_per_hit_np_gain(
                                hits, extra_rate, 1.0, first_arts_add, 1.0, s_np_gain_mul, en_td_mod, 1.0,
                            );
                        }
                    }
                }
                if extra_np_total > 0.0 {
                    self.party[srv].add_np_exact(extra_np_total);
                }
            }
        }
        if is_arts_chain {
            let mut credited = [false; 3];
            for &g in &groups {
                if g < 3 && !credited[g] {
                    credited[g] = true;
                    self.party[g].add_np(20);
                }
            }
        }
        if is_quick_chain {
            next_stars += 20;
        }
        next_stars += self
            .party
            .iter()
            .filter(|s| s.hp > 0 && s.sleep_turns == 0)
            .map(SimServant::star_per_turn)
            .sum::<i32>();
        self.stars = (next_stars + (drop_millis + 500) / 1000).clamp(0, 99);
    }

    pub fn finish_turn_phase(&mut self) {
        // Process Break Bars & structured Break Triggers on enemies whose current bar hit 0 HP.
        let mut party_np_drain = 0i32;
        let mut party_buff_clear = false;
        let mut party_buff_clear_count = 0u8;
        let mut deferred_pierce_nuke: Vec<usize> = Vec::new();
        if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
            for (e_idx, en) in wave.iter_mut().enumerate() {
                if en.hp == 0 && en.break_bars > 0 {
                    en.break_bars -= 1;
                    let next_hp = if !en.bar_hps.is_empty() {
                        en.bar_hps.remove(0).max(1)
                    } else {
                        en.max_hp
                    };
                    en.max_hp = next_hp;
                    en.hp = next_hp;
                    if !en.break_triggers.is_empty() {
                        let triggers = en.break_triggers.remove(0);
                        for tr in triggers {
                            match tr {
                                BreakTrigger::ChargeNpMax => {
                                    en.np = en.np_max;
                                }
                                BreakTrigger::NpResist { pct, turns } => {
                                    en.np_resist_pct = pct.min(100);
                                    en.np_resist_turns = turns;
                                }
                                BreakTrigger::PierceNukeNextTurn => {
                                    deferred_pierce_nuke.push(e_idx);
                                }
                                BreakTrigger::PierceNukeThisTurn => {
                                    en.pierce_nuke_this_turn = true;
                                }
                                BreakTrigger::AtkUp { pct, turns } => {
                                    en.atk_up_pct = en.atk_up_pct.max(pct);
                                    en.atk_up_turns = en.atk_up_turns.max(turns);
                                }
                                BreakTrigger::DefUp { pct, turns } => {
                                    en.def_up_pct = en.def_up_pct.max(pct);
                                    en.def_up_turns = en.def_up_turns.max(turns);
                                }
                                BreakTrigger::CleanseSelf => {
                                    en.stunned_turns = 0;
                                    en.np_sealed_turns = 0;
                                }
                                BreakTrigger::PartyNpDrain { amount } => {
                                    party_np_drain += amount.max(0);
                                }
                                BreakTrigger::PartyBuffClear => {
                                    party_buff_clear = true;
                                }
                                BreakTrigger::PartyBuffClearCount { count } => {
                                    party_buff_clear_count = party_buff_clear_count.max(count);
                                }
                            }
                        }
                    }
                }
            }
        }
        if party_np_drain > 0 || party_buff_clear || party_buff_clear_count > 0 {
            for s in &mut self.party {
                if s.hp > 0 && s.id != 0 {
                    if party_np_drain > 0 {
                        s.np = (s.np - party_np_drain).max(0);
                    }
                    if party_buff_clear {
                        s.clear_buffs(None);
                    } else if party_buff_clear_count > 0 {
                        s.clear_buffs(Some(party_buff_clear_count));
                    }
                }
            }
        }

        // Spawn reinforcements into vacated enemy slots if this wave still has reserves.
        if let (Some(wave), Some(reserves)) = (
            self.quest.waves.get_mut(self.wave_idx),
            self.wave_reserves.get_mut(self.wave_idx),
        ) {
            if !reserves.is_empty() {
                for en in wave.iter_mut() {
                    if !en.is_alive() {
                        if let Some(next_en) = reserves.pop() {
                            *en = next_en;
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        // Advance wave if all enemies in current wave are dead; otherwise enemies act.
        if self.current_enemies().iter().all(|e| !e.is_alive()) {
            self.wave_idx += 1;
        } else {
            let mut pre_attack_party_buff_clear = 0u8;
            // Tuple: (enemy_class, raw_dmg, is_aoe, pierce_invuln, pre_buff_clear)
            let enemy_attacks: Vec<(u8, i32, bool, bool, bool)> = self
                .quest
                .waves
                .get_mut(self.wave_idx)
                .map(|wave| {
                    wave.iter_mut()
                        .filter(|e| e.is_alive())
                        .filter_map(|en| {
                            let atk_mul = en.atk_damage_mul();
                            en.np_resist_turns = en.np_resist_turns.saturating_sub(1);
                            en.atk_up_turns = en.atk_up_turns.saturating_sub(1);
                            if en.atk_up_turns == 0 {
                                en.atk_up_pct = 0;
                            }
                            en.def_up_turns = en.def_up_turns.saturating_sub(1);
                            if en.def_up_turns == 0 {
                                en.def_up_pct = 0;
                            }
                            en.invul_turns = en.invul_turns.saturating_sub(1);
                            en.evade_turns = en.evade_turns.saturating_sub(1);
                            en.tick_debuffs();
                            if en.stunned_turns > 0 {
                                en.stunned_turns -= 1;
                                en.t1_pre_attack_buff_clear = 0;
                                return None;
                            }
                            if en.t1_pre_attack_buff_clear > 0 {
                                pre_attack_party_buff_clear =
                                    pre_attack_party_buff_clear.max(en.t1_pre_attack_buff_clear);
                                en.t1_pre_attack_buff_clear = 0;
                            }
                            if en.pierce_nuke_this_turn {
                                en.pierce_nuke_this_turn = false;
                                if en.np_sealed_turns > 0 {
                                    en.np_sealed_turns -= 1;
                                    let dmg = (((en.max_hp / 55).clamp(900, 2_800)) as f64 * atk_mul) as i32;
                                    return Some((en.class_id, dmg, false, false, false));
                                }
                                en.np = 0;
                                return Some((en.class_id, 35_000, true, true, en.np_pre_buff_clear));
                            }
                            let is_np = if en.np_sealed_turns > 0 {
                                en.np_sealed_turns -= 1;
                                false
                            } else {
                                en.np += 1;
                                let fire = en.np_max > 0 && en.np >= en.np_max;
                                if fire {
                                    en.np = 0;
                                }
                                fire
                            };
                            // Raw quest ATK is retained for calibration, but is not itself
                            // damage. Keep the old estimate until the attack multiplier
                            // (including the chosen move) is known.
                            let base_dmg = if is_np {
                                (en.max_hp / 18).clamp(3_200, 9_500)
                            } else {
                                (en.max_hp / 55).clamp(900, 2_800)
                            };
                            let dmg = ((base_dmg as f64) * atk_mul) as i32;
                            Some((
                                en.class_id,
                                dmg,
                                is_np && en.np_is_aoe,
                                false,
                                is_np && en.np_pre_buff_clear,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();

            if pre_attack_party_buff_clear > 0 {
                for slot in 0..3 {
                    if self.party[slot].hp > 0 && self.party[slot].id != 0 {
                        self.party[slot].clear_buffs(Some(pre_attack_party_buff_clear));
                    }
                }
            }

            for (en_class, dmg, is_aoe, pierce_invuln, pre_buff_clear) in enemy_attacks {
                if is_aoe {
                    for slot in 0..3 {
                        if self.party[slot].hp > 0 && self.party[slot].id != 0 {
                            if pre_buff_clear {
                                self.party[slot].clear_buffs(None);
                            }
                            self.party[slot].take_enemy_damage_ex(dmg, en_class, pierce_invuln);
                            if self.party[slot].hp == 0 {
                                self.trigger_on_death_ce(slot);
                            }
                        }
                    }
                } else {
                    let target_slot = if let Some(taunt_i) = self
                        .party
                        .iter()
                        .position(|s| s.hp > 0 && s.id != 0 && s.taunt_turns > 0)
                    {
                        Some(taunt_i)
                    } else {
                        let alive: Vec<usize> = (0..3)
                            .filter(|&i| self.party[i].hp > 0 && self.party[i].id != 0)
                            .collect();
                        if alive.is_empty() {
                            None
                        } else {
                            let pick = (self.next_rand() as usize) % alive.len();
                            Some(alive[pick])
                        }
                    };
                    if let Some(slot) = target_slot {
                        if pre_buff_clear {
                            self.party[slot].clear_buffs(None);
                        }
                        self.party[slot].take_enemy_damage_ex(dmg, en_class, pierce_invuln);
                        if self.party[slot].hp == 0 {
                            self.trigger_on_death_ce(slot);
                        }
                    }
                }
            }
        }

        // End-of-turn ally NP drain (e.g. Caren S1 drains 10% NP from each living ally -> self).
        for slot in 0..3 {
            if self.party[slot].hp > 0
                && self.party[slot].sleep_turns == 0
                && self.party[slot].np_drain_allies_turns > 0
                && self.party[slot].np_drain_allies_per_turn > 0
            {
                let amt = self.party[slot].np_drain_allies_per_turn;
                let mut gained = 0i32;
                for j in 0..3 {
                    if j != slot && self.party[j].id != 0 && self.party[j].hp > 0 {
                        let taken = self.party[j].np.min(amt);
                        if taken > 0 {
                            self.party[j].np -= taken;
                            gained += amt;
                        }
                    }
                }
                if gained > 0 {
                    self.party[slot].add_np(gained);
                }
            }
        }

        // End-of-turn NP regen + cooldown & independent buff countdowns (frontline only; backline stays frozen).
        let mut sacrificed_slots = [false; 3];
        for slot in 0..3 {
            sacrificed_slots[slot] = self.party[slot].tick_end_of_turn();
        }
        for slot in 0..3 {
            if sacrificed_slots[slot] {
                self.trigger_on_death_ce(slot);
            }
        }
        for cd in &mut self.master_skill_cd {
            *cd = cd.saturating_sub(1);
        }
        for slot in 0..3 {
            if self.party[slot].pending_retreat {
                self.party[slot].pending_retreat = false;
                self.vacate_to_backline(slot);
            }
        }
        if !deferred_pierce_nuke.is_empty() {
            if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                for e_idx in deferred_pierce_nuke {
                    if let Some(en) = wave.get_mut(e_idx) {
                        if en.is_alive() {
                            en.pierce_nuke_this_turn = true;
                        }
                    }
                }
            }
        }
        self.sub_in_from_backline();

        if !self.is_cleared() {
            self.deal_hand();
        }
    }

    pub fn step_turn_with_actions(&mut self, actions: Vec<SkillAction>, keys: &str, target: i32) {
        if self.is_cleared() || self.is_defeated() {
            return;
        }
        self.turn += 1;
        for act in actions {
            self.apply_skill_action(act);
        }
        self.execute_cards(keys, target);
        self.finish_turn_phase();
    }

    pub fn step_turn(&mut self, policy: &mut dyn BattlePolicy) {
        if self.is_cleared() || self.is_defeated() {
            return;
        }
        self.turn += 1;
        policy.begin_turn(self, self.turn);
        let actions = policy.skill_actions(self);
        for act in actions {
            let before = self.total_skills_cast;
            self.apply_skill_action(act);
            if self.total_skills_cast > before {
                policy.skill_confirmed(act);
            }
        }
        let keys = policy.select_cards(self);
        let target = policy.target();
        policy.cards_dispatched(self, &keys, target);
        self.execute_cards(&keys, target);
        self.finish_turn_phase();
    }
}

pub fn run_episode(
    env: &mut BattleSimEnv,
    policy: &mut dyn BattlePolicy,
    max_turns: u32,
) -> SimResult {
    policy.reset();
    while !env.is_cleared() && !env.is_defeated() && env.turn < max_turns {
        env.step_turn(policy);
    }
    SimResult {
        cleared: env.is_cleared(),
        turns: env.turn,
        total_skills_cast: env.total_skills_cast,
        final_party_hp: [env.party[0].hp, env.party[1].hp, env.party[2].hp],
        hp_ratio: env.party_hp_ratio(),
    }
}

