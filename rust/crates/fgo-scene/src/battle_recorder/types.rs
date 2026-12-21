//! Data structures, storage helpers, and formatting utilities for manual battle recordings
//! and offline Human-vs-AI strategy analysis (`artifacts/recordings/<session_id>/`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::formation::FormationSlotStats;

pub const RECORDING_FORMAT_VERSION: u32 = 1;

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Format UTC+8 (CST) calendar timestamp as `YYYYMMDD_HHMMSS` without external date crates.
pub fn format_cst_compact(unix_secs: u64) -> String {
    let cst = unix_secs.saturating_add(8 * 3600);
    let days = (cst / 86_400) as i64;
    let rem = cst % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}")
}

/// Format UTC+8 human-readable timestamp `YYYY-MM-DD HH:MM:SS`.
pub fn format_cst_pretty(unix_secs: u64) -> String {
    let cst = unix_secs.saturating_add(8 * 3600);
    let days = (cst / 86_400) as i64;
    let rem = cst % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01 -> `(year, month, day)`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + i64::from(m <= 2);
    (year, m, d)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyframeKind {
    Formation,
    BattleSkillStart,
    BattleCommand,
    BattleResult,
    BattleDefeat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnKeyframeMeta {
    pub seq: usize,
    pub ts_ms: u64,
    pub kind: KeyframeKind,
    /// Relative path inside session dir (e.g. `frames/kf_skill_0001.png`).
    pub frame_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawTapEvent {
    pub seq: usize,
    pub ts_ms: u64,
    pub lx: i32,
    pub ly: i32,
    #[serde(default)]
    pub end_lx: i32,
    #[serde(default)]
    pub end_ly: i32,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub is_swipe: bool,
    /// Relative path to the pre-tap `1280×720` frame inside session dir.
    #[serde(default)]
    pub pre_frame_file: Option<String>,
}

/// Raw append-friendly manifest saved during live gameplay so offline reconstruction can be
/// re-run deterministically whenever OCR or simulator physics improve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRecordingManifest {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub started_unix: u64,
    #[serde(default)]
    pub finished_unix: Option<u64>,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub touch_device_name: String,
    #[serde(default)]
    pub quest_hint: String,
    #[serde(default)]
    pub mystic_code_id: Option<u32>,
    #[serde(default)]
    pub mystic_code_lv: Option<u8>,
    #[serde(default)]
    pub formation_frontline: Vec<FormationSlotStats>,
    #[serde(default)]
    pub keyframes: Vec<TurnKeyframeMeta>,
    #[serde(default)]
    pub raw_events: Vec<RawTapEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SemanticAction {
    ServantSkill {
        servant: usize,
        skill: usize,
        #[serde(default)]
        target: Option<usize>,
        #[serde(default)]
        cooldown_ocr: Option<u8>,
        #[serde(default)]
        cancelled: bool,
    },
    MasterSkill {
        skill: usize,
        #[serde(default)]
        target: Option<usize>,
        #[serde(default)]
        order_change: Option<(usize, usize)>,
        #[serde(default)]
        cancelled: bool,
    },
    SelectEnemyTarget {
        enemy: usize,
    },
    PeekCards,
    Attack,
    SelectCards {
        /// Selected card keys in order (`'1'..='5'` normal cards, `'6'..='8'` NP cards).
        cards: Vec<char>,
    },
    UnclassifiedTap {
        lx: i32,
        ly: i32,
        #[serde(default)]
        screen: String,
    },
}

impl SemanticAction {
    pub fn compact_label(&self) -> String {
        match self {
            SemanticAction::ServantSkill {
                servant,
                skill,
                target,
                cooldown_ocr,
                cancelled,
            } => {
                let mut s = format!("S{}-{}", servant + 1, skill + 1);
                if let Some(t) = target {
                    s.push_str(&format!("→T{t}"));
                }
                if let Some(cd) = cooldown_ocr {
                    s.push_str(&format!("(CD{cd})"));
                }
                if *cancelled {
                    s.push_str("[取消]");
                }
                s
            }
            SemanticAction::MasterSkill {
                skill,
                target,
                order_change,
                cancelled,
            } => {
                let mut s = format!("M{}", skill + 1);
                if let Some((f, b)) = order_change {
                    s.push_str(&format!("(换人 F{}↔B{})", f + 1, b + 1));
                } else if let Some(t) = target {
                    s.push_str(&format!("→T{t}"));
                }
                if *cancelled {
                    s.push_str("[取消]");
                }
                s
            }
            SemanticAction::SelectEnemyTarget { enemy } => format!("切目标→敌{}", enemy + 1),
            SemanticAction::PeekCards => "偷看手牌".to_string(),
            SemanticAction::Attack => "ATTACK".to_string(),
            SemanticAction::SelectCards { cards } => {
                let labels: Vec<String> = cards
                    .iter()
                    .map(|&c| match c {
                        '6' => "宝具1".into(),
                        '7' => "宝具2".into(),
                        '8' => "宝具3".into(),
                        other => format!("卡{other}"),
                    })
                    .collect();
                format!("出卡[{}]", labels.join("→"))
            }
            SemanticAction::UnclassifiedTap { lx, ly, screen } => {
                format!("点击({lx},{ly})@{screen}")
            }
        }
    }

    pub fn is_effective_skill(&self) -> bool {
        match self {
            SemanticAction::ServantSkill { cancelled, .. }
            | SemanticAction::MasterSkill { cancelled, .. } => !*cancelled,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedServantState {
    pub slot: usize,
    #[serde(default)]
    pub servant_id: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hp: i32,
    #[serde(default)]
    pub np: i32,
    #[serde(default)]
    pub skill_cd: [u8; 3],
    #[serde(default)]
    pub skill_ready: [bool; 3],
    #[serde(default)]
    pub np_ready: bool,
    #[serde(default)]
    pub np_sealed: bool,
    #[serde(default)]
    pub skill_form: u8,
    #[serde(default)]
    pub solemn_def: bool,
    #[serde(default)]
    pub invul: bool,
    #[serde(default)]
    pub evade: bool,
    #[serde(default)]
    pub pierce_invul: bool,
    #[serde(default)]
    pub sure_hit: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedEnemyState {
    pub slot: usize,
    #[serde(default)]
    pub hp: i32,
    #[serde(default)]
    pub np_cur: i32,
    #[serde(default)]
    pub np_max: i32,
    #[serde(default)]
    pub break_bars: u8,
    #[serde(default)]
    pub class_id: Option<u8>,
    #[serde(default)]
    pub attribute: u8,
    #[serde(default)]
    pub traits: u64,
    /// Remaining subsequent Break Bar HPs (after the current bar), populated from Atlas quest DB.
    #[serde(default)]
    pub bar_hps: Vec<i32>,
    #[serde(default)]
    pub invul: bool,
    #[serde(default)]
    pub evade: bool,
    #[serde(default)]
    pub def_up: bool,
    #[serde(default)]
    pub guts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedHand {
    /// `0=Arts, 1=Quick, 2=Buster, -1=Unknown`.
    pub colors: [i32; 5],
    /// Frontline slot owner (`0..3`) for each of the 5 command cards.
    pub groups: [usize; 5],
    /// Ambiguous owner. groups retains a compatible best estimate.
    #[serde(default)]
    pub uncertain: [bool; 5],
    /// Crit rate percentage divided by 10 (`0..=10`).
    pub crits: [i32; 5],
    pub np_ready: [bool; 3],
    #[serde(default)]
    pub np_sealed: [bool; 3],
}

impl Default for RecordedHand {
    fn default() -> Self {
        Self {
            colors: [-1; 5],
            groups: [0, 1, 2, 0, 1],
            uncertain: [false; 5],
            crits: [0; 5],
            np_ready: [false; 3],
            np_sealed: [false; 3],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedTurnState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_damage_bonus: Option<fgo_battle::policy::FieldDamageBonus>,
    pub wave: i32,
    pub wave_total: i32,
    #[serde(default)]
    pub stars: i32,
    #[serde(default)]
    pub support_slot: Option<usize>,
    #[serde(default)]
    pub servants: [RecordedServantState; 3],
    #[serde(default)]
    pub enemies: [RecordedEnemyState; 3],
    #[serde(default)]
    pub master_skill_cd: [u8; 3],
    #[serde(default)]
    pub hand: Option<RecordedHand>,
    /// Relative path to turn-start `BattleSkill` frame.
    #[serde(default)]
    pub frame_skill: Option<String>,
    /// Separate pre-action skill bar if the initial HUD was still appearing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_cooldown: Option<String>,
    /// Relative path to `BattleCommand` frame.
    #[serde(default)]
    pub frame_command: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedTurnOutcome {
    #[serde(default)]
    pub next_wave: Option<i32>,
    #[serde(default)]
    pub wave_cleared: bool,
    /// `hp_before - hp_after` per enemy slot (positive = damage dealt; full HP if wave cleared).
    #[serde(default)]
    pub enemy_hp_delta: [Option<i32>; 3],
    /// Total observed damage across living enemies this turn.
    #[serde(default)]
    pub total_observed_damage: Option<i32>,
    /// `np_after - np_before` per frontline servant slot.
    #[serde(default)]
    pub servant_np_delta: [Option<i32>; 3],
    #[serde(default)]
    pub servant_np_after: [Option<i32>; 3],
    #[serde(default)]
    pub stars_after: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShadowAiComparison {
    #[serde(default)]
    pub lookahead_skills: Vec<String>,
    #[serde(default)]
    pub lookahead_cards: Option<String>,
    #[serde(default)]
    pub lookahead_summary: String,
    #[serde(default)]
    pub mcts_skills: Vec<String>,
    #[serde(default)]
    pub mcts_cards: Option<String>,
    #[serde(default)]
    pub mcts_summary: String,
    #[serde(default)]
    pub human_sim_pred_damage: Option<i32>,
    #[serde(default)]
    pub actual_damage: Option<i32>,
    /// `(pred - actual) / actual * 100.0`; negative means simulator underestimated.
    #[serde(default)]
    pub damage_error_pct: Option<f64>,
    #[serde(default)]
    pub human_sim_pred_np_after: Option<[i32; 3]>,
    #[serde(default)]
    pub actual_np_after: Option<[Option<i32>; 3]>,
    #[serde(default)]
    pub diverged: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecordedTurn {
    pub turn_index: u32,
    #[serde(default)]
    pub game_turn: Option<u32>,
    pub wave: i32,
    #[serde(default)]
    pub state_before: RecordedTurnState,
    #[serde(default)]
    pub actions: Vec<SemanticAction>,
    #[serde(default)]
    pub raw_tap_seqs: Vec<usize>,
    #[serde(default)]
    pub outcome: Option<RecordedTurnOutcome>,
    #[serde(default)]
    pub shadow_ai: Option<ShadowAiComparison>,
}

impl RecordedTurn {
    pub fn human_skills_compact(&self) -> Vec<String> {
        self.actions
            .iter()
            .filter(|a| a.is_effective_skill())
            .map(SemanticAction::compact_label)
            .collect()
    }

    pub fn human_cards_compact(&self) -> String {
        self.actions
            .iter()
            .rev()
            .find_map(|a| match a {
                SemanticAction::SelectCards { cards } if !cards.is_empty() => Some(a.compact_label()),
                _ => None,
            })
            .unwrap_or_else(|| "—".to_string())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionSource {
    #[default]
    Local,
    Chaldea {
        #[serde(default)]
        team_id: u64,
        #[serde(default)]
        quest_id: Option<u32>,
        #[serde(default)]
        phase: Option<u32>,
    },
    Fga {
        #[serde(default)]
        raw: String,
    },
    Video {
        #[serde(default)]
        path: String,
    },
}

impl SessionSource {
    pub fn badge_label(&self) -> Option<&'static str> {
        match self {
            Self::Local => None,
            Self::Chaldea { .. } => Some("外部 · Chaldea"),
            Self::Fga { .. } => Some("外部 · FGA"),
            Self::Video { .. } => Some("外部 · 视频"),
        }
    }

}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecordedBattleSession {
    #[serde(default)]
    pub source: SessionSource,
    #[serde(default)]
    pub manifest: RawRecordingManifest,
    #[serde(default)]
    pub turns: Vec<RecordedTurn>,
    #[serde(default)]
    pub total_turns: u32,
    #[serde(default)]
    pub cleared: Option<bool>,
    #[serde(default)]
    pub generated_at_unix: u64,
}

impl RecordedBattleSession {
    pub fn diverged_turns(&self) -> usize {
        self.turns
            .iter()
            .filter(|t| t.shadow_ai.as_ref().is_some_and(|ai| ai.diverged))
            .count()
    }

    pub fn frontline_summary(&self) -> String {
        let Some(first) = self.turns.first() else {
            return "未识别阵容".to_string();
        };
        let names: Vec<String> = first
            .state_before
            .servants
            .iter()
            .filter(|s| s.servant_id > 0 || !s.name.is_empty())
            .map(|s| {
                if !s.name.is_empty() {
                    s.name.clone()
                } else {
                    format!("#{}", s.servant_id)
                }
            })
            .collect();
        if names.is_empty() {
            "未知阵容".to_string()
        } else {
            names.join(" / ")
        }
    }

    /// Infer the Support servant's canonical CN name from Turn 1's recorded support slot
    /// (defaulting to frontline slot 2 when `support_slot` was not recorded in older sessions).
    pub fn inferred_support_servant_name(&self) -> Option<String> {
        let first = self.turns.first()?;
        let slot = first.state_before.support_slot.unwrap_or(2).min(2);
        let sv = &first.state_before.servants[slot];
        if sv.servant_id > 0 {
            if let Some(p) = fgo_battle::find_exact_profile(sv.servant_id) {
                return Some(p.name.to_string());
            }
        }
        let trimmed = sv.name.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_string())
        } else {
            None
        }
    }
}

/// Lightweight directory entry summary for the GUI session sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingSessionSummary {
    pub dir: PathBuf,
    pub session_id: String,
    pub source: SessionSource,
    pub started_unix: u64,
    pub quest_hint: String,
    pub frontline: String,
    pub total_turns: u32,
    pub raw_tap_count: usize,
    pub diverged_turns: usize,
    pub cleared: Option<bool>,
    pub analyzed: bool,
}

pub fn recordings_root(project_root: &Path) -> PathBuf {
    project_root.join("artifacts").join("recordings")
}

pub fn save_raw_manifest(dir: &Path, manifest: &RawRecordingManifest) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let body = serde_json::to_string_pretty(manifest).map_err(io::Error::other)?;
    fs::write(dir.join("raw_manifest.json"), body)
}

pub fn load_raw_manifest(dir: &Path) -> io::Result<RawRecordingManifest> {
    let raw = fs::read_to_string(dir.join("raw_manifest.json"))?;
    serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn save_recorded_session(dir: &Path, session: &RecordedBattleSession) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let body = serde_json::to_string_pretty(session).map_err(io::Error::other)?;
    fs::write(dir.join("session.json"), body)
}

pub fn load_recorded_session(dir: &Path) -> io::Result<RecordedBattleSession> {
    let raw = fs::read_to_string(dir.join("session.json"))?;
    serde_json::from_str(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn delete_recorded_session(dir: &Path) -> io::Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

/// Scan `artifacts/recordings/` and return session summaries sorted newest-first.
pub fn list_recorded_sessions(base_dir: &Path) -> Vec<RecordingSessionSummary> {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let dir_name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("recording")
            .to_string();
        if let Ok(session) = load_recorded_session(&dir) {
            out.push(RecordingSessionSummary {
                dir,
                session_id: if session.manifest.session_id.is_empty() {
                    dir_name
                } else {
                    session.manifest.session_id.clone()
                },
                source: session.source.clone(),
                started_unix: session.manifest.started_unix,
                quest_hint: session.manifest.quest_hint.clone(),
                frontline: session.frontline_summary(),
                total_turns: session.total_turns,
                raw_tap_count: session.manifest.raw_events.len(),
                diverged_turns: session.diverged_turns(),
                cleared: session.cleared,
                analyzed: true,
            });
        } else if let Ok(manifest) = load_raw_manifest(&dir) {
            out.push(RecordingSessionSummary {
                dir,
                session_id: if manifest.session_id.is_empty() {
                    dir_name
                } else {
                    manifest.session_id.clone()
                },
                source: SessionSource::Local,
                started_unix: manifest.started_unix,
                quest_hint: manifest.quest_hint.clone(),
                frontline: "待离线解析".to_string(),
                total_turns: 0,
                raw_tap_count: manifest.raw_events.len(),
                diverged_turns: 0,
                cleared: None,
                analyzed: false,
            });
        }
    }
    out.sort_by(|a, b| b.started_unix.cmp(&a.started_unix).then_with(|| b.session_id.cmp(&a.session_id)));
    out
}
