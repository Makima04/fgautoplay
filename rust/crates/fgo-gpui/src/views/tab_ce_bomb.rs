//! CE Bomb tab view.

use crate::*;

impl FgoGpuiApp {
    // ── Tab 3.5: CE Bomb (礼装搓丸子) ─────────────────────────────────────────

    pub(crate) fn render_ce_bomb(&self, cx: &mut Context<Self>) -> AnyElement {
        let cfg = &self.ce_bomb_cfg;
        let live = &self.ce_bomb_live;
        let running_bomb = self.run_kind == RunKind::CeBomb && self.is_running();
        let two_stage = cfg.base_mode.is_two_stage();

        let (guide_outer, guide_body) = comic_banded_card(
            "二阶省 QP 搓丸子流程说明",
            bg_accent_tint(),
            accent_blue(),
            Some(badge("低等级批量强化", bg_surface(), accent_blue())),
        );
        let guide_card = guide_outer.child(
            guide_body
                .child(
                    div()
                        .text_xs()
                        .text_color(text_primary())
                        .child("• 省 QP 模式先用 1★ 基底，再用 2★。普通素材按已勾选的 3★ → 2★ → 1★ 顺序使用。每张基底只喂一轮，未满级的保留。"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_primary())
                        .child("• 阶段 2（合成大丸子）：在素材页逐张选择 10/10 或 15/15 的小丸子，每轮最多 20 颗，保留满破礼装作为大丸子基底。"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child("• 启动前请关闭游戏内「自动配置」并清空预选素材。已有的 1★ 或 2★ 满级小丸子也可能被使用，请先锁定要保留的礼装。"),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent_green())
                        .child("推荐素材须确认 4★ 和 5★ 均已关闭。素材状态无法核验时会停止。"),
                ),
        );

        let target_label = if cfg.max_bombs == 0 {
            "无限".to_string()
        } else {
            format!("{} 颗", cfg.max_bombs)
        };
        let status_card = comic_card()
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
                            .child("实时搓丸子进度"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(badge(
                                live.phase.label(),
                                if running_bomb {
                                    bg_accent_tint()
                                } else {
                                    bg_elevated()
                                },
                                if running_bomb {
                                    accent_blue()
                                } else {
                                    text_secondary()
                                },
                            ))
                            .child(badge(
                                live.stage.label(),
                                if running_bomb {
                                    amber_bg()
                                } else {
                                    bg_elevated()
                                },
                                if running_bomb {
                                    accent_amber()
                                } else {
                                    text_secondary()
                                },
                            )),
                    ),
            )
            .child(
                div().text_xs().text_color(text_primary()).child(format!(
                    "大丸子 {}/{} · 当前基底 Lv.{}/{} · 本批小丸子 {}/{} · 本次制成 {} 颗 · 已喂入 {} 颗 · 未满保留 {} 张 · 强化 {} 轮",
                    live.bombs_completed,
                    target_label,
                    live.current_level,
                    live.current_cap,
                    live.mini_bombs_batch,
                    live.mini_bombs_per_merge,
                    live.mini_bombs_total,
                    live.minis_used,
                    live.incomplete_minis,
                    live.rounds_done
                )),
            )
            .when(!live.last_detail.is_empty(), |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(text_secondary())
                        .child(live.last_detail.clone()),
                )
            });

        let mut base_row = div().flex().flex_wrap().gap(px(8.0));
        for &mode in CeBombBaseMode::ALL {
            let active = cfg.base_mode == mode;
            base_row = base_row.child(
                secondary_button(mode.label(), active)
                    .id(ElementId::Name(SharedString::from(format!(
                        "ceb-base-{}",
                        mode.short_label()
                    ))))
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.ce_bomb_cfg.base_mode = mode;
                        this.save_ce_bomb();
                        cx.notify();
                    })),
            );
        }

        let fodder_row = div()
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                secondary_button(
                    if cfg.use_star1_fodder {
                        "✓ 1★ 礼装"
                    } else {
                        "○ 1★ 礼装"
                    },
                    cfg.use_star1_fodder,
                )
                .id("ceb-fod-1")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_star1_fodder = !this.ce_bomb_cfg.use_star1_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    if cfg.use_star2_fodder {
                        "✓ 2★ 礼装"
                    } else {
                        "○ 2★ 礼装"
                    },
                    cfg.use_star2_fodder,
                )
                .id("ceb-fod-2")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_star2_fodder = !this.ce_bomb_cfg.use_star2_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    if cfg.use_star3_fodder {
                        "✓ 3★ 礼装"
                    } else {
                        "○ 3★ 礼装"
                    },
                    cfg.use_star3_fodder,
                )
                .id("ceb-fod-3")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_star3_fodder = !this.ce_bomb_cfg.use_star3_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            )
            .child(
                secondary_button(
                    if cfg.use_exp_fodder {
                        "✓ 经验礼装"
                    } else {
                        "○ 经验礼装"
                    },
                    cfg.use_exp_fodder,
                )
                .id("ceb-fod-exp")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.ce_bomb_cfg.use_exp_fodder = !this.ce_bomb_cfg.use_exp_fodder;
                    this.save_ce_bomb();
                    cx.notify();
                })),
            );

        let (ctrl_outer, ctrl_body) = comic_banded_card(
            "搓丸子参数配置",
            amber_bg(),
            ink_outline(),
            Some(badge("config/ce_bomb.json", bg_surface(), text_secondary())),
        );
        let ctrl_card = ctrl_outer.child(
            ctrl_body
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_secondary())
                        .child("搓丸子模式（默认二阶省 QP：先批量搓小丸子再合 Lv.50 大丸子）："),
                )
                .child(base_row)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(text_secondary())
                        .child("狗粮范围（与游戏内「推荐素材选择」配合，绝不吞 4★/5★）："),
                )
                .child(fodder_row)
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
                                .child(if cfg.max_bombs == 0 {
                                    "目标大丸子数: 无限 (搓到狗粮/QP耗尽)".to_string()
                                } else {
                                    format!(
                                        "目标大丸子数: {} 颗 (满级 Lv.{})",
                                        cfg.max_bombs,
                                        cfg.base_mode.big_bomb_cap()
                                    )
                                }),
                        )
                        .child(
                            secondary_button("无限", cfg.max_bombs == 0)
                                .id("ceb-max-inf")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs = 0;
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("-1", false)
                                .id("ceb-max-dec")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs =
                                        this.ce_bomb_cfg.max_bombs.saturating_sub(1);
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+1", false)
                                .id("ceb-max-inc")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs =
                                        this.ce_bomb_cfg.max_bombs.saturating_add(1).min(50);
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        )
                        .child(
                            secondary_button("+5", false)
                                .id("ceb-max-inc5")
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.ce_bomb_cfg.max_bombs =
                                        this.ce_bomb_cfg.max_bombs.saturating_add(5).min(50);
                                    this.save_ce_bomb();
                                    cx.notify();
                                })),
                        ),
                )
                .when(two_stage, |d| {
                    d.child(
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
                                    .child(format!(
                                        "每批小丸子数: {} 颗 (凑满后自动喂给大丸子)",
                                        cfg.mini_bombs_per_merge
                                    )),
                            )
                            .child(
                                secondary_button("-5", false)
                                    .id("ceb-mini-dec")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.ce_bomb_cfg.mini_bombs_per_merge = this
                                            .ce_bomb_cfg
                                            .mini_bombs_per_merge
                                            .saturating_sub(5)
                                            .max(5);
                                        this.save_ce_bomb();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("+5", false)
                                    .id("ceb-mini-inc")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.ce_bomb_cfg.mini_bombs_per_merge =
                                            (this.ce_bomb_cfg.mini_bombs_per_merge + 5).min(40);
                                        this.save_ce_bomb();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                secondary_button("默认 20", cfg.mini_bombs_per_merge == 20)
                                    .id("ceb-mini-20")
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.ce_bomb_cfg.mini_bombs_per_merge = 20;
                                        this.save_ce_bomb();
                                        cx.notify();
                                    })),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_muted())
                                .child("提示：脚本会自动筛选未满破 Lv.1 小丸子与满破未满级大丸子；仓库狗粮或 QP 不足时会自动安全停机。"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .child(if running_bomb {
                                    primary_button("■ 停止搓丸子", accent_red(), rgb(0xFFFFFF))
                                        .id("ceb-launch")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.stop_active_worker();
                                            cx.notify();
                                        }))
                                } else {
                                    primary_button("❖ 启动自动搓丸子", ahoge_gold(), ink_outline())
                                        .id("ceb-launch")
                                        .on_click(cx.listener(|this, _ev, _window, cx| {
                                            this.start_ce_bomb(cx);
                                            cx.notify();
                                        }))
                                }),
                        ),
                ),
        );

        div()
            .id("tab-ce-bomb")
            .flex_1()
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(ctrl_card.flex_shrink_0())
            .child(status_card.flex_shrink_0())
            .child(guide_card.flex_shrink_0())
            .into_any_element()
    }

}
