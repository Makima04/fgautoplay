//! Native macOS Vision Framework OCR bridge and row-anchored SupportOcr implementation.

use std::time::Instant;

use image::imageops::{FilterType, crop_imm, resize};
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::ocr_rois::OcrRoiConfig;
use crate::pixel_digits::{
    SUPPORT_SKILL_SLOT_XS, SupportCardFrame, detect_support_card_frames, pixel_int_roi,
    pixel_np_roi, pixel_skill_level_in_card, pixel_skill_level_roi, pixel_stage_pair_roi,
    slot_has_dark_outline,
};
use crate::support::{SupportOcr, SupportRow};

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrProfile {
    AccurateZhEn,
    AccurateEn,
    FastEn,
}

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::{CStr, c_char, c_int};

    use super::OcrProfile;

    extern "C" {
        pub fn fgo_vision_ocr_rgba(rgba: *const u8, width: c_int, height: c_int) -> *mut c_char;
        pub fn fgo_vision_ocr_accurate_en_rgba(
            rgba: *const u8,
            width: c_int,
            height: c_int,
        ) -> *mut c_char;
        pub fn fgo_vision_ocr_digits_rgba(
            rgba: *const u8,
            width: c_int,
            height: c_int,
        ) -> *mut c_char;
        pub fn fgo_vision_free(ptr: *mut c_char);
    }

    pub fn ocr_rgba(rgba: &[u8], width: u32, height: u32, profile: OcrProfile) -> String {
        unsafe {
            let ptr = match profile {
                OcrProfile::AccurateZhEn => {
                    fgo_vision_ocr_rgba(rgba.as_ptr(), width as c_int, height as c_int)
                }
                OcrProfile::AccurateEn => {
                    fgo_vision_ocr_accurate_en_rgba(rgba.as_ptr(), width as c_int, height as c_int)
                }
                OcrProfile::FastEn => {
                    fgo_vision_ocr_digits_rgba(rgba.as_ptr(), width as c_int, height as c_int)
                }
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

fn ocr_image_inner(img: &RgbImage, profile: OcrProfile) -> Vec<OcrBox> {
    #[cfg(target_os = "macos")]
    {
        use std::cell::RefCell;
        thread_local! {
            static RGBA_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        }
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let raw = img.as_raw();
        let needed = (w as usize) * (h as usize) * 4;
        let json = RGBA_SCRATCH.with(|cell| {
            let mut rgba = cell.borrow_mut();
            rgba.clear();
            if rgba.capacity() < needed {
                rgba.reserve(needed);
            }
            for chunk in raw.chunks_exact(3) {
                rgba.push(chunk[0]);
                rgba.push(chunk[1]);
                rgba.push(chunk[2]);
                rgba.push(255);
            }
            ffi::ocr_rgba(&rgba, w, h, profile)
        });
        serde_json::from_str::<Vec<OcrBox>>(&json).unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (img, profile);
        Vec::new()
    }
}

/// Run native Vision OCR (Accurate, zh-Hans + en-US) on an RGB image.
pub fn ocr_image(img: &RgbImage) -> Vec<OcrBox> {
    ocr_image_inner(img, OcrProfile::AccurateZhEn)
}

/// Run native Vision OCR (Accurate, en-US only, low min-height) optimized for batched numeric strips.
pub fn ocr_image_accurate_en(img: &RgbImage) -> Vec<OcrBox> {
    ocr_image_inner(img, OcrProfile::AccurateEn)
}

/// Run native Vision OCR on an image of any 16:9 resolution (e.g. `1920×1080`) and map
/// all returned `OcrBox` coordinates back into the `1280×720` logical coordinate space.
pub fn ocr_image_logical(img: &RgbImage) -> Vec<OcrBox> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Vec::new();
    }
    if w == fgo_device::LOGIC_WIDTH && h == fgo_device::LOGIC_HEIGHT {
        return ocr_image_inner(img, OcrProfile::AccurateZhEn);
    }
    let vp = fgo_device::Viewport::from_frame(w, h);
    if vp.border_x == 0 && vp.border_y == 0 && w > fgo_device::LOGIC_WIDTH {
        // Normalize full-frame 16:9 HD captures (e.g. 1920x1080) to logical 720p to match
        // loop_runner's Tier 3 path and avoid macOS 27.3 Vision's 1080p modal orientation flip.
        let norm = vp.normalize(img);
        return ocr_image_inner(&norm, OcrProfile::AccurateZhEn);
    }
    let mut boxes = ocr_image_inner(img, OcrProfile::AccurateZhEn);
    let sx = fgo_device::LOGIC_WIDTH as f64 / w as f64;
    let sy = fgo_device::LOGIC_HEIGHT as f64 / h as f64;
    for b in &mut boxes {
        b.x0 *= sx;
        b.x1 *= sx;
        b.y0 *= sy;
        b.y1 *= sy;
    }
    boxes
}

/// Run lightweight Vision OCR (Fast, en-US only) optimized for numeric HUD ROIs.
pub fn ocr_image_fast_digits(img: &RgbImage) -> Vec<OcrBox> {
    ocr_image_inner(img, OcrProfile::FastEn)
}

/// Pre-warm macOS Vision OCR on a tiny dummy image in the background at GUI startup
/// so the first live game frame avoids the ~13s model cold-start delay.
pub fn warmup_vision_ocr() {
    #[cfg(target_os = "macos")]
    {
        let dummy = RgbImage::from_pixel(64, 32, image::Rgb([0, 0, 0]));
        let _ = ocr_image(&dummy);
        let _ = ocr_image_accurate_en(&dummy);
    }
}

/// Preprocess a tight numeric HUD ROI for macOS Vision `Fast` mode:
/// 1) Upscale (`>= 3x`) with CatmullRom so strokes have clean width;
/// 2) Soft-threshold bright white/gold HUD glyphs into crisp black ink on a pure white canvas
///    (eliminating colorful servant backgrounds & glowing NP bar bleed while preserving anti-aliasing);
/// 3) Add a 16px white margin on all 4 sides so Vision's Fast segmenter never clips edge digits.
fn binarize_fast_digits_tile(up: &RgbImage, pad: u32) -> RgbImage {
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
    canvas
}

fn preprocess_fast_digits_roi(sub: &RgbImage, scale: u32) -> (RgbImage, u32, u32) {
    let s = scale.max(3);
    let up = resize(sub, sub.width() * s, sub.height() * s, FilterType::CatmullRom);
    let pad: u32 = 16;
    (binarize_fast_digits_tile(&up, pad), s, pad)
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
    let profile = if fast_digits {
        OcrProfile::FastEn
    } else {
        OcrProfile::AccurateZhEn
    };
    ocr_image_inner(&work, profile)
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

/// Crop a logical `1280×720` ROI from a frame of any 16:9 resolution (e.g. `1920×1080`),
/// run Vision OCR on the native-resolution crop, and map `OcrBox` coordinates back to `1280×720`.
pub fn ocr_roi_logical(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
) -> Vec<OcrBox> {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 || (fw == fgo_device::LOGIC_WIDTH && fh == fgo_device::LOGIC_HEIGHT) {
        return ocr_roi(frame, x0, y0, x1, y1, scale);
    }
    let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let px0 = ((x0 as f64) * sx).floor().clamp(0.0, fw as f64) as u32;
    let py0 = ((y0 as f64) * sy).floor().clamp(0.0, fh as f64) as u32;
    let px1 = ((x1 as f64) * sx).ceil().clamp(px0 as f64, fw as f64) as u32;
    let py1 = ((y1 as f64) * sy).ceil().clamp(py0 as f64, fh as f64) as u32;
    let inv_x = 1.0 / sx;
    let inv_y = 1.0 / sy;
    ocr_roi(frame, px0, py0, px1, py1, scale)
        .into_iter()
        .map(|mut b| {
            b.x0 *= inv_x;
            b.x1 *= inv_x;
            b.y0 *= inv_y;
            b.y1 *= inv_y;
            b
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
struct BatchedRoiSlot {
    canvas_x0: f64,
    canvas_y0: f64,
    canvas_y1: f64,
    logical_x0: f64,
    logical_y0: f64,
    logical_x1: f64,
    logical_y1: f64,
    inv_sx: f64,
    inv_sy: f64,
}

fn remap_batched_roi_boxes(boxes: Vec<OcrBox>, slots: &[BatchedRoiSlot], gap_y: f64) -> Vec<OcrBox> {
    let half_gap = 0.5 * gap_y;
    let mut out = Vec::with_capacity(boxes.len());
    for b in boxes {
        let cy = b.cy();
        let slot = slots
            .iter()
            .find(|s| cy >= s.canvas_y0 && cy <= s.canvas_y1)
            .or_else(|| {
                slots
                    .iter()
                    .find(|s| cy >= s.canvas_y0 - half_gap && cy <= s.canvas_y1 + half_gap)
            });
        let Some(s) = slot else { continue };
        let x0 = ((b.x0 - s.canvas_x0).max(0.0) * s.inv_sx + s.logical_x0)
            .clamp(s.logical_x0, s.logical_x1);
        let x1 = ((b.x1 - s.canvas_x0).max(0.0) * s.inv_sx + s.logical_x0)
            .clamp(x0, s.logical_x1);
        let y0 = ((b.y0 - s.canvas_y0).max(0.0) * s.inv_sy + s.logical_y0)
            .clamp(s.logical_y0, s.logical_y1);
        let y1 = ((b.y1 - s.canvas_y0).max(0.0) * s.inv_sy + s.logical_y0)
            .clamp(y0, s.logical_y1);
        out.push(OcrBox {
            text: b.text,
            score: b.score,
            x0,
            y0,
            x1,
            y1,
        });
    }
    out
}

/// Stitch multiple logical `1280×720` ROIs vertically onto a compact padded canvas, run a
/// single Vision OCR (`AccurateZhEn`) pass, and map every `OcrBox` back to `1280×720` logical
/// screen coordinates. For a single ROI, delegates directly to [`ocr_roi_logical`].
pub fn ocr_rois_logical_batched(frame: &RgbImage, rois: &[[u32; 4]]) -> Vec<OcrBox> {
    if rois.is_empty() {
        return Vec::new();
    }
    if rois.len() == 1 {
        let r = rois[0];
        return ocr_roi_logical(frame, r[0], r[1], r[2], r[3], 1);
    }
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return Vec::new();
    }
    let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let inv_sx = 1.0 / sx;
    let inv_sy = 1.0 / sy;

    const PAD_X: u32 = 8;
    const PAD_Y: u32 = 8;
    const GAP_Y: u32 = 24;

    let mut crops: Vec<(RgbImage, [u32; 4], [u32; 4])> = Vec::with_capacity(rois.len());
    let mut max_w: u32 = 0;
    let mut total_h: u32 = PAD_Y;
    for &r in rois {
        let px0 = ((r[0] as f64) * sx).floor().clamp(0.0, fw as f64) as u32;
        let py0 = ((r[1] as f64) * sy).floor().clamp(0.0, fh as f64) as u32;
        let px1 = ((r[2] as f64) * sx).ceil().clamp(px0 as f64, fw as f64) as u32;
        let py1 = ((r[3] as f64) * sy).ceil().clamp(py0 as f64, fh as f64) as u32;
        let cw = px1.saturating_sub(px0);
        let ch = py1.saturating_sub(py0);
        if cw < 4 || ch < 4 {
            continue;
        }
        let sub = crop_imm(frame, px0, py0, cw, ch).to_image();
        if !crops.is_empty() {
            total_h += GAP_Y;
        }
        max_w = max_w.max(cw);
        total_h += ch;
        crops.push((sub, [px0, py0, px1, py1], r));
    }
    if crops.is_empty() {
        return Vec::new();
    }
    if crops.len() == 1 {
        let (_, _, r) = crops[0];
        return ocr_roi_logical(frame, r[0], r[1], r[2], r[3], 1);
    }
    total_h += PAD_Y;

    let canvas_w = max_w + PAD_X * 2;
    let mut canvas = RgbImage::from_pixel(canvas_w, total_h, image::Rgb([0, 0, 0]));
    let mut slots = Vec::with_capacity(crops.len());
    let mut cursor_y = PAD_Y;
    for (sub, [px0, py0, px1, py1], _) in crops {
        let ch = sub.height();
        image::imageops::overlay(&mut canvas, &sub, PAD_X as i64, cursor_y as i64);
        slots.push(BatchedRoiSlot {
            canvas_x0: PAD_X as f64,
            canvas_y0: cursor_y as f64,
            canvas_y1: (cursor_y + ch) as f64,
            logical_x0: (px0 as f64) * inv_sx,
            logical_y0: (py0 as f64) * inv_sy,
            logical_x1: (px1 as f64) * inv_sx,
            logical_y1: (py1 as f64) * inv_sy,
            inv_sx,
            inv_sy,
        });
        cursor_y += ch + GAP_Y;
    }
    let raw_boxes = ocr_image_inner(&canvas, OcrProfile::AccurateZhEn);
    remap_batched_roi_boxes(raw_boxes, &slots, GAP_Y as f64)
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

/// Neutral-white-only preprocessor for Support skill digits on colorful/bright-yellow icons:
/// keeps only neutral bright white pixels (`min(r,g,b) >= 185 && sat <= 36`) as black ink
/// so bright yellow/gold/pink icon highlights are erased to pure white.
pub fn ocr_roi_skill_digits_logical(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
) -> Vec<OcrBox> {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return Vec::new();
    }
    let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let px0 = ((x0 as f64) * sx).floor().clamp(0.0, fw as f64) as u32;
    let py0 = ((y0 as f64) * sy).floor().clamp(0.0, fh as f64) as u32;
    let px1 = ((x1 as f64) * sx).ceil().clamp(px0 as f64, fw as f64) as u32;
    let py1 = ((y1 as f64) * sy).ceil().clamp(py0 as f64, fh as f64) as u32;
    if px1.saturating_sub(px0) < 4 || py1.saturating_sub(py0) < 4 {
        return Vec::new();
    }
    let sub = crop_imm(frame, px0, py0, px1 - px0, py1 - py0).to_image();
    let s = scale.max(2);
    let up = resize(&sub, sub.width() * s, sub.height() * s, FilterType::CatmullRom);
    let pad: u32 = 16;
    let (uw, uh) = up.dimensions();
    let mut canvas = RgbImage::from_pixel(uw + pad * 2, uh + pad * 2, image::Rgb([255, 255, 255]));
    for y in 0..uh {
        for x in 0..uw {
            let [r, g, b] = up.get_pixel(x, y).0;
            let min_c = r.min(g).min(b);
            let max_c = r.max(g).max(b);
            let sat = max_c - min_c;
            let ink = if min_c >= 205 && sat <= 32 {
                0u8
            } else if min_c >= 175 && sat <= 40 {
                (((205 - min_c as i32) * 255) / 30).clamp(0, 255) as u8
            } else {
                255u8
            };
            canvas.put_pixel(x + pad, y + pad, image::Rgb([ink, ink, ink]));
        }
    }
    ocr_image_inner(&canvas, OcrProfile::FastEn)
}

/// Foreground ink extraction mode for [`extract_outlined_text_canvas`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlinedTextMode {
    /// Automatically choose dark-stroke extraction on light cards (`median_lum >= 195`) or
    /// dark-outline-filtered bright/red strokes on darker/colorful backgrounds.
    Auto,
    /// Neutral bright-white outlined text (e.g. dark-background titles).
    WhiteOnly,
    /// White or red outlined text (e.g. `所需`/`持有` counts, shop modal qty).
    WhiteAndRed,
    /// Red outlined text only (isolates red shortage digits over bright white artwork).
    RedOnly,
}

/// Returns `true` when `(px, py)` has at least one dark outline/shadow pixel (`lum <= max_dark_lum`)
/// within `radius` pixels, separating FGO outlined glyphs from bright card borders/artwork.
pub fn has_dark_outline_neighbor(
    frame: &RgbImage,
    px: u32,
    py: u32,
    radius: u32,
    max_dark_lum: u32,
) -> bool {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return false;
    }
    let y_lo = py.saturating_sub(radius);
    let y_hi = (py + radius).min(fh - 1);
    let x_lo = px.saturating_sub(radius);
    let x_hi = (px + radius).min(fw - 1);
    for yy in y_lo..=y_hi {
        for xx in x_lo..=x_hi {
            let [r, g, b] = frame.get_pixel(xx, yy).0;
            if (r as u32 + g as u32 + b as u32) / 3 <= max_dark_lum {
                return true;
            }
        }
    }
    false
}

/// Match neutral bright-white FGO glyph pixels (tolerating slight anti-aliasing).
pub fn is_neutral_white_text_pixel([r, g, b]: [u8; 3]) -> bool {
    let min_c = r.min(g).min(b);
    let max_c = r.max(g).max(b);
    min_c >= 175 && max_c.saturating_sub(min_c) <= 45
}

/// Match red FGO shortage glyph pixels, tolerant of Scrcpy H.264 YUV 4:2:0 chroma subsampling.
pub fn is_soft_red_text_pixel([r, g, b]: [u8; 3]) -> bool {
    r >= 145
        && g <= 120
        && b <= 130
        && r.saturating_sub(g) >= 60
        && r.saturating_sub(b) >= 50
}

/// Extract outlined FGO UI text onto a soft-grayscale anti-aliased `scale ×` white-padded canvas.
///
/// Uses `has_dark_outline_neighbor` against the full `frame` (preventing bright silver/gold
/// card borders and white artwork from merging into the text) and writes continuous grayscale ink
/// (`0..=160` on `255` white) instead of jagged 0/255 hard thresholding.
pub fn extract_outlined_text_canvas(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    scale: u32,
    outline_radius: u32,
    mode: OutlinedTextMode,
) -> Option<RgbImage> {
    let (fw, fh) = frame.dimensions();
    let ax0 = x0.min(fw);
    let ax1 = x1.min(fw);
    let ay0 = y0.min(fh);
    let ay1 = y1.min(fh);
    if ax1 <= ax0 + 3 || ay1 <= ay0 + 3 {
        return None;
    }
    let rw = ax1 - ax0;
    let rh = ay1 - ay0;
    let effective_mode = match mode {
        OutlinedTextMode::Auto => {
            let mut lums = Vec::with_capacity((rw * rh) as usize / 4 + 1);
            for y in (ay0..ay1).step_by(2) {
                for x in (ax0..ax1).step_by(2) {
                    let [r, g, b] = frame.get_pixel(x, y).0;
                    lums.push((r as u32 + g as u32 + b as u32) / 3);
                }
            }
            let med = if lums.is_empty() {
                0
            } else {
                let mid = lums.len() / 2;
                *lums.select_nth_unstable(mid).1
            };
            if med >= 195 {
                OutlinedTextMode::Auto
            } else {
                OutlinedTextMode::WhiteAndRed
            }
        }
        other => other,
    };
    let mut masked = RgbImage::from_pixel(rw, rh, image::Rgb([255, 255, 255]));
    for y in 0..rh {
        let py = ay0 + y;
        for x in 0..rw {
            let px = ax0 + x;
            let rgb @ [r, g, b] = frame.get_pixel(px, py).0;
            if effective_mode == OutlinedTextMode::Auto {
                // On light cream shop/modal cards (`median_lum >= 195`), the dark outline & dark
                // subtitle (`lum < 210`) are already dark ink against the ~230 card background.
                let lum = (r as u32 + g as u32 + b as u32) / 3;
                if lum < 210 {
                    masked.put_pixel(x, y, image::Rgb([0, 0, 0]));
                }
                continue;
            }
            let white_ink = if matches!(effective_mode, OutlinedTextMode::WhiteOnly | OutlinedTextMode::WhiteAndRed) {
                let min_c = r.min(g).min(b);
                let sat = r.max(g).max(b).saturating_sub(min_c);
                if min_c >= 170 && sat <= 48 && has_dark_outline_neighbor(frame, px, py, outline_radius, 110) {
                    // Brighter white core -> darker ink (`0..=120`) for Vision CNN edge fidelity.
                    Some((((230i32 - min_c as i32).max(0) * 120) / 60).clamp(0, 120) as u8)
                } else {
                    None
                }
            } else {
                None
            };
            let red_ink = if matches!(effective_mode, OutlinedTextMode::WhiteAndRed | OutlinedTextMode::RedOnly) {
                if is_soft_red_text_pixel(rgb)
                    && has_dark_outline_neighbor(frame, px, py, outline_radius, 110)
                {
                    let strength = r.saturating_sub(g.max(b));
                    Some((((130i32 - strength as i32).max(0) * 120) / 80).clamp(0, 120) as u8)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(ink) = match (white_ink, red_ink) {
                (Some(w), Some(rd)) => Some(w.min(rd)),
                (Some(w), None) => Some(w),
                (None, Some(rd)) => Some(rd),
                (None, None) => None,
            } {
                masked.put_pixel(x, y, image::Rgb([ink, ink, ink]));
            }
        }
    }
    let s = scale.max(1);
    let (filter, pad) = if effective_mode == OutlinedTextMode::Auto {
        (FilterType::Nearest, 0u32)
    } else {
        (FilterType::CatmullRom, 16u32)
    };
    let up = if s > 1 {
        resize(&masked, rw * s, rh * s, filter)
    } else {
        masked
    };
    if pad == 0 {
        return Some(up);
    }
    let mut canvas = RgbImage::from_pixel(up.width() + pad * 2, up.height() + pad * 2, image::Rgb([255, 255, 255]));
    image::imageops::overlay(&mut canvas, &up, pad as i64, pad as i64);
    Some(canvas)
}

pub fn parse_np_level(text: &str) -> Option<u32> {
    let normalized: String = text
        .chars()
        .map(|c| match c {
            '１'..='５' => char::from_u32(('1' as u32) + (c as u32 - '１' as u32)).unwrap_or(c),
            other => other,
        })
        .collect::<String>()
        .replace("等級", "等级")
        .replace("特级", "等级")
        .replace("等绐", "等级")
        .replace("等极", "等级")
        .replace("等线", "等级")
        .replace("等组", "等级")
        .replace("筆级", "等级")
        .replace("算级", "等级")
        .replace("Lv.", "等级")
        .replace("LV.", "等级");
    let extract_after = |rest: &str| -> Option<u32> {
        for ch in rest.chars() {
            if ch.is_whitespace() || matches!(ch, ':' | '：' | '.' | '-' | '/') {
                continue;
            }
            if let Some(d) = ch.to_digit(10) {
                if (1..=5).contains(&d) {
                    return Some(d);
                }
            }
            break;
        }
        None
    };
    if let Some(pos) = normalized.find("等级") {
        if let Some(d) = extract_after(&normalized[pos + "等级".len()..]) {
            return Some(d);
        }
    }
    // Single-character OCR typo on `等` (e.g. `"筆级5"`, `"X級4"`): check the rightmost `级`/`級`.
    for marker in ["级", "級"] {
        if let Some(pos) = normalized.rfind(marker) {
            if let Some(d) = extract_after(&normalized[pos + marker.len()..]) {
                return Some(d);
            }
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
        if let (Ok(raw_cur), Ok(cap)) = (left_digits.parse::<u32>(), right_digits.parse::<u32>()) {
            // Vision occasionally merges the `等级` prefix into leading garbage digits before
            // `100/100` (e.g. `"150100/100"` or `"18100/100"`). Recover trailing 3/2 digits <= cap.
            let cur = if raw_cur > cap && (1..=120).contains(&cap) && left_digits.len() > 3 {
                let tail3 = left_digits[left_digits.len() - 3..].parse::<u32>().ok();
                let tail2 = left_digits[left_digits.len() - 2..].parse::<u32>().ok();
                tail3
                    .filter(|&v| (1..=cap).contains(&v))
                    .or_else(|| tail2.filter(|&v| (1..=cap).contains(&v)))
                    .unwrap_or(raw_cur)
            } else {
                raw_cur
            };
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
            'O' | 'o' | 'ｏ' | '〇' | '０' => '0',
            '１'..='９' => char::from_u32(('1' as u32) + (c as u32 - '１' as u32)).unwrap_or(c),
            other => other,
        })
        .skip_while(|c| !c.is_ascii_digit())
        .collect();
    if cleaned.starts_with("10") {
        return Some(10);
    }
    // Vision OCR on `10` over bright icons occasionally inserts punctuation between `1` and `0`
    // (e.g. `"1.0:"`, `"1:0"`, `"1;0:"`, `"1'0"`). Preserve `"6.4" -> 6` since only `10` is 2-digit.
    let mut chars = cleaned.chars();
    if chars.next() == Some('1') {
        if let Some(sep) = chars.next() {
            if matches!(sep, '.' | ':' | ';' | ',' | '\'' | ' ') && chars.next() == Some('0') {
                return Some(10);
            }
        }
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

impl NativeSupportOcr {
    /// Read the 3 active skill levels (`1..=10`; `0` = locked empty slot) anchored strictly to a
    /// card's rigid bottom edge (`card_bot - 27 .. card_bot - 10`).
    ///
    /// Primary path is sub-millisecond 2D fixed-window pixel template matching (42/42 = 100% on
    /// live 1080p/720p & 4:2:0 lossy frames). Only when a slot has dark icon outlines AND the 2D
    /// template is uncertain (`None`) does it escalate to raw 3x Vision Accurate (24/24 on `10`).
    /// If an unlocked slot still fails both recognizers, returns `None` instead of writing a fake `0`.
    fn read_card_skills(
        ocr_src: &RgbImage,
        card_bot: i32,
        allow_vision_fallback: bool,
    ) -> Option<[u32; 3]> {
        let fw = fgo_device::LOGIC_WIDTH;
        let fh = fgo_device::LOGIC_HEIGHT;
        let sy0 = (card_bot - 27).max(0) as u32;
        let sy1 = ((card_bot - 10).max(0) as u32).min(fh);
        if sy1 < sy0 + 10 {
            return None;
        }
        let mut sk = [0u32; 3];
        let mut any_unread_unlocked = false;
        for (i, &slot_lx) in SUPPORT_SKILL_SLOT_XS.iter().enumerate() {
            let sx0 = slot_lx.saturating_sub(2);
            let sx1 = (slot_lx + 30).min(fw);
            if let Some(v) = pixel_skill_level_in_card(ocr_src, slot_lx, card_bot) {
                sk[i] = v;
            } else if slot_has_dark_outline(ocr_src, sx0, sy0, sx1, sy1) {
                let mut recovered = None;
                if allow_vision_fallback {
                    let boxes = ocr_roi_logical(ocr_src, sx0, sy0, sx1, sy1, 3);
                    recovered = boxes.iter().find_map(|b| parse_skill_slot(&b.text));
                }
                if let Some(v) = recovered {
                    sk[i] = v;
                } else {
                    any_unread_unlocked = true;
                }
            }
        }
        if !any_unread_unlocked && sk.iter().any(|&v| v > 0) {
            Some(sk)
        } else {
            None
        }
    }

    /// Parse one isolated Support card (`card`) using card-boundary-cropped local Vision OCR for
    /// the left info half (`x=45..720`, strictly excluding Master level and neighbor cards) and
    /// card-bottom-locked 2D pixel template matching for the right skill icons.
    fn parse_single_card(
        &mut self,
        ocr_src: &RgbImage,
        card: SupportCardFrame,
        full_ocr: &[OcrBox],
    ) -> Option<SupportRow> {
        let fh = fgo_device::LOGIC_HEIGHT as i32;
        let is_complete = !card.clipped_top && !card.clipped_bot;

        // Collect OCR boxes strictly belonging to this card.
        // - For complete cards: always run 1 targeted single-card local Vision OCR (`x=45..720`)
        //   so relative text height jumps from ~2.8% (full-screen) to ~11% (near-100% recall on
        //   servant name, portrait level, and yellow/white NP level).
        // - For edge-clipped cards: reuse `full_ocr` slice in 0ms when available; fall back to 1
        //   local crop only when called standalone without `full_ocr`.
        let local_boxes: Vec<OcrBox>;
        let card_items: Vec<&OcrBox> = if is_complete {
            let cy0 = card.vis_top.max(0) as u32;
            let cy1 = card.vis_bot.min(fh) as u32;
            local_boxes = if cy1 >= cy0 + 20 {
                ocr_roi_logical(ocr_src, 45, cy0, 720, cy1, 1)
            } else {
                Vec::new()
            };
            local_boxes.iter().collect()
        } else {
            let sliced: Vec<&OcrBox> = full_ocr
                .iter()
                .filter(|b| {
                    b.x0 < 720.0
                        && b.cy() >= (card.vis_top - 4) as f64
                        && b.cy() <= (card.vis_bot + 4) as f64
                })
                .collect();
            if !sliced.is_empty() || full_ocr.iter().any(|b| b.cy() >= 180.0) {
                sliced
            } else {
                let cy0 = card.vis_top.max(0) as u32;
                let cy1 = card.vis_bot.min(fh) as u32;
                local_boxes = if cy1 >= cy0 + 20 {
                    ocr_roi_logical(ocr_src, 45, cy0, 720, cy1, 1)
                } else {
                    Vec::new()
                };
                local_boxes.iter().collect()
            }
        };

        let anc = card_items.iter().copied().find(|it| {
            it.x0 >= 220.0
                && it.x0 < 330.0
                && it.text.contains("从者")
                && !it.text.contains("客将")
        });
        let np_anc = card_items
            .iter()
            .copied()
            .find(|it| it.x0 >= 220.0 && it.x0 < 330.0 && it.text.contains("宝具"));

        let ay = anc
            .map(|a| a.cy().round() as i32)
            .or_else(|| np_anc.map(|a| a.cy().round() as i32 - 35))
            .unwrap_or(card.top + 105);

        let mut name_items: Vec<&OcrBox> = card_items
            .iter()
            .copied()
            .filter(|it| it.x0 >= 320.0 && it.x0 < 715.0 && (it.cy() - ay as f64).abs() <= 22.0)
            .collect();
        name_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let mut servant_name: String = name_items
            .iter()
            .map(|i| i.text.as_str())
            .collect::<String>()
            .trim()
            .to_string();
        if servant_name.is_empty() {
            if let Some(a) = anc {
                if let Some(pos) = a.text.find("从者") {
                    let tail = a.text[pos + "从者".len()..].trim();
                    if !tail.is_empty() {
                        servant_name = tail.to_string();
                    }
                }
            }
        }
        // Skip empty/unreadable sliver cards that don't even show a servant name.
        if servant_name.is_empty() {
            return None;
        }
        // Story-masked NPC (`Unknown`, `等级??`, `??? 等级?`, `[?][?][?]`) has no readable stats;
        // skip all fallback retries to save ~250ms on page 0.
        let is_masked_npc = servant_name.eq_ignore_ascii_case("unknown");

        // NP level: accept `x0 >= 220.0` so merged `"宝具 <NP Name> 等级N"` boxes are never dropped.
        let mut np_items: Vec<&OcrBox> = card_items
            .iter()
            .copied()
            .filter(|it| {
                it.x0 >= 220.0
                    && it.x0 < 715.0
                    && it.cy() >= (ay + 14) as f64
                    && it.cy() <= (ay + 58) as f64
            })
            .collect();
        np_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let np_text: String = np_items.iter().map(|i| i.text.as_str()).collect();
        let mut np_level = parse_np_level(&np_text);
        if np_level.is_none() && is_complete && !is_masked_npc {
            let ny0 = (ay + 14).max(card.vis_top).max(0) as u32;
            let ny1 = (ay + 56).min(card.vis_bot).min(fh) as u32;
            if ny1 >= ny0 + 12 {
                let np_boxes = ocr_roi_logical(ocr_src, 240, ny0, 720, ny1, 2);
                let retry_text: String = np_boxes.iter().map(|b| b.text.as_str()).collect();
                np_level = parse_np_level(&retry_text)
                    .or_else(|| np_boxes.iter().find_map(|b| parse_np_level(&b.text)));
            }
        }

        // Portrait level: anchored strictly to `card.top`, with `x0 >= 40.0` so merged class-badge
        // prefixes like `"32級120/120"` (`x0=56`) are never dropped. Skip when top-clipped.
        let mut level = if card.clipped_top {
            None
        } else {
            card_items
                .iter()
                .copied()
                .filter(|it| {
                    it.x0 >= 40.0
                        && it.x1 <= 235.0
                        && it.cy() >= (card.top + 2) as f64
                        && it.cy() <= (card.top + 52) as f64
                })
                .find_map(|b| parse_level(&b.text))
        };
        if level.is_none() && !card.clipped_top && !is_masked_npc {
            let fy0 = card.vis_top.max(0) as u32;
            let fy1 = (card.top + 50).min(card.vis_bot).min(fh) as u32;
            if fy1 >= fy0 + 12 {
                let lv_boxes = ocr_roi_logical(ocr_src, 45, fy0, 225, fy1, 2);
                level = lv_boxes.iter().find_map(|b| parse_level(&b.text));
            }
        }

        // Skill levels: locked to `card.bot - 27 .. card.bot - 10`; skip when bottom-clipped.
        let skills = if card.clipped_bot || is_masked_npc {
            None
        } else {
            Self::read_card_skills(ocr_src, card.bot, true)
        };

        // Ensure `edge_clip_tag()` reflects exact card-frame clipping even for Friend+Comment cards
        // where `从者` shifts +14px down relative to `card.top`.
        let effective_ay = if card.clipped_top && level.is_none() {
            ay.min(245)
        } else if card.clipped_bot && skills.is_none() {
            ay.max(665)
        } else {
            ay
        };
        let click_y = ((card.vis_top + card.vis_bot) / 2).clamp(220, (fh - 60).max(220));
        Some(SupportRow {
            anchor_y: effective_ay,
            servant_name,
            level,
            np_level,
            skills,
            click: (480, click_y),
        })
    }

    fn parse_rows_from_items(
        &mut self,
        ocr_src: &RgbImage,
        items: &[OcrBox],
    ) -> Vec<SupportRow> {
        let fh = fgo_device::LOGIC_HEIGHT;
        let fw = fgo_device::LOGIC_WIDTH;
        let mut anchors: Vec<&OcrBox> = items
            .iter()
            .filter(|it| {
                it.x0 >= 220.0
                    && it.x0 < 330.0
                    && it.text.contains("从者")
                    && !it.text.contains("客将")
            })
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
            let mut servant_name: String = name_items
                .iter()
                .map(|i| i.text.as_str())
                .collect::<String>()
                .trim()
                .to_string();
            // Bottom-row Vision OCR occasionally merges `从者 南丁格尔` / `从者罗宾汉` into the anchor box.
            if servant_name.is_empty() {
                if let Some(pos) = anc.text.find("从者") {
                    let tail = anc.text[pos + "从者".len()..].trim();
                    if !tail.is_empty() {
                        servant_name = tail.to_string();
                    }
                }
            }

            let mut np_items: Vec<&OcrBox> = items
                .iter()
                .filter(|it| {
                    it.x0 >= 220.0
                        && it.x0 < 780.0
                        && it.cy() >= (ay + 14) as f64
                        && it.cy() <= (ay + 58) as f64
                })
                .collect();
            np_items.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let np_text: String = np_items.iter().map(|i| i.text.as_str()).collect();
            let np_level = parse_np_level(&np_text);

            let mut level = items
                .iter()
                .filter(|it| {
                    it.x0 >= 40.0
                        && it.x1 <= 240.0
                        && it.cy() >= (ay - 104) as f64
                        && it.cy() <= (ay - 52) as f64
                })
                .find_map(|b| parse_level(&b.text));
            if level.is_none() && ay >= 252 && !servant_name.is_empty() {
                let fy0 = (ay - 104).max(180) as u32;
                let fy1 = (ay - 48).max(180) as u32;
                if fy1 >= fy0 + 12 {
                    let lv_boxes = ocr_roi_logical(ocr_src, 45, fy0, 225, fy1, 2);
                    level = lv_boxes.iter().find_map(|b| parse_level(&b.text));
                }
            }

            let sy0 = (ay + 44).max(0) as u32;
            let sy1 = ((ay + 72).max(0) as u32).min(fh);
            let skills = if sy1 >= sy0 + 14 {
                let slots = [(832u32, 866u32), (877, 911), (922, 956)];
                let mut sk = [0u32; 3];
                let mut any_unread_unlocked = false;
                for (i, &(sx0, sx1)) in slots.iter().enumerate() {
                    if let Some(v) = pixel_skill_level_roi(ocr_src, sx0, sy0, sx1, sy1) {
                        sk[i] = v;
                    } else if !servant_name.is_empty()
                        && slot_has_dark_outline(ocr_src, sx0.saturating_sub(2), sy0, sx1, sy1)
                    {
                        let boxes = ocr_roi_logical(
                            ocr_src,
                            sx0.saturating_sub(2),
                            sy0,
                            sx1.min(fw),
                            sy1,
                            3,
                        );
                        if let Some(v) = boxes.iter().find_map(|b| parse_skill_slot(&b.text)) {
                            sk[i] = v;
                        } else {
                            any_unread_unlocked = true;
                        }
                    }
                }
                if !any_unread_unlocked && sk.iter().any(|&v| v > 0) {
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
                servant_name,
                level,
                np_level,
                skills,
                click: (480, click_y),
            });
        }
        rows
    }
}

impl SupportOcr for NativeSupportOcr {
    fn read_rows(&mut self, frame: &RgbImage) -> Vec<SupportRow> {
        let cards = detect_support_card_frames(frame);
        if !cards.is_empty() {
            let rows: Vec<SupportRow> = cards
                .into_iter()
                .filter_map(|card| self.parse_single_card(frame, card, &[]))
                .collect();
            if !rows.is_empty() {
                return rows;
            }
        }
        let items = ocr_roi_logical(frame, 45, 180, 1040, 720, 1);
        self.parse_rows_from_items(frame, &items)
    }

    fn read_rows_with_context(
        &mut self,
        frame: &RgbImage,
        hd_frame: Option<&RgbImage>,
        full_ocr: &[OcrBox],
    ) -> Vec<SupportRow> {
        let ocr_src = hd_frame.unwrap_or(frame);
        let cards = detect_support_card_frames(ocr_src);
        if !cards.is_empty() {
            let rows: Vec<SupportRow> = cards
                .into_iter()
                .filter_map(|card| self.parse_single_card(ocr_src, card, full_ocr))
                .collect();
            if !rows.is_empty() {
                return rows;
            }
        }
        let has_anchor = full_ocr.iter().any(|it| {
            it.x0 >= 220.0
                && it.x0 < 330.0
                && it.text.contains("从者")
                && !it.text.contains("客将")
        });
        if has_anchor {
            self.parse_rows_from_items(ocr_src, full_ocr)
        } else {
            let items = ocr_roi_logical(ocr_src, 45, 180, 1040, 720, 1);
            self.parse_rows_from_items(ocr_src, &items)
        }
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

/// Batched single-call OCR readout of all numeric battle HUD fields for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BattleNumericHudOcr {
    pub enemy_hp: [Option<i32>; 3],
    pub servant_hp: [Option<i32>; 3],
    pub servant_np: [Option<i32>; 3],
    pub stage_pair: Option<(i32, i32)>,
    pub crit_stars: Option<i32>,
    /// Whether bottom HUD fields (`servant_hp`, `servant_np`, `crit_stars`) were included.
    pub has_bottom_hud: bool,
}

impl BattleNumericHudOcr {
    pub fn stage_pair_or_default(&self) -> (i32, i32) {
        self.stage_pair.unwrap_or((1, 1))
    }

    pub fn enemy_hp_or_unknown(&self) -> [i32; 3] {
        self.enemy_hp.map(|v| v.unwrap_or(fgo_battle::UNKNOWN))
    }
}

#[derive(Debug, Clone, Copy)]
enum HudStripField {
    EnemyHp(usize),
    StagePair,
    ServantHp(usize),
    ServantNp(usize),
    CritStars,
}

fn scale_logical_roi_to_frame(frame: &RgbImage, roi: [u32; 4]) -> [u32; 4] {
    let (fw, fh) = frame.dimensions();
    if fw > fgo_device::LOGIC_WIDTH || fh > fgo_device::LOGIC_HEIGHT {
        let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
        let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
        let x0 = ((roi[0] as f64) * sx).floor().clamp(0.0, fw as f64) as u32;
        let y0 = ((roi[1] as f64) * sy).floor().clamp(0.0, fh as f64) as u32;
        let x1 = ((roi[2] as f64) * sx).ceil().clamp(x0 as f64, fw as f64) as u32;
        let y1 = ((roi[3] as f64) * sy).ceil().clamp(y0 as f64, fh as f64) as u32;
        [x0, y0, x1, y1]
    } else {
        let x0 = roi[0].min(fw);
        let y0 = roi[1].min(fh);
        let x1 = roi[2].min(fw).max(x0);
        let y1 = roi[3].min(fh).max(y0);
        [x0, y0, x1, y1]
    }
}

fn roi_has_bright_pixels(frame: &RgbImage, roi: [u32; 4], min_channel: u8, min_count: usize) -> bool {
    let [x0, y0, x1, y1] = scale_logical_roi_to_frame(frame, roi);
    if x1.saturating_sub(x0) < 4 || y1.saturating_sub(y0) < 4 {
        return false;
    }
    let mut count = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let [r, g, b] = frame.get_pixel(x, y).0;
            if r.max(g).max(b) >= min_channel {
                count += 1;
                if count >= min_count {
                    return true;
                }
            }
        }
    }
    false
}

fn run_hud_strip_ocr(
    frame: &RgbImage,
    specs: &[(HudStripField, [u32; 4], u32)],
    fast: bool,
    out: &mut BattleNumericHudOcr,
) {
    if specs.is_empty() {
        return;
    }
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return;
    }

    let mut tiles: Vec<Option<RgbImage>> = Vec::with_capacity(specs.len());
    let mut max_w = 0u32;
    let mut max_h = 0u32;
    let mut any_visible = false;

    for &(_, roi, scale) in specs {
        let [x0, y0, x1, y1] = scale_logical_roi_to_frame(frame, roi);
        if x1.saturating_sub(x0) < 4 || y1.saturating_sub(y0) < 4 {
            tiles.push(None);
            continue;
        }
        let sub = crop_imm(frame, x0, y0, x1 - x0, y1 - y0).to_image();
        let tile_visible = sub.pixels().any(|p| p.0[0].max(p.0[1]).max(p.0[2]) >= 40);
        if !tile_visible {
            tiles.push(None);
            continue;
        }
        any_visible = true;
        // Keep physical strip tile dimensions anchored to logical ROI × scale so HD 1080p frames
        // yield sharper glyphs without inflating strip height or changing row geometry.
        let eff_scale = if fast { scale.max(3) } else { scale };
        let target_w = roi[2].saturating_sub(roi[0]).max(1) * eff_scale;
        let target_h = roi[3].saturating_sub(roi[1]).max(1) * eff_scale;
        let up = if sub.width() != target_w || sub.height() != target_h {
            resize(&sub, target_w, target_h, FilterType::CatmullRom)
        } else {
            sub
        };
        let tile = if fast {
            binarize_fast_digits_tile(&up, 16)
        } else {
            up
        };
        max_w = max_w.max(tile.width());
        max_h = max_h.max(tile.height());
        tiles.push(Some(tile));
    }

    if !any_visible || max_w == 0 || max_h == 0 {
        return;
    }

    let pad_x: u32 = 16;
    let row_stride: u32 = (max_h + 24).max(120);
    let canvas_w: u32 = (max_w + pad_x * 2).max(300);
    let canvas_h: u32 = row_stride * (specs.len() as u32);
    let bg = if fast {
        image::Rgb([255, 255, 255])
    } else {
        image::Rgb([0, 0, 0])
    };
    let mut canvas = RgbImage::from_pixel(canvas_w, canvas_h, bg);

    for (row_idx, tile_opt) in tiles.into_iter().enumerate() {
        let Some(tile) = tile_opt else { continue };
        let (tw, th) = tile.dimensions();
        let oy = (row_idx as u32) * row_stride + row_stride.saturating_sub(th) / 2;
        for y in 0..th {
            for x in 0..tw {
                canvas.put_pixel(pad_x + x, oy + y, *tile.get_pixel(x, y));
            }
        }
    }

    let boxes = if fast {
        ocr_image_fast_digits(&canvas)
    } else {
        ocr_image_accurate_en(&canvas)
    };

    let mut buckets: Vec<Vec<&OcrBox>> = vec![Vec::new(); specs.len()];
    for b in &boxes {
        let cy = b.cy();
        if cy < 0.0 {
            continue;
        }
        let row_idx = (cy / row_stride as f64).floor() as usize;
        if row_idx < buckets.len() {
            buckets[row_idx].push(b);
        }
    }

    for (row_idx, row_boxes) in buckets.iter_mut().enumerate() {
        if row_boxes.is_empty() {
            continue;
        }
        row_boxes.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let combined: String = row_boxes.iter().map(|b| b.text.as_str()).collect();
        match specs[row_idx].0 {
            HudStripField::EnemyHp(i) => {
                out.enemy_hp[i] = parse_int_digits(&combined, 0, 9_999_999)
                    .or_else(|| row_boxes.iter().find_map(|b| parse_int_digits(&b.text, 0, 9_999_999)));
            }
            HudStripField::StagePair => {
                out.stage_pair = parse_stage_pair(&combined)
                    .or_else(|| row_boxes.iter().find_map(|b| parse_stage_pair(&b.text)));
            }
            HudStripField::ServantHp(i) => {
                out.servant_hp[i] = parse_int_digits(&combined, 0, 200_000)
                    .or_else(|| row_boxes.iter().find_map(|b| parse_int_digits(&b.text, 0, 200_000)));
            }
            HudStripField::ServantNp(i) => {
                out.servant_np[i] = parse_np_percent(&combined)
                    .or_else(|| row_boxes.iter().find_map(|b| parse_np_percent(&b.text)));
            }
            HudStripField::CritStars => {
                out.crit_stars = parse_int_digits(&combined, 0, 99)
                    .or_else(|| row_boxes.iter().find_map(|b| parse_int_digits(&b.text, 0, 99)));
            }
        }
    }
}

/// Stitch all numeric battle HUD ROIs into a single padded vertical strip and recognize them
/// in one `Accurate(en-US)` / `Fast(en-US)` Vision OCR call (~48ms vs 200-310ms for serial ROIs).
/// When `include_bottom_hud == false` (e.g. `BattleCommand`, where command cards cover the bottom),
/// only the 4 top-bar ROIs (`enemy_hp[0..3]` + `stage_pair`) are packed.
pub fn read_battle_numeric_hud_batched(
    frame: &RgbImage,
    rois: &OcrRoiConfig,
    mode: NumericOcrMode,
    include_bottom_hud: bool,
) -> BattleNumericHudOcr {
    let mut out = BattleNumericHudOcr {
        has_bottom_hud: include_bottom_hud,
        ..Default::default()
    };

    if mode == NumericOcrMode::Template {
        let mut missing: Vec<(HudStripField, [u32; 4], u32)> = Vec::new();
        for i in 0..3 {
            let r = rois.enemy_hp[i];
            out.enemy_hp[i] = pixel_int_roi(frame, r[0], r[1], r[2], r[3], 0, 9_999_999);
            if out.enemy_hp[i].is_none() {
                missing.push((HudStripField::EnemyHp(i), r, 2));
            }
        }
        out.stage_pair = pixel_stage_pair_roi(frame, rois.stage_pair);
        if out.stage_pair.is_none() {
            missing.push((HudStripField::StagePair, rois.stage_pair, 2));
        }
        if include_bottom_hud {
            for i in 0..3 {
                let r = rois.servant_hp[i];
                out.servant_hp[i] = pixel_int_roi(frame, r[0], r[1], r[2], r[3], 0, 200_000);
                if out.servant_hp[i].is_none() {
                    missing.push((HudStripField::ServantHp(i), r, 2));
                }
            }
            for i in 0..3 {
                let r = rois.servant_np[i];
                out.servant_np[i] = pixel_np_roi(frame, r[0], r[1], r[2], r[3]);
                if out.servant_np[i].is_none() {
                    missing.push((HudStripField::ServantNp(i), r, 2));
                }
            }
            let sr = rois.crit_stars;
            out.crit_stars = pixel_int_roi(frame, sr[0], sr[1], sr[2], sr[3], 0, 99);
            if out.crit_stars.is_none() {
                missing.push((HudStripField::CritStars, sr, 3));
            }
        }
        run_hud_strip_ocr(frame, &missing, true, &mut out);
        if out.stage_pair.is_none() && roi_has_bright_pixels(frame, rois.stage_pair, 150, 4) {
            out.stage_pair = Some(ocr_stage_pair_roi_fast(frame, rois.stage_pair));
        }
        return out;
    }

    let mut specs: Vec<(HudStripField, [u32; 4], u32)> = Vec::with_capacity(if include_bottom_hud { 11 } else { 4 });
    for i in 0..3 {
        specs.push((HudStripField::EnemyHp(i), rois.enemy_hp[i], 2));
    }
    specs.push((HudStripField::StagePair, rois.stage_pair, 2));
    if include_bottom_hud {
        for i in 0..3 {
            specs.push((HudStripField::ServantHp(i), rois.servant_hp[i], 2));
        }
        for i in 0..3 {
            specs.push((HudStripField::ServantNp(i), rois.servant_np[i], 2));
        }
        specs.push((HudStripField::CritStars, rois.crit_stars, 3));
    }

    let fast = mode == NumericOcrMode::Fast;
    run_hud_strip_ocr(frame, &specs, fast, &mut out);

    // Particles and the vertical gauge border can attach a spurious leading digit.
    // Retry with an inset left edge and enough padding for the final digit.
    if include_bottom_hud && !fast {
        for (slot, &[x, y, right, bottom]) in rois.servant_hp.iter().enumerate() {
            if out.servant_hp[slot].is_none_or(|hp| hp > 100_000)
                && roi_has_bright_pixels(frame, rois.servant_hp[slot], 150, 4)
                && right > x + 16 && bottom > y + 3
            {
                out.servant_hp[slot] = ocr_int_roi(frame, x + 16, y + 3, (right + 9).min(frame.width()), bottom, 3, 1, 100_000);
            }
        }
    }

    // Fail-safe fallback for stage_pair (e.g. if slash `/` was missed on a noisy frame),
    // gated on bright text pixels so blank synthetic test frames never trigger extra OCRs.
    if out.stage_pair.is_none() && roi_has_bright_pixels(frame, rois.stage_pair, 150, 4) {
        out.stage_pair = Some(read_stage_pair_with_mode(frame, rois.stage_pair, mode));
    }
    out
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
        assert_eq!(parse_np_level("祈祷之弓 等級3"), Some(3));
        assert_eq!(parse_np_level("※ 尚未知内天卡湘头 筆级5"), Some(5));
        assert_eq!(parse_np_level("宝具 凶星，自宇宙坠落 等级１"), Some(1));
        assert_eq!(parse_level("等级120/120"), Some(120));
        assert_eq!(parse_level("32級120/120"), Some(120));
        assert_eq!(parse_level("C-等级120/120"), Some(120));
        assert_eq!(parse_level("無120/120"), Some(120));
        assert_eq!(parse_level("150100/100"), Some(100));
        assert_eq!(parse_level("〈18100/100"), Some(100));
        assert_eq!(parse_level("等級64"), Some(64));
        assert_eq!(parse_level("0线55"), Some(55));
        assert_eq!(parse_skill_slot("101"), Some(10));
        assert_eq!(parse_skill_slot("1.0:"), Some(10));
        assert_eq!(parse_skill_slot("1:0"), Some(10));
        assert_eq!(parse_skill_slot("5元"), Some(5));
        assert_eq!(parse_skill_slot("6.4"), Some(6));
        assert_eq!(parse_skill_strip("10 / 10 / 10"), Some([10, 10, 10]));
        assert_eq!(parse_skill_strip("10 9 1O"), Some([10, 9, 10]));
        assert_eq!(parse_skill_strip("10 / 10"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_support_ocr_reads_real_08_support_levels_pixel_skills_and_clipped_bottom_row() {
        let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/08_support.png");
        if !sample.is_file() {
            return;
        }
        let frame = image::open(&sample).expect("open 08_support.png").to_rgb8();
        let mut ocr = NativeSupportOcr::new();
        let rows = ocr.read_rows(&frame);
        assert_eq!(rows.len(), 3, "expected 3 support rows, got {rows:?}");

        assert!(rows[0].servant_name.contains("罗宾汉"), "row0={:?}", rows[0]);
        assert_eq!(rows[0].level, Some(50));
        assert_eq!(rows[0].np_level, Some(3));
        assert_eq!(rows[0].skills, Some([5, 3, 0]));
        assert!(!rows[0].is_edge_clipped());

        assert!(
            crate::support::servant_name_matches(&rows[1].servant_name, "伊丽莎白·巴托里"),
            "row1={:?}",
            rows[1]
        );
        assert_eq!(
            fgo_battle::lookup_servant_id_by_ocr(&rows[1].servant_name, ""),
            Some(18),
            "closed-set 1-edit lookup must recover Elizabeth Bathory (#18) from Vision OCR {:?}",
            rows[1].servant_name
        );
        assert_eq!(rows[1].level, Some(55));
        assert_eq!(rows[1].np_level, Some(3));
        assert_eq!(rows[1].skills, Some([6, 5, 3]));
        assert!(!rows[1].is_edge_clipped());

        assert!(rows[2].servant_name.contains("南丁格尔"), "row2={:?}", rows[2]);
        assert_eq!(rows[2].level, Some(64));
        assert_eq!(rows[2].skills, None);
        assert_eq!(rows[2].edge_clip_tag(), Some("clipped_bot"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_support_ocr_reads_real_1080p_friends_with_comments_and_10_skills() {
        let mut ocr = NativeSupportOcr::new();

        // 1) Two Lv.120 NP5 10/10/10 Friend cards BOTH carrying Master comments (+14px `从者` shift).
        let p14 = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/14_support_friends_1080p.png");
        if p14.is_file() {
            let frame = image::open(&p14).expect("open 14_support_friends_1080p.png").to_rgb8();
            let rows = ocr.read_rows(&frame);
            assert!(rows.len() >= 2, "expected >=2 rows on 14_support_friends_1080p, got {rows:?}");

            assert_eq!(fgo_battle::lookup_servant_id_by_ocr(&rows[0].servant_name, ""), Some(312));
            assert_eq!(rows[0].level, Some(120));
            assert_eq!(rows[0].np_level, Some(5));
            assert_eq!(rows[0].skills, Some([10, 10, 10]));
            assert!(!rows[0].is_edge_clipped());

            assert_eq!(fgo_battle::lookup_servant_id_by_ocr(&rows[1].servant_name, ""), Some(444));
            assert_eq!(rows[1].level, Some(120));
            assert_eq!(rows[1].np_level, Some(5));
            assert_eq!(rows[1].skills, Some([10, 10, 10]));
            assert!(!rows[1].is_edge_clipped());
        }

        // 2) Mixed page: clipped-top Koyanskaya (9/5/7), commented Kukulkan (merged `宝具`, 10/10/10),
        //    and uncommented Ishtar (Lv.119 NP4 10/10/10).
        let p15 = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/15_support_mixed_1080p.png");
        if p15.is_file() {
            let frame = image::open(&p15).expect("open 15_support_mixed_1080p.png").to_rgb8();
            let rows = ocr.read_rows(&frame);
            let kuku = rows
                .iter()
                .find(|r| fgo_battle::lookup_servant_id_by_ocr(&r.servant_name, "") == Some(373))
                .expect("expected Kukulkan (#373) on 15_support_mixed_1080p");
            assert_eq!(kuku.level, Some(90));
            assert_eq!(kuku.np_level, Some(1));
            assert_eq!(kuku.skills, Some([10, 10, 10]));
            assert!(!kuku.is_edge_clipped());

            let ishtar = rows
                .iter()
                .find(|r| fgo_battle::lookup_servant_id_by_ocr(&r.servant_name, "") == Some(142))
                .expect("expected Ishtar (#142) on 15_support_mixed_1080p");
            assert_eq!(ishtar.level, Some(119));
            assert_eq!(ishtar.np_level, Some(4));
            assert_eq!(ishtar.skills, Some([10, 10, 10]));
            assert!(!ishtar.is_edge_clipped());
        }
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

    #[cfg(target_os = "macos")]
    #[test]
    fn hd_roi_maps_boxes_to_logical_720p() {
        let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/07_quest.png");
        if !sample.is_file() {
            return;
        }
        let img_720 = image::open(&sample).expect("open 07_quest.png").to_rgb8();
        let img_1080 = resize(&img_720, 1920, 1080, FilterType::CatmullRom);
        let boxes_hd = ocr_image_logical(&img_1080);
        assert!(!boxes_hd.is_empty(), "expected OCR boxes on 1080p image");
        for b in &boxes_hd {
            assert!(
                b.x0 >= -1.0 && b.x1 <= 1281.0 && b.y0 >= -1.0 && b.y1 <= 721.0,
                "box out of 1280x720 logical bounds: {b:?}"
            );
        }
        let roi_boxes = ocr_roi_logical(&img_1080, 520, 80, 1260, 620, 1);
        assert!(!roi_boxes.is_empty(), "expected ROI OCR boxes on 1080p image");
        for b in &roi_boxes {
            assert!(
                b.x0 >= 515.0 && b.x1 <= 1265.0 && b.y0 >= 75.0 && b.y1 <= 625.0,
                "ROI box out of logical ROI bounds: {b:?}"
            );
        }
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

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "runs 3-round top-to-bottom + refresh live emulator Support OCR sweep on 127.0.0.1:5555"]
    fn live_support_3round_sweep() {
        use std::thread;
        use std::time::{Duration, Instant};

        use crate::pixel_digits::detect_support_card_frames;
        use crate::support::{
            SUPPORT_REFRESH_CONFIRM_POS, SUPPORT_REFRESH_POS, SupportConfig,
            support_list_card_diff, support_scrollbar_at_bottom,
        };
        use fgo_device::{AdbDevice, DeviceIo, ScrcpyDevice};

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let dump_dir = std::env::temp_dir().join("fgo_autoplay_live_sweep");
        let _ = std::fs::create_dir_all(&dump_dir);

        let mut scrcpy = ScrcpyDevice::new("127.0.0.1:5555", Some(&root));
        let mut dev: Box<dyn DeviceIo> = match scrcpy.connect() {
            Ok(()) => {
                println!("[SWEEP] Connected via {}", scrcpy.transport_label());
                Box::new(scrcpy)
            }
            Err(e) => {
                println!("[SWEEP] Scrcpy unavailable ({e}), falling back to AdbDevice");
                let mut a = AdbDevice::new("127.0.0.1:5555", Some(&root));
                a.connect().expect("adb connect failed");
                Box::new(a)
            }
        };

        warmup_vision_ocr();
        let cfg = SupportConfig::default();
        let mut ocr = NativeSupportOcr::new();

        // Scroll back to the very top before Round 1.
        for _ in 0..6 {
            let (f0, _) = dev.screenshot_pair().expect("cap top0");
            dev.swipe(467, 250, 467, 650, 400).expect("swipe top");
            thread::sleep(Duration::from_millis(450));
            let (f1, _) = dev.screenshot_pair().expect("cap top1");
            if support_list_card_diff(&f0, &f1).is_some_and(|d| d < 3.5) {
                break;
            }
        }

        let mut total_complete = 0u32;
        let mut ok_id = 0u32;
        let mut ok_lv = 0u32;
        let mut ok_np = 0u32;
        let mut ok_sk = 0u32;
        let mut anomalies: Vec<String> = Vec::new();
        let mut skipped_cards: Vec<String> = Vec::new();
        let mut swipe_deltas: Vec<i32> = Vec::new();
        let mut last_refresh = Instant::now() - Duration::from_secs(15);

        for round in 1..=3u32 {
            println!("\n========== ROUND {round}/3 ==========");
            let mut prev_frame: Option<RgbImage> = None;
            let mut prev_cards: Vec<(String, i32)> = Vec::new();
            let mut prev_clipped_bot: Vec<String> = Vec::new();
            let mut stagnant = 0u32;

            for page in 0..20u32 {
                let (frame, hd) = dev.screenshot_pair().expect("screenshot_pair");
                let src = hd.as_ref().unwrap_or(&frame);
                let (sw, sh) = src.dimensions();

                if let Some(pf) = &prev_frame {
                    if let Some(diff) = support_list_card_diff(pf, &frame) {
                        if diff < 4.5 {
                            stagnant += 1;
                        } else {
                            stagnant = 0;
                        }
                    }
                }

                let t_full = Instant::now();
                let full_ocr = ocr_image_logical(src);
                let full_ms = t_full.elapsed().as_secs_f64() * 1000.0;

                let cards = detect_support_card_frames(src);
                let t_rows = Instant::now();
                let rows = ocr.read_rows_with_context(&frame, hd.as_ref(), &full_ocr);
                let rows_ms = t_rows.elapsed().as_secs_f64() * 1000.0;

                // Measure scroll pixel displacement using any servant seen on consecutive pages.
                let mut cur_cards: Vec<(String, i32)> = Vec::new();
                for row in &rows {
                    let matched_top = cards
                        .iter()
                        .find(|c| row.anchor_y >= c.vis_top - 10 && row.anchor_y <= c.vis_bot + 10)
                        .map(|c| c.top)
                        .unwrap_or(row.anchor_y);
                    cur_cards.push((row.servant_name.clone(), matched_top));
                }
                let mut page_delta: Option<i32> = None;
                for (name, cur_top) in &cur_cards {
                    if name == "Unknown" || name.is_empty() {
                        continue;
                    }
                    if let Some((_, prev_top)) = prev_cards.iter().find(|(pn, _)| pn == name) {
                        let dy = prev_top - cur_top;
                        if (80..=600).contains(&dy) {
                            page_delta = Some(dy);
                            swipe_deltas.push(dy);
                            break;
                        }
                    }
                }

                let at_bot = support_scrollbar_at_bottom(&frame);
                let mut row_summaries = Vec::new();
                let mut save_anomaly = false;

                for row in &rows {
                    let clip = row.edge_clip_tag();
                    let sid = fgo_battle::lookup_servant_id_by_ocr(&row.servant_name, "");
                    let lv_s = row.level.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                    let np_s = row.np_level.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                    let sk_s = row
                        .skills
                        .map(|s| format!("{}-{}-{}", s[0], s[1], s[2]))
                        .unwrap_or_else(|| "?".into());
                    let tag = clip.unwrap_or("full");
                    row_summaries.push(format!(
                        "{}[id={:?}]({tag} lv={lv_s} np={np_s} sk={sk_s})",
                        row.servant_name, sid
                    ));

                    if clip.is_none() && row.servant_name != "Unknown" {
                        total_complete += 1;
                        if sid.is_some() {
                            ok_id += 1;
                        }
                        if row.level.is_some() {
                            ok_lv += 1;
                        }
                        if row.np_level.is_some() {
                            ok_np += 1;
                        }
                        if row.skills.is_some() {
                            ok_sk += 1;
                        }
                        let suspicious_1_10 = row.skills.is_some_and(|s| {
                            s.contains(&10) && s.contains(&1)
                        });
                        if sid.is_none()
                            || row.level.is_none()
                            || row.np_level.is_none()
                            || row.skills.is_none()
                            || suspicious_1_10
                        {
                            save_anomaly = true;
                            anomalies.push(format!(
                                "R{round}P{page}: {} id={sid:?} lv={lv_s} np={np_s} sk={sk_s}",
                                row.servant_name
                            ));
                        }
                    }
                }

                println!(
                    "R{round} P{page:02} ({sw}x{sh}) cards={} bot={at_bot:?} dy={page_delta:?} full={full_ms:.0}ms rows={rows_ms:.0}ms | {}",
                    cards.len(),
                    row_summaries.join(" | ")
                );

                // Always save first 2 pages of R1 + any anomaly page for manual visual inspection.
                if save_anomaly || (round == 1 && page <= 1) {
                    let out = dump_dir.join(format!("r{round}_p{page:02}.png"));
                    let _ = src.save(&out);
                }

                // Check zero-skip invariant: every card that was `clipped_bot` on the previous
                // page must appear as `full` on this page (never jump straight to `clipped_top`).
                for prev_bot_name in &prev_clipped_bot {
                    let seen_full = rows.iter().any(|r| {
                        r.edge_clip_tag().is_none()
                            && crate::support::servant_name_matches(&r.servant_name, prev_bot_name)
                    });
                    if !seen_full {
                        skipped_cards.push(format!("R{round}P{page}: prev clipped_bot `{prev_bot_name}` skipped!"));
                    }
                }
                let cur_clipped_bot: Vec<String> = rows
                    .iter()
                    .filter(|r| r.edge_clip_tag() == Some("clipped_bot") && !r.servant_name.is_empty())
                    .map(|r| r.servant_name.clone())
                    .collect();

                if at_bot == Some(true) || stagnant >= 2 {
                    for cb_name in &cur_clipped_bot {
                        skipped_cards.push(format!("R{round}P{page}(BOT): `{cb_name}` left clipped_bot at stop!"));
                    }
                    println!(
                        "[SWEEP] Round {round} reached bottom at page {page} (scrollbar={at_bot:?}, stagnant={stagnant})"
                    );
                    break;
                }

                prev_frame = Some(frame);
                prev_cards = cur_cards;
                prev_clipped_bot = cur_clipped_bot;

                let (x1, y1) = cfg.scroll_start;
                let (x2, y2) = cfg.scroll_end;
                dev.swipe(x1, y1, x2, y2, cfg.scroll_duration_ms)
                    .expect("scroll swipe");
                thread::sleep(Duration::from_millis(450));
            }

            if round < 3 {
                // Respect FGO's 10s Support list refresh cooldown.
                let elapsed = last_refresh.elapsed();
                if elapsed < Duration::from_secs(11) {
                    let wait = Duration::from_secs(11) - elapsed;
                    println!("[SWEEP] Waiting {:.1}s for refresh cooldown...", wait.as_secs_f64());
                    thread::sleep(wait);
                }
                println!("[SWEEP] Refreshing support list (round {round} -> {})...", round + 1);
                dev.tap(SUPPORT_REFRESH_POS.0, SUPPORT_REFRESH_POS.1)
                    .expect("tap refresh");
                thread::sleep(Duration::from_millis(750));
                dev.tap(SUPPORT_REFRESH_CONFIRM_POS.0, SUPPORT_REFRESH_CONFIRM_POS.1)
                    .expect("tap confirm");
                last_refresh = Instant::now();
                thread::sleep(Duration::from_millis(1800));
            }
        }

        println!("\n========== 3-ROUND SWEEP SUMMARY ==========");
        println!(
            "Complete non-NPC cards audited: {total_complete}\n  ID matched: {ok_id}/{total_complete}\n  Level read: {ok_lv}/{total_complete}\n  NP read:    {ok_np}/{total_complete}\n  Skills read:{ok_sk}/{total_complete}"
        );
        if !swipe_deltas.is_empty() {
            let avg: f64 = swipe_deltas.iter().map(|&v| v as f64).sum::<f64>()
                / swipe_deltas.len() as f64;
            let min_d = *swipe_deltas.iter().min().unwrap();
            let max_d = *swipe_deltas.iter().max().unwrap();
            println!(
                "Swipe displacement (scroll_start={:?} -> scroll_end={:?}, {}ms): n={} avg={avg:.1}px min={min_d}px max={max_d}px (card pitch = 200px => {:.2} cards/swipe)",
                cfg.scroll_start,
                cfg.scroll_end,
                cfg.scroll_duration_ms,
                swipe_deltas.len(),
                avg / 200.0
            );
        }
        println!("Anomalies/warnings ({}):", anomalies.len());
        for a in &anomalies {
            println!("  - {a}");
        }
        println!("Skipped/edge-missed cards ({}):", skipped_cards.len());
        for s in &skipped_cards {
            println!("  - {s}");
        }
        assert!(total_complete >= 10, "expected >= 10 complete cards across 3 rounds");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn batched_strip_numeric_hud_reads_all_real_battle_screenshots_accurately() {
        let rois = OcrRoiConfig::default();

        // Blank synthetic frames must short-circuit with 0 Vision calls (< 10ms).
        let blank = RgbImage::new(1280, 720);
        let t_blank = Instant::now();
        let blank_hud = read_battle_numeric_hud_batched(&blank, &rois, NumericOcrMode::Accurate, true);
        let blank_ms = t_blank.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(blank_hud.enemy_hp, [None, None, None]);
        assert_eq!(blank_hud.servant_hp, [None, None, None]);
        assert_eq!(blank_hud.servant_np, [None, None, None]);
        assert_eq!(blank_hud.stage_pair, None);
        assert!(blank_hud.has_bottom_hud);
        assert!(blank_ms < 50.0, "blank synthetic frame should skip Vision OCR, took {blank_ms:.1}ms");

        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");

        // Warm up once before timing real frames.
        warmup_vision_ocr();

        let p_attack = root.join("artifacts/raw/10_attack.png");
        if p_attack.is_file() {
            let frame = image::open(&p_attack).expect("open 10_attack.png").to_rgb8();
            let t0 = Instant::now();
            let hud = read_battle_numeric_hud_batched(&frame, &rois, NumericOcrMode::Accurate, true);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!("10_attack.png batched(11-ROI): {ms:.1}ms hud={hud:?}");
            assert_eq!(hud.enemy_hp, [Some(9399), Some(9399), Some(9399)]);
            assert_eq!(hud.servant_hp, [Some(17250), Some(11475), Some(16904)]);
            assert_eq!(hud.servant_np, [Some(0), Some(50), Some(0)]);
            assert_eq!(hud.stage_pair, Some((1, 2)));
            assert!(hud.has_bottom_hud);

            let t_top = Instant::now();
            let top_only =
                read_battle_numeric_hud_batched(&frame, &rois, NumericOcrMode::Accurate, false);
            let top_ms = t_top.elapsed().as_secs_f64() * 1000.0;
            println!("10_attack.png batched(4-ROI top-bar): {top_ms:.1}ms hud={top_only:?}");
            assert_eq!(top_only.enemy_hp, [Some(9399), Some(9399), Some(9399)]);
            assert_eq!(top_only.stage_pair, Some((1, 2)));
            assert_eq!(top_only.servant_hp, [None, None, None]);
            assert_eq!(top_only.servant_np, [None, None, None]);
            assert!(!top_only.has_bottom_hud);
        }
    }

    #[test]
    fn extract_outlined_text_canvas_erases_unoutlined_silver_bevel_and_keeps_outlined_glyphs() {
        let mut frame = RgbImage::from_pixel(1280, 720, image::Rgb([155, 160, 165]));
        // 1. Bright un-outlined silver bevel strip (`y=240..247`) -> must become pure white!
        for y in 240..247 {
            for x in 295..350 {
                frame.put_pixel(x, y, image::Rgb([225, 225, 225]));
            }
        }
        // 2. Dark-outlined 3px-wide white stroke (`x=306..309`) & H.264 desaturated red stroke (`x=331..334`)
        for y in 251..262 {
            for x in 304..311 {
                frame.put_pixel(x, y, image::Rgb([30, 30, 35]));
            }
            for x in 329..336 {
                frame.put_pixel(x, y, image::Rgb([30, 30, 35]));
            }
        }
        for y in 253..260 {
            for x in 306..309 {
                frame.put_pixel(x, y, image::Rgb([242, 242, 242]));
            }
            for x in 331..334 {
                frame.put_pixel(x, y, image::Rgb([165, 85, 92]));
            }
        }

        let both = extract_outlined_text_canvas(
            &frame,
            290,
            238,
            354,
            265,
            1,
            2,
            OutlinedTextMode::WhiteAndRed,
        )
        .expect("canvas");
        // Pad is 16px: silver bevel row `y=243` -> canvas `y=21`, `x=320` -> canvas `x=46`.
        assert_eq!(both.get_pixel(46, 21).0, [255, 255, 255]);
        // White glyph center `(307, 256)` -> canvas `(33, 34)` must be dark ink.
        assert!(both.get_pixel(33, 34).0[0] <= 120);
        // Desaturated red glyph center `(332, 256)` -> canvas `(58, 34)` must be dark ink.
        assert!(both.get_pixel(58, 34).0[0] <= 120);

        // `RedOnly` erases even outlined white strokes while keeping the red glyph.
        let red_only = extract_outlined_text_canvas(
            &frame,
            290,
            238,
            354,
            265,
            1,
            2,
            OutlinedTextMode::RedOnly,
        )
        .expect("red canvas");
        assert_eq!(red_only.get_pixel(33, 34).0, [255, 255, 255]);
        assert!(red_only.get_pixel(58, 34).0[0] <= 120);

        // `Auto` on a light cream card (`median_lum >= 195`) isolates dark outlines (`lum < 210`).
        let mut light_card = RgbImage::from_pixel(1280, 720, image::Rgb([240, 226, 206]));
        for y in 338..354 {
            for x in 732..742 {
                if x == 735 || y == 345 {
                    light_card.put_pixel(x, y, image::Rgb([30, 30, 30]));
                }
            }
        }
        let auto_light = extract_outlined_text_canvas(
            &light_card,
            720,
            320,
            800,
            370,
            1,
            3,
            OutlinedTextMode::Auto,
        )
        .expect("light canvas");
        // Cream background `(725, 325)` -> `(5, 5)` stays pure white (`pad = 0`).
        assert_eq!(auto_light.get_pixel(5, 5).0, [255, 255, 255]);
        // Dark outline `(735, 345)` -> `(15, 25)` becomes black ink.
        assert_eq!(auto_light.get_pixel(15, 25).0, [0, 0, 0]);
    }

    #[test]
    fn remap_batched_roi_boxes_maps_vertical_strips_back_to_logical_screen_coords() {
        let slots = vec![
            BatchedRoiSlot {
                canvas_x0: 8.0,
                canvas_y0: 8.0,
                canvas_y1: 123.0,
                logical_x0: 0.0,
                logical_y0: 0.0,
                logical_x1: 1280.0,
                logical_y1: 115.0,
                inv_sx: 1.0,
                inv_sy: 1.0,
            },
            BatchedRoiSlot {
                canvas_x0: 8.0,
                canvas_y0: 147.0,
                canvas_y1: 246.0,
                logical_x0: 980.0,
                logical_y0: 621.0,
                logical_x1: 1280.0,
                logical_y1: 720.0,
                inv_sx: 1.0,
                inv_sy: 1.0,
            },
        ];
        let raw = vec![
            OcrBox {
                text: "助战选择".into(),
                score: 0.99,
                x0: 88.0,
                y0: 28.0,
                x1: 248.0,
                y1: 78.0,
            },
            OcrBox {
                text: "开始任务".into(),
                score: 0.99,
                x0: 118.0,
                y0: 161.0,
                x1: 278.0,
                y1: 221.0,
            },
        ];
        let mapped = remap_batched_roi_boxes(raw, &slots, 24.0);
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[0].text, "助战选择");
        assert!((mapped[0].x0 - 80.0).abs() < 1e-6 && (mapped[0].y0 - 20.0).abs() < 1e-6);
        assert!((mapped[0].x1 - 240.0).abs() < 1e-6 && (mapped[0].y1 - 70.0).abs() < 1e-6);

        assert_eq!(mapped[1].text, "开始任务");
        assert!((mapped[1].x0 - 1090.0).abs() < 1e-6 && (mapped[1].y0 - 635.0).abs() < 1e-6);
        assert!((mapped[1].x1 - 1250.0).abs() < 1e-6 && (mapped[1].y1 - 695.0).abs() < 1e-6);
    }
}
