//! Map navigation, Support selection, and pre-battle optimal Mystic Code switching.

use std::collections::{HashSet, VecDeque};
use std::thread;
use std::time::Duration;

use fgo_battle::{
    SimEnemy, SimQuest, SimServant, SupportSimCandidate, counter_support_tab,
    evaluate_mystic_codes, evaluate_support_candidates, find_mystic_code, lookup_servant_id_by_ocr,
};
use fgo_device::{DeviceIo, LOGIC_HEIGHT};
use image::RgbImage;

use super::SceneRunner;
use crate::fsm::FlowState;
use crate::mystic_code::equip_mystic_code_from_formation;
use crate::support::{
    SMART_PICK_THRESHOLD, SUPPORT_REFRESH_CONFIRM_POS, SUPPORT_REFRESH_POS, SupportEvalContext,
    detect_support_skill_form, has_recommend_support_tab, is_instant_pick_carry,
    is_support_class_selected, servant_name_matches, support_class_tab_pos,
};
use crate::vision_ocr::OcrBox;

impl SceneRunner {
    pub(super) fn step_support(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError>
    {
        let intel_key = self.active_quest_intel_key();
        let avoid_good = self.quest_intel.should_avoid_good(&intel_key)
            || self.quest_intel.should_avoid_good(&self.current_quest);
        let enemy_class = self
            .quest_intel
            .dominant_enemy_class(&intel_key)
            .or_else(|| self.quest_intel.dominant_enemy_class(&self.current_quest));

        // Choose active class tab: only use `recommend` if the `推荐` tab actually exists
        // on this quest's Support screen; otherwise go straight to counter/berserker.
        let recommend_available = has_recommend_support_tab(frame);
        let active_tab: String = if self.support_cfg.smart_selection {
            if recommend_available && self.support_refreshes < self.support_cfg.max_list_refresh {
                "recommend".to_string()
            } else if let Some(ec) = enemy_class {
                counter_support_tab(ec).to_string()
            } else {
                "berserker".to_string()
            }
        } else {
            self.support_cfg.class_filter.clone()
        };

        // Step 1: Switch to the active class filter tab and verify its cyan selection glow.
        const MAX_SUPPORT_CLASS_ATTEMPTS: u32 = 3;
        if let Some(pos) = support_class_tab_pos(&active_tab) {
            if is_support_class_selected(frame, &active_tab) {
                self.support_class_attempts = MAX_SUPPORT_CLASS_ATTEMPTS;
            } else if self.streak == 1 && self.support_class_attempts == 0 {
                return Ok((
                    "wait".into(),
                    None,
                    None,
                    format!("support_fadein_wait class={active_tab}"),
                ));
            } else if self.support_class_attempts < MAX_SUPPORT_CLASS_ATTEMPTS {
                self.support_class_attempts += 1;
                device.tap(pos.0, pos.1)?;
                if self.config.skill_wait_ms > 0 {
                    thread::sleep(Duration::from_millis(450));
                }
                return Ok((
                    "select_class".into(),
                    Some(pos),
                    None,
                    format!(
                        "class={active_tab} tap={pos:?} attempt={}/{}",
                        self.support_class_attempts, MAX_SUPPORT_CLASS_ATTEMPTS
                    ),
                ));
            }
        }

        // Step 2: OCR current visible support rows and rank candidates.
        let single_enemy_quest = self
            .story_progress
            .is_current_single_enemy_only()
            .or_else(|| self.quest_intel.is_single_enemy_only(&self.current_quest));
        let mode_tag = match single_enemy_quest {
            Some(true) => "single_enemy",
            Some(false) => "multi_enemy",
            None => "default",
        };

        let mut seen_names = Vec::new();
        let mut scroll_phase: Option<&'static str> = None;
        if let Some(ocr) = &mut self.support_ocr {
            let rows = ocr.read_rows(frame);
            if self.support_cfg.smart_selection {
                let ctx = SupportEvalContext {
                    single_enemy_quest,
                    enemy_class,
                    avoid_good,
                    active_tab: active_tab.clone(),
                };
                let mut valid_rows: Vec<(&crate::support::SupportRow, i32, i32, u8)> = Vec::new();
                for row in &rows {
                    if row.servant_name.is_empty() {
                        continue;
                    }
                    if let Some((sc, sid)) = self.support_cfg.score_row(row, &ctx) {
                        let form = detect_support_skill_form(frame, sid, row.anchor_y);
                        valid_rows.push((row, sc, sid, form));
                    } else if row.level.is_some() || row.np_level.is_some() || row.skills.is_some() {
                        let lv = row.level.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                        let np = row.np_level.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                        let sk = row
                            .skills
                            .map(|s| format!("{}-{}-{}", s[0], s[1], s[2]))
                            .unwrap_or_else(|| "?".into());
                        seen_names.push(format!("{}(lv{lv}/np{np}/sk{sk})", row.servant_name));
                    } else {
                        seen_names.push(row.servant_name.clone());
                    }
                }

                // Physics-first simulation ranking: when multiple valid candidates appear on the
                // current page and we know the quest waves + at least one own frontline servant,
                // evaluate each candidate directly in `BattleSimEnv` (`win_rate >> -avg_turns`).
                let mut sim_note = String::new();
                let best_pick: Option<(&crate::support::SupportRow, i32, i32, u8)> =
                    if valid_rows.len() > 1 {
                        let sim_waves = self.quest_intel.upcoming_waves(&intel_key, 0);
                        let has_own_frontline =
                            self.field_servants[0] > 0 || self.field_servants[1] > 0;
                        if !sim_waves.is_empty() && has_own_frontline {
                            let waves: Vec<Vec<SimEnemy>> = sim_waves
                                .into_iter()
                                .enumerate()
                                .filter_map(|(w_idx, hps)| {
                                    let ens: Vec<SimEnemy> = hps
                                        .into_iter()
                                        .enumerate()
                                        .filter(|&(_, hp)| hp > 0)
                                        .map(|(e_idx, hp)| {
                                            SimEnemy::new(
                                                format!("W{}E{}", w_idx + 1, e_idx + 1),
                                                enemy_class.unwrap_or(0),
                                                hp,
                                                4,
                                            )
                                        })
                                        .collect();
                                    (!ens.is_empty()).then_some(ens)
                                })
                                .collect();
                            if !waves.is_empty() {
                                let quest = SimQuest {
                                    name: intel_key.clone(),
                                    waves,
                                };
                                let rt = self.frontline_runtime_stats();
                                let my_frontline = [
                                    {
                                        let mut s = SimServant::new(self.field_servants[0], 50);
                                        s.runtime = rt[0];
                                        s
                                    },
                                    {
                                        let mut s = SimServant::new(self.field_servants[1], 50);
                                        s.runtime = rt[1];
                                        s
                                    },
                                ];
                                let sim_cands: Vec<SupportSimCandidate> = valid_rows
                                    .iter()
                                    .map(|(r, _, sid, form)| SupportSimCandidate {
                                        servant_id: *sid,
                                        level: r.level,
                                        np_level: r.np_level,
                                        skill_levels: r.skills,
                                        skill_form: *form,
                                        start_np: 50,
                                    })
                                    .collect();
                                let ranked = evaluate_support_candidates(
                                    &quest,
                                    &my_frontline,
                                    &sim_cands,
                                    self.active_mystic_code(),
                                    &[11, 29],
                                );
                                for r in &ranked {
                                    let (row, sc, _, form) = valid_rows[r.candidate_idx];
                                    seen_names.push(format!(
                                        "{}(sc={sc}/sim={:.0}%/{:.1}T/f{form})",
                                        row.servant_name,
                                        r.win_rate * 100.0,
                                        r.avg_turns
                                    ));
                                }
                                ranked.first().map(|top| {
                                    sim_note = format!(
                                        " sim={:.0}%/{:.1}T",
                                        top.win_rate * 100.0,
                                        top.avg_turns
                                    );
                                    valid_rows[top.candidate_idx]
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                    .or_else(|| {
                        let mut best: Option<(&crate::support::SupportRow, i32, i32, u8)> = None;
                        for &(row, sc, sid, form) in &valid_rows {
                            seen_names.push(format!("{}(sc={sc}/f{form})", row.servant_name));
                            let better = best.is_none_or(|(b_row, b_sc, _, _)| {
                                (sc, std::cmp::Reverse(row.anchor_y))
                                    > (b_sc, std::cmp::Reverse(b_row.anchor_y))
                            });
                            if better {
                                best = Some((row, sc, sid, form));
                            }
                        }
                        best
                    });

                let strict_lv120_np5 =
                    self.support_refreshes < self.support_cfg.max_list_refresh.min(2);
                let min_score = if self.support_scrolls >= self.support_cfg.max_scrolls_per_refresh
                    && self.support_refreshes >= self.support_cfg.max_list_refresh
                {
                    1
                } else {
                    SMART_PICK_THRESHOLD
                };
                let chosen = best_pick.filter(|&(row, sc, _, _)| {
                    if strict_lv120_np5 {
                        is_instant_pick_carry(row, sc)
                    } else {
                        sc >= min_score
                    }
                });
                if let Some((row, sc, sid, form)) = chosen {
                    device.tap(row.click.0, row.click.1)?;
                    self.picked_support_id = if sid > 0 {
                        Some(sid)
                    } else {
                        lookup_servant_id_by_ocr(&row.servant_name, &active_tab)
                            .or_else(|| lookup_servant_id_by_ocr(&row.servant_name, ""))
                    };
                    self.picked_support_stats = Some((row.level, row.np_level, row.skills));
                    self.picked_support_form = form;
                    self.state = FlowState::FormingParty;
                    let phase_tag = if strict_lv120_np5 { "lv120_np5" } else { "smart" };
                    let detail = format!(
                        "picked={} score={sc} id={sid} form={form}{sim_note} tab={active_tab} phase={phase_tag} mode={mode_tag} avoid_good={avoid_good} lv={:?} np={:?} sk={:?}",
                        row.servant_name, row.level, row.np_level, row.skills
                    );
                    return Ok(("pick_friend".into(), Some(row.click), None, detail));
                }
            } else {
                let mut targets = self.support_cfg.target_names();
                match single_enemy_quest {
                    Some(true) => {
                        targets.sort_by_key(|name| if name.contains("阿尔托莉雅") { 0u8 } else { 1 });
                    }
                    Some(false) => {
                        targets.sort_by_key(|name| if name.contains("伊吹") { 0u8 } else { 1 });
                    }
                    None => {}
                }
                let primary_only = self.support_refreshes == 0
                    && self.support_cfg.max_list_refresh > 0
                    && targets.len() > 1;
                let active_targets: &[&str] = if primary_only { &targets[..1] } else { &targets };
                let phase_tag = if primary_only { "primary" } else { "fallback" };
                scroll_phase = Some(phase_tag);

                for row in &rows {
                    if row.servant_name.is_empty() {
                        continue;
                    }
                    let matches_any_target = targets
                        .iter()
                        .any(|want| servant_name_matches(&row.servant_name, want));
                    if matches_any_target {
                        let lv = row.level.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                        let np = row.np_level.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                        let sk = row
                            .skills
                            .map(|s| format!("{}-{}-{}", s[0], s[1], s[2]))
                            .unwrap_or_else(|| "?".into());
                        seen_names.push(format!("{}(lv{lv}/np{np}/sk{sk})", row.servant_name));
                    } else {
                        seen_names.push(row.servant_name.clone());
                    }
                }
                for &want in active_targets {
                    let best = rows
                        .iter()
                        .filter(|row| {
                            servant_name_matches(&row.servant_name, want)
                                && self.support_cfg.stats_ok(row.level, row.np_level, row.skills)
                        })
                        .max_by_key(|row| {
                            let np = row.np_level.unwrap_or(0);
                            let lv = row.level.unwrap_or(0);
                            let sk_sum: u32 = row.skills.map(|s| s[0] + s[1] + s[2]).unwrap_or(0);
                            (np, lv, sk_sum, std::cmp::Reverse(row.anchor_y))
                        });
                    if let Some(row) = best {
                        device.tap(row.click.0, row.click.1)?;
                        self.picked_support_id =
                            lookup_servant_id_by_ocr(&row.servant_name, &active_tab)
                                .or_else(|| lookup_servant_id_by_ocr(&row.servant_name, ""));
                        self.picked_support_stats = Some((row.level, row.np_level, row.skills));
                        self.state = FlowState::FormingParty;
                        let detail = format!(
                            "picked={} mode={mode_tag} phase={phase_tag} lv={:?} np={:?} sk={:?}",
                            row.servant_name, row.level, row.np_level, row.skills
                        );
                        return Ok(("pick_friend".into(), Some(row.click), None, detail));
                    }
                }
            }
        }

        // Step 3: Scroll down to inspect more rows in this class tab.
        if self.support_scrolls < self.support_cfg.max_scrolls_per_refresh {
            let (x1, y1) = self.support_cfg.scroll_start;
            let (x2, y2) = self.support_cfg.scroll_end;
            device.swipe(x1, y1, x2, y2, self.support_cfg.scroll_duration_ms)?;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(200));
            }
            self.support_scrolls += 1;
            let phase_part = scroll_phase
                .map(|p| format!(" phase={p}"))
                .unwrap_or_default();
            return Ok((
                "scroll_support".into(),
                None,
                None,
                format!(
                    "scroll={} tab={active_tab}{phase_part} seen=[{}]",
                    self.support_scrolls,
                    seen_names.join(",")
                ),
            ));
        }

        // Step 4: Refresh support list ("列表更新" -> confirm "是") and retry before falling back.
        if self.support_refreshes < self.support_cfg.max_list_refresh {
            let pos = SUPPORT_REFRESH_POS;
            device.tap(pos.0, pos.1)?;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(550));
            }
            let confirm = SUPPORT_REFRESH_CONFIRM_POS;
            device.tap(confirm.0, confirm.1)?;
            if self.config.skill_wait_ms > 0 {
                thread::sleep(Duration::from_millis(900));
            }
            self.support_refreshes += 1;
            self.support_scrolls = 0;
            self.support_class_attempts = 0;
            return Ok((
                "refresh_support".into(),
                Some(pos),
                None,
                format!(
                    "refresh={}/{} prev_tab={active_tab}",
                    self.support_refreshes, self.support_cfg.max_list_refresh
                ),
            ));
        }

        // Step 5: Fallback.
        if self.support_cfg.fallback == "first" {
            let pos = self.support_cfg.first_click;
            device.tap(pos.0, pos.1)?;
            self.state = FlowState::FormingParty;
            Ok((
                "pick_first".into(),
                Some(pos),
                None,
                format!("seen=[{}]", seen_names.join(",")),
            ))
        } else {
            Ok((
                "support_lost".into(),
                None,
                Some("support_lost".into()),
                String::new(),
            ))
        }
    }

    /// Evaluate all owned Mystic Codes for the upcoming quest + current frontline on `Formation`,
    /// and switch in `御主装备` if a better outfit is available.
    pub(super) fn maybe_auto_switch_mystic_code(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
        account: &str,
    ) -> Result<(bool, String), String> {
        let owned = self.roster.owned_mystic_codes(account);
        if owned.len() <= 1 {
            return Ok((false, String::new()));
        }

        let quest_key = if self.current_quest == "default" {
            self.story_progress
                .current()
                .map(|(_, q, _)| q.name.clone())
                .unwrap_or_else(|| self.current_quest.clone())
        } else {
            self.current_quest.clone()
        };
        let upcoming = self.quest_intel.upcoming_waves(&quest_key, 0);
        if upcoming.is_empty() {
            return Ok((false, format!("mc_skip=no_waves({quest_key})")));
        }
        let waves: Vec<Vec<SimEnemy>> = upcoming
            .into_iter()
            .enumerate()
            .filter_map(|(w_idx, hps)| {
                let ens: Vec<SimEnemy> = hps
                    .into_iter()
                    .enumerate()
                    .filter(|&(_, hp)| hp > 0)
                    .map(|(e_i, hp)| SimEnemy::new(format!("W{}-E{}", w_idx + 1, e_i + 1), 0, hp, 4))
                    .collect();
                if ens.is_empty() { None } else { Some(ens) }
            })
            .collect();
        if waves.is_empty() {
            return Ok((false, format!("mc_skip=empty_waves({quest_key})")));
        }

        let rt = self.frontline_runtime_stats();
        let mut sids = [0i32; 3];
        for i in 0..3 {
            let slot = &self.frontline_stats[i];
            if slot.is_support {
                sids[i] = self.picked_support_id.unwrap_or(0);
            } else {
                sids[i] = self
                    .roster
                    .find_servant_id_for_slot(account, slot)
                    .unwrap_or(0);
            }
        }
        if sids.iter().any(|&id| id <= 0) {
            return Ok((false, format!("mc_skip=sids({sids:?})")));
        }

        let party: [SimServant; 3] = std::array::from_fn(|i| {
            let hp = self.frontline_stats[i].hp.unwrap_or(14_000);
            SimServant::new(sids[i], 0)
                .with_hp(hp, hp)
                .with_runtime(rt[i])
        });
        let quest = SimQuest {
            name: self.current_quest.clone(),
            waves,
        };
        let candidates: Vec<(u32, u8)> = owned.iter().map(|m| (m.id, m.level)).collect();
        let ranked = evaluate_mystic_codes(&quest, &party, &candidates, &[11, 29]);
        let Some(best) = ranked.first() else {
            return Ok((false, String::new()));
        };

        let cur_id = self.active_mystic_code().map(|(id, _)| id);
        let cur_score = cur_id
            .and_then(|id| ranked.iter().find(|s| s.mc_id == id))
            .map(|s| s.score)
            .unwrap_or(f64::NEG_INFINITY);
        let best_name = find_mystic_code(best.mc_id).map_or("未知礼装", |m| m.name);

        if cur_id == Some(best.mc_id) || best.score <= cur_score + 50.0 {
            return Ok((
                false,
                format!("mc_keep={best_name} Lv.{} ({:.1}T)", best.level, best.avg_turns),
            ));
        }

        match equip_mystic_code_from_formation(device, frame, best.mc_id, owned.len() + 2)? {
            Some(equipped_id) => {
                self.equipped_mystic_code = Some((equipped_id, best.level));
                self.roster.set_equipped_mystic_code(account, equipped_id);
                if let Some(path) = &self.roster_path {
                    let _ = self.roster.save(path);
                }
                Ok((
                    true,
                    format!(
                        "mc_switched={} Lv.{} ({:.1}T)",
                        best_name, best.level, best.avg_turns
                    ),
                ))
            }
            None => Ok((false, format!("mc_not_found={best_name}"))),
        }
    }
}

/// Locate the bottom menu drawer's "关闭" button on `Home` when the menu drawer
/// (`终端` / `编队` / `强化` / `召唤` / `商店` / `好友` / `个人空间`) is accidentally open.
pub fn find_home_menu_close_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    const MENU_ITEMS: &[&str] = &["终端", "编队", "强化", "召唤", "商店", "好友", "个人空间"];
    let menu_hits = boxes
        .iter()
        .filter(|b| {
            let cy = 0.5 * (b.y0 + b.y1);
            let t = b.text.trim();
            cy >= 520.0 && MENU_ITEMS.iter().any(|&m| t.contains(m))
        })
        .count();
    if menu_hits < 2 {
        return None;
    }
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if (950.0..=1260.0).contains(&cx) && (420.0..=580.0).contains(&cy) && t == "关闭" {
            Some((cx.round() as i32, cy.round() as i32))
        } else {
            None
        }
    })
}

/// Locate the yellow "下一个" / "NEXT" chapter indicator in the right-side chapter list on `Home`.
pub fn find_chapter_next_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if cx >= 460.0
            && (70.0..=620.0).contains(&cy)
            && (t.contains("下一个") || t.eq_ignore_ascii_case("NEXT"))
        {
            Some((cx.round() as i32, cy.round() as i32))
        } else {
            None
        }
    })
}

/// Locate the bottom-right "前往最新记录" button on `Home` to jump back to the latest main chapter.
pub fn find_latest_record_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if cx >= 900.0 && cy >= 480.0 && (t.contains("前往最新记录") || t.contains("最新记录")) {
            Some((cx.round() as i32, cy.round() as i32))
        } else {
            None
        }
    })
}

/// Locate the top-left "管理室" button on StoryMap to exit back to Home and auto-recenter the camera.
pub fn find_home_exit_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if cx < 260.0 && cy < 120.0 && (t.contains("管理室") || t.contains("理室")) {
            Some((cx.round() as i32, cy.round() as i32))
        } else {
            None
        }
    })
}

/// Detect whether the current StoryMap shows Solomon's Demon God Pillar Raid left sidebar
/// (`x < 235, y: 80..500`), whose mini pillar badges trap `next_node` and `find_map_quest_badges`.
pub fn is_solomon_raid_map(boxes: &[OcrBox]) -> bool {
    let has_solomon_title = boxes.iter().any(|b| {
        let t = b.text.trim();
        t.contains("冠位时间神殿") || t.contains("终局特异点") || t.contains("所罗门")
    });
    if has_solomon_title {
        return true;
    }
    const PILLARS: &[&str] = &[
        "情报室", "观测所", "管制室", "兵装舍", "窥星室", "生命院", "佛劳洛斯", "佛钮司",
        "巴巴托司", "哈帕斯", "亚蒙", "斯伯纳克",
    ];
    let sidebar_hits = boxes
        .iter()
        .filter(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            cx < 240.0 && (80.0..=500.0).contains(&cy) && PILLARS.iter().any(|p| b.text.contains(p))
        })
        .count();
    sidebar_hits >= 2
}

/// True when `(x, y)` lies inside Solomon Raid's left-side pillar selector list.
pub fn in_solomon_sidebar(x: i32, y: i32) -> bool {
    (0..235).contains(&x) && (80..=500).contains(&y)
}

/// Locate the floating "下一个" / "NEXT" story indicator directly from full-frame OCR boxes.
pub fn find_next_arrow_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_next_arrow_in_ocr_filtered(boxes, false)
}

/// Variant of `find_next_arrow_in_ocr` that ignores Solomon Raid's left pillar sidebar.
pub fn find_next_arrow_in_ocr_filtered(
    boxes: &[OcrBox],
    skip_solomon_sidebar: bool,
) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cx = (0.5 * (b.x0 + b.x1)).round() as i32;
        let cy = (0.5 * (b.y0 + b.y1)).round() as i32;
        if (50..=560).contains(&cy)
            && !(skip_solomon_sidebar && in_solomon_sidebar(cx, cy))
            && (t.contains("下一个") || t.eq_ignore_ascii_case("NEXT"))
        {
            Some((cx, cy))
        } else {
            None
        }
    })
}

/// Given the "下一个" arrow anchor `(ax, ay)` and OCR boxes from the tight local crop below it,
/// pick the target quest node's name plaque and return the clickable node center `(cx, cy - 35)`
/// along with the recognized node name.
pub fn pick_map_node_from_boxes(
    anchor: (i32, i32),
    boxes: &[OcrBox],
) -> Option<((i32, i32), String)> {
    const IGNORE_UI: &[&str] = &[
        "下一个", "管理室", "菜单", "完成", "剩余", "等级", "行动力", "特异点", "Final", "A.D.",
    ];
    let (ax, ay) = anchor;
    let mut best: Option<(i32, (i32, i32), String)> = None;
    for b in boxes {
        let text = b.text.trim();
        if text.is_empty() || IGNORE_UI.iter().any(|&w| text.contains(w)) {
            continue;
        }
        // Exclude single-digit quest counter badges ("1", "2") and punctuation noise.
        let meaningful_chars = text
            .chars()
            .filter(|c| !c.is_ascii_digit() && !c.is_ascii_punctuation() && !c.is_whitespace())
            .count();
        if meaningful_chars < 2 {
            continue;
        }
        let cx = (0.5 * (b.x0 + b.x1)).round() as i32;
        let cy = (0.5 * (b.y0 + b.y1)).round() as i32;
        let dx = (cx - ax).abs();
        let dy = cy - ay;
        if dx > 110 || !(65..=340).contains(&dy) {
            continue;
        }
        let cost = dx * 2 + (dy - 185).abs();
        if best.as_ref().is_none_or(|(c, _, _)| cost < *c) {
            let tap_y = (cy - 35).clamp(ay + 70, LOGIC_HEIGHT as i32 - 1);
            best = Some((cost, (cx, tap_y), text.to_string()));
        }
    }
    best.map(|(_, pos, name)| (pos, name))
}

/// Vertical tap offset relative to a map spot plaque center `cy`, varying across retries
/// so both standard node rings and oversized Boss sprites (e.g. Babylonia 波斯湾) register cleanly.
pub fn map_node_tap_y(plaque_cy: i32, attempt: u32) -> i32 {
    let delta = match attempt % 3 {
        0 => -35,
        1 => -50,
        _ => -20,
    };
    (plaque_cy + delta).clamp(40, LOGIC_HEIGHT as i32 - 1)
}

/// Detect orange-red circular quest-counter badges (`1`, `2`, `3`, ...) on `StoryMap`,
/// returning `(cx, cy)` centers in logical `1280x720` coordinates sorted by largest area first.
/// Excludes top bar, bottom-left Master/event HUD badges, and bottom-right Menu button.
pub fn find_map_quest_badges(frame: &RgbImage) -> Vec<(i32, i32)> {
    let fw = frame.width() as usize;
    let fh = frame.height() as usize;
    if fw < 64 || fh < 64 {
        return Vec::new();
    }
    let x0 = 40usize.min(fw);
    let x1 = 1240usize.min(fw);
    let y0 = 75usize.min(fh);
    let y1 = 640usize.min(fh);
    if x1 <= x0 || y1 <= y0 {
        return Vec::new();
    }
    let rw = x1 - x0;
    let rh = y1 - y0;
    let mut mask = vec![0u8; rw * rh];
    for ry in 0..rh {
        let py = (y0 + ry) as u32;
        for rx in 0..rw {
            let px = (x0 + rx) as u32;
            let p = frame.get_pixel(px, py).0;
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            if r >= 170 && (35..=125).contains(&g) && b <= 75 && (r - b) >= 115 {
                mask[ry * rw + rx] = 1;
            }
        }
    }

    let mut visited = vec![false; rw * rh];
    let mut queue = VecDeque::new();
    let mut blobs: Vec<(usize, (i32, i32))> = Vec::new();

    for sy in 0..rh {
        for sx in 0..rw {
            let s_idx = sy * rw + sx;
            if mask[s_idx] == 0 || visited[s_idx] {
                continue;
            }
            visited[s_idx] = true;
            queue.push_back((sx, sy));
            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut sum_x = 0usize;
            let mut sum_y = 0usize;
            let mut count = 0usize;

            while let Some((cx, cy)) = queue.pop_front() {
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                sum_x += cx;
                sum_y += cy;
                count += 1;

                let ny0 = cy.saturating_sub(2);
                let ny1 = (cy + 2).min(rh - 1);
                let nx0 = cx.saturating_sub(2);
                let nx1 = (cx + 2).min(rw - 1);
                for ny in ny0..=ny1 {
                    for nx in nx0..=nx1 {
                        let n_idx = ny * rw + nx;
                        if mask[n_idx] != 0 && !visited[n_idx] {
                            visited[n_idx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let w = (max_x - min_x + 1) as i32;
            let h = (max_y - min_y + 1) as i32;
            if !(16..=58).contains(&w) || !(16..=58).contains(&h) || count < 140 {
                continue;
            }
            if w * 20 < h * 9 || w * 10 > h * 18 {
                continue;
            }
            let abs_cx = (x0 + sum_x / count) as i32;
            let abs_cy = (y0 + sum_y / count) as i32;
            if abs_cy < 80 || abs_cy > 640 || abs_cx < 40 || abs_cx > 1240 {
                continue;
            }
            // Exclude Master/Event HUD (bottom-left) and 菜单 button (bottom-right).
            if (abs_cx < 540 && abs_cy > 460) || (abs_cx > 1080 && abs_cy > 550) {
                continue;
            }
            blobs.push((count, (abs_cx, abs_cy)));
        }
    }

    blobs.sort_by(|a, b| b.0.cmp(&a.0));
    blobs.into_iter().map(|(_, pos)| pos).collect()
}

/// Pair detected orange quest badges with map spot name plaques directly below-left of them,
/// prioritizing `preferred_name` (previously confirmed under `下一个`) and skipping `empty_spots`.
pub fn pick_badged_spot_from_boxes(
    badges: &[(i32, i32)],
    boxes: &[OcrBox],
    empty_spots: &HashSet<String>,
    preferred_name: Option<&str>,
    attempt: u32,
) -> Option<((i32, i32), String)> {
    const IGNORE_UI: &[&str] = &[
        "下一个", "管理室", "菜单", "完成", "剩余", "等级", "行动力", "特异点", "Final", "A.D.",
    ];
    if badges.is_empty() {
        return None;
    }
    let mut best: Option<(i32, (i32, i32), String)> = None;
    for b in boxes {
        let text = b.text.trim();
        if text.is_empty() || IGNORE_UI.iter().any(|&w| text.contains(w)) {
            continue;
        }
        let meaningful_chars = text
            .chars()
            .filter(|c| !c.is_ascii_digit() && !c.is_ascii_punctuation() && !c.is_whitespace())
            .count();
        if meaningful_chars < 2 {
            continue;
        }
        if empty_spots.iter().any(|e| {
            let e = e.trim();
            !e.is_empty() && (e == text || text.contains(e) || e.contains(text))
        }) {
            continue;
        }
        let cx = (0.5 * (b.x0 + b.x1)).round() as i32;
        let cy = (0.5 * (b.y0 + b.y1)).round() as i32;
        if !(80..=670).contains(&cy) || (cx < 400 && cy > 500) {
            continue;
        }
        for &(bx, by) in badges {
            let dx = bx - cx;
            let dy = cy - by;
            if !(-20..=110).contains(&dx) || !(16..=125).contains(&dy) {
                continue;
            }
            let pref_bonus = preferred_name.map_or(0, |pref| {
                if !pref.is_empty()
                    && (text == pref || text.contains(pref) || pref.contains(text))
                {
                    -10_000
                } else {
                    0
                }
            });
            let cost = pref_bonus + (dx - 45).abs() + (dy - 50).abs();
            if best.as_ref().is_none_or(|(c, _, _)| cost < *c) {
                best = Some((cost, (cx, map_node_tap_y(cy, attempt)), text.to_string()));
            }
        }
    }
    best.map(|(_, pos, name)| (pos, name))
}
