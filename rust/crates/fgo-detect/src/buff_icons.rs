//! Standardized FGO combat Buff/Debuff visual icon detector backed by official Atlas Academy
//! `BuffIcons/bufficon_*.png` sprites (`data/ui_icons/buffs/`).
//!
//! Uses alpha-masked RGB zero-mean normalized cross-correlation (RGB ZNCC) so color-distinct
//! shield icons (`Invincible` gold/red vs `Solemn Defense` white/blue vs `Def Up` gold+arrow)
//! separate cleanly without fragile per-quest color thresholds.

use std::path::Path;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, RgbImage};

/// Detected combat status flags on an enemy or ally status bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BuffIconFlags {
    pub invincible: bool,
    pub evade: bool,
    pub solemn_def: bool,
    pub pierce_invul: bool,
    pub sure_hit: bool,
    pub guts: bool,
    pub def_up: bool,
    pub def_down: bool,
    pub atk_up: bool,
    pub np_seal: bool,
    pub stun: bool,
    pub np_dmg_up: bool,
}

impl BuffIconFlags {
    pub fn any(&self) -> bool {
        self.invincible
            || self.evade
            || self.solemn_def
            || self.pierce_invul
            || self.sure_hit
            || self.guts
            || self.def_up
            || self.def_down
            || self.atk_up
            || self.np_seal
            || self.stun
            || self.np_dmg_up
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuffIconKind {
    Invincible,
    Evade,
    SolemnDef,
    PierceInvul,
    SureHit,
    Guts,
    DefUp,
    DefDown,
    AtkUp,
    NpSeal,
    Stun,
    NpDmgUp,
}

const ALL_KINDS: &[(BuffIconKind, &str)] = &[
    (BuffIconKind::Invincible, "invincible.png"),
    (BuffIconKind::Evade, "evade.png"),
    (BuffIconKind::SolemnDef, "solemn_def.png"),
    (BuffIconKind::PierceInvul, "pierce_invul.png"),
    (BuffIconKind::SureHit, "sure_hit.png"),
    (BuffIconKind::Guts, "guts.png"),
    (BuffIconKind::DefUp, "def_up.png"),
    (BuffIconKind::DefDown, "def_down.png"),
    (BuffIconKind::AtkUp, "atk_up.png"),
    (BuffIconKind::NpSeal, "np_seal.png"),
    (BuffIconKind::Stun, "stun.png"),
    (BuffIconKind::NpDmgUp, "np_dmg_up.png"),
];

/// Alpha-masked, zero-mean unit-norm RGB template at a concrete rendered pixel size.
#[derive(Debug, Clone)]
struct ScaledBuffTemplate {
    size: u32,
    /// `(dx, dy, r_norm, g_norm, b_norm)` for every opaque pixel (`alpha >= 170`).
    pixels: Vec<(u32, u32, f32, f32, f32)>,
}

impl ScaledBuffTemplate {
    fn from_rgba(img: &DynamicImage, size: u32) -> Option<Self> {
        let resized = img.resize_exact(size, size, FilterType::Triangle).to_rgba8();
        let mut raw: Vec<(u32, u32, f32, f32, f32)> = Vec::with_capacity((size * size) as usize);
        let mut sum = 0.0_f64;
        for y in 0..size {
            for x in 0..size {
                let p = resized.get_pixel(x, y);
                if p[3] >= 170 {
                    let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
                    sum += (r + g + b) as f64;
                    raw.push((x, y, r, g, b));
                }
            }
        }
        if raw.len() < 30 {
            return None;
        }
        let n = (raw.len() * 3) as f64;
        let mean = (sum / n) as f32;
        let mut sq = 0.0_f64;
        for &(_, _, r, g, b) in &raw {
            let (dr, dg, db) = ((r - mean) as f64, (g - mean) as f64, (b - mean) as f64);
            sq += dr * dr + dg * dg + db * db;
        }
        let norm = sq.sqrt() as f32;
        if norm < 1e-3 {
            return None;
        }
        let pixels = raw
            .into_iter()
            .map(|(x, y, r, g, b)| (x, y, (r - mean) / norm, (g - mean) / norm, (b - mean) / norm))
            .collect();
        Some(Self { size, pixels })
    }

    /// Evaluate alpha-masked RGB ZNCC at top-left `(ox, oy)` on `frame`.
    #[inline]
    fn zncc_at(&self, frame: &RgbImage, ox: u32, oy: u32) -> f32 {
        let mut sum = 0.0_f32;
        let mut sum_sq = 0.0_f32;
        let mut dot = 0.0_f32;
        for &(dx, dy, tr, tg, tb) in &self.pixels {
            let p = frame.get_pixel(ox + dx, oy + dy);
            let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
            sum += r + g + b;
            sum_sq += r * r + g * g + b * b;
            dot += r * tr + g * tg + b * tb;
        }
        let n = (self.pixels.len() * 3) as f32;
        let var = (sum_sq - (sum * sum) / n).max(0.0);
        // Reject near-flat background patches (snow/sky/dark borders) with tiny variance.
        if var < 400.0 * n {
            return -1.0;
        }
        dot / var.sqrt()
    }
}

#[derive(Debug, Clone)]
struct BuffEntry {
    kind: BuffIconKind,
    enemy_templates: Vec<ScaledBuffTemplate>,
    ally_templates: Vec<ScaledBuffTemplate>,
}

/// Bank of official Atlas Academy combat buff/debuff icons for battle-screen status detection.
#[derive(Debug, Clone, Default)]
pub struct BuffIconBank {
    entries: Vec<BuffEntry>,
}

const ENEMY_ICON_SIZES: &[u32] = &[21, 22];
const ALLY_ICON_SIZES: &[u32] = &[25, 26];
const ENEMY_ZNCC_THRESHOLD: f32 = 0.84;
const ALLY_ZNCC_THRESHOLD: f32 = 0.84;

impl BuffIconBank {
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Load buff icon PNGs from `dir` (typically `data/ui_icons/buffs/`).
    pub fn load(dir: &Path) -> Self {
        if !dir.is_dir() {
            return Self::empty();
        }
        let mut entries = Vec::new();
        for &(kind, filename) in ALL_KINDS {
            let path = dir.join(filename);
            let Ok(img) = image::open(&path) else {
                continue;
            };
            if img.dimensions().0 < 16 || img.dimensions().1 < 16 {
                continue;
            }
            let enemy_templates: Vec<ScaledBuffTemplate> = ENEMY_ICON_SIZES
                .iter()
                .filter_map(|&sz| ScaledBuffTemplate::from_rgba(&img, sz))
                .collect();
            let ally_templates: Vec<ScaledBuffTemplate> = ALLY_ICON_SIZES
                .iter()
                .filter_map(|&sz| ScaledBuffTemplate::from_rgba(&img, sz))
                .collect();
            if !enemy_templates.is_empty() || !ally_templates.is_empty() {
                entries.push(BuffEntry {
                    kind,
                    enemy_templates,
                    ally_templates,
                });
            }
        }
        Self { entries }
    }

    /// Resolve `data/ui_icons/buffs/` relative to an `assets/cn` directory.
    pub fn load_from_assets_dir(assets_dir: &Path) -> Self {
        let candidates = [
            assets_dir.join("../../data/ui_icons/buffs"),
            assets_dir.join("../../../data/ui_icons/buffs"),
            assets_dir.join("buffs"),
        ];
        for cand in &candidates {
            if cand.is_dir() {
                let bank = Self::load(cand);
                if !bank.is_empty() {
                    return bank;
                }
            }
        }
        Self::empty()
    }

    fn best_score_in_roi(
        frame: &RgbImage,
        templates: &[ScaledBuffTemplate],
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    ) -> (f32, u32, u32, u32) {
        let (fw, fh) = frame.dimensions();
        let x0 = x0.min(fw);
        let y0 = y0.min(fh);
        let x1 = x1.min(fw);
        let y1 = y1.min(fh);
        let mut best = (-1.0_f32, 0u32, 0u32, 0u32);
        for tmpl in templates {
            let sz = tmpl.size;
            if x1 < x0 + sz || y1 < y0 + sz {
                continue;
            }
            let max_x = x1 - sz;
            let max_y = y1 - sz;
            // Coarse stride-2 scan, then refine ±1 around promising peaks.
            let mut local_best = (-1.0_f32, x0, y0);
            let mut y = y0;
            while y <= max_y {
                let mut x = x0;
                while x <= max_x {
                    let s = tmpl.zncc_at(frame, x, y);
                    if s > local_best.0 {
                        local_best = (s, x, y);
                    }
                    x += 2;
                }
                y += 2;
            }
            if local_best.0 > 0.50 {
                let rx0 = local_best.1.saturating_sub(1).max(x0);
                let ry0 = local_best.2.saturating_sub(1).max(y0);
                let rx1 = (local_best.1 + 1).min(max_x);
                let ry1 = (local_best.2 + 1).min(max_y);
                for ry in ry0..=ry1 {
                    for rx in rx0..=rx1 {
                        let s = tmpl.zncc_at(frame, rx, ry);
                        if s > local_best.0 {
                            local_best = (s, rx, ry);
                        }
                    }
                }
            }
            if local_best.0 > best.0 {
                best = (local_best.0, local_best.1, local_best.2, sz);
            }
        }
        best
    }

    fn scan_roi_with_scores(
        &self,
        frame: &RgbImage,
        is_enemy: bool,
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    ) -> Vec<(BuffIconKind, f32, u32, u32, u32)> {
        let mut out = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let templates = if is_enemy {
                &entry.enemy_templates
            } else {
                &entry.ally_templates
            };
            let (score, bx, by, sz) = Self::best_score_in_roi(frame, templates, x0, y0, x1, y1);
            out.push((entry.kind, score, bx, by, sz));
        }
        out
    }

    /// Detect active buff/debuff icons under enemy slot `pos` (`0..=2`, left-to-right).
    pub fn detect_enemy_buffs(&self, frame: &RgbImage, pos: usize) -> BuffIconFlags {
        if pos >= 3 || self.entries.is_empty() {
            return BuffIconFlags::default();
        }
        let x0 = (250 * pos + 4) as u32;
        let x1 = (250 * pos + 252) as u32;
        let scores = self.scan_roi_with_scores(frame, true, x0, 98, x1, 146);
        Self::flags_from_scores(&scores, ENEMY_ZNCC_THRESHOLD)
    }

    /// Detect active buff/debuff icons above ally slot `pos` (`0..=2`, left-to-right).
    pub fn detect_ally_buffs(&self, frame: &RgbImage, pos: usize) -> BuffIconFlags {
        if pos >= 3 || self.entries.is_empty() {
            return BuffIconFlags::default();
        }
        let x0 = (318 * pos + 20) as u32;
        let x1 = (318 * pos + 314) as u32;
        let scores = self.scan_roi_with_scores(frame, false, x0, 494, x1, 556);
        Self::flags_from_scores(&scores, ALLY_ZNCC_THRESHOLD)
    }

    fn flags_from_scores(
        scores: &[(BuffIconKind, f32, u32, u32, u32)],
        threshold: f32,
    ) -> BuffIconFlags {
        let mut flags = BuffIconFlags::default();
        // Resolve overlapping detections (same `(x, y)` center within 10px) by keeping the
        // highest-ZNCC icon so visually similar shields never double-trigger on the same slot.
        let mut hits: Vec<(BuffIconKind, f32, i32, i32)> = scores
            .iter()
            .filter(|&&(_, sc, _, _, _)| sc >= threshold)
            .map(|&(k, sc, x, y, sz)| (k, sc, (x + sz / 2) as i32, (y + sz / 2) as i32))
            .collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut kept: Vec<(BuffIconKind, i32, i32)> = Vec::new();
        for (kind, _sc, cx, cy) in hits {
            if kept
                .iter()
                .any(|&(_, kx, ky)| (cx - kx).abs() <= 10 && (cy - ky).abs() <= 10)
            {
                continue;
            }
            kept.push((kind, cx, cy));
            match kind {
                BuffIconKind::Invincible => flags.invincible = true,
                BuffIconKind::Evade => flags.evade = true,
                BuffIconKind::SolemnDef => flags.solemn_def = true,
                BuffIconKind::PierceInvul => flags.pierce_invul = true,
                BuffIconKind::SureHit => flags.sure_hit = true,
                BuffIconKind::Guts => flags.guts = true,
                BuffIconKind::DefUp => flags.def_up = true,
                BuffIconKind::DefDown => flags.def_down = true,
                BuffIconKind::AtkUp => flags.atk_up = true,
                BuffIconKind::NpSeal => flags.np_seal = true,
                BuffIconKind::Stun => flags.stun = true,
                BuffIconKind::NpDmgUp => flags.np_dmg_up = true,
            }
        }
        flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn detects_real_boss_invincible_and_ally_solemn_def_with_zero_false_positives() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let bank = BuffIconBank::load(&root.join("data/ui_icons/buffs"));
        if bank.is_empty() {
            return;
        }

        // 1. Real LB1 Ivan T7 (`kf_skill_0051.png`): Boss in slot 1 has active Invincible (`非常大权`).
        let t7_path = root.join("artifacts/recordings/20261206_161817_manual/frames/kf_skill_0051.png");
        if t7_path.is_file() {
            let img = image::open(&t7_path).unwrap().to_rgb8();
            let raw = bank.scan_roi_with_scores(&img, true, 254, 98, 502, 146);
            println!("LB1 T7 enemy[1] raw buff scores: {raw:?}");
            let flags = bank.detect_enemy_buffs(&img, 1);
            println!("LB1 T7 enemy[1] flags: {flags:?}");
            assert!(
                flags.invincible && !flags.def_down && !flags.evade && !flags.solemn_def,
                "LB1 Ivan T7 must detect exact Invincible icon with zero false positives, flags={flags:?}"
            );
        }

        // 2. Real LB1 T1 (`kf_skill_0003.png`): Boss has NO Invincible on Turn 1.
        let t1_path = root.join("artifacts/recordings/20261206_161817_manual/frames/kf_skill_0003.png");
        if t1_path.is_file() {
            let img = image::open(&t1_path).unwrap().to_rgb8();
            let flags = bank.detect_enemy_buffs(&img, 1);
            assert!(
                !flags.invincible && !flags.evade,
                "LB1 Ivan T1 must not have Invincible/Evade: {flags:?}"
            );
        }

        // 3. Real LB1 T3 (`kf_skill_0025.png`): Allies have Invincible + Solemn Defense + Atk Up.
        let t3_path = root.join("artifacts/recordings/20261206_161817_manual/frames/kf_skill_0025.png");
        if t3_path.is_file() {
            let img = image::open(&t3_path).unwrap().to_rgb8();
            let s0 = bank.detect_ally_buffs(&img, 0);
            println!("LB1 T3 ally[0] flags: {s0:?}");
            assert!(
                s0.invincible && s0.solemn_def && s0.atk_up,
                "LB1 T3 ally[0] must detect Invincible + Solemn Defense + Atk Up: {s0:?}"
            );
        }

        // 3. Clean normal enemy frame (`artifacts/raw/10_attack.png`): zero false positives on enemies.
        let clean_path = root.join("artifacts/raw/10_attack.png");
        if clean_path.is_file() {
            let img = image::open(&clean_path).unwrap().to_rgb8();
            for pos in 0..3 {
                let flags = bank.detect_enemy_buffs(&img, pos);
                assert!(
                    !flags.invincible && !flags.evade && !flags.solemn_def,
                    "Clean enemy slot {pos} must not false-trigger defense buffs: {flags:?}"
                );
            }
        }
    }
}
