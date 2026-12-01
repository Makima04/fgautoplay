//! Live simulator viewport, telemetry strip, and interactive OCR ROI calibration.

use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use fgo_device::{LOGIC_HEIGHT, LOGIC_WIDTH};
use fgo_scene::{OcrRoiConfig, RoiTarget};

use crate::FgoApp;
use crate::theme::{
    ACCENT_CYAN, ACCENT_GOLD, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED, BG_ELEVATED, BG_SURFACE,
    BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, alpha,
};
use crate::widgets::{pill_badge, telemetry_cell};

impl FgoApp {
    pub(super) fn save_ocr_rois(&mut self) {
        let path = self.project_root.join("config").join("ocr_rois.json");
        match self.ocr_rois.save(&path) {
            Ok(()) => {
                let msg = format!("已保存 OCR 区域到 {}", path.display());
                self.push_log(format!("[CONFIG] {msg}"));
                self.roi_toast = Some("已保存 (重启推进生效)".into());
            }
            Err(e) => {
                let msg = format!("保存 OCR 区域失败: {e}");
                self.push_log(format!("[ERROR] {msg}"));
                self.roi_toast = Some(msg);
            }
        }
    }

    pub(super) fn run_roi_ocr_test(&mut self) {
        let Some(frame) = &self.last_frame else {
            self.roi_test_result = Some("请先截屏或启动后再试读".into());
            return;
        };
        let (raw, parsed) = self.roi_target.test_ocr(&self.ocr_rois, frame);
        let shown_raw = if raw.trim().is_empty() { "<空>" } else { raw.trim() };
        self.roi_test_result = Some(format!(
            "{} | 原文 \"{}\" -> {}",
            self.roi_target.short_label(),
            shown_raw,
            parsed
        ));
    }

    pub(super) fn ui_dashboard_center(&mut self, ui: &mut egui::Ui, is_running: bool) {
        // 1. Compact Telemetry Strip (replaces the bulky 4 KPI cards)
        Frame::new()
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                let state_str = self
                    .last_tick
                    .as_ref()
                    .map(|t| t.state.as_str())
                    .unwrap_or("Init");
                let screen_str = self
                    .last_tick
                    .as_ref()
                    .map(|t| t.screen.as_str())
                    .unwrap_or("—");
                let act_str = self
                    .last_tick
                    .as_ref()
                    .map(|t| match t.tap {
                        Some((x, y)) => format!("{} ({x},{y})", t.act),
                        None => t.act.clone(),
                    })
                    .unwrap_or_else(|| "—".to_string());
                let turn_str = self
                    .last_tick
                    .as_ref()
                    .map(|t| {
                        if self.scene_cfg.max_turns > 0 {
                            format!("{}/{}", t.battle_turn, self.scene_cfg.max_turns)
                        } else {
                            format!("{}", t.battle_turn)
                        }
                    })
                    .unwrap_or_else(|| format!("0/{}", self.scene_cfg.max_turns));
                let perf_str = self
                    .last_tick
                    .as_ref()
                    .map(|t| format!("{:.0}ms · #{}", t.elapsed_ms, t.n))
                    .unwrap_or_else(|| self.ui_settings.serial.clone());
                let streak = self.last_tick.as_ref().map(|t| t.streak).unwrap_or(0);
                let is_unknown = self
                    .last_tick
                    .as_ref()
                    .is_some_and(|t| t.screen == fgo_detect::Screen::Unknown);
                let streak_color = if is_unknown && streak * 2 >= self.scene_cfg.unknown_limit {
                    ACCENT_RED
                } else if is_unknown && streak >= 5 {
                    ACCENT_GOLD
                } else {
                    TEXT_SECONDARY
                };
                let streak_str = if is_unknown {
                    format!("{streak}/{}", self.scene_cfg.unknown_limit)
                } else {
                    format!("{streak}")
                };

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    telemetry_cell(ui, "FSM", state_str, ACCENT_PURPLE);
                    telemetry_cell(ui, "界面", screen_str, ACCENT_CYAN);
                    telemetry_cell(ui, "动作", &act_str, ACCENT_GOLD);
                    telemetry_cell(ui, "回合", &turn_str, ACCENT_GREEN);
                    telemetry_cell(ui, "连续帧", &streak_str, streak_color);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(perf_str).monospace().size(11.5).color(TEXT_MUTED));
                    });
                });
            });

        ui.add_space(10.0);

        // 2. Full-height Adaptive Live Viewport Card
        Frame::new()
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());

                // Viewport Toolbar
                ui.horizontal(|ui| {
                    ui.label(RichText::new("实时模拟器画面").size(13.0).strong().color(TEXT_PRIMARY));

                    let roi_btn = egui::Button::new(
                        RichText::new(if self.roi_edit_mode {
                            "退出 OCR 校准"
                        } else {
                            "校准 OCR 区域"
                        })
                        .size(11.5)
                        .color(if self.roi_edit_mode {
                            Color32::from_rgb(10, 14, 20)
                        } else {
                            ACCENT_CYAN
                        }),
                    )
                    .fill(if self.roi_edit_mode { ACCENT_CYAN } else { BG_ELEVATED })
                    .stroke(Stroke::new(1.0_f32, ACCENT_CYAN))
                    .corner_radius(CornerRadius::same(5));
                    if ui.add(roi_btn).clicked() {
                        self.roi_edit_mode = !self.roi_edit_mode;
                        self.roi_drag_start = None;
                        self.roi_drag_cur = None;
                        if self.roi_edit_mode {
                            self.run_roi_ocr_test();
                        }
                    }

                    if !self.roi_edit_mode {
                        let pt_changed = ui
                            .add_enabled(
                                !is_running,
                                egui::Checkbox::new(
                                    &mut self.ui_settings.tap_passthrough,
                                    "点击画面透传",
                                ),
                            )
                            .changed();
                        if pt_changed {
                            self.persist_ui_settings();
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let coord_label = match self.hover_logic_pos {
                            Some((lx, ly)) => format!("({lx:4}, {ly:3}) · 1280x720"),
                            None => "1280 x 720 逻辑坐标系".to_string(),
                        };
                        ui.label(RichText::new(coord_label).monospace().size(11.0).color(TEXT_MUTED));
                    });
                });

                if self.roi_edit_mode {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("roi_target_combo")
                            .selected_text(self.roi_target.label())
                            .width(126.0)
                            .show_ui(ui, |ui| {
                                for &t in RoiTarget::ALL {
                                    if ui
                                        .selectable_value(&mut self.roi_target, t, t.label())
                                        .changed()
                                    {
                                        self.run_roi_ocr_test();
                                    }
                                }
                            });
                        let r = self.roi_target.get(&self.ocr_rois);
                        ui.label(
                            RichText::new(format!("[{}..{}, {}..{}]", r[0], r[2], r[1], r[3]))
                                .monospace()
                                .size(11.5)
                                .color(ACCENT_GOLD),
                        );
                        if ui.small_button("测试 OCR").clicked() {
                            self.run_roi_ocr_test();
                        }
                        if ui.small_button("保存").clicked() {
                            self.save_ocr_rois();
                        }
                        if ui.small_button("恢复默认").clicked() {
                            self.ocr_rois = OcrRoiConfig::default();
                            self.roi_toast = Some("已恢复默认区域".into());
                            self.run_roi_ocr_test();
                        }
                        if let Some(res) = &self.roi_test_result {
                            pill_badge(ui, res, alpha(ACCENT_CYAN, 24), ACCENT_CYAN);
                        }
                        if let Some(toast) = &self.roi_toast {
                            ui.label(RichText::new(toast).small().color(ACCENT_GREEN));
                        }
                    });
                }

                ui.add_space(8.0);
                self.hover_logic_pos = None;

                if let Some(tex_id) = self.texture.as_ref().map(|t| t.id()) {
                    let avail = ui.available_size();
                    let aspect = LOGIC_WIDTH as f32 / LOGIC_HEIGHT as f32;
                    let max_w = avail.x.max(200.0);
                    let max_h = avail.y.max(160.0);
                    let (w, h) = if max_w / max_h > aspect {
                        (max_h * aspect, max_h)
                    } else {
                        (max_w, max_w / aspect)
                    };

                    let mut manual_tap: Option<(i32, i32)> = None;
                    ui.vertical_centered(|ui| {
                        let pad_y = ((avail.y - h) * 0.5).max(0.0);
                        if pad_y > 1.0 {
                            ui.add_space(pad_y);
                        }
                        let mut img = egui::Image::new((tex_id, Vec2::new(w, h)))
                            .corner_radius(CornerRadius::same(6));
                        if self.roi_edit_mode {
                            img = img.sense(egui::Sense::click_and_drag());
                        } else {
                            img = img.sense(egui::Sense::click());
                        }
                        let resp = ui.add(img);
                        let rect = resp.rect;
                        let sx = rect.width() / LOGIC_WIDTH as f32;
                        let sy = rect.height() / LOGIC_HEIGHT as f32;
                        let to_logic = |p: egui::Pos2| -> (u32, u32) {
                            let lx = ((p.x - rect.left()) / sx)
                                .round()
                                .clamp(0.0, LOGIC_WIDTH as f32)
                                as u32;
                            let ly = ((p.y - rect.top()) / sy)
                                .round()
                                .clamp(0.0, LOGIC_HEIGHT as f32)
                                as u32;
                            (lx, ly)
                        };

                        if let Some(p) = resp.hover_pos() {
                            self.hover_logic_pos = Some(to_logic(p));
                        }

                        if self.roi_edit_mode {
                            if resp.drag_started() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    let lp = to_logic(p);
                                    self.roi_drag_start = Some(lp);
                                    self.roi_drag_cur = Some(lp);
                                }
                            } else if resp.dragged() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    self.roi_drag_cur = Some(to_logic(p));
                                }
                            } else if resp.drag_stopped() {
                                if let (Some(a), Some(b)) =
                                    (self.roi_drag_start.take(), self.roi_drag_cur.take())
                                {
                                    self.roi_target.set(&mut self.ocr_rois, [a.0, a.1, b.0, b.1]);
                                    self.roi_toast = Some("未保存 (点「保存」写入配置)".into());
                                    self.run_roi_ocr_test();
                                }
                            }

                            let painter = ui.painter();
                            for &t in RoiTarget::ALL {
                                let r = t.get(&self.ocr_rois);
                                let active = t == self.roi_target;
                                let box_rect = egui::Rect::from_min_max(
                                    egui::pos2(
                                        rect.left() + r[0] as f32 * sx,
                                        rect.top() + r[1] as f32 * sy,
                                    ),
                                    egui::pos2(
                                        rect.left() + r[2] as f32 * sx,
                                        rect.top() + r[3] as f32 * sy,
                                    ),
                                );
                                let (stroke_col, fill_col) = if active {
                                    (ACCENT_CYAN, alpha(ACCENT_CYAN, 42))
                                } else {
                                    (alpha(ACCENT_GOLD, 140), alpha(ACCENT_GOLD, 16))
                                };
                                painter.rect_filled(box_rect, 2.0, fill_col);
                                painter.rect_stroke(
                                    box_rect,
                                    2.0,
                                    Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, stroke_col),
                                    egui::StrokeKind::Outside,
                                );
                                painter.text(
                                    egui::pos2(box_rect.left(), (box_rect.top() - 12.0).max(rect.top())),
                                    egui::Align2::LEFT_TOP,
                                    t.short_label(),
                                    egui::FontId::proportional(10.5),
                                    stroke_col,
                                );
                            }
                            if let (Some(a), Some(b)) = (self.roi_drag_start, self.roi_drag_cur) {
                                let drag_rect = egui::Rect::from_min_max(
                                    egui::pos2(
                                        rect.left() + a.0.min(b.0) as f32 * sx,
                                        rect.top() + a.1.min(b.1) as f32 * sy,
                                    ),
                                    egui::pos2(
                                        rect.left() + a.0.max(b.0) as f32 * sx,
                                        rect.top() + a.1.max(b.1) as f32 * sy,
                                    ),
                                );
                                painter.rect_filled(drag_rect, 2.0, alpha(ACCENT_GREEN, 48));
                                painter.rect_stroke(
                                    drag_rect,
                                    2.0,
                                    Stroke::new(2.0_f32, ACCENT_GREEN),
                                    egui::StrokeKind::Outside,
                                );
                            }
                        } else if !is_running && self.ui_settings.tap_passthrough && resp.clicked() {
                            if let Some(p) = resp.interact_pointer_pos() {
                                let (lx, ly) = to_logic(p);
                                manual_tap = Some((lx as i32, ly as i32));
                            }
                        }

                        if let Some(tap) = self.last_tick.as_ref().and_then(|t| t.tap) {
                            let pt = egui::pos2(
                                rect.left() + tap.0 as f32 * sx,
                                rect.top() + tap.1 as f32 * sy,
                            );
                            let painter = ui.painter();
                            painter.circle_stroke(
                                pt,
                                15.0,
                                Stroke::new(2.0_f32, alpha(ACCENT_RED, 180)),
                            );
                            painter.circle_filled(pt, 3.5, ACCENT_RED);
                        }
                    });
                    if let Some((lx, ly)) = manual_tap {
                        self.send_manual_tap(lx, ly);
                    }
                } else {
                    let avail = ui.available_size();
                    ui.allocate_ui_with_layout(
                        avail,
                        egui::Layout::centered_and_justified(egui::Direction::TopDown),
                        |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space((avail.y * 0.34).max(20.0));
                                ui.label(
                                    RichText::new("尚未连接模拟器画面")
                                        .size(16.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(format!(
                                        "目标设备 {} · {}",
                                        self.ui_settings.serial,
                                        if self.ui_settings.use_scrcpy {
                                            "Scrcpy 高速流"
                                        } else {
                                            "ADB 模式"
                                        }
                                    ))
                                    .size(12.5)
                                    .color(TEXT_MUTED),
                                );
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(((avail.x - 210.0) * 0.5).max(0.0));
                                    if ui
                                        .add_enabled(
                                            !is_running,
                                            egui::Button::new("单帧截屏").min_size(Vec2::new(92.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        self.start_worker(true);
                                    }
                                    let start_btn = egui::Button::new(
                                        RichText::new("启动自动推进")
                                            .strong()
                                            .color(Color32::from_rgb(10, 14, 20)),
                                    )
                                    .fill(ACCENT_CYAN)
                                    .min_size(Vec2::new(112.0, 30.0));
                                    if ui.add_enabled(!is_running, start_btn).clicked() {
                                        self.start_worker(false);
                                    }
                                });
                            });
                        },
                    );
                }
            });
    }
}
