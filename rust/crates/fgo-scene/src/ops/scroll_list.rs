//! Closed-loop scrollable list navigator (`ScrollListOp`).
//!
//! Replaces scattered fixed-step blind swipes across `ChaldeaGate`, `Home`, `Support`,
//! and `AutoRaise` with a single boundary-aware primitive:
//! - Honors semantic direction hints without prematurely reversing on arbitrary step counts.
//! - Detects physical top/bottom edges via viewport ROI frame-diff (`< 2.5`) on real frames,
//!   falling back to normalized viewport OCR fingerprint equality on uniform synthetic frames.
//! - Guarantees full `[Top, Bottom]` coverage before declaring `Exhausted`.

use image::RgbImage;

use crate::ops::settle::{roi_has_visual_content, roi_mean_abs_diff};
use crate::vision_ocr::OcrBox;

/// Scroll direction expressed in **content movement** terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDir {
    /// Reveal items lower in the list (finger drags upward: `y_bot -> y_top`).
    Down,
    /// Reveal items higher in the list (finger drags downward: `y_top -> y_bot`).
    Up,
}

impl ScrollDir {
    pub fn opposite(self) -> Self {
        match self {
            ScrollDir::Down => ScrollDir::Up,
            ScrollDir::Up => ScrollDir::Down,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ScrollDir::Down => "down",
            ScrollDir::Up => "up",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ScrollListConfig {
    /// Scrollable content viewport `[x0, y0, x1, y1]` (1280×720 logical coordinates).
    pub viewport_roi: [u32; 4],
    pub swipe_x: i32,
    pub swipe_y_top: i32,
    pub swipe_y_bot: i32,
    pub swipe_duration_ms: u32,
    /// Post-swipe ROI MAD below which the list is considered physically stationary (boundary hit).
    pub edge_mad_threshold: f64,
    /// Consecutive stationary swipes required to confirm a physical boundary on real frames.
    pub edge_confirm_swipes: u32,
    /// Consecutive unchanged-OCR swipes required to confirm boundary on uniform blank frames.
    pub synthetic_edge_swipes: u32,
    /// Safety ceiling on swipes in a single direction before forcing an edge flip.
    pub max_swipes_per_dir: u32,
    /// Hard total swipe safety cap across the entire search.
    pub max_total_swipes: u32,
}

impl ScrollListConfig {
    /// Canonical configuration for FGO's `迦勒底之门` right-side banner list.
    pub fn chaldea_gate() -> Self {
        Self {
            viewport_roi: [525, 115, 1215, 570],
            swipe_x: 900,
            swipe_y_top: 175,
            swipe_y_bot: 555,
            swipe_duration_ms: 380,
            edge_mad_threshold: 2.5,
            edge_confirm_swipes: 2,
            synthetic_edge_swipes: 4,
            max_swipes_per_dir: 14,
            max_total_swipes: 26,
        }
    }

    /// Canonical configuration for FGO's `Terminal / Home` right-side chapter/gate banner list.
    pub fn home_banner_list() -> Self {
        Self {
            viewport_roi: [520, 95, 1235, 610],
            swipe_x: 900,
            swipe_y_top: 185,
            swipe_y_bot: 565,
            swipe_duration_ms: 360,
            edge_mad_threshold: 2.5,
            edge_confirm_swipes: 2,
            synthetic_edge_swipes: 3,
            max_swipes_per_dir: 12,
            max_total_swipes: 22,
        }
    }
}

/// Next closed-loop decision produced by `ScrollListOp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollDecision {
    Swipe {
        dir: ScrollDir,
        from: (i32, i32),
        to: (i32, i32),
        duration_ms: u32,
        step: u32,
        max_steps: u32,
        flipped_at_edge: bool,
    },
    Exhausted {
        total_swipes: u32,
        touched_top: bool,
        touched_bottom: bool,
    },
}

/// Reusable closed-loop scroll controller with physical boundary & bidirectional coverage tracking.
#[derive(Debug, Clone)]
pub struct ScrollListOp {
    cfg: ScrollListConfig,
    active_dir: Option<ScrollDir>,
    touched_top: bool,
    touched_bottom: bool,
    swipes_in_dir: u32,
    total_swipes: u32,
    edge_stagnant_swipes: u32,
    hint_reversals: u32,
    prev_pre_swipe_frame: Option<RgbImage>,
    prev_viewport_ocr_sig: Option<Vec<String>>,
}

impl ScrollListOp {
    pub fn new(cfg: ScrollListConfig) -> Self {
        Self {
            cfg,
            active_dir: None,
            touched_top: false,
            touched_bottom: false,
            swipes_in_dir: 0,
            total_swipes: 0,
            edge_stagnant_swipes: 0,
            hint_reversals: 0,
            prev_pre_swipe_frame: None,
            prev_viewport_ocr_sig: None,
        }
    }

    pub fn config(&self) -> ScrollListConfig {
        self.cfg
    }

    pub fn total_swipes(&self) -> u32 {
        self.total_swipes
    }

    pub fn reset(&mut self) {
        self.active_dir = None;
        self.touched_top = false;
        self.touched_bottom = false;
        self.swipes_in_dir = 0;
        self.total_swipes = 0;
        self.edge_stagnant_swipes = 0;
        self.hint_reversals = 0;
        self.prev_pre_swipe_frame = None;
        self.prev_viewport_ocr_sig = None;
    }

    /// Evaluate the current settled frame and decide whether to continue swiping, reverse at a
    /// confirmed boundary, or terminate with `Exhausted` once both top and bottom have been reached.
    pub fn next_action(
        &mut self,
        frame: &RgbImage,
        viewport_boxes: &[OcrBox],
        dir_hint: Option<ScrollDir>,
        default_dir: ScrollDir,
    ) -> ScrollDecision {
        let cur_sig = viewport_ocr_signature(viewport_boxes, self.cfg.viewport_roi);
        let mut flipped_at_edge = false;

        if let (Some(cur_dir), Some(prev_frame)) = (self.active_dir, self.prev_pre_swipe_frame.as_ref())
        {
            let both_visual = roi_has_visual_content(frame, self.cfg.viewport_roi)
                && roi_has_visual_content(prev_frame, self.cfg.viewport_roi);

            let edge_hit = if both_visual {
                let mad = roi_mean_abs_diff(prev_frame, frame, self.cfg.viewport_roi);
                if mad < self.cfg.edge_mad_threshold {
                    self.edge_stagnant_swipes = self.edge_stagnant_swipes.saturating_add(1);
                } else {
                    self.edge_stagnant_swipes = 0;
                }
                self.edge_stagnant_swipes >= self.cfg.edge_confirm_swipes
                    || self.swipes_in_dir >= self.cfg.max_swipes_per_dir
            } else {
                let same_ocr = self
                    .prev_viewport_ocr_sig
                    .as_ref()
                    .is_some_and(|prev| prev == &cur_sig);
                if same_ocr {
                    self.edge_stagnant_swipes = self.edge_stagnant_swipes.saturating_add(1);
                } else {
                    self.edge_stagnant_swipes = 0;
                }
                self.edge_stagnant_swipes >= self.cfg.synthetic_edge_swipes
                    || self.swipes_in_dir >= self.cfg.max_swipes_per_dir
            };

            if edge_hit {
                match cur_dir {
                    ScrollDir::Down => self.touched_bottom = true,
                    ScrollDir::Up => self.touched_top = true,
                }
                if self.touched_top && self.touched_bottom {
                    return ScrollDecision::Exhausted {
                        total_swipes: self.total_swipes,
                        touched_top: self.touched_top,
                        touched_bottom: self.touched_bottom,
                    };
                }
                self.active_dir = Some(cur_dir.opposite());
                self.swipes_in_dir = 0;
                self.edge_stagnant_swipes = 0;
                flipped_at_edge = true;
            }
        }

        if self.total_swipes >= self.cfg.max_total_swipes {
            return ScrollDecision::Exhausted {
                total_swipes: self.total_swipes,
                touched_top: self.touched_top,
                touched_bottom: self.touched_bottom,
            };
        }

        let dir = match self.active_dir {
            None => {
                let chosen = dir_hint.unwrap_or(default_dir);
                self.active_dir = Some(chosen);
                chosen
            }
            Some(cur_dir) => {
                // Allow at most one mid-sweep hint correction (e.g. overshot target banner and
                // now see `进阶关卡` below it) provided the hinted boundary hasn't been exhausted.
                if !flipped_at_edge && self.hint_reversals < 1 {
                    if let Some(hint_dir) = dir_hint {
                        let hint_exhausted = match hint_dir {
                            ScrollDir::Down => self.touched_bottom,
                            ScrollDir::Up => self.touched_top,
                        };
                        if hint_dir != cur_dir && !hint_exhausted {
                            self.active_dir = Some(hint_dir);
                            self.swipes_in_dir = 0;
                            self.edge_stagnant_swipes = 0;
                            self.hint_reversals += 1;
                            hint_dir
                        } else {
                            cur_dir
                        }
                    } else {
                        cur_dir
                    }
                } else {
                    cur_dir
                }
            }
        };

        self.prev_pre_swipe_frame = Some(frame.clone());
        self.prev_viewport_ocr_sig = Some(cur_sig);
        self.swipes_in_dir = self.swipes_in_dir.saturating_add(1);
        self.total_swipes = self.total_swipes.saturating_add(1);

        let (from, to) = match dir {
            ScrollDir::Down => (
                (self.cfg.swipe_x, self.cfg.swipe_y_bot),
                (self.cfg.swipe_x, self.cfg.swipe_y_top),
            ),
            ScrollDir::Up => (
                (self.cfg.swipe_x, self.cfg.swipe_y_top),
                (self.cfg.swipe_x, self.cfg.swipe_y_bot),
            ),
        };

        ScrollDecision::Swipe {
            dir,
            from,
            to,
            duration_ms: self.cfg.swipe_duration_ms,
            step: self.total_swipes,
            max_steps: self.cfg.max_total_swipes,
            flipped_at_edge,
        }
    }
}

fn viewport_ocr_signature(boxes: &[OcrBox], roi: [u32; 4]) -> Vec<String> {
    let [x0, y0, x1, y1] = roi;
    let mut tokens: Vec<String> = boxes
        .iter()
        .filter(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            cx >= x0 as f64 && cx <= x1 as f64 && cy >= y0 as f64 && cy <= y1 as f64
        })
        .map(|b| b.text.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    tokens.sort();
    tokens.dedup();
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn page_frame(page: u32) -> RgbImage {
        let mut im = RgbImage::from_pixel(1280, 720, Rgb([18, 22, 34]));
        // Paint distinct high-contrast banner bands per page inside ChaldeaGate viewport ROI.
        let band_y0 = 130 + (page % 4) * 90;
        let band_y1 = (band_y0 + 75).min(555);
        let color = match page % 4 {
            0 => Rgb([220, 60, 60]),
            1 => Rgb([60, 210, 90]),
            2 => Rgb([60, 120, 235]),
            _ => Rgb([230, 190, 50]),
        };
        for y in band_y0..band_y1 {
            for x in 560..1180u32 {
                im.put_pixel(x, y, color);
            }
        }
        im
    }

    #[test]
    fn keeps_scrolling_down_past_three_steps_while_real_list_moves() {
        // Reproduces Run #239: 5+ event/trial banners above 强化任务 must keep scrolling DOWN
        // instead of prematurely reversing at step 3!
        let mut op = ScrollListOp::new(ScrollListConfig::chaldea_gate());
        for page in 0..6u32 {
            let f = page_frame(page);
            match op.next_action(&f, &[], Some(ScrollDir::Down), ScrollDir::Down) {
                ScrollDecision::Swipe {
                    dir,
                    from,
                    to,
                    flipped_at_edge,
                    ..
                } => {
                    assert_eq!(dir, ScrollDir::Down, "page {page} must continue downward");
                    assert!(from.1 > to.1, "downward scroll drags bottom -> top");
                    assert!(!flipped_at_edge);
                }
                other => panic!("page {page} unexpectedly stopped: {other:?}"),
            }
        }
    }

    #[test]
    fn reverses_only_at_confirmed_physical_bottom_then_exhausts_at_top() {
        let mut op = ScrollListOp::new(ScrollListConfig::chaldea_gate());
        let p0 = page_frame(0);
        let p1 = page_frame(1);
        let p2 = page_frame(2); // physical bottom

        // Move down: p0 -> p1 -> p2 (still moving)
        assert!(matches!(
            op.next_action(&p0, &[], Some(ScrollDir::Down), ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Down, .. }
        ));
        assert!(matches!(
            op.next_action(&p1, &[], Some(ScrollDir::Down), ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Down, .. }
        ));
        // Still moving onto p2
        assert!(matches!(
            op.next_action(&p2, &[], Some(ScrollDir::Down), ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Down, .. }
        ));
        // First stagnant frame at bottom -> 1 more confirmation swipe down
        assert!(matches!(
            op.next_action(&p2, &[], Some(ScrollDir::Down), ScrollDir::Down),
            ScrollDecision::Swipe {
                dir: ScrollDir::Down,
                flipped_at_edge: false,
                ..
            }
        ));
        // Second stagnant frame at bottom -> confirms physical bottom and flips UP!
        assert!(matches!(
            op.next_action(&p2, &[], Some(ScrollDir::Down), ScrollDir::Down),
            ScrollDecision::Swipe {
                dir: ScrollDir::Up,
                flipped_at_edge: true,
                ..
            }
        ));
        // Scroll back up to top p0, then stagnate twice at top -> Exhausted!
        assert!(matches!(
            op.next_action(&p1, &[], None, ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Up, .. }
        ));
        assert!(matches!(
            op.next_action(&p0, &[], None, ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Up, .. }
        ));
        assert!(matches!(
            op.next_action(&p0, &[], None, ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Up, .. }
        ));
        assert!(matches!(
            op.next_action(&p0, &[], None, ScrollDir::Down),
            ScrollDecision::Exhausted {
                touched_top: true,
                touched_bottom: true,
                ..
            }
        ));
    }

    #[test]
    fn corrects_overshoot_once_when_semantic_hint_reverses() {
        let mut op = ScrollListOp::new(ScrollListConfig::chaldea_gate());
        let p0 = page_frame(0);
        let p1 = page_frame(1);

        // Started scrolling down with no hint, then overshot onto `进阶关卡` (hint = Up).
        assert!(matches!(
            op.next_action(&p0, &[], None, ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Down, .. }
        ));
        assert!(matches!(
            op.next_action(&p1, &[], Some(ScrollDir::Up), ScrollDir::Down),
            ScrollDecision::Swipe { dir: ScrollDir::Up, .. }
        ));
    }

    #[test]
    fn uniform_blank_frames_use_ocr_fingerprint_for_bidirectional_exhaustion() {
        let blank = RgbImage::new(1280, 720);
        let boxes = vec![OcrBox {
            text: "第四特异点".into(),
            score: 0.99,
            x0: 720.0,
            y0: 420.0,
            x1: 880.0,
            y1: 455.0,
        }];
        let mut op = ScrollListOp::new(ScrollListConfig::home_banner_list());
        let mut dirs = Vec::new();
        for _ in 0..16 {
            match op.next_action(&blank, &boxes, None, ScrollDir::Down) {
                ScrollDecision::Swipe { dir, .. } => dirs.push(dir),
                ScrollDecision::Exhausted {
                    touched_top,
                    touched_bottom,
                    ..
                } => {
                    assert!(touched_top && touched_bottom);
                    break;
                }
            }
        }
        assert!(dirs.contains(&ScrollDir::Down) && dirs.contains(&ScrollDir::Up));
        assert!(dirs.len() < 12, "must terminate cleanly after both edges: {dirs:?}");
    }
}
