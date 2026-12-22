//! Keep the result of a FreeFarm card tap across overlays until the list settles or we leave it.

use super::{DeviceIo, OcrBox, Screen, DIALOG_STUCK_LIMIT};
use crate::ocr_utils::box_center;

type Action = (String, Option<(i32, i32)>, Option<String>, String);

pub(super) struct FarmSelection {
    pub(super) row_y: i32,
    background: Vec<String>,
    notices: Vec<String>,
    closing: bool,
    wait_ticks: u32,
}

fn stop(reason: &str, detail: String) -> Action {
    (reason.into(), None, Some(reason.into()), detail)
}

fn normalized(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

impl FarmSelection {
    pub(super) fn new(row_y: i32) -> Self {
        Self {
            row_y,
            background: vec![],
            notices: vec![],
            closing: false,
            wait_ticks: 0,
        }
    }

    pub(super) fn sent(&mut self, boxes: &[OcrBox]) {
        self.background = boxes.iter().map(|b| normalized(&b.text)).collect();
        self.closing = false;
        self.wait_ticks = 0;
    }

    pub(super) fn same_row(&self, target: Option<(i32, i32)>) -> bool {
        // The keyword / unique last-run marker was rechecked by the picker. Use its
        // original card band, never the offset tap position, to rule out a row jump.
        target
            .is_some_and(|(_, y)| self.row_y.abs_diff(y) < crate::ocr_screen::FARM_CARD_BAND_RADIUS)
    }

    pub(super) fn notice(
        &mut self,
        boxes: &[OcrBox],
        close: Option<(i32, i32)>,
        device: &mut dyn DeviceIo,
    ) -> Result<Action, fgo_device::DeviceError> {
        // Only the OCR classifier's exact centered 关闭 button can dismiss a notice.
        let Some((x, y)) = close else {
            return Ok(stop("farm_selection_stuck", "missing_close_button".into()));
        };
        let body: String = boxes
            .iter()
            .filter(|b| {
                let (cx, cy) = box_center(b);
                (240..=1040).contains(&cx) && (150..y).contains(&cy)
            })
            .map(|b| normalized(&b.text))
            .filter(|s| !self.background.contains(s))
            .collect();
        let text = if body.is_empty() { "未知" } else { &body };
        let detail = format!("free_farm row={} close=({x},{y}) notice={text}", self.row_y);

        if self.closing {
            return Ok(self.wait(detail));
        }
        // A second unreadable notice cannot be safely distinguished from the first.
        if self
            .notices
            .iter()
            .any(|old| old.is_empty() || body.is_empty() || old == &body)
        {
            return Ok(stop("farm_notice_blocked", detail));
        }
        device.tap(x, y)?;
        self.notices.push(body);
        self.closing = true;
        self.wait_ticks = 0;
        Ok(("confirm".into(), close, None, detail))
    }

    fn wait(&mut self, detail: String) -> Action {
        self.wait_ticks += 1;
        if self.wait_ticks >= DIALOG_STUCK_LIMIT {
            stop("farm_selection_stuck", detail)
        } else {
            ("wait".into(), None, None, detail)
        }
    }

    pub(super) fn wait_for_list(&mut self, screen: Screen, streak: u32) -> Option<Action> {
        match screen {
            Screen::QuestDetail if streak >= 2 => None,
            Screen::Unknown | Screen::Movie if !self.closing => {
                // Runner liveness owns the timeout. Don't probe an unknown overlay by tapping it.
                Some(("wait".into(), None, None, String::new()))
            }
            Screen::QuestDetail | Screen::EmptySpot | Screen::Unknown | Screen::Movie => {
                Some(self.wait(format!("free_farm awaiting_list screen={screen:?}")))
            }
            _ => None,
        }
    }
}
