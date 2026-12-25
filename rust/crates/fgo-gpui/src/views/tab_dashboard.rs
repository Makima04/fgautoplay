//! Dashboard tab views (live viewport, mission rail, battle HUD).

use crate::*;

impl FgoGpuiApp {
    // ── Tab 1: Dashboard (控制台) ──────────────────────────────────────────────

    pub(crate) fn render_dashboard(&self, cx: &mut Context<Self>) -> AnyElement {
        let toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        secondary_button(
                            if self.settings.tap_passthrough {
                                "点按透传: 开"
                            } else {
                                "点按透传: 关"
                            },
                            self.settings.tap_passthrough,
                        )
                        .id("btn-tap-passthrough")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.tap_passthrough = !this.settings.tap_passthrough;
                            this.save_settings();
                            this.sync_viewport_passthrough(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button("单帧识别", false)
                            .id("btn-single-shot")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.start_scene(true, None, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("导出回归包", false)
                            .id("btn-export-reg")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.export_regression_now();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("重连画面", false)
                            .id("btn-reconnect-preview")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.start_idle_preview(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                secondary_button(
                    if self.settings.show_log_drawer {
                        "收起实时动态"
                    } else {
                        "展开实时动态"
                    },
                    self.settings.show_log_drawer,
                )
                .id("btn-toggle-drawer")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.settings.show_log_drawer = !this.settings.show_log_drawer;
                    this.save_settings();
                    cx.notify();
                })),
            );

        let mut left_col = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(toolbar.flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(300.0))
                    .overflow_hidden()
                    .child(self.viewport.clone()),
            );

        if self.settings.show_log_drawer {
            let mut log_rows = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .text_xs()
                .text_color(text_secondary());
            for line in self.logs.iter().rev().take(6).rev() {
                let color = if line.contains("[ERROR]") || line.contains("stop=") {
                    accent_red()
                } else if line.contains("[DIAG]") || line.contains("[REC]") {
                    accent_amber()
                } else {
                    text_secondary()
                };
                log_rows = log_rows.child(
                    div()
                        .flex_shrink_0()
                        .h(px(16.0))
                        .whitespace_nowrap()
                        .text_color(color)
                        .child(truncate_chars(line, 110)),
                );
            }
            left_col = left_col.child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .min_w_0()
                    .h(px(144.0))
                    .bg(bg_surface())
                    .border_2()
                    .border_color(ink_outline())
                    .rounded(px(10.0))
                    .shadow(comic_shadow(2.0))
                    .p(px(10.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(ink_outline())
                                    .child("实时动态"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_muted())
                                    .child(format!("共 {} 条", self.logs.len())),
                            ),
                    )
                    .child(log_rows),
            );
        }

        let right_col = self.render_mission_sidebar(cx);

        div()
            .flex_1()
            .size_full()
            .p(px(14.0))
            .flex()
            .gap(px(14.0))
            .overflow_hidden()
            .child(left_col)
            .child(right_col)
            .into_any_element()
    }

    fn render_battle_script_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let raw = self.settings.battle_script.trim();
        let (status_color, status_text) = if raw.is_empty() {
            (text_muted(), "全自动 Lookahead 模式".to_string())
        } else {
            match describe_battle_script(raw) {
                Ok(summary) => (accent_green(), format!("✓ {summary} · 剧本结束后自动补刀")),
                Err(err) => (accent_red(), format!("✕ {err} (无法启动)")),
            }
        };

        div()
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
                            .text_color(text_secondary())
                            .child("固定战斗剧本 (FGA 轴，留空全自动):"),
                    )
                    .when(!raw.is_empty(), |d| {
                        d.child(
                            secondary_button("清空", false)
                                .id("battle-script-clear")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.settings.battle_script.clear();
                                    this.battle_script_input.update(cx, |inp, cx| {
                                        inp.set_value(String::new(), cx);
                                    });
                                    this.save_settings();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(self.battle_script_input.clone())
            .when(!raw.is_empty(), |d| d.child(
                secondary_button(if self.settings.allow_axis_fallback { "断轴后自动接管" } else { "断轴时暂停" }, false)
                    .id("axis-mode").on_click(cx.listener(|this, _, _, cx| {
                        this.settings.allow_axis_fallback = !this.settings.allow_axis_fallback;
                        this.save_settings();
                        cx.notify();
                    }))
            ))
            .child(div().flex().gap(px(6.)).items_center()
                .child(div().text_xs().child(format!("补体力上限 {} 次", self.settings.refill_limit)))
                .child(secondary_button("−", false).id("refill-less").on_click(cx.listener(|this, _, _, cx| {
                    this.settings.refill_limit = this.settings.refill_limit.saturating_sub(1);
                    this.save_settings();
                    cx.notify();
                })))
                .child(secondary_button("+", false).id("refill-more").on_click(cx.listener(|this, _, _, cx| {
                    this.settings.refill_limit = this.settings.refill_limit.saturating_add(1);
                    this.save_settings();
                    cx.notify();
                }))))
            .child(
                div()
                    .text_xs()
                    .text_color(status_color)
                    .child(status_text),
            )
    }

    fn render_mission_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(order) = &self.srv.active_order {
            let short_id = &order.order_id[..order.order_id.len().min(8)];
            let is_main = order.service_type == "main_story";
            let badge_label = if is_main {
                format!("成员 · 主线 · 已通{}场", order.battles_cleared)
            } else {
                format!("成员 · {} {}/{}", order.service_label, order.done, order.runs)
            };
            let (mission_outer, mut mission_body) = comic_banded_card(
                "当前作业",
                bg_accent_tint(),
                accent_blue(),
                Some(badge(badge_label, bg_surface(), accent_blue())),
            );
            mission_body = mission_body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_primary())
                                .child(format!("{} · 订单 {short_id}", order.service_label)),
                        )
                        .child(
                            div()
                                .text_color(accent_blue())
                                .font_weight(FontWeight::BOLD)
                                .child(order.phase.clone()),
                        ),
                );
            if is_main {
                let story_line = if order.story_progress.trim().is_empty()
                    || order.story_progress.contains("未锚定")
                {
                    "进入主线地图或关卡详情后自动同步章节进度".to_string()
                } else {
                    order.story_progress.clone()
                };
                mission_body = mission_body
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("实时进度: {story_line}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("本单已通关: {} 场", order.battles_cleared)),
                    );
            } else {
                if !order.quest.trim().is_empty() {
                    mission_body = mission_body.child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("目标关卡: {}", order.quest)),
                    );
                }
                mission_body = mission_body.child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child(format!("完成进度: {} / {} 场", order.done, order.runs)),
                );
            }
            mission_body = mission_body.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("正在执行成员委托，本地 default 进度已隔离保护"),
            );

            return div()
                .id("mission-sidebar")
                .w(px(352.0))
                .flex_shrink_0()
                .h_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(mission_outer.child(mission_body).flex_shrink_0())
                .child(self.render_battle_hud_card());
        }

        let mode = self.settings.nav_mode;

        let mode_row = div()
            .flex()
            .flex_wrap()
            .gap(px(6.0))
            .child(
                secondary_button("主线推图", mode == QuestNavMode::MainStory)
                    .id("mode-main-story")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::MainStory;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("迦勒底之门", mode == QuestNavMode::ChaldeaGate)
                    .id("mode-chaldea")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::ChaldeaGate;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("自由周回", mode == QuestNavMode::FreeFarm)
                    .id("mode-free-farm")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::FreeFarm;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("冠位戴冠战", mode == QuestNavMode::GrandDuel)
                    .id("mode-grand-duel")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.nav_mode = QuestNavMode::GrandDuel;
                        this.save_settings();
                        cx.notify();
                    })),
            );

        let mode_body = match mode {
            QuestNavMode::MainStory => {
                let chapters = self.story_progress.chapters();
                let cur_war = self.story_progress.current().map(|(c, _, _)| c.war_id);
                let cur_ch_idx = cur_war
                    .and_then(|w| chapters.iter().position(|c| c.war_id == w))
                    .unwrap_or(0);
                let cur_ch_label = chapters
                    .get(cur_ch_idx)
                    .map(|c| {
                        if !c.name.is_empty() && c.name != "-" {
                            c.name.clone()
                        } else {
                            c.long_name.clone()
                        }
                    })
                    .unwrap_or_else(|| "未加载章节".into());

                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                secondary_button("◀ 上章", false)
                                    .id("story-ch-prev")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let chs = this.story_progress.chapters();
                                        if chs.is_empty() {
                                            return;
                                        }
                                        let cur = this
                                            .story_progress
                                            .current()
                                            .and_then(|(c, _, _)| {
                                                chs.iter().position(|x| x.war_id == c.war_id)
                                            })
                                            .unwrap_or(0);
                                        let prev = cur.saturating_sub(1);
                                        let war = chs[prev].war_id;
                                        this.story_progress.set_position(war, 0, 0);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_primary())
                                    .truncate()
                                    .child(cur_ch_label),
                            )
                            .child(
                                secondary_button("下章 ▶", false)
                                    .id("story-ch-next")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        let chs = this.story_progress.chapters();
                                        if chs.is_empty() {
                                            return;
                                        }
                                        let cur = this
                                            .story_progress
                                            .current()
                                            .and_then(|(c, _, _)| {
                                                chs.iter().position(|x| x.war_id == c.war_id)
                                            })
                                            .unwrap_or(0);
                                        let next = (cur + 1).min(chs.len().saturating_sub(1));
                                        let war = chs[next].war_id;
                                        this.story_progress.set_position(war, 0, 0);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("进度: {}", self.story_progress.summary_label())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                secondary_button("← 上一节", false)
                                    .id("story-prev")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.story_progress.step_quest(-1);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("下一节 →", false)
                                    .id("story-next")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.story_progress.step_quest(1);
                                        cx.notify();
                                    })),
                            ),
                    )
            }
            QuestNavMode::ChaldeaGate => {
                let scope = self.settings.chaldea_gate_scope;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child("清本范围:"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                secondary_button("强化 + 幕间", scope == ChaldeaGateScope::Both)
                                    .id("cg-both")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.chaldea_gate_scope = ChaldeaGateScope::Both;
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("仅强化", scope == ChaldeaGateScope::RankUpOnly)
                                    .id("cg-rankup")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.chaldea_gate_scope =
                                            ChaldeaGateScope::RankUpOnly;
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button(
                                    "仅幕间",
                                    scope == ChaldeaGateScope::InterludeOnly,
                                )
                                .id("cg-interlude")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.settings.chaldea_gate_scope =
                                        ChaldeaGateScope::InterludeOnly;
                                    this.save_settings();
                                    cx.notify();
                                })),
                            ),
                    )
            }
            QuestNavMode::FreeFarm => div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("目标关卡关键词:"),
                )
                .child(self.farm_keyword_input.clone())
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("指定周回助战:"),
                )
                .child(self.farm_support_input.clone())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child({
                                    let done = self
                                        .last_tick
                                        .as_ref()
                                        .map(|t| t.quests_completed)
                                        .unwrap_or(0);
                                    let max_runs = self.settings.farm_max_runs;
                                    if done > 0 || self.is_running() {
                                        if max_runs > 0 {
                                            format!("场次进度: 已完成 {done} / {max_runs} 场")
                                        } else {
                                            format!("场次进度: 已完成 {done} 场 (无限)")
                                        }
                                    } else {
                                        format!("目标场次: {max_runs} (0=无限)")
                                    }
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(4.0))
                                .child(
                                    secondary_button("-1", false)
                                        .id("farm-runs-dec")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.set_farm_runs(this.settings.farm_max_runs.saturating_sub(1));
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("+1", false)
                                        .id("farm-runs-inc")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.set_farm_runs(this.settings.farm_max_runs.saturating_add(1));
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("+5", false)
                                        .id("farm-runs-inc5")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.set_farm_runs(this.settings.farm_max_runs.saturating_add(5));
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child(format!("苹果: {}", self.settings.apple_policy.label())),
                        )
                        .child(
                            secondary_button("切换苹果 ↻", false)
                                .id("farm-apple-cycle")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    let all = ApplePolicy::ALL;
                                    let idx = all
                                        .iter()
                                        .position(|&p| p == this.settings.apple_policy)
                                        .unwrap_or(0);
                                    this.settings.apple_policy = all[(idx + 1) % all.len()];
                                    this.save_settings();
                                    cx.notify();
                                })),
                        ),
                )
                .child({
                    let acct = self.story_progress.active_account().to_string();
                    let owned_mcs = self.roster_cache.owned_mystic_codes(&acct);
                    let mc_label = match self.settings.preferred_mystic_code_id {
                        Some(id) => owned_mcs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| format!("指定: {} Lv.{}", m.name, m.level))
                            .unwrap_or_else(|| format!("指定: #{id}")),
                        None if self.settings.auto_switch_mystic_code => "自动最优".to_string(),
                        None => "保持游戏当前".to_string(),
                    };
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child(format!("礼装: {mc_label}")),
                        )
                        .child(
                            secondary_button("切换礼装 ↻", self.settings.preferred_mystic_code_id.is_some())
                                .id("farm-mc-cycle")
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    let acct = this.story_progress.active_account().to_string();
                                    let mcs = this.roster_cache.owned_mystic_codes(&acct);
                                    if mcs.is_empty() {
                                        this.settings.preferred_mystic_code_id = None;
                                    } else {
                                        this.settings.preferred_mystic_code_id = match this.settings.preferred_mystic_code_id {
                                            None => Some(mcs[0].id),
                                            Some(cur) => {
                                                let pos = mcs.iter().position(|m| m.id == cur);
                                                match pos {
                                                    Some(i) if i + 1 < mcs.len() => Some(mcs[i + 1].id),
                                                    _ => None,
                                                }
                                            }
                                        };
                                    }
                                    this.save_settings();
                                    cx.notify();
                                })),
                        )
                })
                .child(self.render_battle_script_box(cx)),
            QuestNavMode::GrandDuel => div()
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child(format!("苹果: {}", self.settings.apple_policy.label())),
                        )
                        .child(
                            secondary_button("切换苹果 ↻", false)
                                .id("farm-apple-cycle")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    let all = ApplePolicy::ALL;
                                    let idx = all
                                        .iter()
                                        .position(|&p| p == this.settings.apple_policy)
                                        .unwrap_or(0);
                                    this.settings.apple_policy = all[(idx + 1) % all.len()];
                                    this.save_settings();
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("逐关解锁并首通冠位钻研战 I~VII，全部打完后自动停机（不进入认定战）。"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("指定助战 (可选，留空按默认):"),
                )
                .child(self.farm_support_input.clone())
                .child(self.render_battle_script_box(cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child({
                            let done = self
                                .last_tick
                                .as_ref()
                                .map(|t| t.quests_completed)
                                .unwrap_or(0);
                            format!("本轮已通关: {done} 关 · 战后自动关闭连刷返回列表")
                        }),
                ),
        };

        let (mission_outer, mission_body) = comic_banded_card(
            "当前作业",
            amber_bg(),
            ink_outline(),
            Some(badge(
                match mode {
                    QuestNavMode::MainStory => "主线".to_string(),
                    QuestNavMode::ChaldeaGate => "迦勒底之门".to_string(),
                    QuestNavMode::FreeFarm => {
                        let done = self
                            .last_tick
                            .as_ref()
                            .map(|t| t.quests_completed)
                            .unwrap_or(0);
                        let max_runs = self.settings.farm_max_runs;
                        if done > 0 || self.is_running() {
                            if max_runs > 0 {
                                format!("周回 {done}/{max_runs}")
                            } else {
                                format!("周回 {done}场")
                            }
                        } else {
                            "周回".to_string()
                        }
                    }
                    QuestNavMode::GrandDuel => {
                        let done = self
                            .last_tick
                            .as_ref()
                            .map(|t| t.quests_completed)
                            .unwrap_or(0);
                        if done > 0 || self.is_running() {
                            format!("戴冠战 {done}关")
                        } else {
                            "戴冠战".to_string()
                        }
                    }
                },
                bg_surface(),
                ink_outline(),
            )),
        );
        let mission_card = mission_outer.child(mission_body.child(mode_row).child(mode_body));

        let mut col = div()
            .id("mission-sidebar")
            .w(px(352.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(mission_card.flex_shrink_0());

        if let Some(reason) = &self.last_stop_reason {
            let (err_outer, err_body) = comic_banded_card(
                "异常停机",
                red_bg(),
                accent_red(),
                Some(badge(reason.clone(), bg_surface(), accent_red())),
            );
            col = col.child(
                err_outer.child(
                    err_body
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child("自动化已触发安全熔断。可导出回归样本包或查看 logs/latest.log 定位画面。"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .child(
                                    secondary_button("导出回归包", false)
                                        .id("err-export-reg")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.export_regression_now();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    secondary_button("打开 logs/", false)
                                        .id("err-open-logs")
                                        .on_click(cx.listener(|this, _ev, _window, _cx| {
                                            open_in_finder(&this.root.join("logs"));
                                        })),
                                ),
                        ),
                ),
            );
        }

        // Rich Battle Visual HUD card
        col.child(self.render_battle_hud_card())
    }

    fn render_battle_hud_card(&self) -> Div {
        let turn_badge = self.last_tick.as_ref().map(|t| {
            badge(
                format!("Turn {}", t.battle_turn),
                bg_surface(),
                accent_blue(),
            )
        });
        let (outer, mut body) =
            comic_banded_card("战斗视觉 HUD", bg_accent_tint(), accent_blue(), turn_badge);

        let Some(tick) = &self.last_tick else {
            return outer.child(body.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("启动任务或点击「单帧识别」后，此处将实时显示波次、敌方 HP 血条、己方 NP 充能、3×3 技能冷却、5 张手牌色块与出卡规划。"),
            ));
        };

        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(text_secondary())
                .child(format!("状态: {} · {}", tick.state, tick.screen.as_str()))
                .child(format!("动作: {}", tick.act)),
        );

        let active_hud = tick.battle_hud.as_ref().or_else(|| {
            self.cached_battle_hud_tick
                .as_ref()
                .and_then(|t| t.battle_hud.as_ref())
        });
        let active_plan = tick.plan_summary.as_ref().or_else(|| {
            self.cached_plan_tick
                .as_ref()
                .and_then(|t| t.plan_summary.as_ref())
        });

        if let Some(hud) = active_hud {
            // Wave + Enemy HP bars
            let mut enemy_row = div().flex().gap(px(6.0));
            let max_hp = hud.enemy_hp.iter().copied().max().unwrap_or(1).max(1);
            for i in 0..3 {
                let hp = hud.enemy_hp[i];
                let (cur_np, max_np) = hud.enemy_np[i];
                let ratio = if hp > 0 {
                    (hp as f32 / max_hp as f32).clamp(0.08, 1.0)
                } else {
                    0.0
                };
                let bar_px = ratio * 84.0;
                enemy_row = enemy_row.child(
                    div()
                        .flex_1()
                        .p(px(6.0))
                        .rounded(px(7.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(border_subtle())
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .child(format!("敌{}", i + 1)),
                                )
                                .child(
                                    div()
                                        .text_color(text_muted())
                                        .child(if max_np > 0 {
                                            format!("{cur_np}/{max_np}")
                                        } else {
                                            "-".into()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if hp > 0 { accent_red() } else { text_muted() })
                                .child(if hp > 0 {
                                    format!("{hp}")
                                } else {
                                    "已击倒".into()
                                }),
                        )
                        .child(
                            div()
                                .w(px(84.0))
                                .h(px(5.0))
                                .rounded(px(3.0))
                                .bg(border_divider())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(bar_px))
                                        .h_full()
                                        .bg(accent_red()),
                                ),
                        ),
                );
            }

            // Servant NP bars + 3x3 skills
            let mut ally_col = div().flex().flex_col().gap(px(6.0));
            for s in 0..3 {
                let np = hud.servant_np[s];
                let ready = hud.hougu_ready[s] || np >= 100;
                let fill_px = if np > 0 {
                    ((np as f32 / 100.0).clamp(0.0, 1.0)) * 120.0
                } else {
                    0.0
                };
                let name = if hud.field_servants[s] > 0 {
                    self.servant_display_name(hud.field_servants[s])
                } else {
                    format!("前排 #{}", s + 1)
                };

                let mut sk_row = div().flex().gap(px(4.0));
                for j in 0..3 {
                    let cd = hud.skill_cooldowns[s][j];
                    let sk_ready = hud.skills_ready[s][j] && cd == 0;
                    let (lbl, sbg, sfg) = if sk_ready {
                        (format!("S{}", j + 1), green_bg(), accent_green())
                    } else if cd > 0 {
                        (format!("CD{cd}"), amber_bg(), accent_amber())
                    } else {
                        (format!("S{}", j + 1), bg_elevated(), text_muted())
                    };
                    sk_row = sk_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .bg(sbg)
                            .border_1()
                            .border_color(border_subtle())
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(sfg)
                            .child(lbl),
                    );
                }

                ally_col = ally_col.child(
                    div()
                        .p(px(6.0))
                        .rounded(px(7.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(if ready { ink_outline() } else { border_subtle() })
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(text_primary())
                                        .truncate()
                                        .child(name),
                                )
                                .child(sk_row),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .w(px(120.0))
                                        .h(px(6.0))
                                        .rounded(px(3.0))
                                        .bg(border_divider())
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .w(px(fill_px))
                                                .h_full()
                                                .bg(if ready {
                                                    ahoge_gold()
                                                } else {
                                                    accent_blue()
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if ready {
                                            accent_amber()
                                        } else {
                                            accent_blue()
                                        })
                                        .child(if np >= 0 {
                                            if ready {
                                                format!("NP {np}% ★")
                                            } else {
                                                format!("NP {np}%")
                                            }
                                        } else if ready {
                                            "宝具就绪 ★".into()
                                        } else {
                                            "NP -".into()
                                        }),
                                ),
                        ),
                );
            }

            // 5 Command cards
            let mut card_row = div().flex().gap(px(5.0));
            for i in 0..5 {
                let (lbl, cbg) = match hud.card_colors[i] {
                    0 => ("Arts", card_arts()),
                    1 => ("Quick", card_quick()),
                    2 => ("Buster", card_buster()),
                    _ => ("—", border_subtle()),
                };
                card_row = card_row.child(
                    div()
                        .flex_1()
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(cbg)
                        .border_1()
                        .border_color(ink_outline())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xFFFFFF))
                        .child(lbl),
                );
            }

            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(ink_outline())
                                .child("敌方波次与血量"),
                        )
                        .child(badge(
                            format!("Wave {}/{}", hud.stage, hud.stage_total),
                            amber_bg(),
                            accent_amber(),
                        )),
                )
                .child(enemy_row)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(ink_outline())
                        .child("前排充能与技能"),
                )
                .child(ally_col)
                .child(card_row);
        }

        if let Some(plan) = active_plan {
            body = body.child(
                div()
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(amber_bg())
                    .border_1()
                    .border_color(ink_outline())
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(accent_purple())
                    .child(format!(
                        "出卡规划: {} ({}) · 预计击杀 {} · 预计伤害 {}",
                        plan.cards, plan.chain_label, plan.expected_kills, plan.expected_damage
                    )),
            );
        }

        outer.child(body)
    }

}
