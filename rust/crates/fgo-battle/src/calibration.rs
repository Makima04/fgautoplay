//! Online Adaptive MPC model calibration for general main-story pushing.
//!
//! Learns per-servant NP damage & NP refund multipliers plus a global facecard damage multiplier
//! via bounded Exponential Moving Average (EMA) updates from live `dmg_check` observations,
//! absorbing unmodeled class passives, trait bonuses, roll bias, and refund variance across quests.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

const FC_MIN: f64 = 0.50;
const FC_MAX: f64 = 1.50;
const FC_ALPHA: f64 = 0.20;

const NP_DMG_MIN: f64 = 0.55;
const NP_DMG_MAX: f64 = 2.50;
const NP_DMG_ALPHA: f64 = 0.25;

const NP_REFUND_MIN: f64 = 0.40;
const NP_REFUND_MAX: f64 = 2.50;
const NP_REFUND_ALPHA: f64 = 0.25;

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BattleCalibration {
    #[serde(default = "default_one")]
    pub facecard_dmg_scale: f64,
    #[serde(default)]
    pub facecard_samples: u32,
    #[serde(default)]
    pub np_dmg_scale: BTreeMap<i32, f64>,
    #[serde(default)]
    pub np_dmg_samples: BTreeMap<i32, u32>,
    #[serde(default)]
    pub np_refund_scale: BTreeMap<i32, f64>,
    #[serde(default)]
    pub np_refund_samples: BTreeMap<i32, u32>,
}

impl Default for BattleCalibration {
    fn default() -> Self {
        Self {
            facecard_dmg_scale: 1.0,
            facecard_samples: 0,
            np_dmg_scale: BTreeMap::new(),
            np_dmg_samples: BTreeMap::new(),
            np_refund_scale: BTreeMap::new(),
            np_refund_samples: BTreeMap::new(),
        }
    }
}

impl BattleCalibration {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut cal = serde_json::from_str::<Self>(&raw).unwrap_or_default();
        cal.sanitize();
        cal
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        fs::write(path, body)
    }

    fn sanitize(&mut self) {
        if !self.facecard_dmg_scale.is_finite() {
            self.facecard_dmg_scale = 1.0;
        }
        self.facecard_dmg_scale = self.facecard_dmg_scale.clamp(FC_MIN, FC_MAX);
        for v in self.np_dmg_scale.values_mut() {
            *v = if v.is_finite() {
                v.clamp(NP_DMG_MIN, NP_DMG_MAX)
            } else {
                1.0
            };
        }
        for v in self.np_refund_scale.values_mut() {
            *v = if v.is_finite() {
                v.clamp(NP_REFUND_MIN, NP_REFUND_MAX)
            } else {
                1.0
            };
        }
    }

    pub fn facecard_scale(&self) -> f64 {
        self.facecard_dmg_scale.clamp(FC_MIN, FC_MAX)
    }

    pub fn np_dmg_scale(&self, servant_id: i32) -> f64 {
        if servant_id <= 0 {
            return 1.0;
        }
        self.np_dmg_scale
            .get(&servant_id)
            .copied()
            .unwrap_or(1.0)
            .clamp(NP_DMG_MIN, NP_DMG_MAX)
    }

    pub fn np_refund_scale(&self, servant_id: i32) -> f64 {
        if servant_id <= 0 {
            return 1.0;
        }
        self.np_refund_scale
            .get(&servant_id)
            .copied()
            .unwrap_or(1.0)
            .clamp(NP_REFUND_MIN, NP_REFUND_MAX)
    }

    /// Update global facecard damage multiplier from a no-NP, same-wave HP delta observation.
    /// `pred_eff` is expected to already include the current `facecard_dmg_scale`.
    pub fn observe_facecard_damage(&mut self, actual_eff: i32, pred_eff: i32) -> bool {
        if actual_eff <= 0 || pred_eff < 3_000 {
            return false;
        }
        let ratio = (actual_eff as f64) / (pred_eff as f64);
        if !(0.30..=3.00).contains(&ratio) {
            return false;
        }
        let cur = self.facecard_scale();
        let implied = (cur * ratio).clamp(FC_MIN, FC_MAX);
        self.facecard_dmg_scale = ((1.0 - FC_ALPHA) * cur + FC_ALPHA * implied).clamp(FC_MIN, FC_MAX);
        self.facecard_samples = self.facecard_samples.saturating_add(1);
        true
    }

    /// Update per-servant NP damage multiplier from a single-NP turn observation.
    /// `pred_dmg` is expected to already include the current `np_dmg_scale(servant_id)`.
    pub fn observe_np_damage(&mut self, servant_id: i32, actual_dmg: i32, pred_dmg: i32) -> bool {
        if servant_id <= 0 || actual_dmg <= 0 || pred_dmg < 10_000 {
            return false;
        }
        let ratio = (actual_dmg as f64) / (pred_dmg as f64);
        if !(0.25..=4.00).contains(&ratio) {
            return false;
        }
        let cur = self.np_dmg_scale(servant_id);
        let implied = (cur * ratio).clamp(NP_DMG_MIN, NP_DMG_MAX);
        let next = ((1.0 - NP_DMG_ALPHA) * cur + NP_DMG_ALPHA * implied).clamp(NP_DMG_MIN, NP_DMG_MAX);
        self.np_dmg_scale.insert(servant_id, next);
        *self.np_dmg_samples.entry(servant_id).or_insert(0) += 1;
        true
    }

    /// Update per-servant NP refund multiplier from a single-NP turn's observed next-turn NP.
    /// `pred_refund` is expected to already include the current `np_refund_scale(servant_id)`.
    pub fn observe_np_refund(&mut self, servant_id: i32, actual_np: i32, pred_refund: i32) -> bool {
        if servant_id <= 0 || pred_refund < 5 || !(1..=200).contains(&actual_np) {
            return false;
        }
        let ratio = (actual_np as f64) / (pred_refund as f64);
        if !(0.25..=4.00).contains(&ratio) {
            return false;
        }
        let cur = self.np_refund_scale(servant_id);
        let implied = (cur * ratio).clamp(NP_REFUND_MIN, NP_REFUND_MAX);
        let next = ((1.0 - NP_REFUND_ALPHA) * cur + NP_REFUND_ALPHA * implied)
            .clamp(NP_REFUND_MIN, NP_REFUND_MAX);
        self.np_refund_scale.insert(servant_id, next);
        *self.np_refund_samples.entry(servant_id).or_insert(0) += 1;
        true
    }

    /// Compact diagnostic summary for `latest.log` (`cal(fc=0.78x np=[355:1.64x/rf1.30x])`).
    pub fn compact_summary(&self, field_servants: [i32; 3]) -> String {
        let mut np_parts = Vec::new();
        for sid in field_servants {
            if sid <= 0 {
                continue;
            }
            let dmg = self.np_dmg_scale.get(&sid).copied();
            let rf = self.np_refund_scale.get(&sid).copied();
            match (dmg, rf) {
                (Some(d), Some(r)) => np_parts.push(format!("{sid}:{d:.2}x/rf{r:.2}x")),
                (Some(d), None) => np_parts.push(format!("{sid}:{d:.2}x")),
                (None, Some(r)) => np_parts.push(format!("{sid}:rf{r:.2}x")),
                (None, None) => {}
            }
        }
        if np_parts.is_empty() && self.facecard_samples == 0 {
            return String::new();
        }
        if np_parts.is_empty() {
            format!("cal(fc={:.2}x)", self.facecard_scale())
        } else {
            format!("cal(fc={:.2}x np=[{}])", self.facecard_scale(), np_parts.join(","))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ema_updates_converge_monotonically_and_respect_bounds() {
        let mut cal = BattleCalibration::default();

        // Repeated 2.0x true NP damage observations (simulated pred already multiplied by cur scale).
        for _ in 0..12 {
            let cur = cal.np_dmg_scale(355);
            let pred = (300_000.0 * cur).round() as i32;
            assert!(cal.observe_np_damage(355, 600_000, pred));
        }
        let s_np = cal.np_dmg_scale(355);
        assert!((1.85..=2.05).contains(&s_np), "expected ~2.0x, got {s_np:.3}");

        // Repeated 0.70x true facecard damage observations.
        for _ in 0..12 {
            let cur = cal.facecard_scale();
            let pred = (50_000.0 * cur).round() as i32;
            assert!(cal.observe_facecard_damage(35_000, pred));
        }
        let s_fc = cal.facecard_scale();
        assert!((0.68..=0.76).contains(&s_fc), "expected ~0.70x, got {s_fc:.3}");

        // Repeated 1.50x true NP refund observations.
        for _ in 0..12 {
            let cur = cal.np_refund_scale(355);
            let pred = (40.0 * cur).round() as i32;
            assert!(cal.observe_np_refund(355, 60, pred));
        }
        let s_rf = cal.np_refund_scale(355);
        assert!((1.42..=1.55).contains(&s_rf), "expected ~1.50x, got {s_rf:.3}");
    }

    #[test]
    fn rejects_outliers_zero_damage_and_invalid_servants() {
        let mut cal = BattleCalibration::default();
        assert!(!cal.observe_np_damage(0, 100_000, 100_000));
        assert!(!cal.observe_np_damage(355, 0, 100_000)); // invul/evade 0-dmg frame
        assert!(!cal.observe_np_damage(355, 10_000, 100_000)); // 0.10x outlier
        assert!(!cal.observe_np_damage(355, 500_000, 100_000)); // 5.0x OCR glitch
        assert!(!cal.observe_facecard_damage(0, 40_000));
        assert!(!cal.observe_facecard_damage(200_000, 40_000)); // 5.0x outlier
        assert!(!cal.observe_np_refund(355, 0, 40));
        assert!(!cal.observe_np_refund(355, 250, 40)); // > 200%
        assert_eq!(cal.np_dmg_scale(355), 1.0);
        assert_eq!(cal.facecard_scale(), 1.0);
        assert_eq!(cal.np_refund_scale(355), 1.0);
    }

    #[test]
    fn json_roundtrip_preserves_calibration_and_sanitizes_bounds() {
        let mut cal = BattleCalibration::default();
        cal.observe_np_damage(355, 540_000, 300_000);
        cal.observe_facecard_damage(28_000, 40_000);
        cal.observe_np_refund(355, 60, 40);

        let json = serde_json::to_string_pretty(&cal).unwrap();
        let loaded: BattleCalibration = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded, cal);
        let summary = loaded.compact_summary([418, 284, 355]);
        assert!(summary.contains("fc=") && summary.contains("355:"), "got: {summary}");
    }
}
