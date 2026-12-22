//! Offline semantic action reconstructor for raw manual battle recordings.
//!
//! Converts raw `(pre_tap_frame, lx, ly)` events and passive turn keyframes into structured
//! `RecordedBattleSession` turns with:
//! - Vision OCR numeric HUD (Wave, Enemy HP, Servant HP/NP, Crit Stars)
//! - Servant ID identification & skill cooldown synchronization
//! - Multi-step FGO modal folding (ServantSkill + confirm/cancel/ally target, MasterSkill +
//!   OrderChange, EnemyTarget, Attack, PeekCards, 3-card SelectCards)
//! - Cross-turn observed outcome deltas (damage dealt, NP refund, stars gained, wave clear).

use std::path::Path;

use fgo_battle::{UNKNOWN, find_exact_profile};
use fgo_detect::{
    CARD_PORTRAIT_DIM, Detect, SKILL_ICON_CENTERS, capture_field_servant_portraits, cardstrip,
};
use fgo_device::{ENEMY_KEYS, SKILL_KEYS, key_pos};
use image::RgbImage;

use super::types::{
    KeyframeKind, RawRecordingManifest, RawTapEvent, RecordedBattleSession, RecordedEnemyState,
    RecordedHand, RecordedServantState, RecordedTurn, RecordedTurnOutcome, RecordedTurnState,
    SemanticAction, load_raw_manifest, now_unix_secs,
};
use crate::formation::{
    CeTemplateBank, RosterCache, read_frontline_stats, read_frontline_stats_with_ce,
};
use crate::loop_runner::battle_exec::parse_skill_modal_cooldown;
use crate::loop_runner::battle_vision::ocr_enemy_class_slot;
use crate::card_owner::OwnerTracker;
use crate::field_identity::{self, IdentityHint};
use crate::ocr_rois::{OcrRoiConfig, read_battle_numeric_hud_batched};
use crate::ocr_screen::has_command_back_button;
use crate::vision_ocr::{NumericOcrMode, ocr_int_roi, ocr_roi, parse_int_digits};

const COMMAND_BACK_POS: (i32, i32) = (1150, 658);

/// Classified UI context of a pre-tap frame during semantic action reconstruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapScreenKind {
    BattleSkill,
    SkillConfirmModal { cooldown_ocr: Option<u8> },
    AllyTargetModal { living_slots: Vec<usize> },
    OrderChangeModal,
    BattleCommand,
    BattleResult,
    BattleDefeat,
    Other(String),
}

impl TapScreenKind {
    pub fn label(&self) -> String {
        match self {
            TapScreenKind::BattleSkill => "BATTLE_SKILL".into(),
            TapScreenKind::SkillConfirmModal { .. } => "SKILL_CONFIRM".into(),
            TapScreenKind::AllyTargetModal { .. } => "ALLY_TARGET".into(),
            TapScreenKind::OrderChangeModal => "ORDER_CHANGE".into(),
            TapScreenKind::BattleCommand => "BATTLE_COMMAND".into(),
            TapScreenKind::BattleResult => "RESULT".into(),
            TapScreenKind::BattleDefeat => "DEFEAT".into(),
            TapScreenKind::Other(s) => s.clone(),
        }
    }
}

/// Abstract tap paired with its classified pre-tap UI context (enables pure unit testing
/// of the multi-step modal folding state machine without requiring PNGs on disk).
#[derive(Debug, Clone)]
pub struct ClassifiedTap {
    pub seq: usize,
    pub ts_ms: u64,
    pub lx: i32,
    pub ly: i32,
    pub is_swipe: bool,
    pub screen: TapScreenKind,
    pub game_turn: Option<u32>,
    pub pre_frame_file: Option<String>,
}

/// Reconstructed action stream for a single combat turn before/after HUD attachment.
#[derive(Debug, Clone, Default)]
pub struct FoldedTurn {
    pub game_turn: Option<u32>,
    pub actions: Vec<SemanticAction>,
    pub raw_tap_seqs: Vec<usize>,
    pub first_skill_frame: Option<String>,
    pub cooldown_frame: Option<String>,
    pub first_command_frame: Option<String>,
    pub attack_frame: Option<String>,
    pub start_ts_ms: u64,
    pub end_ts_ms: u64,
}

#[derive(Debug, Clone)]
enum PendingModalSkill {
    Servant {
        servant: usize,
        skill: usize,
        cooldown_ocr: Option<u8>,
    },
    Master {
        skill: usize,
        oc_front: Option<usize>,
        oc_back: Option<usize>,
    },
}

/// Map a logical tap `(lx, ly)` on `BattleSkill` to a servant skill `(servant, skill)`.
pub fn hit_servant_skill(lx: i32, ly: i32) -> Option<(usize, usize)> {
    for s in 0..3 {
        for k in 0..3 {
            let (cx, cy) = key_pos(SKILL_KEYS[s][k])?;
            if (lx - cx).abs() <= 42 && (ly - cy).abs() <= 44 {
                return Some((s, k));
            }
        }
    }
    None
}

/// Map a logical tap `(lx, ly)` to the Master Skill drawer toggle `Q`.
pub fn hit_master_drawer(lx: i32, ly: i32) -> bool {
    let (cx, cy) = key_pos("Q").unwrap_or((1200, 317));
    (lx - cx).abs() <= 48 && (ly - cy).abs() <= 48
}

/// Map a logical tap `(lx, ly)` to Master Skill `0..3` (`W/E/R`).
pub fn hit_master_skill(lx: i32, ly: i32) -> Option<usize> {
    for (idx, key) in ["W", "E", "R"].iter().enumerate() {
        let (cx, cy) = key_pos(key)?;
        if (lx - cx).abs() <= 42 && (ly - cy).abs() <= 46 {
            return Some(idx);
        }
    }
    None
}

/// Map a logical tap `(lx, ly)` on `BattleSkill` to the `ATTACK` button.
pub fn hit_attack_button(lx: i32, ly: i32) -> bool {
    (1030..=1240).contains(&lx) && (500..=700).contains(&ly)
}

/// Map a logical tap `(lx, ly)` on `BattleSkill` to front enemy target `0..3`.
pub fn hit_enemy_target(lx: i32, ly: i32) -> Option<usize> {
    if !(12..=112).contains(&ly) || !(70..=740).contains(&lx) {
        return None;
    }
    (0..3)
        .filter_map(|idx| {
            let (cx, _) = key_pos(ENEMY_KEYS[idx])?;
            let dx = (lx - cx).abs();
            (dx <= 105).then_some((idx, dx))
        })
        .min_by_key(|&(_, dx)| dx)
        .map(|(idx, _)| idx)
}

/// Map a logical tap `(lx, ly)` on the `请选择对象` modal to a 1-based ally slot (`1..=3`),
/// or `None` when tapping cancel/outside.
/// Exact inverse of `battle_exec::resolve_ally_modal_tap` for 1, 2, or 3 living servants.
pub fn hit_ally_target_modal(lx: i32, ly: i32, living_slots: &[usize]) -> Option<usize> {
    if !(220..=555).contains(&ly) || !(140..=1140).contains(&lx) {
        return None;
    }
    let slots: Vec<usize> = if living_slots.is_empty() {
        vec![0, 1, 2]
    } else {
        living_slots.to_vec()
    };
    let chosen_slot = match slots.len() {
        1 => slots[0],
        2 => {
            if (lx - 480).abs() <= (lx - 800).abs() {
                slots[0]
            } else {
                slots[1]
            }
        }
        _ => {
            const CENTERS: [i32; 3] = [320, 640, 950];
            let idx = (0..3).min_by_key(|&i| (lx - CENTERS[i]).abs()).unwrap_or(0);
            slots.get(idx).copied().unwrap_or(idx)
        }
    };
    Some(chosen_slot + 1)
}

/// Map a logical tap `(lx, ly)` on `BattleCommand` to a card key (`'1'..='5'` or `'6'..='8'`).
pub fn hit_command_card(lx: i32, ly: i32) -> Option<char> {
    // NP cards 6/7/8 sit on the upper row around y=203.
    if (85..=330).contains(&ly) && (305..=975).contains(&lx) {
        const NP_KEYS: [(char, i32); 3] = [('6', 431), ('7', 651), ('8', 845)];
        return NP_KEYS
            .iter()
            .min_by_key(|&&(_, cx)| (lx - cx).abs())
            .map(|&(ch, _)| ch);
    }
    // Normal command cards 1..5 sit on the lower row around y=440.
    if (335..=645).contains(&ly) && (60..=1225).contains(&lx) {
        const CARD_KEYS: [(char, i32); 5] =
            [('1', 185), ('2', 399), ('3', 649), ('4', 875), ('5', 1101)];
        return CARD_KEYS
            .iter()
            .filter(|&&(_, cx)| (lx - cx).abs() <= 112)
            .min_by_key(|&&(_, cx)| (lx - cx).abs())
            .map(|&(ch, _)| ch);
    }
    None
}

pub fn hit_command_back(lx: i32, ly: i32) -> bool {
    (lx - COMMAND_BACK_POS.0).abs() <= 95 && (ly - COMMAND_BACK_POS.1).abs() <= 60
}

/// Fold a chronological stream of classified taps into turn-grouped semantic actions.
pub fn fold_classified_taps(taps: &[ClassifiedTap]) -> Vec<FoldedTurn> {
    let mut turns: Vec<FoldedTurn> = Vec::new();
    let mut cur = FoldedTurn::default();
    let mut pending_skill: Option<PendingModalSkill> = None;
    let mut master_drawer_open = false;
    let mut in_progress_cards: Vec<char> = Vec::new();

    let flush_pending_unconfirmed =
        |pending: &mut Option<PendingModalSkill>, actions: &mut Vec<SemanticAction>| {
            if let Some(p) = pending.take() {
                match p {
                    PendingModalSkill::Servant {
                        servant,
                        skill,
                        cooldown_ocr,
                    } => {
                        actions.push(SemanticAction::ServantSkill {
                            servant,
                            skill,
                            target: None,
                            cooldown_ocr,
                            cancelled: false,
                        });
                    }
                    PendingModalSkill::Master {
                        skill,
                        oc_front,
                        oc_back,
                    } => {
                        let oc = oc_front.zip(oc_back);
                        actions.push(SemanticAction::MasterSkill {
                            skill,
                            target: None,
                            order_change: oc,
                            cancelled: false,
                        });
                    }
                }
            }
        };

    let finish_turn = |turns: &mut Vec<FoldedTurn>, cur: &mut FoldedTurn| {
        if !cur.actions.is_empty() || !cur.raw_tap_seqs.is_empty() {
            turns.push(std::mem::take(cur));
        }
    };

    for tap in taps {
        if tap.is_swipe {
            continue;
        }
        if matches!(
            tap.screen,
            TapScreenKind::BattleResult | TapScreenKind::BattleDefeat
        ) {
            flush_pending_unconfirmed(&mut pending_skill, &mut cur.actions);
            if !in_progress_cards.is_empty() {
                cur.actions.push(SemanticAction::SelectCards {
                    cards: std::mem::take(&mut in_progress_cards),
                });
            }
            finish_turn(&mut turns, &mut cur);
            continue;
        }

        if cur.start_ts_ms == 0 && !matches!(tap.screen, TapScreenKind::Other(_)) {
            cur.start_ts_ms = tap.ts_ms;
        }
        // Align turn boundaries strictly to FGO's real `回合数 N` counter whenever available.
        if let Some(gt) = tap.game_turn {
            if let Some(cur_gt) = cur.game_turn {
                // The intro and status overlays show 0回合 or a noisy counter.
                // Taps on the background and changes of target cannot consume a turn.
                if gt > cur_gt && (cur.first_command_frame.is_some() || !in_progress_cards.is_empty()) {
                    flush_pending_unconfirmed(&mut pending_skill, &mut cur.actions);
                    if !in_progress_cards.is_empty() {
                        cur.actions.push(SemanticAction::SelectCards {
                            cards: std::mem::take(&mut in_progress_cards),
                        });
                    }
                    finish_turn(&mut turns, &mut cur);
                    cur.start_ts_ms = tap.ts_ms;
                    cur.game_turn = Some(gt);
                }
            } else if !matches!(tap.screen, TapScreenKind::Other(_)) {
                cur.game_turn = Some(gt);
            }
        }

        match &tap.screen {
            TapScreenKind::SkillConfirmModal { cooldown_ocr } => {
                cur.raw_tap_seqs.push(tap.seq);
                cur.end_ts_ms = tap.ts_ms;
                let confirmed = tap.lx >= 645 && (345..=575).contains(&tap.ly);
                let cancelled = tap.lx <= 615 && (345..=575).contains(&tap.ly);
                if let Some(mut p) = pending_skill.take() {
                    if let PendingModalSkill::Servant {
                        cooldown_ocr: ref mut cd_slot,
                        ..
                    } = p
                    {
                        if cd_slot.is_none() {
                            *cd_slot = *cooldown_ocr;
                        }
                    }
                    if cancelled {
                        match p {
                            PendingModalSkill::Servant {
                                servant,
                                skill,
                                cooldown_ocr,
                            } => cur.actions.push(SemanticAction::ServantSkill {
                                servant,
                                skill,
                                target: None,
                                cooldown_ocr,
                                cancelled: true,
                            }),
                            PendingModalSkill::Master { skill, .. } => {
                                cur.actions.push(SemanticAction::MasterSkill {
                                    skill,
                                    target: None,
                                    order_change: None,
                                    cancelled: true,
                                })
                            }
                        }
                    } else if confirmed {
                        // Keep pending only if a subsequent AllyTarget or OrderChange modal opens;
                        // if the next tap is back on BattleSkill, `flush_pending_unconfirmed` emits it!
                        pending_skill = Some(p);
                    } else {
                        pending_skill = Some(p);
                    }
                }
            }

            TapScreenKind::AllyTargetModal { living_slots } => {
                cur.raw_tap_seqs.push(tap.seq);
                cur.end_ts_ms = tap.ts_ms;
                let target = hit_ally_target_modal(tap.lx, tap.ly, living_slots);
                if let Some(p) = pending_skill.take() {
                    let cancelled = target.is_none();
                    match p {
                        PendingModalSkill::Servant {
                            servant,
                            skill,
                            cooldown_ocr,
                        } => cur.actions.push(SemanticAction::ServantSkill {
                            servant,
                            skill,
                            target,
                            cooldown_ocr,
                            cancelled,
                        }),
                        PendingModalSkill::Master { skill, .. } => {
                            cur.actions.push(SemanticAction::MasterSkill {
                                skill,
                                target,
                                order_change: None,
                                cancelled,
                            })
                        }
                    }
                }
            }

            TapScreenKind::OrderChangeModal => {
                cur.raw_tap_seqs.push(tap.seq);
                cur.end_ts_ms = tap.ts_ms;
                let entry = pending_skill.get_or_insert(PendingModalSkill::Master {
                    skill: 2,
                    oc_front: None,
                    oc_back: None,
                });
                if let PendingModalSkill::Master {
                    skill,
                    oc_front,
                    oc_back,
                } = entry
                {
                    let sk = *skill;
                    // Close button top-right
                    if tap.lx >= 1040 && tap.ly <= 145 {
                        cur.actions.push(SemanticAction::MasterSkill {
                            skill: sk,
                            target: None,
                            order_change: None,
                            cancelled: true,
                        });
                        pending_skill = None;
                    } else if (450..=830).contains(&tap.lx) && (565..=695).contains(&tap.ly) {
                        // Confirm Order Change (`Z`)
                        let oc = oc_front.zip(*oc_back);
                        cur.actions.push(SemanticAction::MasterSkill {
                            skill: sk,
                            target: None,
                            order_change: oc,
                            cancelled: oc.is_none(),
                        });
                        pending_skill = None;
                    } else if (200..=525).contains(&tap.ly) {
                        const OC_XS: [i32; 6] = [140, 340, 540, 740, 940, 1140];
                        if let Some((idx, _)) = OC_XS
                            .iter()
                            .enumerate()
                            .min_by_key(|&(_, &cx)| (tap.lx - cx).abs())
                        {
                            if idx < 3 {
                                *oc_front = Some(idx);
                            } else {
                                *oc_back = Some(idx - 3);
                            }
                        }
                    }
                }
            }

            TapScreenKind::BattleSkill => {
                // If the user rapidly tapped the exact same unconfirmed servant skill while
                // waiting for the intro/modal to open, merge instead of emitting duplicates (e.g. `hhhh`).
                let same_unconfirmed_servant_tap = hit_servant_skill(tap.lx, tap.ly).is_some_and(
                    |(s, k)| {
                        matches!(
                            pending_skill,
                            Some(PendingModalSkill::Servant {
                                servant,
                                skill,
                                cooldown_ocr: None,
                            }) if servant == s && skill == k
                        )
                    },
                );
                if !same_unconfirmed_servant_tap {
                    // Any previous pending skill that did not open an ally/OC modal has now resolved.
                    flush_pending_unconfirmed(&mut pending_skill, &mut cur.actions);
                }
                // If we already recorded cards in `cur` and came back to BattleSkill without PeekCards,
                // that means a new turn started!
                if !in_progress_cards.is_empty() {
                    cur.actions.push(SemanticAction::SelectCards {
                        cards: std::mem::take(&mut in_progress_cards),
                    });
                    finish_turn(&mut turns, &mut cur);
                    cur.start_ts_ms = tap.ts_ms;
                }
                if cur.first_skill_frame.is_none() {
                    cur.first_skill_frame = tap.pre_frame_file.clone();
                }
                cur.raw_tap_seqs.push(tap.seq);
                cur.end_ts_ms = tap.ts_ms;

                if hit_master_drawer(tap.lx, tap.ly) {
                    master_drawer_open = !master_drawer_open;
                } else if let Some(ms) = hit_master_skill(tap.lx, tap.ly) {
                    master_drawer_open = false;
                    pending_skill = Some(PendingModalSkill::Master {
                        skill: ms,
                        oc_front: None,
                        oc_back: None,
                    });
                } else if let Some((s, k)) = hit_servant_skill(tap.lx, tap.ly) {
                    master_drawer_open = false;
                    // A tap during the intro can expose HP/NP before the skill bar appears.
                    // Only use a later pre-tap image before any recorded action or retry.
                    if !same_unconfirmed_servant_tap
                        && !cur.actions.is_empty()
                        && cur.actions.iter().all(|a| matches!(a, SemanticAction::UnclassifiedTap { .. }))
                    {
                        cur.cooldown_frame = tap.pre_frame_file.clone();
                    }
                    pending_skill = Some(PendingModalSkill::Servant {
                        servant: s,
                        skill: k,
                        cooldown_ocr: None,
                    });
                } else if let Some(enemy) = hit_enemy_target(tap.lx, tap.ly) {
                    cur.actions
                        .push(SemanticAction::SelectEnemyTarget { enemy });
                } else if hit_attack_button(tap.lx, tap.ly) {
                    master_drawer_open = false;
                    cur.attack_frame = tap.pre_frame_file.clone();
                    // Re-entering command after a peek may deal a different hand.
                    cur.first_command_frame = None;
                    cur.actions.push(SemanticAction::Attack);
                } else {
                    cur.actions.push(SemanticAction::UnclassifiedTap {
                        lx: tap.lx,
                        ly: tap.ly,
                        screen: tap.screen.label(),
                    });
                }
            }

            TapScreenKind::BattleCommand => {
                flush_pending_unconfirmed(&mut pending_skill, &mut cur.actions);
                master_drawer_open = false;
                if cur.first_command_frame.is_none() {
                    cur.first_command_frame = tap.pre_frame_file.clone();
                }
                cur.raw_tap_seqs.push(tap.seq);
                cur.end_ts_ms = tap.ts_ms;

                if hit_command_back(tap.lx, tap.ly) {
                    in_progress_cards.clear();
                    cur.actions.push(SemanticAction::PeekCards);
                } else if let Some(ch) = hit_command_card(tap.lx, tap.ly) {
                    if let Some(pos) = in_progress_cards.iter().position(|&c| c == ch) {
                        // Tapping an already-picked 1st/2nd card deselects it in FGO.
                        in_progress_cards.remove(pos);
                    } else {
                        in_progress_cards.push(ch);
                        if in_progress_cards.len() >= 3 {
                            cur.actions.push(SemanticAction::SelectCards {
                                cards: std::mem::take(&mut in_progress_cards),
                            });
                            finish_turn(&mut turns, &mut cur);
                        }
                    }
                } else {
                    cur.actions.push(SemanticAction::UnclassifiedTap {
                        lx: tap.lx,
                        ly: tap.ly,
                        screen: tap.screen.label(),
                    });
                }
            }

            TapScreenKind::Other(_) | TapScreenKind::BattleResult | TapScreenKind::BattleDefeat => {
                // Ignore clicks outside combat (BattleResult/BattleDefeat already handled above).
            }
        }
    }

    flush_pending_unconfirmed(&mut pending_skill, &mut cur.actions);
    if !in_progress_cards.is_empty() {
        cur.actions.push(SemanticAction::SelectCards {
            cards: std::mem::take(&mut in_progress_cards),
        });
    }
    finish_turn(&mut turns, &mut cur);
    turns
}

/// Classify a real pre-tap `1280×720` frame into its FGO combat screen / modal kind.
pub fn classify_pre_tap_frame(
    detect: &Detect,
    frame: &RgbImage,
    living_slots_hint: &[usize],
) -> TapScreenKind {
    // 1. Check FGO combat modals via Vision OCR first (note: `技能使用` / `Order Change` leave ATTACK dimly visible!).
    let modal_boxes = ocr_roi(frame, 260, 115, 1020, 245, 1);
    let modal_text: String = modal_boxes.iter().map(|b| b.text.as_str()).collect();
    if modal_text.contains("首发成员")
        || modal_text.contains("候补成员")
        || modal_text.contains("先发成员")
        || modal_text.contains("想要交换")
        || modal_text.contains("交换")
        || modal_text.contains("换人")
        || modal_text.contains("变更战斗成员")
        || modal_text.contains("替换对象")
    {
        return TapScreenKind::OrderChangeModal;
    }
    if modal_text.contains("请选择对象") || modal_text.contains("选择对象") {
        return TapScreenKind::AllyTargetModal {
            living_slots: living_slots_hint.to_vec(),
        };
    }
    if modal_text.contains("技能使用")
        || modal_text.contains("使用技能")
        || modal_text.contains("是否使用")
    {
        let cd_boxes = ocr_roi(frame, 840, 225, 1085, 295, 2);
        let cd_text: String = cd_boxes
            .iter()
            .map(|b| b.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        return TapScreenKind::SkillConfirmModal {
            cooldown_ocr: parse_skill_modal_cooldown(&cd_text),
        };
    }
    // Order-change confirm button (`进行更替`) at bottom center is a rock-solid backup signal.
    let oc_btn_boxes = ocr_roi(frame, 480, 560, 800, 690, 1);
    let oc_btn_text: String = oc_btn_boxes.iter().map(|b| b.text.as_str()).collect();
    if oc_btn_text.contains("进行更替") || oc_btn_text.contains("更替") {
        return TapScreenKind::OrderChangeModal;
    }

    // 2. Unobstructed `BattleSkill` (`ATTACK` template match — MUST precede heuristic `cardstrip`
    //    just like `SCREEN_PRIORITY`, because ATTACK is replaced by cyan BACK on `BattleCommand`).
    if detect.hit(frame, "attack").found() {
        return TapScreenKind::BattleSkill;
    }

    // 3. `BattleCommand` 5-card strip check, hard-gated by the bottom-right `返回` button OCR
    //    so skill-animation frames (where ATTACK briefly fades out while its cyan circle remains)
    //    can NEVER false-trigger as `BattleCommand`.
    if cardstrip::has_command_cards(frame) && has_real_command_back_ocr(frame) {
        return TapScreenKind::BattleCommand;
    }

    // 4. Victory / Defeat detection (template + OCR fallback for `与从者的羁绊` / `战利品`).
    if detect.hit(frame, "result").found()
        || detect.hit(frame, "bond").found()
        || detect.hit(frame, "exp").found()
        || is_result_screen_ocr(frame)
    {
        return TapScreenKind::BattleResult;
    }
    if detect.hit(frame, "defeat").found() {
        return TapScreenKind::BattleDefeat;
    }
    // 5. OCR fallback for `BattleSkill` when skill buff particles transiently occlude the
    //    bottom-right `ATTACK` button (right-side `战斗菜单` / `御主技能` only appear on `BattleSkill`).
    if is_battle_skill_hud_ocr(frame) {
        return TapScreenKind::BattleSkill;
    }
    TapScreenKind::Other("OTHER".into())
}

/// OCR anchor for `BattleSkill`'s right-side `战斗菜单` / `御主技能` buttons (visible even when
/// bright golden skill-activation sparkles momentarily occlude the bottom-right `ATTACK` button).
pub fn is_battle_skill_hud_ocr(frame: &RgbImage) -> bool {
    let boxes = ocr_roi(frame, 1110, 190, 1275, 430, 2);
    let text: String = boxes.iter().map(|b| b.text.trim()).collect();
    text.contains("御主")
        || text.contains("主技能")
        || text.contains("战斗菜单")
        || text.contains("斗菜单")
}

/// Hard OCR anchor for `BattleCommand`'s bottom-right `◀ 返回` button.
pub fn has_real_command_back_ocr(frame: &RgbImage) -> bool {
    // Upscaling can merge the chevron and glyphs during card selection.
    [2, 1].into_iter().any(|scale| {
        has_command_back_button(&ocr_roi(frame, 1060, 625, 1275, 712, scale))
    })
}

/// OCR fallback for post-battle Victory / Bond / Loot screens (e.g. `与从者的牵绊` / `羁绊`).
pub fn is_result_screen_ocr(frame: &RgbImage) -> bool {
    let boxes = ocr_roi(frame, 60, 140, 640, 260, 2);
    let text: String = boxes.iter().map(|b| b.text.as_str()).collect();
    if text.contains("与从者的牵绊")
        || text.contains("与从者的羁绊")
        || text.contains("牵绊")
        || text.contains("羁绊")
        || text.contains("战利品")
        || text.contains("战斗胜利")
        || text.contains("获得报酬")
        || text.contains("御主经验")
    {
        return true;
    }
    let bot = ocr_roi(frame, 420, 585, 860, 685, 2);
    let bot_text: String = bot.iter().map(|b| b.text.as_str()).collect();
    bot_text.contains("请点击游戏界面")
}

fn final_wave_empty(wave: &str, enemies: &str) -> bool {
    let Some((current, total)) = wave.trim().split_once('/') else { return false };
    matches!((current.trim().parse::<u32>(), total.trim().parse::<u32>()),
        (Ok(n), Ok(m)) if n > 0 && n == m)
        && matches!(enemies.trim(), "还剩0名" | "還剩0名")
}

fn victory_banner_text_matches(text: &str) -> bool {
    const SLOTS: [[char; 2]; 4] = [['战', '戰'], ['斗', '鬥'], ['结', '結'], ['束', '束']];
    let chars: Vec<char> = text.chars().collect();
    let mut pos = 0usize;
    let mut matched = 0usize;
    for pair in SLOTS {
        if let Some(rel) = chars[pos..].iter().position(|c| pair.contains(c)) {
            matched += 1;
            pos += rel + 1;
        }
    }
    matched >= 3
}

fn final_banner_parts(frame: &RgbImage) -> Option<(String, String, String)> {
    if frame.dimensions() != (1280, 720) {
        return None;
    }
    let read = |img, x, y, r, b, scale| {
        ocr_roi(img, x, y, r, b, scale).into_iter().map(|b| b.text).collect::<String>()
    };
    // Trim wave/enemies ROIs to exclude the chest icon and right-edge background glow.
    let wave = read(frame, 870, 0, 950, 45, 2);
    let enemies = read(frame, 870, 42, 970, 81, 2);
    if !final_wave_empty(&wave, &enemies) {
        return Some((wave, enemies, String::new()));
    }
    // Repack the widely spaced white glyphs into a smooth, blue-glow-suppressed line
    // and downscale 2× so anti-aliased strokes stay readable under macOS 27.3 Vision.
    let line = RgbImage::from_fn(520, 150, |x, y| {
        let left = [145, 435, 665, 940][(x / 130) as usize];
        let p = frame.get_pixel(left + x % 130, 285 + y).0;
        let m = p[0].min(p[1]).min(p[2]) as i32;
        let v = if m <= 195 {
            255u8
        } else if m >= 235 {
            0u8
        } else {
            ((235 - m) * 255 / 40) as u8
        };
        image::Rgb([v; 3])
    });
    let small = image::imageops::resize(&line, 260, 75, image::imageops::FilterType::Triangle);
    Some((wave, enemies, read(&small, 0, 0, 260, 75, 1)))
}

/// A recording can stop at the victory banner, before the rewards screen.
fn final_banner(frame: &RgbImage) -> bool {
    final_banner_parts(frame).is_some_and(|(wave, enemies, banner)| {
        final_wave_empty(&wave, &enemies) && victory_banner_text_matches(&banner)
    })
}

#[test]
fn terminal_requires_final_wave_and_no_enemies() {
    assert!(final_wave_empty("3/3", "还剩0名"));
    assert!(!final_wave_empty("1/3", "还剩0名"));
    assert!(!final_wave_empty("1/1", "还剩1名"));
    assert!(!final_wave_empty("", "还剩0名"));
    assert!(victory_banner_text_matches("战斗结束"));
    assert!(victory_banner_text_matches("战斗結束"));
    assert!(victory_banner_text_matches("战斗結来"));
    assert!(!victory_banner_text_matches("战斗絹味"));
    assert!(!victory_banner_text_matches("战斗"));
}

#[cfg(target_os = "macos")]
#[test]
fn final_banner_accepts_victory_and_rejects_early_frames() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/recordings/20261212_110042_manual");
    if !dir.join("raw_manifest.json").is_file() {
        return;
    }
    for name in ["frames/tap_0024.png", "frames/tap_0099.png", "frames/tap_0100.png"] {
        let frame = load_rel_image(&dir, name).expect("load non-victory frame");
        assert!(!final_banner(&frame), "expected false on {name}: {:?}", final_banner_parts(&frame));
    }
    let victory = load_rel_image(&dir, "frames/tap_0102.png").expect("load victory frame");
    assert!(final_banner(&victory), "expected true on frames/tap_0102.png: {:?}", final_banner_parts(&victory));
}

/// Read FGO's real combat turn number (`回合数  N回合` at top-right `[872..985, 76..116]`).
pub fn ocr_battle_turn_number(frame: &RgbImage) -> Option<u32> {
    let boxes = ocr_roi(frame, 872, 76, 985, 116, 3);
    let text: String = boxes.iter().map(|b| b.text.trim()).collect();
    if !(text.contains("回合") || text.contains("回")) {
        return None;
    }
    let head = text.split("回").next().unwrap_or(&text);
    parse_int_digits(head, 1, 99)
        .or_else(|| parse_int_digits(&text, 1, 99))
        .map(|v| v as u32)
}

/// Read dimmed skill cooldown turns (`剩余 N` at bottom half of skill icon `(cx-42..cx+46, cy+4..cy+46)`).
fn ocr_skill_cooldown_turns(frame: &RgbImage, servant: usize, skill: usize) -> Option<u8> {
    let (cx, cy) = SKILL_ICON_CENTERS[servant][skill];
    let boxes = ocr_roi(frame, cx.saturating_sub(42), cy + 4, cx + 46, cy + 46, 3);
    let combined: String = boxes.iter().map(|b| b.text.trim()).collect();
    if combined.is_empty() {
        return None;
    }
    let tail = combined
        .split_once("剩余")
        .or_else(|| combined.split_once("剩"))
        .or_else(|| combined.split_once("余"))
        .map(|(_, r)| r)
        .unwrap_or(combined.as_str());
    parse_int_digits(tail, 1, 10).map(|v| v as u8)
}

/// Read total crit stars from FGO's `x 0 (25) TOTAL` footer (prefers parenthesized total `(N)`
/// when stars were already distributed across the 5 upcoming command cards).
fn ocr_total_crit_stars(frame: &RgbImage, fallback: i32) -> i32 {
    let boxes = ocr_roi(frame, 1005, 658, 1142, 712, 3);
    let combined: String = boxes
        .iter()
        .map(|b| b.text.trim())
        .collect::<Vec<_>>()
        .join(" ");
    // Extract `(N)` or `（N）` if present.
    let paren = combined
        .split_once('(')
        .or_else(|| combined.split_once('（'))
        .and_then(|(_, rest)| {
            let inner = rest
                .split(')')
                .next()
                .unwrap_or(rest)
                .split('）')
                .next()
                .unwrap_or(rest);
            parse_int_digits(inner, 0, 99)
        });
    match paren {
        Some(p) if p > fallback => p,
        _ => fallback.max(0),
    }
}

/// Probe the active servant ID in frontline slot `pos` (`0..3`) on a `BattleSkill` frame.
pub fn identify_field_servant_slot(
    detect: &Detect,
    frame: &RgbImage,
    ocr_rois: &OcrRoiConfig,
    pos: usize,
) -> i32 {
    field_identity::probe(detect, frame, ocr_rois, pos, IdentityHint::default()).unwrap_or(0)
}

/// Extract full `RecordedTurnState` from a `BattleSkill` frame (plus optional `BattleCommand` frame).
pub fn extract_turn_state_from_frames(
    detect: &Detect,
    ocr_rois: &OcrRoiConfig,
    skill_frame: Option<&RgbImage>,
    cmd_frame: Option<&RgbImage>,
    prev_servants: [i32; 3],
    frame_skill_rel: Option<String>,
    frame_cmd_rel: Option<String>,
) -> (RecordedTurnState, [Option<[f64; CARD_PORTRAIT_DIM]>; 3]) {
    let hints = prev_servants.map(|previous| IdentityHint { previous, formation: None });
    extract_with_hints(detect, ocr_rois, skill_frame, cmd_frame, hints, frame_skill_rel, frame_cmd_rel)
}

fn skill_bar(detect: &Detect, sf: &RgbImage, s: usize, sid: i32) -> ([bool; 3], [u8; 3]) {
    let mut ready = [false; 3];
    let mut cd = [0u8; 3];
    for k in 0..3 {
        ready[k] = detect.is_skill_ready(sf, s, k);
        if !ready[k] && sid > 0 {
            cd[k] = ocr_skill_cooldown_turns(sf, s, k).unwrap_or(1);
        }
    }
    (ready, cd)
}

fn extract_with_hints(
    detect: &Detect,
    ocr_rois: &OcrRoiConfig,
    skill_frame: Option<&RgbImage>,
    cmd_frame: Option<&RgbImage>,
    hints: [IdentityHint; 3],
    frame_skill_rel: Option<String>,
    frame_cmd_rel: Option<String>,
) -> (RecordedTurnState, [Option<[f64; CARD_PORTRAIT_DIM]>; 3]) {
    let mut state = RecordedTurnState {
        wave: 1,
        wave_total: 1,
        frame_skill: frame_skill_rel,
        frame_command: frame_cmd_rel,
        ..RecordedTurnState::default()
    };
    let mut portraits: [Option<[f64; CARD_PORTRAIT_DIM]>; 3] = [None, None, None];


    if let Some(sf) = skill_frame {
        let hud = read_battle_numeric_hud_batched(sf, ocr_rois, NumericOcrMode::Accurate, true);
        let (w, wt) = hud.stage_pair_or_default();
        state.wave = w;
        state.wave_total = wt;
        state.stars = ocr_total_crit_stars(sf, hud.crit_stars.unwrap_or(0));
        portraits = capture_field_servant_portraits(sf);
        state.support_slot = detect.detect_support_field_slot(sf);

        let hougu_ready = detect.is_hougu_ready(sf);
        for s in 0..3 {
            let sid = field_identity::probe(detect, sf, ocr_rois, s, hints[s])
                .unwrap_or(hints[s].previous);
            let hp = match hud.servant_hp[s] {
                Some(v) if (1..=100_000).contains(&v) => v,
                _ => {
                    let [hx0, hy0, hx1, hy1] = ocr_rois.servant_hp[s];
                    // Trim top 4px to exclude dimmed `剩余 N` cooldown digits bleeding from above.
                    ocr_int_roi(sf, hx0, hy0.saturating_add(4), hx1, hy1, 3, 1, 100_000)
                        .unwrap_or(UNKNOWN)
                }
            };
            let np = hud.servant_np[s].unwrap_or(UNKNOWN);
            let (ready, cd) = skill_bar(detect, sf, s, sid);
            let name = if sid > 0 {
                find_exact_profile(sid)
                    .map(|p| p.name.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let ally_buffs = if sid > 0 {
                detect.get_ally_buff_icons(sf, s)
            } else {
                Default::default()
            };
            state.servants[s] = RecordedServantState {
                slot: s,
                servant_id: sid,
                name,
                hp,
                np,
                skill_cd: cd,
                skill_ready: ready,
                np_ready: np >= 100 || hougu_ready[s],
                np_sealed: false,
                skill_form: 0,
                solemn_def: ally_buffs.solemn_def,
                invul: ally_buffs.invincible,
                evade: ally_buffs.evade,
                pierce_invul: ally_buffs.pierce_invul,
                sure_hit: ally_buffs.sure_hit,
            };
        }

        for e in 0..3 {
            let hp = hud.enemy_hp[e].unwrap_or(UNKNOWN);
            let (np_cur, np_max) = detect.get_enemy_np(sf, e);
            let break_bars = detect.get_enemy_break_bars(sf, e);
            let class_id = if hp > 0 {
                ocr_enemy_class_slot(sf, e)
            } else {
                None
            };
            // The generic `高威胁单位` HUD badge does not identify an enemy trait.
            let traits = 0;
            let en_buffs = if hp > 0 {
                detect.get_enemy_buff_icons(sf, e)
            } else {
                Default::default()
            };
            state.enemies[e] = RecordedEnemyState {
                slot: e,
                hp,
                np_cur,
                np_max,
                break_bars,
                class_id,
                attribute: 0,
                traits,
                bar_hps: Vec::new(),
                invul: en_buffs.invincible,
                evade: en_buffs.evade,
                def_up: en_buffs.def_up,
                guts: en_buffs.guts,
            };
        }
    }

    if let Some(cf) = cmd_frame {
        attach_hand(&mut state, detect, skill_frame, cf, &mut OwnerTracker::default());
    }
    (state, portraits)
}

fn attach_hand(
    state: &mut RecordedTurnState,
    detect: &Detect,
    attack: Option<&RgbImage>,
    cf: &RgbImage,
    tracker: &mut OwnerTracker,
) {
    if let Some(frame) = attack {
        let ids = std::array::from_fn(|i| state.servants[i].servant_id);
        state.support_slot = tracker.capture(detect, frame, ids, None);
    } else {
        *tracker = OwnerTracker::default();
    }
    let owners = tracker.resolve(cf);
    let colors = detect.get_card_color(cf);
    let crits = detect.get_card_critical_rate(cf);
    let mut np_ready = std::array::from_fn(|i| state.servants[i].np_ready);
    let mut np_sealed = [false; 3];
    for i in 0..3 {
        if detect.is_hougu_sealed(cf, i) {
            np_sealed[i] = true;
            np_ready[i] = false;
            state.servants[i].np_sealed = true;
            state.servants[i].np_ready = false;
        }
    }
    state.hand = Some(RecordedHand {
        colors,
        groups: owners.slots,
        uncertain: owners.uncertain,
        crits,
        np_ready,
        np_sealed,
    });
}

/// Compute observed cross-turn battle outcome by diffing Turn `t` against Turn `t+1` (or Victory).
pub fn compute_turn_outcome(
    before: &RecordedTurnState,
    after: Option<&RecordedTurnState>,
    battle_cleared: bool,
) -> RecordedTurnOutcome {
    let mut outcome = RecordedTurnOutcome::default();
    let total_hp_before: i32 = before
        .enemies
        .iter()
        .filter(|e| e.hp > 0)
        .map(|e| e.hp)
        .sum();

    if let Some(next) = after {
        outcome.next_wave = Some(next.wave);
        outcome.stars_after = Some(next.stars);
        let wave_cleared = next.wave > before.wave;
        outcome.wave_cleared = wave_cleared;

        let mut total_dmg = 0i32;
        let mut any_dmg = false;
        for e in 0..3 {
            let hb = before.enemies[e].hp;
            if hb > 0 {
                let bar_broken = next.enemies[e].break_bars < before.enemies[e].break_bars;
                if wave_cleared || bar_broken {
                    outcome.enemy_hp_delta[e] = Some(hb);
                    total_dmg += hb;
                    any_dmg = true;
                } else {
                    let ha = next.enemies[e].hp;
                    if ha >= 0 {
                        let delta = (hb - ha).max(0);
                        outcome.enemy_hp_delta[e] = Some(delta);
                        total_dmg += delta;
                        any_dmg = true;
                    }
                }
            }
        }
        if any_dmg {
            outcome.total_observed_damage = Some(total_dmg);
        }

        for s in 0..3 {
            if next.servants[s].np >= 0 {
                outcome.servant_np_after[s] = Some(next.servants[s].np);
                if before.servants[s].np >= 0
                    && before.servants[s].servant_id == next.servants[s].servant_id
                {
                    outcome.servant_np_delta[s] = Some(next.servants[s].np - before.servants[s].np);
                }
            }
        }
    } else if battle_cleared && total_hp_before > 0 {
        outcome.wave_cleared = true;
        for e in 0..3 {
            if before.enemies[e].hp > 0 {
                outcome.enemy_hp_delta[e] = Some(before.enemies[e].hp);
            }
        }
        outcome.total_observed_damage = Some(total_hp_before);
    }
    outcome
}

fn load_rel_image(session_dir: &Path, rel: &str) -> Option<RgbImage> {
    image::open(session_dir.join(rel)).ok().map(|d| d.to_rgb8())
}

/// Reconstruct a full `RecordedBattleSession` from a recorded directory containing
/// `raw_manifest.json` and `frames/*.png`.
pub fn reconstruct_session(
    session_dir: &Path,
    detect: &Detect,
    ocr_rois: &OcrRoiConfig,
    ce_bank: Option<&CeTemplateBank>,
    _roster: Option<&RosterCache>,
) -> std::io::Result<RecordedBattleSession> {
    let mut manifest: RawRecordingManifest = load_raw_manifest(session_dir)?;

    // 1. Extract frontline Formation stats (ATK, Lv, NP level, Skills, CE) from BOTH
    //    Formation keyframes AND crisp pre-tap frames right before tapping `开始任务`.
    {
        let mut form_frames: Vec<String> = manifest
            .keyframes
            .iter()
            .filter(|k| k.kind == KeyframeKind::Formation)
            .map(|k| k.frame_file.clone())
            .collect();
        for ev in &manifest.raw_events {
            if !ev.is_swipe && ev.lx >= 1020 && ev.ly >= 610 {
                if let Some(ref rel) = ev.pre_frame_file {
                    if let Some(img) = load_rel_image(session_dir, rel) {
                        if detect.find_start(&img).is_some() {
                            form_frames.push(rel.clone());
                        }
                    }
                }
            }
        }
        let mut merged: Option<[crate::formation::FormationSlotStats; 3]> = None;
        for rel in form_frames {
            if let Some(img) = load_rel_image(session_dir, &rel) {
                let sample = match ce_bank {
                    Some(bank) => read_frontline_stats_with_ce(&img, bank),
                    None => read_frontline_stats(&img),
                };
                match merged.as_mut() {
                    Some(acc) => {
                        for i in 0..3 {
                            acc[i].merge_sample(&sample[i]);
                        }
                    }
                    None => merged = Some(sample),
                }
            }
        }
        if let Some(acc) = merged {
            manifest.formation_frontline = acc.to_vec();
        }
    }

    // 2. Classify every raw tap against its pre-tap frame & extract FGO's real `回合数 N`.
    let living_hint = vec![0usize, 1, 2];
    let mut classified: Vec<ClassifiedTap> = Vec::with_capacity(manifest.raw_events.len());
    let mut saw_victory = manifest
        .keyframes
        .iter()
        .any(|k| k.kind == KeyframeKind::BattleResult && load_rel_image(session_dir, &k.frame_file).is_some());
    let mut saw_defeat = manifest
        .keyframes
        .iter()
        .any(|k| k.kind == KeyframeKind::BattleDefeat);

    for ev in &manifest.raw_events {
        let (screen, game_turn) = if let Some(ref rel) = ev.pre_frame_file {
            if let Some(img) = load_rel_image(session_dir, rel) {
                let sc = classify_pre_tap_frame(detect, &img, &living_hint);
                let gt = match sc {
                    TapScreenKind::BattleSkill
                    | TapScreenKind::BattleCommand
                    | TapScreenKind::SkillConfirmModal { .. } => ocr_battle_turn_number(&img),
                    _ => None,
                };
                (sc, gt)
            } else {
                (TapScreenKind::Other("MISSING_FRAME".into()), None)
            }
        } else {
            (TapScreenKind::Other("NO_FRAME".into()), None)
        };
        if matches!(screen, TapScreenKind::BattleResult) {
            saw_victory = true;
        } else if matches!(screen, TapScreenKind::BattleDefeat) {
            saw_defeat = true;
        }
        classified.push(ClassifiedTap {
            seq: ev.seq,
            ts_ms: ev.ts_ms,
            lx: ev.lx,
            ly: ev.ly,
            is_swipe: ev.is_swipe,
            screen,
            game_turn,
            pre_frame_file: ev.pre_frame_file.clone(),
        });
    }

    // 3. Fold raw clicks into turns and semantic actions.
    let folded = fold_classified_taps(&classified);

    // Pre-verify passive `BattleCommand` keyframes with `has_real_command_back_ocr` so
    // skill-animation frames can never pollute a turn's `frame_command`.
    let verified_cmd_kfs: Vec<&super::types::TurnKeyframeMeta> = manifest
        .keyframes
        .iter()
        .filter(|k| k.kind == KeyframeKind::BattleCommand)
        .filter(|k| {
            load_rel_image(session_dir, &k.frame_file)
                .is_some_and(|img| has_real_command_back_ocr(&img))
        })
        .collect();

    // Pre-verify passive `BattleSkillStart` keyframes with their real `回合数 N`.
    let skill_kfs_with_turn: Vec<(&super::types::TurnKeyframeMeta, Option<u32>)> = manifest
        .keyframes
        .iter()
        .filter(|k| k.kind == KeyframeKind::BattleSkillStart)
        .map(|k| {
            let gt = load_rel_image(session_dir, &k.frame_file)
                .and_then(|img| ocr_battle_turn_number(&img));
            (k, gt)
        })
        .collect();

    // 4. Attach per-turn state snapshots from the best matching skill/command keyframes.
    let mut turns: Vec<RecordedTurn> = Vec::with_capacity(folded.len());
    let mut hints: [IdentityHint; 3] = std::array::from_fn(|i| IdentityHint {
        previous: 0,
        formation: manifest.formation_frontline.get(i)
            .and_then(|slot| fgo_battle::parse_class_id(&slot.class_text)),
    });
    let mut tracker = OwnerTracker::default();

    for (idx, ft) in folded.iter().enumerate() {
        // Prefer the settled pre-tap `first_skill_frame` of this turn (captured right before
        // the player's first skill/ATTACK tap, when turn-start portrait fade-in has completed
        // and all HUD numbers are crisp), falling back to matching `回合数 N` passive keyframes.
        let best_skill_rel = ft
            .first_skill_frame
            .clone()
            .or_else(|| {
                ft.game_turn.and_then(|gt| {
                    skill_kfs_with_turn
                        .iter()
                        .rfind(|(_, kgt)| *kgt == Some(gt))
                        .map(|(k, _)| k.frame_file.clone())
                })
            })
            .or_else(|| {
                manifest
                    .keyframes
                    .iter()
                    .filter(|k| k.kind == KeyframeKind::BattleSkillStart)
                    .filter(|k| {
                        ft.start_ts_ms == 0
                            || (k.ts_ms <= ft.start_ts_ms + 800
                                && k.ts_ms + 25_000 >= ft.start_ts_ms)
                    })
                    .max_by_key(|k| k.ts_ms)
                    .map(|k| k.frame_file.clone())
            });

        let best_cmd_rel = ft.first_command_frame.clone().or_else(|| {
            verified_cmd_kfs
                .iter()
                .filter(|k| {
                    ft.start_ts_ms == 0
                        || (k.ts_ms + 500 >= ft.start_ts_ms && k.ts_ms <= ft.end_ts_ms + 2500)
                })
                .min_by_key(|k| k.ts_ms)
                .map(|k| k.frame_file.clone())
        });

        let skill_img = best_skill_rel
            .as_deref()
            .and_then(|rel| load_rel_image(session_dir, rel));
        let cmd_img = best_cmd_rel
            .as_deref()
            .and_then(|rel| load_rel_image(session_dir, rel));

        // Preserve pre-skill NP, HP and cooldowns. Only the faces come from ATTACK.
        let attack_img = ft.attack_frame.as_deref()
            .filter(|&rel| Some(rel) != best_skill_rel.as_deref())
            .and_then(|rel| load_rel_image(session_dir, rel));
        let (mut state_before, _) = extract_with_hints(
            detect,
            ocr_rois,
            skill_img.as_ref(),
            None,
            hints,
            best_skill_rel,
            best_cmd_rel,
        );
        if let Some(rel) = &ft.cooldown_frame {
            if let Some(bar) = load_rel_image(session_dir, rel) {
                for (slot, servant) in state_before.servants.iter_mut().enumerate() {
                    (servant.skill_ready, servant.skill_cd) =
                        skill_bar(detect, &bar, slot, servant.servant_id);
                }
                state_before.frame_cooldown = Some(rel.clone());
            }
        }
        if let Some(cf) = cmd_img.as_ref() {
            attach_hand(&mut state_before, detect, attack_img.as_ref().or(skill_img.as_ref()), cf, &mut tracker);
        } else {
            tracker = OwnerTracker::default();
        }
        for (hint, servant) in hints.iter_mut().zip(&state_before.servants) {
            hint.formation = None;
            if skill_img.is_some() {
                hint.previous = servant.servant_id;
            }
        }
        turns.push(RecordedTurn {
            turn_index: (idx + 1) as u32,
            game_turn: ft.game_turn,
            wave: state_before.wave,
            state_before,
            actions: ft.actions.clone(),
            raw_tap_seqs: ft.raw_tap_seqs.clone(),
            outcome: None,
            shadow_ai: None,
        });
    }

    // If no taps were classified into turns (e.g. only keyframes exist), synthesize turns from keyframes.
    if turns.is_empty() {
        for (idx, kf) in manifest
            .keyframes
            .iter()
            .filter(|k| k.kind == KeyframeKind::BattleSkillStart)
            .enumerate()
        {
            let skill_img = load_rel_image(session_dir, &kf.frame_file);
            let (state_before, _) = extract_with_hints(
                detect,
                ocr_rois,
                skill_img.as_ref(),
                None,
                hints,
                Some(kf.frame_file.clone()),
                None,
            );
            for (hint, servant) in hints.iter_mut().zip(&state_before.servants) {
                hint.formation = None;
                if skill_img.is_some() {
                    hint.previous = servant.servant_id;
                }
            }
            turns.push(RecordedTurn {
                turn_index: (idx + 1) as u32,
                game_turn: None,
                wave: state_before.wave,
                state_before,
                actions: Vec::new(),
                raw_tap_seqs: Vec::new(),
                outcome: None,
                shadow_ai: None,
            });
        }
    }

    // 4b. Enrich enemy slots with Atlas Academy World Model metadata (exact Break Bar HPs,
    //     Sky/Earth/Man/Star/Beast attribute, and trait bitmask) from `data/quests/main/` & `grand/`.
    if let Some(assets_dir) = detect.assets_dir() {
        let mut qbank = crate::quest_intel::QuestIntelBank::default();
        for sub in ["main", "grand", "daily"] {
            for cand in [
                assets_dir.join(format!("../../../data/quests/{sub}")),
                assets_dir.join(format!("../../data/quests/{sub}")),
            ] {
                if cand.is_dir() && qbank.load_static_dir(&cand) > 0 {
                    break;
                }
            }
        }
        if qbank.static_quest_count() > 0 {
            let mut active_wave = 0i32;
            let mut carried_intel: [Option<crate::quest_intel::EnemyIntel>; 3] = [None, None, None];
            for t in &mut turns {
                let w = t.state_before.wave;
                if w != active_wave {
                    active_wave = w;
                    carried_intel = [None, None, None];
                }
                for e in 0..3 {
                    let en = &mut t.state_before.enemies[e];
                    if en.hp <= 0 {
                        continue;
                    }
                    if let Some(matched) = qbank.match_enemy_world_intel(
                        &manifest.quest_hint,
                        w,
                        en.hp,
                        en.class_id,
                        en.break_bars,
                    ) {
                        carried_intel[e] = Some(matched);
                    }
                    if let Some(ref intel) = carried_intel[e] {
                        if en.class_id.is_none() && intel.class_id > 0 {
                            en.class_id = Some(intel.class_id);
                        }
                        en.attribute = intel.attribute;
                        en.traits = intel.traits;
                        en.bar_hps = intel.remaining_bar_hps(en.break_bars);
                    }
                }
            }
        }
    }

    // 5. Compute cross-turn actual outcome deltas.
    if !saw_victory && !saw_defeat && !turns.is_empty() {
        saw_victory = manifest.raw_events.last()
            .and_then(|event| event.pre_frame_file.as_deref())
            .and_then(|file| load_rel_image(session_dir, file))
            .is_some_and(|frame| final_banner(&frame));
    }
    let cleared = if saw_victory {
        Some(true)
    } else if saw_defeat {
        Some(false)
    } else {
        None
    };
    let n = turns.len();
    for i in 0..n {
        let next_state = turns.get(i + 1).map(|t| t.state_before.clone());
        let is_last_cleared = i + 1 == n && cleared == Some(true);
        turns[i].outcome = Some(compute_turn_outcome(
            &turns[i].state_before,
            next_state.as_ref(),
            is_last_cleared,
        ));
    }

    if let Some(field) = crate::cn_field::recording(&manifest.session_id) {
        if turns.iter().any(|t| (t.state_before.wave, t.state_before.wave_total) != (1, 1)) {
            return Err(std::io::Error::other("场地标注与单波录像不符"));
        }
        for turn in &mut turns {
            turn.state_before.field_damage_bonus = Some(field.bonus);
        }
    }
    let total_turns = turns.len() as u32;
    Ok(RecordedBattleSession {
        source: super::types::SessionSource::Local,
        manifest,
        turns,
        total_turns,
        cleared,
        generated_at_unix: now_unix_secs(),
    })
}

/// Helper to look up raw tap event coordinates for overlay visualization in GUI.
pub fn tap_markers_for_turn(
    session: &RecordedBattleSession,
    turn: &RecordedTurn,
) -> Vec<RawTapEvent> {
    session
        .manifest
        .raw_events
        .iter()
        .filter(|e| turn.raw_tap_seqs.contains(&e.seq))
        .cloned()
        .collect()
}

#[cfg(test)]
mod regression_20261209_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn recording_20261209_particle_skill_screen_threat_trait_and_hp_sanity() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/recordings/20261209_094055_manual/frames");
        if !base.exists() {
            return;
        }

        // 1. tap_0029.png: golden buff sparkles occlude ATTACK, right-side HUD OCR must rescue BattleSkill.
        if let Ok(img29) = image::open(base.join("tap_0029.png")) {
            let rgb29 = img29.to_rgb8();
            assert!(
                is_battle_skill_hud_ocr(&rgb29),
                "tap_0029.png must be recognized as BattleSkill via right-side HUD OCR"
            );
        }

        // 2. tap_0037.png: Merlin (slot 0) HP is 13,559, must not misread as 413,559.
        if let Ok(img37) = image::open(base.join("tap_0037.png")) {
            let rgb37 = img37.to_rgb8();
            let rois = OcrRoiConfig::default();
            let hud =
                read_battle_numeric_hud_batched(&rgb37, &rois, NumericOcrMode::Accurate, true);
            let hp = match hud.servant_hp[0] {
                Some(v) if (1..=100_000).contains(&v) => v,
                _ => {
                    let [hx0, hy0, hx1, hy1] = rois.servant_hp[0];
                    ocr_int_roi(&rgb37, hx0, hy0.saturating_add(4), hx1, hy1, 3, 1, 100_000)
                        .unwrap_or(-1)
                }
            };
            assert!(
                (13_000..=14_000).contains(&hp),
                "tap_0037.png Merlin HP should read ~13559, got {hp}"
            );
        }
    }
}

#[test]
#[cfg(target_os = "macos")]
fn command_anchor_survives_consecutive_card_selections() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let frames = root.join("artifacts/recordings/20261212_110042_manual/frames");
    if !frames.exists() {
        return;
    }
    for i in 75..=79 {
        let frame = image::open(frames.join(format!("tap_{i:04}.png"))).unwrap().to_rgb8();
        assert_eq!(
            cardstrip::has_command_cards(&frame) && has_real_command_back_ocr(&frame),
            (76..=78).contains(&i), "tap {i}"
        );
    }
}
