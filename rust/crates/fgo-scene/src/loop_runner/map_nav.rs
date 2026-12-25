//! Map navigation, Support selection, and pre-battle optimal Mystic Code switching.

use std::collections::{HashSet, VecDeque};
use std::thread;
use std::time::{Duration, Instant};

use fgo_battle::{
    SimEnemy, SimQuest, SimServant, SupportSimCandidate, counter_support_tab,
    evaluate_mystic_codes, evaluate_support_candidates, find_mystic_code, lookup_servant_id_by_ocr,
};
use fgo_device::{DeviceIo, LOGIC_HEIGHT};
use image::RgbImage;

use super::SceneRunner;
use super::support_choice::{GuestPick, sim_pick, unique_guest};
use crate::fsm::FlowState;
use crate::mystic_code::equip_mystic_code_from_formation;
use crate::quest_planner::BattlePlan;
use crate::support::{
    SMART_PICK_THRESHOLD, SUPPORT_REFRESH_CONFIRM_POS, SUPPORT_REFRESH_POS, SupportEvalContext,
    detect_support_restricted_class_on_frame, detect_support_skill_form,
    find_sole_lit_class_tab_pos, has_recommend_support_tab_in_ocr, is_instant_pick_carry,
    is_support_class_selected_at, nearest_10_tab_class_name, servant_name_matches,
    strict_tactic_row_qualifies, support_class_tab_pos_with_layout, support_list_card_diff,
    support_scrollbar_at_bottom,
};
use crate::vision_ocr::OcrBox;

impl SceneRunner {
    #[cfg(test)]
    pub(super) fn step_support(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError>
    {
        self.step_support_with_context(frame, None, &[], device)
    }

    pub(super) fn step_support_with_context(
        &mut self,
        frame: &RgbImage,
        hd_frame: Option<&RgbImage>,
        full_ocr: &[OcrBox],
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
        let battle_plan = self.resolve_battle_plan();
        let (tactic_tab, tactic_prefer_servants) = match &battle_plan {
            BattlePlan::SoloAnchor {
                support_class,
                prefer_servants,
                ..
            } => (Some(support_class.clone()), prefer_servants.clone()),
            BattlePlan::AntiNukeFrontline {
                support_class,
                prefer_servants,
                ..
            } => (support_class.clone(), prefer_servants.clone()),
            BattlePlan::StandardFrontline => (None, Vec::new()),
        };

        // Choose active class tab:
        // 1. Live class-restriction banner (e.g. Grand Duel `「编制限制」只可编入魔术师`) ALWAYS
        //    directs Support selection to that exact class tab (never `recommend` / `ALL`).
        // 2. Data-driven quest tactic (`SoloAnchor` / `AntiNukeFrontline`).
        // 3. Smart selection (`recommend` only when the 11-tab `推荐` button actually exists,
        //    else `counter_support_tab(enemy_class)` / `berserker`).
        let sole_lit_pos = find_sole_lit_class_tab_pos(frame);
        let recommend_available = sole_lit_pos.is_none()
            && self.config.nav_mode != crate::fsm::QuestNavMode::GrandDuel
            && has_recommend_support_tab_in_ocr(frame, full_ocr);
        let restricted_tab = if let Some((cx, _)) = sole_lit_pos {
            Some(nearest_10_tab_class_name(cx))
        } else {
            detect_support_restricted_class_on_frame(frame, full_ocr, recommend_available)
        };
        let recommend_available = recommend_available && restricted_tab.is_none();
        let ordinary_gate = self.config.nav_mode == crate::fsm::QuestNavMode::ChaldeaGate
            && self.support_cfg.smart_selection
            && self.config.battle_script.trim().is_empty()
            && matches!(battle_plan, BattlePlan::StandardFrontline)
            && restricted_tab.is_none();
        if matches!(self.guest_pick, GuestPick::Tapped) {
            return Ok(("wait".into(), None, None, "guest_await_formation".into()));
        }
        let previous_guest = std::mem::take(&mut self.guest_pick);
        // Verify the only guest before class selection or friend stat filters.
        let mut guest_rows = None;
        let scrollbar_bottom = support_scrollbar_at_bottom(frame);
        if let (true, None, Some(ocr)) = (ordinary_gate, scrollbar_bottom, &mut self.support_ocr) {
            let rows = ocr.read_rows_with_context(frame, hd_frame, full_ocr);
            if let [row] = rows.as_slice() {
                // State-scoped OCR starts at x=260 and cuts off the guest label.
                let list = crate::vision_ocr::ocr_roi_logical(frame, 45, 174, 1210, 720, 1);
                if let Some(guest) = unique_guest(frame, &list, &rows) {
                    if !matches!(previous_guest, GuestPick::Seen(prev) if prev == guest) {
                        self.guest_pick = GuestPick::Seen(guest);
                        return Ok(("wait".into(), None, None, "guest_verify_1/2".into()));
                    }
                    let pos = guest.click;
                    device.tap(pos.0, pos.1)?;
                    self.guest_pick = GuestPick::Tapped;
                    self.picked_support_id = guest.servant_id();
                    self.picked_support_stats = self.picked_support_id
                        .map(|_| (row.level, row.np_level, row.skills));
                    self.picked_support_form = self.picked_support_id
                        .map_or(0, |id| detect_support_skill_form(frame, id, row.anchor_y));
                    self.state = FlowState::FormingParty;
                    return Ok((
                        "pick_friend".into(), Some(pos), None,
                        format!("picked={} phase=unique_guest verified=2/2 id={:?}",
                            row.servant_name, self.picked_support_id),
                    ));
                }
            }
            guest_rows = Some(rows);
        }
        let active_tab: String = if let Some(tab) = restricted_tab {
            tab.to_string()
        } else if let Some(tab) = tactic_tab {
            tab
        } else if self.support_cfg.smart_selection {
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
        let active_tab_pos = sole_lit_pos
            .or_else(|| support_class_tab_pos_with_layout(&active_tab, recommend_available));
        if let Some(pos) = active_tab_pos {
            if is_support_class_selected_at(frame, pos) {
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
                self.support_scrolls = 0;
                self.support_stagnant_scrolls = 0;
                self.support_best_seen_score = 0;
                self.last_support_frame = None;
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

        if self.support_scrolls > 0 {
            if let Some(prev) = &self.last_support_frame {
                if let Some(diff) = support_list_card_diff(prev, frame) {
                    if diff < 6.0 {
                        self.support_stagnant_scrolls += 1;
                    } else {
                        self.support_stagnant_scrolls = 0;
                    }
                }
            }
        }
        let mut bottom_reason: Option<&'static str> = if scrollbar_bottom == Some(true) {
            Some("scrollbar")
        } else if self.support_stagnant_scrolls >= 2 {
            Some("stagnant")
        } else if self.support_scrolls >= self.support_cfg.max_scrolls_per_refresh {
            Some("limit")
        } else {
            None
        };
        let mut reached_bottom = bottom_reason.is_some();
        let has_strict_tactic = !tactic_prefer_servants.is_empty();

        let mut seen_names = Vec::new();
        let mut scroll_phase: Option<&'static str> = None;
        if let Some(ocr) = &mut self.support_ocr {
            let rows = guest_rows.unwrap_or_else(|| ocr.read_rows_with_context(frame, hd_frame, full_ocr));
            // If the scrollbar thumb is near the bottom (`>=696`) while the final visible card is
            // still `clipped_bot`, allow one more scroll to bring that final card completely into
            // view before refreshing (stagnation guard prevents any extra spin at true bottom).
            if bottom_reason == Some("scrollbar")
                && self.support_stagnant_scrolls == 0
                && rows.iter().any(|r| r.edge_clip_tag() == Some("clipped_bot"))
            {
                bottom_reason = None;
                reached_bottom = false;
            }
            if self.support_cfg.smart_selection {
                let has_battle_script = !self.config.battle_script.trim().is_empty();
                let script_hint = if has_battle_script {
                    fgo_battle::parse_battle_script(&self.config.battle_script)
                        .ok()
                        .map(|s| {
                            fgo_battle::infer_script_support_hint(
                                &s,
                                self.support_field_slot.unwrap_or(2),
                            )
                        })
                } else {
                    None
                };
                let ctx = SupportEvalContext {
                    single_enemy_quest,
                    enemy_class,
                    avoid_good,
                    active_tab: active_tab.clone(),
                    prefer_servants: tactic_prefer_servants.clone(),
                    script_hint: script_hint.clone(),
                };
                let mut valid_rows: Vec<(&crate::support::SupportRow, i32, i32, u8)> = Vec::new();
                for row in &rows {
                    if row.servant_name.is_empty() {
                        continue;
                    }
                    if ordinary_gate {
                        if let Some(clip) = row.edge_clip_tag() {
                            seen_names.push(format!("{}({clip})", row.servant_name));
                            continue;
                        }
                    }
                    if let Some((sc, sid)) = self.support_cfg.score_row(row, &ctx) {
                        let form = detect_support_skill_form(frame, sid, row.anchor_y);
                        self.support_best_seen_score = self.support_best_seen_score.max(sc);
                        valid_rows.push((row, sc, sid, form));
                    } else if let Some(clip) = row.edge_clip_tag() {
                        seen_names.push(format!("{}({clip})", row.servant_name));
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

                // Physics-first simulation ranking: whenever valid candidates appear on the
                // current page and we know the quest waves + at least one own frontline servant,
                // evaluate each candidate directly in `BattleSimEnv` (`win_rate >> -avg_turns`)
                // so high-HP single-target quests never blindly instant-pick slow AoE carries.
                let mut sim_note = String::new();
                let mut sim_top_perf: Option<(f64, f64)> = None;
                let mut sim_wave_count: usize = 0;
                let has_tactic_pref_match = !tactic_prefer_servants.is_empty()
                    && valid_rows.iter().any(|(r, _, _, _)| {
                        tactic_prefer_servants
                            .iter()
                            .any(|want| servant_name_matches(&r.servant_name, want))
                    });
                let best_pick: Option<(&crate::support::SupportRow, i32, i32, u8)> =
                    if !valid_rows.is_empty() && !has_tactic_pref_match && !has_battle_script {
                        let mut sim_waves = self.quest_intel.upcoming_waves(&intel_key, 0);
                        if sim_waves.is_empty() && self.current_quest != intel_key {
                            sim_waves = self.quest_intel.upcoming_waves(&self.current_quest, 0);
                        }
                        if sim_waves.is_empty()
                            && self.config.nav_mode == crate::fsm::QuestNavMode::FreeFarm
                            && !self.config.farm_quest_keyword.trim().is_empty()
                        {
                            sim_waves = self
                                .quest_intel
                                .upcoming_waves(self.config.farm_quest_keyword.trim(), 0);
                        }
                        let acct = self.story_progress.active_account();
                        let cached_ids = self
                            .roster
                            .last_frontline_servant_ids(acct)
                            .unwrap_or([0, 0, 0]);
                        let own_s0 = if self.field_servants[0] > 0 {
                            self.field_servants[0]
                        } else {
                            cached_ids[0]
                        };
                        let own_s1 = if self.field_servants[1] > 0 {
                            self.field_servants[1]
                        } else {
                            cached_ids[1]
                        };
                        let has_own_frontline = own_s0 > 0 || own_s1 > 0;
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
                                sim_wave_count = waves.len();
                                let quest = SimQuest {
                                    name: intel_key.clone(),
                                    waves,
                                };
                                let rt = self.frontline_runtime_stats();
                                let my_frontline = [
                                    {
                                        let mut s = SimServant::new(own_s0, 50);
                                        s.runtime = rt[0];
                                        s
                                    },
                                    {
                                        let mut s = SimServant::new(own_s1, 50);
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
                                let mut ranked = evaluate_support_candidates(
                                    &quest,
                                    &my_frontline,
                                    &sim_cands,
                                    self.active_mystic_code(),
                                    &[11, 29],
                                );
                                if ordinary_gate {
                                    ranked.sort_by(|a, b| {
                                        b.win_rate.total_cmp(&a.win_rate)
                                            .then_with(|| a.avg_turns.total_cmp(&b.avg_turns))
                                    });
                                }
                                for r in &ranked {
                                    let (row, sc, _, form) = valid_rows[r.candidate_idx];
                                    seen_names.push(format!(
                                        "{}(sc={sc}/sim={:.0}%/{:.1}T/f{form})",
                                        row.servant_name,
                                        r.win_rate * 100.0,
                                        r.avg_turns
                                    ));
                                }
                                let sim_any_won = ranked.iter().any(|r| r.win_rate >= 0.01);
                                ranked.first().map(|top| {
                                    if sim_any_won || ordinary_gate {
                                        sim_top_perf = Some((top.win_rate, top.avg_turns));
                                        sim_note = format!(
                                            " sim={:.0}%/{:.1}T",
                                            top.win_rate * 100.0,
                                            top.avg_turns
                                        );
                                    } else {
                                        sim_note = " sim=blind".to_string();
                                    }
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

                let exhausted_search =
                    reached_bottom && self.support_refreshes >= self.support_cfg.max_list_refresh;
                // Plan A: scan at most 1 strict pass (`lv>=115 && np>=5 && sc>=175`), then relax
                // on the first refresh while remembering the highest score seen in Pass 0 so we
                // never settle for a weak Lv.100 card on Page 1 after skipping a stronger carry.
                let strict_carry_pass =
                    self.support_refreshes < self.support_cfg.max_list_refresh.min(1);
                let min_score = if exhausted_search {
                    1
                } else if !ordinary_gate && !reached_bottom
                    && self.support_refreshes == 1
                    && self.support_best_seen_score > SMART_PICK_THRESHOLD
                {
                    SMART_PICK_THRESHOLD.max((self.support_best_seen_score - 10).min(225))
                } else {
                    SMART_PICK_THRESHOLD
                };
                let (chosen, phase_tag) = if has_strict_tactic {
                    // Quest-tactic strict mode: NEVER degrade to a non-target servant.
                    // Pass 0 scans the full list for top-spec Lv.120 NP5 10/10/10 target;
                    // Refresh >= 1 relaxes level down to Lv.100 while still requiring exact
                    // target servant + NP5 + 10/10/10 (tolerating edge-clipped sk?).
                    let strict_min_lv = if self.support_refreshes == 0 { 120 } else { 100 };
                    let tag = if strict_min_lv >= 120 {
                        "tactic_strict_120"
                    } else {
                        "tactic_strict_100"
                    };
                    scroll_phase = Some(tag);
                    let best_strict = valid_rows
                        .iter()
                        .copied()
                        .filter(|&(row, _, _, _)| {
                            strict_tactic_row_qualifies(
                                row,
                                &tactic_prefer_servants,
                                strict_min_lv,
                                5,
                                [10, 10, 10],
                            )
                        })
                        .max_by_key(|&(row, sc, _, _)| (sc, std::cmp::Reverse(row.anchor_y)));
                    (best_strict, tag)
                } else if let (true, Some((wins, turns))) = (ordinary_gate, sim_top_perf) {
                    let (accept, tag) = sim_pick(wins, turns, sim_wave_count, strict_carry_pass, exhausted_search);
                    scroll_phase = Some(tag);
                    (best_pick.filter(|_| accept), tag)
                } else {
                    let script_wants_pure_support = script_hint
                        .as_ref()
                        .is_some_and(|h| h.allow_support_servant && !h.uses_np);
                    let picked = best_pick.filter(|&(row, sc, _, _)| {
                        if strict_carry_pass && !script_wants_pure_support {
                            if !is_instant_pick_carry(row, sc) {
                                return false;
                            }
                            // Physics-first gate: when we simulated this quest, only instant-pick
                            // a carry during Pass 0 if it actually clears fast (`<= waves + 1.5T`
                            // with >=95% win rate); otherwise keep scrolling for a faster carry.
                            if let Some((win_rate, avg_turns)) = sim_top_perf {
                                let fast_turn_cap = (sim_wave_count.max(1) as f64) + 1.5;
                                win_rate >= 0.95 && avg_turns <= fast_turn_cap
                            } else {
                                true
                            }
                        } else {
                            sc >= min_score
                        }
                    });
                    let tag = if ordinary_gate {
                        if strict_carry_pass { "no_sim_carry" } else { "no_sim_score" }
                    } else if strict_carry_pass {
                        "carry_115_np5"
                    } else {
                        "smart"
                    };
                    scroll_phase = Some(tag);
                    (picked, tag)
                };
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
                    let detail = format!(
                        "picked={} score={sc} id={sid} form={form}{sim_note} tab={active_tab} plan={} phase={phase_tag} mode={mode_tag} avoid_good={avoid_good} lv={:?} np={:?} sk={:?}",
                        row.servant_name, battle_plan.summary(), row.level, row.np_level, row.skills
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
                let resolve_target_sid = |name: &str| -> Option<i32> {
                    lookup_servant_id_by_ocr(name, &active_tab)
                        .or_else(|| lookup_servant_id_by_ocr(name, ""))
                };
                // Group multi-ascension aliases of the same servant (e.g. `雨之魔女梣` / `救世主梣` /
                // `水妃摩根` -> `#385`) into a single equivalence group so they are all matched on
                // Pass 0 and ranked jointly by `(np, lv, sk_sum)` instead of treating aliases as
                // post-refresh fallbacks.
                let mut target_groups: Vec<(Option<i32>, Vec<&str>)> = Vec::new();
                for &t in &targets {
                    let sid = resolve_target_sid(t);
                    if let Some(id) = sid {
                        if let Some((_, grp)) = target_groups.iter_mut().find(|(g_sid, _)| *g_sid == Some(id)) {
                            grp.push(t);
                            continue;
                        }
                    }
                    target_groups.push((sid, vec![t]));
                }
                let primary_only = self.support_refreshes == 0
                    && self.support_cfg.max_list_refresh > 0
                    && target_groups.len() > 1;
                let active_groups = if primary_only {
                    &target_groups[..1]
                } else {
                    &target_groups[..]
                };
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
                for (_, group) in active_groups {
                    let best = rows
                        .iter()
                        .filter(|row| {
                            group
                                .iter()
                                .any(|want| servant_name_matches(&row.servant_name, want))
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

        // Step 3: Scroll down until reaching the real bottom of this class tab's support list.
        if !reached_bottom {
            let (x1, y1) = self.support_cfg.scroll_start;
            let (x2, y2) = self.support_cfg.scroll_end;
            self.last_support_frame = Some(frame.clone());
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
                    "scroll={}/{} tab={active_tab}{phase_part} best_seen={} seen=[{}]",
                    self.support_scrolls,
                    self.support_cfg.max_scrolls_per_refresh,
                    self.support_best_seen_score,
                    seen_names.join(",")
                ),
            ));
        }

        // Step 4: Refresh support list ("列表更新" -> confirm "是") and retry before falling back.
        if self.support_refreshes < self.support_cfg.max_list_refresh {
            if self.config.skill_wait_ms > 0 {
                if let Some(last_at) = self.last_support_refresh_at {
                    let elapsed = last_at.elapsed();
                    if elapsed < Duration::from_secs(11) {
                        let rem = 11u64.saturating_sub(elapsed.as_secs());
                        return Ok((
                            "wait".into(),
                            None,
                            None,
                            format!(
                                "support_refresh_cooldown rem={rem}s tab={active_tab} bottom={}",
                                bottom_reason.unwrap_or("unknown")
                            ),
                        ));
                    }
                }
            }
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
            self.support_stagnant_scrolls = 0;
            self.last_support_frame = None;
            self.last_support_refresh_at = Some(Instant::now());
            return Ok((
                "refresh_support".into(),
                Some(pos),
                None,
                format!(
                    "refresh={}/{} prev_tab={active_tab} bottom={} phase={} seen=[{}]",
                    self.support_refreshes,
                    self.support_cfg.max_list_refresh,
                    bottom_reason.unwrap_or("unknown"),
                    scroll_phase.unwrap_or("manual"),
                    seen_names.join(",")
                ),
            ));
        }

        // Step 5: Fallback. Strict quest-tactic search NEVER picks a non-target servant.
        if has_strict_tactic {
            Ok((
                "support_target_not_found".into(),
                None,
                Some("support_target_not_found".into()),
                format!(
                    "strict_targets={:?} refreshes={}/{} seen=[{}]",
                    tactic_prefer_servants,
                    self.support_refreshes,
                    self.support_cfg.max_list_refresh,
                    seen_names.join(",")
                ),
            ))
        } else if self.support_cfg.fallback == "first" && !ordinary_gate {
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

        // User-pinned Mystic Code overrides automatic simulation selection.
        if let Some(target_id) = self.config.preferred_mystic_code_id {
            let owned_entry = owned.iter().find(|m| m.id == target_id);
            let target_level = owned_entry.map(|m| m.level).unwrap_or(1);
            let target_name = owned_entry
                .map(|m| m.name.as_str())
                .or_else(|| find_mystic_code(target_id).map(|m| m.name))
                .unwrap_or("指定礼装")
                .to_string();
            let cur_id = self
                .equipped_mystic_code
                .or_else(|| self.roster.equipped_mystic_code(account))
                .map(|(id, _)| id);
            if cur_id == Some(target_id) {
                self.equipped_mystic_code = Some((target_id, target_level));
                return Ok((
                    false,
                    format!("礼装锁定={target_name} Lv.{target_level}"),
                ));
            }
            let max_steps = owned.len().max(10) + 2;
            return match equip_mystic_code_from_formation(device, frame, target_id, max_steps)? {
                Some(equipped_id) => {
                    self.equipped_mystic_code = Some((equipped_id, target_level));
                    self.roster.set_equipped_mystic_code(account, equipped_id);
                    if let Some(path) = &self.roster_path {
                        let _ = self.roster.save(path);
                    }
                    Ok((
                        true,
                        format!("礼装切换(指定)={target_name} Lv.{target_level}"),
                    ))
                }
                None => Ok((false, format!("礼装未找到(指定)={target_name}"))),
            };
        }

        if owned.len() <= 1 {
            return Ok((false, String::new()));
        }

        let mut quest_key = if self.current_quest == "default" {
            self.story_progress
                .current()
                .map(|(_, q, _)| q.name.clone())
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    (self.config.nav_mode == crate::fsm::QuestNavMode::FreeFarm
                        && !self.config.farm_quest_keyword.trim().is_empty())
                    .then(|| self.config.farm_quest_keyword.trim().to_string())
                })
                .unwrap_or_else(|| self.current_quest.clone())
        } else {
            self.current_quest.clone()
        };
        let mut upcoming = self.quest_intel.upcoming_waves(&quest_key, 0);
        if upcoming.is_empty()
            && self.config.nav_mode == crate::fsm::QuestNavMode::FreeFarm
            && !self.config.farm_quest_keyword.trim().is_empty()
        {
            let kw = self.config.farm_quest_keyword.trim().to_string();
            let kw_waves = self.quest_intel.upcoming_waves(&kw, 0);
            if !kw_waves.is_empty() {
                quest_key = kw;
                upcoming = kw_waves;
            }
        }
        if upcoming.is_empty() {
            return Ok((false, format!("礼装跳过(无波次情报: {quest_key})")));
        }
        let enemy_class = self.quest_intel.dominant_enemy_class(&quest_key).unwrap_or(0);
        let waves: Vec<Vec<SimEnemy>> = upcoming
            .into_iter()
            .enumerate()
            .filter_map(|(w_idx, hps)| {
                let ens: Vec<SimEnemy> = hps
                    .into_iter()
                    .enumerate()
                    .filter(|&(_, hp)| hp > 0)
                    .map(|(e_i, hp)| {
                        SimEnemy::new(format!("W{}-E{}", w_idx + 1, e_i + 1), enemy_class, hp, 4)
                    })
                    .collect();
                if ens.is_empty() { None } else { Some(ens) }
            })
            .collect();
        if waves.is_empty() {
            return Ok((false, format!("礼装跳过(波次为空: {quest_key})")));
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
                    .or_else(|| self.roster.last_frontline_servant_id(account, i, slot))
                    .unwrap_or(0);
            }
        }
        if sids.iter().any(|&id| id <= 0) {
            return Ok((false, format!("礼装跳过(未识别从者: {sids:?})")));
        }

        let party: [SimServant; 3] = std::array::from_fn(|i| {
            let hp = self.frontline_stats[i].hp.unwrap_or(14_000);
            let start_np = rt[i].ce_effect.start_np;
            SimServant::new(sids[i], start_np)
                .with_hp(hp, hp)
                .with_runtime(rt[i])
        });
        let quest = SimQuest {
            name: quest_key,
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
            .map(|s| s.score);
        let best_name = find_mystic_code(best.mc_id).map_or("未知礼装", |m| m.name);

        if cur_id == Some(best.mc_id) || cur_score.is_some_and(|score| best.score <= score) {
            return Ok((
                false,
                format!("礼装保持={best_name} Lv.{} ({:.1}T)", best.level, best.avg_turns),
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
                        "礼装切换={} Lv.{} ({:.1}T)",
                        best_name, best.level, best.avg_turns
                    ),
                ))
            }
            None => Ok((false, format!("礼装未找到={best_name}"))),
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

/// Tier-3 structural fallback on `Home`: when both the `下一个` badge (OCR + masked template)
/// and `story_progress` chapter-name match fail after scrolling exhausts, pick the topmost
/// fully visible, uncompleted main-story chapter banner in the right column.
///
/// Explicitly excludes:
/// - `迦勒底之门`, `冠位戴冠战`, and rotating promo/event banners (`举办期间`/`活动时间`/`剩余`/`开幕`/`应援`);
/// - already-cleared banners showing `-完成-` (`完成`) in their vertical band `[cy - 45, cy + 125]`;
/// - bottom-edge clipped banners (`cy > 565`), where `-完成-` may be scrolled out of view.
pub fn find_uncompleted_main_chapter_in_home_ocr(boxes: &[OcrBox]) -> Option<((i32, i32), String)> {
    const MAIN_MARKERS: &[&str] = &[
        "特异点",
        "亚种特异点",
        "终局特异点",
        "Lostbelt",
        "异闻带",
        "奏章",
        "OrdealCall",
        "终章",
        "永久冻土",
        "无间冰焰",
        "人智统合",
        "创世灭亡",
        "人类裁决",
        "不可逆废弃",
    ];
    const BAD_SELF: &[&str] = &[
        "迦勒底之门",
        "ChaldeaGate",
        "冠位戴冠",
        "GrandDuel",
        "限时活动",
        "举办期间",
        "活动时间",
        "剩余",
        "开幕",
        "应援",
        "完成",
        "前往最新记录",
        "添加小助手",
        "领取见面礼",
        "活动报酬",
        "交换道具",
        "菜单",
        "游玩最多可得",
    ];
    const BAD_BAND: &[&str] = &["完成", "举办期间", "活动时间", "开幕", "领取见面礼", "限时活动"];

    let compact = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '•' | '-' | '—' | '–'))
            .collect()
    };

    let mut best: Option<(i32, (i32, i32), String)> = None;
    for b in boxes {
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if cx < 620.0 || !(115.0..=565.0).contains(&cy) {
            continue;
        }
        let text = compact(&b.text);
        if text.is_empty() || BAD_SELF.iter().any(|k| text.contains(k)) {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        let is_main = MAIN_MARKERS
            .iter()
            .any(|m| text.contains(m) || lower.contains(&m.to_ascii_lowercase()));
        if !is_main {
            continue;
        }
        let band_bad = boxes.iter().any(|other| {
            let ocx = 0.5 * (other.x0 + other.x1);
            let ocy = 0.5 * (other.y0 + other.y1);
            if ocx < 600.0 || ocy > cy + 125.0 {
                return false;
            }
            let ot = compact(&other.text);
            // A `-完成-` badge sits at the bottom of its own banner (~80..120px below its top header),
            // never above the next banner's header; keep promo checks slightly wider vertically.
            if ot.contains("完成") && ocy >= cy - 5.0 {
                return true;
            }
            ocy >= cy - 45.0 && BAD_BAND.iter().any(|k| *k != "完成" && ot.contains(k))
        });
        if band_bad {
            continue;
        }
        let tap_x = (cx as i32).clamp(760, 1060);
        let tap_y = if text.contains("特异点") || text.contains("亚种") {
            (cy.round() as i32 + 45).clamp(160, 560)
        } else {
            (cy.round() as i32).clamp(160, 560)
        };
        let key_y = cy.round() as i32;
        if best.as_ref().is_none_or(|(by, _, _)| key_y < *by) {
            best = Some((key_y, (tap_x, tap_y), b.text.trim().to_string()));
        }
    }
    best.map(|(_, pos, label)| (pos, label))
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

/// Locate any top-left map exit button (`管理室` / `返回`) on `StoryMap`.
pub fn find_map_exit_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_home_exit_in_ocr(boxes).or_else(|| {
        boxes.iter().find_map(|b| {
            let t = b.text.trim();
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            if cx < 260.0 && cy < 120.0 && t.contains("返回") {
                Some((cx.round() as i32, cy.round() as i32))
            } else {
                None
            }
        })
    })
}

/// Locate a specific right-hand banner on `Home` (safe band `x >= 480, y: 95..585`,
/// clamped safely above the bottom-right `菜单` button).
pub fn find_home_banner_in_ocr(
    boxes: &[OcrBox],
    zh_keywords: &[&str],
    en_keywords_lower: &[&str],
    exclude: &[&str],
) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        if exclude.iter().any(|bad| t.contains(bad)) {
            return None;
        }
        let lower = t.to_ascii_lowercase();
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        let matched = zh_keywords.iter().any(|k| t.contains(k))
            || en_keywords_lower.iter().any(|k| lower.contains(k));
        if cx >= 480.0 && (95.0..=585.0).contains(&cy) && matched {
            Some(((cx as i32).clamp(680, 1080), (cy as i32).clamp(115, 560)))
        } else {
            None
        }
    })
}

/// Locate the `迦勒底之门` / `Chaldea Gate` banner in the right chapter list on `Home`.
pub fn find_chaldea_gate_in_home_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_home_banner_in_ocr(boxes, &["迦勒底之门"], &["chaldea gate"], &[])
}

/// Locate the `冠位戴冠战` / `Grand Duel` banner in the right chapter list on `Home`.
pub fn find_grand_duel_in_home_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_home_banner_in_ocr(
        boxes,
        &["冠位戴冠"],
        &["grand duel"],
        &["活动", "说明", "公告", "举办期间"],
    )
}

/// Infer whether `Home`'s right list should scroll UP (`Some(true)`, drag top->bottom) or DOWN
/// (`Some(false)`, drag bottom->top) to bring `迦勒底之门` into view.
pub fn home_scroll_prefers_up_for_chaldea_gate(boxes: &[OcrBox]) -> Option<bool> {
    const BELOW_GATE: &[&str] = &[
        "冠位戴冠",
        "主线记录",
        "主线物语",
        "Lostbelt",
        "Ordeal Call",
        "奏章",
        "特异点",
        "亚种",
        "序/2018",
        "永久冻土",
        "无间冰焰",
        "人智统合",
        "创世灭亡",
        "人类裁决",
        "不可逆废弃",
    ];
    const ABOVE_GATE: &[&str] = &[
        "限时活动",
        "命运冠位战牌",
        "活动举办时间",
        "举办期间",
        "终章",
    ];
    let right: Vec<&str> = boxes
        .iter()
        .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0 && (80.0..=640.0).contains(&b.cy()))
        .map(|b| b.text.trim())
        .collect();
    if right
        .iter()
        .any(|t| BELOW_GATE.iter().any(|k| t.contains(k)))
    {
        return Some(true);
    }
    if right
        .iter()
        .any(|t| ABOVE_GATE.iter().any(|k| t.contains(k)))
    {
        return Some(false);
    }
    None
}

/// Infer whether `Home`'s right list should scroll UP (`Some(true)`) or DOWN (`Some(false)`)
/// to bring `冠位戴冠战` (sits below `迦勒底之门` and above `Ordeal Call` / `主线记录`) into view.
pub fn home_scroll_prefers_up_for_grand_duel(boxes: &[OcrBox]) -> Option<bool> {
    const BELOW_DUEL: &[&str] = &[
        "主线记录",
        "主线物语",
        "Lostbelt",
        "Ordeal Call",
        "奏章",
        "特异点",
        "亚种",
        "序/2018",
        "永久冻土",
        "无间冰焰",
        "人智统合",
        "创世灭亡",
        "人类裁决",
        "不可逆废弃",
    ];
    const ABOVE_DUEL: &[&str] = &[
        "迦勒底之门",
        "Chaldea Gate",
        "限时活动",
        "举办期间",
        "终章",
    ];
    let right: Vec<&str> = boxes
        .iter()
        .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0 && (80.0..=640.0).contains(&b.cy()))
        .map(|b| b.text.trim())
        .collect();
    if right
        .iter()
        .any(|t| BELOW_DUEL.iter().any(|k| t.contains(k)))
    {
        return Some(true);
    }
    if right
        .iter()
        .any(|t| ABOVE_DUEL.iter().any(|k| t.contains(k)))
    {
        return Some(false);
    }
    None
}

/// Locate the `强化任务` (`want_rankup = true`) or `幕间物语` (`want_rankup = false`) banner
/// inside `Screen::ChaldeaGate` within the safe non-occluded band (`y: 115..555`).
pub fn find_chaldea_category_banner(boxes: &[OcrBox], want_rankup: bool) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let lower = t.to_ascii_lowercase();
        let cx = 0.5 * (b.x0 + b.x1);
        let cy = 0.5 * (b.y0 + b.y1);
        if cx < 520.0 || !(115.0..=555.0).contains(&cy) {
            return None;
        }
        let matched = if want_rankup {
            t.contains("强化任务") || lower.contains("rank up") || lower.contains("rankup")
        } else {
            t.contains("幕间物语") || lower.contains("interlude")
        };
        matched.then(|| ((cx as i32).clamp(680, 1080), (cy as i32).clamp(135, 545)))
    })
}

/// Infer scroll direction inside `Screen::ChaldeaGate` (`Some(true)` = scroll UP / drag top->bottom;
/// `Some(false)` = scroll DOWN / drag bottom->top) based on FGO's vertical banner order:
/// Trial Quest -> `每日任务` -> `幕间物语` -> `强化任务` -> `进阶关卡`.
pub fn chaldea_gate_scroll_prefers_up(boxes: &[OcrBox], want_rankup: bool) -> Option<bool> {
    let right: Vec<(&str, f64)> = boxes
        .iter()
        .filter(|b| 0.5 * (b.x0 + b.x1) >= 500.0 && (95.0..=660.0).contains(&b.cy()))
        .map(|b| (b.text.trim(), b.cy()))
        .collect();
    let is_top_event_or_daily = |t: &str| {
        let lower = t.to_ascii_lowercase();
        t.contains("每日任务")
            || t.contains("测试关卡")
            || t.contains("魔术礼装任务")
            || t.contains("纪念关卡")
            || t.contains("举办期间")
            || t.contains("限时")
            || lower.contains("daily")
            || lower.contains("trial")
            || lower.contains("mystic code")
            || lower.contains("arcade")
    };
    if want_rankup {
        if right
            .iter()
            .any(|(t, cy)| *cy < 450.0 && (t.contains("进阶关卡") || t.to_ascii_lowercase().contains("advanced")))
        {
            return Some(true);
        }
        if right
            .iter()
            .any(|(t, _)| t.contains("幕间物语") || is_top_event_or_daily(t))
        {
            return Some(false);
        }
    } else {
        if right.iter().any(|(t, _)| {
            t.contains("强化任务")
                || t.contains("进阶关卡")
                || t.to_ascii_lowercase().contains("rank up")
                || t.to_ascii_lowercase().contains("advanced")
        }) {
            return Some(true);
        }
        if right.iter().any(|(t, _)| is_top_event_or_daily(t)) {
            return Some(false);
        }
    }
    None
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

/// Returns `true` for countdown labels like `"剩余128日"`, `"縣余16日"`, or `"14小时"`
/// so OCR typos on the leading `"剩"` never leak HUD timers as map spot names.
pub fn is_countdown_label(text: &str) -> bool {
    let mut chars = text.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch.is_ascii_digit() {
            while let Some(&(_, next_ch)) = chars.peek() {
                if next_ch.is_ascii_digit() {
                    chars.next();
                } else {
                    break;
                }
            }
            if let Some(&(rest_idx, _)) = chars.peek() {
                let rest = text[rest_idx..].trim_start();
                if rest.starts_with('日')
                    || rest.starts_with('天')
                    || rest.starts_with("小时")
                    || rest.starts_with("分钟")
                {
                    return true;
                }
            }
        }
    }
    false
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
        "限时", "限日", "冠位", "开幕", "应援", "任务",
    ];
    let (ax, ay) = anchor;
    let mut best: Option<(i32, (i32, i32), String)> = None;
    for b in boxes {
        let text = b.text.trim();
        if text.is_empty()
            || IGNORE_UI.iter().any(|&w| text.contains(w))
            || is_countdown_label(text)
        {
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
        // Exclude bottom-left Master/Gift/Mission HUD (`限时` red banner, `剩余16日` bubble, etc.).
        if (cx <= 375 && cy >= 585) || ((375..=635).contains(&cx) && cy >= 550) {
            continue;
        }
        let dx = (cx - ax).abs();
        let dy = cy - ay;
        if dx > 65 || !(65..=340).contains(&dy) {
            continue;
        }
        let cost = dx * 3 + (dy - 185).abs();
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
            // Exclude Master/Gift/Mission HUD (bottom-left/center-left) and 菜单 button (bottom-right).
            if (abs_cx < 540 && abs_cy > 460)
                || ((540..=635).contains(&abs_cx) && abs_cy >= 520)
                || (abs_cx > 1060 && abs_cy > 550)
            {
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
        "限时", "限日", "冠位", "开幕", "应援", "任务",
    ];
    if badges.is_empty() {
        return None;
    }
    let mut best: Option<(i32, (i32, i32), String)> = None;
    for b in boxes {
        let text = b.text.trim();
        if text.is_empty()
            || IGNORE_UI.iter().any(|&w| text.contains(w))
            || is_countdown_label(text)
        {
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
        if !(80..=670).contains(&cy)
            || (cx < 400 && cy > 500)
            || ((375..=635).contains(&cx) && cy >= 550)
            || (cx > 1060 && cy > 550)
        {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vision_ocr::ocr_image_logical;

    fn bx(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.into(),
            x0,
            y0,
            x1,
            y1,
            score: 0.99,
        }
    }

    #[test]
    fn uncompleted_main_chapter_skips_completed_promo_grand_duel_and_clipped_cards() {
        // Synthetic cleared chapter above an uncompleted one, plus promo carousel and clipped bottom card.
        let boxes = vec![
            bx("终章", 820.0, 120.0, 910.0, 165.0),
            bx("开幕", 980.0, 120.0, 1080.0, 165.0),
            bx("迦勒底之门", 760.0, 225.0, 980.0, 270.0),
            bx("冠位戴冠战", 760.0, 310.0, 990.0, 360.0),
            bx("第一特异点", 1040.0, 355.0, 1160.0, 385.0),
            bx("-完成-", 680.0, 445.0, 770.0, 475.0),
            bx("第二特异点", 670.0, 470.0, 795.0, 495.0),
            bx("特异点F", 670.0, 610.0, 770.0, 640.0),
            // Left HUD mission text mentioning 剩余 / 第2部 must not suppress right-side cards.
            bx("剩余 7日", 480.0, 495.0, 560.0, 520.0),
        ];
        let hit = find_uncompleted_main_chapter_in_home_ocr(&boxes).expect("expected septem");
        assert_eq!(hit.1, "第二特异点");
        assert!((760..=1060).contains(&hit.0.0));
        assert!((510..=555).contains(&hit.0.1));

        // When only cleared chapters, Chaldea Gate, and Grand Duel remain visible -> None.
        let only_bad = vec![
            bx("迦勒底之门", 760.0, 225.0, 980.0, 270.0),
            bx("冠位戴冠战", 760.0, 310.0, 990.0, 360.0),
            bx("第一特异点", 1040.0, 390.0, 1160.0, 420.0),
            bx("-完成-", 680.0, 490.0, 770.0, 520.0),
        ];
        assert_eq!(find_uncompleted_main_chapter_in_home_ocr(&only_bad), None);
    }

    #[test]
    fn uncompleted_main_chapter_regression_on_real_home_fixtures() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cases = [
            ("artifacts/raw/33_home_septem_next.png", "特异点"),
            ("artifacts/raw/32_login_shop_home.png", "特异点"),
            ("artifacts/raw/home_grand_duel.png", "终"),
            ("artifacts/raw/02_chapter.png", "第五特异点"),
        ];
        for (rel, expected_sub) in cases {
            let p = root.join(rel);
            if !p.is_file() {
                continue;
            }
            let raw = image::open(&p).expect(rel).to_rgb8();
            let logical = if raw.dimensions() == (1280, 720) {
                raw
            } else {
                image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle)
            };
            let boxes = ocr_image_logical(&logical);
            let hit = find_uncompleted_main_chapter_in_home_ocr(&boxes)
                .unwrap_or_else(|| panic!("expected uncompleted main chapter on {rel}"));
            let compact: String = hit.1.chars().filter(|c| !c.is_whitespace()).collect();
            assert!(
                compact.contains(expected_sub),
                "{rel}: got {hit:?}, expected substring {expected_sub}"
            );
            eprintln!("tier3_home {rel}: {hit:?}");
        }
    }
}
