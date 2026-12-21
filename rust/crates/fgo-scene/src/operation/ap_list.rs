//! Read one AP list viewport. Only a row on the current frame can authorize a tap.
use super::{ApRecoveryOp, OcrBox};

#[derive(Clone, Copy, Debug)]
pub(super) struct Row<'a> {
    pub name: &'a OcrBox,
    pub stock: Option<u32>,
    pub cost: Option<u32>,
}

impl Row<'_> {
    pub fn usable(&self) -> Option<bool> {
        match self.stock? {
            0 => Some(false),
            n => Some(n >= self.cost?),
        }
    }
}

fn consistent(mut values: impl Iterator<Item = u32>) -> Option<u32> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

fn cost(text: &str) -> Option<u32> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .collect();
    let amount = text.strip_prefix("消耗")?.split_once(['个', '個'])?.0;
    amount.parse().ok().filter(|&n| n > 0)
}

pub(super) fn scan(boxes: &[OcrBox]) -> [Option<Row<'_>>; 4] {
    std::array::from_fn(|kind| {
        let name = boxes.iter().find(|b| {
            (160.0..=575.0).contains(&b.cy())
                && (400.0..700.0).contains(&b.x0)
                && !ApRecoveryOp::is_excluded_apple_box(&b.text)
                && ApRecoveryOp::kind_keywords(kind)
                    .iter()
                    .any(|k| b.text.contains(k))
        })?;
        let stock = consistent(
            boxes
                .iter()
                .filter(|b| {
                    (b.cy() - name.cy()).abs() <= 35.
                        && ((700.0..1000.0).contains(&b.x0) || std::ptr::eq(*b, name))
                })
                .filter_map(|b| ApRecoveryOp::parse_count_text(&b.text)),
        );
        // The second line belongs to this card, not to the next title.
        let cost = consistent(
            boxes
                .iter()
                .filter(|b| {
                    (35.0..=95.0).contains(&(b.cy() - name.cy())) && (b.x0 - name.x0).abs() < 100.
                })
                .filter_map(|b| cost(&b.text)),
        );
        Some(Row { name, stock, cost })
    })
}

use super::{ApRecoveryStage, ApplePolicy, DeviceIo, OperationRoundResult as Result, RgbImage};

impl ApRecoveryOp {
    pub(super) fn select_from_list(
        &mut self,
        frame: Option<&RgbImage>,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> Result {
        let mut rows = scan(boxes);
        // A profile may crop the stock column or the last description. Re-read
        // the list at higher resolution without replacing conflicting readings.
        let enriched;
        if let Some(frame) = frame.filter(|_| {
            rows.iter().all(Option::is_none)
                || rows.iter().flatten().any(|row| row.usable().is_none())
        }) {
            let mut all = boxes.to_vec();
            all.extend(crate::vision_ocr::ocr_roi_logical(
                frame, 420, 120, 995, 570, 2,
            ));
            enriched = all;
            rows = scan(&enriched);
        }
        if rows.iter().all(Option::is_none) {
            return self.unreadable("rows");
        }
        if self.stage == ApRecoveryStage::ConfirmUse {
            if let Some(kind) = self.last_selected_kind.take() {
                self.ignored[kind] = true;
            }
            self.stage = ApRecoveryStage::SelectApple;
        }
        for (kind, row) in rows.iter().enumerate() {
            if let Some(row) = row {
                self.known_counts[kind] = row.stock;
                self.insufficient[kind] = row.usable() == Some(false);
            }
        }
        let mut missed = false;
        let mut cached_empty = None;
        for keys in self.policy.keyword_order() {
            let Some(kind) = Self::kind_from_keywords(keys) else {
                continue;
            };
            if self.insufficient[kind] {
                continue;
            }
            if self.ignored[kind] {
                missed = true;
                continue;
            }
            let Some(row) = rows[kind] else {
                // A known zero can save a trip on subsequent refills, but
                // never use a cached positive count as permission to tap.
                if self.known_counts[kind] == Some(0) {
                    cached_empty.get_or_insert(kind);
                    continue;
                }
                let up = kind == Self::KIND_GOLD
                    || (kind == Self::KIND_SILVER && rows[Self::KIND_GOLD].is_none());
                return self.scroll_list(up, dry_run, device);
            };
            let Some(true) = row.usable() else {
                return self.unreadable(if row.stock.is_none() { "stock" } else { "cost" });
            };
            let tap = (
                ((row.name.x0 + row.name.x1) * 0.5).round() as i32,
                row.name.cy().round() as i32,
            );
            if !dry_run {
                if let Err(err) = device.tap(tap.0, tap.1) {
                    return Result::Fail {
                        reason: format!("device_error:{err}"),
                    };
                }
            }
            self.last_selected_kind = Some(kind);
            self.stage = ApRecoveryStage::ConfirmUse;
            self.guard.trigger_cooldown();
            return Result::Retry {
                wait_ms: 500,
                tap: Some(tap),
                detail: format!(
                    "ap_select_apple({}) stock=[{}] cost={}",
                    row.name.text.trim(),
                    self.stock_summary(),
                    row.cost.unwrap()
                ),
            };
        }
        // A previous cycle's zero is only a navigation hint. Recheck it
        // before declaring every permitted item exhausted.
        if let Some(kind) = cached_empty {
            return self.scroll_list(kind >= Self::KIND_SILVER, dry_run, device);
        }
        Result::Fail {
            reason: if missed {
                "ap_selection_unresponsive"
            } else {
                "ap_empty_no_apple"
            }
            .into(),
        }
    }

    fn unreadable(&mut self, field: &str) -> Result {
        if self.read_guard.record_retry("ap_read").is_err() {
            return Result::Fail {
                reason: format!(
                    "ap_unverified field={field} stock=[{}]",
                    self.stock_summary()
                ),
            };
        }
        Result::Wait {
            wait_ms: 450,
            detail: format!(
                "ap_read_list field={field} stock=[{}]",
                self.stock_summary()
            ),
        }
    }

    fn scroll_list(&mut self, up: bool, dry_run: bool, device: &mut dyn DeviceIo) -> Result {
        if self.guard.record_retry("ap_scroll").is_err() {
            return Result::Fail {
                reason: "ap_scroll_stalled".into(),
            };
        }
        let (start, end) = if up { (240, 520) } else { (500, 220) };
        if !dry_run {
            if let Err(err) = device.swipe(640, start, 640, end, 300) {
                return Result::Fail {
                    reason: format!("device_error:{err}"),
                };
            }
        }
        self.guard.trigger_cooldown();
        let action = if up {
            "ap_scroll_up_for_apple"
        } else if self.policy == ApplePolicy::PreferSmall {
            "ap_scroll_for_small_apple"
        } else {
            "ap_scroll_for_apple"
        };
        Result::Retry {
            wait_ms: 450,
            tap: None,
            detail: format!("{action} stock=[{}]", self.stock_summary()),
        }
    }
}
