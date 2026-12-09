//! "一条龙队列" configuration & run-record status tab (`config/pipeline.json`, `config/run_records.json`).

use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Stroke};
use fgo_scene::{
    ApplePolicy, PipelineConfig, PipelineTaskKind, TaskRunStatus, now_unix_secs,
};

use crate::FgoApp;
use crate::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED, AMBER_BG, BG_CANVAS,
    BG_ELEVATED, BLUE_BG, BORDER_SUBTLE, CINNABAR_BG, INK_OUTLINE, MALACHITE_BG, PURPLE_BG,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::widgets::{card_frame, pill_badge};

impl FgoApp {
    pub(crate) fn persist_pipeline_config(&mut self) {
        let path = self.project_root.join("config").join("pipeline.json");
        if let Err(e) = self.pipeline_cfg.save(&path) {
            self.push_log(format!("[ERROR] 保存一条龙配置失败: {e}"));
        }
    }

    pub(crate) fn persist_run_records(&mut self) {
        let path = self.project_root.join("config").join("run_records.json");
        if let Err(e) = self.run_records.save(&path) {
            self.push_log(format!("[ERROR] 保存任务运行记录失败: {e}"));
        }
    }

    pub(crate) fn ui_pipeline_tab(&mut self, ui: &mut egui::Ui, is_running: bool) {
        let mut cfg_changed = false;
        let mut reset_today = false;
        let mut reset_defaults = false;
        let mut swap_pair: Option<(usize, usize)> = None;

        let now_unix = now_unix_secs();
        let account = self.account_name.clone();
        let enabled_count = self.pipeline_cfg.enabled_count();

        card_frame().show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            ui.horizontal(|ui| {
                pill_badge(
                    ui,
                    &format!(
                        "账号: {}",
                        if account.trim().is_empty() {
                            "default"
                        } else {
                            account.trim()
                        }
                    ),
                    PURPLE_BG,
                    ACCENT_PURPLE,
                );
                pill_badge(
                    ui,
                    &format!("已启用 {enabled_count}/{}", self.pipeline_cfg.tasks.len()),
                    BLUE_BG,
                    ACCENT_CYAN,
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(!is_running, egui::Button::new("重置今日记录"))
                        .clicked()
                    {
                        reset_today = true;
                    }
                    if ui
                        .add_enabled(!is_running, egui::Button::new("恢复默认"))
                        .clicked()
                    {
                        reset_defaults = true;
                    }
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("按顺序执行勾选任务；每日一次任务依据国服 04:00 日切自动跳过已完成项。")
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    cfg_changed |= ui
                        .add_enabled(
                            !is_running,
                            egui::Checkbox::new(
                                &mut self.pipeline_cfg.stop_on_task_failure,
                                "任务失败时中止后续队列",
                            ),
                        )
                        .changed();
                });
            });

            ui.add_space(10.0);
            let task_len = self.pipeline_cfg.tasks.len();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for idx in 0..task_len {
                        let task = &mut self.pipeline_cfg.tasks[idx];
                        let rec = self.run_records.get(&account, &task.id).cloned();
                        let done_today =
                            self.run_records.is_done_today(&account, &task.id, now_unix);

                        Frame::new()
                            .fill(BG_CANVAS)
                            .stroke(Stroke::new(
                                if task.enabled { 1.4_f32 } else { 1.1_f32 },
                                if task.enabled { INK_OUTLINE } else { BORDER_SUBTLE },
                            ))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                cfg_changed |= ui
                                    .add_enabled(!is_running, egui::Checkbox::new(&mut task.enabled, ""))
                                    .changed();
                                ui.label(
                                    RichText::new(format!("{}. {}", idx + 1, task.kind.label()))
                                        .size(13.5)
                                        .strong()
                                        .color(if task.enabled {
                                            TEXT_PRIMARY
                                        } else {
                                            TEXT_MUTED
                                        }),
                                );

                                // Per-account run status badge
                                if done_today {
                                    pill_badge(
                                        ui,
                                        "今日已完成",
                                        MALACHITE_BG,
                                        ACCENT_GREEN,
                                    );
                                } else if let Some(r) = &rec {
                                    let (bg, fg) = match r.status {
                                        TaskRunStatus::Done => (MALACHITE_BG, ACCENT_GREEN),
                                        TaskRunStatus::Failed => (CINNABAR_BG, ACCENT_RED),
                                        TaskRunStatus::Running => (AMBER_BG, ACCENT_AMBER),
                                        TaskRunStatus::Skipped => (BG_ELEVATED, TEXT_SECONDARY),
                                        TaskRunStatus::Pending => (BG_ELEVATED, TEXT_MUTED),
                                    };
                                    pill_badge(ui, r.status.label(), bg, fg);
                                } else {
                                    pill_badge(ui, "待执行", BG_ELEVATED, TEXT_MUTED);
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled(
                                                !is_running && idx + 1 < task_len,
                                                egui::Button::new("下移").small(),
                                            )
                                            .clicked()
                                        {
                                            swap_pair = Some((idx, idx + 1));
                                        }
                                        if ui
                                            .add_enabled(
                                                !is_running && idx > 0,
                                                egui::Button::new("上移").small(),
                                            )
                                            .clicked()
                                        {
                                            swap_pair = Some((idx - 1, idx));
                                        }
                                    },
                                );
                            });

                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(task.kind.description())
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );

                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                cfg_changed |= ui
                                    .add_enabled(
                                        !is_running,
                                        egui::Checkbox::new(&mut task.daily_once, "每日仅执行一次"),
                                    )
                                    .changed();

                                if matches!(
                                    task.kind,
                                    PipelineTaskKind::StoryPush | PipelineTaskKind::FreeQuestFarm
                                ) {
                                    ui.add_space(10.0);
                                    let runs_label = if task.kind == PipelineTaskKind::StoryPush {
                                        "最大场次 (0=不限):"
                                    } else {
                                        "目标刷本场次:"
                                    };
                                    ui.label(
                                        RichText::new(runs_label).size(11.5).color(TEXT_SECONDARY),
                                    );
                                    let min_runs = if task.kind == PipelineTaskKind::FreeQuestFarm {
                                        1
                                    } else {
                                        0
                                    };
                                    let mut runs = task.target_runs.max(min_runs);
                                    let drag = ui.add_enabled(
                                        !is_running,
                                        egui::DragValue::new(&mut runs).range(min_runs..=99),
                                    );
                                    if drag.changed() {
                                        task.target_runs = runs;
                                        cfg_changed = true;
                                    }

                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new("AP 策略:").size(11.5).color(TEXT_SECONDARY),
                                    );
                                    let prev_policy = task.apple_policy;
                                    egui::ComboBox::from_id_salt(format!("apple_policy_{}", task.id))
                                        .selected_text(task.apple_policy.label())
                                        .show_ui(ui, |ui| {
                                            for &policy in ApplePolicy::ALL {
                                                ui.selectable_value(
                                                    &mut task.apple_policy,
                                                    policy,
                                                    policy.label(),
                                                );
                                            }
                                        });
                                    if task.apple_policy != prev_policy {
                                        cfg_changed = true;
                                    }
                                }
                            });

                            if let Some(r) = rec.filter(|r| !r.last_summary.is_empty()) {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!(
                                        "上次记录: {} (场次={} 耗苹果={})",
                                        r.last_summary, r.completed_runs, r.apples_used
                                    ))
                                    .monospace()
                                    .size(11.0)
                                    .color(TEXT_SECONDARY),
                                );
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
        });

        if let Some((a, b)) = swap_pair {
            self.pipeline_cfg.tasks.swap(a, b);
            cfg_changed = true;
        }
        if reset_defaults {
            self.pipeline_cfg = PipelineConfig::default();
            cfg_changed = true;
            self.push_log("[PIPELINE] 已恢复默认一条龙任务队列");
        }
        if cfg_changed {
            self.persist_pipeline_config();
        }
        if reset_today {
            let acc = self.account_name.clone();
            self.run_records.reset_account(&acc);
            self.persist_run_records();
            self.push_log(format!("[PIPELINE] 已重置账号 {acc} 的任务运行记录"));
        }
    }
}
