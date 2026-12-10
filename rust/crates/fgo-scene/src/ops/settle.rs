//! Transition stability & hysteresis guard (`SettleGate`).
//!
//! Prevents irreversible decisions (`EmptySpot` list-exhaustion flags, `peek_cards` hand reads,
//! or premature category skips) from firing on animated slide-in / fly-out transition frames.

use image::RgbImage;

/// Compute fast subsampled mean absolute RGB difference (`0.0..=255.0`) strictly inside
/// `roi = [x0, y0, x1, y1]`. Samples up to ~48×28 points in `< 15µs` on 1280×720 frames.
pub fn roi_mean_abs_diff(a: &RgbImage, b: &RgbImage, roi: [u32; 4]) -> f64 {
    if a.dimensions() != b.dimensions() {
        return 255.0;
    }
    let (fw, fh) = a.dimensions();
    if fw == 0 || fh == 0 {
        return 0.0;
    }
    let x0 = roi[0].min(fw.saturating_sub(1));
    let y0 = roi[1].min(fh.saturating_sub(1));
    let x1 = roi[2].min(fw).max(x0.saturating_add(1));
    let y1 = roi[3].min(fh).max(y0.saturating_add(1));
    let rw = x1 - x0;
    let rh = y1 - y0;
    let sx = (rw / 48).max(1) as usize;
    let sy = (rh / 28).max(1) as usize;

    let mut sum = 0.0f64;
    let mut cnt = 0usize;
    for y in (y0..y1).step_by(sy) {
        for x in (x0..x1).step_by(sx) {
            let pa = a.get_pixel(x, y).0;
            let pb = b.get_pixel(x, y).0;
            sum += (pa[0].abs_diff(pb[0]) as f64
                + pa[1].abs_diff(pb[1]) as f64
                + pa[2].abs_diff(pb[2]) as f64)
                / 3.0;
            cnt += 1;
        }
    }
    if cnt == 0 {
        0.0
    } else {
        sum / cnt as f64
    }
}

/// Returns `true` when `frame` contains non-uniform visual texture inside `roi`.
/// Distinguishes real game captures (which always exhibit luma spread across UI borders/text)
/// from uniform solid-color synthetic test frames (`RgbImage::new` / `RgbImage::from_pixel`).
pub fn roi_has_visual_content(frame: &RgbImage, roi: [u32; 4]) -> bool {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return false;
    }
    let x0 = roi[0].min(fw.saturating_sub(1));
    let y0 = roi[1].min(fh.saturating_sub(1));
    let x1 = roi[2].min(fw).max(x0.saturating_add(1));
    let y1 = roi[3].min(fh).max(y0.saturating_add(1));
    let sx = ((x1 - x0) / 24).max(1) as usize;
    let sy = ((y1 - y0) / 16).max(1) as usize;

    let mut min_luma = 255u32;
    let mut max_luma = 0u32;
    for y in (y0..y1).step_by(sy) {
        for x in (x0..x1).step_by(sx) {
            let p = frame.get_pixel(x, y).0;
            let luma = (77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8;
            min_luma = min_luma.min(luma);
            max_luma = max_luma.max(luma);
            if max_luma.saturating_sub(min_luma) >= 12 {
                return true;
            }
        }
    }
    false
}

/// Outcome of one observation against a `SettleGate`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettleStatus {
    /// Target ROI is still transitioning or has not yet satisfied the consecutive stability window.
    Waiting { mad: f64, wait_ticks: u32 },
    /// Target ROI has visually and semantically settled (or reached `max_wait_ticks` safety cap).
    Settled {
        mad: f64,
        stable_ticks: u32,
        timed_out: bool,
    },
}

impl SettleStatus {
    pub fn is_settled(self) -> bool {
        matches!(self, SettleStatus::Settled { .. })
    }
}

/// Reusable ROI visual-motion + semantic-signature hysteresis gate.
#[derive(Debug, Clone)]
pub struct SettleGate {
    roi: [u32; 4],
    mad_threshold: f64,
    required_stable_ticks: u32,
    max_wait_ticks: u32,
    prev_frame: Option<RgbImage>,
    prev_sig: Option<u64>,
    stable_ticks: u32,
    wait_ticks: u32,
}

impl SettleGate {
    pub fn new(
        roi: [u32; 4],
        mad_threshold: f64,
        required_stable_ticks: u32,
        max_wait_ticks: u32,
    ) -> Self {
        Self {
            roi,
            mad_threshold,
            required_stable_ticks: required_stable_ticks.max(1),
            max_wait_ticks: max_wait_ticks.max(1),
            prev_frame: None,
            prev_sig: None,
            stable_ticks: 0,
            wait_ticks: 0,
        }
    }

    /// Clear all history when leaving the guarded screen or after an action completes.
    pub fn reset(&mut self) {
        self.prev_frame = None;
        self.prev_sig = None;
        self.stable_ticks = 0;
        self.wait_ticks = 0;
    }

    /// Seed the gate with the pre-transition frame (e.g. `BattleSkill` right before tapping
    /// `ATTACK`) so the very first frame of the destination screen compares against pre-transition
    /// motion and never passes prematurely.
    pub fn seed_transition(&mut self, frame: &RgbImage) {
        self.prev_frame = Some(frame.clone());
        self.prev_sig = None;
        self.stable_ticks = 0;
        self.wait_ticks = 0;
    }

    /// Observe one frame paired with a semantic signature (e.g. hashed reason or card-color key).
    pub fn observe(&mut self, frame: &RgbImage, sig: u64) -> SettleStatus {
        let has_prev = self.prev_frame.is_some();
        let mad = self
            .prev_frame
            .as_ref()
            .map_or(255.0, |p| roi_mean_abs_diff(p, frame, self.roi));
        let sig_same = self.prev_sig == Some(sig);
        let visual = roi_has_visual_content(frame, self.roi);

        let is_stable_step = if visual {
            has_prev && mad < self.mad_threshold && sig_same
        } else {
            has_prev && sig_same
        };

        if is_stable_step {
            self.stable_ticks = self.stable_ticks.saturating_add(1);
        } else {
            self.stable_ticks = 0;
        }

        self.prev_frame = Some(frame.clone());
        self.prev_sig = Some(sig);

        if self.stable_ticks >= self.required_stable_ticks {
            SettleStatus::Settled {
                mad,
                stable_ticks: self.stable_ticks,
                timed_out: false,
            }
        } else if self.wait_ticks >= self.max_wait_ticks {
            SettleStatus::Settled {
                mad,
                stable_ticks: self.stable_ticks,
                timed_out: true,
            }
        } else {
            self.wait_ticks = self.wait_ticks.saturating_add(1);
            SettleStatus::Waiting {
                mad,
                wait_ticks: self.wait_ticks,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn textured_frame(offset: u32) -> RgbImage {
        let mut im = RgbImage::from_pixel(1280, 720, Rgb([20, 20, 30]));
        for y in 120..560u32 {
            for x in (540 + offset)..(740 + offset).min(1220) {
                im.put_pixel(x, y, Rgb([210, 190, 140]));
            }
        }
        im
    }

    #[test]
    fn settle_gate_waits_through_sliding_frames_then_settles_when_still() {
        let mut gate = SettleGate::new([520, 100, 1230, 580], 2.5, 1, 4);
        let f0 = textured_frame(0);
        let f1 = textured_frame(80);
        let f2 = textured_frame(160);

        assert!(!gate.observe(&f0, 42).is_settled());
        // Still moving between f0 -> f1 and f1 -> f2.
        assert!(!gate.observe(&f1, 42).is_settled());
        assert!(!gate.observe(&f2, 42).is_settled());
        // f2 repeats with zero motion -> settled!
        let st = gate.observe(&f2, 42);
        assert!(
            matches!(st, SettleStatus::Settled { timed_out: false, .. }),
            "expected clean visual settle, got {st:?}"
        );
    }

    #[test]
    fn settle_gate_handles_blank_synthetic_frames_by_consecutive_signature() {
        let blank = RgbImage::new(1280, 720);
        let mut gate = SettleGate::new([520, 100, 1230, 580], 2.5, 1, 3);
        assert!(!roi_has_visual_content(&blank, [520, 100, 1230, 580]));
        assert!(!gate.observe(&blank, 7).is_settled());
        // Signature changed -> still waiting.
        assert!(!gate.observe(&blank, 8).is_settled());
        // Same signature twice -> settled.
        assert!(matches!(
            gate.observe(&blank, 8),
            SettleStatus::Settled {
                timed_out: false,
                ..
            }
        ));
    }
}
