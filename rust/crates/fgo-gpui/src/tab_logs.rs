//! Runtime logs tab view.

use super::*;

impl FgoGpuiApp {
    // ── Tab 6: Logs (运行日志) ────────────────────────────────────────────────

    pub(super) fn render_logs(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div()
            .id("logs-scroll")
            .flex_1()
            .overflow_y_scroll()
            .bg(bg_surface())
            .border_2()
            .border_color(ink_outline())
            .rounded(px(12.0))
            .shadow(comic_shadow(2.0))
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .text_xs();

        let mut shown = 0usize;
        for line in &self.logs {
            let keep = match self.log_filter {
                LogFilter::All => true,
                LogFilter::Errors => {
                    line.contains("[ERROR]") || line.contains("stop=") || line.contains("失败")
                }
                LogFilter::Battle => {
                    line.contains("Battle")
                        || line.contains("[DIAG]")
                        || line.contains("[REPLAY]")
                        || line.contains("[AUTO_RAISE]")
                        || line.contains("[CE_BOMB]")
                        || line.contains("[DEX]")
                        || line.contains("[MC_SCAN]")
                }
            };
            if !keep {
                continue;
            }
            shown += 1;
            let color = if line.contains("[ERROR]") || line.contains("stop=") {
                accent_red()
            } else if line.contains("[DIAG]")
                || line.contains("[AUTO_RAISE]")
                || line.contains("[CE_BOMB]")
                || line.contains("[REC]")
            {
                accent_amber()
            } else if line.contains("[SCRCPY")
                || line.contains("[GPUI]")
                || line.contains("[DEX]")
                || line.contains("[MC_SCAN]")
            {
                accent_blue()
            } else {
                text_primary()
            };
            rows = rows.child(div().text_color(color).child(line.clone()));
        }

        div()
            .flex_1()
            .size_full()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                secondary_button("全部", self.log_filter == LogFilter::All)
                                    .id("log-flt-all")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.log_filter = LogFilter::All;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button(
                                    "错误与停机",
                                    self.log_filter == LogFilter::Errors,
                                )
                                .id("log-flt-err")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.log_filter = LogFilter::Errors;
                                    cx.notify();
                                })),
                            )
                            .child(
                                secondary_button(
                                    "战斗与诊断",
                                    self.log_filter == LogFilter::Battle,
                                )
                                .id("log-flt-battle")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.log_filter = LogFilter::Battle;
                                    cx.notify();
                                })),
                            )
                            .child(
                                div()
                                    .pl(px(8.0))
                                    .text_xs()
                                    .text_color(text_muted())
                                    .child(format!("显示 {shown} / 共 {} 条", self.logs.len())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                secondary_button("清空界面日志", false)
                                    .id("logs-clear")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.logs.clear();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("打开 logs/ 目录", false)
                                    .id("logs-open-dir")
                                    .on_click(cx.listener(|this, _ev, _window, _cx| {
                                        open_in_finder(&this.root.join("logs"));
                                    })),
                            ),
                    ),
            )
            .child(rows)
            .into_any_element()
    }
}
