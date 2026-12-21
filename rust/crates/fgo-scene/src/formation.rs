//! Formation-screen (`队伍确认`) frontline servant panel OCR reader, CE visual matcher & RosterCache.
//!
//! Reads the 3 frontline slots (`第一` / `第二` / `第三`) on a 1280×720 normalized frame
//! right before tapping `开始任务`:
//! - Real servant level (e.g. Lv.60 / Lv.100 / Lv.120)
//! - Real total HP & ATK (already includes Grails, Gold Fous, and equipped CE ATK!)
//! - Craft Essence visual recognition (`assets/cn/ce/*.png`, e.g. 天之杯 / 黑之圣杯) + MLB gold star
//! - Support badge (`+ 助战`)
//! - Rotating bottom-bar active skill levels (3-part `a/b/c`, distinguishing from 5-part append `-/-/-/-/2`)
//! - Rotating Noble Phantasm level (`宝具 Lv.x` / `Lv.x`)
//!
//! Persists owned servants' skill/NP levels into `config/roster.json` so subsequent runs
//! need 0 wait frames on the Formation screen (only a single-frame ATK + CE check).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use fgo_device::{DeviceError, DeviceIo};
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::vision_ocr::{OcrBox, ocr_roi};

/// Logical 1280×720 left edges of the 3 frontline servant cards on `队伍确认`.
const FRONT_SLOT_XS: [u32; 3] = [40, 238, 435];
const ALL_SLOT_XS: [u32; 6] = [40, 238, 435, 657, 858, 1059];

/// Live-verified 1280×720 center coordinates of all 6 Formation slots (`第一`..`第六`),
/// measured on CN 1920×1080 (`(201,510)..(1731,510)` ÷ 1.5).
pub const FORMATION_SLOT_CENTERS: [(i32, i32); 6] = [
    (134, 340),
    (335, 340),
    (536, 340),
    (752, 340),
    (953, 340),
    (1154, 340),
];
/// `变更配置` button on `队伍确认` (CN 1920×1080 `(333, 1023)`).
pub const FORMATION_CHANGE_ORDER_POS: (i32, i32) = (222, 682);
/// `决定` confirmation button inside `变更配置` / `队伍编制` (CN 1920×1080 `(1756, 1005)`).
pub const FORMATION_CONFIRM_EDIT_POS: (i32, i32) = (1171, 670);
/// Party preset right arrow `>` on `队伍确认` (CN 1920×1080 `(1905, 540)`).
pub const FORMATION_PRESET_NEXT_POS: (i32, i32) = (1270, 360);
/// Party preset left arrow `<` on `队伍确认` (CN 1920×1080 `(15, 540)`).
pub const FORMATION_PRESET_PREV_POS: (i32, i32) = (10, 360);

const CE_THUMB_W: usize = 32;
const CE_THUMB_H: usize = 16;
const CE_MATCH_THRESHOLD: f64 = 0.14;

#[derive(Debug, Clone)]
struct CeTemplate {
    name: String,
    vec: Vec<f64>,
    sq_norm: f64,
}

/// Visual template bank for equipped Craft Essence banners loaded from `assets/cn/ce/*.png`.
#[derive(Debug, Clone, Default)]
pub struct CeTemplateBank {
    templates: Vec<CeTemplate>,
}

fn downsample_rgb(img: &RgbImage, x1: u32, y1: u32, x2: u32, y2: u32) -> (Vec<f64>, f64) {
    let rw = x2.saturating_sub(x1).max(1) as f64;
    let rh = y2.saturating_sub(y1).max(1) as f64;
    let mut vec = Vec::with_capacity(CE_THUMB_W * CE_THUMB_H * 3);
    let mut sq_norm = 0.0_f64;
    for ty in 0..CE_THUMB_H {
        let sy = (y1 as f64 + ((ty as f64 + 0.5) * rh / CE_THUMB_H as f64))
            .min((img.height().saturating_sub(1)) as f64) as u32;
        for tx in 0..CE_THUMB_W {
            let sx = (x1 as f64 + ((tx as f64 + 0.5) * rw / CE_THUMB_W as f64))
                .min((img.width().saturating_sub(1)) as f64) as u32;
            let p = img.get_pixel(sx, sy);
            for c in 0..3 {
                let v = p[c] as f64;
                vec.push(v);
                sq_norm += v * v;
            }
        }
    }
    (vec, sq_norm)
}

impl CeTemplateBank {
    pub fn load(dir: &Path) -> Self {
        let Ok(entries) = fs::read_dir(dir) else {
            return Self::default();
        };
        let mut templates = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("png") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(img) = image::open(&path) else {
                continue;
            };
            let rgb = img.to_rgb8();
            let (vec, sq_norm) = downsample_rgb(&rgb, 0, 0, rgb.width(), rgb.height());
            if sq_norm > 1.0 {
                templates.push(CeTemplate {
                    name: stem.to_string(),
                    vec,
                    sq_norm,
                });
            }
        }
        Self { templates }
    }

    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    /// Match the CE banner region `(x0 + 6 .. x0 + 184, 434 .. 518)` of a Formation card.
    pub fn match_slot(&self, frame: &RgbImage, x0: u32) -> Option<String> {
        if self.templates.is_empty() {
            return None;
        }
        let (fw, fh) = frame.dimensions();
        let x1 = (x0 + 6).min(fw);
        let x2 = (x0 + 184).min(fw);
        let y1 = 434u32.min(fh);
        let y2 = 518u32.min(fh);
        if x2 <= x1 + 10 || y2 <= y1 + 10 {
            return None;
        }
        let (qvec, qsq) = downsample_rgb(frame, x1, y1, x2, y2);
        if qsq <= 1.0 {
            return None;
        }
        let mut best: Option<(&str, f64)> = None;
        for t in &self.templates {
            let mut diff_sq = 0.0_f64;
            for (a, b) in qvec.iter().zip(t.vec.iter()) {
                let d = a - b;
                diff_sq += d * d;
            }
            let denom = (qsq * t.sq_norm).sqrt().max(1.0);
            let score = diff_sq / denom;
            if score < CE_MATCH_THRESHOLD && best.is_none_or(|(_, s)| score < s) {
                best = Some((&t.name, score));
            }
        }
        best.map(|(name, _)| name.to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormationSlotStats {
    pub slot: usize,
    pub class_text: String,
    pub level: Option<u32>,
    pub hp: Option<i32>,
    pub atk: Option<i32>,
    pub np_level: Option<u32>,
    pub skills: Option<[u32; 3]>,
    pub ce_name: Option<String>,
    pub ce_mlb: bool,
    pub is_support: bool,
    pub skill_form: u8,
}

impl FormationSlotStats {
    /// Merge a newly sampled frame into this slot without losing already-captured rotating fields.
    pub fn merge_sample(&mut self, other: &FormationSlotStats) {
        self.slot = other.slot;
        if self.class_text.is_empty() || (fgo_battle::parse_class_id(&self.class_text).is_none()
            && fgo_battle::parse_class_id(&other.class_text).is_some()) {
            self.class_text = other.class_text.clone();
        }
        if let Some(v) = other.level {
            self.level = Some(self.level.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = other.hp {
            self.hp = Some(self.hp.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = other.atk {
            self.atk = Some(self.atk.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = other.np_level {
            self.np_level = Some(self.np_level.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = other.skills {
            self.skills = Some(match self.skills {
                Some(cur) => [cur[0].max(v[0]), cur[1].max(v[1]), cur[2].max(v[2])],
                None => v,
            });
        }
        if self.ce_name.is_none() && other.ce_name.is_some() {
            self.ce_name = other.ce_name.clone();
        }
        if other.ce_mlb {
            self.ce_mlb = true;
        }
        if other.is_support {
            self.is_support = true;
        }
    }

    pub fn roster_key(&self) -> Option<String> {
        let lv = self.level?;
        if let Some(atk) = self.atk {
            return Some(format!("Lv{lv}:ATK{atk}"));
        }
        let cls = self.class_text.trim();
        if cls.is_empty() {
            return None;
        }
        Some(format!("{cls}:Lv{lv}"))
    }

    pub fn compact_label(&self) -> String {
        let lv = self.level.map_or("?".into(), |v| format!("Lv{v}"));
        let atk = self.atk.map_or("?".into(), |v| format!("ATK{v}"));
        let np = self.np_level.map_or(String::new(), |v| format!("/NP{v}"));
        let sk = self
            .skills
            .map_or(String::new(), |s| format!("/Sk{}-{}-{}", s[0], s[1], s[2]));
        let ce = self
            .ce_name
            .as_deref()
            .map_or(String::new(), |c| format!("/{c}"));
        let mlb = if self.ce_mlb { "+MLB" } else { "" };
        let sup = if self.is_support { "(助)" } else { "" };
        format!("{lv}/{atk}{np}{sk}{ce}{mlb}{sup}")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RosterEntry {
    pub class_text: String,
    pub level: u32,
    pub np_level: Option<u32>,
    pub skills: Option<[u32; 3]>,
    #[serde(default)]
    pub ce_name: Option<String>,
    #[serde(default)]
    pub ce_mlb: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountServantProfile {
    pub servant_id: i32,
    #[serde(default)]
    pub level: Option<u32>,
    #[serde(default)]
    pub atk: Option<i32>,
    #[serde(default)]
    pub np_level: Option<u32>,
    #[serde(default)]
    pub skills: Option<[u32; 3]>,
    #[serde(default)]
    pub ce_name: Option<String>,
    #[serde(default)]
    pub ce_mlb: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct OwnedMysticCode {
    pub id: u32,
    pub name: String,
    pub level: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastFrontlineSnapshot {
    pub frontline: [FormationSlotStats; 3],
    #[serde(default)]
    pub support_id: Option<i32>,
    /// Confirmed frontline servant IDs once battle starts (`0` = not yet bound).
    #[serde(default)]
    pub servant_ids: [i32; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastBacklineSnapshot {
    pub backline: [FormationSlotStats; 3],
    /// Confirmed backline servant IDs (`0` = not yet bound or empty slot).
    #[serde(default)]
    pub servant_ids: [i32; 3],
    /// Frontline servant IDs when this backline was recorded (to guard `再来一次` / restart restore).
    #[serde(default)]
    pub frontline_ids: [i32; 3],
    #[serde(default)]
    pub support_id: Option<i32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountRoster {
    #[serde(default)]
    pub entries: HashMap<String, RosterEntry>,
    /// Owned servant profiles keyed by decimal `servant_id` (e.g. `"418"` for Ciel).
    #[serde(default)]
    pub servants: BTreeMap<String, AccountServantProfile>,
    /// Summoned servant `collectionNo` IDs scanned from `个人空间 -> 图鉴(从者) -> 灵基一览`.
    #[serde(default)]
    pub dex_servant_ids: Vec<i32>,
    /// Owned Master Mystic Codes (scanned from `御主装备` or configured manually).
    #[serde(default)]
    pub mystic_codes: Vec<OwnedMysticCode>,
    /// Currently equipped Mystic Code ID on this account, if known.
    #[serde(default)]
    pub equipped_mystic_code: Option<u32>,
    /// Most recently launched Formation frontline (including borrowed friend support) so mid-battle
    /// restarts that skip `FORMATION` still recover real Lv/ATK/NP/CE stats.
    #[serde(default)]
    pub last_frontline: Option<LastFrontlineSnapshot>,
    /// Most recently launched Formation backline so `再来一次` / mid-battle restarts that skip
    /// `FORMATION` still preserve reserve Lv/ATK/NP/CE/IDs for `OrderChange` & damage simulation.
    #[serde(default)]
    pub last_backline: Option<LastBacklineSnapshot>,
}

/// Persistent per-account cache of owned servants' ATK, CE, active skill & NP levels (`config/roster.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RosterCache {
    /// Legacy global entries retained for backward-compatible reads of older `config/roster.json`.
    #[serde(default)]
    pub entries: HashMap<String, RosterEntry>,
    /// Per-account roster caches keyed by account name (matching `StoryProgressTracker::active_account()`).
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountRoster>,
}

fn norm_account(account: &str) -> String {
    let trimmed = account.trim();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

impl RosterCache {
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        fs::write(path, body)
    }

    /// Fill missing `skills` / `np_level` / `ce_name` on an owned slot from the account's cache
    /// (falling back to legacy global `entries` when present).
    pub fn apply_to_slot_for(&self, account: &str, slot: &mut FormationSlotStats) {
        if slot.is_support {
            return;
        }
        let Some(key) = slot.roster_key() else {
            return;
        };
        let acct = norm_account(account);
        let entry = self
            .accounts
            .get(&acct)
            .and_then(|a| a.entries.get(&key))
            .or_else(|| self.entries.get(&key));
        if let Some(entry) = entry {
            if slot.skills.is_none() {
                slot.skills = entry.skills;
            }
            if slot.np_level.is_none() {
                slot.np_level = entry.np_level;
            }
            if slot.ce_name.is_none() {
                slot.ce_name = entry.ce_name.clone();
            }
            if !slot.ce_mlb && entry.ce_mlb {
                slot.ce_mlb = true;
            }
        }
    }

    /// Record newly observed `skills` / `np_level` / `ce_name` for an owned slot under `account`.
    pub fn record_slot_for(&mut self, account: &str, slot: &FormationSlotStats) -> bool {
        if slot.is_support
            || (slot.skills.is_none() && slot.np_level.is_none() && slot.ce_name.is_none())
        {
            return false;
        }
        let Some(lv) = slot.level else {
            return false;
        };
        let Some(key) = slot.roster_key() else {
            return false;
        };
        let acct = self.accounts.entry(norm_account(account)).or_default();
        let entry = acct.entries.entry(key).or_insert_with(|| RosterEntry {
            class_text: slot.class_text.clone(),
            level: lv,
            np_level: None,
            skills: None,
            ce_name: None,
            ce_mlb: false,
        });
        let mut changed = false;
        if let Some(sk) = slot.skills {
            if entry.skills != Some(sk) {
                entry.skills = Some(sk);
                changed = true;
            }
        }
        if let Some(np) = slot.np_level {
            if entry.np_level != Some(np) {
                entry.np_level = Some(np);
                changed = true;
            }
        }
        if let Some(ce) = &slot.ce_name {
            if entry.ce_name.as_deref() != Some(ce.as_str()) {
                entry.ce_name = Some(ce.clone());
                changed = true;
            }
        }
        if slot.ce_mlb && !entry.ce_mlb {
            entry.ce_mlb = true;
            changed = true;
        }
        changed
    }

    /// Backfill missing `level` / `atk` / `np_level` / `skills` / `ce_name` / `ce_mlb` on an
    /// owned frontline slot from the account's `servant_id` profile (enables accurate damage
    /// simulation even when starting mid-battle without visiting the Formation screen).
    pub fn apply_servant_for(
        &self,
        account: &str,
        servant_id: i32,
        slot: &mut FormationSlotStats,
    ) -> bool {
        if servant_id <= 0 || slot.is_support {
            return false;
        }
        let Some(prof) = self
            .accounts
            .get(&norm_account(account))
            .and_then(|a| a.servants.get(&servant_id.to_string()))
        else {
            return false;
        };
        let mut filled = false;
        if slot.level.is_none() && prof.level.is_some() {
            slot.level = prof.level;
            filled = true;
        }
        if slot.atk.is_none() && prof.atk.is_some() {
            slot.atk = prof.atk;
            filled = true;
        }
        if slot.np_level.is_none() && prof.np_level.is_some() {
            slot.np_level = prof.np_level;
            filled = true;
        }
        if slot.skills.is_none() && prof.skills.is_some() {
            slot.skills = prof.skills;
            filled = true;
        }
        if slot.ce_name.is_none() && prof.ce_name.is_some() {
            slot.ce_name = prof.ce_name.clone();
            filled = true;
        }
        if !slot.ce_mlb && prof.ce_mlb {
            slot.ce_mlb = true;
            filled = true;
        }
        filled
    }

    /// Bind an owned `servant_id` to its observed Formation stats under `account`.
    pub fn record_servant_for(
        &mut self,
        account: &str,
        servant_id: i32,
        slot: &FormationSlotStats,
    ) -> bool {
        if servant_id <= 0 || slot.is_support {
            return false;
        }
        if slot.level.is_none()
            && slot.atk.is_none()
            && slot.np_level.is_none()
            && slot.skills.is_none()
            && slot.ce_name.is_none()
        {
            return false;
        }
        let acct = self.accounts.entry(norm_account(account)).or_default();
        let prof = acct
            .servants
            .entry(servant_id.to_string())
            .or_insert_with(|| AccountServantProfile {
                servant_id,
                ..Default::default()
            });
        let mut changed = false;
        if let Some(lv) = slot.level {
            if prof.level != Some(lv) {
                prof.level = Some(lv);
                changed = true;
            }
        }
        if let Some(atk) = slot.atk {
            if prof.atk != Some(atk) {
                prof.atk = Some(atk);
                changed = true;
            }
        }
        if let Some(np) = slot.np_level {
            if prof.np_level != Some(np) {
                prof.np_level = Some(np);
                changed = true;
            }
        }
        if let Some(sk) = slot.skills {
            if prof.skills != Some(sk) {
                prof.skills = Some(sk);
                changed = true;
            }
        }
        if let Some(ce) = &slot.ce_name {
            if prof.ce_name.as_deref() != Some(ce.as_str()) {
                prof.ce_name = Some(ce.clone());
                changed = true;
            }
        }
        if slot.ce_mlb != prof.ce_mlb && slot.ce_name.is_some() {
            prof.ce_mlb = slot.ce_mlb;
            changed = true;
        }
        changed
    }

    /// Learn an owned servant's Noble Phantasm level (1..=5) from Battle NP banner OCR
    /// (e.g. `宝具等级3 充能 100%`) and sync it to both `servants` and matching `entries`.
    pub fn record_np_level_for(&mut self, account: &str, servant_id: i32, np_level: u32) -> bool {
        if servant_id <= 0 || !(1..=5).contains(&np_level) {
            return false;
        }
        let acct = self.accounts.entry(norm_account(account)).or_default();
        let prof = acct
            .servants
            .entry(servant_id.to_string())
            .or_insert_with(|| AccountServantProfile {
                servant_id,
                ..Default::default()
            });
        let mut changed = false;
        if prof.np_level != Some(np_level) {
            prof.np_level = Some(np_level);
            changed = true;
        }
        if let (Some(lv), Some(atk)) = (prof.level, prof.atk) {
            let key = format!("Lv{lv}:ATK{atk}");
            if let Some(entry) = acct.entries.get_mut(&key) {
                if entry.np_level != Some(np_level) {
                    entry.np_level = Some(np_level);
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn owned_mystic_codes(&self, account: &str) -> &[OwnedMysticCode] {
        self.accounts
            .get(&norm_account(account))
            .map_or(&[], |a| a.mystic_codes.as_slice())
    }

    pub fn equipped_mystic_code(&self, account: &str) -> Option<(u32, u8)> {
        let acct = self.accounts.get(&norm_account(account))?;
        let id = acct.equipped_mystic_code?;
        let lv = acct
            .mystic_codes
            .iter()
            .find(|m| m.id == id)
            .map_or(1, |m| m.level.clamp(1, 10));
        Some((id, lv))
    }

    pub fn set_mystic_codes_for(
        &mut self,
        account: &str,
        codes: Vec<OwnedMysticCode>,
        equipped: Option<u32>,
    ) {
        let acct = self.accounts.entry(norm_account(account)).or_default();
        acct.mystic_codes = codes;
        if let Some(eq) = equipped {
            acct.equipped_mystic_code = Some(eq);
        }
    }

    pub fn set_equipped_mystic_code(&mut self, account: &str, mc_id: u32) {
        let acct = self.accounts.entry(norm_account(account)).or_default();
        acct.equipped_mystic_code = Some(mc_id);
    }

    /// Return sorted summoned servant IDs scanned from the account's Servant Dex (`灵基一览`).
    pub fn dex_servants(&self, account: &str) -> &[i32] {
        self.accounts
            .get(&norm_account(account))
            .map_or(&[], |a| a.dex_servant_ids.as_slice())
    }

    /// Persist sorted, deduplicated summoned servant IDs scanned from `图鉴 -> 灵基一览`.
    pub fn set_dex_servants(&mut self, account: &str, mut ids: Vec<i32>) -> usize {
        ids.retain(|&id| id > 0);
        ids.sort_unstable();
        ids.dedup();
        let count = ids.len();
        let acct = self.accounts.entry(norm_account(account)).or_default();
        acct.dex_servant_ids = ids;
        count
    }

    /// Match an owned `FormationSlotStats` back to a previously learned `servant_id` by
    /// intersecting all available attributes (`level`, `atk`, `skills`, `np_level`, `ce_name`)
    /// in `accounts[account].servants` so shared `(level, atk)` or `(level, skills)` ties
    /// still resolve cleanly.
    pub fn find_servant_id_for_slot(&self, account: &str, slot: &FormationSlotStats) -> Option<i32> {
        if slot.is_support {
            return None;
        }
        let acct = self.accounts.get(&norm_account(account))?;
        let mut cands: Vec<&AccountServantProfile> = acct.servants.values().collect();
        if cands.is_empty() {
            return None;
        }
        if let Some(lv) = slot.level {
            let next: Vec<_> = cands.iter().copied().filter(|p| p.level == Some(lv)).collect();
            if !next.is_empty() {
                cands = next;
            }
        }
        if cands.len() == 1 {
            return Some(cands[0].servant_id);
        }
        if let Some(atk) = slot.atk {
            let next: Vec<_> = cands.iter().copied().filter(|p| p.atk == Some(atk)).collect();
            if !next.is_empty() {
                cands = next;
            }
        }
        if cands.len() == 1 {
            return Some(cands[0].servant_id);
        }
        if let Some(sk) = slot.skills {
            let next: Vec<_> = cands.iter().copied().filter(|p| p.skills == Some(sk)).collect();
            if !next.is_empty() {
                cands = next;
            }
        }
        if cands.len() == 1 {
            return Some(cands[0].servant_id);
        }
        if let Some(np) = slot.np_level {
            let next: Vec<_> = cands.iter().copied().filter(|p| p.np_level == Some(np)).collect();
            if !next.is_empty() {
                cands = next;
            }
        }
        if cands.len() == 1 {
            return Some(cands[0].servant_id);
        }
        if let Some(ce) = slot.ce_name.as_deref() {
            let next: Vec<_> = cands
                .iter()
                .copied()
                .filter(|p| p.ce_name.as_deref() == Some(ce))
                .collect();
            if !next.is_empty() {
                cands = next;
            }
        }
        if cands.len() == 1 {
            Some(cands[0].servant_id)
        } else {
            None
        }
    }

    /// Fallback lookup using `last_frontline.servant_ids[slot_idx]` when `level` and `atk`
    /// match the cached frontline snapshot.
    pub fn last_frontline_servant_id(
        &self,
        account: &str,
        slot_idx: usize,
        slot: &FormationSlotStats,
    ) -> Option<i32> {
        if slot.is_support || slot_idx >= 3 {
            return None;
        }
        let acct = self.accounts.get(&norm_account(account))?;
        let snap = acct.last_frontline.as_ref()?;
        let sid = snap.servant_ids[slot_idx];
        if sid <= 0 {
            return None;
        }
        let cached = &snap.frontline[slot_idx];
        if slot.level.is_some() && cached.level.is_some() && slot.level != cached.level {
            return None;
        }
        if slot.atk.is_some() && cached.atk.is_some() && slot.atk != cached.atk {
            return None;
        }
        Some(sid)
    }

    /// Return the last recorded frontline servant IDs (`[slot0, slot1, slot2]`) for `account`.
    pub fn last_frontline_servant_ids(&self, account: &str) -> Option<[i32; 3]> {
        let acct = self.accounts.get(&norm_account(account))?;
        let snap = acct.last_frontline.as_ref()?;
        Some(snap.servant_ids)
    }

    /// Return all owned servant profiles recorded for `account`, sorted by level desc then ID.
    pub fn account_servants(&self, account: &str) -> Vec<AccountServantProfile> {
        let Some(acct) = self.accounts.get(&norm_account(account)) else {
            return Vec::new();
        };
        let mut list: Vec<AccountServantProfile> = acct.servants.values().cloned().collect();
        list.sort_by(|a, b| {
            b.level
                .unwrap_or(0)
                .cmp(&a.level.unwrap_or(0))
                .then_with(|| a.servant_id.cmp(&b.servant_id))
        });
        list
    }

    /// Return `true` if `account` owns `servant_id` with at least `min_level`
    /// (missing level is treated as 0 when `min_level > 0`).
    pub fn has_servant(&self, account: &str, servant_id: i32, min_level: u32) -> bool {
        if servant_id <= 0 {
            return false;
        }
        self.accounts
            .get(&norm_account(account))
            .and_then(|a| a.servants.get(&servant_id.to_string()))
            .is_some_and(|p| p.level.unwrap_or(0) >= min_level)
    }

    /// Return the best-level owned servant matching a capability predicate (e.g. `grants_solemn_defense_np`).
    pub fn find_owned_servant_by<F>(&self, account: &str, min_level: u32, pred: F) -> Option<AccountServantProfile>
    where
        F: Fn(i32) -> bool,
    {
        self.accounts
            .get(&norm_account(account))?
            .servants
            .values()
            .filter(|p| p.servant_id > 0 && p.level.unwrap_or(0) >= min_level && pred(p.servant_id))
            .max_by_key(|p| (p.level.unwrap_or(0), p.atk.unwrap_or(0)))
            .cloned()
    }

    /// Merge scanned servant profiles into `accounts[account].servants` without erasing existing
    /// ATK/NP/skills/CE fields when the scan only observed `(servant_id, level)`.
    /// Returns the number of newly inserted or updated servant profiles.
    pub fn upsert_scanned_servants(
        &mut self,
        account: &str,
        scanned: &[AccountServantProfile],
    ) -> usize {
        let acct = self.accounts.entry(norm_account(account)).or_default();
        let mut changed_count = 0usize;
        for item in scanned {
            if item.servant_id <= 0 {
                continue;
            }
            let key = item.servant_id.to_string();
            let entry = acct.servants.entry(key).or_insert_with(|| AccountServantProfile {
                servant_id: item.servant_id,
                ..Default::default()
            });
            let mut changed = false;
            if let Some(lv) = item.level {
                let merged = entry.level.map_or(lv, |cur| cur.max(lv));
                if entry.level != Some(merged) {
                    entry.level = Some(merged);
                    changed = true;
                }
            }
            if let Some(atk) = item.atk {
                let merged = entry.atk.map_or(atk, |cur| cur.max(atk));
                if entry.atk != Some(merged) {
                    entry.atk = Some(merged);
                    changed = true;
                }
            }
            if let Some(np) = item.np_level {
                if entry.np_level != Some(np) {
                    entry.np_level = Some(np);
                    changed = true;
                }
            }
            if let Some(sk) = item.skills {
                if entry.skills != Some(sk) {
                    entry.skills = Some(sk);
                    changed = true;
                }
            }
            if let Some(ce) = &item.ce_name {
                if entry.ce_name.as_deref() != Some(ce.as_str()) {
                    entry.ce_name = Some(ce.clone());
                    changed = true;
                }
            }
            if item.ce_mlb && !entry.ce_mlb {
                entry.ce_mlb = true;
                changed = true;
            }
            if changed {
                changed_count += 1;
            }
        }
        changed_count
    }

    /// Persist the most recently launched Formation frontline (including friend support stats)
    /// so a mid-battle restart that skips `FORMATION` can restore real Lv/ATK/NP/CE stats.
    pub fn record_last_frontline(
        &mut self,
        account: &str,
        frontline: &[FormationSlotStats; 3],
        support_id: Option<i32>,
        servant_ids: [i32; 3],
    ) -> bool {
        let has_any_stats = frontline.iter().any(|s| s.level.is_some() || s.atk.is_some());
        if !has_any_stats {
            return false;
        }
        let acct = self.accounts.entry(norm_account(account)).or_default();
        let snap = LastFrontlineSnapshot {
            frontline: frontline.clone(),
            support_id,
            servant_ids,
        };
        if acct.last_frontline.as_ref() == Some(&snap) {
            return false;
        }
        acct.last_frontline = Some(snap);
        true
    }

    /// Restore cached `last_frontline` stats onto empty slots when starting mid-battle without
    /// passing `FORMATION`, guarded by either confirmed `servant_ids` or `support_id` match.
    pub fn restore_last_frontline(
        &self,
        account: &str,
        field_servants: [i32; 3],
        frontline: &mut [FormationSlotStats; 3],
    ) -> bool {
        let Some(acct) = self.accounts.get(&norm_account(account)) else {
            return false;
        };
        let Some(snap) = acct.last_frontline.as_ref() else {
            return false;
        };
        let has_bound_ids = snap.servant_ids.iter().any(|&id| id > 0);
        let matches_lineup = if has_bound_ids {
            (0..3).all(|i| {
                field_servants[i] <= 0
                    || snap.servant_ids[i] <= 0
                    || field_servants[i] == snap.servant_ids[i]
            })
        } else if let Some(sup_id) = snap.support_id {
            let sup_slot = snap.frontline.iter().position(|s| s.is_support);
            sup_slot.is_some_and(|idx| field_servants[idx] == sup_id)
        } else {
            false
        };
        if !matches_lineup {
            return false;
        }
        let mut restored = false;
        for i in 0..3 {
            if frontline[i].level.is_none()
                && frontline[i].atk.is_none()
                && (snap.frontline[i].level.is_some() || snap.frontline[i].atk.is_some())
            {
                frontline[i] = snap.frontline[i].clone();
                restored = true;
            }
        }
        restored
    }

    /// Persist the most recently launched Formation backline so `再来一次` or mid-battle restarts
    /// that skip `FORMATION` still retain reserve Lv/ATK/NP/CE/IDs.
    pub fn record_last_backline(
        &mut self,
        account: &str,
        backline: &[FormationSlotStats; 3],
        servant_ids: [i32; 3],
        support_id: Option<i32>,
        frontline_ids: [i32; 3],
    ) -> bool {
        let has_any = backline.iter().any(|s| s.level.is_some() || s.atk.is_some())
            || servant_ids.iter().any(|&id| id > 0);
        if !has_any {
            return false;
        }
        let acct = self.accounts.entry(norm_account(account)).or_default();
        let snap = LastBacklineSnapshot {
            backline: backline.clone(),
            servant_ids,
            frontline_ids,
            support_id,
        };
        if acct.last_backline.as_ref() == Some(&snap) {
            return false;
        }
        acct.last_backline = Some(snap);
        true
    }

    /// Restore cached `last_backline` stats & IDs when starting Turn 1 without passing `FORMATION`
    /// (e.g. `再来一次` repeat quest), guarded by `frontline_ids` or `support_id` match.
    pub fn restore_last_backline(
        &self,
        account: &str,
        field_servants: [i32; 3],
        backline: &mut [FormationSlotStats; 3],
    ) -> Option<[i32; 3]> {
        let acct = self.accounts.get(&norm_account(account))?;
        let snap = acct.last_backline.as_ref()?;
        let has_bound_front = snap.frontline_ids.iter().any(|&id| id > 0);
        let matches_lineup = if has_bound_front {
            (0..3).all(|i| {
                field_servants[i] <= 0
                    || snap.frontline_ids[i] <= 0
                    || field_servants[i] == snap.frontline_ids[i]
            })
        } else if let Some(sup_id) = snap.support_id {
            let sup_slot = acct
                .last_frontline
                .as_ref()
                .and_then(|lf| lf.frontline.iter().position(|s| s.is_support));
            sup_slot.is_some_and(|idx| field_servants[idx] == sup_id)
        } else {
            false
        };
        if !matches_lineup {
            return None;
        }
        let mut restored = false;
        for i in 0..3 {
            if backline[i].level.is_none()
                && backline[i].atk.is_none()
                && (snap.backline[i].level.is_some() || snap.backline[i].atk.is_some())
            {
                backline[i] = snap.backline[i].clone();
                restored = true;
            }
        }
        if restored || snap.servant_ids.iter().any(|&id| id > 0) {
            Some(snap.servant_ids)
        } else {
            None
        }
    }
}

/// Parse the first integer in `[min_val, max_val]` from an OCR text slice (ignoring commas/spaces).
fn parse_first_int(text: &str, min_val: i32, max_val: i32) -> Option<i32> {
    let mut best: Option<i32> = None;
    let mut cur = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if matches!(ch, ',' | '，' | ' ') && !cur.is_empty() {
            continue;
        } else if !cur.is_empty() {
            if let Ok(v) = cur.parse::<i32>() {
                if (min_val..=max_val).contains(&v) {
                    best = Some(v);
                    break;
                }
            }
            cur.clear();
        }
    }
    if best.is_none() && !cur.is_empty() {
        if let Ok(v) = cur.parse::<i32>() {
            if (min_val..=max_val).contains(&v) {
                best = Some(v);
            }
        }
    }
    best
}

/// Parse active skill levels (`a/b/c`, EXACTLY 3 slash-separated tokens) AND optional trailing
/// inline Noble Phantasm level (`✝1`..`✝5`) printed on the same mid-band row in modern FGO CN
/// Formation UI (`7/1/1 ✝1`, `10/10/10 ✝5`, `10/5/2 ✝3`).
/// Automatically rejects 5-part Append Skill lines (e.g. `-/-/-/-/2`, `/-/10/10`) and truncated
/// append lines like `-/10/10` (in FGO, Skill 1 is always unlocked before S2/S3).
pub fn parse_active_skills_and_np(text: &str) -> (Option<[u32; 3]>, Option<u32>) {
    let normalized: String = text
        .chars()
        .map(|c| match c {
            '／' | '\\' | '|' => '/',
            '—' | '–' | '－' => '-',
            _ => c,
        })
        .collect();
    let slash_positions: Vec<usize> = normalized.match_indices('/').map(|(i, _)| i).collect();
    if slash_positions.len() != 2 {
        return (None, None);
    }

    let p1_raw = normalized[..slash_positions[0]].trim();
    let p2_raw = normalized[slash_positions[0] + 1..slash_positions[1]].trim();
    let p3_and_tail = normalized[slash_positions[1] + 1..].trim_start();

    // Skill 1: strip any leading non-digit icon glyph (e.g. `$`, `¥`, `：`), require `1..=10`.
    let p1_digits: String = p1_raw
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let s1 = match p1_digits.as_str() {
        "" | "-" => return (None, None),
        s => match s.parse::<u32>() {
            Ok(v) if (1..=10).contains(&v) => v,
            _ => return (None, None),
        },
    };

    // Skill 2: `-` (locked) or `1..=10`.
    let s2 = if p2_raw == "-" {
        0
    } else if p2_raw.chars().all(|c| c.is_ascii_digit()) {
        match p2_raw.parse::<u32>() {
            Ok(v) if (1..=10).contains(&v) => v,
            _ => return (None, None),
        }
    } else {
        return (None, None);
    };

    // Skill 3 prefix: `-`, `10`, or `1..=9`, followed by optional `[sword icon] <NP 1..=5>`.
    let (s3, tail) = if let Some(rest) = p3_and_tail.strip_prefix('-') {
        (0u32, rest)
    } else if let Some(rest) = p3_and_tail.strip_prefix("10") {
        (10u32, rest)
    } else {
        let mut chars = p3_and_tail.chars();
        match chars.next() {
            Some(c) if ('1'..='9').contains(&c) => (c.to_digit(10).unwrap(), chars.as_str()),
            _ => return (None, None),
        }
    };

    let tail_trimmed = tail.trim();
    if tail_trimmed.is_empty() {
        return (Some([s1, s2, s3]), None);
    }
    // Reject out-of-range glued 2-digit skill numbers like `10/10/15` (a single digit glued
    // immediately to s3 with neither whitespace nor an intervening sword-icon character).
    if tail.starts_with(|c: char| c.is_ascii_digit()) && tail_trimmed.chars().count() == 1 {
        return (None, None);
    }

    // Modern FGO CN prints `[sword icon] <1..=5>` directly to the right of `s1/s2/s3`.
    // Vision OCR renders the sword icon as whitespace or 1-3 glyph chars (`+`, `4`, `7`, `ひ`, `さ`).
    let np_level = tail_trimmed.chars().last().and_then(|c| {
        if ('1'..='5').contains(&c) {
            let prefix_len = tail_trimmed.chars().count().saturating_sub(1);
            if prefix_len <= 4 && (prefix_len >= 1 || tail.starts_with(char::is_whitespace)) {
                c.to_digit(10)
            } else {
                None
            }
        } else {
            None
        }
    });

    (Some([s1, s2, s3]), np_level)
}

/// Parse rotating active skill levels (`a/b/c`, EXACTLY 3 slash-separated tokens).
/// Automatically rejects 5-part Append Skill lines (e.g. `-/-/-/-/2` or `-/-/-/10/10`)
/// AND truncated append lines like `-/10/10` (in FGO, Skill 1 is always unlocked before S2/S3).
pub fn parse_active_skills(text: &str) -> Option<[u32; 3]> {
    parse_active_skills_and_np(text).0
}

/// Parse rotating Noble Phantasm level (`宝具 Lv.2` / `等级4` / `Lv.5`) from the card's NP/command strip.
pub fn parse_np_level(text: &str) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    if !(text.contains("宝具") || text.contains("等级") || upper.contains("LV") || upper.contains("NP")) {
        return None;
    }
    parse_first_int(text, 1, 5).map(|v| v as u32)
}

/// Strictly parse Noble Phantasm level from Battle NP animation banners (`宝具等级3 充能 100%`).
pub fn parse_np_banner_level(text: &str) -> Option<u32> {
    let idx = text.find("宝具等级")?;
    let rest = &text[idx + "宝具等级".len()..];
    parse_first_int(rest, 1, 5).map(|v| v as u32)
}

/// Detect the bright yellow 4-point MLB star inside `(x0 + 166..184, 492..512)`.
/// Verified on `09_formation.png`: Slot 1 (non-MLB) = 0 px, Slot 2 (MLB) = 29 px, Slot 3 = 0 px.
fn has_ce_mlb_star(frame: &RgbImage, x0: u32) -> bool {
    let (fw, fh) = frame.dimensions();
    let x1 = (x0 + 166).min(fw);
    let x2 = (x0 + 184).min(fw);
    let y1 = 492u32.min(fh);
    let y2 = 512u32.min(fh);
    let mut hits = 0usize;
    for y in y1..y2 {
        for x in x1..x2 {
            let p = frame.get_pixel(x, y);
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            if r >= 210 && g >= 200 && b <= 150 && (r - b) >= 80 && (g - b) >= 70 {
                hits += 1;
            }
        }
    }
    hits >= 15
}

/// OCR the 3 frontline servant cards on the `Formation` (`队伍确认`) screen (without CE templates).
pub fn read_frontline_stats(frame: &RgbImage) -> [FormationSlotStats; 3] {
    read_frontline_stats_with_ce(frame, &CeTemplateBank::default())
}

/// Compact 9-crop (3 normal-aspect 1x crops per slot) Vision OCR overlapped with CPU CE
/// visual matching. Avoids both the 84px CE artwork band and ultra-wide 16:1 horizontal strips
/// (which trigger a ~12s fallback path inside Apple Vision's Accurate recognizer).
pub fn read_frontline_stats_with_ce(
    frame: &RgbImage,
    ce_bank: &CeTemplateBank,
) -> [FormationSlotStats; 3] {
    read_formation_slots_with_ce(frame, ce_bank, FRONT_SLOT_XS)
}

/// Read all 6 Formation slots (`第一`..`第六`, frontline `0..3` + backline `3..6`) including
/// class, level, HP, ATK, NP level, active skill levels, support badge, and equipped CE.
pub fn read_all_formation_stats_with_ce(
    frame: &RgbImage,
    ce_bank: &CeTemplateBank,
) -> [FormationSlotStats; 6] {
    read_formation_slots_with_ce(frame, ce_bank, ALL_SLOT_XS)
}

fn read_formation_slots_with_ce<const N: usize>(
    frame: &RgbImage,
    ce_bank: &CeTemplateBank,
    slot_xs: [u32; N],
) -> [FormationSlotStats; N] {
    let w = frame.width();
    let (slot_ocr, ce_matches) = std::thread::scope(|s| {
        let ce_h = s.spawn(|| -> Vec<Option<String>> {
            slot_xs
                .iter()
                .map(|&x0| ce_bank.match_slot(frame, x0))
                .collect()
        });
        let slot_ocr: [_; N] = std::array::from_fn(|slot| {
            let x0 = slot_xs[slot];
            let x1 = (x0 + 190).min(w);
            let top_boxes = ocr_roi(frame, x0, 175, x1, 228, 1);
            let class_boxes = ocr_roi(frame, x0, 194, (x0 + 86).min(w), 230, 3);
            // Modern FGO CN Formation prints active skills + NP (`10/10/10 ✝5`) together on
            // `x0+28..x0+194, y=400..434` (trimming the leading flower icon at `x0+16..x0+27`).
            let mid_boxes = ocr_roi(frame, (x0 + 28).min(w), 400, (x0 + 194).min(w), 434, 3);
            // 2× upscale with slight top margin prevents macOS 27.3 Vision from dropping `120级`
            // beside the 5 command-card icons.
            let num_boxes = ocr_roi(frame, x0, 516, x1, 598, 2);
            (top_boxes, class_boxes, mid_boxes, num_boxes)
        });
        (slot_ocr, ce_h.join().unwrap_or_else(|_| vec![None; N]))
    });

    std::array::from_fn(|slot| {
        let x0 = slot_xs[slot];
        let (ref top_boxes, ref class_boxes, ref mid_boxes, ref num_boxes) = slot_ocr[slot];

        let mut class_buf = String::new();
        for b in class_boxes {
            class_buf.push_str(b.text.trim());
        }
        let mut is_sup = false;
        for b in top_boxes {
            let cx = 0.5 * (b.x0 + b.x1);
            let rel_x = cx - x0 as f64;
            if b.text.contains("助战") || b.text.contains("助") {
                is_sup = true;
            } else if class_buf.is_empty() && rel_x < 98.0 {
                class_buf.push_str(b.text.trim());
            }
        }

        // Keep readable text when it agrees. A matched inner glyph survives Grand glow
        // and cannot pick up the "only class X" restriction printed on empty slots.
        if let Some(cid) = fgo_detect::class_icon::formation_class(frame, x0) {
            if fgo_battle::parse_class_id(&class_buf) != Some(cid) {
                class_buf = crate::field_identity::class_name_cn(cid).to_owned();
            }
        }

        let mid_buf: String = mid_boxes
            .iter()
            .map(|b| b.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        let (skills, mid_np_level) = parse_active_skills_and_np(&mid_buf);

        let mut lv_buf = String::new();
        let mut np_buf = String::new();
        let mut hp_buf = String::new();
        let mut atk_buf = String::new();
        for b in num_boxes {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = b.cy();
            let rel_x = cx - x0 as f64;
            if cy < 551.0 {
                if rel_x < 105.0 {
                    lv_buf.push_str(b.text.trim());
                } else {
                    np_buf.push_str(b.text.trim());
                }
            } else if cy < 573.0 {
                hp_buf.push_str(b.text.trim());
            } else {
                atk_buf.push_str(b.text.trim());
            }
        }

        FormationSlotStats {
            slot,
            class_text: class_buf,
            level: parse_first_int(&lv_buf, 1, 120).map(|v| v as u32),
            hp: parse_first_int(&hp_buf, 1_500, 99_999),
            atk: parse_first_int(&atk_buf, 1_500, 99_999),
            np_level: mid_np_level.or_else(|| parse_np_level(&np_buf)),
            skills,
            ce_name: ce_matches[slot].clone(),
            ce_mlb: has_ce_mlb_star(frame, x0),
            is_support: is_sup,
            skill_form: 0,
        }
    })
}

/// Map a logical X coordinate on `队伍确认` (`0..1280`) to the nearest Formation slot (`0..6`).
pub fn formation_slot_from_x(cx: f64) -> usize {
    FORMATION_SLOT_CENTERS
        .iter()
        .enumerate()
        .min_by(|(_, (ax, _)), (_, (bx, _))| {
            ((*ax as f64) - cx)
                .abs()
                .total_cmp(&((*bx as f64) - cx).abs())
        })
        .map(|(idx, _)| idx)
        .unwrap_or(0)
}

/// Detect which Formation slot (`0..6`) currently holds the `+ 助战` / `SUPPORT` badge from OCR.
pub fn detect_support_slot_in_formation(ocr_boxes: &[OcrBox]) -> Option<usize> {
    ocr_boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cy = b.cy();
        if !(120.0..=280.0).contains(&cy) {
            return None;
        }
        if t.contains("助战") || t.to_ascii_uppercase().contains("SUPPORT") {
            let cx = 0.5 * (b.x0 + b.x1);
            Some(formation_slot_from_x(cx))
        } else {
            None
        }
    })
}

/// Parse 1-indexed Party Preset (`1..=15`) from the top banner of `队伍确认` (e.g. `队伍编队 II`, `~队伍贰~`).
pub fn detect_party_preset_in_formation(ocr_boxes: &[OcrBox]) -> Option<u8> {
    for b in ocr_boxes {
        if b.cy() > 115.0 {
            continue;
        }
        let t = b.text.trim();
        if let Some(idx) = parse_party_preset_text(t) {
            return Some(idx);
        }
    }
    None
}

fn parse_party_preset_text(text: &str) -> Option<u8> {
    let clean = text.trim();
    if let Some(rest) = clean.strip_prefix("队伍编队").or_else(|| clean.strip_prefix("队伍")) {
        let token = rest
            .trim_matches(|c: char| c.is_whitespace() || matches!(c, '~' | '～' | '-' | '·' | '—'));
        if let Some(v) = match token.to_ascii_uppercase().as_str() {
            "I" | "1" | "壹" | "一" => Some(1),
            "II" | "2" | "贰" | "二" => Some(2),
            "III" | "3" | "叁" | "三" => Some(3),
            "IV" | "4" | "肆" | "四" => Some(4),
            "V" | "5" | "伍" | "五" => Some(5),
            "VI" | "6" | "陆" | "六" => Some(6),
            "VII" | "7" | "柒" | "七" => Some(7),
            "VIII" | "8" | "捌" | "八" => Some(8),
            "IX" | "9" | "玖" | "九" => Some(9),
            "X" | "10" | "拾" | "十" => Some(10),
            "XI" | "11" => Some(11),
            "XII" | "12" => Some(12),
            "XIII" | "13" => Some(13),
            "XIV" | "14" => Some(14),
            "XV" | "15" => Some(15),
            _ => None,
        } {
            return Some(v);
        }
    }
    None
}

/// Detect which of the 6 Formation slots are empty (`选择`).
pub fn detect_empty_slots_in_formation(ocr_boxes: &[OcrBox]) -> [bool; 6] {
    let mut empty = [false; 6];
    for b in ocr_boxes {
        let cy = b.cy();
        if !(200.0..=450.0).contains(&cy) {
            continue;
        }
        if b.text.trim() == "选择" {
            let cx = 0.5 * (b.x0 + b.x1);
            empty[formation_slot_from_x(cx)] = true;
        }
    }
    empty
}

/// Detect which of the 6 Formation slots are blocked (`无法出击`, e.g. Mash in Solomon Goetia).
pub fn detect_locked_slots_in_formation(ocr_boxes: &[OcrBox]) -> [bool; 6] {
    let mut locked = [false; 6];
    for b in ocr_boxes {
        let cy = b.cy();
        if !(200.0..=520.0).contains(&cy) {
            continue;
        }
        if b.text.contains("无法出击") {
            let cx = 0.5 * (b.x0 + b.x1);
            locked[formation_slot_from_x(cx)] = true;
        }
    }
    locked
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoloAnchorFormationAction {
    /// Party is already arranged according to `SoloAnchor` tactic — proceed to `开始任务`.
    Ready,
    /// Switch to the configured Party Preset (`队伍编队 II`, etc.) first.
    SwitchPreset { tap: (i32, i32), cur: u8, want: u8 },
    /// Swap `+ 助战` from `from_slot` to `to_slot` via `变更配置` drag-and-drop.
    SwapSupport { from_slot: usize, to_slot: usize },
    /// A frontline slot is story-locked (`无法出击`) and cannot sortie without manual/picker swap.
    BlockedByLockedSlot { slot: usize },
    /// Target backline slot is empty (`选择`) while Support is in the frontline; swapping would leave
    /// a required frontline slot empty.
    TargetSlotEmpty { slot: usize },
}

/// Pure decision function for arranging `队伍确认` under `QuestTactic::SoloAnchor`.
pub fn plan_solo_anchor_formation_step(
    ocr_boxes: &[OcrBox],
    target_slot: usize,
    desired_preset: Option<u8>,
) -> SoloAnchorFormationAction {
    let target = target_slot.min(5);
    if let Some(want) = desired_preset.filter(|&p| (1..=15).contains(&p)) {
        if let Some(cur) = detect_party_preset_in_formation(ocr_boxes) {
            if cur != want {
                let tap = if want > cur {
                    FORMATION_PRESET_NEXT_POS
                } else {
                    FORMATION_PRESET_PREV_POS
                };
                return SoloAnchorFormationAction::SwitchPreset { tap, cur, want };
            }
        }
    }

    let locked = detect_locked_slots_in_formation(ocr_boxes);
    if let Some(slot) = (0..3).find(|&i| locked[i]) {
        return SoloAnchorFormationAction::BlockedByLockedSlot { slot };
    }

    if let Some(cur_sup) = detect_support_slot_in_formation(ocr_boxes) {
        if cur_sup != target {
            let empty = detect_empty_slots_in_formation(ocr_boxes);
            if cur_sup < 3 && target >= 3 && empty[target] {
                return SoloAnchorFormationAction::TargetSlotEmpty { slot: target };
            }
            return SoloAnchorFormationAction::SwapSupport {
                from_slot: cur_sup,
                to_slot: target,
            };
        }
    }

    SoloAnchorFormationAction::Ready
}

/// Execute the live-verified `变更配置` drag-swap sequence on `队伍确认`:
/// 1. Tap `变更配置` `(222, 682)`
/// 2. Swipe from `FORMATION_SLOT_CENTERS[from_slot]` to `FORMATION_SLOT_CENTERS[to_slot]` (600ms)
/// 3. Tap `决定` `(1171, 670)`
pub fn execute_formation_slot_swap(
    device: &mut dyn DeviceIo,
    from_slot: usize,
    to_slot: usize,
    wait_ms: u64,
) -> Result<(), DeviceError> {
    if from_slot >= 6 || to_slot >= 6 || from_slot == to_slot {
        return Ok(());
    }
    let src = FORMATION_SLOT_CENTERS[from_slot];
    let dst = FORMATION_SLOT_CENTERS[to_slot];
    device.tap(FORMATION_CHANGE_ORDER_POS.0, FORMATION_CHANGE_ORDER_POS.1)?;
    if wait_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
    }
    device.swipe(src.0, src.1, dst.0, dst.1, 600)?;
    if wait_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
    }
    device.tap(FORMATION_CONFIRM_EDIT_POS.0, FORMATION_CONFIRM_EDIT_POS.1)?;
    if wait_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    #[test]
    fn parses_labeled_hp_atk_and_level() {
        assert_eq!(parse_first_int("100 级", 1, 120), Some(100));
        assert_eq!(parse_first_int("生命 17,250", 500, 99_999), Some(17_250));
        assert_eq!(parse_first_int("攻击 14,647", 500, 99_999), Some(14_647));
        assert_eq!(parse_first_int("19,687", 500, 99_999), Some(19_687));
    }

    #[test]
    fn parses_active_skills_and_rejects_append_skills() {
        assert_eq!(parse_active_skills("10/10/10"), Some([10, 10, 10]));
        assert_eq!(parse_active_skills("6 / 8 / -"), Some([6, 8, 0]));
        assert_eq!(parse_active_skills("10／9／10"), Some([10, 9, 10]));
        assert_eq!(parse_active_skills("-/-/-/-/2"), None);
        assert_eq!(parse_active_skills("-/-/-/10/10"), None);
        assert_eq!(parse_active_skills("-/-/-/-/-"), None);
        assert_eq!(parse_active_skills("10/10/15"), None);
        assert_eq!(parse_active_skills("/-/10/10"), None);

        // Modern CN Formation inline `skills + [sword icon] NP`:
        assert_eq!(parse_active_skills_and_np("7/1/1 ひ1"), (Some([7, 1, 1]), Some(1)));
        assert_eq!(parse_active_skills_and_np("10/10/10 +1"), (Some([10, 10, 10]), Some(1)));
        assert_eq!(parse_active_skills_and_np("10/10/1045"), (Some([10, 10, 10]), Some(5)));
        assert_eq!(parse_active_skills_and_np("10/10/10 +5"), (Some([10, 10, 10]), Some(5)));
        assert_eq!(parse_active_skills_and_np("10/5/2 43"), (Some([10, 5, 2]), Some(3)));
        assert_eq!(parse_active_skills_and_np("6/2/21 さ1"), (Some([6, 2, 2]), Some(1)));
        assert_eq!(parse_active_skills_and_np("10/10/10+イ"), (Some([10, 10, 10]), None));
        assert_eq!(parse_active_skills_and_np("0/2"), (None, None));
    }

    #[test]
    fn parses_np_level_variants_and_merges_samples() {
        assert_eq!(parse_np_level("宝具 Lv.2"), Some(2));
        assert_eq!(parse_np_level("等级5"), Some(5));
        assert_eq!(parse_np_level("100 级"), None);

        let mut base = FormationSlotStats {
            slot: 0,
            class_text: "月之癌".into(),
            level: Some(100),
            hp: Some(17_250),
            atk: Some(14_647),
            ..Default::default()
        };
        let rot = FormationSlotStats {
            slot: 0,
            skills: Some([10, 10, 10]),
            np_level: Some(2),
            ce_name: Some("黑之圣杯".into()),
            ..Default::default()
        };
        base.merge_sample(&rot);
        assert_eq!(base.atk, Some(14_647));
        assert_eq!(base.skills, Some([10, 10, 10]));
        assert_eq!(base.np_level, Some(2));
        assert_eq!(base.ce_name.as_deref(), Some("黑之圣杯"));
    }

    #[test]
    fn merge_sample_keeps_max_atk_and_rejects_truncated_noise() {
        assert_eq!(parse_first_int("687", 1_500, 99_999), None);
        assert_eq!(parse_first_int("19,687", 1_500, 99_999), Some(19_687));

        let mut scan1 = FormationSlotStats {
            slot: 2,
            class_text: "狂战士".into(),
            level: Some(120),
            hp: Some(16_904),
            atk: Some(19_687),
            ce_name: Some("黑之圣杯".into()),
            is_support: true,
            ..Default::default()
        };
        let scan2_truncated = FormationSlotStats {
            slot: 2,
            level: Some(20),
            hp: Some(6_904),
            atk: Some(687),
            is_support: true,
            ..Default::default()
        };
        scan1.merge_sample(&scan2_truncated);
        assert_eq!(scan1.level, Some(120));
        assert_eq!(scan1.hp, Some(16_904));
        assert_eq!(scan1.atk, Some(19_687));
    }

    #[test]
    fn per_account_roster_cache_isolates_accounts_and_learns_np_level() {
        let mut cache = RosterCache::default();
        let ciel_slot = FormationSlotStats {
            slot: 0,
            level: Some(100),
            atk: Some(14_647),
            ce_name: Some("天之杯".into()),
            ..Default::default()
        };
        assert!(cache.record_slot_for("main_acc", &ciel_slot));
        assert!(cache.record_servant_for("main_acc", 418, &ciel_slot));
        assert_eq!(parse_np_banner_level("宝具等级3 充能 100%"), Some(3));
        assert_eq!(parse_np_banner_level("等级100星之希耶尔"), None);
        assert!(cache.record_np_level_for("main_acc", 418, 3));

        // Mid-battle start on main_acc backfills ATK, NP3, and 天之杯 by servant_id.
        let mut mid_battle = FormationSlotStats::default();
        assert!(cache.apply_servant_for("main_acc", 418, &mut mid_battle));
        assert_eq!(mid_battle.atk, Some(14_647));
        assert_eq!(mid_battle.np_level, Some(3));
        assert_eq!(mid_battle.ce_name.as_deref(), Some("天之杯"));

        // Different account is isolated.
        let mut alt = FormationSlotStats::default();
        assert!(!cache.apply_servant_for("alt_acc", 418, &mut alt));
        assert_eq!(alt.atk, None);
    }

    #[test]
    fn last_frontline_snapshot_restores_support_and_owned_stats_across_restart() {
        let mut cache = RosterCache::default();
        let frontline = [
            FormationSlotStats {
                slot: 0,
                level: Some(90),
                atk: Some(11_484),
                np_level: Some(1),
                skills: Some([10, 10, 10]),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 1,
                level: Some(90),
                atk: Some(11_860),
                np_level: Some(1),
                skills: Some([10, 10, 10]),
                ce_mlb: true,
                ..Default::default()
            },
            FormationSlotStats {
                slot: 2,
                level: Some(120),
                atk: Some(18_531),
                np_level: Some(5),
                skills: Some([10, 10, 10]),
                ce_mlb: true,
                is_support: true,
                ..Default::default()
            },
        ];

        // Case 1: Pre-Turn-1 restart (Run 1 crashed during LOADING before servant_ids were bound).
        // Matching by `support_id == 444` at the `is_support` slot restores all 3 slots.
        assert!(cache.record_last_frontline("default", &frontline, Some(444), [0, 0, 0]));
        let mut restored = std::array::from_fn(|i| FormationSlotStats {
            slot: i,
            ..Default::default()
        });
        assert!(cache.restore_last_frontline("default", [150, 284, 444], &mut restored));
        assert_eq!(restored[2].level, Some(120));
        assert_eq!(restored[2].atk, Some(18_531));
        assert_eq!(restored[2].np_level, Some(5));
        assert!(restored[2].is_support);
        assert_eq!(restored[0].atk, Some(11_484));
        assert_eq!(restored[1].atk, Some(11_860));

        // Mismatched support servant_id must NOT restore stale frontline stats.
        let mut wrong_sup = std::array::from_fn(|i| FormationSlotStats {
            slot: i,
            ..Default::default()
        });
        assert!(!cache.restore_last_frontline("default", [150, 284, 309], &mut wrong_sup));
        assert_eq!(wrong_sup[2].atk, None);

        // Case 2: Post-Turn-1 binding (servant_ids confirmed). Exact lineup matches; different lineup rejects.
        assert!(cache.record_last_frontline("default", &frontline, Some(444), [150, 284, 444]));
        let mut restored_bound = std::array::from_fn(|i| FormationSlotStats {
            slot: i,
            ..Default::default()
        });
        assert!(cache.restore_last_frontline("default", [150, 284, 444], &mut restored_bound));
        assert_eq!(restored_bound[2].atk, Some(18_531));

        let mut wrong_party = std::array::from_fn(|i| FormationSlotStats {
            slot: i,
            ..Default::default()
        });
        assert!(!cache.restore_last_frontline("default", [418, 284, 444], &mut wrong_party));
        assert_eq!(wrong_party[0].atk, None);
        assert_eq!(wrong_party[2].atk, None);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn reads_real_formation_screenshot_09() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let img_path = root.join("artifacts/raw/09_formation.png");
        if !img_path.exists() {
            return;
        }
        let ce_bank = CeTemplateBank::load(&root.join("assets/cn/ce"));
        let frame = image::open(&img_path).expect("open 09_formation.png").to_rgb8();
        let t0 = Instant::now();
        let stats = read_frontline_stats_with_ce(&frame, &ce_bank);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("Formation OCR + CE match elapsed: {ms:.1} ms");
        for s in &stats {
            println!("  Slot {}: {} ({s:?})", s.slot + 1, s.compact_label());
        }

        // Ground truth from artifacts/raw/09_formation.png:
        // Slot 1: 月之癌 Lv.100 HP 17,250 ATK 14,647 + 天之杯 (non-MLB)
        assert_eq!(stats[0].level, Some(100));
        assert_eq!(stats[0].hp, Some(17_250));
        assert_eq!(stats[0].atk, Some(14_647));
        assert_eq!(stats[0].skills, None);
        assert_eq!(stats[0].ce_name.as_deref(), Some("天之杯"));
        assert!(!stats[0].ce_mlb);
        assert!(!stats[0].is_support);

        // Slot 2: 魔术师 Lv.60 HP 11,475 ATK 9,669 (MLB CE)
        assert_eq!(stats[1].level, Some(60));
        assert!(stats[1].class_text.contains("魔") || stats[1].class_text.contains("术"));
        assert_eq!(stats[1].hp, Some(11_475));
        assert_eq!(stats[1].atk, Some(9_669));
        assert!(stats[1].ce_mlb);
        assert!(!stats[1].is_support);

        // Slot 3: 狂战士 +助战 Lv.120 HP 16,904 ATK 19,687 + 黑之圣杯 (non-MLB)
        assert_eq!(stats[2].level, Some(120));
        assert!(stats[2].class_text.contains("狂"));
        assert_eq!(stats[2].hp, Some(16_904));
        assert_eq!(stats[2].atk, Some(19_687));
        assert_eq!(stats[2].skills, None);
        assert_eq!(stats[2].ce_name.as_deref(), Some("黑之圣杯"));
        assert!(!stats[2].ce_mlb);
        assert!(stats[2].is_support);
    }

    #[test]
    fn solo_anchor_plans_preset_switch_swap_and_executes_drag_on_mock_device() {
        let mk = |text: &str, cx: f64, cy: f64| OcrBox {
            text: text.to_string(),
            x0: cx - 30.0,
            y0: cy - 10.0,
            x1: cx + 30.0,
            y1: cy + 10.0,
            score: 0.99,
        };

        // Case 1: On Preset I while tactic wants Preset II -> SwitchPreset next.
        let p1_boxes = vec![mk("队伍编队 I", 640.0, 24.0), mk("+ 助战", 536.0, 180.0)];
        assert_eq!(
            plan_solo_anchor_formation_step(&p1_boxes, 3, Some(2)),
            SoloAnchorFormationAction::SwitchPreset {
                tap: FORMATION_PRESET_NEXT_POS,
                cur: 1,
                want: 2,
            }
        );

        // Case 2: Preset II with story-locked Mash (`无法出击`) in slot 0 -> BlockedByLockedSlot.
        let locked_boxes = vec![
            mk("队伍编队 II", 640.0, 24.0),
            mk("无法出击", 134.0, 320.0),
            mk("+ 助战", 536.0, 180.0),
        ];
        assert_eq!(
            plan_solo_anchor_formation_step(&locked_boxes, 3, Some(2)),
            SoloAnchorFormationAction::BlockedByLockedSlot { slot: 0 }
        );

        // Case 3: Preset II with Support in slot 2 and fodder in slot 3 -> SwapSupport(2 -> 3).
        let swap_boxes = vec![
            mk("队伍编队 II", 640.0, 24.0),
            mk("+ 助战", 536.0, 180.0),
            mk("选择", 953.0, 300.0),
            mk("选择", 1154.0, 300.0),
        ];
        assert_eq!(
            plan_solo_anchor_formation_step(&swap_boxes, 3, Some(2)),
            SoloAnchorFormationAction::SwapSupport {
                from_slot: 2,
                to_slot: 3,
            }
        );

        // Case 4: Support already in slot 3 (`第四`) -> Ready.
        let ready_boxes = vec![
            mk("队伍编队 II", 640.0, 24.0),
            mk("+ 助战", 752.0, 180.0),
            mk("选择", 953.0, 300.0),
            mk("选择", 1154.0, 300.0),
        ];
        assert_eq!(
            plan_solo_anchor_formation_step(&ready_boxes, 3, Some(2)),
            SoloAnchorFormationAction::Ready
        );

        // Verify exact tap/swipe sequence on mock DeviceIo.
        struct MockDev {
            taps: Vec<(i32, i32)>,
            swipes: Vec<(i32, i32, i32, i32, u32)>,
        }
        impl DeviceIo for MockDev {
            fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
                Ok(RgbImage::new(1280, 720))
            }
            fn tap(&mut self, x: i32, y: i32) -> Result<(), DeviceError> {
                self.taps.push((x, y));
                Ok(())
            }
            fn swipe(
                &mut self,
                x1: i32,
                y1: i32,
                x2: i32,
                y2: i32,
                ms: u32,
            ) -> Result<(), DeviceError> {
                self.swipes.push((x1, y1, x2, y2, ms));
                Ok(())
            }
            fn reconnect(&mut self) -> Result<(), DeviceError> {
                Ok(())
            }
        }
        let mut dev = MockDev {
            taps: Vec::new(),
            swipes: Vec::new(),
        };
        execute_formation_slot_swap(&mut dev, 2, 3, 0).unwrap();
        assert_eq!(
            dev.taps,
            vec![FORMATION_CHANGE_ORDER_POS, FORMATION_CONFIRM_EDIT_POS]
        );
        assert_eq!(dev.swipes, vec![(536, 340, 752, 340, 600)]);
    }

    #[test]
    fn find_servant_id_for_slot_resolves_tie_by_intersecting_level_atk_and_skills() {
        let mut cache = RosterCache::default();
        let merlin = FormationSlotStats {
            level: Some(90),
            atk: Some(11546),
            skills: Some([10, 10, 10]),
            ..Default::default()
        };
        let zhuge = FormationSlotStats {
            level: Some(90),
            atk: Some(11860),
            skills: Some([6, 6, 6]),
            ..Default::default()
        };
        let castoria = FormationSlotStats {
            level: Some(90),
            atk: Some(11860),
            skills: Some([10, 10, 10]),
            ..Default::default()
        };
        let xu_fu_like = FormationSlotStats {
            level: Some(90),
            atk: Some(11860),
            skills: Some([8, 8, 8]),
            ..Default::default()
        };
        cache.record_servant_for("default", 150, &merlin);
        cache.record_servant_for("default", 37, &zhuge);
        cache.record_servant_for("default", 284, &castoria);
        cache.record_servant_for("default", 355, &xu_fu_like);

        // Even though (level=90, atk=11860) matches 3 servants and (level=90, skills=10/10/10)
        // matches 2 servants, intersecting both uniquely identifies Castoria (#284).
        let query = FormationSlotStats {
            level: Some(90),
            atk: Some(11860),
            skills: Some([10, 10, 10]),
            ..Default::default()
        };
        assert_eq!(cache.find_servant_id_for_slot("default", &query), Some(284));

        // If skills wasn't sampled yet, last_frontline_servant_id falls back when level & atk match.
        let frontline = [merlin.clone(), castoria.clone(), FormationSlotStats::default()];
        cache.record_last_frontline("default", &frontline, Some(444), [150, 284, 444]);
        let partial = FormationSlotStats {
            level: Some(90),
            atk: Some(11860),
            ..Default::default()
        };
        assert_eq!(cache.find_servant_id_for_slot("default", &partial), None);
        assert_eq!(
            cache.last_frontline_servant_id("default", 1, &partial),
            Some(284)
        );
    }

    #[test]
    fn last_backline_snapshot_restores_across_restart_and_rejects_mismatch() {
        let mut cache = RosterCache::default();
        let frontline = [
            FormationSlotStats {
                slot: 0,
                level: Some(90),
                atk: Some(11_484),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 1,
                level: Some(90),
                atk: Some(11_860),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 2,
                level: Some(120),
                atk: Some(18_531),
                is_support: true,
                ..Default::default()
            },
        ];
        let backline = [
            FormationSlotStats::default(),
            FormationSlotStats {
                slot: 4,
                level: Some(90),
                atk: Some(10_598),
                np_level: Some(2),
                skills: Some([10, 10, 10]),
                ce_name: Some("万华镜".into()),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 5,
                level: Some(80),
                atk: Some(8_120),
                ..Default::default()
            },
        ];

        assert!(cache.record_last_frontline("default", &frontline, Some(444), [150, 284, 444]));
        assert!(cache.record_last_backline("default", &backline, [0, 37, 50], Some(444), [150, 284, 444]));

        // Matching frontline restores backline stats & 3-slot IDs.
        let mut restored = std::array::from_fn(|i| FormationSlotStats {
            slot: 3 + i,
            ..Default::default()
        });
        let ids = cache.restore_last_backline("default", [150, 284, 444], &mut restored);
        assert_eq!(ids, Some([0, 37, 50]));
        assert_eq!(restored[0].atk, None);
        assert_eq!(restored[1].atk, Some(10_598));
        assert_eq!(restored[1].ce_name.as_deref(), Some("万华镜"));
        assert_eq!(restored[2].atk, Some(8_120));

        // Mismatched frontline rejects stale backline.
        let mut wrong = std::array::from_fn(|i| FormationSlotStats {
            slot: 3 + i,
            ..Default::default()
        });
        assert_eq!(
            cache.restore_last_backline("default", [418, 284, 444], &mut wrong),
            None
        );
        assert_eq!(wrong[1].atk, None);
    }
}
