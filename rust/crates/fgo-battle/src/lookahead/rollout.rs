//! Best-First Branch-and-Bound multi-wave rollout evaluator for `LookaheadPolicy`.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::mystic_codes::master_skill_effect;
use crate::policy::{BattlePolicy, SkillAction};
use crate::servants_data::servant_spec;
use crate::sim_env::BattleSimEnv;
use crate::skill_effects::skill_effect_for_form;
use crate::turn::HeuristicPolicy;

use super::action_space::{Turn0Probe, state_fingerprint, wave_total_remaining_hp_and_bars};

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

/// Generic T2+ rollout OrderChange heuristic: when an OrderChange master skill is ready and a
/// backline reserve servant holds ready offensive/NP/defensive utility, swap out a spent frontline
/// support (all skills on CD and not holding a ready attacking NP) so Turn-1 lookahead can evaluate
/// saving OrderChange for T2+.
fn try_rollout_order_change(env: &mut BattleSimEnv) -> bool {
    let Some((mc_id, lv)) = env.mystic_code else {
        return false;
    };
    let Some(oc_skill) = (0..3).find(|&k| {
        env.master_skill_cd[k] == 0
            && master_skill_effect(mc_id, lv, k).is_some_and(|e| e.is_order_change)
    }) else {
        return false;
    };
    let Some(back_idx) = env.backline.iter().enumerate().find_map(|(idx, b)| {
        if b.id <= 0 || b.hp <= 0 {
            return None;
        }
        let spec = servant_spec(b.id);
        let has_useful_ready = (0..3).any(|k| {
            if b.skill_cd[k] > 0 {
                return false;
            }
            let eff = skill_effect_for_form(spec, k, b.runtime.skill_form);
            eff.np_charge > 0
                || eff.atk_up > 0
                || eff.card_up != [0, 0, 0]
                || eff.np_dmg_up > 0
                || eff.np_dmg_boost > 0
                || eff.invul_turns > 0
                || eff.np_seal_turns > 0
                || eff.enemy_stun_turns > 0
        });
        has_useful_ready.then_some(idx)
    }) else {
        return false;
    };
    let Some(front_idx) = (0..3)
        .filter(|&i| {
            let s = &env.party[i];
            s.id > 0
                && s.hp > 0
                && s.skill_cd.iter().all(|&cd| cd > 0)
                && !(s.np >= 100 && s.np_type() != 2)
        })
        .max_by_key(|&i| {
            let s = &env.party[i];
            let is_support_np = i32::from(s.np_type() == 2);
            (is_support_np, -s.np)
        })
    else {
        return false;
    };
    env.apply_skill_action(SkillAction::order_change(oc_skill, front_idx, back_idx));
    true
}

pub(super) fn step_one_turn(env: &mut BattleSimEnv, spend_skills: bool, auto_master_skill: bool) {
    let mut pol = HeuristicPolicy::new().with_auto_master_skill(auto_master_skill);
    env.turn += 1;
    pol.begin_turn(env, env.turn);
    if spend_skills {
        for act in pol.skill_actions(env) {
            env.apply_skill_action(act);
        }
        if auto_master_skill && try_rollout_order_change(env) {
            pol.begin_turn(env, env.turn);
            for act in pol.skill_actions(env) {
                env.apply_skill_action(act);
            }
        }
    }
    pol.sync_active_buffs_from_env(env);
    let keys = pol.select_cards(env);
    let tgt = pol.target();
    env.execute_cards(&keys, tgt);
    env.finish_turn_phase();
}

pub(super) fn wave_damage_ratio(env: &BattleSimEnv) -> f64 {
    env.quest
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
        .unwrap_or(0.0)
}

/// Best-First Branch-and-Bound multi-wave rollout evaluator.
/// Always expands the path with the lowest admissible total-turn bound (`turns + remaining_waves`),
/// automatically backtracking to 2-turn wave clears whenever a greedy 1-turn clear stalls on Wave 3.
#[cfg(test)]
pub(crate) fn rollout_best_first_turns(
    turn0_env: BattleSimEnv,
    turn0_actions: &[SkillAction],
    auto_master_skill: bool,
    max_turns: u32,
) -> (bool, u32, usize, f64) {
    let (cleared, turns, wave_idx, dmg_ratio, _, _) =
        rollout_best_first_turns_with_probe(turn0_env, turn0_actions, auto_master_skill, max_turns);
    (cleared, turns, wave_idx, dmg_ratio)
}

pub(super) fn rollout_best_first_turns_with_probe(
    mut turn0_env: BattleSimEnv,
    turn0_actions: &[SkillAction],
    auto_master_skill: bool,
    max_turns: u32,
) -> (bool, u32, usize, f64, u32, Turn0Probe) {
    let skills_before = turn0_env.total_skills_cast;
    let wave_before = turn0_env.wave_idx;
    let (hp_before, _) = wave_total_remaining_hp_and_bars(&turn0_env);
    turn0_env.turn += 1;
    for &act in turn0_actions {
        turn0_env.apply_skill_action(act);
    }
    let mut t0_pol = HeuristicPolicy::new().with_auto_master_skill(auto_master_skill);
    t0_pol.begin_turn(&turn0_env, turn0_env.turn);
    t0_pol.sync_active_buffs_from_env(&turn0_env);
    let keys = t0_pol.select_cards(&turn0_env);
    let tgt = t0_pol.target();
    turn0_env.execute_cards(&keys, tgt);
    turn0_env.finish_turn_phase();

    let cleared_t0 = turn0_env.is_cleared();
    let wave_adv_t0 = cleared_t0 || turn0_env.wave_idx > wave_before;
    let progress_t0 = if wave_adv_t0 {
        1.0
    } else if hp_before > 0 {
        let (hp_after, _) = wave_total_remaining_hp_and_bars(&turn0_env);
        ((hp_before - hp_after).max(0) as f64 / hp_before as f64).clamp(0.0, 1.0)
    } else {
        wave_damage_ratio(&turn0_env)
    };
    let living_allies_t0 = turn0_env
        .party
        .iter()
        .filter(|s| s.id > 0 && s.hp > 0)
        .count()
        + turn0_env
            .backline
            .iter()
            .filter(|s| s.id > 0 && s.hp > 0)
            .count();
    let t0_probe = Turn0Probe {
        cleared: cleared_t0,
        wave_advanced: wave_adv_t0,
        progress: progress_t0,
        survived: !turn0_env.is_defeated(),
        living_allies_after: living_allies_t0,
    };

    if turn0_env.is_cleared() {
        return (
            true,
            turn0_env.turn,
            turn0_env.wave_idx,
            1.0,
            turn0_env.total_skills_cast.saturating_sub(skills_before),
            t0_probe,
        );
    }
    if turn0_env.is_defeated() {
        return (
            false,
            turn0_env.turn,
            turn0_env.wave_idx,
            wave_damage_ratio(&turn0_env),
            turn0_env.total_skills_cast.saturating_sub(skills_before),
            t0_probe,
        );
    }

    let total_waves = turn0_env.quest.waves.len();
    let rem0 = total_waves.saturating_sub(turn0_env.wave_idx) as u32;
    let mut best_fail_wave = turn0_env.wave_idx;
    let mut best_fail_dmg = wave_damage_ratio(&turn0_env);
    let mut best_fail_skills = turn0_env.total_skills_cast.saturating_sub(skills_before);
    let mut heap = BinaryHeap::new();
    heap.push(BfNode {
        f_bound: turn0_env.turn + rem0,
        wave_idx: turn0_env.wave_idx,
        skills_cast: turn0_env.total_skills_cast,
        env: turn0_env,
    });

    let mut best_clear_turns = max_turns + 1;
    let mut best_clear_skills = u32::MAX;
    let mut expansions = 0u32;
    const MAX_BF_EXPANSIONS: u32 = 24;

    let mut record_fail = |env: &BattleSimEnv| {
        let dmg_ratio = wave_damage_ratio(env);
        if (env.wave_idx, (dmg_ratio * 100_000.0) as i64)
            > (best_fail_wave, (best_fail_dmg * 100_000.0) as i64)
        {
            best_fail_wave = env.wave_idx;
            best_fail_dmg = dmg_ratio;
            best_fail_skills = env.total_skills_cast.saturating_sub(skills_before);
        }
    };

    while let Some(node) = heap.pop() {
        if node.f_bound >= best_clear_turns {
            break;
        }
        if node.env.turn >= max_turns || expansions >= MAX_BF_EXPANSIONS {
            if best_clear_turns > max_turns {
                record_fail(&node.env);
            }
            continue;
        }
        expansions += 1;

        let is_final_wave = node.env.wave_idx + 1 >= total_waves;
        let modes: &[bool] = if is_final_wave {
            &[true]
        } else {
            &[true, false]
        };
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
                let skills_used = next_env.total_skills_cast.saturating_sub(skills_before);
                if (next_env.turn, skills_used) < (best_clear_turns, best_clear_skills) {
                    best_clear_turns = next_env.turn;
                    best_clear_skills = skills_used;
                }
                continue;
            }
            if next_env.is_defeated() {
                if best_clear_turns > max_turns {
                    record_fail(&next_env);
                }
                continue;
            }
            let rem = total_waves.saturating_sub(next_env.wave_idx) as u32;
            let f = next_env.turn + rem;
            if f < best_clear_turns && next_env.turn < max_turns {
                if best_clear_turns > max_turns {
                    record_fail(&next_env);
                }
                heap.push(BfNode {
                    f_bound: f,
                    wave_idx: next_env.wave_idx,
                    skills_cast: next_env.total_skills_cast,
                    env: next_env,
                });
            } else if best_clear_turns > max_turns {
                record_fail(&next_env);
            }
        }
    }

    if best_clear_turns <= max_turns {
        (
            true,
            best_clear_turns,
            total_waves,
            1.0,
            best_clear_skills,
            t0_probe,
        )
    } else {
        (
            false,
            max_turns,
            best_fail_wave,
            best_fail_dmg,
            best_fail_skills,
            t0_probe,
        )
    }
}
