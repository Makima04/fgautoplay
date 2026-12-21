//! Shared observations for base and material filters. A disabled footer is
//! a search result, never permission to tap the usual confirmation position.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BaseFilter {
    Reset,
    Rarity,
    Evolution,
    Enhancement,
    Confirm,
    Applied,
}

pub(super) fn rarity_visible(boxes: &[OcrBox], text: &str) -> bool {
    text.contains("稀有度") || (1..=5).any(|star| rarity_button(boxes, star).is_some())
}

pub(super) fn rarity_change(
    frame: &RgbImage,
    boxes: &[OcrBox],
    target: u8,
) -> Result<Option<(i32, i32)>, &'static str> {
    for star in (1..=5).rev() {
        let (x, y) = rarity_button(boxes, star).unwrap_or_else(|| filter_rarity_pos(star));
        let selected = is_pill_button_selected(frame, x, y).ok_or("等待确认星级筛选")?;
        if selected != (star == target) {
            return Ok(Some((x, y)));
        }
    }
    Ok(None)
}

fn rarity_button(boxes: &[OcrBox], r: u8) -> Option<(i32, i32)> {
    let labels: &[&str] = match r {
        1 => &["★1", "*1", "1星"],
        2 => &["★2", "*2", "2星"],
        3 => &["★3", "*3", "3星"],
        4 => &["★4", "*4", "4星"],
        _ => &["★5", "*5", "5星"],
    };
    find_button(boxes, labels, [160., 150., 1120., 310.])
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FilterOutcome {
    Confirm((i32, i32)),
    Empty,
    Unknown,
}

pub(super) fn filter_outcome(frame: &RgbImage, boxes: &[OcrBox]) -> FilterOutcome {
    let read = |items: &[OcrBox]| {
        let area = [940., 580., 1180., 690.];
        if find_button(items, &["对象不存在"], area).is_some() {
            FilterOutcome::Empty
        } else if let Some(tap) = find_button(items, &["决定"], area) {
            FilterOutcome::Confirm(tap)
        } else {
            FilterOutcome::Unknown
        }
    };
    match read(boxes) {
        FilterOutcome::Unknown => read(&crate::vision_ocr::ocr_roi_logical(
            frame, 940, 580, 1180, 690, 3,
        )),
        outcome => outcome,
    }
}

pub(super) fn is_filter_modal(full_text: &str) -> bool {
    full_text.contains("筛选设定")
        || full_text.contains("回到初始设定")
        || full_text.contains("仅在列表中显示")
}

impl CeBombOp {
    pub(super) fn step_base_filter(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        text: &str,
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let making = self.phase == CeBombPhase::MakeMiniBombs;
        // Advance only on verified feedback. Each tick sends at most one input.
        loop {
            match self.base_filter {
                BaseFilter::Reset => {
                    self.base_filter = BaseFilter::Rarity;
                    self.base_filter_scrolls = 0;
                    let tap = find_button(boxes, &["回到初始设定"], [80., 580., 380., 690.])
                        .unwrap_or(FILTER_RESET_POS);
                    return self.tap_and_retry(tap, dry, dev, "ce_base_filter_reset");
                }
                BaseFilter::Rarity => {
                    let Some(star) = self.picker_mode().target_rarity() else {
                        return self.unsafe_materials("无法确定基底目标星级");
                    };
                    if !rarity_visible(boxes, text) {
                        return self.scroll_base_filter(true, dry, dev);
                    }
                    match rarity_change(frame, boxes, star) {
                        Ok(Some(tap)) => {
                            return self.tap_and_retry(tap, dry, dev, "ce_base_filter_rarity")
                        }
                        Err(why) => return self.wait_verified(why),
                        Ok(None) => {
                            self.base_filter = BaseFilter::Evolution;
                            self.base_filter_scrolls = 0;
                        }
                    }
                }
                BaseFilter::Evolution | BaseFilter::Enhancement => {
                    let evolution = self.base_filter == BaseFilter::Evolution;
                    let (label, detail) = match (evolution, making) {
                        (true, true) => ("未进化", "ce_base_filter_unmlb"),
                        (true, false) => ("已最大进化", "ce_base_filter_mlb"),
                        (false, true) => ("未强化", "ce_base_filter_unenhanced"),
                        (false, false) => ("可强化", "ce_base_filter_enhanceable"),
                    };
                    let Some(tap) = find_button(boxes, &[label], [140., 120., 1040., 565.]) else {
                        if text.contains("所持状况") {
                            return self.wait_verified("等待定位基底强化状况");
                        }
                        return self.scroll_base_filter(false, dry, dev);
                    };
                    match is_pill_button_selected(frame, tap.0, tap.1) {
                        Some(false) => return self.tap_and_retry(tap, dry, dev, detail),
                        None => return self.wait_verified("等待确认基底强化状况"),
                        Some(true) => {
                            // Keep finished minis visible alongside Lv.1 bases.
                            self.base_filter = if evolution && !(making && self.saving()) {
                                BaseFilter::Enhancement
                            } else {
                                BaseFilter::Confirm
                            };
                        }
                    }
                }
                BaseFilter::Confirm => {
                    return match filter_outcome(frame, boxes) {
                        FilterOutcome::Empty => self.exhausted_base_page(&[], dry, dev),
                        FilterOutcome::Unknown => self.wait_verified("等待基底筛选结果"),
                        FilterOutcome::Confirm(tap) => {
                            let result =
                                self.tap_and_retry(tap, dry, dev, "ce_base_filter_confirm");
                            if matches!(result, OperationRoundResult::Retry { .. }) {
                                self.base_filter = BaseFilter::Applied;
                            }
                            result
                        }
                    }
                }
                BaseFilter::Applied => return self.wait_verified("等待基底筛选弹窗关闭"),
            }
        }
    }

    fn scroll_base_filter(
        &mut self,
        top: bool,
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if self.base_filter_scrolls >= 3 {
            return self.wait_verified("等待定位基底筛选项");
        }
        self.base_filter_scrolls += 1;
        let (from, to, name) = if top {
            (230, 520, "top")
        } else {
            (500, 230, "status")
        };
        if !dry {
            if let Err(err) = dev.swipe(640, from, 640, to, 360) {
                return OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                };
            }
        }
        self.guard.trigger_cooldown();
        OperationRoundResult::Retry {
            wait_ms: 450,
            tap: None,
            detail: format!("ce_base_filter_scroll_{name}_{}", self.base_filter_scrolls),
        }
    }
}
