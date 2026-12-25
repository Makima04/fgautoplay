//! Hybrid fixed-script + auto-battle fallback policy (`ScriptedFallbackPolicy`).
//!
//! Executes a user-specified FGA/BBC AutoSkill script wave-by-wave and turn-by-turn,
//! while seamlessly delegating to an inner `BattlePolicy` (e.g. `LookaheadPolicy` or
//! `HeuristicPolicy`) whenever:
//! - the script finishes with leftover enemy HP (extra cleanup turns),
//! - the current wave did not clear on schedule (waits on the current wave with auto-battle
//!   without consuming the next wave's scripted skills, then resumes the script on the next wave),
//! - a scripted NP is not ready / sealed ("断轴"),
//! - or an unexpected frontline servant death/replacement shifts slot indices.

use crate::external::{ExternalAction, ExternalBattleScript, ExternalTurn, parse_fga};
use crate::policy::{BattlePolicy, BattleVision, SkillAction, SkillKind, TurnPlanSummary, UNKNOWN};
use crate::skill_effects::{ExactServantProfile, SkillEffect, TargetMode};

/// Parse a user-provided battle script string (FGA AutoSkill syntax).
pub fn parse_battle_script(raw: &str) -> Result<ExternalBattleScript, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("剧本为空".to_string());
    }
    let script = parse_fga(trimmed).map_err(|e| e.to_string())?;
    if script.turns.is_empty() {
        return Err("剧本不包含任何回合".to_string());
    }
    Ok(script)
}

/// Produce a concise Chinese summary badge for UI display (e.g. `"3 回合 · 2 面"`).
pub fn describe_battle_script(raw: &str) -> Result<String, String> {
    let script = parse_battle_script(raw)?;
    let turns = script.turns.len();
    let waves = script.wave_count_hint().unwrap_or(1).max(1);
    let np_count: usize = script.turns.iter().map(|t| t.np_order.len()).sum();
    let skill_count: usize = script
        .turns
        .iter()
        .map(|t| {
            t.actions
                .iter()
                .filter(|a| {
                    matches!(
                        a,
                        ExternalAction::ServantSkill { .. }
                            | ExternalAction::MasterSkill { .. }
                            | ExternalAction::OrderChange { .. }
                    )
                })
                .count()
        })
        .sum();
    Ok(format!(
        "{turns} 回合 · {waves} 面 · {skill_count} 技能 / {np_count} 宝具"
    ))
}

/// Support-slot behavioral signature inferred statically from an FGA battle script.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BattleScriptSupportHint {
    /// Frontline slot index (`0..=2`) assumed to hold the Support servant.
    pub support_slot: usize,
    /// Whether the script fires the Support servant's Noble Phantasm.
    pub uses_np: bool,
    /// Per-skill targeting requirement observed before any OrderChange swaps this slot out:
    /// `Some(true)` = must be single-ally targeted, `Some(false)` = must NOT require single-ally target,
    /// `None` = skill is not cast in the script.
    pub skill_single_ally: [Option<bool>; 3],
    /// Whether a non-damaging / meta support servant is allowed (true when script never fires its NP).
    pub allow_support_servant: bool,
}

/// Extract the Support servant's skill-targeting and NP-usage signature from an FGA script.
pub fn infer_script_support_hint(
    script: &ExternalBattleScript,
    support_slot: usize,
) -> BattleScriptSupportHint {
    let slot_idx = support_slot.min(2);
    let mut hint = BattleScriptSupportHint {
        support_slot: slot_idx,
        uses_np: false,
        skill_single_ally: [None; 3],
        allow_support_servant: true,
    };
    let mut swapped_out = false;
    for turn in &script.turns {
        for action in &turn.actions {
            match action {
                ExternalAction::OrderChange { front, .. } => {
                    if *front as usize == slot_idx {
                        swapped_out = true;
                    }
                }
                ExternalAction::ServantSkill {
                    slot,
                    skill,
                    targets,
                } if !swapped_out && *slot as usize == slot_idx => {
                    let k = (*skill as usize).min(2);
                    let is_single = !targets.is_empty();
                    hint.skill_single_ally[k] = match hint.skill_single_ally[k] {
                        Some(true) => Some(true),
                        _ => Some(is_single),
                    };
                }
                _ => {}
            }
        }
        if !swapped_out && turn.np_order.contains(&(slot_idx as u8)) {
            hint.uses_np = true;
        }
    }
    hint.allow_support_servant = !hint.uses_np;
    hint
}

/// Return `true` if `profile` (in either its default or alternate skill form) satisfies the
/// skill-targeting signature required by `hint`.
pub fn profile_matches_script_hint(
    profile: &ExactServantProfile,
    hint: &BattleScriptSupportHint,
) -> bool {
    let matches_form = |skills: &[SkillEffect; 3]| -> bool {
        for (k, req) in hint.skill_single_ally.iter().enumerate() {
            if let Some(want_single) = *req {
                let is_single = skills[k].target == TargetMode::SingleAlly;
                if is_single != want_single {
                    return false;
                }
            }
        }
        true
    };
    matches_form(&profile.skills) || profile.alt_skills.as_ref().is_some_and(matches_form)
}

/// Wraps any auto-battle `BattlePolicy` with a fixed `ExternalBattleScript` front-end.
pub struct ScriptedFallbackPolicy {
    script: ExternalBattleScript,
    fallback: Box<dyn BattlePolicy>,
    script_idx: usize,
    strict: bool,
    stop: Option<String>,
    active_turn: Option<ExternalTurn>,
    active_turn_idx: Option<usize>,
    fallback_this_turn: bool,
    permanently_fell_back: bool,
    fallback_reason: Option<String>,
    skills_emitted_this_turn: bool,
    expected_frontline: Option<[i32; 3]>,
    chosen_target: i32,
    last_report: Option<String>,
    last_summary: Option<TurnPlanSummary>,
    current_wave: u8,
    current_turn: u32,
}

impl ScriptedFallbackPolicy {
    pub fn new(script: ExternalBattleScript, fallback: Box<dyn BattlePolicy>) -> Self {
        Self {
            script,
            fallback,
            script_idx: 0,
            strict: false,
            stop: None,
            active_turn: None,
            active_turn_idx: None,
            fallback_this_turn: false,
            permanently_fell_back: false,
            fallback_reason: None,
            skills_emitted_this_turn: false,
            expected_frontline: None,
            chosen_target: UNKNOWN,
            last_report: None,
            last_summary: None,
            current_wave: 0,
            current_turn: 0,
        }
    }

    pub fn with_strict_axis(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// True if the current turn is being handled by the auto-battle fallback.
    pub fn is_fallback_active(&self) -> bool {
        self.fallback_this_turn
    }

    /// Human-readable reason for fallback on the current turn, if any.
    pub fn fallback_reason(&self) -> Option<&str> {
        self.fallback_reason.as_deref()
    }

    fn match_script_turn_for_wave(&mut self, wave: u8) {
        if self.script_idx >= self.script.turns.len() {
            self.fallback_this_turn = true;
            self.fallback_reason = Some("剧本已执行完毕".to_string());
            return;
        }

        let is_wave_tagged = self.script.turns.iter().any(|t| t.wave.is_some());
        if !is_wave_tagged {
            let idx = self.script_idx;
            self.active_turn = Some(self.script.turns[idx].clone());
            self.active_turn_idx = Some(idx);
            self.script_idx += 1;
            return;
        }

        // Fast-forward past any unused turns belonging to earlier waves (e.g. Wave 1 cleared
        // earlier than scripted).
        while self.script_idx < self.script.turns.len() {
            let tw = self.script.turns[self.script_idx].wave.unwrap_or(0);
            if tw < wave {
                self.script_idx += 1;
            } else {
                break;
            }
        }

        if self.script_idx >= self.script.turns.len() {
            self.fallback_this_turn = true;
            self.fallback_reason = Some("剧本已执行完毕".to_string());
            return;
        }

        let next_wave = self.script.turns[self.script_idx].wave.unwrap_or(0);
        if next_wave == wave {
            let idx = self.script_idx;
            self.active_turn = Some(self.script.turns[idx].clone());
            self.active_turn_idx = Some(idx);
            self.script_idx += 1;
        } else {
            // Still in an earlier wave than the next scripted wave (leftover HP):
            // do NOT advance `script_idx`; let auto-battle clean up this wave and
            // resume the script once we enter `next_wave`.
            self.fallback_this_turn = true;
            self.fallback_reason = Some(format!(
                "W{} 残血补刀(剧本等待 W{})",
                wave + 1,
                next_wave + 1
            ));
        }
    }

    fn rank_facecards(
        &self,
        vision: &dyn BattleVision,
        fallback_cards: &str,
        np_slots: &[u8],
    ) -> Vec<char> {
        let mut ranked = Vec::with_capacity(5);
        for ch in fallback_cards.chars() {
            if ('1'..='5').contains(&ch) && !ranked.contains(&ch) {
                ranked.push(ch);
            }
        }
        let colors = vision.get_card_color();
        let groups = vision.get_card_groups();
        let crits = vision.get_card_critical_rate();
        let brave_target = if np_slots.len() == 1 {
            Some(np_slots[0] as usize)
        } else {
            None
        };
        let mut remaining: Vec<usize> = (0..5)
            .filter(|&i| !ranked.contains(&((b'1' + i as u8) as char)))
            .collect();
        remaining.sort_by_key(|&i| {
            let brave_bonus: i32 = if brave_target == Some(groups[i]) { 40 } else { 0 };
            let color_score: i32 = match colors[i] {
                2 => 30, // Buster
                0 => 20, // Arts
                1 => 10, // Quick
                _ => 0,
            };
            let crit_score: i32 = crits[i].clamp(0, 10) * 5;
            std::cmp::Reverse(brave_bonus + color_score + crit_score)
        });
        for i in remaining {
            ranked.push((b'1' + i as u8) as char);
        }
        ranked
    }
}

impl BattlePolicy for ScriptedFallbackPolicy {
    fn reset(&mut self) {
        self.fallback.reset();
        self.script_idx = 0;
        self.stop = None;
        self.active_turn = None;
        self.active_turn_idx = None;
        self.fallback_this_turn = false;
        self.permanently_fell_back = false;
        self.fallback_reason = None;
        self.skills_emitted_this_turn = false;
        self.expected_frontline = None;
        self.chosen_target = UNKNOWN;
        self.last_report = None;
        self.last_summary = None;
        self.current_wave = 0;
        self.current_turn = 0;
    }

    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32) {
        if turn != 0 && self.current_turn == turn {
            return;
        }
        self.fallback.begin_turn(vision, turn);
        self.active_turn = None;
        self.active_turn_idx = None;
        self.fallback_this_turn = false;
        self.fallback_reason = None;
        self.skills_emitted_this_turn = false;
        self.chosen_target = UNKNOWN;
        self.last_report = None;
        self.last_summary = None;
        self.current_turn = turn;

        let stage = vision.get_stage().max(1);
        let wave = (stage - 1).min(u8::MAX as i32) as u8;
        self.current_wave = wave;

        let cur_front = [
            vision.get_field_servant(0),
            vision.get_field_servant(1),
            vision.get_field_servant(2),
        ];
        if self.expected_frontline.is_none() {
            if cur_front.iter().any(|&id| id > 0) {
                self.expected_frontline = Some(cur_front);
            }
        } else if let Some(exp) = self.expected_frontline {
            for i in 0..3 {
                if exp[i] > 0 && cur_front[i] >= 0 && cur_front[i] != exp[i] {
                    self.permanently_fell_back = true;
                    self.fallback_reason = Some(format!(
                        "前排{}号位变动(#{}->#{})",
                        i + 1,
                        exp[i],
                        cur_front[i]
                    ));
                    break;
                }
            }
        }

        if self.permanently_fell_back {
            if self.strict && self.script_idx < self.script.turns.len() {
                self.stop = Some("script_frontline_changed".into());
            }
            self.fallback_this_turn = true;
            if self.fallback_reason.is_none() {
                self.fallback_reason = Some("前排阵亡已切全自动".to_string());
            }
            return;
        }

        self.match_script_turn_for_wave(wave);
    }

    fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction> {
        if self.fallback_this_turn {
            // A cleanup turn before the next scripted wave must not spend reserved skills.
            if self.script_idx < self.script.turns.len() && !self.permanently_fell_back {
                return Vec::new();
            }
            let actions = self.fallback.skill_actions(vision);
            let reason = self.fallback_reason.as_deref().unwrap_or("自动兜底");
            let inner = self.fallback.eval_report().unwrap_or_default();
            self.last_report = Some(if inner.is_empty() {
                format!("[剧本兜底:{reason}]")
            } else {
                format!("[剧本兜底:{reason}] {inner}")
            });
            return actions;
        }

        let Some(turn) = self.active_turn.clone() else {
            self.fallback_this_turn = true;
            self.fallback_reason = Some("无匹配剧本回合".to_string());
            return self.fallback.skill_actions(vision);
        };

        // Closed-loop NP verification replan: if we already emitted this turn's scripted
        // skills once and a scripted NP slot is still short of 100%, let fallback top it off.
        if self.skills_emitted_this_turn {
            let np_ready = vision.is_hougu_ready();
            let missing_scripted_np = turn
                .np_order
                .iter()
                .any(|&s| (s as usize) < 3 && !np_ready[s as usize]);
            if missing_scripted_np && !self.strict {
                let extra = self.fallback.skill_actions(vision);
                if !extra.is_empty() {
                    self.last_report = Some(format!(
                        "[剧本补充能 W{}/T{}] 委托兜底补放 {} 个技能",
                        self.current_wave + 1,
                        self.current_turn,
                        extra.len()
                    ));
                }
                return extra;
            }
            return Vec::new();
        }
        self.skills_emitted_this_turn = true;
        // Initialize the fallback policy's live simulation snapshot before scripted skills
        // execute so `skill_confirmed()` tracks every scripted buff/CD for later fallback turns.
        self.fallback.sync_live_snapshot(vision);

        let mut out = Vec::new();
        let mut skipped = Vec::new();
        for act in &turn.actions {
            match act {
                ExternalAction::ServantSkill {
                    slot,
                    skill,
                    targets,
                } => {
                    let s = (*slot as usize).min(2);
                    let k = (*skill as usize).min(2);
                    let target = targets
                        .first()
                        .copied()
                        .filter(|&t| t < 3)
                        .map(|t| t as usize + 1)
                        .unwrap_or(0);
                    out.push(SkillAction::servant(s, k, target));
                }
                ExternalAction::MasterSkill { skill, target } => {
                    let k = (*skill as usize).min(2);
                    let t = target
                        .filter(|&x| x < 3)
                        .map(|x| x as usize + 1)
                        .unwrap_or(0);
                    out.push(SkillAction::master(k, t));
                }
                ExternalAction::OrderChange { skill, front, back } => {
                    let k = (*skill as usize).min(2);
                    let f = (*front as usize).min(2);
                    let b = (*back as usize).min(2);
                    out.push(SkillAction::order_change(k, f, b));
                }
                ExternalAction::TargetEnemy { enemy } => {
                    self.chosen_target = (*enemy as i32).clamp(0, 2);
                }
                ExternalAction::CommandSpellNp { .. } => {
                    skipped.push("跳过令咒充能".to_string());
                }
            }
        }
        if let Some(e) = turn.enemy_target {
            if self.chosen_target == UNKNOWN {
                self.chosen_target = (e as i32).clamp(0, 2);
            }
        }

        let step_no = self.active_turn_idx.map(|i| i + 1).unwrap_or(1);
        let total_steps = self.script.turns.len();
        let skip_suffix = if skipped.is_empty() {
            String::new()
        } else {
            format!(" skip=[{}]", skipped.join(","))
        };
        self.last_report = Some(format!(
            "[固定剧本 W{}/T{} ({step_no}/{total_steps})] skills={} nps={:?}{skip_suffix}",
            self.current_wave + 1,
            self.current_turn,
            out.len(),
            turn.np_order
        ));
        out
    }

    fn skill_confirmed(&mut self, action: SkillAction) {
        self.fallback.skill_confirmed(action);
        if action.kind == SkillKind::OrderChange {
            // Re-capture post-swap frontline on the next turn so planned OrderChange
            // is never mistaken for an unexpected servant death.
            self.expected_frontline = None;
        }
    }

    fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
        if self.fallback_this_turn {
            let cards = self.fallback.select_cards(vision).chars().take(3).collect();
            self.chosen_target = self.fallback.target();
            self.last_summary = self.fallback.plan_summary();
            return cards;
        }

        let Some(turn) = self.active_turn.clone() else {
            self.fallback_this_turn = true;
            let cards = self.fallback.select_cards(vision).chars().take(3).collect();
            self.chosen_target = self.fallback.target();
            self.last_summary = self.fallback.plan_summary();
            return cards;
        };

        let np_ready = vision.is_hougu_ready();
        let np_sealed = vision.is_hougu_sealed();
        for &slot in &turn.np_order {
            let s = (slot as usize).min(2);
            if !np_ready[s] || np_sealed[s] {
                self.fallback_this_turn = true;
                self.fallback_reason = Some(format!(
                    "S{}宝具{}断轴",
                    s + 1,
                    if np_sealed[s] { "被封印" } else { "未满100%" }
                ));
                if self.strict {
                    self.stop = self.fallback_reason.clone();
                    return String::new();
                }
                let cards = self.fallback.select_cards(vision).chars().take(3).collect();
                self.chosen_target = self.fallback.target();
                self.last_summary = self.fallback.plan_summary();
                self.last_report = Some(format!(
                    "[剧本断轴→自动兜底 W{}/T{}] {} cards={cards}",
                    self.current_wave + 1,
                    self.current_turn,
                    self.fallback_reason.as_deref().unwrap_or("")
                ));
                return cards;
            }
        }

        // Consult fallback to rank optimal facecards and default enemy target.
        let fallback_cards = self.fallback.select_cards(vision);
        if self.chosen_target == UNKNOWN {
            self.chosen_target = self.fallback.target();
        }
        let ranked_face = self.rank_facecards(vision, &fallback_cards, &turn.np_order);

        let mut unique_nps: Vec<u8> = Vec::new();
        for &slot in &turn.np_order {
            let s = slot.min(2);
            if !unique_nps.contains(&s) && unique_nps.len() < 3 {
                unique_nps.push(s);
            }
        }

        let max_before = 3usize.saturating_sub(unique_nps.len());
        let before_count = (turn.cards_before_np as usize).min(max_before);
        let mut out = String::with_capacity(3);
        let mut face_iter = ranked_face.into_iter();

        for _ in 0..before_count {
            if let Some(ch) = face_iter.next() {
                out.push(ch);
            }
        }
        for slot in &unique_nps {
            if out.len() < 3 {
                out.push((b'6' + *slot) as char);
            }
        }
        while out.len() < 3 {
            if let Some(ch) = face_iter.next() {
                out.push(ch);
            } else {
                break;
            }
        }

        self.last_summary = Some(TurnPlanSummary {
            cards: out.clone(),
            chain_label: format!("Script({out})"),
            ..Default::default()
        });
        out
    }

    fn requires_script(&self) -> bool {
        !self.fallback_this_turn && self.active_turn.is_some()
    }

    fn needs_hand_peek_before_skills(&self, _turn: u32) -> bool {
        if self.fallback_this_turn {
            return true;
        }
        match self.active_turn.as_ref() {
            Some(t) => t.actions.iter().any(|a| {
                matches!(
                    a,
                    ExternalAction::ServantSkill { .. }
                        | ExternalAction::MasterSkill { .. }
                        | ExternalAction::OrderChange { .. }
                        | ExternalAction::CommandSpellNp { .. }
                )
            }),
            None => true,
        }
    }

    fn cards_dispatched(&mut self, vision: &dyn BattleVision, keys: &str, target: i32) {
        self.fallback.cards_dispatched(vision, keys, target);
        self.last_summary = self.fallback.plan_summary().map(|mut s| {
            if !self.fallback_this_turn {
                s.chain_label = format!("Script({keys})");
                s.expected_damage = s.sim_expected_raw_dmg;
                s.expected_effective_damage = s.sim_expected_eff_dmg;
                s.expected_kills = 0;
            }
            s.cards = keys.into();
            s
        });
    }

    fn take_stop(&mut self) -> Option<String> {
        self.stop.take().or_else(|| self.fallback.take_stop())
    }

    fn target(&self) -> i32 {
        if self.chosen_target != UNKNOWN {
            self.chosen_target
        } else {
            self.fallback.target()
        }
    }

    fn plan_summary(&self) -> Option<TurnPlanSummary> {
        self.last_summary.clone()
    }

    fn eval_report(&self) -> Option<String> {
        self.last_report.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HeuristicPolicy;

    struct MockVision {
        stage: i32,
        stage_total: i32,
        servants: [i32; 3],
        np_ready: [bool; 3],
        np_sealed: [bool; 3],
        skill_ready: [[bool; 3]; 3],
        master_ready: [bool; 3],
        enemy_hp: [i32; 3],
        colors: [i32; 5],
        groups: [usize; 5],
        crits: [i32; 5],
    }

    impl Default for MockVision {
        fn default() -> Self {
            Self {
                stage: 1,
                stage_total: 2,
                servants: [284, 312, 312],
                np_ready: [false, false, true],
                np_sealed: [false; 3],
                skill_ready: [[true; 3]; 3],
                master_ready: [true; 3],
                enemy_hp: [100_000, 0, 0],
                colors: [0, 2, 1, 2, 0],
                groups: [0, 2, 1, 2, 0],
                crits: [0, 8, 2, 5, 1],
            }
        }
    }

    impl BattleVision for MockVision {
        fn get_stage(&self) -> i32 {
            self.stage
        }
        fn get_stage_total(&self) -> i32 {
            self.stage_total
        }
        fn is_hougu_ready(&self) -> [bool; 3] {
            self.np_ready
        }
        fn is_hougu_sealed(&self) -> [bool; 3] {
            self.np_sealed
        }
        fn is_skill_ready(&self, i: usize, j: usize) -> bool {
            self.skill_ready[i][j]
        }
        fn is_master_skill_ready(&self, skill: usize) -> bool {
            self.master_ready[skill]
        }
        fn get_card_color(&self) -> [i32; 5] {
            self.colors
        }
        fn get_card_groups(&self) -> [usize; 5] {
            self.groups
        }
        fn get_card_critical_rate(&self) -> [i32; 5] {
            self.crits
        }
        fn get_enemy_hp(&self, i: usize) -> i32 {
            self.enemy_hp.get(i).copied().unwrap_or(0)
        }
        fn get_field_servant(&self, pos: usize) -> i32 {
            self.servants[pos]
        }
    }

    #[test]
    fn executes_two_wave_script_with_order_change_and_enemy_target() {
        // Wave 1: Castoria S1+S2->3+S3->3, OrderChange F1<->B1, target enemy 2, slot 3 NP
        // Wave 2: Master S1, slot 3 NP with 1 facecard before NP
        let script = parse_battle_script("ab3c3x11t26,#,jn16").expect("valid script");
        let mut policy = ScriptedFallbackPolicy::new(script, Box::new(HeuristicPolicy::new()));

        let v1 = MockVision {
            stage: 1,
            stage_total: 2,
            np_ready: [false, false, true],
            ..Default::default()
        };
        policy.begin_turn(&v1, 1);
        assert!(!policy.is_fallback_active());

        let skills1 = policy.skill_actions(&v1);
        assert_eq!(skills1.len(), 4);
        assert_eq!(skills1[0], SkillAction::servant(0, 0, 0));
        assert_eq!(skills1[1], SkillAction::servant(0, 1, 3));
        assert_eq!(skills1[2], SkillAction::servant(0, 2, 3));
        assert_eq!(skills1[3], SkillAction::order_change(2, 0, 0));
        policy.skill_confirmed(skills1[3]);

        // Replan call when NP is already ready returns empty (never duplicates script skills).
        assert!(policy.skill_actions(&v1).is_empty());

        let cards1 = policy.select_cards(&v1);
        assert_eq!(cards1.len(), 3);
        assert!(cards1.starts_with('8'), "slot 3 NP should lead: {cards1}");
        assert_eq!(policy.target(), 1, "t2 maps to 0-based enemy 1");

        // Wave 2 after planned OrderChange: slot 0 changed to #316 Oberon -> NOT a death!
        let v2 = MockVision {
            stage: 2,
            stage_total: 2,
            servants: [316, 312, 312],
            np_ready: [false, false, true],
            ..Default::default()
        };
        policy.begin_turn(&v2, 2);
        assert!(!policy.is_fallback_active());
        let skills2 = policy.skill_actions(&v2);
        assert_eq!(skills2, vec![SkillAction::master(0, 0)]);
        let cards2 = policy.select_cards(&v2);
        assert_eq!(cards2.len(), 3);
        assert_eq!(cards2.chars().nth(1), Some('8'), "n16 puts 1 facecard before NP: {cards2}");
    }

    #[test]
    fn leftover_hp_in_wave1_falls_back_then_resumes_wave2_script() {
        let script = parse_battle_script("a6,#,j6").expect("valid script");
        let mut policy = ScriptedFallbackPolicy::new(script, Box::new(HeuristicPolicy::new()));

        let v1 = MockVision {
            stage: 1,
            stage_total: 2,
            np_ready: [false, false, true],
            ..Default::default()
        };
        policy.begin_turn(&v1, 1);
        assert!(!policy.is_fallback_active());
        assert_eq!(policy.skill_actions(&v1), vec![SkillAction::servant(0, 0, 0)]);
        assert!(policy.select_cards(&v1).starts_with('8'));

        // Turn 2: still Wave 1 (5000 HP leftover!) -> fallback cleans up, Wave 2 script preserved.
        let v1_leftover = MockVision {
            stage: 1,
            stage_total: 2,
            np_ready: [false, false, false],
            enemy_hp: [5_000, 0, 0],
            ..Default::default()
        };
        policy.begin_turn(&v1_leftover, 2);
        assert!(policy.is_fallback_active());
        assert!(policy.fallback_reason().unwrap().contains("W1 残血补刀"));
        let _ = policy.skill_actions(&v1_leftover);
        assert_eq!(policy.select_cards(&v1_leftover).len(), 3);

        // Turn 3: Wave 2 starts -> script resumes cleanly with `j6`!
        let v2 = MockVision {
            stage: 2,
            stage_total: 2,
            np_ready: [false, false, true],
            ..Default::default()
        };
        policy.begin_turn(&v2, 3);
        assert!(!policy.is_fallback_active());
        assert_eq!(policy.skill_actions(&v2), vec![SkillAction::master(0, 0)]);
        assert!(policy.select_cards(&v2).starts_with('8'));

        // Turn 4: script finished -> fallback handles leftover boss HP.
        policy.begin_turn(&v2, 4);
        assert!(policy.is_fallback_active());
        assert!(policy.fallback_reason().unwrap().contains("剧本已执行完毕"));
    }

    #[test]
    fn broken_axis_np_not_ready_delegates_to_fallback() {
        let script = parse_battle_script("a6").expect("valid script");
        let mut policy = ScriptedFallbackPolicy::new(script, Box::new(HeuristicPolicy::new()));

        let v = MockVision {
            stage: 1,
            stage_total: 1,
            np_ready: [false, false, false], // slot 3 NP NOT ready!
            ..Default::default()
        };
        policy.begin_turn(&v, 1);
        let _ = policy.skill_actions(&v);
        let cards = policy.select_cards(&v);
        assert!(policy.is_fallback_active());
        assert!(policy.fallback_reason().unwrap().contains("未满100%"));
        assert!(!cards.contains('8'), "must not tap unready NP: {cards}");
        assert_eq!(cards.len(), 3);
    }

    #[test]
    fn unexpected_frontline_death_permanently_switches_to_fallback() {
        let script = parse_battle_script("a6,#,b6").expect("valid script");
        let mut policy = ScriptedFallbackPolicy::new(script, Box::new(HeuristicPolicy::new()));

        let v1 = MockVision {
            stage: 1,
            stage_total: 2,
            servants: [284, 312, 312],
            np_ready: [false, false, true],
            ..Default::default()
        };
        policy.begin_turn(&v1, 1);
        let _ = policy.skill_actions(&v1);
        let _ = policy.select_cards(&v1);

        // Slot 0 died and was replaced by #100 without OrderChange -> permanent fallback.
        let v2 = MockVision {
            stage: 2,
            stage_total: 2,
            servants: [100, 312, 312],
            np_ready: [false, false, true],
            ..Default::default()
        };
        policy.begin_turn(&v2, 2);
        assert!(policy.is_fallback_active());
        assert!(policy.fallback_reason().unwrap().contains("前排1号位变动"));
    }

    #[test]
    fn describe_battle_script_formats_summary() {
        let desc = describe_battle_script("ab3c36,#,j6").expect("summary");
        assert!(desc.contains("2 回合"));
        assert!(desc.contains("2 面"));
        assert!(desc.contains("4 技能"));
        assert!(desc.contains("2 宝具"));
        assert!(parse_battle_script("   ").is_err());
    }

    #[test]
    fn scripted_skills_sync_buffs_into_lookahead_fallback() {
        use crate::lookahead::LookaheadPolicy;

        // T1 script casts Castoria S1 (+20% ATK 3T) + S3->slot3 (+50% Arts 3T) and fires slot3 NP.
        // T2 script is exhausted -> LookaheadPolicy takes over and should retain those 3T buffs.
        let script = parse_battle_script("ac36").expect("valid script");
        let mut policy = ScriptedFallbackPolicy::new(script, Box::new(LookaheadPolicy::new()));

        let v1 = MockVision {
            stage: 1,
            stage_total: 1,
            servants: [284, 150, 385],
            np_ready: [false, false, true],
            enemy_hp: [800_000, 0, 0],
            ..Default::default()
        };
        policy.begin_turn(&v1, 1);
        let skills1 = policy.skill_actions(&v1);
        assert_eq!(skills1.len(), 2);
        for act in skills1 {
            policy.skill_confirmed(act);
        }
        let _ = policy.select_cards(&v1);

        // Turn 2: script finished -> fallback evaluates cards WITH T1 Castoria buffs intact.
        let v2 = MockVision {
            stage: 1,
            stage_total: 1,
            servants: [284, 150, 385],
            np_ready: [false, false, true],
            skill_ready: [[false; 3]; 3],
            enemy_hp: [500_000, 0, 0],
            ..Default::default()
        };
        policy.begin_turn(&v2, 2);
        assert!(policy.is_fallback_active());
        let _ = policy.skill_actions(&v2);
        let _ = policy.select_cards(&v2);
        let buffed_dmg = policy
            .plan_summary()
            .map(|s| s.sim_expected_raw_dmg)
            .unwrap_or(0);

        // Baseline without T1 scripted skills for comparison.
        let mut baseline = LookaheadPolicy::new();
        baseline.begin_turn(&v2, 2);
        let _ = baseline.skill_actions(&v2);
        let _ = baseline.select_cards(&v2);
        let unbuffed_dmg = baseline
            .plan_summary()
            .map(|s| s.sim_expected_raw_dmg)
            .unwrap_or(0);

        assert!(
            buffed_dmg > unbuffed_dmg,
            "T1 scripted buffs must carry over into T2 lookahead ({buffed_dmg} vs {unbuffed_dmg})"
        );
    }

    #[test]
    fn infer_script_support_hint_matches_dps_and_pure_support_signatures() {
        use crate::skill_effects::find_exact_profile;

        // User's Grand Duel Caster script: slot 2 (g/h/i = S1/S2/S3, no target) + slot 2 NP (6).
        let dps_script = parse_battle_script("hgf3deajx22fd36,ib3e6").expect("valid script");
        let dps_hint = infer_script_support_hint(&dps_script, 2);
        assert!(dps_hint.uses_np);
        assert!(!dps_hint.allow_support_servant);
        assert_eq!(dps_hint.skill_single_ally, [Some(false), Some(false), Some(false)]);

        let aesc = find_exact_profile(385).expect("Aesc #385");
        let castoria = find_exact_profile(284).expect("Castoria #284");
        assert!(profile_matches_script_hint(aesc, &dps_hint));
        assert!(!profile_matches_script_hint(castoria, &dps_hint));

        // Pure-support Castoria script: slot 2 casts S1 (no target), S2->slot1 (h1), S3->slot1 (i1), no NP.
        let sup_script = parse_battle_script("gh1i14").expect("valid support script");
        let sup_hint = infer_script_support_hint(&sup_script, 2);
        assert!(!sup_hint.uses_np);
        assert!(sup_hint.allow_support_servant);
        assert_eq!(sup_hint.skill_single_ally, [Some(false), Some(true), Some(true)]);
        assert!(profile_matches_script_hint(castoria, &sup_hint));
        assert!(!profile_matches_script_hint(aesc, &sup_hint));
    }

    #[test]
    fn scripted_empty_skill_turn_skips_hand_peek() {
        use crate::lookahead::LookaheadPolicy;
        let script = parse_battle_script("a4,6").expect("valid script");
        let mut policy = ScriptedFallbackPolicy::new(script, Box::new(LookaheadPolicy::new()));
        let v1 = MockVision {
            stage: 1,
            stage_total: 1,
            servants: [284, 150, 385],
            np_ready: [false, false, true],
            skill_ready: [[true; 3]; 3],
            enemy_hp: [500_000, 0, 0],
            ..Default::default()
        };
        policy.begin_turn(&v1, 1);
        assert!(
            policy.needs_hand_peek_before_skills(1),
            "turn with scripted skill 'a' must allow peeking"
        );
        policy.begin_turn(&v1, 2);
        assert!(
            !policy.needs_hand_peek_before_skills(2),
            "turn with empty scripted skills ('6') must skip peeking"
        );
        // Once past the end of script, fallback is active -> peeking allowed again.
        policy.begin_turn(&v1, 3);
        assert!(policy.is_fallback_active());
        assert!(policy.needs_hand_peek_before_skills(3));
    }
}
