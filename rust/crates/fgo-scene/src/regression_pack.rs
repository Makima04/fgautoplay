//! One-click regression test pack exporter & offline replay helper (P0).
//!
//! Captures the current frame (`frame.png`), raw macOS Vision OCR boxes (`ocr_boxes.json`),
//! and FSM/tick diagnostic metadata (`meta.json`) into a self-contained directory under
//! `artifacts/regression/<timestamp>_<screen>/` so any live misclassification or `unknown_limit`
//! stop can be turned into a deterministic offline unit test in seconds.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fgo_detect::Screen;
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::ocr_screen::{OcrScreenHit, classify_ocr_boxes};
use crate::vision_ocr::OcrBox;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegressionMeta {
    pub timestamp_unix: u64,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub flow_state: String,
    pub detected_screen: Screen,
    #[serde(default)]
    pub ocr_hit_screen: Option<Screen>,
    #[serde(default)]
    pub ocr_hit_reason: Option<String>,
    #[serde(default)]
    pub ocr_hit_tap: Option<(i32, i32)>,
    #[serde(default)]
    pub act: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub recent_logs: Vec<String>,
    /// Optional ground-truth screen filled in by developer when turning a captured sample
    /// into a permanent regression assertion.
    #[serde(default)]
    pub expected_screen: Option<Screen>,
}

impl RegressionMeta {
    pub fn from_live(
        account: impl Into<String>,
        flow_state: impl Into<String>,
        detected_screen: Screen,
        ocr_hit: Option<&OcrScreenHit>,
        act: impl Into<String>,
        detail: impl Into<String>,
        stop_reason: Option<String>,
        recent_logs: Vec<String>,
    ) -> Self {
        let timestamp_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            timestamp_unix,
            account: account.into(),
            flow_state: flow_state.into(),
            detected_screen,
            ocr_hit_screen: ocr_hit.map(|h| h.screen),
            ocr_hit_reason: ocr_hit.map(|h| h.reason.to_string()),
            ocr_hit_tap: ocr_hit.and_then(|h| h.tap),
            act: act.into(),
            detail: detail.into(),
            stop_reason,
            recent_logs,
            expected_screen: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RegressionSample {
    pub dir: PathBuf,
    pub meta: RegressionMeta,
    pub ocr_boxes: Vec<OcrBox>,
}

impl RegressionSample {
    /// Replay the OCR-first classifier offline against the captured `ocr_boxes.json`.
    pub fn replay_classify(&self, allowed: &[Screen]) -> Option<OcrScreenHit> {
        classify_ocr_boxes(&self.ocr_boxes, allowed)
    }

    /// Path to the saved raw frame image inside this pack.
    pub fn frame_path(&self) -> PathBuf {
        self.dir.join("frame.png")
    }
}

fn sanitize_slug(s: &str) -> String {
    let slug: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('_');
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

fn unique_pack_dir(base_dir: &Path, timestamp_unix: u64, screen: Screen) -> PathBuf {
    let base_name = format!("{}_{}", timestamp_unix, sanitize_slug(screen.as_str()));
    let mut candidate = base_dir.join(&base_name);
    let mut suffix = 1u32;
    while candidate.exists() {
        candidate = base_dir.join(format!("{base_name}_{suffix}"));
        suffix += 1;
    }
    candidate
}

/// Export a self-contained regression pack (`frame.png`, `ocr_boxes.json`, `meta.json`)
/// under `base_dir` (typically `<project_root>/artifacts/regression`).
pub fn export_regression_pack(
    base_dir: &Path,
    frame: &RgbImage,
    ocr_boxes: &[OcrBox],
    meta: &RegressionMeta,
) -> io::Result<PathBuf> {
    fs::create_dir_all(base_dir)?;
    let dir = unique_pack_dir(base_dir, meta.timestamp_unix, meta.detected_screen);
    fs::create_dir_all(&dir)?;

    frame
        .save(dir.join("frame.png"))
        .map_err(|e| io::Error::other(format!("save frame.png failed: {e}")))?;

    let boxes_json = serde_json::to_string_pretty(ocr_boxes)
        .map_err(|e| io::Error::other(format!("serialize ocr_boxes failed: {e}")))?;
    fs::write(dir.join("ocr_boxes.json"), boxes_json)?;

    let meta_json = serde_json::to_string_pretty(meta)
        .map_err(|e| io::Error::other(format!("serialize meta.json failed: {e}")))?;
    fs::write(dir.join("meta.json"), meta_json)?;

    Ok(dir)
}

/// Load a previously exported regression pack for offline replay / regression testing.
pub fn load_regression_pack(dir: &Path) -> io::Result<RegressionSample> {
    let meta_raw = fs::read_to_string(dir.join("meta.json"))?;
    let meta: RegressionMeta = serde_json::from_str(&meta_raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let boxes_raw = fs::read_to_string(dir.join("ocr_boxes.json"))?;
    let ocr_boxes: Vec<OcrBox> = serde_json::from_str(&boxes_raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    Ok(RegressionSample {
        dir: dir.to_path_buf(),
        meta,
        ocr_boxes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fgo_detect::SCREEN_PRIORITY;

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

    #[test]
    fn export_and_replay_regression_pack_round_trip() {
        let base = std::env::temp_dir().join("fgo_autoplay_test_regression_pack");
        let _ = fs::remove_dir_all(&base);

        let frame = RgbImage::new(64, 36);
        let boxes = vec![
            ob("关闭", 40.0, 20.0, 140.0, 60.0),
            ob("御主任务", 210.0, 22.0, 360.0, 62.0),
            ob("已完成任务", 100.0, 200.0, 240.0, 240.0),
            ob("统一领取", 960.0, 640.0, 1180.0, 690.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY);
        let mut meta = RegressionMeta::from_live(
            "main_acc",
            "Navigating",
            Screen::Dialog,
            hit.as_ref(),
            "tap",
            "test_sample",
            Some("unknown_limit".to_string()),
            vec!["[T001] sample log".to_string()],
        );
        meta.timestamp_unix = 1_733_280_000;
        meta.expected_screen = Some(Screen::Dialog);

        let saved_dir = export_regression_pack(&base, &frame, &boxes, &meta).expect("export pack");
        let saved_dir_2 =
            export_regression_pack(&base, &frame, &boxes, &meta).expect("export duplicate ts");
        assert_ne!(saved_dir, saved_dir_2, "duplicate timestamps must not overwrite");

        let sample = load_regression_pack(&saved_dir).expect("load pack");
        assert!(sample.frame_path().is_file());
        assert_eq!(sample.meta, meta);
        assert_eq!(sample.ocr_boxes.len(), boxes.len());

        let replayed = sample
            .replay_classify(SCREEN_PRIORITY)
            .expect("replay should classify master mission close");
        assert_eq!(replayed.screen, Screen::Dialog);
        assert_eq!(replayed.reason, "ocr_dialog_master_mission_close");
        assert_eq!(replayed.tap, Some((90, 40)));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn export_regression_pack_real_map_screenshot() {
        let img_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/03_map.png");
        if !img_path.is_file() {
            return;
        }
        let img = image::open(&img_path).expect("open 03_map.png").to_rgb8();
        let boxes = crate::vision_ocr::ocr_image(&img);
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY);
        let meta = RegressionMeta::from_live(
            "regression_test",
            "Navigating",
            hit.as_ref().map(|h| h.screen).unwrap_or(Screen::StoryMap),
            hit.as_ref(),
            "map_inspect",
            "03_map.png real sample",
            None,
            vec![],
        );

        let base = std::env::temp_dir().join("fgo_autoplay_test_regression_real_map");
        let _ = fs::remove_dir_all(&base);
        let dir = export_regression_pack(&base, &img, &boxes, &meta).expect("export real map");
        let loaded = load_regression_pack(&dir).expect("reload real map");
        assert!(loaded.frame_path().is_file());
        assert_eq!(loaded.ocr_boxes.len(), boxes.len());
        let _ = fs::remove_dir_all(&base);
    }
}
