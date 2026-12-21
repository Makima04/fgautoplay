//! Automated Craft Essence Bomb maker (`自动搓丸子` / CE Bomb) for FGO CN.
//!
//! Inspired by Fate-Grand-Automata's `CEBomb` workflow and built on top of `fgo-scene`'s
//! OCR-first `ScreenGraph` BFS navigation + `OperationRoundResult` architecture:
//! - Default strategy: **Two-stage QP-saving (`TwoStageStar1`)**:
//!   1. **MakeMiniBombs**: picks Lv.1 un-MLB 1★ bases (`1/10`), feeds exactly 1 round (up to
//!      20 fodder) per base to keep QP cost minimal, repeating until `mini_bombs_per_merge`
//!      (default 20) mini-bombs are ready.
//!   2. **FeedBigBomb**: switches to an MLB 1★ base (`cap == 50`), feeds the mini-bomb batch,
//!      rechecking stock on the same base until full or the picker is exhausted,
//!      repeating until `max_bombs` big bombs are completed.
//! - Also supports `TwoStageStar2` (Lv.55 MLB 2★ big bombs), direct `Star1Mlb` / `Star2Mlb`,
//!   and `CurrentSelected`.
//! - Hard safety invariant: **never** selects 4★ or 5★ CEs as fodder (enforced at the config
//!   type level: only 1★/2★/3★/EXP fodder toggles exist) and respects game-side lock protection.
//! - Automatically stops cleanly on QP shortage (`量子不足`/`QP不足`) or fodder exhaustion.

mod base_scan;
mod base_select;
mod confirmation;
mod filter;
mod helpers;
mod merge;
mod round;
mod stock;
#[cfg(test)]
mod tests;
use self::helpers::*;
use filter::{is_filter_modal, BaseFilter};
use round::Round;

use std::fs;
use std::path::Path;

use fgo_device::DeviceIo;
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::auto_raise::parse_left_level_pair;
use crate::operation::{
    frame_mean_abs_diff, has_loading_indicator, GotoScreenOp, OperationGuard, OperationRoundResult,
};
use crate::roster_scanner::{
    filter_rarity_pos, ENHANCE_EMPTY_CARD_POS, ENHANCE_RESELECT_BTN_POS, FILTER_CANCEL_POS,
    FILTER_RESET_POS, PICKER_FILTER_BTN_POS,
};
use crate::screen_graph::{classify_nav_screen, NavScreen};
use crate::vision_ocr::OcrBox;

const ENHANCE_EXEC_BTN_POS: (i32, i32) = (1140, 665);
const RECOMMEND_SELECT_BTN_POS: (i32, i32) = (1089, 170);

const BASE_PICK_SETTLE_TICKS: u8 = 2;
const BASE_PICK_SETTLE_MAX_WAIT: u8 = 14;
/// Base CE selection strategy for CE Bomb making.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CeBombBaseMode {
    /// Two-stage QP-saving: craft Lv.1 un-MLB 1★ mini-bombs (1 round each) then merge into MLB 1★ Lv.50 big bombs.
    #[default]
    TwoStageStar1,
    /// Two-stage space-saving: craft Lv.1 un-MLB 2★ mini-bombs (1 round each) then merge into MLB 2★ Lv.55 big bombs.
    TwoStageStar2,
    /// Direct feed into 1★ MLB (Lv.50, 1,896,250 EXP) base.
    Star1Mlb,
    /// Direct feed into 2★ MLB (Lv.55, 2,535,500 EXP) base.
    Star2Mlb,
    /// Feed only whichever CE is currently loaded in the `概念礼装强化` base slot.
    CurrentSelected,
}

impl CeBombBaseMode {
    pub const ALL: &'static [CeBombBaseMode] = &[
        CeBombBaseMode::TwoStageStar1,
        CeBombBaseMode::TwoStageStar2,
        CeBombBaseMode::Star1Mlb,
        CeBombBaseMode::Star2Mlb,
        CeBombBaseMode::CurrentSelected,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CeBombBaseMode::TwoStageStar1 => "二阶省QP · 1★优先，缺少时用2★→Lv.50大丸子 (推荐)",
            CeBombBaseMode::TwoStageStar2 => "二阶省仓 · 2★小丸子→Lv.55大丸子",
            CeBombBaseMode::Star1Mlb => "直喂 1★ 满破基底 (Lv.50)",
            CeBombBaseMode::Star2Mlb => "直喂 2★ 满破基底 (Lv.55)",
            CeBombBaseMode::CurrentSelected => "仅喂当前已选基底",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            CeBombBaseMode::TwoStageStar1 => "2阶1★",
            CeBombBaseMode::TwoStageStar2 => "2阶2★",
            CeBombBaseMode::Star1Mlb => "直喂1★",
            CeBombBaseMode::Star2Mlb => "直喂2★",
            CeBombBaseMode::CurrentSelected => "当前基底",
        }
    }

    pub fn is_two_stage(self) -> bool {
        matches!(
            self,
            CeBombBaseMode::TwoStageStar1 | CeBombBaseMode::TwoStageStar2
        )
    }

    pub fn target_rarity(self) -> Option<u8> {
        match self {
            CeBombBaseMode::TwoStageStar1 | CeBombBaseMode::Star1Mlb => Some(1),
            CeBombBaseMode::TwoStageStar2 | CeBombBaseMode::Star2Mlb => Some(2),
            CeBombBaseMode::CurrentSelected => None,
        }
    }

    /// Expected MLB level cap of the target big bomb (`50` for 1★, `55` for 2★).
    pub fn big_bomb_cap(self) -> u8 {
        match self {
            CeBombBaseMode::TwoStageStar2 | CeBombBaseMode::Star2Mlb => 55,
            _ => 50,
        }
    }
}

/// High-level workflow phase for CE Bomb making.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CeBombPhase {
    /// Direct feeding mode (single-stage).
    Direct,
    /// Two-stage Phase 1: craft mini-bombs (feed Lv.1 un-MLB bases 1 round each).
    #[default]
    MakeMiniBombs,
    /// Two-stage Phase 2: merge crafted mini-bombs into the MLB big bomb until Lv.MAX.
    FeedBigBomb,
}

impl CeBombPhase {
    pub fn label(self) -> &'static str {
        match self {
            CeBombPhase::Direct => "直喂大丸子",
            CeBombPhase::MakeMiniBombs => "阶段1 · 搓小丸子",
            CeBombPhase::FeedBigBomb => "阶段2 · 合成大丸子",
        }
    }
}

/// Persistent configuration for `config/ce_bomb.json`.
///
/// Hard safety invariant: 4★ and 5★ CEs are never exposed as fodder options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CeBombConfig {
    pub base_mode: CeBombBaseMode,
    pub use_star1_fodder: bool,
    pub use_star2_fodder: bool,
    pub use_star3_fodder: bool,
    pub use_exp_fodder: bool,
    /// Target number of completed big bombs (`0` = keep going until fodder or QP runs out).
    pub max_bombs: u32,
    /// In two-stage mode, how many 1-round mini-bombs to craft per batch before merging into the big bomb.
    pub mini_bombs_per_merge: u32,
    /// Hard safety ceiling on total enhance rounds per run.
    pub max_enhance_rounds: u32,
}

impl Default for CeBombConfig {
    fn default() -> Self {
        Self {
            base_mode: CeBombBaseMode::TwoStageStar1,
            use_star1_fodder: true,
            use_star2_fodder: true,
            use_star3_fodder: false,
            use_exp_fodder: true,
            max_bombs: 1,
            mini_bombs_per_merge: 20,
            max_enhance_rounds: 600,
        }
    }
}

impl CeBombConfig {
    pub fn sanitize(&mut self) {
        if self.base_mode != CeBombBaseMode::TwoStageStar1
            && !self.use_star1_fodder
            && !self.use_star2_fodder
            && !self.use_star3_fodder
            && !self.use_exp_fodder
        {
            self.use_star1_fodder = true;
            self.use_star2_fodder = true;
        }
        self.mini_bombs_per_merge = self.mini_bombs_per_merge.clamp(5, 40);
        if self.max_enhance_rounds == 0 {
            self.max_enhance_rounds = 600;
        }
        if self.base_mode.is_two_stage() && self.max_bombs > 0 {
            let needed_ceiling = self.max_bombs.saturating_mul(160);
            if self.max_enhance_rounds < needed_ceiling {
                self.max_enhance_rounds = needed_ceiling;
            }
        }
    }

    pub fn load(path: &Path) -> Self {
        let mut cfg = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut copy = self.clone();
        copy.sanitize();
        let json = serde_json::to_string_pretty(&copy)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(path, json)
    }

    pub fn fodder_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.use_star1_fodder {
            parts.push("1★");
        }
        if self.use_star2_fodder {
            parts.push("2★");
        }
        if self.use_star3_fodder {
            parts.push("3★");
        }
        if self.use_exp_fodder {
            parts.push("经验礼装");
        }
        if parts.is_empty() {
            "未启用".to_string()
        } else {
            parts.join(" + ")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CeBombStage {
    Navigate,
    SelectBase,
    FeedFodder,
    WaitAnim,
    Done,
}

impl CeBombStage {
    pub fn label(self) -> &'static str {
        match self {
            CeBombStage::Navigate => "导航至礼装强化",
            CeBombStage::SelectBase => "选择丸子基底",
            CeBombStage::FeedFodder => "喂食狗粮合成",
            CeBombStage::WaitAnim => "等待强化动画",
            CeBombStage::Done => "搓丸子完成",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CeBombStopReason {
    UnsafeMaterials {
        detail: &'static str,
    },
    TargetBombsCompleted {
        bombs_completed: u32,
        mini_bombs_total: u32,
        rounds_done: u32,
    },
    CurrentBaseMaxed {
        current_level: u8,
        cap_level: u8,
        rounds_done: u32,
    },
    InsufficientFodder {
        bombs_completed: u32,
        mini_bombs_total: u32,
        rounds_done: u32,
    },
    InsufficientQp {
        bombs_completed: u32,
        mini_bombs_total: u32,
        rounds_done: u32,
    },
    NoEligibleBase {
        phase: CeBombPhase,
        bombs_completed: u32,
        mini_bombs_total: u32,
        rounds_done: u32,
    },
    MaxRoundsReached {
        bombs_completed: u32,
        mini_bombs_total: u32,
        rounds_done: u32,
    },
    RetryLimitExceeded {
        detail: String,
    },
}

impl CeBombStopReason {
    pub fn is_completed(&self) -> bool {
        matches!(
            self,
            CeBombStopReason::TargetBombsCompleted { .. }
                | CeBombStopReason::CurrentBaseMaxed { .. }
        )
    }

    pub fn summary_cn(&self) -> String {
        match self {
            CeBombStopReason::UnsafeMaterials { detail } => format!("素材安全停机：{detail}"),
            CeBombStopReason::TargetBombsCompleted {
                bombs_completed,
                mini_bombs_total,
                rounds_done,
            } => {
                if *mini_bombs_total > 0 {
                    format!(
                        "已完成目标 {bombs_completed} 颗大丸子 (搓小丸子 {mini_bombs_total} 颗 / 共强化 {rounds_done} 轮)"
                    )
                } else {
                    format!("已完成目标 {bombs_completed} 颗大丸子 (共强化 {rounds_done} 轮)")
                }
            }
            CeBombStopReason::CurrentBaseMaxed {
                current_level,
                cap_level,
                rounds_done,
            } => format!("当前基底已满级 Lv.{current_level}/{cap_level} (共强化 {rounds_done} 轮)"),
            CeBombStopReason::InsufficientFodder {
                bombs_completed,
                mini_bombs_total,
                rounds_done,
            } => format!(
                "可用狗粮/素材已耗尽，自动停机 (已完成 {bombs_completed} 颗大丸子 / 小丸子 {mini_bombs_total} 颗 / 共强化 {rounds_done} 轮)"
            ),
            CeBombStopReason::InsufficientQp {
                bombs_completed,
                mini_bombs_total,
                rounds_done,
            } => format!(
                "QP 不足，自动停机 (已完成 {bombs_completed} 颗大丸子 / 小丸子 {mini_bombs_total} 颗 / 共强化 {rounds_done} 轮)"
            ),
            CeBombStopReason::NoEligibleBase {
                phase,
                bombs_completed,
                mini_bombs_total,
                rounds_done,
            } => {
                let need = match phase {
                    CeBombPhase::MakeMiniBombs => "未满破 Lv.1 小丸子基底",
                    CeBombPhase::FeedBigBomb => "满破未满级大丸子基底 (Lv.<50/55)",
                    CeBombPhase::Direct => "可用的未满级丸子基底",
                };
                format!(
                    "未找到{need}，自动停机 (已完成 {bombs_completed} 颗大丸子 / 小丸子 {mini_bombs_total} 颗 / 共强化 {rounds_done} 轮)"
                )
            }
            CeBombStopReason::MaxRoundsReached {
                bombs_completed,
                mini_bombs_total,
                rounds_done,
            } => format!(
                "达到单次最大强化轮次上限 ({rounds_done} 轮，大丸子 {bombs_completed} 颗 / 小丸子 {mini_bombs_total} 颗)"
            ),
            CeBombStopReason::RetryLimitExceeded { detail } => {
                format!("搓丸子重试超限: {detail}")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CeAnimState {
    Idle,
    Pending { ticks_left: u8 },
    Playing { stagnant: u8, total: u16 },
}

/// Stateful, OCR-first CE Bomb maker (`自动搓丸子`).
#[derive(Debug, Clone)]
pub struct CeBombOp {
    cfg: CeBombConfig,
    phase: CeBombPhase,
    stage: CeBombStage,
    goto_op: Option<GotoScreenOp>,
    guard: OperationGuard,
    anim_state: CeAnimState,
    last_banner: Option<&'static str>,
    anim_prev_frame: Option<RgbImage>,
    current_level: u8,
    current_cap: u8,
    bombs_completed: u32,
    mini_bombs_batch: u32,
    mini_bombs_total: u32,
    merge_picker: Option<merge::MergePicker>,
    round: Round,
    stock: stock::Stock,
    allow_base_rarity_fodder: bool,
    rounds_done: u32,
    just_executed_recommend: bool,
    empty_recommend_streak: u8,
    // Base picker micro-state
    base_filter: BaseFilter,
    base_filter_scrolls: u8,
    base_pick_slot_idx: usize,
    scan: base_scan::Scan,
    base_pick_settle_ticks: u8,
    base_pick_settle_total: u8,
    base_pick_prev_frame: Option<RgbImage>,
    stop_reason: Option<CeBombStopReason>,
}

impl CeBombOp {
    pub fn new(mut cfg: CeBombConfig) -> Self {
        cfg.sanitize();
        let initial_phase = if cfg.base_mode.is_two_stage() {
            CeBombPhase::MakeMiniBombs
        } else {
            CeBombPhase::Direct
        };
        let fodder = if cfg.use_star3_fodder {
            Some(3)
        } else if cfg.use_star2_fodder {
            Some(2)
        } else if cfg.use_star1_fodder {
            Some(1)
        } else {
            None
        };
        let initial_cap = cfg.base_mode.big_bomb_cap();
        Self {
            cfg,
            phase: initial_phase,
            stage: CeBombStage::Navigate,
            goto_op: None,
            guard: OperationGuard::new(24, 1),
            anim_state: CeAnimState::Idle,
            last_banner: None,
            anim_prev_frame: None,
            current_level: 1,
            current_cap: initial_cap,
            bombs_completed: 0,
            mini_bombs_batch: 0,
            mini_bombs_total: 0,
            merge_picker: None,
            round: Round::Idle,
            stock: stock::Stock {
                fodder,
                ..Default::default()
            },
            allow_base_rarity_fodder: false,
            rounds_done: 0,
            just_executed_recommend: false,
            empty_recommend_streak: 0,
            base_filter: BaseFilter::Reset,
            base_filter_scrolls: 0,
            base_pick_slot_idx: 0,
            scan: Default::default(),
            base_pick_settle_ticks: 0,
            base_pick_settle_total: 0,
            base_pick_prev_frame: None,
            stop_reason: None,
        }
    }

    pub fn phase(&self) -> CeBombPhase {
        self.phase
    }

    pub fn stage(&self) -> CeBombStage {
        self.stage
    }

    pub fn current_level(&self) -> u8 {
        self.current_level
    }

    pub fn current_cap(&self) -> u8 {
        self.current_cap
    }

    pub fn bombs_completed(&self) -> u32 {
        self.bombs_completed
    }

    pub fn mini_bombs_batch(&self) -> u32 {
        self.mini_bombs_batch
    }

    pub fn mini_bombs_total(&self) -> u32 {
        self.mini_bombs_total
    }

    pub fn mini_bombs_per_merge(&self) -> u32 {
        self.cfg.mini_bombs_per_merge
    }

    pub fn rounds_done(&self) -> u32 {
        self.rounds_done
    }

    pub fn stop_reason(&self) -> Option<&CeBombStopReason> {
        self.stop_reason.as_ref()
    }

    pub fn in_cooldown(&self) -> bool {
        self.stop_reason.is_none() && self.guard.in_cooldown()
    }

    fn finish_with(&mut self, reason: CeBombStopReason) -> OperationRoundResult {
        let mut msg = reason.summary_cn();
        if !reason.is_completed() && self.saving() {
            if let Some(level) = self.stock.big_level {
                msg.push_str(&format!("，大丸子 Lv.{level}/50"));
            }
        }
        let ok = reason.is_completed();
        self.stop_reason = Some(reason);
        if ok {
            self.stage = CeBombStage::Done;
            OperationRoundResult::Success {
                status: "ce_bomb_completed",
                tap: None,
                detail: msg,
            }
        } else {
            OperationRoundResult::Fail { reason: msg }
        }
    }

    fn tap_and_retry(
        &mut self,
        tap: (i32, i32),
        dry_run: bool,
        device: &mut dyn DeviceIo,
        label: &'static str,
    ) -> OperationRoundResult {
        if let Err(detail) = self.guard.record_retry(label) {
            return self.finish_with(CeBombStopReason::RetryLimitExceeded { detail });
        }
        if !dry_run {
            if let Err(err) = device.tap(tap.0, tap.1) {
                return OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                };
            }
        }
        self.guard.trigger_cooldown();
        OperationRoundResult::Retry {
            wait_ms: 480,
            tap: Some(tap),
            detail: label.to_string(),
        }
    }

    /// Advance one tick of the CE Bomb FSM.
    pub fn step(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if let Some(reason) = self.stop_reason.clone() {
            return if reason.is_completed() {
                OperationRoundResult::Success {
                    status: "ce_bomb_completed",
                    tap: None,
                    detail: reason.summary_cn(),
                }
            } else {
                OperationRoundResult::Fail {
                    reason: reason.summary_cn(),
                }
            };
        }

        if self.guard.tick_cooldown() {
            return OperationRoundResult::Wait {
                wait_ms: 380,
                detail: format!("ce_bomb_{}_cooldown", self.stage.label()),
            };
        }

        if self.round == Round::Idle && self.rounds_done >= self.cfg.max_enhance_rounds {
            return self.finish_with(CeBombStopReason::MaxRoundsReached {
                bombs_completed: self.bombs_completed,
                mini_bombs_total: self.mini_bombs_total,
                rounds_done: self.rounds_done,
            });
        }

        let full_text = join_text(boxes);
        let screen = classify_nav_screen(boxes);
        // 1. Global hard blockers (QP / fodder exhaustion).
        if contains_any(&full_text, &["量子不足", "QP不足"]) {
            return self.finish_with(CeBombStopReason::InsufficientQp {
                bombs_completed: self.bombs_completed,
                mini_bombs_total: self.mini_bombs_total,
                rounds_done: self.rounds_done,
            });
        }
        // The game displays the same warning for enhanced-only and rare
        // fodder. Never authorize it via the background 执行 or a generic 决定.
        if contains_any(&full_text, &["选择对象确认", "选择了「★"])
            || (full_text.contains("推荐素材选择") && full_text.contains("决定"))
        {
            return self.unsafe_materials("推荐素材对象确认，请取消并清空预选素材");
        }
        if let Some(result) =
            self.check_material_lock(frame, boxes, &full_text, screen, dry_run, device)
        {
            return result;
        }
        // No navigation, picker, or stock action may run while a round owns the base.
        if self.round != Round::Idle || has_ce_confirm_modal(&full_text) {
            return self.step_round(screen, frame, boxes, &full_text, dry_run, device);
        }
        if self.stage == CeBombStage::Navigate
            && screen == Some(NavScreen::CeEnhancePicker)
            && self.cfg.base_mode.is_two_stage()
        {
            self.stage = CeBombStage::SelectBase;
        }

        if self.stock.leaving_materials {
            if screen != Some(NavScreen::CeEnhance) {
                return self.wait_verified("等待返回礼装强化页");
            }
            self.stock.leaving_materials = false;
            if self.phase == CeBombPhase::FeedBigBomb && self.stock.minis_exhausted {
                self.phase = CeBombPhase::MakeMiniBombs;
                self.base_filter = BaseFilter::Reset;
                return self.enter_base_selection(boxes, true, true, dry_run, device);
            }
        }
        if contains_any(
            &full_text,
            &[
                "没有可选择",
                "无可选择",
                "没有符合条件",
                "不存在可作为素材",
                "未持有强化素材",
            ],
        ) {
            if self.saving()
                && self.phase == CeBombPhase::MakeMiniBombs
                && self.stage == CeBombStage::SelectBase
                && self.base_filter == BaseFilter::Applied
                && self.stock.pending_base.is_none()
            {
                if let Some(close) = find_centered_close_modal(boxes) {
                    return self.tap_and_retry(close, dry_run, device, "dismiss_empty_base_filter");
                }
                return self.exhausted_base_page(boxes, dry_run, device);
            }
            if self.saving()
                && self.phase == CeBombPhase::MakeMiniBombs
                && self.just_executed_recommend
            {
                if let Some(tap) = find_centered_close_modal(boxes) {
                    self.lower_tier();
                    self.stock.leaving_materials = true;
                    return self.tap_and_retry(tap, dry_run, device, "dismiss_empty_fodder_tier");
                }
                if screen == Some(NavScreen::CeEnhance) {
                    self.lower_tier();
                    return OperationRoundResult::Wait {
                        wait_ms: 350,
                        detail: "三星推荐为空，准备检查下一档素材".into(),
                    };
                }
                return self.wait_verified("等待关闭三星素材不足提示");
            }
            // An inherited filter may hide all materials before we set our own.
            if self
                .merge_picker
                .as_ref()
                .is_some_and(|p| p.selected == 0 && !p.submitted)
                && screen == Some(NavScreen::CeEnhanceMaterialPicker)
            {
                return self.select_minis(frame, boxes, dry_run, device);
            }
            // In two-stage MakeMiniBombs, if we already crafted some mini-bombs in this batch,
            // dismiss the modal (if any) and merge them into the big bomb before stopping.
            if !self.saving()
                && self.phase == CeBombPhase::MakeMiniBombs
                && self.mini_bombs_batch > 0
            {
                self.phase = CeBombPhase::FeedBigBomb;
                self.base_filter = BaseFilter::Reset;
                self.merge_picker = None;
                if let Some(close_tap) = find_centered_close_modal(boxes) {
                    return self.tap_and_retry(
                        close_tap,
                        dry_run,
                        device,
                        "dismiss_fodder_empty_then_merge",
                    );
                }
                return self.enter_base_selection(boxes, true, true, dry_run, device);
            }
            return self.finish_with(CeBombStopReason::InsufficientFodder {
                bombs_completed: self.bombs_completed,
                mini_bombs_total: self.mini_bombs_total,
                rounds_done: self.rounds_done,
            });
        }

        if full_text.contains("推荐素材选择") {
            if self.phase == CeBombPhase::FeedBigBomb {
                return self.unsafe_materials("合并小丸子不使用推荐选择，请取消");
            }
            if self.just_executed_recommend {
                return self.wait_verified("等待推荐素材返回");
            }
            let Some(exec) = find_button(boxes, &["执行"], [940., 580., 1170., 690.]) else {
                return self.wait_verified("等待推荐设置完整显示");
            };
            match self.next_recommend_sync_tap(frame, boxes) {
                Ok(Some((tap, label))) => return self.tap_and_retry(tap, dry_run, device, label),
                Err(why) => return self.wait_verified(why),
                Ok(None) => {}
            }
            self.just_executed_recommend = true;
            return self.tap_and_retry(exec, dry_run, device, "confirm_ce_recommend_select");
        }

        if self.merge_picker.is_some() && is_filter_modal(&full_text) {
            return self.step_material_filter(frame, boxes, &full_text, dry_run, device);
        }
        if screen == Some(NavScreen::CeEnhanceMaterialPicker) && self.merge_picker.is_some() {
            return self.select_minis(frame, boxes, dry_run, device);
        }

        if self.merge_picker.is_some() && screen != Some(NavScreen::CeEnhance) {
            return self.wait_verified("等待礼装素材选择页");
        }

        if let Some(result) = self.dismiss_result(screen, boxes, &full_text, dry_run, device) {
            return result;
        }

        // 6. Base selection mode (`SelectBase`) on `CeEnhancePicker` or `筛选设定` modal.
        if self.stage == CeBombStage::SelectBase {
            return self.step_select_base(screen, frame, boxes, &full_text, dry_run, device);
        }

        // Dismiss stray filter modal if we aren't actively selecting a base.
        if is_filter_modal(&full_text) {
            return self.tap_and_retry(
                FILTER_CANCEL_POS,
                dry_run,
                device,
                "dismiss_stray_ce_filter",
            );
        }

        // 7. Ensure we are on `NavScreen::CeEnhance`.
        if screen != Some(NavScreen::CeEnhance) {
            self.stage = CeBombStage::Navigate;
            let op = self.goto_op.get_or_insert_with(|| {
                GotoScreenOp::new(NavScreen::CeEnhance).with_limits(14, 1, 10)
            });
            return match op.step_with_frame(Some(frame), boxes, dry_run, device) {
                OperationRoundResult::Success { .. } => {
                    self.goto_op = None;
                    self.stage = CeBombStage::FeedFodder;
                    OperationRoundResult::Retry {
                        wait_ms: 250,
                        tap: None,
                        detail: "arrived_ce_enhance".to_string(),
                    }
                }
                OperationRoundResult::Fail { reason } => {
                    self.finish_with(CeBombStopReason::RetryLimitExceeded { detail: reason })
                }
                other => other,
            };
        }
        self.goto_op = None;

        self.step_base(frame, boxes, &full_text, false, dry_run, device)
    }

}
