//! Offline self-play training, independent held-out evaluation, and promotion gating.
//!
//! Strictly follows `docs/design/self-learning-battle-policy.md`:
//! - Zero servant-ID rules and zero ally-HP padding features (prevents reward hacking).
//! - Lexicographic terminal scoring (`wins >> -avg_turns >> -avg_skills`; when `wins == 0`,
//!   `wave_progress >> damage_ratio`, strictly below any clearing result).
//! - Disjoint train/eval scenarios and seeds.
//! - Read-only relative to the online `LookaheadPolicy`; never auto-replaces live policies.

use std::cmp::Reverse;

use serde::{Deserialize, Serialize};

use crate::lookahead::{LookaheadPolicy, SearchLimits};
use crate::policy::{BattlePolicy, FieldDamageBonus, ServantRuntimeStats, SkillAction, ce_passive_by_name};
use crate::sim_env::{BattleSimEnv, DamageRollMode, SimEnemy, SimQuest, SimServant, run_episode};
use crate::turn::HeuristicPolicy;

pub const NUM_FEATURES: usize = 20;
pub const FEATURE_NAMES: [&str; NUM_FEATURES] = [
    "bias",
    "wave_progress",
    "enemy_hp_rem_ratio",
    "enemy_alive_ratio",
    "enemy_bars_rem_ratio",
    "ready_np_ratio",
    "ready_support_np_ratio",
    "np_gauge_sum_norm",
    "np_deficit_to_100_norm",
    "mean_atk_up",
    "mean_card_up",
    "mean_np_dmg_up",
    "mean_crit_up",
    "mean_np_gain_up",
    "stars_norm",
    "card_lock_active",
    "enemy_np_threat",
    "def_covered_threat",
    "enemy_stun_or_sealed",
    "ready_skills_norm",
];

pub const TRAIN_SEEDS: [u64; 3] = [101, 103, 107];
pub const EVAL_SEEDS: [u64; 4] = [211, 223, 227, 229];
pub const DEFAULT_MAX_TURNS: u32 = 12;

/// Lexicographic terminal objective with zero ally-HP bonus.
/// Higher `LexScore` is strictly better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LexScore {
    pub wins: u32,
    pub failed_waves: usize,
    pub failed_damage_micros: i64,
    pub turns_rev: Reverse<u32>,
    pub skills_rev: Reverse<u32>,
}

impl LexScore {
    pub fn from_outcomes(outcomes: &[EpisodeOutcome]) -> Self {
        let mut wins = 0u32;
        let mut total_turns = 0u32;
        let mut total_skills = 0u32;
        let mut total_waves = 0usize;
        let mut total_dmg = 0.0f64;
        for o in outcomes {
            wins += u32::from(o.cleared);
            total_turns = total_turns.saturating_add(o.turns);
            total_skills = total_skills.saturating_add(o.skills_cast);
            total_waves += o.waves_cleared;
            total_dmg += o.wave_damage_ratio;
        }
        let failed = wins == 0;
        Self {
            wins,
            failed_waves: if failed { total_waves } else { 0 },
            failed_damage_micros: if failed {
                (total_dmg * 1_000_000.0).round() as i64
            } else {
                0
            },
            turns_rev: Reverse(if failed { 0 } else { total_turns }),
            skills_rev: Reverse(total_skills),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeOutcome {
    pub scenario: String,
    pub seed: u64,
    pub cleared: bool,
    pub turns: u32,
    pub skills_cast: u32,
    pub waves_cleared: usize,
    pub wave_damage_ratio: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalSummary {
    pub episodes: usize,
    pub wins: u32,
    pub win_rate: f64,
    pub avg_turns: f64,
    pub avg_skills: f64,
    pub score: LexScore,
    pub per_scenario: Vec<ScenarioEval>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioEval {
    pub name: String,
    pub wins: u32,
    pub episodes: usize,
    pub avg_turns: f64,
    pub avg_skills: f64,
}

impl EvalSummary {
    pub fn from_outcomes(outcomes: Vec<EpisodeOutcome>) -> Self {
        let n = outcomes.len().max(1);
        let score = LexScore::from_outcomes(&outcomes);
        let wins = outcomes.iter().filter(|o| o.cleared).count() as u32;
        let avg_turns = outcomes.iter().map(|o| o.turns as f64).sum::<f64>() / n as f64;
        let avg_skills = outcomes.iter().map(|o| o.skills_cast as f64).sum::<f64>() / n as f64;

        let mut names: Vec<String> = Vec::new();
        for o in &outcomes {
            if !names.contains(&o.scenario) {
                names.push(o.scenario.clone());
            }
        }
        let per_scenario = names
            .into_iter()
            .map(|name| {
                let rows: Vec<&EpisodeOutcome> = outcomes.iter().filter(|o| o.scenario == name).collect();
                let m = rows.len().max(1);
                ScenarioEval {
                    name,
                    wins: rows.iter().filter(|o| o.cleared).count() as u32,
                    episodes: rows.len(),
                    avg_turns: rows.iter().map(|o| o.turns as f64).sum::<f64>() / m as f64,
                    avg_skills: rows.iter().map(|o| o.skills_cast as f64).sum::<f64>() / m as f64,
                }
            })
            .collect();

        Self {
            episodes: outcomes.len(),
            wins,
            win_rate: wins as f64 / n as f64,
            avg_turns,
            avg_skills,
            score,
            per_scenario,
        }
    }
}

/// Strictly promote only on a strict improvement under the lexicographic terminal objective.
pub fn should_promote(candidate: LexScore, incumbent: LexScore) -> bool {
    candidate > incumbent
}

/// Servant-agnostic, ally-HP-free linear value model for offline self-play experiments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfPlayWeights {
    pub weights: [f64; NUM_FEATURES],
}

impl Default for SelfPlayWeights {
    fn default() -> Self {
        Self {
            weights: [0.0; NUM_FEATURES],
        }
    }
}

impl SelfPlayWeights {
    pub fn predict(&self, features: &[f64; NUM_FEATURES]) -> f64 {
        self.weights.iter().zip(features).map(|(w, x)| w * x).sum()
    }

    /// Deterministic L2-regularized ridge regression solved via Gaussian elimination
    /// with partial pivoting. Bias (index 0) is unregularized.
    pub fn fit_ridge(samples: &[TrainingSample], l2_lambda: f64) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let lambda = l2_lambda.max(1e-6);
        let mut ata = [[0.0f64; NUM_FEATURES]; NUM_FEATURES];
        let mut atb = [0.0f64; NUM_FEATURES];
        for s in samples {
            for i in 0..NUM_FEATURES {
                let xi = s.features[i];
                atb[i] += xi * s.target;
                for j in 0..NUM_FEATURES {
                    ata[i][j] += xi * s.features[j];
                }
            }
        }
        for i in 1..NUM_FEATURES {
            ata[i][i] += lambda;
        }
        // Small ridge on bias prevents singular systems on degenerate sample sets.
        ata[0][0] += 1e-8;
        let weights = solve_linear_system(ata, atb).unwrap_or([0.0; NUM_FEATURES]);
        Self { weights }
    }
}

fn solve_linear_system(
    mut a: [[f64; NUM_FEATURES]; NUM_FEATURES],
    mut b: [f64; NUM_FEATURES],
) -> Option<[f64; NUM_FEATURES]> {
    for col in 0..NUM_FEATURES {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for row in (col + 1)..NUM_FEATURES {
            let v = a[row][col].abs();
            if v > best {
                best = v;
                pivot = row;
            }
        }
        if best < 1e-12 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let diag = a[col][col];
        for row in (col + 1)..NUM_FEATURES {
            let factor = a[row][col] / diag;
            a[row][col] = 0.0;
            for k in (col + 1)..NUM_FEATURES {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0f64; NUM_FEATURES];
    for row in (0..NUM_FEATURES).rev() {
        let mut sum = b[row];
        for k in (row + 1)..NUM_FEATURES {
            sum -= a[row][k] * x[k];
        }
        x[row] = sum / a[row][row];
        if !x[row].is_finite() {
            return None;
        }
    }
    Some(x)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrainingSample {
    pub features: [f64; NUM_FEATURES],
    pub target: f64,
}

/// Extract purely objective, servant-agnostic combat features.
/// Intentionally omits servant IDs and ally HP ratios so reward hacking via HP padding is impossible.
pub fn extract_features(env: &BattleSimEnv) -> [f64; NUM_FEATURES] {
    let total_waves = env.quest.waves.len().max(1) as f64;
    let wave_progress = (env.wave_idx.min(env.quest.waves.len()) as f64) / total_waves;

    let enemies = env.current_enemies();
    let max_hp_sum: f64 = enemies.iter().map(|e| e.max_hp.max(1) as f64).sum::<f64>().max(1.0);
    let cur_hp_sum: f64 = enemies.iter().map(|e| e.hp.max(0) as f64).sum();
    let alive_enemies = enemies.iter().filter(|e| e.is_alive()).collect::<Vec<_>>();
    let alive_en_count = alive_enemies.len() as f64;
    let bars_rem: f64 = alive_enemies.iter().map(|e| e.break_bars as f64).sum();
    let enemy_np_threat = if alive_en_count > 0.0 {
        alive_enemies
            .iter()
            .filter(|e| e.np_max > 0 && e.np >= e.np_max)
            .count() as f64
            / alive_en_count
    } else {
        0.0
    };
    let enemy_stun_or_sealed = if alive_en_count > 0.0 {
        alive_enemies
            .iter()
            .filter(|e| e.stunned_turns > 0 || e.np_sealed_turns > 0)
            .count() as f64
            / alive_en_count
    } else {
        0.0
    };

    let mut living = 0.0f64;
    let mut ready_np = 0.0f64;
    let mut ready_sup_np = 0.0f64;
    let mut np_sum = 0.0f64;
    let mut np_def = 0.0f64;
    let mut atk_up = 0.0f64;
    let mut card_up = 0.0f64;
    let mut np_dmg_up = 0.0f64;
    let mut crit_up = 0.0f64;
    let mut np_gain_up = 0.0f64;
    let mut card_lock = 0.0f64;
    let mut def_covered = 0.0f64;
    let mut ready_skills = 0.0f64;

    for s in &env.party {
        if s.id <= 0 || s.hp <= 0 {
            continue;
        }
        living += 1.0;
        let sealed = s.np_sealed_turns > 0;
        if s.np >= 100 && !sealed {
            if s.np_type() == 2 {
                ready_sup_np += 1.0;
            } else {
                ready_np += 1.0;
            }
        }
        np_sum += (s.np.clamp(0, 200) as f64) / 100.0;
        np_def += ((100 - s.np).max(0) as f64) / 100.0;
        atk_up += (s.total_atk_up() as f64) / 100.0;
        let c_sum = s.card_up_per_mille(0) + s.card_up_per_mille(1) + s.card_up_per_mille(2);
        card_up += (c_sum as f64) / 3000.0;
        np_dmg_up += (s.total_np_dmg_up() as f64) / 100.0;
        crit_up += (s.crit_up_per_mille() as f64) / 1000.0;
        np_gain_up += (s.total_np_gain_up() as f64) / 100.0;
        if s.card_lock_turns > 0 {
            card_lock += 1.0;
        }
        if s.invul_turns > 0 || s.solemn_def_turns > 0 || s.solemn_def_hits > 0 {
            def_covered += 1.0;
        }
        for &cd in &s.skill_cd {
            if cd == 0 {
                ready_skills += 1.0;
            }
        }
    }
    let denom = living.max(1.0);

    [
        1.0,
        wave_progress,
        (cur_hp_sum / max_hp_sum).clamp(0.0, 1.0),
        alive_en_count / 3.0,
        bars_rem / (enemies.len().max(1) as f64 + 1.0),
        ready_np / 3.0,
        ready_sup_np / 3.0,
        np_sum / 3.0,
        np_def / 3.0,
        atk_up / denom,
        card_up / denom,
        np_dmg_up / denom,
        crit_up / denom,
        np_gain_up / denom,
        (env.stars.clamp(0, 99) as f64) / 50.0,
        card_lock / denom,
        enemy_np_threat,
        (def_covered / denom) * enemy_np_threat,
        enemy_stun_or_sealed,
        ready_skills / 9.0,
    ]
}

/// Terminal return strictly ordered by clear > fewer turns > partial wave progress.
/// Contains zero ally-HP bonus and zero intermediate buff bonuses.
pub fn terminal_return(cleared: bool, turns: u32, max_turns: u32, waves_cleared: usize, total_waves: usize, dmg_ratio: f64) -> f64 {
    if cleared {
        let speed = (max_turns.saturating_sub(turns) as f64) / (max_turns.max(1) as f64);
        1.0 + speed
    } else {
        let w = (waves_cleared as f64 + dmg_ratio.clamp(0.0, 1.0)) / (total_waves.max(1) as f64);
        0.5 * w.clamp(0.0, 1.0)
    }
}

/// Lightweight value-guided policy parameterized strictly by `SelfPlayWeights`.
/// Inference takes `< 0.5ms/turn` without multi-wave tree search.
pub struct ValueGuidedPolicy {
    weights: SelfPlayWeights,
    max_skills_per_turn: usize,
    pending_actions: Vec<SkillAction>,
    pending_cards: String,
    pending_target: i32,
}

impl ValueGuidedPolicy {
    pub fn new(weights: SelfPlayWeights) -> Self {
        Self {
            weights,
            max_skills_per_turn: 6,
            pending_actions: Vec::new(),
            pending_cards: String::new(),
            pending_target: 0,
        }
    }

    fn score_after_card_step(&self, env: &BattleSimEnv) -> (bool, f64) {
        let mut sim = env.clone();
        let mut heur = HeuristicPolicy::new().with_auto_master_skill(false);
        heur.begin_turn(&sim, sim.turn.max(1));
        heur.sync_active_buffs_from_env(&sim);
        let keys = heur.select_cards(&sim);
        let target = heur.target();
        sim.execute_cards(&keys, target);
        sim.finish_turn_phase();
        if sim.is_cleared() {
            (true, 100.0)
        } else if sim.is_defeated() {
            (false, -10.0)
        } else {
            (false, self.weights.predict(&extract_features(&sim)))
        }
    }

    fn plan_from_env(&self, base_env: &BattleSimEnv) -> (Vec<SkillAction>, String, i32) {
        let mut cur = base_env.clone();
        let mut seq = Vec::new();
        let mut best_score = self.score_after_card_step(&cur);

        for _ in 0..self.max_skills_per_turn {
            if best_score.0 {
                break;
            }
            let legal = crate::lookahead::legal_atomic_actions(&cur, false);
            let mut best_step: Option<(SkillAction, BattleSimEnv, (bool, f64))> = None;
            for act in legal {
                let mut next = cur.clone();
                next.apply_skill_action(act);
                if crate::lookahead::is_physical_noop(&cur, &next) {
                    continue;
                }
                let sc = self.score_after_card_step(&next);
                if sc.0 > best_score.0 || (sc.0 == best_score.0 && sc.1 > best_score.1 + 1e-6) {
                    if best_step
                        .as_ref()
                        .is_none_or(|(_, _, prev)| sc.0 > prev.0 || (sc.0 == prev.0 && sc.1 > prev.1 + 1e-9))
                    {
                        best_step = Some((act, next, sc));
                    }
                }
            }
            let Some((act, next, sc)) = best_step else {
                break;
            };
            seq.push(act);
            cur = next;
            best_score = sc;
        }

        let mut heur = HeuristicPolicy::new().with_auto_master_skill(false);
        heur.begin_turn(&cur, cur.turn.max(1));
        heur.sync_active_buffs_from_env(&cur);
        let cards = heur.select_cards(&cur);
        let target = heur.target();
        (seq, cards, target)
    }
}

impl BattlePolicy for ValueGuidedPolicy {
    fn reset(&mut self) {
        self.pending_actions.clear();
        self.pending_cards.clear();
        self.pending_target = 0;
    }

    fn begin_turn(&mut self, vision: &dyn crate::policy::BattleVision, _turn: u32) {
        if let Some(env) = vision.simulated_state() {
            let (actions, cards, target) = self.plan_from_env(env);
            self.pending_actions = actions;
            self.pending_cards = cards;
            self.pending_target = target;
        } else {
            self.pending_actions.clear();
            self.pending_cards.clear();
            self.pending_target = 0;
        }
    }

    fn skill_actions(&mut self, _vision: &dyn crate::policy::BattleVision) -> Vec<SkillAction> {
        self.pending_actions.clone()
    }

    fn select_cards(&mut self, vision: &dyn crate::policy::BattleVision) -> String {
        if !self.pending_cards.is_empty() {
            return self.pending_cards.clone();
        }
        let mut heur = HeuristicPolicy::new();
        heur.begin_turn(vision, 1);
        heur.select_cards(vision)
    }

    fn target(&self) -> i32 {
        self.pending_target
    }
}

#[derive(Debug, Clone)]
pub struct BenchmarkScenario {
    pub name: String,
    pub quest: SimQuest,
    pub party: [SimServant; 3],
    pub field_bonus: Option<FieldDamageBonus>,
}

impl BenchmarkScenario {
    pub fn make_env(&self, seed: u64) -> BattleSimEnv {
        let mut env = BattleSimEnv::new(self.quest.clone(), self.party.clone(), seed)
            .with_roll_mode(DamageRollMode::Expected);
        env.field_damage_bonus = self.field_bonus;
        env
    }
}

fn wave_damage_ratio(env: &BattleSimEnv) -> f64 {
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

pub fn train_scenarios() -> Vec<BenchmarkScenario> {
    let black_grail = ce_passive_by_name("黑之圣杯", false).unwrap_or_default();
    let kscope = ce_passive_by_name("万华镜", false).unwrap_or_default();
    vec![
        BenchmarkScenario {
            name: "train_3w_multicore_caster".into(),
            quest: SimQuest {
                name: "Train 3W Caster".into(),
                waves: vec![
                    vec![SimEnemy::new("E1", 1, 16_000, 3), SimEnemy::new("E2", 1, 16_000, 3)],
                    vec![SimEnemy::new("E3", 4, 42_000, 4), SimEnemy::new("E4", 4, 20_000, 3)],
                    vec![SimEnemy::new("Boss", 4, 190_000, 4).with_base_atk(3_800)],
                ],
            },
            party: [
                SimServant::new(418, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(14_600),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
                SimServant::new(284, 50),
                SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(18_500),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: black_grail,
                    ..Default::default()
                }),
            ],
            field_bonus: None,
        },
        BenchmarkScenario {
            name: "train_3w_support_carry".into(),
            quest: SimQuest {
                name: "Train Support Carry".into(),
                waves: vec![
                    vec![SimEnemy::new("S1", 1, 20_000, 3), SimEnemy::new("S2", 1, 20_000, 3)],
                    vec![SimEnemy::new("S3", 4, 50_000, 3).with_base_atk(3_200)],
                    vec![SimEnemy::new("Boss", 1, 150_000, 3).with_base_atk(4_500)],
                ],
            },
            party: [
                SimServant::new(37, 0).with_hp(9_000, 9_000),
                SimServant::new(24, 0).with_hp(9_500, 9_500),
                SimServant::new(47, 50).with_hp(14_500, 14_500).with_runtime(ServantRuntimeStats {
                    real_atk: Some(14_200),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
            ],
            field_bonus: None,
        },
        BenchmarkScenario {
            name: "train_1w_saber_field".into(),
            quest: SimQuest {
                name: "Train Saber Field".into(),
                waves: vec![vec![
                    SimEnemy::new("DuelSaber", 1, 480_000, 3).with_base_atk(5_200),
                ]],
            },
            party: [
                SimServant::new(2, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(13_800),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: kscope,
                    ..Default::default()
                }),
                SimServant::new(1, 0),
                SimServant::new(2, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(13_800),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
            ],
            field_bonus: Some(FieldDamageBonus {
                class_id: 1,
                additional_classes: 0,
                per_mille: 1000,
            }),
        },
        BenchmarkScenario {
            name: "train_2w_break_boss".into(),
            quest: SimQuest {
                name: "Train Break Boss".into(),
                waves: vec![
                    vec![SimEnemy::new("Guard", 5, 30_000, 3).with_base_atk(2_500)],
                    vec![
                        SimEnemy::new("BreakBoss", 5, 130_000, 3)
                            .with_bar_hps(vec![160_000])
                            .with_base_atk(4_600),
                    ],
                ],
            },
            party: [
                SimServant::new(284, 50),
                SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(17_000),
                    np_level: Some(1),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: black_grail,
                    ..Default::default()
                }),
                SimServant::new(37, 0),
            ],
            field_bonus: None,
        },
    ]
}

pub fn eval_scenarios() -> Vec<BenchmarkScenario> {
    let black_grail = ce_passive_by_name("黑之圣杯", false).unwrap_or_default();
    let kscope = ce_passive_by_name("万华镜", false).unwrap_or_default();
    vec![
        BenchmarkScenario {
            name: "eval_3w_heavy_ozymandias".into(),
            quest: SimQuest {
                name: "Eval 3W Heavy".into(),
                waves: vec![
                    vec![SimEnemy::new("K1", 1, 22_000, 3), SimEnemy::new("K2", 1, 22_000, 3)],
                    vec![SimEnemy::new("Sphinx", 4, 55_000, 4).with_base_atk(3_600), SimEnemy::new("G", 4, 24_000, 3)],
                    vec![SimEnemy::new("Ozy", 4, 240_000, 4).with_base_atk(4_600)],
                ],
            },
            party: [
                SimServant::new(418, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(14_647),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
                SimServant::new(284, 50),
                SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: black_grail,
                    ..Default::default()
                }),
            ],
            field_bonus: None,
        },
        BenchmarkScenario {
            name: "eval_3w_lancer_carry".into(),
            quest: SimQuest {
                name: "Eval Lancer Carry".into(),
                waves: vec![
                    vec![SimEnemy::new("L1", 3, 25_000, 3), SimEnemy::new("L2", 3, 25_000, 3)],
                    vec![SimEnemy::new("L3", 3, 62_000, 3).with_base_atk(3_800)],
                    vec![SimEnemy::new("Boss", 3, 185_000, 3).with_base_atk(4_800)],
                ],
            },
            party: [
                SimServant::new(37, 0).with_hp(8_800, 8_800),
                SimServant::new(24, 0).with_hp(9_500, 9_500),
                SimServant::new(47, 50).with_hp(14_500, 14_500).with_runtime(ServantRuntimeStats {
                    real_atk: Some(14_200),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
            ],
            field_bonus: None,
        },
        BenchmarkScenario {
            name: "eval_1w_archer_field_boss".into(),
            quest: SimQuest {
                name: "Eval Archer Field".into(),
                waves: vec![vec![
                    SimEnemy::new("ArcherBoss", 2, 620_000, 3).with_base_atk(5_600),
                ]],
            },
            party: [
                SimServant::new(450, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(15_227),
                    np_level: Some(1),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
                SimServant::new(142, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(13_890),
                    np_level: Some(1),
                    skill_levels: Some([9, 9, 9]),
                    ce_effect: kscope,
                    ..Default::default()
                }),
                SimServant::new(450, 10).with_runtime(ServantRuntimeStats {
                    real_atk: Some(17_925),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
            ],
            field_bonus: Some(FieldDamageBonus {
                class_id: 2,
                additional_classes: 0,
                per_mille: 1000,
            }),
        },
        BenchmarkScenario {
            name: "eval_2w_berserker_break".into(),
            quest: SimQuest {
                name: "Eval Berserker Break".into(),
                waves: vec![
                    vec![SimEnemy::new("B1", 7, 38_000, 3).with_base_atk(3_600)],
                    vec![
                        SimEnemy::new("BBoss", 7, 170_000, 3)
                            .with_bar_hps(vec![210_000])
                            .with_base_atk(5_400),
                    ],
                ],
            },
            party: [
                SimServant::new(284, 50),
                SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
                    real_atk: Some(18_000),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: black_grail,
                    ..Default::default()
                }),
                SimServant::new(37, 0),
            ],
            field_bonus: Some(FieldDamageBonus {
                class_id: 7,
                additional_classes: 0,
                per_mille: 500,
            }),
        },
    ]
}

pub fn evaluate_policy<F: FnMut() -> Box<dyn BattlePolicy>>(
    scenarios: &[BenchmarkScenario],
    seeds: &[u64],
    max_turns: u32,
    mut make_policy: F,
) -> EvalSummary {
    let mut outcomes = Vec::with_capacity(scenarios.len() * seeds.len());
    for sc in scenarios {
        for &seed in seeds {
            let mut env = sc.make_env(seed);
            let mut policy = make_policy();
            let res = run_episode(&mut env, policy.as_mut(), max_turns);
            outcomes.push(EpisodeOutcome {
                scenario: sc.name.clone(),
                seed,
                cleared: res.cleared,
                turns: res.turns,
                skills_cast: res.total_skills_cast,
                waves_cleared: env.wave_idx,
                wave_damage_ratio: wave_damage_ratio(&env),
            });
        }
    }
    EvalSummary::from_outcomes(outcomes)
}

/// Run an episode and capture `(post_skill_features, terminal_return)` training samples.
pub fn collect_episode_samples<P: BattlePolicy>(
    scenario: &BenchmarkScenario,
    seed: u64,
    max_turns: u32,
    policy: &mut P,
) -> (Vec<TrainingSample>, EpisodeOutcome) {
    let mut env = scenario.make_env(seed);
    let mut states = Vec::new();
    let total_waves = env.quest.waves.len().max(1);

    policy.reset();
    while !env.is_cleared() && !env.is_defeated() && env.turn < max_turns {
        env.turn += 1;
        policy.begin_turn(&env, env.turn);
        let actions = policy.skill_actions(&env);
        for act in actions {
            env.apply_skill_action(act);
        }
        // Record post-skill feature snapshot; target is filled from terminal outcome.
        states.push(extract_features(&env));
        let keys = policy.select_cards(&env);
        let target = policy.target();
        env.execute_cards(&keys, target);
        env.finish_turn_phase();
    }

    let dmg_ratio = wave_damage_ratio(&env);
    let cleared = env.is_cleared();
    let ret = terminal_return(cleared, env.turn, max_turns, env.wave_idx, total_waves, dmg_ratio);
    let samples = states
        .into_iter()
        .map(|features| TrainingSample { features, target: ret })
        .collect();
    let outcome = EpisodeOutcome {
        scenario: scenario.name.clone(),
        seed,
        cleared,
        turns: env.turn,
        skills_cast: env.total_skills_cast,
        waves_cleared: env.wave_idx,
        wave_damage_ratio: dmg_ratio,
    };
    (samples, outcome)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IterationRecord {
    pub round: usize,
    pub label: String,
    pub l2_lambda: f64,
    pub train_samples: usize,
    pub train_eval: EvalSummary,
    pub held_out_eval: EvalSummary,
    pub promoted: bool,
    pub decision: String,
    pub weights: SelfPlayWeights,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfPlayLoopReport {
    pub train_seeds: Vec<u64>,
    pub eval_seeds: Vec<u64>,
    pub max_turns: u32,
    pub heuristic_baseline: EvalSummary,
    pub lookahead_reference: EvalSummary,
    pub rounds: Vec<IterationRecord>,
    pub best_round: usize,
    pub best_weights: SelfPlayWeights,
    pub online_policy_modified: bool,
}

/// Run the reproducible multi-round offline self-play loop:
/// - Round 0: Zero-weight baseline (`ValueGuidedPolicy(default)`).
/// - Round 1: Ridge value fit from teacher (`LookaheadPolicy`) trajectories on `TRAIN`.
/// - Round 2: On-policy self-play (DAgger-style buffer append from Round 1 incumbent on `TRAIN`).
/// - Round 3: Stronger-regularization self-play re-fit on the accumulated `TRAIN` buffer.
/// Every candidate is evaluated strictly on held-out `EVAL_SCENARIOS × EVAL_SEEDS`.
pub fn run_self_play_loop(max_turns: u32) -> SelfPlayLoopReport {
    for &s in &TRAIN_SEEDS {
        assert!(!EVAL_SEEDS.contains(&s), "train/eval seed leakage detected: {s}");
    }
    let train = train_scenarios();
    let eval = eval_scenarios();
    let teacher_limits = SearchLimits {
        time_budget_ms: f64::INFINITY,
        max_nodes: 256,
    };

    let heuristic_baseline = evaluate_policy(&eval, &EVAL_SEEDS, max_turns, || {
        Box::new(HeuristicPolicy::new())
    });
    let lookahead_reference = evaluate_policy(&eval, &EVAL_SEEDS, max_turns, || {
        Box::new(
            LookaheadPolicy::new()
                .with_rollout_seeds(2)
                .with_search_limits(teacher_limits),
        )
    });

    let mut rounds = Vec::new();
    let mut best_weights = SelfPlayWeights::default();
    let mut best_round = 0usize;

    // Round 0: Untrained zero-weight baseline.
    let r0_train = evaluate_policy(&train, &TRAIN_SEEDS, max_turns, || {
        Box::new(ValueGuidedPolicy::new(best_weights.clone()))
    });
    let r0_eval = evaluate_policy(&eval, &EVAL_SEEDS, max_turns, || {
        Box::new(ValueGuidedPolicy::new(best_weights.clone()))
    });
    let mut best_score = r0_eval.score;
    rounds.push(IterationRecord {
        round: 0,
        label: "zero_weight_baseline".into(),
        l2_lambda: 0.0,
        train_samples: 0,
        train_eval: r0_train,
        held_out_eval: r0_eval,
        promoted: true,
        decision: "初始基线".into(),
        weights: best_weights.clone(),
    });

    let mut buffer: Vec<TrainingSample> = Vec::new();

    // Round 1: Teacher (LookaheadPolicy) self-play distillation on TRAIN split.
    let mut r1_outcomes = Vec::new();
    for sc in &train {
        for &seed in &TRAIN_SEEDS {
            let mut teacher = LookaheadPolicy::new()
                .with_rollout_seeds(2)
                .with_search_limits(teacher_limits);
            let (samples, out) = collect_episode_samples(sc, seed, max_turns, &mut teacher);
            buffer.extend(samples);
            r1_outcomes.push(out);
        }
    }
    let w1 = SelfPlayWeights::fit_ridge(&buffer, 1.0);
    let r1_eval = evaluate_policy(&eval, &EVAL_SEEDS, max_turns, || {
        Box::new(ValueGuidedPolicy::new(w1.clone()))
    });
    let p1 = should_promote(r1_eval.score, best_score);
    let d1 = if p1 {
        best_weights = w1.clone();
        best_score = r1_eval.score;
        best_round = 1;
        "胜出晋级（独立评估严格优于基线）"
    } else {
        "未胜出，保留基线"
    };
    rounds.push(IterationRecord {
        round: 1,
        label: "teacher_ridge_lambda1".into(),
        l2_lambda: 1.0,
        train_samples: buffer.len(),
        train_eval: EvalSummary::from_outcomes(r1_outcomes),
        held_out_eval: r1_eval,
        promoted: p1,
        decision: d1.into(),
        weights: w1,
    });

    // Round 2: On-policy self-play iteration from current incumbent on TRAIN split.
    let mut r2_outcomes = Vec::new();
    for sc in &train {
        for &seed in &TRAIN_SEEDS {
            let mut inc = ValueGuidedPolicy::new(best_weights.clone());
            let (samples, out) = collect_episode_samples(sc, seed, max_turns, &mut inc);
            buffer.extend(samples);
            r2_outcomes.push(out);
        }
    }
    let w2 = SelfPlayWeights::fit_ridge(&buffer, 0.5);
    let r2_eval = evaluate_policy(&eval, &EVAL_SEEDS, max_turns, || {
        Box::new(ValueGuidedPolicy::new(w2.clone()))
    });
    let p2 = should_promote(r2_eval.score, best_score);
    let d2 = if p2 {
        best_weights = w2.clone();
        best_score = r2_eval.score;
        best_round = 2;
        "胜出晋级（独立评估严格优于当前基线）"
    } else {
        "未胜出，保留上一轮最优权重"
    };
    rounds.push(IterationRecord {
        round: 2,
        label: "selfplay_dagger_lambda0.5".into(),
        l2_lambda: 0.5,
        train_samples: buffer.len(),
        train_eval: EvalSummary::from_outcomes(r2_outcomes),
        held_out_eval: r2_eval,
        promoted: p2,
        decision: d2.into(),
        weights: w2,
    });

    // Round 3: Higher L2 regularization candidate over accumulated self-play buffer.
    let w3 = SelfPlayWeights::fit_ridge(&buffer, 8.0);
    let r3_train = evaluate_policy(&train, &TRAIN_SEEDS, max_turns, || {
        Box::new(ValueGuidedPolicy::new(w3.clone()))
    });
    let r3_eval = evaluate_policy(&eval, &EVAL_SEEDS, max_turns, || {
        Box::new(ValueGuidedPolicy::new(w3.clone()))
    });
    let p3 = should_promote(r3_eval.score, best_score);
    let d3 = if p3 {
        best_weights = w3.clone();
        best_round = 3;
        "胜出晋级（独立评估严格优于当前基线）"
    } else {
        "未胜出，保留上一轮最优权重"
    };
    rounds.push(IterationRecord {
        round: 3,
        label: "selfplay_ridge_lambda8".into(),
        l2_lambda: 8.0,
        train_samples: buffer.len(),
        train_eval: r3_train,
        held_out_eval: r3_eval,
        promoted: p3,
        decision: d3.into(),
        weights: w3,
    });

    SelfPlayLoopReport {
        train_seeds: TRAIN_SEEDS.to_vec(),
        eval_seeds: EVAL_SEEDS.to_vec(),
        max_turns,
        heuristic_baseline,
        lookahead_reference,
        rounds,
        best_round,
        best_weights,
        online_policy_modified: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn train_and_eval_seeds_are_disjoint() {
        for &s in &TRAIN_SEEDS {
            assert!(!EVAL_SEEDS.contains(&s), "seed {s} leaked into eval");
        }
        let t_names: Vec<_> = train_scenarios().into_iter().map(|s| s.name).collect();
        let e_names: Vec<_> = eval_scenarios().into_iter().map(|s| s.name).collect();
        for name in &t_names {
            assert!(!e_names.contains(name), "scenario {name} leaked into eval");
        }
    }

    #[test]
    fn feature_vector_excludes_ally_hp_to_prevent_reward_hacking() {
        let sc = &train_scenarios()[0];
        let mut a = sc.make_env(101);
        let mut b = sc.make_env(101);
        b.party[0].hp = 1;
        b.party[1].hp = 10;
        b.party[2].hp = b.party[2].max_hp;
        assert_eq!(extract_features(&a), extract_features(&b));
        // Mutating an objective combat metric (NP gauge) must change features.
        a.party[0].np = 100;
        assert_ne!(extract_features(&a), extract_features(&b));
    }

    #[test]
    fn lex_score_enforces_terminal_objective_and_promotion_gate() {
        let win_fast = LexScore::from_outcomes(&[EpisodeOutcome {
            scenario: "s".into(),
            seed: 1,
            cleared: true,
            turns: 3,
            skills_cast: 9,
            waves_cleared: 3,
            wave_damage_ratio: 0.0,
        }]);
        let win_slow_fewer_skills = LexScore::from_outcomes(&[EpisodeOutcome {
            scenario: "s".into(),
            seed: 1,
            cleared: true,
            turns: 4,
            skills_cast: 2,
            waves_cleared: 3,
            wave_damage_ratio: 0.0,
        }]);
        let win_fast_fewer_skills = LexScore::from_outcomes(&[EpisodeOutcome {
            scenario: "s".into(),
            seed: 1,
            cleared: true,
            turns: 3,
            skills_cast: 6,
            waves_cleared: 3,
            wave_damage_ratio: 0.0,
        }]);
        let fail_late = LexScore::from_outcomes(&[EpisodeOutcome {
            scenario: "s".into(),
            seed: 1,
            cleared: false,
            turns: 12,
            skills_cast: 0,
            waves_cleared: 2,
            wave_damage_ratio: 0.99,
        }]);
        assert!(win_fast_fewer_skills > win_fast);
        assert!(win_fast > win_slow_fewer_skills);
        assert!(win_slow_fewer_skills > fail_late);
        assert!(should_promote(win_fast_fewer_skills, win_fast));
        assert!(!should_promote(win_fast, win_fast));
        assert!(!should_promote(win_slow_fewer_skills, win_fast));
    }

    #[test]
    fn ridge_fit_is_deterministic_and_recovers_linear_signal() {
        let mut samples = Vec::new();
        for i in 0..40 {
            let mut f = [0.0f64; NUM_FEATURES];
            f[0] = 1.0;
            f[1] = (i % 5) as f64 / 4.0;
            f[2] = (i % 7) as f64 / 6.0;
            f[5] = ((i * 3) % 4) as f64 / 3.0;
            let target = 0.5 + 1.2 * f[1] - 0.8 * f[2] + 0.6 * f[5];
            samples.push(TrainingSample { features: f, target });
        }
        let w1 = SelfPlayWeights::fit_ridge(&samples, 1e-3);
        let w2 = SelfPlayWeights::fit_ridge(&samples, 1e-3);
        assert_eq!(w1.weights, w2.weights);
        let mut probe = [0.0f64; NUM_FEATURES];
        probe[0] = 1.0;
        probe[1] = 0.5;
        probe[2] = 0.25;
        probe[5] = 1.0;
        let expected = 0.5 + 1.2 * 0.5 - 0.8 * 0.25 + 0.6 * 1.0;
        assert!((w1.predict(&probe) - expected).abs() < 0.05);
    }
}
