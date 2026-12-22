//! Configuration center tab views (support, account, engine).

use crate::*;

impl FgoGpuiApp {
    // ── Tab 5: Config Center (编队与配置) ─────────────────────────────────────

    pub(crate) fn render_config(&self, cx: &mut Context<Self>) -> AnyElement {
        let subtabs = div()
            .flex()
            .gap(px(8.0))
            .child(
                secondary_button("助战策略", self.config_subtab == ConfigSubTab::Support)
                    .id("cfg-sub-support")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Support;
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("账号资产", self.config_subtab == ConfigSubTab::Account)
                    .id("cfg-sub-account")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Account;
                        cx.notify();
                    })),
            )
            .child(
                secondary_button("设备与引擎", self.config_subtab == ConfigSubTab::Engine)
                    .id("cfg-sub-engine")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.config_subtab = ConfigSubTab::Engine;
                        cx.notify();
                    })),
            );

        let body = match self.config_subtab {
            ConfigSubTab::Support => self.render_config_support(cx),
            ConfigSubTab::Account => self.render_config_account(cx),
            ConfigSubTab::Engine => self.render_config_engine(cx),
        };

        div()
            .id("tab-config")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(subtabs.flex_shrink_0())
            .child(body.flex_shrink_0())
            .into_any_element()
    }

    fn render_config_support(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.support_cfg;

        let mut class_row = div().flex().flex_wrap().gap(px(5.0));
        for &(key, label) in SUPPORT_CLASS_TABS {
            let active = s.class_filter.eq_ignore_ascii_case(key);
            class_row = class_row.child(
                secondary_button(label, active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "sup-cls-{key}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.support_cfg.class_filter = key.to_string();
                        this.save_support();
                        cx.notify();
                    })),
            );
        }

        let mut sk_row = div().flex().flex_wrap().items_center().gap(px(10.0));
        for i in 0..3 {
            let v = s.skill_min[i];
            sk_row = sk_row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("最低S{}: {v}", i + 1)),
                    )
                    .child(
                        secondary_button("-", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "sup-sk-dec-{i}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.support_cfg.skill_min[i] =
                                    this.support_cfg.skill_min[i].saturating_sub(1);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "sup-sk-inc-{i}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.support_cfg.skill_min[i] =
                                    (this.support_cfg.skill_min[i] + 1).min(10);
                                this.save_support();
                                cx.notify();
                            })),
                    ),
            );
        }

        // Selected support chips (click to remove)
        let mut selected_chips = div().flex().flex_wrap().gap(px(6.0));
        if s.servant_names.is_empty() {
            selected_chips = selected_chips.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("尚未勾选目标助战，可在下方按职阶/星级筛选后点击从者头像勾选，或在文本框手动输入。"),
            );
        } else {
            for (idx, name) in s.servant_names.iter().enumerate() {
                let icon_p = self
                    .enhance_db
                    .all()
                    .iter()
                    .find(|r| r.name == *name)
                    .and_then(|r| servant_icon_path(&self.root, r.id));
                let name_rm = name.clone();
                selected_chips = selected_chips.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "sup-chip-rm-{idx}"
                        ))))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(999.0))
                        .bg(ahoge_gold())
                        .border_2()
                        .border_color(ink_outline())
                        .shadow(comic_shadow(1.5))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.toggle_support_servant(name_rm.clone(), cx);
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .when_some(icon_p, |d, p| {
                            d.child(
                                div()
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(px(999.0))
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(ink_outline())
                                    .child(img(p).size_full()),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(ink_outline())
                                .child(format!("{name} ×")),
                        ),
                );
            }
        }

        let (outer, body) = comic_banded_card(
            "助战筛选策略",
            amber_bg(),
            ink_outline(),
            Some(badge("config/support.json", bg_surface(), text_secondary())),
        );
        let strategy_card = outer.child(
            body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        secondary_button(
                            if s.enabled {
                                "✓ 启用助战筛选"
                            } else {
                                "○ 启用助战筛选"
                            },
                            s.enabled,
                        )
                        .id("sup-enabled")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.support_cfg.enabled = !this.support_cfg.enabled;
                            this.save_support();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.smart_selection {
                                "✓ 智能职阶克制选人"
                            } else {
                                "○ 智能职阶克制选人"
                            },
                            s.smart_selection,
                        )
                        .id("sup-smart")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.support_cfg.smart_selection = !this.support_cfg.smart_selection;
                            this.save_support();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.require_stats {
                                "✓ 严格校验练度"
                            } else {
                                "○ 允许缺省练度"
                            },
                            s.require_stats,
                        )
                        .id("sup-req-stats")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.support_cfg.require_stats = !this.support_cfg.require_stats;
                            this.save_support();
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .text_color(text_secondary())
                    .child("游戏内 11 职阶页签:"),
            )
            .child(class_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_secondary())
                            .child(format!("已勾选目标助战 ({} 名，点击标签可移除):", s.servant_names.len())),
                    )
                    .when(!s.servant_names.is_empty(), |d| {
                        d.child(
                            secondary_button("清空名单", false)
                                .id("sup-clear-names")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.support_cfg.servant_names.clear();
                                    this.save_support();
                                    this.sync_support_names_input(cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(selected_chips)
            .child(self.support_names_input.clone())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("最低等级: Lv.{}", s.min_level)),
                    )
                    .child(
                        secondary_button("-10", false)
                            .id("sup-lv-dec")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_level =
                                    this.support_cfg.min_level.saturating_sub(10);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+10", false)
                            .id("sup-lv-inc")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_level =
                                    (this.support_cfg.min_level + 10).min(120);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .pl(px(8.0))
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("最低宝具: NP{}", s.min_np_level)),
                    )
                    .child(
                        secondary_button("-1", false)
                            .id("sup-np-dec")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_np_level =
                                    this.support_cfg.min_np_level.saturating_sub(1);
                                this.save_support();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+1", false)
                            .id("sup-np-inc")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.support_cfg.min_np_level =
                                    (this.support_cfg.min_np_level + 1).min(5);
                                this.save_support();
                                cx.notify();
                            })),
                    ),
            )
            .child(sk_row)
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
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("未命中回退: {}", fallback_label(&s.fallback))),
                            )
                            .child(
                                secondary_button("切换回退 ↻", false)
                                    .id("sup-fallback-cycle")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.support_cfg.fallback = match this
                                            .support_cfg
                                            .fallback
                                            .as_str()
                                        {
                                            "first" => "refresh".into(),
                                            "refresh" => "stop".into(),
                                            _ => "first".into(),
                                        };
                                        this.save_support();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        secondary_button("打开 config/ 目录", false)
                            .id("sup-open-cfg")
                            .on_click(cx.listener(|this, _ev, _window, _cx| {
                                open_in_finder(&this.root.join("config"));
                            })),
                    ),
            ),
        );

        // Visual Servant Icon Picker for Support Strategy (Class + Rarity + Search + Icon Grid)
        let mut rar_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &rf in RarityFilter::ALL {
            let active = self.sup_rarity == rf;
            rar_row = rar_row.child(
                secondary_button(rf.label(), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "sup-pick-rar-{}",
                        rf.label()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.sup_rarity = rf;
                        cx.notify();
                    })),
            );
        }

        let mut cls_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &cf in ClassFilter::ALL {
            let active = self.sup_class == cf;
            let c_icon = class_icon_path(&self.root, cf.icon_stem());
            cls_row = cls_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "sup-pick-cls-{}",
                        cf.icon_stem()
                    ))))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(if active { ahoge_gold() } else { bg_elevated() })
                    .border_2()
                    .border_color(if active {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(active, |d| d.shadow(comic_shadow(2.0)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.sup_class = cf;
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when_some(c_icon, |d, p| d.child(img(p).w(px(16.0)).h(px(16.0))))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::EXTRA_BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                ink_outline()
                            } else {
                                text_primary()
                            })
                            .child(cf.label()),
                    ),
            );
        }

        let empty_dex = HashSet::new();
        let matched: Vec<_> = self
            .enhance_db
            .all()
            .iter()
            .filter(|rec| {
                matches_servant_filters(
                    rec,
                    false,
                    false,
                    &empty_dex,
                    self.sup_rarity,
                    self.sup_class,
                    &self.sup_search_query,
                )
            })
            .collect();
        let total_matched = matched.len();
        const MAX_GRID: usize = 96;

        let mut grid = div().flex().flex_wrap().gap(px(8.0));
        for rec in matched.into_iter().take(MAX_GRID) {
            let sid = rec.id;
            let name_click = rec.name.clone();
            let checked = s.servant_names.iter().any(|n| n == &rec.name);
            let icon_p = servant_icon_path(&self.root, sid);
            let has_ic = icon_p.is_some();

            grid = grid.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("sup-svt-{sid}"))))
                    .w(px(94.0))
                    .p(px(6.0))
                    .rounded(px(9.0))
                    .bg(if checked { amber_bg() } else { bg_elevated() })
                    .border_2()
                    .border_color(if checked {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(checked, |d| d.shadow(comic_shadow(2.0)))
                    .hover(|st| st.bg(if checked { amber_bg() } else { bg_hover() }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.toggle_support_servant(name_click.clone(), cx);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(54.0))
                            .h(px(54.0))
                            .rounded(px(7.0))
                            .bg(bg_surface())
                            .border_1()
                            .border_color(if checked {
                                ink_outline()
                            } else {
                                border_subtle()
                            })
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when_some(icon_p, |d, p| d.child(img(p).size_full()))
                            .when(!has_ic, |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(text_muted())
                                        .child(format!("#{sid}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_xs()
                            .font_weight(if checked {
                                FontWeight::EXTRA_BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(text_primary())
                            .truncate()
                            .child(rec.name.clone()),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(if rec.rarity >= 5 {
                                        accent_amber()
                                    } else {
                                        text_muted()
                                    })
                                    .child(format!("{}★", rec.rarity)),
                            )
                            .child(if checked {
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(accent_green())
                                    .child("✓ 已选")
                            } else {
                                div()
                                    .text_color(text_muted())
                                    .truncate()
                                    .child(rec.class_cn.clone())
                            }),
                    ),
            );
        }

        let picker_card = comic_card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!(
                                "点选助战从者 (匹配 {total_matched} 名{})",
                                if total_matched > MAX_GRID {
                                    format!("，当前展示前 {MAX_GRID} 名")
                                } else {
                                    String::new()
                                }
                            )),
                    )
                    .child(div().w(px(260.0)).child(self.sup_search_input.clone())),
            )
            .child(rar_row)
            .child(cls_row)
            .child(grid);

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(strategy_card)
            .child(picker_card)
    }

    fn render_config_account(&self, cx: &mut Context<Self>) -> Div {
        let acct = self.story_progress.active_account().to_string();
        let mut all_accounts: BTreeSet<String> = self.roster_cache.accounts.keys().cloned().collect();
        all_accounts.insert(acct.clone());

        let mut acct_row = div().flex().flex_wrap().gap(px(6.0));
        for (idx, name) in all_accounts.into_iter().enumerate() {
            let active = name == acct;
            let name_click = name.clone();
            acct_row = acct_row.child(
                secondary_button(name, active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "cfg-acct-{idx}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.story_progress.set_active_account(name_click.clone());
                        cx.notify();
                    })),
            );
        }

        let servants = self.roster_cache.account_servants(&acct);
        let dex = self.roster_cache.dex_servants(&acct);
        let mcs = self.roster_cache.owned_mystic_codes(&acct);
        let eq_mc = self.roster_cache.equipped_mystic_code(&acct);

        let mut svt_list = div().flex().flex_col().gap(px(5.0));
        if servants.is_empty() {
            svt_list = svt_list.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("尚未缓存该账号的从者练度。运行战斗或从者箱扫描后会自动写入 config/roster.json。"),
            );
        } else {
            for prof in servants.iter().take(30) {
                let name = self.servant_display_name(prof.servant_id);
                let lv = prof.level.map_or("-".into(), |v| format!("Lv.{v}"));
                let atk = prof.atk.map_or("-".into(), |v| format!("ATK {v}"));
                let np = prof.np_level.map_or("-".into(), |v| format!("NP{v}"));
                let sk = prof
                    .skills
                    .map_or("-".into(), |s| format!("{}/{}/{}", s[0], s[1], s[2]));
                let ce = prof.ce_name.as_deref().unwrap_or("—");
                svt_list = svt_list.child(
                    div()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(border_subtle())
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_primary())
                                .child(name),
                        )
                        .child(
                            div()
                                .text_color(text_secondary())
                                .child(format!("{lv} · {atk} · {np} · 技能 {sk} · 礼装 {ce}")),
                        ),
                );
            }
        }

        let pinned_mc = self.settings.preferred_mystic_code_id;
        let mut mc_row = div().flex().flex_wrap().gap(px(6.0));
        if mcs.is_empty() {
            mc_row = mc_row.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("暂无御主礼装缓存"),
            );
        } else {
            let auto_selected = pinned_mc.is_none();
            let auto_label = if self.settings.auto_switch_mystic_code {
                if auto_selected { "✓ 自动选择最优" } else { "自动选择最优" }
            } else if auto_selected {
                "✓ 保持游戏当前"
            } else {
                "保持游戏当前"
            };
            mc_row = mc_row.child(
                secondary_button(auto_label, auto_selected)
                    .id("cfg-mc-auto")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.settings.preferred_mystic_code_id = None;
                        this.save_settings();
                        cx.notify();
                    })),
            );
            for mc in mcs {
                let is_eq = eq_mc.is_some_and(|(id, _)| id == mc.id);
                let is_pinned = pinned_mc == Some(mc.id);
                let mc_id = mc.id;
                mc_row = mc_row.child(
                    secondary_button(
                        format!(
                            "{}{} Lv.{}{}",
                            if is_pinned { "✓ " } else { "" },
                            mc.name,
                            mc.level,
                            if is_eq { " ★" } else { "" }
                        ),
                        is_pinned,
                    )
                    .id(ElementId::Name(SharedString::from(format!(
                        "cfg-mc-{mc_id}"
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        if this.settings.preferred_mystic_code_id == Some(mc_id) {
                            this.settings.preferred_mystic_code_id = None;
                        } else {
                            this.settings.preferred_mystic_code_id = Some(mc_id);
                        }
                        this.save_settings();
                        cx.notify();
                    })),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                comic_card()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child("账号切换与进度"),
                    )
                    .child(acct_row)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().flex_1().child(self.account_switch_input.clone()))
                            .child({
                                let switching = self.run_kind == RunKind::AccountSwitch
                                    && self.is_running();
                                secondary_button(
                                    if switching {
                                        "■ 停止切换"
                                    } else {
                                        "⇄ 游戏内切换账号"
                                    },
                                    switching,
                                )
                                .id("cfg-acct-switch-game")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    if this.run_kind == RunKind::AccountSwitch && this.is_running() {
                                        this.stop_active_worker();
                                    } else {
                                        this.start_account_switch(cx);
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .child("仅切换 Bilibili 登录记录中已缓存的历史账号；严禁触碰账号注销/清除缓存/密码或验证码，成功进入终端后才同步本地账号。"),
                    )
                    .child(div().text_xs().text_color(text_secondary()).child(format!(
                        "主线进度: {} | 已缓存从者: {} 名 | 图鉴已召唤: {} 名",
                        self.story_progress.summary_label(),
                        servants.len(),
                        dex.len()
                    ))),
            )
            .child(
                comic_card()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(ink_outline())
                                    .child(format!("御主魔术礼装 ({} 套)", mcs.len())),
                            )
                            .child({
                                let scanning_mc = self.run_kind == RunKind::MysticCodeScan
                                    && self.is_running();
                                secondary_button(
                                    if scanning_mc {
                                        "■ 停止扫描礼装"
                                    } else {
                                        "↻ 扫描御主礼装"
                                    },
                                    scanning_mc,
                                )
                                .id("cfg-scan-mc")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    if this.run_kind == RunKind::MysticCodeScan && this.is_running() {
                                        this.stop_active_worker();
                                    } else {
                                        this.start_mystic_code_scan(cx);
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(text_muted())
                            .child("在「队伍确认」或「御主装备」界面点击「扫描御主礼装」，将自动遍历并保存全部礼装及等级到 config/roster.json。"),
                    )
                    .child(mc_row),
            )
            .child(
                comic_card()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!("已缓存从者箱 (前 30 / 共 {} 名)", servants.len())),
                    )
                    .child(svt_list),
            )
    }

    fn render_config_engine(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let (outer, body) = comic_banded_card(
            "设备与自动化引擎",
            bg_accent_tint(),
            accent_blue(),
            Some(badge("config/ui_settings.json", bg_surface(), accent_blue())),
        );
        outer.child(
            body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_secondary())
                            .child("ADB 序列号:"),
                    )
                    .child(div().w(px(220.0)).child(self.serial_input.clone()))
                    .child(
                        secondary_button("应用并重连", false)
                            .id("eng-reconnect")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.save_settings();
                                this.start_idle_preview(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        secondary_button(
                            if s.use_scrcpy {
                                "✓ Scrcpy 零拷贝视频流"
                            } else {
                                "○ Scrcpy 视频流 (当前 ADB)"
                            },
                            s.use_scrcpy,
                        )
                        .id("eng-scrcpy")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.use_scrcpy = !this.settings.use_scrcpy;
                            this.save_settings();
                            this.start_idle_preview(cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.use_hybrid_scrcpy {
                                "✓ 混合按需编码 (蓝栈省电)"
                            } else {
                                "○ 原版连续编码 (兼容模式)"
                            },
                            s.use_hybrid_scrcpy,
                        )
                        .id("eng-scrcpy-hybrid")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.use_hybrid_scrcpy = !this.settings.use_hybrid_scrcpy;
                            this.save_settings();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.dry_run {
                                "✓ Dry-Run 只读模式"
                            } else {
                                "○ Dry-Run 只读模式"
                            },
                            s.dry_run,
                        )
                        .id("eng-dry")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.dry_run = !this.settings.dry_run;
                            this.save_settings();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.auto_master_skill {
                                "✓ 自动御主技能"
                            } else {
                                "○ 自动御主技能"
                            },
                            s.auto_master_skill,
                        )
                        .id("eng-ms")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.auto_master_skill = !this.settings.auto_master_skill;
                            this.save_settings();
                            cx.notify();
                        })),
                    )
                    .child(
                        secondary_button(
                            if s.auto_switch_mystic_code {
                                "✓ 自动切换御主礼装"
                            } else {
                                "○ 自动切换御主礼装"
                            },
                            s.auto_switch_mystic_code,
                        )
                        .id("eng-mc")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.settings.auto_switch_mystic_code =
                                !this.settings.auto_switch_mystic_code;
                            this.save_settings();
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("Tick 间隔: {}ms", s.interval_ms)),
                            )
                            .child(
                                secondary_button("-50", false)
                                    .id("eng-int-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.interval_ms =
                                            this.settings.interval_ms.saturating_sub(50).max(150);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+50", false)
                                    .id("eng-int-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.interval_ms =
                                            (this.settings.interval_ms + 50).min(2000);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("最大回合: {}", s.max_turns)),
                            )
                            .child(
                                secondary_button("-5", false)
                                    .id("eng-turn-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.max_turns =
                                            this.settings.max_turns.saturating_sub(5).max(5);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+5", false)
                                    .id("eng-turn-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.max_turns =
                                            (this.settings.max_turns + 5).min(100);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!("未知容忍: {}", s.unknown_limit)),
                            )
                            .child(
                                secondary_button("-5", false)
                                    .id("eng-unk-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.unknown_limit =
                                            this.settings.unknown_limit.saturating_sub(5).max(10);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+5", false)
                                    .id("eng-unk-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.settings.unknown_limit =
                                            (this.settings.unknown_limit + 5).min(120);
                                        this.save_settings();
                                        cx.notify();
                                    })),
                            ),
                    ),
            ),
        )
    }

}
