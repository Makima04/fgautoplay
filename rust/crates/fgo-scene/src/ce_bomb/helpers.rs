//! Pure OCR and pixel helpers for the CE Bomb picker and enhance screens.

use super::*;

pub(super) fn join_text(boxes: &[OcrBox]) -> String {
    boxes
        .iter()
        .map(|b| b.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

pub(super) fn find_button(boxes: &[OcrBox], labels: &[&str], roi: [f64; 4]) -> Option<(i32, i32)> {
    let [x0, y0, x1, y1] = roi;
    boxes
        .iter()
        .find(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            cx >= x0
                && cx <= x1
                && cy >= y0
                && cy <= y1
                && labels.iter().any(|lbl| b.text.trim().contains(lbl))
        })
        .map(|b| {
            (
                (0.5 * (b.x0 + b.x1)).round() as i32,
                (0.5 * (b.y0 + b.y1)).round() as i32,
            )
        })
}

pub(super) fn find_centered_close_modal(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes
        .iter()
        .find(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            cx >= 480.0 && cx <= 800.0 && cy >= 510.0 && cy <= 670.0 && b.text.trim() == "关闭"
        })
        .map(|b| {
            (
                (0.5 * (b.x0 + b.x1)).round() as i32,
                (0.5 * (b.y0 + b.y1)).round() as i32,
            )
        })
}

pub(super) fn has_ce_confirm_modal(full_text: &str) -> bool {
    full_text.contains("决定")
        && contains_any(
            full_text,
            &["是否进行强化合成", "是否进行概念礼装强化", "确认强化"],
        )
}

pub(super) fn is_ce_result_banner(full_text: &str) -> bool {
    result_banner(full_text).is_some()
}

pub(super) fn result_banner(full_text: &str) -> Option<&'static str> {
    [
        "请点击游戏界面",
        "点击游戏界面",
        "极大成功",
        "大成功",
        "LEVEL UP",
        "突破上限",
    ]
    .into_iter()
    .find(|label| full_text.contains(label))
}

/// The game filter selects rarity and evolution. Verify the exact cap on
/// both screens so a stale filter or a clipped digit can't authorize feeding.
pub(super) fn eligible_base(mode: CeBombBaseMode, phase: CeBombPhase, (level, cap): (u8, u8)) -> bool {
    if mode == CeBombBaseMode::CurrentSelected || level == 0 || level >= cap {
        return false;
    }
    match phase {
        CeBombPhase::MakeMiniBombs => matches!(
            (mode, level, cap),
            (CeBombBaseMode::TwoStageStar1, 1, 10) | (CeBombBaseMode::TwoStageStar2, 1, 15)
        ),
        CeBombPhase::FeedBigBomb | CeBombPhase::Direct => cap == mode.big_bomb_cap(),
    }
}

#[derive(Debug, Clone)]
pub(super) struct PickerCard {
    pub(super) slot: usize,
    pub(super) tap: (i32, i32),
    pub(super) pair: (u8, u8),
}

// In logical coordinates, the card centers are 187px apart. The level
// label sits in the upper right of each card, above its safe tap point.
pub(super) fn picker_label(b: &OcrBox) -> Option<(usize, i32)> {
    let x = (b.x0 + b.x1) / 2.0;
    let y = b.cy().round() as i32;
    if !(190..=660).contains(&y) || b.x1 - b.x0 > 150.0 {
        return None;
    }
    let col = (0..5).find(|&c| (x - (185 + c * 187) as f64).abs() <= 46.0)?;
    Some((col, y))
}

pub(super) fn picker_pair(text: &str) -> Option<(u8, u8)> {
    let clean = text
        .split_whitespace()
        .collect::<String>()
        .replace('／', "/");
    let digits = clean.trim_start_matches("等级").trim_start_matches("等級");
    let (cur, cap) = digits.split_once('/')?;
    if !cur.bytes().chain(cap.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (cur, cap) = (cur.parse::<u8>().ok()?, cap.parse::<u8>().ok()?);
    (cur > 0 && cur <= cap && cap <= 100).then_some((cur, cap))
}

pub(super) fn picker_cards(frame: &RgbImage, boxes: &[OcrBox]) -> Vec<PickerCard> {
    // Derive the row offset from the current page, including after a partial swipe.
    // If full-frame Vision misses all labels, cover the grid in one ROI.
    let anchor = boxes
        .iter()
        .filter_map(|b| {
            let (_, y) = picker_label(b)?;
            picker_pair(&b.text).map(|_| y)
        })
        .min();
    let rois = match anchor {
        Some(y) => (190 + (y - 190) % 200..=660)
            .step_by(200)
            .map(|cy| [80, (cy - 40) as u32, 995, (cy + 40) as u32])
            .collect::<Vec<_>>(),
        None => vec![[80, 170, 995, 700]],
    };
    let mut labels = crate::vision_ocr::ocr_rois_logical_batched(frame, &rois);
    // Busy CE art can make Vision merge 等级 into the digits. Re-read
    // only affected rows at higher resolution, keeping conflicting reads.
    for [_, y, _, _] in rois.iter().filter(|r| r[3] - r[1] == 80) {
        let cy = *y + 40;
        let incomplete = boxes.iter().any(|b| {
            let Some((col, line)) = picker_label(b) else {
                return false;
            };
            line.abs_diff(cy as i32) < 32
                && b.text.contains('/')
                && picker_pair(&b.text).is_none()
                && !labels.iter().any(|l| {
                    picker_label(l).is_some_and(|(c, y)| c == col && line.abs_diff(y) < 32)
                        && picker_pair(&l.text).is_some()
                })
        });
        if incomplete {
            labels.extend(crate::vision_ocr::ocr_roi_logical(
                frame,
                80,
                cy - 35,
                995,
                cy + 32,
                3,
            ));
        }
    }
    let mut observations = boxes
        .iter()
        .chain(&labels)
        .filter_map(|b| {
            let (col, y) = picker_label(b)?;
            Some((y, col, picker_pair(&b.text)?))
        })
        .collect::<Vec<_>>();
    observations.sort_unstable();
    let mut cards = Vec::new();
    let mut rows = observations.as_slice();
    let mut row = 0;
    while let Some(&(top, _, _)) = rows.first() {
        let end = rows.partition_point(|&(y, _, _)| y - top < 32);
        let (line, rest) = rows.split_at(end);
        for col in 0..5 {
            let mut reads = line.iter().filter(|&&(_, c, _)| c == col);
            let Some(&(y, _, pair)) = reads.next() else {
                continue;
            };
            // Conflicting full-frame and regional readings are unsafe.
            if reads.any(|&(_, _, other)| pair != other) {
                continue;
            }
            cards.push(PickerCard {
                slot: row * 5 + col,
                tap: (157 + col as i32 * 187, (y + 70).min(685)),
                pair,
            });
        }
        rows = rest;
        row += 1;
    }
    cards
}

pub(super) fn projected_level(boxes: &[OcrBox]) -> Option<(u8, u8)> {
    boxes
        .iter()
        .filter(|b| (810.0..=1010.0).contains(&b.x0) && (440.0..=490.0).contains(&b.cy()))
        .find_map(|b| picker_pair(&b.text))
}

pub(super) fn parse_ce_level_pair(boxes: &[OcrBox]) -> Option<(u8, u8)> {
    for b in boxes {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if !(380.0..=620.0).contains(&cx) || !(440.0..=515.0).contains(&cy) {
            continue;
        }
        let cleaned = b
            .text
            .trim()
            .replace(' ', "")
            .replace("Lv.", "")
            .replace("LV.", "")
            .replace("等级", "")
            .replace("等級", "");
        let Some((l, r)) = cleaned.split_once('/') else {
            continue;
        };
        let left_rev: String = l.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
        let left: String = left_rev.chars().rev().collect();
        let right: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        let (Ok(cur), Ok(cap)) = (left.parse::<u8>(), right.parse::<u8>()) else {
            continue;
        };
        if (1..=100).contains(&cur) && (10..=100).contains(&cap) && cur <= cap {
            return Some((cur, cap));
        }
    }
    parse_left_level_pair(boxes)
}

pub(super) fn is_ce_base_selected(boxes: &[OcrBox], full_text: &str) -> bool {
    if contains_any(full_text, &["请先选择", "点击选择"]) {
        return false;
    }
    parse_ce_level_pair(boxes).is_some()
        || find_button(boxes, &["重新选择", "变更"], [150.0, 0.0, 350.0, 95.0]).is_some()
        || contains_any(
            full_text,
            &["请点击", "强化所需量子", "无法继续强化", "重新选择概念礼装"],
        )
}

pub(super) fn has_remove_badge_in_slot0(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        cx >= 80.0 && cx <= 280.0 && cy >= 240.0 && cy <= 400.0 && b.text.trim().contains("卸除")
    })
}

pub(super) fn has_any_picker_card_outside_slot0(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        let in_other_slots = (cx >= 275.0 && cx <= 990.0 && cy >= 170.0 && cy <= 690.0)
            || (cx >= 80.0 && cx <= 990.0 && cy >= 395.0 && cy <= 690.0);
        in_other_slots && contains_any(b.text.trim(), &["等级", "礼装", "经验", "/"])
    })
}

/// Returns `Some(true)` when a picker grid slot `(lx, ly)` shows smooth empty background,
/// `Some(false)` when a CE card with crisp artwork/borders is present, or `None` on blank stubs.
pub(super) fn is_picker_slot_blank(frame: &RgbImage, lx: i32, ly: i32) -> Option<bool> {
    let (w, h) = frame.dimensions();
    if w < 160 || h < 90 {
        return None;
    }
    let sx = w as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = h as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let mut sum_luma = 0u64;
    let mut sum_edge = 0u64;
    let mut count = 0u64;
    let step_px = (4.0 * sx).round().max(1.0) as i32;
    for dx in (-44..=40).step_by(4) {
        for dy in (-52..=52).step_by(4) {
            let px = ((lx + dx) as f64 * sx).round() as i32;
            let py = ((ly + dy) as f64 * sy).round() as i32;
            if px >= 0 && py >= 0 && (px + step_px) < w as i32 && (py as u32) < h {
                let p1 = frame.get_pixel(px as u32, py as u32);
                let p2 = frame.get_pixel((px + step_px) as u32, py as u32);
                sum_luma += p1[0] as u64 + p1[1] as u64 + p1[2] as u64;
                let edge = p1[0].abs_diff(p2[0]) as u64
                    + p1[1].abs_diff(p2[1]) as u64
                    + p1[2].abs_diff(p2[2]) as u64;
                sum_edge += edge;
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let mean_luma = sum_luma as f64 / (count as f64 * 3.0);
    if mean_luma < 15.0 {
        return None;
    }
    let mean_edge = sum_edge as f64 / (count as f64 * 3.0);
    Some(mean_edge < 8.5)
}

/// Detect whether a modal toggle pill at logical `(lx, ly)` is selected (white/silver)
/// vs unselected (deep blue). Returns `None` on blank/uninitialized frames (e.g. unit-test stubs).
pub(super) fn is_pill_button_selected(frame: &RgbImage, lx: i32, ly: i32) -> Option<bool> {
    let (w, h) = frame.dimensions();
    if w < 160 || h < 90 {
        return None;
    }
    let sx = w as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = h as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;
    let mut count = 0u64;
    for dx in (-44..=-26).chain(26..=44) {
        for dy in (-10..=10).step_by(2) {
            let px = ((lx + dx) as f64 * sx).round() as i32;
            let py = ((ly + dy) as f64 * sy).round() as i32;
            if px >= 0 && py >= 0 && (px as u32) < w && (py as u32) < h {
                let p = frame.get_pixel(px as u32, py as u32);
                sum_r += p[0] as u64;
                sum_g += p[1] as u64;
                sum_b += p[2] as u64;
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let mr = sum_r as f64 / count as f64;
    let mg = sum_g as f64 / count as f64;
    let mb = sum_b as f64 / count as f64;
    if mr < 30.0 && mg < 30.0 && mb < 30.0 {
        return None;
    }
    if mr >= 150.0 && (mb - mr) <= 35.0 {
        Some(true)
    } else if mr < 120.0 && (mb - mr) >= 35.0 {
        Some(false)
    } else {
        None
    }
}
