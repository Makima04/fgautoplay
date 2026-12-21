//! Phase two never uses recommended enhanced fodder: even a single-rarity
//! recommendation includes other MLB bases. Pick only finished mini bombs.
use super::filter::{filter_outcome, rarity_change, rarity_visible, FilterOutcome};
use super::*;

#[derive(Debug, Clone, Default)]
pub(super) struct MergePicker {
    pub(super) filter: MaterialFilter,
    pub(super) selected: u32,
    pub(super) submitted: bool,
    expected: Option<(i32, i32)>,

    settling: Option<Vec<PickerCard>>,
}

// Each visit to the material picker gets a fresh filter. The base picker
// can have a different rarity (e.g. two-star minis feeding a one-star base).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum MaterialFilter {
    #[default]
    Pending,
    Reset,
    Applied(u8),
    CancellingEmpty,
}

impl MergePicker {
    pub(super) fn verified_count(&self, rarity: u8) -> Option<u32> {
        (self.filter == MaterialFilter::Applied(rarity)
            && self.submitted
            && self.expected.is_none()
            && (1..=20).contains(&self.selected))
        .then_some(self.selected)
    }
}

pub(super) fn is_mini(mode: CeBombBaseMode, pair: (u8, u8)) -> bool {
    matches!(
        (mode, pair),
        (CeBombBaseMode::TwoStageStar1, (10, 10)) | (CeBombBaseMode::TwoStageStar2, (15, 15))
    )
}

// Requiring a second verified unused card on the same frame preserves a
// future base even after a scroll, without trusting a cached inventory count.
fn reserved_pick<'a>(
    mut cards: impl Iterator<Item = &'a PickerCard>,
    reserve: bool,
) -> Option<&'a PickerCard> {
    let first = cards.next()?;
    if reserve {
        cards.next()?;
    }
    Some(first)
}

fn count(boxes: &[OcrBox]) -> Option<u32> {
    boxes.iter().find_map(|b| {
        if !(100.0..=155.0).contains(&b.cy()) || !(435.0..=710.0).contains(&((b.x0 + b.x1) / 2.0)) {
            return None;
        }
        let text = b.text.replace([' ', '　'], "").replace('／', "/");
        let n = text
            .strip_suffix("/20")?
            .rsplit([':', '：'])
            .next()?
            .parse()
            .ok()?;
        (n <= 20).then_some(n)
    })
}

// The game draws a mint outline on both vertical edges of a selected card.
// Check the outline independently of the OCR counter so a missed tap,
// shifted list or stale frame cannot silently advance the selection.
fn marked(frame: &RgbImage, (x, y): (i32, i32)) -> bool {
    let (w, h) = frame.dimensions();
    if w == 0 || h == 0 {
        return false;
    }
    [-1, 1].into_iter().all(|side| {
        (-40..=10)
            .step_by(5)
            .filter(|&dy| {
                (74..=85).any(|dx| {
                    let px = (x + side * dx) as u32 * w / 1280;
                    let py = (y + dy) as u32 * h / 720;
                    let [r, g, b] = frame.get_pixel(px, py).0;
                    g > 175 && b > 150 && r.saturating_add(55) < g
                })
            })
            .count()
            >= 6
    })
}

// Foil shimmer changes the whole-frame pixel difference while the grid is
// stationary. Match the visible labels, allowing a few OCR misses.
fn same_grid(previous: &[PickerCard], current: &[PickerCard]) -> bool {
    let matches = current
        .iter()
        .filter(|c| {
            previous
                .iter()
                .any(|p| p.pair == c.pair && p.tap.0 == c.tap.0 && p.tap.1.abs_diff(c.tap.1) <= 4)
        })
        .count();
    matches > 0 && matches * 2 >= previous.len().max(current.len())
}

impl CeBombOp {
    pub(super) fn wait_verified(&mut self, why: &'static str) -> OperationRoundResult {
        if self.guard.record_retry(why).is_err() {
            return self.unsafe_materials(why);
        }
        OperationRoundResult::Wait {
            wait_ms: 350,
            detail: why.into(),
        }
    }

    pub(super) fn unsafe_materials(&mut self, why: &'static str) -> OperationRoundResult {
        self.finish_with(CeBombStopReason::UnsafeMaterials { detail: why })
    }

    pub(super) fn material_rarity(&self) -> Option<u8> {
        match self.phase {
            CeBombPhase::MakeMiniBombs => self.stock.fodder,
            CeBombPhase::FeedBigBomb => self.mini_mode().target_rarity(),
            CeBombPhase::Direct => None,
        }
        .filter(|r| matches!(r, 1 | 2))
    }

    pub(super) fn step_material_filter(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        text: &str,
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let Some(target) = self.material_rarity() else {
            return self.unsafe_materials("无法确定素材目标星级");
        };
        let Some(picker) = self.merge_picker.as_mut() else {
            return self.unsafe_materials("素材筛选缺少本轮选材记录");
        };
        if picker.selected != 0 || picker.expected.is_some() || picker.submitted {
            return self.unsafe_materials("选材过程中筛选条件发生变化");
        }
        match picker.filter {
            MaterialFilter::Pending if self.stock.last_material_rarity == Some(target) => {
                // Still check all five switches on this visit, without undoing the previous filter.
                picker.filter = MaterialFilter::Reset;
            }
            MaterialFilter::CancellingEmpty => return self.wait_verified("等待退出空筛选"),
            MaterialFilter::Pending => {
                let reset = find_button(boxes, &["回到初始设定"], [80., 580., 380., 690.])
                    .unwrap_or(FILTER_RESET_POS);
                picker.filter = MaterialFilter::Reset;
                return self.tap_and_retry(reset, dry, dev, "ce_material_filter_reset");
            }
            MaterialFilter::Applied(_) => return self.wait_verified("等待素材筛选生效"),
            MaterialFilter::Reset => {}
        }
        if !rarity_visible(boxes, text) {
            if self.guard.record_retry("ce_material_filter_top").is_err() {
                return self.unsafe_materials("无法定位素材稀有度选项");
            }
            if !dry {
                if let Err(err) = dev.swipe(640, 230, 640, 520, 360) {
                    return OperationRoundResult::Fail {
                        reason: format!("device_error:{err}"),
                    };
                }
            }
            self.guard.trigger_cooldown();
            return OperationRoundResult::Retry {
                wait_ms: 450,
                tap: None,
                detail: "ce_material_filter_top".into(),
            };
        }
        match rarity_change(frame, boxes, target) {
            Ok(Some(tap)) => return self.tap_and_retry(tap, dry, dev, "ce_material_filter_rarity"),
            Err(why) => return self.wait_verified(why),
            Ok(None) => {}
        }
        let confirm = match filter_outcome(frame, boxes) {
            FilterOutcome::Confirm(tap) => tap,
            FilterOutcome::Unknown => return self.wait_verified("等待素材筛选结果"),
            FilterOutcome::Empty => {
                let Some(cancel) = find_button(boxes, &["取消"], [705., 580., 930., 690.]) else {
                    return self.wait_verified("等待取消空素材筛选");
                };
                self.merge_picker.as_mut().unwrap().filter = MaterialFilter::CancellingEmpty;
                return self.tap_and_retry(cancel, dry, dev, "cancel_empty_ce_material_filter");
            }
        };
        let result = self.tap_and_retry(confirm, dry, dev, "ce_material_filter_confirm");
        if matches!(result, OperationRoundResult::Retry { .. }) {
            self.merge_picker.as_mut().unwrap().filter = MaterialFilter::Applied(target);
            self.stock.last_material_rarity = Some(target);
        }
        result
    }

    pub(super) fn select_minis(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let Some(mut picker) = self.merge_picker.take() else {
            return self.unsafe_materials("素材选择页缺少本轮基底记录");
        };
        let outcome = self.advance_picker(&mut picker, frame, boxes, dry, dev);
        if !self.stock.leaving_materials {
            self.merge_picker = Some(picker);
        }
        outcome
    }

    fn advance_picker(
        &mut self,
        picker: &mut MergePicker,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if picker.submitted {
            return self.wait_verified("等待素材选择返回");
        }
        let Some(n) = count(boxes).or_else(|| {
            count(&crate::vision_ocr::ocr_roi_logical(
                frame, 435, 100, 710, 155, 2,
            ))
        }) else {
            return self.wait_verified("无法读取已选素材数量");
        };
        let Some(target_rarity) = self.material_rarity() else {
            return self.unsafe_materials("无法确定素材目标星级");
        };
        if picker.filter == MaterialFilter::CancellingEmpty {
            if n != 0 {
                return self.unsafe_materials("空筛选返回时发现预选素材");
            }
            return self.leave_empty_materials(boxes, dry, dev);
        }
        if picker.filter != MaterialFilter::Applied(target_rarity) {
            if n != 0 {
                return self.unsafe_materials("请清空已有素材");
            }
            if picker.filter != MaterialFilter::Pending {
                return self.wait_verified("等待素材星级筛选完成");
            }
            let Some(filter) = find_button(boxes, &["筛选"], [880., 90., 1050., 175.]) else {
                return self.wait_verified("等待素材筛选入口");
            };
            return self.tap_and_retry(filter, dry, dev, "open_ce_material_filter");
        }
        if let Some(tap) = picker.expected {
            if n == picker.selected {
                return self.wait_verified("等待已选数增加");
            }
            if n != picker.selected + 1 || !marked(frame, tap) {
                return self.unsafe_materials("素材数量或选中卡位与预期不符");
            }
            picker.selected = n;
            picker.expected = None;
            self.guard.reset();
        } else if n != picker.selected {
            return self.unsafe_materials("检测到非本轮选择的素材");
        }

        let raw = self.phase == CeBombPhase::MakeMiniBombs;
        let target = if raw {
            20
        } else {
            self.cfg.mini_bombs_per_merge.min(20)
        };
        if n < target {
            let cards = picker_cards(frame, boxes);
            if let Some(previous) = picker.settling.take() {
                if previous.is_empty() || !same_grid(&previous, &cards) {
                    picker.settling = Some(cards);
                    return self.wait_verified("等待素材翻页稳定");
                }
            }
            let candidates = cards.iter().filter(|c| {
                if c.tap.1 >= 650 || marked(frame, c.tap) {
                    return false;
                }
                if !raw {
                    return is_mini(self.mini_mode(), c.pair);
                }
                matches!(
                    (self.stock.fodder, c.pair),
                    (Some(1), (1, 10)) | (Some(2), (1, 15))
                ) && !boxes.iter().any(|b| {
                    ((b.x0 + b.x1) / 2. - c.tap.0 as f64).abs() < 90.
                        && (b.cy() - c.tap.1 as f64).abs() < 70.
                        && contains_any(&b.text, &["突破", "界限", "锁定"])
                })
            });
            if let Some(card) = reserved_pick(candidates, raw) {
                picker.expected = Some(card.tap);
                let mut result = self.tap_and_retry(card.tap, dry, dev, "pick_ce_finished_mini");
                if let OperationRoundResult::Retry { detail, .. } = &mut result {
                    *detail = format!(
                        "{} 已核对 {n}/{target}，第 {} 格 Lv.{}/{}",
                        if raw {
                            "pick_ce_unenhanced_reserved"
                        } else {
                            "pick_ce_finished_mini"
                        },
                        card.slot + 1,
                        card.pair.0,
                        card.pair.1
                    );
                }
                return result;
            }
            if let Some(mut result) = self.advance_scan(frame, &cards, false, dry, dev) {
                if let OperationRoundResult::Retry { detail, .. } = &mut result {
                    picker.settling = Some(Vec::new());
                    *detail = format!(
                        "scroll_ce_mini_materials page={} selected={n}",
                        self.scan.pages
                    );
                }
                return result;
            }
        }
        if n == 0 {
            return self.leave_empty_materials(boxes, dry, dev);
        }
        let Some(tap) = find_button(boxes, &["决定"], [1020., 600., 1270., 710.]) else {
            return self.wait_verified("等待素材选择决定按钮");
        };
        let result = self.tap_and_retry(
            tap,
            dry,
            dev,
            if raw {
                "preview_ce_reserved_fodder"
            } else {
                "preview_ce_mini_merge"
            },
        );
        picker.submitted = matches!(result, OperationRoundResult::Retry { .. });
        if picker.submitted && !raw {
            // A short batch is only submitted after advance_scan proved both ends.
            self.stock.minis_exhausted = n < target;
        }
        result
    }

    fn leave_empty_materials(
        &mut self,
        boxes: &[OcrBox],
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let Some(close) = find_button(boxes, &["关闭", "返回"], [0., 0., 180., 95.]) else {
            return self.wait_verified("等待退出空素材页");
        };
        let label = if self.phase == CeBombPhase::MakeMiniBombs {
            self.lower_tier();
            "leave_reserved_fodder_tier"
        } else {
            self.stock.minis_exhausted = true;
            self.mini_bombs_batch = 0;
            "leave_empty_mini_stock"
        };
        self.stock.leaving_materials = true;
        self.tap_and_retry(close, dry, dev, label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_labels_allow_shimmer_but_reject_motion() {
        let card = |y| PickerCard {
            slot: 2,
            tap: (531, y),
            pair: (10, 10),
        };
        assert!(same_grid(&[card(343), card(542)], &[card(342), card(540)]));
        assert!(!same_grid(&[card(343)], &[card(300)]));
        assert!(!same_grid(&[], &[]));
        assert!(!is_mini(CeBombBaseMode::TwoStageStar1, (10, 50)));
        assert!(!is_mini(CeBombBaseMode::TwoStageStar2, (15, 55)));
        assert!(is_mini(CeBombBaseMode::TwoStageStar2, (15, 15)));
    }
}
