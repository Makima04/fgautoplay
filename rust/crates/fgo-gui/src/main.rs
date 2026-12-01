//! Native Rust desktop workbench for `fgo_autoplay` built with eframe / egui.

mod config_store;
mod mystic_code_ui;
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

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use fgo_device::{AdbDevice, DeviceIo, ScrcpyFrameStream};
use fgo_scene::{
    OcrRoiConfig, RoiTarget, SceneConfig, StoryProgressTracker, SupportConfig, TickResult,
};
use image::RgbImage;

use crate::config_store::UiSettings;
use crate::mystic_code_ui::MysticCodeUiState;
use crate::theme::{
    ACCENT_CYAN, ACCENT_GOLD, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED, BG_CANVAS, BG_ELEVATED,
    BG_PANEL, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, alpha, apply_chaldea_theme,
    install_cjk_font,
};
use crate::widgets::{brand_diamond, card_frame, pill_badge, status_dot_badge, ui_battle_hud};
use crate::worker::WorkerEvent;

const MAX_LOGS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Dashboard,
    Support,
    Logs,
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
    log_filter: String,
    pub(crate) save_toast: Option<String>,
    pub(crate) diag_toast: Option<(String, Instant)>,

    pub(crate) ocr_rois: OcrRoiConfig,
    pub(crate) story_progress: StoryProgressTracker,
    account_name: String,
    pub(crate) mc_ui: MysticCodeUiState,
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
    logs: VecDeque<String>,
    pub(crate) status_line: String,
}

impl FgoApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_cjk_font(&cc.egui_ctx);
        apply_chaldea_theme(&cc.egui_ctx);

        let project_root = detect_project_root();
        let assets_dir = project_root
            .join("fgo")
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
        let account_name = story_progress.active_account().to_string();
        let servant_names_text = if support_cfg.servant_names.is_empty() {
            support_cfg.servant_name.clone()
        } else {
            support_cfg.servant_names.join(", ")
        };

        let mut logs = VecDeque::with_capacity(MAX_LOGS);
        logs.push_back(format!(
            "[INIT] 项目目录: {} | 助战配置: {}",
            project_root.display(),
            support_path.display()
        ));

        thread::spawn(|| {
            fgo_scene::vision_ocr::warmup_vision_ocr();
        });

        let mc_ui = MysticCodeUiState::new(&project_root);
        Self {
            project_root,
            ui_settings,
            active_transport: String::new(),
            assets_dir,
            scene_cfg,
            support_cfg,
            servant_names_text,
            tab: ActiveTab::Dashboard,
            log_filter: String::new(),
            save_toast: None,
            diag_toast: None,
            ocr_rois,
            story_progress,
            account_name,
            mc_ui,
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
            logs,
            status_line: "空闲".to_string(),
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.worker_cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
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

    pub(crate) fn send_manual_tap(&mut self, lx: i32, ly: i32) {
        let serial = self.ui_settings.serial.trim().to_string();
        let root = self.project_root.clone();
        self.push_log(format!("[MANUAL] 透传点击 ({lx}, {ly}) -> {serial}"));
        thread::spawn(move || {
            let mut adb = AdbDevice::new(&serial, Some(&root));
            if adb.connect().is_ok() {
                let _ = adb.tap(lx, ly);
            }
        });
    }

    fn ui_header(&mut self, ctx: &egui::Context, is_running: bool) {
        egui::TopBottomPanel::top("header_bar")
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(Margin::symmetric(16, 10))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    brand_diamond(ui);
                    ui.label(
                        RichText::new("FGO AUTOPLAY")
                            .size(15.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);

                    let (dot_col, bg_col, fg_col) = if is_running {
                        (ACCENT_GREEN, alpha(ACCENT_GREEN, 28), ACCENT_GREEN)
                    } else if self.last_stop_reason.is_some() {
                        (ACCENT_RED, alpha(ACCENT_RED, 28), ACCENT_RED)
                    } else {
                        (TEXT_MUTED, BG_ELEVATED, TEXT_SECONDARY)
                    };
                    status_dot_badge(ui, &self.status_line, dot_col, bg_col, fg_col);

                    if let Some(state) = self.last_tick.as_ref().map(|t| t.state.as_str()) {
                        pill_badge(ui, state, alpha(ACCENT_PURPLE, 26), ACCENT_PURPLE);
                    }

                    if !self.active_transport.is_empty() {
                        let label = if self.preview_fps > 0.0 {
                            format!("{} · {:.0} FPS", self.active_transport, self.preview_fps)
                        } else {
                            self.active_transport.clone()
                        };
                        let (t_bg, t_fg) = if self.active_transport == "SCRCPY" {
                            (alpha(ACCENT_CYAN, 26), ACCENT_CYAN)
                        } else {
                            (BG_ELEVATED, TEXT_SECONDARY)
                        };
                        pill_badge(ui, &label, t_bg, t_fg);
                    }

                    ui.add_space(12.0);

                    // Segmented navigation tabs
                    Frame::new()
                        .fill(BG_CANVAS)
                        .corner_radius(CornerRadius::same(7))
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .inner_margin(Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                for (tab, label) in [
                                    (ActiveTab::Dashboard, "控制台"),
                                    (ActiveTab::Support, "助战配置"),
                                    (ActiveTab::Logs, "运行日志"),
                                ] {
                                    let active = self.tab == tab;
                                    let btn = egui::Button::new(
                                        RichText::new(label)
                                            .size(12.5)
                                            .strong()
                                            .color(if active { TEXT_PRIMARY } else { TEXT_MUTED }),
                                    )
                                    .fill(if active { BG_ELEVATED } else { Color32::TRANSPARENT })
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(5));
                                    if ui.add(btn).clicked() {
                                        self.tab = tab;
                                    }
                                }
                            });
                        });

                    // Right action buttons
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_running {
                            let stop_btn = egui::Button::new(
                                RichText::new("停止运行").strong().color(Color32::WHITE),
                            )
                            .fill(ACCENT_RED)
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(100.0, 28.0));
                            if ui.add(stop_btn).clicked() {
                                self.stop_worker();
                            }
                        } else {
                            let start_btn = egui::Button::new(
                                RichText::new("启动自动推进")
                                    .strong()
                                    .color(Color32::from_rgb(10, 14, 20)),
                            )
                            .fill(ACCENT_CYAN)
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(112.0, 28.0));
                            if ui.add(start_btn).clicked() {
                                self.start_worker(false);
                            }
                        }

                        let shot_btn = egui::Button::new(
                            RichText::new("单帧截屏").size(12.5).color(TEXT_PRIMARY),
                        )
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(82.0, 28.0));
                        if ui.add_enabled(!is_running, shot_btn).clicked() {
                            self.start_worker(true);
                        }
                    });
                });
            });
    }

    fn ui_right_sidebar(&mut self, ctx: &egui::Context, is_running: bool) {
        egui::SidePanel::right("control_sidebar")
            .exact_width(344.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(Margin::same(12))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // 1. Story Progress (High-frequency)
                        let busy = is_running || self.mc_ui.is_scanning();
                        self.ui_story_progress_card(ui, busy);
                        ui.add_space(10.0);

                        // 1b. Master Mystic Code inventory & manual scanner
                        let (mc_changed, mc_scan) = self.mc_ui.ui_card(
                            ui,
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
                        ui.add_space(10.0);

                        // 2. Stop Diagnostic Banner (if stopped unexpectedly) OR Battle Vision HUD
                        if let Some(reason) = self.last_stop_reason.clone() {
                            self.ui_stop_diagnostic_card(ui, ctx, &reason);
                            ui.add_space(10.0);
                        }
                        self.ui_battle_hud_card(ui);
                        ui.add_space(10.0);

                        // 3. Connection & Run Parameters (Collapsible + Auto-persisted)
                        self.ui_run_params_card(ui, is_running);
                    });
            });
    }

    fn ui_story_progress_card(&mut self, ui: &mut egui::Ui, is_running: bool) {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("账号主线进度").size(13.0).strong().color(TEXT_PRIMARY));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let acc_resp = ui.add_enabled(
                        !is_running,
                        egui::TextEdit::singleline(&mut self.account_name)
                            .desired_width(86.0)
                            .hint_text("账号名"),
                    );
                    if acc_resp.lost_focus() {
                        self.story_progress.set_active_account(&self.account_name);
                    }
                });
            });
            ui.add_space(6.0);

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
            ui.label(RichText::new(live_label).size(12.0).color(ACCENT_CYAN));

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
                            .fill(ACCENT_CYAN),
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
                        .width(142.0)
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
                    if ui.small_button("< 上一节").clicked() {
                        self.story_progress.step_quest(-1);
                    }
                    if ui.small_button("下一节 >").clicked() {
                        self.story_progress.step_quest(1);
                    }
                });
            }
        });
    }

    fn ui_stop_diagnostic_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, reason: &str) {
        Frame::new()
            .fill(alpha(ACCENT_RED, 18))
            .stroke(Stroke::new(1.0_f32, alpha(ACCENT_RED, 130)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("异常停机: {reason}"))
                            .size(12.5)
                            .strong()
                            .color(ACCENT_RED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("忽略").clicked() {
                            self.last_stop_reason = None;
                        }
                    });
                });
                if let Some(detail) = self
                    .last_tick
                    .as_ref()
                    .map(|t| t.detail.as_str())
                    .filter(|d| !d.is_empty())
                {
                    ui.add_space(4.0);
                    ui.label(RichText::new(detail).monospace().size(11.0).color(TEXT_SECONDARY));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.small_button("复制最近 30 行日志").clicked() {
                        self.copy_recent_logs(ctx, 30);
                    }
                    if ui.small_button("打开 logs 目录").clicked() {
                        self.open_logs_dir();
                    }
                });
            });
    }

    fn ui_battle_hud_card(&self, ui: &mut egui::Ui) {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("战斗视觉 HUD").size(13.0).strong().color(TEXT_PRIMARY));
                if let Some(t) = &self.last_tick {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        pill_badge(
                            ui,
                            t.screen.as_str(),
                            BG_ELEVATED,
                            ACCENT_CYAN,
                        );
                    });
                }
            });
            ui.add_space(6.0);
            if let Some(hud) = self.last_tick.as_ref().and_then(|t| t.battle_hud.as_ref()) {
                let plan = self.last_tick.as_ref().and_then(|t| t.plan_summary.as_ref());
                ui_battle_hud(ui, hud, plan);
            } else {
                ui.label(
                    RichText::new("进入战斗后自动显示波次、敌方血量、我方 NP 进度条、技能冷却与最优出卡方案。")
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            }
        });
    }

    fn ui_run_params_card(&mut self, ui: &mut egui::Ui, is_running: bool) {
        card_frame().show(ui, |ui| {
            let mut changed = false;
            egui::CollapsingHeader::new(
                RichText::new("连接与运行参数").size(13.0).strong().color(TEXT_PRIMARY),
            )
            .default_open(true)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(RichText::new("ADB 设备地址").size(11.0).color(TEXT_MUTED));
                let serial_resp = ui.add_enabled(
                    !is_running,
                    egui::TextEdit::singleline(&mut self.ui_settings.serial)
                        .desired_width(f32::INFINITY),
                );
                if serial_resp.lost_focus() {
                    changed = true;
                }

                ui.add_space(6.0);
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Checkbox::new(
                            &mut self.ui_settings.use_scrcpy,
                            "Scrcpy 高速流 (<5ms 取帧/点击)",
                        ),
                    )
                    .changed();
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Checkbox::new(
                            &mut self.scene_cfg.dry_run,
                            "Dry-run 模式 (只分类不点击)",
                        ),
                    )
                    .changed();

                ui.add_space(6.0);
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Slider::new(&mut self.scene_cfg.interval_ms, 50..=1500)
                            .text("轮询 ms"),
                    )
                    .changed();
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Slider::new(&mut self.scene_cfg.max_turns, 0..=50).text("最大回合"),
                    )
                    .changed();
                changed |= ui
                    .add_enabled(
                        !is_running,
                        egui::Slider::new(&mut self.scene_cfg.unknown_limit, 5..=60)
                            .text("未知停机"),
                    )
                    .changed();
            });
            if changed {
                self.persist_ui_settings();
            }
        });
    }

    fn ui_log_drawer(&mut self, ctx: &egui::Context) {
        let panel_h = if self.ui_settings.show_log_drawer { 154.0 } else { 32.0 };
        egui::TopBottomPanel::bottom("log_drawer")
            .exact_height(panel_h)
            .frame(
                Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(Margin::symmetric(14, 6))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let toggle_lbl = if self.ui_settings.show_log_drawer {
                        "v 实时动态"
                    } else {
                        "> 实时动态"
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(toggle_lbl).size(12.0).strong().color(TEXT_PRIMARY),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .clicked()
                    {
                        self.ui_settings.show_log_drawer = !self.ui_settings.show_log_drawer;
                        self.persist_ui_settings();
                    }

                    pill_badge(ui, &format!("{} 条", self.logs.len()), BG_ELEVATED, TEXT_MUTED);

                    if let Some((toast, _)) = &self.diag_toast {
                        pill_badge(ui, toast, alpha(ACCENT_GREEN, 26), ACCENT_GREEN);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.link("完整日志 ->").clicked() {
                            self.tab = ActiveTab::Logs;
                        }
                        if ui.small_button("打开 logs").clicked() {
                            self.open_logs_dir();
                        }
                        if ui.small_button("复制最近 30 行").clicked() {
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
                                ui.label(RichText::new(line).monospace().size(11.2).color(color));
                            }
                        });
                }
            });
    }

    fn ui_logs_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card_frame().show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal(|ui| {
                ui.label(RichText::new("完整运行日志").size(14.5).strong());
                pill_badge(ui, &format!("{} 条", self.logs.len()), BG_ELEVATED, TEXT_MUTED);
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.log_filter)
                        .hint_text("按关键词筛选日志…")
                        .desired_width(220.0),
                );
                if let Some((toast, _)) = &self.diag_toast {
                    pill_badge(ui, toast, alpha(ACCENT_GREEN, 26), ACCENT_GREEN);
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
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let needle = self.log_filter.trim().to_lowercase();
                    for line in &self.logs {
                        if !needle.is_empty() && !line.to_lowercase().contains(&needle) {
                            continue;
                        }
                        ui.label(
                            RichText::new(line)
                                .monospace()
                                .size(11.8)
                                .color(classify_log_color(line)),
                        );
                    }
                });
        });
    }
}

impl eframe::App for FgoApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events(ctx);
        let mut mc_logs = Vec::new();
        self.mc_ui.poll(&self.project_root, |line| mc_logs.push(line));
        for line in mc_logs {
            self.push_log(line);
        }
        self.poll_live_preview(ctx);
        let is_running = self.is_running();
        if is_running || self.mc_ui.is_scanning() {
            let refresh_ms = if self.live_stream.is_some() { 33 } else { 80 };
            ctx.request_repaint_after(Duration::from_millis(refresh_ms));
        }

        self.ui_header(ctx, is_running);

        if self.tab == ActiveTab::Dashboard {
            self.ui_right_sidebar(ctx, is_running);
            self.ui_log_drawer(ctx);
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_CANVAS).inner_margin(Margin::same(12)))
            .show(ctx, |ui| match self.tab {
                ActiveTab::Dashboard => self.ui_dashboard_center(ui, is_running),
                ActiveTab::Support => self.ui_support_tab(ui),
                ActiveTab::Logs => self.ui_logs_tab(ui, ctx),
            });
    }
}

fn classify_log_color(line: &str) -> Color32 {
    if line.contains("stop=") || line.contains("[ERROR]") || line.contains("失败") {
        ACCENT_RED
    } else if line.contains("[SCRCPY]") || line.contains("[ADB]") || line.contains("[CONFIG]") {
        ACCENT_CYAN
    } else if line.contains("[DIAG]") || line.contains("[MANUAL]") {
        ACCENT_GOLD
    } else if line.contains("BATTLE_SKILL") || line.contains("BATTLE_COMMAND") {
        ACCENT_GREEN
    } else {
        TEXT_SECONDARY
    }
}

fn detect_project_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    for candidate in [cwd.as_path(), cwd.parent().unwrap_or(cwd.as_path())] {
        if candidate.join("fgo").join("assets").join("cn").is_dir() {
            return candidate.to_path_buf();
        }
    }
    cwd
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt().with_env_filter("info").init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FGO Autoplay — Pure Rust")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([1040.0, 680.0]),
        ..Default::default()
    };
    eframe::run_native(
        "FGO Autoplay",
        options,
        Box::new(|cc| Ok(Box::new(FgoApp::new(cc)))),
    )
}
