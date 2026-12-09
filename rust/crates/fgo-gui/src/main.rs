//! FGA — Native Rust FGO April Fools / Riyo Manga desktop workbench built with eframe / egui.

mod auto_raise_tab;
mod class_icons;
mod config_store;
mod icon_store;
mod mystic_code_ui;
mod pipeline_tab;
mod replay_tab;
mod roster_ui;
mod support_tab;
mod theme;
mod viewport;
mod widgets;
mod worker;

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use fgo_detect::{SCREEN_PRIORITY, Screen};
use fgo_device::{AdbDevice, DeviceIo, ScrcpyFrameStream};
use fgo_scene::{
    ApplePolicy, AutoRaiseConfig, ChaldeaGateScope, EnhanceDb, LiveRecordingConfig, OcrRoiConfig,
    PipelineConfig, QuestNavMode, RegressionMeta, RoiTarget, RunRecordStore, SceneConfig,
    StoryProgressTracker, SupportConfig, TickResult, export_regression_pack, ocr_image,
    ocr_screen::classify_ocr_boxes_for_mode, resolve_support_alias_and_class,
};
use image::RgbImage;

use crate::auto_raise_tab::AutoRaiseLiveState;
use crate::class_icons::{ClassFilter, RarityFilter};
use crate::config_store::UiSettings;
use crate::icon_store::IconStore;
use crate::mystic_code_ui::MysticCodeUiState;
use crate::replay_tab::{RecorderUiSignal, ReplayTabAction, ReplayUiState};
use crate::roster_ui::RosterUiState;
use crate::theme::{
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_BLUE_TEXT, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED,
    AHOGE_GOLD, AMBER_BG, BG_CANVAS, BG_CHROME, BG_ELEVATED, BG_SURFACE, BLUE_BG, GREEN_BG,
    HALFTONE_DOT, INK_OUTLINE, RED_BG, SHADOW_HARD, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
    apply_chaldea_theme, install_cjk_font, numeric_text, sans_job, serif_heading,
};
use crate::widgets::{
    ComicIcon, accent_outline_button, card_frame, comic_titled_card, danger_button,
    hairline_divider, nav_rail_item, paint_manga_halftone, pill_badge, primary_button,
    secondary_button, segmented_option, status_dot_badge, sticker_badge, ui_battle_hud,
};
use crate::worker::{IdlePreviewHandle, WorkerEvent, compact_transport_badge};

const MAX_LOGS: usize = 500;
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app_icon.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Dashboard,
    Pipeline,
    AutoRaise,
    Replay,
    Config,
    Logs,
}

impl ActiveTab {
    fn title(self) -> &'static str {
        match self {
            ActiveTab::Dashboard => "控制台",
            ActiveTab::Pipeline => "一条龙队列",
            ActiveTab::AutoRaise => "从者自动养成",
            ActiveTab::Replay => "战斗复盘与录制",
            ActiveTab::Config => "编队与配置",
            ActiveTab::Logs => "运行日志",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigSubTab {
    Support,
    Assets,
    Device,
}

pub(crate) struct FgoApp {
    pub(crate) project_root: PathBuf,
    pub(crate) ui_settings: UiSettings,
    pub(crate) active_transport: String,
    pub(crate) assets_dir: String,
    pub(crate) scene_cfg: SceneConfig,
    pub(crate) support_cfg: SupportConfig,
    pub(crate) servant_names_text: String,
    tab: ActiveTab,
    config_sub: ConfigSubTab,
    log_filter: String,
    pub(crate) save_toast: Option<String>,
    pub(crate) diag_toast: Option<(String, Instant)>,

    pub(crate) ocr_rois: OcrRoiConfig,
    pub(crate) story_progress: StoryProgressTracker,
    pub(crate) pipeline_cfg: PipelineConfig,
    pub(crate) run_records: RunRecordStore,
    pub(crate) enhance_db: EnhanceDb,
    pub(crate) auto_raise_cfg: AutoRaiseConfig,
    pub(crate) auto_raise_search: String,
    pub(crate) auto_raise_only_dex: bool,
    pub(crate) auto_raise_rarity_filter: RarityFilter,
    pub(crate) auto_raise_class_filter: ClassFilter,
    pub(crate) auto_raise_live: AutoRaiseLiveState,
    pub(crate) icon_store: IconStore,
    app_icon_tex: Option<egui::TextureHandle>,
    fonts_ready: Arc<AtomicBool>,
    screenshot_dump_path: Option<PathBuf>,
    screenshot_wait_live: bool,
    screenshot_wait_start: Instant,
    screenshot_frames_after_fonts: u32,
    screenshot_requested: bool,
    pub(crate) auto_preview_enabled: bool,
    pub(crate) idle_preview: Option<IdlePreviewHandle>,
    pub(crate) idle_preview_retry_at: Option<Instant>,
    pub(crate) preview_connecting: bool,
    pub(crate) preview_error: Option<String>,
    pub(crate) preview_error_logged: bool,
    pub(crate) account_name: String,
    pub(crate) mc_ui: MysticCodeUiState,
    pub(crate) roster_ui: RosterUiState,
    pub(crate) replay_ui: ReplayUiState,
    pub(crate) roi_edit_mode: bool,
    pub(crate) roi_target: RoiTarget,
    pub(crate) roi_drag_start: Option<(u32, u32)>,
    pub(crate) roi_drag_cur: Option<(u32, u32)>,
    pub(crate) roi_test_result: Option<String>,
    pub(crate) roi_toast: Option<String>,
    pub(crate) hover_logic_pos: Option<(u32, u32)>,

    pub(crate) worker_cancel: Option<Arc<AtomicBool>>,
    pub(crate) rx: Option<mpsc::Receiver<WorkerEvent>>,
    pub(crate) live_stream: Option<ScrcpyFrameStream>,
    pub(crate) last_frame: Option<Arc<RgbImage>>,
    pub(crate) last_frame_seq: u64,
    pub(crate) preview_fps: f32,
    pub(crate) fps_frames: u32,
    pub(crate) fps_window_start: Instant,
    pub(crate) texture: Option<egui::TextureHandle>,
    pub(crate) last_tick: Option<TickResult>,
    pub(crate) last_stop_reason: Option<String>,
    pub(crate) regression_rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    logs: VecDeque<String>,
    pub(crate) status_line: String,
}

fn load_window_icon() -> Option<Arc<egui::IconData>> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }))
}

fn load_brand_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    let color_img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    Some(ctx.load_texture(
        "fga_brand_icon",
        color_img,
        egui::TextureOptions::LINEAR,
    ))
}

impl FgoApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let project_root = detect_project_root();
        apply_chaldea_theme(&cc.egui_ctx);
        let fonts_ready = install_cjk_font(&cc.egui_ctx, project_root.clone());
        let app_icon_tex = load_brand_icon_texture(&cc.egui_ctx);
        let screenshot_dump_path = std::env::var("FGO_GUI_DUMP_SCREENSHOT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let screenshot_wait_live = std::env::var("FGO_GUI_WAIT_LIVE_FRAME")
            .map(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let no_auto_preview = std::env::var("FGO_GUI_NO_AUTO_PREVIEW")
            .map(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let auto_preview_enabled = !no_auto_preview
            && (screenshot_dump_path.is_none() || screenshot_wait_live);
        let assets_dir = project_root
            .join("assets")
            .join("cn")
            .display()
            .to_string();
        let support_path = project_root.join("config").join("support.json");
        let support_cfg = SupportConfig::load(&support_path);
        let ocr_rois_path = project_root.join("config").join("ocr_rois.json");
        let ocr_rois = OcrRoiConfig::load(&ocr_rois_path);
        let ui_settings_path = project_root.join("config").join("ui_settings.json");
        let ui_settings = UiSettings::load(&ui_settings_path);
        let mut scene_cfg = SceneConfig::default();
        ui_settings.apply_to_scene(&mut scene_cfg);

        let story_progress = StoryProgressTracker::load(
            &project_root.join("data").join("quests").join("main"),
            Some(project_root.join("config").join("story_progress.json")),
        );
        let pipeline_cfg = PipelineConfig::load(&project_root.join("config").join("pipeline.json"));
        let run_records = RunRecordStore::load(&project_root.join("config").join("run_records.json"));
        let enhance_db = EnhanceDb::load(&project_root.join("data").join("enhance_materials_cn.json"));
        let auto_raise_cfg =
            AutoRaiseConfig::load(&project_root.join("config").join("auto_raise.json"));
        let account_name = story_progress.active_account().to_string();
        let servant_names_text = if support_cfg.servant_names.is_empty() {
            support_cfg.servant_name.clone()
        } else {
            support_cfg.servant_names.join(", ")
        };

        let mut logs = VecDeque::with_capacity(MAX_LOGS);
        logs.push_back(format!(
            "[INIT] 项目目录: {} | 强化素材库: {} 名从者",
            project_root.display(),
            enhance_db.len()
        ));

        thread::spawn(|| {
            fgo_scene::vision_ocr::warmup_vision_ocr();
        });

        let tab_env = std::env::var("FGO_GUI_INITIAL_TAB")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let (initial_tab, initial_sub) = match tab_env.as_str() {
            "replay" | "record" => (ActiveTab::Replay, ConfigSubTab::Support),
            "auto_raise" | "raise" => (ActiveTab::AutoRaise, ConfigSubTab::Support),
            "pipeline" => (ActiveTab::Pipeline, ConfigSubTab::Support),
            "support" | "config" => (ActiveTab::Config, ConfigSubTab::Support),
            "assets" => (ActiveTab::Config, ConfigSubTab::Assets),
            "device" => (ActiveTab::Config, ConfigSubTab::Device),
            "logs" => (ActiveTab::Logs, ConfigSubTab::Support),
            _ => (ActiveTab::Dashboard, ConfigSubTab::Support),
        };

        let mc_ui = MysticCodeUiState::new(&project_root);
        let roster_ui = RosterUiState::new(&project_root);
        let replay_ui = ReplayUiState::new(&project_root);
        let icon_store = IconStore::new(&project_root);
        Self {
            project_root,
            ui_settings,
            active_transport: String::new(),
            assets_dir,
            scene_cfg,
            support_cfg,
            servant_names_text,
            tab: initial_tab,
            config_sub: initial_sub,
            log_filter: String::new(),
            save_toast: None,
            diag_toast: None,
            ocr_rois,
            story_progress,
            pipeline_cfg,
            run_records,
            enhance_db,
            auto_raise_cfg,
            auto_raise_search: String::new(),
            auto_raise_only_dex: true,
            auto_raise_rarity_filter: RarityFilter::All,
            auto_raise_class_filter: ClassFilter::All,
            auto_raise_live: AutoRaiseLiveState::default(),
            icon_store,
            app_icon_tex,
            fonts_ready,
            screenshot_dump_path,
            screenshot_wait_live,
            screenshot_wait_start: Instant::now(),
            screenshot_frames_after_fonts: 0,
            screenshot_requested: false,
            auto_preview_enabled,
            idle_preview: None,
            idle_preview_retry_at: None,
            preview_connecting: false,
            preview_error: None,
            preview_error_logged: false,
            account_name,
            mc_ui,
            roster_ui,
            replay_ui,
            roi_edit_mode: false,
            roi_target: RoiTarget::ServantNp(2),
            roi_drag_start: None,
            roi_drag_cur: None,
            roi_test_result: None,
            roi_toast: None,
            hover_logic_pos: None,
            worker_cancel: None,
            rx: None,
            live_stream: None,
            last_frame: None,
            last_frame_seq: 0,
            preview_fps: 0.0,
            fps_frames: 0,
            fps_window_start: Instant::now(),
            texture: None,
            last_tick: None,
            last_stop_reason: None,
            regression_rx: None,
            logs,
            status_line: "待机就绪".to_string(),
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.worker_cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.replay_ui.is_recording()
    }

    pub(crate) fn start_manual_recording(&mut self) {
        if self.is_running()
            || self.is_recording()
            || self.mc_ui.is_scanning()
            || self.roster_ui.is_scanning()
        {
            return;
        }
        self.stop_idle_preview_sync();
        self.persist_ui_settings();
        self.last_stop_reason = None;
        self.active_transport.clear();
        self.status_line = "手打录制中".to_string();
        let account = if self.account_name.trim().is_empty() {
            "default".to_string()
        } else {
            self.account_name.trim().to_string()
        };
        let cfg = LiveRecordingConfig {
            project_root: self.project_root.clone(),
            assets_dir: PathBuf::from(self.assets_dir.trim()),
            serial: self.ui_settings.serial.trim().to_string(),
            account,
            use_scrcpy: self.ui_settings.use_scrcpy,
            quest_hint: self.replay_ui.quest_hint_input.trim().to_string(),
            mystic_code_id: None,
            mystic_code_lv: None,
        };
        self.replay_ui.start_recording(cfg);
    }

    pub(crate) fn stop_manual_recording(&mut self) {
        if self.is_recording() {
            self.status_line = "正在停止录制并分析…".to_string();
            self.replay_ui.stop_recording();
        }
    }

    fn poll_recording(&mut self, ctx: &egui::Context) {
        let assets = PathBuf::from(self.assets_dir.trim());
        let (signals, jump_to_replay) =
            self.replay_ui
                .poll(&self.project_root, &assets, &self.ocr_rois);
        for sig in signals {
            match sig {
                RecorderUiSignal::LiveStream(stream) => {
                    self.live_stream = Some(stream);
                    self.last_frame_seq = 0;
                    self.fps_frames = 0;
                    self.preview_fps = 0.0;
                    self.fps_window_start = Instant::now();
                }
                RecorderUiSignal::RawFrame(img) => {
                    self.upload_texture(ctx, &img);
                    self.last_frame = Some(Arc::new(img));
                }
                RecorderUiSignal::Transport(t) => self.active_transport = t,
                RecorderUiSignal::Log(line) => self.push_log(line),
                RecorderUiSignal::StoppedAndAnalyze => {
                    self.live_stream = None;
                    self.preview_fps = 0.0;
                    self.active_transport.clear();
                    self.idle_preview_retry_at = Some(Instant::now() + Duration::from_millis(350));
                    self.status_line = "离线复盘分析中…".to_string();
                }
                RecorderUiSignal::StoppedOnly(reason) => {
                    self.live_stream = None;
                    self.preview_fps = 0.0;
                    self.active_transport.clear();
                    self.idle_preview_retry_at = Some(Instant::now() + Duration::from_millis(350));
                    self.status_line = format!("录制已停止 · {reason}");
                }
            }
        }
        if jump_to_replay {
            self.status_line = "复盘分析完成".to_string();
            self.tab = ActiveTab::Replay;
        }
    }

    pub(crate) fn persist_ui_settings(&mut self) {
        self.ui_settings.sync_from_scene(&self.scene_cfg);
        let path = self.project_root.join("config").join("ui_settings.json");
        if let Err(e) = self.ui_settings.save(&path) {
            self.push_log(format!("[ERROR] 保存界面配置失败: {e}"));
        }
    }

    pub(crate) fn push_log(&mut self, msg: impl Into<String>) {
        if self.logs.len() >= MAX_LOGS {
            self.logs.pop_front();
        }
        self.logs.push_back(msg.into());
    }

    fn copy_recent_logs(&mut self, ctx: &egui::Context, n: usize) {
        let start = self.logs.len().saturating_sub(n);
        let text = self
            .logs
            .iter()
            .skip(start)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        ctx.copy_text(text);
        self.diag_toast = Some((
            format!("已复制最近 {} 行日志", self.logs.len().min(n)),
            Instant::now(),
        ));
    }

    fn open_logs_dir(&mut self) {
        let log_dir = self.project_root.join("logs");
        let _ = fs::create_dir_all(&log_dir);
        #[cfg(target_os = "macos")]
        {
            let _ = Command::new("open").arg(&log_dir).spawn();
        }
        self.diag_toast = Some(("已打开 logs 目录".into(), Instant::now()));
    }

    pub(crate) fn export_current_regression_pack(&mut self) {
        if self.regression_rx.is_some() {
            return;
        }
        let Some(frame) = self.last_frame.clone() else {
            self.diag_toast = Some(("暂无画面帧可导出".into(), Instant::now()));
            return;
        };
        let pack_root = self.project_root.join("artifacts").join("regression");
        let account = self.account_name.clone();
        let (flow_state, detected_screen, act, detail) = match &self.last_tick {
            Some(t) => (t.state.clone(), t.screen, t.act.clone(), t.detail.clone()),
            None => (
                "Init".to_string(),
                Screen::Unknown,
                "manual_capture".to_string(),
                String::new(),
            ),
        };
        let stop_reason = self.last_stop_reason.clone();
        let nav_mode = self.scene_cfg.nav_mode;
        let start = self.logs.len().saturating_sub(20);
        let recent_logs: Vec<String> = self.logs.iter().skip(start).cloned().collect();

        let (tx, rx) = mpsc::channel();
        self.regression_rx = Some(rx);
        self.diag_toast = Some(("正在提取 OCR 并打包回归样本…".into(), Instant::now()));
        thread::spawn(move || {
            let boxes = ocr_image(&frame);
            let hit = classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, nav_mode);
            let meta = RegressionMeta::from_live(
                account,
                flow_state,
                detected_screen,
                hit.as_ref(),
                act,
                detail,
                stop_reason,
                recent_logs,
            );
            let res = export_regression_pack(&pack_root, &frame, &boxes, &meta)
                .map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
    }

    fn poll_regression_export(&mut self) {
        let result = self
            .regression_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some(res) = result {
            self.regression_rx = None;
            match res {
                Ok(dir) => {
                    let name = dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("regression");
                    self.push_log(format!("[DIAG] 已导出回归样本包: {}", dir.display()));
                    self.diag_toast = Some((format!("已导出样本: {name}"), Instant::now()));
                }
                Err(err) => {
                    self.push_log(format!("[ERROR] 导出回归样本失败: {err}"));
                    self.diag_toast = Some(("导出回归样本失败".into(), Instant::now()));
                }
            }
        }
    }

    pub(crate) fn send_manual_tap(&mut self, lx: i32, ly: i32) {
        let serial = self.ui_settings.serial.trim().to_string();
        if let Some(handle) = &self.idle_preview {
            if handle.connected && handle.tap_tx.send((lx, ly)).is_ok() {
                self.push_log(format!("[MANUAL] 透传点击 ({lx}, {ly}) -> {serial} (直连)"));
                return;
            }
        }
        let root = self.project_root.clone();
        self.push_log(format!("[MANUAL] 透传点击 ({lx}, {ly}) -> {serial}"));
        thread::spawn(move || {
            let mut adb = AdbDevice::new(&serial, Some(&root));
            if adb.connect().is_ok() {
                let _ = adb.tap(lx, ly);
            }
        });
    }

    // -----------------------------------------------------------------------
    // Left Navigation Rail (188px — Operations / Setup & Diagnostics + Device Chip)
    // -----------------------------------------------------------------------

    fn ui_left_rail(&mut self, ctx: &egui::Context, is_running: bool) {
        let is_recording = self.is_recording();
        let pipe_badge = format!(
            "{}/{}",
            self.pipeline_cfg.enabled_count(),
            self.pipeline_cfg.tasks.len()
        );
        let raise_badge = match (
            self.auto_raise_cfg.raise_level,
            self.auto_raise_cfg.raise_skills,
        ) {
            (true, false) => format!("Lv.{}", self.auto_raise_cfg.target_level),
            _ => format!(
                "{}-{}-{}",
                self.auto_raise_cfg.target_skills[0],
                self.auto_raise_cfg.target_skills[1],
                self.auto_raise_cfg.target_skills[2]
            ),
        };
        let replay_count = self.replay_ui.session_count();
        let replay_badge = if is_recording {
            Some("REC".to_string())
        } else if replay_count > 0 {
            Some(format!("{replay_count}"))
        } else {
            None
        };
        let logs_badge = format!("{}", self.logs.len());

        egui::SidePanel::left("nav_rail")
            .exact_width(196.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(BG_CHROME)
                    .inner_margin(Margin::symmetric(12, 14))
                    .stroke(Stroke::new(1.8_f32, INK_OUTLINE)),
            )
            .show(ctx, |ui| {
                // Brand comic sticker header: Q-Saber icon + FGA + APRIL EDITION
                Frame::new()
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.7_f32, INK_OUTLINE))
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::symmetric(9, 7))
                    .shadow(egui::epaint::Shadow {
                        offset: [2, 2],
                        blur: 0,
                        spread: 0,
                        color: SHADOW_HARD,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if let Some(tex) = &self.app_icon_tex {
                                ui.add(
                                    egui::Image::new((tex.id(), Vec2::splat(32.0)))
                                        .corner_radius(CornerRadius::same(7)),
                                );
                            }
                            ui.add_space(5.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(sans_job("FGA", 16.0, 0.8, TEXT_PRIMARY, true));
                                ui.label(numeric_text("APRIL EDITION", 9.0, ACCENT_AMBER));
                            });
                        });
                    });

                ui.add_space(14.0);

                // Group 1: Core Operations
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("核心作业").size(12.0).strong().color(TEXT_MUTED));
                });
                ui.add_space(5.0);
                ui.spacing_mut().item_spacing.y = 4.0;

                let dash_dot = if is_recording {
                    Some(ACCENT_RED)
                } else if is_running {
                    Some(ACCENT_GREEN)
                } else {
                    None
                };
                if nav_rail_item(
                    ui,
                    ComicIcon::Console,
                    ACCENT_BLUE,
                    "控制台",
                    self.tab == ActiveTab::Dashboard,
                    None,
                    dash_dot,
                ) {
                    self.tab = ActiveTab::Dashboard;
                }
                if nav_rail_item(
                    ui,
                    ComicIcon::Pipeline,
                    AHOGE_GOLD,
                    "一条龙",
                    self.tab == ActiveTab::Pipeline,
                    Some(&pipe_badge),
                    None,
                ) {
                    self.tab = ActiveTab::Pipeline;
                }
                if nav_rail_item(
                    ui,
                    ComicIcon::AutoRaise,
                    ACCENT_GREEN,
                    "自动养成",
                    self.tab == ActiveTab::AutoRaise,
                    Some(&raise_badge),
                    None,
                ) {
                    self.tab = ActiveTab::AutoRaise;
                }
                if nav_rail_item(
                    ui,
                    ComicIcon::Replay,
                    ACCENT_RED,
                    "战斗复盘",
                    self.tab == ActiveTab::Replay,
                    replay_badge.as_deref(),
                    if is_recording { Some(ACCENT_RED) } else { None },
                ) {
                    self.tab = ActiveTab::Replay;
                    self.replay_ui.refresh_sessions(&self.project_root);
                }

                ui.add_space(14.0);
                // Group 2: Setup & Diagnostics
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("配置与诊断").size(12.0).strong().color(TEXT_MUTED));
                });
                ui.add_space(5.0);

                if nav_rail_item(
                    ui,
                    ComicIcon::Config,
                    ACCENT_BLUE,
                    "编队与配置",
                    self.tab == ActiveTab::Config,
                    None,
                    None,
                ) {
                    self.tab = ActiveTab::Config;
                }
                if nav_rail_item(
                    ui,
                    ComicIcon::Logs,
                    ACCENT_GREEN,
                    "运行日志",
                    self.tab == ActiveTab::Logs,
                    Some(&logs_badge),
                    None,
                ) {
                    self.tab = ActiveTab::Logs;
                }

                // Bottom pinned comic device card -> jumps to Config/Device
                let footer_h = 62.0;
                let spacer = (ui.available_height() - footer_h).max(16.0);
                ui.add_space(spacer);

                let acc = if self.account_name.trim().is_empty() {
                    "default"
                } else {
                    self.account_name.trim()
                };
                let connected = !self.active_transport.is_empty();
                let compact_tr = compact_transport_badge(&self.active_transport);
                let (dot_col, mode_lbl, badge_bg, badge_fg) = if connected {
                    (ACCENT_GREEN, compact_tr.as_str(), GREEN_BG, ACCENT_GREEN)
                } else if self.preview_connecting {
                    (ACCENT_AMBER, "连接中", AMBER_BG, ACCENT_AMBER)
                } else if self.ui_settings.use_scrcpy {
                    (TEXT_MUTED, "SCRCPY", BG_ELEVATED, TEXT_SECONDARY)
                } else {
                    (TEXT_MUTED, "ADB", BG_ELEVATED, TEXT_SECONDARY)
                };

                let dev_active =
                    self.tab == ActiveTab::Config && self.config_sub == ConfigSubTab::Device;
                let chip_resp = Frame::new()
                    .fill(if dev_active { AMBER_BG } else { BG_SURFACE })
                    .stroke(Stroke::new(1.6_f32, INK_OUTLINE))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 8))
                    .shadow(egui::epaint::Shadow {
                        offset: [2, 2],
                        blur: 0,
                        spread: 0,
                        color: SHADOW_HARD,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(acc).size(12.5).strong().color(TEXT_PRIMARY));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                Frame::new()
                                    .fill(badge_bg)
                                    .stroke(Stroke::new(1.0_f32, badge_fg))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                let (r, _) = ui.allocate_exact_size(
                                                    Vec2::splat(5.0),
                                                    egui::Sense::hover(),
                                                );
                                                ui.painter().circle_filled(r.center(), 2.5, dot_col);
                                                ui.label(numeric_text(mode_lbl, 10.0, badge_fg));
                                            },
                                        );
                                    });
                            });
                        });
                        ui.add_space(3.0);
                        ui.label(numeric_text(
                            self.ui_settings.serial.trim(),
                            11.5,
                            TEXT_SECONDARY,
                        ));
                    })
                    .response
                    .interact(egui::Sense::click());
                if chip_resp.clicked() {
                    self.tab = ActiveTab::Config;
                    self.config_sub = ConfigSubTab::Device;
                }
                chip_resp.on_hover_text("点击打开设备与引擎参数");
            });
    }

    // -----------------------------------------------------------------------
    // Unified Single-Row Comic Top Bar (54px — Zero Duplicate Telemetry)
    // -----------------------------------------------------------------------

    fn ui_header(&mut self, ctx: &egui::Context, is_running: bool) {
        let is_recording = self.is_recording();
        egui::TopBottomPanel::top("header_bar")
            .exact_height(54.0)
            .frame(
                Frame::new()
                    .fill(BG_SURFACE)
                    .inner_margin(Margin::symmetric(18, 9))
                    .stroke(Stroke::new(1.8_f32, INK_OUTLINE)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(serif_heading(self.tab.title(), 16.0, TEXT_PRIMARY));
                    ui.add_space(8.0);

                    // Comic status sticker badge
                    let (dot_col, bg_col, fg_col) = if is_recording {
                        (ACCENT_RED, RED_BG, ACCENT_RED)
                    } else if is_running {
                        (ACCENT_GREEN, GREEN_BG, ACCENT_GREEN)
                    } else if self.last_stop_reason.is_some() {
                        (ACCENT_RED, RED_BG, ACCENT_RED)
                    } else {
                        (ACCENT_GREEN, GREEN_BG, ACCENT_GREEN)
                    };
                    let status_text = if is_recording {
                        format!(
                            "录制中 · {}点 · {}帧",
                            self.replay_ui.recorded_taps, self.replay_ui.recorded_keyframes
                        )
                    } else {
                        self.status_line.clone()
                    };
                    status_dot_badge(ui, &status_text, dot_col, bg_col, fg_col);

                    // Single inline telemetry readout (replaces the redundant second telemetry bar)
                    if !is_recording && matches!(self.tab, ActiveTab::Dashboard | ActiveTab::Logs) {
                        if let Some(t) = &self.last_tick {
                            ui.add_space(6.0);
                            let turn_str = if self.scene_cfg.max_turns > 0 {
                                format!("T{}/{}", t.battle_turn, self.scene_cfg.max_turns)
                            } else {
                                format!("T{}", t.battle_turn)
                            };
                            let fps_part = if self.preview_fps > 0.0 {
                                format!(" · {:.0} FPS", self.preview_fps)
                            } else {
                                String::new()
                            };
                            let is_unk = t.screen == Screen::Unknown;
                            let streak_str = if is_unk {
                                format!(" · 连续 {}/{}", t.streak, self.scene_cfg.unknown_limit)
                            } else {
                                String::new()
                            };
                            let telem = format!(
                                "{} / {} / {} / {:.0}ms{}{}",
                                t.state,
                                t.screen.as_str(),
                                turn_str,
                                t.elapsed_ms,
                                fps_part,
                                streak_str
                            );
                            let telem_col = if is_unk && t.streak * 2 >= self.scene_cfg.unknown_limit {
                                ACCENT_RED
                            } else if is_unk && t.streak >= 5 {
                                ACCENT_AMBER
                            } else {
                                TEXT_SECONDARY
                            };
                            ui.label(numeric_text(telem, 12.0, telem_col));
                        } else if self.preview_fps > 0.0 {
                            ui.add_space(6.0);
                            ui.label(numeric_text(
                                format!("{} · {:.0} FPS", self.active_transport, self.preview_fps),
                                12.0,
                                TEXT_SECONDARY,
                            ));
                        }
                    }

                    // Right contextual actions
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_recording {
                            if danger_button(ui, "停止录制并分析", Vec2::new(124.0, 30.0), true) {
                                self.stop_manual_recording();
                            }
                        } else if is_running {
                            if danger_button(ui, "停止运行", Vec2::new(96.0, 30.0), true) {
                                self.stop_worker();
                            }
                        } else {
                            let busy = self.mc_ui.is_scanning()
                                || self.roster_ui.is_scanning()
                                || self.replay_ui.analyzing;
                            if self.tab == ActiveTab::Replay {
                                if secondary_button(ui, "打开录制目录", Vec2::new(108.0, 30.0), true)
                                {
                                    let dir = fgo_scene::recordings_root(&self.project_root);
                                    let _ = fs::create_dir_all(&dir);
                                    #[cfg(target_os = "macos")]
                                    {
                                        let _ = Command::new("open").arg(&dir).spawn();
                                    }
                                }
                            } else {
                                let (cta_label, cta_w, cta_tab) = match self.tab {
                                    ActiveTab::AutoRaise => ("启动自动养成", 116.0, ActiveTab::AutoRaise),
                                    ActiveTab::Pipeline => ("运行一条龙", 104.0, ActiveTab::Pipeline),
                                    _ if self.scene_cfg.nav_mode == QuestNavMode::ChaldeaGate => {
                                        ("启动清本", 96.0, ActiveTab::Dashboard)
                                    }
                                    _ if self.scene_cfg.nav_mode == QuestNavMode::FreeFarm => {
                                        ("启动周回", 96.0, ActiveTab::Dashboard)
                                    }
                                    _ => ("启动推进", 96.0, ActiveTab::Dashboard),
                                };
                                if primary_button(ui, cta_label, Vec2::new(cta_w, 30.0), !busy) {
                                    match cta_tab {
                                        ActiveTab::AutoRaise => self.start_auto_raise_worker(),
                                        ActiveTab::Pipeline => self.start_pipeline_worker(),
                                        _ => self.start_worker(false),
                                    }
                                }
                                if self.tab == ActiveTab::Dashboard {
                                    ui.add_space(8.0);
                                    if accent_outline_button(
                                        ui,
                                        "● 录制手打",
                                        Vec2::new(96.0, 30.0),
                                        ACCENT_RED,
                                        !busy,
                                    ) {
                                        self.start_manual_recording();
                                    }
                                }
                            }
                        }
                    });
                });
            });
    }

    // -----------------------------------------------------------------------
    // Decluttered Right Tactical Sidebar (316px — Runtime ONLY!)
    // -----------------------------------------------------------------------

    fn ui_right_sidebar(&mut self, ctx: &egui::Context, is_running: bool) {
        egui::SidePanel::right("control_sidebar")
            .exact_width(326.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin {
                        left: 4,
                        right: 16,
                        top: 14,
                        bottom: 14,
                    })
                    .stroke(Stroke::NONE),
            )
            .show(ctx, |ui| {
                let content_w = ui.available_width();
                let busy = is_running || self.mc_ui.is_scanning() || self.roster_ui.is_scanning();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(content_w);
                        ui.set_max_width(content_w);

                        // 1. Current Mission Comic Card (Ahoge Gold header band)
                        self.ui_mission_card(ui, busy);
                        ui.add_space(12.0);

                        // 2. Conditional Abnormal Stop Diagnostic Alert (Crimson header band)
                        if let Some(reason) = self.last_stop_reason.clone() {
                            self.ui_stop_diagnostic_card(ui, ctx, &reason);
                            ui.add_space(12.0);
                        }

                        // 3. Battle Vision HUD Comic Card (Saber Blue header band)
                        self.ui_battle_hud_card(ui);
                    });
            });
    }

    fn ui_mission_card(&mut self, ui: &mut egui::Ui, is_running: bool) {
        let mut changed = false;
        let (badge_txt, badge_fg) = match self.scene_cfg.nav_mode {
            QuestNavMode::MainStory => ("主线推进".to_string(), ACCENT_BLUE_TEXT),
            QuestNavMode::ChaldeaGate => (
                self.scene_cfg.chaldea_gate_scope.label().to_string(),
                ACCENT_AMBER,
            ),
            QuestNavMode::FreeFarm => (
                if self.scene_cfg.farm_max_runs > 0 {
                    format!("周回 · {}场", self.scene_cfg.farm_max_runs)
                } else {
                    "指定周回".to_string()
                },
                ACCENT_GREEN,
            ),
        };
        comic_titled_card(
            ui,
            ComicIcon::Pipeline,
            AHOGE_GOLD,
            "当前作业",
            AMBER_BG,
            Some((badge_txt.as_str(), badge_fg)),
            |ui| {
                // Segmented mode switch inside warm recessed well
                Frame::new()
                    .fill(BG_ELEVATED)
                    .stroke(Stroke::new(1.3_f32, INK_OUTLINE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::same(3))
                    .show(ui, |ui| {
                        let third_w = ((ui.available_width() - 8.0) / 3.0).max(60.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if segmented_option(
                                ui,
                                "主线推进",
                                self.scene_cfg.nav_mode == QuestNavMode::MainStory,
                                third_w,
                                !is_running,
                            ) && self.scene_cfg.nav_mode != QuestNavMode::MainStory
                            {
                                self.scene_cfg.nav_mode = QuestNavMode::MainStory;
                                changed = true;
                            }
                            if segmented_option(
                                ui,
                                "迦勒底之门",
                                self.scene_cfg.nav_mode == QuestNavMode::ChaldeaGate,
                                third_w,
                                !is_running,
                            ) && self.scene_cfg.nav_mode != QuestNavMode::ChaldeaGate
                            {
                                self.scene_cfg.nav_mode = QuestNavMode::ChaldeaGate;
                                changed = true;
                            }
                            if segmented_option(
                                ui,
                                "指定周回",
                                self.scene_cfg.nav_mode == QuestNavMode::FreeFarm,
                                third_w,
                                !is_running,
                            ) && self.scene_cfg.nav_mode != QuestNavMode::FreeFarm
                            {
                                self.scene_cfg.nav_mode = QuestNavMode::FreeFarm;
                                changed = true;
                            }
                        });
                    });

                ui.add_space(10.0);
                match self.scene_cfg.nav_mode {
                    QuestNavMode::ChaldeaGate => {
                        ui.add_enabled_ui(!is_running, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("清理范围").size(12.0).color(TEXT_SECONDARY));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        egui::ComboBox::from_id_salt("chaldea_gate_scope_combo")
                                            .selected_text(self.scene_cfg.chaldea_gate_scope.label())
                                            .width(136.0)
                                            .show_ui(ui, |ui| {
                                                for scope in [
                                                    ChaldeaGateScope::Both,
                                                    ChaldeaGateScope::InterludeOnly,
                                                    ChaldeaGateScope::RankUpOnly,
                                                ] {
                                                    changed |= ui
                                                        .selectable_value(
                                                            &mut self.scene_cfg.chaldea_gate_scope,
                                                            scope,
                                                            scope.label(),
                                                        )
                                                        .changed();
                                                }
                                            });
                                    },
                                );
                            });
                        });
                    }
                    QuestNavMode::FreeFarm => {
                        ui.add_enabled_ui(!is_running, |ui| {
                            ui.label(
                                RichText::new("目标关卡关键词（留空默认点首张）")
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            );
                            ui.add_space(3.0);
                            let kw_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.scene_cfg.farm_quest_keyword)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("如 90++ / 补给作战 V / 90+"),
                            );
                            if kw_resp.lost_focus() {
                                changed = true;
                            }

                            ui.add_space(7.0);
                            ui.label(
                                RichText::new("指定助战从者（支持简称，逗号分隔）")
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                            );
                            ui.add_space(3.0);
                            let sup_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.scene_cfg.farm_support_servant)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("如 C呆 / 杀狐 / 奥伯龙（留空沿用全局）"),
                            );
                            if sup_resp.lost_focus() {
                                changed = true;
                            }

                            let first_sup = self
                                .scene_cfg
                                .farm_support_servant
                                .split(|c| matches!(c, ',' | '，' | '/' | '、' | ';' | '；'))
                                .map(str::trim)
                                .find(|s| !s.is_empty());
                            if let Some(raw_name) = first_sup {
                                let (canonical, class_tab) =
                                    resolve_support_alias_and_class(raw_name);
                                let preview = match class_tab {
                                    Some(tab) => format!("自动匹配: {canonical} · 切「{tab}」页签"),
                                    None => format!("自动匹配: {canonical} · 全职阶搜索"),
                                };
                                ui.add_space(4.0);
                                pill_badge(ui, &preview, BLUE_BG, ACCENT_BLUE_TEXT);
                            }

                            ui.add_space(7.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("目标场次").size(12.0).color(TEXT_SECONDARY));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new("(0=不限)").size(11.0).color(TEXT_MUTED),
                                        );
                                        changed |= ui
                                            .add(
                                                egui::DragValue::new(
                                                    &mut self.scene_cfg.farm_max_runs,
                                                )
                                                .range(0..=999)
                                                .speed(1),
                                            )
                                            .changed();
                                    },
                                );
                            });

                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("苹果策略").size(12.0).color(TEXT_SECONDARY));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        egui::ComboBox::from_id_salt("free_farm_apple_combo")
                                            .selected_text(self.scene_cfg.apple_policy.label())
                                            .width(168.0)
                                            .show_ui(ui, |ui| {
                                                for &policy in ApplePolicy::ALL {
                                                    changed |= ui
                                                        .selectable_value(
                                                            &mut self.scene_cfg.apple_policy,
                                                            policy,
                                                            policy.label(),
                                                        )
                                                        .changed();
                                                }
                                            });
                                    },
                                );
                            });
                        });

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("先手动停在关卡列表页再点启动")
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.link("助战高级条件 →").clicked() {
                                        self.tab = ActiveTab::Config;
                                        self.config_sub = ConfigSubTab::Support;
                                    }
                                },
                            );
                        });
                    }
                    QuestNavMode::MainStory => {
                        let live_label = if is_running {
                            self.last_tick
                                .as_ref()
                                .map(|t| t.story_progress.as_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("同步中…")
                                .to_string()
                        } else {
                            self.story_progress.summary_label()
                        };
                        ui.label(RichText::new(live_label).size(12.0).strong().color(ACCENT_BLUE_TEXT));

                        if let Some(p) = self.story_progress.current_progress() {
                            if let Some(ch) = self
                                .story_progress
                                .chapters()
                                .iter()
                                .find(|c| c.war_id == p.war_id)
                            {
                                let total = ch.quests.len().max(1);
                                let cur = (p.quest_idx + 1).min(total);
                                let frac = cur as f32 / total as f32;
                                ui.add_space(5.0);
                                ui.add(
                                    egui::ProgressBar::new(frac)
                                        .desired_height(6.0)
                                        .fill(ACCENT_BLUE),
                                );
                            }
                        }

                        if !is_running {
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                let cur_war = self
                                    .story_progress
                                    .current_progress()
                                    .map(|p| p.war_id)
                                    .unwrap_or(0);
                                let cur_ch_name = self
                                    .story_progress
                                    .chapters()
                                    .iter()
                                    .find(|c| c.war_id == cur_war)
                                    .map(|c| {
                                        if !c.name.is_empty() && c.name != "-" {
                                            c.name.clone()
                                        } else {
                                            c.long_name.clone()
                                        }
                                    })
                                    .unwrap_or_else(|| "选择章节".into());
                                let mut picked_war = cur_war;
                                egui::ComboBox::from_id_salt("story_chapter_combo")
                                    .selected_text(cur_ch_name)
                                    .width(152.0)
                                    .show_ui(ui, |ui| {
                                        for ch in self.story_progress.chapters() {
                                            let lbl = if !ch.name.is_empty() && ch.name != "-" {
                                                ch.name.as_str()
                                            } else {
                                                ch.long_name.as_str()
                                            };
                                            ui.selectable_value(&mut picked_war, ch.war_id, lbl);
                                        }
                                    });
                                if picked_war != cur_war && picked_war > 0 {
                                    self.story_progress.set_position(picked_war, 0, 0);
                                }
                                if ui.small_button("‹").on_hover_text("上一节").clicked() {
                                    self.story_progress.step_quest(-1);
                                }
                                if ui.small_button("›").on_hover_text("下一节").clicked() {
                                    self.story_progress.step_quest(1);
                                }
                            });
                        }
                    }
                }
            },
        );
        if changed {
            self.persist_ui_settings();
        }
    }

    fn ui_stop_diagnostic_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, reason: &str) {
        comic_titled_card(
            ui,
            ComicIcon::Logs,
            ACCENT_RED,
            &format!("异常停机: {reason}"),
            RED_BG,
            None,
            |ui| {
                if let Some(detail) = self
                    .last_tick
                    .as_ref()
                    .map(|t| t.detail.as_str())
                    .filter(|d| !d.is_empty())
                {
                    ui.label(numeric_text(detail, 11.5, TEXT_SECONDARY));
                    ui.add_space(6.0);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("复制 30 行").clicked() {
                        self.copy_recent_logs(ctx, 30);
                    }
                    if ui.small_button("打开 logs").clicked() {
                        self.open_logs_dir();
                    }
                    if ui
                        .add_enabled(
                            self.last_frame.is_some() && self.regression_rx.is_none(),
                            egui::Button::new("抓取样本").small(),
                        )
                        .clicked()
                    {
                        self.export_current_regression_pack();
                    }
                    if ui.small_button("忽略").clicked() {
                        self.last_stop_reason = None;
                    }
                });
            },
        );
    }

    fn ui_battle_hud_card(&self, ui: &mut egui::Ui) {
        let screen_badge = self
            .last_tick
            .as_ref()
            .map(|t| (t.screen.as_str(), ACCENT_BLUE_TEXT));
        comic_titled_card(
            ui,
            ComicIcon::Config,
            ACCENT_BLUE,
            "战斗视觉 HUD",
            BLUE_BG,
            screen_badge,
            |ui| {
                if let Some(hud) = self.last_tick.as_ref().and_then(|t| t.battle_hud.as_ref()) {
                    let plan = self.last_tick.as_ref().and_then(|t| t.plan_summary.as_ref());
                    ui_battle_hud(ui, hud, plan);
                } else {
                    ui.label(
                        RichText::new("进入战斗后自动展示波次、敌方血量、我方 NP、技能 CD 与前瞻最优出卡方案。")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                }
            },
        );
    }

    // -----------------------------------------------------------------------
    // Unified Config Center (`编队与配置`: Support | Assets | Device)
    // -----------------------------------------------------------------------

    fn ui_config_tab(&mut self, ui: &mut egui::Ui, is_running: bool) {
        let busy = is_running || self.mc_ui.is_scanning() || self.roster_ui.is_scanning();

        // Sub-tab comic segmented switcher
        ui.horizontal(|ui| {
            Frame::new()
                .fill(BG_SURFACE)
                .stroke(Stroke::new(1.6_f32, INK_OUTLINE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(3))
                .shadow(egui::epaint::Shadow {
                    offset: [2, 2],
                    blur: 0,
                    spread: 0,
                    color: SHADOW_HARD,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if segmented_option(
                            ui,
                            "助战策略",
                            self.config_sub == ConfigSubTab::Support,
                            96.0,
                            true,
                        ) {
                            self.config_sub = ConfigSubTab::Support;
                        }
                        if segmented_option(
                            ui,
                            "账号资产",
                            self.config_sub == ConfigSubTab::Assets,
                            96.0,
                            true,
                        ) {
                            self.config_sub = ConfigSubTab::Assets;
                        }
                        if segmented_option(
                            ui,
                            "设备与引擎",
                            self.config_sub == ConfigSubTab::Device,
                            104.0,
                            true,
                        ) {
                            self.config_sub = ConfigSubTab::Device;
                        }
                    });
                });
        });

        ui.add_space(12.0);

        match self.config_sub {
            ConfigSubTab::Support => self.ui_support_tab(ui),
            ConfigSubTab::Assets => self.ui_config_assets_subtab(ui, busy),
            ConfigSubTab::Device => self.ui_config_device_subtab(ui, is_running),
        }
    }

    fn ui_config_assets_subtab(&mut self, ui: &mut egui::Ui, busy: bool) {
        // Account bar
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(sans_job("当前契约者账号", 13.0, 0.0, TEXT_PRIMARY, true));
                ui.add_space(8.0);
                let acc_resp = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.account_name)
                        .desired_width(160.0)
                        .hint_text("账号名 (如 default)"),
                );
                if acc_resp.lost_focus() {
                    self.story_progress.set_active_account(&self.account_name);
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new("主线进度、主力配置、魔术礼装与一条龙日切记录均按账号隔离存储。")
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
            });
        });

        ui.add_space(12.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    if self.roster_ui.ui_card(&mut cols[0], busy, &self.account_name) {
                        self.roster_ui.start_scan(
                            &self.project_root,
                            &self.ui_settings.serial,
                            &self.account_name,
                        );
                    }
                    let (mc_changed, mc_scan) = self.mc_ui.ui_card(
                        &mut cols[1],
                        busy,
                        &self.account_name,
                        &mut self.scene_cfg.auto_switch_mystic_code,
                        &mut self.scene_cfg.auto_master_skill,
                    );
                    if mc_changed {
                        self.persist_ui_settings();
                    }
                    if mc_scan {
                        self.mc_ui.start_scan(
                            &self.project_root,
                            &self.ui_settings.serial,
                            &self.account_name,
                        );
                    }
                });
            });
    }

    fn ui_config_device_subtab(&mut self, ui: &mut egui::Ui, is_running: bool) {
        let mut changed = false;
        ui.columns(2, |cols| {
            card_frame().show(&mut cols[0], |ui| {
                ui.label(sans_job("设备连接与画面通道", 13.5, 0.0, TEXT_PRIMARY, true));
                ui.add_space(10.0);

                ui.label(RichText::new("ADB 设备地址").size(12.0).color(TEXT_SECONDARY));
                ui.add_space(4.0);
                let serial_resp = ui.add_enabled(
                    !is_running,
                    egui::TextEdit::singleline(&mut self.ui_settings.serial)
                        .desired_width(f32::INFINITY),
                );
                if serial_resp.lost_focus() {
                    changed = true;
                }

                ui.add_space(10.0);
                ui.label(RichText::new("模板目录 (assets/cn)").size(12.0).color(TEXT_SECONDARY));
                ui.add_space(4.0);
                ui.add_enabled(
                    !is_running,
                    egui::TextEdit::singleline(&mut self.assets_dir).desired_width(f32::INFINITY),
                );

                ui.add_space(12.0);
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Checkbox::new(
                            &mut self.ui_settings.use_scrcpy,
                            "Scrcpy 高速流 (<5ms VideoToolbox 取帧/点击)",
                        ),
                    )
                    .changed();
                ui.add_space(4.0);
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Checkbox::new(
                            &mut self.scene_cfg.dry_run,
                            "Dry-run 模式（只分类不执行点击）",
                        ),
                    )
                    .changed();
            });

            card_frame().show(&mut cols[1], |ui| {
                ui.label(sans_job("状态机运行参数", 13.5, 0.0, TEXT_PRIMARY, true));
                ui.add_space(10.0);

                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Slider::new(&mut self.scene_cfg.interval_ms, 50..=1500)
                            .text("轮询间隔 (ms)"),
                    )
                    .changed();
                ui.add_space(8.0);
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Slider::new(&mut self.scene_cfg.max_turns, 0..=50)
                            .text("单战最大回合 (0=不限)"),
                    )
                    .changed();
                ui.add_space(8.0);
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Slider::new(&mut self.scene_cfg.unknown_limit, 5..=60)
                            .text("静态未知停机阈值 (帧)"),
                    )
                    .changed();
            });
        });

        if changed {
            self.persist_ui_settings();
        }
    }

    // -----------------------------------------------------------------------
    // Bottom Collapsible Terminal Log Strip & Full Logs Tab
    // -----------------------------------------------------------------------

    fn ui_log_drawer(&mut self, ctx: &egui::Context) {
        let panel_h = if self.ui_settings.show_log_drawer {
            168.0
        } else {
            48.0
        };
        egui::TopBottomPanel::bottom("log_drawer")
            .exact_height(panel_h)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin {
                        left: 16,
                        right: 12,
                        top: 0,
                        bottom: 14,
                    })
                    .stroke(Stroke::NONE),
            )
            .show(ctx, |ui| {
                card_frame()
                    .inner_margin(Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        ui.horizontal(|ui| {
                            let toggle_lbl = if self.ui_settings.show_log_drawer {
                                "▾ 实时动态"
                            } else {
                                "▸ 实时动态"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(toggle_lbl)
                                            .size(12.0)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE),
                                )
                                .clicked()
                            {
                                self.ui_settings.show_log_drawer =
                                    !self.ui_settings.show_log_drawer;
                                self.persist_ui_settings();
                            }

                            sticker_badge(
                                ui,
                                &format!("{} 条", self.logs.len()),
                                AMBER_BG,
                                ACCENT_AMBER,
                            );

                            if !self.ui_settings.show_log_drawer {
                                if let Some(latest) = self.logs.back() {
                                    let preview: String = latest.chars().take(72).collect();
                                    ui.add_space(6.0);
                                    ui.label(numeric_text(preview, 11.5, TEXT_SECONDARY));
                                }
                            }

                            if let Some((toast, _)) = &self.diag_toast {
                                pill_badge(ui, toast, GREEN_BG, ACCENT_GREEN);
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.link("完整日志 →").clicked() {
                                    self.tab = ActiveTab::Logs;
                                }
                                if ui.small_button("打开 logs").clicked() {
                                    self.open_logs_dir();
                                }
                                if ui.small_button("复制 30 行").clicked() {
                                    self.copy_recent_logs(ctx, 30);
                                }
                            });
                        });

                        if self.ui_settings.show_log_drawer {
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .id_salt("dashboard_log_scroll")
                                .stick_to_bottom(true)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let start = self.logs.len().saturating_sub(60);
                                    for line in self.logs.iter().skip(start) {
                                        let color = classify_log_color(line);
                                        ui.label(numeric_text(line, 11.5, color));
                                    }
                                });
                        }
                    });
            });
    }

    fn ui_logs_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card_frame().show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal(|ui| {
                ui.label(sans_job("完整运行日志", 13.5, 0.0, TEXT_PRIMARY, true));
                pill_badge(
                    ui,
                    &format!("{} 条", self.logs.len()),
                    BG_ELEVATED,
                    TEXT_MUTED,
                );
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.log_filter)
                        .hint_text("按关键词筛选日志…")
                        .desired_width(240.0),
                );
                if let Some((toast, _)) = &self.diag_toast {
                    pill_badge(ui, toast, GREEN_BG, ACCENT_GREEN);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("清空").clicked() {
                        self.logs.clear();
                    }
                    if ui.button("打开 logs 目录").clicked() {
                        self.open_logs_dir();
                    }
                    if ui.button("复制最近 50 行").clicked() {
                        self.copy_recent_logs(ctx, 50);
                    }
                });
            });
            ui.add_space(8.0);
            hairline_divider(ui);
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let needle = self.log_filter.trim().to_lowercase();
                    for line in &self.logs {
                        if !needle.is_empty() && !line.to_lowercase().contains(&needle) {
                            continue;
                        }
                        ui.label(numeric_text(line, 12.0, classify_log_color(line)));
                    }
                });
        });
    }
}

impl eframe::App for FgoApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.icon_store.poll(ctx);
        self.poll_events(ctx);
        self.poll_recording(ctx);
        self.poll_regression_export();
        let mut scan_logs = Vec::new();
        self.mc_ui.poll(&self.project_root, |line| scan_logs.push(line));
        self.roster_ui
            .poll(&self.project_root, |line| scan_logs.push(line));
        for line in scan_logs {
            self.push_log(line);
        }
        self.poll_live_preview(ctx);
        self.poll_idle_preview(ctx);
        let is_running = self.is_running();
        let is_recording = self.is_recording();
        let any_busy = is_running || is_recording;
        if any_busy
            || self.live_stream.is_some()
            || self.preview_connecting
            || self.replay_ui.analyzing
            || !self.replay_ui.recent_ripples.is_empty()
            || self.mc_ui.is_scanning()
            || self.roster_ui.is_scanning()
        {
            let refresh_ms = if self.live_stream.is_some() { 16 } else { 80 };
            ctx.request_repaint_after(Duration::from_millis(refresh_ms));
        } else if self.idle_preview_retry_at.is_some() {
            ctx.request_repaint_after(Duration::from_millis(400));
        }

        // Warm comic paper canvas + subtle halftone dots in gutters ONLY
        let screen_rect = ctx.input(|i| i.screen_rect());
        let bg_painter = ctx.layer_painter(egui::LayerId::background());
        bg_painter.rect_filled(screen_rect, 0.0, BG_CANVAS);
        paint_manga_halftone(&bg_painter, screen_rect, 15.0, 1.25, HALFTONE_DOT);

        self.ui_left_rail(ctx, any_busy);
        self.ui_header(ctx, is_running);

        if self.tab == ActiveTab::Dashboard {
            self.ui_right_sidebar(ctx, any_busy);
            self.ui_log_drawer(ctx);
        }

        let mut replay_action = ReplayTabAction::None;
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::symmetric(16, 14)),
            )
            .show(ctx, |ui| match self.tab {
                ActiveTab::Dashboard => self.ui_dashboard_center(ui, any_busy),
                ActiveTab::Pipeline => self.ui_pipeline_tab(ui, any_busy),
                ActiveTab::AutoRaise => self.ui_auto_raise_tab(ui, any_busy),
                ActiveTab::Replay => {
                    let assets = PathBuf::from(self.assets_dir.trim());
                    replay_action = self.replay_ui.ui_tab(
                        ui,
                        ctx,
                        &self.project_root,
                        &assets,
                        &self.ocr_rois,
                        is_running || self.mc_ui.is_scanning() || self.roster_ui.is_scanning(),
                    );
                }
                ActiveTab::Config => self.ui_config_tab(ui, any_busy),
                ActiveTab::Logs => self.ui_logs_tab(ui, ctx),
            });
        match replay_action {
            ReplayTabAction::StartRecording => self.start_manual_recording(),
            ReplayTabAction::StopRecording => self.stop_manual_recording(),
            ReplayTabAction::None => {}
        }

        // Optional diagnostic screenshot capture (`FGO_GUI_DUMP_SCREENSHOT=/path/to/out.png`)
        if let Some(out_path) = self.screenshot_dump_path.clone() {
            let captured = ctx.input(|i| {
                i.events.iter().find_map(|ev| match ev {
                    egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                    _ => None,
                })
            });
            if let Some(img) = captured {
                let w = img.width() as u32;
                let h = img.height() as u32;
                let mut raw = Vec::with_capacity((w * h * 4) as usize);
                for px in &img.pixels {
                    raw.extend_from_slice(&px.to_array());
                }
                if let Some(rgba) = image::RgbaImage::from_raw(w, h, raw) {
                    if let Some(parent) = out_path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = rgba.save(&out_path);
                }
                self.screenshot_dump_path = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if self.fonts_ready.load(Ordering::SeqCst)
                && !self.icon_store.is_loading()
                && (!self.screenshot_wait_live
                    || self.texture.is_some()
                    || self.screenshot_wait_start.elapsed() > Duration::from_secs(5))
            {
                self.screenshot_frames_after_fonts += 1;
                if self.screenshot_frames_after_fonts >= 8 && !self.screenshot_requested {
                    self.screenshot_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::UserData::default(),
                    ));
                }
                ctx.request_repaint_after(Duration::from_millis(50));
            } else {
                self.screenshot_frames_after_fonts = 0;
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
    }
}

impl Drop for FgoApp {
    fn drop(&mut self) {
        self.stop_idle_preview_sync();
    }
}

fn classify_log_color(line: &str) -> Color32 {
    if line.contains("stop=") || line.contains("[ERROR]") || line.contains("失败") {
        ACCENT_RED
    } else if line.contains("[SCRCPY")
        || line.contains("[PREVIEW]")
        || line.contains("[ADB]")
        || line.contains("[CONFIG]")
        || line.contains("[AUTO_RAISE]")
        || line.contains("[AR")
    {
        ACCENT_BLUE_TEXT
    } else if line.contains("[DIAG]") || line.contains("[MANUAL]") || line.contains("[REC]") {
        ACCENT_AMBER
    } else if line.contains("[REPLAY]") || line.contains("BATTLE_SKILL") || line.contains("BATTLE_COMMAND") {
        ACCENT_GREEN
    } else if line.contains("[INIT]") {
        ACCENT_PURPLE
    } else {
        TEXT_SECONDARY
    }
}

fn detect_project_root() -> PathBuf {
    if let Ok(env_root) = std::env::var("FGO_PROJECT_ROOT") {
        let p = PathBuf::from(env_root.trim());
        if p.join("assets").join("cn").is_dir() {
            return p;
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    for candidate in [cwd.as_path(), cwd.parent().unwrap_or(cwd.as_path())] {
        if candidate.join("assets").join("cn").is_dir() {
            return candidate.to_path_buf();
        }
    }
    cwd
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("FGA")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([1120.0, 720.0]);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "FGA",
        options,
        Box::new(|cc| Ok(Box::new(FgoApp::new(cc)))),
    )
}
