//! Offline Human-vs-AI shadow evaluator & Markdown strategy report generator.
//!
//! For each recorded battle turn:
//! 1. Builds a deterministic `BattleVision` & `BattleSimEnv` snapshot from `state_before`.
//! 2. Replays the human's actual semantic actions inside `BattleSimEnv` to compare predicted
//!    damage and post-turn NP against the real-device observed `RecordedTurnOutcome`.
//! 3. Runs `LookaheadPolicy` (Beam Search) and a fast `DeterminizedMctsSolver` on the exact
//!    same snapshot to highlight policy divergence and physics gaps.
//! 4. Exports a self-contained Chinese `report.md` and persists updated `session.json`.

use std::fs;
use std::io;
use std::path::Path;

use fgo_battle::{
    BattlePolicy, BattleSimEnv, BattleVision, CePassiveEffect, DamageRollMode, LookaheadPolicy,
    ServantRuntimeStats, SkillAction, SkillKind, TimedBuff, UNKNOWN, ce_passive_by_name,
};

use super::types::{
    RecordedBattleSession, RecordedTurn, RecordedTurnState, SemanticAction, ShadowAiComparison,
    format_cst_pretty, now_unix_secs, save_recorded_session,
};
use crate::formation::{FormationSlotStats, RosterCache};

/// `BattleVision` adapter backed by a single recorded turn's snapshot.
pub struct RecordedTurnVision<'a> {
    state: &'a RecordedTurnState,
    runtime_stats: [ServantRuntimeStats; 3],
    mystic_code: Option<(u32, u8)>,
    upcoming_waves: Vec<[i32; 3]>,
}

impl<'a> RecordedTurnVision<'a> {
    pub fn new(
        state: &'a RecordedTurnState,
        formation: &[FormationSlotStats],
        roster: Option<&RosterCache>,
        account: &str,
        mystic_code: Option<(u32, u8)>,
        upcoming_waves: Vec<[i32; 3]>,
    ) -> Self {
        let runtime_stats = std::array::from_fn(|i| {
            let mut slot_stats = formation.get(i).cloned().unwrap_or(FormationSlotStats {
                slot: i,
                ..Default::default()
            });
            let sid = state.servants[i].servant_id;
            if sid > 0 {
                if let Some(rc) = roster {
                    rc.apply_servant_for(account, sid, &mut slot_stats);
                }
            }
            let ce_effect = slot_stats
                .ce_name
                .as_deref()
                .and_then(|n| ce_passive_by_name(n, slot_stats.ce_mlb))
                .unwrap_or(CePassiveEffect::default());
            ServantRuntimeStats {
                real_atk: slot_stats.atk,
                np_level: slot_stats.np_level,
                skill_levels: slot_stats.skills,
                ce_effect,
                skill_form: state.servants[i].skill_form.max(slot_stats.skill_form),
            }
        });
        Self {
            state,
            runtime_stats,
            mystic_code,
            upcoming_waves,
        }
    }
}

impl BattleVision for RecordedTurnVision<'_> {
    fn field_damage_bonus(&self) -> Option<fgo_battle::policy::FieldDamageBonus> {
        self.state.field_damage_bonus
    }

    fn get_stage(&self) -> i32 {
        self.state.wave.max(1)
    }

    fn get_stage_total(&self) -> i32 {
        self.state.wave_total.max(self.state.wave).max(1)
    }

    fn get_field_servant(&self, pos: usize) -> i32 {
        self.state.servants.get(pos).map_or(0, |s| s.servant_id)
    }

    fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
        self.runtime_stats.get(pos).copied().unwrap_or_default()
    }

    fn get_enemy_hp(&self, pos: usize) -> i32 {
        self.state.enemies.get(pos).map_or(0, |e| e.hp)
    }

    fn get_enemy_np(&self, pos: usize) -> (i32, i32) {
        self.state
            .enemies
            .get(pos)
            .map_or((0, 0), |e| (e.np_cur, e.np_max))
    }

    fn get_enemy_break_bars(&self, pos: usize) -> u8 {
        self.state.enemies.get(pos).map_or(0, |e| e.break_bars)
    }

    fn get_enemy_bar_hps(&self, pos: usize) -> Vec<i32> {
        self.state
            .enemies
            .get(pos)
            .map_or_else(Vec::new, |e| e.bar_hps.clone())
    }

    fn get_enemy_attribute(&self, pos: usize) -> u8 {
        self.state.enemies.get(pos).map_or(0, |e| e.attribute)
    }

    fn get_enemy_traits(&self, pos: usize) -> u64 {
        self.state.enemies.get(pos).map_or(0, |e| e.traits)
    }

    fn get_enemy_invul_turns(&self, pos: usize) -> u8 {
        if self.state.enemies.get(pos).is_some_and(|e| e.invul) {
            1
        } else {
            0
        }
    }

    fn get_enemy_evade_turns(&self, pos: usize) -> u8 {
        if self.state.enemies.get(pos).is_some_and(|e| e.evade) {
            1
        } else {
            0
        }
    }

    fn get_enemy_def_up_pct(&self, pos: usize) -> i32 {
        if self.state.enemies.get(pos).is_some_and(|e| e.def_up) {
            30
        } else {
            0
        }
    }

    fn get_enemy_guts(&self, pos: usize) -> i32 {
        if self.state.enemies.get(pos).is_some_and(|e| e.guts) {
            10_000
        } else {
            0
        }
    }

    fn get_ally_observed_defense(&self, pos: usize) -> (bool, bool, bool) {
        self.state
            .servants
            .get(pos)
            .map_or((false, false, false), |s| (s.solemn_def, s.invul, s.evade))
    }

    fn get_ally_pierce_invul(&self, pos: usize) -> bool {
        self.state.servants.get(pos).is_some_and(|s| s.pierce_invul)
    }

    fn get_ally_sure_hit(&self, pos: usize) -> bool {
        self.state.servants.get(pos).is_some_and(|s| s.sure_hit)
    }

    fn get_enemy_class(&self, pos: usize) -> Option<u8> {
        self.state.enemies.get(pos).and_then(|e| e.class_id)
    }

    fn get_field_servant_np(&self, pos: usize) -> i32 {
        self.state.servants.get(pos).map_or(UNKNOWN, |s| s.np)
    }

    fn get_field_servant_hp(&self, pos: usize) -> i32 {
        self.state.servants.get(pos).map_or(UNKNOWN, |s| s.hp)
    }

    fn skill_cooldown(&self, slot: usize, skill: usize) -> Option<u8> {
        let cd = *self.state.servants.get(slot)?.skill_cd.get(skill)?;
        (cd > 0 || self.is_skill_ready(slot, skill)).then_some(cd)
    }

    fn master_cooldown(&self, skill: usize) -> Option<u8> {
        self.state.master_skill_cd.get(skill).copied()
    }

    fn is_skill_ready(&self, servant: usize, skill: usize) -> bool {
        self.state
            .servants
            .get(servant)
            .is_some_and(|s| skill < 3 && s.skill_ready[skill] && s.skill_cd[skill] == 0)
    }

    fn is_hougu_ready(&self) -> [bool; 3] {
        if let Some(ref h) = self.state.hand {
            h.np_ready
        } else {
            std::array::from_fn(|i| {
                let s = &self.state.servants[i];
                !s.np_sealed && (s.np >= 100 || s.np_ready)
            })
        }
    }

    fn is_hougu_sealed(&self) -> [bool; 3] {
        if let Some(ref h) = self.state.hand {
            h.np_sealed
        } else {
            std::array::from_fn(|i| self.state.servants[i].np_sealed)
        }
    }

    fn get_card_color(&self) -> [i32; 5] {
        self.state.hand.as_ref().map_or([-1; 5], |h| h.colors)
    }

    fn get_card_groups(&self) -> [usize; 5] {
        self.state
            .hand
            .as_ref()
            .map_or([0, 1, 2, 0, 1], |h| h.groups)
    }

    fn get_card_critical_rate(&self) -> [i32; 5] {
        self.state.hand.as_ref().map_or([0; 5], |h| h.crits)
    }

    fn get_stars(&self) -> i32 {
        self.state.stars
    }

    fn upcoming_waves(&self) -> Vec<[i32; 3]> {
        self.upcoming_waves.clone()
    }

    fn get_mystic_code(&self) -> Option<(u32, u8)> {
        self.mystic_code
    }

    fn is_master_skill_ready(&self, skill: usize) -> bool {
        self.state.master_skill_cd.get(skill).copied().unwrap_or(0) == 0
    }
}

fn format_skill_action_cn(act: &SkillAction) -> String {
    match act.kind {
        SkillKind::Servant => {
            if act.target > 0 {
                format!("S{}-{}→T{}", act.servant + 1, act.skill + 1, act.target)
            } else {
                format!("S{}-{}", act.servant + 1, act.skill + 1)
            }
        }
        SkillKind::Master => {
            if act.target > 0 {
                format!("M{}→T{}", act.skill + 1, act.target)
            } else {
                format!("M{}", act.skill + 1)
            }
        }
        SkillKind::OrderChange => {
            if let Some((f, b)) = act.swap {
                format!("M{}(换人 F{}↔B{})", act.skill + 1, f + 1, b + 1)
            } else {
                format!("M{}(换人)", act.skill + 1)
            }
        }
        SkillKind::Enemy => format!("切敌{}", act.enemy.unwrap_or(0) + 1),
    }
}

fn normalized_skill_key_from_semantic(act: &SemanticAction) -> Option<String> {
    match act {
        SemanticAction::ServantSkill {
            servant,
            skill,
            target,
            cancelled: false,
            ..
        } => Some(match target {
            Some(t) => format!("S{}-{}->T{t}", servant + 1, skill + 1),
            None => format!("S{}-{}", servant + 1, skill + 1),
        }),
        SemanticAction::MasterSkill {
            skill,
            target,
            order_change,
            cancelled: false,
        } => Some(if let Some((f, b)) = order_change {
            format!("OC({}:{f}<->{b})", skill + 1)
        } else if let Some(t) = target {
            format!("M{}->T{t}", skill + 1)
        } else {
            format!("M{}", skill + 1)
        }),
        _ => None,
    }
}

fn normalized_skill_key_from_ai(act: &SkillAction) -> String {
    match act.kind {
        SkillKind::Servant => {
            if act.target > 0 {
                format!("S{}-{}->T{}", act.servant + 1, act.skill + 1, act.target)
            } else {
                format!("S{}-{}", act.servant + 1, act.skill + 1)
            }
        }
        SkillKind::Master => {
            if act.target > 0 {
                format!("M{}->T{}", act.skill + 1, act.target)
            } else {
                format!("M{}", act.skill + 1)
            }
        }
        SkillKind::OrderChange => {
            if let Some((f, b)) = act.swap {
                format!("OC({}:{f}<->{b})", act.skill + 1)
            } else {
                format!("OC({})", act.skill + 1)
            }
        }
        SkillKind::Enemy => format!("E{}", act.enemy.unwrap_or(0)),
    }
}

fn format_card_keys_cn(keys: &str) -> String {
    let parts: Vec<String> = keys
        .chars()
        .take(3)
        .map(|c| match c {
            '6' => "宝具1".into(),
            '7' => "宝具2".into(),
            '8' => "宝具3".into(),
            other => format!("卡{other}"),
        })
        .collect();
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join("→")
    }
}

/// Analyze a single recorded turn against `BattleSimEnv`, `LookaheadPolicy`, and `DeterminizedMctsSolver`.
/// Returns `(comparison, next_turn_carried_buffs)` so multi-turn buffs (e.g. Merlin NP 5T regen,
/// Castoria/DPS 3T buffs) propagate accurately into the next turn's offline replay.
#[allow(clippy::too_many_arguments)]
pub fn analyze_turn_with_buffs(
    turn: &RecordedTurn,
    formation: &[FormationSlotStats],
    roster: Option<&RosterCache>,
    account: &str,
    mystic_code: Option<(u32, u8)>,
    upcoming_waves: Vec<[i32; 3]>,
    carried_buffs: &[Vec<TimedBuff>; 3],
    _run_mcts: bool,
) -> (ShadowAiComparison, [Vec<TimedBuff>; 3]) {
    compare_turn(turn, formation, roster, account, mystic_code, upcoming_waves, carried_buffs, true)
}

#[allow(clippy::too_many_arguments)]
fn compare_turn(
    turn: &RecordedTurn,
    formation: &[FormationSlotStats],
    roster: Option<&RosterCache>,
    account: &str,
    mystic_code: Option<(u32, u8)>,
    upcoming_waves: Vec<[i32; 3]>,
    carried_buffs: &[Vec<TimedBuff>; 3],
    search: bool,
) -> (ShadowAiComparison, [Vec<TimedBuff>; 3]) {
    let mut cmp = ShadowAiComparison::default();
    if turn.state_before.hand.as_ref().is_some_and(|h| h.uncertain.contains(&true)) {
        cmp.notes.push("部分指令卡归属不明，模拟使用估计槽位，伤害与决策差异仅供参考".into());
    }
    let has_any_servant = turn.state_before.servants.iter().any(|s| s.servant_id > 0);
    let has_any_enemy = turn.state_before.enemies.iter().any(|e| e.hp > 0);
    if !has_any_servant || !has_any_enemy {
        cmp.notes
            .push("本回合缺少有效从者或敌方血量 OCR，跳过模拟对比".into());
        return (cmp, carried_buffs.clone());
    }

    let vision = RecordedTurnVision::new(
        &turn.state_before,
        formation,
        roster,
        account,
        mystic_code,
        upcoming_waves,
    );

    // 1. Replay the human's actual sequence inside BattleSimEnv (Expected roll mode),
    //    seeded with multi-turn active buffs carried from earlier turns.
    let initial_hp: [i32; 3] = std::array::from_fn(|i| turn.state_before.servants[i].hp.max(0));
    let mut human_sim = BattleSimEnv::from_vision(&vision, carried_buffs, &initial_hp, 42)
        .with_roll_mode(DamageRollMode::Expected);
    let enemy_hp_before: i32 = human_sim
        .current_enemies()
        .iter()
        .filter(|e| e.is_alive())
        .map(|e| e.hp)
        .sum();
    let break_bars_before: [u8; 3] =
        std::array::from_fn(|i| turn.state_before.enemies[i].break_bars);
    let mut human_target: i32 = 0;
    let mut human_used_order_change = false;
    let mut human_cards: Option<String> = None;

    for act in &turn.actions {
        match act {
            SemanticAction::ServantSkill {
                servant,
                skill,
                target,
                cancelled: false,
                ..
            } => {
                if !search && *servant < 3 && *skill < 3 {
                    let cd = human_sim.party[*servant].skill_cd[*skill];
                    if cd > 0 {
                        cmp.notes.push(format!("S{}-{} 因模拟 CD={cd} 跳过", servant + 1, skill + 1));
                    }
                }
                human_sim.apply_skill_action(SkillAction::servant(
                    *servant,
                    *skill,
                    target.unwrap_or(1),
                ));
            }
            SemanticAction::MasterSkill {
                skill,
                target,
                order_change,
                cancelled: false,
            } => {
                if let Some((f, b)) = order_change {
                    human_used_order_change = true;
                    human_sim.apply_skill_action(SkillAction::order_change(*skill, *f, *b));
                } else {
                    human_sim.apply_skill_action(SkillAction::master(*skill, target.unwrap_or(1)));
                }
            }
            SemanticAction::SelectEnemyTarget { enemy } => {
                human_target = *enemy as i32;
            }
            SemanticAction::SelectCards { cards } if !cards.is_empty() => {
                let keys: String = cards.iter().collect();
                human_cards = Some(keys);
            }
            _ => {}
        }
    }

    if let Some(ref keys) = human_cards {
        // Preserve the real recorded BattleCommand hand (card colors, owners, crit rates) so
        // mid-turn card-lock skills (e.g. U-Olga S1 / Ciel S3) calling `deal_hand()` in the sim
        // never overwrite the observed card order with default deck ordering.
        if let Some(ref obs_hand) = turn.state_before.hand {
            if obs_hand.colors.iter().all(|&c| (0..=2).contains(&c)) {
                human_sim.hand_colors = obs_hand.colors;
                human_sim.hand_groups = obs_hand.groups;
                human_sim.hand_crit =
                    std::array::from_fn(|i| recorded_crit_to_sim(obs_hand.crits[i]));
            }
        }
        let before_casts = human_sim.total_nps_cast;
        human_sim.execute_cards(keys, human_target);
        if !search {
            let selected = keys.chars().filter(|c| matches!(c, '6'..='8')).count() as u32;
            let cast = human_sim.total_nps_cast - before_casts;
            if selected != cast {
                cmp.notes.push(format!("记录选择 {selected} 次宝具，模拟释放 {cast} 次"));
            }
        }
        let enemy_hp_after: i32 = human_sim
            .current_enemies()
            .iter()
            .filter(|e| e.is_alive())
            .map(|e| e.hp)
            .sum();
        let pred_dmg = (enemy_hp_before - enemy_hp_after).max(0);
        cmp.human_sim_pred_damage = Some(pred_dmg);
        // Advance end-of-turn NP/HP/star regen so `pred_np_after` includes Merlin/passive per-turn regen!
        human_sim.finish_turn_phase();
        cmp.human_sim_pred_np_after = Some([
            human_sim.party[0].np,
            human_sim.party[1].np,
            human_sim.party[2].np,
        ]);
    }

    let next_buffs: [Vec<TimedBuff>; 3] = std::array::from_fn(|i| human_sim.party[i].buffs.clone());

    if !search {
        if let Some(outcome) = &turn.outcome {
            cmp.actual_damage = outcome.total_observed_damage;
            cmp.actual_np_after = Some(outcome.servant_np_after);
        }
        return (cmp, next_buffs);
    }

    if let Some(ref outcome) = turn.outcome {
        cmp.actual_damage = outcome.total_observed_damage;
        cmp.actual_np_after = Some(outcome.servant_np_after);

        let any_bar_broken = outcome.wave_cleared
            || (0..3).any(|e| {
                break_bars_before[e] > 0
                    && outcome.enemy_hp_delta[e] == Some(turn.state_before.enemies[e].hp)
            });

        if let (Some(pred), Some(actual)) = (cmp.human_sim_pred_damage, cmp.actual_damage) {
            if any_bar_broken {
                if pred < actual {
                    let err = (pred - actual) as f64 / actual.max(1) as f64 * 100.0;
                    cmp.damage_error_pct = Some(err);
                    cmp.notes.push(format!(
                        "实战已击破本条血/清波（下界 {actual}），模拟器仅预测 {pred}（低估 {:.1}%，可能漏掉特攻/礼装/敌方减防）",
                        err.abs()
                    ));
                } else {
                    cmp.notes.push(format!(
                        "本回合已击破血条/清波（模拟器同样预测击穿 {actual}）"
                    ));
                }
            } else if actual > 0 {
                let err = (pred - actual) as f64 / actual as f64 * 100.0;
                cmp.damage_error_pct = Some(err);
                if err.abs() >= 15.0 {
                    let dir = if err < 0.0 { "低估" } else { "高估" };
                    cmp.notes.push(format!(
                        "物理伤害误差 {dir} {:.1}%（模拟 {pred} vs 实测 {actual}）：建议核查从者 ATK/宝具等级/礼装/特攻或敌方防 Buff",
                        err.abs()
                    ));
                }
            }
        }

        if let Some(pred_np) = cmp.human_sim_pred_np_after {
            for s in 0..3 {
                if let Some(act_np) = outcome.servant_np_after[s] {
                    let diff = pred_np[s] - act_np;
                    if diff.abs() >= 10 {
                        cmp.notes.push(format!(
                            "从者{} 模拟 NP={} vs 实测 NP={}（偏差 {:+}%）",
                            s + 1,
                            pred_np[s],
                            act_np,
                            diff
                        ));
                    }
                }
            }
        }
    }

    // 2. Shadow LookaheadPolicy (Beam Search) on the exact same pre-turn vision.
    let auto_mc = mystic_code.is_some();
    let mut lookahead = LookaheadPolicy::new()
        .with_auto_master_skill(auto_mc)
        .with_verify_min_roll(true);
    lookahead.begin_turn(&vision, turn.turn_index.max(1));
    let ai_skills = lookahead.skill_actions(&vision);
    cmp.lookahead_skills = ai_skills.iter().map(format_skill_action_cn).collect();
    if let Some(report) = lookahead.eval_report() {
        cmp.lookahead_summary = report;
    }

    // Replay Lookahead's skills in a cloned sim so card selection sees post-skill NP/stars.
    let mut ai_post_sim = BattleSimEnv::from_vision(&vision, carried_buffs, &initial_hp, 42);
    for act in &ai_skills {
        ai_post_sim.apply_skill_action(*act);
    }
    let ai_cards = lookahead.select_cards(&ai_post_sim);
    if !ai_cards.is_empty() {
        cmp.lookahead_cards = Some(ai_cards.clone());
    }

    // 4. Compare Human vs Lookahead for divergence flagging.
    let mut human_skill_keys: Vec<String> = turn
        .actions
        .iter()
        .filter_map(normalized_skill_key_from_semantic)
        .collect();
    let mut ai_skill_keys: Vec<String> =
        ai_skills.iter().map(normalized_skill_key_from_ai).collect();
    // Compare sorted skill sets (ignoring target differences when human didn't trigger ally modal).
    human_skill_keys.sort();
    ai_skill_keys.sort();
    let strip_default_target = |v: &[String]| -> Vec<String> {
        v.iter()
            .map(|s| s.split("->").next().unwrap_or(s).to_string())
            .collect()
    };
    let skills_differ =
        strip_default_target(&human_skill_keys) != strip_default_target(&ai_skill_keys);
    let cards_differ = match (&human_cards, &cmp.lookahead_cards) {
        (Some(h), Some(a)) => h != a,
        _ => false,
    };
    cmp.diverged = skills_differ || cards_differ;

    if human_used_order_change && !ai_skills.iter().any(|a| a.kind == SkillKind::OrderChange) {
        cmp.notes
            .push("策略分歧：人类主动使用了战斗服换人，而 AI 未触发换人".into());
    } else if skills_differ {
        cmp.notes
            .push("策略分歧：人类与 Lookahead 技能释放组合不同".into());
    }
    if cards_differ {
        cmp.notes.push(format!(
            "选卡分歧：人类 {} vs Lookahead {}",
            human_cards
                .as_deref()
                .map(format_card_keys_cn)
                .unwrap_or_else(|| "—".into()),
            cmp.lookahead_cards
                .as_deref()
                .map(format_card_keys_cn)
                .unwrap_or_else(|| "—".into())
        ));
    }

    (cmp, next_buffs)
}

fn recorded_crit_to_sim(crit: i32) -> i32 {
    crit.clamp(0, 10)
}

#[cfg(test)]
mod recorded_crit_tests {
    use super::recorded_crit_to_sim;

    #[test]
    fn recorded_crit_rate_is_already_on_the_zero_to_ten_scale() {
        assert_eq!(recorded_crit_to_sim(10), 10);
        assert_eq!(recorded_crit_to_sim(5), 5);
        assert_eq!(recorded_crit_to_sim(0), 0);
        assert_eq!(recorded_crit_to_sim(15), 10);
    }
}

/// Backward-compatible single-turn analyzer with empty initial carried buffs.
pub fn analyze_turn(
    turn: &RecordedTurn,
    formation: &[FormationSlotStats],
    roster: Option<&RosterCache>,
    account: &str,
    mystic_code: Option<(u32, u8)>,
    upcoming_waves: Vec<[i32; 3]>,
    run_mcts: bool,
) -> ShadowAiComparison {
    let empty: [Vec<TimedBuff>; 3] = Default::default();
    analyze_turn_with_buffs(
        turn,
        formation,
        roster,
        account,
        mystic_code,
        upcoming_waves,
        &empty,
        run_mcts,
    )
    .0
}

/// Run shadow AI evaluation over all turns in a reconstructed session, save `session.json`
/// and `report.md` into `session_dir`, and return the Markdown report.
pub fn analyze_and_export_session(
    session_dir: &Path,
    session: &mut RecordedBattleSession,
    roster: Option<&RosterCache>,
    _run_mcts: bool,
) -> io::Result<String> {
    compare_session(session, roster, true);
    session.generated_at_unix = now_unix_secs();
    save_recorded_session(session_dir, session)?;
    let md = render_markdown_report(session);
    fs::write(session_dir.join("report.md"), &md)?;
    Ok(md)
}

/// Replay recorded actions with the expected damage roll, without policy search or disk writes.
pub fn replay_recorded_actions(session: &mut RecordedBattleSession, roster: Option<&RosterCache>) {
    compare_session(session, roster, false);
}

fn compare_session(session: &mut RecordedBattleSession, roster: Option<&RosterCache>, search: bool) {
    let mc = session
        .manifest
        .mystic_code_id
        .map(|id| (id, session.manifest.mystic_code_lv.unwrap_or(10)));
    let formation = session.manifest.formation_frontline.clone();
    let account = session.manifest.account.clone();

    // Infer real subsequent waves from later turns in the same recording so the shadow AI
    // sees the true upcoming wave HPs rather than synthetic placeholders!
    let mut wave_hp_by_stage: Vec<(i32, [i32; 3])> = Vec::new();
    for t in &session.turns {
        let w = t.state_before.wave;
        if !wave_hp_by_stage.iter().any(|(sw, _)| *sw == w) {
            let hps = std::array::from_fn(|i| t.state_before.enemies[i].hp.max(0));
            if hps.iter().any(|&h| h > 0) {
                wave_hp_by_stage.push((w, hps));
            }
        }
    }

    let mut carried_buffs: [Vec<TimedBuff>; 3] = Default::default();
    let mut prev_ids = [0i32; 3];
    for turn in &mut session.turns {
        // Clear carried buffs on any slot where a servant was swapped in or replaced after death.
        for s in 0..3 {
            let cur_id = turn.state_before.servants[s].servant_id;
            if prev_ids[s] != 0 && cur_id != prev_ids[s] {
                carried_buffs[s].clear();
            }
            if cur_id > 0 {
                prev_ids[s] = cur_id;
            }
        }
        let cur_w = turn.state_before.wave;
        let upcoming: Vec<[i32; 3]> = wave_hp_by_stage
            .iter()
            .filter(|(w, _)| *w > cur_w)
            .map(|(_, hps)| *hps)
            .collect();
        let (cmp, next_buffs) = compare_turn(
            turn,
            &formation,
            roster,
            &account,
            mc,
            upcoming,
            &carried_buffs,
            search,
        );
        turn.shadow_ai = Some(cmp);
        carried_buffs = next_buffs;
    }
}

/// Render a clean Chinese Markdown strategy analysis report comparing human play vs AI.
pub fn render_markdown_report(session: &RecordedBattleSession) -> String {
    let mut out = String::new();
    let title = if session.manifest.quest_hint.trim().is_empty() {
        session.manifest.session_id.as_str()
    } else {
        session.manifest.quest_hint.as_str()
    };
    let clear_str = match session.cleared {
        Some(true) => "通关",
        Some(false) => "撤退/败北",
        None => "中途结束",
    };

    out.push_str(&format!("# 手动战斗复盘与策略对比报告 · {title}\n\n"));
    out.push_str(&format!(
        "- **录制会话**: `{}`\n- **录制时间**: {} (CST)\n- **账号 / 设备**: {} · {} ({})\n- **前排阵容**: {}\n- **总回合 / 结果**: {}T · {}（人类/AI 分歧回合：{}/{}）\n\n",
        session.manifest.session_id,
        format_cst_pretty(session.manifest.started_unix),
        if session.manifest.account.is_empty() {
            "default"
        } else {
            &session.manifest.account
        },
        session.manifest.serial,
        session.manifest.touch_device_name,
        session.frontline_summary(),
        session.total_turns,
        clear_str,
        session.diverged_turns(),
        session.turns.len(),
    ));

    out.push_str("## 回合总览\n\n");
    out.push_str("| 回合 | Wave | 人类技能 | 人类出卡 | Lookahead 建议 | MCTS 建议 | 模拟/实测伤害 | 差异 |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- |\n");

    for turn in &session.turns {
        let h_skills = {
            let v = turn.human_skills_compact();
            if v.is_empty() {
                "无".to_string()
            } else {
                v.join(", ")
            }
        };
        let h_cards = turn.human_cards_compact();
        let (la_str, mcts_str, dmg_str, div_str) = if let Some(ref ai) = turn.shadow_ai {
            let la_sk = if ai.lookahead_skills.is_empty() {
                "无".to_string()
            } else {
                ai.lookahead_skills.join(", ")
            };
            let la_c = ai
                .lookahead_cards
                .as_deref()
                .map(format_card_keys_cn)
                .unwrap_or_else(|| "—".into());
            let m_sk = if ai.mcts_skills.is_empty() {
                "无".to_string()
            } else {
                ai.mcts_skills.join(", ")
            };
            let m_c = ai
                .mcts_cards
                .as_deref()
                .map(format_card_keys_cn)
                .unwrap_or_else(|| "—".into());
            let dmg = match (ai.human_sim_pred_damage, ai.actual_damage) {
                (Some(p), Some(a)) => match ai.damage_error_pct {
                    Some(e) => format!("{p} / {a} ({e:+.1}%)"),
                    None => format!("{p} / {a}"),
                },
                (Some(p), None) => format!("{p} / —"),
                (None, Some(a)) => format!("— / {a}"),
                (None, None) => "—".into(),
            };
            let div = if ai.diverged { "分歧" } else { "一致" };
            (
                format!("{la_sk} · {la_c}"),
                if ai.mcts_summary.is_empty() {
                    "—".into()
                } else {
                    format!("{m_sk} · {m_c}")
                },
                dmg,
                div,
            )
        } else {
            ("—".into(), "—".into(), "—".into(), "未分析")
        };
        out.push_str(&format!(
            "| T{} | {}/{} | {} | {} | {} | {} | {} | {} |\n",
            turn.turn_index,
            turn.state_before.wave,
            turn.state_before.wave_total,
            h_skills,
            h_cards,
            la_str,
            mcts_str,
            dmg_str,
            div_str,
        ));
    }

    out.push_str("\n## 逐回合详细诊断\n\n");
    for turn in &session.turns {
        out.push_str(&format!(
            "### Turn {} (Wave {}/{} · 暴击星 {})\n\n",
            turn.turn_index,
            turn.state_before.wave,
            turn.state_before.wave_total,
            turn.state_before.stars
        ));

        // Party snapshot
        out.push_str("**我方状态**: ");
        let p_desc: Vec<String> = turn
            .state_before
            .servants
            .iter()
            .filter(|s| s.servant_id > 0 || s.hp > 0 || s.np >= 0)
            .map(|s| {
                let nm = if s.name.is_empty() {
                    format!("#{}", s.servant_id)
                } else {
                    s.name.clone()
                };
                format!("{nm}(HP {} / NP {}% / CD {:?})", s.hp, s.np, s.skill_cd)
            })
            .collect();
        out.push_str(&p_desc.join(" · "));
        out.push('\n');

        // Enemy snapshot
        out.push_str("**敌方状态**: ");
        let e_desc: Vec<String> = turn
            .state_before
            .enemies
            .iter()
            .filter(|e| e.hp > 0)
            .map(|e| {
                let cls = e
                    .class_id
                    .map(|cid| format!("[{}]", crate::field_identity::class_name_cn(cid)))
                    .unwrap_or_default();
                let mut status_tags: Vec<&str> = Vec::new();
                if e.invul {
                    status_tags.push("无敌");
                }
                if e.evade {
                    status_tags.push("回避");
                }
                if e.def_up {
                    status_tags.push("防御UP");
                }
                if e.guts {
                    status_tags.push("毅力");
                }
                let st_str = if status_tags.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", status_tags.join("/"))
                };
                let brk = if e.break_bars > 0 {
                    if !e.bar_hps.is_empty() {
                        let bars: Vec<String> = e.bar_hps.iter().map(ToString::to_string).collect();
                        format!(" Break×{}→[{}]", e.break_bars, bars.join("→"))
                    } else {
                        format!(" Break×{}", e.break_bars)
                    }
                } else {
                    String::new()
                };
                format!(
                    "敌{}{cls}(HP {} · 充能 {}/{}{brk}{st_str})",
                    e.slot + 1,
                    e.hp,
                    e.np_cur,
                    e.np_max
                )
            })
            .collect();
        out.push_str(&e_desc.join(" · "));
        out.push('\n');

        // Dealt hand
        if let Some(ref h) = turn.state_before.hand {
            let cards: Vec<String> = (0..5)
                .map(|i| {
                    let c = match h.colors[i] {
                        0 => "A",
                        1 => "Q",
                        2 => "B",
                        _ => "?",
                    };
                    let owner = if h.uncertain[i] { "?".into() } else { (h.groups[i] + 1).to_string() };
                    format!("卡{}:S{owner}{c}({}%)", i + 1, h.crits[i] * 10)
                })
                .collect();
            out.push_str(&format!("**本回合发牌**: {}\n", cards.join(" · ")));
        }

        // Human actions
        let acts: Vec<String> = turn
            .actions
            .iter()
            .map(SemanticAction::compact_label)
            .collect();
        out.push_str(&format!(
            "**人类动作**: {}\n",
            if acts.is_empty() {
                "无".into()
            } else {
                acts.join(" → ")
            }
        ));

        if let Some(ref ai) = turn.shadow_ai {
            if !ai.lookahead_summary.is_empty() {
                out.push_str(&format!("**Lookahead 推演**: {}\n", ai.lookahead_summary));
            }
            if !ai.mcts_summary.is_empty() {
                out.push_str(&format!("**MCTS 推演**: {}\n", ai.mcts_summary));
            }
            if !ai.notes.is_empty() {
                out.push_str("**诊断要点**:\n");
                for note in &ai.notes {
                    out.push_str(&format!("- {note}\n"));
                }
            }
        }
        out.push('\n');
    }
    out
}
