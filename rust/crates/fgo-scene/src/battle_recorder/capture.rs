//! Zero-blocking live manual-play capture engine.
//!
//! Combines `ScrcpyDevice` (for low-latency live preview & zero-copy pre-tap frames) with
//! `AdbTouchMonitor` (`adb exec-out getevent -lt` on the external emulator window).
//!
//! No Vision OCR runs on the capture path: every finger-DOWN grabs an `Arc<RgbImage>` in
//! `<0.1ms` and sends PNG encoding off to a dedicated disk-writer thread, while a lightweight
//! pixel/template watcher captures clean Turn-Start, Command-Card, Formation, and Victory
//! keyframes every ~400ms.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use fgo_detect::{Detect, cardstrip};
use fgo_device::{
    AdbDevice, AdbTouchMonitor, DeviceIo, ScrcpyDevice, ScrcpyFrameStream, TouchDownEvent,
    TouchMonitorEvent,
};
use image::RgbImage;
use tracing::{info, warn};

use super::types::{
    KeyframeKind, RECORDING_FORMAT_VERSION, RawRecordingManifest, RawTapEvent, TurnKeyframeMeta,
    format_cst_compact, now_unix_ms, now_unix_secs, recordings_root, save_raw_manifest,
};

#[derive(Debug, Clone)]
pub struct LiveRecordingConfig {
    pub project_root: PathBuf,
    pub assets_dir: PathBuf,
    pub serial: String,
    pub account: String,
    pub use_scrcpy: bool,
    pub quest_hint: String,
    pub mystic_code_id: Option<u32>,
    pub mystic_code_lv: Option<u8>,
}

#[derive(Clone)]
pub enum LiveRecorderEvent {
    LiveStream(ScrcpyFrameStream),
    RawFrame(RgbImage),
    Transport(String),
    TouchDevice(String),
    TapCaptured {
        seq: usize,
        lx: i32,
        ly: i32,
        is_swipe: bool,
        total_taps: usize,
        total_keyframes: usize,
    },
    KeyframeCaptured {
        kind: KeyframeKind,
        total_keyframes: usize,
    },
    Log(String),
    Stopped {
        session_dir: Option<PathBuf>,
        reason: String,
        tap_count: usize,
        keyframe_count: usize,
    },
}

enum DiskJob {
    SaveFrame {
        path: PathBuf,
        image: Arc<RgbImage>,
    },
    SaveManifest {
        dir: PathBuf,
        manifest: RawRecordingManifest,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PassivePhase {
    Other,
    Formation,
    BattleSkill,
    BattleCommand,
    BattleResult,
}

fn sanitize_slug(s: &str) -> String {
    let slug: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('_');
    if trimmed.is_empty() {
        "manual".to_string()
    } else {
        trimmed.chars().take(28).collect()
    }
}

/// Start a zero-blocking background manual recording session.
/// Returns the stop flag (`store(false)` to finish recording) and an event receiver.
pub fn spawn_live_recorder(
    cfg: LiveRecordingConfig,
) -> (Arc<AtomicBool>, mpsc::Receiver<LiveRecorderEvent>) {
    let running = Arc::new(AtomicBool::new(true));
    let running_bg = Arc::clone(&running);
    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        run_live_recorder_loop(cfg, running_bg, tx);
    });

    (running, rx)
}

fn run_live_recorder_loop(
    cfg: LiveRecordingConfig,
    running: Arc<AtomicBool>,
    tx: mpsc::Sender<LiveRecorderEvent>,
) {
    let emit_log = |msg: String| {
        let _ = tx.send(LiveRecorderEvent::Log(msg));
    };

    // 1. Connect video backend (prefer Scrcpy zero-copy frame stream, fallback to ADB).
    let mut scrcpy_device: Option<ScrcpyDevice> = None;
    let mut adb_fallback: Option<AdbDevice> = None;
    let mut live_stream: Option<ScrcpyFrameStream> = None;

    if cfg.use_scrcpy {
        let mut sc = ScrcpyDevice::new(&cfg.serial, Some(&cfg.project_root));
        match sc.connect() {
            Ok(()) => {
                let label = sc.transport_label();
                let stream = sc.frame_stream();
                let _ = tx.send(LiveRecorderEvent::Transport(label.clone()));
                let _ = tx.send(LiveRecorderEvent::LiveStream(stream.clone()));
                emit_log(format!(
                    "[REC] [{label}] 高速视频流已连接 ({})，准备监听外部模拟器触控…",
                    cfg.serial
                ));
                live_stream = Some(stream);
                scrcpy_device = Some(sc);
            }
            Err(e) => {
                emit_log(format!(
                    "[REC] Scrcpy 连接失败 ({e})，回退 ADB 截屏模式（延迟较高）"
                ));
            }
        }
    }
    if live_stream.is_none() {
        let mut adb = AdbDevice::new(&cfg.serial, Some(&cfg.project_root));
        if let Err(e) = adb.connect() {
            let msg = format!("设备连接失败 ({}): {e}", cfg.serial);
            emit_log(format!("[REC] [ERROR] {msg}"));
            running.store(false, Ordering::SeqCst);
            let _ = tx.send(LiveRecorderEvent::Stopped {
                session_dir: None,
                reason: msg,
                tap_count: 0,
                keyframe_count: 0,
            });
            return;
        }
        let _ = tx.send(LiveRecorderEvent::Transport("ADB(录制)".into()));
        emit_log(format!("[REC] [ADB] 已连接 {}", cfg.serial));
        adb_fallback = Some(adb);
    }

    // 2. Start external emulator touch monitor via `adb exec-out getevent -lt`.
    let (mut touch_mon, touch_rx) = match AdbTouchMonitor::start(&cfg.serial, Some(&cfg.project_root))
    {
        Ok(pair) => pair,
        Err(e) => {
            let msg = format!("启动外部触控监听失败: {e}");
            emit_log(format!("[REC] [ERROR] {msg}"));
            running.store(false, Ordering::SeqCst);
            let _ = tx.send(LiveRecorderEvent::Stopped {
                session_dir: None,
                reason: msg,
                tap_count: 0,
                keyframe_count: 0,
            });
            return;
        }
    };
    let tinfo = touch_mon.device_info().clone();
    let touch_desc = format!(
        "{} ({}, {}x{}@{}°)",
        tinfo.name, tinfo.event_path, tinfo.screen_w, tinfo.screen_h, tinfo.rotation_deg
    );
    let _ = tx.send(LiveRecorderEvent::TouchDevice(touch_desc.clone()));
    emit_log(format!(
        "[REC] 触控监听就绪: {touch_desc} — 请直接在模拟器窗口手动打本"
    ));

    // 3. Create recording directory & async disk-writer thread.
    let started_unix = now_unix_secs();
    let slug = sanitize_slug(&cfg.quest_hint);
    let session_id = format!("{}_{}", format_cst_compact(started_unix), slug);
    let session_dir = recordings_root(&cfg.project_root).join(&session_id);
    let frames_dir = session_dir.join("frames");
    if let Err(e) = fs::create_dir_all(&frames_dir) {
        let msg = format!("创建录制目录失败: {e}");
        emit_log(format!("[REC] [ERROR] {msg}"));
        touch_mon.stop();
        running.store(false, Ordering::SeqCst);
        let _ = tx.send(LiveRecorderEvent::Stopped {
            session_dir: None,
            reason: msg,
            tap_count: 0,
            keyframe_count: 0,
        });
        return;
    }

    let mut manifest = RawRecordingManifest {
        version: RECORDING_FORMAT_VERSION,
        session_id: session_id.clone(),
        started_unix,
        finished_unix: None,
        account: cfg.account.clone(),
        serial: cfg.serial.clone(),
        touch_device_name: tinfo.name.clone(),
        quest_hint: cfg.quest_hint.clone(),
        mystic_code_id: cfg.mystic_code_id,
        mystic_code_lv: cfg.mystic_code_lv,
        formation_frontline: Vec::new(),
        keyframes: Vec::new(),
        raw_events: Vec::new(),
    };
    let _ = save_raw_manifest(&session_dir, &manifest);

    let (disk_tx, disk_rx) = mpsc::channel::<DiskJob>();
    let writer_handle = thread::spawn(move || {
        while let Ok(job) = disk_rx.recv() {
            match job {
                DiskJob::SaveFrame { path, image } => {
                    if let Err(e) = image.save(&path) {
                        warn!(path = %path.display(), error = %e, "save_recording_frame_failed");
                    }
                }
                DiskJob::SaveManifest { dir, manifest } => {
                    if let Err(e) = save_raw_manifest(&dir, &manifest) {
                        warn!(dir = %dir.display(), error = %e, "save_recording_manifest_failed");
                    }
                }
            }
        }
    });

    // 4. Lightweight template detector for passive keyframe sampling (zero Vision OCR).
    let detect = Detect::from_dir(&cfg.assets_dir);
    let mut pending_down: Option<(TouchDownEvent, Option<Arc<RgbImage>>)> = None;
    let mut last_passive_check = Instant::now() - Duration::from_secs(1);
    let mut last_phase = PassivePhase::Other;
    let mut last_skill_kf_at = Instant::now() - Duration::from_secs(10);
    let mut last_cmd_kf_at = Instant::now() - Duration::from_secs(10);
    let mut last_formation_kf_at = Instant::now() - Duration::from_secs(10);
    let mut last_result_kf_at = Instant::now() - Duration::from_secs(10);
    let mut saw_non_skill_since_skill_kf = true;
    let mut stop_reason = "手动停止录制".to_string();

    let grab_frame = |adb_fb: &mut Option<AdbDevice>| -> Option<Arc<RgbImage>> {
        if let Some(ref stream) = live_stream {
            if let Some((_, img)) = stream.latest() {
                return Some(img);
            }
        }
        if let Some(adb) = adb_fb.as_mut() {
            if let Ok(img) = adb.screenshot() {
                let _ = tx.send(LiveRecorderEvent::RawFrame(img.clone()));
                return Some(Arc::new(img));
            }
        }
        None
    };

    while running.load(Ordering::SeqCst) {
        // Drain touch events with a short timeout so passive keyframe checks stay timely.
        match touch_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(TouchMonitorEvent::Down(down)) => {
                // Capture pre-tap frame IMMEDIATELY before game reacts to the click.
                let pre = grab_frame(&mut adb_fallback);
                pending_down = Some((down, pre));
            }
            Ok(TouchMonitorEvent::Up(up)) => {
                let pre_img = pending_down
                    .take()
                    .and_then(|(_, img)| img)
                    .or_else(|| grab_frame(&mut adb_fallback));
                let seq = manifest.raw_events.len() + 1;
                let pre_rel = if let Some(img) = pre_img {
                    let rel = format!("frames/tap_{seq:04}.png");
                    let _ = disk_tx.send(DiskJob::SaveFrame {
                        path: session_dir.join(&rel),
                        image: img,
                    });
                    Some(rel)
                } else {
                    None
                };
                manifest.raw_events.push(RawTapEvent {
                    seq,
                    ts_ms: up.ts_ms,
                    lx: up.lx,
                    ly: up.ly,
                    end_lx: up.end_lx,
                    end_ly: up.end_ly,
                    duration_ms: up.duration_ms,
                    is_swipe: up.is_swipe,
                    pre_frame_file: pre_rel,
                });
                let _ = tx.send(LiveRecorderEvent::TapCaptured {
                    seq,
                    lx: up.lx,
                    ly: up.ly,
                    is_swipe: up.is_swipe,
                    total_taps: manifest.raw_events.len(),
                    total_keyframes: manifest.keyframes.len(),
                });
                if seq % 4 == 0 {
                    let _ = disk_tx.send(DiskJob::SaveManifest {
                        dir: session_dir.clone(),
                        manifest: manifest.clone(),
                    });
                }
            }
            Ok(TouchMonitorEvent::Disconnected(reason)) => {
                emit_log(format!("[REC] [WARN] {reason}"));
                stop_reason = reason;
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                stop_reason = "触控监听线程意外退出".to_string();
                break;
            }
        }

        // Passive lightweight keyframe capture every 400ms (pure-graphic checks only, <3ms).
        let passive_interval = if live_stream.is_some() {
            Duration::from_millis(400)
        } else {
            Duration::from_millis(900)
        };
        if last_passive_check.elapsed() >= passive_interval {
            last_passive_check = Instant::now();
            if let Some(frame) = grab_frame(&mut adb_fallback) {
                let phase = detect_passive_phase(&detect, &frame);
                let now_inst = Instant::now();
                let mut record_kf: Option<KeyframeKind> = None;

                match phase {
                    PassivePhase::Formation => {
                        if last_phase != PassivePhase::Formation
                            && last_formation_kf_at.elapsed() >= Duration::from_secs(3)
                        {
                            last_formation_kf_at = now_inst;
                            record_kf = Some(KeyframeKind::Formation);
                        }
                    }
                    PassivePhase::BattleSkill => {
                        // Record a clean turn-start keyframe whenever returning to BattleSkill
                        // after command cards / attack animation / wave transition.
                        if (saw_non_skill_since_skill_kf || manifest.keyframes.is_empty())
                            && last_skill_kf_at.elapsed() >= Duration::from_millis(1800)
                        {
                            saw_non_skill_since_skill_kf = false;
                            last_skill_kf_at = now_inst;
                            record_kf = Some(KeyframeKind::BattleSkillStart);
                        }
                    }
                    PassivePhase::BattleCommand => {
                        saw_non_skill_since_skill_kf = true;
                        let cards_settled = !detect.get_card_color(&frame).contains(&-1);
                        if cards_settled
                            && (last_phase != PassivePhase::BattleCommand
                                || last_cmd_kf_at.elapsed() >= Duration::from_secs(4))
                            && last_cmd_kf_at.elapsed() >= Duration::from_millis(1200)
                        {
                            last_cmd_kf_at = now_inst;
                            record_kf = Some(KeyframeKind::BattleCommand);
                        }
                    }
                    PassivePhase::BattleResult => {
                        saw_non_skill_since_skill_kf = true;
                        if last_phase != PassivePhase::BattleResult
                            && last_result_kf_at.elapsed() >= Duration::from_secs(3)
                        {
                            last_result_kf_at = now_inst;
                            record_kf = Some(KeyframeKind::BattleResult);
                        }
                    }
                    PassivePhase::Other => {
                        // Leaving BattleSkill for > 1.2s (animation / modal / wave clear).
                        if last_phase != PassivePhase::BattleSkill
                            && last_skill_kf_at.elapsed() >= Duration::from_millis(1200)
                        {
                            saw_non_skill_since_skill_kf = true;
                        }
                    }
                }
                last_phase = phase;

                if let Some(kind) = record_kf {
                    let kseq = manifest.keyframes.len() + 1;
                    let prefix = match kind {
                        KeyframeKind::Formation => "kf_formation",
                        KeyframeKind::BattleSkillStart => "kf_skill",
                        KeyframeKind::BattleCommand => "kf_cmd",
                        KeyframeKind::BattleResult => "kf_result",
                        KeyframeKind::BattleDefeat => "kf_defeat",
                    };
                    let rel = format!("frames/{prefix}_{kseq:04}.png");
                    let _ = disk_tx.send(DiskJob::SaveFrame {
                        path: session_dir.join(&rel),
                        image: frame,
                    });
                    manifest.keyframes.push(TurnKeyframeMeta {
                        seq: kseq,
                        ts_ms: now_unix_ms(),
                        kind,
                        frame_file: rel,
                    });
                    let _ = tx.send(LiveRecorderEvent::KeyframeCaptured {
                        kind,
                        total_keyframes: manifest.keyframes.len(),
                    });
                    let _ = disk_tx.send(DiskJob::SaveManifest {
                        dir: session_dir.clone(),
                        manifest: manifest.clone(),
                    });
                }
            }
        }
    }

    // 5. Clean shutdown: stop touch monitor, flush final manifest, join disk writer.
    touch_mon.stop();
    drop(scrcpy_device);
    manifest.finished_unix = Some(now_unix_secs());
    let tap_count = manifest.raw_events.len();
    let keyframe_count = manifest.keyframes.len();
    let _ = disk_tx.send(DiskJob::SaveManifest {
        dir: session_dir.clone(),
        manifest,
    });
    drop(disk_tx);
    let _ = writer_handle.join();

    info!(
        session = %session_id,
        taps = tap_count,
        keyframes = keyframe_count,
        "manual_recording_stopped"
    );
    emit_log(format!(
        "[REC] 录制结束 ({stop_reason})：已保存 {tap_count} 次点击与 {keyframe_count} 张关键帧 -> {}",
        session_dir.display()
    ));
    running.store(false, Ordering::SeqCst);
    let _ = tx.send(LiveRecorderEvent::Stopped {
        session_dir: Some(session_dir),
        reason: stop_reason,
        tap_count,
        keyframe_count,
    });
}

fn detect_passive_phase(detect: &Detect, frame: &RgbImage) -> PassivePhase {
    // Match `SCREEN_PRIORITY`: exact template probes (`attack`, `formation`) MUST precede
    // heuristic `cardstrip::has_command_cards` so skill/formation screens never false-trigger.
    if detect.hit(frame, "attack").found() {
        return PassivePhase::BattleSkill;
    }
    if detect.find_start(frame).is_some() {
        return PassivePhase::Formation;
    }
    if cardstrip::has_command_cards(frame) {
        return PassivePhase::BattleCommand;
    }
    if detect.hit(frame, "result").found()
        || detect.hit(frame, "bond").found()
        || detect.hit(frame, "exp").found()
    {
        return PassivePhase::BattleResult;
    }
    PassivePhase::Other
}
