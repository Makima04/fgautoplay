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
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace()
            || matches!(
                c,
                '·' | '•' | '・' | '「' | '」' | '『' | '』' | '《' | '》' | '-' | '—' | '─'
                    | '、' | '，' | '。' | '！' | '？' | '：'
            )
        {
            continue;
        }
        match c {
            'Ⅰ' | 'ⅰ' => out.push_str("i"),
            'Ⅱ' | 'ⅱ' => out.push_str("ii"),
            'Ⅲ' | 'ⅲ' => out.push_str("iii"),
            'Ⅳ' | 'ⅳ' => out.push_str("iv"),
            'Ⅴ' | 'ⅴ' => out.push_str("v"),
            'Ⅵ' | 'ⅵ' => out.push_str("vi"),
            'Ⅶ' | 'ⅶ' => out.push_str("vii"),
            'Ⅷ' | 'ⅷ' => out.push_str("viii"),
            'Ⅸ' | 'ⅸ' => out.push_str("ix"),
            'Ⅹ' | 'ⅹ' => out.push_str("x"),
            '／' => out.push('/'),
            _ => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

fn strip_quest_fraction(name: &str) -> String {
    let head = name
        .split_once('（')
        .or_else(|| name.split_once('('))
        .map_or(name, |(l, _)| l);
    normalize_cn(head)
}

/// Strip leading Roman/index prefix separated by `／` or `/` (e.g. `Ⅱ／情报室佛劳洛斯` -> `情报室佛劳洛斯`)
/// so Solomon Boss Battle cards (`情报室佛劳洛斯 最终战`) match their chapter entry cleanly.
fn strip_quest_slash_prefix(name: &str) -> String {
    let tail = name
        .split_once('／')
        .or_else(|| name.split_once('/'))
        .map_or("", |(_, r)| r);
    strip_quest_fraction(tail)
}

fn header_matches_chapter(norm_header: &str, ch: &MainChapter) -> bool {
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
}

/// Returns `true` when the top-right banner explicitly names a story chapter (e.g. `终局特异点`,
/// `所罗门`, `亚种`, `Lostbelt`, `奏章`) that does NOT match `ch` — preventing `第N节` fallback
/// from overwriting an unrelated chapter's cursor.
fn header_conflicts_with_chapter(boxes: &[OcrBox], ch: &MainChapter) -> bool {
    const CHAPTER_MARKERS: &[&str] = &[
        "特异点",
        "所罗门",
        "亚种",
        "lostbelt",
        "异闻带",
        "奏章",
        "平安京",
        "通古斯卡",
        "traum",
        "ordealcall",
    ];
    let header: String = boxes
        .iter()
        .filter(|b| 0.5 * (b.y0 + b.y1) <= 150.0 && 0.5 * (b.x0 + b.x1) >= 420.0)
        .map(|b| b.text.trim())
        .collect();
    let norm_header = normalize_cn(&header);
    if norm_header.chars().count() < 3 {
        return false;
    }
    let mentions_chapter = CHAPTER_MARKERS.iter().any(|m| norm_header.contains(m));
    mentions_chapter && !header_matches_chapter(&norm_header, ch)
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

/// Returns `true` when `raw_text`/`norm_text` is a clipped map spot suffix (e.g. `·莫斯科`) or a
/// longer known map `spot_name` in `ch` (e.g. `雅嘎·莫斯科` vs 2-char quest `雅嘎`) that only
/// matched `matched_key` as a substring. Exact matches (`norm_text == matched_key`) are never rejected.
fn is_background_spot_plaque_mismatch(
    raw_text: &str,
    norm_text: &str,
    matched_key: &str,
    ch: &MainChapter,
) -> bool {
    if norm_text == matched_key {
        return false;
    }
    let trimmed = raw_text.trim_start();
    if trimmed.starts_with('·') || trimmed.starts_with('・') || trimmed.starts_with('•') {
        return true;
    }
    let key_len = matched_key.chars().count();
    ch.quests.iter().any(|q| {
        let spot = normalize_cn(&q.spot_name);
        spot.chars().count() > key_len && norm_text.contains(&spot)
    })
}

/// Match an isolated OCR box inside a `QuestDetail` title ribbon against a `MainQuestEntry`.
/// Returns `Some((rank, matched_char_len))`:
/// - `0`: exact full quest name match
/// - `1`: exact core name (fraction-stripped) match
/// - `2`: substring full name match (rejecting background map spot superstrings)
/// - `3`: substring core name match (rejecting background map spot superstrings)
/// - `4`: substring slash-stripped tail match (e.g. Solomon `Ⅱ／情报室佛劳洛斯`)
fn match_quest_title_box(
    raw_text: &str,
    norm_text: &str,
    q: &MainQuestEntry,
    ch: &MainChapter,
) -> Option<(u8, usize)> {
    let full_key = normalize_cn(&q.name);
    let core_key = strip_quest_fraction(&q.name);
    let slash_key = strip_quest_slash_prefix(&q.name);

    let full_len = full_key.chars().count();
    let core_len = core_key.chars().count();
    let slash_len = slash_key.chars().count();

    if full_len >= 2 && norm_text == full_key {
        return Some((0, full_len));
    }
    if core_len >= 2 && norm_text == core_key {
        return Some((1, core_len));
    }
    if full_len >= 2
        && norm_text.contains(&full_key)
        && !is_background_spot_plaque_mismatch(raw_text, norm_text, &full_key, ch)
    {
        return Some((2, full_len));
    }
    if core_len >= 2
        && norm_text.contains(&core_key)
        && !is_background_spot_plaque_mismatch(raw_text, norm_text, &core_key, ch)
    {
        return Some((3, core_len));
    }
    if slash_len >= 3
        && norm_text.contains(&slash_key)
        && !is_background_spot_plaque_mismatch(raw_text, norm_text, &slash_key, ch)
    {
        return Some((4, slash_len));
    }
    None
}

fn is_non_numbered_prologue(name: &str) -> bool {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("intro.")
        || lower.starts_with("outro.")
        || matches!(trimmed, "序" | "序幕" | "终幕")
}

/// Map an on-screen 1-based `第N节` badge number onto `ch.quests` indices, skipping leading
/// `intro.*`/`outro.*`/`序`/`序幕` entries and grouping consecutive split entries that share
/// the same core title (e.g. Lostbelt No.1 `火酒` ×2, `采伐与挖掘与建造` ×2 -> `第20节 激荡的大地` = `idx 23`).
fn resolve_section_index(ch: &MainChapter, sec_num: usize, cur_idx: usize) -> Option<usize> {
    if sec_num == 0 {
        return None;
    }
    let mut section = 0usize;
    let mut prev_core: Option<String> = None;
    let mut best: Option<(usize, usize)> = None;
    for (idx, q) in ch.quests.iter().enumerate() {
        if is_non_numbered_prologue(&q.name) {
            continue;
        }
        let core = strip_quest_fraction(&q.name);
        if prev_core.as_deref() != Some(core.as_str()) {
            section += 1;
            prev_core = Some(core);
        }
        if section == sec_num {
            let dist = idx.abs_diff(cur_idx);
            if best.is_none_or(|(best_d, _)| dist < best_d) {
                best = Some((dist, idx));
            }
        }
    }
    best.map(|(_, idx)| idx)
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
        let matched = self
            .chapters
            .iter()
            .find(|ch| header_matches_chapter(&norm_header, ch));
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
    /// 2) Matches isolated OCR boxes strictly inside the top quest card's dark-blue title ribbon
    ///    (`cx∈[700..1180], cy∈[112..230]`), prioritizing exact matches over longest non-spot
    ///    substrings so semi-transparent background map plaques (e.g. `雅嘎·莫斯科`) can never
    ///    hijack progress onto a 2-char quest (`雅嘎`);
    /// 3) Falls back to top-card `第N节` badge (`cx∈[480..780], cy∈[165..265]`) via true section
    ///    mapping (`resolve_section_index`) when title OCR is absent;
    /// 4) Returns `Some(matched_quest_name)` whenever a real main-story quest is confirmed on screen.
    pub fn sync_from_quest_detail_ocr(&mut self, boxes: &[OcrBox]) -> Option<String> {
        let _ = self.sync_from_map_ocr(boxes);
        let prog = self.current_progress()?.clone();
        let ch = self.chapters.iter().find(|c| c.war_id == prog.war_id)?;
        if header_conflicts_with_chapter(boxes, ch) {
            return None;
        }

        // Match each OCR box inside the top-card title ribbon individually (never concatenate
        // the entire right half of the screen, which exposes semi-transparent background spots).
        let mut best: Option<(u8, std::cmp::Reverse<usize>, u8, usize, usize)> = None;
        for b in boxes {
            let (cx, cy) = box_center(b);
            if !(700..=1180).contains(&cx) || !(112..=230).contains(&cy) {
                continue;
            }
            let norm_box = normalize_cn(&b.text);
            if norm_box.chars().count() < 2 {
                continue;
            }
            let ribbon_penalty = if cy <= 185 { 0u8 } else { 1u8 };
            for (idx, q) in ch.quests.iter().enumerate() {
                if let Some((rank, key_len)) = match_quest_title_box(&b.text, &norm_box, q, ch) {
                    let dist = idx.abs_diff(prog.quest_idx);
                    let cand = (rank, std::cmp::Reverse(key_len), ribbon_penalty, dist, idx);
                    if best.is_none_or(|cur| cand < cur) {
                        best = Some(cand);
                    }
                }
            }
        }
        let mut found_idx = best.map(|(_, _, _, _, idx)| idx);

        // Fallback: parse explicit `第N节` badge strictly inside the top-card left badge zone.
        if found_idx.is_none() {
            let badge_text: String = boxes
                .iter()
                .filter(|b| {
                    let (cx, cy) = box_center(b);
                    (480..=780).contains(&cx) && (165..=265).contains(&cy)
                })
                .map(|b| b.text.trim())
                .collect();
            let norm_badge = normalize_cn(&badge_text);
            if let Some(sec_num) = parse_section_number(&norm_badge) {
                found_idx = resolve_section_index(ch, sec_num, prog.quest_idx);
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
            if spot.chars().count() < 2 {
                return false;
            }
            let roman_seat = spot.ends_with("之座")
                && spot
                    .chars()
                    .next()
                    .is_some_and(|c| matches!(c, 'i' | 'v' | 'x'));
            if roman_seat {
                spot == norm
            } else {
                spot == norm || spot.contains(&norm) || norm.contains(&spot)
            }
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
    /// Clearing Part 1 Finale (Solomon, `war_id == 108`) skips optional Part 1.5 EoR
    /// chapters (`201..=204`) and advances directly to Part 2 Prologue (`war_id == 300`),
    /// matching FGO's own main-story progression (`下一个` badge).
    pub fn advance_chapter(&mut self) -> bool {
        let Some(prog) = self.current_progress().cloned() else {
            return false;
        };
        if prog.war_id == 108 {
            if let Some(part2_war) = self.chapters.iter().find(|c| c.war_id == 300).map(|c| c.war_id) {
                self.set_position(part2_war, 0, 0);
                return true;
            }
        }
        let Some(ch_pos) = self.chapters.iter().position(|c| c.war_id == prog.war_id) else {
            return false;
        };
        if let Some(next_war) = self.chapters.get(ch_pos + 1).map(|c| c.war_id) {
            self.set_position(next_war, 0, 0);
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

    /// Infer whether the `Home` chapter list should scroll UP (`Some(true)`, towards newer
    /// chapters near the top) or DOWN (`Some(false)`, towards older chapters near the bottom)
    /// by comparing any visible chapter banner on the right side against the active target
    /// chapter's position in `self.chapters`.
    pub fn home_scroll_prefers_up(&self, boxes: &[OcrBox]) -> Option<bool> {
        if self.chapters.is_empty() || boxes.is_empty() {
            return None;
        }
        let target_war = self.current_progress()?.war_id;
        let target_idx = self.chapters.iter().position(|c| c.war_id == target_war)?;

        let right_text: String = boxes
            .iter()
            .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0)
            .map(|b| b.text.trim())
            .collect();
        let norm_right = normalize_cn(&right_text);
        if norm_right.chars().count() < 3 {
            return None;
        }

        let mut visible_indices: Vec<usize> = Vec::new();
        for (idx, ch) in self.chapters.iter().enumerate() {
            if idx == target_idx {
                continue;
            }
            if header_matches_chapter(&norm_right, ch) {
                visible_indices.push(idx);
            }
        }
        if visible_indices.is_empty() {
            return None;
        }
        let max_vis = *visible_indices.iter().max().unwrap();
        let min_vis = *visible_indices.iter().min().unwrap();
        if target_idx > max_vis {
            Some(true)
        } else if target_idx < min_vis {
            Some(false)
        } else {
            None
        }
    }

    /// Locate the current progress's expected `spot_name` plaque directly on `STORY_MAP` OCR boxes,
    /// returning the clickable node icon center `(cx, cy - 35)` even when weather hides the `下一个` arrow.
    pub fn find_target_spot_in_map_ocr(&self, boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
        let (_, q, _) = self.current()?;
        let target = normalize_cn(&q.spot_name);
        if target.chars().count() < 2 {
            return None;
        }
        let roman_seat = target.ends_with("之座")
            && target
                .chars()
                .next()
                .is_some_and(|c| matches!(c, 'i' | 'v' | 'x'));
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
            let rank = if roman_seat {
                // Prevent `ii之座` from falsely substring-matching `i之座`.
                if text == target { 0u8 } else { continue }
            } else if text == target || text.contains(&target) {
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
    /// Restricted to card title columns (`cx∈[700..1180]`), prefers exact title matches, and rejects
    /// semi-transparent background map spot superstrings (e.g. `雅嘎·莫斯科` when targeting `雅嘎`).
    pub fn find_target_quest_in_detail_ocr(&self, boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
        let (ch, q, _) = self.current()?;
        let core_key = strip_quest_fraction(&q.name);
        if core_key.chars().count() < 2 {
            return None;
        }
        let mut best: Option<(u8, i32, (i32, i32), String)> = None;
        for b in boxes {
            let (cx, cy) = box_center(b);
            if !(700..=1180).contains(&cx) || !(110..=560).contains(&cy) {
                continue;
            }
            let text = normalize_cn(&b.text);
            let Some((rank, _)) = match_quest_title_box(&b.text, &text, q, ch) else {
                continue;
            };
            if best
                .as_ref()
                .is_none_or(|(r, by, _, _)| (rank, cy) < (*r, *by))
            {
                best = Some((rank, cy, (cx, cy), q.name.clone()));
            }
        }
        best.map(|(_, _, pos, name)| (pos, name))
    }

    /// Data-driven `QUEST_DETAIL` detector backed by `data/quests/main/*.json`:
    /// whenever the spot drawer is open (top-left `关闭` present) and the right-side card
    /// panel contains a known main-story quest name from the active/header chapter
    /// (e.g. `光带玉座` in Solomon), return the clickable card body center and quest name.
    ///
    /// This prevents OCR misses on tiny UI labels (`任务进行度`, split `消耗`/`AP 0`)
    /// from ever misclassifying a real Main Quest drawer as `EMPTY_SPOT`.
    pub fn match_known_main_quest_in_drawer(&self, boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
        if self.chapters.is_empty() || boxes.is_empty() {
            return None;
        }
        // Must be inside a spot drawer with top-left `关闭` button.
        let has_top_left_close = boxes.iter().any(|b| {
            let (cx, cy) = box_center(b);
            cx <= 240 && cy <= 100 && b.text.trim() == "关闭"
        });
        if !has_top_left_close {
            return None;
        }
        let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();
        if ["御主任务", "礼物箱", "礼物盒", "魔术礼装", "统一领取", "全部领取"]
            .iter()
            .any(|kw| full_text.contains(kw))
        {
            return None;
        }

        // Resolve chapter from top-right banner first, falling back to active account cursor.
        let header: String = boxes
            .iter()
            .filter(|b| 0.5 * (b.y0 + b.y1) <= 150.0 && 0.5 * (b.x0 + b.x1) >= 420.0)
            .map(|b| b.text.trim())
            .collect();
        let norm_header = normalize_cn(&header);
        let ch = if norm_header.chars().count() >= 3 {
            self.chapters
                .iter()
                .find(|c| header_matches_chapter(&norm_header, c))
                .or_else(|| {
                    let war = self.current_progress()?.war_id;
                    self.chapters.iter().find(|c| c.war_id == war)
                })?
        } else {
            let war = self.current_progress()?.war_id;
            self.chapters.iter().find(|c| c.war_id == war)?
        };

        let cur_q_idx = self
            .current_progress()
            .filter(|p| p.war_id == ch.war_id)
            .map(|p| p.quest_idx)
            .unwrap_or(0);

        let mut best: Option<(u8, std::cmp::Reverse<usize>, u8, usize, (i32, i32), String)> = None;
        for b in boxes {
            let (cx, cy) = box_center(b);
            if !(700..=1180).contains(&cx) || !(110..=560).contains(&cy) {
                continue;
            }
            let text = normalize_cn(&b.text);
            if text.chars().count() < 2 {
                continue;
            }
            let lower_penalty = if cy <= 230 { 0u8 } else { 1u8 };
            for (idx, q) in ch.quests.iter().enumerate() {
                let Some((rank, key_len)) = match_quest_title_box(&b.text, &text, q, ch) else {
                    continue;
                };
                let dist = idx.abs_diff(cur_q_idx);
                let tap = (cx.clamp(700, 1080), (cy + 35).clamp(175, 620));
                let cand = (
                    rank,
                    std::cmp::Reverse(key_len),
                    lower_penalty,
                    dist,
                    tap,
                    q.name.clone(),
                );
                if best.as_ref().is_none_or(|cur| {
                    (cand.0, cand.1, cand.2, cand.3) < (cur.0, cur.1, cur.2, cur.3)
                }) {
                    best = Some(cand);
                }
            }
        }
        best.map(|(_, _, _, _, tap, name)| (tap, name))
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

    #[test]
    fn quest_detail_sync_rejects_section_fallback_when_header_names_other_chapter() {
        let mut tracker = sample_tracker();
        tracker.set_position(106, 0, 0);
        // Header explicitly names a chapter not present in `sample_tracker` (`终局特异点 所罗门`),
        // alongside a `第2节` card. Must NOT overwrite `war_id=106`'s quest_idx via `第2节` fallback.
        let solomon_boxes = vec![
            b("终局特异点 冠位时间神殿 所罗门", 760.0, 20.0, 1220.0, 75.0),
            b("第2节", 520.0, 195.0, 610.0, 235.0),
            b("消费AP 0", 740.0, 210.0, 860.0, 240.0),
        ];
        assert!(tracker.sync_from_quest_detail_ocr(&solomon_boxes).is_none());
        assert_eq!(tracker.current_progress().unwrap().war_id, 106);
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 0);
    }

    #[test]
    fn loads_solomon_war_108_and_matches_home_and_map_headers() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        if !quests_dir.is_dir() {
            return;
        }
        let mut tracker = StoryProgressTracker::load(&quests_dir, None);
        tracker.set_position(107, 0, 0);
        assert!(tracker.advance_chapter());
        assert_eq!(
            tracker.current_progress().unwrap().war_id,
            108,
            "Babylonia (107) must advance to Solomon (108), not EoR (201)"
        );

        let home_boxes = vec![
            b("终局特异点", 680.0, 155.0, 820.0, 185.0),
            b("冠位时间神殿", 690.0, 195.0, 860.0, 225.0),
            b("所罗门", 860.0, 220.0, 960.0, 255.0),
        ];
        let (tap, lbl) = tracker
            .find_target_chapter_in_home_ocr(&home_boxes)
            .expect("must locate Solomon banner on HOME");
        assert_eq!(lbl, "终局特异点");
        assert!((680..=1100).contains(&tap.0) && (140..=580).contains(&tap.1));

        // Map header sync from another chapter snaps cleanly to war_id=108.
        tracker.set_position(203, 0, 0);
        let map_header = vec![
            b("冠位时间神殿 所罗门", 870.0, 20.0, 1260.0, 72.0),
            b("终局特异点", 1000.0, 74.0, 1150.0, 102.0),
        ];
        assert!(tracker.sync_from_map_ocr(&map_header));
        assert_eq!(tracker.current_progress().unwrap().war_id, 108);
    }

    #[test]
    fn solomon_roman_numeral_and_boss_title_sync_without_false_substring_match() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        if !quests_dir.is_dir() {
            return;
        }
        let mut tracker = StoryProgressTracker::load(&quests_dir, None);
        tracker.set_position(108, 1, 0); // Ⅰ／熔矿炉纳贝流士 @ Ⅰ之座

        // `II 之座` on map must NOT falsely substring-match `Ⅰ之座`.
        let map_ii = vec![b("II 之座", 604.0, 416.0, 682.0, 442.0)];
        assert!(tracker.find_target_spot_in_map_ocr(&map_ii).is_none());

        // Solomon Boss Battle QuestDetail (`情报室佛劳洛斯 最终战`, without `Ⅱ／`) syncs to quest 2 (`Ⅱ／情报室佛劳洛斯`).
        let boss_card = vec![
            b("冠位时间神殿 所罗门", 872.0, 22.0, 1278.0, 72.0),
            b("终局特异点", 1002.0, 74.0, 1144.0, 102.0),
            b("情报室佛劳洛斯 最终战", 782.0, 152.0, 996.0, 176.0),
        ];
        let matched = tracker.sync_from_quest_detail_ocr(&boss_card);
        assert_eq!(matched.as_deref(), Some("Ⅱ／情报室佛劳洛斯"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 2);

        // Now `II 之座` matches `Ⅱ之座`, while `III 之座` does NOT falsely match `Ⅱ之座`.
        let (_, spot) = tracker.find_target_spot_in_map_ocr(&map_ii).unwrap();
        assert_eq!(spot, "Ⅱ之座");
        let map_iii = vec![b("III 之座", 604.0, 416.0, 682.0, 442.0)];
        assert!(tracker.find_target_spot_in_map_ocr(&map_iii).is_none());
    }

    #[test]
    fn match_known_main_quest_in_drawer_identifies_solomon_band_of_light_without_ap_keywords() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        if !quests_dir.is_dir() {
            return;
        }
        let mut tracker = StoryProgressTracker::load(&quests_dir, None);
        tracker.set_position(108, 17, 0); // 光带玉座

        // Even when OCR drops `消耗AP`, `推荐等级`, and `任务进行度`, the known main quest
        // name `光带玉座` inside the drawer confirms `QuestDetail` and shifts tap into card body.
        let drawer = vec![
            b("关闭", 68.0, 24.0, 148.0, 64.0),
            b("冠位时间神殿 所罗门", 872.0, 22.0, 1260.0, 72.0),
            b("终局特异点", 1002.0, 74.0, 1144.0, 102.0),
            b("光带玉座", 772.0, 133.0, 862.0, 157.0),
            b("行动力 131/131", 210.0, 660.0, 340.0, 690.0),
        ];
        let (tap, name) = tracker
            .match_known_main_quest_in_drawer(&drawer)
            .expect("known main quest name in drawer must match");
        assert_eq!(name, "光带玉座");
        assert_eq!(tap, (817, 180));

        // Without top-left `关闭`, StoryMap frames must never falsely trigger drawer match.
        let map_only = vec![
            b("冠位时间神殿 所罗门", 872.0, 22.0, 1260.0, 72.0),
            b("光带玉座", 772.0, 133.0, 862.0, 157.0),
        ];
        assert!(tracker.match_known_main_quest_in_drawer(&map_only).is_none());
    }

    #[test]
    fn solomon_clear_skips_optional_eor_to_part2_prologue_and_matches_dec31_banner() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        if !quests_dir.is_dir() {
            return;
        }
        let mut tracker = StoryProgressTracker::load(&quests_dir, None);
        tracker.set_position(108, 17, 0);
        assert!(tracker.advance_chapter());
        assert_eq!(
            tracker.current_progress().unwrap().war_id,
            300,
            "Solomon (108) must advance directly to Part 2 Prologue (300), skipping optional EoR (201..=204)"
        );

        // Home banner displays `序／2018年 12月31日` once progressed -> must still match war_id=300.
        let home_boxes = vec![
            b("序／2018年 12月31日", 680.0, 170.0, 1080.0, 225.0),
            b("亚种特异点Ⅳ", 560.0, 310.0, 740.0, 340.0),
            b("塞勒姆", 720.0, 365.0, 860.0, 410.0),
        ];
        let (tap, _) = tracker
            .find_target_chapter_in_home_ocr(&home_boxes)
            .expect("war_id=300 must match 序／2018年 12月31日 banner on Home");
        assert!((680..=1100).contains(&tap.0) && (140..=260).contains(&tap.1));
    }

    #[test]
    fn lostbelt1_quest_detail_exact_title_beats_background_yaga_spot_and_section_20_maps_to_idx_23() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        if !quests_dir.is_dir() {
            return;
        }
        let mut tracker = StoryProgressTracker::load(&quests_dir, None);
        // Simulate progress hijacked to `4/26 雅嘎` (`idx=3`).
        tracker.set_position(301, 3, 0);

        // Case 1: Live Lostbelt No.1 screenshot (`第20节 激荡的大地`) with semi-transparent
        // background map spots (`雅嘎·莫斯科`, `·莫斯科`) leaking into the lower right panel.
        let lb1_detail = vec![
            b("Lostbelt No.1 永久冻土帝国", 860.0, 22.0, 1240.0, 62.0),
            b("激荡的大地", 778.0, 128.0, 950.0, 158.0),
            b("Main Quest", 784.0, 162.0, 964.0, 178.0),
            b("第20节", 525.0, 200.0, 615.0, 240.0),
            b("雅嘎·莫斯科", 820.0, 340.0, 960.0, 368.0),
            b("·莫斯科", 560.0, 410.0, 660.0, 440.0),
        ];
        let matched = tracker.sync_from_quest_detail_ocr(&lb1_detail);
        assert_eq!(matched.as_deref(), Some("激荡的大地"));
        assert_eq!(
            tracker.current_progress().unwrap().quest_idx,
            23,
            "激荡的大地 must jump directly to idx=23 (24/26), never hijacked by background 雅嘎·莫斯科"
        );

        // Case 2: Title OCR missing, only top-card `第20节` badge + background `雅嘎·莫斯科` visible.
        // True section resolver skips `outro.1`/`intro.1` and duplicate split titles (`火酒`, `采伐与挖掘与建造`).
        tracker.set_position(301, 3, 0);
        let badge_only = vec![
            b("第20节", 525.0, 200.0, 615.0, 240.0),
            b("雅嘎·莫斯科", 820.0, 340.0, 960.0, 368.0),
            b("消耗AP 0", 780.0, 210.0, 880.0, 238.0),
        ];
        let matched_sec = tracker.sync_from_quest_detail_ocr(&badge_only);
        assert_eq!(matched_sec.as_deref(), Some("激荡的大地"));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 23);

        // Case 3: When cursor IS at `idx=3` (`雅嘎`), `find_target_quest_in_detail_ocr` must NOT
        // tap background map spot plaque `雅嘎·莫斯科` (which would close the drawer).
        tracker.set_position(301, 3, 0);
        let bg_only = vec![
            b("激荡的大地", 778.0, 128.0, 950.0, 158.0),
            b("雅嘎·莫斯科", 820.0, 340.0, 960.0, 368.0),
            b("雅嘎·斯摩棱斯克", 760.0, 440.0, 960.0, 468.0),
        ];
        assert!(
            tracker.find_target_quest_in_detail_ocr(&bg_only).is_none(),
            "background spot plaques 雅嘎·莫斯科 / 雅嘎·斯摩棱斯克 must never be tapped as quest 雅嘎"
        );

        // Case 4: Exact 07_quest.png OCR boxes (America 第14节 过关斩将 + background 得梅因/卡尼).
        tracker.set_position(105, 0, 0);
        let america_detail = vec![
            b("第五特异点", 920.0, 22.0, 1120.0, 62.0),
            b("过关斩将（The Running Man）", 778.0, 134.0, 1050.0, 158.0),
            b("第14节", 637.5, 205.4, 754.3, 244.4),
            b("得梅因、", 824.0, 334.0, 912.0, 362.0),
            b("卡尼", 616.0, 404.0, 666.0, 430.0),
        ];
        let am_matched = tracker.sync_from_quest_detail_ocr(&america_detail);
        assert!(am_matched.as_deref().is_some_and(|s| s.contains("过关斩将")));
        assert_eq!(tracker.current_progress().unwrap().quest_idx, 13);
    }
}
