//! Base CE selection, enhance-screen stepping, and recommend-filter sync.

use super::*;

impl CeBombOp {
    // A verified result is local to this call. It cannot survive a change of base.
    pub(super) fn step_base(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        full_text: &str,
        verified: bool,
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        // 8. On `NavScreen::CeEnhance`: inspect base slot & level/cap.
        let base_selected = is_ce_base_selected(boxes, full_text);
        if !base_selected {
            if self.cfg.base_mode == CeBombBaseMode::CurrentSelected {
                return self.finish_with(CeBombStopReason::NoEligibleBase {
                    phase: self.phase,
                    bombs_completed: self.bombs_completed,
                    mini_bombs_total: self.mini_bombs_total,
                    rounds_done: self.rounds_done,
                });
            }
            return self.enter_base_selection(boxes, false, true, dry_run, device);
        }

        let observed = parse_ce_level_pair(boxes);
        if let Some((cur, cap)) = observed {
            self.current_level = cur;
            self.current_cap = cap;
        }

        let ready_to_exec = full_text.contains("请点击")
            && (full_text.contains("按钮") || full_text.contains("接钮"));
        let is_maxed = !ready_to_exec
            && (observed.is_some_and(|(cur, cap)| cur >= cap)
                || contains_any(full_text, &["无法继续强化", "已达上限"]));

        if self.saving() {
            if ready_to_exec && self.merge_picker.is_none() && !self.just_executed_recommend {
                return self.unsafe_materials("存在未经本轮核验的预选素材，请先清除");
            }
            if let Some(pair) = observed.filter(|&pair| {
                eligible_base(self.cfg.base_mode, CeBombPhase::FeedBigBomb, pair)
                    && (self.stock.big_level.is_none()
                        || verified && self.phase == CeBombPhase::FeedBigBomb)
            }) {
                self.stock.big_level = Some(pair.0);
            }
        }
        // A resumed, unfinished target can consume existing minis immediately.
        if self.cfg.base_mode.is_two_stage()
            && self.phase == CeBombPhase::MakeMiniBombs
            && !verified
            && !ready_to_exec
            && !self.stock.minis_exhausted
            && self.rounds_done == 0
            && self.merge_picker.is_none()
            && observed.is_some_and(|pair| {
                eligible_base(self.cfg.base_mode, CeBombPhase::FeedBigBomb, pair)
            })
        {
            self.phase = CeBombPhase::FeedBigBomb;
        }
        // 8a. Two-stage Phase 1 (`MakeMiniBombs`): feed each Lv.1 un-MLB base exactly 1 round.
        if self.phase == CeBombPhase::MakeMiniBombs && verified {
            let pair = (self.current_level, self.current_cap);
            if merge::is_mini(self.mini_mode(), pair) {
                self.stock.minis_exhausted = false;
                self.mini_bombs_batch = self.mini_bombs_batch.saturating_add(1);
                self.mini_bombs_total = self.mini_bombs_total.saturating_add(1);
            } else {
                self.stock.partial += 1;
            }
            if self.mini_bombs_batch >= self.cfg.mini_bombs_per_merge {
                self.phase = CeBombPhase::FeedBigBomb;
                self.base_filter = BaseFilter::Reset;
                self.merge_picker = None;
            }
            return self.enter_base_selection(boxes, true, true, dry_run, device);
        }

        // Require a fresh read before opening recommendations or executing a
        // feed. A completed merge still needs its normal accounting below.
        if self.cfg.base_mode != CeBombBaseMode::CurrentSelected {
            let Some(pair) = observed else {
                if let Err(detail) = self.guard.record_retry("ce_base_level_unreadable") {
                    return self.finish_with(CeBombStopReason::RetryLimitExceeded { detail });
                }
                return OperationRoundResult::Wait {
                    wait_ms: 300,
                    detail: "ce_base_level_unreadable".into(),
                };
            };
            let finished = verified && is_maxed && pair.1 == self.cfg.base_mode.big_bomb_cap();
            if !finished && (is_maxed || !self.accepts_base(pair)) {
                return self.enter_base_selection(boxes, true, false, dry_run, device);
            }
        }

        // 8b. Two-stage Phase 2: merge mini-bombs into a verified MLB base.
        if self.phase == CeBombPhase::FeedBigBomb {
            if is_maxed {
                if verified {
                    self.bombs_completed = self.bombs_completed.saturating_add(1);
                    if self.cfg.max_bombs > 0 && self.bombs_completed >= self.cfg.max_bombs {
                        return self.finish_with(CeBombStopReason::TargetBombsCompleted {
                            bombs_completed: self.bombs_completed,
                            mini_bombs_total: self.mini_bombs_total,
                            rounds_done: self.rounds_done,
                        });
                    }
                    self.stock.big_level = None;
                    if self.mini_bombs_batch > 0 {
                        // Still have unmerged mini-bombs in this batch -> feed into next big bomb.
                        return self.enter_base_selection(boxes, true, true, dry_run, device);
                    }
                    self.mini_bombs_batch = 0;
                    self.merge_picker = None;
                    self.phase = CeBombPhase::MakeMiniBombs;
                    self.base_filter = BaseFilter::Reset;
                    return self.enter_base_selection(boxes, true, true, dry_run, device);
                }
                // Picked an already Lv.50/55 big bomb -> skip to next slot.
                return self.enter_base_selection(boxes, true, false, dry_run, device);
            }

            if verified && self.stock.minis_exhausted {
                self.mini_bombs_batch = 0;
                self.merge_picker = None;
                self.phase = CeBombPhase::MakeMiniBombs;
                self.base_filter = BaseFilter::Reset;
                return self.enter_base_selection(boxes, true, true, dry_run, device);
            }
        }

        // 8c. Single-stage direct mode (`Direct`).
        if self.phase == CeBombPhase::Direct && is_maxed {
            if self.cfg.base_mode == CeBombBaseMode::CurrentSelected {
                return self.finish_with(CeBombStopReason::CurrentBaseMaxed {
                    current_level: self.current_level,
                    cap_level: self.current_cap,
                    rounds_done: self.rounds_done,
                });
            }
            if verified {
                self.bombs_completed = self.bombs_completed.saturating_add(1);
                if self.cfg.max_bombs > 0 && self.bombs_completed >= self.cfg.max_bombs {
                    return self.finish_with(CeBombStopReason::TargetBombsCompleted {
                        bombs_completed: self.bombs_completed,
                        mini_bombs_total: self.mini_bombs_total,
                        rounds_done: self.rounds_done,
                    });
                }
                return self.enter_base_selection(boxes, true, true, dry_run, device);
            }
            return self.enter_base_selection(boxes, true, false, dry_run, device);
        }

        // 9. Base is loaded and valid -> execute enhance or open recommend-select.
        self.stage = CeBombStage::FeedFodder;
        if ready_to_exec {
            let picked = self
                .material_rarity()
                .and_then(|star| self.merge_picker.as_ref()?.verified_count(star));
            let needs_picker = self.phase == CeBombPhase::FeedBigBomb
                || (self.phase == CeBombPhase::MakeMiniBombs
                    && self.saving()
                    && self.stock.fodder != Some(3));
            if (needs_picker && picked.is_none())
                || (!needs_picker && !self.just_executed_recommend)
            {
                return self.unsafe_materials("存在未经本轮核验的素材，请清除并关闭自动配置");
            }
            // A same-name Lv.1 CE can trigger a limit break. Verify the
            // output cap, independently of how the material was selected.
            if self.saving() && self.phase == CeBombPhase::MakeMiniBombs {
                let Some((_, cap)) = projected_level(boxes).or_else(|| {
                    projected_level(&crate::vision_ocr::ocr_roi_logical(
                        frame, 810, 430, 1020, 493, 3,
                    ))
                }) else {
                    return self.wait_verified("无法读取小丸子预览等级上限");
                };
                if cap != self.current_cap {
                    return self.unsafe_materials("预览将突破小丸子等级上限，已取消自动强化");
                }
            }
            let Some(before) = observed else {
                return self.wait_verified("等待核验强化前等级");
            };
            self.empty_recommend_streak = 0;
            self.just_executed_recommend = false;
            let tap = find_button(boxes, &["强化"], [1020.0, 615.0, 1255.0, 715.0])
                .unwrap_or(ENHANCE_EXEC_BTN_POS);
            let result = self.tap_and_retry(tap, dry_run, device, "tap_execute_ce_enhance");
            if matches!(result, OperationRoundResult::Retry { .. }) {
                self.round = Round::request(self.phase, before, picked);
                self.merge_picker = None;
            }
            return result;
        }

        if self.phase == CeBombPhase::FeedBigBomb {
            if self.merge_picker.is_some() {
                return self.wait_verified("等待合并素材预览");
            }
            self.open_material_search();
            return self.tap_and_retry((430, 235), dry_run, device, "open_ce_mini_materials");
        }

        if self.saving() && self.phase == CeBombPhase::MakeMiniBombs {
            if self.merge_picker.is_some() {
                return self.wait_verified("等待逐张选材预览");
            }
            if self.just_executed_recommend {
                if !contains_any(full_text, &["请选择", "选择想要", "选择强化素材"]) {
                    return self.wait_verified("等待三星素材预览或明确的空槽提示");
                }
                self.just_executed_recommend = false;
                self.empty_recommend_streak += 1;
                if self.empty_recommend_streak >= 2 {
                    self.lower_tier();
                }
            }
            match self.stock.fodder {
                Some(3) => {}
                Some(1 | 2) => {
                    self.open_material_search();
                    return self.tap_and_retry(
                        (430, 235),
                        dry_run,
                        device,
                        "open_ce_reserved_fodder",
                    );
                }
                _ => {
                    self.reset_search();
                    return self.enter_base_selection(boxes, true, true, dry_run, device);
                }
            }
        }
        if self.just_executed_recommend {
            self.just_executed_recommend = false;
            self.empty_recommend_streak = self.empty_recommend_streak.saturating_add(1);
            if self.empty_recommend_streak >= 2 {
                if self.phase == CeBombPhase::MakeMiniBombs
                    && !self.allow_base_rarity_fodder
                    && self.has_non_base_rarity_fodder()
                    && self.base_rarity_fodder_enabled()
                {
                    self.allow_base_rarity_fodder = true;
                    self.empty_recommend_streak = 0;
                    let tap = find_button(
                        boxes,
                        &["推荐选择", "自动选择"],
                        [980.0, 140.0, 1180.0, 205.0],
                    )
                    .unwrap_or(RECOMMEND_SELECT_BTN_POS);
                    return self.tap_and_retry(
                        tap,
                        dry_run,
                        device,
                        "tap_ce_recommend_select_fallback_base_rarity",
                    );
                }
                if self.phase == CeBombPhase::MakeMiniBombs && self.mini_bombs_batch > 0 {
                    self.phase = CeBombPhase::FeedBigBomb;
                    self.base_filter = BaseFilter::Reset;
                    self.merge_picker = None;
                    return self.enter_base_selection(boxes, true, true, dry_run, device);
                }
                return self.finish_with(CeBombStopReason::InsufficientFodder {
                    bombs_completed: self.bombs_completed,
                    mini_bombs_total: self.mini_bombs_total,
                    rounds_done: self.rounds_done,
                });
            }
        }

        let tap = find_button(
            boxes,
            &["推荐选择", "自动选择"],
            [980.0, 140.0, 1180.0, 205.0],
        )
        .unwrap_or(RECOMMEND_SELECT_BTN_POS);
        self.tap_and_retry(tap, dry_run, device, "tap_ce_recommend_select")
    }

    pub(super) fn enter_base_selection(
        &mut self,
        boxes: &[OcrBox],
        reselect: bool,
        reset_cursor: bool,
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        self.stage = CeBombStage::SelectBase;
        self.stock.last_material_rarity = None;
        self.merge_picker = None;
        if self.phase == CeBombPhase::MakeMiniBombs {
            self.stock.stored_on_page = false;
        }
        self.stock.pending_base = None;
        if self.base_filter != BaseFilter::Applied {
            self.base_filter = BaseFilter::Reset;
        }
        self.base_filter_scrolls = 0;
        self.base_pick_settle_ticks = 0;
        self.base_pick_settle_total = 0;
        self.base_pick_prev_frame = None;
        if reset_cursor {
            self.base_pick_slot_idx = 0;
            self.scan = Default::default();
        }
        self.empty_recommend_streak = 0;
        self.just_executed_recommend = false;
        self.guard.reset();
        let tap = if reselect {
            find_button(boxes, &["重新选择", "变更"], [150.0, 0.0, 350.0, 95.0])
                .unwrap_or(ENHANCE_RESELECT_BTN_POS)
        } else {
            ENHANCE_EMPTY_CARD_POS
        };
        self.tap_and_retry(tap, dry_run, device, "open_ce_base_picker")
    }

    pub(super) fn step_select_base(
        &mut self,
        screen: Option<NavScreen>,
        frame: &RgbImage,
        boxes: &[OcrBox],
        full_text: &str,
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let target_rarity = self.picker_mode().target_rarity();
        if self.stock.pending_base.is_some() && screen != Some(NavScreen::CeEnhance) {
            return self.wait_verified("等待已点选基底返回，禁止重复选卡");
        }

        if is_filter_modal(full_text) {
            return self.step_base_filter(frame, boxes, full_text, dry_run, device);
        }

        if screen == Some(NavScreen::CeEnhanceMaterialPicker) {
            self.base_pick_settle_ticks = 0;
            self.base_pick_settle_total = 0;
            self.base_pick_prev_frame = None;
            let tap =
                find_button(boxes, &["关闭", "返回"], [0.0, 0.0, 180.0, 95.0]).unwrap_or((100, 45));
            return self.tap_and_retry(
                tap,
                dry_run,
                device,
                "dismiss_ce_material_picker_in_select_base",
            );
        }

        if screen == Some(NavScreen::CeEnhance) {
            if let Some(expected) = self.stock.pending_base.take().filter(|&expected| {
                self.saving()
                    && self.phase == CeBombPhase::FeedBigBomb
                    && parse_ce_level_pair(boxes) != Some(expected)
            }) {
                self.stock.pending_base = Some(expected);
                return self.wait_verified("等待核对大丸子基底等级");
            }
            // Returned to CeEnhance after picking a base!
            self.base_pick_settle_ticks = 0;
            self.base_pick_settle_total = 0;
            self.base_pick_prev_frame = None;
            self.stage = CeBombStage::FeedFodder;
            self.guard.reset();
            return OperationRoundResult::Retry {
                wait_ms: 300,
                tap: None,
                detail: "ce_base_selected_resume".to_string(),
            };
        }

        if self.base_pick_settle_ticks > 0 {
            let loading = has_loading_indicator(boxes);
            let moving = self
                .base_pick_prev_frame
                .as_ref()
                .is_some_and(|prev| frame_mean_abs_diff(prev, frame) >= 2.0);
            self.base_pick_prev_frame = Some(frame.clone());
            self.base_pick_settle_total = self.base_pick_settle_total.saturating_add(1);
            if self.base_pick_settle_total < BASE_PICK_SETTLE_MAX_WAIT {
                if loading || moving || screen.is_none() {
                    return OperationRoundResult::Wait {
                        wait_ms: if loading { 500 } else { 360 },
                        detail: format!(
                            "wait_ce_base_pick_transition(t={})",
                            self.base_pick_settle_total
                        ),
                    };
                }
                self.base_pick_settle_ticks = self.base_pick_settle_ticks.saturating_sub(1);
                if self.base_pick_settle_ticks > 0 {
                    return OperationRoundResult::Wait {
                        wait_ms: 320,
                        detail: format!(
                            "wait_ce_base_pick_settle(left={})",
                            self.base_pick_settle_ticks
                        ),
                    };
                }
            }
            self.base_pick_settle_ticks = 0;
            self.base_pick_settle_total = 0;
            self.base_pick_prev_frame = None;
        }

        if screen == Some(NavScreen::CeEnhancePicker) {
            if self.base_filter != BaseFilter::Applied && target_rarity.is_some() {
                let tap = find_button(boxes, &["筛选"], [880.0, 95.0, 1060.0, 175.0])
                    .unwrap_or(PICKER_FILTER_BTN_POS);
                return self.tap_and_retry(tap, dry_run, device, "open_ce_base_filter");
            }
            let has_remove = has_remove_badge_in_slot0(boxes);
            let empty_after_slot0 = self.base_filter == BaseFilter::Applied
                && has_remove
                && !has_any_picker_card_outside_slot0(boxes)
                && is_picker_slot_blank(frame, 360, 290) == Some(true);
            if !empty_after_slot0 {
                let cards = picker_cards(frame, boxes);
                self.stock.stored_on_page |= cards
                    .iter()
                    .any(|c| merge::is_mini(self.mini_mode(), c.pair));
                if let Some(card) = cards.iter().find(|card| {
                    card.slot >= self.base_pick_slot_idx
                        && !(has_remove && card.slot == 0)
                        && self.accepts_base(card.pair)
                        && !(self.saving()
                            && self.phase == CeBombPhase::MakeMiniBombs
                            && self.stock.fodder.is_none())
                }) {
                    self.stock.pending_base = Some(card.pair);
                    self.base_pick_slot_idx = card.slot + 1;
                    self.base_pick_settle_ticks = BASE_PICK_SETTLE_TICKS;
                    self.base_pick_settle_total = 0;
                    self.base_pick_prev_frame = Some(frame.clone());
                    let mut result =
                        self.tap_and_retry(card.tap, dry_run, device, "pick_ce_base_slot");
                    if let OperationRoundResult::Retry { detail, .. } = &mut result {
                        *detail = format!(
                            "pick_ce_base_slot page={} slot={} lv={}/{}",
                            self.scan.pages + 1,
                            card.slot + 1,
                            card.pair.0,
                            card.pair.1,
                        );
                    }
                    return result;
                }
                if let Some(result) = self.advance_scan(frame, &cards, has_remove, dry_run, device)
                {
                    return result;
                }
            } else if let Some(result) = self.advance_scan(frame, &[], true, dry_run, device) {
                return result;
            }
            return self.exhausted_base_page(boxes, dry_run, device);
        }

        self.wait_verified("等待基底选择页")
    }

    pub(super) fn has_non_base_rarity_fodder(&self) -> bool {
        match self.cfg.base_mode.target_rarity() {
            Some(1) => self.cfg.use_star2_fodder || self.cfg.use_star3_fodder,
            Some(2) => self.cfg.use_star1_fodder || self.cfg.use_star3_fodder,
            _ => false,
        }
    }

    pub(super) fn base_rarity_fodder_enabled(&self) -> bool {
        match self.cfg.base_mode.target_rarity() {
            Some(1) => self.cfg.use_star1_fodder,
            Some(2) => self.cfg.use_star2_fodder,
            _ => false,
        }
    }

    pub(super) fn next_recommend_sync_tap(
        &self,
        frame: &RgbImage,
        boxes: &[OcrBox],
    ) -> Result<Option<((i32, i32), &'static str)>, &'static str> {
        let target_rarity = self.cfg.base_mode.target_rarity();
        let preserve_base_rarity = self.phase == CeBombPhase::MakeMiniBombs
            && self.has_non_base_rarity_fodder()
            && !self.allow_base_rarity_fodder;
        let want_star1 =
            self.cfg.use_star1_fodder && !(preserve_base_rarity && target_rarity == Some(1));
        let want_star2 =
            self.cfg.use_star2_fodder && !(preserve_base_rarity && target_rarity == Some(2));
        let want_star3 = self.cfg.use_star3_fodder;
        let (want_star1, want_star2, want_star3) =
            if self.saving() && self.phase == CeBombPhase::MakeMiniBombs {
                (
                    false,
                    false,
                    self.stock.fodder == Some(3) && self.cfg.use_star3_fodder,
                )
            } else {
                (want_star1, want_star2, want_star3)
            };
        if !(want_star1 || want_star2 || want_star3) {
            return Err("未指定安全星级，全关会取消稀有度限制");
        }

        let checks: [(&[&str], [f64; 4], (i32, i32), bool, &'static str); 7] = [
            // Hard safety invariant: 4★ and 5★ MUST stay OFF.
            (
                &["★4", "4星", "*4"],
                [800.0, 330.0, 970.0, 395.0],
                (884, 362),
                false,
                "sync_ce_recommend_disable_4star",
            ),
            (
                &["★5", "5星", "*5"],
                [975.0, 330.0, 1145.0, 395.0],
                (1059, 362),
                false,
                "sync_ce_recommend_disable_5star",
            ),
            (
                &["★1", "1星", "*1"],
                [280.0, 330.0, 440.0, 395.0],
                (359, 362),
                want_star1,
                "sync_ce_recommend_1star",
            ),
            (
                &["★2", "2星", "*2"],
                [450.0, 330.0, 620.0, 395.0],
                (534, 362),
                want_star2,
                "sync_ce_recommend_2star",
            ),
            (
                &["★3", "3星", "*3"],
                [625.0, 330.0, 795.0, 395.0],
                (710, 362),
                want_star3,
                "sync_ce_recommend_3star",
            ),
            (
                &["未强化"],
                [275.0, 405.0, 445.0, 475.0],
                (357, 440),
                true,
                "sync_ce_recommend_unenhanced",
            ),
            (
                &["已强化"],
                [450.0, 405.0, 620.0, 475.0],
                (533, 439),
                false,
                "sync_ce_recommend_enhanced",
            ),
        ];

        for (labels, roi, fallback, desired, detail) in checks {
            let pos = find_button(boxes, labels, roi).unwrap_or(fallback);
            let selected =
                is_pill_button_selected(frame, pos.0, pos.1).ok_or("推荐素材开关状态不明")?;
            if selected != desired {
                return Ok(Some((pos, detail)));
            }
        }
        Ok(None)
    }
}
