//! Native GPUI management panel wrapping `fgo-dispatch` over loopback HTTP.

use std::fs::OpenOptions;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::thread;

use crate::*;

const ORDER_FILTERS: &[(&str, &str)] = &[
    ("", "全部"),
    ("unused", "未使用"),
    ("queued", "排队中"),
    ("running", "执行中"),
    ("review", "待核查"),
    ("completed", "已完成"),
    ("closed", "已关闭"),
];

impl FgoGpuiApp {
    // ── Controller methods ───────────────────────────────────────────────────

    fn set_dispatch_url_preset(&mut self, url: &'static str, cx: &mut Context<Self>) {
        self.dispatch.url = url.to_string();
        self.dispatch.confirm_start_live = false;
        self.dispatch_url_input
            .update(cx, |inp, cx| inp.set_value(url, cx));
        self.dispatch.error = None;
    }

    fn load_live_admin_key(&mut self, cx: &mut Context<Self>) {
        match read_local_live_admin_token() {
            Ok(token) => {
                self.dispatch.token = token;
                self.dispatch_token_input
                    .update(cx, |inp, cx| inp.set_value("", cx));
                self.dispatch.error = None;
                self.status_toast = Some("已从本机读取实机管理密钥（仅存内存）".into());
            }
            Err(msg) => {
                self.dispatch.error = Some(msg);
            }
        }
    }

    pub(crate) fn connect_dispatch(&mut self, cx: &mut Context<Self>) {
        let url = match normalize_loopback_url(&self.dispatch.url) {
            Ok(u) => u,
            Err(msg) => {
                self.dispatch.error = Some(msg);
                return;
            }
        };
        if self.dispatch.token.is_empty() {
            self.dispatch.error = Some("请先输入或读取管理密钥。".into());
            return;
        }
        self.dispatch.url = url.clone();
        self.dispatch_url_input
            .update(cx, |inp, cx| inp.set_value(url, cx));
        self.dispatch.poll_gen = self.dispatch.poll_gen.wrapping_add(1);
        self.dispatch.error = None;
        self.dispatch.page = 0;
        self.refresh_dispatch_overview(cx);
    }

    pub(crate) fn disconnect_dispatch(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        self.dispatch.poll_gen = self.dispatch.poll_gen.wrapping_add(1);
        self.dispatch.connected = false;
        self.dispatch.busy = false;
        self.dispatch.token.clear();
        self.dispatch_token_input
            .update(cx, |inp, cx| inp.set_value("", cx));
        self.dispatch.clear_session_data();
        self.dispatch.error = message;
    }

    pub(crate) fn refresh_dispatch_overview(&mut self, cx: &mut Context<Self>) {
        if self.dispatch.token.is_empty() {
            return;
        }
        let client = match DispatchClient::new(&self.dispatch.url) {
            Ok(c) => c,
            Err(err) => {
                self.dispatch.error = Some(err.message());
                return;
            }
        };
        let url = client.base_url().to_string();
        let token = self.dispatch.token.clone();
        let state = (!self.dispatch.state_filter.is_empty()).then(|| self.dispatch.state_filter.clone());
        let page = self.dispatch.page;
        let gen = self.dispatch.poll_gen;
        self.dispatch.request_seq = self.dispatch.request_seq.wrapping_add(1);
        let seq = self.dispatch.request_seq;
        self.dispatch.busy = true;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.fetch_overview(&token, state.as_deref(), page);
            let _ = tx.try_send(AppEvent::DispatchOverview {
                gen,
                seq,
                url,
                result,
            });
        });
        cx.notify();
    }

    pub(crate) fn ensure_dispatch_poll(&mut self, cx: &mut Context<Self>) {
        if self.dispatch.poll_running
            || !needs_dispatch_poll(
                self.active_tab == Tab::Dispatch,
                self.app_visible,
                self.dispatch.connected,
            )
        {
            return;
        }
        self.dispatch.poll_running = true;
        cx.spawn(async move |this: WeakEntity<FgoGpuiApp>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        if !needs_dispatch_poll(
                            view.active_tab == Tab::Dispatch,
                            view.app_visible,
                            view.dispatch.connected,
                        ) {
                            view.dispatch.poll_running = false;
                            return false;
                        }
                        if !view.dispatch.busy && !view.dispatch.issuing && !view.dispatch.saving_account
                        {
                            view.refresh_dispatch_overview(cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn issue_dispatch_codes(&mut self, cx: &mut Context<Self>) {
        if self.dispatch.issuing || self.dispatch.token.is_empty() {
            return;
        }
        if self.dispatch.issued_batch.is_some() && !self.dispatch.confirm_discard_batch {
            self.dispatch.confirm_discard_batch = true;
            self.dispatch.issue_error =
                Some("请先保存当前这批明码；再次点击「生成兑换码」会替换并清空旧批次。".into());
            return;
        }
        let Some(ov) = &self.dispatch.overview else {
            return;
        };
        let account = if ov.accounts.is_some() {
            if self.dispatch.issue_account.is_empty() {
                self.dispatch.issue_error = Some("请先选择一个绑定账号。".into());
                return;
            }
            Some(self.dispatch.issue_account.clone())
        } else {
            None
        };
        let count = self.dispatch.issue_count;
        let max_batch = ov.max_batch.max(1);
        if !(1..=max_batch).contains(&count) {
            self.dispatch.issue_error = Some(format!("数量必须在 1–{max_batch} 之间。"));
            return;
        }
        let client = match DispatchClient::new(&self.dispatch.url) {
            Ok(c) => c,
            Err(err) => {
                self.dispatch.issue_error = Some(err.message());
                return;
            }
        };
        let token = self.dispatch.token.clone();
        let gen = self.dispatch.poll_gen;
        self.dispatch.issuing = true;
        self.dispatch.issue_error = None;
        self.dispatch.confirm_discard_batch = false;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.issue_codes(&token, account.as_deref(), count);
            let _ = tx.try_send(AppEvent::DispatchIssued { gen, result });
        });
        cx.notify();
    }

    fn export_dispatch_codes_txt(&mut self) {
        let Some(batch) = &self.dispatch.issued_batch else {
            return;
        };
        let dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|h| h.join("Downloads"))
            .unwrap_or_else(|| self.root.join("logs"));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("fgo-codes-{}.txt", now_unix_secs()));
        let content = format!("{}\n", batch.codes.join("\n"));
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        match opts.open(&path).and_then(|mut f| f.write_all(content.as_bytes())) {
            Ok(()) => {
                self.dispatch.saved_txt_notice = Some(format!("已导出至 {}", path.display()));
                self.status_toast = Some("兑换码已导出为 TXT".into());
            }
            Err(_) => {
                self.dispatch.issue_error = Some("导出 TXT 失败，请改用「全部复制」。".into());
            }
        }
    }

    fn open_dispatch_account_editor(&mut self, binding: Option<AccountBinding>, cx: &mut Context<Self>) {
        self.dispatch.editor_open = true;
        self.dispatch.account_error = None;
        self.dispatch.draft_instances.clear();
        if let Some(b) = binding {
            self.dispatch.editing_alias = Some(b.alias.clone());
            self.dispatch.editing_previous = b.instances.clone();
            self.dispatch.draft_alias = b.alias.clone();
            self.dispatch.draft_nickname.clear();
            for inst in b.instances {
                self.dispatch.draft_instances.insert(inst);
            }
            self.dispatch_alias_input
                .update(cx, |inp, cx| inp.set_value(b.alias, cx));
            self.dispatch_nickname_input
                .update(cx, |inp, cx| inp.set_value("", cx));
        } else {
            self.dispatch.editing_alias = None;
            self.dispatch.editing_previous.clear();
            self.dispatch.draft_alias.clear();
            self.dispatch.draft_nickname.clear();
            self.dispatch_alias_input
                .update(cx, |inp, cx| inp.set_value("", cx));
            self.dispatch_nickname_input
                .update(cx, |inp, cx| inp.set_value("", cx));
        }
    }

    fn save_dispatch_account(&mut self, cx: &mut Context<Self>) {
        if self.dispatch.saving_account || self.dispatch.token.is_empty() {
            return;
        }
        let instances: Vec<String> = self.dispatch.draft_instances.iter().cloned().collect();
        if instances.is_empty() {
            self.dispatch.account_error = Some("请至少选择一台模拟器。".into());
            return;
        }
        let change = if let Some(alias) = &self.dispatch.editing_alias {
            AccountChange::Bind {
                alias: alias.clone(),
                previous: self.dispatch.editing_previous.clone(),
                instances,
            }
        } else {
            if !validate_alias(&self.dispatch.draft_alias) {
                self.dispatch.account_error =
                    Some("账号别名仅支持 1–64 位英文字母、数字或下划线。".into());
                return;
            }
            let nickname = self.dispatch.draft_nickname.trim().to_string();
            if nickname.is_empty() {
                self.dispatch.account_error = Some("请填写登录记录中显示的完整 B 站昵称。".into());
                return;
            }
            AccountChange::Add {
                alias: self.dispatch.draft_alias.trim().to_string(),
                nickname,
                instances,
            }
        };
        let client = match DispatchClient::new(&self.dispatch.url) {
            Ok(c) => c,
            Err(err) => {
                self.dispatch.account_error = Some(err.message());
                return;
            }
        };
        let token = self.dispatch.token.clone();
        let gen = self.dispatch.poll_gen;
        self.dispatch.saving_account = true;
        self.dispatch.account_error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.save_account(&token, &change);
            let _ = tx.try_send(AppEvent::DispatchAccountSaved { gen, result });
        });
        cx.notify();
    }

    fn start_dispatch_process(&mut self, mode: DispatchLaunchMode, cx: &mut Context<Self>) {
        if self.dispatch.process.is_some() {
            self.dispatch.error = Some("本窗口已托管一个本地调度服务，请先停止后再切换。".into());
            return;
        }
        if mode == DispatchLaunchMode::Live {
            if self.is_running() {
                self.dispatch.error =
                    Some("桌面端正在运行模拟器自动化，请先停止当前任务后再启动实机调度。".into());
                return;
            }
            if !self.dispatch.confirm_start_live {
                self.dispatch.confirm_start_live = true;
                self.dispatch.error = Some(
                    "启动实机服务后会自动领取排队订单并消耗自然 AP；再次点击「确认启动实机」以继续。"
                        .into(),
                );
                return;
            }
        }
        self.dispatch.confirm_start_live = false;
        self.dispatch.error = None;
        self.dispatch.launcher_logs.clear();
        self.dispatch.process_stopping = false;
        self.dispatch.process_gen = self.dispatch.process_gen.wrapping_add(1);
        let gen = self.dispatch.process_gen;
        let tx_line = self.events.control.clone();
        let tx_tok = self.events.control.clone();
        let tx_ready = self.events.control.clone();
        let tx_exit = self.events.control.clone();
        match DispatchProcess::spawn(
            &self.root,
            mode,
            move |line| {
                let _ = tx_line.try_send(AppEvent::DispatchProcessLine { gen, line });
            },
            move |token| {
                let _ = tx_tok.try_send(AppEvent::DispatchAutoToken { gen, mode, token });
            },
            move || {
                let _ = tx_ready.try_send(AppEvent::DispatchLiveReady { gen });
            },
            move |code| {
                let _ = tx_exit.try_send(AppEvent::DispatchProcessExited { gen, mode, code });
            },
        ) {
            Ok(proc_handle) => {
                self.dispatch
                    .push_launcher_line(format!("[正在启动 {}...]", mode.label()));
                self.dispatch.process = Some(proc_handle);
                self.status_toast = Some(format!("正在启动 {}", mode.label()));
            }
            Err(err) => {
                self.dispatch.error = Some(err);
            }
        }
        cx.notify();
    }

    fn stop_dispatch_process(&mut self) {
        if let Some(proc_handle) = &self.dispatch.process {
            proc_handle.request_stop();
            self.dispatch.process_stopping = true;
            self.dispatch
                .push_launcher_line("[正在发送停止信号，等待数据库与进程安全退出...]".into());
        }
    }

    fn retry_dispatch_order(&mut self, id: String, force_ap_risk: bool, cx: &mut Context<Self>) {
        if self.dispatch.releasing_order || self.dispatch.token.is_empty() {
            return;
        }
        if self.dispatch.confirm_retry_id.as_deref() != Some(id.as_str()) {
            self.dispatch.confirm_retry_id = Some(id);
            self.dispatch.confirm_release_id = None;
            return;
        }
        let client = match DispatchClient::new(&self.dispatch.url) {
            Ok(c) => c,
            Err(err) => {
                self.dispatch.error = Some(err.message());
                return;
            }
        };
        let token = self.dispatch.token.clone();
        let gen = self.dispatch.poll_gen;
        self.dispatch.releasing_order = true;
        self.dispatch.error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.retry_order(&token, &id, force_ap_risk);
            let _ = tx.try_send(AppEvent::DispatchOrderRetried { gen, result });
        });
        cx.notify();
    }

    fn release_dispatch_order(&mut self, id: String, cx: &mut Context<Self>) {
        if self.dispatch.releasing_order || self.dispatch.token.is_empty() {
            return;
        }
        if self.dispatch.confirm_release_id.as_deref() != Some(id.as_str()) {
            self.dispatch.confirm_release_id = Some(id);
            self.dispatch.confirm_retry_id = None;
            return;
        }
        let client = match DispatchClient::new(&self.dispatch.url) {
            Ok(c) => c,
            Err(err) => {
                self.dispatch.error = Some(err.message());
                return;
            }
        };
        let token = self.dispatch.token.clone();
        let gen = self.dispatch.poll_gen;
        self.dispatch.releasing_order = true;
        self.dispatch.error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.release_order(&token, &id);
            let _ = tx.try_send(AppEvent::DispatchOrderReleased { gen, result });
        });
        cx.notify();
    }

    fn open_dispatch_web_admin(&mut self) {
        let Ok(url) = normalize_loopback_url(&self.dispatch.url) else {
            self.dispatch.error = Some("服务地址无效，仅支持打开本机 127.0.0.1 地址。".into());
            return;
        };
        let _ = Command::new("/usr/bin/open")
            .arg(format!("{url}/admin"))
            .spawn();
    }

    // ── View rendering ───────────────────────────────────────────────────────

    pub(crate) fn render_dispatch(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut root = div()
            .id("tab-dispatch")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(self.render_dispatch_service_bar(cx).flex_shrink_0());

        if let Some(ov) = &self.dispatch.overview {
            let has_mgmt = ov.management.is_some();
            let subtabs = div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            secondary_button(
                                "兑换与订单",
                                self.dispatch.subtab == DispatchSubTab::Orders,
                            )
                            .id("disp-sub-orders")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.dispatch.subtab = DispatchSubTab::Orders;
                                cx.notify();
                            })),
                        )
                        .when(has_mgmt, |d| {
                            d.child(
                                secondary_button(
                                    "账号管理",
                                    self.dispatch.subtab == DispatchSubTab::Accounts,
                                )
                                .id("disp-sub-accounts")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.dispatch.subtab = DispatchSubTab::Accounts;
                                    cx.notify();
                                })),
                            )
                        })
                        .when(ov.info.pool && !has_mgmt, |d| {
                            d.child(badge(
                                "当前服务版本较旧，不支持账号管理",
                                amber_bg(),
                                accent_amber(),
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_muted())
                                .child(format!(
                                    "每 5 秒自动刷新（离开页签暂停）· 上次 {}",
                                    format_order_time(self.dispatch.last_updated_at)
                                        .split(' ')
                                        .nth(1)
                                        .unwrap_or("—")
                                )),
                        )
                        .child(
                            secondary_button(
                                if self.dispatch.busy { "刷新中..." } else { "立即刷新" },
                                false,
                            )
                            .id("disp-refresh")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.refresh_dispatch_overview(cx);
                            })),
                        ),
                );
            root = root.child(subtabs.flex_shrink_0());
            root = root.child(
                match self.dispatch.subtab {
                    DispatchSubTab::Orders => self.render_dispatch_orders(ov, cx),
                    DispatchSubTab::Accounts => self.render_dispatch_accounts(ov, cx),
                }
                .flex_shrink_0(),
            );
        } else {
            root = root.child(self.render_dispatch_empty().flex_shrink_0());
        }

        root.into_any_element()
    }

    fn render_dispatch_service_bar(&self, cx: &mut Context<Self>) -> Div {
        let mode_badge = if let Some(ov) = &self.dispatch.overview {
            let label = format!(
                "{} · {}",
                if ov.info.live { "实机模式" } else { "演示模式" },
                if ov.info.pool { "双实例" } else { "单实例" }
            );
            let (bg, fg) = if ov.info.live {
                (amber_bg(), accent_amber())
            } else {
                (green_bg(), accent_green())
            };
            badge(label, bg, fg)
        } else {
            badge("未连接", bg_elevated(), text_secondary())
        };

        let is_demo_preset = self.dispatch.url.trim_end_matches('/') == DEMO_DISPATCH_URL;
        let is_live_preset = self.dispatch.url.trim_end_matches('/') == LIVE_DISPATCH_URL;
        let has_token = !self.dispatch.token.is_empty();
        let managing_proc = self.dispatch.process.as_ref();

        let (outer, mut body) = comic_banded_card(
            "本地调度服务（独立进程 · 仅限 127.0.0.1）",
            amber_bg(),
            accent_amber(),
            Some(mode_badge),
        );

        // Row 1: Address presets + loopback URL + open web admin
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    secondary_button("实机 8732", is_live_preset)
                        .id("disp-preset-live")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.set_dispatch_url_preset(LIVE_DISPATCH_URL, cx);
                            cx.notify();
                        })),
                )
                .child(
                    secondary_button("演示 8731", is_demo_preset)
                        .id("disp-preset-demo")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.set_dispatch_url_preset(DEMO_DISPATCH_URL, cx);
                            cx.notify();
                        })),
                )
                .child(div().w(px(220.0)).child(self.dispatch_url_input.clone()))
                .child(
                    secondary_button("打开网页 /admin", false)
                        .id("disp-open-web")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.open_dispatch_web_admin();
                            cx.notify();
                        })),
                ),
        );

        // Row 2: Masked admin token + read live key + connect/disconnect
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(300.0)).child(self.dispatch_token_input.clone()))
                .when(has_token, |d| {
                    d.child(badge("密钥已在内存", green_bg(), accent_green()))
                })
                .child(
                    secondary_button("读取实机密钥", false)
                        .id("disp-load-live-key")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.load_live_admin_key(cx);
                            cx.notify();
                        })),
                )
                .child(
                    primary_button(
                        if self.dispatch.busy && !self.dispatch.connected {
                            "连接中..."
                        } else {
                            "连接服务"
                        },
                        accent_blue(),
                        rgb(0xFFFFFF),
                    )
                    .id("disp-connect")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.connect_dispatch(cx);
                        cx.notify();
                    })),
                )
                .when(self.dispatch.connected || has_token, |d| {
                    d.child(
                        secondary_button("断开并清密钥", false)
                            .id("disp-disconnect")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.disconnect_dispatch(None, cx);
                                cx.notify();
                            })),
                    )
                }),
        );

        // Row 3: Optional managed launcher controls
        let mut launch_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .pt(px(4.0))
            .border_t_1()
            .border_color(border_divider())
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(text_secondary())
                    .child("托管启停:"),
            );

        if let Some(proc_handle) = managing_proc {
            launch_row = launch_row
                .child(badge(
                    format!("已托管 · {}", proc_handle.mode.label()),
                    green_bg(),
                    accent_green(),
                ))
                .child(
                    primary_button(
                        if self.dispatch.process_stopping {
                            "停止中..."
                        } else {
                            "停止托管服务"
                        },
                        accent_red(),
                        rgb(0xFFFFFF),
                    )
                    .id("disp-stop-proc")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.stop_dispatch_process();
                        cx.notify();
                    })),
                );
        } else {
            let live_btn_label = if self.dispatch.confirm_start_live {
                "确认启动实机 (消耗自然AP)"
            } else {
                "启动实机 (8732)"
            };
            let live_btn_bg = if self.dispatch.confirm_start_live {
                accent_red()
            } else {
                ahoge_gold()
            };
            let live_btn_fg = if self.dispatch.confirm_start_live {
                rgb(0xFFFFFF)
            } else {
                ink_outline()
            };
            launch_row = launch_row
                .child(
                    secondary_button("启动演示双实例 (8731)", false)
                        .id("disp-start-demo")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.start_dispatch_process(DispatchLaunchMode::DemoPool, cx);
                        })),
                )
                .child(
                    primary_button(live_btn_label, live_btn_bg, live_btn_fg)
                        .id("disp-start-live")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.start_dispatch_process(DispatchLaunchMode::Live, cx);
                        })),
                )
                .when(self.dispatch.confirm_start_live, |d| {
                    d.child(
                        secondary_button("取消", false)
                            .id("disp-cancel-live")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.dispatch.confirm_start_live = false;
                                this.dispatch.error = None;
                                cx.notify();
                            })),
                    )
                });
        }
        body = body.child(launch_row);

        if let Some(err) = &self.dispatch.error {
            body = body.child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(red_bg())
                    .border_1()
                    .border_color(accent_red())
                    .text_xs()
                    .text_color(accent_red())
                    .child(err.clone()),
            );
        }

        if !self.dispatch.launcher_logs.is_empty() {
            let mut log_box = div()
                .w_full()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(bg_elevated())
                .border_1()
                .border_color(border_subtle())
                .flex()
                .flex_col()
                .gap(px(2.0));
            let skip = self.dispatch.launcher_logs.len().saturating_sub(6);
            for line in self.dispatch.launcher_logs.iter().skip(skip) {
                log_box = log_box.child(div().text_xs().text_color(text_secondary()).child(line.clone()));
            }
            body = body.child(log_box);
        }

        outer.child(body)
    }

    fn render_dispatch_empty(&self) -> Div {
        let (outer, body) = comic_banded_card(
            "尚未连接到委托调度服务",
            bg_elevated(),
            text_primary(),
            None,
        );
        outer.child(
            body.child(
                div()
                    .text_sm()
                    .text_color(text_secondary())
                    .child("此面板仅通过本机回环 HTTP 管理独立运行的 fgo-dispatch 进程，不影响桌面端截图预览，也不向桌面端引入数据库或 Web 服务依赖。"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("• 零 AP 联调：点击上方「启动演示双实例 (8731)」，脚本就绪后会自动载入临时管理密钥并连接。\n• 实机管理：选择「实机 8732」，点击「读取实机密钥」并「连接服务」（或点击「启动实机 (8732)」）。\n• 关闭 FGA 窗口时仅停止本窗口托管启动的服务，不会影响终端单独启动的进程。"),
            ),
        )
    }

    fn render_dispatch_orders(&self, ov: &Overview, cx: &mut Context<Self>) -> Div {
        let stat_card = |label: &'static str, value: u64, accent: gpui::Rgba| {
            comic_card()
                .flex_1()
                .min_w(px(120.0))
                .gap(px(2.0))
                .child(div().text_xs().text_color(text_secondary()).child(label))
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_color(accent)
                        .child(value.to_string()),
                )
        };

        let stats_row = div()
            .flex()
            .flex_wrap()
            .gap(px(10.0))
            .child(stat_card("未使用", ov.counts.unused, text_primary()))
            .child(stat_card("排队中", ov.counts.queued, accent_purple()))
            .child(stat_card("执行中", ov.counts.running, accent_blue()))
            .child(stat_card("待核查", ov.counts.review, accent_red()))
            .child(stat_card("已完成", ov.counts.completed, accent_green()));

        // Bulk issuance card
        let (issue_outer, mut issue_body) = comic_banded_card(
            "批量生成兑换码",
            bg_accent_tint(),
            accent_blue(),
            Some(badge(
                format!("目标: {} · 不补体力", ov.info.quest),
                bg_surface(),
                text_primary(),
            )),
        );

        if let Some(aliases) = &ov.accounts {
            let mut acc_row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_secondary())
                        .child("绑定账号:"),
                );
            for alias in aliases {
                let selected = self.dispatch.issue_account == *alias;
                let name = alias.clone();
                acc_row = acc_row.child(
                    secondary_button(alias.clone(), selected)
                        .id(ElementId::Name(SharedString::from(format!(
                            "disp-iss-acc-{alias}"
                        ))))
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.dispatch.issue_account = name.clone();
                            cx.notify();
                        })),
                );
            }
            issue_body = issue_body.child(acc_row);
        } else {
            issue_body = issue_body.child(
                div()
                    .text_xs()
                    .text_color(text_secondary())
                    .child("绑定账号: 当前单实例配置账号"),
            );
        }

        let mut count_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(text_secondary())
                    .child(format!("数量 (1–{}):", ov.max_batch)),
            )
            .child(div().w(px(76.0)).child(self.dispatch_count_input.clone()));
        for preset in [1u32, 5, 10, 20] {
            let active = self.dispatch.issue_count == preset;
            count_row = count_row.child(
                secondary_button(format!("{preset}"), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "disp-cnt-{preset}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.dispatch.issue_count = preset;
                        this.dispatch_count_input
                            .update(cx, |inp, cx| inp.set_value(preset.to_string(), cx));
                        this.dispatch.issue_error = None;
                        cx.notify();
                    })),
            );
        }
        count_row = count_row.child(
            primary_button(
                if self.dispatch.issuing {
                    "生成中..."
                } else {
                    "生成兑换码"
                },
                accent_blue(),
                rgb(0xFFFFFF),
            )
            .id("disp-issue-btn")
            .on_click(cx.listener(|this, _ev, _window, cx| {
                this.issue_dispatch_codes(cx);
                cx.notify();
            })),
        );
        issue_body = issue_body.child(count_row);

        if let Some(err) = &self.dispatch.issue_error {
            issue_body = issue_body.child(
                div()
                    .text_xs()
                    .text_color(accent_red())
                    .child(err.clone()),
            );
        }

        if let Some(batch) = &self.dispatch.issued_batch {
            let all_text = batch.codes.join("\n");
            let mut batch_box = div()
                .w_full()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(bg_accent_tint())
                .border_1()
                .border_color(ink_outline())
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ink_outline())
                                .child(format!(
                                    "{} · 本批已生成 {} 张（本机模式下订单编号即兑换码，请勿外泄含未使用记录的截图）",
                                    batch.account.as_deref().unwrap_or("当前账号"),
                                    batch.codes.len()
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    secondary_button("全部复制", false)
                                        .id("disp-copy-all")
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                all_text.clone(),
                                            ));
                                            this.status_toast = Some("已复制全部兑换码".into());
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("导出 TXT", false)
                                        .id("disp-export-txt")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.export_dispatch_codes_txt();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button(
                                        if self.dispatch.confirm_discard_batch {
                                            "确认收起清空"
                                        } else {
                                            "收起"
                                        },
                                        self.dispatch.confirm_discard_batch,
                                    )
                                    .id("disp-discard-batch")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        if this.dispatch.confirm_discard_batch {
                                            this.dispatch.issued_batch = None;
                                            this.dispatch.confirm_discard_batch = false;
                                            this.dispatch.saved_txt_notice = None;
                                            this.dispatch.issue_error = None;
                                        } else {
                                            this.dispatch.confirm_discard_batch = true;
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            if let Some(notice) = &self.dispatch.saved_txt_notice {
                batch_box = batch_box.child(
                    div()
                        .text_xs()
                        .text_color(accent_green())
                        .child(notice.clone()),
                );
            }
            let mut list = div()
                .id("disp-batch-codes")
                .flex()
                .flex_col()
                .gap(px(4.0))
                .max_h(px(210.0))
                .overflow_y_scroll();
            for (idx, code) in batch.codes.iter().enumerate() {
                let value = code.clone();
                list = list.child(
                    div()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(bg_surface())
                        .border_1()
                        .border_color(border_divider())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_primary())
                                .child(code.clone()),
                        )
                        .child(
                            secondary_button("复制", false)
                                .id(ElementId::Name(SharedString::from(format!(
                                    "disp-copy-code-{idx}"
                                ))))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                                    this.status_toast = Some("已复制兑换码".into());
                                    cx.notify();
                                })),
                        ),
                );
            }
            issue_body = issue_body.child(batch_box.child(list));
        }

        // Records card
        let (rec_outer, mut rec_body) = comic_banded_card(
            "兑换与订单记录",
            bg_elevated(),
            text_primary(),
            Some(badge(
                format!("第 {} 页", self.dispatch.page + 1),
                bg_surface(),
                text_secondary(),
            )),
        );

        let mut filter_row = div().flex().flex_wrap().items_center().gap(px(6.0));
        for &(value, label) in ORDER_FILTERS {
            let active = self.dispatch.state_filter == value;
            filter_row = filter_row.child(
                secondary_button(label, active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "disp-flt-{value}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.dispatch.state_filter = value.to_string();
                        this.dispatch.page = 0;
                        this.refresh_dispatch_overview(cx);
                    })),
            );
        }
        rec_body = rec_body.child(filter_row);

        if ov.counts.review > 0 {
            rec_body = rec_body.child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(amber_bg())
                    .border_1()
                    .border_color(accent_amber())
                    .text_xs()
                    .text_color(accent_amber())
                    .child(format!(
                        "当前有 {} 笔待核查订单。请先确认游戏无残留战斗后再点「关闭核查 → 确认关闭」；关闭不重放，并会立即释放对应账号与实例。",
                        ov.counts.review
                    )),
            );
        }

        let header_row = div()
            .px(px(8.0))
            .py(px(6.0))
            .bg(bg_elevated())
            .border_b_1()
            .border_color(ink_outline())
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(text_secondary())
            .child(div().w(px(140.0)).child("发码 / 下单时间"))
            .child(div().w(px(110.0)).child("账号"))
            .child(div().w(px(76.0)).child("状态"))
            .child(div().w(px(68.0)).child("进度"))
            .child(div().w(px(110.0)).child("执行实例"))
            .child(div().flex_1().child("订单编号 / 兑换码（新码一致）"));
        rec_body = rec_body.child(header_row);

        if ov.orders.is_empty() {
            rec_body = rec_body.child(
                div()
                    .py(px(22.0))
                    .text_xs()
                    .text_color(text_muted())
                    .child("暂无符合条件的订单记录"),
            );
        } else {
            for (idx, item) in ov.orders.iter().enumerate() {
                let (st_bg, st_fg) = match item.state.as_str() {
                    "running" => (bg_accent_tint(), accent_blue()),
                    "completed" => (green_bg(), accent_green()),
                    "review" => (red_bg(), accent_red()),
                    "queued" => (amber_bg(), accent_purple()),
                    _ => (bg_elevated(), text_secondary()),
                };
                let progress = item
                    .runs
                    .map(|r| format!("{} / {r}", item.done))
                    .unwrap_or_else(|| "—".into());
                let oid = item.id.clone();
                let oid_release = item.id.clone();
                let oid_retry = item.id.clone();
                let is_review = item.state == "review";
                let ap_committed = item.ap_committed;
                let phase_tag = item.phase.clone();
                let confirming_release =
                    is_review && self.dispatch.confirm_release_id.as_deref() == Some(item.id.as_str());
                let confirming_retry =
                    is_review && self.dispatch.confirm_retry_id.as_deref() == Some(item.id.as_str());
                let row_reason = item.reason.clone();
                let can_retry = is_review && item.runs.is_some_and(|r| item.done < r);
                rec_body = rec_body.child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(border_divider())
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_xs()
                                .child(
                                    div()
                                        .w(px(140.0))
                                        .text_color(text_secondary())
                                        .truncate()
                                        .child(format_order_time(item.time)),
                                )
                                .child(
                                    div()
                                        .w(px(110.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .truncate()
                                        .child(item.account.clone().unwrap_or_else(|| "当前账号".into())),
                                )
                                .child(
                                    div()
                                        .w(px(76.0))
                                        .child(badge(order_state_label(&item.state), st_bg, st_fg)),
                                )
                                .child(div().w(px(68.0)).text_color(text_primary()).child(progress))
                                .child(
                                    div()
                                        .w(px(110.0))
                                        .text_color(text_secondary())
                                        .truncate()
                                        .child(item.instance.clone().unwrap_or_else(|| "—".into())),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.0))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .flex_1()
                                                .text_color(text_muted())
                                                .truncate()
                                                .child(item.id.clone()),
                                        )
                                        .when_some(
                                            phase_tag
                                                .clone()
                                                .filter(|_| item.state == "running" || item.state == "review"),
                                            |d, p| {
                                                let (pbg, pfg) = if ap_committed {
                                                    (red_bg(), accent_red())
                                                } else {
                                                    (bg_elevated(), text_secondary())
                                                };
                                                d.child(badge(order_phase_label(&p), pbg, pfg))
                                            },
                                        )
                                        .when(can_retry, |d| {
                                            let label = if self.dispatch.releasing_order && confirming_retry {
                                                "重排中..."
                                            } else if confirming_retry && ap_committed {
                                                "确认强行重排"
                                            } else if confirming_retry {
                                                "确认重排"
                                            } else if ap_committed {
                                                "强行重排"
                                            } else {
                                                "安全重试"
                                            };
                                            d.child(
                                                secondary_button(label, confirming_retry)
                                                    .id(ElementId::Name(SharedString::from(format!(
                                                        "disp-rty-oid-{idx}"
                                                    ))))
                                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                        this.retry_dispatch_order(
                                                            oid_retry.clone(),
                                                            ap_committed,
                                                            cx,
                                                        );
                                                        cx.notify();
                                                    })),
                                            )
                                        })
                                        .when(is_review, |d| {
                                            d.child(
                                                secondary_button(
                                                    if self.dispatch.releasing_order && confirming_release {
                                                        "关闭中..."
                                                    } else if confirming_release {
                                                        "确认关闭"
                                                    } else {
                                                        "关闭核查"
                                                    },
                                                    confirming_release,
                                                )
                                                .id(ElementId::Name(SharedString::from(format!(
                                                    "disp-rel-oid-{idx}"
                                                ))))
                                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                    this.release_dispatch_order(oid_release.clone(), cx);
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when(
                                            (confirming_release || confirming_retry)
                                                && !self.dispatch.releasing_order,
                                            |d| {
                                                d.child(
                                                    secondary_button("取消", false)
                                                        .id(ElementId::Name(SharedString::from(format!(
                                                            "disp-rel-cancel-{idx}"
                                                        ))))
                                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                                            this.dispatch.confirm_release_id = None;
                                                            this.dispatch.confirm_retry_id = None;
                                                            cx.notify();
                                                        })),
                                                )
                                            },
                                        )
                                        .child(
                                            secondary_button("复制", false)
                                                .id(ElementId::Name(SharedString::from(format!(
                                                    "disp-copy-oid-{idx}"
                                                ))))
                                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                                        oid.clone(),
                                                    ));
                                                    this.status_toast = Some("已复制订单编号 / 兑换码".into());
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .when(ap_committed, |d| {
                            d.child(
                                div()
                                    .pl(px(148.0))
                                    .text_xs()
                                    .text_color(accent_red())
                                    .child("⚠ 检查点已过出击边界（可能已扣 AP），请先核实游戏内状态再决定强行重排或关闭。"),
                            )
                        })
                        .when_some(row_reason, |d, reason| {
                            d.child(
                                div()
                                    .pl(px(148.0))
                                    .text_xs()
                                    .text_color(accent_red())
                                    .child(format!("停机原因: {reason}")),
                            )
                        }),
                );
            }
        }

        let pager = div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(4.0))
            .child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child(format!(
                        "已完成 {} · 已关闭 {}",
                        ov.counts.completed, ov.counts.closed
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .when(self.dispatch.page > 0, |d| {
                        d.child(
                            secondary_button("上一页", false)
                                .id("disp-prev-page")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.dispatch.page = this.dispatch.page.saturating_sub(1);
                                    this.refresh_dispatch_overview(cx);
                                })),
                        )
                    })
                    .when(ov.more, |d| {
                        d.child(
                            secondary_button("下一页", false)
                                .id("disp-next-page")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.dispatch.page = this.dispatch.page.saturating_add(1);
                                    this.refresh_dispatch_overview(cx);
                                })),
                        )
                    }),
            );
        rec_body = rec_body.child(pager);

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(stats_row)
            .child(issue_outer.child(issue_body))
            .child(rec_outer.child(rec_body))
    }

    fn render_dispatch_accounts(&self, ov: &Overview, cx: &mut Context<Self>) -> Div {
        let Some(mgmt) = &ov.management else {
            return comic_card().child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("当前服务未返回账号管理数据。"),
            );
        };

        // Fleet status cards
        let (fleet_outer, mut fleet_body) = comic_banded_card(
            "本机接单客户端",
            green_bg(),
            accent_green(),
            None,
        );
        fleet_body = fleet_body.child(
            div()
                .text_xs()
                .text_color(text_secondary())
                .child(if ov.info.live {
                    "在线表示最近 30 秒内有接单联系；模拟器和游戏仅在接到订单后按需启动。"
                } else {
                    "演示客户端仅模拟周回，在线表示最近 30 秒内有联系，不代表模拟器已启动。"
                }),
        );
        let mut slots_row = div().flex().flex_wrap().gap(px(10.0));
        for slot in &mgmt.instances {
            let bound_count = mgmt
                .bindings
                .iter()
                .filter(|b| b.instances.iter().any(|i| i == &slot.name))
                .count();
            let age = slot
                .seconds
                .map(|s| format!("{s} 秒前联系"))
                .unwrap_or_else(|| "尚未收到联系".into());
            let task = if let Some(st) = &slot.state {
                format!(
                    "{} · {}",
                    order_state_label(st),
                    slot.account.as_deref().unwrap_or("—")
                )
            } else if bound_count == 0 {
                "未绑定账号".into()
            } else if slot.online {
                "空闲".into()
            } else {
                "暂停接单".into()
            };
            let (bg, fg, lbl) = if slot.online {
                (green_bg(), accent_green(), "客户端在线")
            } else {
                (amber_bg(), accent_amber(), "客户端离线")
            };
            slots_row = slots_row.child(
                comic_card()
                    .flex_1()
                    .min_w(px(260.0))
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(text_primary())
                                    .child(slot.name.clone()),
                            )
                            .child(badge(lbl, bg, fg)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("{task} · {age}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .child(format!("已绑定 {bound_count} 个账号")),
                    ),
            );
        }
        fleet_body = fleet_body.child(slots_row);

        // Bindings list card
        let add_btn = primary_button("+ 添加账号", ahoge_gold(), ink_outline())
            .id("disp-add-account")
            .on_click(cx.listener(|this, _ev, _window, cx| {
                this.open_dispatch_account_editor(None, cx);
                cx.notify();
            }));
        let (bind_outer, mut bind_body) = comic_banded_card(
            "账号与模拟器绑定",
            amber_bg(),
            accent_amber(),
            Some(div().child(add_btn)),
        );
        bind_body = bind_body.child(
            div()
                .text_xs()
                .text_color(text_secondary())
                .child(if ov.info.live {
                    "仅绑定已在对应模拟器中完成登录授权的账号；存在排队、执行或待核查订单时禁止换绑。"
                } else {
                    "演示环境的修改仅写入临时配置副本，停止演示后清除。"
                }),
        );

        for (idx, b) in mgmt.bindings.iter().enumerate() {
            let alias_for_issue = b.alias.clone();
            let binding_clone = b.clone();
            bind_body = bind_body.child(
                div()
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(border_divider())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .min_w(px(110.0))
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_primary())
                                    .child(b.alias.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(b.instances.join("、")),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(if b.busy {
                                badge("订单处理中", amber_bg(), accent_amber()).into_any_element()
                            } else {
                                secondary_button("修改绑定", false)
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "disp-edit-acc-{idx}"
                                    ))))
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        this.open_dispatch_account_editor(
                                            Some(binding_clone.clone()),
                                            cx,
                                        );
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            })
                            .child(
                                secondary_button("去发码", false)
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "disp-go-issue-{idx}"
                                    ))))
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        this.dispatch.issue_account = alias_for_issue.clone();
                                        this.dispatch.subtab = DispatchSubTab::Orders;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        let mut wrapper = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(fleet_outer.child(fleet_body))
            .child(bind_outer.child(bind_body));

        if self.dispatch.editor_open {
            wrapper = wrapper.child(self.render_account_editor(mgmt, cx));
        }
        wrapper
    }

    fn render_account_editor(&self, mgmt: &crate::dispatch_client::ManagementState, cx: &mut Context<Self>) -> Div {
        let is_edit = self.dispatch.editing_alias.is_some();
        let title = if let Some(alias) = &self.dispatch.editing_alias {
            format!("修改绑定 · {alias}")
        } else {
            "添加新账号".into()
        };
        let (outer, mut body) = comic_banded_card(title, bg_accent_tint(), accent_blue(), None);

        if !is_edit {
            body = body
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(200.0))
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_secondary())
                                        .child("账号别名（英文字母/数字/下划线）"),
                                )
                                .child(self.dispatch_alias_input.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(220.0))
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_secondary())
                                        .child("B 站完整昵称（不写入日志）"),
                                )
                                .child(self.dispatch_nickname_input.clone()),
                        ),
                );
        }

        let mut inst_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(text_secondary())
                    .child("允许的模拟器（至少选一台）:"),
            );
        for slot in &mgmt.instances {
            let checked = self.dispatch.draft_instances.contains(&slot.name);
            let name = slot.name.clone();
            inst_row = inst_row.child(
                secondary_button(
                    format!("{} {}", if checked { "☑" } else { "☐" }, slot.name),
                    checked,
                )
                .id(ElementId::Name(SharedString::from(format!(
                    "disp-chk-inst-{}",
                    slot.name
                ))))
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    if !this.dispatch.draft_instances.remove(&name) {
                        this.dispatch.draft_instances.insert(name.clone());
                    }
                    this.dispatch.account_error = None;
                    cx.notify();
                })),
            );
        }
        body = body.child(inst_row);

        if let Some(err) = &self.dispatch.account_error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(accent_red())
                    .child(err.clone()),
            );
        }

        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    primary_button(
                        if self.dispatch.saving_account {
                            "保存中..."
                        } else if is_edit {
                            "保存绑定"
                        } else {
                            "保存账号"
                        },
                        accent_blue(),
                        rgb(0xFFFFFF),
                    )
                    .id("disp-save-account")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.save_dispatch_account(cx);
                        cx.notify();
                    })),
                )
                .child(
                    secondary_button("取消", false)
                        .id("disp-cancel-account")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.dispatch.editor_open = false;
                            this.dispatch.account_error = None;
                            this.dispatch.draft_nickname.clear();
                            this.dispatch_nickname_input
                                .update(cx, |inp, cx| inp.set_value("", cx));
                            cx.notify();
                        })),
                ),
        );

        outer.child(body)
    }
}
