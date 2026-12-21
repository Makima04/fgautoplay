//! Shared small OCR-box and text matching utilities used across `fgo-scene`.

use crate::vision_ocr::OcrBox;

/// Rounded center coordinates of an OCR box in logical pixels.
pub(crate) fn box_center(b: &OcrBox) -> (i32, i32) {
    (
        (0.5 * (b.x0 + b.x1)).round() as i32,
        (0.5 * (b.y0 + b.y1)).round() as i32,
    )
}

/// Returns true if `haystack` contains any substring from `needles`.
pub(crate) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Trims each OCR box's text, skips empty segments, and joins with single spaces.
pub(crate) fn join_text(boxes: &[OcrBox]) -> String {
    boxes
        .iter()
        .map(|b| b.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Finds a button whose center falls inside `roi` (`[x0, y0, x1, y1]`), preferring an exact
/// label match before falling back to substring matching.
pub(crate) fn find_button_exact_first(
    boxes: &[OcrBox],
    labels: &[&str],
    roi: [f64; 4],
) -> Option<(i32, i32)> {
    let [x0, y0, x1, y1] = roi;
    let pick = |exact: bool| {
        boxes.iter().find(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            if cx < x0 || cx > x1 || cy < y0 || cy > y1 {
                return false;
            }
            let t = b.text.trim();
            labels
                .iter()
                .any(|&lbl| if exact { t == lbl } else { t.contains(lbl) })
        })
    };
    pick(true).or_else(|| pick(false)).map(box_center)
}

/// Finds the first button inside `roi` (`[x0, y0, x1, y1]`) whose trimmed text contains any label.
pub(crate) fn find_button_contains(
    boxes: &[OcrBox],
    labels: &[&str],
    roi: [f64; 4],
) -> Option<(i32, i32)> {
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
        .map(box_center)
}

pub(crate) fn parse_slash_pair(text: &str) -> Option<(u8, u8)> {
    let cleaned = text
        .replace(' ', "")
        .replace("Lv.", "")
        .replace("LV.", "")
        .replace("等级", "")
        .replace("等級", "");
    let (l, r) = cleaned.split_once('/')?;
    let left: String = l.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
    let left: String = left.chars().rev().collect();
    let right: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
    let cur = left.parse::<u8>().ok()?;
    let cap = right.parse::<u8>().ok()?;
    if (1..=120).contains(&cur) && (20..=120).contains(&cap) && cur <= cap {
        Some((cur, cap))
    } else {
        None
    }
}

/// Parse the current `cur/cap` level strictly from the LEFT result half of the enhance screen
/// (`x ∈ [380..620], y ∈ [440..515]`) so right-side ember previews (`25/25`) and icons (`1/1`)
/// are never misread as the current level.
pub fn parse_left_level_pair(boxes: &[OcrBox]) -> Option<(u8, u8)> {
    for b in boxes {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        if !(380.0..=620.0).contains(&cx) || !(440.0..=515.0).contains(&cy) {
            continue;
        }
        if let Some(pair) = parse_slash_pair(&b.text) {
            return Some(pair);
        }
    }
    None
}
