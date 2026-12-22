//! Account Servant Roster Scanner (`灵基一览` / `选择从者` / `队伍确认`) &
//! Formation Auto-Slot Substitution (`队伍确认` 自动换人).
//!
//! Mirrors `mystic_code.rs`:
//! - `scan_account_servants`: standalone manual scanner invoked from the GUI ("扫描从者"),
//!   scrolling to the top of `灵基一览` / `选择从者`, scanning owned servants (default Lv >= 60),
//!   and merging them into `config/roster.json`.
//! - `ensure_required_servants_in_formation`: called automatically on `Screen::Formation`
//!   when `BattlePlan::AntiNukeFrontline` requires a specific owned servant (e.g. Castoria `#284`)
//!   who is not currently in the 3 frontline slots. Resets the picker scroll position to the very
//!   top first, then matches the target servant using Atlas face-portrait templates
//!   (`assets/cn/servants/{id}/face_atlas_asc{0..3}.png`) + OCR fallback.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use fgo_battle::{find_exact_profile, lookup_servant_id_by_ocr};
use fgo_device::{DeviceError, DeviceIo};
use image::{
    Rgb, RgbImage,
    imageops::{FilterType, crop_imm, resize},
};

use crate::formation::{
    AccountServantProfile, FORMATION_CONFIRM_EDIT_POS, FORMATION_SLOT_CENTERS, FormationSlotStats,
    RosterCache, detect_support_slot_in_formation, read_frontline_stats,
};
use crate::operation::{GotoScreenOp, OperationRoundResult};
use crate::screen_graph::{NavScreen, classify_nav_screen};
use crate::support::servant_name_matches;
use crate::vision_ocr::{OcrBox, ocr_image};

/// Default back/return button on `选择从者` (top-left `返回`).
pub const PICKER_BACK_POS: (i32, i32) = (95, 42);
/// Top of the right-side scrollbar on `灵基一览` / `选择从者` (1280×720).
pub const PICKER_SCROLLBAR_TOP_POS: (i32, i32) = (1248, 215);
/// Default scroll-down gesture for `灵基一览` / `选择从者` grid/list (drag upward -> move down list).
pub const ROSTER_SCROLL_START: (i32, i32) = (640, 590);
pub const ROSTER_SCROLL_END: (i32, i32) = (640, 210);
/// Reverse swipe gesture to pull `灵基一览` / `选择从者` back to the top (drag downward -> move up list).
pub const ROSTER_SCROLL_UP_START: (i32, i32) = (640, 210);
pub const ROSTER_SCROLL_UP_END: (i32, i32) = (640, 620);
pub const ROSTER_SCROLL_MS: u32 = 420;

const FACE_PATCH_SIDE: usize = 16;
const FACE_MATCH_THRESHOLD: f64 = 0.16;

#[derive(Debug, Clone)]
pub struct RosterScanResult {
    pub screen_kind: String,
    pub pages_scanned: u32,
    pub discovered: Vec<AccountServantProfile>,
    pub updated_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormationSubstituteOutcome {
    /// All required servants are already in frontline slots `0..3`.
    AlreadyPresent,
    /// Successfully substituted `servant_id` into frontline `slot` (`0..3`) and returned to `队伍确认`.
    Substituted { slot: usize, servant_id: i32 },
    /// No replaceable owned frontline slot exists (e.g. all non-support slots already hold required servants).
    NoReplaceableSlot,
    /// Required servant was not found in `选择从者` within scroll budget; returned safely to `队伍确认`.
    NotFound { servant_id: i32 },
}

/// Detect whether OCR boxes belong to `灵基一览` / `选择从者` / `灵基保管室`.
pub fn is_servant_list_screen(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let t = b.text.trim();
        b.cy() < 110.0
            && (t.contains("灵基一览")
                || t.contains("选择从者")
                || t.contains("从者选择")
                || t.contains("灵基保管")
                || t.contains("队伍编制"))
    })
}

/// Detect whether OCR boxes belong to `队伍确认`.
pub fn is_formation_screen(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let t = b.text.trim();
        t.contains("开始任务") || t.contains("队伍确认") || t.contains("队伍编队")
    })
}

/// Parse a level integer (`1..=120`) from a label like `Lv.90`, `Lv100`, `90级`, `等级120`.
pub fn parse_servant_level_token(text: &str) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    let has_marker = upper.contains("LV") || text.contains('级') || text.contains("等级");
    if !has_marker {
        return None;
    }
    let mut digits = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            break;
        }
    }
    let v = digits.parse::<u32>().ok()?;
    (1..=120).contains(&v).then_some(v)
}

/// Extract `(servant_id, Option<level>, center_pos)` entries from OCR boxes on a servant list
/// or picker screen (`灵基一览` / `选择从者`). Pairs each recognized servant name box with the
/// nearest `Lv.xx` box within a compact card radius.
pub fn parse_servant_list_ocr(boxes: &[OcrBox]) -> Vec<(i32, Option<u32>, (i32, i32))> {
    let level_boxes: Vec<(u32, f64, f64)> = boxes
        .iter()
        .filter_map(|b| {
            let cy = b.cy();
            if !(110.0..=660.0).contains(&cy) {
                return None;
            }
            let lv = parse_servant_level_token(&b.text)?;
            Some((lv, 0.5 * (b.x0 + b.x1), cy))
        })
        .collect();

    let mut found: Vec<(i32, Option<u32>, (i32, i32))> = Vec::new();
    for b in boxes {
        let cy = b.cy();
        let cx = 0.5 * (b.x0 + b.x1);
        if !(110.0..=660.0).contains(&cy) || !(40.0..=1240.0).contains(&cx) {
            continue;
        }
        let text = b.text.trim();
        if text.chars().count() < 2 {
            continue;
        }
        let Some(sid) = lookup_servant_id_by_ocr(text, "") else {
            continue;
        };
        let inline_lv = parse_servant_level_token(text);
        let near_lv = inline_lv.or_else(|| {
            level_boxes
                .iter()
                .filter(|&&(_, lx, ly)| (lx - cx).abs() <= 160.0 && (ly - cy).abs() <= 110.0)
                .min_by(|&&(_, ax, ay), &&(_, bx, by)| {
                    let da = (ax - cx).hypot(ay - cy);
                    let db = (bx - cx).hypot(by - cy);
                    da.total_cmp(&db)
                })
                .map(|&(lv, _, _)| lv)
        });
        found.push((sid, near_lv, (cx.round() as i32, cy.round() as i32)));
    }
    found
}

/// Locate a specific `target_servant_id` inside `选择从者` OCR boxes, returning its tap `(x, y)`.
pub fn find_servant_in_picker_ocr(boxes: &[OcrBox], target_servant_id: i32) -> Option<(i32, i32)> {
    // 1. Direct ID match via `parse_servant_list_ocr`.
    for (sid, _, pos) in parse_servant_list_ocr(boxes) {
        if sid == target_servant_id {
            return Some(pos);
        }
    }
    // 2. Fallback: substring match against canonical servant name from `find_exact_profile`.
    let target_name = find_exact_profile(target_servant_id)?.name;
    boxes.iter().find_map(|b| {
        let cy = b.cy();
        let cx = 0.5 * (b.x0 + b.x1);
        if !(110.0..=660.0).contains(&cy) || !(40.0..=1240.0).contains(&cx) {
            return None;
        }
        if servant_name_matches(&b.text, target_name) {
            Some((cx.round() as i32, cy.round() as i32))
        } else {
            None
        }
    })
}

fn downsample_square(img: &RgbImage, x0: u32, y0: u32, side: u32) -> (Vec<f64>, f64) {
    let mut vec = Vec::with_capacity(FACE_PATCH_SIDE * FACE_PATCH_SIDE * 3);
    let mut sq_norm = 0.0_f64;
    let max_x = img.width().saturating_sub(1) as f64;
    let max_y = img.height().saturating_sub(1) as f64;
    let side_f = side.max(1) as f64;
    for ty in 0..FACE_PATCH_SIDE {
        let sy = (y0 as f64 + ((ty as f64 + 0.5) * side_f / FACE_PATCH_SIDE as f64))
            .min(max_y) as u32;
        for tx in 0..FACE_PATCH_SIDE {
            let sx = (x0 as f64 + ((tx as f64 + 0.5) * side_f / FACE_PATCH_SIDE as f64))
                .min(max_x) as u32;
            let p = img.get_pixel(sx, sy).0;
            for c in 0..3 {
                let v = p[c] as f64;
                vec.push(v);
                sq_norm += v * v;
            }
        }
    }
    (vec, sq_norm)
}

fn load_servant_face_vectors(assets_dir: &Path, servant_id: i32) -> Vec<(Vec<f64>, f64)> {
    let dir = assets_dir.join("servants").join(servant_id.to_string());
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for asc in 0..=3 {
        let path = dir.join(format!("face_atlas_asc{asc}.png"));
        if !path.is_file() {
            continue;
        }
        let Ok(img) = image::open(&path) else {
            continue;
        };
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        if w < 64 || h < 64 {
            continue;
        }
        // Crop central 50% face region (`25%..75%`) to avoid rarity frames, class icons,
        // `Lv.xx` overlays, and `队伍中` badges in the `选择从者` grid.
        let crop_side = w.min(h) / 2;
        let cx0 = (w - crop_side) / 2;
        let cy0 = (h - crop_side) / 2;
        let (vec, sq) = downsample_square(&rgb, cx0, cy0, crop_side);
        if sq > 1.0 {
            out.push((vec, sq));
        }
    }
    out
}

/// Match `target_servant_id` directly against the pure-portrait grid of `选择从者` / `灵基一览`
/// using `assets/cn/servants/{id}/face_atlas_asc{0..3}.png`.
pub fn find_servant_in_picker_by_face(
    frame: &RgbImage,
    assets_dir: &Path,
    target_servant_id: i32,
) -> Option<(i32, i32)> {
    let templates = load_servant_face_vectors(assets_dir, target_servant_id);
    if templates.is_empty() {
        return None;
    }
    let (fw, fh) = frame.dimensions();
    if fw < 300 || fh < 300 {
        return None;
    }
    // Grid area on 1280×720 `选择从者`: x ∈ [45, 1215], y ∈ [170, 645].
    // Each tile is roughly 100..136px wide, so its central 50% face patch is ~50..68px.
    let gx0 = 45u32.min(fw);
    let gx1 = 1215u32.min(fw);
    let gy0 = 170u32.min(fh);
    let gy1 = 645u32.min(fh);

    let score_at = |x: u32, y: u32, side: u32| -> f64 {
        let (qvec, qsq) = downsample_square(frame, x, y, side);
        if qsq <= 1.0 {
            return 1.0;
        }
        let mut best = 1.0_f64;
        for (tvec, tsq) in &templates {
            let mut diff_sq = 0.0_f64;
            for (a, b) in qvec.iter().zip(tvec.iter()) {
                let d = a - b;
                diff_sq += d * d;
            }
            let sc = diff_sq / (qsq * tsq).sqrt().max(1.0);
            if sc < best {
                best = sc;
            }
        }
        best
    };

    // Coarse pass (step 6px) across typical grid icon face-crop sizes.
    let mut top_candidates: Vec<(f64, u32, u32, u32)> = Vec::new();
    for side in [52u32, 60, 68] {
        if gx1 <= gx0 + side || gy1 <= gy0 + side {
            continue;
        }
        for y in (gy0..=(gy1 - side)).step_by(6) {
            for x in (gx0..=(gx1 - side)).step_by(6) {
                let sc = score_at(x, y, side);
                if sc < FACE_MATCH_THRESHOLD + 0.08 {
                    top_candidates.push((sc, x, y, side));
                }
            }
        }
    }
    top_candidates.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Fine refinement pass (step 2px) around top 6 coarse hits.
    let mut best: Option<(f64, i32, i32)> = None;
    for &(_, cx, cy, side) in top_candidates.iter().take(6) {
        let rx0 = cx.saturating_sub(6).max(gx0);
        let ry0 = cy.saturating_sub(6).max(gy0);
        let rx1 = (cx + 6).min(gx1.saturating_sub(side));
        let ry1 = (cy + 6).min(gy1.saturating_sub(side));
        for y in (ry0..=ry1).step_by(2) {
            for x in (rx0..=rx1).step_by(2) {
                let sc = score_at(x, y, side);
                if sc < FACE_MATCH_THRESHOLD && best.is_none_or(|(b, _, _)| sc < b) {
                    best = Some((sc, (x + side / 2) as i32, (y + side / 2) as i32));
                }
            }
        }
    }
    best.map(|(_, x, y)| (x, y))
}

/// Pull the `选择从者` / `灵基一览` list all the way back to the very top before scanning,
/// so previous scroll positions (e.g. near the bottom Lv.1 fodder section) never hide top-level
///主力 servants. Taps the top of the scrollbar and follows with up to 2 quick downward swipes.
pub fn scroll_picker_to_top(device: &mut dyn DeviceIo, wait_ms: u64) -> Result<(), DeviceError> {
    // 1. Tap top of right-side scrollbar for an instant jump to the top on long lists.
    device.tap(PICKER_SCROLLBAR_TOP_POS.0, PICKER_SCROLLBAR_TOP_POS.1)?;
    if wait_ms > 0 {
        thread::sleep(Duration::from_millis((wait_ms / 2).max(180)));
    }
    // 2. Follow with up to 2 downward swipes (finger top->bottom pulls list to top), stopping
    //    early if the screen is already stationary at the top.
    let mut prev = device.screenshot()?;
    for _ in 0..2 {
        device.swipe(
            ROSTER_SCROLL_UP_START.0,
            ROSTER_SCROLL_UP_START.1,
            ROSTER_SCROLL_UP_END.0,
            ROSTER_SCROLL_UP_END.1,
            ROSTER_SCROLL_MS,
        )?;
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis((wait_ms / 2).max(200)));
        }
        let cur = device.screenshot()?;
        if mean_center_diff(&prev, &cur) < 5.0 {
            break;
        }
        prev = cur;
    }
    Ok(())
}

/// Choose which frontline slot (`0..3`) can be safely replaced when auto-substituting a required
/// servant: skips the `+ 助战` slot and skips any slot already holding another required servant.
pub fn pick_replaceable_frontline_slot(
    support_slot: Option<usize>,
    slot_sids: [Option<i32>; 3],
    required_ids: &[i32],
) -> Option<usize> {
    // Prefer replacing slot 1 (middle), then slot 0 (left), then slot 2 (right) if not support.
    for slot in [1usize, 0, 2] {
        if support_slot == Some(slot) {
            continue;
        }
        if let Some(sid) = slot_sids[slot] {
            if required_ids.contains(&sid) {
                continue;
            }
        }
        return Some(slot);
    }
    None
}

fn mean_center_diff(a: &RgbImage, b: &RgbImage) -> f64 {
    if a.dimensions() != b.dimensions() {
        return 255.0;
    }
    let (w, h) = a.dimensions();
    let x0 = (w / 6).min(w);
    let x1 = (w * 5 / 6).min(w);
    let y0 = (h / 5).min(h);
    let y1 = (h * 4 / 5).min(h);
    let mut sum = 0u64;
    let mut cnt = 0u64;
    for y in (y0..y1).step_by(8) {
        for x in (x0..x1).step_by(8) {
            let pa = a.get_pixel(x, y).0;
            let pb = b.get_pixel(x, y).0;
            sum += (pa[0].abs_diff(pb[0]) as u64)
                + (pa[1].abs_diff(pb[1]) as u64)
                + (pa[2].abs_diff(pb[2]) as u64);
            cnt += 3;
        }
    }
    if cnt == 0 { 0.0 } else { (sum as f64) / (cnt as f64) }
}

/// Standalone manual scanner invoked from the GUI ("扫描从者"):
/// - On `灵基一览` / `选择从者`: scrolls to the top first, reads visible servants across up to
///   `max_pages` pages, keeping servants with `level >= min_level`, and merges them into `roster`.
/// - On `队伍确认`: reads the 3 frontline cards and updates any recognized owned servants.
pub fn scan_account_servants(
    device: &mut dyn DeviceIo,
    roster: &mut RosterCache,
    account: &str,
    max_pages: u32,
    min_level: u32,
    wait_ms: u64,
) -> Result<RosterScanResult, String> {
    let mut frame = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
    let mut boxes = ocr_image(&frame);

    let list_screen = is_servant_list_screen(&boxes);
    let formation_screen = !list_screen && is_formation_screen(&boxes);

    if !list_screen && !formation_screen {
        return Err("请先打开「灵基一览」、「选择从者」或「队伍确认」界面后再点击扫描".to_string());
    }

    let mut by_id: BTreeMap<i32, AccountServantProfile> = BTreeMap::new();
    let mut pages_scanned = 0u32;

    if formation_screen {
        pages_scanned = 1;
        let slots = read_frontline_stats(&frame);
        for s in &slots {
            if s.is_support {
                continue;
            }
            if let Some(sid) = roster.find_servant_id_for_slot(account, s) {
                by_id.insert(
                    sid,
                    AccountServantProfile {
                        servant_id: sid,
                        level: s.level,
                        atk: s.atk,
                        np_level: s.np_level,
                        skills: s.skills,
                        ce_name: s.ce_name.clone(),
                        ce_mlb: s.ce_mlb,
                    },
                );
            }
        }
        for (sid, lv, _) in parse_servant_list_ocr(&boxes) {
            if lv.is_none_or(|v| v >= min_level) {
                by_id.entry(sid).or_insert_with(|| AccountServantProfile {
                    servant_id: sid,
                    level: lv,
                    ..Default::default()
                });
            }
        }
    } else {
        let _ = scroll_picker_to_top(device, wait_ms);
        frame = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
        boxes = ocr_image(&frame);

        let limit = max_pages.clamp(1, 12);
        let mut prev_frame: Option<RgbImage> = None;
        for page in 0..limit {
            pages_scanned = page + 1;
            let entries = parse_servant_list_ocr(&boxes);
            let mut max_lv_on_page = 0u32;
            for (sid, lv, _) in entries {
                if let Some(v) = lv {
                    max_lv_on_page = max_lv_on_page.max(v);
                    if v < min_level {
                        continue;
                    }
                }
                by_id
                    .entry(sid)
                    .and_modify(|p| {
                        if let Some(v) = lv {
                            p.level = Some(p.level.map_or(v, |c| c.max(v)));
                        }
                    })
                    .or_insert_with(|| AccountServantProfile {
                        servant_id: sid,
                        level: lv,
                        ..Default::default()
                    });
            }

            // Early stop if sorted by level desc and the entire page is below `min_level`.
            if max_lv_on_page > 0 && max_lv_on_page < min_level {
                break;
            }
            if page + 1 >= limit {
                break;
            }
            if let Some(ref prev) = prev_frame {
                if mean_center_diff(prev, &frame) < 5.0 {
                    break;
                }
            }
            prev_frame = Some(frame.clone());
            device
                .swipe(
                    ROSTER_SCROLL_START.0,
                    ROSTER_SCROLL_START.1,
                    ROSTER_SCROLL_END.0,
                    ROSTER_SCROLL_END.1,
                    ROSTER_SCROLL_MS,
                )
                .map_err(|e| format!("滑动从者列表失败: {e}"))?;
            if wait_ms > 0 {
                thread::sleep(Duration::from_millis(wait_ms));
            }
            frame = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
            boxes = ocr_image(&frame);
        }
    }

    let discovered: Vec<AccountServantProfile> = by_id.into_values().collect();
    let updated_count = roster.upsert_scanned_servants(account, &discovered);
    Ok(RosterScanResult {
        screen_kind: if list_screen {
            "灵基一览/选择从者".to_string()
        } else {
            "队伍确认".to_string()
        },
        pages_scanned,
        discovered,
        updated_count,
    })
}

/// Automatically ensure all `required_ids` are present in the 3 frontline slots of `队伍确认`.
/// If a required servant is missing, opens `选择从者` on a replaceable owned frontline slot,
/// scrolls the picker all the way to the top first, locates the required servant via face-portrait
/// matching (with OCR fallback), taps it, and confirms `决定`.
#[allow(clippy::too_many_arguments)]
pub fn ensure_required_servants_in_formation(
    device: &mut dyn DeviceIo,
    ocr_boxes: &[OcrBox],
    roster: &RosterCache,
    account: &str,
    frontline_stats: &[FormationSlotStats; 3],
    required_ids: &[i32],
    assets_dir: Option<&Path>,
    max_scrolls: u32,
    wait_ms: u64,
) -> Result<FormationSubstituteOutcome, DeviceError> {
    if required_ids.is_empty() {
        return Ok(FormationSubstituteOutcome::AlreadyPresent);
    }

    let support_slot = detect_support_slot_in_formation(ocr_boxes)
        .or_else(|| frontline_stats.iter().position(|s| s.is_support));

    // Resolve which servant IDs are currently in frontline slots 0..3.
    let mut slot_sids: [Option<i32>; 3] = std::array::from_fn(|i| {
        if frontline_stats[i].is_support || support_slot == Some(i) {
            None
        } else {
            roster.find_servant_id_for_slot(account, &frontline_stats[i])
        }
    });

    // Also match frontline OCR names (x < 640) as a secondary signal in case ATK/CE changed.
    let front_boxes: Vec<OcrBox> = ocr_boxes
        .iter()
        .filter(|b| 0.5 * (b.x0 + b.x1) < 640.0)
        .cloned()
        .collect();
    for (sid, _, (cx, _)) in parse_servant_list_ocr(&front_boxes) {
        let slot = if cx < 235 {
            0
        } else if cx < 435 {
            1
        } else {
            2
        };
        if slot_sids[slot].is_none() && support_slot != Some(slot) {
            slot_sids[slot] = Some(sid);
        }
    }

    // Find the first required servant not currently in frontline slots 0..3.
    let missing_id = required_ids
        .iter()
        .copied()
        .find(|req| !slot_sids.iter().any(|&cur| cur == Some(*req)));
    let Some(req_id) = missing_id else {
        return Ok(FormationSubstituteOutcome::AlreadyPresent);
    };

    let Some(target_slot) = pick_replaceable_frontline_slot(support_slot, slot_sids, required_ids)
    else {
        return Ok(FormationSubstituteOutcome::NoReplaceableSlot);
    };

    // 1. Tap the target frontline slot to open `选择从者`.
    let slot_pos = FORMATION_SLOT_CENTERS[target_slot];
    device.tap(slot_pos.0, slot_pos.1)?;
    if wait_ms > 0 {
        thread::sleep(Duration::from_millis(wait_ms));
    }

    // 2. Always scroll `选择从者` back to the very top first so prior scroll positions
    //    (e.g. bottom Lv.1 fodder rows) never hide high-level main servants.
    scroll_picker_to_top(device, wait_ms)?;

    // 3. Search for `req_id` from the top down, scrolling up to `max_scrolls` pages.
    let mut picked = false;
    let mut prev_frame: Option<RgbImage> = None;
    for page in 0..=max_scrolls {
        let picker_frame = device.screenshot()?;
        let found_pos = assets_dir
            .and_then(|dir| find_servant_in_picker_by_face(&picker_frame, dir, req_id))
            .or_else(|| {
                let picker_boxes = ocr_image(&picker_frame);
                find_servant_in_picker_ocr(&picker_boxes, req_id)
            });

        if let Some(pos) = found_pos {
            device.tap(pos.0, pos.1)?;
            if wait_ms > 0 {
                thread::sleep(Duration::from_millis(wait_ms / 2));
            }
            device.tap(FORMATION_CONFIRM_EDIT_POS.0, FORMATION_CONFIRM_EDIT_POS.1)?;
            if wait_ms > 0 {
                thread::sleep(Duration::from_millis(wait_ms));
            }
            picked = true;
            break;
        }
        if let Some(ref prev) = prev_frame {
            if mean_center_diff(prev, &picker_frame) < 5.0 {
                break;
            }
        }
        prev_frame = Some(picker_frame);
        if page < max_scrolls {
            device.swipe(
                ROSTER_SCROLL_START.0,
                ROSTER_SCROLL_START.1,
                ROSTER_SCROLL_END.0,
                ROSTER_SCROLL_END.1,
                ROSTER_SCROLL_MS,
            )?;
            if wait_ms > 0 {
                thread::sleep(Duration::from_millis(wait_ms));
            }
        }
    }

    if picked {
        Ok(FormationSubstituteOutcome::Substituted {
            slot: target_slot,
            servant_id: req_id,
        })
    } else {
        // Safely exit `选择从者` back to `队伍确认`.
        device.tap(PICKER_BACK_POS.0, PICKER_BACK_POS.1)?;
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms));
        }
        Ok(FormationSubstituteOutcome::NotFound { servant_id: req_id })
    }
}

// ============================================================================
// Account Servant Dex Scanner (`个人空间 -> 图鉴(从者) -> 灵基一览`) &
// Deterministic Filtered Enhancement Picker Helpers
// ============================================================================

/// 6-column grid geometry on `图鉴 -> 灵基一览` (1280×720 logical, calibrated on `22_dex_spirit_origin.png`).
pub const DEX_COL_X0: [u32; 6] = [70, 257, 444, 631, 818, 1005];
pub const DEX_CARD_W: u32 = 166;
pub const DEX_CARD_H: u32 = 180;
pub const DEX_ROW_PITCH: i32 = 200;
/// Upper-face sub-crop inside a 166×180 servant card that avoids class icon, `编号`/`等级`,
/// and center overlays (`获得EXP 2倍` / `可以强化`).
pub const UPPER_FACE_DX: u32 = 34;
pub const UPPER_FACE_DY: u32 = 26;
pub const UPPER_FACE_W: u32 = 98;
pub const UPPER_FACE_H: u32 = 46;
/// Overlay-free vertical eye/brow core sub-band inside the `98×46` upper-face crop (`y ∈ [10..34]`,
/// i.e. card `dy ∈ [36..60]`). Cleanly avoids both top `等级xx/xx` (`dy ≤ 34`) and bottom
/// `获得EXP 2倍` / `可以强化` banners (`dy ≥ 62`) on enhancement pickers.
pub const UPPER_FACE_CORE_DY: u32 = 10;
pub const UPPER_FACE_CORE_H: u32 = 24;

/// 5-column grid geometry on Enhancement Servant Pickers (`02_enhance_servant_picker.png` / `12_skill_picker.png`).
pub const PICKER5_COL_X0: [u32; 5] = [76, 263, 450, 637, 824];
pub const PICKER5_ROW_Y0: [u32; 2] = [196, 396];
/// Top of right-side scrollbar on the 5-column enhancement picker (left of ember panel).
pub const PICKER5_SCROLLBAR_TOP_POS: (i32, i32) = (1011, 215);
/// `筛选` button on enhancement pickers (1280×720).
pub const PICKER_FILTER_BTN_POS: (i32, i32) = (971, 131);
/// `筛选设定` modal bottom action buttons (calibrated on `25_picker_filter_modal.png`).
pub const FILTER_RESET_POS: (i32, i32) = (225, 638);
pub const FILTER_CANCEL_POS: (i32, i32) = (819, 638);
pub const FILTER_CONFIRM_POS: (i32, i32) = (1055, 638);
/// Empty servant card tap point on `从者强化` / `灵基再临` / `技能强化`.
pub const ENHANCE_EMPTY_CARD_POS: (i32, i32) = (190, 380);
/// `重新选择从者` button at top-left when a servant is already loaded.
pub const ENHANCE_RESELECT_BTN_POS: (i32, i32) = (248, 45);

const UPPER_VEC_W: usize = 16;
const UPPER_VEC_H: usize = 8;

/// Calibrated 1280×720 logical tap coordinate for rarity `1..=5` inside `筛选设定`.
pub fn filter_rarity_pos(rarity: u8) -> (i32, i32) {
    match rarity {
        5 => (266, 245),
        4 => (457, 245),
        3 => (643, 245),
        2 => (824, 245),
        _ => (1017, 245),
    }
}

/// Calibrated 1280×720 logical tap coordinate for Atlas `class_name` inside `筛选设定`.
pub fn filter_class_pos(class_name: &str) -> Option<(i32, i32)> {
    match class_name {
        "saber" | "剑士" => Some((266, 401)),
        "archer" | "弓兵" => Some((457, 401)),
        "lancer" | "枪兵" => Some((643, 401)),
        "rider" | "骑兵" => Some((824, 401)),
        "caster" | "魔术师" => Some((1017, 401)),
        "assassin" | "暗匿者" => Some((266, 481)),
        "berserker" | "狂战士" => Some((457, 481)),
        "shielder" | "盾兵" => Some((643, 481)),
        "ruler" | "裁定者" => Some((824, 481)),
        "avenger" | "复仇者" => Some((1017, 481)),
        "moonCancer" | "月之癌" => Some((266, 563)),
        "alterEgo" | "他人格" => Some((457, 563)),
        "foreigner" | "降临者" => Some((643, 563)),
        "pretender" | "身披角色者" => Some((824, 563)),
        "beast" | "beastEresh" | "unBeastOlgaMarie" | "兽" => Some((1017, 563)),
        _ => None,
    }
}

/// Ownership classification of a single cell on `图鉴(从者) -> 灵基一览`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DexCellState {
    Owned,
    Unsummoned,
    Unseen,
}

/// One parsed servant cell on a `图鉴 -> 灵基一览` screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DexCellObservation {
    pub servant_id: i32,
    pub state: DexCellState,
    pub x0: u32,
    pub y0: u32,
    pub full_row: bool,
}

/// Result summary of scanning the account's Servant Dex (`个人空间 -> 图鉴(从者) -> 灵基一览`).
#[derive(Debug, Clone)]
pub struct DexScanResult {
    pub pages_scanned: u32,
    pub discovered: usize,
    pub total: i32,
    pub owned_ids: Vec<i32>,
    pub faces_saved: usize,
}

/// Parse the `从者` header counter (e.g. `239/459`) on `图鉴 -> 灵基一览`.
pub fn parse_dex_header_totals(boxes: &[OcrBox]) -> Option<(usize, i32)> {
    for b in boxes {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        if cx > 210.0 || cy < 95.0 || cy > 175.0 {
            continue;
        }
        let cleaned = b.text.replace(' ', "");
        if let Some((l, r)) = cleaned.split_once('/') {
            if let (Ok(owned), Ok(total)) = (l.parse::<usize>(), r.parse::<i32>()) {
                if total >= 100 && total <= 1000 && owned <= total as usize {
                    return Some((owned, total));
                }
            }
        }
    }
    None
}

fn parse_dex_number_box(text: &str) -> Option<i32> {
    let cleaned = text.replace(' ', "");
    // Accept `编号12`, OCR-garbled `鍋号7`, `编号 17`, etc.
    let after_hao = cleaned.split_once('号')?.1;
    let digits: String = after_hao.chars().take_while(|c| c.is_ascii_digit()).collect();
    let id = digits.parse::<i32>().ok()?;
    (1..=999).contains(&id).then_some(id)
}

fn rect_lum_sat(frame: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> (f64, f64) {
    let (fw, fh) = frame.dimensions();
    let ax0 = x0.min(fw);
    let ax1 = x1.min(fw);
    let ay0 = y0.min(fh);
    let ay1 = y1.min(fh);
    if ax1 <= ax0 || ay1 <= ay0 {
        return (0.0, 0.0);
    }
    let mut lum_sum = 0.0_f64;
    let mut sat_sum = 0.0_f64;
    let mut cnt = 0.0_f64;
    for y in (ay0..ay1).step_by(2) {
        for x in (ax0..ax1).step_by(2) {
            let p = frame.get_pixel(x, y).0;
            let r = p[0] as f64;
            let g = p[1] as f64;
            let b = p[2] as f64;
            lum_sum += (r + g + b) / 3.0;
            sat_sum += r.max(g).max(b) - r.min(g).min(b);
            cnt += 1.0;
        }
    }
    if cnt <= 0.0 {
        (0.0, 0.0)
    } else {
        (lum_sum / cnt, sat_sum / cnt)
    }
}

/// Parse all visible servant cells on a 1280×720 `图鉴 -> 灵基一览` (`编号顺序 升序`) screenshot.
/// Uses monotonic 6-column row-offset inference so cells whose `编号 N` was occluded by bright hair
/// (such as `#1`/`#2`/`#4`) are still resolved with 100% accuracy.
pub fn parse_dex_page(frame: &RgbImage, boxes: &[OcrBox], max_id: i32) -> Vec<DexCellObservation> {
    let (fw, fh) = frame.dimensions();
    if fw < 1200 || fh < 680 {
        return Vec::new();
    }

    // 1. Collect all `编号 N` anchors inside the grid region and snap each to its column 0..6.
    let mut anchors: Vec<(f64, usize, i32)> = Vec::new();
    for b in boxes {
        let cy = b.cy();
        if !(175.0..=660.0).contains(&cy) {
            continue;
        }
        let Some(id) = parse_dex_number_box(&b.text) else {
            continue;
        };
        if id > max_id {
            continue;
        }
        let cx = 0.5 * (b.x0 + b.x1);
        // `编号 N` is right-aligned near `x0 + 125` inside each 166px card.
        let Some((col, _)) = DEX_COL_X0
            .iter()
            .enumerate()
            .min_by(|&(_, &ax), &(_, &bx)| {
                let da = ((ax as f64 + 122.0) - cx).abs();
                let db = ((bx as f64 + 122.0) - cx).abs();
                da.total_cmp(&db)
            })
        else {
            continue;
        };
        let dist = ((DEX_COL_X0[col] as f64 + 122.0) - cx).abs();
        if dist <= 65.0 {
            anchors.push((cy, col, id));
        }
    }

    if anchors.is_empty() {
        return Vec::new();
    }
    anchors.sort_by(|a, b| a.0.total_cmp(&b.0));

    // 2. Cluster anchors into horizontal rows (`|cy - row_cy| <= 28`).
    let mut clusters: Vec<Vec<(f64, usize, i32)>> = Vec::new();
    for a in anchors {
        if let Some(last) = clusters.last_mut() {
            let mean_y: f64 = last.iter().map(|x| x.0).sum::<f64>() / last.len() as f64;
            if (a.0 - mean_y).abs() <= 28.0 {
                last.push(a);
                continue;
            }
        }
        clusters.push(vec![a]);
    }

    // Resolve `(row_y0, row_start_id)` per row cluster via majority vote of `id - col`.
    let mut resolved_rows: Vec<(i32, i32)> = Vec::new();
    for cl in clusters {
        let mut votes: BTreeMap<i32, usize> = BTreeMap::new();
        for &(_, col, id) in &cl {
            let start = id - col as i32;
            if start >= 1 && (start - 1) % 6 == 0 {
                *votes.entry(start).or_insert(0) += 1;
            }
        }
        let Some((&best_start, &count)) = votes.iter().max_by_key(|&(_, &cnt)| cnt) else {
            continue;
        };
        if count == 0 {
            continue;
        }
        let mean_cy = cl.iter().map(|x| x.0).sum::<f64>() / cl.len() as f64;
        let y0 = (mean_cy - 22.0).round() as i32;
        if (150..=640).contains(&y0) {
            resolved_rows.push((y0, best_start));
        }
    }

    // Back-infer an adjacent full row (e.g. top row if all its `编号` boxes were occluded).
    if let Some(&(first_y0, first_start)) = resolved_rows.first() {
        let above_y0 = first_y0 - DEX_ROW_PITCH;
        if above_y0 >= 165 && first_start > 6 {
            resolved_rows.insert(0, (above_y0, first_start - 6));
        }
    }

    // Pre-collect `未召唤` OCR boxes for O(1) cell checks.
    let unsum_boxes: Vec<(f64, f64)> = boxes
        .iter()
        .filter(|b| b.text.contains("未召唤"))
        .map(|b| (0.5 * (b.x0 + b.x1), b.cy()))
        .collect();

    // 3. Classify every visible cell `(row, col)` using `未召唤` OCR + bottom-bar/portrait stats.
    let mut out = Vec::new();
    for (row_y0, start_id) in resolved_rows {
        if row_y0 < 155 || row_y0 + 115 > fh as i32 {
            continue;
        }
        let y0 = row_y0 as u32;
        let full_row = y0 + 176 <= fh;

        for (col, &x0) in DEX_COL_X0.iter().enumerate() {
            let sid = start_id + col as i32;
            if sid < 1 || sid > max_id {
                continue;
            }
            let has_unsum = unsum_boxes.iter().any(|&(ux, uy)| {
                ux >= x0 as f64
                    && ux <= (x0 + DEX_CARD_W) as f64
                    && uy >= y0 as f64
                    && uy <= (y0 + DEX_CARD_H).min(fh) as f64
            });
            let state = if has_unsum {
                DexCellState::Unsummoned
            } else {
                // Measure the left & right vertical card frame borders (`x0+2..3`, `x0+162..163`,
                // `y0+45..min(fh, y0+115)`). Artwork-invariant and works even on partial bottom rows:
                // - Owned (bronze 1-2★ / silver 3★ / gold 4-5★): border_lum 108..212, max 166..255
                // - Unseen gray placeholder: border_lum ~83, max ~99
                // - Unsummoned dimmed card: border_lum 44..57, max 68..110
                let by0 = (y0 + 45).min(fh);
                let by1 = (y0 + 115).min(fh);
                let mut blum_sum = 0.0_f64;
                let mut bmax = 0.0_f64;
                let mut bcnt = 0.0_f64;
                for y in by0..by1 {
                    for dx in [2u32, 3, 162, 163] {
                        let px = (x0 + dx).min(fw.saturating_sub(1));
                        let p = frame.get_pixel(px, y).0;
                        let l = (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
                        blum_sum += l;
                        if l > bmax {
                            bmax = l;
                        }
                        bcnt += 1.0;
                    }
                }
                let border_lum = if bcnt > 0.0 { blum_sum / bcnt } else { 0.0 };
                let (_, patch_sat) = rect_lum_sat(
                    frame,
                    x0 + 20,
                    y0 + 28,
                    x0 + DEX_CARD_W - 20,
                    (y0 + 130).min(fh),
                );
                // Dark artwork and black frames can be as dim as a placeholder.
                // The bright class emblem is independent of both portrait and frame color.
                let emblem = (y0 + 5..y0 + 44).any(|y| {
                    (x0 + 3..x0 + 42).any(|x| {
                        frame.get_pixel(x, y).0.into_iter().all(|v| v >= 200)
                    })
                });
                if (border_lum >= 98.0 && bmax >= 135.0) || emblem {
                    DexCellState::Owned
                } else if border_lum >= 68.0 && patch_sat < 14.0 {
                    DexCellState::Unseen
                } else {
                    DexCellState::Unsummoned
                }
            };
            out.push(DexCellObservation {
                servant_id: sid,
                state,
                x0,
                y0,
                full_row,
            });
        }
    }
    out
}

/// Crop and save an upper-face thumbnail (`98×46`) from a `DexCellObservation` into `dex_faces_dir/{id}.png`.
pub fn save_dex_upper_face(
    frame: &RgbImage,
    cell: &DexCellObservation,
    dex_faces_dir: &Path,
) -> bool {
    let (fw, fh) = frame.dimensions();
    let x0 = cell.x0 + UPPER_FACE_DX;
    let y0 = cell.y0 + UPPER_FACE_DY;
    if x0 + UPPER_FACE_W > fw || y0 + UPPER_FACE_H > fh {
        return false;
    }
    if fs::create_dir_all(dex_faces_dir).is_err() {
        return false;
    }
    let sub = crop_imm(frame, x0, y0, UPPER_FACE_W, UPPER_FACE_H).to_image();
    let dest = dex_faces_dir.join(format!("{}.png", cell.servant_id));
    sub.save(dest).is_ok()
}

fn dex_cells(frame: &RgbImage, boxes: &[OcrBox], total: i32) -> Vec<DexCellObservation> {
    let cells = parse_dex_page(frame, boxes, total);
    if cells.iter().any(|c| c.full_row) {
        return cells;
    }
    // Whole-frame Vision can rotate a page dominated by symmetrical placeholders.
    let grid = crate::vision_ocr::ocr_roi(frame, 0, 166, 1200, 716, 2);
    parse_dex_page(frame, &grid, total)
}

#[derive(Default)]
struct DexScan {
    states: BTreeMap<i32, DexCellState>,
    faces: BTreeMap<i32, RgbImage>,
}

impl DexScan {
    fn observe(&mut self, frame: &RgbImage, cell: &DexCellObservation, cache: bool) -> Result<(), String> {
        if !cell.full_row {
            return Ok(());
        }
        let id = cell.servant_id;
        if let Some(&state) = self.states.get(&id) {
            if state != cell.state {
                return Err(format!("图鉴 #{id} 重叠页状态冲突，保留原名单"));
            }
            return Ok(());
        }
        self.states.insert(id, cell.state);
        if cache && cell.state == DexCellState::Owned {
            self.faces.insert(id, crop_imm(frame, cell.x0 + UPPER_FACE_DX,
                cell.y0 + UPPER_FACE_DY, UPPER_FACE_W, UPPER_FACE_H).to_image());
        }
        Ok(())
    }

    fn validate(&self, discovered: usize, total: i32, cancelled: bool) -> Result<Vec<i32>, String> {
        if cancelled {
            return Err("用户已取消图鉴扫描".into());
        }
        if let Some(id) = (1..=total).find(|id| !self.states.contains_key(id)) {
            return Err(format!("图鉴缺少完整行 #{id}，覆盖 {}/{total}，保留原名单", self.states.len()));
        }
        let count = self.states.values().filter(|&&st| st != DexCellState::Unseen).count();
        if count != discovered {
            return Err(format!("图鉴已发现 {count} 与页眉 {discovered} 不符，保留原名单"));
        }
        Ok(self.states.iter().filter_map(|(&id, &st)| (st == DexCellState::Owned).then_some(id)).collect())
    }
}

/// Standalone or GUI-invoked Account Servant Dex scanner (`个人空间 -> 图鉴(从者) -> 灵基一览`):
/// - Navigates automatically from any known screen (`Home`, `EnhanceMenu`, `MyRoom`, etc.) to `DexSpiritOrigin`
///   using `ScreenGraph` BFS.
/// - Ensures ascending ID order (`升序`), scrolls to top, scans every 6-column row, records all summoned
///   servant IDs into `roster.dex_servant_ids`, and caches upper-face thumbnails into `dex_faces_dir`.
#[allow(clippy::too_many_arguments)]
pub fn scan_servant_dex<F: FnMut(String)>(
    device: &mut dyn DeviceIo,
    roster: &mut RosterCache,
    account: &str,
    dex_faces_dir: Option<&Path>,
    max_pages: u32,
    wait_ms: u64,
    cancel: Option<&AtomicBool>,
    mut on_progress: F,
) -> Result<DexScanResult, String> {
    let is_cancelled = || cancel.is_some_and(|f| !f.load(Ordering::SeqCst));

    // 1. Navigate to `DexSpiritOrigin` via `GotoScreenOp` if not already there.
    let mut goto = GotoScreenOp::new(NavScreen::DexSpiritOrigin).with_limits(16, 1, 10);
    for _ in 0..32 {
        if is_cancelled() {
            return Err("用户已取消图鉴扫描".to_string());
        }
        let frame = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
        let boxes = ocr_image(&frame);
        if classify_nav_screen(&boxes) == Some(NavScreen::DexSpiritOrigin) {
            break;
        }
        match goto.step(&boxes, false, device) {
            OperationRoundResult::Success { .. } => break,
            OperationRoundResult::Retry {
                wait_ms: w, detail, ..
            }
            | OperationRoundResult::Wait { wait_ms: w, detail } => {
                on_progress(format!("导航至灵基一览: {detail}"));
                if w > 0 {
                    thread::sleep(Duration::from_millis(w.max(450)));
                }
            }
            OperationRoundResult::Fail { reason } => {
                return Err(format!("无法自动导航至「图鉴 -> 灵基一览」: {reason}"));
            }
        }
    }

    let mut frame = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
    let mut boxes = ocr_image(&frame);
    if classify_nav_screen(&boxes) != Some(NavScreen::DexSpiritOrigin) {
        return Err("未能进入「个人空间 -> 图鉴(从者) -> 灵基一览」界面".to_string());
    }

    // 2. Ensure `升序` (ascending collectionNo order) and pull scrollbar to the very top.
    if boxes.iter().any(|b| b.cy() < 150.0 && b.text.contains("降序")) {
        let _ = device.tap(1246, 118);
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms.max(400)));
        }
    }
    let _ = device.tap(1246, 200);
    if wait_ms > 0 {
        thread::sleep(Duration::from_millis(wait_ms.max(350)));
    }
    for _ in 0..2 {
        let prev = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
        let _ = device.swipe(640, 215, 640, 610, 380);
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms.max(350)));
        }
        let cur = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
        if mean_center_diff(&prev, &cur) < 4.0 {
            frame = cur;
            break;
        }
        frame = cur;
    }
    boxes = ocr_image(&frame);

    let (discovered, max_id) = parse_dex_header_totals(&boxes)
        .ok_or("未识别图鉴页眉，保留原名单")?;
    if !["编号顺序", "升序"].iter().all(|key| boxes.iter().any(|b| b.cy() < 160. && b.text.contains(key))) {
        return Err("图鉴未确认编号升序，保留原名单".into());
    }
    on_progress(format!("开始扫描从者图鉴 (已发现 {discovered}/{max_id})…"));
    let mut scan = DexScan::default();
    let mut obscured = std::collections::BTreeSet::new();
    let mut pages_scanned = 0u32;
    let mut static_swipes = 0u32;
    let limit = max_pages.clamp(1, 80);

    for page in 0..limit {
        if is_cancelled() {
            return Err("用户已取消图鉴扫描".to_string());
        }
        pages_scanned = page + 1;
        let cells = dex_cells(&frame, &boxes, max_id);
        if !cells.iter().any(|c| c.full_row) {
            return Err(format!("图鉴第 {pages_scanned} 页未识别完整行，保留原名单"));
        }
        for cell in &cells {
            scan.observe(&frame, cell, dex_faces_dir.is_some())?;
            // LINK/DATA overlays obscure the portrait even when its frame is lit.
            if boxes.iter().any(|b| {
                let cx = (b.x0 + b.x1) * 0.5;
                let text = b.text.to_ascii_uppercase();
                (cell.x0 as f64..(cell.x0 + DEX_CARD_W) as f64).contains(&cx)
                    && (cell.y0 as f64..(cell.y0 + DEX_CARD_H) as f64).contains(&b.cy())
                    && ["LINK", "LOST", "CLOSE"].iter().any(|word| text.contains(word))
            }) {
                obscured.insert(cell.servant_id);
            }
        }
        let page_max_id = *scan.states.keys().next_back().unwrap();
        let owned_so_far = scan.states.values()
            .filter(|&&st| st == DexCellState::Owned)
            .count();
        on_progress(format!(
            "图鉴第 {pages_scanned} 页: 已识别 {owned_so_far} 名已召唤从者 (扫描至 #{page_max_id}/{max_id})"
        ));

        if page_max_id >= max_id {
            break;
        }
        if page + 1 >= limit {
            break;
        }

        let prev_frame = frame;
        device
            .swipe(640, 540, 640, 340, 490)
            .map_err(|e| format!("滑动图鉴失败: {e}"))?;
        if wait_ms > 0 {
            thread::sleep(Duration::from_millis(wait_ms.max(420)));
        }
        frame = device.screenshot().map_err(|e| format!("截屏失败: {e}"))?;
        if mean_center_diff(&prev_frame, &frame) < 3.5 {
            static_swipes += 1;
            if static_swipes >= 2 {
                break;
            }
        } else {
            static_swipes = 0;
        }
        boxes = ocr_image(&frame);
    }

    let owned_ids = scan.validate(discovered, max_id, is_cancelled())?;
    let mut faces_saved = 0;
    if let Some(dir) = dex_faces_dir {
        fs::create_dir_all(dir).map_err(|e| format!("图鉴头像目录创建失败: {e}"))?;
        for (id, face) in scan.faces {
            if obscured.contains(&id) { continue; }
            if face.save(dir.join(format!("{id}.png"))).is_ok() {
                faces_saved += 1;
            }
        }
    }
    roster.set_dex_servants(account, owned_ids.clone());

    Ok(DexScanResult {
        pages_scanned,
        discovered,
        total: max_id,
        owned_ids,
        faces_saved,
    })
}

// ============================================================================
// Overlay-Resistant Upper-Face Matcher & Saint Graph Closed-Loop Verifier
// ============================================================================

fn extract_zero_mean_upper_vec(img: &RgbImage, x0: u32, y0: u32, w: u32, h: u32) -> Vec<f64> {
    let mut vec = Vec::with_capacity(UPPER_VEC_W * UPPER_VEC_H * 3);
    let max_x = img.width().saturating_sub(1) as f64;
    let max_y = img.height().saturating_sub(1) as f64;
    let wf = w.max(1) as f64;
    let hf = h.max(1) as f64;
    for ty in 0..UPPER_VEC_H {
        let sy = (y0 as f64 + (ty as f64 + 0.5) * hf / UPPER_VEC_H as f64).min(max_y) as u32;
        for tx in 0..UPPER_VEC_W {
            let sx = (x0 as f64 + (tx as f64 + 0.5) * wf / UPPER_VEC_W as f64).min(max_x) as u32;
            let p = img.get_pixel(sx, sy).0;
            vec.push(p[0] as f64);
            vec.push(p[1] as f64);
            vec.push(p[2] as f64);
        }
    }
    let mean = vec.iter().sum::<f64>() / (vec.len().max(1) as f64);
    let mut sq = 0.0_f64;
    for v in &mut vec {
        *v -= mean;
        sq += *v * *v;
    }
    let norm = sq.sqrt();
    if norm > 1e-6 {
        for v in &mut vec {
            *v /= norm;
        }
    }
    vec
}

fn cosine_distance(a: &[f64], b: &[f64]) -> f64 {
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    1.0 - dot
}

fn load_upper_face_templates(
    servant_id: i32,
    dex_faces_dir: Option<&Path>,
    assets_dir: Option<&Path>,
) -> Vec<Vec<f64>> {
    let mut out = Vec::new();
    // 1. Live Dex-captured upper-face thumbnail (`config/dex_faces/{id}.png`, 98×46).
    //    Sample strictly the overlay-free central eye/brow core (`y ∈ [10..34]`) so
    //    `等级xx/xx` (top) and `获得EXP 2倍` / `可以强化` (bottom) never pollute matching.
    if let Some(dir) = dex_faces_dir {
        let p = dir.join(format!("{servant_id}.png"));
        if p.is_file() {
            if let Ok(img) = image::open(&p) {
                let rgb = img.to_rgb8();
                let (w, h) = rgb.dimensions();
                if w >= 24 && h >= UPPER_FACE_CORE_DY + UPPER_FACE_CORE_H {
                    out.push(extract_zero_mean_upper_vec(
                        &rgb,
                        0,
                        UPPER_FACE_CORE_DY,
                        w,
                        UPPER_FACE_CORE_H,
                    ));
                } else if w >= 24 && h >= 16 {
                    out.push(extract_zero_mean_upper_vec(&rgb, 0, 0, w, h));
                }
            }
        }
    }
    // 2. Atlas 128×128 ascension faces (`face_atlas_asc{0..3}.png`) cropped to the exact
    //    corresponding relative eye/brow sub-band.
    if let Some(assets) = assets_dir {
        let sdir = assets.join("servants").join(servant_id.to_string());
        for asc in 0..=3 {
            let p = sdir.join(format!("face_atlas_asc{asc}.png"));
            if !p.is_file() {
                continue;
            }
            if let Ok(img) = image::open(&p) {
                let rgb = img.to_rgb8();
                let (w, h) = rgb.dimensions();
                if w >= 64 && h >= 64 {
                    let cx0 = (w as f64 * 0.16).round() as u32;
                    let cw = (w as f64 * 0.68).round() as u32;
                    let rel_y0 = 0.11 + 0.32 * (UPPER_FACE_CORE_DY as f64 / UPPER_FACE_H as f64);
                    let rel_h = 0.32 * (UPPER_FACE_CORE_H as f64 / UPPER_FACE_H as f64);
                    let cy0 = (h as f64 * rel_y0).round() as u32;
                    let ch = (h as f64 * rel_h).round().max(12.0) as u32;
                    out.push(extract_zero_mean_upper_vec(&rgb, cx0, cy0, cw, ch));
                }
            }
        }
    }
    out
}

/// Scrollbar presence and thumb position on the 5-column enhancement servant picker (`02`/`12`/`36`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerScrollbarState {
    /// Synthetic flat/black or non-1280×720 frame (preserves legacy unit test behavior).
    Unknown,
    /// Real picker frame with NO scrollbar (≤ 10 cards fit on one page).
    Absent,
    /// Real picker frame WITH a visible scrollbar thumb at `x ∈ [1003..1020]`.
    Present { at_top: bool, at_bottom: bool },
}

/// Detect whether the 5-column enhancement servant picker renders a vertical scrollbar thumb at
/// `x ∈ [1003..1020], y ∈ [195..695]` (verified on `02_enhance_servant_picker.png` &
/// `12_skill_picker.png`: 91 bright rows `y=197..296`, track luma ≈ 72; on
/// `36_picker_5star_caster_9cards.png`: 0 bright rows, track luma ≈ 75).
pub fn picker5_scrollbar_state(frame: &RgbImage) -> PickerScrollbarState {
    let (fw, fh) = frame.dimensions();
    if fw < 1200 || fh < 680 {
        return PickerScrollbarState::Unknown;
    }
    let x_end = 1019u32.min(fw.saturating_sub(1));
    let y_end = 695u32.min(fh.saturating_sub(1));
    let mut luma_sum = 0.0_f64;
    let mut luma_cnt = 0u64;
    let mut bright_rows = 0u32;
    let mut min_y = u32::MAX;
    let mut max_y = 0u32;

    for y in 195..=y_end {
        let mut bright_px = 0u32;
        for x in 1003..=x_end {
            let [r, g, b] = frame.get_pixel(x, y).0;
            luma_sum += (r as f64 + g as f64 + b as f64) / 3.0;
            luma_cnt += 1;
            if r >= 180 && g >= 180 && b >= 170 {
                bright_px += 1;
            }
        }
        if bright_px >= 6 {
            bright_rows += 1;
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
    }

    if luma_cnt == 0 || (luma_sum / luma_cnt as f64) < 5.0 {
        return PickerScrollbarState::Unknown;
    }
    if bright_rows < 12 {
        return PickerScrollbarState::Absent;
    }
    PickerScrollbarState::Present {
        at_top: min_y <= 212,
        at_bottom: max_y >= 672,
    }
}

/// Mean absolute RGB difference across the 5-column picker card grid (`x ∈ [76..990], y ∈ [196..576]`)
/// between two consecutive frames. Returns `None` on flat/synthetic test frames (`mad < 6.0`).
pub fn picker5_grid_diff(prev: &RgbImage, cur: &RgbImage) -> Option<f64> {
    let (pw, ph) = prev.dimensions();
    let (cw, ch) = cur.dimensions();
    if pw < 1000 || ph < 650 || cw < 1000 || ch < 650 || (pw, ph) != (cw, ch) {
        return None;
    }
    let mut sum_luma = 0.0_f64;
    let mut samples = Vec::new();
    let mut diff_sum = 0.0_f64;
    let mut count = 0u64;
    for y in (196..576u32).step_by(8) {
        for x in (76..990u32).step_by(8) {
            let p = prev.get_pixel(x, y).0;
            let c = cur.get_pixel(x, y).0;
            let luma = (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
            sum_luma += luma;
            samples.push(luma);
            diff_sum += ((p[0] as i32 - c[0] as i32).abs()
                + (p[1] as i32 - c[1] as i32).abs()
                + (p[2] as i32 - c[2] as i32).abs()) as f64
                / 3.0;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let mean = sum_luma / count as f64;
    let mad = samples.iter().map(|&v| (v - mean).abs()).sum::<f64>() / count as f64;
    if mad < 6.0 {
        return None;
    }
    Some(diff_sum / count as f64)
}

/// Returns `true` when the 5-column enhancement picker slot `(cx, ry)` carries the `卸除`
/// ("Deselect") button overlaid on the currently selected servant card. Tapping such a card
/// unselects the servant and drops back to the empty enhancement screen.
pub fn picker5_slot_has_deselect(boxes: &[OcrBox], cx: u32, ry: u32) -> bool {
    boxes.iter().any(|b| {
        let bx = 0.5 * (b.x0 + b.x1);
        let by = b.cy();
        bx >= cx as f64
            && bx <= (cx + DEX_CARD_W) as f64
            && by >= (ry as f64 + 105.0)
            && by <= (ry + DEX_CARD_H) as f64
            && (b.text.contains("卸除") || b.text.contains("解除") || b.text.trim() == "卸")
    })
}

fn score_picker5_slot_upper_face(
    frame: &RgbImage,
    cx: u32,
    ry: u32,
    templates: &[Vec<f64>],
) -> f64 {
    let (fw, fh) = frame.dimensions();
    let mut best = 2.0_f64;
    for dy in (-4i32..=4).step_by(2) {
        for dx in (-6i32..=6).step_by(2) {
            let ux = (cx as i32 + UPPER_FACE_DX as i32 + dx).max(0) as u32;
            let uy = (ry as i32
                + UPPER_FACE_DY as i32
                + UPPER_FACE_CORE_DY as i32
                + dy)
                .max(0) as u32;
            if ux + UPPER_FACE_W > fw || uy + UPPER_FACE_CORE_H > fh {
                continue;
            }
            let q = extract_zero_mean_upper_vec(
                frame,
                ux,
                uy,
                UPPER_FACE_W,
                UPPER_FACE_CORE_H,
            );
            for t in templates {
                let d = cosine_distance(t, &q);
                if d < best {
                    best = d;
                }
            }
        }
    }
    best
}

/// Inspect any currently selected (`卸除`) card on the 5-column picker grid and return its best
/// upper-face visual distance to `target_id`. Allows `AutoRaiseOp` to detect that `target_id` is
/// ALREADY loaded in the enhancement slot (instead of skipping it and picking a wrong servant).
pub fn picker5_deselected_slot_distance(
    frame: &RgbImage,
    boxes: &[OcrBox],
    target_id: i32,
    dex_faces_dir: Option<&Path>,
    assets_dir: Option<&Path>,
) -> Option<f64> {
    let (fw, fh) = frame.dimensions();
    if fw < 1000 || fh < 650 {
        return None;
    }
    let templates = load_upper_face_templates(target_id, dex_faces_dir, assets_dir);
    if templates.is_empty() {
        return None;
    }
    let mut best: Option<f64> = None;
    for &ry in &PICKER5_ROW_Y0 {
        for &cx in &PICKER5_COL_X0 {
            if cx + DEX_CARD_W > fw || ry + DEX_CARD_H > fh {
                continue;
            }
            if !picker5_slot_has_deselect(boxes, cx, ry) {
                continue;
            }
            let d = score_picker5_slot_upper_face(frame, cx, ry, &templates);
            best = Some(match best {
                Some(prev) => prev.min(d),
                None => d,
            });
        }
    }
    best
}

/// Detect occupied 5-column servant card slots on an enhancement picker page (`02` / `12` / `36`)
/// and return them ranked by overlay-resistant eye-band similarity `(distance, tap_center)`.
/// Explicitly skips any card displaying `卸除` so an already-selected servant is never deselected.
/// Even if no template exists for `target_id`, returns all selectable slots in reading order so
/// filtered closed-loop Saint Graph verification can still find the target in 1..6 taps.
pub fn rank_picker5_candidates(
    frame: &RgbImage,
    boxes: &[OcrBox],
    target_id: i32,
    dex_faces_dir: Option<&Path>,
    assets_dir: Option<&Path>,
) -> Vec<(f64, (i32, i32))> {
    let (fw, fh) = frame.dimensions();
    if fw < 1000 || fh < 650 {
        return Vec::new();
    }
    let templates = load_upper_face_templates(target_id, dex_faces_dir, assets_dir);

    let mut slots: Vec<(f64, (i32, i32))> = Vec::new();
    for &ry in &PICKER5_ROW_Y0 {
        for &cx in &PICKER5_COL_X0 {
            if cx + DEX_CARD_W > fw || ry + DEX_CARD_H > fh {
                continue;
            }
            if picker5_slot_has_deselect(boxes, cx, ry) {
                continue;
            }
            // Check whether this grid cell holds a servant card (not empty teal background).
            let has_card_ocr = boxes.iter().any(|b| {
                let bx = 0.5 * (b.x0 + b.x1);
                let by = b.cy();
                bx >= cx as f64
                    && bx <= (cx + DEX_CARD_W) as f64
                    && by >= (ry as f64 - 8.0)
                    && by <= (ry + DEX_CARD_H) as f64
                    && (b.text.contains("等级")
                        || b.text.contains("等級")
                        || b.text.contains('/')
                        || b.text.contains("可以强化")
                        || b.text.contains("编队")
                        || b.text.contains('★'))
            });
            let (lum, sat) = rect_lum_sat(frame, cx + 22, ry + 24, cx + DEX_CARD_W - 22, ry + 145);
            // Empty picker background is dark cyan-teal (~lum 55..85, low variation); real card
            // portraits + frames have either OCR card markers or high luminance/gold bar.
            let (bar_lum, _) =
                rect_lum_sat(frame, cx + 16, ry + 158, cx + DEX_CARD_W - 16, ry + 174);
            let occupied = has_card_ocr || bar_lum >= 105.0 || (lum >= 105.0 && sat >= 30.0);
            if !occupied {
                continue;
            }

            let center = (
                (cx + DEX_CARD_W / 2) as i32,
                (ry + DEX_CARD_H / 2) as i32,
            );
            let score = if templates.is_empty() {
                0.5 + (slots.len() as f64) * 0.01
            } else {
                score_picker5_slot_upper_face(frame, cx, ry, &templates)
            };
            slots.push((score, center));
        }
    }
    slots.sort_by(|a, b| a.0.total_cmp(&b.0));
    slots
}

/// Returns `true` when `从者强化` / `灵基再临` / `技能强化` currently has a servant loaded in
/// the left Saint Graph slot (as opposed to the empty `点击选择想要强化的从者` state).
pub fn is_enhance_servant_selected(boxes: &[OcrBox]) -> bool {
    let has_empty_prompt = boxes.iter().any(|b| {
        let t = b.text.trim();
        t.contains("点击选择")
            || t.contains("想要强化的从者")
            || t.contains("请先选择想要强化")
            || t.contains("请先选择")
    });
    if has_empty_prompt {
        return false;
    }
    let has_reselect = boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        cx >= 180.0
            && cx <= 320.0
            && cy <= 85.0
            && (b.text.contains("重新选择") || b.text.contains("从者"))
    });
    let has_card_stats = boxes.iter().any(|b| {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = b.cy();
        cx <= 360.0 && cy >= 580.0 && cy <= 655.0
    });
    has_reselect || has_card_stats
}

fn strip_name_noise(s: &str) -> String {
    let mut base = s.to_string();
    for (open, close) in [('〔', '〕'), ('(', ')'), ('（', '）'), ('[', ']')] {
        while let (Some(i), Some(j)) = (base.find(open), base.find(close)) {
            if j > i {
                base.replace_range(i..j + close.len_utf8(), "");
            } else {
                break;
            }
        }
    }
    base.chars()
        .filter(|c| !matches!(c, ' ' | '·' | '・' | '•' | ',' | '，' | '.' | '。' | '-' | '_' | '「' | '」'))
        .collect::<String>()
        .to_lowercase()
}

fn canonical_class_english(class_name: &str) -> &'static str {
    match class_name {
        "saber" => "saber",
        "archer" => "archer",
        "lancer" => "lancer",
        "rider" => "rider",
        "caster" => "caster",
        "assassin" => "assassin",
        "berserker" => "berserker",
        "shielder" => "shielder",
        "ruler" => "ruler",
        "avenger" => "avenger",
        "moonCancer" => "mooncancer",
        "alterEgo" => "alterego",
        "foreigner" => "foreigner",
        "pretender" => "pretender",
        "beast" | "beastEresh" | "unBeastOlgaMarie" => "beast",
        _ => "",
    }
}

fn class_text_matches(observed_class_raw: &str, target_class_name: &str) -> bool {
    let observed_class = strip_name_noise(observed_class_raw);
    let expected_cls = canonical_class_english(target_class_name);
    !expected_cls.is_empty() && observed_class.contains(expected_cls)
}

/// True when the left Saint Graph's class label (`y ∈ [588..622]`) explicitly confirms `target_class_name`.
pub fn saint_graph_class_matches(boxes: &[OcrBox], target_class_name: &str) -> bool {
    let (_name, _score, class_raw) = extract_full_frame_saint_graph(boxes);
    class_text_matches(&class_raw, target_class_name)
}

fn class_text_contradicts(observed_class_raw: &str, target_class_name: &str) -> bool {
    let observed_class = strip_name_noise(observed_class_raw);
    let expected_cls = canonical_class_english(target_class_name);
    if expected_cls.is_empty() || observed_class.len() < 4 {
        return false;
    }
    const KNOWN_CLASSES: &[&str] = &[
        "saber",
        "archer",
        "lancer",
        "rider",
        "caster",
        "assassin",
        "berserker",
        "shielder",
        "ruler",
        "avenger",
        "mooncancer",
        "alterego",
        "foreigner",
        "pretender",
        "beast",
    ];
    KNOWN_CLASSES
        .iter()
        .find(|&&c| observed_class.contains(c))
        .is_some_and(|&detected_cls| detected_cls != expected_cls)
}

fn match_saint_graph_name_and_class(
    observed_name_raw: &str,
    observed_name_score: f64,
    observed_class_raw: &str,
    target_id: i32,
    target_name: &str,
    target_class_name: &str,
) -> Option<bool> {
    if class_text_contradicts(observed_class_raw, target_class_name) {
        return Some(false);
    }

    let observed_name = strip_name_noise(observed_name_raw);
    let obs_len = observed_name.chars().count();
    if obs_len == 0 {
        return None;
    }

    // Collect all valid aliases for `target_id` (including canonical 1-character Saint Graph
    // nameplates such as `#385` Stage 4 `梣`).
    let mut candidates: Vec<String> = Vec::new();
    let push_cand = |list: &mut Vec<String>, s: &str| {
        let norm = strip_name_noise(s);
        if !norm.is_empty() && !list.contains(&norm) {
            list.push(norm);
        }
    };
    push_cand(&mut candidates, target_name);
    if let Some(prof) = find_exact_profile(target_id) {
        push_cand(&mut candidates, prof.name);
        for &alias in prof.aliases {
            push_cand(&mut candidates, alias);
        }
    }

    // Single-character observation: ONLY accept an exact 1-character alias match (never loose
    // substring containment, and never reject a 1-char OCR fragment as a hard `Some(false)`).
    if obs_len == 1 {
        let (canonical, class) = crate::support::resolve_support_alias_and_class(&observed_name);
        if candidates.iter().any(|cand| cand == &observed_name)
            || (class.is_some() && fgo_battle::lookup_servant_id_by_ocr(&canonical, class.unwrap_or_default()) == Some(target_id))
        {
            return Some(true);
        }
        return None;
    }

    let obs_chars: Vec<char> = observed_name.chars().collect();
    let mut max_common = 0usize;
    for cand in &candidates {
        let cand_chars: Vec<char> = cand.chars().collect();
        if cand_chars.len() < 2 {
            // 1-char aliases are only valid for exact 1-char observations handled above.
            continue;
        }
        if observed_name == *cand
            || observed_name.contains(cand.as_str())
            || cand.contains(observed_name.as_str())
        {
            return Some(true);
        }
        // Tolerate 1-char Vision OCR glyph swap (e.g. `莎乐美` vs `沙乐美`, `阿尔托莉雅` vs `阿尔托来`).
        let common = obs_chars.iter().filter(|c| cand_chars.contains(c)).count();
        max_common = max_common.max(common);
        let denom = obs_chars.len().min(cand_chars.len()).max(1);
        if common * 100 >= denom * 66 && common >= 2 {
            return Some(true);
        }
    }

    // Confidence-gated uncertainty (`SAK-19`): for short (<=3-char) Vision OCR readings,
    // a low-confidence glyph swap (e.g. `鸩林`(0.30) or `海林`(0.30) for `梅林`) is NOT
    // definitive proof that a different servant is loaded -> return `None` so callers retry
    // on the next clean frame instead of immediately blacklisting the candidate slot!
    if obs_chars.len() <= 3
        && ((max_common >= 1 && observed_name_score < 0.80) || observed_name_score < 0.45)
    {
        return None;
    }

    Some(false)
}

/// Crop the left Saint Graph CN nameplate line (`x ∈ [60..330], y ∈ [622..643]` on 1280×720,
/// excluding `Caster` above and the golden diamond emblem + `攻击力`/`生命值` below), upscale 3×
/// with CatmullRom + 48px black border padding, and run macOS Vision OCR (`SAK-19`).
/// Returns `(joined_text, min_confidence)`.
pub fn ocr_saint_graph_nameplate_with_score(frame: &RgbImage) -> (String, f64) {
    let (fw, fh) = frame.dimensions();
    if fw < 1200 || fh < 680 {
        return (String::new(), 0.0);
    }
    let x0 = 60u32;
    let y0 = 622u32;
    let cw = 270u32.min(fw.saturating_sub(x0));
    let ch = 21u32.min(fh.saturating_sub(y0));
    if cw < 32 || ch < 12 {
        return (String::new(), 0.0);
    }
    let sub = crop_imm(frame, x0, y0, cw, ch).to_image();
    let up = resize(&sub, cw * 3, ch * 3, FilterType::CatmullRom);
    let pad = 48u32;
    let mut canvas = RgbImage::from_pixel(up.width() + pad * 2, up.height() + pad * 2, Rgb([0, 0, 0]));
    image::imageops::overlay(&mut canvas, &up, pad as i64, pad as i64);
    let mut boxes = ocr_image(&canvas);
    if boxes.is_empty() {
        return (String::new(), 0.0);
    }
    boxes.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let text: String = boxes.iter().map(|b| b.text.trim()).collect();
    let min_score = boxes.iter().map(|b| b.score).fold(1.0_f64, f64::min);
    (text, min_score)
}

/// Convenience wrapper returning only the zoomed Saint Graph nameplate text.
pub fn ocr_saint_graph_nameplate(frame: &RgbImage) -> String {
    ocr_saint_graph_nameplate_with_score(frame).0
}

fn extract_full_frame_saint_graph(boxes: &[OcrBox]) -> (String, f64, String) {
    // Gather class text (`y ∈ [588..622]`) and CN name text (`y ∈ [620..650]`) on left card (`x <= 360`).
    let mut name_boxes: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = b.cy();
            cx >= 30.0 && cx <= 360.0 && cy >= 620.0 && cy <= 650.0
        })
        .collect();
    name_boxes.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let observed_name_raw: String = name_boxes.iter().map(|b| b.text.trim()).collect();
    let min_score = if name_boxes.is_empty() {
        0.0
    } else {
        name_boxes.iter().map(|b| b.score).fold(1.0_f64, f64::min)
    };

    let class_raw: String = boxes
        .iter()
        .filter(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = b.cy();
            cx >= 40.0 && cx <= 350.0 && cy >= 588.0 && cy <= 622.0
        })
        .map(|b| b.text.trim())
        .collect();

    (observed_name_raw, min_score, class_raw)
}

/// Format observed left Saint Graph class/name OCR for concise diagnostic logs (`SAK-19`).
pub fn describe_selected_saint_graph(frame: &RgbImage, boxes: &[OcrBox]) -> String {
    let (full_name, full_score, class_raw) = extract_full_frame_saint_graph(boxes);
    let (fw, fh) = frame.dimensions();
    if fw >= 1200 && fh >= 680 {
        let (zoom_name, zoom_score) = ocr_saint_graph_nameplate_with_score(frame);
        format!(
            "cls='{class_raw}' full='{full_name}'({full_score:.2}) zoom='{zoom_name}'({zoom_score:.2})"
        )
    } else {
        format!("cls='{class_raw}' full='{full_name}'({full_score:.2})")
    }
}

/// Closed-loop verification of the servant currently loaded in the left Saint Graph card
/// (`03`/`07`/`08`/`13`/`14`/`26`) using precomputed full-frame OCR boxes. Returns:
/// - `Some(true)`: name & class are consistent with `target_id`
/// - `Some(false)`: loaded card clearly belongs to a different servant
/// - `None`: left Saint Graph text was not readable or low-confidence uncertain on this frame
pub fn verify_selected_saint_graph(
    boxes: &[OcrBox],
    target_id: i32,
    target_name: &str,
    target_class_name: &str,
) -> Option<bool> {
    let (observed_name_raw, min_score, class_raw) = extract_full_frame_saint_graph(boxes);

    match_saint_graph_name_and_class(
        &observed_name_raw,
        min_score,
        &class_raw,
        target_id,
        target_name,
        target_class_name,
    )
}

/// Closed-loop Saint Graph verification with tight zoomed 3× nameplate ROI OCR fallback (`SAK-18`/`SAK-19`).
/// Fast-paths immediately on full-frame `Some(true)` or clear class contradiction; otherwise
/// crops and upscales the clean single-line nameplate strip `[60..330, 622..643]` (+ `48px` pad)
/// on real 1280×720 frames so 18px two-character names (`梅林`) verify reliably even under scrcpy compression.
pub fn verify_selected_saint_graph_with_frame(
    frame: &RgbImage,
    boxes: &[OcrBox],
    target_id: i32,
    target_name: &str,
    target_class_name: &str,
) -> Option<bool> {
    let (_full_name, _full_score, class_raw) = extract_full_frame_saint_graph(boxes);

    if class_text_contradicts(&class_raw, target_class_name) {
        return Some(false);
    }

    let full_res = verify_selected_saint_graph(boxes, target_id, target_name, target_class_name);
    if full_res == Some(true) {
        return Some(true);
    }

    let (fw, fh) = frame.dimensions();
    if fw >= 1200 && fh >= 680 {
        let (zoomed_name, zoomed_score) = ocr_saint_graph_nameplate_with_score(frame);
        if !zoomed_name.is_empty() {
            return match_saint_graph_name_and_class(
                &zoomed_name,
                zoomed_score,
                &class_raw,
                target_id,
                target_name,
                target_class_name,
            );
        }
    }

    full_res
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(text: &str, cx: f64, cy: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            x0: cx - 35.0,
            y0: cy - 10.0,
            x1: cx + 35.0,
            y1: cy + 10.0,
            score: 0.99,
        }
    }

    #[test]
    fn parses_servant_list_ocr_and_finds_castoria_in_picker() {
        let boxes = vec![
            mk("选择从者", 160.0, 40.0),
            mk("阿尔托莉雅·卡斯特", 240.0, 260.0),
            mk("Lv.90", 240.0, 220.0),
            mk("星之希耶尔", 520.0, 260.0),
            mk("Lv.100", 520.0, 220.0),
        ];
        assert!(is_servant_list_screen(&boxes));
        let parsed = parse_servant_list_ocr(&boxes);
        assert!(parsed.iter().any(|&(sid, lv, _)| sid == 284 && lv == Some(90)));
        assert!(parsed.iter().any(|&(sid, lv, _)| sid == 418 && lv == Some(100)));
        assert_eq!(find_servant_in_picker_ocr(&boxes, 284), Some((240, 260)));
    }

    #[test]
    fn picks_replaceable_slot_skipping_support_and_required_servants() {
        assert_eq!(
            pick_replaceable_frontline_slot(Some(2), [Some(418), Some(37), None], &[284]),
            Some(1)
        );
        assert_eq!(
            pick_replaceable_frontline_slot(Some(1), [Some(418), None, Some(37)], &[284]),
            Some(0)
        );
        assert_eq!(
            pick_replaceable_frontline_slot(Some(2), [Some(37), Some(284), None], &[284, 418]),
            Some(0)
        );
    }

    #[test]
    fn face_portrait_matcher_locates_castoria_in_picker_grid_and_scrolls_to_top_first() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        let face_path = assets.join("servants/284/face_atlas_asc0.png");
        if !face_path.is_file() {
            return;
        }
        let face = image::open(&face_path).expect("open 284 face").to_rgb8();
        let resized = image::imageops::resize(
            &face,
            120,
            120,
            image::imageops::FilterType::Triangle,
        );
        let mut grid_frame = RgbImage::from_pixel(1280, 720, image::Rgb([18, 26, 42]));
        // Place Castoria's 120×120 icon at (200, 220) -> center (260, 280).
        image::imageops::overlay(&mut grid_frame, &resized, 200, 220);

        let hit = find_servant_in_picker_by_face(&grid_frame, &assets, 284)
            .expect("Castoria face portrait should match in picker grid");
        assert!(
            (hit.0 - 260).abs() <= 10 && (hit.1 - 280).abs() <= 10,
            "expected hit near (260, 280), got {hit:?}"
        );

        // Verify `ensure_required_servants_in_formation` taps slot 1, scrolls to top first,
        // matches Castoria by face, taps her, and taps `决定`.
        struct MockPickerDev {
            frame: RgbImage,
            taps: Vec<(i32, i32)>,
            swipes: Vec<(i32, i32, i32, i32, u32)>,
        }
        impl DeviceIo for MockPickerDev {
            fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
                Ok(self.frame.clone())
            }
            fn tap(&mut self, x: i32, y: i32) -> Result<(), DeviceError> {
                self.taps.push((x, y));
                Ok(())
            }
            fn swipe(
                &mut self,
                x1: i32,
                y1: i32,
                x2: i32,
                y2: i32,
                ms: u32,
            ) -> Result<(), DeviceError> {
                self.swipes.push((x1, y1, x2, y2, ms));
                Ok(())
            }
            fn reconnect(&mut self) -> Result<(), DeviceError> {
                Ok(())
            }
        }
        let mut dev = MockPickerDev {
            frame: grid_frame,
            taps: Vec::new(),
            swipes: Vec::new(),
        };
        let roster = RosterCache::default();
        let frontline = [
            FormationSlotStats { slot: 0, level: Some(1), ..Default::default() },
            FormationSlotStats { slot: 1, level: Some(1), ..Default::default() },
            FormationSlotStats { slot: 2, is_support: true, ..Default::default() },
        ];
        let out = ensure_required_servants_in_formation(
            &mut dev,
            &[],
            &roster,
            "default",
            &frontline,
            &[284],
            Some(&assets),
            2,
            0,
        )
        .unwrap();
        assert_eq!(
            out,
            FormationSubstituteOutcome::Substituted {
                slot: 1,
                servant_id: 284
            }
        );
        // Must tap slot 1 -> scrollbar top -> Castoria -> 决定.
        assert_eq!(dev.taps[0], FORMATION_SLOT_CENTERS[1]);
        assert_eq!(dev.taps[1], PICKER_SCROLLBAR_TOP_POS);
        assert_eq!(*dev.taps.last().unwrap(), FORMATION_CONFIRM_EDIT_POS);
        // Must perform at least one upward-pull swipe before scanning.
        assert_eq!(
            dev.swipes[0],
            (
                ROSTER_SCROLL_UP_START.0,
                ROSTER_SCROLL_UP_START.1,
                ROSTER_SCROLL_UP_END.0,
                ROSTER_SCROLL_UP_END.1,
                ROSTER_SCROLL_MS
            )
        );
    }

    #[test]
    fn ensure_required_servants_returns_already_present_when_castoria_is_in_frontline() {
        let mut roster = RosterCache::default();
        roster.upsert_scanned_servants(
            "main",
            &[AccountServantProfile {
                servant_id: 284,
                level: Some(90),
                atk: Some(11_860),
                ..Default::default()
            }],
        );
        let frontline = [
            FormationSlotStats {
                slot: 0,
                level: Some(100),
                atk: Some(14_727),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 1,
                level: Some(90),
                atk: Some(11_860),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 2,
                is_support: true,
                ..Default::default()
            },
        ];

        struct DummyDev;
        impl DeviceIo for DummyDev {
            fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
                Ok(RgbImage::new(1280, 720))
            }
            fn tap(&mut self, _x: i32, _y: i32) -> Result<(), DeviceError> {
                panic!("should not tap when required servant is already present")
            }
            fn swipe(&mut self, _: i32, _: i32, _: i32, _: i32, _: u32) -> Result<(), DeviceError> {
                panic!("should not swipe when required servant is already present")
            }
            fn reconnect(&mut self) -> Result<(), DeviceError> {
                Ok(())
            }
        }
        let mut dev = DummyDev;
        let out = ensure_required_servants_in_formation(
            &mut dev,
            &[],
            &roster,
            "main",
            &frontline,
            &[284],
            None,
            2,
            0,
        )
        .unwrap();
        assert_eq!(out, FormationSubstituteOutcome::AlreadyPresent);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dex_grid_infers_all_18_ids_and_owned_status_from_real_screenshot() {
        let img_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/auto_raise/22_dex_spirit_origin.png");
        if !img_path.is_file() {
            return;
        }
        let img = image::open(&img_path).expect("open 22_dex_spirit_origin").to_rgb8();
        let boxes = ocr_image(&img);
        assert_eq!(parse_dex_header_totals(&boxes), Some((239, 459)));

        let cells = parse_dex_page(&img, &boxes, 459);
        let by_id: BTreeMap<i32, DexCellState> = cells
            .iter()
            .map(|c| (c.servant_id, c.state))
            .collect();

        // Rows 0..1 (1..=12) are full rows, Row 2 (13..=18) is partial bottom row.
        for id in 1..=18 {
            assert!(by_id.contains_key(&id), "missing dex cell #{id} from {by_id:?}");
        }
        // Owned: 1,2,3,4, 7,9,11, 13,14,15,16,17
        for owned_id in [1, 2, 3, 4, 7, 9, 11, 13, 14, 15, 16, 17] {
            assert_eq!(
                by_id.get(&owned_id),
                Some(&DexCellState::Owned),
                "expected #{owned_id} Owned, got {:?}",
                by_id.get(&owned_id)
            );
        }
        // Unsummoned (`未召唤`): 5,8,10,12,18
        for unsum_id in [5, 8, 10, 12, 18] {
            assert_eq!(
                by_id.get(&unsum_id),
                Some(&DexCellState::Unsummoned),
                "expected #{unsum_id} Unsummoned, got {:?}",
                by_id.get(&unsum_id)
            );
        }
        // Unseen placeholder: 6
        assert_eq!(by_id.get(&6), Some(&DexCellState::Unseen));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn upper_face_matcher_handles_exp2x_and_can_enhance_overlays() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/auto_raise");
        let dex_path = dir.join("22_dex_spirit_origin.png");
        let pick02_path = dir.join("02_enhance_servant_picker.png");
        let pick12_path = dir.join("12_skill_picker.png");
        if !dex_path.is_file() || !pick02_path.is_file() || !pick12_path.is_file() {
            return;
        }
        let dex_img = image::open(&dex_path).unwrap().to_rgb8();
        let dex_boxes = ocr_image(&dex_img);
        let cells = parse_dex_page(&dex_img, &dex_boxes, 459);

        let tmp = std::env::temp_dir().join("fgo_test_dex_faces_upper");
        let _ = fs::remove_dir_all(&tmp);
        for c in &cells {
            if c.state == DexCellState::Owned && c.full_row {
                assert!(save_dex_upper_face(&dex_img, c, &tmp));
            }
        }

        // 02_enhance_servant_picker.png: #1 Mash is at (r0,c4) ~ (907, 286), #2 Artoria at (r1,c4) ~ (907, 486).
        let img02 = image::open(&pick02_path).unwrap().to_rgb8();
        let boxes02 = ocr_image(&img02);
        let mash02 = rank_picker5_candidates(&img02, &boxes02, 1, Some(&tmp), None);
        assert!(!mash02.is_empty());
        assert!(
            (mash02[0].1.0 - 907).abs() <= 20 && (mash02[0].1.1 - 286).abs() <= 20,
            "Mash on 02 expected near (907,286), got {:?}",
            &mash02[..mash02.len().min(3)]
        );
        let art02 = rank_picker5_candidates(&img02, &boxes02, 2, Some(&tmp), None);
        assert!(
            (art02[0].1.0 - 907).abs() <= 20 && (art02[0].1.1 - 486).abs() <= 20,
            "Artoria on 02 expected near (907,486), got {:?}",
            &art02[..art02.len().min(3)]
        );

        // 12_skill_picker.png (all cards have `可以强化` overlay!):
        // #2 Artoria is at (r0,c1) ~ (346, 286), #1 Mash at (r1,c3) ~ (720, 486), #3 Salter at (r1,c4) ~ (907, 486).
        let img12 = image::open(&pick12_path).unwrap().to_rgb8();
        let boxes12 = ocr_image(&img12);
        let art12 = rank_picker5_candidates(&img12, &boxes12, 2, Some(&tmp), None);
        assert!(
            (art12[0].1.0 - 346).abs() <= 20 && (art12[0].1.1 - 286).abs() <= 20,
            "Artoria on 12 expected near (346,286), got {:?}",
            &art12[..art12.len().min(3)]
        );
        let salter12 = rank_picker5_candidates(&img12, &boxes12, 3, Some(&tmp), None);
        assert!(
            (salter12[0].1.0 - 907).abs() <= 20 && (salter12[0].1.1 - 486).abs() <= 20,
            "Salter on 12 expected near (907,486), got {:?}",
            &salter12[..salter12.len().min(3)]
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn saint_graph_verifier_confirms_and_rejects_real_screenshots() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/auto_raise");
        if !dir.is_dir() {
            return;
        }
        let ocr = |f: &str| {
            let img = image::open(dir.join(f)).unwrap().to_rgb8();
            ocr_image(&img)
        };

        assert!(!is_enhance_servant_selected(&ocr("01_servant_enhance_empty.png")));
        assert!(!is_enhance_servant_selected(&ocr("11_skill_enhance_empty.png")));

        let salome = ocr("03_servant_enhance_selected_lv1.png");
        assert!(is_enhance_servant_selected(&salome));
        assert_eq!(verify_selected_saint_graph(&salome, 260, "莎乐美", "berserker"), Some(true));
        assert_eq!(verify_selected_saint_graph(&salome, 284, "阿尔托莉雅·卡斯特", "caster"), Some(false));

        let salter = ocr("07_servant_enhance_at_cap.png");
        assert!(is_enhance_servant_selected(&salter));
        assert_eq!(
            verify_selected_saint_graph(&salter, 3, "阿尔托莉雅·潘德拉贡〔Alter〕", "saber"),
            Some(true)
        );
        assert_eq!(verify_selected_saint_graph(&salter, 284, "阿尔托莉雅·卡斯特", "caster"), Some(false));

        let ciel = ocr("14_skill_enhance_ciel_lv10.png");
        assert!(is_enhance_servant_selected(&ciel));
        assert_eq!(
            verify_selected_saint_graph(&ciel, 418, "谜之代行者C.I.E.L", "moonCancer"),
            Some(true)
        );
        assert_eq!(verify_selected_saint_graph(&ciel, 3, "阿尔托莉雅·潘德拉贡〔Alter〕", "saber"), Some(false));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn merlin_scrcpy_flicker_frame_verifies_via_zoomed_nameplate_roi() {
        let img_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/auto_raise/35_merlin_selected_scrcpy_flicker.png");
        if !img_path.is_file() {
            return;
        }
        let img = image::open(&img_path).unwrap().to_rgb8();
        let boxes = ocr_image(&img);

        let zoomed = ocr_saint_graph_nameplate(&img);
        assert!(
            zoomed.contains("梅林"),
            "3x padded nameplate ROI must read 梅林 cleanly, got {zoomed:?}"
        );
        assert_eq!(
            verify_selected_saint_graph_with_frame(&img, &boxes, 150, "梅林", "caster"),
            Some(true),
            "Merlin must verify via zoomed ROI even when full-frame Scrcpy OCR flickers to 鸩林"
        );
        // Simulate worst-case garbled/missing full-frame name box while Caster class matches.
        let garbled_boxes = vec![mk("Caster", 196.0, 607.0), mk("鸩林", 196.0, 635.0)];
        assert_eq!(
            verify_selected_saint_graph(&garbled_boxes, 150, "梅林", "caster"),
            Some(false)
        );
        assert_eq!(
            verify_selected_saint_graph_with_frame(&img, &garbled_boxes, 150, "梅林", "caster"),
            Some(true)
        );
        // Must still reject a different Caster (Castoria) on Merlin's Saint Graph!
        assert_eq!(
            verify_selected_saint_graph_with_frame(
                &img,
                &boxes,
                284,
                "阿尔托莉雅·卡斯特",
                "caster"
            ),
            Some(false)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn picker_9card_real_screenshot_skips_deselect_detects_no_scrollbar_and_ranks_clean_eye_band() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let raw = root.join("artifacts/raw/auto_raise");
        let p02 = raw.join("02_enhance_servant_picker.png");
        let p12 = raw.join("12_skill_picker.png");
        let p36 = raw.join("36_picker_5star_caster_9cards.png");
        let dex_dir = root.join("config/dex_faces");
        let assets_dir = root.join("assets/cn");
        if !p02.is_file() || !p12.is_file() || !p36.is_file() {
            return;
        }

        let img02 = image::open(&p02).unwrap().to_rgb8();
        let img12 = image::open(&p12).unwrap().to_rgb8();
        let img36 = image::open(&p36).unwrap().to_rgb8();

        assert_eq!(
            picker5_scrollbar_state(&img02),
            PickerScrollbarState::Present {
                at_top: true,
                at_bottom: false
            }
        );
        assert_eq!(
            picker5_scrollbar_state(&img12),
            PickerScrollbarState::Present {
                at_top: true,
                at_bottom: false
            }
        );
        assert_eq!(
            picker5_scrollbar_state(&img36),
            PickerScrollbarState::Absent,
            "9-card filtered picker has no scrollbar"
        );

        let boxes36 = ocr_image(&img36);
        assert!(
            picker5_slot_has_deselect(&boxes36, PICKER5_COL_X0[0], PICKER5_ROW_Y0[0]),
            "R0C0 Castoria displays 卸除 on 36_picker_5star_caster_9cards.png"
        );

        if dex_dir.join("150.png").is_file() {
            let merlin_cands = rank_picker5_candidates(
                &img36,
                &boxes36,
                150,
                Some(&dex_dir),
                Some(&assets_dir),
            );
            // Must exclude R0C0 (159, 286) carrying `卸除`, leaving 8 selectable 5★ Casters.
            assert_eq!(merlin_cands.len(), 8);
            assert!(
                !merlin_cands.iter().any(|&(_, (x, y))| (x - 159).abs() <= 16 && (y - 286).abs() <= 16),
                "must never return the 卸除 card as a tap candidate: {merlin_cands:?}"
            );
            assert!(
                (merlin_cands[0].1.0 - 346).abs() <= 16
                    && (merlin_cands[0].1.1 - 286).abs() <= 16
                    && merlin_cands[0].0 < 0.22,
                "Merlin R0C1 must rank #1 with tight clean eye-band distance, got {:?}",
                &merlin_cands[..3]
            );
        }

        if dex_dir.join("284.png").is_file() {
            // Strip `卸除` to simulate picking Castoria when another servant (or empty) is loaded.
            let boxes_no_deselect: Vec<OcrBox> = boxes36
                .iter()
                .filter(|b| !b.text.contains("卸除"))
                .cloned()
                .collect();
            let castoria_cands = rank_picker5_candidates(
                &img36,
                &boxes_no_deselect,
                284,
                Some(&dex_dir),
                Some(&assets_dir),
            );
            assert!(
                (castoria_cands[0].1.0 - 159).abs() <= 16
                    && (castoria_cands[0].1.1 - 286).abs() <= 16
                    && castoria_cands[0].0 < 0.12,
                "Castoria R0C0 must beat Tamamo on EXP-2x banner via clean eye-band, got {:?}",
                &castoria_cands[..3]
            );
        }
    }

    #[test]
    fn low_conf_short_name_misread_is_uncertain_not_false_mismatch() {
        let mk_scored = |text: &str, cx: f64, cy: f64, score: f64| OcrBox {
            text: text.to_string(),
            x0: cx - 35.0,
            y0: cy - 10.0,
            x1: cx + 35.0,
            y1: cy + 10.0,
            score,
        };

        // Low-confidence 1-char glyph swaps on 2-char `梅林` (`鸩林`, `海林`) or severe 2-char smear
        // (`1杯`) MUST return `None` (uncertain -> wait for next clean frame), NEVER `Some(false)`.
        for bad in ["鸩林", "海林", "1杯"] {
            let boxes = vec![
                mk_scored("Caster", 190.0, 608.0, 1.0),
                mk_scored(bad, 190.0, 634.0, 0.30),
            ];
            assert_eq!(
                verify_selected_saint_graph(&boxes, 150, "梅林", "caster"),
                None,
                "low-conf short misread `{bad}`(0.30) must be uncertain, not hard mismatch"
            );
        }

        // Real wrong 5★ Casters or class contradictions MUST still return `Some(false)`!
        for wrong in ["玉藻前", "诸葛孔明", "阿尔托莉雅·卡斯特", "山鲁佐德"] {
            let boxes = vec![
                mk_scored("Caster", 190.0, 608.0, 1.0),
                mk_scored(wrong, 190.0, 634.0, 0.99),
            ];
            assert_eq!(
                verify_selected_saint_graph(&boxes, 150, "梅林", "caster"),
                Some(false),
                "confident different Caster `{wrong}` must still return Some(false)"
            );
        }
        let wrong_class = vec![
            mk_scored("Saber", 190.0, 608.0, 1.0),
            mk_scored("鸩林", 190.0, 634.0, 0.30),
        ];
        assert_eq!(
            verify_selected_saint_graph(&wrong_class, 150, "梅林", "caster"),
            Some(false),
            "class contradiction must immediately return Some(false)"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn tight_padded_nameplate_roi_verifies_all_real_enhance_screenshots_and_blurred_merlin() {
        let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/auto_raise");
        let cases: &[(&str, i32, &str, &str)] = &[
            ("35_merlin_selected_scrcpy_flicker.png", 150, "梅林", "caster"),
            ("03_servant_enhance_selected_lv1.png", 252, "莎乐美", "berserker"),
            ("07_servant_enhance_at_cap.png", 2, "阿尔托莉雅·潘德拉贡", "saber"),
            ("08_ascension_screen.png", 2, "阿尔托莉雅·潘德拉贡", "saber"),
            ("13_skill_enhance_selected.png", 2, "阿尔托莉雅·潘德拉贡", "saber"),
            ("14_skill_enhance_ciel_lv10.png", 422, "星之希耶尔", "moonCancer"),
            ("15_skill_missing_materials.png", 422, "星之希耶尔", "moonCancer"),
            ("26_servant_enhance_grail_max.png", 422, "星之希耶尔", "moonCancer"),
            ("33_red_gem_false_shortage.png", 284, "阿尔托莉雅·卡斯特", "caster"),
        ];
        for &(file, id, name, cls) in cases {
            let p = raw.join(file);
            if !p.is_file() {
                continue;
            }
            let img = image::open(&p).unwrap().to_rgb8();
            let (zoomed, score) = ocr_saint_graph_nameplate_with_score(&img);
            assert!(
                !zoomed.is_empty(),
                "tight padded ROI returned empty on {file}"
            );
            assert_eq!(
                verify_selected_saint_graph_with_frame(&img, &[], id, name, cls),
                Some(true),
                "expected Some(true) on {file} (zoomed='{zoomed}' score={score:.2})"
            );
        }

        // Also simulate a slight scrcpy P-frame 3×3 blur on Merlin: must NEVER return Some(false)!
        let p35 = raw.join("35_merlin_selected_scrcpy_flicker.png");
        if p35.is_file() {
            let img35 = image::open(&p35).unwrap().to_rgb8();
            let blurred = image::imageops::blur(&img35, 0.7);
            let res = verify_selected_saint_graph_with_frame(&blurred, &[], 150, "梅林", "caster");
            assert_eq!(
                res,
                Some(true),
                "blurred Merlin frame should verify cleanly via tight padded ROI, got {res:?}"
            );
        }

        // Also check single-char Stage 4 `#385 梣` (`41_aesc_single_char_nameplate.png`):
        // Vision OCR on the 15px rare kanji returns either `梣` (`Some(true)`) or low-conf 1-char
        // uncertain (`None`), NEVER `Some(false)`, while class `Caster` matches cleanly!
        let p41 = raw.join("41_aesc_single_char_nameplate.png");
        if p41.is_file() {
            let img41 = image::open(&p41).unwrap().to_rgb8();
            let boxes41 = ocr_image(&img41);
            assert!(
                saint_graph_class_matches(&boxes41, "caster"),
                "41_aesc_single_char_nameplate must confirm Caster class"
            );
            let res41 = verify_selected_saint_graph_with_frame(
                &img41,
                &boxes41,
                385,
                "雨之魔女梣",
                "caster",
            );
            assert_ne!(
                res41,
                Some(false),
                "41_aesc_single_char_nameplate must NEVER return Some(false) for #385"
            );
        }
    }

    #[test]
    fn single_char_alias_verifies_aesc_without_false_matching_other_servants() {
        let mk_scored = |text: &str, cx: f64, cy: f64, score: f64| OcrBox {
            text: text.to_string(),
            x0: cx - 35.0,
            y0: cy - 10.0,
            x1: cx + 35.0,
            y1: cy + 10.0,
            score,
        };
        // Exact 1-char Stage 4 nameplate `梣` verifies #385 雨之魔女梣.
        let aesc_boxes = vec![
            mk_scored("Caster", 190.0, 608.0, 1.0),
            mk_scored("梣", 190.0, 634.0, 0.30),
        ];
        assert_eq!(
            verify_selected_saint_graph(&aesc_boxes, 385, "雨之魔女梣", "caster"),
            Some(true)
        );
        // Same 1-char nameplate MUST NOT match any other 5★ Caster.
        assert_eq!(
            verify_selected_saint_graph(&aesc_boxes, 284, "阿尔托莉雅·卡斯特", "caster"),
            None
        );
        assert_eq!(
            verify_selected_saint_graph(&aesc_boxes, 415, "久远寺有珠", "caster"),
            None
        );
        // 1-char partial fragment `梅` MUST NOT match `梅林` (no 1-char alias).
        let frag_boxes = vec![
            mk_scored("Caster", 190.0, 608.0, 1.0),
            mk_scored("梅", 190.0, 634.0, 0.50),
        ];
        assert_eq!(
            verify_selected_saint_graph(&frag_boxes, 150, "梅林", "caster"),
            None
        );
        // Different multi-char Caster MUST still return `Some(false)` when targeting #385.
        let wrong_boxes = vec![
            mk_scored("Caster", 190.0, 608.0, 1.0),
            mk_scored("阿尔托莉雅·卡斯特", 190.0, 634.0, 0.80),
        ];
        assert_eq!(
            verify_selected_saint_graph(&wrong_boxes, 385, "雨之魔女梣", "caster"),
            Some(false)
        );
    }
}

#[cfg(test)]
mod dex_validation_tests {
    use super::*;

    #[test]
    fn discovery_is_not_ownership_and_partial_pages_never_commit() {
        let mut scan = DexScan::default();
    let mut obscured = std::collections::BTreeSet::new();
        let frame = RgbImage::new(1280, 720);
        let mut first = DexCellObservation {
            servant_id: 1, state: DexCellState::Owned, x0: 70, y0: 200, full_row: false,
        };
        scan.observe(&frame, &first, true).unwrap();
        assert!(scan.faces.is_empty());
        first.full_row = true;
        scan.observe(&frame, &first, true).unwrap();
        scan.observe(&frame, &first, true).unwrap();
        scan.observe(&frame, &DexCellObservation {
            servant_id: 3, state: DexCellState::Unseen, ..first
        }, true).unwrap();
        assert!(scan.validate(2, 3, false).is_err());
        scan.observe(&frame, &DexCellObservation {
            servant_id: 2, state: DexCellState::Unsummoned, ..first
        }, true).unwrap();
        assert!(scan.validate(2, 3, true).is_err());
        assert!(scan.validate(1, 3, false).is_err());
        assert_eq!(scan.validate(2, 3, false).unwrap(), [1]);
        assert_eq!(scan.faces.len(), 1);
        first.state = DexCellState::Unseen;
        assert!(scan.observe(&frame, &first, true).is_err());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn real_dex_dark_emblem_and_grid_without_full_page_ocr() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/auto_raise");
        let dark = image::open(root.join("dex_dark.png")).unwrap().to_rgb8();
        let cells = dex_cells(&dark, &ocr_image(&dark), 460);
        let state = |id| cells.iter().find(|c| c.servant_id == id).unwrap().state;
        assert_eq!(state(107), DexCellState::Owned);
        assert_eq!(state(108), DexCellState::Unseen);
        assert_eq!(state(103), DexCellState::Unsummoned);
        let grid = image::open(root.join("dex_grid.png")).unwrap().to_rgb8();
        let cells = dex_cells(&grid, &[], 460);
        assert_eq!(cells.first().unwrap().servant_id, 397);
        assert_eq!(cells.last().unwrap().servant_id, 408);
    }
}
