//! Pure-Rust structural command-card strip detection and HSV banner color classification.
//! Ported from `fgo/detect/cardstrip.py`.

use image::RgbImage;

pub const CARD_PITCH: usize = 257;
pub const CARD_SLOTS: usize = 5;

const CARD_BANNER_X0: u32 = 55;
const CARD_BANNER_Y1: u32 = 520;
const CARD_BANNER_Y2: u32 = 592;
const CARD_BANNER_W: u32 = 150;

const GRID_BAND_Y1: usize = 330;
const GRID_BAND_Y2: usize = 610;
const EDGE_STEP: f32 = 20.0;
const EDGE_PERSIST: f32 = 0.5;
const MIN_CARDS: usize = 3;

const GLYPH_S_MIN: u8 = 165;
const GLYPH_V_MIN: u8 = 45;
const GLYPH_MIN_PIX: usize = 40;
const COLOR_SHARE_MIN: f64 = 0.55;
const COLOR_SHARE_RATIO: f64 = 1.4;

#[derive(Debug, Clone)]
pub struct CardStripDiag {
    pub has_strip: bool,
    pub dense_slots: usize,
    pub back_cyan_frac: f64,
    pub colors: [i32; 5],
}

/// Convert RGB (0..255) to OpenCV-scale HSV (H in 0..179, S in 0..255, V in 0..255).
#[inline]
fn rgb_to_cv_hsv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let rf = r as f32;
    let gf = g as f32;
    let bf = b as f32;
    let max_v = rf.max(gf).max(bf);
    let min_v = rf.min(gf).min(bf);
    let delta = max_v - min_v;

    let v = max_v.round().clamp(0.0, 255.0) as u8;
    let s = if max_v > 0.0 {
        ((delta / max_v) * 255.0).round().clamp(0.0, 255.0) as u8
    } else {
        0
    };
    let h_deg = if delta <= 1e-6 {
        0.0
    } else if (max_v - rf).abs() <= 1e-6 {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max_v - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    let h_cv = ((h_deg / 2.0).round() as i32).rem_euclid(180) as u8;
    (h_cv, s, v)
}

/// Structural check: true when >= 3 consecutive 257px-pitch command-card vertical borders exist.
pub fn has_card_strip(frame: &RgbImage) -> bool {
    let (w, h) = frame.dimensions();
    if w != 1280 || h != 720 {
        return false;
    }
    let w = w as usize;
    let band_h = GRID_BAND_Y2 - GRID_BAND_Y1;
    let cols = w - 2;
    let raw = frame.as_raw();
    let stride = w * 3;

    let mut persist = vec![0.0_f32; cols];
    for y in GRID_BAND_Y1..GRID_BAND_Y2 {
        let row_off = y * stride;
        for x in 0..cols {
            let l = row_off + x * 3;
            let r = row_off + (x + 2) * 3;
            let gl = 0.299 * raw[l] as f32 + 0.587 * raw[l + 1] as f32 + 0.114 * raw[l + 2] as f32;
            let gr = 0.299 * raw[r] as f32 + 0.587 * raw[r + 1] as f32 + 0.114 * raw[r + 2] as f32;
            if (gr - gl).abs() > EDGE_STEP {
                persist[x] += 1.0;
            }
        }
    }
    let inv_h = 1.0 / (band_h as f32);
    for v in &mut persist {
        *v *= inv_h;
    }

    // 3-tap max to tolerate +/-1 px pitch rounding.
    let mut dilated = vec![0.0_f32; cols];
    for x in 0..cols {
        let a = if x > 0 { persist[x - 1] } else { persist[x] };
        let b = persist[x];
        let c = if x + 1 < cols { persist[x + 1] } else { persist[x] };
        dilated[x] = a.max(b).max(c);
    }

    let span = CARD_PITCH * (CARD_SLOTS - 1);
    for phase in 0..CARD_PITCH {
        if phase + span >= cols {
            break;
        }
        let mut run = 0usize;
        while run < CARD_SLOTS && dilated[phase + CARD_PITCH * run] >= EDGE_PERSIST {
            run += 1;
        }
        if run >= MIN_CARDS {
            return true;
        }
    }
    false
}

/// Banner color of card `slot` (0..5): 0 Arts (blue), 1 Quick (green), 2 Buster (red), -1 unknown.
pub fn card_color(frame: &RgbImage, slot: usize) -> i32 {
    card_color_with_count(frame, slot).0
}

fn card_color_with_count(frame: &RgbImage, slot: usize) -> (i32, usize) {
    let (w, h) = frame.dimensions();
    if w != 1280 || h != 720 || slot >= CARD_SLOTS {
        return (-1, 0);
    }
    let x1 = CARD_BANNER_X0 + (CARD_PITCH * slot) as u32;
    let x2 = (x1 + CARD_BANNER_W).min(w);
    let y1 = CARD_BANNER_Y1;
    let y2 = CARD_BANNER_Y2.min(h);

    let mut total = 0usize;
    let mut counts = [0usize; 3]; // 0=Arts, 1=Quick, 2=Buster
    for y in y1..y2 {
        for x in x1..x2 {
            let p = frame.get_pixel(x, y);
            let (hv, sv, vv) = rgb_to_cv_hsv(p[0], p[1], p[2]);
            if sv < GLYPH_S_MIN || vv < GLYPH_V_MIN {
                continue;
            }
            total += 1;
            if (88..=140).contains(&hv) {
                counts[0] += 1;
            } else if (30..=85).contains(&hv) {
                counts[1] += 1;
            } else if hv <= 13 || hv >= 166 {
                // Keep crimson Buster red (`H <= 13` / `>= 166`) and reject warm orange/gold
                // card backs (`H ≈ 15..22`) seen during the card-flip animation.
                counts[2] += 1;
            }
        }
    }
    if total < GLYPH_MIN_PIX {
        return (-1, total);
    }
    let mut ranked: [(usize, f64); 3] = [
        (0, counts[0] as f64 / total as f64),
        (1, counts[1] as f64 / total as f64),
        (2, counts[2] as f64 / total as f64),
    ];
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (best_idx, best_share) = ranked[0];
    let runner_up = ranked[1].1;
    if best_share < COLOR_SHARE_MIN {
        return (-1, total);
    }
    if runner_up > 0.0 && best_share < COLOR_SHARE_RATIO * runner_up {
        return (-1, total);
    }
    (best_idx as i32, counts[best_idx])
}

/// Fraction of bright cyan/blue pixels in the bottom-right `◀ 返回` pill (`(1070..1235, 632..684)`),
/// which replaces the `ATTACK` button on `BATTLE_COMMAND`.
fn bottom_right_back_cyan_frac(frame: &RgbImage) -> f64 {
    let (w, h) = frame.dimensions();
    if w != 1280 || h != 720 {
        return 0.0;
    }
    let mut hits = 0usize;
    let mut total = 0usize;
    for y in 632..684u32 {
        for x in 1070..1235u32 {
            let p = frame.get_pixel(x, y);
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            if b > 155 && g > 100 && r < 110 && (b - r) > 65 {
                hits += 1;
            }
            total += 1;
        }
    }
    if total == 0 {
        0.0
    } else {
        hits as f64 / total as f64
    }
}

/// Full diagnostic snapshot for `BATTLE_COMMAND` detection (used in logs when diagnosing `UNKNOWN`).
pub fn diagnose_command_cards(frame: &RgbImage) -> CardStripDiag {
    let has_strip = has_card_strip(frame);
    let mut colors = [-1; 5];
    let mut dense_slots = 0usize;
    for slot in 0..CARD_SLOTS {
        let (col, cnt) = card_color_with_count(frame, slot);
        colors[slot] = col;
        if col >= 0 && cnt >= 300 {
            dense_slots += 1;
        }
    }
    let back_cyan_frac = bottom_right_back_cyan_frac(frame);
    CardStripDiag {
        has_strip,
        dense_slots,
        back_cyan_frac,
        colors,
    }
}

/// Real-pixel `BATTLE_COMMAND` graphic fact detector (positive signals only — zero cross-screen
/// background RGB veto). Requires the bottom-right cyan `◀ 返回` pill (`back_cyan_frac >= 0.08`)
/// paired with either structural vertical card borders (`has_card_strip`) OR >= 3 dense colored
/// card banners. Cross-screen menu disambiguation (e.g. Support list in `Init`) is enforced
/// semantically at the FSM / OCR layer (`has_top_left_menu_button` + `SCREEN_PRIORITY`).
pub fn has_command_cards(frame: &RgbImage) -> bool {
    let diag = diagnose_command_cards(frame);
    diag.back_cyan_frac >= 0.08 && (diag.has_strip || diag.dense_slots >= 3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn pure_primaries_classify_arts_quick_buster() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let patches = [
            (0usize, Rgb([20, 80, 240])),  // blue -> Arts (0)
            (1usize, Rgb([20, 220, 40])),  // green -> Quick (1)
            (2usize, Rgb([240, 30, 20])),  // red -> Buster (2)
        ];
        for (slot, rgb) in patches {
            let x0 = CARD_BANNER_X0 + (CARD_PITCH * slot) as u32;
            for y in CARD_BANNER_Y1..CARD_BANNER_Y2 {
                for x in x0..(x0 + 60) {
                    frame.put_pixel(x, y, rgb);
                }
            }
        }
        assert_eq!(card_color(&frame, 0), 0);
        assert_eq!(card_color(&frame, 1), 1);
        assert_eq!(card_color(&frame, 2), 2);
        assert_eq!(card_color(&frame, 3), -1);
    }

    #[test]
    fn warm_gold_card_back_is_not_misclassified_as_buster() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let x0 = CARD_BANNER_X0;
        // Warm orange/gold card back (~H=18 in OpenCV HSV) during flip animation.
        for y in CARD_BANNER_Y1..CARD_BANNER_Y2 {
            for x in x0..(x0 + 80) {
                frame.put_pixel(x, y, Rgb([225, 145, 28]));
            }
        }
        assert_eq!(card_color(&frame, 0), -1);
    }

    #[test]
    fn command_cards_detected_by_dense_banners_and_back_pill() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for slot in 0..5usize {
            let rgb = if slot < 2 {
                Rgb([20, 80, 240])
            } else {
                Rgb([240, 30, 20])
            };
            let x0 = CARD_BANNER_X0 + (CARD_PITCH * slot) as u32;
            for y in CARD_BANNER_Y1..CARD_BANNER_Y2 {
                for x in x0..(x0 + 60) {
                    frame.put_pixel(x, y, rgb);
                }
            }
        }
        for y in 640..675u32 {
            for x in 1080..1210u32 {
                frame.put_pixel(x, y, Rgb([40, 180, 245]));
            }
        }
        assert!(has_command_cards(&frame));
    }

    #[test]
    fn support_like_vertical_stripes_without_back_pill_are_not_command_cards() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([20, 20, 20]));
        for slot in 0..5usize {
            let x = (100 + CARD_PITCH * slot) as u32;
            for y in 330..610u32 {
                frame.put_pixel(x, y, Rgb([220, 220, 220]));
            }
        }
        assert!(has_card_strip(&frame));
        assert!(!has_command_cards(&frame));
    }

    #[test]
    fn snowy_top_left_command_cards_are_not_vetoed() {
        // Synthetic bright snowy/white top-left (like Lostbelt No.1 Minotaur battle) with valid
        // command banners and bottom-right cyan 返回 pill must still pass `has_command_cards`.
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([15, 15, 20]));
        for y in 0..100u32 {
            for x in 0..220u32 {
                frame.put_pixel(x, y, Rgb([225, 228, 232]));
            }
        }
        for slot in 0..5usize {
            let rgb = if slot % 2 == 0 {
                Rgb([20, 80, 240])
            } else {
                Rgb([240, 30, 20])
            };
            let x0 = CARD_BANNER_X0 + (CARD_PITCH * slot) as u32;
            for y in CARD_BANNER_Y1..CARD_BANNER_Y2 {
                for x in x0..(x0 + 60) {
                    frame.put_pixel(x, y, rgb);
                }
            }
        }
        for y in 640..675u32 {
            for x in 1080..1210u32 {
                frame.put_pixel(x, y, Rgb([40, 180, 245]));
            }
        }
        assert!(has_command_cards(&frame));

        // Real Lostbelt No.1 regression bundle (T529..T978 Minotaur BattleCommand).
        let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796484661_unknown/frame.png");
        if sample.is_file() {
            let im = image::open(&sample).expect("open 1796484661_unknown/frame.png").to_rgb8();
            let diag = diagnose_command_cards(&im);
            assert!(
                has_command_cards(&im),
                "real Lostbelt 1 snow BattleCommand frame must match: {diag:?}"
            );
        }
    }
}
