//! Battle-screen vision getters (skills, NP readiness, card colors/groups/seals/resist/crit, enemy NP).

use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::cardstrip;
use crate::template::{Rect, Template, match_template};
use crate::Detect;

const SELECT_THRESHOLD: f64 = 0.2;
const STILL_THRESHOLD: f64 = 0.2;
const CHARASEALED_THRESHOLD: f64 = 0.3;
const CARDSEALED_THRESHOLD: f64 = 0.14;
const HOUGU_SEAL_THRESHOLD: f64 = 0.25;
const CRITICAL_THRESHOLD: f64 = 0.06;
const ENEMY_CHARGE_THRESHOLD: f64 = 0.10;
const CARD_GROUP_MERGE_THRESHOLD: f64 = 0.085;

/// Flattened `27×16×3` RGB portrait feature vector shared between field servant portraits
/// (`BattleSkill`) and command-card portraits (`BattleCommand`).
pub const CARD_PORTRAIT_DIM: usize = 27 * 16 * 3;

/// Logical 1280×720 center coordinates of the 9 servant skill icons (`[servant][skill]`).
pub const SKILL_ICON_CENTERS: [[(u32, u32); 3]; 3] = [
    [(73, 573), (163, 573), (257, 573)],
    [(388, 573), (483, 573), (574, 573)],
    [(704, 573), (801, 573), (891, 573)],
];

const CARD_COLORS: [&str; 3] = ["arts", "quick", "buster"];
const CARD_SEALS: [&str; 3] = ["cardsealedarts", "cardsealedquick", "cardsealedbuster"];
const HOUGU_SEALS: [&str; 2] = ["hougusealed", "charasealed"];
const CRITICAL_NAMES: [&str; 10] = [
    "critical1",
    "critical2",
    "critical3",
    "critical4",
    "critical5",
    "critical6",
    "critical7",
    "critical8",
    "critical9",
    "critical0",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BattleHudSnapshot {
    pub stage: i32,
    pub stage_total: i32,
    pub enemy_hp: [i32; 3],
    pub enemy_np: [(i32, i32); 3],
    pub servant_np: [i32; 3],
    pub field_servants: [i32; 3],
    pub card_colors: [i32; 5],
    pub card_groups: [usize; 5],
    pub hougu_ready: [bool; 3],
    pub skills_ready: [[bool; 3]; 3],
    #[serde(default)]
    pub skill_cooldowns: [[u8; 3]; 3],
    pub card_sealed: [bool; 5],
    pub card_resist: [i32; 8],
    pub card_crit: [i32; 5],
}

impl Default for BattleHudSnapshot {
    fn default() -> Self {
        Self {
            stage: 1,
            stage_total: 1,
            enemy_hp: [-1; 3],
            enemy_np: [(0, 0); 3],
            servant_np: [-1; 3],
            field_servants: [0; 3],
            card_colors: [-1; 5],
            card_groups: [0, 1, 2, 0, 1],
            hougu_ready: [false; 3],
            skills_ready: [[false; 3]; 3],
            skill_cooldowns: [[0; 3]; 3],
            card_sealed: [false; 5],
            card_resist: [0; 8],
            card_crit: [0; 5],
        }
    }
}

impl Detect {
    pub fn is_skill_ready(&self, frame: &RgbImage, servant: usize, skill: usize) -> bool {
        if !has_unlocked_skill_icon(frame, servant, skill) {
            return false;
        }
        let Some(tmpl) = self.template("still") else {
            return true;
        };
        let cx = SKILL_ICON_CENTERS[servant][skill].0;
        let x1 = cx.saturating_sub(38);
        let rect = Rect::new(x1, 598, x1 + 22, 618);
        !match_template(frame, tmpl, rect, STILL_THRESHOLD).found()
    }

    /// Check whether NP card slot `pos` (`0..=2`) on the `BATTLE_COMMAND` screen shows a
    /// `宝具封印` or `无法行动` overlay inside the NP card banner crop (`y = 165..290`).
    /// Must ONLY be called on `BATTLE_COMMAND` frames (NP cards do not exist on `BATTLE_SKILL`).
    pub fn is_hougu_sealed(&self, frame: &RgbImage, pos: usize) -> bool {
        if pos >= 3 {
            return true;
        }
        let seal_x1 = 315 + (225 * pos) as u32;
        let seal_rect = Rect::new(seal_x1, 165, seal_x1 + 235, 290);
        HOUGU_SEALS.iter().any(|&name| {
            self.template(name)
                .is_some_and(|t| match_template(frame, t, seal_rect, HOUGU_SEAL_THRESHOLD).found())
        })
    }

    /// Pixel-level NP gauge readiness on unobstructed `BATTLE_SKILL` frames.
    /// Inspects the RIGHT end of each servant's NP bar (`x: 245..262`, `y: 678..684`),
    /// without checking `is_hougu_sealed` (NP cards are not on screen until `BATTLE_COMMAND`).
    pub fn is_hougu_ready(&self, frame: &RgbImage) -> [bool; 3] {
        let mut ready = [false; 3];
        let (fw, fh) = frame.dimensions();
        for i in 0..3 {
            let bx1 = (245 + 319 * i as u32).min(fw);
            let bx2 = (262 + 319 * i as u32).min(fw);
            let by1 = 678u32.min(fh);
            let by2 = 684u32.min(fh);
            let mut sum = 0.0_f64;
            let mut cnt = 0usize;
            for y in by1..by2 {
                for x in bx1..bx2 {
                    let p = frame.get_pixel(x, y);
                    sum += (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
                    cnt += 1;
                }
            }
            ready[i] = cnt > 0 && (sum / cnt as f64) > 110.0;
        }
        ready
    }

    pub fn get_card_color(&self, frame: &RgbImage) -> [i32; 5] {
        let mut colors = [-1; 5];
        for i in 0..5 {
            let mut v = cardstrip::card_color(frame, i);
            if v == -1 {
                let x1 = 80 + (257 * i) as u32;
                let rect = Rect::new(x1, 537, x1 + 51, 581);
                if let Some(idx) = self.select_named(frame, &CARD_COLORS, rect, SELECT_THRESHOLD) {
                    v = idx as i32;
                }
            }
            colors[i] = v;
        }
        colors
    }

    /// Zero-config command-card owner clustering (returns cluster IDs `0..=2` for each of the 5 cards).
    ///
    /// Detect which frontline slot (`0..=2`) carries the `+ 助战` / `SUPPORT` badge on
    /// `BattleSkill` (`friend_mark.png` red cross at `x = 187 + 318*pos .. 225 + 318*pos`,
    /// `y = 394..412`, verified on real FGO CN `10_attack.png` with white-pill surround check).
    pub fn detect_support_field_slot(&self, frame: &RgbImage) -> Option<usize> {
        let (fw, fh) = frame.dimensions();
        if fw < 1000 || fh < 450 {
            return None;
        }
        let tmpl = self.bank.get("friend_mark");
        let mut best: Option<(usize, f64)> = None;
        for pos in 0..3usize {
            let x1 = (182 + 318 * pos) as u32;
            let x2 = (232 + 318 * pos) as u32;
            let pill_white = white_pill_ratio(frame, x1.saturating_sub(6), 386, (300 + 318 * pos) as u32, 420);
            if pill_white < 0.28 {
                continue;
            }
            if let Some(t) = tmpl {
                let hit = match_template(frame, t, Rect::new(x1, 388, x2, 420), 0.35);
                if hit.found() && best.is_none_or(|(_, s)| hit.score < s) {
                    best = Some((pos, hit.score));
                }
            } else if has_red_cross_on_white(frame, x1, 388, x2, 420)
                && best.is_none_or(|(_, s)| pill_white > 1.0 - s)
            {
                best = Some((pos, 1.0 - pill_white));
            }
        }
        best.map(|(p, _)| p)
    }

    /// Detect which of the 5 command cards (`0..=4`) display the `+ 助战` / `SUPPORT` pill
    /// on `BattleCommand` using `friend_mark.png` gated by white-pill surround brightness.
    pub fn detect_support_command_cards(&self, frame: &RgbImage) -> [bool; 5] {
        let mut out = [false; 5];
        let (fw, fh) = frame.dimensions();
        if fw < 1260 || fh < 520 {
            return out;
        }
        let tmpl = self.bank.get("friend_mark");
        for (i, slot_out) in out.iter_mut().enumerate() {
            let rx1 = (105 + 257 * i) as u32;
            let rx2 = (232 + 257 * i).min(fw as usize) as u32;
            let ry1 = 385u32;
            let ry2 = 495u32;
            if let Some(t) = tmpl {
                let hit = match_template(frame, t, Rect::new(rx1, ry1, rx2, ry2), 0.25);
                if hit.found() {
                    if let Some((hx, hy)) = hit.center {
                        let cx = hx.max(0) as u32;
                        let cy = hy.max(0) as u32;
                        let wx1 = cx.saturating_sub(14);
                        let wx2 = (cx + 46).min(fw);
                        let wy1 = cy.saturating_sub(10);
                        let wy2 = (cy + 12).min(fh);
                        if white_pill_ratio(frame, wx1, wy1, wx2, wy2) >= 0.30 {
                            *slot_out = true;
                        }
                    }
                }
            } else if has_red_cross_on_white(frame, rx1, ry1, rx2, ry2) {
                *slot_out = true;
            }
        }
        out
    }

    /// Crops the portrait region `(76 + 257*i, 431, 184 + 257*i, 498)` of each card, downsamples
    /// to `27×16` RGB, and merges cards whose normalized squared difference is below threshold
    /// (and guarantees at most 3 distinct clusters since FGO has at most 3 field servants).
    pub fn get_card_groups(&self, frame: &RgbImage) -> [usize; 5] {
        cluster_card_portraits(frame)
    }

    /// Read enemy NP charge pips `(filled, total)` for enemy slot `pos` (`0..=2`).
    pub fn get_enemy_np(&self, frame: &RgbImage, pos: usize) -> (i32, i32) {
        if pos >= 3 {
            return (0, 0);
        }
        let x1 = 160 + (250 * pos) as u32;
        let rect = Rect::new(x1, 67, x1 + 90, 88);
        let filled = self
            .template("charge2")
            .map_or(0, |t| count_pip_matches(frame, t, rect, ENEMY_CHARGE_THRESHOLD))
            + self
                .template("charge1")
                .map_or(0, |t| count_pip_matches(frame, t, rect, ENEMY_CHARGE_THRESHOLD));
        let empty = self
            .template("charge0")
            .map_or(0, |t| count_pip_matches(frame, t, rect, ENEMY_CHARGE_THRESHOLD));
        let total = filled + empty;
        (filled, total)
    }

    /// Detect remaining enemy Break Bar gems beneath enemy `pos` (`0..=2`)'s HP bar.
    ///
    /// FGO places up to 3 contiguous Break Bar gems along `y = 57..65` at 17px horizontal pitch
    /// starting at `x = 82 + 250 * pos` (verified on LB1 Ivan 2/1/0-bar frames: `pos=1` gems sit
    /// at `x = 332..342`, `349..359`, `366..376`). Gems can be purple, blue, red/orange, gold,
    /// or green and ALWAYS fill strictly left-to-right, so stopping on the first dark/empty slot
    /// eliminates false positives from lightning/snowstorm effects.
    pub fn get_enemy_break_bars(&self, frame: &RgbImage, pos: usize) -> u8 {
        if pos >= 3 {
            return 0;
        }
        let (fw, fh) = frame.dimensions();
        let y1 = 57u32.min(fh);
        let y2 = 65u32.min(fh);
        if y2 <= y1 {
            return 0;
        }

        // In FGO, only the final HP bar (0 break bars remaining) is crimson red;
        // bars with remaining Break gems are green, blue, yellow, or orange.
        let hp_x1 = (88 + 250 * pos as u32).min(fw);
        let hp_x2 = (220 + 250 * pos as u32).min(fw);
        if hp_x2 > hp_x1 && fh >= 53 {
            let mut red_hp_px = 0u32;
            let mut non_red_hp_px = 0u32;
            for y in 48..52u32 {
                for x in hp_x1..hp_x2 {
                    let p = frame.get_pixel(x, y);
                    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
                    if r >= 170 && g <= 65 && b <= 65 && (r - g) >= 110 {
                        red_hp_px += 1;
                    } else if (g >= 150 && r <= 120) || (b >= 160 && r <= 100) || (r >= 190 && g >= 135 && b <= 80) {
                        non_red_hp_px += 1;
                    }
                }
            }
            if red_hp_px >= 24 && non_red_hp_px < 12 {
                return 0;
            }
        }

        let is_gem_pixel = |r: i32, g: i32, b: i32| -> bool {
            let purple_gem = r >= 115 && b >= 145 && g <= 70 && (b - g) >= 90 && (r - g) >= 55;
            let blue_gem = b >= 170 && r <= 75 && g <= 155 && (b - r) >= 120 && (b - g) >= 50;
            let warm_gem = (r >= 170 && b <= 95 && (r - g) >= 55 && (r - b) >= 85)
                || (r >= 200 && g >= 165 && b <= 65);
            let green_gem = g >= 155 && r <= 80 && b <= 95 && (g - r) >= 85 && (g - b) >= 65;
            purple_gem || blue_gem || warm_gem || green_gem
        };

        let mut bars = 0u8;
        for gem_idx in 0..3u32 {
            let x1 = (82 + 250 * pos as u32 + 17 * gem_idx).min(fw);
            let x2 = (x1 + 10).min(fw);
            if x2 <= x1 {
                break;
            }
            let mut gem_px = 0u32;
            for y in y1..y2 {
                for x in x1..x2 {
                    let p = frame.get_pixel(x, y);
                    if is_gem_pixel(p[0] as i32, p[1] as i32, p[2] as i32) {
                        gem_px += 1;
                    }
                }
            }
            if gem_px < 16 {
                break;
            }
            // Verify the inter-gem gap (`x1+11..x1+16`) is dark/bordered rather than a
            // continuous bright colored background (blue sky, green grass, warm wall).
            let gx1 = (x1 + 11).min(fw);
            let gx2 = (x1 + 16).min(fw);
            if gx2 > gx1 {
                let mut gap_px = 0u32;
                for y in y1..y2 {
                    for x in gx1..gx2 {
                        let p = frame.get_pixel(x, y);
                        if is_gem_pixel(p[0] as i32, p[1] as i32, p[2] as i32) {
                            gap_px += 1;
                        }
                    }
                }
                if gap_px * 3 >= gem_px {
                    break;
                }
            }
            bars = bars.saturating_add(1);
        }
        bars
    }

    pub fn is_card_sealed(&self, frame: &RgbImage) -> [bool; 5] {
        let mut sealed = [false; 5];
        for i in 0..5 {
            let cx1 = 76 + (257 * i) as u32;
            let chara_rect = Rect::new(cx1, 479, cx1 + 149, 533);
            if self
                .template("charasealed")
                .is_some_and(|t| match_template(frame, t, chara_rect, CHARASEALED_THRESHOLD).found())
            {
                sealed[i] = true;
                continue;
            }
            let mx1 = 44 + (257 * i) as u32;
            let mark_rect = Rect::new(mx1, 492, mx1 + 24, 528);
            sealed[i] = CARD_SEALS.iter().any(|&name| {
                self.template(name)
                    .is_some_and(|t| match_template(frame, t, mark_rect, CARDSEALED_THRESHOLD).found())
            });
        }
        sealed
    }

    pub fn get_card_resist(&self, frame: &RgbImage) -> [i32; 8] {
        let mut resist = [0; 8];
        for i in 0..8 {
            let rect = if i < 5 {
                let x1 = 180 + (257 * i) as u32;
                Rect::new(x1, 318, x1 + 46, 417)
            } else {
                let x1 = (232 * i as i32 - 695).max(0) as u32;
                Rect::new(x1, 54, x1 + 46, 117)
            };
            if let Some(idx) = self.select_named(frame, &["weak", "resist"], rect, SELECT_THRESHOLD) {
                resist[i] = if idx == 0 { 1 } else { 2 };
            }
        }
        resist
    }

    pub fn get_card_critical_rate(&self, frame: &RgbImage) -> [i32; 5] {
        let mut rates = [0; 5];
        for i in 0..5 {
            let x1 = 76 + (257 * i) as u32;
            let rect = Rect::new(x1, 350, x1 + 37, 405);
            if let Some(idx) = self.select_named(frame, &CRITICAL_NAMES, rect, CRITICAL_THRESHOLD) {
                rates[i] = (idx + 1) as i32;
            }
        }
        rates
    }

    pub fn battle_hud_snapshot(&self, frame: &RgbImage) -> BattleHudSnapshot {
        let mut skills_ready = [[false; 3]; 3];
        for s in 0..3 {
            for j in 0..3 {
                skills_ready[s][j] = self.is_skill_ready(frame, s, j);
            }
        }
        BattleHudSnapshot {
            stage: 1,
            stage_total: 1,
            enemy_hp: [-1; 3],
            enemy_np: [
                self.get_enemy_np(frame, 0),
                self.get_enemy_np(frame, 1),
                self.get_enemy_np(frame, 2),
            ],
            servant_np: [-1; 3],
            field_servants: [0; 3],
            card_colors: self.get_card_color(frame),
            card_groups: self.get_card_groups(frame),
            hougu_ready: self.is_hougu_ready(frame),
            skills_ready,
            skill_cooldowns: [[0; 3]; 3],
            card_sealed: self.is_card_sealed(frame),
            card_resist: self.get_card_resist(frame),
            card_crit: self.get_card_critical_rate(frame),
        }
    }

    fn select_named(
        &self,
        frame: &RgbImage,
        names: &[&str],
        rect: Rect,
        threshold: f64,
    ) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (idx, &name) in names.iter().enumerate() {
            let Some(tmpl) = self.template(name) else {
                continue;
            };
            let hit = match_template(frame, tmpl, rect, threshold);
            if hit.score < threshold && best.is_none_or(|(_, s)| hit.score < s) {
                best = Some((idx, hit.score));
            }
        }
        best.map(|(idx, _)| idx)
    }
}

/// Capture downsampled `27×16` RGB portrait features for each of the 3 field servant slots
/// on a `BattleSkill` frame (`rect = (120 + 318*pos, 421, 207 + 318*pos, 490)`).
pub fn capture_field_servant_portraits(frame: &RgbImage) -> [Option<[f64; CARD_PORTRAIT_DIM]>; 3] {
    let (fw, fh) = frame.dimensions();
    if fw < 900 || fh < 500 {
        return [None, None, None];
    }
    let mut out = [None, None, None];
    for pos in 0..3 {
        let x0 = 120 + 318 * pos;
        let y0 = 421;
        let w = 87;
        let h = 69;
        if x0 + w > fw as usize || y0 + h > fh as usize {
            continue;
        }
        let patch = downsample_rect_27x16(frame, x0, y0, w, h);
        let energy: f64 = patch.iter().map(|&v| v * v).sum();
        if energy > 1e-6 {
            out[pos] = Some(patch);
        }
    }
    out
}

fn downsample_rect_27x16(
    frame: &RgbImage,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
) -> [f64; CARD_PORTRAIT_DIM] {
    const DW: usize = 27;
    const DH: usize = 16;
    let fw = frame.width() as usize;
    let raw = frame.as_raw();
    let stride = fw * 3;
    let mut patch = [0.0_f64; CARD_PORTRAIT_DIM];
    let mut idx = 0;
    for cy in 0..DH {
        let sy0 = y0 + (cy * h) / DH;
        let sy1 = (y0 + ((cy + 1) * h) / DH).max(sy0 + 1);
        for cx in 0..DW {
            let sx0 = x0 + (cx * w) / DW;
            let sx1 = (x0 + ((cx + 1) * w) / DW).max(sx0 + 1);
            let mut sr = 0u32;
            let mut sg = 0u32;
            let mut sb = 0u32;
            let mut cnt = 0u32;
            for y in sy0..sy1 {
                let row = y * stride;
                for x in sx0..sx1 {
                    let off = row + x * 3;
                    sr += raw[off] as u32;
                    sg += raw[off + 1] as u32;
                    sb += raw[off + 2] as u32;
                    cnt += 1;
                }
            }
            let denom = cnt.max(1) as f64;
            patch[idx] = sr as f64 / denom;
            patch[idx + 1] = sg as f64 / denom;
            patch[idx + 2] = sb as f64 / denom;
            idx += 3;
        }
    }
    patch
}

fn patch_norm_sq_dist(a: &[f64; CARD_PORTRAIT_DIM], b: &[f64; CARD_PORTRAIT_DIM]) -> f64 {
    let mut diff_sq = 0.0_f64;
    let mut na = 0.0_f64;
    let mut nb = 0.0_f64;
    for k in 0..CARD_PORTRAIT_DIM {
        let d = a[k] - b[k];
        diff_sq += d * d;
        na += a[k] * a[k];
        nb += b[k] * b[k];
    }
    let denom = (na * nb).sqrt();
    if denom > 1e-9 {
        (diff_sq / denom).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// Cluster the 5 command cards by visual similarity AND bind each cluster to its real
/// field servant slot (`0..=2`) using portrait features captured on `BattleSkill`.
/// Falls back to canonical left-to-right cluster IDs if `slot_portraits` are unavailable.
/// Returns `true` when `support_slot`'s portrait is visually similar to at least one other
/// occupied frontline slot's portrait (e.g. duplicate servant with identical ascension art).
pub fn has_similar_field_portraits(
    slot_portraits: &[Option<[f64; CARD_PORTRAIT_DIM]>; 3],
    support_slot: usize,
) -> bool {
    let Some(ref sup_p) = slot_portraits.get(support_slot).and_then(|p| *p) else {
        return false;
    };
    for (s, p) in slot_portraits.iter().enumerate() {
        if s == support_slot {
            continue;
        }
        if let Some(ref other) = p {
            if patch_norm_sq_dist(sup_p, other) < 0.16 {
                return true;
            }
        }
    }
    false
}

/// Bind each of the 5 command cards to its true frontline slot (`0..=2`), optionally enforcing
/// a hard partition between Support cards (`card_is_support[i] == true` -> `support_slot`)
/// and non-Support cards (`slot != support_slot`) so duplicate servants with identical
/// ascension art never merge into the same cluster or false-trigger Brave Chains.
pub fn match_card_groups_to_slots_with_support(
    frame: &RgbImage,
    slot_portraits: &[Option<[f64; CARD_PORTRAIT_DIM]>; 3],
    support_slot: Option<usize>,
    card_is_support: Option<[bool; 5]>,
) -> [usize; 5] {
    let (fw, fh) = frame.dimensions();
    if fw < 1212 || fh < 498 {
        return [0, 1, 2, 0, 1];
    }
    let valid_slots: Vec<usize> = (0..3).filter(|&s| slot_portraits[s].is_some()).collect();
    if valid_slots.len() < 2 {
        return cluster_card_portraits(frame);
    }

    let patches: [[f64; CARD_PORTRAIT_DIM]; 5] =
        std::array::from_fn(|i| downsample_rect_27x16(frame, 76 + 257 * i, 431, 108, 67));

    if let (Some(sup), Some(is_sup)) = (support_slot.filter(|&s| s < 3), card_is_support) {
        let non_sup_cards: Vec<usize> = (0..5).filter(|&i| !is_sup[i]).collect();
        let non_sup_slots: Vec<usize> = valid_slots.iter().copied().filter(|&s| s != sup).collect();
        let mut groups = [sup; 5];
        if non_sup_cards.is_empty() || non_sup_slots.is_empty() {
            return groups;
        }
        if non_sup_slots.len() == 1 {
            for c in non_sup_cards {
                groups[c] = non_sup_slots[0];
            }
            return groups;
        }
        assign_subset_cards_to_slots(&patches, &non_sup_cards, &non_sup_slots, slot_portraits, &mut groups);
        return groups;
    }

    let all_cards = [0usize, 1, 2, 3, 4];
    let mut groups = [0usize; 5];
    assign_subset_cards_to_slots(&patches, &all_cards, &valid_slots, slot_portraits, &mut groups);
    groups
}

/// Bind each of the 5 command cards to its true frontline slot (`0..=2`) by clustering
/// card portraits and finding the minimum-distance 1-to-1 assignment against the field
/// servant portraits captured on `BattleSkill`.
pub fn match_card_groups_to_slots(
    frame: &RgbImage,
    slot_portraits: &[Option<[f64; CARD_PORTRAIT_DIM]>; 3],
) -> [usize; 5] {
    match_card_groups_to_slots_with_support(frame, slot_portraits, None, None)
}

fn assign_subset_cards_to_slots(
    patches: &[[f64; CARD_PORTRAIT_DIM]; 5],
    cards: &[usize],
    slots: &[usize],
    slot_portraits: &[Option<[f64; CARD_PORTRAIT_DIM]>; 3],
    out_groups: &mut [usize; 5],
) {
    if cards.is_empty() || slots.is_empty() {
        return;
    }
    let mut clusters: Vec<Vec<usize>> = cards.iter().map(|&i| vec![i]).collect();
    loop {
        if clusters.len() <= 1 {
            break;
        }
        let mut best_pair = (0usize, 1usize);
        let mut best_d = f64::INFINITY;
        for a in 0..clusters.len() {
            for b in (a + 1)..clusters.len() {
                let mut max_d = 0.0_f64;
                for &i in &clusters[a] {
                    for &j in &clusters[b] {
                        let d = patch_norm_sq_dist(&patches[i], &patches[j]);
                        if d > max_d {
                            max_d = d;
                        }
                    }
                }
                if max_d < best_d {
                    best_d = max_d;
                    best_pair = (a, b);
                }
            }
        }
        if best_d < CARD_GROUP_MERGE_THRESHOLD || clusters.len() > slots.len().max(1) {
            let (a, b) = best_pair;
            let moved = clusters.remove(b);
            clusters[a].extend(moved);
        } else {
            break;
        }
    }

    let k = clusters.len();
    let mut cost = vec![[1.0_f64; 3]; k];
    for (ci, cl) in clusters.iter().enumerate() {
        let mut mean = [0.0_f64; CARD_PORTRAIT_DIM];
        let inv = 1.0 / (cl.len().max(1) as f64);
        for &card in cl {
            for d in 0..CARD_PORTRAIT_DIM {
                mean[d] += patches[card][d] * inv;
            }
        }
        for &slot in slots {
            if let Some(ref sp) = slot_portraits[slot] {
                cost[ci][slot] = patch_norm_sq_dist(&mean, sp);
            }
        }
    }

    let mut best_assign = vec![slots[0]; k];
    let mut best_cost = f64::INFINITY;
    match k {
        1 => {
            for &s0 in slots {
                if cost[0][s0] < best_cost {
                    best_cost = cost[0][s0];
                    best_assign[0] = s0;
                }
            }
        }
        2 => {
            for &s0 in slots {
                for &s1 in slots {
                    if s0 == s1 {
                        continue;
                    }
                    let c = cost[0][s0] + cost[1][s1];
                    if c < best_cost {
                        best_cost = c;
                        best_assign[0] = s0;
                        best_assign[1] = s1;
                    }
                }
            }
        }
        _ => {
            for &s0 in slots {
                for &s1 in slots {
                    if s1 == s0 {
                        continue;
                    }
                    for &s2 in slots {
                        if s2 == s0 || s2 == s1 {
                            continue;
                        }
                        let c = cost[0][s0] + cost[1][s1] + cost[2][s2];
                        if c < best_cost {
                            best_cost = c;
                            best_assign[0] = s0;
                            best_assign[1] = s1;
                            best_assign[2] = s2;
                        }
                    }
                }
            }
        }
    }

    for (ci, cl) in clusters.iter().enumerate() {
        let slot = best_assign[ci].min(2);
        for &card in cl {
            out_groups[card] = slot;
        }
    }
}

fn white_pill_ratio(frame: &RgbImage, x1: u32, y1: u32, x2: u32, y2: u32) -> f64 {
    let (fw, fh) = frame.dimensions();
    let x1 = x1.min(fw);
    let x2 = x2.min(fw);
    let y1 = y1.min(fh);
    let y2 = y2.min(fh);
    if x2 <= x1 || y2 <= y1 {
        return 0.0;
    }
    let mut white = 0u32;
    let mut total = 0u32;
    for y in y1..y2 {
        for x in x1..x2 {
            let p = frame.get_pixel(x, y).0;
            if p[0] >= 200 && p[1] >= 195 && p[2] >= 190 {
                white += 1;
            }
            total += 1;
        }
    }
    white as f64 / total.max(1) as f64
}

fn has_red_cross_on_white(frame: &RgbImage, x1: u32, y1: u32, x2: u32, y2: u32) -> bool {
    let (fw, fh) = frame.dimensions();
    let x1 = x1.min(fw);
    let x2 = x2.min(fw);
    let y1 = y1.min(fh);
    let y2 = y2.min(fh);
    if x2 <= x1 + 6 || y2 <= y1 + 6 {
        return false;
    }
    let mut red_px = 0u32;
    let mut white_px = 0u32;
    let mut total = 0u32;
    for y in y1..y2 {
        for x in x1..x2 {
            let p = frame.get_pixel(x, y).0;
            if p[0] >= 165 && p[1] <= 105 && p[2] <= 105 {
                red_px += 1;
            } else if p[0] >= 205 && p[1] >= 200 && p[2] >= 195 {
                white_px += 1;
            }
            total += 1;
        }
    }
    red_px >= 12 && (white_px as f64 / total.max(1) as f64) >= 0.25
}

/// Downsample each of the 5 command card portrait crops `(76 + 257*i, 431, 184 + 257*i, 498)`
/// to `27×16` RGB and cluster them into at most 3 servant groups (`0..=2`).
pub fn cluster_card_portraits(frame: &RgbImage) -> [usize; 5] {
    let (fw, fh) = frame.dimensions();
    if fw < 1212 || fh < 498 {
        return [0, 1, 2, 0, 1];
    }
    const DW: usize = 27;
    const DH: usize = 16;
    const STEP: usize = 4;
    let raw = frame.as_raw();
    let stride = (fw as usize) * 3;

    let mut patches: [[f64; DW * DH * 3]; 5] = [[0.0; DW * DH * 3]; 5];
    let mut sq_norms = [0.0_f64; 5];

    for i in 0..5 {
        let x0 = 76 + 257 * i;
        let y0 = 431;
        let mut idx = 0;
        let mut sq = 0.0_f64;
        for cy in 0..DH {
            for cx in 0..DW {
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                for dy in 0..STEP {
                    let row = (y0 + cy * STEP + dy) * stride + (x0 + cx * STEP) * 3;
                    for dx in 0..STEP {
                        let off = row + dx * 3;
                        sr += raw[off] as u32;
                        sg += raw[off + 1] as u32;
                        sb += raw[off + 2] as u32;
                    }
                }
                let r = sr as f64 / 16.0;
                let g = sg as f64 / 16.0;
                let b = sb as f64 / 16.0;
                patches[i][idx] = r;
                patches[i][idx + 1] = g;
                patches[i][idx + 2] = b;
                sq += r * r + g * g + b * b;
                idx += 3;
            }
        }
        sq_norms[i] = sq;
    }

    let mut dist = [[0.0_f64; 5]; 5];
    for i in 0..5 {
        for j in (i + 1)..5 {
            let mut diff_sq = 0.0_f64;
            for k in 0..(DW * DH * 3) {
                let d = patches[i][k] - patches[j][k];
                diff_sq += d * d;
            }
            let denom = (sq_norms[i] * sq_norms[j]).sqrt();
            let score = if denom > 1e-9 {
                (diff_sq / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            dist[i][j] = score;
            dist[j][i] = score;
        }
    }

    // Agglomerative complete-linkage clustering: merge closest clusters while
    // max pairwise distance < threshold OR cluster count > 3 (FGO max 3 field servants).
    let mut clusters: Vec<Vec<usize>> = (0..5).map(|i| vec![i]).collect();
    loop {
        if clusters.len() <= 1 {
            break;
        }
        let mut best_pair = (0usize, 1usize);
        let mut best_d = f64::INFINITY;
        for a in 0..clusters.len() {
            for b in (a + 1)..clusters.len() {
                let mut max_d = 0.0_f64;
                for &i in &clusters[a] {
                    for &j in &clusters[b] {
                        if dist[i][j] > max_d {
                            max_d = dist[i][j];
                        }
                    }
                }
                if max_d < best_d {
                    best_d = max_d;
                    best_pair = (a, b);
                }
            }
        }
        if best_d < CARD_GROUP_MERGE_THRESHOLD || clusters.len() > 3 {
            let (a, b) = best_pair;
            let moved = clusters.remove(b);
            clusters[a].extend(moved);
        } else {
            break;
        }
    }

    // Assign canonical IDs 0..=2 in left-to-right order of first appearance.
    let mut groups = [0usize; 5];
    let mut next_id = 0usize;
    let mut assigned = [false; 5];
    for card in 0..5 {
        if assigned[card] {
            continue;
        }
        if let Some(cl) = clusters.iter().find(|c| c.contains(&card)) {
            let gid = next_id.min(2);
            for &member in cl {
                groups[member] = gid;
                assigned[member] = true;
            }
            next_id += 1;
        }
    }
    groups
}

/// Capture a compact 44×44 RGB patch centered on skill icon `(servant, skill)` for
/// FGA-style before/after ready snapshot comparison.
pub fn capture_skill_patch(frame: &RgbImage, servant: usize, skill: usize) -> Option<Vec<u8>> {
    let (fw, fh) = frame.dimensions();
    if servant >= 3 || skill >= 3 || fw < 1280 || fh < 720 {
        return None;
    }
    let (cx, cy) = SKILL_ICON_CENTERS[servant][skill];
    let x0 = cx.saturating_sub(22);
    let y0 = cy.saturating_sub(22);
    let x1 = (x0 + 44).min(fw);
    let y1 = (y0 + 44).min(fh);
    if x1 - x0 != 44 || y1 - y0 != 44 {
        return None;
    }
    let mut patch = Vec::with_capacity(44 * 44 * 3);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = frame.get_pixel(x, y);
            patch.extend_from_slice(&p.0);
        }
    }
    Some(patch)
}

/// Normalized squared difference (`0.0` = identical, `1.0` = maximally different) between two
/// skill icon patches of equal length.
pub fn skill_patch_diff(a: &[u8], b: &[u8]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 1.0;
    }
    let mut diff_sq = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for (&va, &vb) in a.iter().zip(b.iter()) {
        let fa = va as f64;
        let fb = vb as f64;
        let d = fa - fb;
        diff_sq += d * d;
        norm_a += fa * fa;
        norm_b += fb * fb;
    }
    let denom = (norm_a * norm_b).sqrt();
    if denom > 1e-9 {
        (diff_sq / denom).clamp(0.0, 1.0)
    } else if diff_sq <= 1e-9 {
        0.0
    } else {
        1.0
    }
}

/// Returns `true` if the skill slot `(servant, skill)` displays an active, unlocked skill icon:
/// 1) FGO's crisp bright metallic top & left square frame borders, AND
/// 2) Interior icon luminance + color/contrast artwork (rejects flat bright flashes, empty
///    translucent locked slots, and heavily dimmed cooldown/sealed overlays).
fn has_unlocked_skill_icon(frame: &RgbImage, servant: usize, skill: usize) -> bool {
    let (fw, fh) = frame.dimensions();
    if servant >= 3 || skill >= 3 || fw < 1280 || fh < 720 {
        return true;
    }
    let (cx, cy) = SKILL_ICON_CENTERS[servant][skill];
    let x_lo = cx.saturating_sub(26);
    let x_hi = (cx + 27).min(fw);
    let mut best_top = 0usize;
    for y in cy.saturating_sub(32)..cy.saturating_sub(22).min(fh) {
        let mut cnt = 0usize;
        for x in x_lo..x_hi {
            let p = frame.get_pixel(x, y);
            if (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3 > 155 {
                cnt += 1;
            }
        }
        best_top = best_top.max(cnt);
    }
    if best_top < 38 {
        return false;
    }

    let y_lo = cy.saturating_sub(25);
    let y_hi = (cy + 26).min(fh);
    let mut best_left = 0usize;
    for x in cx.saturating_sub(32)..cx.saturating_sub(23).min(fw) {
        let mut cnt = 0usize;
        for y in y_lo..y_hi {
            let p = frame.get_pixel(x, y);
            if (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3 > 140 {
                cnt += 1;
            }
        }
        best_left = best_left.max(cnt);
    }
    if best_left < 18 {
        return false;
    }

    // Interior artwork check (44×44 core): active icons have real brightness and chromatic/tonal
    // contrast, whereas empty slots or flat bright flashes lack artwork texture.
    let ix0 = cx.saturating_sub(22);
    let ix1 = (cx + 22).min(fw);
    let iy0 = cy.saturating_sub(22);
    let iy1 = (cy + 22).min(fh);
    let mut n = 0.0_f64;
    let mut sum_l = 0.0_f64;
    let mut sum_l2 = 0.0_f64;
    let mut colorful = 0usize;
    for y in iy0..iy1 {
        for x in ix0..ix1 {
            let p = frame.get_pixel(x, y);
            let (r, g, b) = (p[0] as f64, p[1] as f64, p[2] as f64);
            let l = (r + g + b) / 3.0;
            sum_l += l;
            sum_l2 += l * l;
            let cmax = p[0].max(p[1]).max(p[2]);
            let cmin = p[0].min(p[1]).min(p[2]);
            if cmax - cmin >= 25 {
                colorful += 1;
            }
            n += 1.0;
        }
    }
    if n <= 0.0 {
        return false;
    }
    let mean_l = sum_l / n;
    let var_l = (sum_l2 / n - mean_l * mean_l).max(0.0);
    let luma_std = var_l.sqrt();
    let colorful_frac = (colorful as f64) / n;
    mean_l >= 55.0 && (colorful_frac >= 0.15 || luma_std >= 24.0)
}

/// Count non-overlapping horizontal occurrences of a small charge pip template inside `rect`.
fn count_pip_matches(frame: &RgbImage, tmpl: &Template, rect: Rect, threshold: f64) -> i32 {
    let (fw, fh) = frame.dimensions();
    let roi = rect.clamp(fw, fh);
    let rw = roi.x2 - roi.x1;
    let rh = roi.y2 - roi.y1;
    if rw < tmpl.width || rh < tmpl.height || tmpl.width == 0 || tmpl.height == 0 {
        return 0;
    }

    let step_x = (tmpl.width / 2).max(4);
    let mut candidates: Vec<(f64, i32)> = Vec::new();
    let mut x = roi.x1;
    while x + tmpl.width <= roi.x2 {
        let sub_x2 = (x + tmpl.width + step_x).min(roi.x2);
        let hit = match_template(frame, tmpl, Rect::new(x, roi.y1, sub_x2, roi.y2), threshold);
        if hit.found() {
            if let Some((cx, _)) = hit.center {
                candidates.push((hit.score, cx));
            }
        }
        x += step_x;
    }

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let min_sep = (tmpl.width as i32 / 2).max(5);
    let mut kept: Vec<i32> = Vec::new();
    for (_, cx) in candidates {
        if kept.iter().all(|&kx| (kx - cx).abs() >= min_sep) {
            kept.push(cx);
        }
    }
    kept.len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    use std::collections::HashMap;

    fn paint_card_portrait(frame: &mut RgbImage, idx: usize, rgb: [u8; 3]) {
        let x0 = (76 + 257 * idx) as u32;
        for y in 431..498 {
            for x in x0..(x0 + 108) {
                // Slight deterministic gradient so norms are non-zero and textured.
                let r = rgb[0].saturating_add(((x - x0) / 8) as u8);
                let g = rgb[1].saturating_add(((y - 431) / 8) as u8);
                frame.put_pixel(x, y, Rgb([r, g, rgb[2]]));
            }
        }
    }

    #[test]
    fn clusters_identical_cards_and_separates_distinct_servants() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        let ciel = [160, 60, 190];
        let ibuki = [50, 160, 230];
        let castoria = [230, 200, 90];

        // Same layout as live screenshot: [Ciel, Ibuki, Castoria, Ibuki, Ibuki]
        paint_card_portrait(&mut frame, 0, ciel);
        paint_card_portrait(&mut frame, 1, ibuki);
        paint_card_portrait(&mut frame, 2, castoria);
        paint_card_portrait(&mut frame, 3, ibuki);
        paint_card_portrait(&mut frame, 4, ibuki);

        let groups = cluster_card_portraits(&frame);
        assert_eq!(groups, [0, 1, 2, 1, 1]);
    }

    #[test]
    fn match_card_groups_binds_locked_slot2_and_mixed_hands_to_true_slots() {
        let ciel: [u8; 3] = [160, 60, 190];
        let castoria: [u8; 3] = [230, 200, 90];
        let olga: [u8; 3] = [50, 160, 230];

        // Paint field servant portraits at BattleSkill coordinates (120 + 318*pos, 421, 87x69).
        let mut skill_frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for (pos, rgb) in [(0usize, ciel), (1, castoria), (2, olga)] {
            let x0 = (120 + 318 * pos) as u32;
            for y in 421..490 {
                for x in x0..(x0 + 87) {
                    let r = rgb[0].saturating_add(((x - x0) / 8) as u8);
                    let g = rgb[1].saturating_add(((y - 421) / 8) as u8);
                    skill_frame.put_pixel(x, y, Rgb([r, g, rgb[2]]));
                }
            }
        }
        let slot_portraits = capture_field_servant_portraits(&skill_frame);

        // 1. All 5 cards locked to Slot 2 (Olga) must bind to [2, 2, 2, 2, 2], NOT [0, 0, 0, 0, 0]!
        let mut locked_frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for i in 0..5 {
            paint_card_portrait(&mut locked_frame, i, olga);
        }
        assert_eq!(
            match_card_groups_to_slots(&locked_frame, &slot_portraits),
            [2, 2, 2, 2, 2]
        );

        // 2. Mixed hand [Olga(2), Ciel(0), Olga(2), Castoria(1), Ciel(0)] must preserve true slots!
        let mut mixed_frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for (i, rgb) in [(0, olga), (1, ciel), (2, olga), (3, castoria), (4, ciel)] {
            paint_card_portrait(&mut mixed_frame, i, rgb);
        }
        assert_eq!(
            match_card_groups_to_slots(&mixed_frame, &slot_portraits),
            [2, 0, 2, 1, 0]
        );
    }

    #[test]
    fn counts_enemy_np_charge_pips() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([15, 15, 15]));
        let pip_w = 10u32;
        let pip_h = 10u32;
        let filled_rgb = [240u8, 80, 40].repeat((pip_w * pip_h) as usize);
        let empty_rgb = [70u8, 80, 95].repeat((pip_w * pip_h) as usize);

        // Paint 2 filled pips and 1 empty pip inside enemy 0's NP bar (x: 160..250, y: 67..88)
        for (k, color) in [(0u32, [240u8, 80, 40]), (1, [240, 80, 40]), (2, [70, 80, 95])] {
            let x0 = 165 + k * 18;
            for y in 72..(72 + pip_h) {
                for x in x0..(x0 + pip_w) {
                    frame.put_pixel(x, y, Rgb(color));
                }
            }
        }

        let mut bank = HashMap::new();
        bank.insert(
            "charge1".to_string(),
            Template::from_rgb("charge1", pip_w, pip_h, filled_rgb),
        );
        bank.insert(
            "charge0".to_string(),
            Template::from_rgb("charge0", pip_w, pip_h, empty_rgb),
        );
        let detect = Detect::from_bank(bank);
        assert_eq!(detect.get_enemy_np(&frame, 0), (2, 3));
    }

    #[test]
    fn detects_enemy_break_bar_gems() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([20, 25, 30]));
        let detect = Detect::from_bank(HashMap::new());
        assert_eq!(detect.get_enemy_break_bars(&frame, 0), 0);

        // Paint 2 bright red/orange break gems at real FGO CN gem coordinates beneath enemy 0's HP bar.
        for x0 in [83u32, 100u32] {
            for y in 58..64 {
                for x in x0..(x0 + 8) {
                    frame.put_pixel(x, y, Rgb([235, 65, 50]));
                }
            }
        }
        assert_eq!(detect.get_enemy_break_bars(&frame, 0), 2);

        // Continuous bright blue/warm background across both gem boxes and inter-gem gaps
        // (plus red final-bar HP) must NOT false-trigger bb=3.
        let mut bg_frame = RgbImage::from_pixel(1280, 720, Rgb([30, 110, 235]));
        for y in 48..52 {
            for x in 88..210 {
                bg_frame.put_pixel(x, y, Rgb([210, 35, 35]));
            }
        }
        assert_eq!(detect.get_enemy_break_bars(&bg_frame, 0), 0);
    }

    #[test]
    fn detects_all_unlocked_skills_on_real_10_attack_regardless_of_icon_color() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        let sample = root.join("artifacts/raw/10_attack.png");
        if !assets.is_dir() || !sample.is_file() {
            return;
        }
        let detect = Detect::from_dir(&assets);
        let frame = image::open(&sample).expect("open 10_attack.png").to_rgb8();
        let hud = detect.battle_hud_snapshot(&frame);
        assert_eq!(
            hud.skills_ready,
            [
                [true, true, true],
                [true, true, false], // Lv.60 Castoria S3 is locked
                [true, true, true],
            ]
        );
    }

    #[test]
    fn skill_patch_diff_detects_dimming_and_recovers_on_ready() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([20, 20, 20]));
        let (cx, cy) = SKILL_ICON_CENTERS[0][0];
        for y in (cy - 22)..(cy + 22) {
            for x in (cx - 22)..(cx + 22) {
                frame.put_pixel(x, y, Rgb([220, 180, 60]));
            }
        }
        let ready_patch = capture_skill_patch(&frame, 0, 0).unwrap();
        assert!(skill_patch_diff(&ready_patch, &ready_patch) < 1e-6);

        // Simulate 50% dark cooldown overlay + bright cooldown digit in the center.
        let mut dimmed = frame.clone();
        for y in (cy - 22)..(cy + 22) {
            for x in (cx - 22)..(cx + 22) {
                let p = frame.get_pixel(x, y);
                dimmed.put_pixel(x, y, Rgb([p[0] / 2, p[1] / 2, p[2] / 2]));
            }
        }
        for y in (cy - 8)..(cy + 8) {
            for x in (cx - 5)..(cx + 5) {
                dimmed.put_pixel(x, y, Rgb([245, 245, 245]));
            }
        }
        let cd_patch = capture_skill_patch(&dimmed, 0, 0).unwrap();
        assert!(skill_patch_diff(&ready_patch, &cd_patch) >= 0.18);
    }

    #[test]
    fn detects_support_field_slot_on_real_10_attack_screenshot() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        let sample = root.join("artifacts/raw/10_attack.png");
        if !assets.is_dir() || !sample.is_file() {
            return;
        }
        let detect = Detect::from_dir(&assets);
        let frame = image::open(&sample).expect("open 10_attack.png").to_rgb8();
        assert_eq!(
            detect.detect_support_field_slot(&frame),
            Some(2),
            "slot 2 (Support Ibuki) carries the `+ 助战` badge on 10_attack.png"
        );
    }

    #[test]
    fn support_card_flags_separate_duplicate_identical_servants_into_true_slots() {
        // Double Castoria (identical portrait RGB on slot 0 [own] and slot 2 [support]) + Ciel on slot 1.
        let castoria: [u8; 3] = [230, 200, 90];
        let ciel: [u8; 3] = [160, 60, 190];

        let mut skill_frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for (pos, rgb) in [(0usize, castoria), (1, ciel), (2, castoria)] {
            let x0 = (120 + 318 * pos) as u32;
            for y in 421..490 {
                for x in x0..(x0 + 87) {
                    let r = rgb[0].saturating_add(((x - x0) / 8) as u8);
                    let g = rgb[1].saturating_add(((y - 421) / 8) as u8);
                    skill_frame.put_pixel(x, y, Rgb([r, g, rgb[2]]));
                }
            }
        }
        let slot_portraits = capture_field_servant_portraits(&skill_frame);
        assert!(has_similar_field_portraits(&slot_portraits, 2));

        // Hand: [Own Castoria, Support Castoria, Ciel, Own Castoria, Support Castoria]
        let mut cmd_frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        paint_card_portrait(&mut cmd_frame, 0, castoria);
        paint_card_portrait(&mut cmd_frame, 1, castoria);
        paint_card_portrait(&mut cmd_frame, 2, ciel);
        paint_card_portrait(&mut cmd_frame, 3, castoria);
        paint_card_portrait(&mut cmd_frame, 4, castoria);

        let is_support = [false, true, false, false, true];
        let groups = match_card_groups_to_slots_with_support(
            &cmd_frame,
            &slot_portraits,
            Some(2),
            Some(is_support),
        );
        assert_eq!(groups, [0, 2, 1, 0, 2]);
    }

    #[test]
    fn detects_boss_break_bars_across_two_one_zero_on_real_lb1_frames() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let detect = Detect::from_dir(&root.join("assets/cn"));

        // Synthetic check across all 3 enemy slots and purple/blue/red/green gem colors.
        let mut synth = RgbImage::from_pixel(1280, 720, Rgb([20, 25, 35]));
        for (g, rgb) in [
            (0u32, Rgb([155, 32, 200])), // purple
            (1u32, Rgb([35, 110, 235])), // blue
            (2u32, Rgb([210, 40, 30])),  // red
        ] {
            let x1 = 82 + 250 * 2 + 17 * g;
            for y in 58..64 {
                for x in (x1 + 1)..(x1 + 9) {
                    synth.put_pixel(x, y, rgb);
                }
            }
        }
        assert_eq!(detect.get_enemy_break_bars(&synth, 0), 0);
        assert_eq!(detect.get_enemy_break_bars(&synth, 2), 3);

        // Real-screenshot regression against LB1 Ivan Boss recording (2 bars -> 1 bar -> 0 bars).
        let rec = root.join("artifacts/recordings/20261206_161817_manual/frames");
        for (fname, expected) in [
            ("kf_skill_0003.png", 2u8),
            ("kf_skill_0025.png", 1u8),
            ("kf_skill_0042.png", 0u8),
        ] {
            let path = rec.join(fname);
            if path.is_file() {
                let img = image::open(&path).expect(fname).to_rgb8();
                assert_eq!(
                    detect.get_enemy_break_bars(&img, 1),
                    expected,
                    "{fname} must detect {expected} break bar(s) on Boss slot 1"
                );
            }
        }

        let normal = root.join("artifacts/raw/10_attack.png");
        if normal.is_file() {
            let img = image::open(&normal).expect("10_attack").to_rgb8();
            assert_eq!(
                [
                    detect.get_enemy_break_bars(&img, 0),
                    detect.get_enemy_break_bars(&img, 1),
                    detect.get_enemy_break_bars(&img, 2),
                ],
                [0, 0, 0]
            );
        }
    }
}
