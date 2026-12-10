//! Multi-wave quest enemy intelligence:
//! - Loads static per-chapter main-story quest files from `data/quests/main/*.json`
//! - Auto-learns unknown/new quests during battle and persists runtime observations to `config/quests.json`

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

fn default_solo_support_slot() -> usize {
    3
}

fn default_solo_support_class() -> String {
    "berserker".to_string()
}

fn default_true() -> bool {
    true
}

/// Data-driven per-quest special battle preparation tactic loaded from `data/quests/main/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestTactic {
    /// Solo anchor carry tactic (e.g., 1.5M HP Beast I Goetia):
    /// Place fodder in slots 0..2, place a borrowed solo carry (e.g. Snow Castle Heracles) in
    /// `support_slot` (default 3 = 第四), and optionally switch to a dedicated `party_preset`.
    SoloAnchor {
        #[serde(default = "default_solo_support_slot")]
        support_slot: usize,
        #[serde(default = "default_solo_support_class")]
        support_class: String,
        #[serde(default)]
        prefer_servants: Vec<String>,
        #[serde(default)]
        party_preset: Option<u8>,
        #[serde(default = "default_true")]
        clear_backline: bool,
    },
}

/// Objective per-enemy World Model metadata synced from Atlas Academy quest stages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnemyIntel {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub class_id: u8,
    /// FGO attribute (`ATTR_SKY..ATTR_BEAST`, `0` = Unknown).
    #[serde(default)]
    pub attribute: u8,
    /// Objective trait bitmask (`TRAIT_*` flags in `fgo_battle`).
    #[serde(default)]
    pub traits: u64,
    /// Exact HP of each Break Bar in sequence (`[bar1_hp, bar2_hp, bar3_hp]`).
    #[serde(default)]
    pub bar_hps: Vec<i32>,
    #[serde(default)]
    pub atk: i32,
    #[serde(default)]
    pub charge_turn: i32,
    #[serde(default)]
    pub can_invul: bool,
    #[serde(default)]
    pub can_evade: bool,
    #[serde(default)]
    pub can_charge_np: bool,
    #[serde(default)]
    pub can_clear_buffs: bool,
}

impl EnemyIntel {
    /// Total Break Bars beyond Bar 1 (`bar_hps.len() - 1`).
    pub fn initial_break_bars(&self) -> u8 {
        self.bar_hps.len().saturating_sub(1) as u8
    }

    /// Return the subsequent Break Bar HPs remaining AFTER the current bar when
    /// `observed_break_bars` gems are still visible on screen.
    pub fn remaining_bar_hps(&self, observed_break_bars: u8) -> Vec<i32> {
        let want = observed_break_bars as usize;
        if want == 0 || self.bar_hps.len() <= 1 {
            return Vec::new();
        }
        let n = self.bar_hps.len();
        let start = n.saturating_sub(want);
        self.bar_hps[start..].to_vec()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveIntel {
    pub enemy_count: u8,
    pub max_hp: i32,
    pub enemy_hp: [i32; 3],
    #[serde(default)]
    pub enemies: Vec<EnemyIntel>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuestRecord {
    pub name: String,
    pub total_waves: i32,
    pub waves: BTreeMap<i32, WaveIntel>,
    /// Per-phase structured waves (`phase -> stages`) from Atlas Academy so multi-phase
    /// boss fights (e.g. LB1 Ivan Phase 1 vs Phase 2) resolve exact Break Bar HPs.
    #[serde(default)]
    pub phase_waves: BTreeMap<u8, Vec<WaveIntel>>,
    #[serde(default)]
    pub estimated: bool,
    /// True when the quest has an anti-Good immunity gimmick (e.g. Babylonia Quetzalcoatl),
    /// learned automatically after 2 consecutive zero-damage turns with an all-Good frontline.
    #[serde(default)]
    pub avoid_good: bool,
    /// Dominant enemy class ID (`1..=15, 20..=23`) loaded from quest DB or observed in battle.
    #[serde(default)]
    pub enemy_class: Option<u8>,
    /// Objective Boss NP damage resistance percentage (`0..=100`, e.g. Goetia Nega-Summon `100`).
    #[serde(default)]
    pub enemy_np_resist_pct: u8,
    /// Duration in turns for `enemy_np_resist_pct` from Turn 1 (e.g. Goetia Nega-Summon `3`).
    #[serde(default)]
    pub enemy_np_resist_turns: u8,
    /// True when the Boss fires an objective Turn-1 Pierce-Invincibility AoE nuke
    /// (e.g. Goetia's Turn-1 Ars Almadel Salomonis), counterable by Solemn Defense (`对肃正防御`).
    #[serde(default)]
    pub enemy_t1_pierce_nuke: bool,
    /// Optional data-driven special preparation tactic (e.g. `SoloAnchor`) for boss quests.
    #[serde(default)]
    pub tactic: Option<QuestTactic>,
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
    phase_waves: BTreeMap<String, Vec<StaticWaveEntry>>,
    #[serde(default)]
    estimated: bool,
    #[serde(default)]
    enemy_class: Option<u8>,
    #[serde(default)]
    avoid_good: bool,
    #[serde(default)]
    enemy_np_resist_pct: u8,
    #[serde(default)]
    enemy_np_resist_turns: u8,
    #[serde(default)]
    enemy_t1_pierce_nuke: bool,
    #[serde(default)]
    tactic: Option<QuestTactic>,
}

#[derive(Debug, Deserialize)]
struct StaticWaveEntry {
    stage: i32,
    enemy_count: u8,
    max_hp: i32,
    #[serde(default)]
    enemy_hp: [i32; 3],
    #[serde(default)]
    enemies: Vec<EnemyIntel>,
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
    pub fn load_runtime_file(&mut self, path: &Path) {
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let mut loaded: Self = serde_json::from_str(&text).unwrap_or_default();
        loaded.quests.retain(|k, _| is_cacheable_quest_key(k));
        self.quests = loaded.quests;
    }

    pub fn load(path: &Path) -> Self {
        let mut bank = Self::default();
        bank.load_runtime_file(path);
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
                if q.waves.is_empty() && q.enemy_class.is_none() && q.tactic.is_none() {
                    continue;
                }
                let all_estimated = q.estimated || (!q.waves.is_empty() && q.waves.iter().all(|w| w.estimated));
                let mut waves = BTreeMap::new();
                for w in q.waves {
                    waves.insert(
                        w.stage,
                        WaveIntel {
                            enemy_count: w.enemy_count,
                            max_hp: w.max_hp,
                            enemy_hp: w.enemy_hp,
                            enemies: w.enemies,
                        },
                    );
                }
                let mut phase_waves = BTreeMap::new();
                for (ph_str, p_list) in q.phase_waves {
                    if let Ok(ph_num) = ph_str.parse::<u8>() {
                        let converted: Vec<WaveIntel> = p_list
                            .into_iter()
                            .map(|w| WaveIntel {
                                enemy_count: w.enemy_count,
                                max_hp: w.max_hp,
                                enemy_hp: w.enemy_hp,
                                enemies: w.enemies,
                            })
                            .collect();
                        if !converted.is_empty() {
                            phase_waves.insert(ph_num, converted);
                        }
                    }
                }
                let rec = QuestRecord {
                    name: q.name.clone(),
                    total_waves: q.total_waves.max(waves.len() as i32),
                    waves,
                    phase_waves,
                    estimated: all_estimated,
                    avoid_good: q.avoid_good || is_known_anti_good_quest(&q.name),
                    enemy_class: q.enemy_class.or_else(|| known_quest_enemy_class(&q.name)),
                    enemy_np_resist_pct: q.enemy_np_resist_pct,
                    enemy_np_resist_turns: q.enemy_np_resist_turns,
                    enemy_t1_pierce_nuke: q.enemy_t1_pierce_nuke,
                    tactic: q.tactic,
                };
                for key_raw in [&q.name, &q.spot_name] {
                    let norm = normalize_quest_key(key_raw);
                    if norm.chars().count() >= 2 {
                        self.static_quests
                            .entry(norm)
                            .and_modify(|existing| {
                                // Keep the phase with the highest boss HP when multiple phases share a name,
                                // while preserving any curated tactic/enemy_class/np_resist/t1_pierce_nuke.
                                let new_max = rec.waves.values().map(|w| w.max_hp).max().unwrap_or(0);
                                let old_max = existing.waves.values().map(|w| w.max_hp).max().unwrap_or(0);
                                if new_max > old_max || (existing.tactic.is_none() && rec.tactic.is_some()) {
                                    let fallback_tactic = existing.tactic.clone();
                                    let fallback_cls = existing.enemy_class;
                                    let fallback_res =
                                        (existing.enemy_np_resist_pct, existing.enemy_np_resist_turns);
                                    let fallback_nuke = existing.enemy_t1_pierce_nuke;
                                    *existing = rec.clone();
                                    if existing.tactic.is_none() {
                                        existing.tactic = fallback_tactic;
                                    }
                                    if existing.enemy_class.is_none() {
                                        existing.enemy_class = fallback_cls;
                                    }
                                    if existing.enemy_np_resist_turns == 0 && fallback_res.1 > 0 {
                                        existing.enemy_np_resist_pct = fallback_res.0;
                                        existing.enemy_np_resist_turns = fallback_res.1;
                                    }
                                    if !existing.enemy_t1_pierce_nuke && fallback_nuke {
                                        existing.enemy_t1_pierce_nuke = true;
                                    }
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
            ..Default::default()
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
            enemies: Vec::new(),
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

    fn find_static_record(&self, quest_key: &str) -> Option<&QuestRecord> {
        if !is_cacheable_quest_key(quest_key) {
            return None;
        }
        let norm = normalize_quest_key(quest_key.trim());
        if norm.chars().count() < 2 {
            return None;
        }
        if let Some(rec) = self.static_quests.get(&norm) {
            return Some(rec);
        }
        self.static_quests
            .iter()
            .filter(|(k, _)| k.contains(&norm) || norm.contains(k.as_str()))
            .min_by_key(|(k, _)| k.len().abs_diff(norm.len()))
            .map(|(_, rec)| rec)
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
        if norm.chars().count() >= 2 {
            if let Some((_, rec)) = self
                .quests
                .iter()
                .find(|(k, _)| normalize_quest_key(k) == norm)
            {
                return Some(rec);
            }
        }
        self.find_static_record(quest_key)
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
            || self.find_static_record(quest_key).is_some_and(|r| r.avoid_good)
    }

    /// Dominant enemy class ID (`1..=15, 20..=23`) if known from static data or prior battle observation.
    pub fn dominant_enemy_class(&self, quest_key: &str) -> Option<u8> {
        self.find_record(quest_key)
            .and_then(|r| r.enemy_class)
            .or_else(|| self.find_static_record(quest_key).and_then(|r| r.enemy_class))
            .or_else(|| known_quest_enemy_class(quest_key))
    }

    /// Data-driven special battle preparation tactic (`SoloAnchor`, etc.) if configured in static quest DB.
    pub fn quest_tactic(&self, quest_key: &str) -> Option<&QuestTactic> {
        self.find_record(quest_key)
            .and_then(|r| r.tactic.as_ref())
            .or_else(|| self.find_static_record(quest_key).and_then(|r| r.tactic.as_ref()))
    }

    /// Objective Boss NP damage resistance `(resist_pct, turns)` from static quest DB
    /// (e.g. Goetia's Nega-Summon: `(100, 3)`).
    pub fn enemy_np_resist(&self, quest_key: &str) -> (u8, u8) {
        self.find_record(quest_key)
            .filter(|r| r.enemy_np_resist_turns > 0 && r.enemy_np_resist_pct > 0)
            .or_else(|| {
                self.find_static_record(quest_key)
                    .filter(|r| r.enemy_np_resist_turns > 0 && r.enemy_np_resist_pct > 0)
            })
            .map(|r| (r.enemy_np_resist_pct.min(100), r.enemy_np_resist_turns))
            .unwrap_or((0, 0))
    }

    /// Whether the Boss fires an objective Turn-1 Pierce-Invincibility AoE nuke
    /// (e.g. Goetia's Turn-1 Ars Almadel Salomonis).
    pub fn has_t1_pierce_nuke(&self, quest_key: &str) -> bool {
        self.find_record(quest_key).is_some_and(|r| r.enemy_t1_pierce_nuke)
            || self.find_static_record(quest_key).is_some_and(|r| r.enemy_t1_pierce_nuke)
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

    /// Persist a runtime-learned dominant enemy class ID (`1..=23`) for `quest_key`.
    pub fn record_enemy_class(&mut self, quest_key: &str, class_id: u8) -> bool {
        if !(1..=23).contains(&class_id) || !is_cacheable_quest_key(quest_key) {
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

    /// Match an observed enemy `(observed_hp, observed_class, observed_break_bars)` against
    /// Atlas Academy structured quest metadata to recover exact subsequent Break Bar HPs,
    /// Sky/Earth/Man/Star/Beast attribute, and trait bitmask.
    ///
    /// First searches `quest_key` across all recorded phases; if `quest_key` is empty/unmatched
    /// (e.g. mid-battle attach or manual recording without quest title), falls back to an exact
    /// Bar-HP + class + remaining-bars match across `static_quests` (for bosses `>= 40_000` HP).
    pub fn match_enemy_world_intel(
        &self,
        quest_key: &str,
        stage: i32,
        observed_hp: i32,
        observed_class: Option<u8>,
        observed_break_bars: u8,
    ) -> Option<EnemyIntel> {
        if observed_hp <= 0 {
            return None;
        }
        let stage_idx = (stage.max(1) - 1) as usize;
        let match_in_record = |rec: &QuestRecord, exact_hp_only: bool| -> Option<EnemyIntel> {
            let mut candidates: Vec<&EnemyIntel> = Vec::new();
            for p_waves in rec.phase_waves.values() {
                if let Some(w) = p_waves.get(stage_idx) {
                    candidates.extend(w.enemies.iter());
                }
            }
            if let Some(w) = rec.waves.get(&stage.max(1)) {
                candidates.extend(w.enemies.iter());
            }
            let mut best: Option<(i32, &EnemyIntel)> = None;
            for en in candidates {
                if en.bar_hps.is_empty() {
                    continue;
                }
                if let Some(cls) = observed_class {
                    if cls > 0 && en.class_id > 0 && en.class_id != cls {
                        continue;
                    }
                }
                let n = en.bar_hps.len();
                let rem = observed_break_bars as usize;
                if rem >= n {
                    continue;
                }
                let bar_idx = n - 1 - rem;
                let bar_hp = en.bar_hps[bar_idx];
                let diff = (bar_hp - observed_hp).abs();
                let is_exact = diff == 0;
                let is_damaged_same_bar =
                    !exact_hp_only && observed_hp <= bar_hp && observed_hp * 2 >= bar_hp;
                if is_exact {
                    return Some(en.clone());
                }
                if is_damaged_same_bar {
                    let score = diff;
                    if best.is_none_or(|(b_sc, _)| score < b_sc) {
                        best = Some((score, en));
                    }
                }
            }
            best.map(|(_, en)| en.clone())
        };

        if let Some(rec) = self.find_static_record(quest_key) {
            if let Some(hit) = match_in_record(rec, false) {
                return Some(hit);
            }
        }

        // Global exact-bar-HP fingerprint fallback for mid-battle start / offline recordings.
        if observed_hp >= 40_000 {
            let mut found: Option<EnemyIntel> = None;
            for rec in self.static_quests.values() {
                if let Some(hit) = match_in_record(rec, true) {
                    if found.as_ref().is_none_or(|cur| cur.bar_hps.len() < hit.bar_hps.len()) {
                        found = Some(hit);
                    }
                }
            }
            return found;
        }
        None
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
                waves: BTreeMap::from([(1, WaveIntel { enemy_count: 1, max_hp: 10000, enemy_hp: [10000, 0, 0], enemies: Vec::new() })]),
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

    #[test]
    fn loads_enemy_class_and_solo_anchor_tactic_from_solomon_static_db() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let main_dir = root.join("data/quests/main");
        let mut bank = QuestIntelBank::default();
        let loaded = bank.load_static_dir(&main_dir);
        assert!(loaded >= 200, "expected >=200 static main quests, got {loaded}");
        assert_eq!(bank.dominant_enemy_class("未来"), Some(fgo_battle::CLASS_BEAST_I));
        assert_eq!(bank.upcoming_wave_max_hp("未来", 0), Some(1_500_000));
        assert_eq!(
            bank.enemy_np_resist("未来"),
            (100, 3),
            "1.5M Goetia quest must load Nega-Summon 100% NP resist for 3 turns"
        );
        assert!(
            bank.has_t1_pierce_nuke("未来"),
            "1.5M Goetia quest must load Turn-1 Pierce-Invincibility nuke physics"
        );
        match bank.quest_tactic("未来") {
            Some(QuestTactic::SoloAnchor {
                support_slot,
                support_class,
                prefer_servants,
                party_preset,
                clear_backline,
            }) => {
                assert_eq!(*support_slot, 3);
                assert_eq!(support_class, "berserker");
                assert!(prefer_servants.iter().any(|s| s.contains("赫拉克勒斯")));
                assert_eq!(*party_preset, Some(2));
                assert!(*clear_backline);
            }
            other => panic!("expected SoloAnchor tactic for 未来, got {other:?}"),
        }

        // Runtime cache entry without enemy_class/tactic (e.g. from config/quests.json)
        // must NEVER shadow static DB's enemy_class or SoloAnchor tactic!
        bank.record_wave("未来", 1, 1, [1_500_000, 0, 0]);
        assert_eq!(bank.dominant_enemy_class("未来"), Some(fgo_battle::CLASS_BEAST_I));
        assert!(bank.quest_tactic("未来").is_some());

        // LB1 Ivan (`雷帝君临`, Phase 2): exact multi-bar shift collapse (1 enemy, NOT 3!) +
        // attribute/traits + global exact-bar-HP lookup without quest title.
        let ivan = bank
            .match_enemy_world_intel("", 1, 245_005, Some(fgo_battle::CLASS_RIDER), 2)
            .expect("global boss bar-HP lookup must match LB1 Ivan Phase 2");
        assert_eq!(ivan.bar_hps, vec![245_005, 309_229, 356_803]);
        assert_eq!(ivan.remaining_bar_hps(2), vec![309_229, 356_803]);
        assert_eq!(ivan.remaining_bar_hps(1), vec![356_803]);
        assert_eq!(ivan.remaining_bar_hps(0), Vec::<i32>::new());
        assert_eq!(ivan.attribute, fgo_battle::ATTR_MAN);
        assert!(ivan.can_invul);
        assert!(ivan.traits & fgo_battle::TRAIT_KING != 0);
        assert!(ivan.traits & fgo_battle::TRAIT_GIANT != 0);
    }

    #[test]
    fn find_record_normalizes_whitespace_in_runtime_quests() {
        let mut bank = QuestIntelBank::default();
        bank.record_wave("最终物资补给作战 V", 1, 1, [1_803_370, 0, 0]);
        let waves = bank.upcoming_waves("最终物资补给作战V", 1);
        assert_eq!(waves, vec![[1_803_370, 0, 0]]);
    }
}
