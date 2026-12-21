use super::*;
use crate::roster_scanner::{
    picker5_grid_diff, picker5_scrollbar_state, PickerScrollbarState as Bar,
};

#[derive(Debug, Clone, Default)]
pub(super) struct Scan {
    pub(super) pages: u8,
    pub(super) saw_top: bool,
    saw_bottom: bool,
    previous: Option<RgbImage>,
    end_labels: Option<Vec<(usize, (u8, u8))>>,
    stalled: u8,
}

pub(super) fn logical(frame: &RgbImage) -> std::borrow::Cow<'_, RgbImage> {
    if frame.dimensions() == (1280, 720) {
        return std::borrow::Cow::Borrowed(frame);
    }
    std::borrow::Cow::Owned(image::imageops::resize(
        frame,
        1280,
        720,
        image::imageops::FilterType::Triangle,
    ))
}

impl CeBombOp {
    // Called only after trying every eligible label on this page. None means
    // both ends were covered and the last page was read twice.
    pub(super) fn advance_scan(
        &mut self,
        frame: &RgbImage,
        cards: &[PickerCard],
        remove: bool,
        dry: bool,
        dev: &mut dyn DeviceIo,
    ) -> Option<OperationRoundResult> {
        let f = logical(frame);
        let bar = picker5_scrollbar_state(&f);
        let (top, bottom) = match bar {
            Bar::Absent => (true, true),
            Bar::Present { at_top, at_bottom } => (at_top, at_bottom),
            Bar::Unknown => (false, false),
        };
        let empty = bar == Bar::Absent
            && cards.is_empty()
            && (i32::from(remove)..5)
                .all(|c| is_picker_slot_blank(&f, 157 + c * 187, 290) == Some(true));
        if !empty && cards.is_empty() {
            return Some(self.wait_verified("无法读取基底等级，不能判定列表已空"));
        }
        // A missed/conflicting label between known cards must not turn a
        // partially read page into proof that no Lv.1 base remains.
        if bar != Bar::Unknown {
            for row in cards.chunk_by(|a, b| a.slot / 5 == b.slot / 5) {
                let y = row[0].tap.1;
                if y > 650 && !bottom {
                    continue;
                }
                for col in 0..5 {
                    let slot = row[0].slot / 5 * 5 + col;
                    if (remove && slot == 0) || row.iter().any(|c| c.slot == slot) {
                        continue;
                    }
                    if is_picker_slot_blank(&f, 157 + 187 * col as i32, y) != Some(true) {
                        return Some(self.wait_verified("基底卡位等级未读全，等待复核"));
                    }
                }
            }
        }
        let scan = &mut self.scan;
        scan.saw_top |= top;
        scan.saw_bottom |= bottom;
        let stable = scan.previous.as_ref().is_some_and(|prev| {
            picker5_scrollbar_state(prev) == bar
                && picker5_grid_diff(prev, &f).is_some_and(|d| d < 2.0)
                && (195..695)
                    .step_by(4)
                    .all(|y| prev.get_pixel(1010, y)[0].abs_diff(f.get_pixel(1010, y)[0]) < 35)
        });
        if scan.saw_top && scan.saw_bottom && (top || bottom) {
            let labels = cards.iter().map(|c| (c.slot, c.pair)).collect::<Vec<_>>();
            if scan.end_labels.as_ref() == Some(&labels) && stable {
                return None;
            }
            scan.previous = Some(f.into_owned());
            scan.end_labels = Some(labels);
            return Some(self.wait_verified("复核基底列表末页"));
        }
        scan.stalled = if stable { scan.stalled + 1 } else { 0 };
        if scan.stalled >= 2 || scan.pages >= 48 {
            return Some(self.finish_with(CeBombStopReason::RetryLimitExceeded {
                detail: "基底列表无法确认已遍历，停止翻页".into(),
            }));
        }
        // A run resumed at the bottom must search upwards. From the
        // middle, first reach the top, then scan down with overlapping rows.
        let (start, end) = if !scan.saw_top && bar != Bar::Unknown {
            (220, 540)
        } else {
            (540, 220)
        };
        scan.previous = Some(f.into_owned());
        scan.end_labels = None;
        scan.pages += 1;
        self.base_pick_slot_idx = 0;
        self.base_pick_settle_ticks = BASE_PICK_SETTLE_TICKS;
        self.base_pick_prev_frame = Some(frame.clone());
        self.guard.reset();
        if !dry {
            if let Err(err) = dev.swipe(540, start, 540, end, 420) {
                return Some(OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                });
            }
        }
        self.guard.trigger_cooldown();
        Some(OperationRoundResult::Retry {
            wait_ms: 520,
            tap: None,
            detail: format!("scroll_ce_base_picker_page_{}", scan.pages),
        })
    }
}
