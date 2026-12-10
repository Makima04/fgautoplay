//! FGO "One-Dragon" multi-task pipeline (`config/pipeline.json`), inspired by
//! `ZenlessZoneZero-OneDragon`'s `OneDragonApp`.
//!
//! Composes `GotoScreenOp` (`ScreenGraph` BFS), `ApRecoveryOp`, `SceneRunner`,
//! and `RunRecordStore` into an ordered per-account automation queue.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use fgo_detect::Screen;
use fgo_device::DeviceIo;
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::loop_runner::{SceneRunner, TickResult};
use crate::operation::{ApplePolicy, GotoScreenOp, OperationGuard, OperationRoundResult};
use crate::run_record::{RunRecordStore, now_unix_secs};
use crate::screen_graph::{NavScreen, classify_nav_screen};
use crate::vision_ocr::{OcrBox, ocr_image};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineTaskKind {
    ClaimPresentBox,
    ClaimMasterMission,
    StoryPush,
    FreeQuestFarm,
}

impl PipelineTaskKind {
    pub fn label(self) -> &'static str {
        match self {
            PipelineTaskKind::ClaimPresentBox => "领取礼物箱",
            PipelineTaskKind::ClaimMasterMission => "领取御主任务",
            PipelineTaskKind::StoryPush => "主线自动推进",
            PipelineTaskKind::FreeQuestFarm => "周回定次刷本",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PipelineTaskKind::ClaimPresentBox => "通过页面路由进入礼物箱点击全部领取并返回主页",
            PipelineTaskKind::ClaimMasterMission => "进入御主任务点击统一领取并返回主页",
            PipelineTaskKind::StoryPush => "复用主线推进引擎（可选最大场次与苹果恢复策略）",
            PipelineTaskKind::FreeQuestFarm => "开启连续出击循环刷本，达到目标场次自动停止",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineTaskSpec {
    pub id: String,
    pub kind: PipelineTaskKind,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub daily_once: bool,
    /// For `FreeQuestFarm`: required clear count (>= 1). For `StoryPush`: 0 = unlimited.
    #[serde(default)]
    pub target_runs: u32,
    #[serde(default)]
    pub apple_policy: ApplePolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    pub tasks: Vec<PipelineTaskSpec>,
    pub stop_on_task_failure: bool,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            tasks: vec![
                PipelineTaskSpec {
                    id: "claim_present_box".to_string(),
                    kind: PipelineTaskKind::ClaimPresentBox,
                    enabled: false,
                    daily_once: true,
                    target_runs: 1,
                    apple_policy: ApplePolicy::Stop,
                },
                PipelineTaskSpec {
                    id: "claim_master_mission".to_string(),
                    kind: PipelineTaskKind::ClaimMasterMission,
                    enabled: false,
                    daily_once: true,
                    target_runs: 1,
                    apple_policy: ApplePolicy::Stop,
                },
                PipelineTaskSpec {
                    id: "story_push".to_string(),
                    kind: PipelineTaskKind::StoryPush,
                    enabled: true,
                    daily_once: false,
                    target_runs: 0,
                    apple_policy: ApplePolicy::Stop,
                },
                PipelineTaskSpec {
                    id: "free_quest_farm".to_string(),
                    kind: PipelineTaskKind::FreeQuestFarm,
                    enabled: false,
                    daily_once: false,
                    target_runs: 3,
                    apple_policy: ApplePolicy::Stop,
                },
            ],
            stop_on_task_failure: true,
        }
    }
}

impl PipelineConfig {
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

    pub fn enabled_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.enabled).count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PipelineSummary {
    pub account: String,
    pub completed_tasks: Vec<String>,
    pub skipped_tasks: Vec<String>,
    pub failed_tasks: Vec<(String, String)>,
    pub total_clears: u32,
    pub total_apples_used: u32,
}

impl PipelineSummary {
    pub fn compact_report(&self) -> String {
        format!(
            "一条龙结束 [账号={}] 完成={} 跳过={} 失败={} 总场次={} 耗苹果={}",
            self.account,
            self.completed_tasks.len(),
            self.skipped_tasks.len(),
            self.failed_tasks.len(),
            self.total_clears,
            self.total_apples_used
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubmenuClaimPhase {
    GotoMenu,
    TapClaim,
    DismissPopupOrVerify,
    ReturnHome,
}

struct SubmenuClaimState {
    target_menu: NavScreen,
    claim_keywords: &'static [&'static str],
    empty_keywords: &'static [&'static str],
    phase: SubmenuClaimPhase,
    goto_op: GotoScreenOp,
    guard: OperationGuard,
    claimed_taps: u32,
}

impl SubmenuClaimState {
    fn new_present_box() -> Self {
        Self {
            target_menu: NavScreen::PresentBox,
            claim_keywords: &["全部领取"],
            empty_keywords: &["没有可领取", "没有礼物", "0/"],
            phase: SubmenuClaimPhase::GotoMenu,
            goto_op: GotoScreenOp::new(NavScreen::PresentBox),
            guard: OperationGuard::new(6, 1),
            claimed_taps: 0,
        }
    }

    fn new_master_mission() -> Self {
        Self {
            target_menu: NavScreen::MasterMission,
            claim_keywords: &["统一领取", "全部领取"],
            empty_keywords: &["没有可领取", "已完成0"],
            phase: SubmenuClaimPhase::GotoMenu,
            goto_op: GotoScreenOp::new(NavScreen::MasterMission),
            guard: OperationGuard::new(6, 1),
            claimed_taps: 0,
        }
    }

    fn find_button(boxes: &[OcrBox], keywords: &[&str], y_min: f64, y_max: f64) -> Option<(i32, i32)> {
        boxes
            .iter()
            .find(|b| {
                let cy = b.cy();
                cy >= y_min && cy <= y_max && keywords.iter().any(|k| b.text.contains(k))
            })
            .map(|b| {
                (
                    (0.5 * (b.x0 + b.x1)).round() as i32,
                    (0.5 * (b.y0 + b.y1)).round() as i32,
                )
            })
    }

    fn step(
        &mut self,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        match self.phase {
            SubmenuClaimPhase::GotoMenu => {
                match self.goto_op.step(boxes, dry_run, device) {
                    OperationRoundResult::Success { .. } => {
                        self.phase = SubmenuClaimPhase::TapClaim;
                        self.guard.reset();
                        OperationRoundResult::Wait {
                            wait_ms: 450,
                            detail: format!("arrived_{}", self.target_menu.as_str()),
                        }
                    }
                    other => other,
                }
            }
            SubmenuClaimPhase::TapClaim => {
                if self.guard.tick_cooldown() {
                    return OperationRoundResult::Wait {
                        wait_ms: 450,
                        detail: "claim_cooldown".to_string(),
                    };
                }
                let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();
                if self.empty_keywords.iter().any(|k| full_text.contains(k)) {
                    self.phase = SubmenuClaimPhase::ReturnHome;
                    self.goto_op = GotoScreenOp::new(NavScreen::Home);
                    return OperationRoundResult::Wait {
                        wait_ms: 450,
                        detail: "nothing_to_claim".to_string(),
                    };
                }
                if let Some(pos) = Self::find_button(boxes, self.claim_keywords, 480.0, 720.0) {
                    if let Err(reason) = self.guard.record_retry("claim_tap") {
                        return OperationRoundResult::Fail { reason };
                    }
                    if !dry_run {
                        if let Err(err) = device.tap(pos.0, pos.1) {
                            return OperationRoundResult::Fail {
                                reason: format!("device_error:{err}"),
                            };
                        }
                    }
                    self.claimed_taps += 1;
                    self.phase = SubmenuClaimPhase::DismissPopupOrVerify;
                    self.guard.trigger_cooldown();
                    OperationRoundResult::Retry {
                        wait_ms: 500,
                        tap: Some(pos),
                        detail: format!("claim_tap({})", self.target_menu.as_str()),
                    }
                } else {
                    // Button disabled / absent -> proceed to return home cleanly.
                    self.phase = SubmenuClaimPhase::ReturnHome;
                    self.goto_op = GotoScreenOp::new(NavScreen::Home);
                    OperationRoundResult::Wait {
                        wait_ms: 450,
                        detail: "claim_button_absent_return_home".to_string(),
                    }
                }
            }
            SubmenuClaimPhase::DismissPopupOrVerify => {
                if self.guard.tick_cooldown() {
                    return OperationRoundResult::Wait {
                        wait_ms: 450,
                        detail: "claim_verify_cooldown".to_string(),
                    };
                }
                // Dismiss any centered "关闭" / "确认" reward modal before exiting.
                if let Some(pos) = Self::find_button(boxes, &["关闭", "确认", "决定"], 400.0, 650.0)
                    .filter(|&(x, _)| (320..=960).contains(&x))
                {
                    if let Err(reason) = self.guard.record_retry("claim_dismiss") {
                        return OperationRoundResult::Fail { reason };
                    }
                    if !dry_run {
                        if let Err(err) = device.tap(pos.0, pos.1) {
                            return OperationRoundResult::Fail {
                                reason: format!("device_error:{err}"),
                            };
                        }
                    }
                    self.guard.trigger_cooldown();
                    return OperationRoundResult::Retry {
                        wait_ms: 450,
                        tap: Some(pos),
                        detail: "claim_dismiss_modal".to_string(),
                    };
                }
                self.phase = SubmenuClaimPhase::ReturnHome;
                self.goto_op = GotoScreenOp::new(NavScreen::Home);
                OperationRoundResult::Wait {
                    wait_ms: 450,
                    detail: format!("claim_done_taps={}", self.claimed_taps),
                }
            }
            SubmenuClaimPhase::ReturnHome => {
                if classify_nav_screen(boxes) == Some(NavScreen::Home) {
                    return OperationRoundResult::Success {
                        status: "claim_completed",
                        tap: None,
                        detail: format!(
                            "{} claimed_taps={}",
                            self.target_menu.as_str(),
                            self.claimed_taps
                        ),
                    };
                }
                match self.goto_op.step(boxes, dry_run, device) {
                    OperationRoundResult::Success { .. } => OperationRoundResult::Success {
                        status: "claim_completed",
                        tap: None,
                        detail: format!(
                            "{} claimed_taps={}",
                            self.target_menu.as_str(),
                            self.claimed_taps
                        ),
                    },
                    other => other,
                }
            }
        }
    }
}

enum ActiveTaskExec {
    SubmenuClaim(SubmenuClaimState),
    SceneLoop {
        target_runs: u32,
        start_apples: u32,
    },
}

/// Drives an ordered `PipelineConfig` over a `SceneRunner` and persists `RunRecordStore`.
pub struct PipelineRunner {
    config: PipelineConfig,
    account: String,
    records: RunRecordStore,
    records_path: Option<PathBuf>,
    next_index: usize,
    active_task: Option<(PipelineTaskSpec, ActiveTaskExec)>,
    summary: PipelineSummary,
    tick_seq: u32,
    finished: bool,
}

impl PipelineRunner {
    pub fn new(
        config: PipelineConfig,
        account: impl Into<String>,
        records: RunRecordStore,
        records_path: Option<PathBuf>,
    ) -> Self {
        let account = account.into();
        let summary = PipelineSummary {
            account: account.clone(),
            ..Default::default()
        };
        Self {
            config,
            account,
            records,
            records_path,
            next_index: 0,
            active_task: None,
            summary,
            tick_seq: 0,
            finished: false,
        }
    }

    pub fn records(&self) -> &RunRecordStore {
        &self.records
    }

    pub fn summary(&self) -> &PipelineSummary {
        &self.summary
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn active_task_label(&self) -> Option<&str> {
        self.active_task.as_ref().map(|(spec, _)| spec.kind.label())
    }

    fn save_records(&self) {
        if let Some(path) = &self.records_path {
            let _ = self.records.save(path);
        }
    }

    /// Advance to the next runnable task, skipping disabled or already-done-today tasks.
    fn activate_next_task(&mut self, runner: &mut SceneRunner, now_unix: u64) -> Option<String> {
        while self.next_index < self.config.tasks.len() {
            let spec = self.config.tasks[self.next_index].clone();
            self.next_index += 1;

            if !spec.enabled {
                continue;
            }
            if spec.daily_once && self.records.is_done_today(&self.account, &spec.id, now_unix) {
                self.summary.skipped_tasks.push(spec.id.clone());
                self.records
                    .mark_skipped(&self.account, &spec.id, "今日已完成，自动跳过");
                self.save_records();
                continue;
            }

            self.records
                .mark_running(&self.account, &spec.id, spec.target_runs, now_unix);
            self.save_records();

            let exec = match spec.kind {
                PipelineTaskKind::ClaimPresentBox => {
                    ActiveTaskExec::SubmenuClaim(SubmenuClaimState::new_present_box())
                }
                PipelineTaskKind::ClaimMasterMission => {
                    ActiveTaskExec::SubmenuClaim(SubmenuClaimState::new_master_mission())
                }
                PipelineTaskKind::StoryPush => {
                    runner.set_apple_policy(spec.apple_policy);
                    runner.set_repeat_quest(false);
                    runner.reset_quest_counter();
                    ActiveTaskExec::SceneLoop {
                        target_runs: spec.target_runs,
                        start_apples: runner.apples_used(),
                    }
                }
                PipelineTaskKind::FreeQuestFarm => {
                    runner.set_apple_policy(spec.apple_policy);
                    runner.set_repeat_quest(true);
                    runner.reset_quest_counter();
                    ActiveTaskExec::SceneLoop {
                        target_runs: spec.target_runs.max(1),
                        start_apples: runner.apples_used(),
                    }
                }
            };
            let label = format!("开始任务: {} ({})", spec.kind.label(), spec.id);
            self.active_task = Some((spec, exec));
            return Some(label);
        }

        self.finished = true;
        None
    }

    fn synthetic_tick(
        &mut self,
        state: String,
        screen: Screen,
        act: impl Into<String>,
        tap: Option<(i32, i32)>,
        stop: Option<String>,
        detail: impl Into<String>,
        elapsed_ms: f64,
    ) -> TickResult {
        self.tick_seq += 1;
        TickResult {
            n: self.tick_seq,
            state,
            screen,
            streak: 1,
            act: act.into(),
            tap,
            score: None,
            elapsed_ms,
            stop,
            battle_turn: 0,
            quests_completed: 0,
            battle_hud: None,
            plan_summary: None,
            story_progress: String::new(),
            detail: detail.into(),
        }
    }

    /// Execute one pipeline tick using the live `device` and `SceneRunner`.
    /// Returns `(TickResult, Option<RgbImage>, Option<PipelineSummary>)`; the summary
    /// is `Some` once the entire queue finishes or halts on failure.
    pub fn tick(
        &mut self,
        runner: &mut SceneRunner,
        device: &mut dyn DeviceIo,
    ) -> (TickResult, Option<RgbImage>, Option<PipelineSummary>) {
        self.tick_at(runner, device, now_unix_secs())
    }

    /// Deterministic clock variant of `tick` for unit tests.
    pub fn tick_at(
        &mut self,
        runner: &mut SceneRunner,
        device: &mut dyn DeviceIo,
        now_unix: u64,
    ) -> (TickResult, Option<RgbImage>, Option<PipelineSummary>) {
        let t0 = Instant::now();
        if self.finished {
            let report = self.summary.compact_report();
            let tick = self.synthetic_tick(
                "Pipeline:Done".into(),
                Screen::Home,
                "pipeline_done",
                None,
                Some("pipeline_done".into()),
                report,
                t0.elapsed().as_secs_f64() * 1000.0,
            );
            return (tick, None, Some(self.summary.clone()));
        }

        if self.active_task.is_none() {
            if let Some(note) = self.activate_next_task(runner, now_unix) {
                let tick = self.synthetic_tick(
                    "Pipeline:Start".into(),
                    Screen::Unknown,
                    "task_start",
                    None,
                    None,
                    note,
                    t0.elapsed().as_secs_f64() * 1000.0,
                );
                return (tick, None, None);
            } else {
                let report = self.summary.compact_report();
                let tick = self.synthetic_tick(
                    "Pipeline:Done".into(),
                    Screen::Home,
                    "pipeline_done",
                    None,
                    Some("pipeline_done".into()),
                    report,
                    t0.elapsed().as_secs_f64() * 1000.0,
                );
                return (tick, None, Some(self.summary.clone()));
            }
        }

        let Some((spec, mut exec)) = self.active_task.take() else {
            unreachable!();
        };

        match &mut exec {
            ActiveTaskExec::SubmenuClaim(claim) => {
                let frame = match device.screenshot() {
                    Ok(im) => im,
                    Err(err) => {
                        let reason = format!("device_error:{err}");
                        self.finish_task_failure(&spec, 0, 0, reason.clone(), now_unix);
                        let stop = if self.finished {
                            Some(reason.clone())
                        } else {
                            None
                        };
                        let tick = self.synthetic_tick(
                            format!("Pipeline:{}", spec.kind.label()),
                            Screen::Unknown,
                            "task_failed",
                            None,
                            stop,
                            reason,
                            t0.elapsed().as_secs_f64() * 1000.0,
                        );
                        let done = self.finished.then(|| self.summary.clone());
                        return (tick, None, done);
                    }
                };
                let boxes = ocr_image(&frame);
                let res = claim.step(&boxes, runner.is_dry_run(), device);
                let (act, tap, stop, detail) = self.handle_submenu_result(&spec, exec, res, now_unix);
                let tick = self.synthetic_tick(
                    format!("Pipeline:{}", spec.kind.label()),
                    Screen::Dialog,
                    act,
                    tap,
                    stop,
                    detail,
                    t0.elapsed().as_secs_f64() * 1000.0,
                );
                let done = self.finished.then(|| self.summary.clone());
                (tick, Some(frame), done)
            }
            ActiveTaskExec::SceneLoop {
                target_runs,
                start_apples,
            } => {
                let target = *target_runs;
                let base_apples = *start_apples;
                let (mut tick, frame) = runner.tick(device);
                let clears = runner.quests_completed();
                let apples = runner.apples_used().saturating_sub(base_apples);

                if target > 0 && clears >= target && tick.screen != Screen::BattleSkill {
                    self.finish_task_success(
                        &spec,
                        clears,
                        apples,
                        format!("达成目标场次 {clears}/{target}"),
                        now_unix,
                    );
                    tick.detail = if tick.detail.is_empty() {
                        format!("[{}] 完成 {clears}/{target}", spec.kind.label())
                    } else {
                        format!("{} | [{}] 完成 {clears}/{target}", tick.detail, spec.kind.label())
                    };
                    tick.stop = None;
                    return (tick, frame, None);
                }

                if let Some(reason) = tick.stop.clone() {
                    // For unbounded StoryPush stopping cleanly on AP empty, treat as task done.
                    let clean_ap_finish = spec.kind == PipelineTaskKind::StoryPush
                        && target == 0
                        && reason == "ap_empty";
                    if clean_ap_finish {
                        self.finish_task_success(
                            &spec,
                            clears,
                            apples,
                            format!("AP 耗尽正常结束 (完成 {clears} 场)"),
                            now_unix,
                        );
                        tick.stop = None;
                        return (tick, frame, None);
                    }
                    self.finish_task_failure(&spec, clears, apples, reason.clone(), now_unix);
                    if !self.finished {
                        tick.stop = None;
                    }
                    let done = self.finished.then(|| self.summary.clone());
                    return (tick, frame, done);
                }

                self.active_task = Some((spec, exec));
                (tick, frame, None)
            }
        }
    }

    fn handle_submenu_result(
        &mut self,
        spec: &PipelineTaskSpec,
        exec: ActiveTaskExec,
        res: OperationRoundResult,
        now_unix: u64,
    ) -> (String, Option<(i32, i32)>, Option<String>, String) {
        match res {
            OperationRoundResult::Success { status, tap, detail } => {
                self.finish_task_success(spec, 1, 0, detail.clone(), now_unix);
                (status.to_string(), tap, None, detail)
            }
            OperationRoundResult::Retry { tap, detail, .. } => {
                self.active_task = Some((spec.clone(), exec));
                ("pipeline_step".to_string(), tap, None, detail)
            }
            OperationRoundResult::Wait { detail, .. } => {
                self.active_task = Some((spec.clone(), exec));
                ("wait".to_string(), None, None, detail)
            }
            OperationRoundResult::Fail { reason } => {
                self.finish_task_failure(spec, 0, 0, reason.clone(), now_unix);
                let stop = self.finished.then(|| reason.clone());
                ("task_failed".to_string(), None, stop, reason)
            }
        }
    }

    fn finish_task_success(
        &mut self,
        spec: &PipelineTaskSpec,
        clears: u32,
        apples: u32,
        summary: String,
        now_unix: u64,
    ) {
        self.summary.completed_tasks.push(spec.id.clone());
        self.summary.total_clears += clears;
        self.summary.total_apples_used += apples;
        self.records.mark_done(
            &self.account,
            &spec.id,
            clears,
            spec.target_runs,
            apples,
            summary,
            now_unix,
        );
        self.save_records();
    }

    fn finish_task_failure(
        &mut self,
        spec: &PipelineTaskSpec,
        clears: u32,
        apples: u32,
        reason: String,
        now_unix: u64,
    ) {
        self.summary
            .failed_tasks
            .push((spec.id.clone(), reason.clone()));
        self.summary.total_clears += clears;
        self.summary.total_apples_used += apples;
        self.records.mark_failed(
            &self.account,
            &spec.id,
            clears,
            spec.target_runs,
            apples,
            reason,
            now_unix,
        );
        self.save_records();
        if self.config.stop_on_task_failure {
            self.finished = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fgo_detect::Detect;
    use fgo_device::DeviceError;
    use crate::loop_runner::SceneConfig;
    use crate::support::SupportConfig;

    struct DummyDevice {
        taps: Vec<(i32, i32)>,
        fail_screenshot: bool,
    }

    impl DummyDevice {
        fn new() -> Self {
            Self {
                taps: Vec::new(),
                fail_screenshot: false,
            }
        }
    }

    impl DeviceIo for DummyDevice {
        fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
            if self.fail_screenshot {
                return Err(DeviceError::Screenshot("mock disconnect".into()));
            }
            Ok(RgbImage::new(1280, 720))
        }
        fn tap(&mut self, lx: i32, ly: i32) -> Result<(), DeviceError> {
            self.taps.push((lx, ly));
            Ok(())
        }
        fn swipe(&mut self, _: i32, _: i32, _: i32, _: i32, _: u32) -> Result<(), DeviceError> {
            Ok(())
        }
        fn reconnect(&mut self) -> Result<(), DeviceError> {
            Ok(())
        }
    }

    fn ob(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        }
    }

    #[test]
    fn pipeline_config_round_trips_and_falls_back_on_corrupt_json() {
        let tmp = std::env::temp_dir().join("fgo_autoplay_test_pipeline_cfg.json");
        let _ = fs::remove_file(&tmp);

        let mut cfg = PipelineConfig::default();
        cfg.tasks[0].enabled = true;
        cfg.tasks[3].enabled = true;
        cfg.tasks[3].target_runs = 5;
        cfg.tasks[3].apple_policy = ApplePolicy::PreferSmall;
        cfg.save(&tmp).expect("save pipeline cfg");

        let loaded = PipelineConfig::load(&tmp);
        assert_eq!(loaded, cfg);

        fs::write(&tmp, "not json").unwrap();
        assert_eq!(PipelineConfig::load(&tmp), PipelineConfig::default());
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn pipeline_skips_daily_done_tasks_and_finishes_with_summary() {
        let now = 1_796_328_500u64;
        let mut cfg = PipelineConfig::default();
        cfg.tasks[0].enabled = true; // claim_present_box (daily_once)
        cfg.tasks[1].enabled = false;
        cfg.tasks[2].enabled = false;
        cfg.tasks[3].enabled = false;

        let mut records = RunRecordStore::default();
        records.mark_done("acc1", "claim_present_box", 1, 1, 0, "done earlier", now);

        let mut scene = SceneRunner::new(
            Detect::from_bank(std::collections::HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = DummyDevice::new();
        let mut pipe = PipelineRunner::new(cfg, "acc1", records, None);

        let (tick, _, summary) = pipe.tick_at(&mut scene, &mut dev, now);
        assert_eq!(tick.act, "pipeline_done");
        let summary = summary.expect("pipeline should finish when all enabled tasks skipped");
        assert_eq!(summary.skipped_tasks, vec!["claim_present_box".to_string()]);
        assert!(summary.completed_tasks.is_empty());
        assert!(summary.failed_tasks.is_empty());
    }

    #[test]
    fn pipeline_halts_on_task_failure_when_stop_on_failure_enabled() {
        let now = 1_796_328_500u64;
        let mut cfg = PipelineConfig::default();
        cfg.tasks[0].enabled = true;
        cfg.tasks[2].enabled = true;
        cfg.stop_on_task_failure = true;

        let mut scene = SceneRunner::new(
            Detect::from_bank(std::collections::HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = DummyDevice::new();
        dev.fail_screenshot = true;
        let mut pipe = PipelineRunner::new(cfg, "acc1", RunRecordStore::default(), None);

        // Tick 1 activates task 0
        let (t1, _, s1) = pipe.tick_at(&mut scene, &mut dev, now);
        assert_eq!(t1.act, "task_start");
        assert!(s1.is_none());

        // Tick 2 fails screenshot -> halts entire pipeline
        let (t2, _, s2) = pipe.tick_at(&mut scene, &mut dev, now);
        assert_eq!(t2.act, "task_failed");
        let summary = s2.expect("pipeline must halt on failure");
        assert_eq!(summary.failed_tasks.len(), 1);
        assert_eq!(summary.failed_tasks[0].0, "claim_present_box");
        assert!(pipe.is_finished());
    }

    #[test]
    fn submenu_claim_state_claims_present_box_and_returns_home() {
        let mut st = SubmenuClaimState::new_present_box();
        let mut dev = DummyDevice::new();

        // 1. On Home -> tap PresentBox HUD
        let home = vec![
            ob("迦勒底之门", 700.0, 220.0, 920.0, 260.0),
            ob("最新记录", 700.0, 120.0, 880.0, 160.0),
            ob("礼物箱", 390.0, 645.0, 450.0, 685.0),
        ];
        assert!(matches!(
            st.step(&home, false, &mut dev),
            OperationRoundResult::Retry {
                tap: Some((420, 665)),
                ..
            }
        ));

        // 2. Cooldown ticks (default 2)
        assert!(matches!(st.step(&home, false, &mut dev), OperationRoundResult::Wait { .. }));
        assert!(matches!(st.step(&home, false, &mut dev), OperationRoundResult::Wait { .. }));

        // 3. Arrived on PresentBox -> switch to TapClaim
        let present_box = vec![
            ob("关闭", 52.0, 22.0, 148.0, 62.0),
            ob("礼物箱", 210.0, 24.0, 340.0, 64.0),
            ob("全部领取", 980.0, 635.0, 1180.0, 685.0),
        ];
        assert!(matches!(
            st.step(&present_box, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));

        // 4. Tap "全部领取"
        assert!(matches!(
            st.step(&present_box, false, &mut dev),
            OperationRoundResult::Retry {
                tap: Some((1080, 660)),
                ..
            }
        ));

        // 5. Cooldown tick, then dismiss reward modal
        assert!(matches!(st.step(&present_box, false, &mut dev), OperationRoundResult::Wait { .. }));
        let modal = vec![ob("关闭", 580.0, 520.0, 700.0, 570.0)];
        assert!(matches!(
            st.step(&modal, false, &mut dev),
            OperationRoundResult::Retry {
                tap: Some((640, 545)),
                ..
            }
        ));

        // 6. Cooldown tick, no more modal -> ReturnHome
        assert!(matches!(st.step(&present_box, false, &mut dev), OperationRoundResult::Wait { .. }));
        assert!(matches!(st.step(&present_box, false, &mut dev), OperationRoundResult::Wait { .. }));

        // 7. Tap top-left 关闭 to return to Home
        assert!(matches!(
            st.step(&present_box, false, &mut dev),
            OperationRoundResult::Retry {
                tap: Some((100, 42)),
                ..
            }
        ));

        // 8. On Home -> Success!
        assert!(matches!(
            st.step(&home, false, &mut dev),
            OperationRoundResult::Success {
                status: "claim_completed",
                ..
            }
        ));
    }
}
