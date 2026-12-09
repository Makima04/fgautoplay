//! Replay an [`ExternalBattleScript`] inside [`BattleSimEnv`] as a world-model fidelity probe.
//!
//! Laplace teams are known clears under Laplace's own rules (fixed 0.9 damage roll, user-chosen
//! cards and crits). Re-executing the exact same decisions in our simulator with
//! `DamageRollMode::MinRoll`, a forced hand and forced crits isolates *physics* gaps:
//! a failure means a missing/incorrect mechanic, never a policy mistake.

use serde::{Deserialize, Serialize};

use super::quest::{sim_quest_from_waves, ExternalQuestWaves};
use super::{append_start_np, CardPickKind, ExternalAction, ExternalBattleScript, ExternalServant, ExternalTurn};
use crate::ce_data::CE_PROFILES;
use crate::mystic_codes::master_skill_effect;
use crate::policy::{CePassiveEffect, ServantRuntimeStats, SkillAction, SkillKind};
use crate::servants_data::servant_spec;
use crate::sim_env::{BattleSimEnv, DamageRollMode, SimEnemy, SimServant};
use crate::skill_effects::{find_exact_profile, skill_effect_for_form};

#[derive(Debug, Clone, Copy)]
pub struct ReplayOptions {
    pub roll_mode: DamageRollMode,
    /// Extra no-skill filler turns allowed after an FGA script runs out (FGA falls back to auto).
    pub max_filler_turns: u32,
    pub seed: u64,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            roll_mode: DamageRollMode::MinRoll,
            max_filler_turns: 3,
            seed: 0x5EED_FA11,
        }
    }
}

/// Objective failure / divergence categories (aggregated into the benchmark report).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FailureKind {
    /// Servant / CE not in our CN DB.
    Unmapped,
    /// No enemy data for the quest phase.
    MissingQuest,
    /// Skill exists in the script but our DB has no effect data for it.
    SkillNoEffectData { turn: u32, servant: i32, skill: u8 },
    /// Skill still on cooldown in our sim (cooldown / CD-reduction gap).
    SkillOnCooldown { turn: u32, servant: i32, skill: u8 },
    /// Skill's NP-cost prerequisite unmet in our sim.
    SkillNpCost { turn: u32, servant: i32, skill: u8 },
    /// Caster dead/asleep in our sim but alive in the source.
    SkillCasterUnavailable { turn: u32, servant: i32, skill: u8 },
    MasterSkillRejected { turn: u32, skill: u8 },
    /// Script fires an NP our simulated gauge has not reached (NP economy gap).
    NpNotReady { turn: u32, servant: i32, np: i32 },
    /// Script ended with enemies left (damage model gap); ratio of current wave HP left.
    DamageShortfall { wave: u8, remaining_hp_ratio: f64 },
    PartyWiped { turn: u32 },
}

impl FailureKind {
    /// Stable bucket label for aggregation.
    pub fn bucket(&self) -> &'static str {
        match self {
            Self::Unmapped => "unmapped",
            Self::MissingQuest => "missing_quest",
            Self::SkillNoEffectData { .. } => "skill_no_effect_data",
            Self::SkillOnCooldown { .. } => "skill_on_cooldown",
            Self::SkillNpCost { .. } => "skill_np_cost",
            Self::SkillCasterUnavailable { .. } => "skill_caster_unavailable",
            Self::MasterSkillRejected { .. } => "master_skill_rejected",
            Self::NpNotReady { .. } => "np_not_ready",
            Self::DamageShortfall { .. } => "damage_shortfall",
            Self::PartyWiped { .. } => "party_wiped",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnTrace {
    pub turn: u32,
    pub wave: u8,
    pub enemy_hp_before: i64,
    pub enemy_hp_after: i64,
    pub nps_requested: Vec<u8>,
    pub np_before_cards: [i32; 3],
    pub np_after: [i32; 3],
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplayOutcome {
    pub cleared: bool,
    pub turns: u32,
    pub script_turns: usize,
    /// Every divergence in chronological order (also recorded for cleared runs).
    pub issues: Vec<FailureKind>,
    /// Root cause for a failed replay: first divergence, else shortfall / wipe.
    pub primary: Option<FailureKind>,
    pub final_wave: u8,
    pub traces: Vec<TurnTrace>,
    /// Per-turn wave index (usable by `fga::to_fga_string`).
    pub wave_of_turn: Vec<u8>,
}

fn ce_effect(no: Option<u32>, mlb: bool) -> CePassiveEffect {
    no.and_then(|n| CE_PROFILES.iter().find(|p| p.collection_no == n))
        .map(|p| if mlb { p.mlb } else { p.base })
        .unwrap_or_default()
}

/// Build a fully-statted `SimServant` from the IR (ATK, NP level, skill levels, CE, start NP, Append 5).
pub fn sim_servant(es: &ExternalServant) -> SimServant {
    let ce = ce_effect(es.ce_collection_no, es.ce_mlb);
    let passive_start = find_exact_profile(es.collection_no).map_or(0, |p| p.passive.start_np);
    let start_np = (append_start_np(es.append_np_lv) + ce.start_np + passive_start).clamp(0, 300);
    let skill_form = find_exact_profile(es.collection_no)
        .filter(|p| p.alt_skills.is_some() || p.alt_np.is_some())
        .map(|p| {
            if let Some(tid) = es.td_id {
                if p.form1_np_id != 0 && tid == p.form1_np_id {
                    return 1;
                }
                if p.form0_np_id != 0 && tid == p.form0_np_id {
                    return 0;
                }
            }
            u8::from(es.limit_count >= 3)
        })
        .unwrap_or(0);
    SimServant::new(es.collection_no, start_np)
        .with_append5(es.append5_lv)
        .with_runtime(ServantRuntimeStats {
            real_atk: es.real_atk,
            np_level: Some(es.td_lv.clamp(1, 5)),
            skill_levels: Some(es.skill_lvs.map(|l| l.clamp(1, 10))),
            ce_effect: ce,
            skill_form,
        })
}

fn wave_hp(env: &BattleSimEnv) -> i64 {
    let cur: i64 = env
        .current_enemies()
        .iter()
        .map(|e| e.hp.max(0) as i64 + e.bar_hps.iter().map(|&h| h as i64).sum::<i64>())
        .sum();
    let reserve: i64 = env
        .wave_reserves
        .get(env.wave_idx)
        .map(|r| r.iter().map(|e| e.hp as i64).sum())
        .unwrap_or(0);
    cur + reserve
}

fn wave_total_hp(enemies: &[SimEnemy], reserves: &[SimEnemy]) -> i64 {
    enemies
        .iter()
        .chain(reserves.iter())
        .map(|e| e.max_hp as i64 + e.bar_hps.iter().map(|&h| h as i64).sum::<i64>())
        .sum()
}

fn classify_skill_rejection(env: &BattleSimEnv, slot: usize, skill: usize, turn: u32) -> FailureKind {
    let s = &env.party[slot];
    let sid = s.id;
    if s.hp <= 0 || s.sleep_turns > 0 {
        return FailureKind::SkillCasterUnavailable { turn, servant: sid, skill: skill as u8 };
    }
    if s.skill_cd[skill] > 0 {
        return FailureKind::SkillOnCooldown { turn, servant: sid, skill: skill as u8 };
    }
    let eff = skill_effect_for_form(servant_spec(sid), skill, s.runtime.skill_form);
    if eff.is_empty() {
        return FailureKind::SkillNoEffectData { turn, servant: sid, skill: skill as u8 };
    }
    FailureKind::SkillNpCost { turn, servant: sid, skill: skill as u8 }
}

/// Apply the pre-attack actions of one turn; returns the enemy target chosen.
fn apply_actions(
    env: &mut BattleSimEnv,
    turn: &ExternalTurn,
    turn_no: u32,
    issues: &mut Vec<FailureKind>,
) -> Option<u8> {
    let mut target = turn.enemy_target;
    for a in &turn.actions {
        let before = env.total_skills_cast;
        match a {
            ExternalAction::ServantSkill { slot, skill, targets } => {
                let (slot, skill) = (*slot as usize, *skill as usize);
                if slot >= 3 || skill >= 3 {
                    continue;
                }
                let ally = targets.first().copied().filter(|&t| t < 3).unwrap_or(slot as u8);
                let pre = classify_skill_rejection(env, slot, skill, turn_no);
                env.apply_skill_action(SkillAction::servant(slot, skill, ally as usize + 1));
                if env.total_skills_cast == before {
                    issues.push(pre);
                }
            }
            ExternalAction::MasterSkill { skill, target: t } => {
                env.apply_skill_action(SkillAction {
                    kind: SkillKind::Master,
                    servant: 0,
                    skill: *skill as usize,
                    target: t.unwrap_or(0) as usize + 1,
                    swap: None,
                    enemy: None,
                });
                if env.total_skills_cast == before {
                    issues.push(FailureKind::MasterSkillRejected { turn: turn_no, skill: *skill });
                }
            }
            ExternalAction::OrderChange { skill, front, back } => {
                // Laplace may reference a non-order-change MC slot only for OC-capable codes.
                let skill = env
                    .mystic_code
                    .and_then(|(id, lv)| {
                        (0..3).find(|&k| master_skill_effect(id, lv, k).is_some_and(|e| e.is_order_change))
                    })
                    .unwrap_or(*skill as usize);
                env.apply_skill_action(SkillAction {
                    kind: SkillKind::OrderChange,
                    servant: 0,
                    skill,
                    target: 0,
                    swap: Some((*front as usize, *back as usize)),
                    enemy: None,
                });
                if env.total_skills_cast == before {
                    issues.push(FailureKind::MasterSkillRejected { turn: turn_no, skill: skill as u8 });
                }
            }
            ExternalAction::TargetEnemy { enemy } => target = Some(*enemy),
            ExternalAction::CommandSpellNp { target: t } => {
                if let Some(s) = env.party.get_mut((*t as usize).min(2)) {
                    s.np = (s.np + 100).min(300);
                }
            }
        }
    }
    target
}

/// Force the exact Laplace chain into the hand; returns the `execute_cards` key string.
fn force_hand(env: &mut BattleSimEnv, turn: &ExternalTurn) -> String {
    let mut keys = String::new();
    let mut pos = 0usize;
    let cards = turn.cards.as_deref().unwrap_or(&[]);
    for c in cards {
        match c.kind {
            CardPickKind::Np => keys.push((b'6' + c.slot.min(2)) as char),
            CardPickKind::Face { color, .. } if pos < 5 => {
                env.hand_groups[pos] = c.slot.min(2) as usize;
                env.hand_colors[pos] = color.min(2) as i32;
                env.hand_crit[pos] = if c.critical { 10 } else { 0 };
                keys.push((b'1' + pos as u8) as char);
                pos += 1;
            }
            CardPickKind::Face { .. } => {}
        }
    }
    keys
}

/// FGA turns specify NPs only: fill face cards from the dealt hand (Buster > Arts > Quick).
fn fill_hand_keys(env: &BattleSimEnv, turn: &ExternalTurn) -> String {
    let mut order: Vec<usize> = (0..5).filter(|&i| env.party[env.hand_groups[i].min(2)].hp > 0).collect();
    let rank = |c: i32| match c {
        2 => 0,
        0 => 1,
        _ => 2,
    };
    order.sort_by_key(|&i| rank(env.hand_colors[i]));
    let mut face = order.into_iter().map(|i| (b'1' + i as u8) as char);
    let mut keys = String::new();
    for _ in 0..turn.cards_before_np.min(2) {
        if let Some(k) = face.next() {
            keys.push(k);
        }
    }
    for &np in &turn.np_order {
        keys.push((b'6' + np.min(2)) as char);
    }
    while keys.chars().count() < 3 {
        match face.next() {
            Some(k) => keys.push(k),
            None => break,
        }
    }
    keys
}

fn run_turn(
    env: &mut BattleSimEnv,
    turn: &ExternalTurn,
    issues: &mut Vec<FailureKind>,
    traces: &mut Vec<TurnTrace>,
    wave_of_turn: &mut Vec<u8>,
) {
    env.turn += 1;
    let turn_no = env.turn;
    let wave = env.wave_idx.min(u8::MAX as usize) as u8;
    let hp_before = wave_hp(env);
    let target = apply_actions(env, turn, turn_no, issues);
    let keys = if turn.cards.is_some() {
        force_hand(env, turn)
    } else {
        fill_hand_keys(env, turn)
    };
    let np_before = [env.party[0].np, env.party[1].np, env.party[2].np];
    let nps = turn.nps();
    for &slot in &nps {
        let s = &env.party[(slot as usize).min(2)];
        if s.np < 100 {
            issues.push(FailureKind::NpNotReady { turn: turn_no, servant: s.id, np: s.np });
        }
    }
    env.execute_cards(&keys, target.map_or(-1, i32::from));
    let hp_after = wave_hp(env);
    env.finish_turn_phase();
    wave_of_turn.push(wave);
    traces.push(TurnTrace {
        turn: turn_no,
        wave,
        enemy_hp_before: hp_before,
        enemy_hp_after: hp_after,
        nps_requested: nps,
        np_before_cards: np_before,
        np_after: [env.party[0].np, env.party[1].np, env.party[2].np],
    });
}

/// Replay `script` against `quest` (enemy waves) and classify any divergence.
pub fn replay_script(
    script: &ExternalBattleScript,
    quest: Option<&ExternalQuestWaves>,
    opts: ReplayOptions,
) -> ReplayOutcome {
    let mut out = ReplayOutcome {
        script_turns: script.turns.len(),
        ..Default::default()
    };
    if !script.flags.is_replayable() {
        out.primary = Some(FailureKind::Unmapped);
        return out;
    }
    let Some(quest) = quest.filter(|q| !q.waves.is_empty()) else {
        out.primary = Some(FailureKind::MissingQuest);
        return out;
    };
    let (sim_quest, reserves) = sim_quest_from_waves(quest);
    let front = script.frontline();
    let party = [0, 1, 2].map(|i| match front[i] {
        Some(es) => sim_servant(es),
        None => {
            let mut empty = SimServant::new(0, 0);
            empty.hp = 0;
            empty
        }
    });
    let back_slots = script.backline_slots();
    let last_occupied = back_slots.iter().rposition(Option::is_some);
    let backline: Vec<SimServant> = match last_occupied {
        Some(end) => back_slots[..=end]
            .iter()
            .map(|slot| match slot {
                Some(es) => sim_servant(es),
                None => {
                    let mut empty = SimServant::new(0, 0);
                    empty.hp = 0;
                    empty
                }
            })
            .collect(),
        None => Vec::new(),
    };
    let mut env = BattleSimEnv::new(sim_quest, party, opts.seed)
        .with_backline(backline)
        .with_roll_mode(opts.roll_mode)
        .with_mystic_code(script.mystic_code);
    env.wave_reserves = reserves;
    let wave_hp_total: Vec<i64> = env
        .quest
        .waves
        .iter()
        .zip(env.wave_reserves.iter())
        .map(|(w, r)| wave_total_hp(w, r))
        .collect();

    let is_wave_relative = script.turns.iter().any(|t| t.wave.is_some());
    let mut issues = Vec::new();
    let mut traces = Vec::new();
    let mut wave_of_turn = Vec::new();
    if is_wave_relative {
        let mut idx = 0usize;
        let mut filler_used = 0u32;
        while !env.is_cleared() && !env.is_defeated() {
            let w = env.wave_idx as u8;
            while idx < script.turns.len() && script.turns[idx].wave.unwrap_or(0) < w {
                idx += 1;
            }
            let turn = if idx < script.turns.len() && script.turns[idx].wave.unwrap_or(0) == w {
                idx += 1;
                script.turns[idx - 1].clone()
            } else {
                if filler_used >= opts.max_filler_turns {
                    break;
                }
                filler_used += 1;
                ExternalTurn::default()
            };
            run_turn(&mut env, &turn, &mut issues, &mut traces, &mut wave_of_turn);
        }
    } else {
        for t in &script.turns {
            if env.is_cleared() || env.is_defeated() {
                break;
            }
            run_turn(&mut env, t, &mut issues, &mut traces, &mut wave_of_turn);
        }
    }

    out.cleared = env.is_cleared();
    out.turns = env.turn;
    out.final_wave = env.wave_idx.min(u8::MAX as usize) as u8;
    if !out.cleared {
        let terminal = if env.is_defeated() {
            FailureKind::PartyWiped { turn: env.turn }
        } else {
            let total = wave_hp_total.get(env.wave_idx).copied().unwrap_or(1).max(1);
            FailureKind::DamageShortfall {
                wave: out.final_wave,
                remaining_hp_ratio: (wave_hp(&env) as f64 / total as f64).clamp(0.0, 1.0),
            }
        };
        out.primary = Some(issues.first().cloned().unwrap_or_else(|| terminal.clone()));
        issues.push(terminal);
    }
    out.issues = issues;
    out.traces = traces;
    out.wave_of_turn = wave_of_turn;
    out
}
