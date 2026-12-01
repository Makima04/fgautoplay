//! Map navigation, Support selection, and pre-battle optimal Mystic Code switching.

use std::thread;
use std::time::Duration;

use fgo_battle::{
    SimEnemy, SimQuest, SimServant, evaluate_mystic_codes, find_mystic_code,
    lookup_servant_id_by_ocr,
};
use fgo_device::{DeviceIo, LOGIC_HEIGHT};
use image::RgbImage;

use super::SceneRunner;
use crate::fsm::FlowState;
use crate::mystic_code::equip_mystic_code_from_formation;
use crate::support::{
    SUPPORT_REFRESH_POS, is_support_class_selected, servant_name_matches, support_class_tab_pos,
};
use crate::vision_ocr::OcrBox;

impl SceneRunner {
    pub(super) fn step_support(
        &mut self,
        frame: &RgbImage,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError>
    {
        // Step 1: Switch to the configured class filter tab (e.g. berserker / caster) and verify
        // its cyan selection glow on subsequent ticks (up to 3 attempts) so clicks swallowed by
        // screen fade-in transitions automatically recover instead of locking onto the wrong tab.
        const MAX_SUPPORT_CLASS_ATTEMPTS: u32 = 3;
        if let Some(pos) = support_class_tab_pos(&self.support_cfg.class_filter) {
            if is_support_class_selected(frame, &self.support_cfg.class_filter) {
                self.support_class_attempts = MAX_SUPPORT_CLASS_ATTEMPTS;
            } else if self.streak == 1 && self.support_class_attempts == 0 {
                // First frame entering Support often overlaps the list fade-in animation,
                // swallowing an immediate class-tab tap. Wait 1 tick before tapping.
                return Ok((
                    "wait".into(),
                    None,
                    None,
                    format!("support_fadein_wait class={}", self.support_cfg.class_filter),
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
                        "class={} tap={pos:?} attempt={}/{}",
                        self.support_cfg.class_filter,
                        self.support_class_attempts,
                        MAX_SUPPORT_CLASS_ATTEMPTS
                    ),
                ));
            }
        }

        // Step 2: OCR current visible support rows and dynamically prioritize single-target
        // Berserker Castoria on all-single-enemy quests vs AoE Summer Ibuki on multi-enemy quests.
        let single_enemy_quest = self
            .story_progress
            .is_current_single_enemy_only()
            .or_else(|| self.quest_intel.is_single_enemy_only(&self.current_quest));
        let mut targets = self.support_cfg.target_names();
        let mode_tag = match single_enemy_quest {
            Some(true) => {
                targets.sort_by_key(|name| if name.contains("阿尔托莉雅") { 0u8 } else { 1 });
                "single_enemy"
            }
            Some(false) => {
                targets.sort_by_key(|name| if name.contains("伊吹") { 0u8 } else { 1 });
                "multi_enemy"
            }
            None => "default",
        };

        // Two-phase priority search:
        // - Phase 0 (`support_refreshes == 0`): scan the entire initial list strictly for the
        //   primary target (`targets[0]`) so a secondary fallback on Page 1 never hijacks a
        //   primary target sitting on Page 2+.
        // - Phase 1 (`support_refreshes >= 1`, or when refreshes are disabled / only 1 target):
        //   allow secondary targets in priority order after refreshing once.
        let primary_only = self.support_refreshes == 0
            && self.support_cfg.max_list_refresh > 0
            && targets.len() > 1;
        let active_targets: &[&str] = if primary_only {
            &targets[..1]
        } else {
            &targets
        };
        let phase_tag = if primary_only { "primary" } else { "fallback" };

        let mut seen_names = Vec::new();
        if let Some(ocr) = &mut self.support_ocr {
            let rows = ocr.read_rows(frame);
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
                    self.picked_support_id = lookup_servant_id_by_ocr(&row.servant_name, "");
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

        // Step 3: Scroll down to inspect more rows in this class tab.
        if self.support_scrolls < self.support_cfg.max_scrolls_per_refresh {
            let (x1, y1) = self.support_cfg.scroll_start;
            let (x2, y2) = self.support_cfg.scroll_end;
            device.swipe(x1, y1, x2, y2, self.support_cfg.scroll_duration_ms)?;
            self.support_scrolls += 1;
            return Ok((
                "scroll_support".into(),
                None,
                None,
                format!(
                    "scroll={} phase={phase_tag} seen=[{}]",
                    self.support_scrolls,
                    seen_names.join(",")
                ),
            ));
        }

        // Step 4: Refresh support list ("列表更新") and retry before falling back.
        if self.support_refreshes < self.support_cfg.max_list_refresh {
            let pos = SUPPORT_REFRESH_POS;
            device.tap(pos.0, pos.1)?;
            self.support_refreshes += 1;
            self.support_scrolls = 0;
            return Ok((
                "refresh_support".into(),
                Some(pos),
                None,
                format!(
                    "refresh={}/{} next_phase=fallback",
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

/// Locate the floating "下一个" / "NEXT" story indicator directly from full-frame OCR boxes.
pub fn find_next_arrow_in_ocr(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        let t = b.text.trim();
        let cy = 0.5 * (b.y0 + b.y1);
        if (50.0..=560.0).contains(&cy)
            && (t.contains("下一个") || t.eq_ignore_ascii_case("NEXT"))
        {
            Some(((0.5 * (b.x0 + b.x1)).round() as i32, cy.round() as i32))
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
