//! Manual recording and offline battle replay tab views.

use super::*;

impl FgoGpuiApp {
    // ── Tab 4: Replay (战斗复盘) ──────────────────────────────────────────────

    pub(super) fn render_replay(&self, cx: &mut Context<Self>) -> AnyElement {
        let recording = self.is_recording();

        let top_bar = comic_card().child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().child(self.rec_quest_hint_input.clone()))
                .child(
                    secondary_button(
                        if self.rec_run_mcts {
                            "✓ MCTS 深度对照"
                        } else {
                            "○ MCTS 深度对照"
                        },
                        self.rec_run_mcts,
                    )
                    .id("rec-toggle-mcts")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.rec_run_mcts = !this.rec_run_mcts;
                        cx.notify();
                    })),
                )
                .child(if recording {
                    primary_button("■ 停止录制", accent_red(), rgb(0xFFFFFF))
                        .id("rec-stop-btn")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.stop_active_worker();
                            cx.notify();
                        }))
                } else {
                    primary_button("● 开始手打录制", ahoge_gold(), ink_outline())
                        .id("rec-start-btn")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.start_manual_recording(cx);
                            cx.notify();
                        }))
                })
                .child(
                    secondary_button("刷新", false)
                        .id("rec-refresh")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.refresh_recordings();
                            cx.notify();
                        })),
                )
                .child(
                    secondary_button("录制目录", false)
                        .id("rec-open-root")
                        .on_click(cx.listener(|this, _ev, _window, _cx| {
                            open_in_finder(&recordings_root(&this.root));
                        })),
                ),
        );

        // Left pane: compact session list (`244px`)
        let mut left_list = div()
            .id("replay-left-list")
            .w(px(244.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0));

        if self.recordings.is_empty() {
            left_list = left_list.child(
                comic_card().flex_shrink_0().child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child("artifacts/recordings/ 暂无录制对局。点击上方「开始手打录制」即可记录你的操作与 AI 影子对比。"),
                ),
            );
        } else {
            for (idx, sess) in self.recordings.iter().take(40).enumerate() {
                let is_sel = self.selected_recording_dir.as_ref() == Some(&sess.dir);
                let dir_sel = sess.dir.clone();
                let dir_del = sess.dir.clone();
                let clear_badge = if !sess.analyzed {
                    badge("未解析", bg_elevated(), text_muted())
                } else {
                    match sess.cleared {
                        Some(true) => badge("通关", green_bg(), accent_green()),
                        Some(false) => badge("未通关", red_bg(), accent_red()),
                        None => badge("已解析", bg_accent_tint(), accent_blue()),
                    }
                };

                left_list = left_list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "rec-item-{idx}"
                        ))))
                        .flex_shrink_0()
                        .p(px(9.0))
                        .rounded(px(10.0))
                        .bg(if is_sel { amber_bg() } else { bg_surface() })
                        .border_2()
                        .border_color(if is_sel {
                            ink_outline()
                        } else {
                            border_subtle()
                        })
                        .when(is_sel, |d| d.shadow(comic_shadow(2.0)))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.select_recording(dir_sel.clone());
                            cx.notify();
                        }))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::EXTRA_BOLD)
                                        .text_color(text_primary())
                                        .truncate()
                                        .child(if sess.quest_hint.is_empty() {
                                            sess.session_id.clone()
                                        } else {
                                            sess.quest_hint.clone()
                                        }),
                                )
                                .child(clear_badge),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(badge(
                                            sess.source.badge_label().unwrap_or("本地录制"),
                                            bg_accent_tint(),
                                            accent_blue(),
                                        ))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(text_muted())
                                                .child(format!(
                                                    "{}T · {}分歧",
                                                    sess.total_turns, sess.diverged_turns
                                                )),
                                        ),
                                )
                                .child(
                                    secondary_button("删", false)
                                        .id(ElementId::Name(SharedString::from(format!(
                                            "rec-del-{idx}"
                                        ))))
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            let _ = delete_recorded_session(&dir_del);
                                            if this.selected_recording_dir.as_ref()
                                                == Some(&dir_del)
                                            {
                                                this.selected_recording_dir = None;
                                                this.selected_session = None;
                                            }
                                            this.refresh_recordings();
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .truncate()
                                .child(format!(
                                    "{} · {}",
                                    format_cst_pretty(sess.started_unix),
                                    sess.frontline
                                )),
                        ),
                );
            }
        }

        // Right pane: session detail inspector
        let right_detail = self.render_replay_detail(cx);

        div()
            .flex_1()
            .size_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .overflow_hidden()
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(left_list)
                    .child(right_detail),
            )
            .into_any_element()
    }

    fn render_replay_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dir) = &self.selected_recording_dir else {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(comic_card().child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child("在左侧选择一场对局以查看画面预览与逐回合人机决策对比。"),
                ))
                .into_any_element();
        };

        let dir_open = dir.clone();
        let header_actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                primary_button(
                    if self.replay_analyzing {
                        "解析中..."
                    } else {
                        "离线复盘分析"
                    },
                    ahoge_gold(),
                    ink_outline(),
                )
                .id("rec-analyze-btn")
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.analyze_selected_recording();
                    cx.notify();
                })),
            )
            .when(self.selected_session.is_some(), |d| {
                d.child(
                    secondary_button("导出 FGA 脚本", false)
                        .id("rec-export-fga")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if let Some(sess) = &this.selected_session {
                                let script = export_session_to_fga(sess);
                                cx.write_to_clipboard(ClipboardItem::new_string(script));
                                this.status_toast = Some("已复制 FGA 脚本到剪贴板".into());
                                cx.notify();
                            }
                        })),
                )
                .child(
                    secondary_button("设为战斗剧本", false)
                        .id("rec-apply-script")
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            if let Some(sess) = &this.selected_session {
                                let script = export_session_to_fga(sess);
                                this.settings.battle_script = script.clone();
                                this.battle_script_input.update(cx, |inp, cx| {
                                    inp.set_value(script, cx);
                                });
                                let auto_sup = sess.inferred_support_servant_name();
                                if let Some(sup) = auto_sup.clone() {
                                    this.settings.farm_support_servant = sup.clone();
                                    this.farm_support_input.update(cx, |inp, cx| {
                                        inp.set_value(sup, cx);
                                    });
                                }
                                this.save_settings();
                                this.status_toast = Some(match auto_sup {
                                    Some(sup) => format!("已设为当前战斗剧本，并自动填入助战: {sup}"),
                                    None => "已设为当前战斗剧本（控制台可直接启动）".into(),
                                });
                                cx.notify();
                            }
                        })),
                )
            })
            .child(
                secondary_button("Finder 打开", false)
                    .id("rec-detail-open")
                    .on_click(cx.listener(move |_this, _ev, _window, _cx| {
                        open_in_finder(&dir_open);
                    })),
            );

        let Some(sess) = &self.selected_session else {
            let raw_kf = load_raw_manifest(dir).ok().and_then(|m| {
                m.keyframes
                    .first()
                    .map(|k| dir.join(&k.frame_file))
                    .filter(|p| p.is_file())
            });
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    comic_card()
                        .flex_shrink_0()
                        .child(
                            div()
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
                                        .child("尚未离线解析 (仅含 raw_manifest.json)"),
                                )
                                .child(header_actions),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(text_secondary())
                                .child("点击右上角「离线复盘分析」重建每回合手牌、技能与 Shadow AI 对比报告。"),
                        )
                        .when_some(raw_kf, |d, frame_path| {
                            d.child(
                                div()
                                    .w(px(560.0))
                                    .h(px(315.0))
                                    .rounded(px(10.0))
                                    .bg(rgb(0x16171E))
                                    .border_2()
                                    .border_color(ink_outline())
                                    .overflow_hidden()
                                    .child(img(frame_path).size_full()),
                            )
                        }),
                )
                .into_any_element();
        };

        // Pinned top summary + action bar
        let summary_card = comic_card()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(ink_outline())
                            .truncate()
                            .child(if sess.manifest.quest_hint.is_empty() {
                                sess.manifest.session_id.clone()
                            } else {
                                sess.manifest.quest_hint.clone()
                            }),
                    )
                    .child(header_actions),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(text_secondary())
                    .child(format!(
                        "前排: {} · 共 {} 回合 · 分歧 {} 回合 · 原始点击 {} 次",
                        sess.frontline_summary(),
                        sess.total_turns,
                        sess.diverged_turns(),
                        sess.manifest.raw_events.len()
                    )),
            );

        // Middle pinned column: exact 16:9 Turn Frame Preview (`460x259`, zero letterboxing)
        let preview_col = if !sess.turns.is_empty() {
            let active_idx = self.selected_turn_idx.min(sess.turns.len() - 1);
            let active_turn = &sess.turns[active_idx];
            let has_skill_frame = active_turn
                .state_before
                .frame_skill
                .as_deref()
                .is_some_and(|rel| dir.join(rel).is_file());
            let has_cmd_frame = active_turn
                .state_before
                .frame_command
                .as_deref()
                .is_some_and(|rel| dir.join(rel).is_file());

            let chosen_rel = match self.replay_frame_kind {
                ReplayFrameKind::Skill => active_turn
                    .state_before
                    .frame_skill
                    .as_deref()
                    .or(active_turn.state_before.frame_command.as_deref()),
                ReplayFrameKind::Command => active_turn
                    .state_before
                    .frame_command
                    .as_deref()
                    .or(active_turn.state_before.frame_skill.as_deref()),
            };
            let preview_abs = chosen_rel.map(|rel| dir.join(rel)).filter(|p| p.is_file());

            let mut turn_pills = div().flex().flex_wrap().items_center().gap(px(4.0));
            for (i, t) in sess.turns.iter().enumerate() {
                let is_cur = i == active_idx;
                let is_div = t.shadow_ai.as_ref().is_some_and(|ai| ai.diverged);
                let lbl = if is_div {
                    format!("T{} !", t.turn_index)
                } else {
                    format!("T{}", t.turn_index)
                };
                turn_pills = turn_pills.child(
                    secondary_button(lbl, is_cur)
                        .id(ElementId::Name(SharedString::from(format!(
                            "rec-turn-pill-{i}"
                        ))))
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.selected_turn_idx = i;
                            cx.notify();
                        })),
                );
            }

            let stage_toggle = div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    secondary_button(
                        if has_skill_frame {
                            "技能画面"
                        } else {
                            "技能(无)"
                        },
                        self.replay_frame_kind == ReplayFrameKind::Skill,
                    )
                    .id("rec-frame-skill")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.replay_frame_kind = ReplayFrameKind::Skill;
                        cx.notify();
                    })),
                )
                .child(
                    secondary_button(
                        if has_cmd_frame {
                            "出卡画面"
                        } else {
                            "出卡(无)"
                        },
                        self.replay_frame_kind == ReplayFrameKind::Command,
                    )
                    .id("rec-frame-cmd")
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.replay_frame_kind = ReplayFrameKind::Command;
                        cx.notify();
                    })),
                );

            let (pv_outer, pv_body) = comic_banded_card(
                format!(
                    "画面预览 · Turn {} / Wave {}",
                    active_turn.turn_index, active_turn.wave
                ),
                bg_accent_tint(),
                accent_blue(),
                None,
            );
            let frame_box = if let Some(abs_path) = preview_abs {
                div()
                    .w(px(460.0))
                    .h(px(259.0))
                    .rounded(px(8.0))
                    .bg(rgb(0x16171E))
                    .border_2()
                    .border_color(ink_outline())
                    .overflow_hidden()
                    .child(img(abs_path).size_full())
            } else {
                div()
                    .w(px(460.0))
                    .h(px(259.0))
                    .rounded(px(8.0))
                    .bg(bg_elevated())
                    .border_1()
                    .border_color(border_subtle())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(text_muted())
                    .child("该回合未保存关键帧截图")
            };

            // Compact state snapshot for active turn below the 16:9 frame
            let sb = &active_turn.state_before;
            let enemies_str: Vec<String> = sb
                .enemies
                .iter()
                .filter(|e| e.hp > 0)
                .map(|e| format!("敌{} HP {}", e.slot + 1, e.hp))
                .collect();
            let allies_str: Vec<String> = sb
                .servants
                .iter()
                .filter(|s| s.servant_id > 0 || !s.name.is_empty())
                .map(|s| {
                    let nm = if s.name.is_empty() {
                        format!("S{}", s.slot + 1)
                    } else {
                        s.name.clone()
                    };
                    format!("{nm} NP{}%", s.np)
                })
                .collect();

            div()
                .w(px(488.0))
                .flex_shrink_0()
                .h_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    pv_outer.flex_shrink_0().child(
                        pv_body
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(turn_pills)
                                    .child(stage_toggle),
                            )
                            .child(frame_box)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_secondary())
                                    .child(format!(
                                        "暴击星: {} · 敌方: {}",
                                        sb.stars,
                                        if enemies_str.is_empty() {
                                            "—".into()
                                        } else {
                                            enemies_str.join(" / ")
                                        }
                                    )),
                            )
                            .when(!allies_str.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(text_muted())
                                        .child(format!("我方: {}", allies_str.join(" · "))),
                                )
                            }),
                    ),
                )
        } else {
            div()
                .w(px(320.0))
                .flex_shrink_0()
                .child(comic_card().child(
                    div()
                        .text_xs()
                        .text_color(text_muted())
                        .child("该对局暂无回合记录。"),
                ))
        };

        // Right scrollable column: turn-by-turn comparison cards
        let mut turns_col = div()
            .id("replay-turns-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0));

        for (idx, turn) in sess.turns.iter().enumerate() {
            let is_selected_turn = idx == self.selected_turn_idx;
            let skills = turn.human_skills_compact();
            let human_sk = if skills.is_empty() {
                "无技能".to_string()
            } else {
                skills.join(" → ")
            };
            let human_cards = turn.human_cards_compact();
            let diverged = turn.shadow_ai.as_ref().is_some_and(|ai| ai.diverged);

            let mut tcard = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rec-turn-card-{idx}"
                ))))
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .bg(if is_selected_turn {
                    amber_bg()
                } else {
                    bg_surface()
                })
                .border_2()
                .border_color(if is_selected_turn {
                    ink_outline()
                } else {
                    border_subtle()
                })
                .rounded(px(10.0))
                .when(is_selected_turn, |d| d.shadow(comic_shadow(2.0)))
                .p(px(11.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    this.selected_turn_idx = idx;
                    cx.notify();
                }))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(ink_outline())
                                .child(format!("Turn {} · Wave {}", turn.turn_index, turn.wave)),
                        )
                        .child(if diverged {
                            badge("人机分歧", red_bg(), accent_red())
                        } else {
                            badge("策略一致", green_bg(), accent_green())
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(text_primary())
                        .child(format!("手打: 技能 [{human_sk}] · {human_cards}")),
                );

            if let Some(ai) = &turn.shadow_ai {
                let la_sk = if ai.lookahead_skills.is_empty() {
                    "无".to_string()
                } else {
                    ai.lookahead_skills.join(" → ")
                };
                let la_cards = ai.lookahead_cards.as_deref().unwrap_or("—");
                tcard = tcard.child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(accent_blue())
                        .child(format!("Shadow AI: 技能 [{la_sk}] · 出卡 [{la_cards}]")),
                );
                if let (Some(pred), Some(actual)) = (ai.human_sim_pred_damage, ai.actual_damage) {
                    let err_str = ai
                        .damage_error_pct
                        .map(|e| format!(" ({e:+.1}%)"))
                        .unwrap_or_default();
                    tcard = tcard.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(text_secondary())
                            .child(format!("伤害校验: 预测 {pred} vs 实测 {actual}{err_str}")),
                    );
                }
                if !ai.notes.is_empty() {
                    tcard = tcard.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .text_color(text_muted())
                            .child(ai.notes.join(" · ")),
                    );
                }
            }

            turns_col = turns_col.child(tcard);
        }

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(summary_card)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(preview_col)
                    .child(turns_col),
            )
            .into_any_element()
    }

}
