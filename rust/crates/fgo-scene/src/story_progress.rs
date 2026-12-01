//! Per-account FGO Main Story progress tracker backed by `data/quests/main/*.json`
//! and persisted to `config/story_progress.json`.
//!
//! Enables weather/fog-proof map navigation (matching the expected `spot_name` directly
//! when the `下一个` arrow is obscured by effects such as Camelot's sandstorm) and
//! main-quest disambiguation on `QuestDetail` when Main + Free quests appear together.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::vision_ocr::OcrBox;

#[derive(Debug, Clone, Deserialize)]
struct StaticChapterFile {
    war_id: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    long_name: String,
    #[serde(default)]
    quests: Vec<StaticQuestEntry>,
}

#[derive(Debug, Clone, Deserialize)]
struct StaticWaveEntry {
    #[serde(default)]
    enemy_count: u8,
    #[serde(default)]
    estimated: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct StaticQuestEntry {
    quest_id: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    spot_name: String,
    #[serde(default)]
    phases: Vec<u32>,
    #[serde(default)]
    waves: Vec<StaticWaveEntry>,
    #[serde(default)]
    estimated: bool,
    /// Per-phase real wave enemy counts keyed by 1-based phase number (e.g. `"1": [3, 3, 1]`).
    #[serde(default)]
    phase_enemy_counts: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct MainQuestEntry {
    pub quest_id: u32,
    pub name: String,
    pub spot_name: String,
    pub phase_count: usize,
    /// Per-phase real wave enemy counts keyed by 0-based `phase_idx`.
    pub phase_enemy_counts: BTreeMap<usize, Vec<u8>>,
    /// Fallback quest-level real wave enemy counts when `waves` is non-estimated.
    pub real_enemy_counts: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct MainChapter {
    pub war_id: u32,
    pub name: String,
    pub long_name: String,
    pub quests: Vec<MainQuestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct AccountProgress {
    pub war_id: u32,
    pub quest_idx: usize,
    pub phase_idx: usize,
    #[serde(default)]
    pub chapter_name: String,
    #[serde(default)]
    pub quest_name: String,
    #[serde(default)]
    pub spot_name: String,
}

fn default_account() -> String {
    "default".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryProgressStore {
    #[serde(default = "default_account")]
    pub active_account: String,
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountProgress>,
}

impl Default for StoryProgressStore {
    fn default() -> Self {
        Self {
            active_account: default_account(),
            accounts: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct StoryProgressTracker {
    chapters: Vec<MainChapter>,
    store: StoryProgressStore,
    save_path: Option<PathBuf>,
}

fn normalize_cn(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '•' | '・' | '「' | '」' | '『' | '』' | '《' | '》' | '-' | '—' | '─' | '、' | '，' | '。' | '！' | '？' | '：'))
        .collect::<String>()
        .to_lowercase()
}

fn strip_quest_fraction(name: &str) -> String {
    let head = name
        .split_once('（')
        .or_else(|| name.split_once('('))
        .map_or(name, |(l, _)| l);
    normalize_cn(head)
}

/// Parse explicit 1-based section number from `QuestDetail` badge text (e.g. `第2节` -> `Some(2)`).
fn parse_section_number(norm_text: &str) -> Option<usize> {
    let mut rest = norm_text;
    while let Some(pos) = rest.find('第') {
        let after = &rest[pos + '第'.len_utf8()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let tail = &after[digits.len()..];
            if tail.starts_with('节') || tail.starts_with('節') {
                if let Ok(n) = digits.parse::<usize>() {
                    if (1..=40).contains(&n) {
                        return Some(n);
                    }
                }
            }
        }
        rest = after;
    }
    None
}

fn box_center(b: &OcrBox) -> (i32, i32) {
    (
        (0.5 * (b.x0 + b.x1)).round() as i32,
        (0.5 * (b.y0 + b.y1)).round() as i32,
    )
}

impl StoryProgressTracker {
    pub fn load(quests_dir: &Path, progress_path: Option<PathBuf>) -> Self {
        let mut chapters = Vec::new();
        if let Ok(entries) = fs::read_dir(quests_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if p.file_name().and_then(|s| s.to_str()) == Some("index.json") {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&p) else { continue };
                let Ok(file) = serde_json::from_str::<StaticChapterFile>(&raw) else { continue };
                if file.quests.is_empty() {
                    continue;
                }
                let quests = file
                    .quests
                    .into_iter()
                    .map(|q| {
                        let phase_enemy_counts: BTreeMap<usize, Vec<u8>> = q
                            .phase_enemy_counts
                            .into_iter()
                            .filter_map(|(k, v)| {
                                let idx = k.parse::<usize>().ok()?.checked_sub(1)?;
                                (!v.is_empty()).then_some((idx, v))
                            })
                            .collect();
                        let real_enemy_counts = if !q.estimated
                            && !q.waves.is_empty()
                            && q.waves.iter().all(|w| !w.estimated && w.enemy_count > 0)
                        {
                            Some(q.waves.iter().map(|w| w.enemy_count).collect())
                        } else {
                            None
                        };
                        MainQuestEntry {
                            quest_id: q.quest_id,
                            name: q.name,
                            spot_name: q.spot_name,
                            phase_count: q.phases.len().max(1),
                            phase_enemy_counts,
                            real_enemy_counts,
                        }
                    })
                    .collect();
                chapters.push(MainChapter {
                    war_id: file.war_id,
                    name: file.name,
                    long_name: file.long_name,
                    quests,
                });
            }
        }
        chapters.sort_by_key(|c| c.war_id);

        let store = progress_path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|raw| serde_json::from_str::<StoryProgressStore>(&raw).ok())
            .unwrap_or_default();

        let mut tracker = Self {
            chapters,
            store,
            save_path: progress_path,
        };
        tracker.refresh_cached_labels();
        tracker
    }

    pub fn chapters(&self) -> &[MainChapter] {
        &self.chapters
    }

    pub fn active_account(&self) -> &str {
        &self.store.active_account
    }

    pub fn set_active_account(&mut self, account: impl Into<String>) {
        let name = account.into().trim().to_string();
        if !name.is_empty() {
            self.store.active_account = name;
            self.refresh_cached_labels();
            self.save();
        }
    }

    pub fn current_progress(&self) -> Option<&AccountProgress> {
        self.store.accounts.get(&self.store.active_account)
    }

    pub fn current(&self) -> Option<(&MainChapter, &MainQuestEntry, usize)> {
        let prog = self.current_progress()?;
        let ch = self.chapters.iter().find(|c| c.war_id == prog.war_id)?;
        let q = ch.quests.get(prog.quest_idx)?;
        Some((ch, q, prog.phase_idx))
    }

    pub fn summary_label(&self) -> String {
        let Some((ch, q, phase)) = self.current() else {
            return "未锚定（进入大地图后自动同步）".to_string();
        };
        let q_num = self
            .current_progress()
            .map(|p| p.quest_idx + 1)
            .unwrap_or(1);
        let ch_label = if !ch.name.is_empty() && ch.name != "-" {
            ch.name.as_str()
        } else {
            ch.long_name.as_str()
        };
        format!(
            "{ch_label} · {q_num}/{} {} ({}/{}) @ {}",
            ch.quests.len(),
            q.name,
            (phase + 1).min(q.phase_count),
            q.phase_count,
            q.spot_name
        )
    }

    pub fn set_position(&mut self, war_id: u32, quest_idx: usize, phase_idx: usize) {
        let Some(ch) = self.chapters.iter().find(|c| c.war_id == war_id) else {
            return;
        };
        let q_idx = quest_idx.min(ch.quests.len().saturating_sub(1));
        let q = &ch.quests[q_idx];
        let p_idx = phase_idx.min(q.phase_count.saturating_sub(1));
        let entry = AccountProgress {
            war_id,
            quest_idx: q_idx,
            phase_idx: p_idx,
            chapter_name: if !ch.name.is_empty() && ch.name != "-" {
                ch.name.clone()
            } else {
                ch.long_name.clone()
            },
            quest_name: q.name.clone(),
            spot_name: q.spot_name.clone(),
        };
        self.store
            .accounts
            .insert(self.store.active_account.clone(), entry);
        self.save();
    }

    pub fn step_quest(&mut self, delta: isize) {
        let Some(prog) = self.current_progress().cloned() else {
            if let Some(first) = self.chapters.first() {
                self.set_position(first.war_id, 0, 0);
            }
            return;
        };
        let Some(ch) = self.chapters.iter().find(|c| c.war_id == prog.war_id) else {
            return;
        };
        let max_q = ch.quests.len().saturating_sub(1) as isize;
        let next_q = (prog.quest_idx as isize + delta).clamp(0, max_q) as usize;
        self.set_position(prog.war_id, next_q, 0);
    }

    /// Sync chapter (`war_id`) from top-right map banner OCR (e.g. `第六特异点` / `神圣圆桌领域 卡美洛`).
    pub fn sync_from_map_ocr(&mut self, boxes: &[OcrBox]) -> bool {
        if self.chapters.is_empty() || boxes.is_empty() {
            return false;
        }
        let header: String = boxes
            .iter()
            .filter(|b| 0.5 * (b.y0 + b.y1) <= 150.0 && 0.5 * (b.x0 + b.x1) >= 420.0)
            .map(|b| b.text.trim())
            .collect();
        let norm_header = normalize_cn(&header);
        if norm_header.chars().count() < 3 {
            return false;
        }
        let matched = self.chapters.iter().find(|ch| {
            let n1 = normalize_cn(&ch.name);
            let n2 = normalize_cn(&ch.long_name);
            (!n1.is_empty() && n1.chars().count() >= 3 && norm_header.contains(&n1))
                || (!n2.is_empty()
                    && n2.chars().count() >= 4
                    && (norm_header.contains(&n2)
                        || ch
                            .long_name
                            .split_whitespace()
                            .filter(|part| part.chars().count() >= 3)
                            .any(|part| norm_header.contains(&normalize_cn(part)))))
        });
        let Some(ch) = matched else {
            return false;
        };
        let target_war = ch.war_id;
        if self.current_progress().is_some_and(|p| p.war_id == target_war) {
            return false;
        }
        self.set_position(target_war, 0, 0);
        true
    }

    /// Ground-truth bidirectional sync on `QuestDetail`:
    /// 1) Anchors chapter from top-right banner if unanchored or switched;
    /// 2) Matches the right-panel main quest title across the chapter (picking the match nearest
    ///    to the current cursor so both forward jumps and backward drift self-heal);
    /// 3) Returns `Some(matched_quest_name)` whenever a real main-story quest is confirmed on screen.
    pub fn sync_from_quest_detail_ocr(&mut self, boxes: &[OcrBox]) -> Option<String> {
        let _ = self.sync_from_map_ocr(boxes);
        let prog = self.current_progress()?.clone();
        let ch = self.chapters.iter().find(|c| c.war_id == prog.war_id)?;
        let panel: String = boxes
            .iter()
            .filter(|b| 0.5 * (b.x0 + b.x1) >= 480.0 && 0.5 * (b.y0 + b.y1) >= 70.0)
            .map(|b| b.text.trim())
            .collect();
        let norm_panel = normalize_cn(&panel);
        if norm_panel.is_empty() {
            return None;
        }
        // Prefer exact full-name match first, then core name before `（1/2）`, breaking ties by
        // shortest distance from `prog.quest_idx` (bidirectional self-healing).
        let mut found_idx = None;
        for pass in 0..2 {
            let mut best: Option<(usize, usize)> = None;
            for (idx, q) in ch.quests.iter().enumerate() {
                let key = if pass == 0 {
                    normalize_cn(&q.name)
                } else {
                    strip_quest_fraction(&q.name)
                };
                if key.chars().count() >= 2 && norm_panel.contains(&key) {
                    let dist = idx.abs_diff(prog.quest_idx);
                    if best.is_none_or(|(best_d, _)| dist < best_d) {
                        best = Some((dist, idx));
                    }
                }
            }
            if let Some((_, idx)) = best {
                found_idx = Some(idx);
                break;
            }
        }
        // Strong fallback: parse explicit `第N节` badge on the right quest card (e.g. `第2节`).
        if found_idx.is_none() {
            if let Some(sec_num) = parse_section_number(&norm_panel) {
                let sec_idx = sec_num.saturating_sub(1);
                if sec_idx < ch.quests.len() {
                    found_idx = Some(sec_idx);
                }
            }
        }
        let idx = found_idx?;
        let matched_name = ch.quests[idx].name.clone();
        if idx != prog.quest_idx {
            self.set_position(prog.war_id, idx, 0);
        }
        Some(matched_name)
    }

    /// Bidirectional sync of `quest_idx` within the current chapter when `STORY_MAP` taps a known
    /// `spot_name` under the yellow `下一个` arrow. Bounded to `±2` quests because map spot names
    /// (e.g. `乌鲁克市内`) repeat across distant sections; large jumps are handled strictly by
    /// `sync_from_quest_detail_ocr` (quest title / `第N节`).
    pub fn sync_from_map_node_name(&mut self, node_name: &str) -> bool {
        const MAX_MAP_SPOT_JUMP: usize = 2;
        let norm = normalize_cn(node_name);
        if norm.chars().count() < 2 {
            return false;
        }
        let Some(prog) = self.current_progress().cloned() else {
            return false;
        };
        let Some(ch) = self.chapters.iter().find(|c| c.war_id == prog.war_id) else {
            return false;
        };
        let spot_matches = |spot_raw: &str| {
            let spot = normalize_cn(spot_raw);
            spot.chars().count() >= 2 && (spot == norm || spot.contains(&norm) || norm.contains(&spot))
        };
        if let Some(cur) = ch.quests.get(prog.quest_idx) {
            if spot_matches(&cur.spot_name) {
                return false;
            }
        }
        let fwd_end = (prog.quest_idx + 1 + MAX_MAP_SPOT_JUMP).min(ch.quests.len());
        let bwd_start = prog.quest_idx.saturating_sub(MAX_MAP_SPOT_JUMP);
        let forward = ((prog.quest_idx + 1)..fwd_end)
            .find(|&idx| spot_matches(&ch.quests[idx].spot_name));
        let backward = (bwd_start..prog.quest_idx)
            .rev()
            .find(|&idx| spot_matches(&ch.quests[idx].spot_name));
        let target_idx = match (forward, backward) {
            (Some(f), Some(b)) => {
                if f - prog.quest_idx <= prog.quest_idx - b {
                    Some(f)
                } else {
                    Some(b)
                }
            }
            (Some(f), None) => Some(f),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(idx) = target_idx else {
            return false;
        };
        self.set_position(prog.war_id, idx, 0);
        true
    }

    /// Return `Some(true)` if the current quest phase has exactly 1 enemy in every wave
    /// (1-wave or multi-wave), `Some(false)` if any wave has >= 2 enemies, or `None` when
    /// real wave data is unavailable or contains unpopulated 0-enemy stages.
    pub fn is_current_single_enemy_only(&self) -> Option<bool> {
        let (_, q, phase_idx) = self.current()?;
        if let Some(counts) = q.phase_enemy_counts.get(&phase_idx) {
            if !counts.is_empty() && counts.iter().all(|&c| c > 0) {
                return Some(counts.iter().all(|&c| c == 1));
            }
        }
        if let Some(counts) = &q.real_enemy_counts {
            if !counts.is_empty() && counts.iter().all(|&c| c > 0) {
                return Some(counts.iter().all(|&c| c == 1));
            }
        }
        None
    }

    /// Advance by 1 phase after clearing a battle or story-only quest; rolls over to the next quest/chapter.
    pub fn advance_phase(&mut self) -> bool {
        let Some(prog) = self.current_progress().cloned() else {
            return false;
        };
        let Some(ch_pos) = self.chapters.iter().position(|c| c.war_id == prog.war_id) else {
            return false;
        };
        let ch = &self.chapters[ch_pos];
        let Some(q) = ch.quests.get(prog.quest_idx) else {
            return false;
        };
        if prog.phase_idx + 1 < q.phase_count {
            self.set_position(prog.war_id, prog.quest_idx, prog.phase_idx + 1);
            return true;
        }
        if prog.quest_idx + 1 < ch.quests.len() {
            self.set_position(prog.war_id, prog.quest_idx + 1, 0);
            return true;
        }
        self.advance_chapter()
    }

    /// Advance to the next chapter upon chapter clear (`Order Complete` / `奠基复原`).
    pub fn advance_chapter(&mut self) -> bool {
        let Some(prog) = self.current_progress().cloned() else {
            return false;
        };
        let Some(ch_pos) = self.chapters.iter().position(|c| c.war_id == prog.war_id) else {
            return false;
        };
        if let Some(next_ch) = self.chapters.get(ch_pos + 1) {
            self.set_position(next_ch.war_id, 0, 0);
            return true;
        }
        false
    }

    /// Locate the current progress's expected chapter banner in `HOME` right-side OCR boxes
    /// (matching `name` like `第七特异点` or `long_name` segments like `巴比伦尼亚` / `绝对魔兽战线`).
    pub fn find_target_chapter_in_home_ocr(&self, boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
        let (ch, _, _) = self.current()?;
        find_chapter_in_home_ocr(boxes, &ch.name, &ch.long_name)
    }

    /// Locate the current progress's expected `spot_name` plaque directly on `STORY_MAP` OCR boxes,
    /// returning the clickable node icon center `(cx, cy - 35)` even when weather hides the `下一个` arrow.
    pub fn find_target_spot_in_map_ocr(&self, boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
        let (_, q, _) = self.current()?;
        let target = normalize_cn(&q.spot_name);
        if target.chars().count() < 2 {
            return None;
        }
        let target_prefix: String = target.chars().take(3).collect();
        let mut best: Option<(u8, (i32, i32), String)> = None;
        for b in boxes {
            let (cx, cy) = box_center(b);
            if !(100..=1180).contains(&cx) || !(120..=580).contains(&cy) {
                continue;
            }
            let text = normalize_cn(&b.text);
            if text.chars().count() < 2 {
                continue;
            }
            let rank = if text == target || text.contains(&target) {
                0u8
            } else if target.contains(&text) && text.chars().count() >= 3 {
                1
            } else if target_prefix.chars().count() >= 3 && text.contains(&target_prefix) {
                2
            } else {
                continue;
            };
            if best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
                let tap_y = (cy - 35).clamp(90, 680);
                best = Some((rank, (cx, tap_y), q.spot_name.clone()));
            }
        }
        best.map(|(_, pos, name)| (pos, name))
    }

    /// Locate the current progress's expected main `quest.name` card in `QUEST_DETAIL` right-panel OCR boxes.
    pub fn find_target_quest_in_detail_ocr(&self, boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
        let (_, q, _) = self.current()?;
        let full_key = normalize_cn(&q.name);
        let core_key = strip_quest_fraction(&q.name);
        if core_key.chars().count() < 2 {
            return None;
        }
        let mut best: Option<(u8, (i32, i32), String)> = None;
        for b in boxes {
            let (cx, cy) = box_center(b);
            if !(520..=1240).contains(&cx) || !(100..=640).contains(&cy) {
                continue;
            }
            let text = normalize_cn(&b.text);
            let rank = if text.contains(&full_key) {
                0u8
            } else if text.contains(&core_key) {
                1
            } else {
                continue;
            };
            if best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
                best = Some((rank, (cx, cy), q.name.clone()));
            }
        }
        best.map(|(_, pos, name)| (pos, name))
    }

    fn refresh_cached_labels(&mut self) {
        let active = self.store.active_account.clone();
        if let Some(prog) = self.store.accounts.get(&active).cloned() {
            if let Some(ch) = self.chapters.iter().find(|c| c.war_id == prog.war_id) {
                if let Some(q) = ch.quests.get(prog.quest_idx) {
                    if let Some(slot) = self.store.accounts.get_mut(&active) {
                        slot.chapter_name = if !ch.name.is_empty() && ch.name != "-" {
                            ch.name.clone()
                        } else {
                            ch.long_name.clone()
                        };
                        slot.quest_name = q.name.clone();
                        slot.spot_name = q.spot_name.clone();
                    }
                }
            }
        }
    }

    pub fn save(&self) {
        let Some(path) = &self.save_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(body) = serde_json::to_string_pretty(&self.store) {
            let _ = fs::write(path, body);
        }
    }
}

/// Locate a chapter banner on `HOME` right-side chapter list (`x: 500..=1260, y: 85..=610`)
/// by chapter `name` (e.g. `第七特异点`) or `long_name` segments (e.g. `巴比伦尼亚`, `绝对魔兽战线`).
/// Reusable for both Main Story navigation and future Free Quest chapter selection.
pub fn find_chapter_in_home_ocr(
    boxes: &[OcrBox],
    name: &str,
    long_name: &str,
) -> Option<((i32, i32), String)> {
    let norm_name = normalize_cn(name);
    let norm_long = normalize_cn(long_name);
    let label = if !name.is_empty() && name != "-" {
        name
    } else {
        long_name
    };
    let parts: Vec<String> = long_name
        .split_whitespace()
        .map(normalize_cn)
        .filter(|p| p.chars().count() >= 2 && *p != norm_name)
        .collect();
    if norm_name.chars().count() < 2 && norm_long.chars().count() < 2 && parts.is_empty() {
        return None;
    }

    let mut best: Option<(u8, (i32, i32), String)> = None;
    for b in boxes {
        let (cx, cy) = box_center(b);
        if !(500..=1260).contains(&cx) || !(85..=610).contains(&cy) {
            continue;
        }
        let text = normalize_cn(&b.text);
        if text.chars().count() < 2 {
            continue;
        }
        let rank = if !norm_long.is_empty() && text.contains(&norm_long) {
            0u8
        } else if parts.iter().any(|p| text.contains(p.as_str())) {
            1
        } else if norm_name.chars().count() >= 2 && text.contains(&norm_name) {
            2
        } else {
            continue;
        };
        if best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
            let tap = (cx.clamp(680, 1100), cy.clamp(140, 580));
            best = Some((rank, tap, label.to_string()));
        }
    }
    best.map(|(_, pos, lbl)| (pos, lbl))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        }
    }

    fn sample_tracker() -> StoryProgressTracker {
        let ch6 = MainChapter {
            war_id: 106,
            name: "第六特异点".into(),
            long_name: "第六特异点 神圣圆桌领域 卡美洛".into(),
            quests: vec![
                MainQuestEntry {
                    quest_id: 1000601,
                    name: "砂之洗礼（1/2）".into(),
                    spot_name: "沙尘暴的沙漠".into(),
                    phase_count: 2,
                    phase_enemy_counts: BTreeMap::from([(0, vec![3, 3, 1]), (1, vec![1, 1])]),
                    real_enemy_counts: None,
                },
                MainQuestEntry {
                    quest_id: 1000602,
                    name: "砂之洗礼（2/2）".into(),
                    spot_name: "断界的沙漠".into(),
                    phase_count: 3,
                    phase_enemy_counts: BTreeMap::from([(0, vec![1])]),
                    real_enemy_counts: None,
                },
            ],
        };
        let ch7 = MainChapter {
            war_id: 107,
            name: "第七特异点".into(),
            long_name: "第七特异点 绝对魔兽战线 巴比伦尼亚".into(),
            quests: vec![MainQuestEntry {
                quest_id: 1000701,
                name: "乌鲁克".into(),
                spot_name: "乌鲁克".into(),
                phase_count: 1,
                phase_enemy_counts: BTreeMap::new(),
                real_enemy_counts: None,
            }],
        };
        StoryProgressTracker {
            chapters: vec![ch6, ch7],
            store: StoryProgressStore::default(),
            save_path: None,
        }
    }

    #[test]
    fn syncs_chapter_and_picks_exact_main_spot_among_multiple_map_plaques() {
        let mut tracker = sample_tracker();
        let map_boxes = vec![
            b("神圣圆桌领域 卡美洛", 760.0, 20.0, 1180.0, 65.0),
            b("第六特异点 A.D.1273", 860.0, 65.0, 1180.0, 95.0),
            b("东之村", 220.0, 260.0, 320.0, 290.0),
            b("西之村", 920.0, 260.0, 1020.0, 290.0),
            b("沙尘暴的沙漠", 560.0, 385.0, 720.0, 415.0),
            b("死之荒野", 780.0, 440.0, 880.0, 470.0),
        ];
        assert!(tracker.sync_from_map_ocr(&map_boxes));
        assert_eq!(tracker.current_progress().unwrap().war_id, 106);

        let (tap, spot) = tracker.find_target_spot_in_map_ocr(&map_boxes).unwrap();
        assert_eq!(spot, "沙尘暴的沙漠");
        assert_eq!(tap, (640, 365));
    }

    #[test]
    fn advances_phases_quests_and_chapters_and_syncs_quest_detail() {
        let mut tracker = sample_tracker();
        tracker.set_position(106, 0, 0);
        assert!(tracker.advance_phase()); // phase 1 -> 2
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 0);
        assert_eq!(tracker.current_progress().unwrap().phase_idx, 1);

        assert!(tracker.advance_phase()); // rolls to quest 2 ("断界的沙漠")
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 1);
        assert_eq!(tracker.current_progress().unwrap().spot_name, "断界的沙漠");

        // Quest detail lookup picks the main quest over a Free Quest card.
        let detail_boxes = vec![
            b("自由关卡：沙漠巡逻", 740.0, 180.0, 1060.0, 220.0),
            b("砂之洗礼（2/2）", 740.0, 320.0, 1020.0, 360.0),
        ];
        let (q_tap, q_name) = tracker.find_target_quest_in_detail_ocr(&detail_boxes).unwrap();
        assert_eq!(q_name, "砂之洗礼（2/2）");
        assert_eq!(q_tap, (880, 340));

        assert!(tracker.advance_chapter());
        assert_eq!(tracker.current_progress().unwrap().war_id, 107);
    }

    #[test]
    fn reports_single_enemy_only_per_phase_and_forward_syncs_from_map_node() {
        let mut tracker = sample_tracker();
        tracker.set_position(106, 0, 0);
        // Phase 0 has [3, 3, 1] -> multi-enemy
        assert_eq!(tracker.is_current_single_enemy_only(), Some(false));
        // Phase 1 has [1, 1] -> multi-wave single-enemy
        tracker.set_position(106, 0, 1);
        assert_eq!(tracker.is_current_single_enemy_only(), Some(true));
        // Forward-sync when STORY_MAP taps "断界的沙漠" -> jumps to quest 1 phase 0 ([1])
        assert!(tracker.sync_from_map_node_name("断界的沙漠"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 1);
        assert_eq!(tracker.is_current_single_enemy_only(), Some(true));
        // Unknown phase returns None
        tracker.set_position(106, 1, 2);
        assert_eq!(tracker.is_current_single_enemy_only(), None);
    }

    #[test]
    fn bidirectional_sync_self_heals_over_advanced_cursor() {
        let mut tracker = sample_tracker();
        // Simulate cursor drifted ahead to quest 1 ("断界的沙漠") while actual game is at quest 0.
        tracker.set_position(106, 1, 0);

        // Case 1: Map node under `下一个` arrow is "沙尘暴的沙漠" (quest 0) -> snaps back!
        assert!(tracker.sync_from_map_node_name("沙尘暴的沙漠"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 0);

        // Case 2: Drift ahead again, then open QuestDetail showing "砂之洗礼（1/2）" -> snaps back
        // and returns Some(quest_name) confirming a real main quest.
        tracker.set_position(106, 1, 0);
        let detail_boxes = vec![
            b("第六特异点 A.D.1273", 860.0, 55.0, 1180.0, 85.0),
            b("砂之洗礼（1/2）", 740.0, 180.0, 1020.0, 220.0),
            b("消费AP 19", 980.0, 180.0, 1120.0, 220.0),
        ];
        let matched = tracker.sync_from_quest_detail_ocr(&detail_boxes);
        assert_eq!(matched.as_deref(), Some("砂之洗礼（1/2）"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 0);

        // Case 3: Free quest title returns None (does NOT confirm a main quest).
        let free_boxes = vec![b("宣告死亡的天使", 740.0, 180.0, 960.0, 220.0)];
        assert!(tracker.sync_from_quest_detail_ocr(&free_boxes).is_none());
    }

    #[test]
    fn finds_target_chapter_banner_in_home_ocr_by_name_or_subtitle() {
        let mut tracker = sample_tracker();
        tracker.set_position(107, 0, 0);
        let home_boxes = vec![
            b("蓝图", 460.0, 210.0, 505.0, 240.0),
            b("第七特异点", 980.0, 145.0, 1120.0, 178.0),
            b("绝对魔兽战线", 820.0, 188.0, 980.0, 218.0),
            b("巴比伦尼亚", 860.0, 220.0, 1020.0, 258.0),
            b("第六特异点", 680.0, 315.0, 820.0, 345.0),
            b("卡美洛", 840.0, 395.0, 960.0, 430.0),
        ];
        let (tap, label) = tracker.find_target_chapter_in_home_ocr(&home_boxes).unwrap();
        assert_eq!(label, "第七特异点");
        assert!(tap.0 >= 680 && tap.0 <= 1100 && tap.1 >= 180 && tap.1 <= 260, "got {tap:?}");

        // Standalone helper works for arbitrary Free Quest chapter targets too.
        let (cam_tap, cam_lbl) = find_chapter_in_home_ocr(&home_boxes, "第六特异点", "神圣圆桌领域 卡美洛").unwrap();
        assert_eq!(cam_lbl, "第六特异点");
        assert_eq!(cam_tap, (900, 413));
    }

    #[test]
    fn map_node_sync_never_teleports_to_distant_shared_spot_and_section_badge_heals() {
        let make_q = |id: u32, name: &str, spot: &str| MainQuestEntry {
            quest_id: id,
            name: name.into(),
            spot_name: spot.into(),
            phase_count: 5,
            phase_enemy_counts: BTreeMap::new(),
            real_enemy_counts: None,
        };
        let ch7 = MainChapter {
            war_id: 107,
            name: "第七特异点".into(),
            long_name: "第七特异点 绝对魔兽战线 巴比伦尼亚".into(),
            quests: vec![
                make_q(1, "身在神代", "废都巴比伦"),
                make_q(2, "人类最古老的要塞都市", "北之高台"),
                make_q(3, "第3节", "杉木林"),
                make_q(4, "第4节", "湿地"),
                make_q(5, "第5节", "高原"),
                make_q(6, "太阳神殿", "乌鲁克市内"),
            ],
        };
        let mut tracker = StoryProgressTracker {
            chapters: vec![ch7],
            store: StoryProgressStore::default(),
            save_path: None,
        };
        tracker.set_position(107, 1, 3); // 第2节 (4/5)

        // Tapping `乌鲁克市内` on phase 4/5 of Quest 2 must NOT jump +4 quests ahead to `太阳神殿`.
        assert!(!tracker.sync_from_map_node_name("乌鲁克市内"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 1);

        // If cursor drifted to Quest 6 (`太阳神殿`), QuestDetail showing `第2节` snaps it back.
        tracker.set_position(107, 5, 0);
        let detail_boxes = vec![
            b("第2节", 510.0, 200.0, 610.0, 245.0),
            b("无战斗", 980.0, 145.0, 1080.0, 178.0),
        ];
        let matched = tracker.sync_from_quest_detail_ocr(&detail_boxes);
        assert_eq!(matched.as_deref(), Some("人类最古老的要塞都市"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 1);
    }
}
