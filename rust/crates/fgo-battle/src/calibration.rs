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

use crate::skill_effects::find_exact_profile;

const FC_MIN: f64 = 0.50;
const FC_MAX: f64 = 4.50;
const FC_ALPHA: f64 = 0.20;
const FC_HIGH_ALPHA: f64 = 0.35;

const NP_DMG_MIN: f64 = 0.55;
const NP_DMG_MAX: f64 = 6.00;
const NP_DMG_ALPHA: f64 = 0.25;
const NP_DMG_HIGH_ALPHA: f64 = 0.35;

const NP_REFUND_MIN: f64 = 0.40;
const NP_REFUND_MAX: f64 = 2.50;
const NP_REFUND_ALPHA: f64 = 0.25;

/// Bump whenever simulator physics or calibration denominator changes so stale cached
/// multipliers from older models reset cleanly to `1.0` instead of double-counting buffs.
pub const CALIBRATION_SCHEMA_VERSION: u32 = 2;

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BattleCalibration {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default = "default_one")]
    pub facecard_dmg_scale: f64,
    #[serde(default)]
    pub facecard_samples: u32,
    #[serde(default)]
    pub facecard_scale_by_servant: BTreeMap<i32, f64>,
    #[serde(default)]
    pub facecard_samples_by_servant: BTreeMap<i32, u32>,
    #[serde(default)]
    pub np_dmg_scale: BTreeMap<i32, f64>,
    #[serde(default)]
    pub np_dmg_samples: BTreeMap<i32, u32>,
    #[serde(default)]
    pub np_refund_scale: BTreeMap<i32, f64>,
    #[serde(default)]
    pub np_refund_samples: BTreeMap<i32, u32>,
    /// Transient 2-sample confirmation gates for high-ratio observations (e.g. Grand Duel /
    /// event powermod 4x-12x damage), preventing single-frame OCR glitches while allowing
    /// consistent high-damage regimes to calibrate smoothly.
    #[serde(skip)]
    pending_high_fc_ratio: Option<f64>,
    #[serde(skip)]
    pending_high_fc_by_servant: BTreeMap<i32, f64>,
    #[serde(skip)]
    pending_high_np_ratio: BTreeMap<i32, f64>,
}

impl Default for BattleCalibration {
    fn default() -> Self {
        Self {
            schema_version: CALIBRATION_SCHEMA_VERSION,
            facecard_dmg_scale: 1.0,
            facecard_samples: 0,
            facecard_scale_by_servant: BTreeMap::new(),
            facecard_samples_by_servant: BTreeMap::new(),
            np_dmg_scale: BTreeMap::new(),
            np_dmg_samples: BTreeMap::new(),
            np_refund_scale: BTreeMap::new(),
            np_refund_samples: BTreeMap::new(),
            pending_high_fc_ratio: None,
            pending_high_fc_by_servant: BTreeMap::new(),
            pending_high_np_ratio: BTreeMap::new(),
        }
    }
}

impl BattleCalibration {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut cal = serde_json::from_str::<Self>(&raw).unwrap_or_default();
        if cal.schema_version < CALIBRATION_SCHEMA_VERSION {
            return Self::default();
        }
        cal.sanitize();
        cal
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut stamped = self.clone();
        stamped.schema_version = CALIBRATION_SCHEMA_VERSION;
        let body = serde_json::to_string_pretty(&stamped)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        fs::write(path, body)
    }

    fn sanitize(&mut self) {
        if !self.facecard_dmg_scale.is_finite() {
            self.facecard_dmg_scale = 1.0;
        }
        self.facecard_dmg_scale = self.facecard_dmg_scale.clamp(FC_MIN, FC_MAX);
        // Strip any support-NP servants (np_type == 2, e.g. Castoria #284) from NP damage calibration.
        let is_support_np = |sid: &i32| find_exact_profile(*sid).is_some_and(|p| p.np_type == 2);
        self.np_dmg_scale.retain(|sid, _| !is_support_np(sid));
        self.np_dmg_samples.retain(|sid, _| !is_support_np(sid));
        for v in self.facecard_scale_by_servant.values_mut() {
            *v = if v.is_finite() {
                v.clamp(FC_MIN, FC_MAX)
            } else {
                1.0
            };
        }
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

    pub fn facecard_scale_for(&self, servant_id: i32) -> f64 {
        if servant_id <= 0 {
            return self.facecard_scale();
        }
        self.facecard_scale_by_servant
            .get(&servant_id)
            .copied()
            .unwrap_or_else(|| self.facecard_scale())
            .clamp(FC_MIN, FC_MAX)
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
        let alpha = if (0.30..=3.50).contains(&ratio) {
            self.pending_high_fc_ratio = None;
            FC_ALPHA
        } else if (3.50..=10.0).contains(&ratio) {
            if self.pending_high_fc_ratio.take().is_some() {
                FC_HIGH_ALPHA
            } else {
                self.pending_high_fc_ratio = Some(ratio);
                return false;
            }
        } else {
            self.pending_high_fc_ratio = None;
            return false;
        };
        let cur = self.facecard_scale();
        let implied = (cur * ratio).clamp(FC_MIN, FC_MAX);
        self.facecard_dmg_scale = ((1.0 - alpha) * cur + alpha * implied).clamp(FC_MIN, FC_MAX);
        self.facecard_samples = self.facecard_samples.saturating_add(1);
        true
    }

    /// Update per-servant facecard damage multiplier when a turn's non-NP damage comes from
    /// a single servant (e.g. Brave chain, card lock, or Support NP + 2 same-servant cards).
    pub fn observe_facecard_damage_for(
        &mut self,
        servant_id: i32,
        actual_eff: i32,
        pred_eff: i32,
    ) -> bool {
        if servant_id <= 0 || actual_eff <= 0 || pred_eff < 3_000 {
            return false;
        }
        let ratio = (actual_eff as f64) / (pred_eff as f64);
        let alpha = if (0.30..=4.00).contains(&ratio) {
            self.pending_high_fc_by_servant.remove(&servant_id);
            FC_ALPHA
        } else if (4.00..=10.0).contains(&ratio) {
            if self.pending_high_fc_by_servant.remove(&servant_id).is_some() {
                FC_HIGH_ALPHA
            } else {
                self.pending_high_fc_by_servant.insert(servant_id, ratio);
                return false;
            }
        } else {
            self.pending_high_fc_by_servant.remove(&servant_id);
            return false;
        };
        let cur = self.facecard_scale_for(servant_id);
        let implied = (cur * ratio).clamp(FC_MIN, FC_MAX);
        let next = ((1.0 - alpha) * cur + alpha * implied).clamp(FC_MIN, FC_MAX);
        self.facecard_scale_by_servant.insert(servant_id, next);
        *self
            .facecard_samples_by_servant
            .entry(servant_id)
            .or_insert(0) += 1;
        true
    }

    /// Update per-servant NP damage multiplier from a single-NP turn observation.
    /// `pred_dmg` is expected to already include the current `np_dmg_scale(servant_id)`.
    pub fn observe_np_damage(&mut self, servant_id: i32, actual_dmg: i32, pred_dmg: i32) -> bool {
        if servant_id <= 0 || actual_dmg <= 0 || pred_dmg < 10_000 {
            return false;
        }
        if find_exact_profile(servant_id).is_some_and(|p| p.np_type == 2) {
            return false;
        }
        let ratio = (actual_dmg as f64) / (pred_dmg as f64);
        let alpha = if (0.25..=4.00).contains(&ratio) {
            self.pending_high_np_ratio.remove(&servant_id);
            NP_DMG_ALPHA
        } else if (4.00..=12.0).contains(&ratio) {
            if self.pending_high_np_ratio.remove(&servant_id).is_some() {
                NP_DMG_HIGH_ALPHA
            } else {
                self.pending_high_np_ratio.insert(servant_id, ratio);
                return false;
            }
        } else {
            self.pending_high_np_ratio.remove(&servant_id);
            return false;
        };
        let cur = self.np_dmg_scale(servant_id);
        let implied = (cur * ratio).clamp(NP_DMG_MIN, NP_DMG_MAX);
        let next = ((1.0 - alpha) * cur + alpha * implied).clamp(NP_DMG_MIN, NP_DMG_MAX);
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
        let mut srv_parts = Vec::new();
        for sid in field_servants {
            if sid <= 0 {
                continue;
            }
            let dmg = self.np_dmg_scale.get(&sid).copied();
            let rf = self.np_refund_scale.get(&sid).copied();
            let fc = self.facecard_scale_by_servant.get(&sid).copied();
            let mut tags = Vec::new();
            if let Some(d) = dmg {
                tags.push(format!("{d:.2}x"));
            }
            if let Some(f) = fc {
                tags.push(format!("fc{f:.2}x"));
            }
            if let Some(r) = rf {
                tags.push(format!("rf{r:.2}x"));
            }
            if !tags.is_empty() {
                srv_parts.push(format!("{sid}:{}", tags.join("/")));
            }
        }
        if srv_parts.is_empty() && self.facecard_samples == 0 {
            return String::new();
        }
        if srv_parts.is_empty() {
            format!("cal(fc={:.2}x)", self.facecard_scale())
        } else {
            format!("cal(fc={:.2}x np=[{}])", self.facecard_scale(), srv_parts.join(","))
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
        assert!(!cal.observe_np_damage(284, 120_000, 40_000)); // Castoria support NP (np_type=2)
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

    #[test]
    fn per_servant_facecard_calibration_learns_independently_and_loads_legacy_json() {
        let mut cal = BattleCalibration::default();
        for _ in 0..16 {
            let cur = cal.facecard_scale_for(444);
            let pred = (30_000.0 * cur).round() as i32;
            assert!(cal.observe_facecard_damage_for(444, 60_000, pred));
        }
        let s444 = cal.facecard_scale_for(444);
        assert!(
            (1.80..=2.10).contains(&s444),
            "per-servant facecard scale should exceed legacy 1.50 cap and converge near 2.0x, got {s444:.3}"
        );
        // Other servants fall back cleanly to global scale without cross-contamination.
        assert!((cal.facecard_scale_for(418) - 1.0).abs() < 1e-6);
        assert!((cal.facecard_scale_for(284) - 1.0).abs() < 1e-6);
        let summary = cal.compact_summary([418, 284, 444]);
        assert!(summary.contains("444:fc"), "expected 444 per-servant fc in summary: {summary}");

        // Legacy calibration.json without `facecard_scale_by_servant` deserializes cleanly.
        let legacy_json = r#"{"facecard_dmg_scale":1.25,"facecard_samples":5,"np_dmg_scale":{},"np_dmg_samples":{},"np_refund_scale":{},"np_refund_samples":{}}"#;
        let legacy: BattleCalibration = serde_json::from_str(legacy_json).unwrap();
        assert!((legacy.facecard_scale_for(444) - 1.25).abs() < 1e-6);
        assert!((legacy.facecard_scale_for(284) - 1.25).abs() < 1e-6);
    }

    #[test]
    fn stale_schema_version_file_resets_cleanly_on_load_and_persists_v2() {
        let dir = std::env::temp_dir().join("fgo_cal_schema_test");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("cal_v1.json");
        // Write pre-v2 poisoned calibration file (no `schema_version`, inflated #444 1.62x & fc 0.51x).
        let stale = r#"{"facecard_dmg_scale":0.51,"facecard_samples":100,"np_dmg_scale":{"444":1.62},"np_dmg_samples":{"444":48}}"#;
        fs::write(&path, stale).unwrap();

        let loaded = BattleCalibration::load(&path);
        assert_eq!(loaded.schema_version, CALIBRATION_SCHEMA_VERSION);
        assert!((loaded.facecard_scale() - 1.0).abs() < 1e-6, "stale v1 file must reset facecard_scale to 1.0");
        assert!((loaded.np_dmg_scale(444) - 1.0).abs() < 1e-6, "stale v1 file must reset #444 np_dmg_scale to 1.0");

        let mut fresh = loaded;
        assert!(fresh.observe_np_damage(444, 120_000, 100_000));
        fresh.save(&path).unwrap();
        let reloaded = BattleCalibration::load(&path);
        assert_eq!(reloaded.schema_version, CALIBRATION_SCHEMA_VERSION);
        assert!(reloaded.np_dmg_scale(444) > 1.04, "saved v2 calibration must reload cleanly");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn high_ratio_requires_two_consecutive_observations_and_climbs_above_legacy_cap() {
        let mut cal = BattleCalibration::default();
        // Single 5.0x spike is treated as a possible OCR glitch and rejected.
        assert!(!cal.observe_np_damage(385, 500_000, 100_000));
        assert!((cal.np_dmg_scale(385) - 1.0).abs() < 1e-6);

        // Second consecutive 5.0x observation confirms a real high-bonus regime (e.g. Grand Duel).
        assert!(cal.observe_np_damage(385, 500_000, 100_000));
        assert!(cal.np_dmg_scale(385) > 2.0);

        // Continued 5.0x real damage converges above the old 2.50x cap toward 5.0x.
        for _ in 0..10 {
            let cur = cal.np_dmg_scale(385);
            let pred = (100_000.0 * cur).round() as i32;
            let _ = cal.observe_np_damage(385, 500_000, pred);
        }
        assert!(
            cal.np_dmg_scale(385) > 4.2,
            "expected convergence near 5.0x, got {:.3}",
            cal.np_dmg_scale(385)
        );
    }
}
