//! The enhanced-material warning may precede the normal synthesis dialog.
//! Only the current, individually checked material selection can authorize it.
use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Lock {
    #[default]
    Initial,
    Dragged,
    Accepted,
}

// The picker owns rarity, level, count and selection checks. The popup
// only acknowledges a submitted merge and never inspects the card list.
impl CeBombOp {
    pub(super) fn check_material_lock(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        text: &str,
        screen: Option<NavScreen>,
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> Option<OperationRoundResult> {
        let lock = match self.round {
            Round::Confirming {
                used: 1..=20, lock, ..
            } if self.phase == CeBombPhase::FeedBigBomb => Some(lock),
            _ => None,
        };
        if !contains_any(
            text,
            &["灵基确认", "滑动条", "已经完成强化", "是否确认进行强化"],
        ) {
            match lock {
                None | Some(Lock::Initial) => return None,
                Some(Lock::Accepted) => {
                    if is_ce_result_banner(text)
                        || (screen == Some(NavScreen::CeEnhance)
                            && !text.contains("请点击")
                            && parse_ce_level_pair(boxes).is_some_and(|(lv, cap)| {
                                cap == self.current_cap && lv > self.current_level
                            }))
                    {
                        self.record_synthesis();
                    }
                    return None;
                }
                _ => return Some(self.wait_verified("等待灵基确认画面恢复")),
            }
        }
        let Some(lock) = lock else {
            return Some(self.unsafe_materials("灵基确认缺少本轮逐张选材记录"));
        };
        if lock == Lock::Accepted {
            return Some(self.wait_verified("等待灵基确认消失"));
        }
        if contains_any(
            text,
            &[
                "★4",
                "★5",
                "★４",
                "★５",
                "高稀有度",
                "稀有礼装",
                "选择对象确认",
            ],
        ) {
            return Some(self.unsafe_materials("灵基确认包含额外风险提示"));
        }
        let title = find_button(boxes, &["强化用素材"], [330., 15., 950., 80.]).is_some()
            && text.contains("灵基确认");
        let decide = find_button(boxes, &["决定"], [775., 600., 900., 655.]);
        let f = base_scan::logical(frame);
        let enhanced_warning = |s: &str| s.contains("已经完成强化") && s.contains("滑动条");
        // Full-frame recognition occasionally confuses 强 with 蛋 on
        // the red warning. Require a positive read from the enlarged ROI.
        let warning = enhanced_warning(text)
            || enhanced_warning(&join_text(&crate::vision_ocr::ocr_roi_logical(
                &f, 240, 347, 1040, 490, 2,
            )));
        if !title || !warning || find_button(boxes, &["取消"], [380., 600., 510., 655.]).is_none()
        {
            return Some(self.wait_verified("等待完整的已强化素材提示"));
        }
        let bright = |x, y| f.get_pixel(x, y).0.iter().all(|&v| v > 180);
        let blue = |x| {
            let [r, g, b] = f.get_pixel(x, 524).0;
            r < 65 && g > 65 && b > 190
        };
        let left = blue(355) && blue(385);
        let right = blue(898) && blue(927);
        if lock == Lock::Dragged {
            let Some(tap) = decide.filter(|_| right && !left && bright(910, 627)) else {
                return Some(self.wait_verified("等待滑条到达右端且决定按钮亮起"));
            };
            let result = self.tap_and_retry(tap, dry, dev, "confirm_ce_checked_minis");
            if matches!(result, OperationRoundResult::Retry { .. }) {
                if let Round::Confirming { lock, .. } = &mut self.round {
                    *lock = Lock::Accepted;
                }
            }
            return Some(result);
        }
        if !left || right || !f.get_pixel(910, 627).0.iter().all(|&v| v < 105) {
            return Some(self.unsafe_materials("灵基确认初始锁状态异常"));
        }
        if !dry {
            if let Err(err) = dev.swipe(370, 524, 990, 524, 900) {
                return Some(OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                });
            }
        }
        if let Round::Confirming { lock, .. } = &mut self.round {
            *lock = Lock::Dragged;
        }
        self.guard.reset();
        self.guard.trigger_cooldown();
        Some(OperationRoundResult::Retry {
            wait_ms: 600,
            tap: None,
            detail: "unlock_ce_checked_minis".into(),
        })
    }
}
