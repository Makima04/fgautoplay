//! Native macOS Vision Framework OCR bridge and row-anchored SupportOcr implementation.

use std::time::Instant;

use image::imageops::{FilterType, crop_imm, resize};
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::ocr_rois::OcrRoiConfig;
use crate::pixel_digits::{pixel_int_roi, pixel_np_roi, pixel_stage_pair_roi};
use crate::support::{SupportOcr, SupportRow};

#[derive(Debug, Clone, Deserialize)]
pub struct OcrBox {
    pub text: String,
    pub score: f64,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl OcrBox {
    pub fn cy(&self) -> f64 {
        0.5 * (self.y0 + self.y1)
    }
}

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::{CStr, c_char, c_int};

    extern "C" {
        pub fn fgo_vision_ocr_rgba(rgba: *const u8, width: c_int, height: c_int) -> *mut c_char;
        pub fn fgo_vision_ocr_digits_rgba(
            rgba: *const u8,
            width: c_int,
            height: c_int,
        ) -> *mut c_char;
        pub fn fgo_vision_free(ptr: *mut c_char);
    }

    pub fn ocr_rgba(rgba: &[u8], width: u32, height: u32, fast_digits: bool) -> String {
        unsafe {
            let ptr = if fast_digits {
                fgo_vision_ocr_digits_rgba(rgba.as_ptr(), width as c_int, height as c_int)
            } else {
                fgo_vision_ocr_rgba(rgba.as_ptr(), width as c_int, height as c_int)
            };
            if ptr.is_null() {
                return "[]".to_string();
            }
            let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
            fgo_vision_free(ptr);
            s
        }
    }
}

fn ocr_image_inner(img: &RgbImage, fast_digits: bool) -> Vec<OcrBox> {
    #[cfg(target_os = "macos")]
    {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let raw = img.as_raw();
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for chunk in raw.chunks_exact(3) {
            rgba.push(chunk[0]);
            rgba.push(chunk[1]);
            rgba.push(chunk[2]);
            rgba.push(255);
        }
        let json = ffi::ocr_rgba(&rgba, w, h, fast_digits);
        serde_json::from_str::<Vec<OcrBox>>(&json).unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (img, fast_digits);
        Vec::new()
    }
}

/// Run native Vision OCR (Accurate, zh-Hans + en-US) on an RGB image.
pub fn ocr_image(img: &RgbImage) -> Vec<OcrBox> {
    ocr_image_inner(img, false)
}

/// Run lightweight Vision OCR (Fast, en-US only) optimized for numeric HUD ROIs.
pub fn ocr_image_fast_digits(img: &RgbImage) -> Vec<OcrBox> {
    ocr_image_inner(img, true)
}

/// Pre-warm macOS Vision OCR on a tiny dummy image in the background at GUI startup
/// so the first live game frame avoids the ~13s model cold-start delay.
pub fn warmup_vision_ocr() {
    #[cfg(target_os = "macos")]
    {
        let dummy = RgbImage::from_pixel(64, 32, image::Rgb([0, 0, 0]));
        let _ = ocr_image(&dummy);
    }
}

/// Preprocess a tight numeric HUD ROI for macOS Vision `Fast` mode:
/// 1) Upscale (`>= 3x`) with CatmullRom so strokes have clean width;
/// 2) Soft-threshold bright white/gold HUD glyphs into crisp black ink on a pure white canvas
///    (eliminating colorful servant backgrounds & glowing NP bar bleed while preserving anti-aliasing);
/// 3) Add a 16px white margin on all 4 sides so Vision's Fast segmenter never clips edge digits.
fn preprocess_fast_digits_roi(sub: &RgbImage, scale: u32) -> (RgbImage, u32, u32) {
    let s = scale.max(3);
    let up = resize(sub, sub.width() * s, sub.height() * s, FilterType::CatmullRom);
    let pad: u32 = 16;
    let (uw, uh) = up.dimensions();
    let mut canvas = RgbImage::from_pixel(uw + pad * 2, uh + pad * 2, image::Rgb([255, 255, 255]));
    for y in 0..uh {
        for x in 0..uw {
            let p = up.get_pixel(x, y).0;
            let r = p[0] as f32;
            let g = p[1] as f32;
            let b = p[2] as f32;
            let lum = 0.299 * r + 0.587 * g + 0.114 * b;
            let max_c = r.max(g).max(b);
            let score = lum.max(max_c * 0.85);
            // Smooth ramp: background (<=145) -> white 255; bright white/gold digits (>=215) -> black 0.
            let ink = if score <= 145.0 {
                255u8
            } else if score >= 215.0 {
                0u8
            } else {
                ((215.0 - score) / 70.0 * 255.0).round().clamp(0.0, 255.0) as u8
            };
            canvas.put_pixel(x + pad, y + pad, image::Rgb([ink, ink, ink]));
        }
    }
    (canvas, s, pad)
}

fn ocr_roi_inner(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
    fast_digits: bool,
) -> Vec<OcrBox> {
    let (fw, fh) = frame.dimensions();
    let x0 = x0.min(fw);
    let y0 = y0.min(fh);
    let x1 = x1.min(fw).max(x0);
    let y1 = y1.min(fh).max(y0);
    if x1 - x0 < 4 || y1 - y0 < 4 {
        return Vec::new();
    }
    let sub = crop_imm(frame, x0, y0, x1 - x0, y1 - y0).to_image();
    let (work, used_scale, pad) = if fast_digits {
        preprocess_fast_digits_roi(&sub, scale)
    } else if scale > 1 {
        (
            resize(
                &sub,
                sub.width() * scale,
                sub.height() * scale,
                FilterType::CatmullRom,
            ),
            scale,
            0,
        )
    } else {
        (sub, 1, 0)
    };
    let inv = 1.0 / (used_scale.max(1) as f64);
    let pad_f = pad as f64;
    ocr_image_inner(&work, fast_digits)
        .into_iter()
        .map(|mut b| {
            b.x0 = (b.x0 - pad_f) * inv + x0 as f64;
            b.x1 = (b.x1 - pad_f) * inv + x0 as f64;
            b.y0 = (b.y0 - pad_f) * inv + y0 as f64;
            b.y1 = (b.y1 - pad_f) * inv + y0 as f64;
            b
        })
        .collect()
}

/// Crop a region, optionally upscale, and run Vision OCR (Accurate).
pub fn ocr_roi(frame: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32, scale: u32) -> Vec<OcrBox> {
    ocr_roi_inner(frame, x0, y0, x1, y1, scale, false)
}

/// Crop a region, apply contrast + padding preprocessing, and run lightweight numeric Vision OCR (Fast, en-US).
pub fn ocr_roi_fast_digits(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
) -> Vec<OcrBox> {
    ocr_roi_inner(frame, x0, y0, x1, y1, scale, true)
}

pub fn parse_np_level(text: &str) -> Option<u32> {
    let normalized = text
        .replace("特级", "等级")
        .replace("等绐", "等级")
        .replace("Lv.", "等级")
        .replace("LV.", "等级");
    if let Some(pos) = normalized.find("等级") {
        let rest = &normalized[pos + "等级".len()..];
        for ch in rest.chars() {
            if ch.is_whitespace() {
                continue;
            }
            if let Some(d) = ch.to_digit(10) {
                if (1..=5).contains(&d) {
                    return Some(d);
                }
            }
            break;
        }
    }
    None
}

pub fn parse_level(text: &str) -> Option<u32> {
    if text.contains("日前") || text.contains("登录") || text.contains("友情") {
        return None;
    }
    // Check "current/cap" pattern first (e.g. 120/120).
    if let Some(slash) = text.find('/') {
        let left_digits: String = text[..slash]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let right_digits: String = text[slash + 1..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let (Ok(cur), Ok(cap)) = (left_digits.parse::<u32>(), right_digits.parse::<u32>()) {
            let fixed = if cur * 10 == cap && matches!(cap, 60 | 65 | 70 | 80 | 90 | 100 | 110 | 120)
            {
                cap
            } else {
                cur
            };
            if (1..=120).contains(&fixed) {
                return Some(fixed);
            }
        }
    }
    // Strip stray leading '0' before CJK text (e.g. "0线55").
    let mut digits = String::new();
    let mut started = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            if !started && ch == '0' {
                continue;
            }
            started = true;
            digits.push(ch);
            if digits.len() >= 3 {
                break;
            }
        } else if started {
            break;
        }
    }
    digits.parse::<u32>().ok().filter(|&v| (1..=120).contains(&v))
}

pub fn parse_skill_slot(text: &str) -> Option<u32> {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            'O' | 'o' | 'ｏ' | '〇' => '0',
            other => other,
        })
        .skip_while(|c| !c.is_ascii_digit())
        .collect();
    if cleaned.starts_with("10") {
        return Some(10);
    }
    cleaned
        .chars()
        .next()
        .and_then(|c| c.to_digit(10))
        .filter(|&d| (1..=9).contains(&d))
}

/// Parse 3 support skill levels (`1..=10`) from a combined horizontal strip
/// (e.g. `"10 / 10 / 10"`, `"10 10 10"`, `"10/9/10"`) as a fallback when narrow per-slot crops miss.
pub fn parse_skill_strip(text: &str) -> Option<[u32; 3]> {
    let normalized: String = text
        .chars()
        .map(|c| match c {
            'O' | 'o' | 'ｏ' | '〇' => '0',
            '０'..='９' => char::from_u32(('0' as u32) + (c as u32 - '０' as u32)).unwrap_or(' '),
            '0'..='9' => c,
            _ => ' ',
        })
        .collect();
    let nums: Vec<u32> = normalized
        .split_whitespace()
        .filter_map(|tok| tok.parse::<u32>().ok())
        .filter(|&v| (1..=10).contains(&v))
        .collect();
    if nums.len() == 3 {
        Some([nums[0], nums[1], nums[2]])
    } else {
        None
    }
}

/// Native macOS Vision-backed SupportOcr: single pass for servant names + NP level,
/// plus targeted crops for level badge and 3 skill slots.
pub struct NativeSupportOcr;

impl NativeSupportOcr {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NativeSupportOcr {
    fn default() -> Self {
        Self::new()
    }
}

impl SupportOcr for NativeSupportOcr {
    fn read_rows(&mut self, frame: &RgbImage) -> Vec<SupportRow> {
        let (fw, fh) = frame.dimensions();
        let items = ocr_roi(frame, 220, 180, 1040.min(fw), 720.min(fh), 1);
        let mut anchors: Vec<&OcrBox> = items
            .iter()
            .filter(|it| it.x0 < 330.0 && it.text.contains("从者") && !it.text.contains("客将"))
            .collect();
        anchors.sort_by(|a, b| a.cy().total_cmp(&b.cy()));

        let mut rows = Vec::new();
        for anc in anchors {
            let ay = anc.cy().round() as i32;
            let mut name_items: Vec<&OcrBox> = items
                .iter()
                .filter(|it| it.x0 >= 320.0 && it.x0 < 780.0 && (it.cy() - ay as f64).abs() <= 22.0)
                .collect();
            name_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let servant_name: String = name_items.iter().map(|i| i.text.as_str()).collect();

            let mut np_items: Vec<&OcrBox> = items
                .iter()
                .filter(|it| {
                    it.x0 >= 320.0
                        && it.x0 < 780.0
                        && it.cy() >= (ay + 15) as f64
                        && it.cy() <= (ay + 58) as f64
                })
                .collect();
            np_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let np_text: String = np_items.iter().map(|i| i.text.as_str()).collect();
            let np_level = parse_np_level(&np_text);

            // Portrait top level badge (clamped >= 180 to stay below the class-filter header bar).
            let ly0 = (ay - 96).max(180) as u32;
            let ly1 = (ay - 56).max(180) as u32;
            let mut level = if ly1 >= ly0 + 12 {
                let lv_boxes = ocr_roi(frame, 75, ly0, 215, ly1, 2);
                lv_boxes.iter().find_map(|b| parse_level(&b.text))
            } else {
                None
            };
            if level.is_none() && ay >= 245 {
                let fy0 = (ay - 104).max(180) as u32;
                let fy1 = (ay - 48).max(180) as u32;
                if fy1 >= fy0 + 12 {
                    let lv_boxes = ocr_roi(frame, 65, fy0, 225, fy1, 2);
                    level = lv_boxes.iter().find_map(|b| parse_level(&b.text));
                }
            }

            // 3 left-aligned skill digit slots + full-strip fallback when any slot drops to 0.
            let sy0 = (ay + 43).max(0) as u32;
            let sy1 = (ay + 69).max(0) as u32;
            let skills = if sy1 <= fh {
                let slots = [(828u32, 858u32), (874, 904), (920, 950)];
                let mut sk = [0u32; 3];
                for (i, &(sx0, sx1)) in slots.iter().enumerate() {
                    let boxes = ocr_roi(frame, sx0, sy0, sx1, sy1, 2);
                    sk[i] = boxes.iter().find_map(|b| parse_skill_slot(&b.text)).unwrap_or(0);
                }
                if sk.iter().any(|&v| v == 0) {
                    let strip_boxes = ocr_roi(
                        frame,
                        815,
                        sy0.saturating_sub(4),
                        965u32.min(fw),
                        (sy1 + 4).min(fh),
                        2,
                    );
                    let mut sorted: Vec<&OcrBox> = strip_boxes.iter().collect();
                    sorted.sort_by(|a, b| a.x0.total_cmp(&b.x0));
                    let joined: String = sorted
                        .iter()
                        .map(|b| b.text.trim())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if let Some(full) = parse_skill_strip(&joined) {
                        for i in 0..3 {
                            if sk[i] == 0 {
                                sk[i] = full[i];
                            }
                        }
                    }
                }
                if sk.iter().any(|&v| v > 0) {
                    Some(sk)
                } else {
                    None
                }
            } else {
                None
            };

            let click_y = ay.clamp(220, (fh as i32 - 60).max(220));
            rows.push(SupportRow {
                anchor_y: ay,
                servant_name: servant_name.trim().to_string(),
                level,
                np_level,
                skills,
                click: (480, click_y),
            });
        }
        rows
    }
}

pub fn parse_int_digits(text: &str, min_val: i32, max_val: i32) -> Option<i32> {
    let digits: String = text
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            '０'..='９' => char::from_u32(('0' as u32) + (c as u32 - '０' as u32)),
            'O' | 'o' | 'Ｏ' | 'ｏ' | '〇' => Some('0'),
            _ => None,
        })
        .collect();
    if digits.is_empty() {
        return None;
    }
    let val = digits.parse::<i32>().ok()?;
    if (min_val..=max_val).contains(&val) {
        Some(val)
    } else {
        None
    }
}

/// Parse a servant NP gauge percentage (`0..=300`), truncating everything at and after `%` / `％`
/// so trailing glow/glyph noise (e.g. a clipped `%` misread as `1` -> `100%1`) never turns `100%`
/// into `1001 > 300`.
pub fn parse_np_percent(text: &str) -> Option<i32> {
    let head = text
        .split_once('%')
        .or_else(|| text.split_once('％'))
        .map_or(text, |(left, _)| left);
    parse_int_digits(head, 0, 300)
}

pub fn parse_stage_pair(text: &str) -> Option<(i32, i32)> {
    let slash = text.find('/')?;
    let cur = parse_int_digits(&text[..slash], 1, 9)?;
    let tot = parse_int_digits(&text[slash + 1..], 1, 9)?;
    if cur <= tot {
        Some((cur, tot))
    } else {
        None
    }
}

/// OCR an integer from a logical 1280×720 ROI. Returns `None` when unread.
pub fn ocr_int_roi(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
    min_val: i32,
    max_val: i32,
) -> Option<i32> {
    let boxes = ocr_roi(frame, x0, y0, x1, y1, scale);
    let combined: String = boxes.iter().map(|b| b.text.as_str()).collect();
    parse_int_digits(&combined, min_val, max_val)
        .or_else(|| boxes.iter().find_map(|b| parse_int_digits(&b.text, min_val, max_val)))
}

/// OCR a servant NP gauge percentage from a logical 1280×720 ROI.
pub fn ocr_np_roi(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
) -> Option<i32> {
    let boxes = ocr_roi(frame, x0, y0, x1, y1, scale);
    let combined: String = boxes.iter().map(|b| b.text.as_str()).collect();
    parse_np_percent(&combined)
        .or_else(|| boxes.iter().find_map(|b| parse_np_percent(&b.text)))
}

/// OCR the battle wave counter `(stage, stage_total)` from a custom ROI.
/// Falls back to individual single-digit crops and fail-safe `(1, 1)`.
pub fn ocr_stage_pair_roi(frame: &RgbImage, roi: [u32; 4]) -> (i32, i32) {
    let boxes = ocr_roi(frame, roi[0], roi[1], roi[2], roi[3], 3);
    let combined: String = boxes.iter().map(|b| b.text.as_str()).collect();
    if let Some(pair) = parse_stage_pair(&combined) {
        return pair;
    }
    for b in &boxes {
        if let Some(pair) = parse_stage_pair(&b.text) {
            return pair;
        }
    }
    let cur = ocr_int_roi(frame, 884, 14, 902, 37, 3, 1, 9).unwrap_or(1);
    let tot = ocr_int_roi(frame, 912, 13, 932, 38, 3, 1, 9).unwrap_or(cur);
    (cur, tot.max(cur))
}

/// OCR the battle wave counter `(stage, stage_total)` from `(880, 10, 940, 40)`.
pub fn ocr_stage_pair(frame: &RgbImage) -> (i32, i32) {
    ocr_stage_pair_roi(frame, [880, 10, 940, 40])
}

/// Selectable backend for numeric battle HUD reads (HP / NP / wave).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumericOcrMode {
    /// Full Vision Accurate (zh-Hans + en-US) — baseline ground truth.
    #[default]
    Accurate,
    /// Lightweight Vision Fast (en-US only) for numeric ROIs.
    Fast,
    /// Pure-Rust 10x14 pixel digit template matcher (falls back to Fast on miss).
    Template,
}

pub fn ocr_int_roi_fast(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
    min_val: i32,
    max_val: i32,
) -> Option<i32> {
    let boxes = ocr_roi_fast_digits(frame, x0, y0, x1, y1, scale);
    let combined: String = boxes.iter().map(|b| b.text.as_str()).collect();
    parse_int_digits(&combined, min_val, max_val)
        .or_else(|| boxes.iter().find_map(|b| parse_int_digits(&b.text, min_val, max_val)))
}

pub fn ocr_np_roi_fast(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
) -> Option<i32> {
    let boxes = ocr_roi_fast_digits(frame, x0, y0, x1, y1, scale);
    let combined: String = boxes.iter().map(|b| b.text.as_str()).collect();
    parse_np_percent(&combined)
        .or_else(|| boxes.iter().find_map(|b| parse_np_percent(&b.text)))
}

pub fn ocr_stage_pair_roi_fast(frame: &RgbImage, roi: [u32; 4]) -> (i32, i32) {
    let boxes = ocr_roi_fast_digits(frame, roi[0], roi[1], roi[2], roi[3], 2);
    let combined: String = boxes.iter().map(|b| b.text.as_str()).collect();
    if let Some(pair) = parse_stage_pair(&combined) {
        return pair;
    }
    for b in &boxes {
        if let Some(pair) = parse_stage_pair(&b.text) {
            return pair;
        }
    }
    let cur = ocr_int_roi_fast(frame, 884, 14, 902, 37, 2, 1, 9).unwrap_or(1);
    let tot = ocr_int_roi_fast(frame, 912, 13, 932, 38, 2, 1, 9).unwrap_or(cur);
    (cur, tot.max(cur))
}

pub fn read_int_roi_with_mode(
    frame: &RgbImage,
    r: [u32; 4],
    min_val: i32,
    max_val: i32,
    mode: NumericOcrMode,
) -> Option<i32> {
    match mode {
        NumericOcrMode::Accurate => ocr_int_roi(frame, r[0], r[1], r[2], r[3], 2, min_val, max_val),
        NumericOcrMode::Fast => ocr_int_roi_fast(frame, r[0], r[1], r[2], r[3], 2, min_val, max_val),
        NumericOcrMode::Template => pixel_int_roi(frame, r[0], r[1], r[2], r[3], min_val, max_val)
            .or_else(|| ocr_int_roi_fast(frame, r[0], r[1], r[2], r[3], 2, min_val, max_val)),
    }
}

pub fn read_np_roi_with_mode(frame: &RgbImage, r: [u32; 4], mode: NumericOcrMode) -> Option<i32> {
    match mode {
        NumericOcrMode::Accurate => ocr_np_roi(frame, r[0], r[1], r[2], r[3], 2),
        NumericOcrMode::Fast => ocr_np_roi_fast(frame, r[0], r[1], r[2], r[3], 2),
        NumericOcrMode::Template => pixel_np_roi(frame, r[0], r[1], r[2], r[3])
            .or_else(|| ocr_np_roi_fast(frame, r[0], r[1], r[2], r[3], 2)),
    }
}

pub fn read_stage_pair_with_mode(
    frame: &RgbImage,
    roi: [u32; 4],
    mode: NumericOcrMode,
) -> (i32, i32) {
    match mode {
        NumericOcrMode::Accurate => ocr_stage_pair_roi(frame, roi),
        NumericOcrMode::Fast => ocr_stage_pair_roi_fast(frame, roi),
        NumericOcrMode::Template => pixel_stage_pair_roi(frame, roi)
            .unwrap_or_else(|| ocr_stage_pair_roi_fast(frame, roi)),
    }
}

/// Compare Vision `Accurate` vs preprocessed Vision `Fast` on all 10 battle HUD ROIs
/// and return a compact accuracy + latency comparison string for `latest.log` / CLI benchmarks.
pub fn benchmark_numeric_ocr(frame: &RgbImage, rois: &OcrRoiConfig) -> String {
    let t_acc = Instant::now();
    let acc_ehp: [Option<i32>; 3] = std::array::from_fn(|i| {
        let r = rois.enemy_hp[i];
        ocr_int_roi(frame, r[0], r[1], r[2], r[3], 2, 0, 9_999_999)
    });
    let acc_shp: [Option<i32>; 3] = std::array::from_fn(|i| {
        let r = rois.servant_hp[i];
        ocr_int_roi(frame, r[0], r[1], r[2], r[3], 2, 0, 9_999_999)
    });
    let acc_np: [Option<i32>; 3] = std::array::from_fn(|i| {
        let r = rois.servant_np[i];
        ocr_np_roi(frame, r[0], r[1], r[2], r[3], 2)
    });
    let acc_st = ocr_stage_pair_roi(frame, rois.stage_pair);
    let acc_ms = t_acc.elapsed().as_secs_f64() * 1000.0;

    let t_fast = Instant::now();
    let fast_ehp: [Option<i32>; 3] = std::array::from_fn(|i| {
        let r = rois.enemy_hp[i];
        ocr_int_roi_fast(frame, r[0], r[1], r[2], r[3], 3, 0, 9_999_999)
    });
    let fast_shp: [Option<i32>; 3] = std::array::from_fn(|i| {
        let r = rois.servant_hp[i];
        ocr_int_roi_fast(frame, r[0], r[1], r[2], r[3], 3, 0, 9_999_999)
    });
    let fast_np: [Option<i32>; 3] = std::array::from_fn(|i| {
        let r = rois.servant_np[i];
        ocr_np_roi_fast(frame, r[0], r[1], r[2], r[3], 3)
    });
    let fast_st = ocr_stage_pair_roi_fast(frame, rois.stage_pair);
    let fast_ms = t_fast.elapsed().as_secs_f64() * 1000.0;

    let mut fast_ok = 0u32;
    let mut total = 0u32;
    let mut fast_diffs = Vec::new();

    let mut cmp_opt = |label: &str, gt: Option<i32>, fv: Option<i32>| {
        let Some(g) = gt else { return };
        total += 1;
        if fv == Some(g) {
            fast_ok += 1;
        } else {
            fast_diffs.push(format!("{label}:{fv:?}!={g}"));
        }
    };
    for i in 0..3 {
        cmp_opt(&format!("e{}", i + 1), acc_ehp[i], fast_ehp[i]);
        cmp_opt(&format!("s{}", i + 1), acc_shp[i], fast_shp[i]);
        cmp_opt(&format!("np{}", i + 1), acc_np[i], fast_np[i]);
    }
    total += 1;
    if fast_st == acc_st {
        fast_ok += 1;
    } else {
        fast_diffs.push(format!("st:{fast_st:?}!={acc_st:?}"));
    }

    let mut out = format!(
        "ocr_bench(acc={acc_ms:.1}ms fast={fast_ms:.1}ms[{fast_ok}/{total}])"
    );
    if !fast_diffs.is_empty() {
        out.push_str(&format!(" fast_diff=[{}]", fast_diffs.join(",")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_np_level_and_skills() {
        assert_eq!(parse_np_level("承继宿愿希望之剑等级5"), Some(5));
        assert_eq!(parse_np_level("鲜血魔女等级3^"), Some(3));
        assert_eq!(parse_level("等级120/120"), Some(120));
        assert_eq!(parse_level("0线55"), Some(55));
        assert_eq!(parse_skill_slot("101"), Some(10));
        assert_eq!(parse_skill_slot("5元"), Some(5));
        assert_eq!(parse_skill_slot("6.4"), Some(6));
        assert_eq!(parse_skill_strip("10 / 10 / 10"), Some([10, 10, 10]));
        assert_eq!(parse_skill_strip("10 9 1O"), Some([10, 9, 10]));
        assert_eq!(parse_skill_strip("10 / 10"), None);
    }

    #[test]
    fn parses_battle_digits_and_stage() {
        assert_eq!(parse_int_digits("9,399", 0, 9_999_999), Some(9399));
        assert_eq!(parse_int_digits("100%", 0, 300), Some(100));
        assert_eq!(parse_np_percent("100%"), Some(100));
        assert_eq!(parse_np_percent("100%1"), Some(100));
        assert_eq!(parse_np_percent("100％0"), Some(100));
        assert_eq!(parse_np_percent("131%"), Some(131));
        assert_eq!(parse_int_digits("０", 0, 300), Some(0));
        assert_eq!(parse_int_digits("abc", 0, 300), None);
        assert_eq!(parse_stage_pair("2/3"), Some((2, 3)));
        assert_eq!(parse_stage_pair("BATTLE 1 / 3"), Some((1, 3)));
        assert_eq!(parse_stage_pair("4/3"), None);
    }

    #[test]
    #[ignore = "measures macOS Vision OCR cold-start warmup (~13s)"]
    fn warmup_eliminates_first_real_frame_delay() {
        let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/07_quest.png");
        let frame = image::open(&sample).expect("open 07_quest.png").to_rgb8();

        let t0 = std::time::Instant::now();
        warmup_vision_ocr();
        let warm_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = std::time::Instant::now();
        let boxes = ocr_image(&frame);
        let real_ms = t1.elapsed().as_secs_f64() * 1000.0;
        println!("warmup={warm_ms:.1}ms first_real={real_ms:.1}ms boxes={}", boxes.len());
        assert!(!boxes.is_empty());
        assert!(real_ms < 2000.0, "expected warmed OCR < 2s, got {real_ms:.1}ms");
    }

    #[test]
    #[ignore = "benchmarks Accurate vs Fast vs Pixel Template numeric OCR on 10_attack.png"]
    fn bench_numeric_ocr_modes_on_10_attack() {
        let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/10_attack.png");
        let frame = image::open(&sample).expect("open 10_attack.png").to_rgb8();
        let rois = OcrRoiConfig::default();
        warmup_vision_ocr();
        let report = benchmark_numeric_ocr(&frame, &rois);
        println!("{report}");
        assert!(report.contains("ocr_bench("));
    }
}
