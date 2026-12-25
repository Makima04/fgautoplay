//! Screen action dispatch and FSM transition application for `SceneRunner`.

use super::*;

impl SceneRunner {
    pub(super) fn apply(
        &mut self,
        screen: Screen,
        frame: &RgbImage,
        ocr_boxes: &[OcrBox],
        ocr_tap: Option<(i32, i32)>,
        ocr_reason: Option<&'static str>,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError> {
        let farm_target = self.farm_target();
        if self.unattended_farm {
            let stop = if crate::is_credential_or_captcha_screen(ocr_boxes)
                || crate::is_login_history_modal(ocr_boxes)
                || matches!(screen, Screen::Home | Screen::StoryMap | Screen::ChaldeaGate)
            {
                Some("farm_route_lost")
            } else if self.quests_completed >= farm_target
                && matches!(screen, Screen::Support | Screen::Formation | Screen::BattleSkill | Screen::BattleCommand)
            {
                Some("farm_unexpected_restart")
            } else {
                None
            };
            if let Some(reason) = stop {
                return Ok((reason.into(), None, Some(reason.into()), String::new()));
            }
        }
        if self.invalid_script {
            return Ok(("invalid_script".into(), None, Some("invalid_script".into()), String::new()));
        }
        let challenge = screen == Screen::Dialog && duel_challenge(ocr_boxes);
        if matches!(screen, Screen::Support | Screen::Formation | Screen::BattleSkill)
            || challenge || (screen == Screen::QuestDetail && self.streak >= 2)
        {
            self.ap_recovery.confirm_transition();
        }
        // Searching for an apple and waiting for its result can both look like
        // ApEmpty. Screen streaks also restart on overlays, so use the refill's own budget.
        if matches!(screen, Screen::Dialog | Screen::ApEmpty | Screen::QuestDetail) {
            if let Some((waited, limit)) = self.ap_recovery.observe_pending_modal() {
                return Ok((
                    "wait".into(),
                    None,
                    (waited > limit).then(|| "ap_unverified".into()),
                    format!("ap_pending waited={waited}/{limit} screen={screen:?}"),
                ));
            }
        }
        if screen == Screen::Unknown && self.ap_recovery.awaiting_result() {
            // Let the existing liveness guard handle black frames without blind taps.
            return Ok(("wait".into(), None, None, "ap_pending unknown".into()));
        }
        self.active_battle_hud_ocr = None;
        if matches!(
            screen,
            Screen::QuestDetail | Screen::Support | Screen::Formation
        ) {
            self.seen_setup = true;
        }
        if matches!(
            screen,
            Screen::BattleSkill | Screen::BattleCommand | Screen::Formation | Screen::Support
        ) {
            self.quest_counted_this_clear = false;
        }
        if matches!(screen, Screen::BattleSkill | Screen::BattleCommand)
            && !self.policy.allows_mid_fight()
            && !self.seen_setup
        {
            return Ok((
                "farm_not_at_start".into(),
                None,
                Some("farm_not_at_start".into()),
                String::new(),
            ));
        }

        // Capture `picked_support_id` before `remember(Screen::Result)` clears it.
        let cleared_support_id = if screen == Screen::Result {
            self.picked_support_id
        } else {
            None
        };
        self.remember(screen);

        if screen == Screen::QuestDetail && self.streak == 1 {
            // Reuse full-frame `ocr_boxes` scoped strictly to the top quest-card title band
            // instead of running a redundant misaligned `ocr_roi` over the background map.
            let title: String = ocr_boxes
                .iter()
                .filter(|b| {
                    let cx = 0.5 * (b.x0 + b.x1);
                    let cy = 0.5 * (b.y0 + b.y1);
                    (540.0..=1040.0).contains(&cx) && (120.0..=210.0).contains(&cy)
                })
                .map(|b| b.text.trim())
                .filter(|s| {
                    !s.is_empty()
                        && !matches!(
                            *s,
                            "上次执行"
                                | "无战斗"
                                | "主线关卡"
                                | "主线"
                                | "Main Quest"
                                | "消耗"
                                | "任务进行度"
                        )
                })
                .collect::<Vec<_>>()
                .join(" ");
            if !title.is_empty() {
                self.current_quest = title;
            }
        }

        if screen == Screen::BattleSkill && !self.turn_opened {
            if self.config.max_turns > 0 && self.battle_turn >= self.config.max_turns {
                warn!(
                    max_turns = self.config.max_turns,
                    "battle turn limit reached"
                );
                return Ok((
                    "turn_limit".into(),
                    None,
                    Some("turn_limit".into()),
                    String::new(),
                ));
            }
            // Advance cooldown counters by 1 turn whenever a subsequent turn begins.
            if self.battle_turn > 0 {
                self.tick_skill_cooldowns();
            }
            self.battle_turn += 1;
            self.refresh_field_servants(frame);
            // Sync per-account frontline & owned servant profiles (restore cached Formation stats
            // on mid-battle restarts that skipped `FORMATION`, or bind confirmed servant IDs).
            {
                let acct = self.story_progress.active_account().to_string();
                let mut roster_dirty = false;
                if self.formation_scans == 0 && self.battle_turn == 1 {
                    if self.roster.restore_last_frontline(
                        &acct,
                        self.field_servants,
                        &mut self.frontline_stats,
                    ) {
                        info!(
                            servants = ?self.field_servants,
                            front = %format!(
                                "[{}, {}, {}]",
                                self.frontline_stats[0].compact_label(),
                                self.frontline_stats[1].compact_label(),
                                self.frontline_stats[2].compact_label(),
                            ),
                            "restored_last_frontline"
                        );
                    }
                    if self.backline_servants.is_empty() {
                        if let Some(back_ids) = self.roster.restore_last_backline(
                            &acct,
                            self.field_servants,
                            &mut self.backline_stats,
                        ) {
                            for i in 0..3 {
                                let s = &self.backline_stats[i];
                                let sid = back_ids[i];
                                let occupied = sid > 0
                                    || s.level.is_some()
                                    || s.atk.is_some()
                                    || s.hp.is_some()
                                    || s.is_support;
                                let start_np = if occupied {
                                    s.ce_name
                                        .as_deref()
                                        .and_then(|name| fgo_battle::ce_passive_by_name(name, s.ce_mlb))
                                        .map_or(0, |e| e.start_np)
                                } else {
                                    0
                                };
                                self.backline_servants.push(sid);
                                self.backline_skill_cd.push([0; 3]);
                                self.backline_np.push(start_np);
                            }
                            info!(
                                back_ids = ?self.backline_servants,
                                back = %format!(
                                    "[{}, {}, {}]",
                                    self.backline_stats[0].compact_label(),
                                    self.backline_stats[1].compact_label(),
                                    self.backline_stats[2].compact_label(),
                                ),
                                "restored_last_backline"
                            );
                        }
                    }
                } else if self.formation_scans > 0 && self.battle_turn == 1 {
                    if self.roster.record_last_frontline(
                        &acct,
                        &self.frontline_stats,
                        self.picked_support_id,
                        self.field_servants,
                    ) {
                        roster_dirty = true;
                    }
                    let back_ids: [i32; 3] = std::array::from_fn(|i| {
                        self.backline_servants.get(i).copied().unwrap_or(0)
                    });
                    if self.roster.record_last_backline(
                        &acct,
                        &self.backline_stats,
                        back_ids,
                        self.picked_support_id,
                        self.field_servants,
                    ) {
                        roster_dirty = true;
                    }
                }
                for i in 0..3 {
                    let sid = self.field_servants[i];
                    if sid <= 0 || self.frontline_stats[i].is_support {
                        continue;
                    }
                    // Avoid mistaking an unknown friend support in slot 3 when starting mid-battle.
                    if self.formation_scans == 0 && i == 2 {
                        continue;
                    }
                    self.roster
                        .apply_servant_for(&acct, sid, &mut self.frontline_stats[i]);
                    if self.formation_scans > 0
                        && self
                            .roster
                            .record_servant_for(&acct, sid, &self.frontline_stats[i])
                    {
                        roster_dirty = true;
                    }
                }
                if roster_dirty {
                    if let Some(path) = &self.roster_path {
                        let _ = self.roster.save(path);
                    }
                }
            }
            self.turn_card_lock_slot = self.delayed_card_lock.take()
                .filter(|&(pos, sid)| self.field_servants[pos] == sid)
                .map(|(pos, _)| pos);
            self.sync_skill_states_from_frame(frame);

            let mut turn_hud = self.cached_battle_numeric_hud(frame, true);
            let (stage, stage_total) = turn_hud.stage_pair_or_default();
            let mut enemy_hp = turn_hud.enemy_hp_or_unknown();
            let is_fresh_wave = self.battle_turn == 1 || stage != self.last_turn_stage;
            if is_fresh_wave && !crate::quest_intel::is_cacheable_quest_key(&self.current_quest) {
                if let Some(matched_name) = self
                    .quest_intel
                    .identify_static_quest_by_wave(stage, stage_total, enemy_hp)
                {
                    info!(
                        stage,
                        stage_total,
                        quest = %matched_name,
                        "static_quest_identified"
                    );
                    self.current_quest = matched_name;
                }
            }
            let intel_key = self.active_quest_intel_key();
            if is_fresh_wave {
                if let Some(repaired) = self
                    .quest_intel
                    .repair_wave_start_hp(&intel_key, stage, stage_total, enemy_hp)
                {
                    info!(
                        stage,
                        quest = %intel_key,
                        raw_hp = ?enemy_hp,
                        repaired_hp = ?repaired,
                        "hp_ocr_repaired"
                    );
                    enemy_hp = repaired;
                    for i in 0..3 {
                        if repaired[i] > 0 {
                            turn_hud.enemy_hp[i] = Some(repaired[i]);
                        }
                    }
                    self.active_battle_hud_ocr = Some(turn_hud);
                }
            }
            let rt = self.frontline_runtime_stats();
            let active_mc = self.active_mystic_code();
            let (upcoming, upcoming_w) =
                self.upcoming_intel_validated(stage, stage_total, enemy_hp);
            let upcoming_rich =
                self.upcoming_wave_enemies_validated(stage, stage_total, enemy_hp);
            let enemy_class = self.active_enemy_class();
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
            .with_field(self.confirmed_field)
            .with_upcoming_wave_enemies(upcoming_rich)
            .with_fallback_np(self.last_known_np)
            .with_mystic_code(active_mc, self.master_skill_cd)
            .with_calibration(&self.calibration)
            .with_quest_intel(&self.quest_intel, intel_key.clone())
            .with_battle_turn(self.battle_turn)
            .with_enemy_class(enemy_class)
            .with_numeric_ocr_mode(self.config.numeric_ocr_mode)
            .with_numeric_hud(turn_hud);
            let observed_np = [
                vision.get_field_servant_np(0),
                vision.get_field_servant_np(1),
                vision.get_field_servant_np(2),
            ];
            self.policy.begin_turn(&vision, self.battle_turn);
            drop(vision);

            self.quest_intel
                .record_wave(&intel_key, stage, stage_total, enemy_hp);
            // Compare previous turn's predicted damage against observed HP delta / `总伤害` OCR,
            // and update online Adaptive MPC calibration before skill planning runs.
            if self.last_turn_pred_raw_dmg > 0 {
                let same_wave = stage == self.last_turn_stage;
                let before_sum: i32 = self.last_turn_enemy_hp.iter().filter(|&&h| h > 0).sum();
                let after_sum: i32 = enemy_hp.iter().filter(|&&h| h > 0).sum();
                let actual_eff = if same_wave {
                    (before_sum - after_sum).max(0)
                } else {
                    0
                };
                let pred_eff = self.last_turn_pred_eff_dmg;
                let mut report = format_damage_check(
                    self.last_turn_pred_raw_dmg,
                    pred_eff,
                    self.last_turn_enemy_hp,
                    Some((stage, enemy_hp)),
                    self.last_turn_stage,
                    self.last_turn_ocr_total_dmg,
                );
                self.update_calibration_from_last_turn(Some((stage, enemy_hp)), Some(observed_np));
                let cal_str = self.calibration.compact_summary(self.field_servants);
                if !cal_str.is_empty() {
                    report.push(' ');
                    report.push_str(&cal_str);
                }
                info!(turn = self.battle_turn.saturating_sub(1), report = %report, "dmg_check");
                let ocr_total = self.last_turn_ocr_total_dmg;
                self.pending_dmg_report = Some(report);
                self.last_turn_pred_raw_dmg = 0;
                self.last_turn_pred_eff_dmg = 0;
                self.last_turn_ocr_total_dmg = None;

                // In multi-reinforcement waves (e.g. "敌方单位 还剩4名"), wiping 3 enemies
                // immediately spawns 3 fresh full-HP enemies in the same wave, making
                // `before_sum - after_sum <= 0`. Treat a turn as dealing real damage whenever
                // animation OCR saw `总伤害` OR any enemy slot's HP shifted noticeably (replacements).
                let dealt_ocr_dmg = ocr_total.is_some_and(|d| d >= 500);
                let any_slot_hp_shifted = (0..3).any(|i| {
                    self.last_turn_enemy_hp[i] > 0
                        && enemy_hp[i] > 0
                        && (self.last_turn_enemy_hp[i] - enemy_hp[i]).abs() >= 1_000
                });
                if !same_wave || actual_eff > 0 || dealt_ocr_dmg || any_slot_hp_shifted {
                    self.zero_dmg_turns = 0;
                } else if before_sum > 0 && pred_eff >= 15_000 {
                    self.zero_dmg_turns += 1;
                    if self.zero_dmg_turns >= 2 {
                        let identified: Vec<i32> = self
                            .field_servants
                            .iter()
                            .copied()
                            .filter(|&id| id > 0)
                            .collect();
                        let all_good = !identified.is_empty()
                            && identified.iter().all(|&id| {
                                find_exact_profile(id)
                                    .is_some_and(|p| p.alignment == ALIGNMENT_GOOD)
                            });
                        if all_good {
                            let mut dirty = self.quest_intel.record_avoid_good(&intel_key);
                            dirty |= self.quest_intel.record_avoid_good(&self.current_quest);
                            if dirty {
                                if let Some(path) = &self.quest_intel_path {
                                    let _ = self.quest_intel.save(path);
                                }
                            }
                        }
                        warn!(
                            turns = self.zero_dmg_turns,
                            all_good,
                            servants = ?self.field_servants,
                            "consecutive zero damage detected; pausing for gimmick/alignment counter"
                        );
                        return Ok((
                            "zero_damage_gimmick".into(),
                            None,
                            Some("zero_damage_gimmick".into()),
                            format!(
                                "zero_dmg_turns={} avoid_good={all_good} servants={:?}",
                                self.zero_dmg_turns, self.field_servants
                            ),
                        ));
                    }
                }
            }
            if let Some(reason) = self.policy.take_stop() {
                return Ok((reason.clone(), None, Some(reason), String::new()));
            }
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.last_turn_np_slots.clear();
            self.pre_seal_cmd_cards.clear();
            self.post_skill_hud_wait_ticks = 0;
            self.turn_opened = true;
        }

        if self.config.dry_run {
            return Ok((
                format!("dry_{}", screen.as_str().to_lowercase()),
                None,
                None,
                ocr_reason.unwrap_or_default().to_string(),
            ));
        }

        if let Some(selection) = self.farm_selection.as_mut() {
            if !challenge && screen == Screen::Dialog && ocr_reason == Some("ocr_dialog_close_btn") {
                let action = selection.notice(ocr_boxes, ocr_tap, device)?;
                if action.1.is_some() {
                    self.quest_cool = TAP_COOLDOWN;
                }
                return Ok(action);
            }
            if let Some(action) = selection.wait_for_list(screen, self.streak) {
                return Ok(action);
            }
        }

        match screen {
            Screen::ApEmpty => {
                if self.config.refill_limit.is_some_and(|n| self.apples_used() >= n)
                    || (matches!(self.config.nav_mode, QuestNavMode::FreeFarm | QuestNavMode::GrandDuel)
                        && farm_target > 0
                        && self.quests_completed >= farm_target)
                {
                    return Ok(("ap_limit".into(), None, Some("ap_limit".into()), String::new()));
                }
                match self
                    .ap_recovery
                    .step_with_frame(frame, ocr_boxes, self.config.dry_run, device)
                {
                    OperationRoundResult::Success {
                        status,
                        tap,
                        detail,
                    } => Ok((status.into(), tap, None, detail)),
                    OperationRoundResult::Retry { tap, detail, .. } => {
                        Ok(("ap_recovery".into(), tap, None, detail))
                    }
                    OperationRoundResult::Wait { detail, .. } => {
                        Ok(("wait".into(), None, None, detail))
                    }
                    OperationRoundResult::Fail { reason } => {
                        let stop = if reason.starts_with("ap_unverified field=") {
                            "ap_unverified"
                        } else {
                            &reason
                        };
                        Ok(("ap_empty".into(), None, Some(stop.into()), reason))
                    }
                }
            }
            Screen::Network => {
                let pos = ocr_tap.unwrap_or((832, 560));
                device.tap(pos.0, pos.1)?;
                Ok((
                    "network_retry".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("network").into(),
                ))
            }
            Screen::Dialog => {
                if challenge && matches!(self.config.nav_mode, QuestNavMode::GrandDuel | QuestNavMode::FreeFarm) {
                    let expected = if self.config.nav_mode == QuestNavMode::FreeFarm {
                        duel_stage(&self.config.farm_quest_keyword).or(self.confirmed_duel_stage)
                    } else { self.requested_duel_stage };
                    let (stage, title) = crate::ocr_screen::read_duel_stage(frame, ocr_boxes);
                    if stage.is_none() || (expected.is_some() && expected != stage) {
                        return Ok(("duel_mismatch".into(), None, Some("duel_mismatch".into()),
                            format!("expected={expected:?} observed={title}")));
                    }
                    self.confirmed_duel_stage = stage;
                    self.confirmed_field = crate::cn_field::by_title(&title).map(|f| f.bonus);
                    self.quest_cool = TAP_COOLDOWN;
                }
                if matches!(self.state, FlowState::PostBattle(_))
                    && matches!(
                        ocr_reason,
                        Some(
                            "ocr_dialog_repeat"
                                | "ocr_dialog_reward"
                                | "ocr_dialog_daily_mission"
                                | "ocr_dialog_upgrade_reward"
                        )
                    )
                {
                    self.state = FlowState::PostBattle(PostBattlePhase::RepeatOrExit);
                }
                if ocr_reason == Some("ocr_dialog_box_full") {
                    let preview = summarize_ocr_boxes(ocr_boxes, 4);
                    return Ok((
                        "box_full".into(),
                        None,
                        Some("box_full".into()),
                        format!("ocr_dialog_box_full {preview}"),
                    ));
                }
                let repeat_active = self.config.nav_mode == QuestNavMode::FreeFarm
                    || (self.config.nav_mode == QuestNavMode::GrandDuel && farm_target > 0)
                    || (self.config.repeat_quest
                        && self.config.nav_mode == QuestNavMode::MainStory);
                if ocr_reason == Some("ocr_dialog_repeat") && repeat_active {
                    let capped_mode = matches!(
                        self.config.nav_mode,
                        QuestNavMode::FreeFarm | QuestNavMode::GrandDuel
                    );
                    if capped_mode && farm_target > 0 && self.quests_completed >= farm_target {
                        let close_tap = ocr_boxes
                            .iter()
                            .find(|b| {
                                let cx = 0.5 * (b.x0 + b.x1);
                                let cy = b.cy();
                                cx >= 180.0
                                    && cx <= 640.0
                                    && cy >= 420.0
                                    && cy <= 660.0
                                    && matches!(b.text.trim(), "关闭" | "否" | "取消")
                            })
                            .map(|b| {
                                (
                                    (0.5 * (b.x0 + b.x1)).round() as i32,
                                    (0.5 * (b.y0 + b.y1)).round() as i32,
                                )
                            })
                            .unwrap_or((428, 560));
                        if !self.config.dry_run {
                            device.tap(close_tap.0, close_tap.1)?;
                        }
                        return Ok((
                            "farm_runs_completed".into(),
                            Some(close_tap),
                            Some("farm_runs_completed".into()),
                            format!(
                                "runs={}/{}",
                                self.quests_completed, farm_target
                            ),
                        ));
                    }
                    let repeat_tap = ocr_boxes
                        .iter()
                        .find(|b| {
                            let cx = 0.5 * (b.x0 + b.x1);
                            let cy = b.cy();
                            cx >= 640.0
                                && cx <= 1100.0
                                && cy >= 420.0
                                && cy <= 660.0
                                && (b.text.contains("连续出击")
                                    || matches!(b.text.trim(), "是" | "确认" | "决定"))
                        })
                        .map(|b| {
                            (
                                (0.5 * (b.x0 + b.x1)).round() as i32,
                                (0.5 * (b.y0 + b.y1)).round() as i32,
                            )
                        })
                        .unwrap_or((852, 560));
                    if !self.config.dry_run {
                        device.before_sortie("repeat_quest")?;
                        device.tap(repeat_tap.0, repeat_tap.1)?;
                    }
                    let detail = if capped_mode {
                        let tag = if self.config.nav_mode == QuestNavMode::GrandDuel {
                            "grand_duel_repeat"
                        } else {
                            "free_farm_repeat"
                        };
                        format!("{tag} runs={}/{}", self.quests_completed, farm_target)
                    } else {
                        "ocr_dialog_repeat_continue".into()
                    };
                    return Ok(("repeat_quest".into(), Some(repeat_tap), None, detail));
                }
                if ocr_reason == Some("ocr_dialog_reward")
                    && self.config.nav_mode == QuestNavMode::MainStory
                    && self.streak == 1
                    && self.active_quest_is_main
                    && !self.phase_advanced_this_quest
                {
                    self.story_progress.advance_phase();
                    self.phase_advanced_this_quest = true;
                    self.active_quest_is_main = false;
                }
                let is_tutorial_spotlight = ocr_reason
                    .is_some_and(|r| r.starts_with("ocr_tutorial_spotlight_"));
                let mut resolved_tap = ocr_tap;
                let mut spots_len = 0usize;
                if is_tutorial_spotlight {
                    let labels = crate::ocr_screen::tutorial_label_centers(ocr_boxes);
                    let spots = fgo_detect::detect_tutorial_spotlights(frame, &labels);
                    spots_len = spots.len();
                    if !spots.is_empty() {
                        let pick = self.tutorial_tap_idx % spots.len();
                        resolved_tap = Some(spots[pick].tap);
                        self.tutorial_tap_idx = self.tutorial_tap_idx.wrapping_add(1);
                    }
                }
                if let Some(pos) = resolved_tap.or_else(|| self.detect.find_confirm(frame)) {
                    let reason_key = ocr_reason.unwrap_or("confirm");
                    let sig = if is_tutorial_spotlight && spots_len >= 2 {
                        (reason_key, Some((-1, spots_len as i32)))
                    } else if is_tutorial_spotlight {
                        // Coarsen coordinates to an 80px grid and ignore bobbing-arrow frame diff
                        // so a stalled animated spotlight still trips `dialog_stuck`.
                        (reason_key, Some((pos.0 / 80, pos.1 / 80)))
                    } else {
                        (reason_key, Some(pos))
                    };
                    let visual_unchanged = is_tutorial_spotlight
                        || self.dialog_prev_frame.as_ref().is_some_and(|prev| {
                            roi_mean_abs_diff(prev, frame, [180, 100, 1100, 660]) < 3.0
                        });
                    if self.last_dialog_sig == Some(sig) && visual_unchanged {
                        self.dialog_same_sig_streak = self.dialog_same_sig_streak.saturating_add(1);
                    } else {
                        self.dialog_same_sig_streak = 1;
                    }
                    self.last_dialog_sig = Some(sig);
                    self.dialog_prev_frame = Some(frame.clone());

                    let stuck_limit = if is_tutorial_spotlight {
                        12
                    } else {
                        DIALOG_STUCK_LIMIT
                    };
                    if self.dialog_same_sig_streak >= stuck_limit {
                        return Ok((
                            "dialog_stuck".into(),
                            None,
                            Some("dialog_stuck".into()),
                            format!(
                                "reason={} tap={pos:?} streak={} {}",
                                sig.0,
                                self.dialog_same_sig_streak,
                                summarize_ocr_boxes(ocr_boxes, 6)
                            ),
                        ));
                    }
                    if self.dialog_same_sig_streak == DIALOG_FRIEND_FALLBACK_AT
                        && ocr_boxes
                            .iter()
                            .any(|b| b.text.contains("好友申请") || b.text.contains("申请好友"))
                    {
                        if let Some(fb_pos) = ocr_boxes
                            .iter()
                            .find(|b| {
                                let cx = 0.5 * (b.x0 + b.x1);
                                let cy = b.cy();
                                cx >= 140.0
                                    && cx <= 620.0
                                    && cy >= 480.0
                                    && cy <= 690.0
                                    && (b.text.contains("结束") || b.text.contains("不申请"))
                            })
                            .map(|b| {
                                (
                                    (0.5 * (b.x0 + b.x1)).round() as i32,
                                    (0.5 * (b.y0 + b.y1)).round() as i32,
                                )
                            })
                        {
                            device.tap(fb_pos.0, fb_pos.1)?;
                            return Ok((
                                "dialog_fallback_decline_friend".into(),
                                Some(fb_pos),
                                None,
                                format!("from={} streak={}", sig.0, self.dialog_same_sig_streak),
                            ));
                        }
                    }
                    device.tap(pos.0, pos.1)?;
                    if ocr_reason == Some("ocr_dialog_np_unusable") {
                        if self.last_turn_np_slots.is_empty() {
                            self.turn_sealed_np = [true; 3];
                        } else {
                            for &slot in &self.last_turn_np_slots {
                                if slot < 3 {
                                    self.turn_sealed_np[slot] = true;
                                }
                            }
                        }
                        self.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
                        return Ok((
                            "dismiss_np_unusable".into(),
                            Some(pos),
                            None,
                            format!(
                                "sealed={:?} pre_cards={:?}",
                                self.turn_sealed_np, self.pre_seal_cmd_cards
                            ),
                        ));
                    }
                    if ocr_reason == Some("ocr_dialog_close_btn")
                        && matches!(self.state, FlowState::SelectingSupport)
                    {
                        self.state = FlowState::Init;
                    }
                    let reason = ocr_reason.unwrap_or_default();
                    let detail = if reason == "ocr_dialog_close_btn" {
                        let preview = summarize_ocr_boxes(ocr_boxes, 3);
                        if preview.is_empty() {
                            reason.to_string()
                        } else {
                            format!("{reason} {preview}")
                        }
                    } else {
                        reason.to_string()
                    };
                    Ok(("confirm".into(), Some(pos), None, detail))
                } else {
                    Ok(("confirm_miss".into(), None, None, String::new()))
                }
            }
            Screen::Banner => {
                let pos = ocr_tap.unwrap_or((1245, 34));
                device.tap(pos.0, pos.1)?;
                Ok((
                    "close_banner".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("ocr_banner").into(),
                ))
            }
            Screen::FriendRequest => {
                const FRIEND_REQUEST_STUCK_LIMIT: u32 = 20;
                if self.streak >= FRIEND_REQUEST_STUCK_LIMIT {
                    return Ok((
                        "friend_request_stuck".into(),
                        None,
                        Some("friend_request_stuck".into()),
                        summarize_ocr_boxes(ocr_boxes, 8),
                    ));
                }
                if self.friend_cool > 0 {
                    self.friend_cool -= 1;
                    return Ok(("wait".into(), None, None, "friend_request_cooldown".into()));
                }
                // If declining repeatedly fails to dismiss the screen (streak >= 6), alternate
                // probing the centered notice `关闭` button (640, 560) to escape translucent
                // foreground modals (e.g. friend-list full) that OCR bleed-through can obscure.
                if self.streak >= 6 && self.streak % 2 == 0 {
                    let close_pos = (640, 560);
                    self.friend_cool = 2;
                    device.tap(close_pos.0, close_pos.1)?;
                    return Ok((
                        "friend_request_probe_close".into(),
                        Some(close_pos),
                        None,
                        format!("streak={}", self.streak),
                    ));
                }
                let pos = ocr_tap.unwrap_or((330, 610));
                self.friend_cool = 2;
                device.tap(pos.0, pos.1)?;
                Ok((
                    "decline_friend".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("ocr_friend_request").into(),
                ))
            }
            Screen::EmptySpot => {
                // Guard against cancelling a just-tapped `QuestDetail` card: right after `decide`
                // taps a quest card (`quest_cool > 0`), the right card slides out before `Support`
                // / `Dialog` / `Story` fades in while top-left `关闭` is still visible for 1–2 ticks.
                if self.quest_cool > 0 {
                    self.quest_cool -= 1;
                    let preview = summarize_ocr_boxes(ocr_boxes, 8);
                    let detail = if preview.is_empty() {
                        format!("post_quest_tap_wait cool={}", self.quest_cool)
                    } else {
                        format!("post_quest_tap_wait cool={} {preview}", self.quest_cool)
                    };
                    return Ok(("wait".into(), None, None, detail));
                }
                self.phase_advanced_this_quest = false;
                self.active_quest_is_main = false;
                let is_chaldea_list_done = self.config.nav_mode == QuestNavMode::ChaldeaGate
                    && matches!(
                        ocr_reason,
                        Some("ocr_interlude_list_done" | "ocr_rankup_list_done")
                    );
                if is_chaldea_list_done && self.empty_spot_cool == 0 {
                    let sig = if ocr_reason == Some("ocr_interlude_list_done") {
                        1u64
                    } else {
                        2u64
                    };
                    if let SettleStatus::Waiting { mad, wait_ticks } =
                        self.empty_spot_settle.observe(frame, sig)
                    {
                        return Ok((
                            "wait".into(),
                            None,
                            None,
                            format!("empty_spot_settle_wait(t={wait_ticks} mad={mad:.1})"),
                        ));
                    }
                }
                if self.empty_spot_cool > 0 {
                    self.empty_spot_cool -= 1;
                    return Ok(("wait".into(), None, None, "empty_spot_cooldown".into()));
                }
                if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                    if ocr_reason == Some("ocr_interlude_list_done") {
                        self.chaldea_interlude_done = true;
                    } else if ocr_reason == Some("ocr_rankup_list_done") {
                        self.chaldea_rankup_done = true;
                    }
                }
                let blacklisted = if self.config.nav_mode == QuestNavMode::MainStory {
                    if let Some(spot) = self.last_progress_spot.take() {
                        if self.last_map_node_name.as_deref() == Some(spot.as_str()) {
                            self.last_map_node_name = None;
                        }
                        self.empty_progress_spots.insert(spot.clone());
                        Some(spot)
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.empty_spot_cool = 2;
                let pos = ocr_tap.unwrap_or((95, 42));
                device.tap(pos.0, pos.1)?;
                let reason = ocr_reason.unwrap_or("ocr_empty_spot_close");
                let preview = summarize_ocr_boxes(ocr_boxes, 6);
                let mut detail = match blacklisted {
                    Some(spot) => format!("{reason} blacklisted={spot}"),
                    None => reason.into(),
                };
                if !preview.is_empty() {
                    detail.push(' ');
                    detail.push_str(&preview);
                }
                Ok(("close_empty_spot".into(), Some(pos), None, detail))
            }
            Screen::Loading => Ok((
                "loading_wait".into(),
                None,
                None,
                format!(
                    "{} streak={}/{}",
                    ocr_reason.unwrap_or("ocr_loading"),
                    self.loading_streak,
                    LOADING_STOP_LIMIT
                ),
            )),
            Screen::Movie => {
                let (has_sub, step_mad, win_mad, static_s, total_s) = self
                    .last_liveness
                    .as_ref()
                    .map(|r| {
                        (
                            r.has_bottom_subtitle,
                            r.step_mad,
                            r.window_mad,
                            r.static_streak,
                            r.total_streak,
                        )
                    })
                    .unwrap_or((false, 0.0, 0.0, 0, self.streak));
                let diag = format!(
                    "cutscene sub={has_sub} mad={step_mad:.1}/{win_mad:.1} static={static_s} active={total_s}/{MAX_ACTIVE_CUTSCENE_TICKS}"
                );
                // For subtitle-less pure video PVs, periodically tap center once to reveal any
                // hidden top-right `跳过`/`SKIP` button; for live-subtitled cutscenes, wait calmly.
                if !has_sub && self.streak >= 8 && (self.streak - 8) % 12 == 0 {
                    let pos = (640, 360);
                    device.tap(pos.0, pos.1)?;
                    Ok(("movie_probe_skip".into(), Some(pos), None, diag))
                } else {
                    Ok(("movie_wait".into(), None, None, diag))
                }
            }
            Screen::Story => {
                let is_choice = ocr_reason == Some("ocr_story_choice");
                let pos = if is_choice {
                    ocr_tap.unwrap_or((640, 216))
                } else if self.streak >= STORY_SWITCH_AFTER {
                    if self.streak % 2 == 0 {
                        (640, 360)
                    } else {
                        STORY_NUDGE
                    }
                } else {
                    ocr_tap
                        .or_else(|| self.detect.find_skip(frame))
                        .unwrap_or((1200, 42))
                };
                device.tap(pos.0, pos.1)?;
                let name = if is_choice || self.streak >= STORY_SWITCH_AFTER {
                    "story_choice"
                } else {
                    "skip"
                };
                Ok((
                    name.into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or_default().into(),
                ))
            }
            Screen::Unknown => {
                if matches!(self.state, FlowState::InBattle(BattlePhase::Animating)) {
                    if let Some(tot) = parse_total_damage_from_ocr(ocr_boxes) {
                        let prev = self.last_turn_ocr_total_dmg.unwrap_or(0);
                        self.last_turn_ocr_total_dmg = Some(prev.max(tot));
                    }
                    if self.last_turn_np_slots.len() == 1 {
                        let slot = self.last_turn_np_slots[0];
                        let sid = self.field_servants.get(slot).copied().unwrap_or(0);
                        let is_owned = sid > 0
                            && !self.frontline_stats[slot].is_support
                            && (self.formation_scans > 0 || slot < 2);
                        if is_owned {
                            if let Some(np_lv) = ocr_boxes
                                .iter()
                                .find_map(|b| parse_np_banner_level(&b.text))
                            {
                                let acct = self.story_progress.active_account().to_string();
                                self.frontline_stats[slot].np_level = Some(np_lv);
                                if self.roster.record_np_level_for(&acct, sid, np_lv) {
                                    if let Some(path) = &self.roster_path {
                                        let _ = self.roster.save(path);
                                    }
                                }
                            }
                        }
                    }
                    let has_status_modal = ocr_boxes.iter().any(|b| {
                        b.text.contains("状态数值")
                            || b.text.contains("状态变化")
                            || b.text.contains("宝具详细")
                    });
                    if has_status_modal {
                        let pos = if (self.streak / 4) % 2 == 0 {
                            (1090, 80)
                        } else {
                            (40, 360)
                        };
                        device.tap(pos.0, pos.1)?;
                        return Ok((
                            "close_status_modal".into(),
                            Some(pos),
                            None,
                            format!("modal=状态详情 tap={pos:?}"),
                        ));
                    }
                    // Escape hatch: if the game is still sitting on `BattleCommand` >= 8 ticks
                    // after `select_card` (e.g. a sealed NP popup was dismissed or a tap was
                    // dropped), tap `◀ 返回` to clear all selected cards and re-enter via `ATTACK`
                    // rather than guessing partial `行动一`/`行动二` selections from noisy OCR.
                    if self.streak >= 8
                        && !ocr_boxes.is_empty()
                        && has_command_back_button(ocr_boxes)
                        && fgo_detect::cardstrip::has_command_cards(frame)
                    {
                        for &slot in &self.last_turn_np_slots {
                            if slot < 3 {
                                self.turn_sealed_np[slot] = true;
                            }
                        }
                        let sealed = self::battle_exec::detect_sealed_np_slots(ocr_boxes);
                        for i in 0..3 {
                            if sealed[i] {
                                self.turn_sealed_np[i] = true;
                            }
                        }
                        self.last_turn_np_slots.clear();
                        self.pre_seal_cmd_cards.clear();
                        self.turn_opened = true;
                        self.skills_done = false;
                        self.skills_planned = true;
                        self.pending_skills.clear();
                        self.peek_attempted_this_turn = true;
                        self.state = FlowState::InBattle(BattlePhase::SkillPlanning);
                        let pos = self::battle_exec::COMMAND_BACK_POS;
                        device.tap(pos.0, pos.1)?;
                        return Ok((
                            "recover_battle_command".into(),
                            Some(pos),
                            None,
                            format!("tap_back={pos:?} sealed={:?}", self.turn_sealed_np),
                        ));
                    }
                    return Ok(("wait".into(), None, None, String::new()));
                }
                // Closed-loop retry for `peek_cards_back`: if the `(1150, 658)` Back tap was
                // swallowed during the command-card flyout animation, `SkillPlanning` lands on
                // `UNKNOWN` while the 5 command cards remain on screen. Re-tap `◀返回` until
                // `BattleSkill` returns.
                if matches!(self.state, FlowState::InBattle(BattlePhase::SkillPlanning))
                    && self.streak >= 2
                    && self.streak % 2 == 0
                    && fgo_detect::cardstrip::has_command_cards(frame)
                    && (has_command_back_button(ocr_boxes) || self.peeked_hand.is_some())
                {
                    let pos = (1150, 658);
                    device.tap(pos.0, pos.1)?;
                    return Ok((
                        "peek_cards_back_retry".into(),
                        Some(pos),
                        None,
                        format!("streak={} still_on_battle_command", self.streak),
                    ));
                }
                if self.battle_turn > 0
                    && (self.streak <= 3 || self.streak == 6 || self.streak == 10)
                {
                    if let Some(action) = self.try_resolve_skill_modal(frame, device)? {
                        return Ok(action);
                    }
                }
                if self.streak < UNKNOWN_CLOSE_AFTER
                    || (self.streak - UNKNOWN_CLOSE_AFTER) % UNKNOWN_CLOSE_COOLDOWN != 0
                {
                    return Ok(("wait".into(), None, None, String::new()));
                }
                if !is_loading_or_battle_transition(ocr_boxes) {
                    // Check the exact geometric diamond `×` badge BEFORE loose RGB close templates
                    // so parchment tutorial banners never false-match blank text (e.g. `(989, 577)`).
                    if let Some(pos) = self.detect.find_banner_close(frame) {
                        device.tap(pos.0, pos.1)?;
                        return Ok((
                            "unknown_close".into(),
                            Some(pos),
                            None,
                            "banner_close_x".into(),
                        ));
                    }
                }
                if let Some(pos) = self.detect.find_close(frame, Some(UNKNOWN_CLOSE_THRESHOLD)) {
                    device.tap(pos.0, pos.1)?;
                    Ok(("unknown_close".into(), Some(pos), None, String::new()))
                } else if let Some(pos) = find_servant_detail_close_tap(ocr_boxes) {
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "unknown_close".into(),
                        Some(pos),
                        None,
                        "servant_detail_close".into(),
                    ))
                } else {
                    Ok(("unknown_close_miss".into(), None, None, String::new()))
                }
            }
            Screen::Home => {
                // Fade-in debounce: wait 1 tick when first landing on HOME so chapter list
                // animations settle before tapping (prevents swallowed streak=1 taps).
                if self.streak == 1 {
                    return Ok(("wait".into(), None, None, "home_fadein_wait".into()));
                }

                // Short-circuit cooldown / scroll settle BEFORE running any extra ROI OCR!
                if self.home_cool > 0 {
                    self.home_cool -= 1;
                    let was_settling = self.home_scroll_settling;
                    if self.home_cool == 0 {
                        self.home_scroll_settling = false;
                    }
                    let detail = if was_settling {
                        "home_scroll_settle".into()
                    } else {
                        String::new()
                    };
                    return Ok(("wait".into(), None, None, detail));
                }
                self.home_scroll_settling = false;

                // Guard: close bottom menu drawer if accidentally opened.
                if let Some(pos) = find_home_menu_close_in_ocr(ocr_boxes) {
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    return Ok((
                        "close_home_menu".into(),
                        Some(pos),
                        None,
                        "ocr_home_menu_close".into(),
                    ));
                }

                // Exhaustive mode-driven Home routing: non-MainStory modes must NEVER fall
                // through to `MainStory` (`tmpl_chapter_next` / story progress).
                match self.config.nav_mode {
                    QuestNavMode::ChaldeaGate | QuestNavMode::GrandDuel => {
                        let (action_name, reason_tag, finder, dir_fn, default_dir): (
                            &str,
                            &str,
                            fn(&[OcrBox]) -> Option<(i32, i32)>,
                            fn(&[OcrBox]) -> Option<bool>,
                            ScrollDir,
                        ) = if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                            (
                                "open_chaldea_gate",
                                "ocr_chaldea_gate",
                                find_chaldea_gate_in_home_ocr,
                                home_scroll_prefers_up_for_chaldea_gate,
                                ScrollDir::Up,
                            )
                        } else {
                            (
                                "open_grand_duel",
                                "ocr_grand_duel_banner",
                                find_grand_duel_in_home_ocr,
                                home_scroll_prefers_up_for_grand_duel,
                                ScrollDir::Down,
                            )
                        };
                        let mut target_pos = finder(ocr_boxes);
                        let mut roi_boxes: Vec<OcrBox> = Vec::new();
                        if target_pos.is_none() {
                            let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                            roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                            target_pos = finder(&roi_boxes);
                            if target_pos.is_none() {
                                let roi_2x = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                                target_pos = finder(&roi_2x);
                                if roi_boxes.is_empty() {
                                    roi_boxes = roi_2x;
                                }
                            }
                        }
                        if let Some(pos) = target_pos {
                            self.home_scroll.reset();
                            self.home_cool = TAP_COOLDOWN;
                            device.tap(pos.0, pos.1)?;
                            return Ok((
                                action_name.into(),
                                Some(pos),
                                None,
                                reason_tag.into(),
                            ));
                        } else if self.streak < 2 {
                            return Ok(("wait".into(), None, None, String::new()));
                        } else if self.streak < HOME_STUCK_AFTER {
                            let ref_boxes = if !roi_boxes.is_empty() {
                                &roi_boxes
                            } else {
                                ocr_boxes
                            };
                            let dir_hint = dir_fn(ref_boxes)
                                .map(|up| if up { ScrollDir::Up } else { ScrollDir::Down });
                            match self.home_scroll.next_action(
                                frame,
                                ref_boxes,
                                dir_hint,
                                default_dir,
                            ) {
                                ScrollDecision::Swipe {
                                    dir,
                                    from,
                                    to,
                                    duration_ms,
                                    step,
                                    max_steps,
                                    flipped_at_edge,
                                } => {
                                    device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                                    self.home_scrolls = step;
                                    self.home_cool = 1;
                                    self.home_scroll_settling = true;
                                    let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                                    return Ok((
                                        "home_scroll".into(),
                                        None,
                                        None,
                                        format!(
                                            "{reason_tag} dir={} scroll={step}/{max_steps}{edge_tag}",
                                            dir.as_str()
                                        ),
                                    ));
                                }
                                ScrollDecision::Exhausted { .. } => {
                                    let preview = summarize_ocr_boxes(ref_boxes, 12);
                                    return Ok((
                                        "home_stuck".into(),
                                        None,
                                        Some("home_stuck".into()),
                                        preview,
                                    ));
                                }
                            }
                        } else {
                            let preview = summarize_ocr_boxes(ocr_boxes, 12);
                            return Ok((
                                "home_stuck".into(),
                                None,
                                Some("home_stuck".into()),
                                preview,
                            ));
                        }
                    }
                    QuestNavMode::FreeFarm => {
                        let preview = summarize_ocr_boxes(ocr_boxes, 12);
                        return Ok((
                            "home_farm_requires_route".into(),
                            None,
                            Some("home_farm_requires_route".into()),
                            preview,
                        ));
                    }
                    QuestNavMode::MainStory => {}
                }

                // Lookup target in right-side chapter list: full-frame OCR first, then focused
                // chapter-list ROI OCR (1x, then 2x upscale for stylized yellow `下一个` badges).
                let mut chapter_next = find_chapter_next_in_ocr(ocr_boxes);
                let mut chapter_named = self
                    .story_progress
                    .find_target_chapter_in_home_ocr(ocr_boxes);
                let mut roi_boxes: Vec<OcrBox> = Vec::new();
                if chapter_next.is_none() && chapter_named.is_none() {
                    let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                    roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                    chapter_next = find_chapter_next_in_ocr(&roi_boxes);
                    chapter_named = self
                        .story_progress
                        .find_target_chapter_in_home_ocr(&roi_boxes);
                    if chapter_next.is_none() && chapter_named.is_none() {
                        let roi_2x = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                        chapter_next = find_chapter_next_in_ocr(&roi_2x);
                        chapter_named =
                            self.story_progress.find_target_chapter_in_home_ocr(&roi_2x);
                        if roi_boxes.is_empty() {
                            roi_boxes = roi_2x;
                        }
                    }
                }

                let chapter_banner_tap = |badge_x: i32, badge_y: i32| {
                    let tx = if badge_x >= 960 {
                        (badge_x - CHAPTER_TAP_DX).max(720)
                    } else {
                        (badge_x + CHAPTER_TAP_DX).min(1180)
                    };
                    let ty = (badge_y + CHAPTER_TAP_DY).min(LOGIC_HEIGHT as i32 - 1);
                    (tx, ty)
                };

                if let Some((x, y)) = chapter_next {
                    self.home_scroll.reset();
                    self.home_cool = TAP_COOLDOWN;
                    let (tx, ty) = chapter_banner_tap(x, y);
                    device.tap(tx, ty)?;
                    Ok((
                        "open_chapter".into(),
                        Some((tx, ty)),
                        None,
                        format!("ocr_chapter_next=({x},{y})"),
                    ))
                } else if let Some((pos, label)) = chapter_named {
                    self.home_scroll.reset();
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "open_chapter".into(),
                        Some(pos),
                        None,
                        format!("ocr_chapter_name={label}"),
                    ))
                } else if let Some((x, y)) = self
                    .detect
                    .find_chapter_next(frame)
                    .or_else(|| self.detect.find_chapter_next_tip(frame))
                {
                    self.home_scroll.reset();
                    self.home_cool = TAP_COOLDOWN;
                    let (tx, ty) = chapter_banner_tap(x, y);
                    device.tap(tx, ty)?;
                    Ok((
                        "open_chapter".into(),
                        Some((tx, ty)),
                        None,
                        format!("tmpl_chapter_next=({x},{y})"),
                    ))
                } else if self.streak < 2 {
                    Ok(("wait".into(), None, None, String::new()))
                } else if self.home_scrolls == 0 && find_latest_record_in_ocr(ocr_boxes).is_some() {
                    let pos = find_latest_record_in_ocr(ocr_boxes).unwrap();
                    self.home_scrolls += 1;
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "home_latest_record".into(),
                        Some(pos),
                        None,
                        "ocr_latest_record".into(),
                    ))
                } else if self.streak < HOME_STUCK_AFTER {
                    let ref_boxes = if !roi_boxes.is_empty() {
                        &roi_boxes
                    } else {
                        ocr_boxes
                    };
                    let dir_hint = self
                        .story_progress
                        .home_scroll_prefers_up(ref_boxes)
                        .map(|up| if up { ScrollDir::Up } else { ScrollDir::Down });
                    match self
                        .home_scroll
                        .next_action(frame, ref_boxes, dir_hint, ScrollDir::Down)
                    {
                        ScrollDecision::Swipe {
                            dir,
                            from,
                            to,
                            duration_ms,
                            step,
                            max_steps,
                            flipped_at_edge,
                        } => {
                            device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                            self.home_scrolls = step;
                            self.home_cool = 1;
                            self.home_scroll_settling = true;
                            let hint_tag = match dir_hint {
                                Some(ScrollDir::Up) => " hint=up",
                                Some(ScrollDir::Down) => " hint=down",
                                None => "",
                            };
                            let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                            Ok((
                                "home_scroll".into(),
                                None,
                                None,
                                format!(
                                    "dir={} scroll={step}/{max_steps}{hint_tag}{edge_tag}",
                                    dir.as_str()
                                ),
                            ))
                        }
                        ScrollDecision::Exhausted { .. } => {
                            let ref_for_fallback = if !roi_boxes.is_empty() {
                                &roi_boxes
                            } else {
                                ocr_boxes
                            };
                            if !self.home_uncompleted_fallback_used {
                                if let Some((pos, label)) =
                                    find_uncompleted_main_chapter_in_home_ocr(ref_for_fallback)
                                        .or_else(|| {
                                            find_uncompleted_main_chapter_in_home_ocr(ocr_boxes)
                                        })
                                {
                                    self.home_uncompleted_fallback_used = true;
                                    self.home_scroll.reset();
                                    self.home_cool = TAP_COOLDOWN;
                                    device.tap(pos.0, pos.1)?;
                                    return Ok((
                                        "open_chapter".into(),
                                        Some(pos),
                                        None,
                                        format!("ocr_chapter_uncompleted={label}"),
                                    ));
                                }
                            }
                            let right_boxes: Vec<OcrBox> = if !roi_boxes.is_empty() {
                                roi_boxes
                            } else {
                                ocr_boxes
                                    .iter()
                                    .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0)
                                    .cloned()
                                    .collect()
                            };
                            let preview = if right_boxes.is_empty() {
                                summarize_ocr_boxes(ocr_boxes, 12)
                            } else {
                                summarize_ocr_boxes(&right_boxes, 16)
                            };
                            Ok((
                                "home_stuck".into(),
                                None,
                                Some("home_stuck".into()),
                                preview,
                            ))
                        }
                    }
                } else {
                    let right_boxes: Vec<OcrBox> = if !roi_boxes.is_empty() {
                        roi_boxes
                    } else {
                        ocr_boxes
                            .iter()
                            .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0)
                            .cloned()
                            .collect()
                    };
                    let preview = if right_boxes.is_empty() {
                        summarize_ocr_boxes(ocr_boxes, 12)
                    } else {
                        summarize_ocr_boxes(&right_boxes, 16)
                    };
                    Ok((
                        "home_stuck".into(),
                        None,
                        Some("home_stuck".into()),
                        preview,
                    ))
                }
            }
            Screen::ChaldeaGate => {
                if self.streak == 1 {
                    return Ok(("wait".into(), None, None, "chaldea_gate_fadein_wait".into()));
                }
                let want_rankup = if self.config.chaldea_gate_scope.includes_rank_up()
                    && !self.chaldea_rankup_done
                {
                    Some(true)
                } else if self.config.chaldea_gate_scope.includes_interlude()
                    && !self.chaldea_interlude_done
                {
                    Some(false)
                } else {
                    None
                };
                let Some(want_rankup) = want_rankup else {
                    return Ok((
                        "chaldea_gate_done".into(),
                        None,
                        Some("chaldea_gate_done".into()),
                        format!(
                            "scope={} cleared_quests={}",
                            self.config.chaldea_gate_scope.label(),
                            self.quests_completed
                        ),
                    ));
                };
                // Short-circuit cooldown / post-swipe settle BEFORE paying for extra 1x/2x ROI OCR!
                if self.chaldea_cool > 0 {
                    self.chaldea_cool -= 1;
                    let was_settling = self.chaldea_scroll_settling;
                    if self.chaldea_cool == 0 {
                        self.chaldea_scroll_settling = false;
                    }
                    let detail = if was_settling {
                        "chaldea_scroll_settle".into()
                    } else {
                        String::new()
                    };
                    return Ok(("wait".into(), None, None, detail));
                }
                self.chaldea_scroll_settling = false;

                let target_label = if want_rankup {
                    "强化任务"
                } else {
                    "幕间物语"
                };
                let mut banner_pos = find_chaldea_category_banner(ocr_boxes, want_rankup);
                let mut roi_boxes: Vec<OcrBox> = Vec::new();
                if banner_pos.is_none() {
                    let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                    roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                    banner_pos = find_chaldea_category_banner(&roi_boxes, want_rankup);
                    if banner_pos.is_none() {
                        let roi_2x = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                        banner_pos = find_chaldea_category_banner(&roi_2x, want_rankup);
                        if roi_boxes.is_empty() {
                            roi_boxes = roi_2x;
                        }
                    }
                }
                if let Some(pos) = banner_pos {
                    self.chaldea_scroll.reset();
                    self.chaldea_scrolls = 0;
                    self.chaldea_cool = TAP_COOLDOWN;
                    self.empty_spot_settle.seed_transition(frame);
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "open_chaldea_category".into(),
                        Some(pos),
                        None,
                        format!("target={target_label}"),
                    ))
                } else {
                    let ref_boxes = if !roi_boxes.is_empty() {
                        &roi_boxes
                    } else {
                        ocr_boxes
                    };
                    let dir_hint = chaldea_gate_scroll_prefers_up(ref_boxes, want_rankup)
                        .map(|up| if up { ScrollDir::Up } else { ScrollDir::Down });
                    match self.chaldea_scroll.next_action(
                        frame,
                        ref_boxes,
                        dir_hint,
                        ScrollDir::Down,
                    ) {
                        ScrollDecision::Swipe {
                            dir,
                            from,
                            to,
                            duration_ms,
                            step,
                            max_steps,
                            flipped_at_edge,
                        } => {
                            device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                            self.chaldea_scrolls = step;
                            self.chaldea_cool = 1;
                            self.chaldea_scroll_settling = true;
                            let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                            Ok((
                                "chaldea_scroll".into(),
                                None,
                                None,
                                format!(
                                    "target={target_label} dir={} scroll={step}/{max_steps}{edge_tag}",
                                    dir.as_str()
                                ),
                            ))
                        }
                        ScrollDecision::Exhausted { .. } => {
                            if want_rankup {
                                self.chaldea_rankup_done = true;
                            } else {
                                self.chaldea_interlude_done = true;
                            }
                            self.chaldea_scroll.reset();
                            self.chaldea_scrolls = 0;
                            Ok((
                                "skip_missing_chaldea_category".into(),
                                None,
                                None,
                                format!("missing={target_label}"),
                            ))
                        }
                    }
                }
            }
            Screen::StoryMap => {
                self.phase_advanced_this_quest = false;
                if matches!(
                    self.config.nav_mode,
                    QuestNavMode::ChaldeaGate | QuestNavMode::GrandDuel | QuestNavMode::FreeFarm
                ) {
                    if self.streak == 1 {
                        return Ok(("wait".into(), None, None, "map_fadein_wait".into()));
                    }
                    if self.map_cool > 0 {
                        self.map_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.map_cool = TAP_COOLDOWN;
                    if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                        if let Some(pos) = find_goto_interlude_button(ocr_boxes) {
                            device.tap(pos.0, pos.1)?;
                            return Ok((
                                "chaldea_map_goto_interlude".into(),
                                Some(pos),
                                None,
                                "goto=前往幕间物语".into(),
                            ));
                        }
                    }
                    let pos = ocr_tap
                        .or_else(|| find_map_exit_in_ocr(ocr_boxes))
                        .unwrap_or(MAP_EXIT_FALLBACK);
                    device.tap(pos.0, pos.1)?;
                    let action = if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                        "chaldea_map_exit"
                    } else {
                        "map_exit_to_home"
                    };
                    return Ok((
                        action.into(),
                        Some(pos),
                        None,
                        format!("exit={pos:?}"),
                    ));
                }
                self.story_progress.sync_from_map_ocr(ocr_boxes);
                if self.streak == 1 {
                    return Ok(("wait".into(), None, None, "map_fadein_wait".into()));
                }

                let solomon_map = is_solomon_raid_map(ocr_boxes);
                let solomon_min_x: u32 = if solomon_map { 235 } else { 0 };
                let mut upscaled_map_boxes: Vec<OcrBox> = Vec::new();
                let mut anchor = find_next_arrow_in_ocr_filtered(ocr_boxes, solomon_map)
                    .or_else(|| self.detect.find_next_node_min_x(frame, solomon_min_x))
                    .or_else(|| {
                        if self.streak >= 3 {
                            self.detect.find_next_node_tip_min_x(frame, solomon_min_x)
                        } else {
                            None
                        }
                    });
                if anchor.is_none() && self.streak >= 2 {
                    let (fw, fh) = frame.dimensions();
                    let rx0 = (if solomon_map { 235u32 } else { 80u32 }).min(fw);
                    let rx1 = 1240u32.min(fw);
                    let ry0 = 70u32.min(fh);
                    let ry1 = 540u32.min(fh);
                    if rx1 > rx0 + 16 && ry1 > ry0 + 16 {
                        upscaled_map_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                        anchor = find_next_arrow_in_ocr_filtered(&upscaled_map_boxes, solomon_map);
                    }
                }

                if let Some((ax, ay)) = anchor {
                    if self.map_cool > 0 {
                        self.map_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.map_cool = TAP_COOLDOWN;
                    let (fw, fh) = frame.dimensions();
                    let rx0 = (ax - 110).max(0) as u32;
                    let rx1 = ((ax + 110) as u32).min(fw);
                    let ry0 = (ay + 55).max(0) as u32;
                    let ry1 = ((ay + 355) as u32).min(fh);
                    let local_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);

                    let (tap_pos, detail) = if let Some((mut pos, node_name)) =
                        pick_map_node_from_boxes((ax, ay), &local_boxes)
                    {
                        let retry_delta = match self.map_tap_attempts % 3 {
                            1 => -15,
                            2 => 15,
                            _ => 0,
                        };
                        pos.1 = (pos.1 + retry_delta).clamp(ay + 70, LOGIC_HEIGHT as i32 - 1);
                        self.story_progress.sync_from_map_node_name(&node_name);
                        self.last_map_node_name = Some(node_name.clone());
                        self.last_progress_spot = Some(node_name.clone());
                        (pos, format!("arrow=({ax},{ay}) node={node_name}"))
                    } else {
                        let dy = MAP_FALLBACK_DYS
                            [(self.map_tap_attempts as usize) % MAP_FALLBACK_DYS.len()];
                        let ty = if ay >= 520 {
                            ay
                        } else {
                            (ay + dy).min(LOGIC_HEIGHT as i32 - 1)
                        };
                        ((ax, ty), format!("arrow=({ax},{ay}) fallback_dy={dy}"))
                    };
                    self.active_quest_is_main = true;
                    self.map_recenter_attempts = 0;
                    self.map_pan_steps = 0;
                    self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                    device.tap(tap_pos.0, tap_pos.1)?;
                    Ok(("tap_next".into(), Some(tap_pos), None, detail))
                } else if self.streak >= 3 {
                    let mut combined_boxes: Vec<OcrBox> =
                        Vec::with_capacity(ocr_boxes.len() + upscaled_map_boxes.len());
                    combined_boxes.extend_from_slice(ocr_boxes);
                    combined_boxes.extend_from_slice(&upscaled_map_boxes);

                    let allow_progress_spot = !(solomon_map && self.map_tap_attempts >= 2);
                    let tier3_spot = if allow_progress_spot {
                        self.story_progress
                            .find_target_spot_in_map_ocr(&combined_boxes)
                            .filter(|&(pos, ref name)| {
                                !self.empty_progress_spots.contains(name)
                                    && !(solomon_map && in_solomon_sidebar(pos.0, pos.1))
                            })
                    } else {
                        None
                    };
                    let remembered_spot = if allow_progress_spot && tier3_spot.is_none() {
                        self.last_map_node_name.as_deref().and_then(|remembered| {
                            if self.empty_progress_spots.contains(remembered) {
                                return None;
                            }
                            combined_boxes.iter().find_map(|b| {
                                let t = b.text.trim();
                                let cx = (0.5 * (b.x0 + b.x1)).round() as i32;
                                let cy = (0.5 * (b.y0 + b.y1)).round() as i32;
                                if (80..=670).contains(&cy)
                                    && !(cx < 400 && cy > 500)
                                    && !(solomon_map && in_solomon_sidebar(cx, cy))
                                    && (t == remembered
                                        || t.contains(remembered)
                                        || remembered.contains(t))
                                {
                                    Some((
                                        (cx, map_node_tap_y(cy, self.map_tap_attempts)),
                                        remembered.to_string(),
                                    ))
                                } else {
                                    None
                                }
                            })
                        })
                    } else {
                        None
                    };

                    if let Some((tap_pos, spot_name)) = tier3_spot.or(remembered_spot) {
                        if self.map_cool > 0 {
                            self.map_cool -= 1;
                            return Ok(("wait".into(), None, None, String::new()));
                        }
                        self.map_cool = TAP_COOLDOWN;
                        self.active_quest_is_main = true;
                        self.map_recenter_attempts = 0;
                        self.map_pan_steps = 0;
                        self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                        self.last_progress_spot = Some(spot_name.clone());
                        device.tap(tap_pos.0, tap_pos.1)?;
                        Ok((
                            "tap_progress_spot".into(),
                            Some(tap_pos),
                            None,
                            format!("progress_spot={spot_name}"),
                        ))
                    } else {
                        let solomon_any = solomon_map || is_solomon_raid_map(&combined_boxes);
                        let mut badges = find_map_quest_badges(frame);
                        if solomon_any {
                            badges.retain(|&(bx, by)| !in_solomon_sidebar(bx, by));
                        }
                        let mut badge_hit = pick_badged_spot_from_boxes(
                            &badges,
                            &combined_boxes,
                            &self.empty_progress_spots,
                            self.last_map_node_name.as_deref(),
                            self.map_tap_attempts,
                        );
                        // If full-frame OCR missed the plaque near an orange badge, run a tight 2x
                        // crop directly below-left of the primary badge before giving up.
                        if badge_hit.is_none() {
                            if let Some(&(bx, by)) = badges.first() {
                                let (fw, fh) = frame.dimensions();
                                let rx0 = (bx - 140).max(0) as u32;
                                let rx1 = ((bx + 40) as u32).min(fw);
                                let ry0 = (by - 10).max(0) as u32;
                                let ry1 = ((by + 125) as u32).min(fh);
                                if rx1 > rx0 + 16 && ry1 > ry0 + 16 {
                                    let tight_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                                    badge_hit = pick_badged_spot_from_boxes(
                                        &badges,
                                        &tight_boxes,
                                        &self.empty_progress_spots,
                                        self.last_map_node_name.as_deref(),
                                        self.map_tap_attempts,
                                    );
                                }
                            }
                        }
                        let direct_badge_tap = if badge_hit.is_none() && self.streak >= 5 {
                            badges.first().map(|&(bx, by)| {
                                (
                                    (
                                        (bx - 42).clamp(40, 1240),
                                        (by + 10).clamp(80, LOGIC_HEIGHT as i32 - 1),
                                    ),
                                    format!("badge({bx},{by})"),
                                )
                            })
                        } else {
                            None
                        };

                        if let Some((tap_pos, spot_name)) = badge_hit {
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, String::new()));
                            }
                            self.map_cool = TAP_COOLDOWN;
                            self.active_quest_is_main = true;
                            self.map_recenter_attempts = 0;
                            self.map_pan_steps = 0;
                            self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                            self.last_progress_spot = Some(spot_name.clone());
                            device.tap(tap_pos.0, tap_pos.1)?;
                            Ok((
                                "tap_badged_spot".into(),
                                Some(tap_pos),
                                None,
                                format!("badge_spot={spot_name}"),
                            ))
                        } else if let Some((tap_pos, badge_tag)) = direct_badge_tap {
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, String::new()));
                            }
                            self.map_cool = TAP_COOLDOWN;
                            self.active_quest_is_main = true;
                            self.map_recenter_attempts = 0;
                            self.map_pan_steps = 0;
                            self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                            device.tap(tap_pos.0, tap_pos.1)?;
                            Ok((
                                "tap_badged_spot".into(),
                                Some(tap_pos),
                                None,
                                format!("badge_fallback={badge_tag}"),
                            ))
                        } else if self.streak >= MAP_PAN_AFTER
                            && (self.map_pan_steps as usize) < MAP_PAN_SWIPES.len()
                        {
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, "map_pan_wait".into()));
                            }
                            let idx = self.map_pan_steps as usize;
                            let (dir, (x1, y1), (x2, y2)) = MAP_PAN_SWIPES[idx];
                            device.swipe(x1, y1, x2, y2, MAP_PAN_SWIPE_MS)?;
                            self.map_pan_steps += 1;
                            self.map_cool = MAP_PAN_COOLDOWN;
                            Ok((
                                "pan_map".into(),
                                None,
                                None,
                                format!(
                                    "dir={dir} step={}/{}",
                                    self.map_pan_steps,
                                    MAP_PAN_SWIPES.len()
                                ),
                            ))
                        } else if self.streak >= MAP_RECENTER_AFTER {
                            if self.map_recenter_attempts >= MAX_MAP_RECENTER_ATTEMPTS {
                                let preview = summarize_ocr_boxes(&combined_boxes, 8);
                                return Ok((
                                    "map_stuck".into(),
                                    None,
                                    Some("map_stuck".into()),
                                    format!(
                                        "recenter_attempts={} pan_steps={} {preview}",
                                        self.map_recenter_attempts, self.map_pan_steps
                                    ),
                                ));
                            }
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, String::new()));
                            }
                            self.map_cool = TAP_COOLDOWN;
                            self.map_recenter_attempts += 1;
                            let pos = find_home_exit_in_ocr(ocr_boxes).unwrap_or(MAP_EXIT_FALLBACK);
                            device.tap(pos.0, pos.1)?;
                            Ok((
                                "recenter_map_home".into(),
                                Some(pos),
                                None,
                                format!(
                                    "exit=管理室 attempt={}/{} pan_steps={}",
                                    self.map_recenter_attempts,
                                    MAX_MAP_RECENTER_ATTEMPTS,
                                    self.map_pan_steps
                                ),
                            ))
                        } else {
                            Ok(("wait".into(), None, None, String::new()))
                        }
                    }
                } else {
                    Ok(("wait".into(), None, None, String::new()))
                }
            }
            Screen::QuestDetail => {
                self.confirmed_field = None;
                self.phase_advanced_this_quest = false;
                if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                    self.active_quest_is_main = false;
                    if self.last_quest_detail_reason != ocr_reason {
                        self.quest_tap_attempts = 0;
                        self.last_quest_detail_reason = ocr_reason;
                    }
                    const MAX_QUEST_ATTEMPTS: u32 = 4;
                    if self.quest_cool > 0 {
                        self.quest_cool -= 1;
                        return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                    }
                    if self.streak == 1 {
                        return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                    }
                    if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                        return Ok((
                            "quest_stuck".into(),
                            None,
                            Some("quest_stuck".into()),
                            format!(
                                "chaldea_reason={} attempts={}",
                                ocr_reason.unwrap_or("unknown"),
                                self.quest_tap_attempts
                            ),
                        ));
                    }
                    let tap = ocr_tap.map(|(x, y)| match self.quest_tap_attempts {
                        0 => (x.clamp(680, 1060), y.clamp(140, 540)),
                        1 => ((x - 80).clamp(640, 1060), y.clamp(140, 540)),
                        2 => ((x + 60).clamp(640, 1060), (y + 18).clamp(140, 545)),
                        _ => (x.clamp(640, 1060), (y - 18).clamp(140, 540)),
                    });
                    if let Some((x, ty)) = tap {
                        self.quest_tap_attempts += 1;
                        self.quest_cool = TAP_COOLDOWN;
                        device.tap(x, ty)?;
                        return Ok((
                            "decide".into(),
                            Some((x, ty)),
                            None,
                            format!(
                                "chaldea={} attempt={}/{}",
                                ocr_reason.unwrap_or("quest"),
                                self.quest_tap_attempts,
                                MAX_QUEST_ATTEMPTS
                            ),
                        ));
                    }
                    return Ok(("decide_miss".into(), None, None, String::new()));
                }
                if self.config.nav_mode == QuestNavMode::GrandDuel {
                    self.active_quest_is_main = false;
                    if farm_target > 0 && self.quests_completed >= farm_target {
                        return Ok((
                            "farm_runs_completed".into(),
                            None,
                            Some("farm_runs_completed".into()),
                            format!("runs={}/{}", self.quests_completed, farm_target),
                        ));
                    }
                    const MAX_QUEST_ATTEMPTS: u32 = 4;
                    if self.quest_cool > 0 {
                        self.quest_cool -= 1;
                        return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                    }
                    if self.streak == 1 {
                        return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                    }
                    if ocr_reason == Some("ocr_grand_duel_hub") {
                        let kw = self.config.farm_quest_keyword.trim();
                        match grand_duel_hub_class_action(ocr_boxes, kw) {
                            GrandDuelHubAction::Enter(pos) => {
                                self.quest_cool = TAP_COOLDOWN;
                                device.tap(pos.0, pos.1)?;
                                return Ok((
                                    "grand_duel_enter".into(),
                                    Some(pos),
                                    None,
                                    format!("hub_enter kw='{kw}'"),
                                ));
                            }
                            GrandDuelHubAction::TapCard(pos) => {
                                self.quest_cool = TAP_COOLDOWN;
                                device.tap(pos.0, pos.1)?;
                                return Ok((
                                    "grand_duel_select_class".into(),
                                    Some(pos),
                                    None,
                                    format!("hub_card kw='{kw}'"),
                                ));
                            }
                            GrandDuelHubAction::ScrollCarousel => {
                                if self.farm_list_scrolls >= 8 {
                                    return Ok((
                                        "grand_duel_class_not_found".into(),
                                        None,
                                        Some("grand_duel_class_not_found".into()),
                                        format!("kw='{kw}'"),
                                    ));
                                }
                                self.farm_list_scrolls += 1;
                                self.quest_cool = 2;
                                device.swipe(245, 500, 245, 210, 320)?;
                                return Ok((
                                    "grand_duel_hub_scroll".into(),
                                    None,
                                    None,
                                    format!("kw='{kw}' scroll={}/8", self.farm_list_scrolls),
                                ));
                            }
                        }
                    }
                    // Focused 2× ROI OCR strictly on the right-hand quest card list (`x=480..1245, y=100..615`)
                    // using native HD frames when available so small digits (`通关次数 0/1`), `新!`, and
                    // `首次报酬`/`-完成-` are read cleanly without left-side portrait/HUD clutter.
                    let hd_src = self.active_hd_frame.as_ref().unwrap_or(frame);
                    let roi_boxes = ocr_roi_logical(hd_src, 480, 100, 1245, 615, 2);
                    let card_boxes: &[OcrBox] = if roi_boxes.is_empty() {
                        ocr_boxes
                    } else {
                        &roi_boxes
                    };
                    let scan = scan_grand_duel_cards(card_boxes);
                    let repeat_mode = farm_target > 0;
                    let explicit_stage =
                        duel_stage(&self.config.farm_quest_keyword).filter(|s| (1..=7).contains(s));
                    if !repeat_mode
                        && (scan.cleared_vii.is_some()
                            || (self.confirmed_duel_stage == Some(7)
                                && self.quest_counted_this_clear))
                    {
                        return Ok((
                            "grand_duel_all_cleared".into(),
                            None,
                            Some("grand_duel_all_cleared".into()),
                            "VII confirmed".into(),
                        ));
                    }
                    if scan.has_locked_progression {
                        self.grand_duel_saw_locked = true;
                    }
                    let repeat_target: Option<((i32, i32), String, Option<u8>)> = if repeat_mode {
                        if let Some(stage) = explicit_stage {
                            if let Some(pos) = scan.cleared_stages[usize::from(stage - 1)] {
                                Some((pos, format!("repeat_stage_{stage}"), Some(stage)))
                            } else if duel_stage(&scan.target_label) == Some(stage) {
                                scan.target_tap
                                    .map(|pos| (pos, scan.target_label.clone(), Some(stage)))
                            } else {
                                None
                            }
                        } else if let Some(pos) = scan.target_tap {
                            Some((
                                pos,
                                scan.target_label.clone(),
                                duel_stage(&scan.target_label),
                            ))
                        } else {
                            scan.cleared_vii
                                .map(|pos| (pos, "repeat_VII".into(), Some(7)))
                        }
                    } else {
                        scan.target_tap
                            .map(|pos| (pos, scan.target_label.clone(), duel_stage(&scan.target_label)))
                    };
                    if let Some(((x, y), label, stage)) = repeat_target {
                        if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                            return Ok((
                                "quest_stuck".into(),
                                None,
                                Some("quest_stuck".into()),
                                format!(
                                    "grand_duel target='{}' attempts={}",
                                    label, self.quest_tap_attempts
                                ),
                            ));
                        }
                        let (tx, ty) = match self.quest_tap_attempts {
                            0 => (x.clamp(640, 1080), y.clamp(135, 560)),
                            1 => ((x - 70).clamp(620, 1080), y.clamp(135, 560)),
                            2 => ((x + 50).clamp(620, 1080), (y + 16).clamp(135, 560)),
                            _ => (x.clamp(620, 1080), (y - 16).clamp(135, 560)),
                        };
                        self.quest_tap_attempts += 1;
                        self.requested_duel_stage = stage;
                        self.grand_duel_scroll.reset();
                        self.grand_duel_saw_locked = false;
                        self.quest_cool = TAP_COOLDOWN;
                        device.tap(tx, ty)?;
                        return Ok((
                            "decide".into(),
                            Some((tx, ty)),
                            None,
                            format!(
                                "grand_duel target='{}' runs={}/{} attempt={}/{}",
                                label,
                                self.quests_completed,
                                farm_target,
                                self.quest_tap_attempts,
                                MAX_QUEST_ATTEMPTS
                            ),
                        ));
                    }
                    match self.grand_duel_scroll.next_action(
                        frame,
                        card_boxes,
                        None,
                        ScrollDir::Down,
                    ) {
                        ScrollDecision::Swipe {
                            dir,
                            from,
                            to,
                            duration_ms,
                            step,
                            max_steps,
                            flipped_at_edge,
                        } => {
                            device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                            self.quest_cool = 2;
                            let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                            return Ok((
                                "grand_duel_scroll".into(),
                                None,
                                None,
                                format!(
                                    "dir={} scroll={step}/{max_steps}{edge_tag} visible={} locked={}",
                                    dir.as_str(),
                                    scan.visible_cards,
                                    scan.has_locked_progression
                                ),
                            ));
                        }
                        ScrollDecision::Exhausted {
                            total_swipes,
                            touched_top,
                            touched_bottom,
                        } => {
                            let (reason, detail) = if self.grand_duel_saw_locked {
                                (
                                    "grand_duel_blocked",
                                    format!(
                                        "locked_remaining swipes={total_swipes} top={touched_top} bot={touched_bottom}"
                                    ),
                                )
                            } else {
                                (
                                    "grand_duel_unverified",
                                    format!(
                                        "cleared={} swipes={total_swipes} top={touched_top} bot={touched_bottom}",
                                        self.quests_completed
                                    ),
                                )
                            };
                            return Ok((
                                reason.into(),
                                None,
                                Some(reason.into()),
                                detail,
                            ));
                        }
                    }
                }
                if self.config.nav_mode == QuestNavMode::FreeFarm {
                    self.active_quest_is_main = false;
                    if farm_target > 0
                        && self.quests_completed >= farm_target
                    {
                        return Ok((
                            "farm_runs_completed".into(),
                            None,
                            Some("farm_runs_completed".into()),
                            format!(
                                "runs={}/{}",
                                self.quests_completed, farm_target
                            ),
                        ));
                    }
                    const MAX_QUEST_ATTEMPTS: u32 = 4;
                    const MAX_FARM_SCROLLS: u32 = 8;
                    if self.quest_cool > 0 {
                        self.quest_cool -= 1;
                        return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                    }
                    if self.streak == 1
                        && self.quest_tap_attempts == 0
                        && self.farm_list_scrolls == 0
                    {
                        return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                    }
                    let kw = self.config.farm_quest_keyword.trim();
                    let target = if let Some(limit) = self.farm_ap_limit {
                        crate::ocr_screen::verified_farm_card(ocr_boxes, kw, limit)
                    } else if let Some(stage @ 1..=7) = duel_stage(kw) {
                        let hd = self.active_hd_frame.as_ref().unwrap_or(frame);
                        let boxes = ocr_roi_logical(hd, 480, 100, 1245, 615, 2);
                        scan_grand_duel_cards(&boxes).cleared_stages[usize::from(stage - 1)]
                    } else {
                        find_farm_quest_card_in_ocr(ocr_boxes, kw)
                    };
                    if let Some(selection) = &self.farm_selection {
                        if !selection.same_row(target) {
                            return Ok((
                                "farm_target_changed".into(),
                                None,
                                Some("farm_target_changed".into()),
                                format!("kw={kw:?} previous_y={} observed={target:?}", selection.row_y),
                            ));
                        }
                    }
                    if let Some((x, y)) = target {
                        if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                            return Ok((
                                "quest_stuck".into(),
                                None,
                                Some("quest_stuck".into()),
                                format!(
                                    "free_farm kw='{}' attempts={}",
                                    kw, self.quest_tap_attempts
                                ),
                            ));
                        }
                        let (tx, ty) = match self.quest_tap_attempts {
                            0 => (x.clamp(640, 1080), y.clamp(120, 620)),
                            1 => ((x - 80).clamp(620, 1080), y.clamp(120, 620)),
                            2 => ((x + 60).clamp(620, 1080), (y + 18).clamp(120, 620)),
                            _ => (x.clamp(620, 1080), (y - 18).clamp(120, 620)),
                        };
                        device.tap(tx, ty)?;
                        self.farm_selection
                            .get_or_insert_with(|| farm_selection::FarmSelection::new(y))
                            .sent(ocr_boxes);
                        self.quest_tap_attempts += 1;
                        self.farm_list_scrolls = 0;
                        self.quest_cool = TAP_COOLDOWN;
                        return Ok((
                            "decide".into(),
                            Some((tx, ty)),
                            None,
                            format!(
                                "free_farm kw='{}' runs={}/{} attempt={}/{}",
                                kw,
                                self.quests_completed,
                                farm_target,
                                self.quest_tap_attempts,
                                MAX_QUEST_ATTEMPTS
                            ),
                        ));
                    }
                    if self.farm_list_scrolls < MAX_FARM_SCROLLS {
                        let (from, to, dir) = if self.farm_list_scrolls < 4 {
                            ((900, 540), (900, 220), "down")
                        } else {
                            ((900, 220), (900, 540), "up")
                        };
                        self.farm_list_scrolls += 1;
                        self.quest_cool = 2;
                        device.swipe(from.0, from.1, to.0, to.1, 320)?;
                        return Ok((
                            "farm_quest_scroll".into(),
                            None,
                            None,
                            format!(
                                "free_farm kw='{}' dir={} scroll={}/{}",
                                kw, dir, self.farm_list_scrolls, MAX_FARM_SCROLLS
                            ),
                        ));
                    }
                    return Ok((
                        "farm_quest_not_found".into(),
                        None,
                        Some("farm_quest_not_found".into()),
                        format!("kw='{}' scrolls={}", kw, self.farm_list_scrolls),
                    ));
                }
                let synced_main = self.story_progress.sync_from_quest_detail_ocr(ocr_boxes);
                let has_main_badge = ocr_boxes.iter().any(|b| {
                    let cx = 0.5 * (b.x0 + b.x1);
                    cx >= 520.0 && b.text.trim().contains("主线")
                });
                if let Some(ref q_name) = synced_main {
                    self.current_quest = q_name.clone();
                    self.active_quest_is_main = true;
                } else if has_main_badge {
                    self.active_quest_is_main = true;
                }
                const MAX_QUEST_ATTEMPTS: u32 = 4;
                if self.quest_cool > 0 {
                    self.quest_cool -= 1;
                    return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                }
                if self.streak == 1 && self.quest_tap_attempts == 0 {
                    return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                }
                if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                    return Ok((
                        "quest_stuck".into(),
                        None,
                        Some("quest_stuck".into()),
                        format!(
                            "quest={} attempts={}",
                            self.current_quest, self.quest_tap_attempts
                        ),
                    ));
                }
                let progress_tap = self
                    .story_progress
                    .find_target_quest_in_detail_ocr(ocr_boxes)
                    .map(|((x, y), _)| (x.clamp(700, 1080), (y + 35).clamp(175, 620)));
                let base_tap = self
                    .detect
                    .find_quest(frame)
                    .map(|(x, y)| (x, (y + QUEST_TAP_DY).clamp(160, 240)))
                    .or(ocr_tap);
                let tap = match self.quest_tap_attempts {
                    0 => progress_tap.or(base_tap),
                    1 => base_tap
                        .map(|(x, ty)| ((x - 140).clamp(620, 1080), ty.clamp(160, 235)))
                        .or(progress_tap),
                    2 => base_tap
                        .map(|(x, ty)| ((x - 60).clamp(620, 1080), (ty + 45).clamp(170, 245))),
                    _ => base_tap
                        .map(|(x, ty)| ((x + 80).clamp(640, 1060), (ty - 25).clamp(160, 235)))
                        .or(ocr_tap),
                };
                if let Some((x, ty)) = tap {
                    self.quest_tap_attempts += 1;
                    self.quest_cool = TAP_COOLDOWN;
                    device.tap(x, ty)?;
                    Ok((
                        "decide".into(),
                        Some((x, ty)),
                        None,
                        format!(
                            "quest={} attempt={}/{}",
                            self.current_quest, self.quest_tap_attempts, MAX_QUEST_ATTEMPTS
                        ),
                    ))
                } else {
                    Ok(("decide_miss".into(), None, None, String::new()))
                }
            }
            Screen::Support => {
                let hd = self.active_hd_frame.take();
                self.step_support_with_context(frame, hd.as_ref(), ocr_boxes, device)
            }
            Screen::Formation => {
                if self.form_cool > 0 {
                    self.form_cool -= 1;
                    return Ok(("wait".into(), None, None, String::new()));
                }
                if self.streak == 1 && self.formation_scans == 0 {
                    return Ok(("wait".into(), None, None, "formation_fadein_wait".into()));
                }
                // Account-aware quest strategy preparation on `队伍确认`:
                // - `SoloAnchor`: switch party preset / swap `+ 助战` into backline slot via `变更配置`
                // - `AntiNukeFrontline`: auto-substitute required owned Solemn Defense servant into frontline
                const MAX_FORMATION_TACTIC_ATTEMPTS: u32 = 6;
                if self.formation_tactic_attempts < MAX_FORMATION_TACTIC_ATTEMPTS {
                    match self.resolve_battle_plan() {
                        BattlePlan::SoloAnchor {
                            support_slot,
                            party_preset,
                            ..
                        } => match plan_solo_anchor_formation_step(
                            ocr_boxes,
                            support_slot,
                            party_preset,
                        ) {
                            SoloAnchorFormationAction::Ready => {}
                            SoloAnchorFormationAction::SwitchPreset { tap, cur, want } => {
                                self.formation_tactic_attempts += 1;
                                self.form_cool = 1;
                                self.formation_scans = 0;
                                if !self.config.dry_run {
                                    device.tap(tap.0, tap.1)?;
                                }
                                return Ok((
                                    "tactic_switch_preset".into(),
                                    Some(tap),
                                    None,
                                    format!("solo_anchor preset={cur}->{want}"),
                                ));
                            }
                            SoloAnchorFormationAction::SwapSupport { from_slot, to_slot } => {
                                self.formation_tactic_attempts += 1;
                                self.form_cool = 1;
                                self.formation_scans = 0;
                                if !self.config.dry_run {
                                    let wait = if self.config.skill_wait_ms > 0 {
                                        500
                                    } else {
                                        0
                                    };
                                    execute_formation_slot_swap(device, from_slot, to_slot, wait)?;
                                }
                                return Ok((
                                    "tactic_swap_support".into(),
                                    None,
                                    None,
                                    format!("solo_anchor swap_slot={from_slot}->{to_slot}"),
                                ));
                            }
                            SoloAnchorFormationAction::BlockedByLockedSlot { slot } => {
                                return Ok((
                                    "tactic_blocked".into(),
                                    None,
                                    Some("formation_locked_slot".into()),
                                    format!("solo_anchor locked_slot={slot} (无法出击)"),
                                ));
                            }
                            SoloAnchorFormationAction::TargetSlotEmpty { slot } => {
                                return Ok((
                                    "tactic_blocked".into(),
                                    None,
                                    Some("formation_target_empty".into()),
                                    format!("solo_anchor target_slot={slot} empty (选择)"),
                                ));
                            }
                        },
                        BattlePlan::AntiNukeFrontline {
                            required_frontline_servants,
                            ..
                        } if !required_frontline_servants.is_empty() => {
                            let wait = if self.config.skill_wait_ms > 0 {
                                650
                            } else {
                                0
                            };
                            // If `+ 助战` is still sitting in the backline (e.g. left over from a
                            // previous `SoloAnchor` run), bring it back to frontline slot 2 first.
                            if let Some(cur_sup) = detect_support_slot_in_formation(ocr_boxes) {
                                if cur_sup >= 3 {
                                    self.formation_tactic_attempts += 1;
                                    self.form_cool = 1;
                                    self.formation_scans = 0;
                                    if !self.config.dry_run {
                                        execute_formation_slot_swap(
                                            device,
                                            cur_sup,
                                            2,
                                            wait.min(500),
                                        )?;
                                    }
                                    return Ok((
                                        "tactic_swap_support".into(),
                                        None,
                                        None,
                                        format!("anti_nuke bring_support_front={cur_sup}->2"),
                                    ));
                                }
                            }
                            let sample = read_frontline_stats_with_ce(frame, &self.ce_bank);
                            let acct = self.story_progress.active_account().to_string();
                            if !self.config.dry_run {
                                match ensure_required_servants_in_formation(
                                    device,
                                    ocr_boxes,
                                    &self.roster,
                                    &acct,
                                    &sample,
                                    &required_frontline_servants,
                                    self.detect.assets_dir(),
                                    5,
                                    wait,
                                )? {
                                    FormationSubstituteOutcome::AlreadyPresent => {}
                                    FormationSubstituteOutcome::Substituted {
                                        slot,
                                        servant_id,
                                    } => {
                                        self.formation_tactic_attempts += 1;
                                        self.form_cool = 1;
                                        self.formation_scans = 0;
                                        return Ok((
                                            "tactic_substitute_servant".into(),
                                            None,
                                            None,
                                            format!(
                                                "anti_nuke slot={} sid=#{servant_id}",
                                                slot + 1
                                            ),
                                        ));
                                    }
                                    FormationSubstituteOutcome::NotFound { servant_id } => {
                                        return Ok((
                                            "tactic_blocked".into(),
                                            None,
                                            Some("anti_nuke_servant_not_found".into()),
                                            format!(
                                                "anti_nuke missing_sid=#{servant_id} in 选择从者"
                                            ),
                                        ));
                                    }
                                    FormationSubstituteOutcome::NoReplaceableSlot => {
                                        self.formation_tactic_attempts =
                                            MAX_FORMATION_TACTIC_ATTEMPTS;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(pos) = ocr_tap.or_else(|| self.detect.find_start(frame)) {
                    if self.formation_scans == 0 {
                        self.frontline_stats = Default::default();
                        self.backline_stats = Default::default();
                    }
                    let prev_stats = self.frontline_stats.clone();
                    let prev_backline = self.backline_stats.clone();
                    let sample_all = read_all_formation_stats_with_ce(frame, &self.ce_bank);
                    for i in 0..3 {
                        self.frontline_stats[i].merge_sample(&sample_all[i]);
                        if self.frontline_stats[i].is_support {
                            self.frontline_stats[i].skill_form = self.picked_support_form;
                            if let Some((lv, np, sk)) = self.picked_support_stats {
                                if self.frontline_stats[i].level.is_none() {
                                    self.frontline_stats[i].level = lv;
                                }
                                if self.frontline_stats[i].np_level.is_none() {
                                    self.frontline_stats[i].np_level = np;
                                }
                                if self.frontline_stats[i].skills.is_none() {
                                    self.frontline_stats[i].skills = sk;
                                }
                            }
                        } else {
                            let acct = self.story_progress.active_account();
                            self.roster
                                .apply_to_slot_for(acct, &mut self.frontline_stats[i]);
                        }
                    }
                    for i in 0..3 {
                        self.backline_stats[i].merge_sample(&sample_all[i + 3]);
                        if self.backline_stats[i].is_support {
                            self.backline_stats[i].skill_form = self.picked_support_form;
                            if let Some((lv, np, sk)) = self.picked_support_stats {
                                if self.backline_stats[i].level.is_none() {
                                    self.backline_stats[i].level = lv;
                                }
                                if self.backline_stats[i].np_level.is_none() {
                                    self.backline_stats[i].np_level = np;
                                }
                                if self.backline_stats[i].skills.is_none() {
                                    self.backline_stats[i].skills = sk;
                                }
                            }
                        } else {
                            let acct = self.story_progress.active_account();
                            self.roster
                                .apply_to_slot_for(acct, &mut self.backline_stats[i]);
                        }
                    }
                    self.formation_scans += 1;

                    let missing_owned_skills = self
                        .frontline_stats
                        .iter()
                        .chain(self.backline_stats.iter())
                        .any(|s| {
                            !s.is_support
                                && (s.level.is_some()
                                    || s.atk.is_some()
                                    || s.hp.is_some()
                                    || !s.class_text.is_empty())
                                && s.skills.is_none()
                        });
                    let gained_new_info = self.formation_scans == 1
                        || self.frontline_stats != prev_stats
                        || self.backline_stats != prev_backline;
                    if missing_owned_skills && self.formation_scans < 3 && gained_new_info {
                        let summary = format!(
                            "scan={}/3 front=[{}, {}, {}] back=[{}, {}, {}]",
                            self.formation_scans,
                            self.frontline_stats[0].compact_label(),
                            self.frontline_stats[1].compact_label(),
                            self.frontline_stats[2].compact_label(),
                            self.backline_stats[0].compact_label(),
                            self.backline_stats[1].compact_label(),
                            self.backline_stats[2].compact_label(),
                        );
                        return Ok(("formation_scan".into(), None, None, summary));
                    }

                    let acct = self.story_progress.active_account().to_string();
                    let mut cache_updated = false;
                    for s in self.frontline_stats.iter().chain(self.backline_stats.iter()) {
                        if self.roster.record_slot_for(&acct, s) {
                            cache_updated = true;
                        }
                    }
                    // Populate live backline reserve roster for physics-driven Lookahead OrderChange
                    // while preserving fixed 3-slot indexing (slots 4..=6).
                    self.backline_servants.clear();
                    self.backline_skill_cd.clear();
                    self.backline_np.clear();
                    for s in &self.backline_stats {
                        let occupied = s.level.is_some()
                            || s.atk.is_some()
                            || s.hp.is_some()
                            || s.is_support;
                        if !occupied {
                            self.backline_servants.push(0);
                            self.backline_skill_cd.push([0; 3]);
                            self.backline_np.push(0);
                            continue;
                        }
                        let sid = if s.is_support {
                            self.picked_support_id.unwrap_or(0)
                        } else {
                            self.roster.find_servant_id_for_slot(&acct, s).unwrap_or(0)
                        };
                        let start_np = s
                            .ce_name
                            .as_deref()
                            .and_then(|name| fgo_battle::ce_passive_by_name(name, s.ce_mlb))
                            .map_or(0, |e| e.start_np);
                        self.backline_servants.push(sid);
                        self.backline_skill_cd.push([0; 3]);
                        self.backline_np.push(start_np);
                    }
                    if self.roster.record_last_frontline(
                        &acct,
                        &self.frontline_stats,
                        self.picked_support_id,
                        [0; 3],
                    ) {
                        cache_updated = true;
                    }
                    let back_ids: [i32; 3] = std::array::from_fn(|i| {
                        self.backline_servants.get(i).copied().unwrap_or(0)
                    });
                    if self.roster.record_last_backline(
                        &acct,
                        &self.backline_stats,
                        back_ids,
                        self.picked_support_id,
                        [0; 3],
                    ) {
                        cache_updated = true;
                    }
                    if cache_updated {
                        if let Some(path) = &self.roster_path {
                            let _ = self.roster.save(path);
                        }
                    }

                    let mut mc_note = String::new();
                    if (self.config.auto_switch_mystic_code
                        || self.config.preferred_mystic_code_id.is_some())
                        && !self.formation_mc_checked
                    {
                        self.formation_mc_checked = true;
                        match self.maybe_auto_switch_mystic_code(frame, device, &acct) {
                            Ok((true, note)) => {
                                return Ok(("switch_mystic_code".into(), None, None, note));
                            }
                            Ok((false, note)) => {
                                mc_note = note;
                            }
                            Err(err) => {
                                warn!(error = %err, "auto_switch_mystic_code failed");
                                mc_note = format!("mc_err={err}");
                            }
                        }
                    }

                    let mc_suffix = if mc_note.is_empty() {
                        String::new()
                    } else {
                        format!(" | {mc_note}")
                    };
                    let summary = format!(
                        "front=[{}, {}, {}]{mc_suffix}",
                        self.frontline_stats[0].compact_label(),
                        self.frontline_stats[1].compact_label(),
                        self.frontline_stats[2].compact_label(),
                    );
                    self.form_cool = TAP_COOLDOWN;
                    device.before_sortie("start_quest")?;
                    device.tap(pos.0, pos.1)?;
                    Ok(("start_quest".into(), Some(pos), None, summary))
                } else {
                    Ok(("start_miss".into(), None, None, String::new()))
                }
            }
            Screen::BattleSkill => self.step_battle_skill(frame, device),
            Screen::BattleCommand => self.step_battle_command(frame, device),
            Screen::Result => {
                let mut final_dmg_suffix = String::new();
                if !self.quest_counted_this_clear && ocr_reason != Some("ocr_result_card") {
                    self.quests_completed += 1;
                    self.quest_counted_this_clear = true;
                }
                if self.streak == 1 {
                    if self.last_turn_pred_raw_dmg > 0 {
                        let mut report = format_damage_check(
                            self.last_turn_pred_raw_dmg,
                            self.last_turn_pred_eff_dmg,
                            self.last_turn_enemy_hp,
                            None,
                            self.last_turn_stage,
                            self.last_turn_ocr_total_dmg,
                        );
                        self.update_calibration_from_last_turn(None, None);
                        if let Some(path) = &self.calibration_path {
                            let _ = self.calibration.save(path);
                        }
                        let cal_str = self.calibration.compact_summary(self.field_servants);
                        if !cal_str.is_empty() {
                            report.push(' ');
                            report.push_str(&cal_str);
                        }
                        info!(report = %report, "dmg_check");
                        final_dmg_suffix = format!(" | {report}");
                        self.last_turn_pred_raw_dmg = 0;
                        self.last_turn_pred_eff_dmg = 0;
                        self.last_turn_ocr_total_dmg = None;
                    }
                    if !self.config.battle_script.trim().is_empty()
                        && self.config.farm_support_servant.trim().is_empty()
                    {
                        if let Some(p) = cleared_support_id.and_then(find_exact_profile) {
                            self.config.farm_support_servant = p.name.to_string();
                            self.support_cfg = self.support_cfg.with_farm_override(p.name);
                            self.pending_auto_filled_support = Some(p.name.to_string());
                            final_dmg_suffix.push_str(&format!(" | 自动锁定助战={}", p.name));
                        }
                    }
                    if self.config.nav_mode == QuestNavMode::MainStory {
                        if ocr_reason == Some("ocr_result_chapter_clear") {
                            if !self.chapter_advanced_this_clear {
                                self.story_progress.advance_chapter();
                                self.chapter_advanced_this_clear = true;
                                self.phase_advanced_this_quest = true;
                            }
                        } else if self.active_quest_is_main
                            && !self.phase_advanced_this_quest
                            && matches!(ocr_reason, Some("ocr_result_title" | "ocr_result_panel"))
                        {
                            self.story_progress.advance_phase();
                            self.phase_advanced_this_quest = true;
                            self.active_quest_is_main = false;
                        }
                    }
                }
                // Never blind-tap bottom-right `(1105, 650)` on bond/EXP title screens — that
                // coordinate overlaps the right `申请好友` button on the subsequent FriendRequest
                // modal during transition races (`SAK-32`). Use center `(640, 360)` for generic
                // tap-through, and apply a short cooldown after tapping the explicit `下一步`
                // button on `ocr_result_drop` so a stale frame never double-taps `申请好友`.
                if let Some(p) = ocr_tap {
                    let is_bottom_right_next = p.0 >= 900 && p.1 >= 560;
                    if is_bottom_right_next && self.result_next_cool > 0 {
                        self.result_next_cool -= 1;
                        return Ok((
                            "wait".into(),
                            None,
                            None,
                            format!(
                                "result_next_cooldown({})",
                                ocr_reason.unwrap_or("result_next")
                            ),
                        ));
                    }
                    if is_bottom_right_next {
                        self.result_next_cool = 2;
                    }
                    // Safe center burst for repetitive Master Mission progress popups
                    // (`ocr_result_mission`): taps twice with 100ms gap before re-running full OCR,
                    // strictly excluding bottom-right `下一步` coordinates (`SAK-32`).
                    if ocr_reason == Some("ocr_result_mission")
                        && !is_bottom_right_next
                        && self.config.card_wait_ms > 0
                        && !self.config.dry_run
                    {
                        device.tap(p.0, p.1)?;
                        self.sleep_ms_tracked(100);
                        device.tap(p.0, p.1)?;
                        return Ok((
                            "tap_through".into(),
                            Some(p),
                            None,
                            format!("ocr_result_mission(burst=2){final_dmg_suffix}"),
                        ));
                    }
                    device.tap(p.0, p.1)?;
                    return Ok((
                        "tap_through".into(),
                        Some(p),
                        None,
                        format!("{}{final_dmg_suffix}", ocr_reason.unwrap_or("result_next")),
                    ));
                }
                let pos = if self.streak % 2 == 1 {
                    (640, 360)
                } else {
                    RESULT_FALLBACK
                };
                device.tap(pos.0, pos.1)?;
                Ok((
                    "tap_through".into(),
                    Some(pos),
                    None,
                    format!("{}{final_dmg_suffix}", ocr_reason.unwrap_or("result_next")),
                ))
            }
            _ => Ok(("wait".into(), None, None, String::new())),
        }
    }
}
