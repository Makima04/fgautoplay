//! Live simulator comic-framed viewport, Q-Saber idle speech stage, and interactive OCR ROI calibration.

use eframe::egui::{
    self, CornerRadius, Frame, Margin, RichText, Sense, Shape, Stroke, Vec2, pos2, vec2,
};
use fgo_device::{LOGIC_HEIGHT, LOGIC_WIDTH};
use fgo_scene::{OcrRoiConfig, QuestNavMode, RoiTarget};

use crate::FgoApp;
use crate::theme::{
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_BLUE_TEXT, ACCENT_GREEN, ACCENT_RED, AHOGE_GOLD, AMBER_BG,
    BG_ELEVATED, BG_SURFACE, BG_VIEWPORT, BLUE_BG, BORDER_SUBTLE, INK_OUTLINE, TEXT_ON_ACCENT,
    TEXT_PRIMARY, TEXT_SECONDARY, TEXT_WHITE, alpha, numeric_text, sans_job,
};
use crate::widgets::{
    card_frame, paint_manga_halftone, pill_badge, primary_button, secondary_button, sticker_badge,
};

impl FgoApp {
    pub(super) fn save_ocr_rois(&mut self) {
        let path = self.project_root.join("config").join("ocr_rois.json");
        match self.ocr_rois.save(&path) {
            Ok(()) => {
                let msg = format!("已保存 OCR 区域到 {}", path.display());
                self.push_log(format!("[CONFIG] {msg}"));
                self.roi_toast = Some("已保存（重启任务生效）".into());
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
        // Double-framed comic viewport panel: crisp white paper outer frame + dark 16:9 stage
        card_frame()
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());

                // Slim 1-row comic viewport toolbar
                ui.horizontal(|ui| {
                    let coord_label = match self.hover_logic_pos {
                        Some((lx, ly)) => format!("({lx:4}, {ly:3}) · 1280×720"),
                        None => "1280×720".to_string(),
                    };
                    sticker_badge(ui, &coord_label, AMBER_BG, ACCENT_AMBER);
                    ui.add_space(6.0);

                    if !self.roi_edit_mode {
                        let pt_changed = ui
                            .add_enabled(
                                !is_running,
                                egui::Checkbox::new(
                                    &mut self.ui_settings.tap_passthrough,
                                    "画面透传",
                                ),
                            )
                            .changed();
                        if pt_changed {
                            self.persist_ui_settings();
                        }
                    }

                    let roi_btn = egui::Button::new(
                        RichText::new(if self.roi_edit_mode {
                            "退出校准"
                        } else {
                            "校准 OCR"
                        })
                        .size(12.0)
                        .strong()
                        .color(if self.roi_edit_mode {
                            TEXT_ON_ACCENT
                        } else {
                            TEXT_PRIMARY
                        }),
                    )
                    .fill(if self.roi_edit_mode {
                        ACCENT_BLUE
                    } else {
                        BG_ELEVATED
                    })
                    .stroke(Stroke::new(
                        1.2_f32,
                        if self.roi_edit_mode {
                            INK_OUTLINE
                        } else {
                            BORDER_SUBTLE
                        },
                    ))
                    .corner_radius(CornerRadius::same(6));
                    if ui.add(roi_btn).clicked() {
                        self.roi_edit_mode = !self.roi_edit_mode;
                        self.roi_drag_start = None;
                        self.roi_drag_cur = None;
                        if self.roi_edit_mode {
                            self.run_roi_ocr_test();
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_reg = self.last_frame.is_some() && self.regression_rx.is_none();
                        if secondary_button(ui, "抓取回归样本", Vec2::new(100.0, 26.0), can_reg) {
                            self.export_current_regression_pack();
                        }
                        ui.add_space(6.0);
                        if secondary_button(ui, "单帧截屏", Vec2::new(82.0, 26.0), !is_running) {
                            self.start_worker(true);
                        }
                    });
                });

                if self.roi_edit_mode {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("roi_target_combo")
                            .selected_text(self.roi_target.label())
                            .width(128.0)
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
                        ui.label(numeric_text(
                            format!("[{}..{}, {}..{}]", r[0], r[2], r[1], r[3]),
                            12.0,
                            ACCENT_AMBER,
                        ));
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
                            pill_badge(ui, res, BLUE_BG, ACCENT_BLUE_TEXT);
                        }
                        if let Some(toast) = &self.roi_toast {
                            ui.label(RichText::new(toast).size(12.0).color(ACCENT_GREEN));
                        }
                    });
                }

                ui.add_space(8.0);
                self.hover_logic_pos = None;

                // Dark cinema stage framed by crisp espresso ink border
                Frame::new()
                    .fill(BG_VIEWPORT)
                    .stroke(Stroke::new(1.8_f32, INK_OUTLINE))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        let stage_rect = ui.max_rect();
                        ui.set_min_size(ui.available_size());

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
                                    .corner_radius(CornerRadius::same(4));
                                if self.roi_edit_mode {
                                    img = img.sense(Sense::click_and_drag());
                                } else {
                                    img = img.sense(Sense::click());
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
                                            self.roi_target
                                                .set(&mut self.ocr_rois, [a.0, a.1, b.0, b.1]);
                                            self.roi_toast =
                                                Some("未保存（点「保存」写入配置）".into());
                                            self.run_roi_ocr_test();
                                        }
                                    }

                                    let painter = ui.painter();
                                    for &t in RoiTarget::ALL {
                                        let r = t.get(&self.ocr_rois);
                                        let active = t == self.roi_target;
                                        let box_rect = egui::Rect::from_min_max(
                                            pos2(
                                                rect.left() + r[0] as f32 * sx,
                                                rect.top() + r[1] as f32 * sy,
                                            ),
                                            pos2(
                                                rect.left() + r[2] as f32 * sx,
                                                rect.top() + r[3] as f32 * sy,
                                            ),
                                        );
                                        let (stroke_col, fill_col) = if active {
                                            (AHOGE_GOLD, alpha(AHOGE_GOLD, 48))
                                        } else {
                                            (alpha(ACCENT_BLUE, 190), alpha(ACCENT_BLUE, 26))
                                        };
                                        painter.rect_filled(box_rect, 2.0, fill_col);
                                        painter.rect_stroke(
                                            box_rect,
                                            2.0,
                                            Stroke::new(
                                                if active { 2.0_f32 } else { 1.0_f32 },
                                                stroke_col,
                                            ),
                                            egui::StrokeKind::Outside,
                                        );
                                        painter.text(
                                            pos2(
                                                box_rect.left(),
                                                (box_rect.top() - 13.0).max(rect.top()),
                                            ),
                                            egui::Align2::LEFT_TOP,
                                            t.short_label(),
                                            egui::FontId::proportional(11.0),
                                            stroke_col,
                                        );
                                    }
                                    if let (Some(a), Some(b)) =
                                        (self.roi_drag_start, self.roi_drag_cur)
                                    {
                                        let drag_rect = egui::Rect::from_min_max(
                                            pos2(
                                                rect.left() + a.0.min(b.0) as f32 * sx,
                                                rect.top() + a.1.min(b.1) as f32 * sy,
                                            ),
                                            pos2(
                                                rect.left() + a.0.max(b.0) as f32 * sx,
                                                rect.top() + a.1.max(b.1) as f32 * sy,
                                            ),
                                        );
                                        painter.rect_filled(
                                            drag_rect,
                                            2.0,
                                            alpha(ACCENT_GREEN, 54),
                                        );
                                        painter.rect_stroke(
                                            drag_rect,
                                            2.0,
                                            Stroke::new(2.0_f32, ACCENT_GREEN),
                                            egui::StrokeKind::Outside,
                                        );
                                    }
                                } else if !is_running
                                    && self.ui_settings.tap_passthrough
                                    && resp.clicked()
                                {
                                    if let Some(p) = resp.interact_pointer_pos() {
                                        let (lx, ly) = to_logic(p);
                                        manual_tap = Some((lx as i32, ly as i32));
                                    }
                                }

                                if let Some(tap) = self.last_tick.as_ref().and_then(|t| t.tap) {
                                    let pt = pos2(
                                        rect.left() + tap.0 as f32 * sx,
                                        rect.top() + tap.1 as f32 * sy,
                                    );
                                    let painter = ui.painter();
                                    painter.circle_stroke(
                                        pt,
                                        15.0,
                                        Stroke::new(2.0_f32, alpha(ACCENT_RED, 210)),
                                    );
                                    painter.circle_filled(pt, 3.5, ACCENT_RED);
                                }

                                if !self.replay_ui.recent_ripples.is_empty() {
                                    let painter = ui.painter();
                                    for &(lx, ly, ts, is_swipe) in &self.replay_ui.recent_ripples {
                                        let age = ts.elapsed().as_secs_f32();
                                        let fade = (1.0 - age / 1.5).clamp(0.0, 1.0);
                                        let a = (fade * 220.0).round() as u8;
                                        let pt = pos2(
                                            rect.left() + lx as f32 * sx,
                                            rect.top() + ly as f32 * sy,
                                        );
                                        let col = if is_swipe { AHOGE_GOLD } else { ACCENT_BLUE };
                                        let radius = 10.0 + (1.0 - fade) * 20.0;
                                        painter.circle_stroke(
                                            pt,
                                            radius,
                                            Stroke::new(2.2_f32, alpha(col, a)),
                                        );
                                        painter.circle_filled(pt, 4.0, alpha(col, a));
                                    }
                                }
                            });
                            if let Some((lx, ly)) = manual_tap {
                                self.send_manual_tap(lx, ly);
                            }
                        } else {
                            // Subtle dark halftone dots on idle stage
                            paint_manga_halftone(
                                ui.painter(),
                                stage_rect,
                                18.0,
                                1.1,
                                alpha(TEXT_WHITE, 11),
                            );

                            let avail = ui.available_size();
                            let serial_line = format!(
                                "{} · {}",
                                self.ui_settings.serial,
                                if self.ui_settings.use_scrcpy {
                                    "Scrcpy VT 1080p"
                                } else {
                                    "ADB"
                                }
                            );
                            let block_w = 368.0_f32.min(avail.x - 24.0).max(260.0);
                            ui.vertical(|ui| {
                                ui.add_space(((avail.y - 140.0) * 0.46).max(24.0));

                                // Centered Q-Saber sticker portrait + comic speech bubble
                                ui.horizontal(|ui| {
                                    let lead = ((avail.x - block_w) * 0.5).max(8.0);
                                    ui.add_space(lead);

                                    // Q-Saber portrait inside Ahoge Gold comic badge
                                    let (avatar_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(78.0), Sense::hover());
                                    ui.painter().rect_filled(
                                        avatar_r.translate(vec2(3.0, 3.0)),
                                        CornerRadius::same(16),
                                        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 95),
                                    );
                                    ui.painter().rect(
                                        avatar_r,
                                        CornerRadius::same(16),
                                        AHOGE_GOLD,
                                        Stroke::new(2.0_f32, INK_OUTLINE),
                                        egui::StrokeKind::Inside,
                                    );
                                    if let Some(tex) = &self.app_icon_tex {
                                        let uv = egui::Rect::from_min_max(
                                            pos2(0.0, 0.0),
                                            pos2(1.0, 1.0),
                                        );
                                        ui.painter().image(
                                            tex.id(),
                                            avatar_r.shrink(4.0),
                                            uv,
                                            egui::Color32::WHITE,
                                        );
                                    }

                                    ui.add_space(16.0);

                                    // Auto-sized comic speech bubble with left pointer tail
                                    let bub_resp = Frame::new()
                                        .fill(BG_SURFACE)
                                        .stroke(Stroke::new(1.8_f32, INK_OUTLINE))
                                        .corner_radius(CornerRadius::same(10))
                                        .inner_margin(Margin::symmetric(16, 12))
                                        .shadow(egui::epaint::Shadow {
                                            offset: [3, 3],
                                            blur: 0,
                                            spread: 0,
                                            color: egui::Color32::from_rgba_unmultiplied(
                                                0, 0, 0, 90,
                                            ),
                                        })
                                        .show(ui, |ui| {
                                            ui.vertical(|ui| {
                                                let headline = if self.preview_connecting {
                                                    "御主，正在连接模拟器画面…"
                                                } else {
                                                    "御主，尚未检测到模拟器画面！"
                                                };
                                                ui.label(sans_job(
                                                    headline,
                                                    13.5,
                                                    0.1,
                                                    TEXT_PRIMARY,
                                                    true,
                                                ));
                                                ui.add_space(4.0);
                                                let sub_line = if self.preview_connecting {
                                                    serial_line.clone()
                                                } else if self.preview_error.is_some() {
                                                    format!("{serial_line} · 自动重连中")
                                                } else {
                                                    serial_line.clone()
                                                };
                                                ui.label(numeric_text(
                                                    &sub_line,
                                                    11.5,
                                                    TEXT_SECONDARY,
                                                ));
                                            });
                                        })
                                        .response;

                                    // Paint crisp comic tail pointing toward Q-Saber
                                    let br = bub_resp.rect;
                                    let cy = br.center().y;
                                    let tail_pts = vec![
                                        pos2(br.left() + 1.5, cy - 6.5),
                                        pos2(br.left() - 9.5, cy),
                                        pos2(br.left() + 1.5, cy + 6.5),
                                    ];
                                    ui.painter().add(Shape::convex_polygon(
                                        tail_pts.clone(),
                                        BG_SURFACE,
                                        Stroke::NONE,
                                    ));
                                    ui.painter().line_segment(
                                        [tail_pts[0], tail_pts[1]],
                                        Stroke::new(1.8_f32, INK_OUTLINE),
                                    );
                                    ui.painter().line_segment(
                                        [tail_pts[1], tail_pts[2]],
                                        Stroke::new(1.8_f32, INK_OUTLINE),
                                    );
                                    // Clean seam fill over bubble left stroke
                                    ui.painter().rect_filled(
                                        egui::Rect::from_min_max(
                                            pos2(br.left() - 0.5, cy - 5.2),
                                            pos2(br.left() + 3.0, cy + 5.2),
                                        ),
                                        CornerRadius::ZERO,
                                        BG_SURFACE,
                                    );
                                });

                                ui.add_space(20.0);

                                // Action buttons centered directly beneath
                                ui.horizontal(|ui| {
                                    let (start_label, start_w) = match self.scene_cfg.nav_mode {
                                        QuestNavMode::ChaldeaGate => ("启动清本", 100.0),
                                        QuestNavMode::FreeFarm => ("启动周回", 100.0),
                                        QuestNavMode::MainStory => ("启动推进", 100.0),
                                    };
                                    let total_w = 96.0 + 12.0 + start_w;
                                    ui.add_space(((avail.x - total_w) * 0.5).max(0.0));
                                    if secondary_button(
                                        ui,
                                        if self.preview_connecting {
                                            "连接中…"
                                        } else {
                                            "立即重连"
                                        },
                                        Vec2::new(96.0, 32.0),
                                        !is_running && !self.preview_connecting,
                                    ) {
                                        self.stop_idle_preview_async();
                                        self.preview_error_logged = false;
                                        self.start_idle_preview();
                                    }
                                    ui.add_space(12.0);
                                    if primary_button(
                                        ui,
                                        start_label,
                                        Vec2::new(start_w, 32.0),
                                        !is_running,
                                    ) {
                                        self.start_worker(false);
                                    }
                                });
                            });
                        }
                    });
            });
    }
}
