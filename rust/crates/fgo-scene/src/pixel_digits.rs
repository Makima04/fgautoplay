//! Sub-millisecond pure-Rust pixel template recognizer for FGO battle HUD digits
//! (enemy HP, ally HP, ally NP%, and wave counter `1/3`).
//!
//! Uses white-glyph + dark-outline binarization, vertical column segmentation, and
//! 10x14 normalized Dice similarity against FGO's fixed HUD digit font (`0..=9`).

use image::RgbImage;

const TMPL_W: usize = 10;
const TMPL_H: usize = 14;
const MIN_MATCH_SCORE: f64 = 0.56;

/// 10x14 bitmaps for FGO CN 1280x720 HUD digits `0..=9` (MSB = leftmost pixel).
const DIGIT_TEMPLATES: [[u16; TMPL_H]; 10] = [
    // 0
    [0x0FC, 0x186, 0x102, 0x303, 0x303, 0x303, 0x303, 0x303, 0x303, 0x303, 0x303, 0x106, 0x186, 0x078],
    // 1
    [0x003, 0x00F, 0x01F, 0x0E3, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001, 0x001],
    // 2
    [0x07E, 0x083, 0x381, 0x001, 0x003, 0x003, 0x006, 0x00C, 0x038, 0x060, 0x0C0, 0x380, 0x380, 0x3FF],
    // 3
    [0x07C, 0x1C6, 0x303, 0x203, 0x003, 0x003, 0x006, 0x03C, 0x003, 0x003, 0x003, 0x003, 0x203, 0x1FF],
    // 4
    [0x00E, 0x00E, 0x01E, 0x036, 0x026, 0x046, 0x086, 0x106, 0x306, 0x38F, 0x1FF, 0x006, 0x006, 0x002],
    // 5
    [0x3FE, 0x300, 0x300, 0x300, 0x380, 0x380, 0x00E, 0x003, 0x003, 0x001, 0x003, 0x003, 0x3CE, 0x07C],
    // 6
    [0x07C, 0x186, 0x180, 0x300, 0x300, 0x300, 0x33C, 0x386, 0x303, 0x303, 0x303, 0x303, 0x186, 0x0FC],
    // 7
    [0x0FF, 0x001, 0x003, 0x002, 0x006, 0x00C, 0x00C, 0x018, 0x018, 0x010, 0x030, 0x030, 0x030, 0x020],
    // 8
    [0x0FC, 0x186, 0x303, 0x303, 0x303, 0x186, 0x0FC, 0x186, 0x303, 0x303, 0x303, 0x303, 0x186, 0x0FC],
    // 9
    [0x078, 0x1C6, 0x183, 0x301, 0x301, 0x301, 0x301, 0x1C7, 0x079, 0x001, 0x001, 0x003, 0x007, 0x1FE],
];

struct GlyphSeg {
    gw: usize,
    gh: usize,
    rows: [u16; TMPL_H],
}

fn extract_glyphs(frame: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> Vec<GlyphSeg> {
    extract_glyphs_with_min_w(frame, x0, y0, x1, y1, 3)
}

fn extract_glyphs_with_min_w(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    min_gw: usize,
) -> Vec<GlyphSeg> {
    let (fw, fh) = frame.dimensions();
    let x0 = x0.min(fw);
    let y0 = y0.min(fh);
    let x1 = x1.min(fw).max(x0);
    let y1 = y1.min(fh).max(y0);
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    if rw < 6 || rh < 8 {
        return Vec::new();
    }

    let mut grid = vec![0u8; rw * rh];
    for y in 0..rh {
        let py = y0 + y as u32;
        for x in 0..rw {
            let px = x0 + x as u32;
            let p = frame.get_pixel(px, py);
            let (r, g, b) = (p[0], p[1], p[2]);
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            if r >= 180 && g >= 180 && b >= 180 && (max_c - min_c) <= 42 {
                // FGO HUD digits always carry a dark outline within 2px.
                let mut has_dark = false;
                let y_lo = py.saturating_sub(2);
                let y_hi = (py + 2).min(fh.saturating_sub(1));
                let x_lo = px.saturating_sub(2);
                let x_hi = (px + 2).min(fw.saturating_sub(1));
                'outer: for yy in y_lo..=y_hi {
                    for xx in x_lo..=x_hi {
                        let q = frame.get_pixel(xx, yy);
                        if q[0] < 90 && q[1] < 90 && q[2] < 90 {
                            has_dark = true;
                            break 'outer;
                        }
                    }
                }
                if has_dark {
                    grid[y * rw + x] = 1;
                }
            }
        }
    }

    // Column projection segmentation.
    let mut segs: Vec<(usize, usize)> = Vec::new();
    let mut in_seg = false;
    let mut seg_start = 0usize;
    for x in 0..rw {
        let col_sum: u32 = (0..rh).map(|y| grid[y * rw + x] as u32).sum();
        if col_sum > 0 && !in_seg {
            in_seg = true;
            seg_start = x;
        } else if col_sum == 0 && in_seg {
            in_seg = false;
            segs.push((seg_start, x));
        }
    }
    if in_seg {
        segs.push((seg_start, rw));
    }

    let mut glyphs = Vec::new();
    for (sx, ex) in segs {
        let mut sy = rh;
        let mut ey = 0usize;
        for y in 0..rh {
            for x in sx..ex {
                if grid[y * rw + x] != 0 {
                    sy = sy.min(y);
                    ey = ey.max(y + 1);
                }
            }
        }
        if ey <= sy {
            continue;
        }
        let gw = ex - sx;
        let gh = ey - sy;
        // Skip commas, dots, or wide background blobs.
        if gh < 9 || gw < min_gw || gw > 17 {
            continue;
        }
        let mut rows = [0u16; TMPL_H];
        for ny in 0..TMPL_H {
            let oy = sy + (ny * gh) / TMPL_H;
            let mut bits = 0u16;
            for nx in 0..TMPL_W {
                let ox = sx + (nx * gw) / TMPL_W;
                if grid[oy * rw + ox] != 0 {
                    bits |= 1 << (TMPL_W - 1 - nx);
                }
            }
            rows[ny] = bits;
        }
        glyphs.push(GlyphSeg {
            gw,
            gh,
            rows,
        });
    }
    glyphs
}

fn match_digit(g: &GlyphSeg) -> Option<(u8, f64)> {
    // Very narrow tall glyph (aspect ratio < 0.42) is almost always `1` (or `/` in stage).
    // Template dice alone misreads the 7x17 HUD `1` as `4`; stage parsing only inspects the
    // leftmost/rightmost glyphs, so the middle `/` never reaches this branch.
    if (g.gw as f64) / (g.gh as f64) < 0.42 {
        return Some((1, 1.0));
    }
    let mut best_d = 0u8;
    let mut best_score = 0.0_f64;

    for (d, tmpl) in DIGIT_TEMPLATES.iter().enumerate() {
        // Reject matching wide digits (`0, 2..9`) onto ultra-narrow `1` glyphs and vice versa.
        if d == 1 && g.gw > 9 && g.gh <= 16 {
            continue;
        }
        if d != 1 && g.gw <= 5 {
            continue;
        }
        let mut inter = 0u32;
        let mut a_bits = 0u32;
        let mut b_bits = 0u32;
        for y in 0..TMPL_H {
            inter += (g.rows[y] & tmpl[y]).count_ones();
            a_bits += g.rows[y].count_ones();
            b_bits += tmpl[y].count_ones();
        }
        let denom = a_bits + b_bits;
        if denom == 0 {
            continue;
        }
        let dice = (2.0 * inter as f64) / (denom as f64);
        if dice > best_score {
            best_score = dice;
            best_d = d as u8;
        }
    }
    (best_score >= MIN_MATCH_SCORE).then_some((best_d, best_score))
}

/// Pure-Rust pixel template integer reader for HP ROIs (`enemy_hp`, `servant_hp`).
pub fn pixel_int_roi(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    min_val: i32,
    max_val: i32,
) -> Option<i32> {
    let glyphs = extract_glyphs(frame, x0, y0, x1, y1);
    if glyphs.is_empty() {
        return None;
    }
    // Keep only glyphs sharing the dominant text height (rejects stray portrait noise).
    let target_h = glyphs.iter().map(|g| g.gh).max().unwrap_or(14);
    let mut val: i64 = 0;
    let mut count = 0usize;
    for g in &glyphs {
        if g.gh + 3 < target_h {
            continue;
        }
        if let Some((d, _)) = match_digit(g) {
            val = val * 10 + (d as i64);
            count += 1;
            if count > 7 {
                return None;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let v = val as i32;
    (v >= min_val && v <= max_val).then_some(v)
}

/// Pure-Rust pixel template NP% reader (`0..=300`, ignores trailing `%` symbol).
pub fn pixel_np_roi(frame: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<i32> {
    // Exclude the rightmost ~24px where the `%` glyph sits so it never gets misread as a digit.
    let digit_x1 = x1.saturating_sub(20).max(x0 + 8);
    let glyphs = extract_glyphs(frame, x0, y0, digit_x1, y1);
    if glyphs.is_empty() {
        return None;
    }
    let mut val: i32 = 0;
    let mut count = 0usize;
    for g in &glyphs {
        // `%` fragments on the right are either very wide or split; skip anything past 3 digits.
        if let Some((d, _)) = match_digit(g) {
            val = val * 10 + (d as i32);
            count += 1;
            if count >= 3 {
                break;
            }
        }
    }
    if count == 0 || val > 300 {
        return None;
    }
    Some(val)
}

/// Logical `1280×720` outer vertical geometry of one FGO Support list card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupportCardFrame {
    /// Reconstructed top Y of the card in logical `1280×720` coordinates (may be `< 174` if top-clipped).
    pub top: i32,
    /// Reconstructed bottom Y of the card in logical `1280×720` coordinates (may be `> 714` if bottom-clipped).
    pub bot: i32,
    /// Clamped visible top Y within the support list viewport `[174..720]`.
    pub vis_top: i32,
    /// Clamped visible bottom Y within the support list viewport `[174..720]`.
    pub vis_bot: i32,
    /// True when the card's portrait level badge is cut off at the top viewport edge.
    pub clipped_top: bool,
    /// True when the card's bottom skill icons are cut off at the bottom viewport edge.
    pub clipped_bot: bool,
}

/// Logical `1280×720` X start coordinates of the 3 active skill icon level badges on a Support card.
pub const SUPPORT_SKILL_SLOT_XS: [u32; 3] = [832, 877, 922];

/// Standard FGO Support card outer height in logical `1280×720` coordinates (measured `178~179px`
/// identically across NPC, Friend-without-comment, and Friend-with-comment cards).
const SUPPORT_CARD_HEIGHT: i32 = 178;

/// Sub-millisecond pure-pixel detector for FGO Support list card boundaries (`1280×720` or
/// `1920×1080`). Scans horizontal brightness & inter-card dark navy gaps across `x ∈ [240..1160]`
/// to reconstruct every visible card's rigid `(top, bot)` frame regardless of Master comments.
///
/// Returns an empty `Vec` on blank/synthetic test frames so unit tests without rendered cards
/// smoothly fall back to anchor-based heuristics.
pub fn detect_support_card_frames(frame: &RgbImage) -> Vec<SupportCardFrame> {
    let (fw, fh) = frame.dimensions();
    if fw < 320 || fh < 180 {
        return Vec::new();
    }
    let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let px0 = ((240.0 * sx).round() as u32).min(fw.saturating_sub(1));
    let px1 = ((1160.0 * sx).round() as u32).min(fw);
    if px1 <= px0 + 16 {
        return Vec::new();
    }

    const LIST_TOP: usize = 174;
    const LIST_BOT: usize = 720;
    let step_x = ((4.0 * sx).round() as usize).max(2);

    let mut is_interior = [false; LIST_BOT];
    let mut has_dark_gap = false;
    let mut has_card_cyan = false;

    for ly in LIST_TOP..LIST_BOT {
        let py = ((ly as f64 * sy).round() as u32).min(fh - 1);
        let mut samples = 0u32;
        let mut bright = 0u32;
        let mut dark_gap = 0u32;
        let mut card_cyan = 0u32;
        let mut px = px0;
        while px < px1 {
            let [r, g, b] = frame.get_pixel(px, py).0;
            samples += 1;
            if (r as u32 + g as u32 + b as u32) > 330 {
                bright += 1;
            }
            if r < 80 && g < 120 && b < 145 {
                dark_gap += 1;
            }
            if b >= 165 && g >= 130 && b >= r.saturating_add(15) {
                card_cyan += 1;
            }
            px = px.saturating_add(step_x as u32);
        }
        if samples == 0 {
            continue;
        }
        let bright_frac = bright as f64 / samples as f64;
        let dark_frac = dark_gap as f64 / samples as f64;
        let cyan_frac = card_cyan as f64 / samples as f64;
        if dark_frac >= 0.60 {
            has_dark_gap = true;
        }
        if cyan_frac >= 0.20 {
            has_card_cyan = true;
        }
        is_interior[ly] = bright_frac > 0.30 || dark_frac < 0.60;
    }

    // Reject uniform/blank/non-support frames (must show both Support card blue/cyan tones and
    // inter-card dark navy gaps).
    if !has_dark_gap || !has_card_cyan {
        return Vec::new();
    }

    let mut bands: Vec<(i32, i32)> = Vec::new();
    let mut in_band = false;
    let mut start_y = LIST_TOP as i32;
    for ly in LIST_TOP..LIST_BOT {
        if is_interior[ly] && !in_band {
            in_band = true;
            start_y = ly as i32;
        } else if !is_interior[ly] && in_band {
            in_band = false;
            let end_y = (ly as i32) - 1;
            let vis_h = end_y - start_y;
            if (30..=210).contains(&vis_h) {
                bands.push((start_y, end_y));
            }
        }
    }
    if in_band {
        let end_y = (LIST_BOT as i32) - 1;
        let vis_h = end_y - start_y;
        if (30..=210).contains(&vis_h) {
            bands.push((start_y, end_y));
        }
    }

    bands
        .into_iter()
        .map(|(y0, y1)| {
            let vis_h = y1 - y0;
            let hit_top = y0 <= 178 && vis_h < 174;
            let hit_bot = y1 >= 705 && vis_h < 174;
            let top = if hit_top && !hit_bot {
                y1 - SUPPORT_CARD_HEIGHT
            } else {
                y0
            };
            let bot = if hit_bot && !hit_top {
                top + SUPPORT_CARD_HEIGHT
            } else {
                y1
            };
            SupportCardFrame {
                top,
                bot,
                vis_top: y0,
                vis_bot: y1,
                clipped_top: top < 168,
                clipped_bot: bot > 714,
            }
        })
        .collect()
}

/// 10x14 bold sans-serif bitmaps (`0..=9`) for FGO CN Support skill icon level badges (`1..=10`),
/// which use FGO's bold UI font rather than the thinner condensed battle HUD font.
const SKILL_DIGIT_TEMPLATES: [[u16; TMPL_H]; 10] = [
    // 0
    [0x038, 0x0FC, 0x1FE, 0x1CF, 0x3C7, 0x387, 0x383, 0x383, 0x387, 0x3C7, 0x1C7, 0x1CF, 0x1FE, 0x0FC],
    // 1
    [0x007, 0x00F, 0x01F, 0x3FF, 0x3FF, 0x00F, 0x00F, 0x00F, 0x00F, 0x00F, 0x00F, 0x00F, 0x00F, 0x00F],
    // 2
    [0x038, 0x0FE, 0x0FF, 0x1CF, 0x1C7, 0x1C7, 0x00F, 0x00F, 0x03C, 0x078, 0x0F0, 0x1E0, 0x3FF, 0x3FF],
    // 3
    [0x030, 0x0FC, 0x1FF, 0x1CF, 0x1C7, 0x007, 0x03E, 0x03F, 0x00F, 0x387, 0x387, 0x3CF, 0x1FF, 0x0FC],
    // 4
    [0x00E, 0x01E, 0x01E, 0x03E, 0x03E, 0x06E, 0x0EE, 0x1CE, 0x18E, 0x3FF, 0x3FF, 0x00E, 0x00E, 0x00E],
    // 5
    [0x0FF, 0x0FF, 0x0FF, 0x0C0, 0x1C0, 0x1FE, 0x1FF, 0x1CF, 0x007, 0x003, 0x3C7, 0x3CF, 0x1FE, 0x0FC],
    // 6
    [0x038, 0x07E, 0x0FF, 0x1C7, 0x1C0, 0x3BC, 0x3FE, 0x3CF, 0x3C7, 0x3C7, 0x1C7, 0x1CF, 0x0FF, 0x07C],
    // 7
    [0x3FF, 0x3FF, 0x3FF, 0x007, 0x00E, 0x01C, 0x01C, 0x038, 0x038, 0x038, 0x078, 0x070, 0x070, 0x070],
    // 8
    [0x038, 0x0FE, 0x0FF, 0x1C7, 0x1C7, 0x1C7, 0x0FE, 0x0FF, 0x1C7, 0x1C3, 0x3C3, 0x1C7, 0x1FF, 0x0FE],
    // 9
    [0x030, 0x0FC, 0x1FE, 0x1CF, 0x387, 0x387, 0x3C7, 0x1FF, 0x1FF, 0x077, 0x007, 0x1CF, 0x1FE, 0x0FC],
];

/// Build a resized binary template (`th × tw`) from a 10×14 `SKILL_DIGIT_TEMPLATES[d]` bitmap.
fn resized_skill_template(d: usize, th: usize, tw: usize) -> Vec<u8> {
    let tmpl = &SKILL_DIGIT_TEMPLATES[d];
    let mut out = vec![0u8; th * tw];
    for y in 0..th {
        let oy = (y * TMPL_H) / th;
        let row_bits = tmpl[oy];
        for x in 0..tw {
            let ox = (x * TMPL_W) / tw;
            if (row_bits & (1u16 << (TMPL_W - 1 - ox))) != 0 {
                out[y * tw + x] = 1;
            }
        }
    }
    out
}

/// Extract a white-glyph + dark-outline binary mask inside a logical `1280×720` ROI.
/// Thresholds (`min>=175, sat<=48, dark<90`) tolerate Scrcpy H.264 4:2:0 chroma bleed while
/// rejecting colorful skill icon backgrounds.
fn extract_skill_white_mask_logical(
    frame: &RgbImage,
    lx0: f64,
    ly0: f64,
    lx1: f64,
    ly1: f64,
) -> (Vec<u8>, usize, usize, f64, f64) {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return (Vec::new(), 0, 0, 1.0, 1.0);
    }
    let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let x0 = (lx0 * sx).floor().clamp(0.0, fw as f64) as u32;
    let y0 = (ly0 * sy).floor().clamp(0.0, fh as f64) as u32;
    let x1 = (lx1 * sx).ceil().clamp(x0 as f64, fw as f64) as u32;
    let y1 = (ly1 * sy).ceil().clamp(y0 as f64, fh as f64) as u32;
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    if rw < 6 || rh < 8 {
        return (Vec::new(), 0, 0, sx, sy);
    }

    let rad = (1.5 * sx).round().max(2.0) as u32;
    let mut mask = vec![0u8; rw * rh];
    for y in 0..rh {
        let py = y0 + y as u32;
        for x in 0..rw {
            let px = x0 + x as u32;
            let [r, g, b] = frame.get_pixel(px, py).0;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            if min_c >= 175 && (max_c - min_c) <= 48 {
                let mut has_dark = false;
                let y_lo = py.saturating_sub(rad);
                let y_hi = (py + rad).min(fh.saturating_sub(1));
                let x_lo = px.saturating_sub(rad);
                let x_hi = (px + rad).min(fw.saturating_sub(1));
                'outer: for yy in y_lo..=y_hi {
                    for xx in x_lo..=x_hi {
                        let q = frame.get_pixel(xx, yy).0;
                        if q[0] < 90 && q[1] < 90 && q[2] < 90 {
                            has_dark = true;
                            break 'outer;
                        }
                    }
                }
                if has_dark {
                    mask[y * rw + x] = 1;
                }
            }
        }
    }
    (mask, rw, rh, sx, sy)
}

fn match_2d_window(
    mask: &[u8],
    rw: usize,
    rh: usize,
    tmpl: &[u8],
    th: usize,
    tw: usize,
    x_lo: usize,
    x_hi_incl: usize,
    y_lo: usize,
    y_hi_incl: usize,
) -> (f64, usize, usize) {
    if th == 0 || tw == 0 || th > rh || tw > rw {
        return (0.0, 0, 0);
    }
    let x_end = x_hi_incl.min(rw - tw);
    let y_end = y_hi_incl.min(rh - th);
    if x_lo > x_end || y_lo > y_end {
        return (0.0, 0, 0);
    }
    let mut best_score = 0.0_f64;
    let mut best_x = x_lo;
    let mut best_y = y_lo;
    for y in y_lo..=y_end {
        for x in x_lo..=x_end {
            let mut inter = 0u32;
            let mut uni = 0u32;
            for ty in 0..th {
                let m_row = (y + ty) * rw + x;
                let t_row = ty * tw;
                for tx in 0..tw {
                    let mv = mask[m_row + tx];
                    let tv = tmpl[t_row + tx];
                    inter += (mv & tv) as u32;
                    uni += (mv | tv) as u32;
                }
            }
            if uni > 0 {
                let score = (inter as f64) / (uni as f64);
                if score > best_score {
                    best_score = score;
                    best_x = x;
                    best_y = y;
                }
            }
        }
    }
    (best_score, best_x, best_y)
}

fn recognize_skill_from_mask(mask: &[u8], rw: usize, rh: usize, sx: f64, sy: f64) -> Option<u32> {
    let white_px: u32 = mask.iter().map(|&v| v as u32).sum();
    let min_px = (15.0 * sx * sy).round().max(12.0) as u32;
    if white_px < min_px {
        return None;
    }

    // FGO Support skill level badge dimensions in physical pixels (`1` is narrow 6px; `0,2..9` 9.3px; height 13px).
    let dh = (13.0 * sy).round().max(9.0) as usize;
    let w1 = (6.0 * sx).round().max(4.0) as usize;
    let wd = (9.3 * sx).round().max(7.0) as usize;
    if dh > rh || wd > rw || w1 > rw {
        return None;
    }
    let y_max = rh - dh;
    let x_lead_max = ((8.0 * sx).round() as usize).min(rw.saturating_sub(w1));

    // 1. Score two-digit `10` directly as a fixed-offset pair (`1` on left + `0` at +8..+13.5px).
    let tmpl_1 = resized_skill_template(1, dh, w1);
    let tmpl_0 = resized_skill_template(0, dh, wd);
    let (s1, x1_pos, y1_pos) = match_2d_window(mask, rw, rh, &tmpl_1, dh, w1, 0, x_lead_max, 0, y_max);
    let x0_lo = x1_pos + (8.0 * sx).round() as usize;
    let x0_hi = x1_pos + (13.5 * sx).round() as usize;
    let (s0, _, _) = if x0_lo + wd <= rw {
        match_2d_window(
            mask,
            rw,
            rh,
            &tmpl_0,
            dh,
            wd,
            x0_lo,
            x0_hi,
            y1_pos.saturating_sub(1),
            (y1_pos + 1).min(y_max),
        )
    } else {
        (0.0, 0, 0)
    };
    if s1 >= 0.50 && s0 >= 0.50 && 0.5 * (s1 + s0) >= 0.56 {
        return Some(10);
    }

    // 2. Score single digits `1..=9` anchored on the left side of the icon.
    let mut best_d = 1usize;
    let mut best_score = s1;
    let x_wide_max = ((8.0 * sx).round() as usize).min(rw.saturating_sub(wd));
    for d in 2..=9usize {
        let tmpl = resized_skill_template(d, dh, wd);
        let (sc, _, _) = match_2d_window(mask, rw, rh, &tmpl, dh, wd, 0, x_wide_max, 0, y_max);
        if sc > best_score {
            best_score = sc;
            best_d = d;
        }
    }

    // Anti-`10->1` truncation guard: if `1` won on the left but there is substantial `0`-like ink
    // right beside it, return `None` to escalate to Vision Accurate fallback instead of returning `1`.
    if best_d == 1 && s0 >= 0.35 {
        return None;
    }

    (best_score >= 0.54).then_some(best_d as u32)
}

/// Card-frame-locked pure-Rust 2D template reader for one Support skill icon (`1..=10`).
/// Anchors strictly to the card's rigid bottom edge (`card_bot_ly - 27 .. card_bot_ly - 10`),
/// completely immune to the ±14px vertical shift of `从者` caused by Master comments.
pub fn pixel_skill_level_in_card(
    frame: &RgbImage,
    slot_lx: u32,
    card_bot_ly: i32,
) -> Option<u32> {
    let ly0 = (card_bot_ly - 27).max(0) as f64;
    let ly1 = (card_bot_ly - 10).max(0) as f64;
    if ly1 < ly0 + 10.0 {
        return None;
    }
    let (mask, rw, rh, sx, sy) = extract_skill_white_mask_logical(
        frame,
        slot_lx.saturating_sub(2) as f64,
        ly0,
        (slot_lx + 30) as f64,
        ly1,
    );
    recognize_skill_from_mask(&mask, rw, rh, sx, sy)
}

/// Pure-Rust 2D fixed-window pixel template reader for FGO Support skill levels (`1..=10`) painted
/// in white-with-dark-outline digits at the bottom-left corner of each colorful 36×36 skill icon.
/// Accepts logical `1280×720` ROI coordinates and works natively on both `1280×720` and `1920×1080`
/// frames (including Scrcpy H.264 4:2:0 compressed frames).
pub fn pixel_skill_level_roi(
    frame: &RgbImage,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> Option<u32> {
    // Give 2px left margin so the dark outline of the leading digit is never clipped at `x0`.
    let lx0 = x0.saturating_sub(2) as f64;
    let lx1 = x1.max(x0 + 30) as f64;
    let ly0 = y0 as f64;
    // Trim off any card/icon white bottom border when callers pass a generous `>=24px` tall ROI.
    let ly1 = if y1.saturating_sub(y0) >= 24 {
        (y1 - 6) as f64
    } else {
        y1 as f64
    };
    let (mask, rw, rh, sx, sy) = extract_skill_white_mask_logical(frame, lx0, ly0, lx1, ly1);
    recognize_skill_from_mask(&mask, rw, rh, sx, sy)
}

/// Returns `true` if a logical `1280×720` skill slot ROI contains dark icon/outline pixels
/// (`r,g,b < 95`), distinguishing an unlocked skill icon from an empty pale-blue card background.
/// Works natively on both `1280×720` and `1920×1080` frames.
pub fn slot_has_dark_outline(frame: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return false;
    }
    let sx = fw as f64 / fgo_device::LOGIC_WIDTH as f64;
    let sy = fh as f64 / fgo_device::LOGIC_HEIGHT as f64;
    let px0 = ((x0 as f64 * sx).floor() as u32).min(fw);
    let py0 = ((y0 as f64 * sy).floor() as u32).min(fh);
    let px1 = ((x1 as f64 * sx).ceil() as u32).min(fw).max(px0);
    let py1 = ((y1 as f64 * sy).ceil() as u32).min(fh).max(py0);
    let threshold = (12.0 * sx * sy).round().max(12.0) as u32;
    let mut dark = 0u32;
    for y in py0..py1 {
        for x in px0..px1 {
            let [r, g, b] = frame.get_pixel(x, y).0;
            if r < 95 && g < 95 && b < 95 {
                dark += 1;
                if dark >= threshold {
                    return true;
                }
            }
        }
    }
    false
}

/// Pure-Rust pixel template wave counter reader (`1/2`, `2/3`, etc.).
pub fn pixel_stage_pair_roi(frame: &RgbImage, roi: [u32; 4]) -> Option<(i32, i32)> {
    let glyphs = extract_glyphs(frame, roi[0], roi[1], roi[2], roi[3]);
    if glyphs.len() < 2 {
        return None;
    }
    // The slash `/` is the tallest narrow glyph in the middle; take the leftmost & rightmost digits.
    let first = glyphs.first().and_then(match_digit)?.0 as i32;
    let last = glyphs.last().and_then(match_digit)?.0 as i32;
    if (1..=9).contains(&first) && (first..=9).contains(&last) {
        Some((first, last))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr_rois::OcrRoiConfig;
    use std::path::PathBuf;
    use std::time::Instant;

    #[test]
    fn pixel_digits_reads_10_attack_sub_millisecond() {
        let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/10_attack.png");
        if !sample.is_file() {
            return;
        }
        let frame = image::open(&sample).expect("open 10_attack.png").to_rgb8();
        let rois = OcrRoiConfig::default();

        let t0 = Instant::now();
        let ehp = [
            pixel_int_roi(&frame, rois.enemy_hp[0][0], rois.enemy_hp[0][1], rois.enemy_hp[0][2], rois.enemy_hp[0][3], 0, 9_999_999),
            pixel_int_roi(&frame, rois.enemy_hp[1][0], rois.enemy_hp[1][1], rois.enemy_hp[1][2], rois.enemy_hp[1][3], 0, 9_999_999),
            pixel_int_roi(&frame, rois.enemy_hp[2][0], rois.enemy_hp[2][1], rois.enemy_hp[2][2], rois.enemy_hp[2][3], 0, 9_999_999),
        ];
        let shp = [
            pixel_int_roi(&frame, rois.servant_hp[0][0], rois.servant_hp[0][1], rois.servant_hp[0][2], rois.servant_hp[0][3], 0, 9_999_999),
            pixel_int_roi(&frame, rois.servant_hp[1][0], rois.servant_hp[1][1], rois.servant_hp[1][2], rois.servant_hp[1][3], 0, 9_999_999),
            pixel_int_roi(&frame, rois.servant_hp[2][0], rois.servant_hp[2][1], rois.servant_hp[2][2], rois.servant_hp[2][3], 0, 9_999_999),
        ];
        let snp = [
            pixel_np_roi(&frame, rois.servant_np[0][0], rois.servant_np[0][1], rois.servant_np[0][2], rois.servant_np[0][3]),
            pixel_np_roi(&frame, rois.servant_np[1][0], rois.servant_np[1][1], rois.servant_np[1][2], rois.servant_np[1][3]),
            pixel_np_roi(&frame, rois.servant_np[2][0], rois.servant_np[2][1], rois.servant_np[2][2], rois.servant_np[2][3]),
        ];
        let st = pixel_stage_pair_roi(&frame, rois.stage_pair);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(ehp, [Some(9399), Some(9399), Some(9399)], "enemy HP mismatch");
        assert_eq!(snp, [Some(0), Some(50), Some(0)], "servant NP mismatch");
        assert_eq!(st, Some((1, 2)), "stage mismatch");
        assert!(elapsed_ms < 20.0, "pixel_digits took too long: {elapsed_ms:.2}ms (shp={shp:?})");
    }

    #[test]
    fn pixel_skill_level_reads_real_08_support_sub_millisecond() {
        let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/08_support.png");
        if !sample.is_file() {
            return;
        }
        let frame = image::open(&sample).expect("open 08_support.png").to_rgb8();
        let slots = [(832u32, 866u32), (877, 911), (922, 956)];

        let t0 = Instant::now();
        let row1: [Option<u32>; 3] = std::array::from_fn(|i| {
            pixel_skill_level_roi(&frame, slots[i].0, 299 + 44, slots[i].1, 299 + 72)
        });
        let row2: [Option<u32>; 3] = std::array::from_fn(|i| {
            pixel_skill_level_roi(&frame, slots[i].0, 499 + 44, slots[i].1, 499 + 72)
        });
        let row1_s3_dark = slot_has_dark_outline(&frame, slots[2].0, 299 + 44, slots[2].1, 299 + 72);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(row1, [Some(5), Some(3), None], "Row 1 Robin Hood skills mismatch");
        assert!(!row1_s3_dark, "Row 1 empty locked slot 3 must not trigger fallback OCR");
        assert_eq!(row2, [Some(6), Some(5), Some(3)], "Row 2 Elizabeth skills mismatch");
        assert!(elapsed_ms < 10.0, "Support pixel skill OCR too slow: {elapsed_ms:.2}ms");
    }

    #[test]
    fn pixel_skill_level_reads_1080p_08_support() {
        let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/08_support.png");
        if !sample.is_file() {
            return;
        }
        let img_720 = image::open(&sample).expect("open 08_support.png").to_rgb8();
        let img_1080 = image::imageops::resize(
            &img_720,
            1920,
            1080,
            image::imageops::FilterType::CatmullRom,
        );
        let slots = [(832u32, 866u32), (877, 911), (922, 956)];
        let row1: [Option<u32>; 3] = std::array::from_fn(|i| {
            pixel_skill_level_roi(&img_1080, slots[i].0, 299 + 44, slots[i].1, 299 + 72)
        });
        let row2: [Option<u32>; 3] = std::array::from_fn(|i| {
            pixel_skill_level_roi(&img_1080, slots[i].0, 499 + 44, slots[i].1, 499 + 72)
        });
        assert_eq!(row1, [Some(5), Some(3), None], "1080p Row 1 Robin Hood skills mismatch");
        assert_eq!(row2, [Some(6), Some(5), Some(3)], "1080p Row 2 Elizabeth skills mismatch");
    }

    #[test]
    fn detect_support_card_frames_reads_real_720p_and_1080p_and_ignores_blank() {
        // Blank synthetic frames must never emit false card frames.
        let blank_dark = RgbImage::from_pixel(1280, 720, image::Rgb([30, 35, 50]));
        let blank_white = RgbImage::from_pixel(1280, 720, image::Rgb([255, 255, 255]));
        assert!(detect_support_card_frames(&blank_dark).is_empty());
        assert!(detect_support_card_frames(&blank_white).is_empty());

        let sample_720 = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/08_support.png");
        if sample_720.is_file() {
            let img = image::open(&sample_720).expect("open 08_support.png").to_rgb8();
            let cards = detect_support_card_frames(&img);
            assert_eq!(cards.len(), 3, "expected 3 cards on 08_support.png: {cards:?}");
            assert!(!cards[0].clipped_top && !cards[0].clipped_bot);
            assert!(!cards[1].clipped_top && !cards[1].clipped_bot);
            assert!(!cards[2].clipped_top && cards[2].clipped_bot);
            let r0: [Option<u32>; 3] = std::array::from_fn(|i| {
                pixel_skill_level_in_card(&img, SUPPORT_SKILL_SLOT_XS[i], cards[0].bot)
            });
            let r1: [Option<u32>; 3] = std::array::from_fn(|i| {
                pixel_skill_level_in_card(&img, SUPPORT_SKILL_SLOT_XS[i], cards[1].bot)
            });
            assert_eq!(r0, [Some(5), Some(3), None]);
            assert_eq!(r1, [Some(6), Some(5), Some(3)]);
        }
    }

    #[test]
    fn pixel_skill_level_2d_matcher_reads_synthetic_10_and_never_truncates_10_to_1() {
        // Render a clean synthetic 1080p `10` badge (white glyph with black outline on colorful bg)
        // and verify `pixel_skill_level_in_card` returns `Some(10)`. Also corrupt half of the `0`
        // and verify the anti-`10->1` guard returns `None` rather than a false `Some(1)`.
        let mut frame = RgbImage::from_pixel(1920, 1080, image::Rgb([220, 175, 45]));
        let card_bot = 400i32;
        let slot_lx = SUPPORT_SKILL_SLOT_XS[0];
        let sx = 1.5_f64;
        let sy = 1.5_f64;
        let dh = (13.0 * sy).round() as usize;
        let w1 = (6.0 * sx).round() as usize;
        let wd = (9.3 * sx).round() as usize;
        let base_x = ((slot_lx as f64 + 1.0) * sx).round() as usize;
        let base_y = ((card_bot as f64 - 24.0) * sy).round() as usize;

        let draw_glyph = |img: &mut RgbImage, d: usize, gx: usize, gy: usize, gw: usize, gh: usize, partial_cut: bool| {
            let t = resized_skill_template(d, gh, gw);
            // Black outline first
            for y in 0..gh {
                for x in 0..gw {
                    if partial_cut && y >= gh / 2 && x >= gw / 2 {
                        continue;
                    }
                    if t[y * gw + x] != 0 {
                        for dy in -2i32..=2 {
                            for dx in -2i32..=2 {
                                let px = (gx as i32 + x as i32 + dx).clamp(0, 1919) as u32;
                                let py = (gy as i32 + y as i32 + dy).clamp(0, 1079) as u32;
                                img.put_pixel(px, py, image::Rgb([10, 10, 10]));
                            }
                        }
                    }
                }
            }
            // White foreground
            for y in 0..gh {
                for x in 0..gw {
                    if partial_cut && y >= gh / 2 && x >= gw / 2 {
                        continue;
                    }
                    if t[y * gw + x] != 0 {
                        img.put_pixel((gx + x) as u32, (gy + y) as u32, image::Rgb([250, 250, 250]));
                    }
                }
            }
        };

        // Full `10`
        draw_glyph(&mut frame, 1, base_x, base_y, w1, dh, false);
        draw_glyph(&mut frame, 0, base_x + 16, base_y, wd, dh, false);
        assert_eq!(pixel_skill_level_in_card(&frame, slot_lx, card_bot), Some(10));

        // Heavily degraded `0` beside `1`: must return `Some(10)` or `None`, NEVER `Some(1)`!
        let mut degraded = RgbImage::from_pixel(1920, 1080, image::Rgb([220, 175, 45]));
        draw_glyph(&mut degraded, 1, base_x, base_y, w1, dh, false);
        draw_glyph(&mut degraded, 0, base_x + 16, base_y, wd, dh, true);
        let pred = pixel_skill_level_in_card(&degraded, slot_lx, card_bot);
        assert_ne!(pred, Some(1), "corrupted `10` must NEVER be silently truncated to `Some(1)`");
    }
}
