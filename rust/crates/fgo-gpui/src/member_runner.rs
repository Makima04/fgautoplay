//! Built-in member runner thread inside `fgo-gpui` (replaces standalone `fgo-worker`).
//!
//! Shares an `AtomicBool` with `FgoGpuiApp`'s local automation so the emulator can never be
//! driven by both local manual tasks and remote member orders at the same time.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_channel::Sender;
use fgo_detect::{Detect, Screen, SCREEN_PRIORITY};
use fgo_device::{
    is_package_focused, launch_package, list_online_adb_serials, resolve_adb_binary, AdbDevice,
    DeviceError, DeviceIo, FGO_CN_PACKAGE,
};
use fgo_scene::{
    account_switch::is_home_screen,
    ephemeral_login::{login_with_ephemeral_credentials, LoginEvent},
    is_credential_or_captcha_screen, is_login_history_modal,
    loop_runner::{find_chaldea_gate_in_home_ocr, home_scroll_prefers_up_for_chaldea_gate},
    ocr_image_logical,
    ocr_screen::{classify_ocr_boxes_for_mode, find_farm_quest_card_in_ocr, verified_farm_card},
    ApplePolicy, OcrBox, QuestNavMode, SceneConfig, SceneRunner, ScrollDecision, ScrollDir,
    ScrollListConfig, ScrollListOp, SupportConfig,
};
use image::RgbImage;

use crate::server_client::{
    sanitize_reason, MemberJob, MemberLoginEvent, MemberMeResp, ServerClient, ServerErr,
    UpdateState,
};
use crate::worker::{AppEvent, MemberOrderLiveState};

#[derive(Debug, Clone)]
pub struct MemberRunnerConfig {
    pub server_url: String,
    pub member_token: String,
    pub serial: String,
    pub route: Vec<String>,
    pub quest: String,
    pub max_ap: Option<u32>,
}

pub struct MemberRunnerHandle {
    running: Arc<AtomicBool>,
    pub busy: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleNotice {
    None,
    WaitingQueue,
    LeaseBusy(i64, i64, i32),
    BlockedReview(i64, i64, i32),
    LocalBusy,
}

fn classify_idle_notice(me: &MemberMeResp) -> IdleNotice {
    let used = me.active_running + me.blocking_review;
    let max_c = i64::from(me.max_concurrency);
    if me.blocking_review > 0 && used >= max_c {
        IdleNotice::BlockedReview(me.blocking_review, used, me.max_concurrency)
    } else if me.active_running > 0 && used >= max_c {
        IdleNotice::LeaseBusy(me.active_running, used, me.max_concurrency)
    } else {
        IdleNotice::WaitingQueue
    }
}

impl MemberRunnerHandle {
    pub fn start(
        gen: u64,
        root: PathBuf,
        cfg: MemberRunnerConfig,
        local_busy: Arc<AtomicBool>,
        tx: Sender<AppEvent>,
    ) -> Result<Self, String> {
        let client = ServerClient::new(&cfg.server_url).map_err(|e| e.msg())?;
        if cfg.member_token.len() < 32 {
            return Err("成员密钥格式无效（需管理员发放的完整密钥）。".into());
        }

        let running = Arc::new(AtomicBool::new(true));
        let busy = Arc::new(AtomicBool::new(false));
        let r_flag = Arc::clone(&running);
        let b_flag = Arc::clone(&busy);

        let emit = {
            let tx = tx.clone();
            move |line: String| {
                let _ = tx.try_send(AppEvent::SrvWorkerLine { gen, line });
            }
        };

        let join = thread::spawn(move || {
            let hb_client = client.clone();
            let hb_tok = cfg.member_token.clone();
            let hb_run = Arc::clone(&r_flag);
            let hb_busy = Arc::clone(&b_flag);
            let hb_local = Arc::clone(&local_busy);
            let hb_join = thread::spawn(move || {
                while hb_run.load(Ordering::Relaxed) {
                    let is_busy =
                        hb_busy.load(Ordering::Relaxed) || hb_local.load(Ordering::Relaxed);
                    let b = u32::from(is_busy);
                    let _ = hb_client.member_heartbeat(&hb_tok, 1 - b, b, false);
                    for _ in 0..20 {
                        if !hb_run.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(500));
                    }
                }
            });

            let instance_label = login_device(&cfg.serial);
            emit(format!(
                "[已上线接单] → {}（设备: {instance_label}）",
                cfg.server_url
            ));

            let mut pending_recover = true;
            let mut notice = IdleNotice::None;
            while r_flag.load(Ordering::Relaxed) {
                if pending_recover {
                    let b = u32::from(local_busy.load(Ordering::Relaxed));
                    match client.member_heartbeat(&cfg.member_token, 1 - b, b, true) {
                        Ok(recovered) => {
                            pending_recover = false;
                            if recovered > 0 {
                                emit(format!(
                                    "[自动恢复] 已将 {recovered} 笔可恢复的待核查订单重新放回队列续跑。"
                                ));
                            }
                        }
                        Err(e) if e.is_unauth() => {
                            emit(format!("[等待服务端] {}", e.msg()));
                            break;
                        }
                        Err(e) if !e.is_transient() => {
                            // Older fgo-server without `recover_review` support; continue normally.
                            pending_recover = false;
                        }
                        Err(_) => {
                            // Transient network/server restart error; retry on next poll.
                        }
                    }
                }
                if local_busy.load(Ordering::Relaxed) {
                    if notice != IdleNotice::LocalBusy {
                        emit("[暂停] 桌面端正在运行本地自动化，等待释放模拟器…".into());
                        notice = IdleNotice::LocalBusy;
                    }
                    thread::sleep(Duration::from_secs(2));
                    continue;
                }
                let job = match client.member_claim(&cfg.member_token, Some(instance_label), 1, 0) {
                    Ok(Some(j)) => j,
                    Ok(None) => {
                        let next_notice = match client.member_me(&cfg.member_token) {
                            Ok(me) => classify_idle_notice(&me),
                            Err(_) => IdleNotice::WaitingQueue,
                        };
                        if next_notice != notice {
                            match next_notice {
                                IdleNotice::BlockedReview(rev, used, max_c) => emit(format!(
                                    "[阻塞] 名下有 {rev} 笔待核查订单占满并发（{used}/{max_c}），请在管理员后台核查并关闭后继续接单。"
                                )),
                                IdleNotice::LeaseBusy(run, used, max_c) => emit(format!(
                                    "[等待租约] 名下有 {run} 笔执行中订单占满并发（{used}/{max_c}），若刚重启客户端，旧租约到期后（最长 90 秒）将自动回收续跑。"
                                )),
                                IdleNotice::WaitingQueue => {
                                    emit("[等待队列] 在线空闲，正在等待新订单…".into());
                                }
                                _ => {}
                            }
                            notice = next_notice;
                        }
                        thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                    Err(e) => {
                        emit(format!("[等待服务端] {}", e.msg()));
                        notice = IdleNotice::None;
                        if e.is_unauth() {
                            break;
                        }
                        thread::sleep(Duration::from_secs(4));
                        continue;
                    }
                };
                notice = IdleNotice::None;
                b_flag.store(true, Ordering::SeqCst);
                emit(format!(
                    "接单 {} [{}]（{}/{}）",
                    job.id,
                    job.service_label.as_deref().unwrap_or("委托"),
                    job.done,
                    job.runs
                ));
                let now = Instant::now();
                let mut prog = Progress {
                    client: client.clone(),
                    token: cfg.member_token.clone(),
                    job,
                    done: 0,
                    ap_committed: false,
                    last: now,
                    last_hb_ok: now,
                };
                prog.done = prog.job.done;
                let res = run_order(&root, &cfg, &mut prog, &r_flag, gen, &tx, &emit);
                match res {
                    Ok(()) => {
                        emit(format!(
                            "完成订单 {}（{}/{}）",
                            prog.job.id, prog.done, prog.job.runs
                        ));
                    }
                    Err(err) => {
                        let reason = sanitize_reason(&err, None);
                        let stopped = !r_flag.load(Ordering::SeqCst);
                        let requeued = should_auto_requeue_error(stopped, &err)
                            && report_with_transient_retry(5, Duration::from_millis(1500), || {
                                prog.client.member_report(
                                    &prog.token,
                                    &prog.job.id,
                                    prog.job.lease,
                                    prog.done,
                                    UpdateState::Requeue,
                                    None,
                                    None,
                                    None,
                                    prog.job.run_date.as_deref(),
                                )
                            })
                            .is_ok();
                        if requeued {
                            emit(format!(
                                "订单 {} 安全中断，已自动回到队列续跑（{}/{}）：{reason}",
                                prog.job.id, prog.done, prog.job.runs
                            ));
                        } else {
                            let _ =
                                report_with_transient_retry(3, Duration::from_millis(1500), || {
                                    prog.client.member_report(
                                        &prog.token,
                                        &prog.job.id,
                                        prog.job.lease,
                                        prog.done,
                                        UpdateState::Review,
                                        Some(&reason),
                                        None,
                                        None,
                                        prog.job.run_date.as_deref(),
                                    )
                                });
                            emit(format!("订单 {} 转待核查：{reason}", prog.job.id));
                        }
                    }
                }
                let _ = tx.try_send(AppEvent::SrvMemberOrder { gen, state: None });
                b_flag.store(false, Ordering::SeqCst);
            }

            r_flag.store(false, Ordering::Relaxed);
            let _ = hb_join.join();
            let _ = tx.try_send(AppEvent::SrvWorkerExited { gen, code: Some(0) });
        });

        Ok(Self {
            running,
            busy,
            join: Some(join),
        })
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

impl Drop for MemberRunnerHandle {
    fn drop(&mut self) {
        self.stop();
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

const HB_INTERVAL: Duration = Duration::from_secs(10);
const HB_TRANSIENT_GRACE: Duration = Duration::from_secs(35);

fn report_with_transient_retry(
    attempts: usize,
    delay: Duration,
    mut f: impl FnMut() -> Result<(), ServerErr>,
) -> Result<(), ServerErr> {
    let total = attempts.max(1);
    for i in 0..total {
        match f() {
            Ok(()) => return Ok(()),
            Err(e) if e.is_transient() && i + 1 < total => {
                thread::sleep(delay);
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn sleep_interruptible(dur: Duration, running: &AtomicBool) -> bool {
    let deadline = Instant::now() + dur;
    while Instant::now() < deadline {
        if !running.load(Ordering::Relaxed) {
            return false;
        }
        thread::sleep(
            Duration::from_millis(200).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    running.load(Ordering::Relaxed)
}

struct Progress {
    client: ServerClient,
    token: String,
    job: MemberJob,
    done: u32,
    ap_committed: bool,
    last: Instant,
    last_hb_ok: Instant,
}

impl Progress {
    fn mark_hb_ok(&mut self) {
        let now = Instant::now();
        self.last = now;
        self.last_hb_ok = now;
    }

    fn set_phase(&mut self, phase: &'static str) -> Result<(), String> {
        if self.ap_committed {
            return Ok(());
        }
        report_with_transient_retry(3, Duration::from_secs(1), || {
            self.client.member_report(
                &self.token,
                &self.job.id,
                self.job.lease,
                self.done,
                UpdateState::Running,
                None,
                Some(phase),
                None,
                self.job.run_date.as_deref(),
            )
        })
        .map_err(|e| e.msg())?;
        self.mark_hb_ok();
        Ok(())
    }

    fn commit_sortie(&mut self) -> Result<(), String> {
        report_with_transient_retry(3, Duration::from_secs(1), || {
            self.client.member_report(
                &self.token,
                &self.job.id,
                self.job.lease,
                self.done,
                UpdateState::Running,
                None,
                Some("sortie"),
                Some(true),
                self.job.run_date.as_deref(),
            )
        })
        .map_err(|e| e.msg())?;
        self.ap_committed = true;
        self.mark_hb_ok();
        Ok(())
    }

    fn heartbeat(&mut self, running: &AtomicBool) -> Result<(), String> {
        if self.last.elapsed() < HB_INTERVAL {
            return Ok(());
        }
        let backoffs = [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(3),
        ];
        let mut last_err: Option<ServerErr> = None;
        for step in 0..=backoffs.len() {
            match self.client.member_report(
                &self.token,
                &self.job.id,
                self.job.lease,
                self.done,
                UpdateState::Running,
                None,
                None,
                None,
                self.job.run_date.as_deref(),
            ) {
                Ok(()) => {
                    self.mark_hb_ok();
                    return Ok(());
                }
                Err(e) if !e.is_transient() => {
                    return Err(e.msg());
                }
                Err(e) => {
                    last_err = Some(e);
                    if let Some(&delay) = backoffs.get(step) {
                        if !sleep_interruptible(delay, running) {
                            return Err("Stopped by operator".into());
                        }
                    }
                }
            }
        }
        if self.last_hb_ok.elapsed() < HB_TRANSIENT_GRACE {
            // Keep running across brief server restarts and retry heartbeat again in ~2s.
            self.last = Instant::now() - Duration::from_secs(8);
            return Ok(());
        }
        Err(last_err
            .map(|e| e.msg())
            .unwrap_or_else(|| "Member lease lost".into()))
    }

    fn advance(&mut self, done: u32, running: &AtomicBool) -> Result<(), String> {
        if done == self.done {
            return self.heartbeat(running);
        }
        if done != self.done + 1 || done > self.job.runs {
            return Err("Unexpected clear counter".into());
        }
        self.done = done;
        self.ap_committed = false;
        report_with_transient_retry(4, Duration::from_secs(1), || {
            self.client.member_report(
                &self.token,
                &self.job.id,
                self.job.lease,
                self.done,
                UpdateState::Running,
                None,
                Some("navigate"),
                Some(false),
                self.job.run_date.as_deref(),
            )
        })
        .map_err(|e| e.msg())?;
        self.mark_hb_ok();
        Ok(())
    }
}

struct LiveDevice<'a> {
    adb: AdbDevice,
    progress: &'a mut Progress,
    running: &'a AtomicBool,
    stopped: bool,
    stop_reason: Option<String>,
}

impl LiveDevice<'_> {
    fn check(&mut self) -> Result<(), DeviceError> {
        if !self.running.load(Ordering::Relaxed) {
            self.stopped = true;
            let msg = "Stopped by operator".to_string();
            self.stop_reason = Some(msg.clone());
            return Err(DeviceError::Connection(msg));
        }
        if let Some(reason) = &self.stop_reason {
            return Err(DeviceError::Connection(reason.clone()));
        }
        if self.stopped {
            return Err(DeviceError::Connection("Member lease lost".into()));
        }
        if let Err(err) = self.progress.heartbeat(self.running) {
            self.stopped = true;
            self.stop_reason = Some(err.clone());
            return Err(DeviceError::Connection(err));
        }
        Ok(())
    }
}

impl DeviceIo for LiveDevice<'_> {
    fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
        self.check()?;
        self.adb.screenshot()
    }
    fn tap(&mut self, x: i32, y: i32) -> Result<(), DeviceError> {
        self.check()?;
        self.adb.tap(x, y)
    }
    fn swipe(&mut self, x: i32, y: i32, x1: i32, y1: i32, ms: u32) -> Result<(), DeviceError> {
        self.check()?;
        self.adb.swipe(x, y, x1, y1, ms)
    }
    fn before_sortie(&mut self, _kind: &str) -> Result<(), DeviceError> {
        if self.stopped || self.progress.commit_sortie().is_err() {
            self.stopped = true;
            let msg = "Failed to persist sortie checkpoint".to_string();
            self.stop_reason = Some(msg.clone());
            return Err(DeviceError::Connection(msg));
        }
        Ok(())
    }
    fn input_text_ascii(&mut self, text: &str) -> Result<(), DeviceError> {
        self.check()?;
        // A notification or a second app may have taken focus since the form OCR.
        let focus = Command::new(self.adb.adb_binary())
            .args([
                "-s",
                self.adb.serial(),
                "shell",
                "dumpsys",
                "window",
                "displays",
            ])
            .output()?;
        if !focus.status.success()
            || !is_package_focused(&String::from_utf8_lossy(&focus.stdout), FGO_CN_PACKAGE)
        {
            return Err(DeviceError::Command("FGO lost input focus".into()));
        }
        self.adb.input_text_ascii(text)
    }
    fn restart_app(&mut self, package: &str) -> Result<(), DeviceError> {
        self.check()?;
        self.adb.restart_app(package)
    }
    fn reconnect(&mut self) -> Result<(), DeviceError> {
        self.check()?;
        self.adb.reconnect()
    }
}

/// Returns true for unfinished orders that should automatically return to the queue and resume
/// from recorded `done / runs` progress (bounded server-side by `auto_requeue_count < 3`).
/// Only true hard errors requiring human intervention go straight to `review`.
fn should_auto_requeue_error(stopped: bool, err: &str) -> bool {
    if stopped || err.contains("Stopped by operator") {
        return true;
    }
    let lower = err.to_ascii_lowercase();
    !(lower.contains("bilibili_login_rejected")
        || lower.contains("ap_empty")
        || lower.contains("captcha")
        || lower.contains("sms_code_wait_timeout")
        || lower.contains("login verification needed")
        || lower.contains("phase2_pending")
        || lower.contains("unsupported service_type")
        || lower.contains("grand_duel_vii_cleared_before_target_runs")
        || lower.contains("battle_restart_limit_exceeded")
        || lower.contains("interrupted_battle_prompt")
        || lower.contains("account_switch_banner_not_seen")
        || lower.contains("active_battle_cannot_switch_login")
        || err.contains("安全验证")
        || err.contains("缺少订单登录凭据"))
}

/// Maps `SceneRunner`'s battle clear counter onto server order progress.
/// `MainStory` orders use `runs = 1` to represent the entire story push (not a single battle),
/// so individual story battle clears must not prematurely mark `done = 1`.
fn order_done_for_tick(
    nav_mode: QuestNavMode,
    base_done: u32,
    quests_completed: u32,
    runs: u32,
) -> u32 {
    if nav_mode == QuestNavMode::MainStory {
        base_done
    } else {
        (base_done + quests_completed).min(runs)
    }
}

// Never redirect credentials to a different connected device.
fn login_device(configured: &str) -> &str {
    match configured.trim() {
        "" => "127.0.0.1:5555",
        serial => serial,
    }
}

fn run_order(
    root: &Path,
    cfg: &MemberRunnerConfig,
    progress: &mut Progress,
    running: &AtomicBool,
    gen: u64,
    tx: &Sender<AppEvent>,
    emit: &(impl Fn(String) + Send + Sync),
) -> Result<(), String> {
    if !(1..=999).contains(&progress.job.runs) || progress.done >= progress.job.runs {
        return Err("Invalid remaining run count".into());
    }
    let service_type = progress.job.service_type.as_deref().unwrap_or("free_quest");
    let nav_mode = match service_type {
        "main_story" => QuestNavMode::MainStory,
        "free_quest" => QuestNavMode::FreeFarm,
        "grand_duel" => QuestNavMode::GrandDuel,
        "main_and_free" => {
            return Err(
                "phase2_pending: main_and_free auto-chain is not yet implemented in fgo-scene"
                    .into(),
            );
        }
        "monthly_loop" => {
            return Err(
                "phase2_pending: monthly_loop daily login/present/mission claim loop is not yet implemented in fgo-scene"
                    .into(),
            );
        }
        other => return Err(format!("Unsupported service_type: {other}")),
    };
    let quest = progress
        .job
        .service_config
        .get("quest")
        .and_then(|v| v.as_str())
        .or(progress.job.quest.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(cfg.quest.trim())
        .to_string();
    let max_ap = if nav_mode == QuestNavMode::FreeFarm && quest == "打开宝物库之门 初级" {
        cfg.max_ap.or(Some(10))
    } else {
        cfg.max_ap
    };
    let mode = progress
        .job
        .login_mode
        .ok_or("缺少订单登录凭据，请核查订单绑定")?;
    let login_client = progress.client.clone();
    let login_token = progress.token.clone();
    let login_id = progress.job.id.clone();
    let login_lease = progress.job.lease;
    let assets = root.join("assets/cn");
    let base_done = progress.done;
    let remaining = progress.job.runs.saturating_sub(base_done);
    let scene = SceneConfig {
        nav_mode,
        repeat_quest: nav_mode == QuestNavMode::FreeFarm,
        farm_max_runs: if matches!(nav_mode, QuestNavMode::FreeFarm | QuestNavMode::GrandDuel) {
            remaining
        } else {
            0
        },
        farm_quest_keyword: if matches!(nav_mode, QuestNavMode::FreeFarm | QuestNavMode::GrandDuel)
        {
            quest.clone()
        } else {
            String::new()
        },
        apple_policy: ApplePolicy::Stop,
        refill_limit: Some(0),
        auto_switch_mystic_code: false,
        ..SceneConfig::default()
    };
    let initial_interval_ms = scene.interval_ms;
    let detect = Detect::from_dir(&assets);
    if detect.template_count() == 0 {
        return Err("Missing assets/cn".into());
    }
    let mut live_order = MemberOrderLiveState {
        order_id: progress.job.id.clone(),
        service_type: service_type.to_string(),
        service_label: progress
            .job
            .service_label
            .clone()
            .unwrap_or_else(|| nav_mode.label().to_string()),
        quest: quest.clone(),
        phase: "连接设备".to_string(),
        done: progress.done,
        runs: progress.job.runs,
        battles_cleared: 0,
        story_progress: String::new(),
    };
    let _ = tx.try_send(AppEvent::SrvMemberOrder {
        gen,
        state: Some(live_order.clone()),
    });
    let mut runner = SceneRunner::new(
        detect,
        scene,
        SupportConfig::load(&root.join("config/support.json")),
    )
    .with_ce_templates_dir(&assets.join("ce"))
    .with_static_quests_dir(&root.join("data/quests/main"))
    .with_static_quests_dir(&root.join("data/quests/grand"))
    .with_static_quests_dir(&root.join("data/quests/daily"));
    if nav_mode == QuestNavMode::MainStory {
        runner = runner.with_story_progress_in_memory(&root.join("data/quests/main"));
    }
    if nav_mode == QuestNavMode::FreeFarm {
        runner = runner.with_unattended_farm(max_ap);
    }
    let online = list_online_adb_serials(Some(root));
    let serial = login_device(&cfg.serial);
    emit(format!("[设备] 正在连接指定模拟器 {serial}…"));
    let mut device = LiveDevice {
        adb: AdbDevice::new(serial, Some(root)),
        progress,
        running,
        stopped: false,
        stop_reason: None,
    };
    let adb = resolve_adb_binary(Some(root));
    device.progress.set_phase("boot")?;
    live_order.phase = "启动游戏".to_string();
    let _ = tx.try_send(AppEvent::SrvMemberOrder {
        gen,
        state: Some(live_order.clone()),
    });
    if let Err(e) = device.adb.connect() {
        if !online.iter().any(|s| s == serial) {
            return Err(format!("未检测到在线 ADB 设备（{serial}）：{e}"));
        }
    }
    device.check().map_err(|e| e.to_string())?;
    emit("[启动] 正在拉起 FGO 客户端…".into());
    launch_package(&adb, serial, FGO_CN_PACKAGE).map_err(|e| e.to_string())?;
    device.progress.set_phase("login")?;
    live_order.phase = "一次性登录".to_string();
    let _ = tx.try_send(AppEvent::SrvMemberOrder {
        gen,
        state: Some(live_order.clone()),
    });
    {
        emit("[登录] 等待登录表单就绪后取用本次订单凭据…".into());
        let res = login_with_ephemeral_credentials(
            &mut device,
            mode,
            || {
                login_client
                    .member_login_input(&login_token, &login_id, login_lease)
                    .map_err(|e| e.msg())
            },
            running,
            |ev| match ev {
                LoginEvent::WaitingSms => {
                    emit("[登录] 已触发获取验证码，等待客户在兑换页回填短信验证码…".into());
                    let _ = login_client.member_login_event(
                        &login_token,
                        &login_id,
                        login_lease,
                        MemberLoginEvent::WaitingSms,
                    );
                }
                LoginEvent::WaitingCaptcha => {
                    emit("[登录] 检测到人机验证，请在模拟器窗口手动完成验证…".into());
                    let _ = login_client.member_login_event(
                        &login_token,
                        &login_id,
                        login_lease,
                        MemberLoginEvent::WaitingCaptcha,
                    );
                }
                LoginEvent::Status(msg) => {
                    emit(format!("[登录] {msg}"));
                }
            },
            || {
                login_client
                    .member_login_event(
                        &login_token,
                        &login_id,
                        login_lease,
                        MemberLoginEvent::PollSms,
                    )
                    .ok()
                    .flatten()
            },
        );
        match res {
            Ok(()) => {
                let _ = login_client.member_login_event(
                    &login_token,
                    &login_id,
                    login_lease,
                    MemberLoginEvent::Succeeded,
                );
                emit("[登录] 一次性登录成功，已进入终端。".into());
            }
            Err(e) => {
                let _ = login_client.member_login_event(
                    &login_token,
                    &login_id,
                    login_lease,
                    MemberLoginEvent::Failed,
                );
                return Err(format!("ephemeral_login_failed: {e}"));
            }
        }
    }
    device.progress.set_phase("navigate")?;
    live_order.phase = "导航中".to_string();
    let _ = tx.try_send(AppEvent::SrvMemberOrder {
        gen,
        state: Some(live_order.clone()),
    });
    if nav_mode == QuestNavMode::FreeFarm {
        emit(format!(
            "[导航] 正在进入自由本：{quest}（路径：{}）",
            cfg.route.join("/")
        ));
        navigate(&mut device, &cfg.route, &quest, max_ap, emit)?;
        emit("[战斗] 已定位关卡，开始自动刷本…".into());
    } else {
        emit(format!(
            "[导航] 模式 {}：由 SceneRunner 从当前终端自动推进…",
            nav_mode.label()
        ));
    }
    live_order.phase = "自动推进中".to_string();
    let _ = tx.try_send(AppEvent::SrvMemberOrder {
        gen,
        state: Some(live_order.clone()),
    });
    let (_log_dir, _log_path, mut log_file) = crate::worker::open_rotating_log(root);
    if let Some(f) = log_file.as_mut() {
        let _ = writeln!(
            f,
            "\n=== NEW MEMBER RUN (order_id={}, mode={:?}, service={}, runs={}, interval_ms={}) ===",
            live_order.order_id, nav_mode, live_order.service_type, live_order.runs, initial_interval_ms
        );
    }
    let mut suppressed_waits: u32 = 0;
    let mut suppressed_wait_ms: f64 = 0.0;
    let mut suppressed_sleep_ms: u64 = 0;
    let mut last_sig: Option<(String, String, String, u32)> = None;
    loop {
        let (tick, _) = runner.tick(&mut device);
        device.check().map_err(|e| e.to_string())?;
        let done_now = order_done_for_tick(
            nav_mode,
            base_done,
            tick.quests_completed,
            device.progress.job.runs,
        );
        device.progress.advance(done_now, running)?;
        let next_order = MemberOrderLiveState {
            done: done_now,
            battles_cleared: tick.quests_completed,
            story_progress: tick.story_progress.clone(),
            ..live_order.clone()
        };
        if next_order != live_order {
            live_order = next_order;
            let _ = tx.try_send(AppEvent::SrvMemberOrder {
                gen,
                state: Some(live_order.clone()),
            });
        }
        let sig = (
            tick.state.clone(),
            format!("{:?}", tick.screen),
            tick.act.clone(),
            tick.quests_completed,
        );
        if last_sig.as_ref() != Some(&sig) || tick.n % 5 == 0 {
            let suffix = if tick.detail.trim().is_empty() {
                String::new()
            } else {
                format!(" · {}", tick.detail.trim())
            };
            let prog_label = if nav_mode == QuestNavMode::MainStory {
                format!("已通 {} 场", tick.quests_completed)
            } else {
                format!("{done_now}/{}", device.progress.job.runs)
            };
            emit(format!(
                "[运行] #{} {:?} · {}{suffix}（{prog_label}）",
                tick.n, tick.screen, tick.act
            ));
            last_sig = Some(sig);
        }
        let stop_reason = tick.stop.clone();
        let next_sleep_ms = runner.next_poll_interval_ms(&tick);
        if crate::worker::should_suppress_wait_tick(&tick) {
            suppressed_waits += 1;
            suppressed_wait_ms += tick.elapsed_ms;
            suppressed_sleep_ms = suppressed_sleep_ms.saturating_add(next_sleep_ms);
            if suppressed_waits % 15 == 0 {
                if let Some(f) = log_file.as_mut() {
                    let _ = writeln!(
                        f,
                        "{} [等待中] 已连续等待 {} 帧 ({}, 耗时={:.0}ms, 累计处理={:.1}s/休眠={:.1}s)",
                        crate::worker::format_cst_clock_ms(),
                        suppressed_waits,
                        crate::worker::screen_label_cn(tick.screen),
                        tick.elapsed_ms,
                        suppressed_wait_ms / 1000.0,
                        suppressed_sleep_ms as f64 / 1000.0
                    );
                }
            }
        } else {
            if suppressed_waits > 0 {
                if let Some(f) = log_file.as_mut() {
                    let tot_s = (suppressed_wait_ms + suppressed_sleep_ms as f64) / 1000.0;
                    let _ = writeln!(
                        f,
                        "{} [等待结束] 共略过 {} 帧重复等待 (处理={:.1}s, 休眠={:.1}s, 合计={:.1}s)",
                        crate::worker::format_cst_clock_ms(),
                        suppressed_waits,
                        suppressed_wait_ms / 1000.0,
                        suppressed_sleep_ms as f64 / 1000.0,
                        tot_s
                    );
                }
                suppressed_waits = 0;
                suppressed_wait_ms = 0.0;
                suppressed_sleep_ms = 0;
            }
            if let Some(f) = log_file.as_mut() {
                let _ = writeln!(f, "{}", crate::worker::format_tick_log_cn(&tick));
            }
        }
        let _ = tx.try_send(AppEvent::Tick(tick));
        if let Some(reason) = stop_reason {
            if suppressed_waits > 0 {
                if let Some(f) = log_file.as_mut() {
                    let tot_s = (suppressed_wait_ms + suppressed_sleep_ms as f64) / 1000.0;
                    let _ = writeln!(
                        f,
                        "{} [等待结束] 共略过 {} 帧重复等待 (处理={:.1}s, 休眠={:.1}s, 合计={:.1}s)",
                        crate::worker::format_cst_clock_ms(),
                        suppressed_waits,
                        suppressed_wait_ms / 1000.0,
                        suppressed_sleep_ms as f64 / 1000.0,
                        tot_s
                    );
                }
            }
            if reason == "farm_runs_completed" && device.progress.done == device.progress.job.runs {
                break;
            }
            if nav_mode == QuestNavMode::GrandDuel && reason == "grand_duel_all_cleared" {
                if device.progress.done == device.progress.job.runs {
                    break;
                }
                return Err("grand_duel_vii_cleared_before_target_runs".into());
            }
            return Err(format!("Farm stopped: {reason}"));
        }
        thread::sleep(Duration::from_millis(next_sleep_ms));
    }
    if progress.done != progress.job.runs {
        return Err("Missing clears".into());
    }
    report_with_transient_retry(5, Duration::from_millis(1500), || {
        progress.client.member_report(
            &progress.token,
            &progress.job.id,
            progress.job.lease,
            progress.done,
            UpdateState::Completed,
            None,
            Some("completed"),
            Some(false),
            progress.job.run_date.as_deref(),
        )
    })
    .map_err(|e| e.msg())
}

fn route_button(boxes: &[OcrBox], label: &str) -> Option<(i32, i32)> {
    if label == "迦勒底之门" {
        return find_chaldea_gate_in_home_ocr(boxes);
    }
    let mut matches = boxes.iter().filter(|b| {
        b.text.trim() == label
            && (500.0..=1245.0).contains(&((b.x0 + b.x1) * 0.5))
            && (95.0..=600.0).contains(&b.cy())
    });
    let b = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((((b.x0 + b.x1) * 0.5).round() as i32, b.cy().round() as i32))
}

fn on_page(boxes: &[OcrBox], parent: Option<&String>) -> bool {
    let Some(name) = parent else {
        return is_home_screen(boxes);
    };
    let header: String = boxes
        .iter()
        .filter(|b| (b.x0 + b.x1) * 0.5 >= 760. && b.cy() < 100.)
        .map(|b| b.text.trim())
        .collect();
    header.contains(name)
        || (name == "迦勒底之门" && header.to_ascii_lowercase().contains("chaldea gate"))
}

fn navigate(
    device: &mut dyn DeviceIo,
    route: &[String],
    quest: &str,
    max_ap: Option<u32>,
    emit: &(impl Fn(String) + Send + Sync),
) -> Result<(), String> {
    for level in 0..=route.len() {
        let parent = route[..level].last();
        let next = route.get(level);
        let sc = if level == 0 {
            ScrollListConfig::home_banner_list()
        } else {
            ScrollListConfig::chaldea_gate()
        };
        let mut scroll = ScrollListOp::new(sc);
        let mut previous: Option<(i32, i32)> = None;
        let mut misses = 0;
        let mut advanced = false;
        for _ in 0..(sc.max_total_swipes * 3 + 10) {
            thread::sleep(Duration::from_millis(300));
            let frame = device.screenshot().map_err(|e| e.to_string())?;
            let boxes = ocr_image_logical(&frame);
            if is_credential_or_captcha_screen(&boxes) || is_login_history_modal(&boxes) {
                return Err("Login verification needed".into());
            }
            if !on_page(&boxes, parent) {
                previous = None;
                misses = 0;
                continue;
            }
            let target = if let Some(label) = next {
                route_button(&boxes, label)
            } else {
                if !classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, QuestNavMode::FreeFarm)
                    .is_some_and(|hit| hit.screen == Screen::QuestDetail)
                {
                    continue;
                }
                match max_ap {
                    Some(limit) => verified_farm_card(&boxes, quest, limit),
                    None => find_farm_quest_card_in_ocr(&boxes, quest),
                }
            };
            if let Some((x, y)) = target {
                misses = 0;
                if previous.is_some_and(|(px, py)| (px - x).abs() <= 4 && (py - y).abs() <= 4) {
                    if next.is_none() {
                        emit(format!("[导航] 已找到关卡卡片：{quest} ({x},{y})"));
                        return Ok(());
                    }
                    if let Some(label) = next {
                        emit(format!("[导航] 点击「{label}」({x},{y})"));
                    }
                    device.tap(x, y).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(900));
                    advanced = true;
                    break;
                }
                previous = target;
                continue;
            }
            previous = None;
            misses += 1;
            if misses < 2 {
                continue;
            }
            misses = 0;
            let hint = if next.is_some_and(|s| s == "迦勒底之门") {
                home_scroll_prefers_up_for_chaldea_gate(&boxes).map(|up| {
                    if up {
                        ScrollDir::Up
                    } else {
                        ScrollDir::Down
                    }
                })
            } else {
                None
            };
            match scroll.next_action(&frame, &boxes, hint, ScrollDir::Down) {
                ScrollDecision::Swipe {
                    from,
                    to,
                    duration_ms,
                    ..
                } => {
                    emit(format!(
                        "[导航] 未见目标，滑动列表寻找「{}」",
                        next.map(String::as_str).unwrap_or(quest)
                    ));
                    device
                        .swipe(from.0, from.1, to.0, to.1, duration_ms)
                        .map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(550));
                }
                ScrollDecision::Exhausted { .. } => break,
            }
        }
        if !advanced {
            return Err(format!("No verified target at menu level {level}"));
        }
    }
    Err("Missing quest list".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_input_requires_unambiguous_fgo_focus() {
        let fgo = "mCurrentFocus=Window{123 u0 com.bilibili.fatego/com.gsc.Login}";
        assert!(is_package_focused(fgo, FGO_CN_PACKAGE));
        assert!(!is_package_focused(
            "mCurrentFocus=Window{123 u0 com.other/Login}",
            FGO_CN_PACKAGE
        ));
        assert!(!is_package_focused(
            &format!("{fgo}\nmCurrentFocus=Window{{abc u0 com.other/App}}"),
            FGO_CN_PACKAGE
        ));
    }

    #[test]
    fn order_input_is_pinned_to_the_configured_device() {
        assert_eq!(login_device(" emulator-5556 "), "emulator-5556");
        assert_eq!(login_device(""), "127.0.0.1:5555");
    }

    #[test]
    fn auto_requeue_only_blocks_hard_human_intervention_errors() {
        assert!(should_auto_requeue_error(true, "Stopped by operator"));
        assert!(should_auto_requeue_error(false, "Member lease lost"));
        assert!(should_auto_requeue_error(false, "未检测到在线 ADB 设备（127.0.0.1:5555）"));
        assert!(should_auto_requeue_error(false, "FGO did not enter foreground"));
        assert!(should_auto_requeue_error(false, "ephemeral_login_failed: ephemeral_login_timeout"));
        assert!(!should_auto_requeue_error(false, "ephemeral_login_failed: bilibili_login_rejected"));
        assert!(!should_auto_requeue_error(false, "ephemeral_login_failed: 安全验证"));
        assert!(!should_auto_requeue_error(false, "Login verification needed"));
        assert!(!should_auto_requeue_error(false, "Farm stopped: ap_empty"));
        assert!(!should_auto_requeue_error(false, "phase2_pending: monthly_loop"));
        assert!(!should_auto_requeue_error(
            false,
            "ephemeral_login_failed: battle_restart_limit_exceeded"
        ));
        assert!(!should_auto_requeue_error(
            false,
            "ephemeral_login_failed: interrupted_battle_prompt"
        ));
        assert!(!should_auto_requeue_error(
            false,
            "ephemeral_login_failed: account_switch_banner_not_seen"
        ));
        assert!(!should_auto_requeue_error(
            false,
            "ephemeral_login_failed: active_battle_cannot_switch_login"
        ));
    }

    #[test]
    fn transient_retry_recovers_without_retrying_permanent_errors() {
        let mut transient_calls = 0;
        let ok = report_with_transient_retry(4, Duration::from_millis(1), || {
            transient_calls += 1;
            if transient_calls < 3 {
                Err(ServerErr::Transient("server restarting".into()))
            } else {
                Ok(())
            }
        });
        assert!(ok.is_ok());
        assert_eq!(transient_calls, 3);

        let mut conflict_calls = 0;
        let err = report_with_transient_retry(4, Duration::from_millis(1), || {
            conflict_calls += 1;
            Err(ServerErr::Message("409 conflict".into()))
        });
        assert!(err.is_err());
        assert_eq!(conflict_calls, 1);
    }

    #[test]
    fn main_story_battles_do_not_mark_order_done_prematurely() {
        assert_eq!(order_done_for_tick(QuestNavMode::MainStory, 0, 1, 1), 0);
        assert_eq!(order_done_for_tick(QuestNavMode::MainStory, 0, 25, 1), 0);
        assert_eq!(order_done_for_tick(QuestNavMode::FreeFarm, 2, 3, 10), 5);
        assert_eq!(order_done_for_tick(QuestNavMode::GrandDuel, 0, 8, 5), 5);
    }

    #[test]
    fn idle_notice_distinguishes_lease_busy_from_empty_queue() {
        let mk = |active_running, blocking_review, max_concurrency| MemberMeResp {
            name: "m".into(),
            max_concurrency,
            active_running,
            blocking_review,
            orders: Vec::new(),
        };
        assert_eq!(classify_idle_notice(&mk(0, 0, 1)), IdleNotice::WaitingQueue);
        assert_eq!(
            classify_idle_notice(&mk(1, 0, 1)),
            IdleNotice::LeaseBusy(1, 1, 1)
        );
        assert_eq!(
            classify_idle_notice(&mk(0, 1, 1)),
            IdleNotice::BlockedReview(1, 1, 1)
        );
        assert_eq!(
            classify_idle_notice(&mk(1, 1, 2)),
            IdleNotice::BlockedReview(1, 2, 2)
        );
        assert_eq!(classify_idle_notice(&mk(1, 0, 2)), IdleNotice::WaitingQueue);
    }
}
