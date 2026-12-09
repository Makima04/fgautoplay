//! Online multi-wave lookahead battle policy (Atomic Skill Beam Search + Best-First Multi-Wave
//! Branch-and-Bound over `BattleSimEnv` with Common Random Numbers).
//!
//! Instead of hand-coded servant rules or legacy macro templates, each turn builds a live
//! `BattleSimEnv` snapshot from `BattleVision` (real ATK/NP/CE/skill-lv/HP/CD + upcoming waves
//! from `QuestIntelBank`), searches legal atomic skill sequences via 3-Bucket State-Deduped
//! Beam Search (with exact state-diff no-op pruning, lossless POR, and Turn-0 pre-screen), and
//! evaluates finalists across `K` shared random card-deal seeds strictly by the minimalist
//! terminal objective:
//!
//!   win_rate >> -avg_turns >> -skills_cast_t0 >> -remaining_cd_t0

mod action_space;
mod eval;
mod rollout;
#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use crate::mystic_codes::master_skill_effect;
use crate::policy::{BattlePolicy, BattleVision, SkillAction, SkillKind, TurnPlanSummary};
use crate::sim_env::{BattleSimEnv, DamageRollMode, TimedBuff};
use crate::skill_effects::{TargetMode, find_exact_profile, skill_effect_for_form};
use crate::turn::{ActiveBuffs, CardPlanHint, Turn, scale_by_skill_lv};

pub use self::eval::{
    MysticCodeScore, SupportSimCandidate, SupportSimScore, evaluate_mystic_codes,
    evaluate_support_candidates,
};
pub(crate) use self::action_space::{
    format_atomic_actions, is_order_sensitive, is_physical_noop, legal_atomic_actions,
};
use self::action_space::{
    Turn0Probe, canonical_por_key, defense_flags_count, has_cd_reduction_delta,
    is_uncharged_np_buff_target, np_deficit_to_100, post_drain_refill_ready,
    pre_drain_charge_progress, ready_np_count, state_fingerprint, turn0_physics_probe,
};
#[cfg(test)]
use self::rollout::rollout_best_first_turns;
use self::rollout::{rollout_best_first_turns_with_probe, step_one_turn};

pub(super) const CRN_SEEDS: [u64; 6] = [11, 29, 47, 71, 103, 137];
pub(super) const DEFAULT_MAX_ROLLOUT_TURNS: u32 = 15;

#[derive(Debug, Clone)]
pub struct MacroEval {
    pub actions_label: String,
    pub win_rate: f64,
    pub avg_turns: f64,
    pub avg_hp_ratio: f64,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct TrackedDefense {
    invul_turns: u8,
    taunt_turns: u8,
    guts_turns: u8,
    guts_hp: i32,
}

/// Deterministic search budget controls.
///
/// The node ceiling is the reproducibility boundary: tests disable the wall-clock cut
/// (`time_budget_ms = f64::INFINITY`) and rely on `max_nodes`, so results do not change
/// with CPU load. Production keeps the 400ms wall-clock budget as the primary limiter and
/// uses `max_nodes` only as a hard safety valve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchLimits {
    /// Wall-clock upper bound; `f64::INFINITY` disables time-based truncation.
    pub time_budget_ms: f64,
    /// Hard ceiling on expensive child-rollout evaluations; `0` is treated as `1`.
    pub max_nodes: usize,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            time_budget_ms: 400.0,
            max_nodes: 4096,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SearchStats {
    /// Expensive child-rollout evaluations performed in the beam search.
    pub expanded_nodes: usize,
    /// Deepest depth entered (0 when the initial `SaveAll` evaluation was already optimal).
    pub depth_reached: usize,
    /// Total pure-search wall time, including the finalist verification pass.
    pub elapsed_ms: f64,
    pub stopped_by_time: bool,
    pub stopped_by_nodes: bool,
}

fn default_search_limits() -> SearchLimits {
    if cfg!(test) {
        // Unit tests must be load-independent. The beam is 8 wide × 10 deep and the natural
        // maximum is well under 2048 child rollouts, so this ceiling doubles as "run to
        // completion" while still bounding pathological cases.
        SearchLimits {
            time_budget_ms: f64::INFINITY,
            max_nodes: 2048,
        }
    } else {
        SearchLimits::default()
    }
}

pub struct LookaheadPolicy {
    turn: Turn,
    tracked_buffs: [Vec<TimedBuff>; 3],
    tracked_def: [TrackedDefense; 3],
    auto_master_skill: bool,
    verify_min_roll: bool,
    rollout_seeds: usize,
    max_rollout_turns: u32,
    search_limits: SearchLimits,
    last_search_stats: SearchStats,
    chosen_label: String,
    last_evals: Vec<MacroEval>,
    last_elapsed_ms: f64,
    last_vision_ms: f64,
    last_snapshot_summary: String,
    /// Cross-battle cache of winning atomic skill sequences keyed by setup fingerprint.
    /// Persists across `reset()` so identical setups prioritize proven paths first.
    path_cache: HashMap<u64, Vec<Vec<SkillAction>>>,
    /// Card-lock owner already activated earlier in the current turn (persists across `replan_skills`).
    active_card_lock_slot: Option<usize>,
    /// Compact Top-3 Phase-2 card candidate diagnostic (`top=[813:2.0T/58%, ...]`).
    last_card_eval_summary: String,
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
            tracked_def: [TrackedDefense::default(); 3],
            auto_master_skill: false,
            verify_min_roll: false,
            rollout_seeds: CRN_SEEDS.len(),
            max_rollout_turns: DEFAULT_MAX_ROLLOUT_TURNS,
            search_limits: default_search_limits(),
            last_search_stats: SearchStats::default(),
            chosen_label: "SaveAll".to_string(),
            last_evals: Vec::new(),
            last_elapsed_ms: 0.0,
            last_vision_ms: 0.0,
            last_snapshot_summary: String::new(),
            path_cache: HashMap::new(),
            active_card_lock_slot: None,
            last_card_eval_summary: String::new(),
        }
    }

    pub fn with_auto_master_skill(mut self, enabled: bool) -> Self {
        self.auto_master_skill = enabled;
        self.turn.auto_master_skill = enabled;
        self
    }

    pub fn with_verify_min_roll(mut self, enabled: bool) -> Self {
        self.verify_min_roll = enabled;
        self
    }

    pub fn with_rollout_seeds(mut self, seeds: usize) -> Self {
        self.rollout_seeds = seeds.clamp(1, CRN_SEEDS.len());
        self
    }

    /// Override search budgets. Production callers normally keep the default; tests pass
    /// `SearchLimits { time_budget_ms: f64::INFINITY, max_nodes: N }` for reproducibility.
    pub fn with_search_limits(mut self, limits: SearchLimits) -> Self {
        self.search_limits = limits;
        self
    }

    pub fn search_limits(&self) -> SearchLimits {
        self.search_limits
    }

    pub fn last_search_stats(&self) -> SearchStats {
        self.last_search_stats
    }

    pub fn chosen_label(&self) -> &str {
        &self.chosen_label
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
        for d in &mut self.tracked_def {
            d.invul_turns = d.invul_turns.saturating_sub(1);
            d.taunt_turns = d.taunt_turns.saturating_sub(1);
            d.guts_turns = d.guts_turns.saturating_sub(1);
            if d.guts_turns == 0 {
                d.guts_hp = 0;
            }
        }
    }

    fn apply_tracked_def(&self, env: &mut BattleSimEnv) {
        for i in 0..3 {
            let d = self.tracked_def[i];
            if d.invul_turns > 0 {
                env.party[i].invul_turns = env.party[i].invul_turns.max(d.invul_turns);
            }
            if d.taunt_turns > 0 {
                env.party[i].taunt_turns = env.party[i].taunt_turns.max(d.taunt_turns);
            }
            if d.guts_turns > 0 && d.guts_hp > 0 && env.party[i].guts_turns == 0 {
                env.party[i].guts_turns = d.guts_turns;
                env.party[i].guts_hp = d.guts_hp;
            }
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
                    if eff.invul_turns > 0 || eff.taunt_turns > 0 || eff.guts_hp > 0 {
                        let apply_def = |d: &mut TrackedDefense| {
                            if eff.invul_turns > 0 {
                                d.invul_turns = d.invul_turns.max(eff.invul_turns);
                            }
                            if eff.taunt_turns > 0 {
                                d.taunt_turns = d.taunt_turns.max(eff.taunt_turns);
                            }
                            if eff.guts_hp > 0 && d.guts_turns == 0 {
                                d.guts_hp = eff.guts_hp;
                                d.guts_turns = eff.buff_turns.max(3);
                            }
                        };
                        match eff.target {
                            TargetMode::Party | TargetMode::Enemy => {
                                for i in 0..3 {
                                    if self.turn.servants[i].id != 0 {
                                        apply_def(&mut self.tracked_def[i]);
                                    }
                                }
                            }
                            TargetMode::OtherAllies => {
                                for i in 0..3 {
                                    if i != act.servant && self.turn.servants[i].id != 0 {
                                        apply_def(&mut self.tracked_def[i]);
                                    }
                                }
                            }
                            TargetMode::SingleAlly => {
                                let r = act.target.saturating_sub(1).min(2);
                                apply_def(&mut self.tracked_def[r]);
                            }
                            TargetMode::SelfOnly => {
                                apply_def(&mut self.tracked_def[act.servant]);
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
                        ..Default::default()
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
                            if eff.invul_turns > 0 || eff.guts_hp > 0 {
                                let apply_def = |d: &mut TrackedDefense| {
                                    if eff.invul_turns > 0 {
                                        d.invul_turns = d.invul_turns.max(eff.invul_turns);
                                    }
                                    if eff.guts_hp > 0 && d.guts_turns == 0 {
                                        d.guts_hp = eff.guts_hp;
                                        d.guts_turns = eff.buff_turns.max(3);
                                    }
                                };
                                match eff.target {
                                    TargetMode::Party | TargetMode::Enemy | TargetMode::OtherAllies => {
                                        for i in 0..3 {
                                            if self.turn.servants[i].id != 0 {
                                                apply_def(&mut self.tracked_def[i]);
                                            }
                                        }
                                    }
                                    TargetMode::SingleAlly | TargetMode::SelfOnly => {
                                        let r = act.target.saturating_sub(1).min(2);
                                        apply_def(&mut self.tracked_def[r]);
                                    }
                                }
                            }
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

    fn evaluate_card_candidate(
        &self,
        base_env: &BattleSimEnv,
        keys: &str,
        initial_target: i32,
        seeds: usize,
    ) -> (f64, f64, f64) {
        let k = seeds.max(1).min(CRN_SEEDS.len());
        let mut total_seed_score = 0.0_f64;
        let mut clears = 0usize;
        let mut total_turns = 0u32;
        let mut total_clear_nps = 0u32;
        let mut total_t0_progress = 0.0_f64;
        let init_wave = base_env.wave_idx;
        let init_wave_hp: i64 = base_env
            .current_enemies()
            .iter()
            .map(|e| e.hp.max(0) as i64)
            .sum();
        for &seed in CRN_SEEDS.iter().take(k) {
            let mut env = base_env.clone_with_seed(seed, true);
            if self.verify_min_roll {
                env.roll_mode = DamageRollMode::MinRoll;
            }
            let nps_before = env.total_nps_cast;
            env.turn += 1;
            env.execute_cards(keys, initial_target);
            env.finish_turn_phase();
            let t0_progress = if env.wave_idx > init_wave {
                1.0
            } else if init_wave_hp > 0 {
                let rem_hp: i64 = env
                    .current_enemies()
                    .iter()
                    .map(|e| e.hp.max(0) as i64)
                    .sum();
                ((init_wave_hp - rem_hp).max(0) as f64) / (init_wave_hp as f64)
            } else {
                0.0
            };
            total_t0_progress += t0_progress;

            while !env.is_cleared() && !env.is_defeated() && env.turn < self.max_rollout_turns {
                step_one_turn(&mut env, true, self.auto_master_skill);
            }
            total_turns = total_turns.saturating_add(env.turn);
            if env.is_cleared() {
                clears += 1;
                total_clear_nps = total_clear_nps
                    .saturating_add(env.total_nps_cast.saturating_sub(nps_before));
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
        // Penalize TOTAL NPs fired across the entire rollout so cross-wave & overkill NP
        // conservation stays intact. On the final wave, use a gentle tie-breaker penalty (5.0)
        // so guaranteed 1T facecard clears still conserve NPs (tied t0_progress = 1.0) while
        // multi-turn final bosses fire ready NPs immediately instead of procrastinating.
        let is_final_wave = base_env.wave_idx + 1 >= base_env.quest.waves.len();
        let per_np_penalty = if is_final_wave { 5.0 } else { 50.0 };
        let np_penalty = if clears > 0 {
            ((total_clear_nps as f64) / (clears as f64)) * per_np_penalty
        } else {
            0.0
        };
        let avg_t0 = total_t0_progress / (k as f64);
        let avg_turns = (total_turns as f64) / (k as f64);
        let t0_bonus = avg_t0 * 30.0;
        (total_seed_score / (k as f64) - np_penalty + t0_bonus, avg_turns, avg_t0)
    }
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

impl LookaheadPolicy {
    /// Evaluate an arbitrary atomic skill sequence across `k` CRN seeds using Best-First
    /// Multi-Wave Branch-and-Bound, scored strictly by `win_rate >> -avg_turns >> -skills`.
    #[cfg(test)]
    fn evaluate_atomic_sequence(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        actions: &[SkillAction],
        k_seeds: usize,
    ) -> MacroEval {
        self.evaluate_atomic_sequence_with_probe(
            base_env,
            keep_initial_hand,
            actions,
            k_seeds,
            None,
        )
        .0
    }

    fn evaluate_atomic_sequence_with_probe(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        actions: &[SkillAction],
        k_seeds: usize,
        rollout_cache: Option<&mut HashMap<(u64, u64), (bool, u32, usize, f64, Turn0Probe)>>,
    ) -> (MacroEval, Turn0Probe) {
        let k = k_seeds.clamp(1, CRN_SEEDS.len());
        let mut clears = 0u32;
        let mut total_turns = 0u32;
        let mut total_seed_score = 0.0_f64;
        let mut first_probe = Turn0Probe::default();

        let mut cd_probe = base_env.clone();
        for &act in actions {
            cd_probe.apply_skill_action(act);
        }
        let post_fp = state_fingerprint(&cd_probe);
        let mut cache_opt = rollout_cache;

        for (s_idx, &seed) in CRN_SEEDS[..k].iter().enumerate() {
            let (cleared, turns, wave_idx, dmg_ratio, probe) =
                if let Some(cached) = cache_opt.as_deref().and_then(|c| c.get(&(post_fp, seed)).copied()) {
                    cached
                } else {
                    let mut env = base_env.clone_with_seed(seed, keep_initial_hand);
                    if self.verify_min_roll {
                        env.roll_mode = DamageRollMode::MinRoll;
                    }
                    let res = rollout_best_first_turns_with_probe(
                        env,
                        actions,
                        self.auto_master_skill,
                        DEFAULT_MAX_ROLLOUT_TURNS,
                    );
                    if let Some(c) = cache_opt.as_deref_mut() {
                        c.insert((post_fp, seed), res);
                    }
                    res
                };
            if s_idx == 0 {
                first_probe = probe;
            }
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
        let remaining_cd_t0: i32 = cd_probe
            .party
            .iter()
            .filter(|s| s.hp > 0 && s.id > 0)
            .flat_map(|s| s.skill_cd)
            .map(|c| c as i32)
            .sum::<i32>()
            + cd_probe.master_skill_cd.iter().map(|&c| c as i32).sum::<i32>();
        // Tiny last-place tie-breaker: fewer skill taps, then lower remaining CD (so
        // cooldown-consuming skills fire before `cd_reduce` on exact win_rate+turns ties,
        // and short-CD servant skills beat 15T Master skills on exact ties).
        let score = total_seed_score / (k as f64)
            - (actions.len() as f64) * 5.0
            - (remaining_cd_t0 as f64) * 0.05;
        (
            MacroEval {
                actions_label: format_atomic_actions(actions),
                win_rate,
                avg_turns,
                avg_hp_ratio: 1.0,
                score,
            },
            first_probe,
        )
    }

    /// Canonical setup key for cross-battle path caching (party IDs/forms, backline IDs,
    /// mystic code, wave index/count, min-roll verification mode, and enemy HP buckets).
    fn strategy_cache_key(&self, base_env: &BattleSimEnv) -> u64 {
        let mut h = DefaultHasher::new();
        for s in &base_env.party {
            s.id.hash(&mut h);
            s.runtime.skill_form.hash(&mut h);
            (s.np >= 100).hash(&mut h);
        }
        for b in &base_env.backline {
            b.id.hash(&mut h);
            (b.hp > 0).hash(&mut h);
        }
        base_env.mystic_code.map(|(id, _)| id).hash(&mut h);
        self.verify_min_roll.hash(&mut h);
        self.turn.stage.hash(&mut h);
        base_env.quest.waves.len().hash(&mut h);
        for en in base_env.current_enemies() {
            (en.hp / 2_000).hash(&mut h);
            en.break_bars.hash(&mut h);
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

    /// Zero-rule, zero-magic-weight Atomic Skill Beam Search (Depth 0..=8, time-budgeted):
    /// - Exact state-diff no-op pruning (`is_physical_noop`)
    /// - Lossless Partial-Order Reduction (`is_order_sensitive`)
    /// - Turn-0 Single-Target dominance pre-screen (`turn0_physics_probe`)
    /// - Strict parent dominance gate into the Top-5 finalist pool (`eval.score > parent.score`)
    /// - 3 orthogonal physics frontier buckets:
    ///   1. Terminal outcome (`win_rate >> -avg_turns`)
    ///   2. Turn-0 real wave/damage progress
    ///   3. Discrete threshold / non-monotonic stepping stones
    fn search_atomic_skill_plan(
        &self,
        base_env: &BattleSimEnv,
        keep_initial_hand: bool,
        cache_key: u64,
        t_start: Instant,
    ) -> (Vec<SkillAction>, MacroEval, Vec<MacroEval>, SearchStats) {
        const MAX_DEPTH: usize = 10;
        const W_TERMINAL: usize = 3;
        const W_TURN0: usize = 2;
        const W_STEPPING: usize = 3;
        const W_TOTAL: usize = W_TERMINAL + W_TURN0 + W_STEPPING;
        let limits = self.search_limits;
        let max_nodes = limits.max_nodes.max(1);
        let mut expanded_nodes = 0usize;
        let mut depth_reached = 0usize;
        let mut stopped_by_time = false;
        let mut stopped_by_nodes = false;

        #[derive(Clone)]
        struct BeamNode {
            seq: Vec<SkillAction>,
            env: BattleSimEnv,
            eval: MacroEval,
            prev_comm: Option<(u8, SkillAction)>,
            probe: Turn0Probe,
            pre_drain_charge_gain: i32,
            post_drain_refill_ready: bool,
            np_drained_step: bool,
            structural_step: bool,
            ready_np_delta: usize,
            np_deficit_reduced: i32,
            defense_delta: usize,
            cd_reduced: bool,
        }

        let remaining_waves = base_env
            .quest
            .waves
            .len()
            .saturating_sub(base_env.wave_idx)
            .max(1) as f64;
        let fast_k = self.rollout_seeds.min(2).max(1);

        let mut visited_fps: HashSet<u64> = HashSet::new();
        visited_fps.insert(state_fingerprint(base_env));
        let mut rollout_cache: HashMap<(u64, u64), (bool, u32, usize, f64, Turn0Probe)> =
            HashMap::new();

        let (eval0, probe0) = self.evaluate_atomic_sequence_with_probe(
            base_env,
            keep_initial_hand,
            &[],
            fast_k,
            Some(&mut rollout_cache),
        );
        let mut all_candidates: Vec<(Vec<SkillAction>, MacroEval)> =
            vec![(Vec::new(), eval0.clone())];
        // Candidates that tie `SaveAll` on `fast_k=2` `(win_rate, avg_turns)` while making
        // substantial real Turn-0 progress (e.g. wave advance or +8% wave HP damage). Sending
        // top tied-progress sequences to 6-seed finalist verification prevents `fast_k=2` luck
        // from prematurely eliminating reliable skill lines when `SaveAll` degrades on seeds 2..6.
        let mut tied_progress_candidates: Vec<(Vec<SkillAction>, Turn0Probe)> = Vec::new();
        let mut frontier: Vec<BeamNode> = vec![BeamNode {
            seq: Vec::new(),
            env: base_env.clone(),
            eval: eval0.clone(),
            prev_comm: None,
            probe: probe0,
            pre_drain_charge_gain: 0,
            post_drain_refill_ready: false,
            np_drained_step: false,
            structural_step: false,
            ready_np_delta: 0,
            np_deficit_reduced: 0,
            defense_delta: 0,
            cd_reduced: false,
        }];

        // Priority-seed proven winning paths from prior battles with the same setup.
        if let Some(cached_paths) = self.path_cache.get(&cache_key) {
            for cached_seq in cached_paths {
                let mut cur_env = base_env.clone();
                let mut valid_seq = Vec::new();
                let mut prev_comm: Option<(u8, SkillAction)> = None;
                for &act in cached_seq {
                    if legal_atomic_actions(&cur_env, self.auto_master_skill).contains(&act) {
                        let order_sens = is_order_sensitive(&cur_env, act);
                        let por_key = canonical_por_key(&cur_env, act);
                        let mut next_env = cur_env.clone();
                        next_env.apply_skill_action(act);
                        if is_physical_noop(&cur_env, &next_env) {
                            break;
                        }
                        cur_env = next_env;
                        valid_seq.push(act);
                        prev_comm = if order_sens { None } else { Some(por_key) };
                    } else {
                        break;
                    }
                }
                if !valid_seq.is_empty() && visited_fps.insert(state_fingerprint(&cur_env)) {
                    let (eval, probe) = self.evaluate_atomic_sequence_with_probe(
                        base_env,
                        keep_initial_hand,
                        &valid_seq,
                        fast_k,
                        Some(&mut rollout_cache),
                    );
                    if eval.score > eval0.score {
                        all_candidates.push((valid_seq.clone(), eval.clone()));
                    }
                    frontier.push(BeamNode {
                        seq: valid_seq,
                        env: cur_env,
                        eval,
                        prev_comm,
                        probe,
                        pre_drain_charge_gain: 0,
                        post_drain_refill_ready: false,
                        np_drained_step: false,
                        structural_step: false,
                        ready_np_delta: 0,
                        np_deficit_reduced: 0,
                        defense_delta: 0,
                        cd_reduced: false,
                    });
                }
            }
        }

        // Only early-stop at the exact physical lower bound: 100% clear in `remaining_waves` turns.
        // When `SaveAll` hits the lower bound on `fast_k=2` for multi-wave or stochastic turns,
        // verify it on all `self.rollout_seeds` first so a lucky 2-seed roll never skips beam search.
        let hits_physical_lower_bound = |e: &MacroEval| -> bool {
            e.win_rate >= 1.0 && e.avg_turns <= remaining_waves + 0.01
        };

        let mut already_optimal = all_candidates
            .iter()
            .any(|(seq, e)| !seq.is_empty() && hits_physical_lower_bound(e));
        if !already_optimal && hits_physical_lower_bound(&eval0) {
            let deterministic_1t =
                remaining_waves <= 1.01 && keep_initial_hand && self.verify_min_roll;
            if deterministic_1t || self.rollout_seeds <= fast_k {
                already_optimal = true;
            } else {
                let (full_eval0, _) = self.evaluate_atomic_sequence_with_probe(
                    base_env,
                    keep_initial_hand,
                    &[],
                    self.rollout_seeds,
                    Some(&mut rollout_cache),
                );
                already_optimal = hits_physical_lower_bound(&full_eval0);
            }
        }

        if !already_optimal {
            for depth in 1..=MAX_DEPTH {
                if depth > 1
                    && limits.time_budget_ms.is_finite()
                    && t_start.elapsed().as_secs_f64() * 1000.0 >= limits.time_budget_ms
                {
                    stopped_by_time = true;
                    break;
                }
                if expanded_nodes >= max_nodes {
                    stopped_by_nodes = true;
                    break;
                }
                depth_reached = depth;
                let mut next_layer: Vec<BeamNode> = Vec::new();
                'layer: for parent in &frontier {
                    let parent_ready_np = ready_np_count(&parent.env);
                    let parent_np_def = np_deficit_to_100(&parent.env);
                    let parent_def_flags = defense_flags_count(&parent.env);

                    struct PendingChild {
                        act: SkillAction,
                        por_key: (u8, SkillAction),
                        next_env: BattleSimEnv,
                        fp: u64,
                        pre_drain_charge_gain: i32,
                        post_drain_refill_ready: bool,
                        np_drained_step: bool,
                        order_sens: bool,
                        ready_np_delta: usize,
                        np_deficit_reduced: i32,
                        defense_delta: usize,
                        cd_reduced: bool,
                        probe: Option<Turn0Probe>,
                    }

                    // 1. Enumerate legal actions + Lossless POR + Exact State-Diff No-Op Pruning.
                    let mut pending: Vec<PendingChild> = Vec::new();
                    for act in legal_atomic_actions(&parent.env, self.auto_master_skill) {
                        let order_sens = is_order_sensitive(&parent.env, act);
                        let por_key = canonical_por_key(&parent.env, act);
                        if !order_sens && parent.prev_comm.is_some_and(|p| por_key <= p) {
                            continue;
                        }
                        let mut next_env = parent.env.clone();
                        next_env.apply_skill_action(act);
                        if is_physical_noop(&parent.env, &next_env) {
                            continue;
                        }
                        let fp = state_fingerprint(&next_env);
                        if visited_fps.contains(&fp) {
                            continue;
                        }
                        let pre_drain_charge_gain = pre_drain_charge_progress(&parent.env, &next_env);
                        let post_drain_refill_ready = post_drain_refill_ready(&parent.env, &next_env);
                        let np_drained_step = (0..3).any(|i| {
                            parent.env.party[i].id > 0
                                && parent.env.party[i].id == next_env.party[i].id
                                && next_env.party[i].np < parent.env.party[i].np
                        });
                        let ready_np_delta = ready_np_count(&next_env).saturating_sub(parent_ready_np);
                        let np_deficit_reduced = (parent_np_def - np_deficit_to_100(&next_env)).max(0);
                        let defense_delta = defense_flags_count(&next_env).saturating_sub(parent_def_flags);
                        let cd_reduced = has_cd_reduction_delta(&parent.env, &next_env);
                        pending.push(PendingChild {
                            act,
                            por_key,
                            next_env,
                            fp,
                            pre_drain_charge_gain,
                            post_drain_refill_ready,
                            np_drained_step,
                            order_sens,
                            ready_np_delta,
                            np_deficit_reduced,
                            defense_delta,
                            cd_reduced,
                            probe: None,
                        });
                    }

                    // 2. Turn-0 Physics Pre-Screen for multi-target SingleAlly groups `(kind, servant, skill)`:
                    //    Prune strictly dominated target clones before running expensive multi-wave CRN rollouts.
                    let mut group_indices: HashMap<(SkillKind, usize, usize), Vec<usize>> = HashMap::new();
                    for (idx, child) in pending.iter().enumerate() {
                        if child.act.target > 0 {
                            group_indices
                                .entry((child.act.kind, child.act.servant, child.act.skill))
                                .or_default()
                                .push(idx);
                        }
                    }
                    let mut keep_mask = vec![true; pending.len()];
                    for indices in group_indices.values() {
                        if indices.len() <= 1 {
                            continue;
                        }
                        for &idx in indices {
                            let p = turn0_physics_probe(
                                &pending[idx].next_env,
                                keep_initial_hand,
                                self.auto_master_skill,
                                self.verify_min_roll,
                            );
                            pending[idx].probe = Some(p);
                        }
                        let best_cleared = indices
                            .iter()
                            .any(|&i| pending[i].probe.is_some_and(|p| p.cleared));
                        let best_wave_adv = indices
                            .iter()
                            .any(|&i| pending[i].probe.is_some_and(|p| p.wave_advanced));
                        let best_progress = indices
                            .iter()
                            .filter_map(|&i| pending[i].probe.map(|p| p.progress))
                            .fold(0.0_f64, f64::max);
                        let best_living = indices
                            .iter()
                            .filter_map(|&i| pending[i].probe.map(|p| p.living_allies_after))
                            .max()
                            .unwrap_or(0);

                        for &idx in indices {
                            let c = &pending[idx];
                            let p = c.probe.unwrap();
                            let non_dominated_t0 = (p.cleared == best_cleared)
                                && (p.wave_advanced == best_wave_adv)
                                && (p.progress + 1e-4 >= best_progress)
                                || (p.living_allies_after > parent.probe.living_allies_after
                                    && p.living_allies_after >= best_living);
                            let crossed_threshold = c.ready_np_delta > 0
                                || c.np_deficit_reduced > 0
                                || c.cd_reduced
                                || (c.defense_delta > 0 && !best_cleared);
                            let uncharged_np_beneficiary =
                                is_uncharged_np_buff_target(&parent.env, c.act);
                            if !non_dominated_t0
                                && !crossed_threshold
                                && !uncharged_np_beneficiary
                            {
                                keep_mask[idx] = false;
                            }
                        }
                    }

                    // 3. Evaluate surviving children via CRN Best-First multi-wave rollout.
                    for (idx, child) in pending.into_iter().enumerate() {
                        if !keep_mask[idx] {
                            continue;
                        }
                        if depth > 1
                            && limits.time_budget_ms.is_finite()
                            && t_start.elapsed().as_secs_f64() * 1000.0 >= limits.time_budget_ms
                        {
                            stopped_by_time = true;
                            break 'layer;
                        }
                        if expanded_nodes >= max_nodes {
                            stopped_by_nodes = true;
                            break 'layer;
                        }
                        if !visited_fps.insert(child.fp) {
                            continue;
                        }
                        expanded_nodes += 1;
                        let mut next_seq = parent.seq.clone();
                        next_seq.push(child.act);
                        let (eval, rollout_probe) = self.evaluate_atomic_sequence_with_probe(
                            base_env,
                            keep_initial_hand,
                            &next_seq,
                            fast_k,
                            Some(&mut rollout_cache),
                        );
                        let probe = child.probe.unwrap_or(rollout_probe);
                        // Strict Parent Dominance Gate: only children strictly outscoring their
                        // parent enter the Top-5 finalist pool (prevents useless trailing clones).
                        if eval.score > parent.eval.score {
                            all_candidates.push((next_seq.clone(), eval.clone()));
                        } else if self.rollout_seeds > fast_k
                            && (eval.win_rate - eval0.win_rate).abs() < 1e-6
                            && eval.avg_turns <= eval0.avg_turns + 0.01
                            && ((probe.cleared && !probe0.cleared)
                                || (probe.wave_advanced && !probe0.wave_advanced)
                                || probe.progress >= probe0.progress + 0.08)
                        {
                            tied_progress_candidates.push((next_seq.clone(), probe));
                        }
                        let next_prev_comm = if child.order_sens {
                            None
                        } else {
                            Some(child.por_key)
                        };
                        next_layer.push(BeamNode {
                            seq: next_seq,
                            env: child.next_env,
                            eval,
                            prev_comm: next_prev_comm,
                            probe,
                            pre_drain_charge_gain: child.pre_drain_charge_gain,
                            post_drain_refill_ready: child.post_drain_refill_ready,
                            np_drained_step: child.np_drained_step,
                            structural_step: child.order_sens,
                            ready_np_delta: child.ready_np_delta,
                            np_deficit_reduced: child.np_deficit_reduced,
                            defense_delta: child.defense_delta,
                            cd_reduced: child.cd_reduced,
                        });
                    }
                }
                if next_layer.is_empty() {
                    break;
                }
                // Early-stop ONLY when a candidate strictly beating its parent hits the exact
                // physical lower bound (`remaining_waves` turns, 100% clear).
                if all_candidates
                    .iter()
                    .any(|(_, e)| hits_physical_lower_bound(e))
                {
                    break;
                }

                // 3 Orthogonal Physics Frontier Buckets (zero magic potential weights):
                // Bucket 1 (W_TERMINAL): best multi-wave terminal outcome (`win_rate >> -avg_turns`).
                // Bucket 2 (W_TURN0): best real Turn-0 wave/damage progress.
                // Bucket 3 (W_STEPPING): order-sensitive / discrete threshold stepping stones
                //   (e.g. S3 NP drain -> S2 refill, OrderChange -> backline charger, multi-step NP).
                let mut picked = vec![false; next_layer.len()];
                let mut chosen_indices: Vec<usize> = Vec::with_capacity(W_TOTAL);

                // Bucket 1: Terminal Outcome
                let mut by_terminal: Vec<usize> = (0..next_layer.len()).collect();
                by_terminal.sort_by(|&a, &b| {
                    next_layer[b]
                        .eval
                        .score
                        .partial_cmp(&next_layer[a].eval.score)
                        .unwrap_or(Ordering::Equal)
                });
                for &i in by_terminal.iter().take(W_TERMINAL) {
                    picked[i] = true;
                    chosen_indices.push(i);
                }

                // Bucket 2: Turn-0 Real Wave / Damage Progress
                let mut by_turn0: Vec<usize> = (0..next_layer.len()).filter(|&i| !picked[i]).collect();
                by_turn0.sort_by(|&a, &b| {
                    let pa = next_layer[a].probe;
                    let pb = next_layer[b].probe;
                    (
                        pb.cleared,
                        pb.wave_advanced,
                        (pb.progress * 100_000.0) as i64,
                        pb.survived,
                    )
                        .cmp(&(
                            pa.cleared,
                            pa.wave_advanced,
                            (pa.progress * 100_000.0) as i64,
                            pa.survived,
                        ))
                        .then_with(|| {
                            next_layer[b]
                                .eval
                                .score
                                .partial_cmp(&next_layer[a].eval.score)
                                .unwrap_or(Ordering::Equal)
                        })
                });
                for &i in by_turn0.iter().take(W_TURN0) {
                    picked[i] = true;
                    chosen_indices.push(i);
                }

                // Bucket 3: Discrete Threshold / Non-Monotonic Stepping Stones
                // Reserve 1 dedicated slot for pre-drain charging (preserving an unused >=100% refill
                // while building NP toward an np_cost/drains_self_np skill) and 1 for post-drain nodes.
                let mut stepping_taken = 0usize;
                if let Some(best_pre_drain) = (0..next_layer.len())
                    .filter(|&i| !picked[i] && next_layer[i].pre_drain_charge_gain > 0)
                    .max_by(|&a, &b| {
                        let na = &next_layer[a];
                        let nb = &next_layer[b];
                        na.pre_drain_charge_gain
                            .cmp(&nb.pre_drain_charge_gain)
                            .then_with(|| {
                                na.eval
                                    .score
                                    .partial_cmp(&nb.eval.score)
                                    .unwrap_or(Ordering::Equal)
                            })
                    })
                {
                    picked[best_pre_drain] = true;
                    chosen_indices.push(best_pre_drain);
                    stepping_taken += 1;
                }
                if stepping_taken < W_STEPPING {
                    if let Some(best_drained) = (0..next_layer.len())
                        .filter(|&i| !picked[i] && next_layer[i].np_drained_step)
                        .max_by(|&a, &b| {
                            next_layer[a]
                                .post_drain_refill_ready
                                .cmp(&next_layer[b].post_drain_refill_ready)
                                .then_with(|| {
                                    next_layer[a]
                                        .eval
                                        .score
                                        .partial_cmp(&next_layer[b].eval.score)
                                        .unwrap_or(Ordering::Equal)
                                })
                        })
                    {
                        picked[best_drained] = true;
                        chosen_indices.push(best_drained);
                        stepping_taken += 1;
                    }
                }
                let mut by_stepping: Vec<usize> = (0..next_layer.len())
                    .filter(|&i| {
                        !picked[i] && {
                            let n = &next_layer[i];
                            n.pre_drain_charge_gain > 0
                                || n.np_drained_step
                                || n.structural_step
                                || n.ready_np_delta > 0
                                || n.np_deficit_reduced > 0
                                || n.defense_delta > 0
                                || n.cd_reduced
                        }
                    })
                    .collect();
                by_stepping.sort_by(|&a, &b| {
                    let na = &next_layer[a];
                    let nb = &next_layer[b];
                    (
                        nb.np_drained_step,
                        nb.pre_drain_charge_gain > 0,
                        nb.structural_step,
                        nb.ready_np_delta,
                        nb.np_deficit_reduced > 0,
                        nb.cd_reduced,
                        nb.defense_delta > 0,
                    )
                        .cmp(&(
                            na.np_drained_step,
                            na.pre_drain_charge_gain > 0,
                            na.structural_step,
                            na.ready_np_delta,
                            na.np_deficit_reduced > 0,
                            na.cd_reduced,
                            na.defense_delta > 0,
                        ))
                        .then_with(|| {
                            nb.eval
                                .score
                                .partial_cmp(&na.eval.score)
                                .unwrap_or(Ordering::Equal)
                        })
                });
                for &i in by_stepping.iter().take(W_STEPPING.saturating_sub(stepping_taken)) {
                    picked[i] = true;
                    chosen_indices.push(i);
                }

                // Fill any remaining frontier slots from top terminal-scored nodes.
                if chosen_indices.len() < W_TOTAL {
                    for &i in &by_terminal {
                        if !picked[i] {
                            picked[i] = true;
                            chosen_indices.push(i);
                            if chosen_indices.len() >= W_TOTAL {
                                break;
                            }
                        }
                    }
                }

                frontier = chosen_indices
                    .into_iter()
                    .map(|i| next_layer[i].clone())
                    .collect();
            }
        }

        // Finalists: re-verify Top 5 unique parent-dominating sequences across all depths with full
        // CRN seeds, ranking 100% strictly by `win_rate >> -avg_turns >> -skills_cast`.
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
        if finalists.len() < 5 && !tied_progress_candidates.is_empty() {
            tied_progress_candidates.sort_by(|(sa, pa), (sb, pb)| {
                (
                    pb.cleared,
                    pb.wave_advanced,
                    (pb.progress * 1_000.0) as i64,
                    -(sb.len() as i64),
                )
                    .cmp(&(
                        pa.cleared,
                        pa.wave_advanced,
                        (pa.progress * 1_000.0) as i64,
                        -(sa.len() as i64),
                    ))
            });
            let mut added_tied = 0usize;
            for (seq, _) in tied_progress_candidates {
                if !finalists.contains(&seq) {
                    finalists.push(seq);
                    added_tied += 1;
                    if added_tied >= 2 || finalists.len() >= 5 {
                        break;
                    }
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
            let (eval, _) = self.evaluate_atomic_sequence_with_probe(
                base_env,
                keep_initial_hand,
                &seq,
                self.rollout_seeds,
                Some(&mut rollout_cache),
            );
            if best_eval.as_ref().is_none_or(|b| eval.score > b.score) {
                best_eval = Some(eval.clone());
                best_seq = seq;
            }
            summary_evals.push(eval);
        }
        let best_eval = best_eval.unwrap_or_else(|| {
            self.evaluate_atomic_sequence_with_probe(
                base_env,
                keep_initial_hand,
                &[],
                self.rollout_seeds,
                Some(&mut rollout_cache),
            )
            .0
        });
        let stats = SearchStats {
            expanded_nodes,
            depth_reached,
            elapsed_ms: t_start.elapsed().as_secs_f64() * 1000.0,
            stopped_by_time,
            stopped_by_nodes,
        };
        (best_seq, best_eval, summary_evals, stats)
    }
}

impl BattlePolicy for LookaheadPolicy {
    fn reset(&mut self) {
        self.turn = Turn::new();
        self.turn.auto_master_skill = self.auto_master_skill;
        self.tracked_buffs = [Vec::new(), Vec::new(), Vec::new()];
        self.tracked_def = [TrackedDefense::default(); 3];
        self.chosen_label = "SaveAll".to_string();
        self.last_evals.clear();
        self.last_elapsed_ms = 0.0;
        self.last_vision_ms = 0.0;
        self.last_search_stats = SearchStats::default();
        self.active_card_lock_slot = None;
        self.last_card_eval_summary.clear();
    }

    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32) {
        let prev_ids: [i32; 3] = std::array::from_fn(|i| self.turn.servants[i].id);
        self.active_card_lock_slot = None;
        self.chosen_label.clear();
        self.last_card_eval_summary.clear();
        if turn > 1 {
            self.tick_tracked_buffs();
        } else {
            self.tracked_buffs = [Vec::new(), Vec::new(), Vec::new()];
            self.tracked_def = [TrackedDefense::default(); 3];
        }
        self.turn.begin_turn(vision, turn);
        for i in 0..3 {
            if self.turn.servants[i].id != prev_ids[i] {
                self.tracked_buffs[i].clear();
                self.tracked_def[i] = TrackedDefense::default();
                self.turn.initial_ally_hp[i] = 0;
            }
        }
        self.sync_turn_active_buffs();
    }

    fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction> {
        let vision_t0 = Instant::now();
        // Fast path when no field servants are identified yet (e.g. blank test frames).
        if self.turn.servants.iter().all(|s| s.id == 0) {
            self.chosen_label = "SaveAll".to_string();
            self.last_elapsed_ms = 0.0;
            self.last_vision_ms = 0.0;
            self.last_search_stats = SearchStats::default();
            return Vec::new();
        }

        // Build the live simulation snapshot ONCE per turn so `BattleVision` (and Vision OCR)
        // is never re-queried across the search rollout matrix.
        let v_cols = vision.get_card_color();
        let keep_initial_hand = v_cols.iter().all(|&c| (0..=2).contains(&c));
        let mut base_env = BattleSimEnv::from_vision(
            vision,
            &self.tracked_buffs,
            &self.turn.initial_ally_hp,
            CRN_SEEDS[0],
        );
        self.apply_tracked_def(&mut base_env);
        if self.verify_min_roll {
            base_env.roll_mode = DamageRollMode::MinRoll;
        }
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
        self.last_vision_ms = vision_t0.elapsed().as_secs_f64() * 1000.0;

        // Start the search time budget AFTER `from_vision()` completes so macOS Vision OCR
        // latency never consumes the pure-Rust Beam Search budget.
        let search_t0 = Instant::now();
        let cache_key = self.strategy_cache_key(&base_env);
        let (best_actions, _best_eval, evals, stats) =
            self.search_atomic_skill_plan(&base_env, keep_initial_hand, cache_key, search_t0);
        self.last_evals = evals;
        self.last_search_stats = stats;
        if !best_actions.is_empty() {
            self.record_cached_path(cache_key, &best_actions);
            let label = format_atomic_actions(&best_actions);
            if self.chosen_label.is_empty() || self.chosen_label == "SaveAll" {
                self.chosen_label = label;
            } else {
                self.chosen_label.push('+');
                self.chosen_label.push_str(&label);
            }
        } else if self.chosen_label.is_empty() {
            self.chosen_label = "SaveAll".to_string();
        }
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
            } else if matches!(act.kind, SkillKind::Master | SkillKind::OrderChange) && act.skill < 3
            {
                self.turn.master_used[act.skill] = true;
            }
        }
        self.record_chosen_buffs(&best_actions);
        self.sync_turn_active_buffs();
        self.last_elapsed_ms = search_t0.elapsed().as_secs_f64() * 1000.0;
        best_actions
    }

    fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
        self.sync_turn_active_buffs();
        self.last_card_eval_summary.clear();
        // Keep up to 10 candidates (`best_overall` + `best_pure_dmg` + all 8 NP-mask subsets)
        // so 3-ready-NP turns never drop an NP combo before Phase-2 `BattleSimEnv` rollout.
        let mut candidates = self.turn.top_card_candidates(vision, CardPlanHint::Default, 10);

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
            let mut base_env = BattleSimEnv::from_vision(
                vision,
                &self.tracked_buffs,
                &self.turn.initial_ally_hp,
                CRN_SEEDS[0],
            );
            self.apply_tracked_def(&mut base_env);
            for i in 0..3 {
                for k in 0..3 {
                    if self.turn.countdown[i][k] > 0 {
                        base_env.party[i].skill_cd[k] = base_env.party[i].skill_cd[k].max(5);
                    }
                }
            }
            for k in 0..3 {
                if self.turn.master_used[k] {
                    base_env.master_skill_cd[k] = base_env.master_skill_cd[k].max(10);
                }
            }
            if self.verify_min_roll {
                base_env.roll_mode = DamageRollMode::MinRoll;
            }
            let phase2_seeds = self.rollout_seeds.min(4);
            let n = candidates.len();
            let mut best_idx = 0usize;
            let mut best_score = f64::NEG_INFINITY;
            let mut scored_diag: Vec<(String, f64, f64, f64)> = Vec::with_capacity(n);
            for (rank, (cand_keys, summary)) in candidates.iter().enumerate() {
                // Never override a guaranteed 1T wave clear (`<= 1` NP, or any clear on the
                // final wave) with a non-clearing hand based on noisy guessed future waves.
                if has_clean_wave_clear && !summary.wave_cleared {
                    continue;
                }
                let (rollout_score, avg_turns, avg_t0) = self.evaluate_card_candidate(
                    &base_env,
                    cand_keys,
                    self.turn.target,
                    phase2_seeds,
                );
                // Microscopic rank tie-breaker preserves `card_eval` preferences (safety margin,
                // Arts Chain) only when multi-turn outcomes and Turn-0 progress are tied.
                let score = rollout_score + ((n - rank) as f64) * 0.5;
                scored_diag.push((
                    cand_keys.chars().take(3).collect(),
                    score,
                    avg_turns,
                    avg_t0,
                ));
                if score > best_score {
                    best_score = score;
                    best_idx = rank;
                }
            }
            if !scored_diag.is_empty() {
                scored_diag.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
                let top_items: Vec<String> = scored_diag
                    .iter()
                    .take(3)
                    .map(|(k, _, t, p)| format!("{k}:{t:.1}T/{:.0}%", p * 100.0))
                    .collect();
                self.last_card_eval_summary = format!("top=[{}]", top_items.join(", "));
            }
            candidates.swap_remove(best_idx)
        } else {
            candidates
                .into_iter()
                .next()
                .unwrap_or_else(|| ("12345".into(), TurnPlanSummary::default()))
        };

        let (keys, mut summary) = chosen;
        // Compute 1.00x Expected-roll `BattleSimEnv` damage & per-hit NP refund predictions for
        // online calibration so `dmg_check` aligns directly against `BattleSimEnv` physics.
        if has_real_hand && self.turn.servants.iter().any(|s| s.id != 0) {
            let mut cal_env = BattleSimEnv::from_vision(
                vision,
                &self.tracked_buffs,
                &self.turn.initial_ally_hp,
                CRN_SEEDS[0],
            );
            self.apply_tracked_def(&mut cal_env);
            cal_env.roll_mode = DamageRollMode::Expected;
            let hp_before: i64 = cal_env
                .current_enemies()
                .iter()
                .map(|e| e.hp.max(0) as i64)
                .sum();
            let np_fired = [
                keys.chars().take(3).any(|c| c == '6'),
                keys.chars().take(3).any(|c| c == '7'),
                keys.chars().take(3).any(|c| c == '8'),
            ];
            cal_env.execute_cards(&keys, self.turn.target);
            let hp_after: i64 = cal_env
                .current_enemies()
                .iter()
                .map(|e| e.hp.max(0) as i64)
                .sum();
            summary.sim_expected_raw_dmg = cal_env.last_execute_raw_dmg;
            summary.sim_expected_eff_dmg = (hp_before - hp_after).max(0) as i32;
            for s in 0..3 {
                if np_fired[s] {
                    summary.sim_expected_np_refund[s] = cal_env.party[s].np;
                }
            }
        }
        self.turn.last_plan = Some(summary);
        // Record multi-turn buffs granted by fired NPs directly from Atlas Academy `np_effect`
        // (e.g. Castoria NP: +30% party ATK 3T; Merlin NP: +5% party NP/turn 5T, 0% ATK)
        // so subsequent turns' lookahead and damage predictions never hallucinate buffs.
        for ch in keys.chars().take(3) {
            let slot = match ch {
                '6' => Some(0),
                '7' => Some(1),
                '8' => Some(2),
                _ => None,
            };
            if let Some(s) = slot {
                let sid = self.turn.servants[s].id;
                if let Some(prof) = find_exact_profile(sid) {
                    let e = prof.np_effect;
                    let b_turns = e.buff_turns.max(1);
                    if e.atk_up > 0 {
                        let tb = TimedBuff {
                            atk_up: e.atk_up,
                            turns_left: b_turns,
                            ..Default::default()
                        };
                        if e.atk_up_party {
                            for i in 0..3 {
                                if self.turn.servants[i].id != 0 {
                                    self.tracked_buffs[i].push(tb);
                                }
                            }
                        } else {
                            self.tracked_buffs[s].push(tb);
                        }
                    }
                    if e.np_dmg_up > 0 || e.card_up != [0, 0, 0] {
                        self.tracked_buffs[s].push(TimedBuff {
                            np_dmg_up: e.np_dmg_up,
                            card_up: e.card_up,
                            turns_left: b_turns,
                            ..Default::default()
                        });
                    }
                    if e.np_gain_up > 0 {
                        let tb = TimedBuff {
                            np_gain_up: e.np_gain_up,
                            turns_left: b_turns,
                            ..Default::default()
                        };
                        if e.np_gain_up_party {
                            for i in 0..3 {
                                if self.turn.servants[i].id != 0 {
                                    self.tracked_buffs[i].push(tb);
                                }
                            }
                        } else {
                            self.tracked_buffs[s].push(tb);
                        }
                    }
                    if e.party_np_per_turn > 0 && e.regen_turns > 0 {
                        for i in 0..3 {
                            if self.turn.servants[i].id != 0 {
                                self.tracked_buffs[i].push(TimedBuff {
                                    np_per_turn: e.party_np_per_turn,
                                    turns_left: e.regen_turns,
                                    ..Default::default()
                                });
                            }
                        }
                    }
                    if e.party_invul_turns > 0 {
                        for i in 0..3 {
                            if self.turn.servants[i].id != 0 {
                                self.tracked_def[i].invul_turns =
                                    self.tracked_def[i].invul_turns.max(e.party_invul_turns);
                            }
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
        let card_part = if self.last_card_eval_summary.is_empty() {
            String::new()
        } else {
            format!(" {}", self.last_card_eval_summary)
        };
        summary.chain_label = format!("[{}] {}{card_part}", self.chosen_label, summary.chain_label);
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
        let ocr_part = if self.last_vision_ms >= 5.0 {
            format!(" ocr={:.1}ms", self.last_vision_ms)
        } else {
            String::new()
        };
        Some(format!(
            "lookahead={:.1}ms{ocr_part} snap=({}) best={} [{}]",
            self.last_elapsed_ms,
            self.last_snapshot_summary,
            self.chosen_label,
            items.join(", ")
        ))
    }
}
