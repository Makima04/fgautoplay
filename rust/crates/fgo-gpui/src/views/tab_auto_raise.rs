//! Auto-Raise tab view.

use crate::*;

impl FgoGpuiApp {
    // ── Tab 3: Auto-Raise (自动养成) ──────────────────────────────────────────

    pub(crate) fn render_auto_raise(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = &self.auto_raise_cfg;
        let live = &self.auto_raise_live;
        let acct = self.story_progress.active_account();
        let dex_vec = self.roster_cache.dex_servants(acct);
        let has_dex = !dex_vec.is_empty();
        let dex_set: HashSet<i32> = dex_vec.iter().copied().collect();

        let mut skill_steppers = div().flex().flex_wrap().items_center().gap(px(10.0));
        for sk_idx in 0..3 {
            let val = cfg.target_skills[sk_idx];
            skill_steppers = skill_steppers.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text_secondary())
                            .child(format!("技能{}: Lv.{val}", sk_idx + 1)),
                    )
                    .child(
                        secondary_button("-", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "ar-sk-dec-{sk_idx}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.auto_raise_cfg.target_skills[sk_idx] =
                                    this.auto_raise_cfg.target_skills[sk_idx]
                                        .saturating_sub(1)
                                        .max(1);
                                this.save_auto_raise();
                                cx.notify();
                            })),
                    )
                    .child(
                        secondary_button("+", false)
                            .id(ElementId::Name(SharedString::from(format!(
                                "ar-sk-inc-{sk_idx}"
                            ))))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.auto_raise_cfg.target_skills[sk_idx] =
                                    (this.auto_raise_cfg.target_skills[sk_idx] + 1).min(9);
                                this.save_auto_raise();
                                cx.notify();
                            })),
                    ),
            );
        }
        skill_steppers = skill_steppers.child(
            secondary_button("一键 9/9/9", false)
                .id("ar-sk-999")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.auto_raise_cfg.target_skills = [9, 9, 9];
                    this.save_auto_raise();
                    cx.notify();
                })),
        );

        let (ctrl_outer, ctrl_body) = comic_banded_card(
            "自动养成参数",
            amber_bg(),
            ink_outline(),
            Some(badge(
                format!("强化库 {} 名 · {}", self.enhance_db.len(), cfg.mode_label()),
                bg_surface(),
                accent_blue(),
            )),
        );
        let controls = ctrl_outer.child(
            ctrl_body
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            secondary_button(
                                if cfg.raise_level {
                                    "✓ 自动升级/再临"
                                } else {
                                    "○ 自动升级/再临"
                                },
                                cfg.raise_level,
                            )
                            .id("ar-toggle-lv")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.raise_level = !this.auto_raise_cfg.raise_level;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        )
                        .child(
                            secondary_button(
                                if cfg.raise_skills {
                                    "✓ 自动升技能"
                                } else {
                                    "○ 自动升技能"
                                },
                                cfg.raise_skills,
                            )
                            .id("ar-toggle-sk")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.raise_skills =
                                    !this.auto_raise_cfg.raise_skills;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        )
                        .child(
                            secondary_button(
                                if cfg.auto_buy_pure_prism {
                                    "✓ 缺素材自动白方块补货"
                                } else {
                                    "○ 自动白方块补货"
                                },
                                cfg.auto_buy_pure_prism,
                            )
                            .id("ar-toggle-prism")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.auto_buy_pure_prism =
                                    !this.auto_raise_cfg.auto_buy_pure_prism;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        )
                        .child(
                            secondary_button(
                                if cfg.continue_on_servant_blocked {
                                    "✓ 卡素材继续下一位"
                                } else {
                                    "○ 卡素材即停机"
                                },
                                cfg.continue_on_servant_blocked,
                            )
                            .id("ar-toggle-cont")
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.auto_raise_cfg.continue_on_servant_blocked =
                                    !this.auto_raise_cfg.continue_on_servant_blocked;
                                this.save_auto_raise();
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_secondary())
                                .child(format!("目标等级: Lv.{}", cfg.target_level)),
                        )
                        .child(
                            secondary_button("-10", false)
                                .id("ar-lv-dec10")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level = this
                                        .auto_raise_cfg
                                        .target_level
                                        .saturating_sub(10)
                                        .max(1);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("-1", false)
                                .id("ar-lv-dec1")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level = this
                                        .auto_raise_cfg
                                        .target_level
                                        .saturating_sub(1)
                                        .max(1);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+1", false)
                                .id("ar-lv-inc1")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level =
                                        (this.auto_raise_cfg.target_level + 1).min(90);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+10", false)
                                .id("ar-lv-inc10")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.target_level =
                                        (this.auto_raise_cfg.target_level + 10).min(90);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .pl(px(10.0))
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(text_secondary())
                                .child(format!("白方块上限: {}", cfg.max_pure_prisms)),
                        )
                        .child(
                            secondary_button("-20", false)
                                .id("ar-prism-dec")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.max_pure_prisms =
                                        this.auto_raise_cfg.max_pure_prisms.saturating_sub(20);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+20", false)
                                .id("ar-prism-inc")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.max_pure_prisms =
                                        this.auto_raise_cfg.max_pure_prisms.saturating_add(20);
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        ),
                )
                .child(skill_steppers)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_muted())
                                .child("安全约束：绝不自动喂圣杯 (≤90) / 绝不自动吃传承结晶 (技能≤9)"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .child(
                                    if self.run_kind == RunKind::AutoRaise && self.is_running() {
                                        primary_button("■ 停止自动养成", accent_red(), rgb(0xFFFFFF))
                                            .id("ar-launch")
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.stop_active_worker();
                                                cx.notify();
                                            }))
                                    } else {
                                        primary_button("✦ 启动自动养成", ahoge_gold(), ink_outline())
                                            .id("ar-launch")
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.start_auto_raise(cx);
                                                cx.notify();
                                            }))
                                    },
                                ),
                        ),
                ),
        );

        // Queue management card (with servant portraits + reorder)
        let mut queue_rows = div().flex().flex_wrap().gap(px(8.0));
        if cfg.queue.is_empty() {
            queue_rows = queue_rows.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("队列为空：点击下方从者头像即可加入队列；留空启动则会直接养成游戏内当前已选中的从者。"),
            );
        } else {
            let q_len = cfg.queue.len();
            for (idx, item) in cfg.queue.iter().enumerate() {
                let rec = self.enhance_db.get(item.servant_id);
                let name = rec
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| format!("#{}", item.servant_id));
                let sub = rec
                    .map(|r| format!("{} · {}", r.class_cn, rarity_stars(r.rarity)))
                    .unwrap_or_else(|| format!("ID {}", item.servant_id));
                let lv = cfg.effective_target_level_for(Some(item), rec);
                let sk = cfg.effective_target_skills_for(Some(item));
                let icon_path = servant_icon_path(&self.root, item.servant_id);

                queue_rows = queue_rows.child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(amber_bg())
                        .border_2()
                        .border_color(ink_outline())
                        .shadow(comic_shadow(2.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(36.0))
                                .h(px(36.0))
                                .rounded(px(7.0))
                                .bg(bg_surface())
                                .border_1()
                                .border_color(ink_outline())
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when_some(icon_path, |d, p| d.child(img(p).size_full()))
                                .when(servant_icon_path(&self.root, item.servant_id).is_none(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .child(format!("#{}", idx + 1)),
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
                                        .text_xs()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(ink_outline())
                                        .child(format!("{}. {name}", idx + 1)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(text_secondary())
                                        .child(format!(
                                            "{sub} · Lv.{lv} / {}-{}-{}",
                                            sk[0], sk[1], sk[2]
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .when(idx > 0, |d| {
                                    d.child(
                                        secondary_button("←", false)
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "ar-q-up-{idx}"
                                            ))))
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                if idx > 0 && idx < this.auto_raise_cfg.queue.len() {
                                                    this.auto_raise_cfg.queue.swap(idx - 1, idx);
                                                    this.save_auto_raise();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .when(idx + 1 < q_len, |d| {
                                    d.child(
                                        secondary_button("→", false)
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "ar-q-dn-{idx}"
                                            ))))
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                if idx + 1 < this.auto_raise_cfg.queue.len() {
                                                    this.auto_raise_cfg.queue.swap(idx, idx + 1);
                                                    this.save_auto_raise();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                })
                                .child(
                                    secondary_button("×", false)
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "ar-q-rm-{idx}"
                                        ))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            if idx < this.auto_raise_cfg.queue.len() {
                                                this.auto_raise_cfg.queue.remove(idx);
                                                this.save_auto_raise();
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                );
            }
        }
        let queue_card = comic_card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!("养成队列 ({} 名)", cfg.queue.len())),
                    )
                    .when(!cfg.queue.is_empty(), |d| {
                        d.child(
                            secondary_button("清空队列", false)
                                .id("ar-q-clear")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.auto_raise_cfg.queue.clear();
                                    this.save_auto_raise();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(queue_rows);

        // Material requirements ledger (aggregated across queue, respecting raise_level / raise_skills)
        let mat_targets: Vec<(i32, u8, [u8; 3])> = cfg
            .queue
            .iter()
            .map(|t| {
                let rec = self.enhance_db.get(t.servant_id);
                (
                    t.servant_id,
                    cfg.effective_target_level_for(Some(t), rec),
                    cfg.effective_target_skills_for(Some(t)),
                )
            })
            .collect();
        let (total_qp, mat_rows) = self.enhance_db.preview_queue_requirements_scoped(
            &mat_targets,
            cfg.raise_level,
            cfg.raise_skills,
        );
        let total_prisms: u64 = mat_rows
            .iter()
            .filter(|m| m.pure_prism_buyable)
            .map(|m| (m.total_amount as u64) * (m.unit_pure_prisms as u64))
            .sum();

        let (mat_outer, mut mat_body) = comic_banded_card(
            "所需材料总览",
            bg_accent_tint(),
            accent_blue(),
            Some(badge(
                format!(
                    "QP {} · {} 种 · 白方块约 {}",
                    format_qp_cn(total_qp),
                    mat_rows.len(),
                    format_with_commas(total_prisms)
                ),
                bg_surface(),
                accent_blue(),
            )),
        );
        if mat_rows.is_empty() {
            mat_body = mat_body.child(
                div()
                    .text_xs()
                    .text_color(text_muted())
                    .child("在左侧从者图鉴中勾选至少 1 名从者后，此处将实时汇总灵基再临与技能强化所需的全部素材、QP 与白方块估算。"),
            );
        } else {
            let mut mat_grid = div().flex().flex_wrap().gap(px(6.0));
            for m in &mat_rows {
                let m_icon = material_icon_path(&self.root, m.id);
                let has_icon = m_icon.is_some();
                mat_grid = mat_grid.child(
                    div()
                        .w(px(174.0))
                        .p(px(6.0))
                        .rounded(px(8.0))
                        .bg(bg_elevated())
                        .border_1()
                        .border_color(if m.pure_prism_buyable {
                            border_subtle()
                        } else {
                            accent_red()
                        })
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(6.0))
                                .bg(bg_surface())
                                .border_1()
                                .border_color(border_subtle())
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when_some(m_icon, |d, p| d.child(img(p).size_full()))
                                .when(!has_icon, |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(text_muted())
                                            .child("◆"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(text_primary())
                                                .truncate()
                                                .child(m.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::EXTRA_BOLD)
                                                .text_color(ink_outline())
                                                .child(format!("×{}", m.total_amount)),
                                        ),
                                )
                                .child(if m.pure_prism_buyable {
                                    div()
                                        .text_xs()
                                        .text_color(accent_green())
                                        .child(format!(
                                            "白方块 {}/个 (共 {})",
                                            m.unit_pure_prisms,
                                            m.total_amount * m.unit_pure_prisms
                                        ))
                                } else {
                                    div()
                                        .text_xs()
                                        .text_color(accent_red())
                                        .child("不可白方块兑换")
                                }),
                        ),
                );
            }
            mat_body = mat_body.child(mat_grid);
        }
        let materials_card = mat_outer.child(mat_body);

        // Servant Dex Picker (Rarity + Class Icons + Search + Portrait Grid)
        let mut rarity_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        if has_dex {
            rarity_row = rarity_row.child(
                secondary_button(
                    if self.ar_only_dex {
                        format!("✓ 仅图鉴已召唤 ({})", dex_set.len())
                    } else {
                        format!("○ 仅图鉴已召唤 ({})", dex_set.len())
                    },
                    self.ar_only_dex,
                )
                .id("ar-only-dex")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ar_only_dex = !this.ar_only_dex;
                    cx.notify();
                })),
            );
        }
        let scanning_dex = self.run_kind == RunKind::DexScan && self.is_running();
        rarity_row = rarity_row.child(
            secondary_button(
                if scanning_dex {
                    "■ 停止扫描图鉴"
                } else {
                    "↻ 扫描账户图鉴"
                },
                scanning_dex,
            )
            .id("ar-scan-dex")
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                if this.run_kind == RunKind::DexScan && this.is_running() {
                    this.stop_active_worker();
                } else {
                    this.start_dex_scan(cx);
                }
                cx.notify();
            })),
        );
        for &rf in RarityFilter::ALL {
            let active = self.ar_rarity == rf;
            rarity_row = rarity_row.child(
                secondary_button(rf.label(), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "ar-rar-{}",
                        rf.label()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.ar_rarity = rf;
                        cx.notify();
                    })),
            );
        }

        let mut class_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &cf in ClassFilter::ALL {
            let active = self.ar_class == cf;
            let c_icon = class_icon_path(&self.root, cf.icon_stem());
            class_row = class_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ar-cls-{}",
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
                        this.ar_class = cf;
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

        let matched: Vec<_> = self
            .enhance_db
            .all()
            .iter()
            .filter(|rec| {
                matches_servant_filters(
                    rec,
                    self.ar_only_dex,
                    has_dex,
                    &dex_set,
                    self.ar_rarity,
                    self.ar_class,
                    &self.ar_search_query,
                )
            })
            .collect();
        let total_matched = matched.len();
        const MAX_GRID: usize = 96;

        let mut picker_grid = div().flex().flex_wrap().gap(px(8.0));
        for rec in matched.into_iter().take(MAX_GRID) {
            let sid = rec.id;
            let q_pos = cfg.queue.iter().position(|t| t.servant_id == sid);
            let selected = q_pos.is_some();
            let icon_p = servant_icon_path(&self.root, sid);
            let has_ic = icon_p.is_some();

            picker_grid = picker_grid.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("ar-svt-{sid}"))))
                    .w(px(94.0))
                    .p(px(6.0))
                    .rounded(px(9.0))
                    .bg(if selected { amber_bg() } else { bg_elevated() })
                    .border_2()
                    .border_color(if selected {
                        ink_outline()
                    } else {
                        border_subtle()
                    })
                    .when(selected, |d| d.shadow(comic_shadow(2.0)))
                    .hover(|s| s.bg(if selected { amber_bg() } else { bg_hover() }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.toggle_auto_raise_servant(sid);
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
                            .border_color(if selected {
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
                            .font_weight(if selected {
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
                            .child(if let Some(pos) = q_pos {
                                div()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(accent_green())
                                    .child(format!("✓#{}", pos + 1))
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
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .child(format!(
                                "选择养成从者 (匹配 {total_matched} 名{})",
                                if total_matched > MAX_GRID {
                                    format!("，前 {MAX_GRID} 名")
                                } else {
                                    String::new()
                                }
                            )),
                    )
                    .child(div().w(px(240.0)).child(self.ar_search_input.clone())),
            )
            .child(rarity_row.flex_shrink_0())
            .child(class_row.flex_shrink_0())
            .child(
                div()
                    .id("ar-picker-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(picker_grid),
            );

        let mut status_card = comic_card()
            .flex_shrink_0()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .text_color(ink_outline())
                    .child("实时养成进度"),
            )
            .child(div().text_xs().text_color(text_primary()).child(format!(
                "阶段: {} | 从者: {} | Lv.{} | 技能 {}-{}-{} | 已消耗白方块: {}",
                live.stage.label(),
                if live.active_servant_label.is_empty() {
                    "未开始"
                } else {
                    &live.active_servant_label
                },
                live.current_level,
                live.current_skills[0],
                live.current_skills[1],
                live.current_skills[2],
                live.pure_prisms_spent
            )))
            .when(!live.last_detail.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child(live.last_detail.clone()),
                )
            });

        if !live.reports.is_empty() {
            let mut rep_col = div().flex().flex_col().gap(px(3.0));
            for r in &live.reports {
                rep_col = rep_col.child(div().text_xs().text_color(accent_green()).child(r.clone()));
            }
            status_card = status_card.child(rep_col);
        }

        let left_col = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(queue_card.flex_shrink_0())
            .child(picker_card);

        let right_col = div()
            .id("ar-right-scroll")
            .w(px(404.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(controls.flex_shrink_0())
            .child(materials_card.flex_shrink_0())
            .child(status_card);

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

}
