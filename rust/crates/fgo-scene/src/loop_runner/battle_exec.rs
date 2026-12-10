//! Combat execution helpers for `SceneRunner`: skill planning/dispatching,
//! modal resolution, cooldown synchronization, and command-card selection.

use std::thread;
use std::time::Duration;

use fgo_battle::{
    BattleVision, CePassiveEffect, ServantRuntimeStats, SkillAction, SkillKind, UNKNOWN,
    ce_passive_by_name, master_skill_effect, servant_spec, skill_effect_for_form,
};
use fgo_detect::SKILL_ICON_CENTERS;
use fgo_detect::{capture_skill_patch, skill_patch_diff};
use fgo_device::{ALLY_KEYS, DeviceIo, ENEMY_KEYS, SKILL_KEYS, key_pos};
use image::RgbImage;
use tracing::info;

use super::SceneRunner;
use super::battle_vision::FrameBattleVision;
use crate::formation::FormationSlotStats;
use crate::fsm::{BattlePhase, FlowState};
use crate::ops::SettleStatus;
use crate::vision_ocr::{benchmark_numeric_ocr, ocr_int_roi, ocr_np_roi, ocr_roi};

const ATTACK_RETRY_AFTER: u32 = 3;
const COMMAND_BACK_POS: (i32, i32) = (1150, 658);

impl SceneRunner {
    pub(super) fn frontline_runtime_stats(&self) -> [ServantRuntimeStats; 3] {
        std::array::from_fn(|i| {
            let s = &self.frontline_stats[i];
            let ce_effect = s
                .ce_name
                .as_deref()
                .and_then(|name| ce_passive_by_name(name, s.ce_mlb))
                .unwrap_or(CePassiveEffect::default());
            ServantRuntimeStats {
                real_atk: s.atk,
                np_level: s.np_level,
                skill_levels: s.skills,
                ce_effect,
                skill_form: s.skill_form,
            }
        })
    }

    pub fn battle_turn(&self) -> u32 {
        self.battle_turn
    }

    pub(super) fn default_ally_target(&self) -> usize {
        self.frontline_stats
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.atk.map(|atk| (i + 1, atk)))
            .max_by_key(|&(_, atk)| atk)
            .map(|(slot1, _)| slot1)
            .unwrap_or(1)
    }

    /// Resolve the active servant ID in battle slot `pos` (`0..3`), returning:
    /// - `Some(id)` (`id > 0`) when OCR/template identifies a live servant,
    /// - `Some(0)` when the slot is confirmed empty (no name/class/HP/NP — dead with no replacement),
    /// - `None` when the slot appears occupied (HP or NP readable) but name OCR flickered.
    pub(super) fn probe_field_servant_slot(&self, frame: &RgbImage, pos: usize) -> Option<i32> {
        let class_x0 = (16 + 318 * pos) as u32;
        let name_x0 = (112 + 318 * pos) as u32;
        let narrow_class: String = ocr_roi(frame, class_x0, 678, class_x0 + 100, 720, 3)
            .into_iter()
            .map(|b| b.text)
            .collect();
        let wide_boxes = ocr_roi(frame, class_x0, 678, name_x0 + 200, 720, 3);
        let wide_text: String = wide_boxes.iter().map(|b| b.text.as_str()).collect();
        let wide_class_prefix: String = wide_boxes
            .iter()
            .filter(|b| 0.5 * (b.x0 + b.x1) < name_x0 as f64)
            .map(|b| b.text.as_str())
            .collect();

        // Combine live battle class OCR first; only fall back to pre-battle Formation class text
        // on Turn 1 so a newly-entered backline servant of another class is never polluted by the
        // dead frontline servant's class.
        let mut battle_class = String::new();
        for piece in [
            narrow_class.as_str(),
            wide_class_prefix.as_str(),
            wide_text.as_str(),
        ] {
            if !piece.is_empty() {
                battle_class.push(' ');
                battle_class.push_str(piece);
            }
        }
        let mut fallback_class = battle_class.clone();
        if self.battle_turn <= 1 && !self.frontline_stats[pos].class_text.is_empty() {
            fallback_class.push(' ');
            fallback_class.push_str(self.frontline_stats[pos].class_text.as_str());
        }

        let name_text: String = ocr_roi(frame, name_x0, 686, name_x0 + 200, 718, 2)
            .into_iter()
            .map(|b| b.text)
            .collect();

        if let Some(id) = fgo_battle::lookup_servant_id_by_ocr(&name_text, &battle_class)
            .or_else(|| fgo_battle::lookup_servant_id_by_ocr(&wide_text, &battle_class))
            .or_else(|| fgo_battle::lookup_servant_id_by_ocr(&name_text, &fallback_class))
            .or_else(|| fgo_battle::lookup_servant_id_by_ocr(&name_text, ""))
            .or_else(|| fgo_battle::lookup_servant_id_by_ocr(&wide_text, ""))
        {
            return Some(id);
        }

        let tmpl_id = self.detect.get_field_servant(frame, pos);
        if tmpl_id > 0 {
            return Some(tmpl_id);
        }

        // Empty-slot confirmation: when bottom name/class OCR is blank AND neither HP nor NP
        // digits exist in this slot's panel, the servant died with no backline replacement.
        if name_text.trim().is_empty() && wide_text.trim().is_empty() {
            let [hx0, hy0, hx1, hy1] = self.ocr_rois.servant_hp[pos];
            let [nx0, ny0, nx1, ny1] = self.ocr_rois.servant_np[pos];
            let hp_present = ocr_int_roi(frame, hx0, hy0, hx1, hy1, 3, 1, 999_999).is_some();
            let np_present = ocr_np_roi(frame, nx0, ny0, nx1, ny1, 3).is_some();
            if !hp_present && !np_present {
                return Some(0);
            }
        }
        None
    }

    /// Update slot `pos` when a servant enters, is replaced from the backline, or dies leaving an
    /// empty slot (`new_id == 0`). Resets stale cooldowns/NP/stats and binds `picked_support_stats`
    /// whenever the borrowed backline support walks onto the field.
    pub(super) fn apply_field_slot_change(&mut self, pos: usize, new_id: i32) {
        if pos >= 3 {
            return;
        }
        let old_id = self.field_servants[pos];
        if old_id == new_id {
            return;
        }
        self.field_servants[pos] = new_id;
        // On Turn 1 initial discovery (`old_id == 0 -> new_id > 0`), preserve Formation-scanned
        // frontline stats; on any mid-battle replacement or death (`old_id != 0`), reset stale
        // fodder stats, skill cooldowns, and cached NP immediately.
        if old_id != 0 {
            self.skill_cd[pos] = [0; 3];
            self.skill_ready_patches[pos] = [None, None, None];
            self.last_known_np[pos] = UNKNOWN;
            self.frontline_stats[pos] = FormationSlotStats {
                slot: pos,
                ..Default::default()
            };
            if new_id > 0 {
                if self.picked_support_id == Some(new_id) {
                    self.frontline_stats[pos].is_support = true;
                    self.frontline_stats[pos].skill_form = self.picked_support_form;
                    if let Some((lv, np, sk)) = self.picked_support_stats {
                        self.frontline_stats[pos].level = lv;
                        self.frontline_stats[pos].np_level = np;
                        self.frontline_stats[pos].skills = sk;
                    }
                } else {
                    let acct = self.story_progress.active_account().to_string();
                    self.roster
                        .apply_servant_for(&acct, new_id, &mut self.frontline_stats[pos]);
                }
            }
            info!(
                turn = self.battle_turn,
                pos,
                old_id,
                new_id,
                support = self.frontline_stats[pos].is_support,
                "field_servant_changed"
            );
        }
    }

    pub(super) fn refresh_field_servants(&mut self, frame: &RgbImage) {
        for pos in 0..3 {
            if let Some(new_id) = self.probe_field_servant_slot(frame, pos) {
                self.apply_field_slot_change(pos, new_id);
            }
        }
    }

    pub(super) fn step_battle_skill(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError> {
        // On FGO CN, the "技能使用" confirmation modal leaves the bottom-right ATTACK button
        // uncovered, so check for an open skill modal FIRST before casting or attacking.
        if self.skills_planned {
            if let Some(action) = self.try_resolve_skill_modal(frame, device)? {
                if action.0 == "skill_cancel" {
                    self.skill_resolution_pending = false;
                    self.skill_was_confirmed = false;
                    self.last_dispatched_skill = None;
                } else if action.0 == "skill_confirm" || action.0 == "skill_select_ally" {
                    self.skill_was_confirmed = true;
                }
                return Ok(action);
            }
            if self.skill_resolution_pending {
                if self.skill_was_confirmed {
                    if let Some((kind, servant, skill)) = self.last_dispatched_skill {
                        let action = match kind {
                            SkillKind::Servant => {
                                Some(SkillAction::servant(servant, skill, self.last_skill_target))
                            }
                            SkillKind::Master => {
                                Some(SkillAction::master(skill, self.last_skill_target))
                            }
                            _ => None,
                        };
                        if let Some(action) = action {
                            self.policy.skill_confirmed(action);
                        }
                    }
                }
                self.skill_resolution_pending = false;
                self.skill_was_confirmed = false;
                self.last_dispatched_skill = None;
            }
        }
        if self.skills_done {
            if self.streak >= ATTACK_RETRY_AFTER {
                self.cmd_settle.seed_transition(frame);
                let pos = key_pos("ATTACK").unwrap();
                device.tap(pos.0, pos.1)?;
                return Ok(("attack".into(), Some(pos), None, "retry_attack".into()));
            }
            return Ok(("wait".into(), None, None, String::new()));
        }
        if self.peeking_cards {
            // Previous peek ATTACK tap did not reach BattleCommand; fall back to planning.
            self.peeking_cards = false;
            self.pre_attack_hougu_ready = None;
        }
        if !self.skills_planned {
            let any_skill_ready = (0..3).any(|s| {
                self.field_servants[s] > 0
                    && (0..3).any(|k| {
                        self.skill_cd[s][k] == 0 && self.detect.is_skill_ready(frame, s, k)
                    })
            }) || (self.config.auto_master_skill
                && self.master_skill_cd.iter().any(|&cd| cd == 0));
            if self.config.peek_cards_before_skills
                && !self.peek_attempted_this_turn
                && any_skill_ready
            {
                self.pre_attack_hougu_ready = Some(self.detect.is_hougu_ready(frame));
                self.peeking_cards = true;
                self.peek_attempted_this_turn = true;
                self.cmd_settle.seed_transition(frame);
                self.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
                let pos = key_pos("ATTACK").unwrap();
                device.tap(pos.0, pos.1)?;
                return Ok((
                    "peek_cards".into(),
                    Some(pos),
                    None,
                    "peek_hand_before_skills".into(),
                ));
            }
            let hud = self.cached_battle_numeric_hud(frame, true);
            let (stage, stage_total) = hud.stage_pair_or_default();
            let cur_enemy_hp = hud.enemy_hp_or_unknown();
            let rt = self.frontline_runtime_stats();
            // Under `SoloAnchor`, hold Master Skills while the frontline fodder wave is still
            // sacrificing itself so Evade/Invul/ATK/CD-reduce remain intact when the solo anchor enters.
            let hold_master_for_solo_anchor = self.resolve_battle_plan().is_solo_anchor()
                && self
                    .picked_support_id
                    .is_some_and(|sid| !self.field_servants.contains(&sid));
            let active_mc = if hold_master_for_solo_anchor {
                None
            } else {
                self.active_mystic_code()
            };
            let master_cd_for_plan = if hold_master_for_solo_anchor {
                [99, 99, 99]
            } else {
                self.master_skill_cd
            };
            let (upcoming, upcoming_w) =
                self.upcoming_intel_validated(stage, stage_total, cur_enemy_hp);
            let enemy_class = self.active_enemy_class();
            let enemy_np_resist = self.active_enemy_np_resist();
            let enemy_pierce_nuke = self.active_enemy_pierce_nuke();
            let intel_key = self.active_quest_intel_key();
            let vision = FrameBattleVision::new(
                &self.detect,
                frame,
                &self.ocr_rois,
                self.field_servants,
                rt,
                self.skill_cd,
                upcoming,
                upcoming_w,
            )
            .with_fallback_np(self.last_known_np)
            .with_mystic_code(active_mc, master_cd_for_plan)
            .with_calibration(&self.calibration)
            .with_quest_intel(&self.quest_intel, intel_key)
            .with_enemy_class(enemy_class)
            .with_numeric_ocr_mode(self.config.numeric_ocr_mode)
            .with_numeric_hud(hud)
            .with_peeked_hand(self.peeked_hand)
            .with_turn_sealed_np(self.turn_sealed_np)
            .with_enemy_np_resist(enemy_np_resist)
            .with_enemy_pierce_nuke(enemy_pierce_nuke);
            self.last_planned_np = [
                vision.get_field_servant_np(0),
                vision.get_field_servant_np(1),
                vision.get_field_servant_np(2),
            ];
            for i in 0..3 {
                if self.last_planned_np[i] >= 0 {
                    self.last_known_np[i] = self.last_planned_np[i];
                }
            }
            let actions = self.policy.skill_actions(&vision);
            let mut eval_report = self.policy.eval_report();
            // On Turn 1 of each battle, run a shadow numeric OCR benchmark
            // (Accurate vs Fast) and append accuracy + latency to logs.
            if self.battle_turn == 1 && self.config.bench_numeric_ocr {
                let bench = benchmark_numeric_ocr(frame, &self.ocr_rois);
                info!(bench = %bench, "ocr_bench");
                eval_report = match eval_report {
                    Some(r) => Some(format!("{r} | {bench}")),
                    None => Some(bench),
                };
            }
            self.turn_eval_report = eval_report;
            if let Some(ref report) = self.turn_eval_report {
                info!(turn = self.battle_turn, report = %report, "lookahead");
            }
            if let Some(reason) = self.policy.take_stop() {
                return Ok((reason.clone(), None, Some(reason), String::new()));
            }
            self.pending_skills = actions.into_iter().collect();
            self.skills_planned = true;
            if !self.pending_skills.is_empty() {
                self.state = FlowState::InBattle(BattlePhase::SkillDispatching);
            }
        }

        // Closed-loop skill casting: skip any skill already recorded on cooldown, tap ONLY
        // the skill button here, then let the next tick's `try_resolve_skill_modal`
        // handle "技能使用" (决定 + 充能时间 OCR) and/or "请选择对象" (ALLY1/2/3).
        while let Some(act) = self.pending_skills.pop_front() {
            match act.kind {
                SkillKind::Servant => {
                    if act.servant >= 3
                        || act.skill >= 3
                        || self.skill_cd[act.servant][act.skill] > 0
                    {
                        continue;
                    }
                    let Some(skill_pos) = key_pos(SKILL_KEYS[act.servant][act.skill]) else {
                        continue;
                    };
                    device.tap(skill_pos.0, skill_pos.1)?;
                    self.skills_cast_this_turn = true;
                    self.state = FlowState::InBattle(BattlePhase::SkillDispatching);
                    // Record provisional cooldown immediately so this skill can never be
                    // clicked twice; exact `充能时间` is updated when the modal opens.
                    self.skill_cd[act.servant][act.skill] = 5;
                    let sid = self.field_servants[act.servant];
                    if sid > 0 {
                        let eff = skill_effect_for_form(
                            servant_spec(sid),
                            act.skill,
                            self.frontline_stats[act.servant].skill_form,
                        );
                        if eff.card_lock {
                            self.turn_card_lock_slot = Some(act.servant);
                        }
                    }
                    self.last_dispatched_skill = Some((SkillKind::Servant, act.servant, act.skill));
                    self.skill_resolution_pending = true;
                    self.skill_was_confirmed = false;
                    self.modal_confirm_attempts = 0;
                    self.ally_modal_attempts = 0;
                    self.last_skill_target = if act.target > 0 && act.target <= ALLY_KEYS.len() {
                        act.target
                    } else {
                        self.default_ally_target()
                    };
                    if self.config.skill_wait_ms > 0 {
                        thread::sleep(Duration::from_millis(450));
                    }
                    let dmg_suffix = self
                        .pending_dmg_report
                        .take()
                        .map(|r| format!(" | {r}"))
                        .unwrap_or_default();
                    let eval_suffix = self
                        .turn_eval_report
                        .take()
                        .map(|r| format!(" | {r}"))
                        .unwrap_or_default();
                    let detail = format!(
                        "servants={:?} np={:?} cd={:?} tap=S{}-{}(want_T{}) rem={}{dmg_suffix}{eval_suffix}",
                        self.field_servants,
                        self.last_planned_np,
                        self.skill_cd,
                        act.servant + 1,
                        act.skill + 1,
                        act.target,
                        self.pending_skills.len()
                    );
                    return Ok(("dispatch_skill".into(), Some(skill_pos), None, detail));
                }
                SkillKind::Master => {
                    const MASTER_KEYS: [&str; 3] = ["W", "E", "R"];
                    if act.skill >= 3 || self.master_skill_cd[act.skill] > 0 {
                        continue;
                    }
                    let (Some(drawer_pos), Some(ms_pos)) = (
                        key_pos("Q"),
                        MASTER_KEYS.get(act.skill).and_then(|k| key_pos(k)),
                    ) else {
                        continue;
                    };
                    device.tap(drawer_pos.0, drawer_pos.1)?;
                    if self.config.skill_wait_ms > 0 {
                        thread::sleep(Duration::from_millis(320));
                    }
                    device.tap(ms_pos.0, ms_pos.1)?;
                    self.skills_cast_this_turn = true;
                    self.state = FlowState::InBattle(BattlePhase::SkillDispatching);
                    let mc_eff = self
                        .active_mystic_code()
                        .and_then(|(id, lv)| master_skill_effect(id, lv, act.skill));
                    self.master_skill_cd[act.skill] = mc_eff.map_or(10, |e| e.cooldown);
                    if let Some(eff) = mc_eff {
                        if eff.cd_reduce > 0 && act.target > 0 && act.target <= 3 {
                            let t_slot = act.target - 1;
                            for cd in &mut self.skill_cd[t_slot] {
                                *cd = cd.saturating_sub(eff.cd_reduce);
                            }
                        }
                    }
                    self.last_dispatched_skill = Some((SkillKind::Master, 0, act.skill));
                    self.skill_resolution_pending = true;
                    self.skill_was_confirmed = false;
                    self.modal_confirm_attempts = 0;
                    self.ally_modal_attempts = 0;
                    self.last_skill_target = if act.target > 0 && act.target <= ALLY_KEYS.len() {
                        act.target
                    } else {
                        1
                    };
                    if self.config.skill_wait_ms > 0 {
                        thread::sleep(Duration::from_millis(420));
                    }
                    let dmg_suffix = self
                        .pending_dmg_report
                        .take()
                        .map(|r| format!(" | {r}"))
                        .unwrap_or_default();
                    let eval_suffix = self
                        .turn_eval_report
                        .take()
                        .map(|r| format!(" | {r}"))
                        .unwrap_or_default();
                    let detail = format!(
                        "master=M{}(want_T{}) rem={}{dmg_suffix}{eval_suffix}",
                        act.skill + 1,
                        act.target,
                        self.pending_skills.len()
                    );
                    return Ok(("dispatch_master_skill".into(), Some(ms_pos), None, detail));
                }
                _ => continue,
            }
        }

        // Snapshot unobstructed post-skill NP readiness before tapping ATTACK, since
        // the 5 command cards cover the bottom NP HUD on the next `BattleCommand` frame.
        // Reuses the per-tick cached HUD (`0ms`) when `SaveAll` falls through on the same frame.
        let pre_hud = self.cached_battle_numeric_hud(frame, true);
        let stage = pre_hud.stage_pair_or_default().0;
        let rt = self.frontline_runtime_stats();
        let upcoming = self.upcoming_max_hp(stage);
        let upcoming_w = self.upcoming_waves_intel(stage);
        let active_mc = self.active_mystic_code();
        let enemy_class = self.active_enemy_class();
        let enemy_np_resist = self.active_enemy_np_resist();
        let enemy_pierce_nuke = self.active_enemy_pierce_nuke();
        let intel_key = self.active_quest_intel_key();
        let pre_vision = FrameBattleVision::new(
            &self.detect,
            frame,
            &self.ocr_rois,
            self.field_servants,
            rt,
            self.skill_cd,
            upcoming,
            upcoming_w,
        )
        .with_fallback_np(self.last_known_np)
        .with_mystic_code(active_mc, self.master_skill_cd)
        .with_calibration(&self.calibration)
        .with_quest_intel(&self.quest_intel, intel_key)
        .with_enemy_class(enemy_class)
        .with_numeric_ocr_mode(self.config.numeric_ocr_mode)
        .with_numeric_hud(pre_hud)
        .with_peeked_hand(self.peeked_hand)
        .with_turn_sealed_np(self.turn_sealed_np)
        .with_enemy_np_resist(enemy_np_resist)
        .with_enemy_pierce_nuke(enemy_pierce_nuke);
        let pre_np = [
            pre_vision.get_field_servant_np(0),
            pre_vision.get_field_servant_np(1),
            pre_vision.get_field_servant_np(2),
        ];
        for i in 0..3 {
            if pre_np[i] >= 0 {
                self.last_known_np[i] = pre_np[i];
            }
        }
        // Closed-loop NP verification: only when skills were actually cast this turn and
        // an under-leveled support left an ally just short of 100% (80..100%), re-plan
        // once so an unused charge skill can top them off before ATTACK.
        let any_near_full_np = pre_np.iter().any(|&np| (80..100).contains(&np));
        if self.skills_cast_this_turn && !self.skill_replan_done && any_near_full_np {
            self.skill_replan_done = true;
            let extra_actions = self.policy.skill_actions(&pre_vision);
            if let Some(reason) = self.policy.take_stop() {
                return Ok((reason.clone(), None, Some(reason), String::new()));
            }
            let extra: Vec<_> = extra_actions
                .into_iter()
                .filter(|act| match act.kind {
                    SkillKind::Servant => {
                        act.servant < 3
                            && act.skill < 3
                            && self.skill_cd[act.servant][act.skill] == 0
                    }
                    SkillKind::Master => act.skill < 3 && self.master_skill_cd[act.skill] == 0,
                    _ => false,
                })
                .collect();
            if !extra.is_empty() {
                self.last_planned_np = pre_np;
                self.pending_skills = extra.into_iter().collect();
                self.state = FlowState::InBattle(BattlePhase::SkillDispatching);
                let detail = format!("replan_np={pre_np:?} queued={}", self.pending_skills.len());
                return Ok(("replan_skills".into(), None, None, detail));
            }
        }
        self.pre_attack_hougu_ready = Some(pre_vision.is_hougu_ready());

        self.skills_done = true;
        self.cmd_settle.seed_transition(frame);
        self.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        let pos = key_pos("ATTACK").unwrap();
        device.tap(pos.0, pos.1)?;
        let dmg_suffix = self
            .pending_dmg_report
            .take()
            .map(|r| format!(" | {r}"))
            .unwrap_or_default();
        let eval_suffix = self
            .turn_eval_report
            .take()
            .map(|r| format!(" | {r}"))
            .unwrap_or_default();
        let detail = format!(
            "servants={:?} np={:?} cd={:?} np_ready={:?} all_skills_done{dmg_suffix}{eval_suffix}",
            self.field_servants,
            pre_np,
            self.skill_cd,
            self.pre_attack_hougu_ready.unwrap_or([false; 3])
        );
        Ok(("attack".into(), Some(pos), None, detail))
    }

    fn scan_and_record_sealed_np_slots(&mut self, frame: &RgbImage) {
        let ready_mask = self.pre_attack_hougu_ready;
        if ready_mask.is_some_and(|r| !r.iter().any(|&b| b)) {
            return;
        }
        let seal_boxes = ocr_roi(frame, 300, 120, 990, 305, 2);
        let ocr_sealed = detect_sealed_np_slots(&seal_boxes);
        for i in 0..3 {
            if !self.turn_sealed_np[i]
                && ready_mask.is_none_or(|r| r[i])
                && (ocr_sealed[i]
                    || super::battle_vision::is_hougu_sealed_ocr(frame, i)
                    || self.detect.is_hougu_sealed(frame, i))
            {
                self.turn_sealed_np[i] = true;
            }
        }
    }

    pub(super) fn step_battle_command(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError> {
        // Wait while command cards are still animating into `cardstrip` (any color == -1 or
        // fewer than all 5 banners reaching dense saturation) on the first ticks of `BattleCommand`
        // so both `peek_cards` and card taps see settled front-facing cards.
        let card_diag = fgo_detect::cardstrip::diagnose_command_cards(frame);
        if self.streak < 4 && (card_diag.colors.contains(&-1) || card_diag.dense_slots < 5) {
            return Ok(("wait".into(), None, None, "card_flyout_wait".into()));
        }
        // On live runs (`card_wait_ms > 0`), require visual ROI settlement via `SettleGate` on BOTH
        // `peek_cards` and real card selection before reading hand colors/crits, eliminating mid-flyout
        // `col=[2,2,2,2,2] crit=[0,0,0,0,0]` dirty reads and swallowed taps.
        if self.config.card_wait_ms > 0 {
            let color_sig = card_diag.colors.iter().fold(1u64, |acc, &c| {
                acc.wrapping_mul(17).wrapping_add((c + 2) as u64)
            });
            if let SettleStatus::Waiting { mad, wait_ticks } =
                self.cmd_settle.observe(frame, color_sig)
            {
                return Ok((
                    "wait".into(),
                    None,
                    None,
                    format!("card_flyout_settle_wait(t={wait_ticks} mad={mad:.1})"),
                ));
            }
        }
        self.scan_and_record_sealed_np_slots(frame);
        if self.peeking_cards {
            let rt = self.frontline_runtime_stats();
            let vision = FrameBattleVision::new(
                &self.detect,
                frame,
                &self.ocr_rois,
                self.field_servants,
                rt,
                self.skill_cd,
                None,
                Vec::new(),
            )
            .with_field_portraits(self.field_portraits)
            .with_support_slot(self.support_field_slot)
            .with_card_lock_slot(self.turn_card_lock_slot)
            .with_command_screen(self.pre_attack_hougu_ready, self.turn_sealed_np);
            let colors = vision.get_card_color();
            let groups = vision.get_card_groups();
            let crits = vision.get_card_critical_rate();
            self.peeked_hand = Some((colors, groups, crits));
            self.peeking_cards = false;
            self.pre_attack_hougu_ready = None;
            self.state = FlowState::InBattle(BattlePhase::SkillPlanning);
            device.tap(COMMAND_BACK_POS.0, COMMAND_BACK_POS.1)?;
            let detail = format!(
                "col={colors:?} grp={groups:?} crit={crits:?} sealed={:?}",
                self.turn_sealed_np
            );
            return Ok((
                "peek_cards_back".into(),
                Some(COMMAND_BACK_POS),
                None,
                detail,
            ));
        }
        let cmd_hud = self.cached_battle_numeric_hud(frame, false);
        let stage = cmd_hud.stage_pair_or_default().0;
        let rt = self.frontline_runtime_stats();
        let recovering_from_np_seal = self.turn_sealed_np.iter().any(|&s| s);
        let upcoming = self.upcoming_max_hp(stage);
        let upcoming_w = self.upcoming_waves_intel(stage);
        let active_mc = self.active_mystic_code();
        let enemy_class = self.active_enemy_class();
        let enemy_np_resist = self.active_enemy_np_resist();
        let enemy_pierce_nuke = self.active_enemy_pierce_nuke();
        let intel_key = self.active_quest_intel_key();
        let vision = FrameBattleVision::new(
            &self.detect,
            frame,
            &self.ocr_rois,
            self.field_servants,
            rt,
            self.skill_cd,
            upcoming,
            upcoming_w,
        )
        .with_fallback_np(self.last_known_np)
        .with_mystic_code(active_mc, self.master_skill_cd)
        .with_calibration(&self.calibration)
        .with_quest_intel(&self.quest_intel, intel_key)
        .with_enemy_class(enemy_class)
        .with_numeric_ocr_mode(self.config.numeric_ocr_mode)
        .with_numeric_hud(cmd_hud)
        .with_field_portraits(self.field_portraits)
        .with_support_slot(self.support_field_slot)
        .with_card_lock_slot(self.turn_card_lock_slot)
        .with_command_screen(self.pre_attack_hougu_ready, self.turn_sealed_np)
        .with_enemy_np_resist(enemy_np_resist)
        .with_enemy_pierce_nuke(enemy_pierce_nuke);
        let np_ready = vision.is_hougu_ready();
        let groups = vision.get_card_groups();
        let colors = vision.get_card_color();
        let crits = vision.get_card_critical_rate();
        let keys = self.policy.select_cards(&vision);
        let tap_keys: Vec<char> = if !self.pre_seal_cmd_cards.is_empty() {
            let needed = 3usize.saturating_sub(self.pre_seal_cmd_cards.len());
            keys.chars()
                .filter(|c| !self.pre_seal_cmd_cards.contains(c))
                .take(needed.max(1))
                .collect()
        } else {
            keys.chars().take(3).collect()
        };
        self.last_turn_np_slots = tap_keys
            .iter()
            .filter_map(|&c| match c {
                '6' => Some(0),
                '7' => Some(1),
                '8' => Some(2),
                _ => None,
            })
            .collect();
        self.last_turn_facecard_servants.clear();
        for &ch in &tap_keys {
            if ('1'..='5').contains(&ch) {
                let c_idx = (ch as usize) - ('1' as usize);
                let slot = groups[c_idx].min(2);
                let sid = self.field_servants[slot];
                if sid > 0 && !self.last_turn_facecard_servants.contains(&sid) {
                    self.last_turn_facecard_servants.push(sid);
                }
            }
        }
        // Clear cached NP fallback for slots that are firing their NP this turn.
        for &slot in &self.last_turn_np_slots {
            if slot < 3 {
                self.last_known_np[slot] = UNKNOWN;
            }
        }
        if !self.last_turn_np_slots.is_empty() {
            let mut before_np = Vec::new();
            for &c in &tap_keys {
                if matches!(c, '6' | '7' | '8') {
                    break;
                }
                before_np.push(c);
            }
            if recovering_from_np_seal {
                for c in before_np {
                    if !self.pre_seal_cmd_cards.contains(&c) {
                        self.pre_seal_cmd_cards.push(c);
                    }
                }
            } else {
                self.pre_seal_cmd_cards = before_np;
            }
        } else {
            self.pre_seal_cmd_cards.clear();
        }
        let target = self.policy.target();
        if !recovering_from_np_seal && target >= 0 && (target as usize) < ENEMY_KEYS.len() {
            if let Some(pos) = key_pos(ENEMY_KEYS[target as usize]) {
                device.tap(pos.0, pos.1)?;
                if self.config.card_wait_ms > 0 {
                    thread::sleep(Duration::from_millis(self.config.card_wait_ms));
                }
            }
        }
        let mut last = None;
        for &ch in &tap_keys {
            let s = ch.to_string();
            if let Some(pos) = key_pos(&s) {
                device.tap(pos.0, pos.1)?;
                last = Some(pos);
                if self.config.card_wait_ms > 0 {
                    thread::sleep(Duration::from_millis(self.config.card_wait_ms));
                }
            }
        }
        let plan_summary = self.policy.plan_summary();
        if let Some(ref p) = plan_summary {
            self.last_turn_stage = stage;
            self.last_turn_enemy_hp = [
                vision.get_enemy_hp(0),
                vision.get_enemy_hp(1),
                vision.get_enemy_hp(2),
            ];
            // Prefer `BattleSimEnv` 1.00x Expected-roll predictions so calibration aligns directly
            // against simulator physics; convert `card_eval` fallback from 0.90x MinRoll -> 1.00x.
            self.last_turn_pred_raw_dmg = if p.sim_expected_raw_dmg > 0 {
                p.sim_expected_raw_dmg
            } else {
                ((p.expected_damage as f64) / 0.90).round() as i32
            };
            self.last_turn_pred_eff_dmg = if p.sim_expected_eff_dmg > 0 {
                p.sim_expected_eff_dmg
            } else {
                ((p.expected_effective_damage as f64) / 0.90).round() as i32
            };
            self.last_turn_ocr_total_dmg = None;
            self.last_turn_np_refund_est = if self.last_turn_np_slots.len() == 1 {
                let slot = self.last_turn_np_slots[0];
                let sid = self.field_servants.get(slot).copied().unwrap_or(0);
                let sim_rf = p.sim_expected_np_refund.get(slot).copied().unwrap_or(0);
                if sim_rf >= 5 {
                    Some((slot, sid, sim_rf.clamp(5, 200)))
                } else {
                    fgo_battle::find_exact_profile(sid).and_then(|prof| {
                        if prof.np_type == 2 {
                            return None;
                        }
                        let base_refund = match prof.np_color {
                            0 => 14.0,
                            1 => 7.0,
                            _ => return None,
                        };
                        let living = self
                            .last_turn_enemy_hp
                            .iter()
                            .filter(|&&h| h > 0)
                            .count()
                            .max(1);
                        let hits = if prof.np_type == 1 { living } else { 1 };
                        let est =
                            ((base_refund * (hits as f64) * self.calibration.np_refund_scale(sid))
                                .round() as i32)
                                .clamp(5, 100);
                        Some((slot, sid, est))
                    })
                }
            } else {
                None
            };
        }
        let plan_desc = plan_summary
            .map(|p| {
                format!(
                    " {} kills={} pred={} no_lock={}",
                    p.chain_label, p.expected_kills, p.expected_damage, p.avoided_corpse_lock
                )
            })
            .unwrap_or_default();
        let mut resist_suffix = if enemy_np_resist.1 > 0 && enemy_np_resist.0 > 0 {
            format!(" np_res={}%({}T)", enemy_np_resist.0, enemy_np_resist.1)
        } else {
            String::new()
        };
        if enemy_pierce_nuke {
            resist_suffix.push_str(" pierce_nuke");
        }
        let detail = format!(
            "keys={} tgt={} np_ready={:?} grp={:?} col={:?} crit={:?}{}{}",
            tap_keys.iter().collect::<String>(),
            target,
            np_ready,
            groups,
            colors,
            crits,
            plan_desc,
            resist_suffix
        );
        self.state = FlowState::InBattle(BattlePhase::Animating);
        Ok(("select_card".into(), last, None, detail))
    }

    /// Synchronize per-skill readiness and cooldowns using 3-signal fusion:
    /// 1) Border + interior artwork check (`detect.is_skill_ready`)
    /// 2) FGA-style ready snapshot diff (detects early CD reduction, skill seal, or dimming)
    /// 3) Vision OCR cooldown digit read when a slot is dimmed/unavailable.
    pub(super) fn sync_skill_states_from_frame(&mut self, frame: &RgbImage) {
        const READY_MATCH_THRESH: f64 = 0.14;
        const CHANGED_DIFF_THRESH: f64 = 0.18;
        for s in 0..3 {
            for k in 0..3 {
                let visual_ready = self.detect.is_skill_ready(frame, s, k);
                let cur_patch = capture_skill_patch(frame, s, k);
                let (cx, cy) = SKILL_ICON_CENTERS[s][k];
                let read_cd_digit = || {
                    ocr_int_roi(
                        frame,
                        cx.saturating_sub(24),
                        cy.saturating_sub(24),
                        cx + 24,
                        cy + 26,
                        2,
                        1,
                        15,
                    )
                    .map(|v| v as u8)
                };

                if self.skill_cd[s][k] > 0 && visual_ready {
                    let patch_matches = matches!(
                        (&self.skill_ready_patches[s][k], &cur_patch),
                        (Some(rp), Some(cp)) if skill_patch_diff(rp, cp) < READY_MATCH_THRESH
                    );
                    if patch_matches {
                        self.skill_cd[s][k] = 0;
                        continue;
                    }
                    match read_cd_digit() {
                        None => {
                            self.skill_cd[s][k] = 0;
                            continue;
                        }
                        Some(cd) if cd < self.skill_cd[s][k] => {
                            self.skill_cd[s][k] = cd;
                            continue;
                        }
                        _ => {}
                    }
                }

                if self.skill_cd[s][k] == 0
                    && visual_ready
                    && self.skill_ready_patches[s][k].is_none()
                {
                    self.skill_ready_patches[s][k] = cur_patch;
                    continue;
                }

                // Only lock a `skill_cd == 0` slot when OCR explicitly reads a cooldown digit
                // (`1..=15`), so fade-in/particle frames never re-lock a freshly ready skill.
                let dimmed_or_changed = !visual_ready
                    || matches!(
                        (&self.skill_ready_patches[s][k], &cur_patch),
                        (Some(rp), Some(cp)) if skill_patch_diff(rp, cp) >= CHANGED_DIFF_THRESH
                    );
                if self.skill_cd[s][k] == 0 && dimmed_or_changed {
                    if let Some(cd) = read_cd_digit() {
                        self.skill_cd[s][k] = cd;
                    }
                }
            }
        }
    }

    /// Decrement all active skill cooldown counters by 1 turn at the start of a new turn.
    pub fn tick_skill_cooldowns(&mut self) {
        for slot in &mut self.skill_cd {
            for cd in slot.iter_mut() {
                *cd = cd.saturating_sub(1);
            }
        }
        for cd in &mut self.master_skill_cd {
            *cd = cd.saturating_sub(1);
        }
    }

    fn record_last_dispatched_cd(&mut self, cd: u8) {
        if let Some((kind, s, k)) = self.last_dispatched_skill {
            match kind {
                SkillKind::Servant if s < 3 && k < 3 => self.skill_cd[s][k] = cd,
                SkillKind::Master if k < 3 => self.master_skill_cd[k] = cd,
                _ => {}
            }
        }
    }

    /// Detect and resolve FGO's "请选择对象" (skill target modal), "技能使用" (confirm modal),
    /// or accidental "状态数值 / 宝具详细" (servant status detail popup).
    /// Also reads exact `充能时间 N` from the confirm modal into `skill_cd` and guards against
    /// disabled `决定` buttons by backing out via `取消` after 2 attempts.
    pub(super) fn try_resolve_skill_modal(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
    ) -> Result<Option<(String, Option<(i32, i32)>, Option<String>, String)>, fgo_device::DeviceError>
    {
        let boxes = ocr_roi(frame, 440, 140, 840, 235, 1);
        let text: String = boxes.iter().map(|b| b.text.as_str()).collect();
        if text.contains("请选择对象") || text.contains("选择对象") {
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts += 1;
            let ally_idx = if (1..=ALLY_KEYS.len()).contains(&self.last_skill_target) {
                self.last_skill_target - 1
            } else {
                0
            };
            let pos = resolve_ally_modal_tap(
                ally_idx,
                self.last_known_np,
                self.field_servants,
                self.ally_modal_attempts,
            );
            device.tap(pos.0, pos.1)?;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(self.config.skill_wait_ms));
            }
            return Ok(Some((
                "skill_select_ally".into(),
                Some(pos),
                None,
                format!(
                    "modal=请选择对象 tap=ALLY{} try={}",
                    ally_idx + 1,
                    self.ally_modal_attempts
                ),
            )));
        }
        if text.contains("技能使用") || text.contains("使用技能") || text.contains("是否使用")
        {
            // Deterministically verify ascension-gated dual-form skill kits (e.g. #444 U-Olga Marie)
            // from the skill name printed in the modal header.
            let mut verified_form: Option<u8> = None;
            if let Some((SkillKind::Servant, slot, _)) = self.last_dispatched_skill {
                if slot < 3 {
                    let title_text: String = ocr_roi(frame, 230, 225, 835, 295, 1)
                        .into_iter()
                        .map(|b| b.text)
                        .collect();
                    if title_text.contains("空前绝后")
                        || title_text.contains("惊天动地")
                        || title_text.contains("天衣无缝")
                    {
                        self.frontline_stats[slot].skill_form = 0;
                        verified_form = Some(0);
                    } else if title_text.contains("究极宣言")
                        || title_text.contains("核能设施")
                        || title_text.contains("终极")
                    {
                        self.frontline_stats[slot].skill_form = 1;
                        verified_form = Some(1);
                    }
                }
            }
            // Read exact cooldown turns (`充能时间 7`) from the right side of the skill modal
            // (verified on CN 1280x720: `充能时间 7` sits around x=895..1055, y=235..275).
            let cd_boxes = ocr_roi(frame, 840, 225, 1085, 295, 2);
            let cd_text: String = cd_boxes
                .iter()
                .map(|b| b.text.trim())
                .collect::<Vec<_>>()
                .join(" ");
            let parsed_cd = parse_skill_modal_cooldown(&cd_text);
            if let Some(cd) = parsed_cd {
                self.record_last_dispatched_cd(cd);
            }

            self.modal_confirm_attempts += 1;
            if self.modal_confirm_attempts > 2 {
                // `决定` did not close the modal (e.g. skill already on CD or disabled): cancel out.
                let cancel_pos = (427, 427);
                device.tap(cancel_pos.0, cancel_pos.1)?;
                self.modal_confirm_attempts = 0;
                if parsed_cd.is_none() {
                    self.record_last_dispatched_cd(1);
                }
                if self.config.skill_wait_ms > 0 {
                    thread::sleep(Duration::from_millis(350));
                }
                return Ok(Some((
                    "skill_cancel".into(),
                    Some(cancel_pos),
                    None,
                    "modal=技能使用 决定无响应→取消".into(),
                )));
            }

            let pos = key_pos("SKILL_CONFIRM").unwrap_or((853, 427));
            device.tap(pos.0, pos.1)?;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(450));
            }
            let cd_info = parsed_cd.map(|c| format!(" cd={c}")).unwrap_or_default();
            let form_info = verified_form
                .map(|f| format!(" form={f}"))
                .unwrap_or_default();
            return Ok(Some((
                "skill_confirm".into(),
                Some(pos),
                None,
                format!("modal=技能使用 tap=决定{cd_info}{form_info}"),
            )));
        }
        // Notice modal for unusable skill (e.g. "由于能量不足，无法使用技能" when NP < np_cost
        // or skill sealed): centered text sits around y=280..420 with a `关闭` button at (640, 560).
        let notice_boxes = ocr_roi(frame, 340, 260, 940, 440, 1);
        let notice_text: String = notice_boxes.iter().map(|b| b.text.as_str()).collect();
        if notice_text.contains("无法使用技能")
            || notice_text.contains("能量不足")
            || notice_text.contains("不能使用技能")
            || notice_text.contains("技能无法使用")
        {
            let close_pos = (640, 560);
            device.tap(close_pos.0, close_pos.1)?;
            self.modal_confirm_attempts = 0;
            self.record_last_dispatched_cd(1);
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.last_dispatched_skill = None;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(350));
            }
            return Ok(Some((
                "skill_unusable_close".into(),
                Some(close_pos),
                None,
                "modal=无法使用技能 tap=关闭".into(),
            )));
        }
        // Accidental servant/enemy status detail overlay ("状态数值" / "状态变化" / "宝具详细"):
        // close via top-right X button at logical (1090, 80) on first attempt, or tap outside modal (40, 360) as fallback.
        let status_boxes = ocr_roi(frame, 180, 75, 760, 230, 1);
        let status_text: String = status_boxes.iter().map(|b| b.text.as_str()).collect();
        if status_text.contains("状态数值")
            || status_text.contains("状态变化")
            || status_text.contains("宝具详细")
        {
            let pos = if self.streak % 2 == 1 {
                (1090, 80)
            } else {
                (40, 360)
            };
            device.tap(pos.0, pos.1)?;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(500));
            }
            return Ok(Some((
                "close_status_modal".into(),
                Some(pos),
                None,
                format!("modal=状态详情 tap={pos:?}"),
            )));
        }
        Ok(None)
    }
}

/// Parse exact cooldown turns from the `技能使用` modal's `充能时间 N` label (e.g. `充能时间 6` -> `Some(6)`).
/// Requires an explicit cooldown keyword anchor and restricts valid FGO skill cooldowns to `3..=12`
/// so unrelated skill-level/description digits never cause bogus `cd=1` reads.
pub fn parse_skill_modal_cooldown(text: &str) -> Option<u8> {
    let tail = text
        .split_once("充能时间")
        .or_else(|| text.split_once("充能"))
        .or_else(|| text.split_once("冷却"))
        .map(|(_, r)| r)?;
    let mut num = String::new();
    for ch in tail.chars() {
        if ch.is_ascii_digit() {
            num.push(ch);
        } else if !num.is_empty() {
            break;
        }
    }
    let v: u8 = num.parse().ok()?;
    (3..=12).contains(&v).then_some(v)
}

/// Detect which of the 3 top-row NP cards (`0..3`, logical centers x=431/651/845, y=203)
/// carry FGO CN's `宝具封印` overlay text.
pub(super) fn detect_sealed_np_slots(boxes: &[crate::vision_ocr::OcrBox]) -> [bool; 3] {
    let mut sealed = [false; 3];
    for b in boxes {
        let t = b.text.trim();
        if !(t.contains("封印")
            || t.contains("具封印")
            || t.contains("宝具封")
            || t.contains("宝具不")
            || t.contains("无法行动")
            || t.contains("无法行")
            || t.contains("行动不能")
            || t.contains("无法使用"))
        {
            continue;
        }
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if !(110.0..=320.0).contains(&cy) || !(280.0..=1020.0).contains(&cx) {
            continue;
        }
        let slot = if cx < 540.0 {
            0
        } else if cx < 750.0 {
            1
        } else {
            2
        };
        sealed[slot] = true;
    }
    sealed
}

/// Detect already-selected normal command cards (`'1'..='5'`) from `行动一`/`行动二` badges
/// so recovery taps never deselect a card that was already picked.
pub(super) fn detect_selected_cmd_cards(boxes: &[crate::vision_ocr::OcrBox]) -> Vec<char> {
    const CARD_CENTERS: [(char, f64); 5] = [
        ('1', 185.0),
        ('2', 399.0),
        ('3', 649.0),
        ('4', 875.0),
        ('5', 1101.0),
    ];
    let mut selected = Vec::new();
    for b in boxes {
        let t = b.text.trim();
        if !(t.contains("行动一")
            || t.contains("行动二")
            || t.contains("行动1")
            || t.contains("行动2"))
        {
            continue;
        }
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if !(320.0..=620.0).contains(&cy) {
            continue;
        }
        if let Some((ch, _)) = CARD_CENTERS
            .iter()
            .min_by(|a, b| (a.1 - cx).abs().total_cmp(&(b.1 - cx).abs()))
        {
            if !selected.contains(ch) {
                selected.push(*ch);
            }
        }
    }
    selected
}

/// Compute the logical 1280×720 tap coordinate for FGO's `请选择对象` modal.
///
/// FGO dynamically centers ally portraits based on the number of living frontline servants:
/// - 3 servants: `(320, 390)`, `(640, 390)`, `(950, 390)` (`ALLY1..3`)
/// - 2 servants: `(480, 390)`, `(800, 390)` (tapping `(640, 390)` lands in the empty gap!)
/// - 1 servant:  `(640, 390)`
///
/// If the first tap does not dismiss the modal (`attempt >= 2`), alternate between 2-servant
/// and 3-servant layouts so stale `field_servants` or mid-turn deaths still resolve cleanly.
pub(super) fn resolve_ally_modal_tap(
    ally_idx: usize,
    last_known_np: [i32; 3],
    field_servants: [i32; 3],
    attempt: u32,
) -> (i32, i32) {
    const THREE_SLOTS: [(i32, i32); 3] = [(320, 390), (640, 390), (950, 390)];
    const TWO_SLOTS: [(i32, i32); 2] = [(480, 390), (800, 390)];
    const ONE_SLOT: (i32, i32) = (640, 390);

    let has_np_signal = last_known_np.iter().any(|&np| np >= 0);
    let living: Vec<usize> = if has_np_signal {
        (0..3).filter(|&i| last_known_np[i] >= 0).collect()
    } else {
        (0..3).filter(|&i| field_servants[i] > 0).collect()
    };

    let idx3 = ally_idx.min(2);
    let two_idx = if living.len() == 2 {
        living
            .iter()
            .position(|&s| s == idx3)
            .unwrap_or(idx3.min(1))
    } else {
        usize::from(idx3 >= 1)
    };

    match living.len() {
        1 => match attempt {
            1 => ONE_SLOT,
            2 => TWO_SLOTS[0],
            _ => TWO_SLOTS[1],
        },
        2 => match attempt {
            1 => TWO_SLOTS[two_idx],
            2 => THREE_SLOTS[idx3],
            3 => TWO_SLOTS[1 - two_idx],
            _ => ONE_SLOT,
        },
        _ => match attempt {
            1 => key_pos(ALLY_KEYS[idx3]).unwrap_or(THREE_SLOTS[idx3]),
            2 => TWO_SLOTS[two_idx],
            3 => TWO_SLOTS[1 - two_idx],
            _ => ONE_SLOT,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_two_servant_and_one_servant_ally_modal_layouts_and_fallbacks() {
        // Reproduces Part 2 Prologue 2-servant battle (Mashu + Da Vinci, slot 3 empty `np=-1`).
        let np_two = [0, 79, -1];
        let ghost_servants = [1, 127, 324];
        assert_eq!(
            resolve_ally_modal_tap(0, np_two, ghost_servants, 1),
            (480, 390)
        );
        assert_eq!(
            resolve_ally_modal_tap(1, np_two, ghost_servants, 1),
            (800, 390)
        );

        // 1-servant solo centers single portrait at (640, 390).
        assert_eq!(
            resolve_ally_modal_tap(0, [50, -1, -1], [47, 0, 0], 1),
            (640, 390)
        );

        // 3-servant frontline preserves standard ALLY1/2/3 coordinates on attempt 1,
        // and automatically falls back to 2-servant layout on attempt 2 if stale.
        let np_three = [0, 50, 100];
        assert_eq!(
            resolve_ally_modal_tap(0, np_three, [1, 2, 3], 1),
            (320, 390)
        );
        assert_eq!(
            resolve_ally_modal_tap(1, np_three, [1, 2, 3], 1),
            (640, 390)
        );
        assert_eq!(
            resolve_ally_modal_tap(2, np_three, [1, 2, 3], 1),
            (950, 390)
        );
        assert_eq!(
            resolve_ally_modal_tap(1, np_three, [1, 2, 3], 2),
            (800, 390)
        );
    }
}
