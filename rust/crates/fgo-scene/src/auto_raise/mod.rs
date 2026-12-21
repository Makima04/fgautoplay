//! Data-driven Servant Auto-Raise (Multi-Servant Queue: Deterministic Filtered Selection +
//! Level Up + Ascension + Skills 9-9-9 + Pure Prism / 白方块 Automatic Restocking).
//!
//! Calibrated directly against real FGO CN 1280×720 screenshots (`artifacts/raw/auto_raise/`):
//! - Uses `推荐选择` -> `推荐素材选择(执行)` -> `强化` -> `是否进行强化合成?(决定)`.
//! - Uses `前往灵基再临` direct shortcut and hard-blocks `前往圣杯转临` (never auto-grails).
//! - Uses 5-slot fixed ROI digit OCR + red-pixel shortage detection (`所需`/`持有`).
//! - Uses horizontal 3-slot `等级 X/10` skill parsing + active skill slot clicking (clamped `<= 9`).
//! - Uses `筛选设定` (Rarity + Class) + overlay-resistant upper-face matching + Saint Graph
//!   closed-loop OCR verification for deterministic servant selection across multi-servant queues.
//! - Uses dark-outline ROI OCR + quantity slider/`+`/`-` verification in `纯净棱镜兑换`.


mod ocr_shop;
mod types;

pub use ocr_shop::*;
pub use types::*;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;

use fgo_device::DeviceIo;
use image::RgbImage;

use crate::operation::{
    GotoScreenOp, OperationGuard, OperationRoundResult, frame_mean_abs_diff, has_loading_indicator,
};
use crate::roster_scanner::{
    ENHANCE_EMPTY_CARD_POS, ENHANCE_RESELECT_BTN_POS, FILTER_CANCEL_POS, FILTER_CONFIRM_POS,
    FILTER_RESET_POS, PICKER_FILTER_BTN_POS, PICKER5_SCROLLBAR_TOP_POS, PickerScrollbarState,
    describe_selected_saint_graph, filter_class_pos, filter_rarity_pos,
    is_enhance_servant_selected, picker5_deselected_slot_distance, picker5_grid_diff,
    picker5_scrollbar_state, rank_picker5_candidates, saint_graph_class_matches,
    verify_selected_saint_graph_with_frame,
};
use crate::screen_graph::{NavScreen, classify_nav_screen};
use crate::vision_ocr::OcrBox;

use ocr_shop::{
    contains_any, find_button, find_centered_close_modal, frame_region_mean_diff, is_sources_modal,
    join_text,
};
use types::{
    GOTO_ASCENSION_BTN_POS, GOTO_ASCENSION_BTN_ROI, GOTO_SERVANT_ENHANCE_BTN_POS,
    GOTO_SERVANT_ENHANCE_BTN_ROI,
};

/// Micro-state for deterministic filtered servant selection on `从者强化` / `灵基再临` / `技能强化`.
#[derive(Debug, Clone)]
struct SelectServantState {
    target_screen: NavScreen,
    return_stage: AutoRaiseStage,
    filter_applied: bool,
    used_cached_filter: bool,
    filter_step: u8, // 0=reset, 1=rarity, 2=class, 3=confirm
    scroll_reset_done: bool,
    scrolls_done: u8,
    picker_prev_frame: Option<RgbImage>,
    tried_positions: Vec<(i32, i32)>,
    last_pick_dist: Option<f64>,
    last_pick_margin: Option<f64>,
    awaiting_verify: bool,
    verify_unknown_ticks: u8,
    verify_mismatch_ticks: u8,
    resetting_filter_before_skip: bool,
    reset_step: u8,
}

impl SelectServantState {
    fn new(target_screen: NavScreen, return_stage: AutoRaiseStage) -> Self {
        Self {
            target_screen,
            return_stage,
            filter_applied: false,
            used_cached_filter: false,
            filter_step: 0,
            scroll_reset_done: false,
            scrolls_done: 0,
            picker_prev_frame: None,
            tried_positions: Vec::new(),
            last_pick_dist: None,
            last_pick_margin: None,
            awaiting_verify: false,
            verify_unknown_ticks: 0,
            verify_mismatch_ticks: 0,
            resetting_filter_before_skip: false,
            reset_step: 0,
        }
    }

    fn picker_screen(&self) -> NavScreen {
        match self.target_screen {
            NavScreen::Ascension => NavScreen::AscensionPicker,
            NavScreen::SkillEnhance => NavScreen::SkillEnhancePicker,
            _ => NavScreen::ServantEnhancePicker,
        }
    }
}

/// Explicit two-phase animation lifecycle after tapping `决定` on an enhancement confirm modal.
/// Prevents the `Connecting...` / pre-cutscene transition race (`SAK-17`) and replaces fixed
/// `play_ticks` cutoffs with dynamic motion-, loading-, and progress-driven stagnation detection
/// (`SAK-21`) so long 4th-Ascension cutscenes never time out prematurely while frozen unknown
/// screens still exit promptly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnhanceAnimState {
    Idle,
    /// Tapped `决定`; waiting passively for the screen to transition into the cutscene
    /// (or show objective post-upgrade progress on `expected`).
    PendingStart {
        pending_ticks: u8,
        max_stagnant: u8,
        max_total: u16,
        prev_level: Option<u8>,
        prev_cap: Option<u8>,
        prev_skill: Option<(usize, u8)>,
    },
    /// Cutscene / result banner sequence has started (`screen != Some(expected)` observed).
    /// Resets `stagnant_ticks = 0` whenever the frame moves (`frame_mean_abs_diff >= 2.0`) or
    /// loading is active (`Connecting`/`通信中`), fast-forwarding until `expected` returns.
    Playing {
        stagnant_ticks: u8,
        max_stagnant: u8,
        total_ticks: u16,
        max_total: u16,
    },
}

/// Stateful, bounded-retry Auto-Raise controller supporting multi-servant queues.
#[derive(Debug, Clone)]
pub struct AutoRaiseOp {
    cfg: AutoRaiseConfig,
    db: EnhanceDb,
    queue: Vec<AutoRaiseTarget>,
    queue_idx: usize,
    dex_faces_dir: Option<PathBuf>,
    assets_dir: Option<PathBuf>,
    stage: AutoRaiseStage,
    return_stage: AutoRaiseStage,
    goto_op: Option<GotoScreenOp>,
    select_state: Option<SelectServantState>,
    guard: OperationGuard,
    shop_scroll_guard: OperationGuard,
    shop_qty_guard: OperationGuard,
    /// Tracks consecutive `推荐选择 -> 执行` rounds that returned without populating embers.
    empty_recommend_streak: u8,
    just_executed_recommend: bool,
    /// Two-phase post-confirm animation state (`Idle -> PendingStart -> Playing -> Idle`).
    anim_state: EnhanceAnimState,
    /// Previous frame observed during `EnhanceAnimState::Playing` for dynamic MAD motion detection.
    anim_prev_frame: Option<RgbImage>,
    /// Consecutive frames classified as an unexpected screen during an active enhancement animation.
    /// Requires 2 consecutive frames before aborting the animation guard (prevents 1-frame fade misreads).
    anim_unexpected_ticks: u8,
    post_ascend_return: bool,
    current_level: u8,
    current_cap: u8,
    level_observed: bool,
    current_skills: [u8; 3],
    observed_skills: [Option<u8>; 3],
    active_skill_idx: usize,
    selected_skill_slot: Option<usize>,
    /// Per-picker cached `(rarity, class_name)` filter already applied in game,
    /// avoiding redundant `筛选 -> 回到初始设定 -> 星级 -> 职阶 -> 决定` clicks when returning
    /// to the same picker for the same servant or consecutive same-rarity/class servants.
    applied_picker_filters: HashMap<NavScreen, (u8, String)>,
    /// Most recently verified `(screen, servant_id)` loaded in the left Saint Graph slot,
    /// preventing a single-frame OCR miss from kicking a verified servant back into selection.
    verified_screen_servant: Option<(NavScreen, i32)>,
    /// Try `主要获取来源 -> 通过「纯净棱镜兑换」获得` direct teleport before falling back to menu nav.
    try_direct_source_jump: bool,
    /// True only after actually tapping `通过「纯净棱镜兑换」获得` or its jump confirmation.
    source_jump_tapped: bool,
    source_jump_scrolls: u8,
    source_jump_open_attempts: u8,
    source_jump_wait_ticks: u8,
    source_jump_prev_frame: Option<RgbImage>,
    /// Deterministic 0-based Pure Prism entry ordinals computed outside `主要获取来源` from
    /// `stage_cost` + `gaps` (e.g. `[1]` = skip 1st sufficient material, tap 2nd entry directly).
    source_jump_target_prism_ordinals: Vec<u8>,
    /// Number of preceding Pure Prism entries already seen & skipped inside `主要获取来源`.
    source_jump_seen_prism_count: u8,
    /// Last skipped Pure Prism card Y center for cross-frame upward-scroll deduplication.
    source_jump_last_prism_cy: Option<f64>,
    /// True when we arrived in `PurePrismShop` mid-list via direct source teleport.
    shop_scrolled_from_mid: bool,
    shop_prev_frame: Option<RgbImage>,
    /// Consecutive unchanged frames at the bottom of `PurePrismShop` during normal top-down scan.
    shop_bottom_streak: u8,
    /// True only after tapping `交换` on the Pure Prism modal, isolating `close_exchange_done_modal`
    /// so it can never mistakenly dismiss `主要获取来源` on a single-frame header OCR miss (`SAK-29`).
    awaiting_exchange_done_modal: bool,
    /// Last verified modal quantity while stepping `+`/`-`, preventing single-frame OCR drops
    /// (e.g. `3 -> 1`) from triggering an unintended slider jump.
    last_modal_qty: Option<u32>,
    /// Consecutive identical fallback quantity reads `(qty, streak)` when qty-row & cost-row
    /// persistently disagree; accepts at streak >= 3 instead of deadlocking for 35 ticks.
    qty_ocr_stable_candidate: Option<(u32, u8)>,
    /// Consecutive `cancel_wrong_pure_prism_modal` triggers without advancing/scrolling the shop,
    /// halting cleanly at 3 instead of oscillating between select & cancel (`SAK-30`).
    modal_wrong_item_cancels: u8,
    /// Items confirmed during the current `BuyPurePrism` trip: `(item_name, owned_before, step_deficit)`.
    pending_restock_audit: Vec<(String, u32, u32)>,
    /// Closed-loop post-restock guard (`SAK-29`): `(return_stage, servant_id, audited_items)`.
    /// Cleared whenever an enhancement succeeds or servant changes; halts immediately if a
    /// just-purchased item returns to the same stage with no deficit reduction (wrong-item loop).
    last_restock_check: Option<(AutoRaiseStage, Option<i32>, Vec<(String, u32, u32)>)>,
    pending_purchases: Vec<MaterialGap>,
    deferred_unbuyable_gaps: Vec<MaterialGap>,
    pure_prisms_spent: u32,
    reports: Vec<ServantRaiseReport>,
    stop_reason: Option<AutoRaiseStopReason>,
}

impl AutoRaiseOp {
    pub fn new(mut cfg: AutoRaiseConfig, db: EnhanceDb) -> Self {
        cfg.sanitize();
        let queue = cfg.effective_queue();
        let initial_stage = cfg.initial_stage();
        Self {
            cfg,
            db,
            queue,
            queue_idx: 0,
            dex_faces_dir: None,
            assets_dir: None,
            stage: initial_stage,
            return_stage: initial_stage,
            goto_op: None,
            select_state: None,
            guard: OperationGuard::new(24, 1),
            shop_scroll_guard: OperationGuard::new(60, 1),
            shop_qty_guard: OperationGuard::new(35, 0),
            empty_recommend_streak: 0,
            just_executed_recommend: false,
            anim_state: EnhanceAnimState::Idle,
            anim_prev_frame: None,
            anim_unexpected_ticks: 0,
            post_ascend_return: false,
            current_level: 1,
            current_cap: 50,
            level_observed: false,
            current_skills: [1, 1, 1],
            observed_skills: [None, None, None],
            active_skill_idx: 0,
            selected_skill_slot: None,
            applied_picker_filters: HashMap::new(),
            verified_screen_servant: None,
            try_direct_source_jump: false,
            source_jump_tapped: false,
            source_jump_scrolls: 0,
            source_jump_open_attempts: 0,
            source_jump_wait_ticks: 0,
            source_jump_prev_frame: None,
            source_jump_target_prism_ordinals: Vec::new(),
            source_jump_seen_prism_count: 0,
            source_jump_last_prism_cy: None,
            shop_scrolled_from_mid: false,
            shop_prev_frame: None,
            shop_bottom_streak: 0,
            awaiting_exchange_done_modal: false,
            last_modal_qty: None,
            qty_ocr_stable_candidate: None,
            modal_wrong_item_cancels: 0,
            pending_restock_audit: Vec::new(),
            last_restock_check: None,
            pending_purchases: Vec::new(),
            deferred_unbuyable_gaps: Vec::new(),
            pure_prisms_spent: 0,
            reports: Vec::new(),
            stop_reason: None,
        }
    }

    /// Convenience constructor for single-record tests.
    pub fn with_single_record(cfg: AutoRaiseConfig, record: Option<ServantEnhanceRecord>) -> Self {
        let db = match record {
            Some(r) => EnhanceDb::from_records(vec![r]),
            None => EnhanceDb::default(),
        };
        Self::new(cfg, db)
    }

    pub fn with_face_dirs(
        mut self,
        dex_faces_dir: Option<PathBuf>,
        assets_dir: Option<PathBuf>,
    ) -> Self {
        self.dex_faces_dir = dex_faces_dir;
        self.assets_dir = assets_dir;
        self
    }

    pub fn stage(&self) -> AutoRaiseStage {
        self.stage
    }

    pub fn stop_reason(&self) -> Option<&AutoRaiseStopReason> {
        self.stop_reason.as_ref()
    }

    pub fn pure_prisms_spent(&self) -> u32 {
        self.pure_prisms_spent
    }

    pub fn current_level(&self) -> u8 {
        self.current_level
    }

    pub fn level_observed(&self) -> bool {
        self.level_observed
    }

    pub fn current_skills(&self) -> [u8; 3] {
        self.current_skills
    }

    pub fn queue_index(&self) -> usize {
        self.queue_idx
    }

    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    pub fn reports(&self) -> &[ServantRaiseReport] {
        &self.reports
    }

    pub fn active_target(&self) -> Option<&AutoRaiseTarget> {
        self.queue.get(self.queue_idx)
    }

    pub fn active_servant_id(&self) -> Option<i32> {
        self.active_target().map(|t| t.servant_id)
    }

    pub fn active_record(&self) -> Option<&ServantEnhanceRecord> {
        self.active_servant_id().and_then(|id| self.db.get(id))
    }

    pub fn active_servant_name(&self) -> String {
        if let Some(rec) = self.active_record() {
            rec.name.clone()
        } else if let Some(id) = self.active_servant_id() {
            format!("#{id}")
        } else {
            "当前已选从者".to_string()
        }
    }

    fn effective_target_level(&self) -> u8 {
        self.cfg
            .effective_target_level_for(self.active_target(), self.active_record())
    }

    fn effective_target_skills(&self) -> [u8; 3] {
        self.cfg.effective_target_skills_for(self.active_target())
    }

    /// Returns `true` when the next `step()` will immediately return a pure cooldown `Wait`
    /// without inspecting `boxes`, allowing the GUI worker to skip full-frame Vision OCR.
    pub fn in_cooldown(&self) -> bool {
        self.stop_reason.is_none() && self.guard.in_cooldown()
    }

    /// Record a Pure Prism restock blocker: in multi-servant queues with `continue_on_servant_blocked`,
    /// skip only the blocked servant and advance to the next target instead of halting the whole queue.
    fn handle_restock_block(
        &mut self,
        reason: AutoRaiseStopReason,
        trigger_post_cancel_cool: bool,
    ) -> OperationRoundResult {
        if self.cfg.continue_on_servant_blocked && self.queue.len() > 1 {
            let outcome = match reason {
                AutoRaiseStopReason::PurePrismStockExhausted {
                    item_name,
                    deficit,
                    remaining_stock,
                } => ServantRaiseOutcome::BlockedPurePrismStock {
                    item_name,
                    deficit,
                    remaining_stock,
                },
                AutoRaiseStopReason::InsufficientPurePrisms {
                    item_name,
                    needed_prisms,
                    balance,
                } => ServantRaiseOutcome::BlockedInsufficientPrisms {
                    item_name,
                    needed_prisms,
                    balance,
                },
                AutoRaiseStopReason::PurePrismBudgetExceeded {
                    spent,
                    limit,
                    next_item,
                    next_cost,
                } => ServantRaiseOutcome::BlockedPurePrismBudget {
                    spent,
                    limit,
                    next_item,
                    next_cost,
                },
                other => return self.finish_with(other),
            };
            let res = self.complete_current_servant(outcome);
            if trigger_post_cancel_cool && self.stop_reason.is_none() {
                self.guard.trigger_cooldown();
            }
            res
        } else {
            self.finish_with(reason)
        }
    }

    fn finish_with(&mut self, reason: AutoRaiseStopReason) -> OperationRoundResult {
        let msg = reason.summary_cn();
        let completed = reason.is_completed();
        self.stop_reason = Some(reason);
        if completed {
            self.stage = AutoRaiseStage::Done;
            OperationRoundResult::Success {
                status: "auto_raise_completed",
                tap: None,
                detail: msg,
            }
        } else {
            OperationRoundResult::Fail { reason: msg }
        }
    }

    /// Record outcome for the current servant and advance to the next queued servant (or finish).
    fn complete_current_servant(&mut self, outcome: ServantRaiseOutcome) -> OperationRoundResult {
        let report = ServantRaiseReport {
            servant_id: self.active_servant_id(),
            servant_name: self.active_servant_name(),
            final_level: self.current_level,
            final_skills: self.current_skills,
            outcome: outcome.clone(),
        };
        let label = report.compact_cn();
        self.reports.push(report);

        // If operating in single-servant mode (empty queue or 1 item), preserve direct stop reason
        // on hard unbuyable block when `continue_on_servant_blocked == false` or single target.
        if self.queue.len() <= 1 {
            return match outcome {
                ServantRaiseOutcome::Completed => self.finish_with(AutoRaiseStopReason::Completed {
                    final_level: self.current_level,
                    final_skills: self.current_skills,
                    pure_prisms_spent: self.pure_prisms_spent,
                }),
                ServantRaiseOutcome::BlockedUnbuyable { stage, gaps } if !self.cfg.continue_on_servant_blocked || self.queue.is_empty() => {
                    self.finish_with(AutoRaiseStopReason::UnbuyableMaterial { stage, gaps })
                }
                ServantRaiseOutcome::BlockedAutoBuyOff { stage, gaps } if !self.cfg.continue_on_servant_blocked || self.queue.is_empty() => {
                    self.finish_with(AutoRaiseStopReason::MaterialShortageAutoBuyOff { stage, gaps })
                }
                _ => self.finish_with(AutoRaiseStopReason::QueueFinished {
                    reports: self.reports.clone(),
                    pure_prisms_spent: self.pure_prisms_spent,
                }),
            };
        }

        // Advance to next servant in multi-select queue.
        self.queue_idx += 1;
        if self.queue_idx >= self.queue.len() {
            return self.finish_with(AutoRaiseStopReason::QueueFinished {
                reports: self.reports.clone(),
                pure_prisms_spent: self.pure_prisms_spent,
            });
        }

        // Reset per-servant transient state for the next servant in queue.
        let initial_stage = self.cfg.initial_stage();
        self.stage = initial_stage;
        self.return_stage = initial_stage;
        self.goto_op = None;
        self.select_state = None;
        self.guard.reset();
        self.empty_recommend_streak = 0;
        self.just_executed_recommend = false;
        self.anim_state = EnhanceAnimState::Idle;
        self.anim_prev_frame = None;
        self.anim_unexpected_ticks = 0;
        self.post_ascend_return = false;
        self.current_level = 1;
        self.current_cap = 50;
        self.level_observed = false;
        self.current_skills = [1, 1, 1];
        self.observed_skills = [None, None, None];
        self.active_skill_idx = 0;
        self.selected_skill_slot = None;
        self.verified_screen_servant = None;
        self.try_direct_source_jump = false;
        self.source_jump_tapped = false;
        self.source_jump_scrolls = 0;
        self.source_jump_open_attempts = 0;
        self.source_jump_wait_ticks = 0;
        self.source_jump_prev_frame = None;
        self.source_jump_target_prism_ordinals.clear();
        self.source_jump_seen_prism_count = 0;
        self.source_jump_last_prism_cy = None;
        self.shop_scrolled_from_mid = false;
        self.shop_prev_frame = None;
        self.shop_bottom_streak = 0;
        self.awaiting_exchange_done_modal = false;
        self.last_modal_qty = None;
        self.qty_ocr_stable_candidate = None;
        self.modal_wrong_item_cancels = 0;
        self.pending_restock_audit.clear();
        self.last_restock_check = None;
        self.pending_purchases.clear();
        self.deferred_unbuyable_gaps.clear();

        OperationRoundResult::Retry {
            wait_ms: 400,
            tap: None,
            detail: format!(
                "{label} -> 切换下一位 ({}/{}: {})",
                self.queue_idx + 1,
                self.queue.len(),
                self.active_servant_name()
            ),
        }
    }

    fn ensure_screen(
        &mut self,
        target: NavScreen,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> Option<OperationRoundResult> {
        if classify_nav_screen(boxes) == Some(target) {
            self.goto_op = None;
            return None;
        }
        let op = self
            .goto_op
            .get_or_insert_with(|| GotoScreenOp::new(target).with_limits(14, 1, 10));
        if op.target() != target {
            *op = GotoScreenOp::new(target).with_limits(14, 1, 10);
        }
        match op.step_with_frame(Some(frame), boxes, dry_run, device) {
            OperationRoundResult::Success { .. } => {
                self.goto_op = None;
                None
            }
            OperationRoundResult::Fail { reason } => {
                self.verified_screen_servant = None;
                self.selected_skill_slot = None;
                Some(self.finish_with(AutoRaiseStopReason::RetryLimitExceeded { detail: reason }))
            }
            other => {
                // Only invalidate verified servant & selected skill slot when we actually
                // navigated away with a tap, not during a transient loading/unknown frame wait.
                if matches!(other, OperationRoundResult::Retry { tap: Some(_), .. }) {
                    self.verified_screen_servant = None;
                    self.selected_skill_slot = None;
                }
                Some(other)
            }
        }
    }

    /// Ensure the active target servant is loaded in the left Saint Graph slot on `target_screen`.
    /// Uses full-frame OCR with zoomed 3× nameplate ROI fallback (`SAK-18`) and retains the verified
    /// `(target_screen, target_id)` across momentary unreadable frames while the slot remains loaded.
    /// Returns `Some(result)` if selection is needed/in-progress; `None` if already verified!
    fn ensure_servant_selected(
        &mut self,
        target_screen: NavScreen,
        return_stage: AutoRaiseStage,
        frame: &RgbImage,
        boxes: &[OcrBox],
    ) -> Option<OperationRoundResult> {
        let Some(target_id) = self.active_servant_id() else {
            // Legacy "currently selected servant" mode: stop cleanly if slot is empty!
            if !is_enhance_servant_selected(boxes) {
                self.verified_screen_servant = None;
                return Some(self.finish_with(AutoRaiseStopReason::RetryLimitExceeded {
                    detail: "当前强化页未选中任何从者（请在 GUI 从图鉴多选目标从者，或在游戏内先选好从者）".to_string(),
                }));
            }
            return None;
        };

        let selected = is_enhance_servant_selected(boxes);
        if selected {
            let name = self.active_servant_name();
            let cls = self
                .active_record()
                .map(|r| r.class_name.as_str())
                .unwrap_or("");
            match verify_selected_saint_graph_with_frame(frame, boxes, target_id, &name, cls) {
                Some(true) => {
                    self.verified_screen_servant = Some((target_screen, target_id));
                    return None;
                }
                None if self.verified_screen_servant == Some((target_screen, target_id)) => {
                    // Already verified on this screen and slot is still populated: tolerate a
                    // transient unreadable frame instead of bouncing back to the picker.
                    return None;
                }
                _ => {}
            }
        }

        self.verified_screen_servant = None;
        // Need deterministic filtered selection (reuse per-picker filter cache when rarity+class match)!
        let mut st = SelectServantState::new(target_screen, return_stage);
        if let Some(rec) = self.active_record() {
            let picker = st.picker_screen();
            if self
                .applied_picker_filters
                .get(&picker)
                .is_some_and(|(r, cls)| *r == rec.rarity && cls == &rec.class_name)
            {
                st.filter_applied = true;
                st.used_cached_filter = true;
            }
        }
        self.select_state = Some(st);
        self.stage = AutoRaiseStage::SelectServant;
        self.guard.reset();
        Some(OperationRoundResult::Retry {
            wait_ms: 250,
            tap: None,
            detail: format!("开始自动选人: #{} {}", target_id, self.active_servant_name()),
        })
    }

    /// Advance one tick of the Auto-Raise FSM.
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
                    status: "auto_raise_completed",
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
                wait_ms: 400,
                detail: format!("auto_raise_{}_cooldown", self.stage.label()),
            };
        }

        match self.stage {
            AutoRaiseStage::SelectServant => self.step_select_servant(frame, boxes, dry_run, device),
            AutoRaiseStage::LevelUp => self.step_level_up(frame, boxes, dry_run, device),
            AutoRaiseStage::Ascend => self.step_ascend(frame, boxes, dry_run, device),
            AutoRaiseStage::UpgradeSkills => self.step_upgrade_skills(frame, boxes, dry_run, device),
            AutoRaiseStage::BuyPurePrism => self.step_buy_pure_prism(frame, boxes, dry_run, device),
            AutoRaiseStage::Done => OperationRoundResult::Success {
                status: "auto_raise_completed",
                tap: None,
                detail: "auto_raise_done".to_string(),
            },
        }
    }

    fn step_select_servant(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let Some(target_id) = self.active_servant_id() else {
            self.select_state = None;
            self.stage = AutoRaiseStage::LevelUp;
            return OperationRoundResult::Retry {
                wait_ms: 250,
                tap: None,
                detail: "no_target_id_resume".to_string(),
            };
        };
        let Some(st) = self.select_state.clone() else {
            self.stage = AutoRaiseStage::LevelUp;
            return OperationRoundResult::Retry {
                wait_ms: 250,
                tap: None,
                detail: "select_state_missing".to_string(),
            };
        };

        let target_name = self.active_servant_name();
        let rec = self.active_record().cloned();
        let rarity = rec.as_ref().map(|r| r.rarity);
        let class_name = rec.as_ref().map(|r| r.class_name.as_str()).unwrap_or("");
        let full_text = join_text(boxes);
        let screen = classify_nav_screen(boxes);

        // Clean up filter before skipping a servant not found in active box.
        if st.resetting_filter_before_skip {
            if is_picker_filter_modal(&full_text) {
                if st.reset_step == 0 {
                    if let Some(s) = self.select_state.as_mut() {
                        s.reset_step = 1;
                    }
                    return self.tap_and_retry(FILTER_RESET_POS, dry_run, device, "reset_filter_before_skip");
                }
                self.applied_picker_filters.remove(&st.picker_screen());
                self.select_state = None;
                let _ = self.tap_and_retry(FILTER_CONFIRM_POS, dry_run, device, "confirm_reset_filter");
                return self.complete_current_servant(ServantRaiseOutcome::SkippedNotInBox);
            }
            if screen == Some(st.picker_screen()) {
                return self.tap_and_retry(PICKER_FILTER_BTN_POS, dry_run, device, "open_filter_to_reset");
            }
            self.select_state = None;
            return self.complete_current_servant(ServantRaiseOutcome::SkippedNotInBox);
        }

        // Case 1: Filter modal (`筛选设定`) is open on top of the picker.
        if is_picker_filter_modal(&full_text) {
            let step = st.filter_step;
            match step {
                0 => {
                    if let Some(s) = self.select_state.as_mut() {
                        s.filter_step = 1;
                    }
                    let tap = find_button(boxes, &["回到初始设定"], [80.0, 580.0, 380.0, 690.0])
                        .unwrap_or(FILTER_RESET_POS);
                    return self.tap_and_retry(tap, dry_run, device, "filter_reset");
                }
                1 => {
                    if let Some(s) = self.select_state.as_mut() {
                        s.filter_step = 2;
                    }
                    if let Some(r) = rarity {
                        return self.tap_and_retry(
                            filter_rarity_pos(r),
                            dry_run,
                            device,
                            "filter_select_rarity",
                        );
                    }
                    return OperationRoundResult::Retry {
                        wait_ms: 150,
                        tap: None,
                        detail: "filter_skip_rarity".to_string(),
                    };
                }
                2 => {
                    if let Some(s) = self.select_state.as_mut() {
                        s.filter_step = 3;
                    }
                    if let Some(pos) = filter_class_pos(class_name) {
                        return self.tap_and_retry(pos, dry_run, device, "filter_select_class");
                    }
                    return OperationRoundResult::Retry {
                        wait_ms: 150,
                        tap: None,
                        detail: "filter_skip_class".to_string(),
                    };
                }
                _ => {
                    if let Some(r) = rarity {
                        self.applied_picker_filters
                            .insert(st.picker_screen(), (r, class_name.to_string()));
                    }
                    if let Some(s) = self.select_state.as_mut() {
                        s.filter_applied = true;
                        s.used_cached_filter = false;
                        s.scroll_reset_done = false;
                        s.scrolls_done = 0;
                        s.picker_prev_frame = None;
                        s.tried_positions.clear();
                    }
                    let tap = find_button(boxes, &["决定"], [940.0, 580.0, 1180.0, 690.0])
                        .unwrap_or(FILTER_CONFIRM_POS);
                    return self.tap_and_retry(tap, dry_run, device, "filter_confirm");
                }
            }
        }

        // Case 2: On the target enhancement screen -> verify if we just picked, or open picker!
        if screen == Some(st.target_screen) {
            let reopen_tap = reopen_enhance_picker_tap(boxes);
            if st.awaiting_verify {
                if !is_enhance_servant_selected(boxes) {
                    // Empty card slot (e.g. accidental deselect or dropped tap): never tap
                    // nonexistent top-left `重新选择从者` `(248, 45)` — tap empty card `(190, 380)`!
                    if let Some(s) = self.select_state.as_mut() {
                        s.awaiting_verify = false;
                        s.verify_unknown_ticks = 0;
                        s.verify_mismatch_ticks = 0;
                        s.last_pick_dist = None;
                        s.last_pick_margin = None;
                    }
                    return self.tap_and_retry(
                        ENHANCE_EMPTY_CARD_POS,
                        dry_run,
                        device,
                        "reopen_picker_empty_slot",
                    );
                }
                match verify_selected_saint_graph_with_frame(
                    frame,
                    boxes,
                    target_id,
                    &target_name,
                    class_name,
                ) {
                    Some(true) => {
                        self.verified_screen_servant = Some((st.target_screen, target_id));
                        self.select_state = None;
                        self.stage = st.return_stage;
                        self.selected_skill_slot = Some(0);
                        self.guard.reset();
                        return OperationRoundResult::Retry {
                            wait_ms: 300,
                            tap: None,
                            detail: format!("已核验选中从者: #{target_id} {target_name}"),
                        };
                    }
                    Some(false) => {
                        let obs = describe_selected_saint_graph(frame, boxes);
                        // Strong visual match (`dist < 0.25`, e.g. Merlin `0.115`): confirm across
                        // 1 extra frame before blacklisting the slot so a single transition/scrcpy
                        // frame can never force a full 9-card re-selection cycle (`SAK-19`).
                        if st.last_pick_dist.is_some_and(|d| d < 0.25)
                            && st.verify_mismatch_ticks == 0
                        {
                            if let Some(s) = self.select_state.as_mut() {
                                s.verify_mismatch_ticks = 1;
                            }
                            return OperationRoundResult::Wait {
                                wait_ms: 350,
                                detail: format!("confirm_saint_graph_mismatch(1/2, {obs})"),
                            };
                        }
                        // Wrong candidate: reopen picker to try the next ranked slot.
                        if let Some(s) = self.select_state.as_mut() {
                            s.awaiting_verify = false;
                            s.verify_unknown_ticks = 0;
                            s.verify_mismatch_ticks = 0;
                            s.last_pick_dist = None;
                            s.last_pick_margin = None;
                        }
                        return self.tap_and_retry_detail(
                            reopen_tap,
                            dry_run,
                            device,
                            "reopen_picker_wrong_candidate",
                            format!("reopen_picker_wrong_candidate({obs})"),
                        );
                    }
                    None => {
                        let obs = describe_selected_saint_graph(frame, boxes);
                        let ticks = st.verify_unknown_ticks + 1;
                        if ticks <= 2 {
                            if let Some(s) = self.select_state.as_mut() {
                                s.verify_unknown_ticks = ticks;
                            }
                            return OperationRoundResult::Wait {
                                wait_ms: 350,
                                detail: format!("wait_saint_graph_ocr({ticks}/2, {obs})"),
                            };
                        }
                        // Multi-modal fallback (`SAK-29`): if nameplate OCR remains uncertain (`None`,
                        // never `Some(false)`) after 2 frames (e.g. 15px rare 1-char kanji `梣` under
                        // H.264 compression), accept ONLY when the Saint Graph class explicitly matches
                        // AND the filtered-picker face match had ultra-high confidence & unique margin!
                        if saint_graph_class_matches(boxes, class_name)
                            && st.last_pick_dist.is_some_and(|d| d < 0.12)
                            && st.last_pick_margin.is_some_and(|m| m >= 0.12)
                        {
                            let d = st.last_pick_dist.unwrap_or(1.0);
                            let m = st.last_pick_margin.unwrap_or(0.0);
                            self.verified_screen_servant = Some((st.target_screen, target_id));
                            self.select_state = None;
                            self.stage = st.return_stage;
                            self.selected_skill_slot = Some(0);
                            self.guard.reset();
                            return OperationRoundResult::Retry {
                                wait_ms: 300,
                                tap: None,
                                detail: format!(
                                    "已核验选中从者(强视觉+职阶兜底): #{target_id} {target_name} (dist={d:.3}, margin={m:.3}, {obs})"
                                ),
                            };
                        }
                        // Unreadable card -> try next candidate to stay safe!
                        if let Some(s) = self.select_state.as_mut() {
                            s.awaiting_verify = false;
                            s.verify_unknown_ticks = 0;
                            s.verify_mismatch_ticks = 0;
                            s.last_pick_dist = None;
                            s.last_pick_margin = None;
                        }
                        return self.tap_and_retry_detail(
                            reopen_tap,
                            dry_run,
                            device,
                            "reopen_picker_unreadable_card",
                            format!("reopen_picker_unreadable_card({obs})"),
                        );
                    }
                }
            }

            // Not awaiting verify: check if already selected by luck, else open picker.
            if is_enhance_servant_selected(boxes)
                && verify_selected_saint_graph_with_frame(
                    frame,
                    boxes,
                    target_id,
                    &target_name,
                    class_name,
                ) == Some(true)
            {
                self.verified_screen_servant = Some((st.target_screen, target_id));
                self.select_state = None;
                self.stage = st.return_stage;
                self.selected_skill_slot = Some(0);
                self.guard.reset();
                return OperationRoundResult::Retry {
                    wait_ms: 250,
                    tap: None,
                    detail: format!("目标从者已在槽位: #{target_id} {target_name}"),
                };
            }

            return self.tap_and_retry(reopen_tap, dry_run, device, "open_enhance_servant_picker");
        }

        // Case 3: On the servant picker grid!
        if screen == Some(st.picker_screen()) {
            if !st.filter_applied && rarity.is_some() {
                let tap = find_button(boxes, &["筛选"], [880.0, 95.0, 1060.0, 175.0])
                    .unwrap_or(PICKER_FILTER_BTN_POS);
                return self.tap_and_retry(tap, dry_run, device, "tap_picker_filter");
            }
            let sb_state = picker5_scrollbar_state(frame);
            if !st.scroll_reset_done {
                if let Some(s) = self.select_state.as_mut() {
                    s.scroll_reset_done = true;
                }
                // Only tap the scrollbar top when a scrollbar exists AND is scrolled away from top
                // (or on synthetic test frames where scrollbar presence is `Unknown`). Never tap
                // empty background `(1011, 215)` next to `所持栏位` on ≤10-card filtered pages!
                if !matches!(
                    sb_state,
                    PickerScrollbarState::Absent | PickerScrollbarState::Present { at_top: true, .. }
                ) {
                    return self.tap_and_retry(
                        PICKER5_SCROLLBAR_TOP_POS,
                        dry_run,
                        device,
                        "picker_scroll_top",
                    );
                }
            }

            let candidates = rank_picker5_candidates(
                frame,
                boxes,
                target_id,
                self.dex_faces_dir.as_deref(),
                self.assets_dir.as_deref(),
            );
            // If `target_id` is ALREADY loaded in the enhancement slot, its picker card carries
            // `卸除` and was excluded from `candidates`. Detect this via strong upper-face match
            // and simply close the picker instead of selecting a wrong servant to clear `卸除`!
            if st.tried_positions.is_empty() {
                if let Some(desel_dist) = picker5_deselected_slot_distance(
                    frame,
                    boxes,
                    target_id,
                    self.dex_faces_dir.as_deref(),
                    self.assets_dir.as_deref(),
                ) {
                    let best_other = candidates.first().map(|&(d, _)| d).unwrap_or(1.0);
                    if desel_dist < 0.15 && (best_other - desel_dist) >= 0.10 {
                        let close_tap =
                            find_button(boxes, &["关闭", "返回"], [0.0, 0.0, 220.0, 100.0])
                                .unwrap_or((100, 45));
                        self.verified_screen_servant = Some((st.target_screen, target_id));
                        self.select_state = None;
                        self.stage = st.return_stage;
                        self.selected_skill_slot = Some(0);
                        self.guard.reset();
                        return self.tap_and_retry_detail(
                            close_tap,
                            dry_run,
                            device,
                            "close_picker_target_already_selected",
                            format!(
                                "close_picker_target_already_selected(#{target_id}, dist={desel_dist:.3}, margin={:.3})",
                                best_other - desel_dist
                            ),
                        );
                    }
                }
            }
            let next_pick = candidates.iter().enumerate().find(|&(_, &(_, pos))| {
                !st.tried_positions
                    .iter()
                    .any(|&(tx, ty)| (tx - pos.0).abs() <= 24 && (ty - pos.1).abs() <= 24)
            });

            if let Some((cand_idx, &(dist, pos))) = next_pick {
                let margin = candidates
                    .get(cand_idx + 1)
                    .map(|&(next_d, _)| (next_d - dist).max(0.0))
                    .unwrap_or(1.0);
                if let Some(s) = self.select_state.as_mut() {
                    s.tried_positions.push(pos);
                    s.last_pick_dist = Some(dist);
                    s.last_pick_margin = Some(margin);
                    s.awaiting_verify = true;
                    s.verify_unknown_ticks = 0;
                    s.verify_mismatch_ticks = 0;
                }
                if !dry_run {
                    if let Err(err) = device.tap(pos.0, pos.1) {
                        return OperationRoundResult::Fail {
                            reason: format!("device_error:{err}"),
                        };
                    }
                }
                self.guard.trigger_cooldown();
                return OperationRoundResult::Retry {
                    wait_ms: 550,
                    tap: Some(pos),
                    detail: format!(
                        "pick_candidate(#{target_id}, dist={dist:.3}, try={})",
                        st.tried_positions.len() + 1
                    ),
                };
            }

            // Exhausted visible page candidates: scroll only when a scrollbar is present (and not
            // at bottom) and the previous swipe actually moved the grid (no blind swipe on ≤10 cards).
            let grid_stagnated = st
                .picker_prev_frame
                .as_ref()
                .and_then(|prev| picker5_grid_diff(prev, frame))
                .is_some_and(|d| d < 4.0);
            let can_scroll_more = !grid_stagnated
                && st.scrolls_done < 3
                && match sb_state {
                    PickerScrollbarState::Absent => false,
                    PickerScrollbarState::Present { at_bottom, .. } => !at_bottom,
                    PickerScrollbarState::Unknown => candidates.len() >= 8,
                };
            if can_scroll_more {
                if let Some(s) = self.select_state.as_mut() {
                    s.picker_prev_frame = Some(frame.clone());
                    s.scrolls_done += 1;
                    s.tried_positions.clear();
                }
                if !dry_run {
                    if let Err(err) = device.swipe(500, 580, 500, 220, 420) {
                        return OperationRoundResult::Fail {
                            reason: format!("device_error:{err}"),
                        };
                    }
                }
                self.guard.trigger_cooldown();
                return OperationRoundResult::Retry {
                    wait_ms: 500,
                    tap: None,
                    detail: format!("scroll_filtered_picker({}/3)", st.scrolls_done + 1),
                };
            }

            // If we skipped `筛选设定` via cache and failed to find the target (e.g. external filter drift),
            // invalidate cache and re-apply the exact `(rarity, class)` filter once before skipping!
            if st.used_cached_filter {
                self.applied_picker_filters.remove(&st.picker_screen());
                if let Some(s) = self.select_state.as_mut() {
                    s.filter_applied = false;
                    s.used_cached_filter = false;
                    s.filter_step = 0;
                    s.scroll_reset_done = false;
                    s.scrolls_done = 0;
                    s.picker_prev_frame = None;
                    s.tried_positions.clear();
                }
                let tap = find_button(boxes, &["筛选"], [880.0, 95.0, 1060.0, 175.0])
                    .unwrap_or(PICKER_FILTER_BTN_POS);
                return self.tap_and_retry(tap, dry_run, device, "reapply_stale_cached_filter");
            }

            // Not found in active box -> reset filter cleanly and skip to next servant!
            if st.filter_applied {
                if let Some(s) = self.select_state.as_mut() {
                    s.resetting_filter_before_skip = true;
                    s.reset_step = 0;
                }
                return self.tap_and_retry(PICKER_FILTER_BTN_POS, dry_run, device, "open_filter_to_reset");
            }
            self.select_state = None;
            return self.complete_current_servant(ServantRaiseOutcome::SkippedNotInBox);
        }

        // Otherwise navigate to `st.target_screen` first!
        if let Some(nav) = self.ensure_screen(st.target_screen, frame, boxes, dry_run, device) {
            return nav;
        }
        OperationRoundResult::Wait {
            wait_ms: 350,
            detail: "select_servant_wait".to_string(),
        }
    }

    fn step_level_up(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if !self.cfg.raise_level {
            if self.cfg.raise_skills {
                self.stage = AutoRaiseStage::UpgradeSkills;
                self.return_stage = AutoRaiseStage::UpgradeSkills;
                self.guard.reset();
                return OperationRoundResult::Retry {
                    wait_ms: 200,
                    tap: None,
                    detail: "level_skipped_by_mode -> skills".to_string(),
                };
            }
            return self.complete_current_servant(ServantRaiseOutcome::Completed);
        }
        let full_text = join_text(boxes);

        // 0. Dismiss any stray filter modal left over from a previous picker screen.
        if is_picker_filter_modal(&full_text) {
            return self.tap_and_retry(FILTER_CANCEL_POS, dry_run, device, "dismiss_stray_filter_modal");
        }

        // 1. Handle `推荐素材选择` modal (`04_recommend_select_modal.png`).
        if full_text.contains("推荐素材选择") && full_text.contains("执行") {
            let tap = find_button(boxes, &["执行"], [680.0, 560.0, 1000.0, 690.0])
                .unwrap_or((836, 633));
            self.just_executed_recommend = true;
            return self.tap_and_retry(tap, dry_run, device, "confirm_recommend_select");
        }

        // 2. Handle synthesis confirmation modal (`06_enhance_confirm_modal.png`).
        if has_enhance_confirm_modal(&full_text) {
            let tap = find_button(boxes, &["决定", "确认", "是"], [680.0, 520.0, 1020.0, 660.0])
                .unwrap_or((836, 591));
            self.anim_state = EnhanceAnimState::PendingStart {
                pending_ticks: 12,
                max_stagnant: 14,
                max_total: 120,
                prev_level: self.level_observed.then_some(self.current_level),
                prev_cap: self.level_observed.then_some(self.current_cap),
                prev_skill: None,
            };
            self.anim_prev_frame = None;
            self.anim_unexpected_ticks = 0;
            self.empty_recommend_streak = 0;
            self.just_executed_recommend = false;
            self.guard.reset();
            return self.tap_and_retry(tap, dry_run, device, "confirm_servant_enhance");
        }

        // 3. Handle QP (`量子`) or ember shortage popups.
        if contains_any(&full_text, &["量子不足", "QP不足"]) {
            return self.finish_with(AutoRaiseStopReason::InsufficientQp { stage: "从者升级" });
        }
        if contains_any(
            &full_text,
            &[
                "没有可选择",
                "无可选择",
                "没有符合条件",
                "不存在可作为素材",
                "种火不足",
                "未持有强化素材",
            ],
        ) {
            return self.finish_with(AutoRaiseStopReason::InsufficientEmbers {
                current_level: self.current_level,
                target_level: self.effective_target_level(),
            });
        }

        // 4. Dismiss any centered info/reward modal (`关闭`) or tap-to-continue result banner (`请点击游戏界面`).
        if let Some(close_tap) = find_centered_close_modal(boxes) {
            self.mark_anim_observed(frame);
            return self.tap_and_retry(close_tap, dry_run, device, "dismiss_center_modal");
        }
        if classify_nav_screen(boxes).is_none() && is_tap_to_continue_result(&full_text) {
            self.mark_anim_observed(frame);
            if !dry_run {
                let _ = device.tap(640, 360);
            }
            return OperationRoundResult::Wait {
                wait_ms: 450,
                detail: "tap_dismiss_enhance_result_banner".to_string(),
            };
        }

        // 5. Two-phase post-confirm animation guard (absorbs `Connecting...` before fast-forwarding cutscene).
        if let Some(anim_res) = self.step_enhance_anim(
            NavScreen::ServantEnhance,
            frame,
            boxes,
            &full_text,
            dry_run,
            device,
            450,
            "skip_levelup_anim",
        ) {
            return anim_res;
        }

        // 5.5 Fast-path: if already on `灵基再临` with the target servant loaded and the in-place
        //     `前往强化从者` shortcut visible (`37_ascension_final_goto_enhance.png`), jump straight
        //     into `从者强化` without backing out to `强化菜单` (which clears the selected servant)!
        if classify_nav_screen(boxes) == Some(NavScreen::Ascension) {
            if let Some(tap) = find_goto_servant_enhance_btn(boxes) {
                if self.is_current_screen_target_loaded(NavScreen::Ascension, frame, boxes) {
                    if let Some(tid) = self.active_servant_id() {
                        self.verified_screen_servant = Some((NavScreen::ServantEnhance, tid));
                    }
                    self.goto_op = None;
                    return self.tap_and_retry(tap, dry_run, device, "redirect_to_servant_enhance");
                }
            }
        }

        if let Some(nav) = self.ensure_screen(NavScreen::ServantEnhance, frame, boxes, dry_run, device) {
            return nav;
        }
        if let Some(sel) = self.ensure_servant_selected(
            NavScreen::ServantEnhance,
            AutoRaiseStage::LevelUp,
            frame,
            boxes,
        ) {
            return sel;
        }

        let target_lv = self.effective_target_level();
        let target_skills = self.effective_target_skills();
        if let Some((cur, cap)) = parse_left_level_pair(boxes) {
            self.current_level = cur;
            self.current_cap = cap;
            self.level_observed = true;
        }

        // Hard safety invariant: NEVER tap `前往圣杯转临`! Natural cap reached -> skills (or done).
        let grail_prompt = full_text.contains("圣杯转临");
        if grail_prompt || self.current_level >= target_lv {
            self.empty_recommend_streak = 0;
            self.just_executed_recommend = false;
            self.guard.reset();
            if !self.cfg.raise_skills || target_skills.iter().all(|&sk| sk <= 1) {
                return self.complete_current_servant(ServantRaiseOutcome::Completed);
            }
            self.stage = AutoRaiseStage::UpgradeSkills;
            return OperationRoundResult::Retry {
                wait_ms: 350,
                tap: None,
                detail: format!(
                    "level_done(Lv.{}/{}, grail={grail_prompt}) -> skills",
                    self.current_level, target_lv
                ),
            };
        }

        // Ascension cap reached (`07_servant_enhance_at_cap.png`): use direct `前往灵基再临` button!
        let has_asc_btn = full_text.contains("前往灵基再临");
        if has_asc_btn || (self.current_level >= self.current_cap && self.current_cap < target_lv) {
            self.empty_recommend_streak = 0;
            self.just_executed_recommend = false;
            self.goto_op = None;
            self.guard.reset();
            self.stage = AutoRaiseStage::Ascend;
            if let Some(tid) = self.active_servant_id() {
                self.verified_screen_servant = Some((NavScreen::Ascension, tid));
            }
            let tap = find_button(boxes, &["前往灵基再临"], GOTO_ASCENSION_BTN_ROI)
                .unwrap_or(GOTO_ASCENSION_BTN_POS);
            return self.tap_and_retry(tap, dry_run, device, "redirect_to_ascension");
        }

        // Driven strictly by the live top banner: `请点击「强化」按钮` vs `请选择想在强化时使用的卡牌`.
        let ready_to_exec = full_text.contains("请点击")
            && (full_text.contains("按钮") || full_text.contains("接钮"));
        if ready_to_exec {
            self.empty_recommend_streak = 0;
            self.just_executed_recommend = false;
            let tap = find_button(boxes, &["强化"], [1020.0, 615.0, 1255.0, 715.0])
                .unwrap_or(ENHANCE_EXEC_BTN_POS);
            return self.tap_and_retry(tap, dry_run, device, "tap_execute_servant_enhance");
        }

        // Still on `请选择想在强化时使用的卡牌` right after executing `推荐素材选择` -> out of embers!
        if self.just_executed_recommend {
            self.just_executed_recommend = false;
            self.empty_recommend_streak += 1;
            if self.empty_recommend_streak >= 2 {
                return self.finish_with(AutoRaiseStopReason::InsufficientEmbers {
                    current_level: self.current_level,
                    target_level: target_lv,
                });
            }
        }

        let tap = find_button(boxes, &["推荐选择", "自动选择"], [980.0, 140.0, 1180.0, 205.0])
            .unwrap_or((1089, 170));
        self.tap_and_retry(tap, dry_run, device, "tap_recommend_select_embers")
    }

    fn step_ascend(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let full_text = join_text(boxes);

        if is_picker_filter_modal(&full_text) {
            return self.tap_and_retry(FILTER_CANCEL_POS, dry_run, device, "dismiss_stray_filter_modal");
        }

        // 1. Confirmation modal before Ascension.
        if has_enhance_confirm_modal(&full_text)
            || (full_text.contains("决定") && full_text.contains("灵基再临"))
        {
            let tap = find_button(boxes, &["决定", "确认", "是"], [680.0, 520.0, 1020.0, 660.0])
                .unwrap_or((836, 591));
            self.anim_state = EnhanceAnimState::PendingStart {
                pending_ticks: 12,
                max_stagnant: 36,
                max_total: 180,
                prev_level: self.level_observed.then_some(self.current_level),
                prev_cap: self.level_observed.then_some(self.current_cap),
                prev_skill: None,
            };
            self.anim_prev_frame = None;
            self.anim_unexpected_ticks = 0;
            self.post_ascend_return = true;
            self.last_restock_check = None;
            self.guard.reset();
            return self.tap_and_retry(tap, dry_run, device, "confirm_ascension");
        }

        if contains_any(&full_text, &["量子不足", "QP不足"]) {
            return self.finish_with(AutoRaiseStopReason::InsufficientQp { stage: "灵基再临" });
        }

        // 2. Dismiss post-ascension reward popups (`获得纯净棱镜`, `技能开放`, detail modals)
        //    and tap-to-continue result banners (`请点击游戏界面` / `追加报酬获得`).
        if let Some(close_tap) = find_centered_close_modal(boxes) {
            self.mark_anim_observed(frame);
            return self.tap_and_retry(close_tap, dry_run, device, "dismiss_ascension_modal");
        }
        if classify_nav_screen(boxes).is_none() && is_tap_to_continue_result(&full_text) {
            self.mark_anim_observed(frame);
            if !dry_run {
                let _ = device.tap(640, 360);
            }
            return OperationRoundResult::Wait {
                wait_ms: 450,
                detail: "tap_dismiss_ascend_result_banner".to_string(),
            };
        }

        // 3. Two-phase post-confirm animation guard (never prematurely consume `post_ascend_return`!).
        if let Some(anim_res) = self.step_enhance_anim(
            NavScreen::Ascension,
            frame,
            boxes,
            &full_text,
            dry_run,
            device,
            500,
            "skip_ascend_anim",
        ) {
            return anim_res;
        }

        // 3.5 Fast-path: if already on `从者强化` with target servant loaded & `前往灵基再临` visible,
        //     jump directly to `灵基再临` keeping the servant loaded instead of detouring via menu!
        if classify_nav_screen(boxes) == Some(NavScreen::ServantEnhance) {
            if let Some(tap) = find_button(boxes, &["前往灵基再临"], GOTO_ASCENSION_BTN_ROI) {
                if self.is_current_screen_target_loaded(NavScreen::ServantEnhance, frame, boxes) {
                    if let Some(tid) = self.active_servant_id() {
                        self.verified_screen_servant = Some((NavScreen::Ascension, tid));
                    }
                    self.goto_op = None;
                    return self.tap_and_retry(tap, dry_run, device, "redirect_to_ascension");
                }
            }
        }

        if let Some(nav) = self.ensure_screen(NavScreen::Ascension, frame, boxes, dry_run, device) {
            return nav;
        }
        if let Some(sel) = self.ensure_servant_selected(
            NavScreen::Ascension,
            AutoRaiseStage::Ascend,
            frame,
            boxes,
        ) {
            return sel;
        }

        if let Some((cur, cap)) = parse_ascension_level_pair(boxes) {
            self.current_level = cur;
            self.current_cap = cap;
            self.level_observed = true;
        }

        // 4. After completing an ascension (or when `前往强化从者` is shown on `灵基再临`, e.g.
        //    `37_ascension_final_goto_enhance.png` Lv.70/80), tap the in-place `前往强化从者`
        //    shortcut directly so the same servant stays loaded in `从者强化` without menu detour!
        if self.post_ascend_return
            || contains_any(&full_text, &["前往强化从者", "前往从者强化"])
        {
            return self.transition_ascend_to_level_up(
                boxes,
                &full_text,
                dry_run,
                device,
                "ascension_done -> level_up".to_string(),
            );
        }

        if self.level_observed && self.current_level < self.current_cap {
            return self.transition_ascend_to_level_up(
                boxes,
                &full_text,
                dry_run,
                device,
                format!(
                    "ascend_not_at_cap({}/{}) -> level_up",
                    self.current_level, self.current_cap
                ),
            );
        }
        if contains_any(
            &full_text,
            &["无法继续强化", "圣杯转临", "已最终再临", "已完成最终再临"],
        ) {
            return self.transition_ascend_to_level_up(
                boxes,
                &full_text,
                dry_run,
                device,
                "ascension_already_max -> level_up".to_string(),
            );
        }

        let asc_idx = self
            .active_record()
            .map(|r| r.ascension_from_cap(self.current_cap))
            .unwrap_or(0);
        let stage_cost = self.active_record().and_then(|r| r.ascension_cost(asc_idx));
        let gaps = detect_stage_material_gaps(frame, boxes, stage_cost);
        if !gaps.is_empty() {
            return self.handle_material_gaps("灵基再临", gaps, AutoRaiseStage::Ascend);
        }

        let tap = find_button(boxes, &["强化", "灵基再临", "进化"], [1020.0, 615.0, 1255.0, 715.0])
            .unwrap_or(ENHANCE_EXEC_BTN_POS);
        self.tap_and_retry(tap, dry_run, device, "tap_execute_ascension")
    }

    fn step_upgrade_skills(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if !self.cfg.raise_skills {
            return self.complete_current_servant(ServantRaiseOutcome::Completed);
        }
        let full_text = join_text(boxes);

        if is_picker_filter_modal(&full_text) {
            return self.tap_and_retry(FILTER_CANCEL_POS, dry_run, device, "dismiss_stray_filter_modal");
        }

        if has_enhance_confirm_modal(&full_text)
            || (full_text.contains("决定") && full_text.contains("技能强化"))
        {
            let tap = find_button(boxes, &["决定", "确认", "是"], [680.0, 520.0, 1020.0, 660.0])
                .unwrap_or((836, 591));
            self.anim_state = EnhanceAnimState::PendingStart {
                pending_ticks: 12,
                max_stagnant: 14,
                max_total: 120,
                prev_level: self.level_observed.then_some(self.current_level),
                prev_cap: self.level_observed.then_some(self.current_cap),
                prev_skill: self
                    .observed_skills
                    .get(self.active_skill_idx)
                    .copied()
                    .flatten()
                    .map(|lv| (self.active_skill_idx, lv)),
            };
            self.anim_prev_frame = None;
            self.anim_unexpected_ticks = 0;
            // Keep `selected_skill_slot` across same-skill consecutive upgrades: FGO preserves
            // the active skill selection after the level-up animation returns to `技能强化`.
            self.last_restock_check = None;
            self.guard.reset();
            return self.tap_and_retry(tap, dry_run, device, "confirm_skill_enhance");
        }
        if contains_any(&full_text, &["量子不足", "QP不足"]) {
            return self.finish_with(AutoRaiseStopReason::InsufficientQp { stage: "技能强化" });
        }
        if let Some(close_tap) = find_centered_close_modal(boxes) {
            self.mark_anim_observed(frame);
            return self.tap_and_retry(close_tap, dry_run, device, "dismiss_skill_modal");
        }
        if classify_nav_screen(boxes).is_none() && is_tap_to_continue_result(&full_text) {
            self.mark_anim_observed(frame);
            if !dry_run {
                let _ = device.tap(640, 360);
            }
            return OperationRoundResult::Wait {
                wait_ms: 450,
                detail: "tap_dismiss_skill_level_up_banner".to_string(),
            };
        }
        if let Some(anim_res) = self.step_enhance_anim(
            NavScreen::SkillEnhance,
            frame,
            boxes,
            &full_text,
            dry_run,
            device,
            450,
            "skip_skill_anim",
        ) {
            return anim_res;
        }

        if let Some(nav) = self.ensure_screen(NavScreen::SkillEnhance, frame, boxes, dry_run, device) {
            return nav;
        }
        if let Some(sel) = self.ensure_servant_selected(
            NavScreen::SkillEnhance,
            AutoRaiseStage::UpgradeSkills,
            frame,
            boxes,
        ) {
            return sel;
        }

        let targets = self.effective_target_skills();
        let observed = parse_skill_levels_horizontal(boxes);
        self.observed_skills = observed;
        for i in 0..3 {
            if let Some(lv) = observed[i] {
                self.current_skills[i] = lv;
            }
        }

        // Advance `active_skill_idx` to the first unlocked skill still below target (and <= 9).
        while self.active_skill_idx < 3 {
            let idx = self.active_skill_idx;
            match observed[idx] {
                Some(lv) if lv < targets[idx] => break,
                _ => self.active_skill_idx += 1,
            }
        }

        if self.active_skill_idx >= 3 {
            if !self.deferred_unbuyable_gaps.is_empty() {
                let gaps = std::mem::take(&mut self.deferred_unbuyable_gaps);
                return self.complete_current_servant(ServantRaiseOutcome::BlockedUnbuyable {
                    stage: "技能强化",
                    gaps,
                });
            }
            return self.complete_current_servant(ServantRaiseOutcome::Completed);
        }

        let idx = self.active_skill_idx;
        // Explicitly click the target skill slot icon before inspecting materials / tapping `强化`!
        if self.selected_skill_slot != Some(idx) {
            self.selected_skill_slot = Some(idx);
            return self.tap_and_retry(
                SKILL_SLOT_CENTERS[idx],
                dry_run,
                device,
                "select_skill_slot",
            );
        }

        if full_text.contains("无法继续强化") {
            self.active_skill_idx += 1;
            self.selected_skill_slot = None;
            return OperationRoundResult::Retry {
                wait_ms: 250,
                tap: None,
                detail: format!("skill_{}_cannot_enhance_skip", idx + 1),
            };
        }

        let cur_lv = self.current_skills[idx];
        let stage_cost = self.active_record().and_then(|r| r.skill_cost(cur_lv));
        let gaps = detect_stage_material_gaps(frame, boxes, stage_cost);
        if !gaps.is_empty() {
            let any_unbuyable = gaps.iter().any(|g| !g.buyable_with_pure_prism);
            if any_unbuyable || !self.cfg.auto_buy_pure_prism {
                // Skip this skill like FGA so remaining skills on this servant can still be raised.
                self.deferred_unbuyable_gaps.extend(gaps);
                self.active_skill_idx += 1;
                self.selected_skill_slot = None;
                return OperationRoundResult::Retry {
                    wait_ms: 300,
                    tap: None,
                    detail: format!("skill_{}_material_blocked_skip", idx + 1),
                };
            }
            return self.handle_material_gaps("技能强化", gaps, AutoRaiseStage::UpgradeSkills);
        }

        // Extra safety: if red banner `所需道具不足` is visible even when ROI missed it, skip safely.
        if full_text.contains("所需道具不足") {
            self.active_skill_idx += 1;
            self.selected_skill_slot = None;
            return OperationRoundResult::Retry {
                wait_ms: 300,
                tap: None,
                detail: format!("skill_{}_shortage_banner_skip", idx + 1),
            };
        }

        let tap = find_button(boxes, &["强化"], [1020.0, 615.0, 1255.0, 715.0])
            .unwrap_or(ENHANCE_EXEC_BTN_POS);
        self.tap_and_retry(tap, dry_run, device, "tap_execute_skill_enhance")
    }

    fn handle_material_gaps(
        &mut self,
        stage_label: &'static str,
        mut gaps: Vec<MaterialGap>,
        return_stage: AutoRaiseStage,
    ) -> OperationRoundResult {
        let unbuyable: Vec<MaterialGap> = gaps
            .iter()
            .filter(|g| !g.buyable_with_pure_prism)
            .cloned()
            .collect();
        if !unbuyable.is_empty() {
            if self.cfg.continue_on_servant_blocked && !self.queue.is_empty() {
                return self.complete_current_servant(ServantRaiseOutcome::BlockedUnbuyable {
                    stage: stage_label,
                    gaps: unbuyable,
                });
            }
            return self.finish_with(AutoRaiseStopReason::UnbuyableMaterial {
                stage: stage_label,
                gaps: unbuyable,
            });
        }
        if !self.cfg.auto_buy_pure_prism {
            if self.cfg.continue_on_servant_blocked && !self.queue.is_empty() {
                return self.complete_current_servant(ServantRaiseOutcome::BlockedAutoBuyOff {
                    stage: stage_label,
                    gaps,
                });
            }
            return self.finish_with(AutoRaiseStopReason::MaterialShortageAutoBuyOff {
                stage: stage_label,
                gaps,
            });
        }

        // Closed-loop post-restock progress guard (`SAK-29`): if we just returned from buying a
        // material for this exact `(return_stage, servant_id)` without executing any upgrade, and
        // its live `owned` did not increase AND `step_deficit` did not decrease, halt immediately
        // instead of burning Pure Prisms in an infinite wrong-item purchase loop!
        if let Some((prev_stage, prev_sid, prev_items)) = &self.last_restock_check {
            if *prev_stage == return_stage && *prev_sid == self.active_servant_id() {
                for g in &gaps {
                    if let Some((_, prev_owned, prev_step_def)) = prev_items
                        .iter()
                        .find(|(name, _, _)| name == &g.item_name)
                    {
                        if g.owned <= *prev_owned && g.min_step_deficit() >= *prev_step_def {
                            return self.finish_with(AutoRaiseStopReason::RetryLimitExceeded {
                                detail: format!(
                                    "pure_prism_restock_no_progress({}: owned={}->{}, deficit={}->{})",
                                    g.item_name,
                                    prev_owned,
                                    g.owned,
                                    prev_step_def,
                                    g.min_step_deficit()
                                ),
                            });
                        }
                    }
                }
            }
        }

        // Expand currently visible shortage materials to cover all remaining stages of this servant
        // (e.g. Castoria S2 8->9 + S3 8->9 both need 10 `煌星碎片` -> buy 20 in one trip!).
        if let Some(rec) = self.active_record().cloned() {
            let eff_lv = self.effective_target_level();
            let eff_sk = self.effective_target_skills();
            expand_gaps_for_remaining_stages(
                &rec,
                return_stage,
                self.current_cap,
                eff_lv,
                self.observed_skills,
                eff_sk,
                &mut gaps,
            );
        }

        // Check global Pure Prism budget: require minimum step deficit to fit, and gracefully clamp
        // any expanded future-stage extra quantity to remaining budget instead of halting early!
        let remaining_budget = self
            .cfg
            .max_pure_prisms
            .saturating_sub(self.pure_prisms_spent);
        let mut min_total = 0u32;
        for g in &gaps {
            let step_cost = g.min_step_pure_prisms();
            if min_total.saturating_add(step_cost) > remaining_budget {
                return self.handle_restock_block(
                    AutoRaiseStopReason::PurePrismBudgetExceeded {
                        spent: self.pure_prisms_spent,
                        limit: self.cfg.max_pure_prisms,
                        next_item: g.item_name.clone(),
                        next_cost: step_cost,
                    },
                    false,
                );
            }
            min_total = min_total.saturating_add(step_cost);
        }
        let mut surplus = remaining_budget.saturating_sub(min_total);
        for g in &mut gaps {
            let min_q = g.min_step_deficit();
            let extra_q = g.deficit.saturating_sub(min_q);
            if extra_q > 0 && g.unit_pure_prisms > 0 {
                let affordable_extra = (surplus / g.unit_pure_prisms).min(extra_q);
                g.deficit = min_q.saturating_add(affordable_extra);
                surplus = surplus.saturating_sub(affordable_extra.saturating_mul(g.unit_pure_prisms));
            }
        }

        self.pending_purchases = gaps;
        self.return_stage = return_stage;
        self.stage = AutoRaiseStage::BuyPurePrism;
        self.try_direct_source_jump = matches!(
            return_stage,
            AutoRaiseStage::Ascend | AutoRaiseStage::UpgradeSkills
        );
        self.source_jump_tapped = false;
        self.source_jump_scrolls = 0;
        self.source_jump_open_attempts = 0;
        self.source_jump_wait_ticks = 0;
        self.source_jump_prev_frame = None;
        let stage_cost = self.active_record().and_then(|rec| match return_stage {
            AutoRaiseStage::Ascend => rec.ascension_cost(rec.ascension_from_cap(self.current_cap)),
            AutoRaiseStage::UpgradeSkills => self
                .current_skills
                .get(self.active_skill_idx)
                .and_then(|&lv| rec.skill_cost(lv)),
            _ => None,
        });
        self.source_jump_target_prism_ordinals =
            ocr_shop::compute_target_prism_ordinals(stage_cost, &self.pending_purchases);
        self.source_jump_seen_prism_count = 0;
        self.source_jump_last_prism_cy = None;
        self.shop_scrolled_from_mid = false;
        self.shop_prev_frame = None;
        self.shop_bottom_streak = 0;
        self.awaiting_exchange_done_modal = false;
        self.last_modal_qty = None;
        self.qty_ocr_stable_candidate = None;
        self.modal_wrong_item_cancels = 0;
        self.pending_restock_audit.clear();
        self.shop_scroll_guard.reset();
        self.shop_qty_guard.reset();
        OperationRoundResult::Retry {
            wait_ms: 350,
            tap: None,
            detail: format!(
                "restock_via_pure_prism(items={}, batch={})",
                self.pending_purchases.len(),
                self.pending_purchases
                    .iter()
                    .map(|g| format!("{}x{}", g.item_name, g.deficit))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }

    fn step_buy_pure_prism(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        let full_text = join_text(boxes);

        // Dismiss post-exchange completion modal (`关闭` centered without `取消`/`交换`),
        // strictly gated on `awaiting_exchange_done_modal` (and never during `try_direct_source_jump`)
        // so a single-frame header miss inside `主要获取来源` can NEVER close the sources modal (`SAK-29`).
        if self.awaiting_exchange_done_modal
            && !self.try_direct_source_jump
            && !full_text.contains("需要 纯净棱镜")
            && !full_text.contains("取消")
            && !is_sources_modal(boxes)
        {
            if let Some(close_tap) = find_centered_close_modal(boxes) {
                self.awaiting_exchange_done_modal = false;
                return self.tap_and_retry(close_tap, dry_run, device, "close_exchange_done_modal");
            }
        }

        let Some(mut target_gap) = self.pending_purchases.first().cloned() else {
            self.stage = self.return_stage;
            self.selected_skill_slot = None;
            self.try_direct_source_jump = false;
            self.source_jump_tapped = false;
            self.source_jump_prev_frame = None;
            self.source_jump_target_prism_ordinals.clear();
            self.source_jump_seen_prism_count = 0;
            self.source_jump_last_prism_cy = None;
            self.shop_scrolled_from_mid = false;
            self.shop_prev_frame = None;
            self.shop_bottom_streak = 0;
            self.awaiting_exchange_done_modal = false;
            self.last_modal_qty = None;
            self.qty_ocr_stable_candidate = None;
            self.modal_wrong_item_cancels = 0;
            if !self.pending_restock_audit.is_empty() {
                let audit = std::mem::take(&mut self.pending_restock_audit);
                self.last_restock_check =
                    Some((self.return_stage, self.active_servant_id(), audit));
            }
            return OperationRoundResult::Retry {
                wait_ms: 350,
                tap: None,
                detail: format!("restock_done -> {}", self.return_stage.label()),
            };
        };

        // 1. Handle quantity exchange modal (`19_pure_prism_modal.png`).
        let is_exchange_modal = full_text.contains("需要 纯净棱镜")
            || (full_text.contains("取消")
                && full_text.contains("交换")
                && contains_any(&full_text, &["最小", "最大", "所持道具"]));
        if is_exchange_modal {
            // Closed-loop item-title verification (`SAK-29`/`SAK-30`): collect ALL visible modal
            // item names (`交换 <item>` solid white row + top outlined header + 2× ROI fallback)
            // and cancel ONLY on a positive contradiction (e.g. a different valid class prefix or
            // different material name), never on non-class OCR glyph noise like `ボ之秘石`/`木之秘石`!
            let modal_items = parse_pure_prism_modal_item_names(frame, boxes);
            if let Some(got) = modal_item_contradicts_target(&modal_items, &target_gap.item_name) {
                self.last_modal_qty = None;
                self.qty_ocr_stable_candidate = None;
                self.shop_qty_guard.reset();
                self.modal_wrong_item_cancels = self.modal_wrong_item_cancels.saturating_add(1);
                let cancel_tap =
                    find_button(boxes, &["取消"], [340.0, 550.0, 600.0, 650.0])
                        .unwrap_or(SHOP_MODAL_CANCEL_POS);
                if self.modal_wrong_item_cancels >= 3 {
                    if !dry_run {
                        let _ = device.tap(cancel_tap.0, cancel_tap.1);
                    }
                    return self.finish_with(AutoRaiseStopReason::RetryLimitExceeded {
                        detail: format!(
                            "pure_prism_modal_wrong_item_loop(want={}, got={got})",
                            target_gap.item_name
                        ),
                    });
                }
                return self.tap_and_retry_detail(
                    cancel_tap,
                    dry_run,
                    device,
                    "cancel_wrong_pure_prism_modal",
                    format!(
                        "cancel_wrong_pure_prism_modal(want={}, got={got})",
                        target_gap.item_name
                    ),
                );
            }
            self.modal_wrong_item_cancels = 0;

            let max_stock = parse_pure_prism_modal_max(boxes);
            if let Some(ms) = max_stock {
                if ms < target_gap.deficit {
                    let min_q = target_gap.min_step_deficit();
                    if ms < min_q {
                        if !dry_run {
                            let _ = device.tap(SHOP_MODAL_CANCEL_POS.0, SHOP_MODAL_CANCEL_POS.1);
                        }
                        return self.handle_restock_block(
                            AutoRaiseStopReason::PurePrismStockExhausted {
                                item_name: target_gap.item_name,
                                deficit: min_q,
                                remaining_stock: ms,
                            },
                            true,
                        );
                    }
                    target_gap.deficit = ms;
                    self.pending_purchases[0].deficit = ms;
                }
            }

            let qty_obs = inspect_pure_prism_modal_qty_with_frame(
                frame,
                boxes,
                target_gap.unit_pure_prisms,
            );
            let cur_qty = if let Some(v) = qty_obs.qty {
                self.qty_ocr_stable_candidate = None;
                v
            } else {
                // If qty-row & cost-row persistently disagree (e.g. unit price or ROI mismatch),
                // accept a single-row `zoom_qty`/`qty_box` candidate once it is identical for
                // 3 consecutive frames instead of deadlocking for 35 ticks.
                let promoted = if let Some(cand) = qty_obs.fallback_candidate() {
                    let streak = match self.qty_ocr_stable_candidate {
                        Some((prev, s)) if prev == cand => s.saturating_add(1),
                        _ => 1,
                    };
                    self.qty_ocr_stable_candidate = Some((cand, streak));
                    (streak >= 3).then_some(cand)
                } else {
                    self.qty_ocr_stable_candidate = None;
                    None
                };
                if let Some(v) = promoted {
                    self.qty_ocr_stable_candidate = None;
                    v
                } else {
                    if let Err(detail) = self.shop_qty_guard.record_retry("pure_prism_qty_ocr") {
                        return self.finish_with(AutoRaiseStopReason::RetryLimitExceeded { detail });
                    }
                    return OperationRoundResult::Wait {
                        wait_ms: 300,
                        detail: format!(
                            "wait_pure_prism_qty_ocr({}, qb={:?}, cd={:?}, zq={:?}, zc={:?})",
                            target_gap.item_name,
                            qty_obs.qty_box,
                            qty_obs.cost_derived,
                            qty_obs.zoom_qty,
                            qty_obs.zoom_cost
                        ),
                    };
                }
            };
            let want = target_gap.deficit.max(1);
            if cur_qty != want {
                if let Err(detail) = self.shop_qty_guard.record_retry("pure_prism_qty") {
                    return self.finish_with(AutoRaiseStopReason::RetryLimitExceeded { detail });
                }
                // Guard against transient 1-frame OCR drops (e.g. `3 -> 1` in `AR426`): never fire
                // a big slider jump if `cur_qty` suddenly fell below `last_modal_qty` while stepping up.
                let suspicious_drop = self
                    .last_modal_qty
                    .is_some_and(|prev| cur_qty < prev && prev < want);
                let tap = if cur_qty < want {
                    if want - cur_qty >= 6 && !suspicious_drop {
                        if let Some(ms) = max_stock.filter(|&m| m > 1) {
                            let frac = ((want - 1) as f64 / (ms - 1) as f64).clamp(0.0, 1.0);
                            let sx = SHOP_MODAL_SLIDER_X0
                                + ((SHOP_MODAL_SLIDER_X1 - SHOP_MODAL_SLIDER_X0) as f64 * frac)
                                    .round() as i32;
                            (sx, SHOP_MODAL_SLIDER_Y)
                        } else {
                            SHOP_MODAL_PLUS_POS
                        }
                    } else {
                        SHOP_MODAL_PLUS_POS
                    }
                } else {
                    SHOP_MODAL_MINUS_POS
                };
                if !suspicious_drop {
                    self.last_modal_qty = Some(cur_qty);
                }
                if !dry_run {
                    if let Err(err) = device.tap(tap.0, tap.1) {
                        return OperationRoundResult::Fail {
                            reason: format!("device_error:{err}"),
                        };
                    }
                }
                return OperationRoundResult::Retry {
                    wait_ms: 280,
                    tap: Some(tap),
                    detail: format!(
                        "adjust_pure_prism_qty({}: {cur_qty}->{want})",
                        target_gap.item_name
                    ),
                };
            }

            // Exact quantity verified (`cur_qty == want`) -> tap `交换`!
            let tap = find_button(boxes, &["交换", "决定"], [680.0, 550.0, 950.0, 650.0])
                .unwrap_or(SHOP_MODAL_EXCHANGE_POS);
            let cost = target_gap.total_pure_prisms();
            self.pure_prisms_spent = self.pure_prisms_spent.saturating_add(cost);
            self.pending_restock_audit.push((
                target_gap.item_name.clone(),
                target_gap.owned,
                target_gap.min_step_deficit(),
            ));
            self.pending_purchases.remove(0);
            self.awaiting_exchange_done_modal = true;
            self.last_modal_qty = None;
            self.qty_ocr_stable_candidate = None;
            self.modal_wrong_item_cancels = 0;
            self.shop_bottom_streak = 0;
            self.shop_scroll_guard.reset();
            self.shop_qty_guard.reset();
            self.shop_prev_frame = None;
            return self.tap_and_retry(tap, dry_run, device, "confirm_pure_prism_exchange");
        }

        // 1.5 Fast-path: `主要获取来源 -> 通过「纯净棱镜兑换」获得` direct teleport straight into
        // `PurePrismShop` with the missing material scrolled to the top (falls back to menu nav if absent).
        let current_screen = classify_nav_screen(boxes);
        if self.try_direct_source_jump {
            if current_screen == Some(NavScreen::PurePrismShop) {
                self.try_direct_source_jump = false;
                self.source_jump_tapped = false;
                self.source_jump_prev_frame = None;
                self.source_jump_target_prism_ordinals.clear();
                self.source_jump_seen_prism_count = 0;
                self.source_jump_last_prism_cy = None;
                self.shop_scrolled_from_mid = true;
                self.shop_prev_frame = None;
                self.guard.reset();
            } else if full_text.contains("决定")
                && contains_any(
                    &full_text,
                    &["移动", "前往", "达·芬奇", "达•芬奇", "纯净棱镜", "交换"],
                )
            {
                let tap = find_button(boxes, &["决定", "确认", "是"], [680.0, 520.0, 1020.0, 660.0])
                    .unwrap_or((836, 591));
                self.source_jump_tapped = true;
                self.source_jump_wait_ticks = 0;
                return self.tap_and_retry(tap, dry_run, device, "confirm_direct_shop_jump");
            } else if is_sources_modal(boxes) {
                self.source_jump_wait_ticks = 0;
                let targets: &[u8] = if self.source_jump_target_prism_ordinals.is_empty() {
                    &[0]
                } else {
                    &self.source_jump_target_prism_ordinals
                };
                let cards = ocr_shop::find_visible_pure_prism_source_cards(frame, boxes);
                let mut hit_tap = None;
                if cards.is_empty() {
                    self.source_jump_last_prism_cy = None;
                } else {
                    for (tap, cy) in cards {
                        if self
                            .source_jump_last_prism_cy
                            .is_some_and(|prev_cy| cy <= prev_cy + 40.0)
                        {
                            // Same skipped Pure Prism card moving upward as we scroll down.
                            self.source_jump_last_prism_cy = Some(cy);
                            continue;
                        }
                        let ordinal = self.source_jump_seen_prism_count;
                        if targets.contains(&ordinal) {
                            hit_tap = Some(tap);
                            break;
                        }
                        self.source_jump_seen_prism_count =
                            self.source_jump_seen_prism_count.saturating_add(1);
                        self.source_jump_last_prism_cy = Some(cy);
                    }
                }
                let first_target = targets[0];
                let diag_tag = format!("prism={}/{targets:?}", self.source_jump_seen_prism_count);
                let fast_skip = self.source_jump_seen_prism_count < first_target;
                if let Some(tap) = hit_tap {
                    self.source_jump_tapped = true;
                    self.source_jump_prev_frame = None;
                    self.source_jump_wait_ticks = 0;
                    self.source_jump_last_prism_cy = None;
                    return self.tap_and_retry(tap, dry_run, device, "tap_pure_prism_source_jump");
                }
                const MAX_SOURCE_JUMP_SCROLLS: u8 = 28;
                let reached_bottom = self
                    .source_jump_prev_frame
                    .as_ref()
                    .is_some_and(|prev| frame_region_mean_diff(prev, frame, 420, 170, 1020, 560) < 2.5);
                if self.source_jump_scrolls >= MAX_SOURCE_JUMP_SCROLLS || reached_bottom {
                    self.try_direct_source_jump = false;
                    self.source_jump_tapped = false;
                    self.source_jump_prev_frame = None;
                    self.source_jump_target_prism_ordinals.clear();
                    self.source_jump_seen_prism_count = 0;
                    self.source_jump_last_prism_cy = None;
                    let close_tap = find_centered_close_modal(boxes).unwrap_or(SOURCES_MODAL_CLOSE_POS);
                    return self.tap_and_retry(
                        close_tap,
                        dry_run,
                        device,
                        "close_sources_modal_fallback",
                    );
                }
                if frame.width() >= 1200 && frame.height() >= 680 {
                    self.source_jump_prev_frame = Some(frame.clone());
                }
                self.source_jump_scrolls += 1;
                // Low-inertia controlled stride: keep swipe velocity <= 400 px/s so Unity
                // `ScrollRect` never flings past the 440px viewport (`fast`: 280px/700ms;
                // `prec`: 210px/650ms).
                let (sy1, sy2, dur_ms, stride_tag) = if fast_skip {
                    (510, 230, 700, "fast")
                } else {
                    (480, 270, 650, "prec")
                };
                if !dry_run {
                    if let Err(err) = device.swipe(720, sy1, 720, sy2, dur_ms) {
                        return OperationRoundResult::Fail {
                            reason: format!("device_error:{err}"),
                        };
                    }
                }
                self.guard.trigger_cooldown();
                return OperationRoundResult::Retry {
                    wait_ms: 450,
                    tap: None,
                    detail: format!(
                        "scroll_sources_modal({}/{MAX_SOURCE_JUMP_SCROLLS}, {diag_tag}, {stride_tag})",
                        self.source_jump_scrolls
                    ),
                };
            } else if matches!(
                current_screen,
                Some(NavScreen::Ascension | NavScreen::SkillEnhance)
            ) && self.source_jump_open_attempts < 2
            {
                self.source_jump_open_attempts += 1;
                self.source_jump_tapped = false;
                self.source_jump_scrolls = 0;
                self.source_jump_wait_ticks = 0;
                self.source_jump_prev_frame = None;
                self.source_jump_seen_prism_count = 0;
                self.source_jump_last_prism_cy = None;
                let tap = find_button(boxes, &["主要获取来源", "获取来源"], [620.0, 360.0, 880.0, 440.0])
                    .unwrap_or(SOURCES_BTN_POS);
                return self.tap_and_retry(tap, dry_run, device, "open_material_sources");
            } else if current_screen.is_none()
                && self.source_jump_tapped
                && self.source_jump_wait_ticks < 16
            {
                self.source_jump_wait_ticks += 1;
                return OperationRoundResult::Wait {
                    wait_ms: 450,
                    detail: format!("wait_direct_shop_jump({}/16)", self.source_jump_wait_ticks),
                };
            } else if current_screen.is_none()
                && !self.source_jump_tapped
                && self.source_jump_wait_ticks < 3
            {
                self.source_jump_wait_ticks += 1;
                return OperationRoundResult::Wait {
                    wait_ms: 400,
                    detail: format!("wait_sources_modal({}/3)", self.source_jump_wait_ticks),
                };
            } else {
                // Direct jump unavailable or modal lost -> close any blocking centered `关闭` modal
                // before handing off to ScreenGraph menu navigation!
                self.try_direct_source_jump = false;
                self.source_jump_tapped = false;
                self.source_jump_prev_frame = None;
                self.source_jump_target_prism_ordinals.clear();
                self.source_jump_seen_prism_count = 0;
                self.source_jump_last_prism_cy = None;
                if current_screen.is_none() {
                    if let Some(close_tap) = find_centered_close_modal(boxes) {
                        return self.tap_and_retry(
                            close_tap,
                            dry_run,
                            device,
                            "close_sources_modal_fallback",
                        );
                    }
                }
            }
        }

        if let Some(nav) = self.ensure_screen(NavScreen::PurePrismShop, frame, boxes, dry_run, device) {
            return nav;
        }

        // 2. Locate any pending material currently visible in the shop viewport (supports direct teleport
        // landing directly on whichever shortage item was jumped to first!).
        let matched = self
            .pending_purchases
            .iter()
            .enumerate()
            .find_map(|(i, g)| find_shop_item_row(frame, boxes, &g.item_name).map(|m| (i, m)));
        if let Some((match_idx, (row_y0, tap_pos))) = matched {
            if match_idx != 0 {
                self.pending_purchases.swap(0, match_idx);
                target_gap = self.pending_purchases[0].clone();
            }
            if let Some(balance) = parse_pure_prism_balance(boxes) {
                let needed_prisms = target_gap.total_pure_prisms();
                if balance < needed_prisms {
                    let min_prisms = target_gap.min_step_pure_prisms();
                    if balance < min_prisms {
                        return self.handle_restock_block(
                            AutoRaiseStopReason::InsufficientPurePrisms {
                                item_name: target_gap.item_name,
                                needed_prisms: min_prisms,
                                balance,
                            },
                            false,
                        );
                    }
                    let max_affordable = (balance / target_gap.unit_pure_prisms.max(1))
                        .clamp(target_gap.min_step_deficit(), target_gap.deficit);
                    target_gap.deficit = max_affordable;
                    self.pending_purchases[0].deficit = max_affordable;
                }
            }
            if let Some(stock) = parse_shop_row_stock(boxes, row_y0 as f64) {
                if stock < target_gap.deficit {
                    let min_q = target_gap.min_step_deficit();
                    if stock < min_q {
                        return self.handle_restock_block(
                            AutoRaiseStopReason::PurePrismStockExhausted {
                                item_name: target_gap.item_name,
                                deficit: min_q,
                                remaining_stock: stock,
                            },
                            false,
                        );
                    }
                    target_gap.deficit = stock;
                    self.pending_purchases[0].deficit = stock;
                }
            }
            self.shop_qty_guard.reset();
            self.shop_prev_frame = None;
            self.shop_bottom_streak = 0;
            self.last_modal_qty = None;
            self.qty_ocr_stable_candidate = None;
            return self.tap_and_retry(tap_pos, dry_run, device, "select_pure_prism_item");
        }

        // Check live Pure Prism balance against active item before scrolling further.
        if let Some(balance) = parse_pure_prism_balance(boxes) {
            let needed_prisms = target_gap.total_pure_prisms();
            if balance < needed_prisms {
                let min_prisms = target_gap.min_step_pure_prisms();
                if balance < min_prisms {
                    return self.handle_restock_block(
                        AutoRaiseStopReason::InsufficientPurePrisms {
                            item_name: target_gap.item_name,
                            needed_prisms: min_prisms,
                            balance,
                        },
                        false,
                    );
                }
                let max_affordable = (balance / target_gap.unit_pure_prisms.max(1))
                    .clamp(target_gap.min_step_deficit(), target_gap.deficit);
                self.pending_purchases[0].deficit = max_affordable;
            }
        }

        // Bottom-of-shop detection:
        // - If we arrived mid-list via direct source teleport, exit back to `ShopMenu` once so
        //   `ensure_screen(PurePrismShop)` re-enters cleanly at the top.
        // - If we already scanned top-down from the start, stop after 2 consecutive static bottom
        //   frames instead of blindly swiping 60 times at the bottom (`SAK-29`).
        let shop_at_bottom = self
            .shop_prev_frame
            .as_ref()
            .is_some_and(|prev| frame_region_mean_diff(prev, frame, 470, 125, 1180, 620) < 2.5);
        if shop_at_bottom {
            if self.shop_scrolled_from_mid {
                self.shop_scrolled_from_mid = false;
                self.shop_prev_frame = None;
                self.shop_bottom_streak = 0;
                self.shop_scroll_guard.reset();
                let back_tap = find_button(boxes, &["关闭", "返回"], [0.0, 0.0, 220.0, 100.0])
                    .unwrap_or((100, 45));
                return self.tap_and_retry(back_tap, dry_run, device, "reenter_pure_prism_shop_top");
            }
            self.shop_bottom_streak += 1;
            if self.shop_bottom_streak >= 2 {
                let min_q = target_gap.min_step_deficit();
                return self.handle_restock_block(
                    AutoRaiseStopReason::PurePrismStockExhausted {
                        item_name: target_gap.item_name,
                        deficit: min_q,
                        remaining_stock: 0,
                    },
                    false,
                );
            }
        } else {
            self.shop_bottom_streak = 0;
        }

        // 3. Scroll inside right shop list (`x=920`) downward to locate material.
        if self.shop_scroll_guard.record_retry("pure_prism_scroll").is_err() {
            let min_q = target_gap.min_step_deficit();
            return self.handle_restock_block(
                AutoRaiseStopReason::PurePrismStockExhausted {
                    item_name: target_gap.item_name,
                    deficit: min_q,
                    remaining_stock: 0,
                },
                false,
            );
        }
        if frame.width() >= 1200 && frame.height() >= 680 {
            self.shop_prev_frame = Some(frame.clone());
        }
        self.modal_wrong_item_cancels = 0;
        if !dry_run {
            if let Err(err) = device.swipe(920, 595, 920, 185, 340) {
                return OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                };
            }
        }
        self.guard.trigger_cooldown();
        OperationRoundResult::Retry {
            wait_ms: 450,
            tap: None,
            detail: format!("scroll_pure_prism_shop({})", target_gap.item_name),
        }
    }

    /// Promote an active post-confirm animation to `Playing` (and reset stagnation budget)
    /// once a result banner (`请点击游戏界面` / `追加报酬获得` / `技能 等级提升`) or reward modal (`关闭`) is seen.
    fn mark_anim_observed(&mut self, frame: &RgbImage) {
        self.anim_prev_frame = Some(frame.clone());
        self.anim_unexpected_ticks = 0;
        self.anim_state = match self.anim_state {
            EnhanceAnimState::Idle => EnhanceAnimState::Idle,
            EnhanceAnimState::PendingStart {
                max_stagnant,
                max_total,
                ..
            } => EnhanceAnimState::Playing {
                stagnant_ticks: 0,
                max_stagnant,
                total_ticks: 1,
                max_total,
            },
            EnhanceAnimState::Playing {
                max_stagnant,
                total_ticks,
                max_total,
                ..
            } => EnhanceAnimState::Playing {
                stagnant_ticks: 0,
                max_stagnant,
                total_ticks,
                max_total,
            },
        };
    }

    /// Two-phase dynamic post-confirm animation guard shared by `LevelUp`, `Ascend`, and `UpgradeSkills`.
    #[allow(clippy::too_many_arguments)]
    fn step_enhance_anim(
        &mut self,
        expected: NavScreen,
        frame: &RgbImage,
        boxes: &[OcrBox],
        full_text: &str,
        dry_run: bool,
        device: &mut dyn DeviceIo,
        wait_ms: u64,
        skip_label: &'static str,
    ) -> Option<OperationRoundResult> {
        let screen = classify_nav_screen(boxes);
        match self.anim_state {
            EnhanceAnimState::Idle => None,
            EnhanceAnimState::PendingStart {
                pending_ticks,
                max_stagnant,
                max_total,
                prev_level,
                prev_cap,
                prev_skill,
            } => {
                if screen.is_none() {
                    self.anim_prev_frame = Some(frame.clone());
                    self.anim_unexpected_ticks = 0;
                    self.anim_state = EnhanceAnimState::Playing {
                        stagnant_ticks: 0,
                        max_stagnant,
                        total_ticks: 1,
                        max_total,
                    };
                    if !dry_run && !has_loading_indicator(boxes) {
                        let _ = device.tap(640, 360);
                    }
                    return Some(OperationRoundResult::Wait {
                        wait_ms,
                        detail: format!("{skip_label}(t=1/{max_total}, stag=0/{max_stagnant})"),
                    });
                }
                if screen == Some(expected) {
                    self.anim_unexpected_ticks = 0;
                    let progressed = match expected {
                        NavScreen::SkillEnhance => prev_skill.is_some_and(|(idx, prev_lv)| {
                            parse_skill_levels_horizontal(boxes)[idx]
                                .is_some_and(|cur| cur > prev_lv)
                        }),
                        NavScreen::ServantEnhance => {
                            prev_level.is_some_and(|prev_lv| {
                                parse_left_level_pair(boxes).is_some_and(|(cur, _)| cur > prev_lv)
                            }) || full_text.contains("前往灵基再临")
                                || full_text.contains("圣杯转临")
                                || full_text.contains("请选择想在强化时使用的卡牌")
                        }
                        NavScreen::Ascension => {
                            prev_cap.is_some_and(|pc| {
                                parse_ascension_level_pair(boxes).is_some_and(|(_, cap)| cap > pc)
                            }) || contains_any(
                                full_text,
                                &["前往强化从者", "前往从者强化", "已最终再临", "已完成最终再临"],
                            )
                        }
                        _ => true,
                    };
                    if progressed {
                        self.anim_state = EnhanceAnimState::Idle;
                        self.anim_prev_frame = None;
                        return None;
                    }
                    let connecting = has_loading_indicator(boxes);
                    if pending_ticks > 0 {
                        let next_pending = if connecting && max_total > 1 {
                            pending_ticks
                        } else {
                            pending_ticks - 1
                        };
                        self.anim_state = EnhanceAnimState::PendingStart {
                            pending_ticks: next_pending,
                            max_stagnant,
                            max_total: max_total.saturating_sub(1).max(1),
                            prev_level,
                            prev_cap,
                            prev_skill,
                        };
                        return Some(OperationRoundResult::Wait {
                            wait_ms: if connecting { 600 } else { 450 },
                            detail: format!("wait_post_confirm_anim(left={next_pending})"),
                        });
                    }
                    // Pending budget exhausted with no cutscene and no observable progress
                    // (e.g., dropped confirm tap): safely recover to Idle and re-evaluate.
                    self.anim_state = EnhanceAnimState::Idle;
                    self.anim_prev_frame = None;
                    if expected == NavScreen::Ascension {
                        self.post_ascend_return = false;
                    }
                    return None;
                }
                // Require 2 consecutive unexpected-screen frames before aborting animation guard
                // (absorbs 1-frame fade/banner OCR misclassifications).
                if let Some(other) = screen {
                    self.anim_unexpected_ticks = self.anim_unexpected_ticks.saturating_add(1);
                    if self.anim_unexpected_ticks < 2 {
                        return Some(OperationRoundResult::Wait {
                            wait_ms: 400,
                            detail: format!(
                                "confirm_anim_unexpected_screen({}/2, {})",
                                self.anim_unexpected_ticks,
                                other.as_str()
                            ),
                        });
                    }
                }
                self.anim_state = EnhanceAnimState::Idle;
                self.anim_prev_frame = None;
                self.anim_unexpected_ticks = 0;
                None
            }
            EnhanceAnimState::Playing {
                stagnant_ticks,
                max_stagnant,
                total_ticks,
                max_total,
            } => {
                if screen.is_none() {
                    self.anim_unexpected_ticks = 0;
                    let loading = has_loading_indicator(boxes);
                    let moving = self
                        .anim_prev_frame
                        .as_ref()
                        .is_some_and(|prev| frame_mean_abs_diff(prev, frame) >= 2.0);
                    self.anim_prev_frame = Some(frame.clone());
                    let next_total = total_ticks.saturating_add(1);
                    let next_stagnant = if loading || moving {
                        0
                    } else {
                        stagnant_ticks.saturating_add(1)
                    };
                    if next_stagnant < max_stagnant && next_total <= max_total {
                        self.anim_state = EnhanceAnimState::Playing {
                            stagnant_ticks: next_stagnant,
                            max_stagnant,
                            total_ticks: next_total,
                            max_total,
                        };
                        if !dry_run && !loading {
                            let _ = device.tap(640, 360);
                        }
                        return Some(OperationRoundResult::Wait {
                            wait_ms: if loading { 600 } else { wait_ms },
                            detail: format!(
                                "{skip_label}(t={next_total}/{max_total}, stag={next_stagnant}/{max_stagnant})"
                            ),
                        });
                    }
                } else if screen != Some(expected) {
                    if let Some(other) = screen {
                        self.anim_unexpected_ticks = self.anim_unexpected_ticks.saturating_add(1);
                        if self.anim_unexpected_ticks < 2 {
                            return Some(OperationRoundResult::Wait {
                                wait_ms: 400,
                                detail: format!(
                                    "confirm_anim_unexpected_screen({}/2, {})",
                                    self.anim_unexpected_ticks,
                                    other.as_str()
                                ),
                            });
                        }
                    }
                }
                self.anim_state = EnhanceAnimState::Idle;
                self.anim_prev_frame = None;
                self.anim_unexpected_ticks = 0;
                None
            }
        }
    }

    fn is_current_screen_target_loaded(
        &self,
        screen: NavScreen,
        frame: &RgbImage,
        boxes: &[OcrBox],
    ) -> bool {
        if !is_enhance_servant_selected(boxes) {
            return false;
        }
        let Some(tid) = self.active_servant_id() else {
            return true;
        };
        if self.verified_screen_servant == Some((screen, tid)) {
            return true;
        }
        let name = self.active_servant_name();
        let cls = self
            .active_record()
            .map(|r| r.class_name.as_str())
            .unwrap_or("");
        verify_selected_saint_graph_with_frame(frame, boxes, tid, &name, cls) == Some(true)
    }

    fn transition_ascend_to_level_up(
        &mut self,
        boxes: &[OcrBox],
        full_text: &str,
        dry_run: bool,
        device: &mut dyn DeviceIo,
        fallback_detail: String,
    ) -> OperationRoundResult {
        self.post_ascend_return = false;
        self.stage = AutoRaiseStage::LevelUp;
        self.goto_op = None;
        self.guard.reset();
        let shortcut_tap = find_goto_servant_enhance_btn(boxes).or_else(|| {
            contains_any(full_text, &["前往强化从者", "前往从者强化", "通过强化从者"])
                .then_some(GOTO_SERVANT_ENHANCE_BTN_POS)
        });
        if let Some(tap) = shortcut_tap {
            if let Some(tid) = self.active_servant_id() {
                self.verified_screen_servant = Some((NavScreen::ServantEnhance, tid));
            }
            return self.tap_and_retry(tap, dry_run, device, "redirect_to_servant_enhance");
        }
        OperationRoundResult::Retry {
            wait_ms: 350,
            tap: None,
            detail: fallback_detail,
        }
    }

    fn tap_and_retry(
        &mut self,
        tap: (i32, i32),
        dry_run: bool,
        device: &mut dyn DeviceIo,
        label: &'static str,
    ) -> OperationRoundResult {
        self.tap_and_retry_detail(tap, dry_run, device, label, label.to_string())
    }

    fn tap_and_retry_detail(
        &mut self,
        tap: (i32, i32),
        dry_run: bool,
        device: &mut dyn DeviceIo,
        guard_label: &'static str,
        detail: String,
    ) -> OperationRoundResult {
        if let Err(err_detail) = self.guard.record_retry(guard_label) {
            return self.finish_with(AutoRaiseStopReason::RetryLimitExceeded { detail: err_detail });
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
            wait_ms: 500,
            tap: Some(tap),
            detail,
        }
    }
}


fn is_picker_filter_modal(full_text: &str) -> bool {
    full_text.contains("筛选设定")
        || full_text.contains("回到初始设定")
        || full_text.contains("仅在列表中显示")
        || (full_text.contains("稀有度") && full_text.contains("职阶"))
}

/// Detect post-upgrade tap-to-continue result screens (`28_skill_level_up_banner.png`,
/// `40_ascension_final_extra_reward.png`: `技能 等级提升` / `SKILL LEVEL UP` / `请点击游戏界面`
/// / `追加报酬获得` / `英灵从者圣肖像进化`, tolerating 1-char OCR typos like `请点舍游戏界面`).
fn is_tap_to_continue_result(full_text: &str) -> bool {
    if (full_text.contains("英灵从") || full_text.contains("肖像")) && full_text.contains("进化") {
        return true;
    }
    contains_any(
        full_text,
        &[
            "请点击游戏界面",
            "点击游戏界面",
            "游戏界面",
            "点击画面",
            "追加报酬",
            "圣肖像进化",
            "肖像进化",
            "英灵从者",
            "稀有魔力棱镜",
            "获得纯净棱镜",
            "技能 等级提升",
            "技能等级提升",
            "SKILL LEVEL UP",
            "LEVEL UP",
            "大成功",
            "极大成功",
            "新技能开放",
            "持有技能解放",
        ],
    )
}

fn has_enhance_confirm_modal(full_text: &str) -> bool {
    full_text.contains("决定")
        && contains_any(
            full_text,
            &[
                "是否进行强化合成",
                "是否进行灵基再临",
                "是否进行技能强化",
                "是否进行",
                "强化所需的量子",
                "要进行",
                "确认强化",
                "消耗以下",
            ],
        )
}

fn reopen_enhance_picker_tap(boxes: &[OcrBox]) -> (i32, i32) {
    if is_enhance_servant_selected(boxes) {
        find_button(boxes, &["重新选择", "重新选择从者"], [170.0, 0.0, 330.0, 95.0])
            .unwrap_or(ENHANCE_RESELECT_BTN_POS)
    } else {
        ENHANCE_EMPTY_CARD_POS
    }
}


fn find_goto_servant_enhance_btn(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_button(
        boxes,
        &["前往强化从者", "前往从者强化"],
        GOTO_SERVANT_ENHANCE_BTN_ROI,
    )
}

