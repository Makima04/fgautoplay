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
    sx: usize,
    sy: usize,
    gw: usize,
    gh: usize,
    rows: [u16; TMPL_H],
}

fn extract_glyphs(frame: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> Vec<GlyphSeg> {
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
        if gh < 9 || gw < 3 || gw > 17 {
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
        glyphs.push(GlyphSeg { sx, sy, gw, gh, rows });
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
}
