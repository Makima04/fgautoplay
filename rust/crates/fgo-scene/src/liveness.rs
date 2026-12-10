//! Liveness-aware cutscene & stall detector (`LivenessTracker`).
//!
//! Replaces rigid fixed-frame `unknown_limit` stops with dual-signal liveness tracking:
//! 1. Downsampled `64×36` luma frame motion (`step_mad` vs previous tick and `window_mad`
//!    vs a 6-tick anchor to reject minor menu breathing/snow particle shimmer);
//! 2. Normalized OCR text progression (e.g. advancing cutscene subtitles such as Solomon/Goetia's
//!    unskippable opening monologue) combined with cinema letterbox / bottom-subtitle cues.

use image::RgbImage;

use crate::vision_ocr::OcrBox;

const THUMB_W: usize = 64;
const THUMB_H: usize = 36;
const THUMB_LEN: usize = THUMB_W * THUMB_H;

/// Step-to-step mean absolute luma difference threshold for clear visual motion.
const STEP_MOTION_MAD: f32 = 7.5;
/// Multi-tick (anchor) mean absolute luma difference threshold for slower pans/fades.
const WINDOW_MOTION_MAD: f32 = 14.0;
/// Anchor refresh period (ticks) for long-window motion measurement.
const ANCHOR_PERIOD: u32 = 6;
/// Hard safety cap on consecutive active cutscene/movie ticks (~4-5 minutes at 450ms/tick)
/// so an endlessly looping animated screen can never hang unattended execution forever.
pub const MAX_ACTIVE_CUTSCENE_TICKS: u32 = 450;
/// OCR box-count threshold above which an unrecognized screen is guaranteed to be a structured
/// multi-element UI panel (e.g. Servant Detail, Event Shop, Profile) rather than a fullscreen
/// movie/cutscene.
const DENSE_UI_BOX_THRESHOLD: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct LivenessReport {
    /// True when the screen is actively progressing (visual motion or subtitle change).
    pub is_alive: bool,
    /// True when visual/subtitle cues match a fullscreen cutscene / movie (no menu buttons).
    pub is_movie: bool,
    /// True when bottom-centered cutscene subtitles are visible (avoid tapping mid-dialogue).
    pub has_bottom_subtitle: bool,
    /// Step-to-step mean absolute luma delta (`0.0..=255.0`).
    pub step_mad: f32,
    /// Multi-tick anchor mean absolute luma delta (`0.0..=255.0`).
    pub window_mad: f32,
    /// True when normalized OCR text meaningfully changed from the previous tick.
    pub text_changed: bool,
    /// Consecutive static (stalled) unknown ticks.
    pub static_streak: u32,
    /// Total consecutive unknown/movie ticks since the last recognized UI screen.
    pub total_streak: u32,
}

#[derive(Debug, Clone, Default)]
pub struct LivenessTracker {
    prev_thumb: Option<Vec<u8>>,
    anchor_thumb: Option<Vec<u8>>,
    ticks_since_anchor: u32,
    prev_norm_text: String,
    static_streak: u32,
    total_streak: u32,
}

impl LivenessTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.prev_thumb = None;
        self.anchor_thumb = None;
        self.ticks_since_anchor = 0;
        self.prev_norm_text.clear();
        self.static_streak = 0;
        self.total_streak = 0;
    }

    pub fn static_streak(&self) -> u32 {
        self.static_streak
    }

    pub fn total_streak(&self) -> u32 {
        self.total_streak
    }

    /// Observe one unrecognized (`Unknown` / `Movie`) frame and update static vs active streaks.
    pub fn observe(&mut self, frame: &RgbImage, ocr_boxes: &[OcrBox]) -> LivenessReport {
        self.total_streak += 1;
        let thumb = downsample_luma(frame);
        let step_mad = self
            .prev_thumb
            .as_deref()
            .map(|p| mean_abs_diff(p, &thumb))
            .unwrap_or(0.0);
        let window_mad = self
            .anchor_thumb
            .as_deref()
            .map(|a| mean_abs_diff(a, &thumb))
            .unwrap_or(0.0);

        if self.anchor_thumb.is_none() || self.ticks_since_anchor >= ANCHOR_PERIOD {
            self.anchor_thumb = Some(thumb.clone());
            self.ticks_since_anchor = 0;
        } else {
            self.ticks_since_anchor += 1;
        }
        self.prev_thumb = Some(thumb);

        let has_subtitle = has_bottom_subtitle(ocr_boxes);
        let has_letterbox = has_cinema_letterbox(frame);
        let is_ui = is_structured_ui(ocr_boxes);

        // Track subtitle progression strictly inside the bottom cutscene subtitle band (`has_subtitle`)
        // using spatially sorted text so OCR box-order swaps or dense static UI jitter can never
        // spoof `is_alive` / `Screen::Movie`.
        let text_changed = if has_subtitle && !is_ui {
            let norm_sub = normalize_subtitle_text(ocr_boxes);
            let changed = !self.prev_norm_text.is_empty()
                && text_meaningfully_changed(&self.prev_norm_text, &norm_sub);
            self.prev_norm_text = norm_sub;
            changed
        } else {
            false
        };

        // Visual motion only counts as cutscene/movie liveness when no structured UI / interactive
        // buttons (`返回`, `关闭`, `确认`, or dense multi-box panels) are visible — prevents animated
        // backgrounds (e.g. Lostbelt 1 blizzard or Servant Detail overlays) from keeping a stuck
        // UI screen alive for 450 ticks.
        let visual_motion =
            (step_mad >= STEP_MOTION_MAD || window_mad >= WINDOW_MOTION_MAD) && !is_ui;
        let subtitle_progress = has_subtitle && text_changed && !is_ui;
        let is_alive = visual_motion || subtitle_progress;

        if is_alive {
            self.static_streak = 0;
        } else {
            self.static_streak += 1;
        }

        // Promote to `Screen::Movie` when no structured UI exists and either:
        // - bottom-centered cutscene subtitles are present,
        // - cinema letterbox bars are present alongside recent liveness, or
        // - sustained fullscreen motion (`is_alive` for >= 2 ticks) is observed.
        let is_movie = !is_ui
            && (has_subtitle
                || (has_letterbox && (is_alive || self.static_streak <= 4))
                || (is_alive && self.total_streak >= 2));

        LivenessReport {
            is_alive,
            is_movie,
            has_bottom_subtitle: has_subtitle,
            step_mad,
            window_mad,
            text_changed,
            static_streak: self.static_streak,
            total_streak: self.total_streak,
        }
    }

    /// True if either the screen has been genuinely static for `static_limit` ticks OR
    /// total consecutive unknown/movie ticks hit the hard safety cap (`MAX_ACTIVE_CUTSCENE_TICKS`).
    pub fn should_stop(&self, static_limit: u32) -> bool {
        self.static_streak >= static_limit || self.total_streak >= MAX_ACTIVE_CUTSCENE_TICKS
    }
}

/// Fast `64×36` grayscale downsampling (ITU-R BT.601 integer approximation).
pub fn downsample_luma(frame: &RgbImage) -> Vec<u8> {
    let (fw, fh) = frame.dimensions();
    if fw == 0 || fh == 0 {
        return vec![0; THUMB_LEN];
    }
    let mut out = Vec::with_capacity(THUMB_LEN);
    for ty in 0..THUMB_H {
        let y = ((ty * fh as usize) / THUMB_H).min(fh as usize - 1) as u32;
        for tx in 0..THUMB_W {
            let x = ((tx * fw as usize) / THUMB_W).min(fw as usize - 1) as u32;
            let p = frame.get_pixel(x, y).0;
            let y_val = ((77u32 * p[0] as u32 + 150u32 * p[1] as u32 + 29u32 * p[2] as u32) >> 8)
                as u8;
            out.push(y_val);
        }
    }
    out
}

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    sum as f32 / n as f32
}

fn in_bottom_subtitle_band(b: &OcrBox) -> bool {
    let cx = 0.5 * (b.x0 + b.x1);
    let cy = b.cy();
    (100.0..=1180.0).contains(&cx) && (500.0..=715.0).contains(&cy)
}

/// Normalize bottom-subtitle OCR text in deterministic spatial order (`(y / 24, x0)`), stripping
/// whitespace and punctuation/dash jitter (e.g. `—` vs `一` at trailing subtitle ellipses) so
/// identical frozen subtitles or nondeterministic Vision OCR box order never spoof progression.
fn normalize_subtitle_text(boxes: &[OcrBox]) -> String {
    let mut sub_boxes: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| in_bottom_subtitle_band(b))
        .collect();
    sub_boxes.sort_by(|a, b| {
        let ay = (a.cy() / 24.0).round() as i32;
        let by = (b.cy() / 24.0).round() as i32;
        ay.cmp(&by).then_with(|| a.x0.total_cmp(&b.x0))
    });
    let mut out = String::new();
    for b in sub_boxes {
        for c in b.text.chars() {
            if c.is_whitespace()
                || matches!(
                    c,
                    '—' | '-' | '─' | '·' | '•' | '。' | '，' | '！' | '？' | '、' | '「' | '」'
                        | '『' | '』' | '.' | ',' | '!' | '?' | ':' | '：' | ';' | '；' | '…'
                )
            {
                continue;
            }
            // Treat OCR's `一` / `—` dash confusion identically when normalizing subtitle tails.
            if c == '一' {
                continue;
            }
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

/// Returns `true` when two normalized OCR strings differ by at least 2 characters (or toggle
/// between empty and non-empty >= 2 chars), ignoring single-char OCR flicker.
fn text_meaningfully_changed(prev: &str, curr: &str) -> bool {
    if prev == curr {
        return false;
    }
    if prev.is_empty() || curr.is_empty() {
        return prev.chars().count().max(curr.chars().count()) >= 2;
    }
    let a: Vec<char> = prev.chars().collect();
    let b: Vec<char> = curr.chars().collect();
    let len_diff = a.len().abs_diff(b.len());
    if len_diff >= 2 {
        return true;
    }
    // Count symmetric character multiset / positional mismatches.
    let mut diffs = len_diff;
    for (ca, cb) in a.iter().zip(b.iter()) {
        if ca != cb {
            diffs += 1;
            if diffs >= 2 {
                return true;
            }
        }
    }
    false
}

/// True when `ocr_boxes` contain explicit menu/dialog button labels indicating a normal UI screen
/// rather than a fullscreen movie/cutscene.
pub fn has_menu_or_button_ui(boxes: &[OcrBox]) -> bool {
    const MENU_TOKENS: &[&str] = &[
        "关闭",
        "返回",
        "取消",
        "确定",
        "决定",
        "确认",
        "菜单",
        "助战选择",
        "队伍编成",
        "开始任务",
        "行动力",
        "消耗AP",
        "消费AP",
        "重试",
        "御主任务",
        "礼物箱",
        "交换道具",
    ];
    boxes.iter().any(|b| {
        let t = b.text.trim();
        MENU_TOKENS.iter().any(|&tok| t == tok || t.contains(tok))
    })
}

/// True when `ocr_boxes` clearly represent a structured interactive UI screen rather than a
/// fullscreen movie/cutscene: either explicit menu/button tokens are present OR dense multi-box
/// UI text (`> 8` boxes) fills the screen (e.g. Servant Detail, Event Shop, Profile overlays).
pub fn is_structured_ui(boxes: &[OcrBox]) -> bool {
    has_menu_or_button_ui(boxes) || boxes.len() > DENSE_UI_BOX_THRESHOLD
}

/// True when OCR shows 1–4 subtitle lines strictly inside the lower cutscene subtitle band
/// (`y: 500..715, x: 100..1180`) with no top-bar header/buttons (`y < 140`).
pub fn has_bottom_subtitle(boxes: &[OcrBox]) -> bool {
    if boxes.is_empty() || boxes.len() > 6 || has_menu_or_button_ui(boxes) {
        return false;
    }
    let has_top_ui = boxes.iter().any(|b| b.cy() < 140.0);
    if has_top_ui {
        return false;
    }
    let mut subtitle_chars = 0usize;
    let mut subtitle_boxes = 0usize;
    for b in boxes {
        if in_bottom_subtitle_band(b) {
            let chars = b.text.trim().chars().count();
            if chars >= 2 {
                subtitle_boxes += 1;
                subtitle_chars += chars;
            }
        }
    }
    subtitle_boxes >= 1 && subtitle_chars >= 3
}

/// True when top+bottom cinema letterbox bars or left+right pillarbox bars are dark (`luma < 18`)
/// while the central viewport has active picture content (`center_luma >= 24`).
pub fn has_cinema_letterbox(frame: &RgbImage) -> bool {
    let (fw, fh) = frame.dimensions();
    if fw < 320 || fh < 180 {
        return false;
    }
    let band_mean = |x0: u32, y0: u32, x1: u32, y1: u32| -> f32 {
        let step_x = ((x1 - x0) / 24).max(1);
        let step_y = ((y1 - y0) / 8).max(1);
        let mut sum = 0u64;
        let mut cnt = 0u64;
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let p = frame.get_pixel(x, y).0;
                sum += (77u64 * p[0] as u64 + 150u64 * p[1] as u64 + 29u64 * p[2] as u64) >> 8;
                cnt += 1;
                x += step_x;
            }
            y += step_y;
        }
        if cnt == 0 { 0.0 } else { sum as f32 / cnt as f32 }
    };

    let center = band_mean(fw / 4, fh / 4, (fw * 3) / 4, (fh * 3) / 4);
    if center < 20.0 {
        return false;
    }
    let bar_h = (fh / 18).max(8);
    let top = band_mean(fw / 8, 0, (fw * 7) / 8, bar_h);
    let bottom = band_mean(fw / 8, fh - bar_h, (fw * 7) / 8, fh);
    if top < 18.0 && bottom < 18.0 {
        return true;
    }
    let bar_w = (fw / 18).max(12);
    let left = band_mean(0, fh / 8, bar_w, (fh * 7) / 8);
    let right = band_mean(fw - bar_w, fh / 8, fw, (fh * 7) / 8);
    left < 18.0 && right < 18.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn ob(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        }
    }

    fn solid_frame(v: u8) -> RgbImage {
        RgbImage::from_pixel(1280, 720, Rgb([v, v, v]))
    }

    #[test]
    fn active_cutscene_subtitles_and_motion_reset_static_streak_and_classify_as_movie() {
        let mut tracker = LivenessTracker::new();
        let subtitles = [
            "那就让你们见识一下吧。",
            "汝等旅程的终结。",
            "人类史的终焉。重新铸造这颗星辰的吾之伟业完成的瞬间！",
            "第三宝具，展开——",
        ];

        // Simulate 50 ticks (> standard unknown_limit = 35) of an active cutscene.
        for tick in 0..50u32 {
            // Subtle scene change every 4 ticks + advancing subtitle every 12 ticks.
            let shade = ((tick / 4) * 18 % 200 + 25) as u8;
            let frame = solid_frame(shade);
            let line = subtitles[(tick as usize / 12).min(subtitles.len() - 1)];
            let boxes = vec![ob(line, 440.0, 625.0, 840.0, 665.0)];
            let rep = tracker.observe(&frame, &boxes);
            assert!(rep.is_movie, "tick {tick} should classify as Movie");
            assert!(rep.has_bottom_subtitle);
            assert!(
                !tracker.should_stop(35),
                "active cutscene must not hit unknown_limit at tick {tick}: static={}",
                rep.static_streak
            );
        }
        assert_eq!(tracker.total_streak(), 50);
        assert!(tracker.static_streak() < 10);
    }

    #[test]
    fn static_unknown_menu_with_subtle_shimmer_still_stops_at_unknown_limit() {
        let mut tracker = LivenessTracker::new();
        let menu_boxes = vec![
            ob("关闭", 60.0, 20.0, 140.0, 60.0),
            ob("未知活动面板", 500.0, 180.0, 780.0, 220.0),
        ];

        // Even with +-3 luma breathing/particle shimmer, static_streak reaches 35 cleanly.
        for tick in 0..35u32 {
            let v = if tick % 2 == 0 { 80u8 } else { 83u8 };
            let frame = solid_frame(v);
            let rep = tracker.observe(&frame, &menu_boxes);
            assert!(!rep.is_alive, "tiny 3-luma shimmer must not spoof liveness");
            assert!(!rep.is_movie, "menu UI must never be misclassified as Movie");
        }
        assert_eq!(tracker.static_streak(), 35);
        assert!(tracker.should_stop(35));
    }

    #[test]
    fn real_goetia_regression_pack_recognizes_bottom_subtitle_cutscene() {
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796361013_unknown");
        if !pack_dir.is_dir() {
            return;
        }
        let sample = crate::regression_pack::load_regression_pack(&pack_dir).expect("load pack");
        let frame = image::open(sample.frame_path()).expect("open frame").to_rgb8();
        let boxes = if sample.ocr_boxes.is_empty() {
            // Fallback when running under sandbox without Vision OCR boxes recorded.
            vec![ob("第三宝具，展开——", 480.0, 625.0, 800.0, 665.0)]
        } else {
            sample.ocr_boxes
        };
        let mut tracker = LivenessTracker::new();
        let rep = tracker.observe(&frame, &boxes);
        assert!(rep.has_bottom_subtitle);
        assert!(rep.is_movie);
    }

    #[test]
    fn hard_safety_cap_stops_endless_animated_loop() {
        let mut tracker = LivenessTracker::new();
        for tick in 0..MAX_ACTIVE_CUTSCENE_TICKS {
            let frame = solid_frame(if tick % 2 == 0 { 30 } else { 180 });
            let rep = tracker.observe(&frame, &[]);
            if tick > 0 {
                assert!(rep.is_alive);
            }
        }
        assert!(tracker.should_stop(35));
    }

    #[test]
    fn blizzard_motion_with_ui_back_button_does_not_spoof_liveness() {
        let mut tracker = LivenessTracker::new();
        let ui_boxes = vec![
            ob("弥诺陶洛斯", 328.0, 18.0, 418.0, 38.0),
            ob("技击", 62.0, 522.0, 204.0, 610.0),
            ob("《返回", 1168.0, 672.0, 1232.0, 694.0),
        ];
        // Even under heavy animated blizzard/NP glow (step_mad = 180), presence of an interactive
        // UI button (`返回`) must never reset `static_streak` or keep the screen alive to 450 ticks.
        for tick in 0..35u32 {
            let frame = solid_frame(if tick % 2 == 0 { 30 } else { 210 });
            let rep = tracker.observe(&frame, &ui_boxes);
            assert!(!rep.is_alive, "UI-button screen must not spoof liveness at tick {tick}");
            assert!(!rep.is_movie);
        }
        assert_eq!(tracker.static_streak(), 35);
        assert!(tracker.should_stop(35));
    }

    #[test]
    fn dense_static_servant_detail_ocr_jitter_never_spoofs_movie() {
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796697886_unknown");
        let (frame, base_boxes) = if pack_dir.is_dir() {
            let sample = crate::regression_pack::load_regression_pack(&pack_dir).expect("load pack");
            let im = image::open(sample.frame_path()).expect("open frame").to_rgb8();
            (im, sample.ocr_boxes)
        } else {
            let boxes = vec![
                ob("能力", 550.0, 122.0, 622.0, 152.0),
                ob("新！", 722.0, 92.0, 764.0, 122.0),
                ob("资料", 746.0, 120.0, 820.0, 152.0),
                ob("战斗形象", 930.0, 122.0, 1038.0, 154.0),
                ob("语音", 1148.0, 122.0, 1220.0, 150.0),
                ob("等级", 756.0, 240.0, 800.0, 266.0),
                ob("90 /90", 812.0, 227.0, 928.0, 271.0),
                ob("生命 14,259", 762.0, 312.0, 888.0, 336.0),
                ob("标记", 10.0, 300.0, 54.0, 324.0),
                ob("持有技能", 514.0, 600.0, 604.0, 624.0),
            ];
            (solid_frame(90), boxes)
        };
        assert!(is_structured_ui(&base_boxes));
        assert!(!has_menu_or_button_ui(&base_boxes), "top-left 关闭 was missed in real sample");

        let mut tracker = LivenessTracker::new();
        for tick in 0..35u32 {
            let mut boxes = base_boxes.clone();
            // Reproduce exact Vision OCR jitter seen in logs/latest.log (L115491-L115511):
            // swapping box 0/1 order, flickering `新！` <-> `新1`, and dropping `标记`.
            if tick % 2 == 1 && boxes.len() >= 2 {
                boxes.swap(0, 1);
            }
            for b in &mut boxes {
                if b.text == "新！" && tick % 3 == 0 {
                    b.text = "新1".to_string();
                }
            }
            if tick % 2 == 0 {
                boxes.retain(|b| b.text != "标记");
            }
            let rep = tracker.observe(&frame, &boxes);
            assert!(!rep.is_alive, "dense static UI must not spoof is_alive at tick {tick}");
            assert!(!rep.is_movie, "dense static UI must not spoof Screen::Movie at tick {tick}");
            assert!(!rep.text_changed, "dense static UI must not spoof text_changed at tick {tick}");
        }
        assert_eq!(tracker.static_streak(), 35);
        assert!(tracker.should_stop(35));
    }

    #[test]
    fn sparse_static_modal_without_close_ocr_and_text_jitter_never_spoofs_movie() {
        let mut tracker = LivenessTracker::new();
        let frame = solid_frame(64);
        // 4-box unrecognized modal in upper/middle viewport (NO `关闭` button, NO bottom subtitle),
        // with heavy OCR jitter on every tick.
        for tick in 0..35u32 {
            let boxes = vec![
                ob("活动详情说明", 460.0, 110.0, 820.0, 148.0),
                ob(
                    if tick % 2 == 0 { "已解锁特殊关卡奖励" } else { "已解锁特珠关卡奖助12" },
                    340.0,
                    240.0,
                    920.0,
                    280.0,
                ),
                ob(
                    if tick % 3 == 0 { "期间限定" } else { "期问限走" },
                    520.0,
                    340.0,
                    740.0,
                    375.0,
                ),
            ];
            let rep = tracker.observe(&frame, &boxes);
            assert!(!rep.has_bottom_subtitle);
            assert!(!rep.is_alive, "sparse non-subtitle modal must not spoof is_alive at tick {tick}");
            assert!(!rep.is_movie, "sparse non-subtitle modal must not spoof Movie at tick {tick}");
        }
        assert_eq!(tracker.static_streak(), 35);
        assert!(tracker.should_stop(35));
    }

    #[test]
    fn multiline_frozen_subtitle_order_swap_does_not_reset_static_streak() {
        let mut tracker = LivenessTracker::new();
        let frame = solid_frame(20);
        let line1 = ob("人类史的终焉。", 440.0, 600.0, 840.0, 632.0);
        let line2 = ob("第三宝具，展开——", 440.0, 646.0, 840.0, 678.0);
        for tick in 0..35u32 {
            let boxes = if tick % 2 == 0 {
                vec![line1.clone(), line2.clone()]
            } else {
                vec![line2.clone(), line1.clone()]
            };
            let rep = tracker.observe(&frame, &boxes);
            assert!(rep.has_bottom_subtitle);
            assert!(rep.is_movie);
            assert!(!rep.text_changed, "reordered identical subtitles must not spoof progression");
            assert!(!rep.is_alive);
        }
        assert_eq!(tracker.static_streak(), 35);
        assert!(tracker.should_stop(35));
    }
}
