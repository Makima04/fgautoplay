//! Background Scrcpy preview, automation, manual recording & offline replay workers.
//!
//! Zero-polling architecture:
//! - VideoToolbox decodes directly into IOSurface `CVPixelBuffer` (`420f`).
//! - `ScrcpyFrameStream::set_on_frame` coalesces notifications via an `AtomicBool` and wakes
//!   the GPUI foreground async loop over `async_channel::Sender<AppEvent>`.
//! - When idle or away from Dashboard, zero timers spin and CPU/GPU usage stays minimal.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_channel::Sender;
use fgo_detect::{Detect, SCREEN_PRIORITY};
use fgo_device::{
    AdbDevice, DeviceIo, HybridPolicy, ScrcpyDevice, ScrcpyFrameStream, VideoProfile,
};
use fgo_scene::{
    AutoRaiseConfig, AutoRaiseOp, AutoRaiseStage, CeBombConfig, CeBombOp, CeBombPhase,
    CeBombStage,
    CeTemplateBank, EnhanceDb, LiveRecorderEvent, LiveRecordingConfig, OcrRoiConfig,
    OperationRoundResult, PipelineConfig, PipelineRunner, QuestNavMode, RecordedBattleSession,
    RegressionMeta, RosterCache, RunRecordStore, SceneConfig, SceneRunner, SupportConfig,
    TickResult, TickTimings, export_regression_pack, ocr_image, ocr_screen::classify_ocr_boxes_for_mode,
    reconstruct_and_analyze_session, render_markdown_report, scan_owned_mystic_codes_with_cancel,
    scan_servant_dex, spawn_live_recorder, switch_account_in_game,
};

const MAX_LATEST_LOG_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct AutoRaiseLiveState {
    pub stage: AutoRaiseStage,
    pub active_servant_label: String,
    pub current_level: u8,
    pub current_skills: [u8; 3],
    pub pure_prisms_spent: u32,
    pub reports: Vec<String>,
    pub last_detail: String,
}

#[derive(Debug, Clone)]
pub struct CeBombLiveState {
    pub phase: CeBombPhase,
    pub stage: CeBombStage,
    pub current_level: u8,
    pub current_cap: u8,
    pub bombs_completed: u32,
    pub mini_bombs_batch: u32,
    pub mini_bombs_total: u32,
    pub minis_used: u32,
    pub incomplete_minis: u32,
    pub mini_bombs_per_merge: u32,
    pub rounds_done: u32,
    pub last_detail: String,
}

impl Default for CeBombLiveState {
    fn default() -> Self {
        Self {
            phase: CeBombPhase::MakeMiniBombs,
            stage: CeBombStage::Navigate,
            current_level: 1,
            current_cap: 50,
            bombs_completed: 0,
            mini_bombs_batch: 0,
            mini_bombs_total: 0,
            minis_used: 0,
            incomplete_minis: 0,
            mini_bombs_per_merge: 20,
            rounds_done: 0,
            last_detail: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberOrderLiveState {
    pub order_id: String,
    pub service_type: String,
    pub service_label: String,
    pub quest: String,
    pub phase: String,
    pub done: u32,
    pub runs: u32,
    pub battles_cleared: u32,
    pub story_progress: String,
}

impl Default for AutoRaiseLiveState {
    fn default() -> Self {
        Self {
            stage: AutoRaiseStage::LevelUp,
            active_servant_label: String::new(),
            current_level: 1,
            current_skills: [1, 1, 1],
            pure_prisms_spent: 0,
            reports: Vec::new(),
            last_detail: String::new(),
        }
    }
}

pub enum AppEvent {
    /// A new video frame was published into the attached `ScrcpyFrameStream`.
    FrameReady,
    #[cfg(target_os = "macos")]
    Visibility(bool),
    /// A cancelled preview's queued events cannot replace a newer connection.
    Preview {
        active: Arc<AtomicBool>,
        result: Result<(ScrcpyFrameStream, String), String>,
    },
    /// Active automation or recording worker attached a Scrcpy live stream.
    WorkerStream {
        stream: ScrcpyFrameStream,
        transport: String,
    },
    Transport(String),
    Tick(TickResult),
    AutoRaiseUpdate(AutoRaiseLiveState),
    CeBombUpdate(CeBombLiveState),
    /// Manual recording live counters update.
    RecorderProgress {
        taps: usize,
        keyframes: usize,
        touch_device: Option<String>,
    },
    /// Manual recording stopped (optionally with a saved session directory).
    RecorderStopped {
        session_dir: Option<PathBuf>,
        reason: String,
        taps: usize,
        keyframes: usize,
    },
    /// Offline replay analysis finished.
    ReplayAnalyzed(Result<(PathBuf, RecordedBattleSession, String), String>),
    /// In-game account switch finished and reached Terminal; switch local account bucket now.
    AccountSwitched(String),
    DispatchOverview {
        gen: u64,
        seq: u64,
        url: String,
        result: Result<crate::dispatch_client::Overview, crate::dispatch_client::DispatchError>,
    },
    DispatchIssued {
        gen: u64,
        result: Result<crate::dispatch_client::IssuedBatch, crate::dispatch_client::DispatchError>,
    },
    DispatchAccountSaved {
        gen: u64,
        result: Result<String, crate::dispatch_client::DispatchError>,
    },
    DispatchOrderReleased {
        gen: u64,
        result: Result<String, crate::dispatch_client::DispatchError>,
    },
    DispatchOrderRetried {
        gen: u64,
        result: Result<String, crate::dispatch_client::DispatchError>,
    },
    DispatchProcessLine {
        gen: u64,
        line: String,
    },
    DispatchAutoToken {
        gen: u64,
        mode: crate::dispatch_client::DispatchLaunchMode,
        token: String,
    },
    DispatchLiveReady {
        gen: u64,
    },
    DispatchProcessExited {
        gen: u64,
        mode: crate::dispatch_client::DispatchLaunchMode,
        code: Option<i32>,
    },
    SrvAdminLogin {
        gen: u64,
        result: Result<crate::server_client::AdminLoginResp, crate::server_client::ServerErr>,
    },
    SrvAdminOverview {
        gen: u64,
        result: Result<crate::server_client::SrvAdminOverview, crate::server_client::ServerErr>,
    },
    SrvAdminIssued {
        gen: u64,
        result: Result<crate::server_client::IssuedResp, crate::server_client::ServerErr>,
    },
    SrvAdminMemberDone {
        gen: u64,
        result: Result<Option<crate::server_client::MemberKeyResp>, crate::server_client::ServerErr>,
    },
    SrvAdminOpDone {
        gen: u64,
        label: &'static str,
        result: Result<String, crate::server_client::ServerErr>,
    },
    SrvMemberMe {
        gen: u64,
        result: Result<crate::server_client::MemberMeResp, crate::server_client::ServerErr>,
    },
    SrvMemberOrder {
        gen: u64,
        state: Option<MemberOrderLiveState>,
    },
    SrvWorkerLine {
        gen: u64,
        line: String,
    },
    SrvWorkerExited {
        gen: u64,
        code: Option<i32>,
    },
    Log(String),
    WorkerStopped(String),
}

/// Split event planes for the GPUI foreground loop:
/// - `data` is bounded and carries high-frequency updates that may be coalesced or dropped.
/// - `control` is unbounded and carries lifecycle events that must never be dropped.
#[derive(Clone)]
pub struct EventChannels {
    pub data: Sender<AppEvent>,
    pub control: Sender<AppEvent>,
}

pub struct IdlePreviewHandle {
    active: Arc<AtomicBool>,
    pub join: Option<thread::JoinHandle<()>>,
    pub tap_tx: mpsc::Sender<(i32, i32)>,
}

impl IdlePreviewHandle {
    pub fn pause(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    pub fn cancel_and_take_join(&mut self) -> Option<thread::JoinHandle<()>> {
        self.pause();
        self.join.take()
    }
}

pub(crate) fn open_rotating_log(root: &Path) -> (PathBuf, PathBuf, Option<fs::File>) {
    let log_dir = root.join("logs");
    let _ = fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("latest.log");
    if fs::metadata(&log_path).is_ok_and(|m| m.len() >= MAX_LATEST_LOG_BYTES) {
        let prev_path = log_dir.join("latest.prev.log");
        let _ = fs::rename(&log_path, &prev_path);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .ok();
    (log_dir, log_path, file)
}

fn emit_log(log_file: &mut Option<fs::File>, tx: &Sender<AppEvent>, msg: String) {
    if let Some(f) = log_file.as_mut() {
        let _ = writeln!(f, "{msg}");
    }
    let _ = tx.try_send(AppEvent::Log(msg));
}

fn state_label_cn(state: &str) -> &str {
    match state {
        "Init" => "初始化",
        "Navigating" => "地图导航",
        "Support" => "助战选择",
        "Formation" => "编队确认",
        "Story" => "剧情跳过",
        "Battle:Plan" => "战斗规划",
        "Battle:Skill" => "技能施放",
        "Battle:Cmd" => "选卡出牌",
        "Battle:Anim" => "战斗演出",
        "PostBattle" | "PostBattle:Result" => "战后结算",
        "PostBattle:Friend" => "好友申请",
        "PostBattle:Exit" => "战后收尾",
        other => other,
    }
}

pub(crate) fn screen_label_cn(screen: fgo_detect::Screen) -> &'static str {
    use fgo_detect::Screen;
    match screen {
        Screen::Network => "网络重连",
        Screen::ApEmpty => "体力不足",
        Screen::Dialog => "弹窗提示",
        Screen::Banner => "公告横幅",
        Screen::Story => "剧情界面",
        Screen::Movie => "过场动画",
        Screen::Loading => "加载中",
        Screen::BattleSkill => "技能阶段",
        Screen::BattleCommand => "选卡界面",
        Screen::BattleAnim => "战斗动画",
        Screen::Defeat => "战斗失败",
        Screen::Result => "结算界面",
        Screen::FriendRequest => "好友申请",
        Screen::Support => "助战列表",
        Screen::Formation => "队伍确认",
        Screen::ChaldeaGate => "迦勒底门",
        Screen::QuestDetail => "关卡详情",
        Screen::EmptySpot => "空地标",
        Screen::StoryMap => "主线地图",
        Screen::Home => "首页",
        Screen::Unknown => "未知画面",
    }
}

fn act_label_cn(act: &str) -> &str {
    match act {
        "wait" => "等待",
        "loading_wait" => "加载等待",
        "battle_anim" => "等待动画",
        "skill_idle" => "等待技能",
        "dismiss_dialog" => "关闭弹窗",
        "dismiss_banner" => "关闭横幅",
        "network_retry" => "网络重试",
        "skip_story" => "跳过剧情",
        "skip_movie" => "跳过动画",
        "pick_support" => "选择助战",
        "scroll_support" => "下滑助战",
        "refresh_support" => "刷新助战",
        "start_quest" => "出击",
        "enable_2x_speed" => "开启2倍速",
        "select_cards" => "选卡",
        "use_skill" => "放技能",
        "use_master_skill" => "御主技能",
        "result_next" => "结算下一步",
        "repeat_quest" => "再次出击",
        "friend_skip" => "跳过好友",
        "nav_quest" => "进入关卡",
        "scroll_map" => "滑动地图",
        "ap_apple" | "ap_recovery" => "体力回复",
        other => other,
    }
}

fn stop_reason_cn(reason: &str) -> String {
    match reason {
        "chaldea_gate_done" => "迦勒底之门清本完成".to_string(),
        "farm_runs_completed" => "指定周回完成".to_string(),
        "grand_duel_all_cleared" => "冠位钻研战 I~VII 已全部通关".to_string(),
        "ap_limit" => "补体力已达设定上限".into(),
        "ap_unverified" => "无法确认体力回复，请检查库存和 AP".into(),
        "invalid_script" => "固定轴格式不正确".into(),
        "grand_duel_unverified" => "未能核实钻研战 VII 进度".into(),
        "grand_duel_blocked" => "冠位戴冠战存在未解锁关卡但无可打目标".to_string(),
        "unknown_limit" => "未知画面超限".to_string(),
        "dialog_stuck" => "弹窗点击无响应（已自动停机）".to_string(),
        "farm_notice_blocked" => "选关后重复出现提示，请检查游戏弹窗".into(),
        "farm_target_changed" => "无法核对原周回关卡，已暂停选关".into(),
        "farm_selection_stuck" => "选关后未能返回稳定列表，请检查游戏画面".into(),
        "friend_request_stuck" => "好友申请界面卡住".to_string(),
        _ if reason.starts_with("ap_select_retry_limit") => {
            format!("体力苹果弹窗重试超限 ({reason})")
        }
        _ if reason.starts_with("device_error:") => {
            format!("设备通信异常 ({})", &reason["device_error:".len()..])
        }
        _ => reason.to_string(),
    }
}

pub(crate) fn should_suppress_wait_tick(tick: &TickResult) -> bool {
    tick.stop.is_none()
        && tick.streak > 1
        && matches!(tick.act.as_str(), "wait" | "loading_wait")
}

pub(crate) fn format_cst_clock_ms() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs().saturating_add(8 * 3600);
    let rem = total_secs % 86_400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let ms = dur.subsec_millis();
    format!("{hh:02}:{mm:02}:{ss:02}.{ms:03}")
}

fn format_timings_suffix(t: TickTimings, elapsed_ms: f64) -> String {
    if elapsed_ms < 100.0 && t.accounted_ms() < 50.0 {
        return String::new();
    }
    format!(
        " | t(cap={:.0} ocr={:.0} tap={:.0} slp={:.0} log={:.0})",
        t.capture_ms, t.ocr_ms, t.tap_ms, t.sleep_ms, t.logic_ms
    )
}

pub(crate) fn format_tick_log_cn(tick: &TickResult) -> String {
    let ts = format_cst_clock_ms();
    let tap_part = tick
        .tap
        .map(|(x, y)| format!(" 点击=({x},{y})"))
        .unwrap_or_default();
    let stop_part = tick
        .stop
        .as_deref()
        .map(|r| format!(" 停止={}", stop_reason_cn(r)))
        .unwrap_or_default();
    let detail_part = if tick.detail.is_empty() {
        String::new()
    } else {
        format!(" | {}", tick.detail)
    };
    let timings_part = format_timings_suffix(tick.timings, tick.elapsed_ms);
    format!(
        "{ts} [T{:03}] [{}] {:<6} 动作={}{} 回合={} 耗时={:.0}ms{}{}{}",
        tick.n,
        state_label_cn(&tick.state),
        screen_label_cn(tick.screen),
        act_label_cn(&tick.act),
        tap_part,
        tick.battle_turn,
        tick.elapsed_ms,
        stop_part,
        detail_part,
        timings_part
    )
}

/// Send a lifecycle event on the unbounded control plane. This never blocks, and only fails
/// when the UI receiver is gone (app shutting down), so dropping the error is safe.
fn send_control(tx: &Sender<AppEvent>, ev: AppEvent) {
    let _ = tx.try_send(ev);
}

fn connect_device_with_fallback(
    serial: &str,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    root: &Path,
    profile: VideoProfile,
    emit_live_stream: bool,
    events: &EventChannels,
    log_file: &mut Option<fs::File>,
) -> Option<Box<dyn DeviceIo>> {
    if use_scrcpy {
        let mut sc = ScrcpyDevice::for_profile(serial, Some(root), profile);
        sc.set_hybrid_policy(if use_hybrid_scrcpy {
            HybridPolicy::AutoLocalBlueStacks
        } else {
            HybridPolicy::Disabled
        });
        let ctrl_tx = events.control.clone();
        let data_tx = events.data.clone();
        sc.set_on_transport(move |label| {
            if label.contains("回退") {
                let _ = data_tx.try_send(AppEvent::Log(format!(
                    "[SCRCPY] 已自动回退原版连续采集: {label}"
                )));
            }
            send_control(&ctrl_tx, AppEvent::Transport(label));
        });
        match sc.connect() {
            Ok(()) => {
                if let Some(reason) = sc.hybrid_fallback_reason() {
                    emit_log(
                        log_file,
                        &events.data,
                        format!("[SCRCPY] 混合按需采集未启用 ({reason})，已回退原版连续采集"),
                    );
                }
                let label = sc.transport_label();
                if emit_live_stream {
                    send_control(
                        &events.control,
                        AppEvent::WorkerStream {
                            stream: sc.frame_stream(),
                            transport: label.clone(),
                        },
                    );
                } else {
                    send_control(&events.control, AppEvent::Transport(label.clone()));
                }
                emit_log(
                    log_file,
                    &events.data,
                    format!("[{label}] 高速视频流与控制通道已连接 ({serial})"),
                );
                return Some(Box::new(sc));
            }
            Err(e) => {
                emit_log(
                    log_file,
                    &events.data,
                    format!("[SCRCPY] 启动失败 ({e})，自动回退 ADB 模式"),
                );
                let mut adb = AdbDevice::new(serial, Some(root));
                if let Err(ae) = adb.connect() {
                    emit_log(
                        log_file,
                        &events.data,
                        format!("[ADB] 连接失败 ({serial}): {ae}"),
                    );
                    return None;
                }
                send_control(&events.control, AppEvent::Transport("ADB(回退)".into()));
                emit_log(log_file, &events.data, format!("[ADB] 已连接 {serial}"));
                return Some(Box::new(adb));
            }
        }
    }

    let mut adb = AdbDevice::new(serial, Some(root));
    if let Err(e) = adb.connect() {
        emit_log(
            log_file,
            &events.data,
            format!("[ADB] 连接失败 ({serial}): {e}"),
        );
        return None;
    }
    send_control(&events.control, AppEvent::Transport("ADB".into()));
    emit_log(log_file, &events.data, format!("[ADB] 已连接 {serial}"));
    Some(Box::new(adb))
}

/// Spawn the background idle Scrcpy live preview thread (with tap passthrough).
pub fn spawn_idle_preview(
    previous: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    root: PathBuf,
    events: EventChannels,
) -> IdlePreviewHandle {
    let cancel = Arc::new(AtomicBool::new(true));
    let cancel_bg = Arc::clone(&cancel);
    let (tap_tx, tap_rx) = mpsc::channel::<(i32, i32)>();
    let join = thread::spawn(move || {
        // The old device removes the shared ADB port forward in Drop.
        if let Some(previous) = previous {
            let _ = previous.join();
        }
        if !cancel_bg.load(Ordering::SeqCst) {
            return;
        }
        let report = |result| {
            send_control(&events.control, AppEvent::Preview {
                active: Arc::clone(&cancel_bg),
                result,
            });
        };
        if !use_scrcpy {
            report(Err("已关闭 Scrcpy，实时预览仅在 Scrcpy 模式下启用".into()));
            return;
        }
        let mut sc = ScrcpyDevice::for_idle_preview(&serial, Some(&root));
        if let Err(err) = sc.connect() {
            report(Err(err.to_string()));
            return;
        }
        let stream = sc.frame_stream();
        report(Ok((stream.clone(), sc.transport_label())));
        while cancel_bg.load(Ordering::SeqCst) && stream.is_running() {
            match tap_rx.recv_timeout(Duration::from_millis(100)) {
                Ok((lx, ly)) if cancel_bg.load(Ordering::SeqCst) => {
                    let _ = sc.tap(lx, ly);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => break,
            }
        }
        if cancel_bg.load(Ordering::SeqCst) {
            report(Err("预览流已断开，点击重连".into()));
        }
    });

    IdlePreviewHandle {
        active: cancel,
        join: Some(join),
        tap_tx,
    }
}

/// Spawn the main automation worker (MainStory / ChaldeaGate / FreeFarm / Pipeline / single-shot).
#[allow(clippy::too_many_arguments)]
pub fn spawn_scene_worker(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    root: PathBuf,
    assets: PathBuf,
    mut scene_cfg: SceneConfig,
    live_farm_runs: Option<Arc<AtomicU32>>,
    mut support_cfg: SupportConfig,
    ocr_rois: OcrRoiConfig,
    single_shot: bool,
    pipeline_cfg: Option<PipelineConfig>,
    events: EventChannels,
) -> Arc<AtomicBool> {
    if single_shot {
        scene_cfg.dry_run = true;
    }
    let farm_support_log = if scene_cfg.nav_mode == QuestNavMode::FreeFarm {
        scene_cfg.repeat_quest = true;
        if !scene_cfg.farm_support_servant.trim().is_empty() {
            support_cfg = support_cfg.with_farm_override(&scene_cfg.farm_support_servant);
            Some(format!(
                "[FARM] 目标关卡='{}' | 指定助战='{}' -> 匹配={:?} 职阶页签='{}'",
                if scene_cfg.farm_quest_keyword.trim().is_empty() {
                    "<上次执行>"
                } else {
                    scene_cfg.farm_quest_keyword.trim()
                },
                scene_cfg.farm_support_servant.trim(),
                support_cfg.servant_names,
                support_cfg.class_filter
            ))
        } else {
            None
        }
    } else if scene_cfg.nav_mode == QuestNavMode::GrandDuel {
        scene_cfg.repeat_quest = false;
        if !scene_cfg.farm_support_servant.trim().is_empty() {
            support_cfg = support_cfg.with_farm_override(&scene_cfg.farm_support_servant);
            Some(format!(
                "[GRAND_DUEL] 逐关解锁至 VII | 指定助战='{}' -> 匹配={:?}",
                scene_cfg.farm_support_servant.trim(),
                support_cfg.servant_names,
            ))
        } else {
            Some("[GRAND_DUEL] 逐关解锁并首通冠位钻研战 I~VII，完成后自动停机".to_string())
        }
    } else {
        None
    };

    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (log_dir, log_path, mut log_file) = open_rotating_log(&root);
        if let Some(f) = &mut log_file {
            let _ = writeln!(
                f,
                "\n=== NEW GPUI RUN (serial={serial}, scrcpy={use_scrcpy}, dry_run={}, mode={:?}) ===",
                scene_cfg.dry_run, scene_cfg.nav_mode
            );
        }
        if let Some(msg) = farm_support_log {
            emit_log(&mut log_file, &events.data, msg);
        }
        emit_log(
            &mut log_file,
            &events.data,
            format!("[LOG] 诊断日志写入 {}", log_path.display()),
        );

        let detect = Detect::from_dir(&assets);
        emit_log(
            &mut log_file,
            &events.data,
            format!("[DETECT] 已加载模板 {} 个", detect.template_count()),
        );

        let Some(mut device) = connect_device_with_fallback(
            &serial,
            use_scrcpy,
            use_hybrid_scrcpy,
            &root,
            VideoProfile::Battle,
            !single_shot,
            &events,
            &mut log_file,
        ) else {
            running_bg.store(false, Ordering::SeqCst);
            send_control(&events.control, AppEvent::WorkerStopped("连接失败".into()));
            return;
        };

        let mut runner = SceneRunner::new(detect, scene_cfg.clone(), support_cfg)
            .with_live_farm_runs(live_farm_runs)
            .with_ocr_rois(ocr_rois)
            .with_quest_intel_path(root.join("config").join("quests.json"))
            .with_roster_path(root.join("config").join("roster.json"))
            .with_calibration_path(root.join("config").join("battle_calibration.json"))
            .with_ce_templates_dir(&assets.join("ce"))
            .with_static_quests_dir(&root.join("data").join("quests").join("main"))
            .with_static_quests_dir(&root.join("data").join("quests").join("grand"))
            .with_static_quests_dir(&root.join("data").join("quests").join("daily"))
            .with_story_progress(
                &root.join("data").join("quests").join("main"),
                root.join("config").join("story_progress.json"),
            );

        let active_account = runner.active_account().to_string();
        let records_path = root.join("config").join("run_records.json");
        let mut pipeline_runner = pipeline_cfg.map(|pcfg| {
            let store = RunRecordStore::load(&records_path);
            emit_log(
                &mut log_file,
                &events.data,
                format!(
                    "[PIPELINE] 启动一条龙任务队列 (账号={active_account}, 启用={}项)",
                    pcfg.enabled_count()
                ),
            );
            PipelineRunner::new(pcfg, active_account.clone(), store, Some(records_path))
        });

        let mut stop_reason = "手动停止".to_string();
        let mut recent_logs: VecDeque<String> = VecDeque::with_capacity(24);
        let mut suppressed_waits: u32 = 0;
        let mut suppressed_wait_ms: f64 = 0.0;
        let mut suppressed_sleep_ms: u64 = 0;

        while running_bg.load(Ordering::SeqCst) {
            let (tick, frame, pipe_done) = if let Some(pr) = pipeline_runner.as_mut() {
                pr.tick(&mut runner, device.as_mut())
            } else {
                let (t, f) = runner.tick(device.as_mut());
                (t, f, None)
            };
            let next_sleep_ms = runner.next_poll_interval_ms(&tick);

            if should_suppress_wait_tick(&tick) {
                suppressed_waits += 1;
                suppressed_wait_ms += tick.elapsed_ms;
                suppressed_sleep_ms = suppressed_sleep_ms.saturating_add(next_sleep_ms);
                if suppressed_waits % 15 == 0 {
                    emit_log(
                        &mut log_file,
                        &events.data,
                        format!(
                            "{} [等待中] 已连续等待 {} 帧 ({}, 耗时={:.0}ms, 累计处理={:.1}s/休眠={:.1}s)",
                            format_cst_clock_ms(),
                            suppressed_waits,
                            screen_label_cn(tick.screen),
                            tick.elapsed_ms,
                            suppressed_wait_ms / 1000.0,
                            suppressed_sleep_ms as f64 / 1000.0
                        ),
                    );
                }
            } else {
                if suppressed_waits > 0 {
                    let tot_s = (suppressed_wait_ms + suppressed_sleep_ms as f64) / 1000.0;
                    emit_log(
                        &mut log_file,
                        &events.data,
                        format!(
                            "{} [等待结束] 共略过 {} 帧重复等待 (处理={:.1}s, 休眠={:.1}s, 合计={:.1}s)",
                            format_cst_clock_ms(),
                            suppressed_waits,
                            suppressed_wait_ms / 1000.0,
                            suppressed_sleep_ms as f64 / 1000.0,
                            tot_s
                        ),
                    );
                    suppressed_waits = 0;
                    suppressed_wait_ms = 0.0;
                    suppressed_sleep_ms = 0;
                }
                let log_line = format_tick_log_cn(&tick);
                if recent_logs.len() >= 20 {
                    recent_logs.pop_front();
                }
                recent_logs.push_back(log_line.clone());
                emit_log(&mut log_file, &events.data, log_line);
            }

            let stopped = tick.stop.clone();
            if matches!(
                stopped.as_deref(),
                Some("unknown_limit" | "dialog_stuck" | "friend_request_stuck"
                    | "farm_notice_blocked" | "farm_target_changed" | "farm_selection_stuck")
            ) {
                if let Some(image) = frame {
                    if stopped.as_deref() == Some("unknown_limit") {
                        let dump = log_dir.join("last_unknown.png");
                        let _ = image.save(&dump);
                    }
                    let boxes = ocr_image(&image);
                    let hit = classify_ocr_boxes_for_mode(
                        &boxes,
                        SCREEN_PRIORITY,
                        scene_cfg.nav_mode,
                    );
                    let meta = RegressionMeta::from_live(
                        active_account.clone(),
                        tick.state.clone(),
                        tick.screen,
                        hit.as_ref(),
                        tick.act.clone(),
                        tick.detail.clone(),
                        stopped.clone(),
                        recent_logs.iter().cloned().collect(),
                    );
                    let pack_root = root.join("artifacts").join("regression");
                    if let Ok(dir) = export_regression_pack(&pack_root, &image, &boxes, &meta) {
                        emit_log(
                            &mut log_file,
                            &events.data,
                            format!("[DIAG] 已导出回归样本包: {}", dir.display()),
                        );
                    }
                }
            }

            let _ = events.data.try_send(AppEvent::Tick(tick));

            if let Some(summary) = pipe_done {
                emit_log(
                    &mut log_file,
                    &events.data,
                    format!("[PIPELINE] {}", summary.compact_report()),
                );
                stop_reason = if summary.failed_tasks.is_empty() {
                    "一条龙完成".into()
                } else {
                    summary.failed_tasks[0].1.clone()
                };
                break;
            }
            if single_shot {
                stop_reason = "单帧完成".into();
                break;
            }
            if let Some(reason) = stopped {
                stop_reason = stop_reason_cn(&reason);
                break;
            }
            thread::sleep(Duration::from_millis(next_sleep_ms));
        }

        running_bg.store(false, Ordering::SeqCst);
        send_control(&events.control, AppEvent::WorkerStopped(stop_reason));
    });

    running
}

/// Spawn the Auto-Raise background worker.
#[allow(clippy::too_many_arguments)]
pub fn spawn_auto_raise_worker(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    dry_run: bool,
    root: PathBuf,
    assets: PathBuf,
    cfg: AutoRaiseConfig,
    db: EnhanceDb,
    events: EventChannels,
) -> Arc<AtomicBool> {
    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (log_dir, _log_path, mut log_file) = open_rotating_log(&root);
        emit_log(
            &mut log_file,
            &events.data,
            format!(
                "[AUTO_RAISE] 启动自动养成 ({}): target_lv={}, skills={:?}, pure_prism={}",
                cfg.mode_label(),
                cfg.target_level,
                cfg.target_skills,
                cfg.auto_buy_pure_prism
            ),
        );

        let Some(mut device) = connect_device_with_fallback(
            &serial,
            use_scrcpy,
            use_hybrid_scrcpy,
            &root,
            VideoProfile::Utility,
            true,
            &events,
            &mut log_file,
        ) else {
            running_bg.store(false, Ordering::SeqCst);
            send_control(&events.control, AppEvent::WorkerStopped("连接失败".into()));
            return;
        };

        let dex_faces_dir = root.join("config").join("dex_faces");
        let mut op = AutoRaiseOp::new(cfg, db).with_face_dirs(Some(dex_faces_dir), Some(assets));
        let mut stop_reason = "手动停止".to_string();
        let mut step_n = 0u32;

        while running_bg.load(Ordering::SeqCst) {
            step_n += 1;
            let frame = match device.screenshot() {
                Ok(img) => img,
                Err(err) => {
                    let msg = format!("截屏失败: {err}");
                    emit_log(&mut log_file, &events.data, format!("[ERROR] {msg}"));
                    stop_reason = msg;
                    break;
                }
            };
            let boxes = if op.in_cooldown() {
                Vec::new()
            } else {
                ocr_image(&frame)
            };
            let res = op.step(&frame, &boxes, dry_run, device.as_mut());

            let (wait_ms, detail, finished_summary, completed) = match &res {
                OperationRoundResult::Success { detail, .. } => {
                    (0, detail.clone(), Some(detail.clone()), true)
                }
                OperationRoundResult::Retry { wait_ms, detail, .. } => {
                    (*wait_ms, detail.clone(), None, false)
                }
                OperationRoundResult::Wait { wait_ms, detail } => {
                    (*wait_ms, detail.clone(), None, false)
                }
                OperationRoundResult::Fail { reason } => {
                    (0, reason.clone(), Some(reason.clone()), false)
                }
            };

            let q_tag = if op.queue_len() > 0 {
                format!(
                    "({}/{}) {}",
                    (op.queue_index() + 1).min(op.queue_len()),
                    op.queue_len(),
                    op.active_servant_name()
                )
            } else {
                "当前从者".to_string()
            };
            emit_log(
                &mut log_file,
                &events.data,
                format!(
                    "[AR{:03}] [{}] {} Lv.{} S{}-{}-{} 白方块={} | {}",
                    step_n,
                    op.stage().label(),
                    q_tag,
                    op.current_level(),
                    op.current_skills()[0],
                    op.current_skills()[1],
                    op.current_skills()[2],
                    op.pure_prisms_spent(),
                    detail
                ),
            );
            let _ = events
                .data
                .try_send(AppEvent::AutoRaiseUpdate(AutoRaiseLiveState {
                    stage: op.stage(),
                    active_servant_label: q_tag,
                    current_level: op.current_level(),
                    current_skills: op.current_skills(),
                    pure_prisms_spent: op.pure_prisms_spent(),
                    reports: op.reports().iter().map(|r| r.compact_cn()).collect(),
                    last_detail: detail,
                }));

            if let Some(summary) = finished_summary {
                if !completed {
                    let dump = log_dir.join("last_auto_raise_fail.png");
                    if frame.save(&dump).is_ok() {
                        emit_log(
                            &mut log_file,
                            &events.data,
                            format!("[DIAG] 已保存自动养成停机现场截图: {}", dump.display()),
                        );
                    }
                }
                stop_reason = if completed {
                    "自动养成完成".to_string()
                } else {
                    summary
                };
                break;
            }
            thread::sleep(Duration::from_millis(wait_ms.max(250)));
        }

        running_bg.store(false, Ordering::SeqCst);
        send_control(&events.control, AppEvent::WorkerStopped(stop_reason));
    });

    running
}

/// Spawn the OCR-first in-game Bilibili cached-account switcher.
pub fn spawn_account_switch_worker(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    root: PathBuf,
    target_account: String,
    events: EventChannels,
) -> Arc<AtomicBool> {
    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (_log_dir, _log_path, mut log_file) = open_rotating_log(&root);
        emit_log(
            &mut log_file,
            &events.data,
            format!("[ACCOUNT] 开始在游戏内切换至历史账号 '{target_account}'..."),
        );

        let Some(mut device) = connect_device_with_fallback(
            &serial,
            use_scrcpy,
            use_hybrid_scrcpy,
            &root,
            VideoProfile::Utility,
            true,
            &events,
            &mut log_file,
        ) else {
            running_bg.store(false, Ordering::SeqCst);
            send_control(&events.control, AppEvent::WorkerStopped("连接失败".into()));
            return;
        };

        let stop_reason = match switch_account_in_game(
            device.as_mut(),
            &target_account,
            Some(running_bg.as_ref()),
            |msg| emit_log(&mut log_file, &events.data, msg),
        ) {
            Ok(res) => {
                send_control(
                    &events.control,
                    AppEvent::AccountSwitched(res.target_account.clone()),
                );
                format!("已切换至账号 {}", res.target_account)
            }
            Err(err) => {
                emit_log(
                    &mut log_file,
                    &events.data,
                    format!("[ERROR] [ACCOUNT] 切换失败: {err}"),
                );
                format!("账号切换未完成: {err}")
            }
        };

        running_bg.store(false, Ordering::SeqCst);
        send_control(&events.control, AppEvent::WorkerStopped(stop_reason));
    });

    running
}

/// Spawn the Servant Dex scanner worker (`扫描账户图鉴`), updating `config/roster.json`
/// and caching owned servant portraits under `config/dex_faces/`.
pub fn spawn_dex_scan_worker(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    root: PathBuf,
    account: String,
    events: EventChannels,
) -> Arc<AtomicBool> {
    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (_log_dir, _log_path, mut log_file) = open_rotating_log(&root);
        emit_log(
            &mut log_file,
            &events.data,
            format!("[DEX] 开始扫描账号 '{}' 的灵基一览/图鉴...", account),
        );

        let Some(mut device) = connect_device_with_fallback(
            &serial,
            use_scrcpy,
            use_hybrid_scrcpy,
            &root,
            VideoProfile::Utility,
            true,
            &events,
            &mut log_file,
        ) else {
            running_bg.store(false, Ordering::SeqCst);
            send_control(&events.control, AppEvent::WorkerStopped("连接失败".into()));
            return;
        };

        let roster_path = root.join("config").join("roster.json");
        let mut roster = RosterCache::load(&roster_path);
        let dex_faces_dir = root.join("config").join("dex_faces");

        let stop_reason = match scan_servant_dex(
            device.as_mut(),
            &mut roster,
            &account,
            Some(&dex_faces_dir),
            80,
            420,
            Some(running_bg.as_ref()),
            |msg| emit_log(&mut log_file, &events.data, msg),
        ) {
            Ok(res) => {
                if let Err(e) = roster.save(&roster_path) {
                    emit_log(
                        &mut log_file,
                        &events.data,
                        format!("[ERROR] 保存图鉴缓存失败: {e}"),
                    );
                    format!("保存图鉴缓存失败: {e}")
                } else {
                    emit_log(
                        &mut log_file,
                        &events.data,
                        format!(
                            "[DEX] 扫描完成: 共 {} 页, 已召唤 {} 名 (已发现 {}/{}), 新增/保存头像 {} 张 -> {}",
                            res.pages_scanned,
                            res.owned_ids.len(),
                            res.discovered,
                            res.total,
                            res.faces_saved,
                            roster_path.display()
                        ),
                    );
                    if !running_bg.load(Ordering::SeqCst) {
                        "图鉴扫描已取消".to_string()
                    } else {
                        format!("图鉴扫描完成 ({} 名)", res.owned_ids.len())
                    }
                }
            }
            Err(err) => {
                emit_log(
                    &mut log_file,
                    &events.data,
                    format!("[ERROR] [DEX] 扫描失败: {err}"),
                );
                format!("图鉴扫描失败: {err}")
            }
        };

        running_bg.store(false, Ordering::SeqCst);
        send_control(&events.control, AppEvent::WorkerStopped(stop_reason));
    });

    running
}

/// Spawn the Mystic Code scanner worker (`扫描御主礼装`), reading all owned Mystic Codes
/// from `队伍确认` or `御主装备` and saving them to `config/roster.json`.
pub fn spawn_mystic_code_scan_worker(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    root: PathBuf,
    account: String,
    events: EventChannels,
) -> Arc<AtomicBool> {
    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (_log_dir, _log_path, mut log_file) = open_rotating_log(&root);
        emit_log(
            &mut log_file,
            &events.data,
            format!("[MC_SCAN] 开始扫描账号 '{}' 的御主魔术礼装...", account),
        );

        let Some(mut device) = connect_device_with_fallback(
            &serial,
            use_scrcpy,
            use_hybrid_scrcpy,
            &root,
            VideoProfile::Utility,
            true,
            &events,
            &mut log_file,
        ) else {
            running_bg.store(false, Ordering::SeqCst);
            send_control(&events.control, AppEvent::WorkerStopped("连接失败".into()));
            return;
        };

        let roster_path = root.join("config").join("roster.json");
        let stop_reason = match scan_owned_mystic_codes_with_cancel(
            device.as_mut(),
            &account,
            &roster_path,
            Some(running_bg.as_ref()),
            |msg| emit_log(&mut log_file, &events.data, msg.to_string()),
        ) {
            Ok(res) => {
                if !running_bg.load(Ordering::SeqCst) {
                    format!("御主礼装扫描已取消 (已录入 {} 套)", res.owned.len())
                } else {
                    format!("御主礼装扫描完成 ({} 套)", res.owned.len())
                }
            }
            Err(err) => {
                emit_log(
                    &mut log_file,
                    &events.data,
                    format!("[ERROR] [MC_SCAN] 扫描失败: {err}"),
                );
                format!("御主礼装扫描失败: {err}")
            }
        };

        running_bg.store(false, Ordering::SeqCst);
        send_control(&events.control, AppEvent::WorkerStopped(stop_reason));
    });

    running
}

/// Spawn the automated CE Bomb (`自动搓丸子`) background worker.
#[allow(clippy::too_many_arguments)]
pub fn spawn_ce_bomb_worker(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    serial: String,
    use_scrcpy: bool,
    use_hybrid_scrcpy: bool,
    dry_run: bool,
    root: PathBuf,
    cfg: CeBombConfig,
    events: EventChannels,
) -> Arc<AtomicBool> {
    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (_log_dir, _log_path, mut log_file) = open_rotating_log(&root);
        emit_log(
            &mut log_file,
            &events.data,
            format!(
                "[CE_BOMB] 启动自动搓丸子: 策略={}, 狗粮={}, 目标大丸子={}颗, 每批小丸子={}颗",
                cfg.base_mode.label(),
                cfg.fodder_summary(),
                if cfg.max_bombs == 0 {
                    "无限".to_string()
                } else {
                    cfg.max_bombs.to_string()
                },
                cfg.mini_bombs_per_merge
            ),
        );

        let Some(mut device) = connect_device_with_fallback(
            &serial,
            use_scrcpy,
            use_hybrid_scrcpy,
            &root,
            VideoProfile::Utility,
            true,
            &events,
            &mut log_file,
        ) else {
            running_bg.store(false, Ordering::SeqCst);
            send_control(&events.control, AppEvent::WorkerStopped("连接失败".into()));
            return;
        };

        let mut op = CeBombOp::new(cfg);
        let mut stop_reason = "手动停止".to_string();
        let mut step_n = 0u32;

        while running_bg.load(Ordering::SeqCst) {
            step_n += 1;
            let frame = match device.screenshot() {
                Ok(img) => img,
                Err(err) => {
                    let msg = format!("截屏失败: {err}");
                    emit_log(&mut log_file, &events.data, format!("[ERROR] {msg}"));
                    stop_reason = msg;
                    break;
                }
            };
            let boxes = if op.in_cooldown() {
                Vec::new()
            } else {
                ocr_image(&frame)
            };
            let res = op.step(&frame, &boxes, dry_run, device.as_mut());

            let (wait_ms, detail, finished_summary) = match &res {
                OperationRoundResult::Success { detail, .. } => {
                    (0, detail.clone(), Some(detail.clone()))
                }
                OperationRoundResult::Retry { wait_ms, detail, .. } => {
                    (*wait_ms, detail.clone(), None)
                }
                OperationRoundResult::Wait { wait_ms, detail } => (*wait_ms, detail.clone(), None),
                OperationRoundResult::Fail { reason } => (0, reason.clone(), Some(reason.clone())),
            };

            emit_log(
                &mut log_file,
                &events.data,
                format!(
                    "[CE_BOMB] #{:03} [{} · {}] Lv.{}/{} 大丸子={} 小丸子={}/{} (累计{}) 轮次={} | {}",
                    step_n,
                    op.phase().label(),
                    op.stage().label(),
                    op.current_level(),
                    op.current_cap(),
                    op.bombs_completed(),
                    op.mini_bombs_batch(),
                    op.mini_bombs_per_merge(),
                    op.mini_bombs_total(),
                    op.rounds_done(),
                    detail
                ),
            );
            let _ = events
                .data
                .try_send(AppEvent::CeBombUpdate(CeBombLiveState {
                    phase: op.phase(),
                    stage: op.stage(),
                    current_level: op.current_level(),
                    current_cap: op.current_cap(),
                    bombs_completed: op.bombs_completed(),
                    mini_bombs_batch: op.mini_bombs_batch(),
                    mini_bombs_total: op.mini_bombs_total(),
                    minis_used: op.minis_used(),
                    incomplete_minis: op.incomplete_minis(),
                    mini_bombs_per_merge: op.mini_bombs_per_merge(),
                    rounds_done: op.rounds_done(),
                    last_detail: detail,
                }));

            if let Some(summary) = finished_summary {
                stop_reason = summary;
                break;
            }
            thread::sleep(Duration::from_millis(wait_ms.max(250)));
        }

        running_bg.store(false, Ordering::SeqCst);
        send_control(&events.control, AppEvent::WorkerStopped(stop_reason));
    });

    running
}

/// Spawn manual battle live recorder (`录制手打`) bridging `LiveRecorderEvent` -> `AppEvent`.
pub fn spawn_manual_recorder(
    prev_preview_join: Option<thread::JoinHandle<()>>,
    cfg: LiveRecordingConfig,
    events: EventChannels,
) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(true));
    let cancel_bg = Arc::clone(&cancel);

    thread::spawn(move || {
        if let Some(j) = prev_preview_join {
            let _ = j.join();
        }
        let (rec_flag, rec_rx) = spawn_live_recorder(cfg);
        let mut last_transport = "SCRCPY · 录制".to_string();
        let mut taps = 0usize;
        let mut keyframes = 0usize;

        // Forward cancel signal + events until recorder stops.
        loop {
            if !cancel_bg.load(Ordering::SeqCst) {
                rec_flag.store(false, Ordering::SeqCst);
            }
            match rec_rx.recv_timeout(Duration::from_millis(80)) {
                Ok(LiveRecorderEvent::Transport(t)) => {
                    last_transport = t.clone();
                    send_control(&events.control, AppEvent::Transport(t));
                }
                Ok(LiveRecorderEvent::LiveStream(stream)) => {
                    send_control(
                        &events.control,
                        AppEvent::WorkerStream {
                            stream,
                            transport: last_transport.clone(),
                        },
                    );
                }
                Ok(LiveRecorderEvent::TouchDevice(desc)) => {
                    let _ = events.data.try_send(AppEvent::RecorderProgress {
                        taps,
                        keyframes,
                        touch_device: Some(desc),
                    });
                }
                Ok(LiveRecorderEvent::TapCaptured {
                    total_taps,
                    total_keyframes,
                    ..
                }) => {
                    taps = total_taps;
                    keyframes = total_keyframes;
                    let _ = events.data.try_send(AppEvent::RecorderProgress {
                        taps,
                        keyframes,
                        touch_device: None,
                    });
                }
                Ok(LiveRecorderEvent::KeyframeCaptured { total_keyframes, .. }) => {
                    keyframes = total_keyframes;
                    let _ = events.data.try_send(AppEvent::RecorderProgress {
                        taps,
                        keyframes,
                        touch_device: None,
                    });
                }
                Ok(LiveRecorderEvent::Log(msg)) => {
                    let _ = events.data.try_send(AppEvent::Log(msg));
                }
                Ok(LiveRecorderEvent::Stopped {
                    session_dir,
                    reason,
                    tap_count,
                    keyframe_count,
                }) => {
                    cancel_bg.store(false, Ordering::SeqCst);
                    send_control(
                        &events.control,
                        AppEvent::RecorderStopped {
                            session_dir,
                            reason,
                            taps: tap_count,
                            keyframes: keyframe_count,
                        },
                    );
                    break;
                }
                Ok(LiveRecorderEvent::RawFrame(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    cancel_bg.store(false, Ordering::SeqCst);
                    send_control(
                        &events.control,
                        AppEvent::RecorderStopped {
                            session_dir: None,
                            reason: "录制线程已结束".into(),
                            taps,
                            keyframes,
                        },
                    );
                    break;
                }
            }
        }
    });

    cancel
}

/// Spawn offline Human-vs-AI battle replay analysis in a background thread.
pub fn spawn_replay_analyzer(
    session_dir: PathBuf,
    assets: PathBuf,
    ocr_rois: OcrRoiConfig,
    roster: RosterCache,
    run_mcts: bool,
    events: EventChannels,
) {
    thread::spawn(move || {
        let detect = Detect::from_dir(&assets);
        let ce_bank = CeTemplateBank::load(&assets.join("ce"));
        let res = reconstruct_and_analyze_session(
            &session_dir,
            &detect,
            &ocr_rois,
            Some(&ce_bank),
            Some(&roster),
            run_mcts,
        )
        .map(|(session, md)| {
            let report = if md.is_empty() {
                render_markdown_report(&session)
            } else {
                md
            };
            (session_dir, session, report)
        })
        .map_err(|e| format!("{e}"));
        send_control(&events.control, AppEvent::ReplayAnalyzed(res));
    });
}

/// Export a diagnostic regression pack from the current live `ScrcpyFrameStream` (lazy CPU readback).
pub fn export_stream_regression_pack(
    root: &Path,
    stream: &ScrcpyFrameStream,
    last_tick: Option<&TickResult>,
    nav_mode: QuestNavMode,
    recent_logs: Vec<String>,
) -> Result<PathBuf, String> {
    let (_, frame) = stream
        .latest()
        .ok_or_else(|| "当前尚无已解码画面".to_string())?;
    let boxes = ocr_image(&frame);
    let hit = classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, nav_mode);
    let (state, screen, act, detail, stop) = match last_tick {
        Some(t) => (
            t.state.clone(),
            t.screen,
            t.act.clone(),
            t.detail.clone(),
            t.stop.clone(),
        ),
        None => (
            "ManualExport".to_string(),
            hit.as_ref()
                .map(|h| h.screen)
                .unwrap_or(fgo_detect::Screen::Unknown),
            "manual_export".to_string(),
            String::new(),
            None,
        ),
    };
    let meta = RegressionMeta::from_live(
        "default".to_string(),
        state,
        screen,
        hit.as_ref(),
        act,
        detail,
        stop,
        recent_logs,
    );
    let pack_root = root.join("artifacts").join("regression");
    export_regression_pack(&pack_root, &frame, &boxes, &meta).map_err(|e| format!("{e}"))
}

/// Open a local directory or file in macOS Finder.
pub fn open_in_finder(path: &Path) {
    let _ = fs::create_dir_all(path);
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
}

/// Format a transport label compactly for the narrow bottom-left device chip.
pub fn compact_transport_badge(transport: &str) -> String {
    let trimmed = transport.trim();
    if let Some(rest) = trimmed.strip_prefix("SCRCPY · ") {
        rest.to_string()
    } else if trimmed.starts_with("ADB") {
        "ADB".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Coalesce frame wakeups: notify once per pending window, and roll the flag back if the
/// bounded data channel is full so the next frame can retry instead of freezing forever.
fn notify_frame(tx: &Sender<AppEvent>, pending: &AtomicBool) {
    if !pending.swap(true, Ordering::AcqRel) {
        if tx.try_send(AppEvent::FrameReady).is_err() {
            pending.store(false, Ordering::Release);
        }
    }
}

/// Helper to attach an event-driven coalesced frame wakeup callback onto `ScrcpyFrameStream`.
pub fn bind_frame_wakeup(
    stream: &ScrcpyFrameStream,
    events: EventChannels,
    frame_pending: Arc<AtomicBool>,
    preview_visible: Arc<AtomicBool>,
) {
    stream.set_on_frame(move || {
        if !preview_visible.load(Ordering::Relaxed) {
            return;
        }
        notify_frame(&events.data, &frame_pending);
    });
}

/// Track live preview FPS over a 500ms sliding window.
pub struct FpsMeter {
    frames: u32,
    window_start: Instant,
    pub fps: f32,
}

impl Default for FpsMeter {
    fn default() -> Self {
        Self {
            frames: 0,
            window_start: Instant::now(),
            fps: 0.0,
        }
    }
}

impl FpsMeter {
    pub fn tick(&mut self) {
        self.frames += 1;
        let elapsed = self.window_start.elapsed().as_secs_f32();
        if elapsed >= 0.5 {
            self.fps = self.frames as f32 / elapsed;
            self.frames = 0;
            self.window_start = Instant::now();
        }
    }

    pub fn reset(&mut self) {
        self.frames = 0;
        self.window_start = Instant::now();
        self.fps = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_channel::{bounded, unbounded};

    #[test]
    fn adb_only_preview_does_not_connect_and_pause_invalidates_queued_events() {
        let (control, rx) = unbounded();
        let events = EventChannels { data: bounded(1).0, control };
        let mut idle = spawn_idle_preview(None, String::new(), false, PathBuf::new(), events);
        idle.join.take().unwrap().join().unwrap();
        idle.pause();
        let AppEvent::Preview { active, result: Err(msg) } = rx.try_recv().unwrap() else {
            panic!("expected disabled preview");
        };
        assert!(msg.contains("已关闭 Scrcpy"));
        assert!(!active.load(Ordering::SeqCst));
    }

    #[test]
    fn paused_preview_waiting_for_previous_teardown_never_starts() {
        let (control, rx) = unbounded();
        let events = EventChannels { data: bounded(1).0, control };
        let (tx, wait) = mpsc::channel();
        let old = thread::spawn(move || wait.recv().unwrap());
        let mut idle = spawn_idle_preview(Some(old), String::new(), false, PathBuf::new(), events);
        let join = idle.cancel_and_take_join().unwrap();
        tx.send(()).unwrap();
        join.join().unwrap();
        assert!(rx.is_empty());
    }

    #[test]
    fn notify_frame_rolls_back_pending_when_data_channel_full() {
        let (data_tx, data_rx) = bounded(1);
        assert!(data_tx.try_send(AppEvent::Log("fill".into())).is_ok());
        let pending = AtomicBool::new(false);

        notify_frame(&data_tx, &pending);
        assert!(
            !pending.load(Ordering::Acquire),
            "pending must roll back when the bounded data channel is full"
        );

        let _ = data_rx.try_recv();
        notify_frame(&data_tx, &pending);
        assert!(pending.load(Ordering::Acquire));
        assert!(matches!(
            data_rx.try_recv().expect("FrameReady"),
            AppEvent::FrameReady
        ));
    }

    #[test]
    fn notify_frame_coalesces_burst_into_single_event() {
        let (data_tx, data_rx) = bounded(8);
        let pending = AtomicBool::new(false);
        for _ in 0..10 {
            notify_frame(&data_tx, &pending);
        }
        assert!(matches!(
            data_rx.try_recv().expect("first FrameReady"),
            AppEvent::FrameReady
        ));
        assert!(
            data_rx.try_recv().is_err(),
            "burst must coalesce to one wakeup until the UI consumes it"
        );

        // Simulate the UI FrameReady handler clearing the flag before the next frame.
        pending.store(false, Ordering::Release);
        notify_frame(&data_tx, &pending);
        assert!(matches!(
            data_rx.try_recv().expect("FrameReady after consume"),
            AppEvent::FrameReady
        ));
    }

    #[test]
    fn control_event_is_delivered_while_data_channel_is_full() {
        let (data_tx, _data_rx) = bounded(1);
        assert!(data_tx.try_send(AppEvent::Log("fill".into())).is_ok());

        let (control_tx, control_rx) = unbounded();
        send_control(&control_tx, AppEvent::WorkerStopped("done".into()));
        assert!(matches!(
            control_rx.try_recv().expect("control event"),
            AppEvent::WorkerStopped(_)
        ));
    }

    #[test]
    fn chinese_tick_logging_and_wait_suppression_work() {
        let wait_tick = TickResult {
            n: 10,
            state: "Init".to_string(),
            screen: fgo_detect::Screen::Loading,
            streak: 3,
            act: "loading_wait".to_string(),
            tap: None,
            score: None,
            elapsed_ms: 42.0,
            timings: TickTimings::default(),
            stop: None,
            battle_turn: 0,
            quests_completed: 0,
            battle_hud: None,
            plan_summary: None,
            story_progress: String::new(),
            detail: String::new(),
            auto_filled_support: None,
        };
        assert!(should_suppress_wait_tick(&wait_tick));

        let active_tick = TickResult {
            n: 11,
            state: "Battle:Plan".to_string(),
            screen: fgo_detect::Screen::BattleSkill,
            streak: 1,
            act: "use_skill".to_string(),
            tap: Some((100, 200)),
            score: None,
            elapsed_ms: 55.0,
            timings: TickTimings::default(),
            stop: None,
            battle_turn: 1,
            quests_completed: 0,
            battle_hud: None,
            plan_summary: None,
            story_progress: String::new(),
            detail: "礼装切换=极地用迦勒底制服".to_string(),
            auto_filled_support: None,
        };
        assert!(!should_suppress_wait_tick(&active_tick));
        let line = format_tick_log_cn(&active_tick);
        assert!(line.contains("[战斗规划]"));
        assert!(line.contains("技能阶段"));
        assert!(line.contains("动作=放技能 点击=(100,200)"));
        assert!(line.contains("礼装切换=极地用迦勒底制服"));
        // Verify CST HH:MM:SS.mmm timestamp prefix is present.
        assert!(
            line.len() > 13 && line.as_bytes()[2] == b':' && line.as_bytes()[5] == b':' && line.as_bytes()[8] == b'.',
            "expected HH:MM:SS.mmm prefix, got: {line}"
        );
        let timed_line = format_timings_suffix(
            TickTimings {
                capture_ms: 12.0,
                ocr_ms: 85.0,
                tap_ms: 40.0,
                sleep_ms: 120.0,
                logic_ms: 3.0,
            },
            260.0,
        );
        assert!(timed_line.contains("t(cap=12 ocr=85 tap=40 slp=120 log=3)"));
    }
}
