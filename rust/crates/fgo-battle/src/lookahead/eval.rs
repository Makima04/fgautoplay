//! Offline Mystic Code and Support Servant evaluators built on `LookaheadPolicy` rollouts.

use crate::sim_env::{BattleSimEnv, SimQuest, SimServant, run_episode};

use super::{DEFAULT_MAX_ROLLOUT_TURNS, LookaheadPolicy};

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
