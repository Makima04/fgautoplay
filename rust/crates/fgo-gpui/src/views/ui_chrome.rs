//! Sidebar and header chrome views.

use crate::*;

impl FgoGpuiApp {
    // ── Sidebar (`196px`) ─────────────────────────────────────────────────────

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> Div {
        let running = self.is_running();
        let transport_short = compact_transport_badge(&self.transport_label);
        let fps = self.viewport.read(cx).fps();
        let fps_text = if fps > 0.5 {
            format!("{fps:.0} FPS")
        } else {
            "IDLE".into()
        };
        let has_icon = self.app_icon_path.is_file();

        let make_group = |title: &'static str, tabs: &'static [Tab], cx: &mut Context<Self>| {
            let mut g = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .px(px(8.0))
                        .pt(px(4.0))
                        .pb(px(2.0))
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_muted())
                        .child(title),
                );
            for &tab in tabs {
                let active = self.active_tab == tab;
                let btn = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "nav-tab-{}",
                        tab.label()
                    ))))
                    .px(px(11.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(if active {
                        FontWeight::EXTRA_BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .bg(if active { ahoge_gold() } else { bg_chrome() })
                    .text_color(if active { ink_outline() } else { text_secondary() })
                    .border_2()
                    .border_color(if active { ink_outline() } else { bg_chrome() })
                    .when(active, |d| d.shadow(comic_shadow(2.0)))
                    .hover(|s| s.bg(if active { ahoge_gold() } else { bg_hover() }))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.switch_tab(tab, cx);
                        cx.notify();
                    }))
                    .child(div().text_sm().child(tab.icon()))
                    .child(tab.label());
                g = g.child(btn);
            }
            g
        };

        let core_group = make_group("核心作业", Tab::CORE, cx);
        let sys_group = make_group("配置与诊断", Tab::SYSTEM, cx);

        div()
            .w(px(196.0))
            .h_full()
            .bg(bg_chrome())
            .border_r_2()
            .border_color(ink_outline())
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            // Brand header (`32×32` Q-Saber sticker + `FGA` + `APRIL EDITION`)
            .child(
                div()
                    .pb(px(10.0))
                    .border_b_2()
                    .border_color(border_divider())
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(34.0))
                            .rounded(px(8.0))
                            .bg(ahoge_gold())
                            .border_2()
                            .border_color(ink_outline())
                            .shadow(comic_shadow(2.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(has_icon, |d| {
                                d.child(img(self.app_icon_path.clone()).size_full())
                            })
                            .when(!has_icon, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(ink_outline())
                                        .child("FGA"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(ink_outline())
                                            .child("FGA"),
                                    )
                                    .child(badge("APRIL", ahoge_gold(), ink_outline())),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_muted())
                                    .child("APRIL EDITION"),
                            ),
                    ),
            )
            // Grouped navigation rail
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(core_group)
                    .child(sys_group),
            )
            // Bottom clickable device status card -> jumps to Config -> Engine
            .child(
                div()
                    .id("sidebar-device-card")
                    .bg(bg_surface())
                    .border_2()
                    .border_color(ink_outline())
                    .rounded(px(10.0))
                    .shadow(comic_shadow(2.0))
                    .p(px(10.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(bg_hover()))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Engine;
                        this.switch_tab(Tab::Config, cx);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if running {
                                        accent_green()
                                    } else {
                                        text_primary()
                                    })
                                    .child(if running { "● 运行中" } else { "○ 待机" }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(accent_blue())
                                    .child(fps_text),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .truncate()
                            .child(self.settings.serial.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .truncate()
                            .child(transport_short),
                    ),
            )
    }

    // ── Header (`54px`) ───────────────────────────────────────────────────────

    pub(crate) fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let running = self.is_running();
        let recording = self.is_recording();

        let (pill_label, pill_bg, pill_fg) = if recording {
            ("手打录制中", red_bg(), accent_red())
        } else if running && !self.is_local_running() && self.is_member_busy() {
            ("成员接单中", bg_accent_tint(), accent_blue())
        } else if running {
            match self.run_kind {
                RunKind::Pipeline => ("一条龙运行中", green_bg(), accent_green()),
                RunKind::AutoRaise => ("自动养成中", amber_bg(), accent_amber()),
                RunKind::CeBomb => ("搓丸子中", amber_bg(), accent_amber()),
                RunKind::DexScan => ("图鉴扫描中", bg_accent_tint(), accent_blue()),
                RunKind::MysticCodeScan => ("礼装扫描中", bg_accent_tint(), accent_blue()),
                RunKind::AccountSwitch => ("切换账号中", bg_accent_tint(), accent_blue()),
                _ => ("自动运行中", green_bg(), accent_green()),
            }
        } else if self.last_stop_reason.is_some() {
            ("异常停机", red_bg(), accent_red())
        } else {
            ("待机就绪", bg_elevated(), text_secondary())
        };

        let telemetry = if recording {
            format!(
                "已捕获 {} 次点击 · {} 帧关键画面{}",
                self.rec_taps,
                self.rec_keyframes,
                self.rec_touch_device
                    .as_deref()
                    .map(|d| format!(" · {d}"))
                    .unwrap_or_default()
            )
        } else if let Some(t) = &self.last_tick {
            format!(
                "T{} · {} · {} · {:.0}ms",
                t.n,
                t.state,
                t.screen.as_str(),
                t.elapsed_ms
            )
        } else if let Some(order) = &self.srv.active_order {
            let short_id = &order.order_id[..order.order_id.len().min(8)];
            format!("成员订单 {short_id} · {}", order.phase)
        } else {
            format!(
                "账号: {} · {}",
                self.story_progress.active_account(),
                self.preview_status
            )
        };

        let rec_btn = if recording {
            secondary_button("■ 停止录制", true)
                .id("hdr-stop-rec")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.stop_active_worker();
                    cx.notify();
                }))
        } else {
            secondary_button("● 录制手打", false)
                .id("hdr-start-rec")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.start_manual_recording(cx);
                    cx.notify();
                }))
        };

        let cta = if running {
            primary_button("■ 停止运行", accent_red(), rgb(0xFFFFFF))
                .id("cta-stop")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.stop_active_worker();
                    cx.notify();
                }))
        } else {
            primary_button("▶ 启动", accent_green(), rgb(0xFFFFFF))
                .id("cta-start")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    match this.active_tab {
                        Tab::Pipeline => {
                            let pcfg = this.pipeline_cfg.clone();
                            this.start_scene(false, Some(pcfg), cx);
                        }
                        Tab::AutoRaise => this.start_auto_raise(cx),
                        Tab::CeBomb => this.start_ce_bomb(cx),
                        _ => this.start_scene(false, None, cx),
                    }
                    cx.notify();
                }))
        };

        div()
            .h(px(54.0))
            .w_full()
            .bg(bg_surface())
            .border_b_2()
            .border_color(ink_outline())
            .px(px(16.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(text_primary())
                            .child(self.active_tab.label()),
                    )
                    .child(badge(pill_label, pill_bg, pill_fg))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .truncate()
                            .child(telemetry),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when_some(self.status_toast.clone(), |d, toast| {
                        d.child(badge(toast, amber_bg(), accent_amber()))
                    })
                    .when(self.active_tab != Tab::Dispatch && (!running || recording), |d| {
                        d.child(rec_btn)
                    })
                    .when(self.active_tab != Tab::Dispatch || running, |d| d.child(cta)),
            )
    }

}
