//! Per-account persistent task run records (`config/run_records.json`),
//! inspired by `ZenlessZoneZero-OneDragon`'s `AppRunRecord`.
//!
//! Tracks completion status, clear counts, apple usage, and FGO CN 04:00 CST daily
//! reset boundaries so multi-task pipelines can safely resume or skip tasks already
//! finished today.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Current UTC Unix timestamp in seconds.
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// FGO CN logical game-day index using the official 04:00 CST (UTC+8) daily reset.
///
/// Since 04:00 CST == 20:00 UTC of the previous calendar day, shifting UTC by +4 hours
/// aligns every 04:00 CST reset cleanly onto an exact `86_400`-second boundary.
pub fn fgo_cn_game_day(unix_secs: u64) -> u64 {
    (unix_secs.saturating_add(4 * 3600)) / 86_400
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskRunStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl TaskRunStatus {
    pub fn label(self) -> &'static str {
        match self {
            TaskRunStatus::Pending => "待执行",
            TaskRunStatus::Running => "运行中",
            TaskRunStatus::Done => "已完成",
            TaskRunStatus::Failed => "失败",
            TaskRunStatus::Skipped => "已跳过",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskRunRecord {
    pub task_id: String,
    #[serde(default)]
    pub status: TaskRunStatus,
    #[serde(default)]
    pub completed_runs: u32,
    #[serde(default)]
    pub target_runs: u32,
    #[serde(default)]
    pub apples_used: u32,
    #[serde(default)]
    pub last_run_unix: u64,
    #[serde(default)]
    pub last_game_day: u64,
    #[serde(default)]
    pub last_summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecordStore {
    #[serde(default)]
    pub accounts: BTreeMap<String, BTreeMap<String, TaskRunRecord>>,
}

impl RunRecordStore {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(path, body)
    }

    fn normalize_account(account: &str) -> String {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            "default".to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn get(&self, account: &str, task_id: &str) -> Option<&TaskRunRecord> {
        let key = Self::normalize_account(account);
        self.accounts.get(&key)?.get(task_id)
    }

    /// Returns `true` if `task_id` already completed successfully during the current FGO CN
    /// game day (04:00 CST boundary).
    pub fn is_done_today(&self, account: &str, task_id: &str, now_unix: u64) -> bool {
        let Some(rec) = self.get(account, task_id) else {
            return false;
        };
        rec.status == TaskRunStatus::Done && rec.last_game_day == fgo_cn_game_day(now_unix)
    }

    pub fn mark_running(
        &mut self,
        account: &str,
        task_id: &str,
        target_runs: u32,
        now_unix: u64,
    ) {
        let key = Self::normalize_account(account);
        let entry = self
            .accounts
            .entry(key)
            .or_default()
            .entry(task_id.to_string())
            .or_insert_with(|| TaskRunRecord {
                task_id: task_id.to_string(),
                ..Default::default()
            });
        entry.status = TaskRunStatus::Running;
        entry.target_runs = target_runs;
        entry.last_run_unix = now_unix;
        entry.last_game_day = fgo_cn_game_day(now_unix);
    }

    pub fn mark_done(
        &mut self,
        account: &str,
        task_id: &str,
        completed_runs: u32,
        target_runs: u32,
        apples_used: u32,
        summary: impl Into<String>,
        now_unix: u64,
    ) {
        let key = Self::normalize_account(account);
        let entry = self
            .accounts
            .entry(key)
            .or_default()
            .entry(task_id.to_string())
            .or_insert_with(|| TaskRunRecord {
                task_id: task_id.to_string(),
                ..Default::default()
            });
        entry.status = TaskRunStatus::Done;
        entry.completed_runs = completed_runs;
        entry.target_runs = target_runs;
        entry.apples_used = apples_used;
        entry.last_run_unix = now_unix;
        entry.last_game_day = fgo_cn_game_day(now_unix);
        entry.last_summary = summary.into();
    }

    pub fn mark_failed(
        &mut self,
        account: &str,
        task_id: &str,
        completed_runs: u32,
        target_runs: u32,
        apples_used: u32,
        reason: impl Into<String>,
        now_unix: u64,
    ) {
        let key = Self::normalize_account(account);
        let entry = self
            .accounts
            .entry(key)
            .or_default()
            .entry(task_id.to_string())
            .or_insert_with(|| TaskRunRecord {
                task_id: task_id.to_string(),
                ..Default::default()
            });
        entry.status = TaskRunStatus::Failed;
        entry.completed_runs = completed_runs;
        entry.target_runs = target_runs;
        entry.apples_used = apples_used;
        entry.last_run_unix = now_unix;
        entry.last_game_day = fgo_cn_game_day(now_unix);
        entry.last_summary = reason.into();
    }

    pub fn mark_skipped(&mut self, account: &str, task_id: &str, reason: impl Into<String>) {
        let key = Self::normalize_account(account);
        let entry = self
            .accounts
            .entry(key)
            .or_default()
            .entry(task_id.to_string())
            .or_insert_with(|| TaskRunRecord {
                task_id: task_id.to_string(),
                ..Default::default()
            });
        entry.status = TaskRunStatus::Skipped;
        entry.last_summary = reason.into();
    }

    /// Clear all records for `account` so daily-once tasks can be re-executed immediately.
    pub fn reset_account(&mut self, account: &str) {
        let key = Self::normalize_account(account);
        self.accounts.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fgo_cn_daily_reset_rolls_over_at_0400_cst() {
        // 2026-12-03 19:59:59 UTC == 2026-12-04 03:59:59 CST (before reset)
        let before_reset = 1_796_327_999u64;
        // 2026-12-03 20:00:00 UTC == 2026-12-04 04:00:00 CST (exact reset)
        let at_reset = 1_796_328_000u64;
        assert_eq!(fgo_cn_game_day(before_reset) + 1, fgo_cn_game_day(at_reset));

        let mut store = RunRecordStore::default();
        store.mark_done("acc_a", "claim_present_box", 1, 1, 0, "ok", before_reset);
        assert!(store.is_done_today("acc_a", "claim_present_box", before_reset));
        assert!(
            !store.is_done_today("acc_a", "claim_present_box", at_reset),
            "04:00 CST reset must expire previous day's completion"
        );
        // Per-account isolation
        assert!(!store.is_done_today("acc_b", "claim_present_box", before_reset));
    }

    #[test]
    fn run_record_store_round_trips_and_handles_corrupt_json() {
        let tmp = std::env::temp_dir().join("fgo_autoplay_test_run_records.json");
        let _ = fs::remove_file(&tmp);

        let mut store = RunRecordStore::default();
        store.mark_done("main", "free_quest_farm", 3, 3, 1, "3/3 clears", 1_796_328_100);
        store.save(&tmp).expect("save run records");

        let loaded = RunRecordStore::load(&tmp);
        assert_eq!(loaded, store);

        fs::write(&tmp, "{broken json").unwrap();
        assert_eq!(RunRecordStore::load(&tmp), RunRecordStore::default());
        let _ = fs::remove_file(&tmp);
    }
}
