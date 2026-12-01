//! Background automation worker thread, scrcpy live preview polling, and event dispatch.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use fgo_detect::Detect;
use fgo_device::{AdbDevice, DeviceIo, ScrcpyDevice, ScrcpyFrameStream};
use fgo_scene::{SceneRunner, StoryProgressTracker, TickResult};
use image::RgbImage;

use crate::FgoApp;

pub(super) enum WorkerEvent {
    Frame { image: RgbImage, tick: TickResult },
    Tick(TickResult),
    LiveStream(ScrcpyFrameStream),
    Transport(String),
    Log(String),
    Stopped(String),
}

impl FgoApp {
    pub(super) fn start_worker(&mut self, single_shot: bool) {
        if self.is_running() || self.mc_ui.is_scanning() {
            return;
        }
        self.sync_support_names();
        self.persist_ui_settings();
        self.last_stop_reason = None;

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let running = Arc::new(AtomicBool::new(true));
        self.worker_cancel = Some(Arc::clone(&running));
        self.active_transport.clear();
        self.status_line = if single_shot {
            "截屏识别中".to_string()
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
        let support_cfg = self.support_cfg.clone();
        let ocr_rois = self.ocr_rois.clone();

        thread::spawn(move || {
            let log_dir = root.join("logs");
            let _ = fs::create_dir_all(&log_dir);
            let log_path = log_dir.join("latest.log");
            let mut log_file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .ok();
            let emit = |log_file: &mut Option<fs::File>, msg: String| {
                if let Some(f) = log_file.as_mut() {
                    let _ = writeln!(f, "{msg}");
                }
                let _ = tx.send(WorkerEvent::Log(msg));
            };
            if let Some(f) = &mut log_file {
                let _ = writeln!(
                    f,
                    "\n=== NEW RUN (serial={serial}, scrcpy={use_scrcpy}, dry_run={}) ===",
                    scene_cfg.dry_run
                );
            }
            emit(&mut log_file, format!("[LOG] 诊断日志写入 {}", log_path.display()));

            let detect = Detect::from_dir(&assets);
            emit(
                &mut log_file,
                format!(
                    "[DETECT] 已加载模板 {} 个 ({})",
                    detect.template_count(),
                    assets.display()
                ),
            );

            let mut has_live_stream = false;
            let mut device: Box<dyn DeviceIo> = if use_scrcpy {
                let mut sc = ScrcpyDevice::new(&serial, Some(&root));
                match sc.connect() {
                    Ok(()) => {
                        let _ = tx.send(WorkerEvent::Transport("SCRCPY".into()));
                        if !single_shot {
                            let _ = tx.send(WorkerEvent::LiveStream(sc.frame_stream()));
                            has_live_stream = true;
                        }
                        emit(
                            &mut log_file,
                            format!("[SCRCPY] 高速视频流与控制通道已连接 ({serial})"),
                        );
                        Box::new(sc)
                    }
                    Err(e) => {
                        emit(
                            &mut log_file,
                            format!("[SCRCPY] 启动失败 ({e})，自动回退 ADB 模式"),
                        );
                        let mut adb = AdbDevice::new(&serial, Some(&root));
                        if let Err(ae) = adb.connect() {
                            emit(&mut log_file, format!("[ADB] 连接失败 ({serial}): {ae}"));
                            running.store(false, Ordering::SeqCst);
                            let _ = tx.send(WorkerEvent::Stopped("连接失败".into()));
                            return;
                        }
                        let _ = tx.send(WorkerEvent::Transport("ADB(回退)".into()));
                        emit(&mut log_file, format!("[ADB] 已连接 {serial}"));
                        Box::new(adb)
                    }
                }
            } else {
                let mut adb = AdbDevice::new(&serial, Some(&root));
                if let Err(e) = adb.connect() {
                    emit(&mut log_file, format!("[ADB] 连接失败 ({serial}): {e}"));
                    running.store(false, Ordering::SeqCst);
                    let _ = tx.send(WorkerEvent::Stopped("连接失败".into()));
                    return;
                }
                let _ = tx.send(WorkerEvent::Transport("ADB".into()));
                emit(&mut log_file, format!("[ADB] 已连接 {serial}"));
                Box::new(adb)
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

            while running.load(Ordering::SeqCst) {
                let (tick, frame) = runner.tick(device.as_mut());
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
                emit(&mut log_file, log_line);
                let stopped = tick.stop.clone();
                if let Some(image) = frame {
                    if stopped.as_deref() == Some("unknown_limit") {
                        let dump = log_dir.join("last_unknown.png");
                        if image.save(&dump).is_ok() {
                            emit(
                                &mut log_file,
                                format!("[DIAG] 已保存未知画面截图: {}", dump.display()),
                            );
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
                if single_shot {
                    stop_reason = "单帧完成".into();
                    break;
                }
                if let Some(reason) = stopped {
                    stop_reason = reason;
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
                WorkerEvent::Tick(tick) => {
                    self.last_tick = Some(tick);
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
                    if !matches!(reason.as_str(), "手动停止" | "单帧完成") {
                        self.last_stop_reason = Some(reason);
                    }
                    self.worker_cancel = None;
                    self.rx = None;
                    self.live_stream = None;
                    self.preview_fps = 0.0;
                    self.story_progress = StoryProgressTracker::load(
                        &self.project_root.join("data").join("quests").join("main"),
                        Some(self.project_root.join("config").join("story_progress.json")),
                    );
                    self.mc_ui.reload(&self.project_root);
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
                stream.latest()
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
