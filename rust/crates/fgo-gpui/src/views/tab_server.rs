//! Decoupled `fgo-server` multi-member control panel (`Admin` login & `Member` runner modes).

use std::thread;

use crate::*;

impl FgoGpuiApp {
    pub(crate) fn render_dispatch_hub(&self, cx: &mut Context<Self>) -> AnyElement {
        let mode_bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                secondary_button(
                    "多成员服务端 (fgo-server)",
                    self.srv.mode == DispatchMode::Server,
                )
                .id("hub-mode-srv")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.srv.mode = DispatchMode::Server;
                    this.ensure_server_poll(cx);
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    "本机单机旧版 (fgo-dispatch)",
                    self.srv.mode == DispatchMode::LegacyLocal,
                )
                .id("hub-mode-legacy")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.srv.mode = DispatchMode::LegacyLocal;
                    this.ensure_dispatch_poll(cx);
                    cx.notify();
                })),
            );

        let body = match self.srv.mode {
            DispatchMode::Server => self.render_server_panel(cx),
            DispatchMode::LegacyLocal => self.render_dispatch(cx),
        };

        div()
            .id("tab-dispatch-hub")
            .flex_1()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(18.0))
                    .pt(px(14.0))
                    .flex_shrink_0()
                    .child(mode_bar),
            )
            .child(body)
            .into_any_element()
    }

    pub(crate) fn ensure_server_poll(&mut self, cx: &mut Context<Self>) {
        let active = self.active_tab == Tab::Dispatch
            && self.app_visible
            && self.srv.mode == DispatchMode::Server
            && ((self.srv.role == ServerRole::Admin && !self.srv.admin_token.is_empty())
                || (self.srv.role == ServerRole::Member && self.srv.member_me.is_some()));
        if !active || self.srv.poll_running {
            return;
        }
        self.srv.poll_running = true;
        cx.spawn(async move |this: WeakEntity<FgoGpuiApp>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let keep = this
                    .update(cx, |v, cx| {
                        let still = v.active_tab == Tab::Dispatch
                            && v.app_visible
                            && v.srv.mode == DispatchMode::Server
                            && ((v.srv.role == ServerRole::Admin && !v.srv.admin_token.is_empty())
                                || (v.srv.role == ServerRole::Member && v.srv.member_me.is_some()));
                        if !still {
                            v.srv.poll_running = false;
                            return false;
                        }
                        if !v.srv.busy {
                            match v.srv.role {
                                ServerRole::Admin => v.refresh_server_admin(cx),
                                ServerRole::Member => v.refresh_server_member(cx),
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn server_admin_login(&mut self, cx: &mut Context<Self>) {
        if self.srv.busy {
            return;
        }
        let client = match ServerClient::new(&self.srv.url) {
            Ok(c) => c,
            Err(e) => {
                self.srv.error = Some(e.msg());
                return;
            }
        };
        let user = self.srv.admin_user.clone();
        let pass = self.srv.admin_pass.clone();
        if user.trim().is_empty() || pass.is_empty() {
            self.srv.error = Some("请输入管理员账号名与密码。".into());
            return;
        }
        self.srv.epoch = self.srv.epoch.wrapping_add(1);
        let gen = self.srv.epoch;
        self.srv.busy = true;
        self.srv.error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_login(&user, &pass);
            let _ = tx.try_send(AppEvent::SrvAdminLogin { gen, result });
        });
        cx.notify();
    }

    fn server_admin_logout(&mut self, cx: &mut Context<Self>) {
        if let Ok(client) = ServerClient::new(&self.srv.url) {
            let tok = self.srv.admin_token.clone();
            if !tok.is_empty() {
                thread::spawn(move || client.admin_logout(&tok));
            }
        }
        self.srv.clear_admin_session();
        self.srv_admin_pass_input.update(cx, |i, cx| i.set_value("", cx));
    }

    pub(crate) fn refresh_server_admin(&mut self, cx: &mut Context<Self>) {
        if self.srv.admin_token.is_empty() {
            return;
        }
        let Ok(client) = ServerClient::new(&self.srv.url) else {
            return;
        };
        let tok = self.srv.admin_token.clone();
        let state = (!self.srv.filter.is_empty()).then(|| self.srv.filter.clone());
        let page = self.srv.page;
        let gen = self.srv.epoch;
        self.srv.busy = true;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_overview(&tok, state.as_deref(), page);
            let _ = tx.try_send(AppEvent::SrvAdminOverview { gen, result });
        });
        cx.notify();
    }

    fn server_issue_codes(&mut self, cx: &mut Context<Self>) {
        if self.srv.busy || self.srv.admin_token.is_empty() {
            return;
        }
        let Some(svc_type) = self.srv.issue_service_type else {
            self.srv.error = Some("请先必选业务类型（主线通关 / 自由本 / 主线通关+自由 / 戴冠战次数 / 每月周回）。".into());
            return;
        };
        let service_config = match svc_type {
            ServiceType::MainStory => {
                let mut obj = serde_json::json!({});
                let ch = self.srv.issue_quest.trim();
                if !ch.is_empty() {
                    obj["target_chapter"] = serde_json::json!(ch);
                }
                obj
            }
            ServiceType::FreeQuest => {
                let q = self.srv.issue_quest.trim();
                if q.is_empty() {
                    self.srv.error = Some("自由本必须填写目标关卡名称。".into());
                    return;
                }
                let runs = self.srv.issue_runs.clamp(1, 999);
                serde_json::json!({ "quest": q, "runs": runs })
            }
            ServiceType::MainAndFree => {
                let mut obj = serde_json::json!({});
                let ch = self.srv.issue_quest.trim();
                if !ch.is_empty() {
                    obj["target_chapter"] = serde_json::json!(ch);
                }
                obj
            }
            ServiceType::GrandDuel => {
                let runs = self.srv.issue_runs.clamp(1, 999);
                let mut obj = serde_json::json!({ "runs": runs });
                let q = self.srv.issue_quest.trim();
                if !q.is_empty() {
                    obj["quest"] = serde_json::json!(q);
                }
                obj
            }
            ServiceType::MonthlyLoop => {
                let daily_quests = match parse_daily_quests_spec(&self.srv.issue_daily_spec) {
                    Ok(v) => v,
                    Err(e) => {
                        self.srv.error = Some(e);
                        return;
                    }
                };
                serde_json::json!({
                    "duration_days": self.srv.issue_monthly_days.clamp(1, 365),
                    "reset_hour": self.srv.issue_monthly_reset_hour.min(23),
                    "claim_login": self.srv.issue_monthly_login,
                    "claim_presents": self.srv.issue_monthly_presents,
                    "claim_missions": self.srv.issue_monthly_missions,
                    "daily_quests": daily_quests,
                })
            }
        };
        let Ok(client) = ServerClient::new(&self.srv.url) else {
            return;
        };
        let tok = self.srv.admin_token.clone();
        let count = self.srv.issue_count.clamp(1, 100);
        let note = (!self.srv.issue_note.trim().is_empty()).then(|| self.srv.issue_note.clone());
        let alias = (!self.srv.issue_alias.trim().is_empty()).then(|| self.srv.issue_alias.clone());
        let gen = self.srv.epoch;
        self.srv.busy = true;
        self.srv.error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_issue(
                &tok,
                count,
                svc_type,
                service_config,
                note.as_deref(),
                alias.as_deref(),
            );
            let _ = tx.try_send(AppEvent::SrvAdminIssued { gen, result });
        });
        cx.notify();
    }

    fn server_begin_edit_order(&mut self, o: &crate::server_client::SrvOrder, cx: &mut Context<Self>) {
        let svc_type = o
            .service_type
            .as_deref()
            .and_then(ServiceType::parse)
            .unwrap_or(ServiceType::FreeQuest);
        let cfg = &o.service_config;
        let alias = o.account_alias.clone().unwrap_or_default();
        let quest = match svc_type {
            ServiceType::MainStory | ServiceType::MainAndFree => cfg
                .get("target_chapter")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            _ => cfg
                .get("quest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        };
        let days = cfg
            .get("duration_days")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .or_else(|| o.runs.map(|r| r.max(1) as u32))
            .unwrap_or(30);
        let runs = cfg
            .get("runs")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
            .or_else(|| o.runs.map(|r| r.max(1) as u32))
            .unwrap_or(1);
        let reset_hour = cfg
            .get("reset_hour")
            .and_then(|v| v.as_u64())
            .map(|v| v.min(23) as u32)
            .unwrap_or(4);
        let daily_spec = format_daily_quests_spec(cfg);

        self.srv.editing_order_id = Some(o.id.clone());
        self.srv.editing_service_type = Some(svc_type);
        self.srv.edit_paused = o.paused;
        self.srv.edit_login = cfg.get("claim_login").and_then(|v| v.as_bool()).unwrap_or(true);
        self.srv.edit_presents = cfg
            .get("claim_presents")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        self.srv.edit_missions = cfg
            .get("claim_missions")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        self.srv.edit_days = days;
        self.srv.edit_reset_hour = reset_hour;
        self.srv.edit_runs = runs;
        self.srv.edit_alias = alias.clone();
        self.srv.edit_quest = quest.clone();
        self.srv.edit_daily_spec = daily_spec.clone();

        let runs_text = if svc_type == ServiceType::MonthlyLoop {
            days.to_string()
        } else {
            runs.to_string()
        };
        self.srv_edit_alias_input.update(cx, |i, cx| i.set_value(alias, cx));
        self.srv_edit_quest_input.update(cx, |i, cx| i.set_value(quest, cx));
        self.srv_edit_runs_input.update(cx, |i, cx| i.set_value(runs_text, cx));
        self.srv_edit_daily_input.update(cx, |i, cx| i.set_value(daily_spec, cx));
        cx.notify();
    }

    fn server_save_order_config(&mut self, cx: &mut Context<Self>) {
        if self.srv.busy || self.srv.admin_token.is_empty() {
            return;
        }
        let (Some(order_id), Some(svc_type)) = (
            self.srv.editing_order_id.clone(),
            self.srv.editing_service_type,
        ) else {
            return;
        };
        let service_config = match svc_type {
            ServiceType::MainStory | ServiceType::MainAndFree => {
                serde_json::json!({ "target_chapter": self.srv.edit_quest.trim() })
            }
            ServiceType::FreeQuest => {
                let q = self.srv.edit_quest.trim();
                if q.is_empty() {
                    self.srv.error = Some("自由本目标关卡不能为空。".into());
                    return;
                }
                serde_json::json!({ "quest": q, "runs": self.srv.edit_runs.clamp(1, 999) })
            }
            ServiceType::GrandDuel => {
                serde_json::json!({
                    "runs": self.srv.edit_runs.clamp(1, 999),
                    "quest": self.srv.edit_quest.trim(),
                })
            }
            ServiceType::MonthlyLoop => {
                let daily_quests = match parse_daily_quests_spec(&self.srv.edit_daily_spec) {
                    Ok(v) => v,
                    Err(e) => {
                        self.srv.error = Some(e);
                        return;
                    }
                };
                serde_json::json!({
                    "duration_days": self.srv.edit_days.clamp(1, 365),
                    "reset_hour": self.srv.edit_reset_hour.min(23),
                    "claim_login": self.srv.edit_login,
                    "claim_presents": self.srv.edit_presents,
                    "claim_missions": self.srv.edit_missions,
                    "daily_quests": daily_quests,
                })
            }
        };
        let Ok(client) = ServerClient::new(&self.srv.url) else {
            return;
        };
        let tok = self.srv.admin_token.clone();
        let paused = self.srv.edit_paused;
        let alias = self.srv.edit_alias.clone();
        let gen = self.srv.epoch;
        self.srv.busy = true;
        self.srv.error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_update_order_config(&tok, &order_id, service_config, paused, &alias);
            let _ = tx.try_send(AppEvent::SrvAdminOpDone {
                gen,
                label: "订单配置已更新",
                result,
            });
        });
        cx.notify();
    }

    fn server_member_action(&mut self, action: SrvMemberAction, cx: &mut Context<Self>) {
        if self.srv.busy || self.srv.admin_token.is_empty() {
            return;
        }
        let Ok(client) = ServerClient::new(&self.srv.url) else {
            return;
        };
        let tok = self.srv.admin_token.clone();
        let gen = self.srv.epoch;
        self.srv.busy = true;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_member_action(&tok, &action);
            let _ = tx.try_send(AppEvent::SrvAdminMemberDone { gen, result });
        });
        cx.notify();
    }

    fn server_release_order(&mut self, id: String, cx: &mut Context<Self>) {
        if self.srv.busy || self.srv.admin_token.is_empty() {
            return;
        }
        if self.srv.confirm_release_id.as_deref() != Some(id.as_str()) {
            self.srv.confirm_release_id = Some(id);
            self.srv.confirm_delete_id = None;
            return;
        }
        let Ok(client) = ServerClient::new(&self.srv.url) else {
            return;
        };
        let tok = self.srv.admin_token.clone();
        let gen = self.srv.epoch;
        self.srv.busy = true;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_release(&tok, &id);
            let _ = tx.try_send(AppEvent::SrvAdminOpDone {
                gen,
                label: "已关闭待核查订单",
                result,
            });
        });
        cx.notify();
    }

    fn server_delete_order(&mut self, id: String, cx: &mut Context<Self>) {
        if self.srv.busy || self.srv.admin_token.is_empty() {
            return;
        }
        if self.srv.confirm_delete_id.as_deref() != Some(id.as_str()) {
            self.srv.confirm_delete_id = Some(id);
            self.srv.confirm_release_id = None;
            return;
        }
        let Ok(client) = ServerClient::new(&self.srv.url) else {
            return;
        };
        let tok = self.srv.admin_token.clone();
        let gen = self.srv.epoch;
        self.srv.busy = true;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.admin_delete(&tok, &id);
            let _ = tx.try_send(AppEvent::SrvAdminOpDone {
                gen,
                label: "已删除订单",
                result,
            });
        });
        cx.notify();
    }

    fn persist_member_key(&mut self) {
        if !secret_store::is_safe_keychain_token(&self.srv.member_token) {
            return;
        }
        match secret_store::save_member_token(&self.srv.member_token) {
            Ok(()) => self.srv.member_key_saved = true,
            Err(e) => {
                self.srv.member_key_saved = false;
                self.push_log(format!("[KEYCHAIN] {e}"));
            }
        }
    }

    fn clear_saved_member_key(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = secret_store::delete_member_token() {
            self.srv.error = Some(e);
            cx.notify();
            return;
        }
        self.srv.member_token.clear();
        self.srv.member_key_saved = false;
        self.srv.member_me = None;
        self.srv.error = None;
        self.srv_member_key_input.update(cx, |i, cx| i.set_value("", cx));
        cx.notify();
    }

    pub(crate) fn refresh_server_member(&mut self, cx: &mut Context<Self>) {
        if self.srv.member_token.is_empty() {
            self.srv.error = Some("请先输入管理员发放的成员密钥。".into());
            return;
        }
        let client = match ServerClient::new(&self.srv.url) {
            Ok(c) => c,
            Err(e) => {
                self.srv.error = Some(e.msg());
                return;
            }
        };
        self.persist_member_key();
        let tok = self.srv.member_token.clone();
        let gen = self.srv.epoch;
        self.srv.busy = true;
        self.srv.error = None;
        let tx = self.events.control.clone();
        thread::spawn(move || {
            let result = client.member_me(&tok);
            let _ = tx.try_send(AppEvent::SrvMemberMe { gen, result });
        });
        cx.notify();
    }

    fn start_member_runner(&mut self, cx: &mut Context<Self>) {
        if self.srv.worker_proc.is_some() {
            return;
        }
        if self.srv.member_token.is_empty() {
            self.srv.error = Some("请先填入成员密钥。".into());
            return;
        }
        let local_busy = self
            .worker_running
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst));
        if local_busy {
            self.srv.error = Some("桌面端正在运行本地自动化，请先停止后再启动接单。".into());
            return;
        }
        if !self.srv.confirm_live_runner {
            self.srv.confirm_live_runner = true;
            self.srv.error = Some(
                "上线接单后会自动领取队列订单并执行（消耗自然 AP）；再次点击「确认上线（消耗自然AP）」继续。"
                    .into(),
            );
            return;
        }
        let default_quest = if self.settings.farm_quest_keyword.trim().is_empty() {
            "打开宝物库之门 初级".to_string()
        } else {
            self.settings.farm_quest_keyword.trim().to_string()
        };
        let cfg = MemberRunnerConfig {
            server_url: self.srv.url.clone(),
            member_token: self.srv.member_token.clone(),
            serial: self.settings.serial.clone(),
            route: vec!["迦勒底之门".to_string(), "每日任务".to_string()],
            quest: default_quest,
            max_ap: None,
        };
        self.srv.confirm_live_runner = false;
        self.persist_member_key();
        self.srv.worker_gen = self.srv.worker_gen.wrapping_add(1);
        let gen = self.srv.worker_gen;
        self.srv.local_busy_flag.store(local_busy, Ordering::Relaxed);
        match MemberRunnerHandle::start(
            gen,
            self.root.clone(),
            cfg,
            Arc::clone(&self.srv.local_busy_flag),
            self.events.control.clone(),
        ) {
            Ok(handle) => {
                self.srv.error = None;
                self.srv.worker_logs.clear();
                self.srv
                    .push_worker_line("[内置成员接单线程已启动，正在向 fgo-server 上报心跳...]".into());
                self.srv.worker_proc = Some(handle);
                self.refresh_server_member(cx);
            }
            Err(e) => self.srv.error = Some(e),
        }
        cx.notify();
    }

    fn render_server_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let (hdr, mut body) = comic_banded_card(
            "独立多成员服务端（fgo-server）",
            bg_accent_tint(),
            accent_blue(),
            Some(badge(
                if self.srv.role == ServerRole::Admin {
                    "管理员模式"
                } else {
                    "成员接单模式"
                },
                ahoge_gold(),
                ink_outline(),
            )),
        );
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(280.0)).child(self.srv_url_input.clone()))
                .child(
                    secondary_button("管理员（账号密码）", self.srv.role == ServerRole::Admin)
                        .id("srv-role-admin")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.srv.role = ServerRole::Admin;
                            this.settings.srv_role_member = false;
                            this.save_settings();
                            this.srv.error = None;
                            this.ensure_server_poll(cx);
                            cx.notify();
                        })),
                )
                .child(
                    secondary_button("成员端（脚本接单）", self.srv.role == ServerRole::Member)
                        .id("srv-role-member")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.srv.role = ServerRole::Member;
                            this.settings.srv_role_member = true;
                            this.save_settings();
                            this.srv.error = None;
                            this.ensure_server_poll(cx);
                            cx.notify();
                        })),
                ),
        );
        if let Some(err) = &self.srv.error {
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

        let mut root = div()
            .id("tab-server")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(hdr.child(body).flex_shrink_0());

        root = root.child(
            match self.srv.role {
                ServerRole::Admin => self.render_server_admin(cx),
                ServerRole::Member => self.render_server_member(cx),
            }
            .flex_shrink_0(),
        );
        root.into_any_element()
    }

    fn render_server_admin(&self, cx: &mut Context<Self>) -> Div {
        if self.srv.admin_token.is_empty() {
            let (outer, body) = comic_banded_card("管理员登录", amber_bg(), accent_amber(), None);
            return outer.child(
                body.child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("使用 fgo-server init-admin 创建的管理员账号名与密码登录（本机支持 http://127.0.0.1，远程强制 https://）。"),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().w(px(200.0)).child(self.srv_admin_user_input.clone()))
                        .child(div().w(px(240.0)).child(self.srv_admin_pass_input.clone()))
                        .child(
                            primary_button(
                                if self.srv.busy { "登录中..." } else { "登录" },
                                accent_blue(),
                                rgb(0xFFFFFF),
                            )
                            .id("srv-admin-login-btn")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.server_admin_login(cx);
                                cx.notify();
                            })),
                        ),
                ),
            );
        }

        let Some(ov) = &self.srv.overview else {
            return comic_card().child(div().text_xs().text_color(text_muted()).child("正在加载总览…"));
        };

        let nav = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        secondary_button("兑换码与订单", self.srv.subtab == ServerAdminSubTab::Orders)
                            .id("srv-adm-orders")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.srv.subtab = ServerAdminSubTab::Orders;
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button(
                            format!("成员与密钥 ({})", ov.members.len()),
                            self.srv.subtab == ServerAdminSubTab::Members,
                        )
                        .id("srv-adm-members")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.srv.subtab = ServerAdminSubTab::Members;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(badge(format!("管理员: {}", ov.admin), green_bg(), accent_green()))
                    .child(
                        secondary_button("刷新", false)
                            .id("srv-adm-refresh")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.refresh_server_admin(cx);
                            })),
                    )
                    .child(
                        secondary_button("退出登录", false)
                            .id("srv-adm-logout")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.server_admin_logout(cx);
                                cx.notify();
                            })),
                    ),
            );

        let pane = match self.srv.subtab {
            ServerAdminSubTab::Orders => self.render_server_admin_orders(ov, cx),
            ServerAdminSubTab::Members => self.render_server_admin_members(ov, cx),
        };
        div().flex().flex_col().gap(px(12.0)).child(nav).child(pane)
    }

    fn render_server_admin_orders(&self, ov: &crate::server_client::SrvAdminOverview, cx: &mut Context<Self>) -> Div {
        let stat = |label: &'static str, v: u64, c: gpui::Rgba| {
            comic_card()
                .flex_1()
                .min_w(px(110.0))
                .gap(px(2.0))
                .child(div().text_xs().text_color(text_secondary()).child(label))
                .child(div().text_base().font_weight(FontWeight::EXTRA_BOLD).text_color(c).child(v.to_string()))
        };
        let stats = div()
            .flex()
            .flex_wrap()
            .gap(px(10.0))
            .child(stat("未使用", ov.counts.unused, text_primary()))
            .child(stat("排队中", ov.counts.queued, accent_purple()))
            .child(stat("执行中", ov.counts.running, accent_blue()))
            .child(stat("待核查", ov.counts.review, accent_red()))
            .child(stat("已完成", ov.counts.completed, accent_green()));

        let (iss_outer, mut iss_body) = comic_banded_card(
            "批量发码（必选业务类型 · 兑换码与套餐强绑定）",
            bg_accent_tint(),
            accent_blue(),
            Some(badge(
                self.srv
                    .issue_service_type
                    .map(ServiceType::label)
                    .unwrap_or("请先必选"),
                if self.srv.issue_service_type.is_some() {
                    green_bg()
                } else {
                    amber_bg()
                },
                if self.srv.issue_service_type.is_some() {
                    accent_green()
                } else {
                    accent_amber()
                },
            )),
        );
        let mut type_row = div().flex().flex_wrap().items_center().gap(px(6.0));
        for st in ServiceType::ALL {
            let selected = self.srv.issue_service_type == Some(st);
            type_row = type_row.child(
                secondary_button(st.label(), selected)
                    .id(ElementId::Name(SharedString::from(format!(
                        "srv-st-{}",
                        st.as_str()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.srv.issue_service_type = Some(st);
                        this.srv.error = None;
                        let runs_txt = if st == ServiceType::MonthlyLoop {
                            this.srv.issue_monthly_days.to_string()
                        } else {
                            this.srv.issue_runs.to_string()
                        };
                        this.srv_issue_runs_input
                            .update(cx, |i, cx| i.set_value(runs_txt, cx));
                        cx.notify();
                    })),
            );
        }
        iss_body = iss_body.child(type_row);
        if let Some(st) = self.srv.issue_service_type {
            let mut param_row = div().flex().flex_wrap().items_center().gap(px(8.0));
            match st {
                ServiceType::MainStory | ServiceType::MainAndFree => {
                    param_row = param_row
                        .child(div().w(px(230.0)).child(self.srv_issue_quest_input.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child("目标章节留空表示推进至最新"),
                        );
                }
                ServiceType::FreeQuest => {
                    param_row = param_row
                        .child(div().w(px(230.0)).child(self.srv_issue_quest_input.clone()))
                        .child(div().w(px(90.0)).child(self.srv_issue_runs_input.clone()))
                        .child(div().text_xs().text_color(text_secondary()).child("场（必填，1–999）"));
                }
                ServiceType::GrandDuel => {
                    param_row = param_row
                        .child(div().w(px(90.0)).child(self.srv_issue_runs_input.clone()))
                        .child(div().text_xs().text_color(text_secondary()).child("次（必填，1–999）"))
                        .child(div().w(px(210.0)).child(self.srv_issue_quest_input.clone()));
                }
                ServiceType::MonthlyLoop => {
                    param_row = param_row
                        .child(div().w(px(80.0)).child(self.srv_issue_runs_input.clone()))
                        .child(div().text_xs().text_color(text_secondary()).child("天"))
                        .child(
                            secondary_button("登录", self.srv.issue_monthly_login)
                                .id("srv-ml-login")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.srv.issue_monthly_login = !this.srv.issue_monthly_login;
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("礼物箱", self.srv.issue_monthly_presents)
                                .id("srv-ml-presents")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.srv.issue_monthly_presents = !this.srv.issue_monthly_presents;
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("御主任务", self.srv.issue_monthly_missions)
                                .id("srv-ml-missions")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.srv.issue_monthly_missions = !this.srv.issue_monthly_missions;
                                    cx.notify();
                                })),
                        )
                        .child(div().w(px(280.0)).child(self.srv_issue_daily_input.clone()));
                }
            }
            iss_body = iss_body.child(param_row);
        }
        iss_body = iss_body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(160.0)).child(self.srv_issue_note_input.clone()))
                .child(div().w(px(180.0)).child(self.srv_issue_alias_input.clone()))
                .child(div().w(px(72.0)).child(self.srv_issue_count_input.clone()))
                .child(
                    primary_button("生成兑换码", accent_blue(), rgb(0xFFFFFF))
                        .id("srv-issue-go")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.server_issue_codes(cx);
                            cx.notify();
                        })),
                ),
        );
        if let Some(issued) = &self.srv.issued {
            let all_codes = issued.codes.iter().map(|c| c.code.as_str()).collect::<Vec<_>>().join("\n");
            iss_body = iss_body.child(
                div()
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(bg_surface())
                    .border_1()
                    .border_color(ink_outline())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().text_xs().text_color(text_primary()).child(format!("已生成 {} 张（下方订单表随时可查/复制）", issued.codes.len())))
                    .child(
                        secondary_button("全部复制兑换码", false)
                            .id("srv-copy-all-codes")
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(all_codes.clone()));
                                this.status_toast = Some("已复制本批兑换码".into());
                                cx.notify();
                            })),
                    ),
            );
        }

        let edit_card_opt = if let (Some(edit_id), Some(edit_st)) = (
            self.srv.editing_order_id.as_deref(),
            self.srv.editing_service_type,
        ) {
            let (ec_outer, mut ec_body) = comic_banded_card(
                format!("修改配置：{}（{}…）", edit_st.label(), &edit_id[..edit_id.len().min(8)]),
                amber_bg(),
                accent_amber(),
                Some(badge(
                    if self.srv.edit_paused { "已暂停" } else { "排期中" },
                    if self.srv.edit_paused { red_bg() } else { green_bg() },
                    if self.srv.edit_paused { accent_red() } else { accent_green() },
                )),
            );
            let mut row = div().flex().flex_wrap().items_center().gap(px(8.0));
            row = row
                .child(div().w(px(170.0)).child(self.srv_edit_alias_input.clone()))
                .child(
                    secondary_button(
                        if self.srv.edit_paused { "恢复排期" } else { "暂停排期" },
                        self.srv.edit_paused,
                    )
                    .id("srv-edt-pause")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.srv.edit_paused = !this.srv.edit_paused;
                        cx.notify();
                    })),
                );
            match edit_st {
                ServiceType::MonthlyLoop => {
                    row = row
                        .child(div().w(px(76.0)).child(self.srv_edit_runs_input.clone()))
                        .child(
                            secondary_button("登录", self.srv.edit_login)
                                .id("srv-edt-login")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.srv.edit_login = !this.srv.edit_login;
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("礼物箱", self.srv.edit_presents)
                                .id("srv-edt-presents")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.srv.edit_presents = !this.srv.edit_presents;
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("御主任务", self.srv.edit_missions)
                                .id("srv-edt-missions")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.srv.edit_missions = !this.srv.edit_missions;
                                    cx.notify();
                                })),
                        );
                    ec_body = ec_body
                        .child(row)
                        .child(div().w_full().child(self.srv_edit_daily_input.clone()));
                }
                ServiceType::FreeQuest | ServiceType::GrandDuel => {
                    ec_body = ec_body.child(
                        row.child(div().w(px(210.0)).child(self.srv_edit_quest_input.clone()))
                            .child(div().w(px(80.0)).child(self.srv_edit_runs_input.clone())),
                    );
                }
                ServiceType::MainStory | ServiceType::MainAndFree => {
                    ec_body = ec_body
                        .child(row.child(div().w(px(220.0)).child(self.srv_edit_quest_input.clone())));
                }
            }
            ec_body = ec_body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        primary_button("保存配置", accent_blue(), rgb(0xFFFFFF))
                            .id("srv-edt-save")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.server_save_order_config(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("取消", false)
                            .id("srv-edt-cancel")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.srv.editing_order_id = None;
                                this.srv.editing_service_type = None;
                                cx.notify();
                            })),
                    ),
            );
            Some(ec_outer.child(ec_body))
        } else {
            None
        };

        let (ord_outer, mut ord_body) = comic_banded_card(
            "自动分配订单列表",
            bg_elevated(),
            text_primary(),
            Some(badge(format!("第 {} 页", self.srv.page + 1), bg_surface(), text_secondary())),
        );
        for (idx, o) in ov.orders.iter().enumerate() {
            let oid = o.id.clone();
            let oid_rel = o.id.clone();
            let oid_del = o.id.clone();
            let o_edit = o.clone();
            let code_opt = o.code.clone();
            let svc_type = o
                .service_type
                .as_deref()
                .and_then(ServiceType::parse)
                .unwrap_or(ServiceType::FreeQuest);
            let svc_label = o
                .service_label
                .as_deref()
                .unwrap_or_else(|| svc_type.label());
            let unit = svc_type.unit();
            let is_review = o.state == "review";
            let editable = if svc_type == ServiceType::MonthlyLoop {
                !matches!(o.state.as_str(), "completed" | "closed")
            } else {
                matches!(o.state.as_str(), "unused" | "queued")
            };
            let ap_risk = o.ap_committed;
            let cf_rel = is_review && self.srv.confirm_release_id.as_deref() == Some(o.id.as_str());
            let cf_del = o.state != "running" && self.srv.confirm_delete_id.as_deref() == Some(o.id.as_str());
            let summary = o
                .service_summary
                .as_deref()
                .or(o.quest.as_deref())
                .unwrap_or("—")
                .to_string();
            ord_body = ord_body.child(
                div()
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(border_divider())
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .text_xs()
                            .child(div().w(px(136.0)).text_color(text_secondary()).child(format_order_time(o.time)))
                            .child(badge(svc_label, bg_accent_tint(), accent_blue()))
                            .when(o.paused, |d| d.child(badge("已暂停", amber_bg(), accent_amber())))
                            .child(div().min_w(px(140.0)).font_weight(FontWeight::BOLD).truncate().child(summary))
                            .child(badge(order_state_label(&o.state), bg_elevated(), text_primary()))
                        .when(o.login_missing, |d| d.child(badge("请凭原码补录登录信息", red_bg(), accent_red())))
                            .when((o.state == "running" || o.state == "review") && o.phase.is_some(), |d| {
                                d.child(badge(order_phase_label(o.phase.as_deref().unwrap_or("")), if ap_risk { red_bg() } else { amber_bg() }, if ap_risk { accent_red() } else { accent_amber() }))
                            })
                            .child(div().w(px(64.0)).child(o.runs.map(|r| format!("{}/{} {unit}", o.done, r)).unwrap_or_else(|| "—".into())))
                            .child(div().w(px(120.0)).text_color(text_secondary()).truncate().child(match (&o.member, &o.instance) {
                                (Some(m), Some(inst)) => format!("{m} · {inst}"),
                                (Some(m), None) => m.clone(),
                                _ => "待自动分配".into(),
                            }))
                            .child(div().flex_1().text_color(text_muted()).truncate().child(format!("ID: {oid}")))
                            .when(editable, |d| {
                                d.child(
                                    secondary_button(
                                        if svc_type == ServiceType::MonthlyLoop {
                                            "修改周回配置"
                                        } else {
                                            "修改配置"
                                        },
                                        false,
                                    )
                                    .id(ElementId::Name(SharedString::from(format!("srv-edt-{idx}"))))
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        this.server_begin_edit_order(&o_edit, cx);
                                    })),
                                )
                            })
                            .when(is_review, |d| {
                                d.child(
                                    secondary_button(if cf_rel { "确认关闭" } else { "关闭核查" }, cf_rel)
                                        .id(ElementId::Name(SharedString::from(format!("srv-rel-{idx}"))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.server_release_order(oid_rel.clone(), cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(o.state != "running", |d| {
                                d.child(
                                    secondary_button(if cf_del { "确认删除" } else { "删除" }, cf_del)
                                        .id(ElementId::Name(SharedString::from(format!("srv-del-{idx}"))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.server_delete_order(oid_del.clone(), cx);
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .when(o.note.is_some() || o.account_alias.is_some(), |d| {
                        let meta = [
                            o.note.as_deref().map(|n| format!("备注: {n}")),
                            o.account_alias.as_deref().map(|a| format!("账号: {a}")),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                        d.child(div().text_xs().text_color(text_muted()).child(meta))
                    })
                    .when_some(o.latest_run.as_ref(), |d, lr| {
                        let st_txt = lr.state.as_deref().map(order_state_label).unwrap_or("—");
                        d.child(div().text_xs().text_color(text_secondary()).child(format!(
                            "最近执行日 {}：{}",
                            lr.run_date, st_txt
                        )))
                    })
                    .when_some(code_opt, |d, c| {
                        let copy_c = c.clone();
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_xs()
                                .child(div().text_color(accent_blue()).child(format!("兑换码: {c}")))
                                .child(
                                    secondary_button("复制码", false)
                                        .id(ElementId::Name(SharedString::from(format!("srv-cp-code-{idx}"))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(copy_c.clone()));
                                            this.status_toast = Some("已复制兑换码".into());
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when_some(o.reason.clone(), |d, r| {
                        d.child(div().text_xs().text_color(accent_red()).child(format!("停机原因: {r}")))
                    }),
            );
        }
        ord_body = ord_body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_xs().text_color(text_muted()).child(format!("已关闭 {}", ov.counts.closed)))
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .when(self.srv.page > 0, |d| {
                            d.child(secondary_button("上一页", false).id("srv-prev").on_click(cx.listener(|this, _ev, _window, cx| {
                                this.srv.page = this.srv.page.saturating_sub(1);
                                this.refresh_server_admin(cx);
                            })))
                        })
                        .when(ov.more, |d| {
                            d.child(secondary_button("下一页", false).id("srv-next").on_click(cx.listener(|this, _ev, _window, cx| {
                                this.srv.page += 1;
                                this.refresh_server_admin(cx);
                            })))
                        }),
                ),
        );

        let mut root = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(stats)
            .child(iss_outer.child(iss_body));
        if let Some(ec) = edit_card_opt {
            root = root.child(ec);
        }
        root.child(ord_outer.child(ord_body))
    }

    fn render_server_admin_members(&self, ov: &crate::server_client::SrvAdminOverview, cx: &mut Context<Self>) -> Div {
        let (add_outer, mut add_body) = comic_banded_card("创建成员与发放密钥", green_bg(), accent_green(), None);
        add_body = add_body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(220.0)).child(self.srv_member_name_input.clone()))
                .child(
                    primary_button("+ 创建成员并生成密钥", accent_green(), rgb(0xFFFFFF))
                        .id("srv-add-member")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            let name = this.srv.new_member_name.trim().to_string();
                            if name.is_empty() {
                                this.srv.error = Some("请填写成员名。".into());
                            } else {
                                this.server_member_action(
                                    SrvMemberAction::Add {
                                        name,
                                        max_concurrency: this.srv.new_member_conc,
                                    },
                                    cx,
                                );
                            }
                            cx.notify();
                        })),
                ),
        );
        if let Some(mk) = &self.srv.shown_member_key {
            let key_copy = mk.key.clone();
            add_body = add_body.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(bg_accent_tint())
                    .border_1()
                    .border_color(ink_outline())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().text_xs().text_color(ink_outline()).child(format!("成员 {} 新密钥（仅此一次显示）: {}", mk.name.as_deref().unwrap_or(&mk.id), mk.key)))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(secondary_button("复制密钥", false).id("srv-copy-mkey").on_click(cx.listener(move |this, _ev, _window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(key_copy.clone()));
                                this.status_toast = Some("已复制成员密钥".into());
                                cx.notify();
                            })))
                            .child(secondary_button("收起", false).id("srv-hide-mkey").on_click(cx.listener(|this, _ev, _window, cx| {
                                this.srv.shown_member_key = None;
                                cx.notify();
                            }))),
                    ),
            );
        }

        let (list_outer, mut list_body) = comic_banded_card("成员在线与空闲状态", amber_bg(), accent_amber(), None);
        for (idx, m) in ov.members.iter().enumerate() {
            let id_reset = m.id.clone();
            let id_status = m.id.clone();
            let next_status = if m.status == "enabled" { "revoked" } else { "enabled" };
            let (lbg, lfg, llbl) = if m.idle {
                (green_bg(), accent_green(), "在线 · 空闲")
            } else if m.online {
                (bg_accent_tint(), accent_blue(), "在线 · 忙碌")
            } else {
                (amber_bg(), accent_amber(), "离线")
            };
            list_body = list_body.child(
                div()
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(border_divider())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().min_w(px(120.0)).text_sm().font_weight(FontWeight::BOLD).child(m.name.clone()))
                            .child(badge(llbl, lbg, lfg))
                            .child(div().text_xs().text_color(text_secondary()).child(format!(
                                "空闲槽位 {}/{} · 执行 {} / 核查 {} · {}",
                                m.idle_slots,
                                m.max_concurrency,
                                m.running_orders,
                                m.review_orders,
                                m.seconds.map(|s| format!("{s}秒前")).unwrap_or_else(|| "未连接".into())
                            ))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(secondary_button("重置密钥", false).id(ElementId::Name(SharedString::from(format!("srv-m-rst-{idx}")))).on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.server_member_action(SrvMemberAction::ResetKey { id: id_reset.clone() }, cx);
                            })))
                            .child(secondary_button(if m.status == "enabled" { "吊销" } else { "启用" }, m.status != "enabled").id(ElementId::Name(SharedString::from(format!("srv-m-st-{idx}")))).on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.server_member_action(SrvMemberAction::SetStatus { id: id_status.clone(), status: next_status.into() }, cx);
                            }))),
                    ),
            );
        }
        div().flex().flex_col().gap(px(12.0)).child(add_outer.child(add_body)).child(list_outer.child(list_body))
    }

    fn render_server_member(&self, cx: &mut Context<Self>) -> Div {
        let online = self.srv.worker_proc.is_some();
        let (status_label, status_bg, status_fg) = if online {
            ("接单在线", green_bg(), accent_green())
        } else {
            ("未上线", bg_elevated(), text_secondary())
        };
        let (outer, mut body) = comic_banded_card(
            "本机成员接单（内置于 FGA，与本地自动化共享互斥）",
            green_bg(),
            accent_green(),
            Some(badge(status_label, status_bg, status_fg)),
        );
        body = body
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().w(px(300.0)).child(self.srv_member_key_input.clone()))
                    .child(
                        secondary_button("刷新我的订单", false)
                            .id("srv-mem-connect")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.refresh_server_member(cx);
                                cx.notify();
                            })),
                    )
                    .when(
                        !self.srv.member_token.is_empty() || self.srv.member_key_saved,
                        |d| {
                            d.child(
                                secondary_button("清除密钥", false)
                                    .id("srv-mem-clear-key")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.clear_saved_member_key(cx);
                                    })),
                            )
                        },
                    )
                    .when(self.srv.member_key_saved, |d| {
                        d.child(badge("已存钥匙串", green_bg(), accent_green()))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(!online, |d| {
                        let lbl = if self.srv.confirm_live_runner {
                            "确认上线（消耗自然AP）"
                        } else {
                            "上线接单"
                        };
                        let bg = if self.srv.confirm_live_runner {
                            accent_red()
                        } else {
                            accent_green()
                        };
                        d.child(
                            primary_button(lbl, bg, rgb(0xFFFFFF))
                                .id("srv-mem-start")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.start_member_runner(cx);
                                    cx.notify();
                                })),
                        )
                        .when(self.srv.confirm_live_runner, |d| {
                            d.child(
                                secondary_button("取消", false)
                                    .id("srv-mem-cancel-live")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.srv.confirm_live_runner = false;
                                        this.srv.error = None;
                                        cx.notify();
                                    })),
                            )
                        })
                    })
                    .when(online, |d| {
                        d.child(
                            primary_button("下线停止接单", accent_red(), rgb(0xFFFFFF))
                                .id("srv-mem-stop")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    if let Some(p) = &this.srv.worker_proc {
                                        p.stop();
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            );
        if let Some(me) = &self.srv.member_me {
            let used = me.active_running + me.blocking_review;
            if me.blocking_review > 0 && used >= i64::from(me.max_concurrency) {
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
                        .child(format!(
                            "阻塞：名下有 {} 笔待核查订单占满并发（{}/{}），当前无法领取新订单；请在「管理员」核查并关闭后继续接单。",
                            me.blocking_review, used, me.max_concurrency
                        )),
                );
            }
            body = body.child(
                div()
                    .text_xs()
                    .text_color(text_secondary())
                    .child(format!("已认证成员: {} · 最大并发 {} · 我的订单 {} 笔（不含兑换码明文）", me.name, me.max_concurrency, me.orders.len())),
            );
            for o in &me.orders {
                let svc_type = o
                    .service_type
                    .as_deref()
                    .and_then(ServiceType::parse)
                    .unwrap_or(ServiceType::FreeQuest);
                let svc_label = o
                    .service_label
                    .as_deref()
                    .unwrap_or_else(|| svc_type.label());
                let unit = svc_type.unit();
                body = body.child(
                    div()
                        .py(px(4.0))
                        .border_t_1()
                        .border_color(border_divider())
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .child(badge(svc_label, bg_accent_tint(), accent_blue()))
                        .child(badge(order_state_label(&o.state), bg_elevated(), text_primary()))
                        .when(o.login_missing, |d| d.child(badge("请凭原码补录登录信息", red_bg(), accent_red())))
                        .child(div().child(o.runs.map(|r| format!("{}/{} {unit}", o.done, r)).unwrap_or_else(|| "—".into())))
                        .when_some(o.service_summary.clone(), |d, s| {
                            d.child(div().text_color(text_secondary()).child(s))
                        })
                        .when_some(o.run_date.clone(), |d, rd| {
                            d.child(div().text_color(text_secondary()).child(format!("执行日 {rd}")))
                        })
                        .child(div().text_color(text_muted()).child(o.id.clone())),
                );
            }
        }
        if !self.srv.worker_logs.is_empty() {
            let mut log_box = div()
                .id("srv-worker-logs")
                .max_h(px(220.0))
                .overflow_y_scroll()
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(bg_elevated())
                .flex()
                .flex_col()
                .gap(px(2.0));
            let skip = self.srv.worker_logs.len().saturating_sub(24);
            for line in self.srv.worker_logs.iter().skip(skip) {
                log_box = log_box.child(div().text_xs().text_color(text_secondary()).child(line.clone()));
            }
            body = body.child(log_box);
        }
        outer.child(body)
    }
}
