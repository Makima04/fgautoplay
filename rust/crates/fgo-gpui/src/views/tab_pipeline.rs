//! Pipeline tab view.

use crate::*;

impl FgoGpuiApp {
    // ── Tab 2: Pipeline (一条龙) ───────────────────────────────────────────────

    pub(crate) fn render_pipeline(&self, cx: &mut Context<Self>) -> AnyElement {
        let acct = self.story_progress.active_account().to_string();
        let now = now_unix_secs();

        let mut task_list = div().flex().flex_col().gap(px(10.0));
        for (idx, task) in self.pipeline_cfg.tasks.iter().enumerate() {
            let rec = self.run_records.get(&acct, &task.id);
            let done_today =
                task.daily_once && self.run_records.is_done_today(&acct, &task.id, now);
            let status_text = if done_today {
                "今日已完成".to_string()
            } else if let Some(r) = rec {
                format!(
                    "{} ({}/{})",
                    r.status.label(),
                    r.completed_runs,
                    r.target_runs
                )
            } else {
                "未运行".to_string()
            };

            let row = comic_card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    secondary_button(
                                        if task.enabled {
                                            "✓ 已启用"
                                        } else {
                                            "○ 未启用"
                                        },
                                        task.enabled,
                                    )
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "pipe-toggle-{idx}"
                                    ))))
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                            t.enabled = !t.enabled;
                                            this.save_pipeline();
                                            cx.notify();
                                        }
                                    })),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .child(task.kind.label()),
                                )
                                .when(task.daily_once, |d| {
                                    d.child(badge("每日一次", amber_bg(), accent_amber()))
                                }),
                        )
                        .child(badge(
                            status_text,
                            if done_today {
                                green_bg()
                            } else {
                                bg_elevated()
                            },
                            if done_today {
                                accent_green()
                            } else {
                                text_secondary()
                            },
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child(task.kind.description()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div().text_xs().text_color(text_secondary()).child(format!(
                                "目标场次: {} | 苹果: {}",
                                task.target_runs,
                                task.apple_policy.label()
                            )),
                        )
                        .child(
                            secondary_button("-1", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-dec-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        t.target_runs = t.target_runs.saturating_sub(1);
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            secondary_button("+1", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-inc-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        t.target_runs = t.target_runs.saturating_add(1);
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            secondary_button("+5", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-inc5-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        t.target_runs = t.target_runs.saturating_add(5);
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            secondary_button("切换苹果 ↻", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "pipe-apple-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    if let Some(t) = this.pipeline_cfg.tasks.get_mut(idx) {
                                        let all = ApplePolicy::ALL;
                                        let pos = all
                                            .iter()
                                            .position(|&p| p == t.apple_policy)
                                            .unwrap_or(0);
                                        t.apple_policy = all[(pos + 1) % all.len()];
                                        this.save_pipeline();
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            task_list = task_list.child(row);
        }

        div()
            .id("tab-pipeline")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div().text_sm().text_color(text_secondary()).child(format!(
                            "账号: {acct} · 已启用 {} 项任务 (config/pipeline.json)",
                            self.pipeline_cfg.enabled_count()
                        )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                secondary_button("重置今日记录", false)
                                    .id("pipe-reset-records")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let acct = this.story_progress.active_account().to_string();
                                        this.run_records.reset_account(&acct);
                                        let _ = this.run_records.save(
                                            &this.root.join("config").join("run_records.json"),
                                        );
                                        this.status_toast = Some("已重置今日运行记录".into());
                                        cx.notify();
                                    })),
                            )
                            .child(
                                primary_button("⚡ 运行一条龙", ahoge_gold(), ink_outline())
                                    .id("pipe-launch")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let pcfg = this.pipeline_cfg.clone();
                                        this.start_scene(false, Some(pcfg), cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(task_list)
            .into_any_element()
    }

}
