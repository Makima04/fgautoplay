//! Core simulation state types for `BattleSimEnv`: `SimEnemy`, `SimServant`, `SimQuest`,
//! `SimResult`, `TimedBuff`, `BreakTrigger`, `DamageRollMode`, and affinity/defense helpers.

use serde::{Deserialize, Serialize};

use crate::policy::ServantRuntimeStats;
use crate::servants_data::servant_spec;
use crate::skill_effects::{
    CLASS_ASSASSIN, CLASS_BERSERKER, CLASS_CASTER, CLASS_MOONCANCER, CLASS_RIDER,
    ExactServantProfile, NpEffect, NpForm, PassiveEffect, PowerMod, TRAIT_ANY,
    TRAIT_CLASS_EXTRA, TRAIT_CLASS_SEVEN, TRAIT_DEBUFFED, TRAIT_GUTS_ACTIVE, TRAIT_HUMAN_MORTAL,
    TRAIT_HUMANOID, TRAIT_SERVANT, find_exact_profile,
};

/// Standard FGO NP1..NP5 scaling curve (NP1=1.00x, NP2=1.33x, NP3=1.50x, NP4=1.58x, NP5=1.67x).
pub(crate) const NP_LV_SCALE: [f64; 5] = [1.0, 1.333, 1.5, 1.583, 1.667];

/// Standard FGO class ATK multiplier (`NiceClassAttackRate`).
pub(crate) fn class_atk_bonus(class_id: u8) -> f64 {
    match class_id {
        2 => 0.95,         // Archer
        3 => 1.05,         // Lancer
        5 | 6 => 0.90,     // Caster / Assassin
        7 | 8 | 9 => 1.10, // Berserker / Ruler / Avenger
        _ => 1.00,
    }
}

/// Conservative FGO skill-level scaling from Lv.10 static DB value to actual skill level (1..=10).
pub(crate) fn scale_by_skill_lv(lv10_val: i32, skill_lv: Option<u32>) -> i32 {
    if lv10_val <= 0 {
        return 0;
    }
    let Some(lv) = skill_lv else { return lv10_val };
    if lv == 0 {
        return 0;
    }
    let ratio = 0.67 + 0.33 * ((lv.clamp(1, 10) - 1) as f64 / 9.0);
    ((lv10_val as f64) * ratio).round() as i32
}

/// Plausibility guard for OCR-derived ATK: reject abnormally truncated readings below
/// one-third of the servant's LvMax base ATK and fall back to `atk_max`.
pub(crate) fn effective_atk(
    runtime: ServantRuntimeStats,
    profile: Option<&ExactServantProfile>,
) -> Option<i32> {
    if let Some(p) = profile.filter(|p| p.atk_max > 0) {
        return Some(match runtime.real_atk {
            Some(atk) if atk >= p.atk_max / 3 => atk,
            _ => p.atk_max,
        });
    }
    runtime.real_atk.filter(|&atk| atk > 0)
}

/// Complete FGO class affinity multiplier (`attacker` hitting `defender`),
/// delegating directly to `skill_effects::class_advantage_mul` as single source of truth.
pub fn class_affinity(attacker: u8, defender: u8) -> f64 {
    crate::skill_effects::class_advantage_mul(attacker, defender)
}

/// Objective Noble Phantasm property: returns `true` for servants whose NP grants party-wide
/// Solemn Defense (对肃正防御), sourced directly from Atlas Academy `EXACT_PROFILES`.
pub fn grants_solemn_defense_np(servant_id: i32) -> bool {
    find_exact_profile(servant_id).is_some_and(|p| p.np_effect.solemn_defense)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimedBuff {
    pub atk_up: i32,
    pub card_up: [i32; 3],
    /// Sub-percent remainder in per mille for Arts, Quick, Buster and critical damage.
    pub command_remainder: [u8; 4],
    pub extra_up: i32,
    pub np_dmg_up: i32,
    /// NP damage buff boost % (`buffRate`, e.g. Oberon S3 = `100` -> 2x `np_dmg_up`).
    pub np_dmg_boost: i32,
    pub crit_up: i32,
    pub powermods: [PowerMod; 2],
    pub np_gain_up: i32,
    pub def_up: i32,
    pub np_per_turn: i32,
    pub star_per_turn: i32,
    /// Per mille modifiers by card color, including Extra for drops.
    pub star_weight: [i32; 3],
    pub star_drop: [i32; 4],
    pub hp_per_turn: i32,
    /// Overcharge stage up (`upChagetd`, e.g. +1 / +2).
    pub oc_up: u8,
    /// On-facecard-attack NP charge by color `[Arts, Quick, Buster]` (e.g. Koyan S2 `[0, 0, 10]`).
    pub on_card_np_charge: [i32; 3],
    /// On-any-attack (facecard OR NP) NP charge by color `[Arts, Quick, Buster]` (e.g. C.I.E.L S2, Saber Alter S1).
    pub on_attack_np_charge: [i32; 3],
    pub turns_left: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnemyDebuff {
    pub def_down: i32,
    pub card_res_down: [i32; 3],
    pub turns_left: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DamageRollMode {
    /// Expected roll (1.0x).
    #[default]
    Expected,
    /// Minimum damage roll (0.9x) for guaranteed lethal verification.
    MinRoll,
    /// Uniform random roll in [0.9, 1.1].
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BreakTrigger {
    ChargeNpMax,
    NpResist { pct: u8, turns: u8 },
    PierceNukeNextTurn,
    PierceNukeThisTurn,
    AtkUp { pct: i32, turns: u8 },
    DefUp { pct: i32, turns: u8 },
    CleanseSelf,
    PartyNpDrain { amount: i32 },
    PartyBuffClear,
    PartyBuffClearCount { count: u8 },
}

#[derive(Debug, Clone)]
pub struct SimEnemy {
    pub name: String,
    pub class_id: u8,
    /// FGO attribute (`ATTR_SKY..ATTR_BEAST`, `0` = Unknown).
    pub attribute: u8,
    /// Trait bitmask (`TRAIT_*` flags in `skill_effects`).
    pub traits: u64,
    pub max_hp: i32,
    pub hp: i32,
    /// Raw quest ATK. Zero means unknown; do not treat it as measured damage.
    pub base_atk: i32,
    pub break_bars: u8,
    /// Optional per-bar HP values for subsequent break bars (consumed front-to-back).
    /// When empty, breaking a bar falls back to `max_hp`.
    pub bar_hps: Vec<i32>,
    /// Optional break-bar trigger lists (consumed front-to-back on each bar break).
    pub break_triggers: Vec<Vec<BreakTrigger>>,
    pub np: i32,
    pub np_max: i32,
    pub stunned_turns: u8,
    pub np_sealed_turns: u8,
    /// Objective NP damage resistance percentage (`0..=100`, e.g. Goetia Nega-Summon `100`).
    pub np_resist_pct: u8,
    /// Remaining turns for `np_resist_pct` (decrements each turn; `0` = inactive).
    pub np_resist_turns: u8,
    /// True when this enemy will unleash a lethal AoE Pierce-Invincibility NP at the end of
    /// the current turn (e.g. Goetia Turn 1 Reloading Humanity -> Ars Almadel Salomonis).
    pub pierce_nuke_this_turn: bool,
    /// True when this enemy's Noble Phantasm hits all living frontline allies (AoE NP).
    pub np_is_aoe: bool,
    /// True when this enemy's Noble Phantasm removes all removable buffs before dealing damage.
    pub np_pre_buff_clear: bool,
    /// Number of newest removable buffs stripped from all frontline allies before this enemy's
    /// first action (e.g. opening buff-removal skill; blocked by Stun, fires even if NP-sealed).
    pub t1_pre_attack_buff_clear: u8,
    pub atk_up_pct: i32,
    pub atk_up_turns: u8,
    pub def_up_pct: i32,
    pub def_up_turns: u8,
    /// Active Invincible turns on this enemy (blocks damage unless attacker has Pierce Invul).
    pub invul_turns: u8,
    /// Active Evade turns on this enemy (blocks damage unless attacker has Sure Hit or Pierce Invul).
    pub evade_turns: u8,
    /// Active Guts revival HP on this enemy (`0` = none; triggers once on final bar lethal hit).
    pub guts_hp: i32,
    /// Active defense-down and card-resist-down debuffs applied to this enemy.
    pub debuffs: Vec<EnemyDebuff>,
    /// Generic negative status turns (burn/curse/poison/crit-down/skill-seal) for `TRAIT_DEBUFFED`.
    pub debuffed_turns: u8,
}

impl SimEnemy {
    pub fn new(name: impl Into<String>, class_id: u8, hp: i32, np_max: i32) -> Self {
        Self {
            name: name.into(),
            class_id,
            attribute: 0,
            traits: 0,
            max_hp: hp,
            hp,
            base_atk: 0,
            break_bars: 0,
            bar_hps: Vec::new(),
            break_triggers: Vec::new(),
            np: 0,
            np_max,
            stunned_turns: 0,
            np_sealed_turns: 0,
            np_resist_pct: 0,
            np_resist_turns: 0,
            pierce_nuke_this_turn: false,
            np_is_aoe: false,
            np_pre_buff_clear: false,
            t1_pre_attack_buff_clear: 0,
            atk_up_pct: 0,
            atk_up_turns: 0,
            def_up_pct: 0,
            def_up_turns: 0,
            invul_turns: 0,
            evade_turns: 0,
            guts_hp: 0,
            debuffs: Vec::new(),
            debuffed_turns: 0,
        }
    }

    pub fn with_invul(mut self, turns: u8) -> Self {
        self.invul_turns = turns;
        self
    }

    pub fn with_evade(mut self, turns: u8) -> Self {
        self.evade_turns = turns;
        self
    }

    pub fn with_guts(mut self, guts_hp: i32) -> Self {
        self.guts_hp = guts_hp.max(0);
        self
    }

    pub fn with_attribute(mut self, attribute: u8) -> Self {
        self.attribute = attribute;
        self
    }

    pub fn with_traits(mut self, traits: u64) -> Self {
        self.traits = traits;
        self
    }

    pub fn with_base_atk(mut self, atk: i32) -> Self {
        self.base_atk = atk.max(0);
        self
    }

    pub fn with_bar_hps(mut self, bar_hps: Vec<i32>) -> Self {
        self.break_bars = bar_hps.len() as u8;
        self.bar_hps = bar_hps;
        self
    }

    pub fn with_break_triggers(mut self, triggers: Vec<Vec<BreakTrigger>>) -> Self {
        self.break_triggers = triggers;
        self
    }

    pub fn with_np_resist(mut self, pct: u8, turns: u8) -> Self {
        self.np_resist_pct = pct.min(100);
        self.np_resist_turns = turns;
        self
    }

    pub fn with_pierce_nuke_this_turn(mut self, active: bool) -> Self {
        self.pierce_nuke_this_turn = active;
        self
    }

    pub fn with_np_is_aoe(mut self, is_aoe: bool) -> Self {
        self.np_is_aoe = is_aoe;
        self
    }

    pub fn with_np_pre_buff_clear(mut self, pre_clear: bool) -> Self {
        self.np_pre_buff_clear = pre_clear;
        self
    }

    pub fn with_t1_pre_attack_buff_clear(mut self, count: u8) -> Self {
        self.t1_pre_attack_buff_clear = count;
        self
    }

    pub fn np_damage_mul(&self) -> f64 {
        if self.np_resist_turns > 0 && self.np_resist_pct > 0 {
            (100u8.saturating_sub(self.np_resist_pct)) as f64 / 100.0
        } else {
            1.0
        }
    }

    pub fn def_damage_mul(&self) -> f64 {
        if self.def_up_turns > 0 && self.def_up_pct > 0 {
            (100 - self.def_up_pct.clamp(0, 95)) as f64 / 100.0
        } else {
            1.0
        }
    }

    pub fn active_def_up(&self) -> i32 {
        if self.def_up_turns > 0 {
            self.def_up_pct.clamp(0, 95)
        } else {
            0
        }
    }

    pub fn total_def_down(&self) -> i32 {
        self.debuffs.iter().map(|d| d.def_down).sum::<i32>().clamp(0, 100)
    }

    pub fn total_card_res_down(&self, col: usize) -> i32 {
        let c = col.min(2);
        self.debuffs.iter().map(|d| d.card_res_down[c]).sum::<i32>().clamp(0, 200)
    }

    /// Effective trait bitmask including dynamic class-group, mortal-human, and debuffed traits.
    pub fn effective_traits(&self) -> u64 {
        let mut mask = self.traits;
        if (1..=7).contains(&self.class_id) {
            mask |= TRAIT_CLASS_SEVEN;
        } else {
            mask |= TRAIT_CLASS_EXTRA;
        }
        if (mask & TRAIT_HUMANOID) != 0 && (mask & TRAIT_SERVANT) == 0 {
            mask |= TRAIT_HUMAN_MORTAL;
        }
        if !self.debuffs.is_empty()
            || self.debuffed_turns > 0
            || self.stunned_turns > 0
            || self.np_sealed_turns > 0
        {
            mask |= TRAIT_DEBUFFED;
        }
        mask
    }

    /// Standard FGO Atlas enemy-class offensive NP gain modifier (`enemyServerMod`).
    pub fn np_gain_class_mod(&self) -> f64 {
        match self.class_id {
            CLASS_CASTER | CLASS_MOONCANCER => 1.2,
            CLASS_RIDER => 1.1,
            CLASS_ASSASSIN => 0.9,
            CLASS_BERSERKER => 0.8,
            _ => 1.0,
        }
    }

    pub fn tick_debuffs(&mut self) {
        self.debuffed_turns = self.debuffed_turns.saturating_sub(1);
        for d in &mut self.debuffs {
            d.turns_left = d.turns_left.saturating_sub(1);
        }
        self.debuffs.retain(|d| d.turns_left > 0);
    }

    pub fn atk_damage_mul(&self) -> f64 {
        if self.atk_up_turns > 0 && self.atk_up_pct > 0 {
            1.0 + (self.atk_up_pct as f64) / 100.0
        } else {
            1.0
        }
    }

    pub fn with_break_bars(mut self, bars: u8) -> Self {
        self.break_bars = bars;
        self
    }

    pub fn with_np(mut self, np: i32) -> Self {
        self.np = np.max(0);
        self
    }

    pub fn is_alive(&self) -> bool {
        self.hp > 0
    }
}

#[derive(Debug, Clone)]
pub struct SimServant {
    pub id: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub np: i32,
    /// Sub-integer NP hundredths (`0..100`) so multi-turn refunds never lose fractional NP.
    pub np_frac: i32,
    pub skill_cd: [u8; 3],
    pub runtime: ServantRuntimeStats,
    pub buffs: Vec<TimedBuff>,
    pub card_lock_turns: u8,
    pub delayed_card_lock: bool,
    pub taunt_turns: u8,
    pub invul_turns: u8,
    /// Solemn Defense (对肃正防御) turns remaining — blocks even Pierce-Invincibility attacks.
    pub solemn_def_turns: u8,
    /// Solemn Defense hit stacks remaining (FGO OC1=1, OC2=2, OC3=3, OC4=4, OC5=5; each blocked hit consumes 1).
    pub solemn_def_hits: u8,
    pub guts_hp: i32,
    pub guts_turns: u8,
    pub sleep_turns: u8,
    pub pending_sleep: bool,
    pub np_sealed_turns: u8,
    pub pierce_invul_turns: u8,
    pub sure_hit_turns: u8,
    /// Append Skill 5 (技能再装填) remaining charges (`Lv.1..5=1, Lv.6..9=2, Lv.10=3`).
    pub append5_charges: u8,
    /// Each active skill slot `0..3` can trigger Append 5 cooldown reduction at most once per battle.
    pub append5_used: [bool; 3],
    /// 1-turn delayed skill triggers (`delayFunction`), applied at end of turn for the next turn.
    pub delayed_np: i32,
    pub delayed_atk: i32,
    pub delayed_np_dmg: i32,
    pub delayed_card_up: [i32; 3],
    /// Remaining turns of party on-attack stack accumulation (`attackAfterFunction`, e.g. Summer Chloe S1).
    pub on_attack_stack_turns: u8,
    /// Accumulated attack stacks (capped at 3) consumed by `gainNpBuffIndividualSum` skills (e.g. Summer Chloe S3).
    pub attack_stacks: u8,
    /// End-of-turn ally NP drain amount & remaining turns (e.g. Caren S1 drains 10%/ally -> self).
    pub np_drain_allies_per_turn: i32,
    pub np_drain_allies_turns: u8,
    /// End-of-turn instant death (`delayFunction`, e.g. Habetrot S3).
    pub pending_sacrifice: bool,
    /// End-of-turn retreat to backline (`delayFunction`, e.g. Summer Chloe S2).
    pub pending_retreat: bool,
    /// Frontline slot vacated by a retreating servant, awaiting end-of-turn left-to-right `sub_in_from_backline`.
    pub vacated_for_sub: bool,
    /// True once battle-start CE OC-up (e.g. Demonic Bodhisattva) has been consumed on NP.
    pub ce_oc_used: bool,
}

impl SimServant {
    pub fn new(id: i32, start_np: i32) -> Self {
        Self {
            id,
            hp: 14_000,
            max_hp: 14_000,
            np: start_np,
            np_frac: 0,
            skill_cd: [0; 3],
            runtime: ServantRuntimeStats::default(),
            buffs: Vec::new(),
            card_lock_turns: 0,
            delayed_card_lock: false,
            taunt_turns: 0,
            invul_turns: 0,
            solemn_def_turns: 0,
            solemn_def_hits: 0,
            guts_hp: 0,
            guts_turns: 0,
            sleep_turns: 0,
            pending_sleep: false,
            np_sealed_turns: 0,
            pierce_invul_turns: 0,
            sure_hit_turns: 0,
            append5_charges: 0,
            append5_used: [false; 3],
            delayed_np: 0,
            delayed_atk: 0,
            delayed_np_dmg: 0,
            delayed_card_up: [0, 0, 0],
            on_attack_stack_turns: 0,
            attack_stacks: 0,
            np_drain_allies_per_turn: 0,
            np_drain_allies_turns: 0,
            pending_sacrifice: false,
            pending_retreat: false,
            vacated_for_sub: false,
            ce_oc_used: false,
        }
    }

    /// Add integer NP using FGO's official 99% rounding rule (`99->100`, `199->200`, `299->300`).
    pub fn add_np(&mut self, delta: i32) {
        if delta <= 0 {
            return;
        }
        self.add_np_exact(delta as f64);
    }

    /// Official FGO NP gauge ceiling in hundredths of a percent (`10_000` = 100%, `20_000` = 200%,
    /// `30_000` = 300%): NP1 caps at 100%, NP2..=4 cap at 200%, NP5 caps at 300%.
    /// Unknown `np_level` (`None`) defaults to 300% so uncalibrated offline sims never clip.
    pub fn np_cap_hundredths(&self) -> i32 {
        match self.runtime.np_level {
            Some(1) => 10_000,
            Some(2..=4) => 20_000,
            _ => 30_000,
        }
    }

    /// Add fractional NP (in % units, e.g. `49.75`) preserving 0.01% precision + FGO 99% rounding,
    /// bounded by this servant's NP-level gauge ceiling.
    pub fn add_np_exact(&mut self, delta_pct: f64) {
        if delta_pct <= 0.0 {
            return;
        }
        let add_h = (delta_pct * 100.0).floor() as i32;
        if add_h <= 0 {
            return;
        }
        let cap_h = self.np_cap_hundredths();
        let mut total_h = (self.np * 100 + self.np_frac + add_h).clamp(0, cap_h);
        if total_h % 10_000 >= 9_900 {
            total_h = ((total_h / 10_000) + 1) * 10_000;
            total_h = total_h.min(cap_h);
        }
        self.np = total_h / 100;
        self.np_frac = total_h % 100;
    }

    pub fn effective_traits(&self) -> u64 {
        let mut m = self.traits();
        if self.guts_turns > 0 {
            m |= TRAIT_GUTS_ACTIVE;
        }
        m
    }

    /// Enable Append Skill 5 (技能再装填) by level (`0=locked, 1..=5=1, 6..=9=2, 10=3`).
    pub fn with_append5(mut self, lv: u32) -> Self {
        self.append5_charges = match lv {
            0 => 0,
            1..=5 => 1,
            6..=9 => 2,
            _ => 3,
        };
        self
    }

    pub fn has_pierce_invul(&self) -> bool {
        self.pierce_invul_turns > 0 || self.runtime.ce_effect.pierce_invul
    }

    pub fn has_sure_hit(&self) -> bool {
        self.has_pierce_invul() || self.sure_hit_turns > 0 || self.runtime.ce_effect.sure_hit
    }

    pub fn with_runtime(mut self, runtime: ServantRuntimeStats) -> Self {
        self.runtime = runtime;
        self
    }

    pub fn with_hp(mut self, hp: i32, max_hp: i32) -> Self {
        self.hp = hp.max(0);
        self.max_hp = max_hp.max(hp).max(1);
        self
    }

    pub fn with_skill_cd(mut self, skill_cd: [u8; 3]) -> Self {
        self.skill_cd = skill_cd;
        self
    }

    pub fn class_id(&self) -> u8 {
        find_exact_profile(self.id).map_or(0, |p| p.class_id)
    }

    pub fn attribute(&self) -> u8 {
        find_exact_profile(self.id).map_or(0, |p| p.attribute)
    }

    pub fn traits(&self) -> u64 {
        find_exact_profile(self.id).map_or(0, |p| p.traits)
    }

    pub fn active_np(&self) -> Option<NpForm> {
        find_exact_profile(self.id).map(|p| p.active_np(self.runtime.skill_form))
    }

    pub fn np_super_effective_mul(&self, enemy_traits: u64) -> f64 {
        self.np_super_effective_mul_oc(enemy_traits, 1)
    }

    pub fn np_super_effective_mul_oc(&self, enemy_traits: u64, oc_level: u8) -> f64 {
        if let Some(np) = self.active_np() {
            if np.np_trait_mask != 0 && (enemy_traits & np.np_trait_mask) != 0 {
                let idx = if np.np_trait_scales_with_lv {
                    self.runtime.np_level.unwrap_or(1).clamp(1, 5) as usize - 1
                } else {
                    oc_level.clamp(1, 5) as usize - 1
                };
                let mul = np.np_trait_muls[idx];
                if mul > 100 {
                    return (mul as f64) / 100.0;
                }
            }
        }
        1.0
    }

    pub(super) fn atk_effective(&self) -> f64 {
        let profile = find_exact_profile(self.id);
        effective_atk(self.runtime, profile).unwrap_or(10_500) as f64
    }

    pub(super) fn np_mul_scaled(&self) -> f64 {
        if let Some(np) = self.active_np() {
            let lv_idx = self.runtime.np_level.unwrap_or(1).clamp(1, 5) as usize - 1;
            let exact = np.np_muls[lv_idx];
            if exact > 0 {
                return (exact as f64) / 100.0;
            }
        }
        let base = find_exact_profile(self.id)
            .map(|p| p.np_mul as f64 / 100.0)
            .unwrap_or(4.5);
        let scale = self
            .runtime
            .np_level
            .map_or(1.0, |lv| NP_LV_SCALE[lv.clamp(1, 5) as usize - 1]);
        base * scale
    }

    pub fn np_type(&self) -> u8 {
        self.active_np()
            .map(|np| np.np_type)
            .unwrap_or_else(|| servant_spec(self.id).np_type)
    }

    pub(super) fn np_color(&self) -> usize {
        self.active_np()
            .map(|np| np.np_color as usize)
            .unwrap_or_else(|| servant_spec(self.id).np_color as usize)
    }

    pub(super) fn deck_cards(&self) -> [i32; 5] {
        find_exact_profile(self.id)
            .map(|p| p.deck_cards.map(|c| c as i32))
            .unwrap_or([0, 0, 1, 2, 2])
    }

    pub fn extra_aoe(&self) -> bool {
        find_exact_profile(self.id).is_some_and(|p| p.extra_aoe)
    }

    pub fn passive(&self) -> PassiveEffect {
        find_exact_profile(self.id).map_or(PassiveEffect::EMPTY, |p| p.passive)
    }

    pub fn np_effect(&self) -> NpEffect {
        self.active_np().map_or(NpEffect::EMPTY, |np| np.np_effect)
    }

    pub fn total_np_dmg_boost(&self) -> i32 {
        self.buffs.iter().map(|b| b.np_dmg_boost).sum::<i32>().clamp(0, 200)
    }

    pub fn total_powermod(&self, enemy_traits: u64) -> i32 {
        let mut total = 0i32;
        let ce = self.runtime.ce_effect;
        if ce.powermod_pct > 0
            && (ce.powermod_trait == TRAIT_ANY || (enemy_traits & ce.powermod_trait) != 0)
        {
            total += ce.powermod_pct;
        }
        for b in &self.buffs {
            for pm in b.powermods {
                if pm.pct > 0 && (pm.trait_mask == TRAIT_ANY || (enemy_traits & pm.trait_mask) != 0)
                {
                    total += pm.pct;
                }
            }
        }
        total
    }

    pub fn total_oc_up(&self) -> u8 {
        let ce_oc = if self.ce_oc_used {
            0
        } else {
            self.runtime.ce_effect.oc_up
        };
        let buff_oc: u8 = self.buffs.iter().map(|b| b.oc_up).sum();
        ce_oc.saturating_add(buff_oc).min(4)
    }

    pub fn consume_oc_up(&mut self) {
        if self.runtime.ce_effect.oc_up > 0 {
            self.ce_oc_used = true;
        }
        for b in &mut self.buffs {
            b.oc_up = 0;
        }
    }

    pub fn total_on_card_np_charge(&self, col: usize) -> i32 {
        let c = col.min(2);
        self.buffs
            .iter()
            .map(|b| b.on_card_np_charge[c] + b.on_attack_np_charge[c])
            .sum()
    }

    pub fn total_on_np_attack_charge(&self, col: usize) -> i32 {
        let c = col.min(2);
        self.buffs.iter().map(|b| b.on_attack_np_charge[c]).sum()
    }

    pub fn total_atk_up(&self) -> i32 {
        self.passive().atk_up
            + self.runtime.ce_effect.atk_up
            + self.buffs.iter().map(|b| b.atk_up).sum::<i32>()
    }

    pub fn total_card_up(&self, col: usize) -> i32 {
        self.card_up_per_mille(col) / 10
    }

    pub(crate) fn card_up_per_mille(&self, col: usize) -> i32 {
        let c = col.min(2);
        (self.passive().card_up[c] + self.runtime.ce_effect.card_up[c]) * 10
            + self.buffs.iter().map(|b| b.card_up[c] * 10 + i32::from(b.command_remainder[c])).sum::<i32>()
    }

    pub fn total_extra_up(&self) -> i32 {
        self.passive().extra_up + self.buffs.iter().map(|b| b.extra_up).sum::<i32>()
    }

    pub fn total_np_dmg_up(&self) -> i32 {
        self.passive().np_dmg_up
            + self.runtime.ce_effect.np_dmg_up
            + self.buffs.iter().map(|b| b.np_dmg_up).sum::<i32>()
    }

    pub fn total_crit_up(&self) -> i32 {
        self.crit_up_per_mille() / 10
    }

    pub(crate) fn crit_up_per_mille(&self) -> i32 {
        (self.passive().crit_up + self.runtime.ce_effect.crit_up) * 10
            + self.buffs.iter().map(|b| b.crit_up * 10 + i32::from(b.command_remainder[3])).sum::<i32>()
    }

    pub fn total_np_gain_up(&self) -> i32 {
        self.passive().np_gain_up
            + self.runtime.ce_effect.np_gain_up
            + self.buffs.iter().map(|b| b.np_gain_up).sum::<i32>()
    }

    pub fn total_def_up(&self) -> i32 {
        self.buffs.iter().map(|b| b.def_up).sum::<i32>().clamp(0, 100)
    }

    pub fn total_np_per_turn(&self) -> i32 {
        self.passive().np_per_turn
            + self.runtime.ce_effect.np_per_turn
            + self.buffs.iter().map(|b| b.np_per_turn).sum::<i32>()
    }

    pub fn flat_dmg(&self) -> i32 {
        self.passive().flat_dmg
    }

    pub fn star_per_turn(&self) -> i32 {
        self.passive().star_per_turn
            + self.runtime.ce_effect.star_per_turn
            + self.buffs.iter().map(|b| b.star_per_turn).sum::<i32>()
    }

    pub fn total_hp_per_turn(&self) -> i32 {
        self.buffs.iter().map(|b| b.hp_per_turn).sum::<i32>()
    }

    /// Remove removable buffs from this servant (`None` = clear all; `Some(n)` = strip up to `n` newest).
    pub fn clear_buffs(&mut self, count: Option<u8>) {
        match count {
            None => {
                self.buffs.clear();
                self.invul_turns = 0;
                self.taunt_turns = 0;
                self.guts_turns = 0;
                self.guts_hp = 0;
                self.solemn_def_turns = 0;
                self.solemn_def_hits = 0;
                self.pierce_invul_turns = 0;
                self.sure_hit_turns = 0;
            }
            Some(n) => {
                let mut rem = n as usize;
                while rem > 0 && !self.buffs.is_empty() {
                    self.buffs.pop();
                    rem -= 1;
                }
                if rem > 0 && self.invul_turns > 0 {
                    self.invul_turns = 0;
                    rem -= 1;
                }
                if rem > 0 && self.taunt_turns > 0 {
                    self.taunt_turns = 0;
                    rem -= 1;
                }
                if rem > 0 && (self.guts_turns > 0 || self.guts_hp > 0) {
                    self.guts_turns = 0;
                    self.guts_hp = 0;
                    rem -= 1;
                }
                if rem > 0 && (self.solemn_def_turns > 0 || self.solemn_def_hits > 0) {
                    self.solemn_def_turns = 0;
                    self.solemn_def_hits = 0;
                    rem -= 1;
                }
                if rem > 0 && self.pierce_invul_turns > 0 {
                    self.pierce_invul_turns = 0;
                    rem -= 1;
                }
                if rem > 0 && self.sure_hit_turns > 0 {
                    self.sure_hit_turns = 0;
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn take_enemy_damage(&mut self, raw_dmg: i32, attacker_class: u8) {
        self.take_enemy_damage_ex(raw_dmg, attacker_class, false);
    }

    pub(super) fn take_enemy_damage_ex(&mut self, raw_dmg: i32, attacker_class: u8, pierce_invuln: bool) {
        if self.hp <= 0 {
            return;
        }
        if self.solemn_def_turns > 0 && self.solemn_def_hits > 0 {
            self.solemn_def_hits = self.solemn_def_hits.saturating_sub(1);
            if self.solemn_def_hits == 0 {
                self.solemn_def_turns = 0;
            }
            return;
        }
        if !pierce_invuln && self.invul_turns > 0 {
            return;
        }
        let aff = class_affinity(attacker_class, self.class_id());
        let def_mul = 1.0 - (self.total_def_up() as f64) / 100.0;
        let final_dmg = ((raw_dmg as f64) * aff * def_mul).max(0.0) as i32;
        self.hp = (self.hp - final_dmg).max(0);
        if self.hp == 0 && self.guts_turns > 0 && self.guts_hp > 0 {
            self.hp = self.guts_hp.min(self.max_hp).max(1);
            self.guts_hp = 0;
            self.guts_turns = 0;
        } else if self.hp > 0 {
            self.add_np(5);
        }
    }

    pub(crate) fn activate_delayed_effects(&mut self) {
        // Apply 1-turn delayed skill triggers (`delayFunction`) so they take effect on the next turn.
        if self.hp > 0 && self.sleep_turns == 0 {
            if std::mem::take(&mut self.delayed_card_lock) {
                self.card_lock_turns = 1;
            }
            if self.delayed_np > 0 {
                self.add_np(self.delayed_np);
                self.delayed_np = 0;
            }
            if self.delayed_atk > 0 || self.delayed_np_dmg > 0 || self.delayed_card_up != [0, 0, 0] {
                self.buffs.push(TimedBuff {
                    atk_up: self.delayed_atk,
                    np_dmg_up: self.delayed_np_dmg,
                    card_up: self.delayed_card_up,
                    turns_left: 1,
                    ..Default::default()
                });
                self.delayed_atk = 0;
                self.delayed_np_dmg = 0;
                self.delayed_card_up = [0, 0, 0];
            }
        }
    }

    pub(super) fn tick_end_of_turn(&mut self) -> bool {
        if self.hp > 0 && self.sleep_turns == 0 {
            let p_h = self.passive().np_per_turn_x100;
            let buff_np = self.runtime.ce_effect.np_per_turn
                + self.buffs.iter().map(|b| b.np_per_turn).sum::<i32>();
            let total_regen_pct = (p_h as f64) / 100.0 + (buff_np as f64);
            if total_regen_pct > 0.0 {
                self.add_np_exact(total_regen_pct);
            }
            let hp_regen = self.total_hp_per_turn();
            if hp_regen > 0 {
                self.hp = (self.hp + hp_regen).min(self.max_hp);
            }
        }
        for cd in &mut self.skill_cd {
            *cd = cd.saturating_sub(1);
        }
        self.card_lock_turns = self.card_lock_turns.saturating_sub(1);
        self.taunt_turns = self.taunt_turns.saturating_sub(1);
        self.invul_turns = self.invul_turns.saturating_sub(1);
        self.solemn_def_turns = self.solemn_def_turns.saturating_sub(1);
        if self.solemn_def_turns == 0 {
            self.solemn_def_hits = 0;
        }
        self.guts_turns = self.guts_turns.saturating_sub(1);
        if self.guts_turns == 0 {
            self.guts_hp = 0;
        }
        self.sleep_turns = self.sleep_turns.saturating_sub(1);
        self.np_sealed_turns = self.np_sealed_turns.saturating_sub(1);
        self.pierce_invul_turns = self.pierce_invul_turns.saturating_sub(1);
        self.sure_hit_turns = self.sure_hit_turns.saturating_sub(1);
        self.on_attack_stack_turns = self.on_attack_stack_turns.saturating_sub(1);
        if self.np_drain_allies_turns > 0 {
            self.np_drain_allies_turns -= 1;
            if self.np_drain_allies_turns == 0 {
                self.np_drain_allies_per_turn = 0;
            }
        }
        for b in &mut self.buffs {
            b.turns_left = b.turns_left.saturating_sub(1);
        }
        self.buffs.retain(|b| b.turns_left > 0);
        self.activate_delayed_effects();
        let mut died_by_sacrifice = false;
        if self.pending_sacrifice {
            self.pending_sacrifice = false;
            if self.hp > 0 {
                self.hp = 0;
                died_by_sacrifice = true;
            }
        }
        if self.pending_sleep {
            self.pending_sleep = false;
            self.buffs.clear();
            self.sleep_turns = 10;
            self.taunt_turns = self.taunt_turns.max(3);
        }
        died_by_sacrifice
    }
}

#[derive(Debug, Clone)]
pub struct SimQuest {
    pub name: String,
    pub waves: Vec<Vec<SimEnemy>>,
}

#[derive(Debug, Clone)]
pub struct SimResult {
    pub cleared: bool,
    pub turns: u32,
    pub total_skills_cast: u32,
    pub final_party_hp: [i32; 3],
    pub hp_ratio: f64,
}

