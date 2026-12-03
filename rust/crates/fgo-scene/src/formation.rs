//! Formation-screen (`队伍确认`) frontline servant panel OCR reader, CE visual matcher & RosterCache.
//!
//! Reads the 3 frontline slots (`第一` / `第二` / `第三`) on a 1280×720 normalized frame
//! right before tapping `开始任务`:
//! - Real servant level (e.g. Lv.60 / Lv.100 / Lv.120)
//! - Real total HP & ATK (already includes Grails, Gold Fous, and equipped CE ATK!)
//! - Craft Essence visual recognition (`fgo/assets/cn/ce/*.png`, e.g. 天之杯 / 黑之圣杯) + MLB gold star
//! - Support badge (`+ 助战`)
//! - Rotating bottom-bar active skill levels (3-part `a/b/c`, distinguishing from 5-part append `-/-/-/-/2`)
//! - Rotating Noble Phantasm level (`宝具 Lv.x` / `Lv.x`)
//!
//! Persists owned servants' skill/NP levels into `config/roster.json` so subsequent runs
//! need 0 wait frames on the Formation screen (only a single-frame ATK + CE check).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::vision_ocr::ocr_roi;

/// Logical 1280×720 left edges of the 3 frontline servant cards on `队伍确认`.
const FRONT_SLOT_XS: [u32; 3] = [40, 238, 435];

const CE_THUMB_W: usize = 32;
const CE_THUMB_H: usize = 16;
const CE_MATCH_THRESHOLD: f64 = 0.14;

#[derive(Debug, Clone)]
struct CeTemplate {
    name: String,
    vec: Vec<f64>,
    sq_norm: f64,
}

/// Visual template bank for equipped Craft Essence banners loaded from `fgo/assets/cn/ce/*.png`.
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
        if self.class_text.is_empty() && !other.class_text.is_empty() {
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
        if self.np_level.is_none() && other.np_level.is_some() {
            self.np_level = other.np_level;
        }
        if self.skills.is_none() && other.skills.is_some() {
            self.skills = other.skills;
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountRoster {
    #[serde(default)]
    pub entries: HashMap<String, RosterEntry>,
    /// Owned servant profiles keyed by decimal `servant_id` (e.g. `"418"` for Ciel).
    #[serde(default)]
    pub servants: BTreeMap<String, AccountServantProfile>,
    /// Owned Master Mystic Codes (scanned from `御主装备` or configured manually).
    #[serde(default)]
    pub mystic_codes: Vec<OwnedMysticCode>,
    /// Currently equipped Mystic Code ID on this account, if known.
    #[serde(default)]
    pub equipped_mystic_code: Option<u32>,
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

    pub fn apply_to_slot(&self, slot: &mut FormationSlotStats) {
        self.apply_to_slot_for("default", slot);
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

    pub fn record_slot(&mut self, slot: &FormationSlotStats) -> bool {
        self.record_slot_for("default", slot)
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

    /// Match an owned `FormationSlotStats` back to a previously learned `servant_id` via `(level, atk)`
    /// or `(level, skills)` in `accounts[account].servants`.
    pub fn find_servant_id_for_slot(&self, account: &str, slot: &FormationSlotStats) -> Option<i32> {
        if slot.is_support {
            return None;
        }
        let acct = self.accounts.get(&norm_account(account))?;
        if let (Some(lv), Some(atk)) = (slot.level, slot.atk) {
            let exact: Vec<i32> = acct
                .servants
                .values()
                .filter(|p| p.level == Some(lv) && p.atk == Some(atk))
                .map(|p| p.servant_id)
                .collect();
            if exact.len() == 1 {
                return Some(exact[0]);
            }
        }
        if let (Some(lv), Some(sk)) = (slot.level, slot.skills) {
            let sk_match: Vec<i32> = acct
                .servants
                .values()
                .filter(|p| p.level == Some(lv) && p.skills == Some(sk))
                .map(|p| p.servant_id)
                .collect();
            if sk_match.len() == 1 {
                return Some(sk_match[0]);
            }
        }
        None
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

/// Parse rotating active skill levels (`a/b/c`, EXACTLY 3 slash-separated tokens).
/// Automatically rejects 5-part Append Skill lines (e.g. `-/-/-/-/2` or `-/-/-/10/10`)
/// AND truncated append lines like `-/10/10` (in FGO, Skill 1 is always unlocked before S2/S3).
pub fn parse_active_skills(text: &str) -> Option<[u32; 3]> {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            '／' | '\\' | '|' => '/',
            '—' | '–' | '－' => '-',
            _ => c,
        })
        .filter(|c| c.is_ascii_digit() || *c == '/' || *c == '-')
        .collect();
    let parts: Vec<&str> = cleaned.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() != 3 {
        return None;
    }
    let mut out = [0u32; 3];
    for (i, part) in parts.iter().enumerate() {
        if *part == "-" {
            out[i] = 0;
        } else {
            let v = part.parse::<u32>().ok()?;
            if !(1..=10).contains(&v) {
                return None;
            }
            out[i] = v;
        }
    }
    // Skill 1 is always unlocked on every servant; `0` in slot 0 means a truncated Append Skill line.
    if out[0] == 0 {
        return None;
    }
    Some(out)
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
    let (slot_ocr, ce_matches) = std::thread::scope(|s| {
        let ce_h = s.spawn(|| -> [Option<String>; 3] {
            std::array::from_fn(|slot| ce_bank.match_slot(frame, FRONT_SLOT_XS[slot]))
        });
        let slot_ocr: [_; 3] = std::array::from_fn(|slot| {
            let x0 = FRONT_SLOT_XS[slot];
            let x1 = x0 + 190;
            let top_boxes = ocr_roi(frame, x0, 175, x1, 228, 1);
            let class_boxes = ocr_roi(frame, x0, 218, x0 + 96, 256, 2);
            let skill_boxes = ocr_roi(frame, x0, 396, x1, 432, 2);
            let num_boxes = ocr_roi(frame, x0, 518, x1, 598, 1);
            (top_boxes, class_boxes, skill_boxes, num_boxes)
        });
        (slot_ocr, ce_h.join().unwrap_or_default())
    });

    std::array::from_fn(|slot| {
        let x0 = FRONT_SLOT_XS[slot];
        let (ref top_boxes, ref class_boxes, ref skill_boxes, ref num_boxes) = slot_ocr[slot];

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

        let mut skill_buf = String::new();
        for b in skill_boxes {
            skill_buf.push_str(b.text.trim());
        }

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
            np_level: parse_np_level(&np_buf),
            skills: parse_active_skills(&skill_buf),
            ce_name: ce_matches[slot].clone(),
            ce_mlb: has_ce_mlb_star(frame, x0),
            is_support: is_sup,
            skill_form: 0,
        }
    })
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
    #[cfg(target_os = "macos")]
    fn reads_real_formation_screenshot_09() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let img_path = root.join("artifacts/raw/09_formation.png");
        if !img_path.exists() {
            return;
        }
        let ce_bank = CeTemplateBank::load(&root.join("fgo/assets/cn/ce"));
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
}
