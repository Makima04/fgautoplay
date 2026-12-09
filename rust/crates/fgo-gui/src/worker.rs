//! Background automation worker thread, scrcpy live preview polling, and event dispatch.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use fgo_detect::{Detect, SCREEN_PRIORITY};
use fgo_device::{AdbDevice, DeviceIo, ScrcpyDevice, ScrcpyFrameStream};
use fgo_scene::{
    AutoRaiseOp, OperationRoundResult, PipelineConfig, PipelineRunner, QuestNavMode,
    RegressionMeta, RosterCache, RunRecordStore, SceneRunner, StoryProgressTracker, TickResult,
    export_regression_pack, ocr_image, ocr_screen::classify_ocr_boxes_for_mode, scan_servant_dex,
};
use image::RgbImage;

use crate::FgoApp;
use crate::auto_raise_tab::AutoRaiseLiveState;

const MAX_LATEST_LOG_BYTES: u64 = 5 * 1024 * 1024;

pub(super) enum WorkerEvent {
    Frame { image: RgbImage, tick: TickResult },
    RawFrame(RgbImage),
    Tick(TickResult),
    AutoRaiseUpdate(AutoRaiseLiveState),
    LiveStream(ScrcpyFrameStream),
    Transport(String),
    Log(String),
    Stopped(String),
}

pub(crate) enum PreviewEvent {
    Connected {
        stream: ScrcpyFrameStream,
        transport: String,
    },
    RawFrame {
        image: RgbImage,
        transport: String,
    },
    Error(String),
    Disconnected,
}

pub(crate) struct IdlePreviewHandle {
    cancel: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
    rx: mpsc::Receiver<PreviewEvent>,
    pub(crate) tap_tx: mpsc::Sender<(i32, i32)>,
    serial: String,
    use_scrcpy: bool,
    pub(crate) connected: bool,
}

/// Open `logs/latest.log` in append mode, rotating to `logs/latest.prev.log` once it exceeds 5 MiB.
fn open_rotating_log(root: &Path) -> (PathBuf, PathBuf, Option<fs::File>) {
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

fn emit_worker_log(
    log_file: &mut Option<fs::File>,
    tx: &mpsc::Sender<WorkerEvent>,
    msg: String,
) {
    if let Some(f) = log_file.as_mut() {
        let _ = writeln!(f, "{msg}");
    }
    let _ = tx.send(WorkerEvent::Log(msg));
}

/// Connect to the emulator via Scrcpy (falling back automatically to ADB on error) or direct ADB.
/// Returns `Some((device, has_live_stream))` on success, or `None` if connection failed.
fn connect_device_with_fallback(
    serial: &str,
    use_scrcpy: bool,
    root: &Path,
    emit_live_stream: bool,
    tx: &mpsc::Sender<WorkerEvent>,
    log_file: &mut Option<fs::File>,
) -> Option<(Box<dyn DeviceIo>, bool)> {
    if use_scrcpy {
        let mut sc = ScrcpyDevice::new(serial, Some(root));
        match sc.connect() {
            Ok(()) => {
                let label = sc.transport_label();
                let _ = tx.send(WorkerEvent::Transport(label.clone()));
                let mut has_live_stream = false;
                if emit_live_stream {
                    let _ = tx.send(WorkerEvent::LiveStream(sc.frame_stream()));
                    has_live_stream = true;
                }
                emit_worker_log(
                    log_file,
                    tx,
                    format!("[{label}] 高速视频流与控制通道已连接 ({serial})"),
                );
                return Some((Box::new(sc), has_live_stream));
            }
            Err(e) => {
                emit_worker_log(
                    log_file,
                    tx,
                    format!("[SCRCPY] 启动失败 ({e})，自动回退 ADB 模式"),
                );
                let mut adb = AdbDevice::new(serial, Some(root));
                if let Err(ae) = adb.connect() {
                    emit_worker_log(log_file, tx, format!("[ADB] 连接失败 ({serial}): {ae}"));
                    return None;
                }
                let _ = tx.send(WorkerEvent::Transport("ADB(回退)".into()));
                emit_worker_log(log_file, tx, format!("[ADB] 已连接 {serial}"));
                return Some((Box::new(adb), false));
            }
        }
    }

    let mut adb = AdbDevice::new(serial, Some(root));
    if let Err(e) = adb.connect() {
        emit_worker_log(log_file, tx, format!("[ADB] 连接失败 ({serial}): {e}"));
        return None;
    }
    let _ = tx.send(WorkerEvent::Transport("ADB".into()));
    emit_worker_log(log_file, tx, format!("[ADB] 已连接 {serial}"));
    Some((Box::new(adb), false))
}

/// Pure predicate deciding whether the idle auto-preview should connect right now.
pub(crate) fn should_auto_start_idle_preview(
    enabled: bool,
    worker_running: bool,
    recording: bool,
    retry_at: Option<Instant>,
    now: Instant,
) -> bool {
    if !enabled || worker_running || recording {
        return false;
    }
    match retry_at {
        Some(deadline) => now >= deadline,
        None => true,
    }
}

/// Format a transport label compactly for the narrow bottom-left device chip.
pub(crate) fn compact_transport_badge(transport: &str) -> String {
    let trimmed = transport.trim();
    if let Some(rest) = trimmed.strip_prefix("SCRCPY · ") {
        rest.to_string()
    } else if trimmed.starts_with("ADB") {
        "ADB".to_string()
    } else {
        trimmed.to_string()
    }
}

impl FgoApp {
    /// Start background live preview stream (Scrcpy VT 1080p with automatic ADB fallback)
    /// so the emulator game screen appears automatically upon opening FGA.
    pub(crate) fn start_idle_preview(&mut self) {
        if self.idle_preview.is_some()
            || !self.auto_preview_enabled
            || self.is_running()
            || self.is_recording()
        {
            return;
        }
        let serial = self.ui_settings.serial.trim().to_string();
        if serial.is_empty() {
            return;
        }
        let use_scrcpy = self.ui_settings.use_scrcpy;
        let root = self.project_root.clone();

        let cancel = Arc::new(AtomicBool::new(true));
        let cancel_bg = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let (tap_tx, tap_rx) = mpsc::channel::<(i32, i32)>();

        self.preview_connecting = true;
        self.preview_error = None;
        self.idle_preview_retry_at = None;

        let serial_bg = serial.clone();
        let join = thread::spawn(move || {
            let run_adb_preview = |cancel_bg: &Arc<AtomicBool>,
                                   tx: &mpsc::Sender<PreviewEvent>,
                                   tap_rx: &mpsc::Receiver<(i32, i32)>,
                                   serial_bg: &str,
                                   root: &PathBuf,
                                   label: &str|
             -> Result<(), String> {
                let mut adb = AdbDevice::new(serial_bg, Some(root));
                adb.connect().map_err(|e| format!("{e}"))?;
                let mut last_shot = Instant::now() - Duration::from_secs(5);
                while cancel_bg.load(Ordering::SeqCst) {
                    while let Ok((lx, ly)) = tap_rx.try_recv() {
                        let _ = adb.tap(lx, ly);
                    }
                    if last_shot.elapsed() >= Duration::from_millis(1200) {
                        match adb.screenshot() {
                            Ok(img) => {
                                let _ = tx.send(PreviewEvent::RawFrame {
                                    image: img,
                                    transport: label.to_string(),
                                });
                                last_shot = Instant::now();
                            }
                            Err(e) => return Err(format!("{e}")),
                        }
                    }
                    thread::sleep(Duration::from_millis(45));
                }
                Ok(())
            };

            if use_scrcpy {
                let mut sc = ScrcpyDevice::new(&serial_bg, Some(&root));
                match sc.connect() {
                    Ok(()) => {
                        let stream = sc.frame_stream();
                        let transport = sc.transport_label();
                        let _ = tx.send(PreviewEvent::Connected {
                            stream: stream.clone(),
                            transport,
                        });
                        while cancel_bg.load(Ordering::SeqCst) && stream.is_running() {
                            while let Ok((lx, ly)) = tap_rx.try_recv() {
                                let _ = sc.tap(lx, ly);
                            }
                            thread::sleep(Duration::from_millis(35));
                        }
                        drop(sc);
                        if cancel_bg.load(Ordering::SeqCst) {
                            let _ = tx.send(PreviewEvent::Disconnected);
                        }
                    }
                    Err(sc_err) => {
                        if !cancel_bg.load(Ordering::SeqCst) {
                            return;
                        }
                        if let Err(adb_err) =
                            run_adb_preview(&cancel_bg, &tx, &tap_rx, &serial_bg, &root, "ADB(预览)")
                        {
                            if cancel_bg.load(Ordering::SeqCst) {
                                let _ = tx.send(PreviewEvent::Error(format!(
                                    "{sc_err} / ADB: {adb_err}"
                                )));
                            }
                        } else if cancel_bg.load(Ordering::SeqCst) {
                            let _ = tx.send(PreviewEvent::Disconnected);
                        }
                    }
                }
            } else if let Err(adb_err) =
                run_adb_preview(&cancel_bg, &tx, &tap_rx, &serial_bg, &root, "ADB")
            {
                if cancel_bg.load(Ordering::SeqCst) {
                    let _ = tx.send(PreviewEvent::Error(adb_err));
                }
            } else if cancel_bg.load(Ordering::SeqCst) {
                let _ = tx.send(PreviewEvent::Disconnected);
            }
        });

        self.idle_preview = Some(IdlePreviewHandle {
            cancel,
            join: Some(join),
            rx,
            tap_tx,
            serial,
            use_scrcpy,
            connected: false,
        });
    }

    /// Cancel idle preview immediately without blocking the UI thread and return its
    /// `JoinHandle` so a background worker can wait for port 27183 release off-thread.
    pub(crate) fn take_idle_preview_join(&mut self) -> Option<thread::JoinHandle<()>> {
        let join = self.idle_preview.take().and_then(|mut handle| {
            handle.cancel.store(false, Ordering::SeqCst);
            drop(handle.tap_tx);
            handle.join.take()
        });
        self.preview_connecting = false;
        self.live_stream = None;
        self.preview_fps = 0.0;
        self.idle_preview_retry_at = None;
        join
    }

    /// Non-blocking teardown of idle preview (joins in a detached helper thread so the
    /// egui render loop never freezes while `sc.connect()` or `adb.screenshot()` unwinds).
    pub(crate) fn stop_idle_preview_async(&mut self) {
        if let Some(j) = self.take_idle_preview_join() {
            thread::spawn(move || {
                let _ = j.join();
            });
        }
    }

    /// Synchronously tear down idle preview (used on app `Drop` and manual recording handoff).
    /// Keeps `self.texture` intact so the viewport never flashes blank during handoff.
    pub(crate) fn stop_idle_preview_sync(&mut self) {
        if let Some(j) = self.take_idle_preview_join() {
            let _ = j.join();
        }
    }

    /// Drive idle preview lifecycle: auto-connect on launch, detect config edits,
    /// receive frames/stream handle, and quietly retry every 5s when emulator is offline.
    pub(crate) fn poll_idle_preview(&mut self, ctx: &egui::Context) {
        let is_running = self.is_running();
        let is_recording = self.is_recording();
        if is_running || is_recording {
            return;
        }

        // If user edited device serial or Scrcpy toggle, restart idle preview non-blockingly.
        let config_drifted = self.idle_preview.as_ref().is_some_and(|h| {
            h.serial != self.ui_settings.serial.trim() || h.use_scrcpy != self.ui_settings.use_scrcpy
        });
        if config_drifted {
            self.stop_idle_preview_async();
            self.preview_error_logged = false;
            self.idle_preview_retry_at = Some(Instant::now() + Duration::from_millis(200));
        }

        let mut drained = Vec::new();
        if let Some(handle) = &self.idle_preview {
            while let Ok(ev) = handle.rx.try_recv() {
                drained.push(ev);
            }
        }

        let mut drop_handle = false;
        for ev in drained {
            match ev {
                PreviewEvent::Connected { stream, transport } => {
                    if let Some(h) = &mut self.idle_preview {
                        h.connected = true;
                    }
                    self.preview_connecting = false;
                    self.preview_error = None;
                    self.preview_error_logged = false;
                    self.active_transport = transport.clone();
                    self.live_stream = Some(stream);
                    self.last_frame_seq = 0;
                    self.fps_frames = 0;
                    self.preview_fps = 0.0;
                    self.fps_window_start = Instant::now();
                    self.push_log(format!(
                        "[PREVIEW] 已自动连接模拟器实时画面 ({transport} · {})",
                        self.ui_settings.serial.trim()
                    ));
                }
                PreviewEvent::RawFrame { image, transport } => {
                    if let Some(h) = &mut self.idle_preview {
                        h.connected = true;
                    }
                    self.preview_connecting = false;
                    self.preview_error = None;
                    self.preview_error_logged = false;
                    self.active_transport = transport;
                    self.upload_texture(ctx, &image);
                    self.last_frame = Some(Arc::new(image));
                }
                PreviewEvent::Error(err) => {
                    drop_handle = true;
                    self.preview_connecting = false;
                    self.live_stream = None;
                    self.preview_fps = 0.0;
                    self.active_transport.clear();
                    self.preview_error = Some(err.clone());
                    if !self.preview_error_logged {
                        self.preview_error_logged = true;
                        self.push_log(format!(
                            "[PREVIEW] 暂未连上模拟器 ({})，每 5 秒自动重试: {err}",
                            self.ui_settings.serial.trim()
                        ));
                    }
                    self.idle_preview_retry_at = Some(Instant::now() + Duration::from_secs(5));
                }
                PreviewEvent::Disconnected => {
                    drop_handle = true;
                    self.preview_connecting = false;
                    self.live_stream = None;
                    self.preview_fps = 0.0;
                    self.active_transport.clear();
                    self.idle_preview_retry_at = Some(Instant::now() + Duration::from_secs(3));
                }
            }
        }

        if drop_handle {
            if let Some(mut handle) = self.idle_preview.take() {
                handle.cancel.store(false, Ordering::SeqCst);
                if let Some(j) = handle.join.take() {
                    thread::spawn(move || {
                        let _ = j.join();
                    });
                }
            }
        }

        if self.idle_preview.is_none()
            && should_auto_start_idle_preview(
                self.auto_preview_enabled,
                is_running,
                is_recording,
                self.idle_preview_retry_at,
                Instant::now(),
            )
        {
            self.start_idle_preview();
        }
    }

    pub(super) fn start_worker(&mut self, single_shot: bool) {
        self.spawn_worker_internal(single_shot, None);
    }

    pub(super) fn start_pipeline_worker(&mut self) {
        let cfg = self.pipeline_cfg.clone();
        self.persist_pipeline_config();
        self.spawn_worker_internal(false, Some(cfg));
    }

    pub(super) fn start_dex_scan_worker(&mut self) {
        if self.is_running()
            || self.is_recording()
            || self.mc_ui.is_scanning()
            || self.roster_ui.is_scanning()
        {
            return;
        }
        let prev_preview = self.take_idle_preview_join();
        self.persist_ui_settings();
        self.last_stop_reason = None;
        self.auto_raise_live = AutoRaiseLiveState {
            last_detail: "正在连接设备并自动导航至「个人空间 -> 图鉴(从者) -> 灵基一览」…".to_string(),
            ..AutoRaiseLiveState::default()
        };

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let running = Arc::new(AtomicBool::new(true));
        self.worker_cancel = Some(Arc::clone(&running));
        self.active_transport.clear();
        self.status_line = "扫描账号图鉴中".to_string();

        let serial = self.ui_settings.serial.trim().to_string();
        let use_scrcpy = self.ui_settings.use_scrcpy;
        let root = self.project_root.clone();
        let account = if self.account_name.trim().is_empty() {
            "default".to_string()
        } else {
            self.account_name.trim().to_string()
        };

        thread::spawn(move || {
            if let Some(j) = prev_preview {
                let _ = j.join();
            }
            let (_log_dir, _log_path, mut log_file) = open_rotating_log(&root);
            emit_worker_log(
                &mut log_file,
                &tx,
                format!("[DEX_SCAN] 开始扫描账号 '{account}' 的从者图鉴 (灵基一览)…"),
            );

            let Some((mut device, _has_live)) =
                connect_device_with_fallback(&serial, use_scrcpy, &root, true, &tx, &mut log_file)
            else {
                running.store(false, Ordering::SeqCst);
                let _ = tx.send(WorkerEvent::Stopped("连接失败".into()));
                return;
            };

            let roster_path = root.join("config").join("roster.json");
            let dex_faces_dir = root.join("config").join("dex_faces");
            let mut roster = RosterCache::load(&roster_path);

            let stop_reason = match scan_servant_dex(
                device.as_mut(),
                &mut roster,
                &account,
                Some(&dex_faces_dir),
                65,
                420,
                Some(running.as_ref()),
                |progress| {
                    let _ = tx.send(WorkerEvent::Log(format!("[DEX_SCAN] {progress}")));
                    let _ = tx.send(WorkerEvent::AutoRaiseUpdate(AutoRaiseLiveState {
                        last_detail: progress,
                        ..AutoRaiseLiveState::default()
                    }));
                },
            ) {
                Ok(res) => {
                    if let Err(e) = roster.save(&roster_path) {
                        let msg = format!("保存 config/roster.json 失败: {e}");
                        emit_worker_log(&mut log_file, &tx, format!("[ERROR] {msg}"));
                        msg
                    } else {
                        let msg = format!(
                            "图鉴扫描完成: 识别 {} 名已召唤从者（扫描 {} 页，缓存头像 {} 张）",
                            res.owned_ids.len(),
                            res.pages_scanned,
                            res.faces_saved
                        );
                        emit_worker_log(&mut log_file, &tx, format!("[DEX_SCAN] {msg}"));
                        let _ = tx.send(WorkerEvent::AutoRaiseUpdate(AutoRaiseLiveState {
                            last_detail: msg.clone(),
                            stop_summary: Some(msg),
                            completed: true,
                            ..AutoRaiseLiveState::default()
                        }));
                        "图鉴扫描完成".to_string()
                    }
                }
                Err(err) => {
                    emit_worker_log(&mut log_file, &tx, format!("[ERROR] [DEX_SCAN] {err}"));
                    let _ = tx.send(WorkerEvent::AutoRaiseUpdate(AutoRaiseLiveState {
                        last_detail: err.clone(),
                        stop_summary: Some(err.clone()),
                        completed: false,
                        ..AutoRaiseLiveState::default()
                    }));
                    err
                }
            };

            running.store(false, Ordering::SeqCst);
            let _ = tx.send(WorkerEvent::Stopped(stop_reason));
        });
    }

    pub(super) fn start_auto_raise_worker(&mut self) {
        if self.is_running()
            || self.is_recording()
            || self.mc_ui.is_scanning()
            || self.roster_ui.is_scanning()
        {
            return;
        }
        let prev_preview = self.take_idle_preview_join();
        self.persist_ui_settings();
        self.persist_auto_raise_config();
        self.last_stop_reason = None;
        self.auto_raise_live = AutoRaiseLiveState {
            stage: self.auto_raise_cfg.initial_stage(),
            last_detail: format!(
                "正在连接设备并初始化自动养成队列（{}）…",
                self.auto_raise_cfg.mode_label()
            ),
            ..AutoRaiseLiveState::default()
        };

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let running = Arc::new(AtomicBool::new(true));
        self.worker_cancel = Some(Arc::clone(&running));
        self.active_transport.clear();
        self.status_line = "自动养成运行中".to_string();

        let serial = self.ui_settings.serial.trim().to_string();
        let use_scrcpy = self.ui_settings.use_scrcpy;
        let dry_run = self.scene_cfg.dry_run;
        let root = self.project_root.clone();
        let assets = PathBuf::from(self.assets_dir.trim());
        let cfg = self.auto_raise_cfg.clone();
        let db = self.enhance_db.clone();

        thread::spawn(move || {
            if let Some(j) = prev_preview {
                let _ = j.join();
            }
            let (_log_dir, _log_path, mut log_file) = open_rotating_log(&root);
            let queue_ids: Vec<i32> = cfg.effective_queue().iter().map(|t| t.servant_id).collect();
            emit_worker_log(
                &mut log_file,
                &tx,
                format!(
                    "[AUTO_RAISE] 启动自动养成 ({}): queue={queue_ids:?}, target_lv={}, skills={:?}, pure_prism={} (max={}), skip_blocked={}, dry_run={dry_run}",
                    cfg.mode_label(),
                    cfg.target_level,
                    cfg.target_skills,
                    cfg.auto_buy_pure_prism,
                    cfg.max_pure_prisms,
                    cfg.continue_on_servant_blocked
                ),
            );

            let Some((mut device, has_live_stream)) =
                connect_device_with_fallback(&serial, use_scrcpy, &root, true, &tx, &mut log_file)
            else {
                running.store(false, Ordering::SeqCst);
                let _ = tx.send(WorkerEvent::Stopped("连接失败".into()));
                return;
            };

            let dex_faces_dir = root.join("config").join("dex_faces");
            let mut op = AutoRaiseOp::new(cfg, db)
                .with_face_dirs(Some(dex_faces_dir), Some(assets));
            let mut stop_reason = "手动停止".to_string();
            let mut step_n = 0u32;

            while running.load(Ordering::SeqCst) {
                step_n += 1;
                let frame = match device.screenshot() {
                    Ok(img) => img,
                    Err(err) => {
                        let msg = format!("截屏失败: {err}");
                        emit_worker_log(&mut log_file, &tx, format!("[ERROR] {msg}"));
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
                if !has_live_stream {
                    let _ = tx.send(WorkerEvent::RawFrame(frame));
                }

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
                emit_worker_log(
                    &mut log_file,
                    &tx,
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
                let _ = tx.send(WorkerEvent::AutoRaiseUpdate(AutoRaiseLiveState {
                    stage: op.stage(),
                    active_servant_label: q_tag,
                    current_level: op.current_level(),
                    level_observed: op.level_observed(),
                    current_skills: op.current_skills(),
                    pure_prisms_spent: op.pure_prisms_spent(),
                    reports: op.reports().iter().map(|r| r.compact_cn()).collect(),
                    last_detail: detail,
                    stop_summary: finished_summary.clone(),
                    completed,
                }));

                if let Some(summary) = finished_summary {
                    stop_reason = if completed {
                        "自动养成完成".to_string()
                    } else {
                        summary
                    };
                    break;
                }
                thread::sleep(Duration::from_millis(wait_ms.max(250)));
            }

            running.store(false, Ordering::SeqCst);
            let _ = tx.send(WorkerEvent::Stopped(stop_reason));
        });
    }

    fn spawn_worker_internal(&mut self, single_shot: bool, pipeline_cfg: Option<PipelineConfig>) {
        if self.is_running()
            || self.is_recording()
            || self.mc_ui.is_scanning()
            || self.roster_ui.is_scanning()
        {
            return;
        }
        let prev_preview = self.take_idle_preview_join();
        self.sync_support_names();
        self.persist_ui_settings();
        self.last_stop_reason = None;

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let running = Arc::new(AtomicBool::new(true));
        self.worker_cancel = Some(Arc::clone(&running));
        self.active_transport.clear();
        self.status_line = if pipeline_cfg.is_some() {
            "一条龙运行中".to_string()
        } else if single_shot {
            "截屏识别中".to_string()
        } else if self.scene_cfg.nav_mode == QuestNavMode::ChaldeaGate {
            format!(
                "迦勒底之门清本中 · {}",
                self.scene_cfg.chaldea_gate_scope.label()
            )
        } else if self.scene_cfg.nav_mode == QuestNavMode::FreeFarm {
            let kw = self.scene_cfg.farm_quest_keyword.trim();
            if kw.is_empty() {
                "指定周回中".to_string()
            } else {
                format!("指定周回中 · {kw}")
            }
        } else {
            "运行中".to_string()
        };

        let serial = self.ui_settings.serial.trim().to_string();
        let use_scrcpy = self.ui_settings.use_scrcpy;
        let assets = PathBuf::from(self.assets_dir.trim());
        let root = self.project_root.clone();
        let mut scene_cfg = self.scene_cfg.clone();
        if single_shot {
            scene_cfg.dry_run = true;
        }
        let mut support_cfg = self.support_cfg.clone();
        let farm_support_log = if scene_cfg.nav_mode == QuestNavMode::FreeFarm {
            scene_cfg.repeat_quest = true;
            if !scene_cfg.farm_support_servant.trim().is_empty() {
                support_cfg = support_cfg.with_farm_override(&scene_cfg.farm_support_servant);
                Some(format!(
                    "[FARM] 目标关卡='{}' | 指定助战='{}' -> 匹配={:?} 职阶页签='{}' | 目标场次={} | 苹果策略={}",
                    if scene_cfg.farm_quest_keyword.trim().is_empty() {
                        "<首张关卡>"
                    } else {
                        scene_cfg.farm_quest_keyword.trim()
                    },
                    scene_cfg.farm_support_servant.trim(),
                    support_cfg.servant_names,
                    support_cfg.class_filter,
                    if scene_cfg.farm_max_runs == 0 {
                        "不限".to_string()
                    } else {
                        scene_cfg.farm_max_runs.to_string()
                    },
                    scene_cfg.apple_policy.label()
                ))
            } else {
                Some(format!(
                    "[FARM] 目标关卡='{}' | 沿用全局助战策略 | 目标场次={} | 苹果策略={}",
                    if scene_cfg.farm_quest_keyword.trim().is_empty() {
                        "<首张关卡>"
                    } else {
                        scene_cfg.farm_quest_keyword.trim()
                    },
                    if scene_cfg.farm_max_runs == 0 {
                        "不限".to_string()
                    } else {
                        scene_cfg.farm_max_runs.to_string()
                    },
                    scene_cfg.apple_policy.label()
                ))
            }
        } else {
            None
        };
        let ocr_rois = self.ocr_rois.clone();

        thread::spawn(move || {
            if let Some(j) = prev_preview {
                let _ = j.join();
            }
            let (log_dir, log_path, mut log_file) = open_rotating_log(&root);
            if let Some(f) = &mut log_file {
                let _ = writeln!(
                    f,
                    "\n=== NEW RUN (serial={serial}, scrcpy={use_scrcpy}, dry_run={}, mode={:?}, scope={:?}) ===",
                    scene_cfg.dry_run, scene_cfg.nav_mode, scene_cfg.chaldea_gate_scope
                );
            }
            if let Some(farm_msg) = farm_support_log {
                emit_worker_log(&mut log_file, &tx, farm_msg);
            }
            emit_worker_log(
                &mut log_file,
                &tx,
                format!("[LOG] 诊断日志写入 {}", log_path.display()),
            );

            let detect = Detect::from_dir(&assets);
            emit_worker_log(
                &mut log_file,
                &tx,
                format!(
                    "[DETECT] 已加载模板 {} 个 ({})",
                    detect.template_count(),
                    assets.display()
                ),
            );

            let Some((mut device, has_live_stream)) = connect_device_with_fallback(
                &serial,
                use_scrcpy,
                &root,
                !single_shot,
                &tx,
                &mut log_file,
            ) else {
                running.store(false, Ordering::SeqCst);
                let _ = tx.send(WorkerEvent::Stopped("连接失败".into()));
                return;
            };

            let mut runner = SceneRunner::new(detect, scene_cfg.clone(), support_cfg)
                .with_ocr_rois(ocr_rois)
                .with_quest_intel_path(root.join("config").join("quests.json"))
                .with_roster_path(root.join("config").join("roster.json"))
                .with_calibration_path(root.join("config").join("battle_calibration.json"))
                .with_ce_templates_dir(&assets.join("ce"))
                .with_static_quests_dir(&root.join("data").join("quests").join("main"))
                .with_story_progress(
                    &root.join("data").join("quests").join("main"),
                    root.join("config").join("story_progress.json"),
                );
            let mut stop_reason = "手动停止".to_string();
            let mut recent_logs: VecDeque<String> = VecDeque::with_capacity(24);
            let active_account = runner.active_account().to_string();
            let records_path = root.join("config").join("run_records.json");
            let mut pipeline_runner = pipeline_cfg.map(|pcfg| {
                let store = RunRecordStore::load(&records_path);
                emit_worker_log(
                    &mut log_file,
                    &tx,
                    format!(
                        "[PIPELINE] 启动一条龙任务队列 (账号={active_account}, 启用={}项)",
                        pcfg.enabled_count()
                    ),
                );
                PipelineRunner::new(pcfg, active_account.clone(), store, Some(records_path))
            });

            while running.load(Ordering::SeqCst) {
                let (tick, frame, pipe_done) = if let Some(pr) = pipeline_runner.as_mut() {
                    pr.tick(&mut runner, device.as_mut())
                } else {
                    let (t, f) = runner.tick(device.as_mut());
                    (t, f, None)
                };
                let detail_suffix = if tick.detail.is_empty() {
                    String::new()
                } else {
                    format!(" | {}", tick.detail)
                };
                let log_line = format!(
                    "[T{:03}] [{:<12}] {:<14} streak={} act={:<14} tap={:?} score={} turn={} {:.0}ms{}{}",
                    tick.n,
                    tick.state,
                    tick.screen.as_str(),
                    tick.streak,
                    tick.act,
                    tick.tap,
                    tick.score
                        .map(|s| format!("{s:.4}"))
                        .unwrap_or_else(|| "-".into()),
                    tick.battle_turn,
                    tick.elapsed_ms,
                    tick.stop
                        .as_deref()
                        .map(|r| format!(" stop={r}"))
                        .unwrap_or_default(),
                    detail_suffix
                );
                if recent_logs.len() >= 20 {
                    recent_logs.pop_front();
                }
                recent_logs.push_back(log_line.clone());
                emit_worker_log(&mut log_file, &tx, log_line);
                let stopped = tick.stop.clone();
                if let Some(image) = frame {
                    if stopped.as_deref() == Some("unknown_limit") {
                        let dump = log_dir.join("last_unknown.png");
                        if image.save(&dump).is_ok() {
                            emit_worker_log(
                                &mut log_file,
                                &tx,
                                format!("[DIAG] 已保存未知画面截图: {}", dump.display()),
                            );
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
                        match export_regression_pack(&pack_root, &image, &boxes, &meta) {
                            Ok(dir) => emit_worker_log(
                                &mut log_file,
                                &tx,
                                format!("[DIAG] 已导出回归样本包: {}", dir.display()),
                            ),
                            Err(err) => emit_worker_log(
                                &mut log_file,
                                &tx,
                                format!("[DIAG] 导出回归样本包失败: {err}"),
                            ),
                        }
                    }
                    if has_live_stream {
                        let _ = tx.send(WorkerEvent::Tick(tick));
                    } else {
                        let _ = tx.send(WorkerEvent::Frame { image, tick });
                    }
                } else {
                    let _ = tx.send(WorkerEvent::Tick(tick));
                }
                if let Some(summary) = pipe_done {
                    emit_worker_log(
                        &mut log_file,
                        &tx,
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
                    stop_reason = if reason == "chaldea_gate_done" {
                        "迦勒底之门清本完成".into()
                    } else if reason == "farm_runs_completed" {
                        "指定周回完成".into()
                    } else {
                        reason
                    };
                    break;
                }
                thread::sleep(Duration::from_millis(scene_cfg.interval_ms));
            }

            running.store(false, Ordering::SeqCst);
            let _ = tx.send(WorkerEvent::Stopped(stop_reason));
        });
    }

    pub(super) fn stop_worker(&mut self) {
        if let Some(flag) = self.worker_cancel.take() {
            flag.store(false, Ordering::SeqCst);
            self.status_line = "正在停止…".to_string();
            self.push_log("[RUN] 已请求停止运行");
        }
    }

    pub(super) fn upload_texture(&mut self, ctx: &egui::Context, image: &RgbImage) {
        let size = [image.width() as usize, image.height() as usize];
        let color = egui::ColorImage::from_rgb(size, image.as_raw());
        match &mut self.texture {
            Some(tex) => tex.set(color, egui::TextureOptions::LINEAR),
            None => {
                self.texture = Some(ctx.load_texture(
                    "live_frame",
                    color,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
    }

    pub(super) fn poll_events(&mut self, ctx: &egui::Context) {
        let mut drained = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                drained.push(ev);
            }
        }
        for ev in drained {
            match ev {
                WorkerEvent::Frame { image, tick } => {
                    self.upload_texture(ctx, &image);
                    self.last_frame = Some(Arc::new(image));
                    self.last_tick = Some(tick);
                }
                WorkerEvent::RawFrame(image) => {
                    self.upload_texture(ctx, &image);
                    self.last_frame = Some(Arc::new(image));
                }
                WorkerEvent::Tick(tick) => {
                    self.last_tick = Some(tick);
                }
                WorkerEvent::AutoRaiseUpdate(live) => {
                    self.auto_raise_live = live;
                }
                WorkerEvent::LiveStream(stream) => {
                    self.live_stream = Some(stream);
                    self.last_frame_seq = 0;
                    self.fps_frames = 0;
                    self.preview_fps = 0.0;
                    self.fps_window_start = Instant::now();
                }
                WorkerEvent::Transport(t) => self.active_transport = t,
                WorkerEvent::Log(line) => self.push_log(line),
                WorkerEvent::Stopped(reason) => {
                    self.status_line = format!("已停止 · {reason}");
                    if !matches!(
                        reason.as_str(),
                        "手动停止"
                            | "单帧完成"
                            | "一条龙完成"
                            | "自动养成完成"
                            | "图鉴扫描完成"
                            | "迦勒底之门清本完成"
                            | "指定周回完成"
                    ) {
                        self.last_stop_reason = Some(reason);
                    }
                    self.worker_cancel = None;
                    self.rx = None;
                    self.live_stream = None;
                    self.preview_fps = 0.0;
                    self.active_transport.clear();
                    self.idle_preview_retry_at = Some(Instant::now() + Duration::from_millis(350));
                    self.story_progress = StoryProgressTracker::load(
                        &self.project_root.join("data").join("quests").join("main"),
                        Some(self.project_root.join("config").join("story_progress.json")),
                    );
                    self.run_records =
                        RunRecordStore::load(&self.project_root.join("config").join("run_records.json"));
                    self.mc_ui.reload(&self.project_root);
                    self.roster_ui.reload(&self.project_root);
                }
            }
        }
        if let Some((_, ts)) = &self.diag_toast {
            if ts.elapsed() > Duration::from_secs(3) {
                self.diag_toast = None;
            }
        }
    }

    pub(super) fn poll_live_preview(&mut self, ctx: &egui::Context) {
        let latest = self.live_stream.as_ref().and_then(|stream| {
            if stream.seq() > self.last_frame_seq {
                stream.latest_hd()
            } else {
                None
            }
        });
        if let Some((seq, image)) = latest {
            self.upload_texture(ctx, &image);
            self.last_frame = Some(image);
            self.last_frame_seq = seq;
            self.fps_frames += 1;
            let elapsed = self.fps_window_start.elapsed().as_secs_f32();
            if elapsed >= 0.5 {
                self.preview_fps = self.fps_frames as f32 / elapsed;
                self.fps_frames = 0;
                self.fps_window_start = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_preview_auto_start_respects_busy_and_backoff() {
        let now = Instant::now();
        assert!(should_auto_start_idle_preview(true, false, false, None, now));
        assert!(!should_auto_start_idle_preview(false, false, false, None, now));
        assert!(!should_auto_start_idle_preview(true, true, false, None, now));
        assert!(!should_auto_start_idle_preview(true, false, true, None, now));
        assert!(!should_auto_start_idle_preview(
            true,
            false,
            false,
            Some(now + Duration::from_secs(3)),
            now
        ));
        assert!(should_auto_start_idle_preview(
            true,
            false,
            false,
            Some(now - Duration::from_millis(10)),
            now
        ));
    }

    #[test]
    fn compact_transport_badge_trims_scrcpy_prefix() {
        assert_eq!(compact_transport_badge("SCRCPY · VT 1080p"), "VT 1080p");
        assert_eq!(compact_transport_badge("SCRCPY · FFmpeg 720p"), "FFmpeg 720p");
        assert_eq!(compact_transport_badge("ADB(预览)"), "ADB");
        assert_eq!(compact_transport_badge("ADB"), "ADB");
    }

    #[test]
    fn open_rotating_log_rotates_oversized_latest_log() {
        let tmp = std::env::temp_dir().join("fgo_autoplay_test_log_rotation");
        let _ = fs::remove_dir_all(&tmp);
        let logs_dir = tmp.join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        let latest = logs_dir.join("latest.log");
        fs::write(&latest, vec![b'a'; (MAX_LATEST_LOG_BYTES + 16) as usize]).unwrap();

        let (_dir, path, file) = open_rotating_log(&tmp);
        assert!(file.is_some());
        assert_eq!(path, latest);
        assert!(logs_dir.join("latest.prev.log").is_file());
        assert_eq!(fs::metadata(&latest).unwrap().len(), 0);

        let _ = fs::remove_dir_all(&tmp);
    }
}
