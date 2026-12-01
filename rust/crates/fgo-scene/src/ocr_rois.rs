//! Configurable logical 1280×720 battle OCR regions (`config/ocr_rois.json`)
//! with interactive GUI calibration & live OCR test helpers.

use std::fs;
use std::path::Path;

use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::vision_ocr::{
    ocr_int_roi, ocr_np_roi, ocr_roi, ocr_stage_pair_roi, parse_int_digits, parse_np_percent,
    parse_stage_pair,
};

pub const DEFAULT_SERVANT_NP_ROIS: [[u32; 4]; 3] = [
    [214, 654, 296, 679],
    [532, 654, 614, 679],
    [850, 654, 932, 679],
];

pub const DEFAULT_SERVANT_HP_ROIS: [[u32; 4]; 3] = [
    [200, 620, 293, 644],
    [517, 620, 610, 644],
    [834, 620, 927, 644],
];

pub const DEFAULT_ENEMY_HP_ROIS: [[u32; 4]; 3] = [
    [100, 40, 222, 65],
    [350, 40, 472, 65],
    [600, 40, 722, 65],
];

pub const DEFAULT_STAGE_PAIR_ROI: [u32; 4] = [880, 10, 940, 40];

fn default_servant_np() -> [[u32; 4]; 3] {
    DEFAULT_SERVANT_NP_ROIS
}

fn default_servant_hp() -> [[u32; 4]; 3] {
    DEFAULT_SERVANT_HP_ROIS
}

fn default_enemy_hp() -> [[u32; 4]; 3] {
    DEFAULT_ENEMY_HP_ROIS
}

fn default_stage_pair() -> [u32; 4] {
    DEFAULT_STAGE_PAIR_ROI
}

/// Logical 1280×720 `[x0, y0, x1, y1]` OCR regions used during battle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrRoiConfig {
    #[serde(default = "default_servant_np")]
    pub servant_np: [[u32; 4]; 3],
    #[serde(default = "default_servant_hp")]
    pub servant_hp: [[u32; 4]; 3],
    #[serde(default = "default_enemy_hp")]
    pub enemy_hp: [[u32; 4]; 3],
    #[serde(default = "default_stage_pair")]
    pub stage_pair: [u32; 4],
}

impl Default for OcrRoiConfig {
    fn default() -> Self {
        Self {
            servant_np: DEFAULT_SERVANT_NP_ROIS,
            servant_hp: DEFAULT_SERVANT_HP_ROIS,
            enemy_hp: DEFAULT_ENEMY_HP_ROIS,
            stage_pair: DEFAULT_STAGE_PAIR_ROI,
        }
    }
}

fn sanitize_rect(r: [u32; 4], fallback: [u32; 4]) -> [u32; 4] {
    let x0 = r[0].min(r[2]).min(1280);
    let x1 = r[0].max(r[2]).min(1280);
    let y0 = r[1].min(r[3]).min(720);
    let y1 = r[1].max(r[3]).min(720);
    if x1.saturating_sub(x0) < 8 || y1.saturating_sub(y0) < 8 {
        fallback
    } else {
        [x0, y0, x1, y1]
    }
}

impl OcrRoiConfig {
    pub fn sanitized(mut self) -> Self {
        for i in 0..3 {
            self.servant_np[i] = sanitize_rect(self.servant_np[i], DEFAULT_SERVANT_NP_ROIS[i]);
            self.servant_hp[i] = sanitize_rect(self.servant_hp[i], DEFAULT_SERVANT_HP_ROIS[i]);
            self.enemy_hp[i] = sanitize_rect(self.enemy_hp[i], DEFAULT_ENEMY_HP_ROIS[i]);
        }
        self.stage_pair = sanitize_rect(self.stage_pair, DEFAULT_STAGE_PAIR_ROI);
        self
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(&self.clone().sanitized())
            .map_err(std::io::Error::other)?;
        fs::write(path, body)
    }
}

/// Interactive selector for calibrating any battle OCR ROI in the GUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoiTarget {
    ServantNp(usize),
    ServantHp(usize),
    EnemyHp(usize),
    StagePair,
}

impl RoiTarget {
    pub const ALL: &'static [RoiTarget] = &[
        RoiTarget::ServantNp(0),
        RoiTarget::ServantNp(1),
        RoiTarget::ServantNp(2),
        RoiTarget::ServantHp(0),
        RoiTarget::ServantHp(1),
        RoiTarget::ServantHp(2),
        RoiTarget::EnemyHp(0),
        RoiTarget::EnemyHp(1),
        RoiTarget::EnemyHp(2),
        RoiTarget::StagePair,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            RoiTarget::ServantNp(0) => "NP1",
            RoiTarget::ServantNp(1) => "NP2",
            RoiTarget::ServantNp(2) => "NP3",
            RoiTarget::ServantHp(0) => "我HP1",
            RoiTarget::ServantHp(1) => "我HP2",
            RoiTarget::ServantHp(2) => "我HP3",
            RoiTarget::EnemyHp(0) => "敌HP1",
            RoiTarget::EnemyHp(1) => "敌HP2",
            RoiTarget::EnemyHp(2) => "敌HP3",
            RoiTarget::StagePair => "波次",
            _ => "ROI",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RoiTarget::ServantNp(0) => "NP1 (1号位)",
            RoiTarget::ServantNp(1) => "NP2 (2号位)",
            RoiTarget::ServantNp(2) => "NP3 (3号位)",
            RoiTarget::ServantHp(0) => "我方HP1",
            RoiTarget::ServantHp(1) => "我方HP2",
            RoiTarget::ServantHp(2) => "我方HP3",
            RoiTarget::EnemyHp(0) => "敌方HP1",
            RoiTarget::EnemyHp(1) => "敌方HP2",
            RoiTarget::EnemyHp(2) => "敌方HP3",
            RoiTarget::StagePair => "波次 (1/3)",
            _ => "ROI",
        }
    }

    pub fn get(self, cfg: &OcrRoiConfig) -> [u32; 4] {
        match self {
            RoiTarget::ServantNp(i) => cfg.servant_np[i.min(2)],
            RoiTarget::ServantHp(i) => cfg.servant_hp[i.min(2)],
            RoiTarget::EnemyHp(i) => cfg.enemy_hp[i.min(2)],
            RoiTarget::StagePair => cfg.stage_pair,
        }
    }

    pub fn set(self, cfg: &mut OcrRoiConfig, rect: [u32; 4]) {
        let fallback = self.get(&OcrRoiConfig::default());
        let clean = sanitize_rect(rect, fallback);
        match self {
            RoiTarget::ServantNp(i) => cfg.servant_np[i.min(2)] = clean,
            RoiTarget::ServantHp(i) => cfg.servant_hp[i.min(2)] = clean,
            RoiTarget::EnemyHp(i) => cfg.enemy_hp[i.min(2)] = clean,
            RoiTarget::StagePair => cfg.stage_pair = clean,
        }
    }

    /// Run live Vision OCR on `frame` for this target ROI and return `(raw_text, parsed_summary)`.
    pub fn test_ocr(self, cfg: &OcrRoiConfig, frame: &RgbImage) -> (String, String) {
        let r = self.get(cfg);
        let scale = if matches!(self, RoiTarget::StagePair) { 3 } else { 2 };
        let boxes = ocr_roi(frame, r[0], r[1], r[2], r[3], scale);
        let raw: String = boxes.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" ");
        let parsed = match self {
            RoiTarget::ServantNp(_) => {
                let v = parse_np_percent(&raw)
                    .or_else(|| ocr_np_roi(frame, r[0], r[1], r[2], r[3], 2));
                v.map(|n| format!("{n}%")).unwrap_or_else(|| "未识别".into())
            }
            RoiTarget::ServantHp(_) | RoiTarget::EnemyHp(_) => {
                let v = parse_int_digits(&raw, 0, 9_999_999)
                    .or_else(|| ocr_int_roi(frame, r[0], r[1], r[2], r[3], 2, 0, 9_999_999));
                v.map(|n| format!("{n}")).unwrap_or_else(|| "未识别".into())
            }
            RoiTarget::StagePair => {
                let pair = parse_stage_pair(&raw).unwrap_or_else(|| ocr_stage_pair_roi(frame, r));
                format!("{}/{}", pair.0, pair.1)
            }
        };
        (raw, parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_config_defaults_and_sanitizes_inverted_or_tiny_rects() {
        let mut cfg = OcrRoiConfig::default();
        // Inverted corners should normalize cleanly.
        RoiTarget::ServantNp(2).set(&mut cfg, [935, 680, 848, 653]);
        assert_eq!(cfg.servant_np[2], [848, 653, 935, 680]);
        // Tiny (<8px) drag should fall back to default rather than breaking OCR.
        RoiTarget::ServantNp(2).set(&mut cfg, [850, 654, 853, 656]);
        assert_eq!(cfg.servant_np[2], DEFAULT_SERVANT_NP_ROIS[2]);
    }
}
