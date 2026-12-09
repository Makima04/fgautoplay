//! Manual Battle Recording lifecycle & built-in "战斗复盘" (Human vs AI) Replay Tab.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, CornerRadius, FontId, Frame, Margin, RichText, Stroke, Vec2, pos2,
};
use fgo_detect::Detect;
use fgo_device::{LOGIC_HEIGHT, LOGIC_WIDTH, ScrcpyFrameStream};
use fgo_scene::{
    CeTemplateBank, LiveRecorderEvent, LiveRecordingConfig, OcrRoiConfig, RecordedBattleSession,
    RecordedTurn, RecordingSessionSummary, RosterCache, delete_recorded_session,
    export_session_to_fga, format_cst_pretty, import_external_strategy, list_recorded_sessions,
    load_recorded_session, reconstruct_and_analyze_session, recordings_root,
    render_markdown_report, spawn_live_recorder, tap_markers_for_turn,
};
use image::RgbImage;

use crate::theme::{
    ACCENT_CYAN, ACCENT_GOLD, ACCENT_PURPLE, AMBER_BG, BG_ELEVATED, BG_GILT_TINT, BG_IVORY,
    BG_SURFACE, BORDER_SUBTLE, BRONZE_CORE, BRONZE_TEXT, CARD_ARTS, CARD_BUSTER, CARD_QUICK,
    CINNABAR_BG, CINNABAR_FG, INK_OUTLINE, MALACHITE_BG, MALACHITE_FG, PURPLE_BG, TEXT_MUTED,
    TEXT_ON_ACCENT, TEXT_PRIMARY, TEXT_SECONDARY, TEXT_WHITE, alpha, numeric_text, serif_heading,
    serif_text,
};
use crate::widgets::{
    bronze_gradient_button, card_frame, editorial_card, hairline_divider, outline_bronze_button,
    pill_badge, status_dot_badge,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayFrameMode {
    Skill,
    Command,
    Tap(usize),
}

pub enum RecorderUiSignal {
    LiveStream(ScrcpyFrameStream),
    RawFrame(RgbImage),
    Transport(String),
    Log(String),
    StoppedAndAnalyze,
    StoppedOnly(String),
}

type AnalyzeResult = Result<(PathBuf, RecordedBattleSession, String), String>;

pub struct ReplayUiState {
    pub quest_hint_input: String,
    pub external_import_input: String,
    pub recording_cancel: Option<Arc<AtomicBool>>,
    recording_rx: Option<mpsc::Receiver<LiveRecorderEvent>>,
    pub touch_device_label: String,
    pub recorded_taps: usize,
    pub recorded_keyframes: usize,
    /// `(lx, ly, captured_at, is_swipe)` for live viewport touch ripple visualization.
    pub recent_ripples: Vec<(i32, i32, Instant, bool)>,

    pub analyzing: bool,
    analyze_rx: Option<mpsc::Receiver<AnalyzeResult>>,
    pub run_mcts_in_analysis: bool,
    pub toast: Option<(String, bool, Instant)>,

    pub sessions: Vec<RecordingSessionSummary>,
    pub selected_dir: Option<PathBuf>,
    pub loaded_session: Option<RecordedBattleSession>,
    pub loaded_report_md: String,
    pub selected_turn_idx: usize,
    pub frame_mode: ReplayFrameMode,
    pub show_tap_markers: bool,
    pub show_raw_markdown: bool,

    frame_tex_path: Option<PathBuf>,
    frame_tex: Option<egui::TextureHandle>,
}

impl ReplayUiState {
    pub fn new(project_root: &Path) -> Self {
        let sessions = list_recorded_sessions(&recordings_root(project_root));
        let mut st = Self {
            quest_hint_input: String::new(),
            external_import_input: String::new(),
            recording_cancel: None,
            recording_rx: None,
            touch_device_label: String::new(),
            recorded_taps: 0,
            recorded_keyframes: 0,
            recent_ripples: Vec::new(),
            analyzing: false,
            analyze_rx: None,
            run_mcts_in_analysis: true,
            toast: None,
            sessions,
            selected_dir: None,
            loaded_session: None,
            loaded_report_md: String::new(),
            selected_turn_idx: 0,
            frame_mode: ReplayFrameMode::Skill,
            show_tap_markers: true,
            show_raw_markdown: false,
            frame_tex_path: None,
            frame_tex: None,
        };
        if let Some(first) = st.sessions.first().map(|s| s.dir.clone()) {
            st.select_session(first);
        }
        st
    }

    pub fn is_recording(&self) -> bool {
        self.recording_cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn refresh_sessions(&mut self, project_root: &Path) {
        self.sessions = list_recorded_sessions(&recordings_root(project_root));
        if let Some(ref sel) = self.selected_dir {
            if !self.sessions.iter().any(|s| &s.dir == sel) {
                self.selected_dir = None;
                self.loaded_session = None;
                self.loaded_report_md.clear();
                self.clear_frame_texture();
            }
        }
        if self.selected_dir.is_none() {
            if let Some(first) = self.sessions.first().map(|s| s.dir.clone()) {
                self.select_session(first);
            }
        }
    }

    pub fn select_session(&mut self, dir: PathBuf) {
        self.selected_dir = Some(dir.clone());
        self.selected_turn_idx = 0;
        self.frame_mode = ReplayFrameMode::Skill;
        self.clear_frame_texture();
        match load_recorded_session(&dir) {
            Ok(session) => {
                let md_path = dir.join("report.md");
                self.loaded_report_md = fs::read_to_string(&md_path)
                    .unwrap_or_else(|_| render_markdown_report(&session));
                self.loaded_session = Some(session);
            }
            Err(_) => {
                self.loaded_session = None;
                self.loaded_report_md.clear();
            }
        }
    }

    fn clear_frame_texture(&mut self) {
        self.frame_tex_path = None;
        self.frame_tex = None;
    }

    pub fn start_recording(&mut self, cfg: LiveRecordingConfig) {
        if self.is_recording() {
            return;
        }
        self.recorded_taps = 0;
        self.recorded_keyframes = 0;
        self.touch_device_label.clear();
        self.recent_ripples.clear();
        let (cancel, rx) = spawn_live_recorder(cfg);
        self.recording_cancel = Some(cancel);
        self.recording_rx = Some(rx);
        self.toast = Some((
            "正在连接 Scrcpy 与外部触控监听…".into(),
            true,
            Instant::now(),
        ));
    }

    pub fn stop_recording(&mut self) {
        if let Some(flag) = self.recording_cancel.as_ref() {
            flag.store(false, Ordering::SeqCst);
            self.toast = Some(("正在结束录制并保存帧…".into(), true, Instant::now()));
        }
    }

    pub fn start_analysis(
        &mut self,
        session_dir: PathBuf,
        project_root: PathBuf,
        assets_dir: PathBuf,
        ocr_rois: OcrRoiConfig,
    ) {
        if self.analyzing {
            return;
        }
        let run_mcts = self.run_mcts_in_analysis;
        let (tx, rx) = mpsc::channel();
        self.analyzing = true;
        self.analyze_rx = Some(rx);
        self.toast = Some((
            "正在离线 OCR 解析并运行 AI 影子对比…".into(),
            true,
            Instant::now(),
        ));

        thread::spawn(move || {
            let detect = Detect::from_dir(&assets_dir);
            let ce_bank = CeTemplateBank::load(&assets_dir.join("ce"));
            let ce_opt = if ce_bank.is_empty() {
                None
            } else {
                Some(&ce_bank)
            };
            let roster = RosterCache::load(&project_root.join("config").join("roster.json"));
            let res = reconstruct_and_analyze_session(
                &session_dir,
                &detect,
                &ocr_rois,
                ce_opt,
                Some(&roster),
                run_mcts,
            )
            .map(|(session, md)| (session_dir, session, md))
            .map_err(|e| format!("离线解析失败: {e}"));
            let _ = tx.send(res);
        });
    }

    /// Poll live recording channel and background offline analysis worker.
    /// Returns signals for `FgoApp` (live video stream, transport badge, logs, auto-analysis).
    pub fn poll(
        &mut self,
        project_root: &Path,
        assets_dir: &Path,
        ocr_rois: &OcrRoiConfig,
    ) -> (Vec<RecorderUiSignal>, bool) {
        let mut signals = Vec::new();
        let mut jump_to_replay = false;

        // Expire old viewport touch ripples (> 1.5s).
        self.recent_ripples
            .retain(|(_, _, ts, _)| ts.elapsed() < Duration::from_millis(1500));

        // 1. Drain live recorder events.
        let mut drained = Vec::new();
        if let Some(ref rx) = self.recording_rx {
            while let Ok(ev) = rx.try_recv() {
                drained.push(ev);
            }
        }
        for ev in drained {
            match ev {
                LiveRecorderEvent::LiveStream(stream) => {
                    signals.push(RecorderUiSignal::LiveStream(stream));
                }
                LiveRecorderEvent::RawFrame(img) => {
                    signals.push(RecorderUiSignal::RawFrame(img));
                }
                LiveRecorderEvent::Transport(t) => {
                    signals.push(RecorderUiSignal::Transport(t));
                }
                LiveRecorderEvent::TouchDevice(desc) => {
                    self.touch_device_label = desc;
                    self.toast = Some((
                        "录制已就绪：请直接在模拟器窗口手动操作".into(),
                        true,
                        Instant::now(),
                    ));
                }
                LiveRecorderEvent::TapCaptured {
                    seq,
                    lx,
                    ly,
                    is_swipe,
                    total_taps,
                    total_keyframes,
                } => {
                    self.recorded_taps = total_taps;
                    self.recorded_keyframes = total_keyframes;
                    self.recent_ripples.push((lx, ly, Instant::now(), is_swipe));
                    if self.recent_ripples.len() > 12 {
                        self.recent_ripples.remove(0);
                    }
                    signals.push(RecorderUiSignal::Log(format!(
                        "[REC] #{} {} ({}, {})",
                        seq,
                        if is_swipe { "滑动" } else { "点击" },
                        lx,
                        ly
                    )));
                }
                LiveRecorderEvent::KeyframeCaptured {
                    kind,
                    total_keyframes,
                } => {
                    self.recorded_keyframes = total_keyframes;
                    signals.push(RecorderUiSignal::Log(format!(
                        "[REC] 捕获关键帧 {:?} (共 {} 张)",
                        kind, total_keyframes
                    )));
                }
                LiveRecorderEvent::Log(line) => {
                    signals.push(RecorderUiSignal::Log(line));
                }
                LiveRecorderEvent::Stopped {
                    session_dir,
                    reason,
                    tap_count,
                    keyframe_count,
                } => {
                    self.recording_cancel = None;
                    self.recording_rx = None;
                    self.refresh_sessions(project_root);
                    if let Some(dir) = session_dir {
                        if tap_count > 0 || keyframe_count > 0 {
                            self.selected_dir = Some(dir.clone());
                            self.start_analysis(
                                dir.clone(),
                                project_root.to_path_buf(),
                                assets_dir.to_path_buf(),
                                ocr_rois.clone(),
                            );
                            signals.push(RecorderUiSignal::StoppedAndAnalyze);
                        } else {
                            self.toast = Some((
                                format!("录制已结束（无有效点击/帧）：{reason}"),
                                false,
                                Instant::now(),
                            ));
                            signals.push(RecorderUiSignal::StoppedOnly(reason));
                        }
                    } else {
                        self.toast = Some((reason.clone(), false, Instant::now()));
                        signals.push(RecorderUiSignal::StoppedOnly(reason));
                    }
                }
            }
        }

        // 2. Poll background analysis completion.
        let analysis_done = self
            .analyze_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(res) = analysis_done {
            self.analyzing = false;
            self.analyze_rx = None;
            match res {
                Ok((dir, session, md)) => {
                    let msg = format!(
                        "离线复盘完成：共 {} 回合，发现 {} 处人类/AI 分歧",
                        session.total_turns,
                        session.diverged_turns()
                    );
                    signals.push(RecorderUiSignal::Log(format!("[REPLAY] {msg}")));
                    self.toast = Some((msg, true, Instant::now()));
                    self.selected_dir = Some(dir);
                    self.loaded_session = Some(session);
                    self.loaded_report_md = md;
                    self.selected_turn_idx = 0;
                    self.frame_mode = ReplayFrameMode::Skill;
                    self.clear_frame_texture();
                    self.refresh_sessions(project_root);
                    jump_to_replay = true;
                }
                Err(err) => {
                    signals.push(RecorderUiSignal::Log(format!("[ERROR] [REPLAY] {err}")));
                    self.toast = Some((err, false, Instant::now()));
                }
            }
        }

        if let Some((_, _, ts)) = &self.toast {
            if ts.elapsed() > Duration::from_secs(6) && !self.is_recording() && !self.analyzing {
                self.toast = None;
            }
        }

        (signals, jump_to_replay)
    }

    fn ensure_frame_texture(&mut self, ctx: &egui::Context, abs_path: &Path) {
        if self.frame_tex_path.as_deref() == Some(abs_path) && self.frame_tex.is_some() {
            return;
        }
        self.frame_tex_path = Some(abs_path.to_path_buf());
        self.frame_tex = image::open(abs_path).ok().map(|dyn_img| {
            let rgb = dyn_img.to_rgb8();
            let size = [rgb.width() as usize, rgb.height() as usize];
            let color = egui::ColorImage::from_rgb(size, rgb.as_raw());
            ctx.load_texture("replay_turn_frame", color, egui::TextureOptions::LINEAR)
        });
    }
}

/// Render actions returned from `ui_replay_tab` for `FgoApp` to execute.
pub enum ReplayTabAction {
    None,
    StartRecording,
    StopRecording,
}

impl ReplayUiState {
    pub fn ui_tab(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        project_root: &Path,
        assets_dir: &Path,
        ocr_rois: &OcrRoiConfig,
        other_worker_busy: bool,
    ) -> ReplayTabAction {
        let mut action = ReplayTabAction::None;
        let is_recording = self.is_recording();

        // Top status / toast ribbon if active
        if is_recording || self.analyzing || self.toast.is_some() {
            Frame::new()
                .fill(if is_recording {
                    CINNABAR_BG
                } else {
                    BG_GILT_TINT
                })
                .stroke(Stroke::new(
                    1.0_f32,
                    if is_recording {
                        CINNABAR_FG
                    } else {
                        BRONZE_CORE
                    },
                ))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if is_recording {
                            status_dot_badge(
                                ui,
                                &format!(
                                    "正在录制外部模拟器手打 · {} 次点击 · {} 关键帧",
                                    self.recorded_taps, self.recorded_keyframes
                                ),
                                CINNABAR_FG,
                                BG_IVORY,
                                CINNABAR_FG,
                            );
                            if !self.touch_device_label.is_empty() {
                                ui.label(
                                    RichText::new(&self.touch_device_label)
                                        .size(11.5)
                                        .color(TEXT_SECONDARY),
                                );
                            }
                        } else if self.analyzing {
                            status_dot_badge(
                                ui,
                                "离线分析运行中（Vision OCR + 模拟器重演 + Lookahead）…",
                                BRONZE_TEXT,
                                BG_IVORY,
                                BRONZE_TEXT,
                            );
                        } else if let Some((msg, ok, _)) = &self.toast {
                            ui.label(
                                RichText::new(msg)
                                    .size(12.0)
                                    .color(if *ok { MALACHITE_FG } else { CINNABAR_FG }),
                            );
                        }
                    });
                });
            ui.add_space(10.0);
        }

        let total_avail = ui.available_size();
        let left_w = 296.0_f32.min((total_avail.x * 0.30).max(240.0));
        let right_w = (total_avail.x - left_w - 14.0).max(320.0);

        ui.horizontal_top(|ui| {
            // ================= LEFT COLUMN: Recorder Launcher + Session List =================
            ui.allocate_ui_with_layout(
                Vec2::new(left_w, total_avail.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    editorial_card(ui, Margin::same(12), |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(serif_heading("手动打法录制", 13.8, TEXT_PRIMARY));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("直接在模拟器原窗口手打，自动捕获触控与点击前帧。")
                                .size(11.2)
                                .color(TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        ui.add_enabled(
                            !is_recording,
                            egui::TextEdit::singleline(&mut self.quest_hint_input)
                                .desired_width(ui.available_width())
                                .hint_text("可选副本备注（如 90++ / 魔神柱）"),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if is_recording {
                                let stop_btn = egui::Button::new(
                                    RichText::new("停止录制并分析").strong().color(TEXT_WHITE),
                                )
                                .fill(CINNABAR_FG)
                                .corner_radius(CornerRadius::same(5))
                                .min_size(Vec2::new(ui.available_width(), 30.0));
                                if ui.add(stop_btn).clicked() {
                                    action = ReplayTabAction::StopRecording;
                                }
                            } else if bronze_gradient_button(
                                ui,
                                "开始录制手打",
                                Vec2::new(ui.available_width(), 30.0),
                                !other_worker_busy && !self.analyzing,
                            ) {
                                action = ReplayTabAction::StartRecording;
                            }
                        });
                    });

                    ui.add_space(10.0);

                    editorial_card(ui, Margin::same(12), |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(serif_heading("导入外部方案", 13.5, TEXT_PRIMARY));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("支持 Chaldea 分享链接 / data 串或 FGA AutoSkill 剧本。")
                                .size(11.0)
                                .color(TEXT_SECONDARY),
                        );
                        ui.add_space(6.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.external_import_input)
                                .desired_width(ui.available_width())
                                .hint_text("粘贴 Chaldea 链接 / data=… / FGA 串"),
                        );
                        ui.add_space(6.0);
                        if outline_bronze_button(
                            ui,
                            "导入并生成复盘",
                            Vec2::new(ui.available_width(), 28.0),
                            !self.external_import_input.trim().is_empty(),
                        ) {
                            let raw = self.external_import_input.trim().to_string();
                            let hint = self.quest_hint_input.trim().to_string();
                            match import_external_strategy(
                                project_root,
                                &raw,
                                if hint.is_empty() { None } else { Some(hint.as_str()) },
                            ) {
                                Ok((dir, session, report)) => {
                                    let label = session
                                        .source
                                        .badge_label()
                                        .unwrap_or("外部方案");
                                    self.external_import_input.clear();
                                    self.refresh_sessions(project_root);
                                    self.selected_dir = Some(dir);
                                    self.loaded_session = Some(session);
                                    self.loaded_report_md = report;
                                    self.selected_turn_idx = 0;
                                    self.frame_tex_path = None;
                                    self.frame_tex = None;
                                    self.toast = Some((
                                        format!("已导入「{label}」并生成复盘报告"),
                                        true,
                                        Instant::now(),
                                    ));
                                }
                                Err(err) => {
                                    self.toast = Some((err, false, Instant::now()));
                                }
                            }
                        }
                    });

                    ui.add_space(10.0);

                    card_frame().inner_margin(Margin::same(12)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_min_height((total_avail.y - 310.0).max(160.0));
                        ui.horizontal(|ui| {
                            ui.label(serif_heading(
                                &format!("录制记录 ({})", self.sessions.len()),
                                13.5,
                                TEXT_PRIMARY,
                            ));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("刷新").clicked() {
                                    self.refresh_sessions(project_root);
                                }
                            });
                        });
                        ui.add_space(6.0);
                        hairline_divider(ui);
                        ui.add_space(6.0);

                        if self.sessions.is_empty() {
                            ui.add_space(24.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("暂无录制记录")
                                        .size(12.5)
                                        .color(TEXT_MUTED),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("点击上方「开始录制手打」后\n在模拟器窗口正常打本即可")
                                        .size(11.0)
                                        .color(TEXT_MUTED),
                                );
                            });
                        } else {
                            let mut click_select: Option<PathBuf> = None;
                            egui::ScrollArea::vertical()
                                .id_salt("replay_session_list")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for item in &self.sessions {
                                        let active = self.selected_dir.as_ref() == Some(&item.dir);
                                        let resp = Frame::new()
                                            .fill(if active { BG_GILT_TINT } else { BG_ELEVATED })
                                            .stroke(Stroke::new(
                                                if active { 1.6_f32 } else { 1.1_f32 },
                                                if active { INK_OUTLINE } else { BORDER_SUBTLE },
                                            ))
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(Margin::same(9))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                let title = if item.quest_hint.trim().is_empty() {
                                                    item.session_id.as_str()
                                                } else {
                                                    item.quest_hint.as_str()
                                                };
                                                ui.label(serif_text(title, 12.6, TEXT_PRIMARY));
                                                ui.label(
                                                    RichText::new(format_cst_pretty(item.started_unix))
                                                        .size(10.5)
                                                        .color(TEXT_MUTED),
                                                );
                                                ui.label(
                                                    RichText::new(&item.frontline)
                                                        .size(11.0)
                                                        .color(TEXT_SECONDARY),
                                                );
                                                ui.add_space(4.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    if let Some(badge) = item.source.badge_label() {
                                                        pill_badge(
                                                            ui,
                                                            badge,
                                                            PURPLE_BG,
                                                            ACCENT_PURPLE,
                                                        );
                                                    }
                                                    if item.analyzed {
                                                        pill_badge(
                                                            ui,
                                                            &format!("{}T", item.total_turns),
                                                            BG_ELEVATED,
                                                            TEXT_PRIMARY,
                                                        );
                                                        if item.diverged_turns > 0 {
                                                            pill_badge(
                                                                ui,
                                                                &format!("分歧 {}", item.diverged_turns),
                                                                CINNABAR_BG,
                                                                CINNABAR_FG,
                                                            );
                                                        } else {
                                                            pill_badge(
                                                                ui,
                                                                "与AI一致",
                                                                MALACHITE_BG,
                                                                MALACHITE_FG,
                                                            );
                                                        }
                                                    } else {
                                                        pill_badge(
                                                            ui,
                                                            &format!("待解析·{}点击", item.raw_tap_count),
                                                            AMBER_BG,
                                                            ACCENT_GOLD,
                                                        );
                                                    }
                                                });
                                            })
                                            .response
                                            .interact(egui::Sense::click());
                                        if resp.clicked() {
                                            click_select = Some(item.dir.clone());
                                        }
                                        ui.add_space(6.0);
                                    }
                                });
                            if let Some(dir) = click_select {
                                self.select_session(dir);
                            }
                        }
                    });
                },
            );

            ui.add_space(12.0);

            // ================= RIGHT COLUMN: Session Timeline + Frame + Comparison =================
            ui.allocate_ui_with_layout(
                Vec2::new(right_w, total_avail.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let Some(sel_dir) = self.selected_dir.clone() else {
                        editorial_card(ui, Margin::same(24), |ui| {
                            let h = (total_avail.y - 52.0).max(260.0);
                            ui.set_min_size(Vec2::new((right_w - 50.0).max(260.0), h));
                            ui.vertical_centered(|ui| {
                                ui.add_space((h * 0.36).max(40.0));
                                ui.label(serif_heading("尚未选中录制会话", 16.0, TEXT_PRIMARY));
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("从左侧选择一场手动录制记录，或立即开始新录制以分析人类打法与 AI 策略差异。")
                                        .size(12.2)
                                        .color(TEXT_SECONDARY),
                                );
                            });
                        });
                        return;
                    };

                    // Action bar for selected session
                    let mut trigger_reanalyze = false;
                    let mut trigger_delete = false;

                    card_frame().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let header_title = self
                            .loaded_session
                            .as_ref()
                            .map(|s| {
                                let t = if s.manifest.quest_hint.trim().is_empty() {
                                    s.manifest.session_id.as_str()
                                } else {
                                    s.manifest.quest_hint.as_str()
                                };
                                format!("{t} · {}", s.frontline_summary())
                            })
                            .unwrap_or_else(|| {
                                sel_dir
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("recording")
                                    .to_string()
                            });

                        // Row 1: full session title + optional source badge (no right-aligned collision)
                        ui.horizontal_wrapped(|ui| {
                            ui.label(serif_heading(&header_title, 14.0, TEXT_PRIMARY));
                            if let Some(badge) = self
                                .loaded_session
                                .as_ref()
                                .and_then(|s| s.source.badge_label())
                            {
                                pill_badge(ui, badge, PURPLE_BG, ACCENT_PURPLE);
                            }
                        });

                        ui.add_space(6.0);

                        // Row 2: primary analysis controls on left, export/manage buttons on right
                        ui.horizontal(|ui| {
                            if outline_bronze_button(
                                ui,
                                if self.loaded_session.is_some() {
                                    "重新分析"
                                } else {
                                    "立即离线解析"
                                },
                                Vec2::new(88.0, 25.0),
                                !self.analyzing,
                            ) {
                                trigger_reanalyze = true;
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("删除").clicked() {
                                    trigger_delete = true;
                                }
                                if ui.small_button("打开目录").clicked() {
                                    #[cfg(target_os = "macos")]
                                    {
                                        let _ = Command::new("open").arg(&sel_dir).spawn();
                                    }
                                }
                                if let Some(sess) = &self.loaded_session {
                                    if ui.small_button("复制 FGA 串").clicked() {
                                        let fga = export_session_to_fga(sess);
                                        ctx.copy_text(fga.clone());
                                        self.toast = Some((
                                            format!("已复制 FGA 剧本：{fga}"),
                                            true,
                                            Instant::now(),
                                        ));
                                    }
                                }
                                if !self.loaded_report_md.is_empty()
                                    && ui.small_button("复制报告 MD").clicked()
                                {
                                    ctx.copy_text(self.loaded_report_md.clone());
                                    self.toast = Some((
                                        "已复制完整复盘 Markdown 报告到剪贴板".into(),
                                        true,
                                        Instant::now(),
                                    ));
                                }
                            });
                        });
                    });

                    if trigger_delete {
                        let _ = delete_recorded_session(&sel_dir);
                        self.selected_dir = None;
                        self.loaded_session = None;
                        self.loaded_report_md.clear();
                        self.clear_frame_texture();
                        self.refresh_sessions(project_root);
                        self.toast = Some(("已删除录制目录".into(), true, Instant::now()));
                        return;
                    }
                    if trigger_reanalyze {
                        self.start_analysis(
                            sel_dir,
                            project_root.to_path_buf(),
                            assets_dir.to_path_buf(),
                            ocr_rois.clone(),
                        );
                        return;
                    }

                    ui.add_space(8.0);

                    let Some(session) = self.loaded_session.clone() else {
                        card_frame().show(ui, |ui| {
                            ui.label(
                                RichText::new("该录制尚未完成离线解析，请点击右上角「立即离线解析」。")
                                    .size(12.5)
                                    .color(TEXT_SECONDARY),
                            );
                        });
                        return;
                    };

                    if session.turns.is_empty() {
                        card_frame().show(ui, |ui| {
                            ui.label(
                                RichText::new("本次录制未识别到战斗回合（可能仅录制了非战斗界面）。")
                                    .size(12.5)
                                    .color(TEXT_SECONDARY),
                            );
                        });
                        return;
                    }

                    if self.selected_turn_idx >= session.turns.len() {
                        self.selected_turn_idx = 0;
                    }

                    // Turn timeline selector strip
                    Frame::new()
                        .fill(BG_SURFACE)
                        .stroke(Stroke::new(1.6_f32, INK_OUTLINE))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new("回合轴:")
                                        .size(11.5)
                                        .strong()
                                        .color(TEXT_SECONDARY),
                                );
                                for (idx, t) in session.turns.iter().enumerate() {
                                    let active = idx == self.selected_turn_idx;
                                    let diverged =
                                        t.shadow_ai.as_ref().is_some_and(|a| a.diverged);
                                    let label = format!(
                                        "{} T{} · W{}",
                                        if diverged { "●" } else { "○" },
                                        t.turn_index,
                                        t.state_before.wave
                                    );
                                    let fg = if active {
                                        TEXT_ON_ACCENT
                                    } else if diverged {
                                        CINNABAR_FG
                                    } else {
                                        MALACHITE_FG
                                    };
                                    let bg = if active {
                                        BRONZE_CORE
                                    } else if diverged {
                                        CINNABAR_BG
                                    } else {
                                        MALACHITE_BG
                                    };
                                    let btn = egui::Button::new(RichText::new(label).size(11.5).color(fg))
                                        .fill(bg)
                                        .stroke(Stroke::new(
                                            1.0_f32,
                                            if active { BRONZE_TEXT } else { BORDER_SUBTLE },
                                        ))
                                        .corner_radius(CornerRadius::same(3));
                                    if ui.add(btn).clicked() {
                                        self.selected_turn_idx = idx;
                                        self.frame_mode = ReplayFrameMode::Skill;
                                        self.clear_frame_texture();
                                    }
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.checkbox(&mut self.show_raw_markdown, "报告原文");
                                });
                            });
                        });

                    ui.add_space(8.0);

                    let turn = session.turns[self.selected_turn_idx].clone();
                    let tap_markers = tap_markers_for_turn(&session, &turn);

                    egui::ScrollArea::vertical()
                        .id_salt("replay_turn_workspace")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if self.show_raw_markdown {
                                card_frame().show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(serif_heading("report.md 完整复盘报告", 13.5, TEXT_PRIMARY));
                                    ui.add_space(6.0);
                                    let mut md_copy = self.loaded_report_md.clone();
                                    ui.add(
                                        egui::TextEdit::multiline(&mut md_copy)
                                            .font(egui::TextStyle::Monospace)
                                            .desired_width(ui.available_width())
                                            .desired_rows(26),
                                    );
                                });
                                return;
                            }

                            // 1. Visual Keyframe + Tap Marker Inspector
                            self.ui_turn_frame_card(ui, ctx, &sel_dir, &turn, &tap_markers);
                            ui.add_space(10.0);

                            // 2. Side-by-side Human vs AI Comparison Cards
                            let col_w = ((ui.available_width() - 10.0) * 0.5).max(240.0);
                            ui.horizontal_top(|ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(col_w, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui_human_card(ui, &turn);
                                    },
                                );
                                ui.add_space(10.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(col_w, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui_ai_comparison_card(ui, &turn);
                                    },
                                );
                            });
                        });
                },
            );
        });

        action
    }

    fn ui_turn_frame_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        session_dir: &Path,
        turn: &RecordedTurn,
        tap_markers: &[fgo_scene::RawTapEvent],
    ) {
        card_frame().inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Row 1: Snapshot heading + primary frame switches on left, tap-overlay toggle on right
            ui.horizontal(|ui| {
                ui.label(serif_heading(
                    &format!(
                        "Turn {} · Wave {}/{} 现场快照",
                        turn.turn_index, turn.state_before.wave, turn.state_before.wave_total
                    ),
                    13.2,
                    TEXT_PRIMARY,
                ));
                ui.add_space(8.0);

                if ui
                    .selectable_label(self.frame_mode == ReplayFrameMode::Skill, "技能阶段帧")
                    .clicked()
                {
                    self.frame_mode = ReplayFrameMode::Skill;
                    self.clear_frame_texture();
                }
                if turn.state_before.frame_command.is_some()
                    && ui
                        .selectable_label(
                            self.frame_mode == ReplayFrameMode::Command,
                            "指令卡帧",
                        )
                        .clicked()
                {
                    self.frame_mode = ReplayFrameMode::Command;
                    self.clear_frame_texture();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(&mut self.show_tap_markers, "叠加点击落点");
                });
            });

            // Row 2: Dedicated wrapped strip for per-tap pre-frame chips (zero collision with Row 1)
            if tap_markers.iter().any(|t| t.pre_frame_file.is_some()) {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    ui.label(RichText::new("操作帧:").size(11.0).color(TEXT_MUTED));
                    for (i, tap) in tap_markers.iter().enumerate() {
                        if tap.pre_frame_file.is_some()
                            && ui
                                .selectable_label(
                                    self.frame_mode == ReplayFrameMode::Tap(i),
                                    format!("#{}", i + 1),
                                )
                                .clicked()
                        {
                            self.frame_mode = ReplayFrameMode::Tap(i);
                            self.clear_frame_texture();
                        }
                    }
                });
            }

            let rel_path: Option<&str> = match self.frame_mode {
                ReplayFrameMode::Skill => turn
                    .state_before
                    .frame_skill
                    .as_deref()
                    .or(turn.state_before.frame_command.as_deref()),
                ReplayFrameMode::Command => turn
                    .state_before
                    .frame_command
                    .as_deref()
                    .or(turn.state_before.frame_skill.as_deref()),
                ReplayFrameMode::Tap(i) => tap_markers
                    .get(i)
                    .and_then(|t| t.pre_frame_file.as_deref())
                    .or(turn.state_before.frame_skill.as_deref()),
            };

            if let Some(rel) = rel_path {
                let abs = session_dir.join(rel);
                if abs.is_file() {
                    self.ensure_frame_texture(ctx, &abs);
                }
            }

            if let Some(tex) = &self.frame_tex {
                ui.add_space(6.0);
                let aspect = LOGIC_WIDTH as f32 / LOGIC_HEIGHT as f32;
                let max_w = ui.available_width().min(680.0).max(280.0);
                let h = (max_w / aspect).min(340.0);
                let w = h * aspect;

                ui.vertical_centered(|ui| {
                    let resp = ui.add(
                        egui::Image::new((tex.id(), Vec2::new(w, h)))
                            .corner_radius(CornerRadius::same(4)),
                    );
                    if self.show_tap_markers && !tap_markers.is_empty() {
                        let rect = resp.rect;
                        let sx = rect.width() / LOGIC_WIDTH as f32;
                        let sy = rect.height() / LOGIC_HEIGHT as f32;
                        let painter = ui.painter();
                        for (idx, tap) in tap_markers.iter().enumerate() {
                            let is_focused = self.frame_mode == ReplayFrameMode::Tap(idx);
                            let pt = pos2(
                                rect.left() + tap.lx as f32 * sx,
                                rect.top() + tap.ly as f32 * sy,
                            );
                            let ring_col = if is_focused { CINNABAR_FG } else { ACCENT_CYAN };
                            let r = if is_focused { 13.0 } else { 10.0 };
                            painter.circle_filled(pt, r, alpha(ring_col, 210));
                            painter.circle_stroke(pt, r + 1.5, Stroke::new(1.5_f32, TEXT_WHITE));
                            painter.text(
                                pt,
                                Align2::CENTER_CENTER,
                                format!("{}", idx + 1),
                                FontId::proportional(10.5),
                                TEXT_WHITE,
                            );
                        }
                    }
                });
            }

            // Compact battle state summary strip
            ui.add_space(8.0);
            hairline_divider(ui);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                pill_badge(
                    ui,
                    &format!("暴击星 {}", turn.state_before.stars),
                    BG_GILT_TINT,
                    BRONZE_TEXT,
                );
                for s in &turn.state_before.servants {
                    if s.servant_id > 0 || s.hp > 0 || s.np >= 0 {
                        let nm = if s.name.is_empty() {
                            format!("S{}", s.slot + 1)
                        } else {
                            s.name.chars().take(6).collect()
                        };
                        pill_badge(
                            ui,
                            &format!("{nm} HP:{} NP:{}%", s.hp, s.np),
                            BG_ELEVATED,
                            TEXT_PRIMARY,
                        );
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for e in &turn.state_before.enemies {
                    if e.hp > 0 {
                        let brk = if e.break_bars > 0 {
                            format!(" · Break×{}", e.break_bars)
                        } else {
                            String::new()
                        };
                        pill_badge(
                            ui,
                            &format!("敌{} HP:{} ({}/{}){brk}", e.slot + 1, e.hp, e.np_cur, e.np_max),
                            CINNABAR_BG,
                            CINNABAR_FG,
                        );
                    }
                }
                if let Some(ref h) = turn.state_before.hand {
                    for i in 0..5 {
                        let (lbl, col) = match h.colors[i] {
                            0 => ("A", CARD_ARTS),
                            1 => ("Q", CARD_QUICK),
                            2 => ("B", CARD_BUSTER),
                            _ => ("?", TEXT_MUTED),
                        };
                        pill_badge(
                            ui,
                            &format!("卡{}:S{}{lbl} {}%", i + 1, h.groups[i] + 1, h.crits[i] * 10),
                            alpha(col, 24),
                            col,
                        );
                    }
                }
            });
        });
    }
}

fn ui_human_card(ui: &mut egui::Ui, turn: &RecordedTurn) {
    editorial_card(ui, Margin::same(14), |ui| {
        ui.set_width(ui.available_width());
        ui.label(serif_heading("人类实机打法 & 实战结果", 13.6, TEXT_PRIMARY));
        ui.add_space(8.0);

        ui.label(RichText::new("动作序列").size(11.5).strong().color(TEXT_SECONDARY));
        ui.add_space(4.0);
        if turn.actions.is_empty() {
            ui.label(RichText::new("（本回合未捕获到技能/出卡点击）").size(11.5).color(TEXT_MUTED));
        } else {
            ui.horizontal_wrapped(|ui| {
                for act in &turn.actions {
                    let label = act.compact_label();
                    let (bg, fg) = match act {
                        fgo_scene::SemanticAction::ServantSkill { cancelled: true, .. }
                        | fgo_scene::SemanticAction::MasterSkill { cancelled: true, .. } => {
                            (BG_ELEVATED, TEXT_MUTED)
                        }
                        fgo_scene::SemanticAction::ServantSkill { .. } => {
                            (alpha(ACCENT_CYAN, 24), ACCENT_CYAN)
                        }
                        fgo_scene::SemanticAction::MasterSkill { .. } => {
                            (alpha(ACCENT_PURPLE, 24), ACCENT_PURPLE)
                        }
                        fgo_scene::SemanticAction::SelectCards { .. } => {
                            (BG_GILT_TINT, BRONZE_TEXT)
                        }
                        fgo_scene::SemanticAction::PeekCards => {
                            (alpha(ACCENT_GOLD, 24), ACCENT_GOLD)
                        }
                        _ => (BG_ELEVATED, TEXT_SECONDARY),
                    };
                    pill_badge(ui, &label, bg, fg);
                }
            });
        }

        ui.add_space(10.0);
        hairline_divider(ui);
        ui.add_space(8.0);
        ui.label(RichText::new("实战实际结果（跨回合观测）").size(11.5).strong().color(TEXT_SECONDARY));
        ui.add_space(4.0);
        if let Some(ref out) = turn.outcome {
            ui.horizontal_wrapped(|ui| {
                if out.wave_cleared {
                    pill_badge(ui, "本回合已清波", MALACHITE_BG, MALACHITE_FG);
                } else {
                    pill_badge(ui, "未清波", BG_ELEVATED, TEXT_SECONDARY);
                }
                if let Some(dmg) = out.total_observed_damage {
                    pill_badge(ui, &format!("实测掉血 {dmg}"), BG_GILT_TINT, BRONZE_TEXT);
                }
                if let Some(stars) = out.stars_after {
                    pill_badge(ui, &format!("下回合星 {stars}"), BG_ELEVATED, TEXT_PRIMARY);
                }
            });
            ui.add_space(4.0);
            let np_parts: Vec<String> = (0..3)
                .filter_map(|i| {
                    out.servant_np_after[i].map(|after| match out.servant_np_delta[i] {
                        Some(d) => format!("S{}→{}%({:+})", i + 1, after, d),
                        None => format!("S{}→{}%", i + 1, after),
                    })
                })
                .collect();
            if !np_parts.is_empty() {
                ui.label(numeric_text(
                    &format!("下回合 NP: {}", np_parts.join("  ·  ")),
                    11.5,
                    TEXT_PRIMARY,
                ));
            }
        } else {
            ui.label(RichText::new("无下回合观测数据").size(11.5).color(TEXT_MUTED));
        }
    });
}

fn ui_ai_comparison_card(ui: &mut egui::Ui, turn: &RecordedTurn) {
    editorial_card(ui, Margin::same(14), |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(serif_heading("AI 影子策略 & 物理误差", 13.6, TEXT_PRIMARY));
            if let Some(ref ai) = turn.shadow_ai {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ai.diverged {
                        pill_badge(ui, "策略分歧", CINNABAR_BG, CINNABAR_FG);
                    } else {
                        pill_badge(ui, "策略一致", MALACHITE_BG, MALACHITE_FG);
                    }
                });
            }
        });
        ui.add_space(8.0);

        let Some(ref ai) = turn.shadow_ai else {
            ui.label(RichText::new("尚未运行 AI 影子分析").size(11.5).color(TEXT_MUTED));
            return;
        };

        // Lookahead recommendation
        ui.label(RichText::new("Lookahead (Beam Search) 建议").size(11.5).strong().color(ACCENT_CYAN));
        ui.add_space(3.0);
        let la_skills = if ai.lookahead_skills.is_empty() {
            "不放技能".to_string()
        } else {
            ai.lookahead_skills.join(" → ")
        };
        let la_cards = ai.lookahead_cards.as_deref().unwrap_or("—");
        ui.label(RichText::new(format!("技能: {la_skills}  |  选卡: {la_cards}")).size(11.8).color(TEXT_PRIMARY));
        if !ai.lookahead_summary.is_empty() {
            ui.label(RichText::new(&ai.lookahead_summary).size(10.8).color(TEXT_MUTED));
        }

        // MCTS recommendation
        if !ai.mcts_summary.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Determinized MCTS 建议").size(11.5).strong().color(ACCENT_PURPLE));
            ui.add_space(3.0);
            let m_skills = if ai.mcts_skills.is_empty() {
                "不放技能".to_string()
            } else {
                ai.mcts_skills.join(" → ")
            };
            let m_cards = ai.mcts_cards.as_deref().unwrap_or("—");
            ui.label(
                RichText::new(format!("技能: {m_skills}  |  选卡: {m_cards}  ({})", ai.mcts_summary))
                    .size(11.5)
                    .color(TEXT_PRIMARY),
            );
        }

        // Physics simulator check
        ui.add_space(8.0);
        hairline_divider(ui);
        ui.add_space(8.0);
        ui.label(RichText::new("BattleSimEnv 物理校准（按人类动作重演）").size(11.5).strong().color(TEXT_SECONDARY));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(pred) = ai.human_sim_pred_damage {
                pill_badge(ui, &format!("模拟预测伤 {pred}"), BG_ELEVATED, TEXT_PRIMARY);
            }
            if let Some(act) = ai.actual_damage {
                pill_badge(ui, &format!("实测伤害 {act}"), BG_GILT_TINT, BRONZE_TEXT);
            }
            if let Some(err) = ai.damage_error_pct {
                let (bg, fg) = if err.abs() >= 15.0 {
                    (CINNABAR_BG, CINNABAR_FG)
                } else {
                    (MALACHITE_BG, MALACHITE_FG)
                };
                pill_badge(ui, &format!("误差 {err:+.1}%"), bg, fg);
            }
        });
        if let Some(pred_np) = ai.human_sim_pred_np_after {
            ui.add_space(3.0);
            ui.label(numeric_text(
                &format!(
                    "模拟下回合 NP: S1={}% · S2={}% · S3={}%",
                    pred_np[0], pred_np[1], pred_np[2]
                ),
                11.2,
                TEXT_SECONDARY,
            ));
        }

        if !ai.notes.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new("诊断要点").size(11.5).strong().color(BRONZE_TEXT));
            for note in &ai.notes {
                ui.label(RichText::new(format!("• {note}")).size(11.3).color(TEXT_PRIMARY));
            }
        }
    });
}
