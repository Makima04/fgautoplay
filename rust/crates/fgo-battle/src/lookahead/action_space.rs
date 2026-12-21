//! Shared atomic action space, exact state-diff no-op pruning, lossless Partial-Order
//! Reduction (POR), and Turn-0 physical probe helpers used by `lookahead` and `mcts`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::mystic_codes::master_skill_effect;
use crate::policy::{BattlePolicy, SkillAction, SkillKind};
use crate::servants_data::servant_spec;
use crate::sim_env::{BattleSimEnv, DamageRollMode};
use crate::skill_effects::{TargetMode, skill_effect_for_form};
use crate::turn::HeuristicPolicy;

use super::CRN_SEEDS;
use super::rollout::wave_damage_ratio;

pub(crate) fn format_atomic_actions(actions: &[SkillAction]) -> String {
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
            SkillKind::OrderChange => {
                if let Some((f, b)) = a.swap {
                    format!("OC(F{}<->B{})", f + 1, b + 1)
                } else {
                    format!("M{}", a.skill + 1)
                }
            }
            _ => "?".to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Physical combat state hash IGNORING `skill_cd` and `master_skill_cd`.
/// Used for exact state-diff no-op pruning: if casting a skill leaves `combat_state_fingerprint`
/// unchanged and reduces no ally cooldown, the action had zero physical combat effect.
pub(crate) fn combat_state_fingerprint(env: &BattleSimEnv) -> u64 {
    let mut h = DefaultHasher::new();
    env.stars.hash(&mut h);
    env.hand_crit.hash(&mut h);
    env.hand_colors.hash(&mut h);
    env.hand_groups.hash(&mut h);
    for s in &env.party {
        s.id.hash(&mut h);
        s.hp.hash(&mut h);
        s.np.hash(&mut h);
        s.card_lock_turns.hash(&mut h);
        s.invul_turns.hash(&mut h);
        s.solemn_def_turns.hash(&mut h);
        s.solemn_def_hits.hash(&mut h);
        s.taunt_turns.hash(&mut h);
        s.guts_hp.hash(&mut h);
        s.guts_turns.hash(&mut h);
        s.sleep_turns.hash(&mut h);
        s.pending_sleep.hash(&mut h);
        s.np_sealed_turns.hash(&mut h);
        s.pierce_invul_turns.hash(&mut h);
        s.sure_hit_turns.hash(&mut h);
        s.total_atk_up().hash(&mut h);
        s.card_up_per_mille(0).hash(&mut h);
        s.card_up_per_mille(1).hash(&mut h);
        s.card_up_per_mille(2).hash(&mut h);
        s.total_extra_up().hash(&mut h);
        s.total_np_dmg_up().hash(&mut h);
        s.crit_up_per_mille().hash(&mut h);
        s.star_per_turn().hash(&mut h);
        for buff in &s.buffs {
            if buff.star_weight != [0; 3] || buff.star_drop != [0; 4] {
                buff.star_weight.hash(&mut h);
                buff.star_drop.hash(&mut h);
                buff.turns_left.hash(&mut h);
            }
        }
        s.total_np_gain_up().hash(&mut h);
        s.total_def_up().hash(&mut h);
        s.total_np_per_turn().hash(&mut h);
    }
    env.backline.len().hash(&mut h);
    for b in &env.backline {
        b.id.hash(&mut h);
        b.hp.hash(&mut h);
        b.np.hash(&mut h);
    }
    for en in env.current_enemies() {
        en.hp.hash(&mut h);
        en.break_bars.hash(&mut h);
        en.np.hash(&mut h);
        en.np_sealed_turns.hash(&mut h);
        en.stunned_turns.hash(&mut h);
        en.np_resist_pct.hash(&mut h);
        en.np_resist_turns.hash(&mut h);
        en.pierce_nuke_this_turn.hash(&mut h);
        en.np_is_aoe.hash(&mut h);
        en.np_pre_buff_clear.hash(&mut h);
        en.t1_pre_attack_buff_clear.hash(&mut h);
        en.break_triggers.len().hash(&mut h);
        en.atk_up_pct.hash(&mut h);
        en.atk_up_turns.hash(&mut h);
        en.def_up_pct.hash(&mut h);
        en.def_up_turns.hash(&mut h);
        en.invul_turns.hash(&mut h);
        en.evade_turns.hash(&mut h);
        en.guts_hp.hash(&mut h);
    }
    h.finish()
}

/// Returns `true` when at least one living frontline servant with the same ID had a skill
/// cooldown strictly reduced between `before` and `after`.
pub(crate) fn has_cd_reduction_delta(before: &BattleSimEnv, after: &BattleSimEnv) -> bool {
    for i in 0..3 {
        let bs = &before.party[i];
        let as_ = &after.party[i];
        if bs.id > 0 && bs.id == as_.id && as_.hp > 0 {
            for k in 0..3 {
                if as_.skill_cd[k] < bs.skill_cd[k] {
                    return true;
                }
            }
        }
    }
    false
}

/// Exact physical no-op detector: returns `true` if the action changed neither physical combat
/// state nor reduced any ally cooldown (e.g. healing at full HP, charging at 300% NP,
/// CD-reduction when all skills are already off cooldown).
pub(crate) fn is_physical_noop(before: &BattleSimEnv, after: &BattleSimEnv) -> bool {
    combat_state_fingerprint(before) == combat_state_fingerprint(after)
        && !has_cd_reduction_delta(before, after)
}

/// Canonical full state fingerprint (physical combat state + frontline/backline/master cooldowns)
/// for exact state deduplication across search branches.
pub(super) fn state_fingerprint(env: &BattleSimEnv) -> u64 {
    let mut h = DefaultHasher::new();
    combat_state_fingerprint(env).hash(&mut h);
    env.master_skill_cd.hash(&mut h);
    for s in &env.party {
        s.skill_cd.hash(&mut h);
    }
    for b in &env.backline {
        b.skill_cd.hash(&mut h);
    }
    h.finish()
}

/// Returns `true` if any living frontline servant currently has an off-cooldown skill that
/// consumes or drains NP (`np_cost > 0 || drains_self_np`). When present, NP-charging skills
/// are order-sensitive relative to that drain skill.
fn has_ready_np_draining_skill(env: &BattleSimEnv) -> bool {
    for s in &env.party {
        if s.hp <= 0 || s.id == 0 || s.sleep_turns > 0 {
            continue;
        }
        let spec = servant_spec(s.id);
        for k in 0..3 {
            if s.skill_cd[k] == 0 {
                let eff = skill_effect_for_form(spec, k, s.runtime.skill_form);
                if eff.np_cost > 0 || eff.drains_self_np {
                    return true;
                }
            }
        }
    }
    false
}

/// Generic Layer-2 stepping-stone detector for pre-drain NP charging:
/// Returns positive NP progress (`> 0`) when a living frontline servant STILL holds BOTH
/// (a) an off-cooldown NP-draining/costing skill (`drains_self_np || np_cost > 0`) AND
/// (b) an off-cooldown `>= 100%` NP refill skill (`self_np_charge >= 100 || np_charge >= 100`),
/// and this step increased that servant's NP toward the drain prerequisite WITHOUT spending
/// the `>= 100%` refill skill. Protecting 1 beam slot for this lineage prevents greedy depth-1
/// refills from extinguishing multi-step `battery -> drain -> refill` optimal lines.
pub(crate) fn pre_drain_charge_progress(before: &BattleSimEnv, after: &BattleSimEnv) -> i32 {
    let mut best = 0i32;
    for i in 0..3 {
        let bs = &before.party[i];
        let as_ = &after.party[i];
        if as_.id == 0 || as_.hp <= 0 || as_.sleep_turns > 0 || bs.id != as_.id {
            continue;
        }
        let spec = servant_spec(as_.id);
        let mut drain_req: Option<i32> = None;
        let mut has_ready_big_refill = false;
        for k in 0..3 {
            if as_.skill_cd[k] > 0 {
                continue;
            }
            let eff = skill_effect_for_form(spec, k, as_.runtime.skill_form);
            if eff.drains_self_np || eff.np_cost > 0 {
                let req = eff.np_cost.max(100);
                drain_req = Some(drain_req.map_or(req, |cur| cur.max(req)));
            }
            if eff.self_np_charge >= 100 || eff.np_charge >= 100 {
                has_ready_big_refill = true;
            }
        }
        if let Some(req) = drain_req {
            if has_ready_big_refill && bs.np < req && as_.np > bs.np {
                // Return cumulative NP level reached toward `req` (e.g. 50 -> 70 -> 90 -> 100)
                // rather than single-step delta so higher cumulative chains strictly beat late +30s.
                best = best.max(as_.np.min(req));
            }
        }
    }
    best
}

/// Generic Layer-2 stepping-stone detector for post-drain refill readiness:
/// Returns `true` when a living frontline servant just consumed/drained NP (`after.np < before.np`)
/// while STILL holding an off-cooldown `>= 100%` NP refill skill in `after` (distinguishing live
/// `drain -> refill` paths from dead-end `refill -> drain` paths that already burned their refill).
pub(crate) fn post_drain_refill_ready(before: &BattleSimEnv, after: &BattleSimEnv) -> bool {
    for i in 0..3 {
        let bs = &before.party[i];
        let as_ = &after.party[i];
        if as_.id == 0 || as_.hp <= 0 || as_.sleep_turns > 0 || bs.id != as_.id {
            continue;
        }
        if as_.np >= bs.np {
            continue;
        }
        let spec = servant_spec(as_.id);
        for k in 0..3 {
            if as_.skill_cd[k] == 0 {
                let eff = skill_effect_for_form(spec, k, as_.runtime.skill_form);
                if eff.self_np_charge >= 100 || eff.np_charge >= 100 {
                    return true;
                }
            }
        }
    }
    false
}

/// Lossless Partial-Order Reduction (POR) classifier:
/// Returns `true` for order-sensitive primitives (`OrderChange`, `CardShuffle`, `drains_self_np`,
/// `np_cost > 0`, `cd_reduce > 0`, `card_lock`, `end_turn_sleep`, and NP charges while a ready
/// NP-draining/costing skill exists on field). Purely commutative skills return `false` and are
/// expanded strictly in canonical ascending order to eliminate $k!$ redundant permutations.
pub(crate) fn is_order_sensitive(env: &BattleSimEnv, act: SkillAction) -> bool {
    match act.kind {
        SkillKind::OrderChange => true,
        SkillKind::Servant => {
            if act.servant >= 3 || act.skill >= 3 {
                return true;
            }
            let s = &env.party[act.servant];
            let eff = skill_effect_for_form(servant_spec(s.id), act.skill, s.runtime.skill_form);
            eff.drains_self_np
                || eff.np_cost > 0
                || eff.cd_reduce > 0
                || eff.card_lock
                || eff.end_turn_sleep
                || ((eff.np_charge > 0 || eff.self_np_charge > 0) && has_ready_np_draining_skill(env))
        }
        SkillKind::Master => {
            if let Some((mc_id, lv)) = env.mystic_code {
                if let Some(eff) = master_skill_effect(mc_id, lv, act.skill) {
                    return eff.is_order_change
                        || eff.is_card_shuffle
                        || eff.cd_reduce > 0
                        || (eff.np_charge > 0 && has_ready_np_draining_skill(env));
                }
            }
            false
        }
        _ => true,
    }
}

/// Canonical Partial-Order Reduction (POR) sort key for commutative actions:
/// place NP-charging skills (`phase = 0`) strictly before non-charging buffs/defense (`phase = 1`).
/// This preserves 100% lossless POR completeness while ensuring a lower-slot buffer's damage skill
/// (e.g. Slot 0 Merlin `S1-3`) can always be expanded AFTER a higher-slot charger (e.g. Slot 1
/// Castoria `S2-1`/`S2-2`) brings the DPS to 100% NP.
pub(crate) fn canonical_por_key(env: &BattleSimEnv, act: SkillAction) -> (u8, SkillAction) {
    let is_np_charge = match act.kind {
        SkillKind::Servant if act.servant < 3 && act.skill < 3 => {
            let s = &env.party[act.servant];
            let eff = skill_effect_for_form(servant_spec(s.id), act.skill, s.runtime.skill_form);
            eff.np_charge > 0 || eff.self_np_charge > 0
        }
        SkillKind::Master => env
            .mystic_code
            .and_then(|(mc_id, lv)| master_skill_effect(mc_id, lv, act.skill))
            .is_some_and(|eff| eff.np_charge > 0),
        _ => false,
    };
    (if is_np_charge { 0 } else { 1 }, act)
}

/// True when `act` is a `SingleAlly` offensive buff targeting an alive ally whose attacking NP is
/// still below 100% while another ready NP-charging skill exists on the field. Exempting such
/// targets from Turn-0 pre-screen prevents prematurely pruning e.g. `S1-3(T3)` (Merlin Buster Up
/// on #444) before `S2-1`/`S2-2` charge #444 to 100% NP.
pub(crate) fn is_uncharged_np_buff_target(env: &BattleSimEnv, act: SkillAction) -> bool {
    if act.target == 0 {
        return false;
    }
    let tgt_slot = act.target - 1;
    if tgt_slot >= 3 {
        return false;
    }
    let target = &env.party[tgt_slot];
    if target.hp <= 0 || target.id <= 0 || target.np >= 100 {
        return false;
    }
    let tgt_spec = servant_spec(target.id);
    if tgt_spec.np_type == 2 {
        return false;
    }
    let np_color = (tgt_spec.np_color as usize).min(2);
    let buffs_target_np = match act.kind {
        SkillKind::Servant if act.servant < 3 && act.skill < 3 => {
            let s = &env.party[act.servant];
            let eff = skill_effect_for_form(servant_spec(s.id), act.skill, s.runtime.skill_form);
            eff.atk_up > 0
                || eff.np_dmg_up > 0
                || eff.np_dmg_boost > 0
                || eff.card_up[np_color] > 0
        }
        SkillKind::Master => env
            .mystic_code
            .and_then(|(mc_id, lv)| master_skill_effect(mc_id, lv, act.skill))
            .is_some_and(|eff| {
                eff.atk_up > 0 || eff.np_dmg_up > 0 || eff.card_up[np_color] > 0
            }),
        _ => false,
    };
    if !buffs_target_np {
        return false;
    }
    // Only exempt when at least one ready NP-charging skill remains that could charge `tgt_slot`.
    let has_ready_charger = env.party.iter().enumerate().any(|(pos, s)| {
        if s.hp <= 0 || s.id <= 0 || s.sleep_turns > 0 {
            return false;
        }
        let spec = servant_spec(s.id);
        (0..3).any(|sk| {
            if s.skill_cd[sk] > 0 {
                return false;
            }
            let eff = skill_effect_for_form(spec, sk, s.runtime.skill_form);
            if eff.np_cost > 0 && s.np < eff.np_cost {
                return false;
            }
            match eff.target {
                TargetMode::Party | TargetMode::SingleAlly => eff.np_charge > 0,
                TargetMode::OtherAllies => pos != tgt_slot && eff.np_charge > 0,
                TargetMode::SelfOnly => pos == tgt_slot && (eff.np_charge > 0 || eff.self_np_charge > 0),
                TargetMode::Enemy => false,
            }
        })
    });
    has_ready_charger
}

/// Enumerate all physically legal atomic skill actions from the current `BattleSimEnv` state.
pub(crate) fn legal_atomic_actions(env: &BattleSimEnv, auto_master_skill: bool) -> Vec<SkillAction> {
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
            let living_backline: Vec<usize> = env
                .backline
                .iter()
                .enumerate()
                .filter(|&(_, b)| b.id > 0 && b.hp > 0)
                .map(|(idx, _)| idx)
                .collect();
            for k in 0..3 {
                if env.master_skill_cd[k] > 0 {
                    continue;
                }
                let Some(eff) = master_skill_effect(mc_id, lv, k) else {
                    continue;
                };
                if eff.is_order_change {
                    for &f in &living_slots {
                        for &b in &living_backline {
                            out.push(SkillAction::order_change(k, f, b));
                        }
                    }
                    continue;
                }
                if eff.is_card_shuffle {
                    out.push(SkillAction::master(k, 0));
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

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Turn0Probe {
    pub(super) cleared: bool,
    pub(super) wave_advanced: bool,
    pub(super) progress: f64,
    pub(super) survived: bool,
    pub(super) living_allies_after: usize,
}

pub(super) fn ready_np_count(env: &BattleSimEnv) -> usize {
    env.party
        .iter()
        .filter(|s| s.id > 0 && s.hp > 0 && s.sleep_turns == 0 && s.np_sealed_turns == 0 && s.np >= 100)
        .count()
}

pub(super) fn np_deficit_to_100(env: &BattleSimEnv) -> i32 {
    env.party
        .iter()
        .filter(|s| s.id > 0 && s.hp > 0 && s.sleep_turns == 0)
        .map(|s| (100 - s.np).max(0))
        .sum()
}

pub(super) fn defense_flags_count(env: &BattleSimEnv) -> usize {
    let ally_def: usize = env
        .party
        .iter()
        .filter(|s| s.id > 0 && s.hp > 0)
        .map(|s| {
            usize::from(s.invul_turns > 0)
                + usize::from(s.solemn_def_turns > 0 && s.solemn_def_hits > 0)
                + usize::from(s.guts_turns > 0 && s.guts_hp > 0)
                + usize::from(s.taunt_turns > 0)
                + usize::from(s.total_def_up() > 0)
        })
        .sum();
    let enemy_cc: usize = env
        .current_enemies()
        .iter()
        .filter(|e| e.is_alive())
        .map(|e| usize::from(e.stunned_turns > 0) + usize::from(e.np_sealed_turns > 0))
        .sum();
    ally_def + enemy_cc
}

pub(super) fn wave_total_remaining_hp_and_bars(env: &BattleSimEnv) -> (i64, u32) {
    let mut hp_sum = 0i64;
    let mut bars_sum = 0u32;
    for en in env.current_enemies() {
        if en.is_alive() {
            hp_sum += en.hp as i64;
            bars_sum += en.break_bars as u32;
            for &bhp in &en.bar_hps {
                hp_sum += bhp.max(1) as i64;
            }
            if en.bar_hps.len() < en.break_bars as usize {
                let extra = (en.break_bars as usize) - en.bar_hps.len();
                hp_sum += (extra as i64) * (en.max_hp.max(1) as i64);
            }
        }
    }
    (hp_sum, bars_sum)
}

/// Lightweight single-turn physical probe (no multi-wave rollout) used for Single-Target
/// dominance pre-screening and Bucket 2 (Turn-0 progress) frontier tracking.
pub(super) fn turn0_physics_probe(
    env_after: &BattleSimEnv,
    keep_initial_hand: bool,
    auto_master_skill: bool,
    verify_min_roll: bool,
) -> Turn0Probe {
    let mut probe_env = env_after.clone_with_seed(CRN_SEEDS[0], keep_initial_hand);
    if verify_min_roll {
        probe_env.roll_mode = DamageRollMode::MinRoll;
    }
    let wave_before = probe_env.wave_idx;
    let (hp_before, _) = wave_total_remaining_hp_and_bars(&probe_env);
    probe_env.turn += 1;
    let mut pol = HeuristicPolicy::new().with_auto_master_skill(auto_master_skill);
    pol.begin_turn(&probe_env, probe_env.turn);
    pol.sync_active_buffs_from_env(&probe_env);
    let keys = pol.select_cards(&probe_env);
    let tgt = pol.target();
    probe_env.execute_cards(&keys, tgt);
    probe_env.finish_turn_phase();

    let cleared = probe_env.is_cleared();
    let wave_advanced = cleared || probe_env.wave_idx > wave_before;
    let progress = if wave_advanced {
        1.0
    } else if hp_before > 0 {
        let (hp_after, _) = wave_total_remaining_hp_and_bars(&probe_env);
        ((hp_before - hp_after).max(0) as f64 / hp_before as f64).clamp(0.0, 1.0)
    } else {
        wave_damage_ratio(&probe_env)
    };
    let living_allies_after = probe_env
        .party
        .iter()
        .filter(|s| s.id > 0 && s.hp > 0)
        .count()
        + probe_env
            .backline
            .iter()
            .filter(|s| s.id > 0 && s.hp > 0)
            .count();
    Turn0Probe {
        cleared,
        wave_advanced,
        progress,
        survived: !probe_env.is_defeated(),
        living_allies_after,
    }
}
