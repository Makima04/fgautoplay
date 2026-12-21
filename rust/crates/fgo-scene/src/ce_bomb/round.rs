//! Own a single base from the verified preview through result reconciliation.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Base {
    phase: CeBombPhase,
    before: (u8, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Round {
    Idle,
    Confirming {
        base: Base,
        used: u32,
        lock: confirmation::Lock,
    },
    Submitted {
        base: Base,
        used: u32,
        saw_result: bool,
    },
}

impl Round {
    pub(super) fn request(phase: CeBombPhase, before: (u8, u8), picked: Option<u32>) -> Self {
        Self::Confirming {
            base: Base { phase, before },
            used: if phase == CeBombPhase::FeedBigBomb {
                picked.unwrap_or(0)
            } else {
                0
            },
            lock: confirmation::Lock::Initial,
        }
    }

    pub(super) fn awaiting_confirmation(self) -> bool {
        matches!(self, Self::Confirming { .. })
    }
}

impl CeBombOp {
    pub(super) fn record_synthesis(&mut self) {
        let Round::Confirming { base, used, .. } = self.round else {
            return;
        };
        self.round = Round::Submitted {
            base,
            used,
            saw_result: false,
        };
        self.rounds_done = self.rounds_done.saturating_add(1);
        self.just_executed_recommend = false;
        self.empty_recommend_streak = 0;
        self.anim_state = CeAnimState::Pending { ticks_left: 10 };
        self.anim_prev_frame = None;
        self.last_banner = None;
        self.stage = CeBombStage::WaitAnim;
        self.guard.reset();
    }

    pub(super) fn step_round(
        &mut self,
        screen: Option<NavScreen>,
        frame: &RgbImage,
        boxes: &[OcrBox],
        full_text: &str,
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if has_ce_confirm_modal(full_text) {
            if !self.round.awaiting_confirmation() {
                if matches!(self.round, Round::Submitted { .. }) {
                    return self.wait_verified("等待合成确认消失");
                }
                return self.unsafe_materials("未核验本轮合成请求");
            }
            let Some(tap) = find_button(boxes, &["决定"], [680., 520., 1020., 660.]) else {
                return self.wait_verified("等待合成确认按钮");
            };
            let result = self.tap_and_retry(tap, dry_run, device, "confirm_ce_enhance");
            if matches!(result, OperationRoundResult::Retry { .. }) {
                self.record_synthesis();
                self.guard.trigger_cooldown();
            }
            return result;
        }
        if self.round.awaiting_confirmation() {
            return self.wait_verified("等待强化合成确认");
        }

        let Round::Submitted {
            base,
            used,
            ref mut saw_result,
        } = self.round
        else {
            return self.unsafe_materials("强化轮次状态异常");
        };
        if screen.is_none() && is_ce_result_banner(full_text) {
            *saw_result = true;
        }
        let saw_result = *saw_result;
        if screen.is_some() && screen != Some(NavScreen::CeEnhance) {
            return self.wait_verified("强化后页面切换，无法核实原基底，已禁止换卡");
        }
        if let Some(result) = self.dismiss_result(screen, boxes, full_text, dry_run, device) {
            return result;
        }
        if let Some(result) = self.step_anim(screen, frame, boxes, dry_run, device) {
            return result;
        }
        if screen != Some(NavScreen::CeEnhance)
            || !is_ce_base_selected(boxes, full_text)
            || full_text.contains("请点击")
        {
            return self.wait_verified("等待强化后原基底返回");
        }
        let Some((level, cap)) = parse_ce_level_pair(boxes) else {
            return self.wait_verified("等待强化结果等级");
        };
        // A high-level CE can gain EXP without gaining a level. In that case
        // require independent result evidence, never just the previous level.
        let unchanged_ok = base.phase != CeBombPhase::MakeMiniBombs && saw_result;
        if self.phase != base.phase
            || cap != base.before.1
            || level < base.before.0
            || (level == base.before.0 && !unchanged_ok)
        {
            return self.wait_verified("强化结果与原基底等级不符，无法核实本轮");
        }
        self.round = Round::Idle;
        self.guard.reset();
        if used > 0 {
            self.stock.used += used;
            self.stock.stored_on_page = false;
            self.mini_bombs_batch = self.mini_bombs_batch.saturating_sub(used);
        }
        self.step_base(frame, boxes, full_text, true, dry_run, device)
    }

    pub(super) fn dismiss_result(
        &mut self,
        screen: Option<NavScreen>,
        boxes: &[OcrBox],
        full_text: &str,
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> Option<OperationRoundResult> {
        // 4. Dismiss centered `关闭` reward/info modals or tap-to-continue result banners.
        if let Some(close_tap) = find_centered_close_modal(boxes) {
            return Some(self.tap_and_retry(close_tap, dry_run, device, "dismiss_ce_center_modal"));
        }
        let banner = result_banner(full_text).filter(|_| screen.is_none());
        if banner.is_some() && self.last_banner == banner {
            return Some(self.wait_verified("等待强化结果提示关闭"));
        }
        self.last_banner = banner;
        if banner.is_some() {
            if self.guard.record_retry("ce_result_banner").is_err() {
                return Some(self.unsafe_materials("强化结果提示未消失，无法核实原基底"));
            }
            if !dry_run {
                let _ = device.tap(640, 560);
            }
            return Some(OperationRoundResult::Wait {
                wait_ms: 420,
                detail: "tap_dismiss_ce_result_banner".to_string(),
            });
        }

        None
    }

    fn step_anim(
        &mut self,
        screen: Option<NavScreen>,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> Option<OperationRoundResult> {
        match self.anim_state {
            CeAnimState::Idle => None,
            CeAnimState::Pending { ticks_left } => {
                if screen.is_none() {
                    self.anim_prev_frame = Some(frame.clone());
                    self.anim_state = CeAnimState::Playing {
                        stagnant: 0,
                        total: 1,
                    };
                    if !dry_run && !has_loading_indicator(boxes) {
                        let _ = device.tap(640, 560);
                    }
                    return Some(OperationRoundResult::Wait {
                        wait_ms: 420,
                        detail: "skip_ce_enhance_anim(1)".to_string(),
                    });
                }
                if screen == Some(NavScreen::CeEnhance) && ticks_left > 0 {
                    self.anim_state = CeAnimState::Pending {
                        ticks_left: ticks_left - 1,
                    };
                    return Some(OperationRoundResult::Wait {
                        wait_ms: 400,
                        detail: format!("wait_ce_anim_start(left={})", ticks_left - 1),
                    });
                }
                self.anim_state = CeAnimState::Idle;
                self.anim_prev_frame = None;
                self.stage = CeBombStage::FeedFodder;
                None
            }
            CeAnimState::Playing { stagnant, total } => {
                if screen.is_none() {
                    let loading = has_loading_indicator(boxes);
                    let moving = self
                        .anim_prev_frame
                        .as_ref()
                        .is_some_and(|prev| frame_mean_abs_diff(prev, frame) >= 2.0);
                    self.anim_prev_frame = Some(frame.clone());
                    let next_total = total.saturating_add(1);
                    let next_stag = if loading || moving {
                        0
                    } else {
                        stagnant.saturating_add(1)
                    };
                    if next_stag < 12 && next_total <= 90 {
                        self.anim_state = CeAnimState::Playing {
                            stagnant: next_stag,
                            total: next_total,
                        };
                        if !dry_run && !loading {
                            let _ = device.tap(640, 560);
                        }
                        return Some(OperationRoundResult::Wait {
                            wait_ms: if loading { 550 } else { 420 },
                            detail: format!(
                                "skip_ce_enhance_anim(t={next_total}, stag={next_stag})"
                            ),
                        });
                    }
                }
                self.anim_state = CeAnimState::Idle;
                self.anim_prev_frame = None;
                self.stage = CeBombStage::FeedFodder;
                None
            }
        }
    }
}
