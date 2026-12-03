//! Multi-wave quest enemy intelligence:
//! - Loads static per-chapter main-story quest files from `data/quests/main/*.json`
//! - Auto-learns unknown/new quests during battle and persists runtime observations to `config/quests.json`

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveIntel {
    pub enemy_count: u8,
    pub max_hp: i32,
    pub enemy_hp: [i32; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuestRecord {
    pub name: String,
    pub total_waves: i32,
    pub waves: BTreeMap<i32, WaveIntel>,
    #[serde(default)]
    pub estimated: bool,
    /// True when the quest has an anti-Good immunity gimmick (e.g. Babylonia Quetzalcoatl),
    /// learned automatically after 2 consecutive zero-damage turns with an all-Good frontline.
    #[serde(default)]
    pub avoid_good: bool,
    /// Dominant enemy class ID (`1..=14`) observed in battle, used for class-advantage support selection.
    #[serde(default)]
    pub enemy_class: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuestIntelBank {
    #[serde(default)]
    pub quests: HashMap<String, QuestRecord>,
    /// Static chapter quest database loaded from `data/quests/main/*.json` (not written back to `config/quests.json`).
    #[serde(skip)]
    static_quests: HashMap<String, QuestRecord>,
}

#[derive(Debug, Deserialize)]
struct StaticChapterFile {
    #[serde(default)]
    quests: Vec<StaticQuestEntry>,
}

#[derive(Debug, Deserialize)]
struct StaticQuestEntry {
    name: String,
    #[serde(default)]
    spot_name: String,
    #[serde(default)]
    total_waves: i32,
    #[serde(default)]
    waves: Vec<StaticWaveEntry>,
    #[serde(default)]
    estimated: bool,
}

#[derive(Debug, Deserialize)]
struct StaticWaveEntry {
    stage: i32,
    enemy_count: u8,
    max_hp: i32,
    #[serde(default)]
    enemy_hp: [i32; 3],
    #[serde(default)]
    estimated: bool,
}

fn normalize_quest_key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '・' | '。' | '.' | '-' | '_' | '：' | ':'))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Returns `true` only for genuine quest titles that are safe to cache and query.
/// Rejects placeholder/UI-noise keys such as `"default"`, `"上次执行"`, `"新！"`, or 1-char symbols.
pub fn is_cacheable_quest_key(key: &str) -> bool {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
        return false;
    }
    let norm = normalize_quest_key(trimmed);
    if norm.chars().count() < 2 {
        return false;
    }
    !matches!(
        trimmed,
        "上次执行" | "新！" | "新" | "主线" | "主线关卡" | "自由关卡" | "无战斗" | "消耗" | "任务进行度"
    )
}

impl QuestIntelBank {
    pub fn load(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut bank: Self = serde_json::from_str(&text).unwrap_or_default();
        // Self-heal legacy polluted entries (e.g. "default", "上次执行", "→", "尼") on load.
        bank.quests.retain(|k, _| is_cacheable_quest_key(k));
        bank
    }

    /// Load all per-chapter static quest JSON files under `dir` (e.g. `data/quests/main/`).
    pub fn load_static_dir(&mut self, dir: &Path) -> usize {
        let Ok(entries) = fs::read_dir(dir) else {
            return 0;
        };
        let mut loaded = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some("index.json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(chapter) = serde_json::from_str::<StaticChapterFile>(&text) else {
                continue;
            };
            for q in chapter.quests {
                if q.waves.is_empty() {
                    continue;
                }
                let all_estimated = q.estimated || q.waves.iter().all(|w| w.estimated);
                let mut waves = BTreeMap::new();
                for w in q.waves {
                    waves.insert(
                        w.stage,
                        WaveIntel {
                            enemy_count: w.enemy_count,
                            max_hp: w.max_hp,
                            enemy_hp: w.enemy_hp,
                        },
                    );
                }
                let rec = QuestRecord {
                    name: q.name.clone(),
                    total_waves: q.total_waves.max(waves.len() as i32),
                    waves,
                    estimated: all_estimated,
                    avoid_good: is_known_anti_good_quest(&q.name),
                    enemy_class: known_quest_enemy_class(&q.name),
                };
                for key_raw in [&q.name, &q.spot_name] {
                    let norm = normalize_quest_key(key_raw);
                    if norm.chars().count() >= 2 {
                        self.static_quests
                            .entry(norm)
                            .and_modify(|existing| {
                                // Keep the phase with the highest boss HP when multiple phases share a name.
                                let new_max = rec.waves.values().map(|w| w.max_hp).max().unwrap_or(0);
                                let old_max = existing.waves.values().map(|w| w.max_hp).max().unwrap_or(0);
                                if new_max > old_max {
                                    *existing = rec.clone();
                                }
                            })
                            .or_insert_with(|| rec.clone());
                    }
                }
                loaded += 1;
            }
        }
        loaded
    }

    pub fn static_quest_count(&self) -> usize {
        self.static_quests.len()
    }

    pub fn save(&self, path: &Path) -> Result<(), std::io::Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, json)
    }

    /// Record observed enemy HPs for a wave. Preserves the highest observed wave HP
    /// so mid-wave damaged readings never overwrite full-wave start HP, while refusing
    /// uncacheable placeholder/UI-noise keys.
    pub fn record_wave(
        &mut self,
        quest_key: &str,
        stage: i32,
        total_waves: i32,
        enemy_hp: [i32; 3],
    ) {
        if stage <= 0 || !is_cacheable_quest_key(quest_key) {
            return;
        }
        let max_hp = enemy_hp.iter().copied().filter(|&hp| hp > 0).max().unwrap_or(0);
        if max_hp <= 0 {
            return;
        }
        let count = enemy_hp.iter().filter(|&&hp| hp > 0).count() as u8;
        let key = quest_key.trim().to_string();

        let record = self.quests.entry(key.clone()).or_insert_with(|| QuestRecord {
            name: key,
            total_waves: total_waves.max(stage),
            waves: BTreeMap::new(),
            estimated: false,
            avoid_good: false,
            enemy_class: None,
        });
        // If total wave count changed (e.g. a different phase of the same section), reset stale waves
        // instead of merging incompatible battles together.
        if total_waves > 0 && record.total_waves > 0 && record.total_waves != total_waves {
            record.waves.clear();
            record.total_waves = total_waves.max(stage);
        } else {
            record.total_waves = record.total_waves.max(total_waves).max(stage);
        }
        record.estimated = false;

        let entry = record.waves.entry(stage).or_insert(WaveIntel {
            enemy_count: count,
            max_hp,
            enemy_hp,
        });
        if max_hp > entry.max_hp || count > entry.enemy_count {
            entry.max_hp = entry.max_hp.max(max_hp);
            entry.enemy_count = entry.enemy_count.max(count);
            for i in 0..3 {
                if enemy_hp[i] > entry.enemy_hp[i] {
                    entry.enemy_hp[i] = enemy_hp[i];
                }
            }
        }
    }

    fn find_record(&self, quest_key: &str) -> Option<&QuestRecord> {
        if !is_cacheable_quest_key(quest_key) {
            return None;
        }
        let key = quest_key.trim();
        if let Some(rec) = self.quests.get(key) {
            return Some(rec);
        }
        let norm = normalize_quest_key(key);
        if norm.chars().count() < 2 {
            return None;
        }
        if let Some(rec) = self.static_quests.get(&norm) {
            return Some(rec);
        }
        // Fuzzy substring fallback for OCR quest titles (e.g. "第1节 燃烧的街区").
        self.static_quests
            .iter()
            .filter(|(k, _)| k.contains(&norm) || norm.contains(k.as_str()))
            .min_by_key(|(k, _)| k.len().abs_diff(norm.len()))
            .map(|(_, rec)| rec)
    }

    /// Sanity gate: confirm a cached/static `QuestRecord` actually matches the live battle's
    /// wave count and current-wave enemy scale before trusting its upcoming waves.
    fn record_matches_live(
        rec: &QuestRecord,
        current_stage: i32,
        stage_total: i32,
        current_enemy_hp: [i32; 3],
    ) -> bool {
        if stage_total > 0 && rec.total_waves > 0 && rec.total_waves != stage_total {
            return false;
        }
        let cur_max = current_enemy_hp.iter().copied().filter(|&hp| hp > 0).max().unwrap_or(0);
        let cur_count = current_enemy_hp.iter().filter(|&&hp| hp > 0).count() as u8;
        if cur_max > 0 {
            if let Some(w) = rec.waves.get(&current_stage) {
                if w.max_hp > 0 {
                    // Reject if live max HP exceeds cached max HP by >2.5x, or if cached wave
                    // has both >2.5x higher HP AND strictly more enemies (classic cross-battle mismatch).
                    if (cur_max as f64) > (w.max_hp as f64) * 2.5 {
                        return false;
                    }
                    if (w.max_hp as f64) > (cur_max as f64) * 2.5 && w.enemy_count > cur_count {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Return the maximum enemy HP known in any wave after `current_stage`.
    pub fn upcoming_wave_max_hp(&self, quest_key: &str, current_stage: i32) -> Option<i32> {
        let rec = self.find_record(quest_key)?;
        rec.waves
            .iter()
            .filter(|&(&w, _)| w > current_stage)
            .map(|(_, intel)| intel.max_hp)
            .max()
    }

    /// Validated variant of `upcoming_wave_max_hp` that rejects mismatched/stale quest records.
    pub fn upcoming_wave_max_hp_validated(
        &self,
        quest_key: &str,
        current_stage: i32,
        stage_total: i32,
        current_enemy_hp: [i32; 3],
    ) -> Option<i32> {
        let rec = self.find_record(quest_key)?;
        if !Self::record_matches_live(rec, current_stage, stage_total, current_enemy_hp) {
            return None;
        }
        rec.waves
            .iter()
            .filter(|&(&w, _)| w > current_stage)
            .map(|(_, intel)| intel.max_hp)
            .max()
    }

    /// Return ordered enemy HP arrays for all known waves after `current_stage`.
    pub fn upcoming_waves(&self, quest_key: &str, current_stage: i32) -> Vec<[i32; 3]> {
        let Some(rec) = self.find_record(quest_key) else {
            return Vec::new();
        };
        rec.waves
            .iter()
            .filter(|&(&w, _)| w > current_stage)
            .map(|(_, intel)| {
                if intel.enemy_hp.iter().any(|&hp| hp > 0) {
                    intel.enemy_hp
                } else if intel.max_hp > 0 {
                    [intel.max_hp, 0, 0]
                } else {
                    [0, 0, 0]
                }
            })
            .filter(|arr| arr.iter().any(|&hp| hp > 0))
            .collect()
    }

    /// Validated variant of `upcoming_waves` that rejects mismatched/stale quest records.
    pub fn upcoming_waves_validated(
        &self,
        quest_key: &str,
        current_stage: i32,
        stage_total: i32,
        current_enemy_hp: [i32; 3],
    ) -> Vec<[i32; 3]> {
        let Some(rec) = self.find_record(quest_key) else {
            return Vec::new();
        };
        if !Self::record_matches_live(rec, current_stage, stage_total, current_enemy_hp) {
            return Vec::new();
        }
        rec.waves
            .iter()
            .filter(|&(&w, _)| w > current_stage)
            .map(|(_, intel)| {
                if intel.enemy_hp.iter().any(|&hp| hp > 0) {
                    intel.enemy_hp
                } else if intel.max_hp > 0 {
                    [intel.max_hp, 0, 0]
                } else {
                    [0, 0, 0]
                }
            })
            .filter(|arr| arr.iter().any(|&hp| hp > 0))
            .collect()
    }

    /// Return `Some(true)` if every known wave of the quest has exactly 1 enemy,
    /// `Some(false)` if any wave has >= 2 enemies, or `None` if unknown / estimated-only.
    pub fn is_single_enemy_only(&self, quest_key: &str) -> Option<bool> {
        let rec = self.find_record(quest_key)?;
        if rec.estimated || rec.waves.is_empty() || rec.waves.values().any(|w| w.enemy_count == 0) {
            return None;
        }
        Some(rec.waves.values().all(|w| w.enemy_count == 1))
    }

    /// Whether Good-alignment servants should be avoided for this quest (known gimmick or learned).
    pub fn should_avoid_good(&self, quest_key: &str) -> bool {
        if is_known_anti_good_quest(quest_key) {
            return true;
        }
        self.find_record(quest_key).is_some_and(|r| r.avoid_good)
    }

    /// Dominant enemy class ID (`1..=14`) if known from static data or prior battle observation.
    pub fn dominant_enemy_class(&self, quest_key: &str) -> Option<u8> {
        self.find_record(quest_key)
            .and_then(|r| r.enemy_class)
            .or_else(|| known_quest_enemy_class(quest_key))
    }

    /// Persist a runtime-learned `avoid_good` flag for `quest_key`.
    pub fn record_avoid_good(&mut self, quest_key: &str) -> bool {
        if !is_cacheable_quest_key(quest_key) {
            return false;
        }
        let key = quest_key.trim().to_string();
        let rec = self.quests.entry(key.clone()).or_insert_with(|| QuestRecord {
            name: key,
            ..Default::default()
        });
        if rec.avoid_good {
            return false;
        }
        rec.avoid_good = true;
        true
    }

    /// Persist a runtime-learned dominant enemy class ID (`1..=14`) for `quest_key`.
    pub fn record_enemy_class(&mut self, quest_key: &str, class_id: u8) -> bool {
        if !(1..=14).contains(&class_id) || !is_cacheable_quest_key(quest_key) {
            return false;
        }
        let key = quest_key.trim().to_string();
        let rec = self.quests.entry(key.clone()).or_insert_with(|| QuestRecord {
            name: key,
            ..Default::default()
        });
        if rec.enemy_class == Some(class_id) {
            return false;
        }
        rec.enemy_class = Some(class_id);
        true
    }
}

fn is_known_anti_good_quest(quest_name: &str) -> bool {
    quest_name.contains("你好，太阳女神")
        || quest_name.contains("太阳神殿")
        || quest_name.contains("魁札尔")
}

fn known_quest_enemy_class(quest_name: &str) -> Option<u8> {
    if quest_name.contains("你好，太阳女神") || quest_name.contains("太阳神殿") {
        Some(4)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_multi_wave_hp_and_reports_upcoming_boss_hp() {
        let mut bank = QuestIntelBank::default();
        bank.record_wave("冬木X-F", 1, 3, [7961, 7961, 7961]);
        bank.record_wave("冬木X-F", 2, 3, [18500, 18500, 0]);
        bank.record_wave("冬木X-F", 3, 3, [210000, 45000, 0]);
        bank.record_wave("冬木X-F", 3, 3, [50000, 0, 0]);

        assert_eq!(bank.upcoming_wave_max_hp("冬木X-F", 1), Some(210000));
        assert_eq!(bank.upcoming_wave_max_hp("冬木X-F", 2), Some(210000));
        assert_eq!(bank.upcoming_wave_max_hp("冬木X-F", 3), None);
        assert_eq!(bank.is_single_enemy_only("冬木X-F"), Some(false));
    }

    #[test]
    fn detects_single_enemy_only_quests_and_ignores_estimated() {
        let mut bank = QuestIntelBank::default();
        bank.record_wave("单体Boss战", 1, 2, [120000, 0, 0]);
        bank.record_wave("单体Boss战", 2, 2, [350000, 0, 0]);
        assert_eq!(bank.is_single_enemy_only("单体Boss战"), Some(true));

        bank.static_quests.insert(
            "占位关卡".to_string(),
            QuestRecord {
                name: "占位关卡".into(),
                total_waves: 1,
                waves: BTreeMap::from([(1, WaveIntel { enemy_count: 1, max_hp: 10000, enemy_hp: [10000, 0, 0] })]),
                estimated: true,
                ..Default::default()
            },
        );
        assert_eq!(bank.is_single_enemy_only("占位关卡"), None);
    }

    #[test]
    fn rejects_uncacheable_keys_and_validates_live_wave_consistency() {
        let mut bank = QuestIntelBank::default();
        for bad in ["default", "", "→", "尼", "上次执行", "新！"] {
            assert!(!is_cacheable_quest_key(bad), "should reject {bad:?}");
            bank.record_wave(bad, 1, 3, [592_242, 9_087, 8_817]);
            bank.record_wave(bad, 2, 3, [378_360, 69_069, 29_491]);
            assert!(bank.upcoming_waves(bad, 1).is_empty());
        }

        bank.record_wave("早安，金星女神 (1/4)", 1, 3, [592_242, 9_087, 8_817]);
        bank.record_wave("早安，金星女神 (1/4)", 2, 3, [378_360, 69_069, 29_491]);
        bank.record_wave("早安，金星女神 (1/4)", 3, 3, [370_686, 203_132, 44_317]);
        assert!(
            bank.upcoming_waves_validated("早安，金星女神 (1/4)", 1, 3, [0, 0, 110_334])
                .is_empty(),
            "single 110k enemy must reject cached 3-enemy 592k wave"
        );
        assert!(
            bank.upcoming_waves_validated("早安，金星女神 (1/4)", 1, 2, [592_242, 9_087, 8_817])
                .is_empty(),
            "mismatched stage_total must reject cached upcoming waves"
        );
        assert_eq!(
            bank.upcoming_waves_validated("早安，金星女神 (1/4)", 1, 3, [592_242, 9_087, 8_817])
                .len(),
            2,
            "matching wave scale and stage_total should return cached upcoming waves"
        );
    }
}
