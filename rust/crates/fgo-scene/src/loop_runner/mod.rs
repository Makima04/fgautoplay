//! Priority-driven SceneLoop with story walk, battle policy, quest wave intel, overlay preservation, and device recovery.

pub(crate) mod battle_exec;
pub(crate) mod battle_vision;
mod map_nav;
mod support_choice;
#[cfg(test)]
mod tests;

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

use fgo_battle::{
    ALIGNMENT_GOOD, BattleCalibration, BattlePolicy, BattleVision, HeuristicPolicy,
    LookaheadPolicy, ScriptedFallbackPolicy, SkillKind, TurnPlanSummary, UNKNOWN,
    find_exact_profile, parse_battle_script,
};
use fgo_detect::{BattleHudSnapshot, Detect, Screen};
use fgo_device::{DeviceIo, LOGIC_HEIGHT};
use image::RgbImage;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use self::battle_vision::{FrameBattleVision, format_damage_check};
use crate::formation::{
    CeTemplateBank, FormationSlotStats, RosterCache, SoloAnchorFormationAction,
    detect_support_slot_in_formation, execute_formation_slot_swap, parse_np_banner_level,
    plan_solo_anchor_formation_step, read_all_formation_stats_with_ce, read_frontline_stats_with_ce,
};
use crate::fsm::{BattlePhase, ChaldeaGateScope, FlowState, PostBattlePhase, QuestNavMode};
use crate::liveness::{LivenessReport, LivenessTracker, MAX_ACTIVE_CUTSCENE_TICKS};
use crate::ocr_rois::OcrRoiConfig;
use crate::ocr_screen::{
    classify_ocr_with_frame, duel_challenge, duel_stage, find_farm_quest_card_in_ocr, find_goto_interlude_button,
    find_servant_detail_close_tap, has_command_back_button, has_top_left_menu_button,
    is_loading_or_battle_transition, scan_grand_duel_cards, summarize_ocr_boxes,
    tier2_5_rois_for_state,
};
use crate::operation::{ApRecoveryOp, ApplePolicy, OperationRoundResult};
use crate::ops::{
    ScrollDecision, ScrollDir, ScrollListConfig, ScrollListOp, SettleGate, SettleStatus,
    roi_mean_abs_diff,
};
use crate::quest_intel::QuestIntelBank;
use crate::quest_planner::{BattlePlan, QuestPhysics, plan_quest_strategy};
use crate::roster_scanner::{FormationSubstituteOutcome, ensure_required_servants_in_formation};
use crate::story_progress::StoryProgressTracker;
use crate::support::{SupportConfig, SupportOcr};
use crate::vision_ocr::{
    BattleNumericHudOcr, NativeSupportOcr, NumericOcrMode, OcrBox, ocr_image_logical, ocr_roi,
    ocr_roi_logical, ocr_rois_logical_batched, read_battle_numeric_hud_batched,
};

pub use self::battle_exec::parse_skill_modal_cooldown;
pub use self::battle_vision::parse_total_damage_from_ocr;
pub use self::map_nav::{
    chaldea_gate_scroll_prefers_up, find_chaldea_category_banner, find_chaldea_gate_in_home_ocr,
    find_chapter_next_in_ocr, find_home_exit_in_ocr, find_home_menu_close_in_ocr,
    find_latest_record_in_ocr, find_map_exit_in_ocr, find_map_quest_badges, find_next_arrow_in_ocr,
    find_next_arrow_in_ocr_filtered, home_scroll_prefers_up_for_chaldea_gate, in_solomon_sidebar,
    is_solomon_raid_map, map_node_tap_y, pick_badged_spot_from_boxes, pick_map_node_from_boxes,
};

pub const DEFAULT_INTERVAL_MS: u64 = 450;
pub const DEFAULT_UNKNOWN_LIMIT: u32 = 35;
pub const DEFAULT_MAX_TURNS: u32 = 20;
pub const DEFAULT_DEVICE_ERROR_LIMIT: u32 = 3;

const LOADING_STOP_LIMIT: u32 = 100;
const UNKNOWN_CLOSE_AFTER: u32 = 6;
const UNKNOWN_CLOSE_COOLDOWN: u32 = 4;
const UNKNOWN_CLOSE_THRESHOLD: f64 = 0.08;
const STORY_SWITCH_AFTER: u32 = 8;
const STORY_NUDGE: (i32, i32) = (640, 520);
const RESULT_FALLBACK: (i32, i32) = (640, 400);
const CHAPTER_TAP_DX: i32 = 120;
const CHAPTER_TAP_DY: i32 = 70;
const HOME_CHAPTER_LIST_ROI: (u32, u32, u32, u32) = (520, 80, 1260, 620);
const HOME_STUCK_AFTER: u32 = 64;
const MAP_FALLBACK_DYS: [i32; 3] = [135, 175, 95];
const MAP_PAN_AFTER: u32 = 4;
const MAP_PAN_COOLDOWN: u32 = 2;
const MAP_PAN_SWIPE_MS: u32 = 380;
/// 2D spiral sweep across the safe central map canvas (`x: 360..920, y: 195..485`),
/// away from Solomon's left sidebar (`x < 235`), top banner, and bottom Master/Menu HUD.
/// Each tuple is `(camera_direction, swipe_start, swipe_end)`.
const MAP_PAN_SWIPES: [(&str, (i32, i32), (i32, i32)); 10] = [
    ("up", (520, 195), (520, 485)),
    ("left", (360, 280), (920, 280)),
    ("left", (360, 280), (920, 280)),
    ("down", (520, 485), (520, 195)),
    ("down", (520, 485), (520, 195)),
    ("right", (920, 280), (360, 280)),
    ("right", (920, 280), (360, 280)),
    ("right", (920, 280), (360, 280)),
    ("up", (520, 195), (520, 485)),
    ("up", (520, 195), (520, 485)),
];
const MAP_RECENTER_AFTER: u32 = 8;
const MAX_MAP_RECENTER_ATTEMPTS: u32 = 2;
const MAP_EXIT_FALLBACK: (i32, i32) = (115, 42);
const QUEST_TAP_DY: i32 = 55;
const TAP_COOLDOWN: u32 = 3;
const DIALOG_FRIEND_FALLBACK_AT: u32 = 4;
const DIALOG_STUCK_LIMIT: u32 = 8;

fn needs_unknown_diagnostic(in_battle_anim: bool, streak: u32, stopping: bool) -> bool {
    // Repeated animation waits do not need a ranking of every screen template.
    stopping || streak == 1 || (!in_battle_anim && streak % 5 == 0)
}

fn default_skill_wait_ms() -> u64 {
    1600
}

fn default_card_wait_ms() -> u64 {
    220
}

fn default_use_lookahead() -> bool {
    true
}

fn default_bench_numeric_ocr() -> bool {
    true
}

fn default_auto_switch_mystic_code() -> bool {
    true
}

fn default_peek_cards_before_skills() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneConfig {
    pub interval_ms: u64,
    pub unknown_limit: u32,
    pub max_turns: u32,
    pub device_error_limit: u32,
    pub dry_run: bool,
    #[serde(default)]
    pub auto_master_skill: bool,
    #[serde(default = "default_auto_switch_mystic_code")]
    pub auto_switch_mystic_code: bool,
    /// Optional user-pinned Mystic Code ID. When `Some(id)`, overrides auto-selection:
    /// Formation switches to this Mystic Code if not already equipped, and battle simulation
    /// always uses this Mystic Code's skills.
    #[serde(default)]
    pub preferred_mystic_code_id: Option<u32>,
    #[serde(default = "default_use_lookahead")]
    pub use_lookahead: bool,
    #[serde(default = "default_peek_cards_before_skills")]
    pub peek_cards_before_skills: bool,
    #[serde(default)]
    pub numeric_ocr_mode: NumericOcrMode,
    #[serde(default = "default_bench_numeric_ocr")]
    pub bench_numeric_ocr: bool,
    #[serde(default = "default_skill_wait_ms")]
    pub skill_wait_ms: u64,
    #[serde(default = "default_card_wait_ms")]
    pub card_wait_ms: u64,
    #[serde(default)]
    pub apple_policy: ApplePolicy,
    #[serde(default)]
    pub refill_limit: Option<u32>,
    #[serde(default)]
    pub repeat_quest: bool,
    #[serde(default)]
    pub nav_mode: QuestNavMode,
    #[serde(default)]
    pub chaldea_gate_scope: ChaldeaGateScope,
    #[serde(default)]
    pub farm_quest_keyword: String,
    #[serde(default)]
    pub farm_support_servant: String,
    #[serde(default)]
    pub farm_max_runs: u32,
    /// Optional fixed battle script in FGA AutoSkill syntax (empty = pure auto-battle).
    #[serde(default)]
    pub battle_script: String,
    #[serde(default)]
    pub allow_axis_fallback: bool,
}

impl Default for SceneConfig {
    fn default() -> Self {
        Self {
            interval_ms: DEFAULT_INTERVAL_MS,
            unknown_limit: DEFAULT_UNKNOWN_LIMIT,
            max_turns: DEFAULT_MAX_TURNS,
            device_error_limit: DEFAULT_DEVICE_ERROR_LIMIT,
            dry_run: false,
            auto_master_skill: false,
            auto_switch_mystic_code: default_auto_switch_mystic_code(),
            preferred_mystic_code_id: None,
            use_lookahead: default_use_lookahead(),
            peek_cards_before_skills: default_peek_cards_before_skills(),
            numeric_ocr_mode: NumericOcrMode::Accurate,
            bench_numeric_ocr: default_bench_numeric_ocr(),
            skill_wait_ms: default_skill_wait_ms(),
            card_wait_ms: default_card_wait_ms(),
            apple_policy: ApplePolicy::Stop,
            refill_limit: None,
            repeat_quest: false,
            nav_mode: QuestNavMode::MainStory,
            chaldea_gate_scope: ChaldeaGateScope::Both,
            farm_quest_keyword: String::new(),
            farm_support_servant: String::new(),
            farm_max_runs: 0,
            battle_script: String::new(),
            allow_axis_fallback: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TickResult {
    pub n: u32,
    pub state: String,
    pub screen: Screen,
    pub streak: u32,
    pub act: String,
    pub tap: Option<(i32, i32)>,
    pub score: Option<f64>,
    pub elapsed_ms: f64,
    pub stop: Option<String>,
    pub battle_turn: u32,
    pub quests_completed: u32,
    pub battle_hud: Option<BattleHudSnapshot>,
    pub plan_summary: Option<TurnPlanSummary>,
    pub story_progress: String,
    pub detail: String,
    /// Set once when Run 1 with a fixed FGA battle script auto-locks the cleared support servant.
    pub auto_filled_support: Option<String>,
}

pub struct SceneRunner {
    pub(super) detect: Detect,
    pub(super) policy: Box<dyn BattlePolicy>,
    pub(super) support_cfg: SupportConfig,
    pub(super) support_ocr: Option<Box<dyn SupportOcr>>,
    pub(super) config: SceneConfig,
    pub(super) state: FlowState,
    pub(super) quest_intel: QuestIntelBank,
    pub(super) quest_intel_path: Option<PathBuf>,
    pub(super) calibration: BattleCalibration,
    pub(super) calibration_path: Option<PathBuf>,
    pub(super) story_progress: StoryProgressTracker,
    pub(super) phase_advanced_this_quest: bool,
    pub(super) chapter_advanced_this_clear: bool,
    pub(super) active_quest_is_main: bool,
    pub(super) roster: RosterCache,
    pub(super) roster_path: Option<PathBuf>,
    pub(super) ce_bank: CeTemplateBank,
    pub(super) current_quest: String,
    pub(super) field_servants: [i32; 3],
    pub(super) frontline_stats: [FormationSlotStats; 3],
    pub(super) backline_stats: [FormationSlotStats; 3],
    pub(super) backline_servants: Vec<i32>,
    pub(super) backline_skill_cd: Vec<[u8; 3]>,
    pub(super) backline_np: Vec<i32>,
    pub(super) pending_order_change: Option<(usize, usize)>,
    pub(super) picked_support_id: Option<i32>,
    pub(super) picked_support_stats: Option<(Option<u32>, Option<u32>, Option<[u32; 3]>)>,
    pub(super) picked_support_form: u8,
    pub(super) formation_scans: u32,
    pub(super) formation_mc_checked: bool,
    pub(super) formation_tactic_attempts: u32,
    pub(super) equipped_mystic_code: Option<(u32, u8)>,
    pub(super) last_turn_np_slots: Vec<usize>,
    pub(super) last_turn_facecard_servants: Vec<i32>,
    pub(super) pending_skills: VecDeque<fgo_battle::SkillAction>,
    pub(super) last_skill_target: usize,
    pub(super) last_dispatched_skill: Option<(SkillKind, usize, usize)>,
    pub(super) skill_resolution_pending: bool,
    pub(super) skill_was_confirmed: bool,
    pub(super) skill_cd: [[u8; 3]; 3],
    pub(super) skill_ready_patches: [[Option<Vec<u8>>; 3]; 3],
    pub(super) master_skill_cd: [u8; 3],
    pub(super) modal_confirm_attempts: u32,
    pub(super) ally_modal_attempts: u32,
    pub(super) last_battle_hud: Option<BattleHudSnapshot>,
    pub(super) skills_planned: bool,
    pub(super) skill_replan_done: bool,
    pub(super) skills_cast_this_turn: bool,
    pub(super) post_skill_hud_wait_ticks: u8,
    pub(super) turn_eval_report: Option<String>,
    pub(super) last_known_np: [i32; 3],
    pub(super) last_turn_stage: i32,
    pub(super) last_turn_enemy_hp: [i32; 3],
    pub(super) last_turn_pred_raw_dmg: i32,
    pub(super) last_turn_pred_eff_dmg: i32,
    pub(super) last_turn_ocr_total_dmg: Option<i32>,
    pub(super) last_turn_np_refund_est: Option<(usize, i32, i32)>,
    pub(super) pending_dmg_report: Option<String>,
    pub(super) pending_auto_filled_support: Option<String>,
    pub(super) zero_dmg_turns: u32,
    pub(super) n: u32,
    pub(super) last_screen: Option<Screen>,
    pub(super) streak: u32,
    pub(super) unknown_streak: u32,
    pub(super) loading_streak: u32,
    pub(super) device_errors: u32,
    pub(super) battle_turn: u32,
    pub(super) skills_done: bool,
    pub(super) turn_opened: bool,
    pub(super) seen_setup: bool,
    pub(super) home_cool: u32,
    pub(super) home_scrolls: u32,
    pub(super) home_scroll: ScrollListOp,
    pub(super) home_scroll_settling: bool,
    pub(super) chaldea_cool: u32,
    pub(super) chaldea_scrolls: u32,
    pub(super) chaldea_scroll: ScrollListOp,
    pub(super) chaldea_scroll_settling: bool,
    pub(super) chaldea_rankup_done: bool,
    pub(super) chaldea_interlude_done: bool,
    pub(super) empty_spot_cool: u32,
    pub(super) empty_spot_settle: SettleGate,
    pub(super) cmd_settle: SettleGate,
    pub(super) result_next_cool: u32,
    pub(super) friend_cool: u32,
    pub(super) last_dialog_sig: Option<(&'static str, Option<(i32, i32)>)>,
    pub(super) dialog_same_sig_streak: u32,
    pub(super) dialog_prev_frame: Option<RgbImage>,
    pub(super) grand_duel_scroll: ScrollListOp,
    pub(super) grand_duel_saw_locked: bool,
    requested_duel_stage: Option<u8>,
    confirmed_duel_stage: Option<u8>,
    pub(super) last_quest_detail_reason: Option<&'static str>,
    pub(super) map_cool: u32,
    pub(super) map_tap_attempts: u32,
    pub(super) map_recenter_attempts: u32,
    pub(super) map_pan_steps: u32,
    pub(super) last_progress_spot: Option<String>,
    pub(super) last_map_node_name: Option<String>,
    pub(super) empty_progress_spots: HashSet<String>,
    pub(super) quest_cool: u32,
    pub(super) quest_tap_attempts: u32,
    pub(super) farm_list_scrolls: u32,
    pub(super) form_cool: u32,
    pub(super) support_scrolls: u32,
    pub(super) support_refreshes: u32,
    pub(super) support_class_attempts: u32,
    pub(super) support_stagnant_scrolls: u32,
    guest_pick: support_choice::GuestPick,
    pub(super) support_best_seen_score: i32,
    pub(super) last_support_frame: Option<RgbImage>,
    pub(super) last_support_refresh_at: Option<Instant>,
    pub(super) anim_ocr_counter: u32,
    pub(super) fadein_debounced: bool,
    pub(super) last_planned_np: [i32; 3],
    pub(super) pre_attack_hougu_ready: Option<[bool; 3]>,
    pub(super) turn_sealed_np: [bool; 3],
    pub(super) pre_seal_cmd_cards: Vec<char>,
    pub(super) peeking_cards: bool,
    pub(super) peek_attempted_this_turn: bool,
    pub(super) peeked_hand: Option<([i32; 5], [usize; 5], [i32; 5])>,
    pub(super) card_owners: crate::card_owner::OwnerTracker,
    pub(super) command_owners: Option<[usize; 5]>,
    pub(super) support_field_slot: Option<usize>,
    pub(super) turn_card_lock_slot: Option<usize>,
    delayed_card_lock: Option<(usize, i32)>,
    pub(super) ocr_rois: OcrRoiConfig,
    pub(super) ap_recovery: ApRecoveryOp,
    invalid_script: bool,
    pub(super) liveness: LivenessTracker,
    pub(super) last_liveness: Option<LivenessReport>,
    pub(super) quests_completed: u32,
    pub(super) quest_counted_this_clear: bool,
    pub(super) active_hd_frame: Option<RgbImage>,
    pub(super) active_battle_hud_ocr: Option<BattleNumericHudOcr>,
}

impl SceneRunner {
    pub fn new(detect: Detect, mut config: SceneConfig, support_cfg: SupportConfig) -> Self {
        if !matches!(config.nav_mode, QuestNavMode::GrandDuel | QuestNavMode::FreeFarm) {
            config.battle_script.clear();
            config.farm_support_servant.clear();
        }
        #[cfg(target_os = "macos")]
        let support_ocr: Option<Box<dyn SupportOcr>> = Some(Box::new(NativeSupportOcr::new()));
        #[cfg(not(target_os = "macos"))]
        let support_ocr: Option<Box<dyn SupportOcr>> = None;

        let base_policy: Box<dyn BattlePolicy> = if config.use_lookahead {
            Box::new(
                LookaheadPolicy::new()
                    .with_auto_master_skill(config.auto_master_skill)
                    .with_verify_min_roll(true),
            )
        } else {
            Box::new(HeuristicPolicy::new().with_auto_master_skill(config.auto_master_skill))
        };
        let mut invalid_script = false;
        let policy: Box<dyn BattlePolicy> = if !config.battle_script.trim().is_empty() {
            match parse_battle_script(&config.battle_script) {
                Ok(script) => {
                    info!(
                        turns = script.turns.len(),
                        raw = %config.battle_script.trim(),
                        "battle_script_loaded"
                    );
                    Box::new(ScriptedFallbackPolicy::new(script, base_policy).with_strict_axis(!config.allow_axis_fallback))
                }
                Err(err) => {
                    invalid_script = true;
                    warn!(
                        error = %err,
                        raw = %config.battle_script.trim(),
                        "battle_script_invalid"
                    );
                    base_policy
                }
            }
        } else {
            base_policy
        };

        let apple_policy = config.apple_policy;
        Self {
            detect,
            policy,
            support_cfg,
            support_ocr,
            config,
            state: FlowState::Init,
            quest_intel: QuestIntelBank::default(),
            quest_intel_path: None,
            calibration: BattleCalibration::default(),
            calibration_path: None,
            story_progress: StoryProgressTracker::default(),
            phase_advanced_this_quest: false,
            chapter_advanced_this_clear: false,
            active_quest_is_main: false,
            roster: RosterCache::default(),
            roster_path: None,
            ce_bank: CeTemplateBank::default(),
            current_quest: "default".to_string(),
            field_servants: [0; 3],
            frontline_stats: Default::default(),
            backline_stats: Default::default(),
            backline_servants: Vec::new(),
            backline_skill_cd: Vec::new(),
            backline_np: Vec::new(),
            pending_order_change: None,
            picked_support_id: None,
            picked_support_stats: None,
            picked_support_form: 0,
            formation_scans: 0,
            formation_mc_checked: false,
            formation_tactic_attempts: 0,
            equipped_mystic_code: None,
            last_turn_np_slots: Vec::new(),
            last_turn_facecard_servants: Vec::new(),
            pending_skills: VecDeque::new(),
            last_skill_target: 0,
            last_dispatched_skill: None,
            skill_resolution_pending: false,
            skill_was_confirmed: false,
            skill_cd: [[0; 3]; 3],
            skill_ready_patches: Default::default(),
            master_skill_cd: [0; 3],
            modal_confirm_attempts: 0,
            ally_modal_attempts: 0,
            last_battle_hud: None,
            skills_planned: false,
            skill_replan_done: false,
            skills_cast_this_turn: false,
            post_skill_hud_wait_ticks: 0,
            turn_eval_report: None,
            last_known_np: [UNKNOWN; 3],
            last_turn_stage: 0,
            last_turn_enemy_hp: [0; 3],
            last_turn_pred_raw_dmg: 0,
            last_turn_pred_eff_dmg: 0,
            last_turn_ocr_total_dmg: None,
            last_turn_np_refund_est: None,
            pending_dmg_report: None,
            pending_auto_filled_support: None,
            zero_dmg_turns: 0,
            n: 0,
            last_screen: None,
            streak: 0,
            unknown_streak: 0,
            loading_streak: 0,
            device_errors: 0,
            battle_turn: 0,
            skills_done: false,
            turn_opened: false,
            seen_setup: false,
            home_cool: 0,
            home_scrolls: 0,
            home_scroll: ScrollListOp::new(ScrollListConfig::home_banner_list()),
            home_scroll_settling: false,
            chaldea_cool: 0,
            chaldea_scrolls: 0,
            chaldea_scroll: ScrollListOp::new(ScrollListConfig::chaldea_gate()),
            chaldea_scroll_settling: false,
            chaldea_rankup_done: false,
            chaldea_interlude_done: false,
            empty_spot_cool: 0,
            empty_spot_settle: SettleGate::new([520, 100, 1235, 585], 2.5, 1, 3),
            cmd_settle: SettleGate::new([55, 340, 1225, 600], 3.5, 1, 3),
            result_next_cool: 0,
            friend_cool: 0,
            last_dialog_sig: None,
            dialog_same_sig_streak: 0,
            dialog_prev_frame: None,
            grand_duel_scroll: ScrollListOp::new(ScrollListConfig {
                swipe_y_top: 250,
                swipe_y_bot: 490,
                ..ScrollListConfig::chaldea_gate()
            }),
            grand_duel_saw_locked: false,
            requested_duel_stage: None,
            confirmed_duel_stage: None,
            last_quest_detail_reason: None,
            map_cool: 0,
            map_tap_attempts: 0,
            map_recenter_attempts: 0,
            map_pan_steps: 0,
            last_progress_spot: None,
            last_map_node_name: None,
            empty_progress_spots: HashSet::new(),
            quest_cool: 0,
            quest_tap_attempts: 0,
            farm_list_scrolls: 0,
            form_cool: 0,
            support_scrolls: 0,
            support_refreshes: 0,
            support_class_attempts: 0,
            support_stagnant_scrolls: 0,
            guest_pick: Default::default(),
            support_best_seen_score: 0,
            last_support_frame: None,
            last_support_refresh_at: None,
            anim_ocr_counter: 0,
            fadein_debounced: false,
            last_planned_np: [UNKNOWN; 3],
            pre_attack_hougu_ready: None,
            turn_sealed_np: [false; 3],
            pre_seal_cmd_cards: Vec::new(),
            peeking_cards: false,
            peek_attempted_this_turn: false,
            peeked_hand: None,
            card_owners: Default::default(),
            command_owners: None,
            support_field_slot: None,
            turn_card_lock_slot: None,
            delayed_card_lock: None,
            ocr_rois: OcrRoiConfig::default(),
            ap_recovery: ApRecoveryOp::new(apple_policy),
            invalid_script,
            liveness: LivenessTracker::new(),
            last_liveness: None,
            quests_completed: 0,
            quest_counted_this_clear: false,
            active_hd_frame: None,
            active_battle_hud_ocr: None,
        }
    }

    /// Return the batched numeric battle HUD OCR for the current tick's frame, running at most
    /// one vertical-strip Vision OCR per tick (reused across `begin_turn`, skill planning,
    /// `SaveAll` pre-attack fall-through, and the GUI `battle_hud` snapshot).
    pub(super) fn cached_battle_numeric_hud(
        &mut self,
        frame: &RgbImage,
        include_bottom_hud: bool,
    ) -> BattleNumericHudOcr {
        if let Some(cached) = self.active_battle_hud_ocr {
            if !include_bottom_hud || cached.has_bottom_hud {
                return cached;
            }
        }
        let hud = read_battle_numeric_hud_batched(
            frame,
            &self.ocr_rois,
            self.config.numeric_ocr_mode,
            include_bottom_hud,
        );
        self.active_battle_hud_ocr = Some(hud);
        hud
    }

    pub fn with_ocr_rois(mut self, rois: OcrRoiConfig) -> Self {
        self.ocr_rois = rois.sanitized();
        self
    }

    pub fn with_policy(mut self, policy: Box<dyn BattlePolicy>) -> Self {
        self.policy = policy;
        self
    }

    pub fn with_support_ocr(mut self, ocr: Box<dyn SupportOcr>) -> Self {
        self.support_ocr = Some(ocr);
        self
    }

    pub fn with_quest_intel_path(mut self, path: PathBuf) -> Self {
        self.quest_intel.load_runtime_file(&path);
        self.quest_intel_path = Some(path);
        self
    }

    pub fn with_calibration_path(mut self, path: PathBuf) -> Self {
        self.calibration = BattleCalibration::load(&path);
        self.calibration_path = Some(path);
        self
    }

    pub(super) fn update_calibration_from_last_turn(
        &mut self,
        after_wave: Option<(i32, [i32; 3])>,
        observed_np: Option<[i32; 3]>,
    ) {
        let before_sum: i32 = self.last_turn_enemy_hp.iter().filter(|&&h| h > 0).sum();
        let same_wave = after_wave.is_some_and(|(st, _)| st == self.last_turn_stage);
        // Multi-reinforcement waves (or enemy heals) cause at least one slot's HP to rise
        // (including `0 -> >0` fresh spawns), invalidating `before_sum - after_sum` as damage.
        let any_enemy_hp_increased = same_wave
            && after_wave.is_some_and(|(_, after_hp)| {
                (0..3).any(|i| after_hp[i] > self.last_turn_enemy_hp[i])
            });
        let hp_delta_valid = same_wave && !any_enemy_hp_increased;
        let actual_eff = if hp_delta_valid {
            let after_sum: i32 = after_wave.unwrap().1.iter().filter(|&&h| h > 0).sum();
            (before_sum - after_sum).max(0)
        } else {
            0
        };
        // Exclude support NPs (np_type == 2, e.g. Castoria #284) so a support-NP + 2-facecard
        // turn calibrates facecard damage and never pollutes the support servant's NP multiplier.
        let attacking_np_slots: Vec<usize> = self
            .last_turn_np_slots
            .iter()
            .copied()
            .filter(|&slot| {
                let sid = self.field_servants.get(slot).copied().unwrap_or(0);
                fgo_battle::find_exact_profile(sid).is_none_or(|p| p.np_type != 2)
            })
            .collect();
        if attacking_np_slots.is_empty() && hp_delta_valid {
            // `last_turn_pred_eff_dmg` is already normalized to `1.00x` Expected roll
            // (directly from `BattleSimEnv::Expected`, or `/ 0.90` fallback for HeuristicPolicy).
            let mean_pred_eff = self.last_turn_pred_eff_dmg;
            if self.last_turn_facecard_servants.len() == 1 {
                self.calibration.observe_facecard_damage_for(
                    self.last_turn_facecard_servants[0],
                    actual_eff,
                    mean_pred_eff,
                );
            } else {
                self.calibration
                    .observe_facecard_damage(actual_eff, mean_pred_eff);
            }
        } else if attacking_np_slots.len() == 1 {
            let slot = attacking_np_slots[0];
            let sid = self.field_servants.get(slot).copied().unwrap_or(0);
            if let Some(tot) = self.last_turn_ocr_total_dmg {
                self.calibration
                    .observe_np_damage(sid, tot, self.last_turn_pred_raw_dmg);
            } else if hp_delta_valid && actual_eff > 0 {
                self.calibration
                    .observe_np_damage(sid, actual_eff, self.last_turn_pred_eff_dmg);
            }
        }
        if let (Some((slot, sid, pred_rf)), Some(nps)) =
            (self.last_turn_np_refund_est.take(), observed_np)
        {
            if slot < 3 && nps[slot] >= 0 {
                self.calibration.observe_np_refund(sid, nps[slot], pred_rf);
            }
        }
    }

    pub fn with_roster_path(mut self, path: PathBuf) -> Self {
        self.roster = RosterCache::load(&path);
        self.roster_path = Some(path);
        self.equipped_mystic_code = self
            .roster
            .equipped_mystic_code(self.story_progress.active_account());
        self
    }

    pub fn with_ce_templates_dir(mut self, dir: &std::path::Path) -> Self {
        self.ce_bank = CeTemplateBank::load(dir);
        self
    }

    pub fn with_static_quests_dir(mut self, dir: &std::path::Path) -> Self {
        self.quest_intel.load_static_dir(dir);
        self
    }

    pub fn with_story_progress(
        mut self,
        quests_dir: &std::path::Path,
        progress_path: PathBuf,
    ) -> Self {
        self.story_progress = StoryProgressTracker::load(quests_dir, Some(progress_path));
        self.equipped_mystic_code = self
            .roster
            .equipped_mystic_code(self.story_progress.active_account());
        self
    }

    pub fn is_dry_run(&self) -> bool {
        self.config.dry_run
    }

    pub fn active_account(&self) -> &str {
        self.story_progress.active_account()
    }

    pub fn quests_completed(&self) -> u32 {
        self.quests_completed
    }

    pub fn apples_used(&self) -> u32 {
        self.ap_recovery.apples_used()
    }

    pub fn set_apple_policy(&mut self, policy: ApplePolicy) {
        self.config.apple_policy = policy;
        self.ap_recovery.set_policy(policy);
    }

    pub fn set_repeat_quest(&mut self, repeat: bool) {
        self.config.repeat_quest = repeat;
    }

    pub fn reset_quest_counter(&mut self) {
        self.quests_completed = 0;
        self.quest_counted_this_clear = false;
    }

    pub(super) fn active_mystic_code(&self) -> Option<(u32, u8)> {
        let acct = self.story_progress.active_account();
        if let Some(target_id) = self.config.preferred_mystic_code_id {
            let level = self
                .roster
                .owned_mystic_codes(acct)
                .into_iter()
                .find(|m| m.id == target_id)
                .map(|m| m.level)
                .or_else(|| {
                    self.equipped_mystic_code
                        .filter(|&(id, _)| id == target_id)
                        .map(|(_, lv)| lv)
                })
                .unwrap_or(1);
            return Some((target_id, level));
        }
        self.equipped_mystic_code
            .or_else(|| self.roster.equipped_mystic_code(acct))
    }

    pub(super) fn active_enemy_class(&self) -> Option<u8> {
        let intel_key = self.active_quest_intel_key();
        self.quest_intel
            .dominant_enemy_class(&intel_key)
            .or_else(|| self.quest_intel.dominant_enemy_class(&self.current_quest))
    }

    /// Resolve the active account's optimal pre-battle strategy from `QuestPhysics × RosterCache`.
    pub(super) fn resolve_battle_plan(&self) -> BattlePlan {
        let intel_key = self.active_quest_intel_key();
        let key = if !intel_key.is_empty() {
            intel_key
        } else {
            self.current_quest.clone()
        };
        let mut physics = QuestPhysics::from_intel(&self.quest_intel, &key);
        if physics.enemy_class.is_none() {
            physics.enemy_class = self.quest_intel.dominant_enemy_class(&self.current_quest);
        }
        if !physics.t1_pierce_nuke {
            physics.t1_pierce_nuke = self.quest_intel.has_t1_pierce_nuke(&self.current_quest);
        }
        if physics.fallback_tactic.is_none() {
            physics.fallback_tactic = self.quest_intel.quest_tactic(&self.current_quest).cloned();
        }
        plan_quest_strategy(&physics, &self.roster, self.active_account())
    }

    /// True on Turn 1 when the current quest has an objective Turn-1 Pierce-Invincibility nuke
    /// (e.g. Goetia's Turn-1 Ars Almadel Salomonis).
    pub(super) fn active_enemy_pierce_nuke(&self) -> bool {
        if self.battle_turn > 1 {
            return false;
        }
        let intel_key = self.active_quest_intel_key();
        self.quest_intel.has_t1_pierce_nuke(&intel_key)
            || self.quest_intel.has_t1_pierce_nuke(&self.current_quest)
    }

    /// Active enemy NP damage resistance `(resist_pct, remaining_turns)` on the current battle
    /// turn, computed from objective static quest buffs (e.g. Goetia's 3-turn Nega-Summon).
    pub(super) fn active_enemy_np_resist(&self) -> (u8, u8) {
        let intel_key = self.active_quest_intel_key();
        let (pct, total_turns) = {
            let r = self.quest_intel.enemy_np_resist(&intel_key);
            if r.1 > 0 {
                r
            } else {
                self.quest_intel.enemy_np_resist(&self.current_quest)
            }
        };
        if pct == 0 || total_turns == 0 {
            return (0, 0);
        }
        let elapsed = self.battle_turn.saturating_sub(1).min(255) as u8;
        let rem = total_turns.saturating_sub(elapsed);
        if rem > 0 { (pct, rem) } else { (0, 0) }
    }

    /// Build an isolated quest intelligence key:
    /// - For confirmed main-story quests, append the active phase `(p/n)` so different
    ///   phases of the same section never merge/pollute each other.
    /// - Reject `"default"` / UI-noise keys so mid-battle or formation-only starts never
    ///   read or overwrite a shared junk bucket.
    pub(super) fn active_quest_intel_key(&self) -> String {
        if !crate::quest_intel::is_cacheable_quest_key(&self.current_quest) {
            return String::new();
        }
        let base = self.current_quest.trim();
        if self.active_quest_is_main && !base.contains('/') && !base.contains('／') {
            if let Some((_, q, phase)) = self.story_progress.current() {
                if q.phase_count > 1 {
                    return format!(
                        "{base} ({}/{})",
                        (phase + 1).min(q.phase_count),
                        q.phase_count
                    );
                }
            }
        }
        base.to_string()
    }

    pub(super) fn upcoming_max_hp(&self, stage_hint: i32) -> Option<i32> {
        let key = self.active_quest_intel_key();
        self.quest_intel.upcoming_wave_max_hp(&key, stage_hint)
    }

    pub(super) fn upcoming_waves_intel(&self, stage_hint: i32) -> Vec<[i32; 3]> {
        let key = self.active_quest_intel_key();
        self.quest_intel.upcoming_waves(&key, stage_hint)
    }

    pub(super) fn upcoming_intel_validated(
        &self,
        stage: i32,
        stage_total: i32,
        enemy_hp: [i32; 3],
    ) -> (Option<i32>, Vec<[i32; 3]>) {
        let key = self.active_quest_intel_key();
        (
            self.quest_intel
                .upcoming_wave_max_hp_validated(&key, stage, stage_total, enemy_hp),
            self.quest_intel
                .upcoming_waves_validated(&key, stage, stage_total, enemy_hp),
        )
    }

    pub(super) fn upcoming_wave_enemies_validated(
        &self,
        stage: i32,
        stage_total: i32,
        enemy_hp: [i32; 3],
    ) -> Vec<Vec<fgo_battle::UpcomingEnemySpec>> {
        let key = self.active_quest_intel_key();
        self.quest_intel
            .upcoming_wave_enemies_validated(&key, stage, stage_total, enemy_hp)
    }

    fn record_screen(&mut self, screen: Screen) {
        self.n += 1;
        if self.last_screen == Some(screen) {
            self.streak += 1;
        } else {
            self.streak = 1;
            self.last_screen = Some(screen);
        }
    }

    pub fn tick(&mut self, device: &mut dyn DeviceIo) -> (TickResult, Option<RgbImage>) {
        let t0 = Instant::now();
        self.active_battle_hud_ocr = None;
        let (frame, hd_frame) = match device.screenshot_pair() {
            Ok(pair) => {
                self.device_errors = 0;
                pair
            }
            Err(err) => {
                self.active_hd_frame = None;
                return (self.handle_device_error(device, &err.to_string(), t0), None);
            }
        };

        let allowed = self.state.allowed_screens();
        let mut screen = Screen::Unknown;
        let mut score: Option<f64> = None;
        let mut ocr_tap: Option<(i32, i32)> = None;
        let mut ocr_reason: Option<&'static str> = None;
        let mut ocr_boxes = Vec::new();

        // Zero-OCR scroll-settle fast path: right after swiping inside `ChaldeaGate` or `Home`,
        // a swipe never leaves the screen, so skip all Vision OCR on the 1-tick settle frame (<2ms).
        let fast_scroll_settle = match self.last_screen {
            Some(Screen::ChaldeaGate)
                if self.chaldea_scroll_settling
                    && self.chaldea_cool > 0
                    && allowed.contains(&Screen::ChaldeaGate) =>
            {
                Some(Screen::ChaldeaGate)
            }
            Some(Screen::Home)
                if self.home_scroll_settling
                    && self.home_cool > 0
                    && allowed.contains(&Screen::Home) =>
            {
                Some(Screen::Home)
            }
            _ => None,
        };
        if let Some(settled_screen) = fast_scroll_settle {
            screen = settled_screen;
        }

        // Stall-through modal penetration: when a fast graphic combat screen (`BattleCommand` /
        // `BattleSkill`) stalls across consecutive ticks, bypass Tier 1/2 short-circuiting so
        // Tier 3 full-frame OCR can catch semi-transparent modals (`通信失败`, `无法使用宝具`,
        // `行动力不足`) that leave corner graphic anchors uncovered.
        let force_modal_check = (self.last_screen == Some(Screen::BattleCommand)
            && self.streak >= 2)
            || (self.last_screen == Some(Screen::BattleSkill) && self.streak >= 3);

        // Tier 1: Local fast pure-graphic combat anchors (<3ms, zero OCR overhead on normal ticks).
        let mut tier1_screen = Screen::Unknown;
        let mut tier1_score: Option<f64> = None;
        if screen == Screen::Unknown && allowed.contains(&Screen::BattleSkill) {
            let atk = self.detect.hit(&frame, "attack");
            if atk.found() {
                tier1_screen = Screen::BattleSkill;
                tier1_score = Some(atk.score);
            }
        }
        if screen == Screen::Unknown
            && tier1_screen == Screen::Unknown
            && self.state == FlowState::InBattle(BattlePhase::AwaitingCommand)
            && allowed.contains(&Screen::BattleCommand)
            && fgo_detect::cardstrip::has_command_cards(&frame)
        {
            tier1_screen = Screen::BattleCommand;
        }
        if screen == Screen::Unknown && !force_modal_check && tier1_screen != Screen::Unknown {
            screen = tier1_screen;
            score = tier1_score;
        }

        // During `Battle:Anim`, Tier 1 `attack` probe already ran (<3ms). Throttle full-frame
        // Vision OCR + template fallback to every 4th animation tick so animation ticks stay <5ms
        // while still catching `Result` / `Dialog` / `Defeat` promptly.
        let in_battle_anim = matches!(self.state, FlowState::InBattle(BattlePhase::Animating));
        let run_heavy_probes = if screen == Screen::Unknown && in_battle_anim {
            self.anim_ocr_counter = self.anim_ocr_counter.wrapping_add(1);
            self.anim_ocr_counter % 4 == 1
        } else {
            self.anim_ocr_counter = 0;
            true
        };

        // Tier 2: Single targeted anchor ROI OCR (~20ms) before paying for full-frame OCR.
        // In `Battle:Cmd`, if the cyan back-pill pixel check missed (e.g. dimmed/particle occlusion)
        // while card structure is visible, verify the unique bottom-right `返回` anchor directly.
        if screen == Screen::Unknown
            && !in_battle_anim
            && !force_modal_check
            && self.state == FlowState::InBattle(BattlePhase::AwaitingCommand)
            && allowed.contains(&Screen::BattleCommand)
        {
            let diag = fgo_detect::cardstrip::diagnose_command_cards(&frame);
            if diag.has_strip || diag.dense_slots >= 3 {
                let br_boxes = ocr_roi_logical(&frame, 1050, 620, 1280, 720, 1);
                if has_command_back_button(&br_boxes) {
                    screen = Screen::BattleCommand;
                    ocr_reason = Some("anchor_cmd_back");
                }
            }
        }

        // Tier 2.5: State-scoped batched 720p ROI OCR (~40-70ms, 18-34% of 1080p pixels).
        // Covers the current FSM state's primary anchors and any centered blocking modals while
        // skipping irrelevant background HUD/artwork; misses fall through cleanly to Tier 3.
        if screen == Screen::Unknown && run_heavy_probes {
            if let Some(rois) = tier2_5_rois_for_state(self.state) {
                let scoped_boxes = ocr_rois_logical_batched(&frame, rois);
                if let Some(hit) = classify_ocr_with_frame(
                    &scoped_boxes,
                    allowed,
                    self.config.nav_mode,
                    self.state,
                    Some(&frame),
                ) {
                    ocr_boxes = scoped_boxes;
                    screen = hit.screen;
                    ocr_tap = hit.tap;
                    ocr_reason = Some(hit.reason);
                }
            }
        }

        // Tier 3: Full-frame 720p Vision OCR fallback for all text-bearing screens, modals, and
        // semantic `BattleCommand` fallback (hd_frame remains reserved for small-font HUD/Support OCR).
        if screen == Screen::Unknown && run_heavy_probes {
            ocr_boxes = ocr_image_logical(&frame);
            if let Some(hit) = classify_ocr_with_frame(
                &ocr_boxes,
                allowed,
                self.config.nav_mode,
                self.state,
                Some(&frame),
            ) {
                screen = hit.screen;
                ocr_tap = hit.tap;
                ocr_reason = Some(hit.reason);
            }
            // Data-driven main-story guard: if the spot drawer displays a known main quest name
            // from `data/quests/main/*.json` (e.g. `光带玉座`), never let OCR misses on tiny labels
            // downgrade `QuestDetail` to `EmptySpot` or `Unknown`.
            if self.config.nav_mode == QuestNavMode::MainStory
                && allowed.contains(&Screen::QuestDetail)
                && matches!(screen, Screen::Unknown | Screen::EmptySpot)
            {
                if let Some((tap, _)) = self
                    .story_progress
                    .match_known_main_quest_in_drawer(&ocr_boxes)
                {
                    screen = Screen::QuestDetail;
                    ocr_tap = Some(tap);
                    ocr_reason = Some("ocr_quest_detail_main_db");
                }
            }
        }

        // Tier 3b: Graphic/icon fallback (BattleCommand from Init, StoryMap, Home, QuestDetail,
        // non-macOS fallback, and restoring healthy Tier 1 screens after modal penetration passes).
        if screen == Screen::Unknown && run_heavy_probes {
            if tier1_screen != Screen::Unknown
                && !(tier1_screen == Screen::BattleCommand && has_top_left_menu_button(&ocr_boxes))
            {
                screen = tier1_screen;
                score = tier1_score;
            } else {
                let (tmpl_screen, hits) = self.detect.inspect_allowed(&frame, allowed);
                // Semantic menu guard replaces fragile top-left RGB heuristics: never classify
                // a frame with top-left menu `返回`/`关闭` OCR as `BattleCommand`, and from `Init`
                // require the command-phase bottom-right `返回`/`BACK` anchor.
                let reject_cmd = tmpl_screen == Screen::BattleCommand
                    && (has_top_left_menu_button(&ocr_boxes)
                        || (self.state == FlowState::Init && !has_command_back_button(&ocr_boxes)));
                if !reject_cmd {
                    screen = tmpl_screen;
                    score = hits
                        .values()
                        .filter(|h| h.found())
                        .map(|h| h.score)
                        .min_by(|a, b| a.total_cmp(b));
                }
            }
        }

        // Layer 4: Liveness-aware cutscene / movie detection (replaces rigid fixed-frame stops).
        if screen == Screen::Unknown && !in_battle_anim {
            if is_loading_or_battle_transition(&ocr_boxes) {
                self.liveness.reset();
                self.last_liveness = None;
            } else {
                let rep = self.liveness.observe(&frame, &ocr_boxes);
                let promote_movie = rep.is_movie && allowed.contains(&Screen::Movie);
                self.last_liveness = Some(rep);
                if promote_movie {
                    screen = Screen::Movie;
                }
            }
        }

        self.record_screen(screen);
        // Stop screens evaluated before actions.
        let mut stop = if screen == Screen::Movie {
            self.loading_streak = 0;
            self.unknown_streak = self.liveness.static_streak();
            let stop_limit = self.state.unknown_stop_limit(self.config.unknown_limit);
            if self.liveness.should_stop(stop_limit) {
                Some("unknown_limit".to_string())
            } else {
                None
            }
        } else if screen == Screen::Loading {
            self.liveness.reset();
            self.last_liveness = None;
            self.unknown_streak = 0;
            self.loading_streak += 1;
            if self.state != FlowState::Init
                && self.streak.max(self.loading_streak) >= self.state.unknown_resync_threshold()
            {
                self.state = FlowState::Init;
            }
            if self.loading_streak >= LOADING_STOP_LIMIT {
                Some("unknown_limit".to_string())
            } else {
                None
            }
        } else if screen == Screen::Unknown {
            if in_battle_anim || is_loading_or_battle_transition(&ocr_boxes) {
                self.advance_unknown_counters(&ocr_boxes)
            } else {
                self.loading_streak = 0;
                self.unknown_streak = self.liveness.static_streak();
                if self.state != FlowState::Init
                    && self.unknown_streak >= self.state.unknown_resync_threshold()
                {
                    self.state = FlowState::Init;
                }
                let stop_limit = self.state.unknown_stop_limit(self.config.unknown_limit);
                if self.liveness.should_stop(stop_limit) {
                    Some("unknown_limit".to_string())
                } else {
                    None
                }
            }
        } else {
            self.liveness.reset();
            self.last_liveness = None;
            self.unknown_streak = 0;
            self.loading_streak = 0;
            self.state = self.state.on_screen(screen);
            match screen {
                Screen::ApEmpty if self.config.apple_policy == ApplePolicy::Stop => {
                    Some("ap_empty".to_string())
                }
                Screen::Defeat => Some("defeat".to_string()),
                _ => None,
            }
        };

        let mut act_name = "wait".to_string();
        let mut tap_pos = None;
        let mut detail = String::new();

        // Fade-in debounce: on the very first BattleSkill frame of a turn, if the `attack` probe
        // score is elevated (> 0.03, e.g. 0.0485 during fade-in), wait 1 tick for skill icons to
        // finish brightening before opening the turn and planning skills.
        let battle_fadein_wait = screen == Screen::BattleSkill
            && !self.turn_opened
            && score.is_some_and(|s| s > 0.03)
            && !self.fadein_debounced;
        if battle_fadein_wait {
            self.fadein_debounced = true;
            act_name = "wait".to_string();
            detail = format!("battle_fadein_wait score={:.4}", score.unwrap_or(0.0));
        } else {
            if screen != Screen::BattleSkill || self.turn_opened {
                self.fadein_debounced = false;
            }
            if stop.is_none() {
                self.active_hd_frame = hd_frame;
                match self.apply(screen, &frame, &ocr_boxes, ocr_tap, ocr_reason, device) {
                    Ok((name, pos, act_stop, act_detail)) => {
                        act_name = name;
                        tap_pos = pos;
                        detail = act_detail;
                        if act_stop.is_some() {
                            stop = act_stop;
                        }
                    }
                    Err(err) => {
                        return (
                            self.handle_device_error(device, &err.to_string(), t0),
                            Some(frame),
                        );
                    }
                }
            }
        }

        if screen == Screen::Unknown
            && detail.is_empty()
            && needs_unknown_diagnostic(in_battle_anim, self.streak, stop.is_some())
        {
            let tmpl_diag = self.detect.diagnose_unknown(&frame);
            let ocr_diag = summarize_ocr_boxes(&ocr_boxes, 8);
            let anchor_diag = format!(
                "anchors(tl_menu={} br_back={})",
                has_top_left_menu_button(&ocr_boxes),
                has_command_back_button(&ocr_boxes),
            );
            detail = if ocr_diag.is_empty() {
                format!("{tmpl_diag} | {anchor_diag}")
            } else {
                format!("{ocr_diag} | {tmpl_diag} | {anchor_diag}")
            };
        }

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        info!(
            tick = self.n,
            screen = screen.as_str(),
            streak = self.streak,
            act = %act_name,
            turn = self.battle_turn,
            elapsed_ms = format!("{elapsed_ms:.0}"),
            stop = ?stop,
            detail = %detail,
            "tick"
        );
        let battle_hud = if matches!(screen, Screen::BattleSkill | Screen::BattleCommand) {
            let skip_hud_ocr = matches!(
                act_name.as_str(),
                "skill_confirm"
                    | "skill_cancel"
                    | "skill_select_ally"
                    | "dispatch_skill"
                    | "dispatch_master_skill"
            ) || (screen == Screen::BattleCommand && act_name == "wait");
            if skip_hud_ocr {
                if let Some(mut cached) = self.last_battle_hud.clone() {
                    cached.skill_cooldowns = self.skill_cd;
                    for s in 0..3 {
                        for j in 0..3 {
                            if self.skill_cd[s][j] > 0 {
                                cached.skills_ready[s][j] = false;
                            }
                        }
                    }
                    Some(cached)
                } else {
                    None
                }
            } else {
                let mut hud = self.detect.battle_hud_snapshot(&frame);
                if screen == Screen::BattleCommand {
                    if let Some(slots) = self.command_owners {
                        hud.card_groups = slots;
                    }
                }
                let include_bottom = screen == Screen::BattleSkill;
                let snap_hud = self.cached_battle_numeric_hud(&frame, include_bottom);
                let upcoming = self.upcoming_max_hp(1);
                let upcoming_w = self.upcoming_waves_intel(1);
                let rt = self.frontline_runtime_stats();
                let mut vision = FrameBattleVision::new(
                    &self.detect,
                    &frame,
                    &self.ocr_rois,
                    self.field_servants,
                    rt,
                    self.skill_cd,
                    upcoming,
                    upcoming_w,
                )
                .with_fallback_np(self.last_known_np)
                .with_numeric_ocr_mode(self.config.numeric_ocr_mode)
                .with_numeric_hud(snap_hud);
                if screen == Screen::BattleCommand {
                    vision = vision
                        .with_command_screen(self.pre_attack_hougu_ready, self.turn_sealed_np)
                        .with_np_seal_scanned(true);
                }
                hud.stage = vision.get_stage();
                hud.stage_total = vision.get_stage_total();
                hud.enemy_hp = [
                    vision.get_enemy_hp(0),
                    vision.get_enemy_hp(1),
                    vision.get_enemy_hp(2),
                ];
                hud.servant_np = [
                    vision.get_field_servant_np(0),
                    vision.get_field_servant_np(1),
                    vision.get_field_servant_np(2),
                ];
                hud.hougu_ready = vision.is_hougu_ready();
                hud.field_servants = self.field_servants;
                hud.skill_cooldowns = self.skill_cd;
                for s in 0..3 {
                    for j in 0..3 {
                        if self.skill_cd[s][j] > 0 {
                            hud.skills_ready[s][j] = false;
                        }
                    }
                }
                self.last_battle_hud = Some(hud.clone());
                Some(hud)
            }
        } else {
            None
        };
        let plan_summary = if matches!(screen, Screen::BattleSkill | Screen::BattleCommand) {
            self.policy.plan_summary()
        } else {
            None
        };
        (
            TickResult {
                n: self.n,
                state: self.state.label().to_string(),
                screen,
                streak: self.streak,
                act: act_name,
                tap: tap_pos,
                score,
                elapsed_ms,
                stop,
                battle_turn: self.battle_turn,
                quests_completed: self.quests_completed,
                battle_hud,
                plan_summary,
                story_progress: self.story_progress.summary_label(),
                detail,
                auto_filled_support: self.pending_auto_filled_support.take(),
            },
            Some(frame),
        )
    }

    pub(super) fn advance_unknown_counters(&mut self, ocr_boxes: &[OcrBox]) -> Option<String> {
        // `Battle:Anim` already carries a dedicated `>= 200`-tick headroom; never let
        // persistent battle-HUD keywords (e.g. `充能`) reset `unknown_streak` there.
        if !matches!(self.state, FlowState::InBattle(BattlePhase::Animating))
            && is_loading_or_battle_transition(ocr_boxes)
        {
            self.loading_streak += 1;
            self.unknown_streak = 0;
            if self.state != FlowState::Init
                && self.streak.max(self.unknown_streak + self.loading_streak)
                    >= self.state.unknown_resync_threshold()
            {
                self.state = FlowState::Init;
            }
            if self.loading_streak >= LOADING_STOP_LIMIT {
                return Some("unknown_limit".to_string());
            }
            return None;
        }
        self.unknown_streak += 1;
        if self.state != FlowState::Init
            && self.streak.max(self.unknown_streak + self.loading_streak)
                >= self.state.unknown_resync_threshold()
        {
            self.state = FlowState::Init;
        }
        let stop_limit = self.state.unknown_stop_limit(self.config.unknown_limit);
        if self.unknown_streak >= stop_limit {
            Some("unknown_limit".to_string())
        } else {
            None
        }
    }

    fn handle_device_error(
        &mut self,
        device: &mut dyn DeviceIo,
        msg: &str,
        t0: Instant,
    ) -> TickResult {
        self.n += 1;
        self.device_errors += 1;
        warn!(
            count = self.device_errors,
            limit = self.config.device_error_limit,
            error = msg,
            "device error"
        );
        let (act, stop) = if self.device_errors >= self.config.device_error_limit {
            ("device_error".to_string(), Some("device_error".to_string()))
        } else {
            let _ = device.reconnect();
            ("device_recover".to_string(), None)
        };
        TickResult {
            n: self.n,
            state: self.state.label().to_string(),
            screen: Screen::Unknown,
            streak: self.streak,
            act,
            tap: None,
            score: None,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            stop,
            battle_turn: self.battle_turn,
            quests_completed: self.quests_completed,
            battle_hud: None,
            plan_summary: None,
            story_progress: self.story_progress.summary_label(),
            detail: format!("err={msg}"),
            auto_filled_support: None,
        }
    }

    pub(super) fn remember(&mut self, screen: Screen) {
        if screen != Screen::Home {
            self.home_cool = 0;
            self.home_scrolls = 0;
            self.home_scroll.reset();
            self.home_scroll_settling = false;
        }
        if screen != Screen::ChaldeaGate {
            self.chaldea_cool = 0;
            self.chaldea_scrolls = 0;
            self.chaldea_scroll.reset();
            self.chaldea_scroll_settling = false;
        }
        if screen != Screen::EmptySpot {
            self.empty_spot_cool = 0;
            self.empty_spot_settle.reset();
        }
        if screen != Screen::BattleCommand {
            self.cmd_settle.reset();
        }
        if screen != Screen::Result {
            self.result_next_cool = 0;
        }
        if screen != Screen::FriendRequest {
            self.friend_cool = 0;
        }
        if screen != Screen::Dialog {
            self.last_dialog_sig = None;
            self.dialog_same_sig_streak = 0;
            self.dialog_prev_frame = None;
        }
        if screen != Screen::StoryMap {
            self.map_cool = 0;
            self.map_tap_attempts = 0;
        }
        if !matches!(screen, Screen::QuestDetail | Screen::EmptySpot) {
            self.quest_cool = 0;
            self.farm_list_scrolls = 0;
            self.grand_duel_scroll.reset();
            self.grand_duel_saw_locked = false;
            self.last_quest_detail_reason = None;
        }
        if screen != Screen::Formation {
            self.form_cool = 0;
            self.formation_mc_checked = false;
            self.formation_tactic_attempts = 0;
        }
        if matches!(
            screen,
            Screen::Home
                | Screen::ChaldeaGate
                | Screen::StoryMap
                | Screen::QuestDetail
                | Screen::Support
                | Screen::Result
        ) {
            self.formation_scans = 0;
        }
        if matches!(
            screen,
            Screen::Support
                | Screen::Formation
                | Screen::Story
                | Screen::BattleSkill
                | Screen::BattleCommand
                | Screen::Result
        ) || (screen == Screen::EmptySpot && self.quest_cool == 0)
        {
            self.quest_tap_attempts = 0;
        }
        if matches!(
            screen,
            Screen::StoryMap
                | Screen::QuestDetail
                | Screen::EmptySpot
                | Screen::BattleSkill
                | Screen::BattleCommand
        ) {
            self.chapter_advanced_this_clear = false;
        }
        if matches!(
            screen,
            Screen::QuestDetail
                | Screen::Support
                | Screen::Formation
                | Screen::Story
                | Screen::BattleSkill
                | Screen::BattleCommand
                | Screen::Result
        ) {
            self.map_recenter_attempts = 0;
            self.map_pan_steps = 0;
            self.last_progress_spot = None;
            self.last_map_node_name = None;
            self.empty_progress_spots.clear();
        }
        if screen == Screen::Home {
            self.last_progress_spot = None;
            if self.map_recenter_attempts == 0 {
                self.last_map_node_name = None;
                self.map_pan_steps = 0;
            }
            self.empty_progress_spots.clear();
        }
        if screen != Screen::Support && matches!(self.guest_pick, support_choice::GuestPick::Seen(_)) {
            self.guest_pick = support_choice::GuestPick::Idle;
        }
        if !matches!(
            screen,
            Screen::Support | Screen::Dialog | Screen::Banner | Screen::Unknown
        ) {
            self.support_scrolls = 0;
            self.support_refreshes = 0;
            self.support_class_attempts = 0;
            self.support_stagnant_scrolls = 0;
            self.guest_pick = support_choice::GuestPick::Idle;
            self.support_best_seen_score = 0;
            self.last_support_frame = None;
        }

        // Transient overlays and black animation frames inside a fight preserve policy state.
        if matches!(
            screen,
            Screen::Dialog
                | Screen::Banner
                | Screen::FriendRequest
                | Screen::Network
                | Screen::Movie
                | Screen::Loading
                | Screen::Unknown
        ) {
            return;
        }
        if matches!(screen, Screen::Result | Screen::Home | Screen::ChaldeaGate) {
            if screen == Screen::Result {
                if let Some(path) = &self.quest_intel_path {
                    let _ = self.quest_intel.save(path);
                }
                if let Some(path) = &self.calibration_path {
                    let _ = self.calibration.save(path);
                }
            }
            self.policy.reset();
            self.battle_turn = 0;
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.skills_cast_this_turn = false;
            self.post_skill_hud_wait_ticks = 0;
            self.turn_eval_report = None;
            self.last_known_np = [UNKNOWN; 3];
            if screen != Screen::Result {
                self.last_turn_pred_raw_dmg = 0;
                self.last_turn_pred_eff_dmg = 0;
                self.last_turn_ocr_total_dmg = None;
                self.last_turn_np_refund_est = None;
                self.last_turn_facecard_servants.clear();
                self.pending_dmg_report = None;
            }
            self.zero_dmg_turns = 0;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.pending_order_change = None;
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.skill_cd = [[0; 3]; 3];
            self.skill_ready_patches = Default::default();
            self.master_skill_cd = [0; 3];
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts = 0;
            self.last_battle_hud = None;
            self.turn_opened = false;
            self.seen_setup = false;
            self.field_servants = [0; 3];
            self.picked_support_id = None;
            self.backline_servants.clear();
            self.backline_skill_cd.clear();
            self.backline_np.clear();
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.pre_seal_cmd_cards.clear();
            self.peeking_cards = false;
            self.peek_attempted_this_turn = false;
            self.peeked_hand = None;
            self.card_owners = Default::default();
            self.command_owners = None;
            self.support_field_slot = None;
            self.turn_card_lock_slot = None;
            self.delayed_card_lock = None;
            return;
        }
        let in_fight = matches!(
            screen,
            Screen::BattleSkill | Screen::BattleCommand | Screen::BattleAnim | Screen::Defeat
        );
        if !in_fight {
            self.policy.reset();
            self.battle_turn = 0;
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.skills_cast_this_turn = false;
            self.post_skill_hud_wait_ticks = 0;
            self.turn_eval_report = None;
            self.last_known_np = [UNKNOWN; 3];
            self.last_turn_pred_raw_dmg = 0;
            self.last_turn_pred_eff_dmg = 0;
            self.last_turn_ocr_total_dmg = None;
            self.last_turn_np_refund_est = None;
            self.last_turn_facecard_servants.clear();
            self.pending_dmg_report = None;
            self.zero_dmg_turns = 0;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.pending_order_change = None;
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.skill_cd = [[0; 3]; 3];
            self.skill_ready_patches = Default::default();
            self.master_skill_cd = [0; 3];
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts = 0;
            self.last_battle_hud = None;
            self.turn_opened = false;
            self.field_servants = [0; 3];
            if !matches!(screen, Screen::Formation | Screen::Support) {
                self.picked_support_id = None;
                self.backline_servants.clear();
                self.backline_skill_cd.clear();
                self.backline_np.clear();
            }
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.pre_seal_cmd_cards.clear();
            self.peeking_cards = false;
            self.peek_attempted_this_turn = false;
            self.peeked_hand = None;
            self.card_owners = Default::default();
            self.command_owners = None;
            self.support_field_slot = None;
            self.turn_card_lock_slot = None;
            self.delayed_card_lock = None;
        } else if screen == Screen::BattleCommand && !self.peeking_cards {
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.post_skill_hud_wait_ticks = 0;
            self.turn_eval_report = None;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.skill_resolution_pending = false;
            self.skill_was_confirmed = false;
            self.modal_confirm_attempts = 0;
            self.ally_modal_attempts = 0;
            self.turn_opened = false;
            self.peek_attempted_this_turn = false;
        }
    }

    pub(super) fn apply(
        &mut self,
        screen: Screen,
        frame: &RgbImage,
        ocr_boxes: &[OcrBox],
        ocr_tap: Option<(i32, i32)>,
        ocr_reason: Option<&'static str>,
        device: &mut dyn DeviceIo,
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError> {
        if self.invalid_script {
            return Ok(("invalid_script".into(), None, Some("invalid_script".into()), String::new()));
        }
        let challenge = screen == Screen::Dialog && duel_challenge(ocr_boxes);
        if matches!(screen, Screen::Support | Screen::Formation | Screen::BattleSkill)
            || challenge || (screen == Screen::QuestDetail && self.streak >= 2)
        {
            self.ap_recovery.confirm_transition();
        }
        // Searching for an apple and waiting for its result can both look like
        // ApEmpty. Screen streaks also restart on overlays, so use the refill's own budget.
        if matches!(screen, Screen::Dialog | Screen::ApEmpty | Screen::QuestDetail) {
            if let Some((waited, limit)) = self.ap_recovery.observe_pending_modal() {
                return Ok((
                    "wait".into(),
                    None,
                    (waited > limit).then(|| "ap_unverified".into()),
                    format!("ap_pending waited={waited}/{limit} screen={screen:?}"),
                ));
            }
        }
        if screen == Screen::Unknown && self.ap_recovery.awaiting_result() {
            // Let the existing liveness guard handle black frames without blind taps.
            return Ok(("wait".into(), None, None, "ap_pending unknown".into()));
        }
        self.active_battle_hud_ocr = None;
        if matches!(
            screen,
            Screen::QuestDetail | Screen::Support | Screen::Formation
        ) {
            self.seen_setup = true;
        }
        if matches!(
            screen,
            Screen::BattleSkill | Screen::BattleCommand | Screen::Formation | Screen::Support
        ) {
            self.quest_counted_this_clear = false;
        }
        if matches!(screen, Screen::BattleSkill | Screen::BattleCommand)
            && !self.policy.allows_mid_fight()
            && !self.seen_setup
        {
            return Ok((
                "farm_not_at_start".into(),
                None,
                Some("farm_not_at_start".into()),
                String::new(),
            ));
        }

        // Capture `picked_support_id` before `remember(Screen::Result)` clears it.
        let cleared_support_id = if screen == Screen::Result {
            self.picked_support_id
        } else {
            None
        };
        self.remember(screen);

        if screen == Screen::QuestDetail && self.streak == 1 {
            // Reuse full-frame `ocr_boxes` scoped strictly to the top quest-card title band
            // instead of running a redundant misaligned `ocr_roi` over the background map.
            let title: String = ocr_boxes
                .iter()
                .filter(|b| {
                    let cx = 0.5 * (b.x0 + b.x1);
                    let cy = 0.5 * (b.y0 + b.y1);
                    (540.0..=1040.0).contains(&cx) && (120.0..=210.0).contains(&cy)
                })
                .map(|b| b.text.trim())
                .filter(|s| {
                    !s.is_empty()
                        && !matches!(
                            *s,
                            "上次执行"
                                | "无战斗"
                                | "主线关卡"
                                | "主线"
                                | "Main Quest"
                                | "消耗"
                                | "任务进行度"
                        )
                })
                .collect::<Vec<_>>()
                .join(" ");
            if !title.is_empty() {
                self.current_quest = title;
            }
        }

        if screen == Screen::BattleSkill && !self.turn_opened {
            if self.config.max_turns > 0 && self.battle_turn >= self.config.max_turns {
                warn!(
                    max_turns = self.config.max_turns,
                    "battle turn limit reached"
                );
                return Ok((
                    "turn_limit".into(),
                    None,
                    Some("turn_limit".into()),
                    String::new(),
                ));
            }
            // Advance cooldown counters by 1 turn whenever a subsequent turn begins.
            if self.battle_turn > 0 {
                self.tick_skill_cooldowns();
            }
            self.battle_turn += 1;
            self.refresh_field_servants(frame);
            // Sync per-account frontline & owned servant profiles (restore cached Formation stats
            // on mid-battle restarts that skipped `FORMATION`, or bind confirmed servant IDs).
            {
                let acct = self.story_progress.active_account().to_string();
                let mut roster_dirty = false;
                if self.formation_scans == 0 && self.battle_turn == 1 {
                    if self.roster.restore_last_frontline(
                        &acct,
                        self.field_servants,
                        &mut self.frontline_stats,
                    ) {
                        info!(
                            servants = ?self.field_servants,
                            front = %format!(
                                "[{}, {}, {}]",
                                self.frontline_stats[0].compact_label(),
                                self.frontline_stats[1].compact_label(),
                                self.frontline_stats[2].compact_label(),
                            ),
                            "restored_last_frontline"
                        );
                    }
                    if self.backline_servants.is_empty() {
                        if let Some(back_ids) = self.roster.restore_last_backline(
                            &acct,
                            self.field_servants,
                            &mut self.backline_stats,
                        ) {
                            for i in 0..3 {
                                let s = &self.backline_stats[i];
                                let sid = back_ids[i];
                                let occupied = sid > 0
                                    || s.level.is_some()
                                    || s.atk.is_some()
                                    || s.hp.is_some()
                                    || s.is_support;
                                let start_np = if occupied {
                                    s.ce_name
                                        .as_deref()
                                        .and_then(|name| fgo_battle::ce_passive_by_name(name, s.ce_mlb))
                                        .map_or(0, |e| e.start_np)
                                } else {
                                    0
                                };
                                self.backline_servants.push(sid);
                                self.backline_skill_cd.push([0; 3]);
                                self.backline_np.push(start_np);
                            }
                            info!(
                                back_ids = ?self.backline_servants,
                                back = %format!(
                                    "[{}, {}, {}]",
                                    self.backline_stats[0].compact_label(),
                                    self.backline_stats[1].compact_label(),
                                    self.backline_stats[2].compact_label(),
                                ),
                                "restored_last_backline"
                            );
                        }
                    }
                } else if self.formation_scans > 0 && self.battle_turn == 1 {
                    if self.roster.record_last_frontline(
                        &acct,
                        &self.frontline_stats,
                        self.picked_support_id,
                        self.field_servants,
                    ) {
                        roster_dirty = true;
                    }
                    let back_ids: [i32; 3] = std::array::from_fn(|i| {
                        self.backline_servants.get(i).copied().unwrap_or(0)
                    });
                    if self.roster.record_last_backline(
                        &acct,
                        &self.backline_stats,
                        back_ids,
                        self.picked_support_id,
                        self.field_servants,
                    ) {
                        roster_dirty = true;
                    }
                }
                for i in 0..3 {
                    let sid = self.field_servants[i];
                    if sid <= 0 || self.frontline_stats[i].is_support {
                        continue;
                    }
                    // Avoid mistaking an unknown friend support in slot 3 when starting mid-battle.
                    if self.formation_scans == 0 && i == 2 {
                        continue;
                    }
                    self.roster
                        .apply_servant_for(&acct, sid, &mut self.frontline_stats[i]);
                    if self.formation_scans > 0
                        && self
                            .roster
                            .record_servant_for(&acct, sid, &self.frontline_stats[i])
                    {
                        roster_dirty = true;
                    }
                }
                if roster_dirty {
                    if let Some(path) = &self.roster_path {
                        let _ = self.roster.save(path);
                    }
                }
            }
            self.turn_card_lock_slot = self.delayed_card_lock.take()
                .filter(|&(pos, sid)| self.field_servants[pos] == sid)
                .map(|(pos, _)| pos);
            self.sync_skill_states_from_frame(frame);

            let mut turn_hud = self.cached_battle_numeric_hud(frame, true);
            let (stage, stage_total) = turn_hud.stage_pair_or_default();
            let mut enemy_hp = turn_hud.enemy_hp_or_unknown();
            let is_fresh_wave = self.battle_turn == 1 || stage != self.last_turn_stage;
            if is_fresh_wave && !crate::quest_intel::is_cacheable_quest_key(&self.current_quest) {
                if let Some(matched_name) = self
                    .quest_intel
                    .identify_static_quest_by_wave(stage, stage_total, enemy_hp)
                {
                    info!(
                        stage,
                        stage_total,
                        quest = %matched_name,
                        "static_quest_identified"
                    );
                    self.current_quest = matched_name;
                }
            }
            let intel_key = self.active_quest_intel_key();
            if is_fresh_wave {
                if let Some(repaired) = self
                    .quest_intel
                    .repair_wave_start_hp(&intel_key, stage, stage_total, enemy_hp)
                {
                    info!(
                        stage,
                        quest = %intel_key,
                        raw_hp = ?enemy_hp,
                        repaired_hp = ?repaired,
                        "hp_ocr_repaired"
                    );
                    enemy_hp = repaired;
                    for i in 0..3 {
                        if repaired[i] > 0 {
                            turn_hud.enemy_hp[i] = Some(repaired[i]);
                        }
                    }
                    self.active_battle_hud_ocr = Some(turn_hud);
                }
            }
            let rt = self.frontline_runtime_stats();
            let active_mc = self.active_mystic_code();
            let (upcoming, upcoming_w) =
                self.upcoming_intel_validated(stage, stage_total, enemy_hp);
            let upcoming_rich =
                self.upcoming_wave_enemies_validated(stage, stage_total, enemy_hp);
            let enemy_class = self.active_enemy_class();
            let vision = FrameBattleVision::new(
                &self.detect,
                frame,
                &self.ocr_rois,
                self.field_servants,
                rt,
                self.skill_cd,
                upcoming,
                upcoming_w,
            )
            .with_upcoming_wave_enemies(upcoming_rich)
            .with_fallback_np(self.last_known_np)
            .with_mystic_code(active_mc, self.master_skill_cd)
            .with_calibration(&self.calibration)
            .with_quest_intel(&self.quest_intel, intel_key.clone())
            .with_battle_turn(self.battle_turn)
            .with_enemy_class(enemy_class)
            .with_numeric_ocr_mode(self.config.numeric_ocr_mode)
            .with_numeric_hud(turn_hud);
            let observed_np = [
                vision.get_field_servant_np(0),
                vision.get_field_servant_np(1),
                vision.get_field_servant_np(2),
            ];
            self.policy.begin_turn(&vision, self.battle_turn);
            drop(vision);

            self.quest_intel
                .record_wave(&intel_key, stage, stage_total, enemy_hp);
            // Compare previous turn's predicted damage against observed HP delta / `总伤害` OCR,
            // and update online Adaptive MPC calibration before skill planning runs.
            if self.last_turn_pred_raw_dmg > 0 {
                let same_wave = stage == self.last_turn_stage;
                let before_sum: i32 = self.last_turn_enemy_hp.iter().filter(|&&h| h > 0).sum();
                let after_sum: i32 = enemy_hp.iter().filter(|&&h| h > 0).sum();
                let actual_eff = if same_wave {
                    (before_sum - after_sum).max(0)
                } else {
                    0
                };
                let pred_eff = self.last_turn_pred_eff_dmg;
                let mut report = format_damage_check(
                    self.last_turn_pred_raw_dmg,
                    pred_eff,
                    self.last_turn_enemy_hp,
                    Some((stage, enemy_hp)),
                    self.last_turn_stage,
                    self.last_turn_ocr_total_dmg,
                );
                self.update_calibration_from_last_turn(Some((stage, enemy_hp)), Some(observed_np));
                let cal_str = self.calibration.compact_summary(self.field_servants);
                if !cal_str.is_empty() {
                    report.push(' ');
                    report.push_str(&cal_str);
                }
                info!(turn = self.battle_turn.saturating_sub(1), report = %report, "dmg_check");
                let ocr_total = self.last_turn_ocr_total_dmg;
                self.pending_dmg_report = Some(report);
                self.last_turn_pred_raw_dmg = 0;
                self.last_turn_pred_eff_dmg = 0;
                self.last_turn_ocr_total_dmg = None;

                // In multi-reinforcement waves (e.g. "敌方单位 还剩4名"), wiping 3 enemies
                // immediately spawns 3 fresh full-HP enemies in the same wave, making
                // `before_sum - after_sum <= 0`. Treat a turn as dealing real damage whenever
                // animation OCR saw `总伤害` OR any enemy slot's HP shifted noticeably (replacements).
                let dealt_ocr_dmg = ocr_total.is_some_and(|d| d >= 500);
                let any_slot_hp_shifted = (0..3).any(|i| {
                    self.last_turn_enemy_hp[i] > 0
                        && enemy_hp[i] > 0
                        && (self.last_turn_enemy_hp[i] - enemy_hp[i]).abs() >= 1_000
                });
                if !same_wave || actual_eff > 0 || dealt_ocr_dmg || any_slot_hp_shifted {
                    self.zero_dmg_turns = 0;
                } else if before_sum > 0 && pred_eff >= 15_000 {
                    self.zero_dmg_turns += 1;
                    if self.zero_dmg_turns >= 2 {
                        let identified: Vec<i32> = self
                            .field_servants
                            .iter()
                            .copied()
                            .filter(|&id| id > 0)
                            .collect();
                        let all_good = !identified.is_empty()
                            && identified.iter().all(|&id| {
                                find_exact_profile(id)
                                    .is_some_and(|p| p.alignment == ALIGNMENT_GOOD)
                            });
                        if all_good {
                            let mut dirty = self.quest_intel.record_avoid_good(&intel_key);
                            dirty |= self.quest_intel.record_avoid_good(&self.current_quest);
                            if dirty {
                                if let Some(path) = &self.quest_intel_path {
                                    let _ = self.quest_intel.save(path);
                                }
                            }
                        }
                        warn!(
                            turns = self.zero_dmg_turns,
                            all_good,
                            servants = ?self.field_servants,
                            "consecutive zero damage detected; pausing for gimmick/alignment counter"
                        );
                        return Ok((
                            "zero_damage_gimmick".into(),
                            None,
                            Some("zero_damage_gimmick".into()),
                            format!(
                                "zero_dmg_turns={} avoid_good={all_good} servants={:?}",
                                self.zero_dmg_turns, self.field_servants
                            ),
                        ));
                    }
                }
            }
            if let Some(reason) = self.policy.take_stop() {
                return Ok((reason.clone(), None, Some(reason), String::new()));
            }
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.pre_seal_cmd_cards.clear();
            self.post_skill_hud_wait_ticks = 0;
            self.turn_opened = true;
        }

        if self.config.dry_run {
            return Ok((
                format!("dry_{}", screen.as_str().to_lowercase()),
                None,
                None,
                ocr_reason.unwrap_or_default().to_string(),
            ));
        }

        match screen {
            Screen::ApEmpty => {
                if self.config.refill_limit.is_some_and(|n| self.apples_used() >= n)
                    || (self.config.nav_mode == QuestNavMode::FreeFarm && self.config.farm_max_runs > 0
                        && self.quests_completed >= self.config.farm_max_runs)
                {
                    return Ok(("ap_limit".into(), None, Some("ap_limit".into()), String::new()));
                }
                match self
                    .ap_recovery
                    .step_with_frame(frame, ocr_boxes, self.config.dry_run, device)
                {
                    OperationRoundResult::Success {
                        status,
                        tap,
                        detail,
                    } => Ok((status.into(), tap, None, detail)),
                    OperationRoundResult::Retry { tap, detail, .. } => {
                        Ok(("ap_recovery".into(), tap, None, detail))
                    }
                    OperationRoundResult::Wait { detail, .. } => {
                        Ok(("wait".into(), None, None, detail))
                    }
                    OperationRoundResult::Fail { reason } => {
                        let stop = if reason.starts_with("ap_unverified field=") {
                            "ap_unverified"
                        } else {
                            &reason
                        };
                        Ok(("ap_empty".into(), None, Some(stop.into()), reason))
                    }
                }
            }
            Screen::Network => {
                let pos = ocr_tap.unwrap_or((832, 560));
                device.tap(pos.0, pos.1)?;
                Ok((
                    "network_retry".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("network").into(),
                ))
            }
            Screen::Dialog => {
                if challenge && matches!(self.config.nav_mode, QuestNavMode::GrandDuel | QuestNavMode::FreeFarm) {
                    let expected = if self.config.nav_mode == QuestNavMode::FreeFarm {
                        duel_stage(&self.config.farm_quest_keyword).or(self.confirmed_duel_stage)
                    } else { self.requested_duel_stage };
                    let header = |boxes: &[OcrBox]| boxes.iter()
                        .filter(|b| (85.0..=155.0).contains(&b.cy()) && b.x0 >= 240.0 && b.x1 <= 1060.0)
                        .map(|b| b.text.as_str()).collect::<String>();
                    let mut title = header(ocr_boxes);
                    if duel_stage(&title).is_none() {
                        let src = self.active_hd_frame.as_ref().unwrap_or(frame);
                        title = header(&ocr_roi_logical(src, 270, 77, 1020, 161, 2));
                    }
                    let stage = duel_stage(&title);
                    if stage.is_none() || (expected.is_some() && expected != stage) {
                        return Ok(("duel_mismatch".into(), None, Some("duel_mismatch".into()),
                            format!("expected={expected:?} observed={title}")));
                    }
                    self.confirmed_duel_stage = stage;
                    self.quest_cool = TAP_COOLDOWN;
                }
                if matches!(self.state, FlowState::PostBattle(_))
                    && matches!(
                        ocr_reason,
                        Some(
                            "ocr_dialog_repeat"
                                | "ocr_dialog_reward"
                                | "ocr_dialog_daily_mission"
                                | "ocr_dialog_upgrade_reward"
                        )
                    )
                {
                    self.state = FlowState::PostBattle(PostBattlePhase::RepeatOrExit);
                }
                if ocr_reason == Some("ocr_dialog_box_full") {
                    let preview = summarize_ocr_boxes(ocr_boxes, 4);
                    return Ok((
                        "box_full".into(),
                        None,
                        Some("box_full".into()),
                        format!("ocr_dialog_box_full {preview}"),
                    ));
                }
                if ocr_reason == Some("ocr_dialog_repeat")
                    && (self.config.nav_mode == QuestNavMode::FreeFarm
                        || (self.config.repeat_quest
                            && self.config.nav_mode == QuestNavMode::MainStory))
                {
                    if self.config.nav_mode == QuestNavMode::FreeFarm
                        && self.config.farm_max_runs > 0
                        && self.quests_completed >= self.config.farm_max_runs
                    {
                        let close_tap = ocr_boxes
                            .iter()
                            .find(|b| {
                                let cx = 0.5 * (b.x0 + b.x1);
                                let cy = b.cy();
                                cx >= 180.0
                                    && cx <= 640.0
                                    && cy >= 420.0
                                    && cy <= 660.0
                                    && matches!(b.text.trim(), "关闭" | "否" | "取消")
                            })
                            .map(|b| {
                                (
                                    (0.5 * (b.x0 + b.x1)).round() as i32,
                                    (0.5 * (b.y0 + b.y1)).round() as i32,
                                )
                            })
                            .unwrap_or((428, 560));
                        if !self.config.dry_run {
                            device.tap(close_tap.0, close_tap.1)?;
                        }
                        return Ok((
                            "farm_runs_completed".into(),
                            Some(close_tap),
                            Some("farm_runs_completed".into()),
                            format!(
                                "runs={}/{}",
                                self.quests_completed, self.config.farm_max_runs
                            ),
                        ));
                    }
                    let repeat_tap = ocr_boxes
                        .iter()
                        .find(|b| {
                            let cx = 0.5 * (b.x0 + b.x1);
                            let cy = b.cy();
                            cx >= 640.0
                                && cx <= 1100.0
                                && cy >= 420.0
                                && cy <= 660.0
                                && (b.text.contains("连续出击")
                                    || matches!(b.text.trim(), "是" | "确认" | "决定"))
                        })
                        .map(|b| {
                            (
                                (0.5 * (b.x0 + b.x1)).round() as i32,
                                (0.5 * (b.y0 + b.y1)).round() as i32,
                            )
                        })
                        .unwrap_or((852, 560));
                    if !self.config.dry_run {
                        device.tap(repeat_tap.0, repeat_tap.1)?;
                    }
                    let detail = if self.config.nav_mode == QuestNavMode::FreeFarm {
                        format!(
                            "free_farm_repeat runs={}/{}",
                            self.quests_completed, self.config.farm_max_runs
                        )
                    } else {
                        "ocr_dialog_repeat_continue".into()
                    };
                    return Ok(("repeat_quest".into(), Some(repeat_tap), None, detail));
                }
                if ocr_reason == Some("ocr_dialog_reward")
                    && self.config.nav_mode == QuestNavMode::MainStory
                    && self.streak == 1
                    && self.active_quest_is_main
                    && !self.phase_advanced_this_quest
                {
                    self.story_progress.advance_phase();
                    self.phase_advanced_this_quest = true;
                    self.active_quest_is_main = false;
                }
                if let Some(pos) = ocr_tap.or_else(|| self.detect.find_confirm(frame)) {
                    let sig = (ocr_reason.unwrap_or("confirm"), Some(pos));
                    let visual_unchanged = self.dialog_prev_frame.as_ref().is_some_and(|prev| {
                        roi_mean_abs_diff(prev, frame, [180, 100, 1100, 660]) < 3.0
                    });
                    if self.last_dialog_sig == Some(sig) && visual_unchanged {
                        self.dialog_same_sig_streak = self.dialog_same_sig_streak.saturating_add(1);
                    } else {
                        self.dialog_same_sig_streak = 1;
                    }
                    self.last_dialog_sig = Some(sig);
                    self.dialog_prev_frame = Some(frame.clone());

                    if self.dialog_same_sig_streak >= DIALOG_STUCK_LIMIT {
                        return Ok((
                            "dialog_stuck".into(),
                            None,
                            Some("dialog_stuck".into()),
                            format!(
                                "reason={} tap={pos:?} streak={} {}",
                                sig.0,
                                self.dialog_same_sig_streak,
                                summarize_ocr_boxes(ocr_boxes, 6)
                            ),
                        ));
                    }
                    if self.dialog_same_sig_streak == DIALOG_FRIEND_FALLBACK_AT
                        && ocr_boxes
                            .iter()
                            .any(|b| b.text.contains("好友申请") || b.text.contains("申请好友"))
                    {
                        if let Some(fb_pos) = ocr_boxes
                            .iter()
                            .find(|b| {
                                let cx = 0.5 * (b.x0 + b.x1);
                                let cy = b.cy();
                                cx >= 140.0
                                    && cx <= 620.0
                                    && cy >= 480.0
                                    && cy <= 690.0
                                    && (b.text.contains("结束") || b.text.contains("不申请"))
                            })
                            .map(|b| {
                                (
                                    (0.5 * (b.x0 + b.x1)).round() as i32,
                                    (0.5 * (b.y0 + b.y1)).round() as i32,
                                )
                            })
                        {
                            device.tap(fb_pos.0, fb_pos.1)?;
                            return Ok((
                                "dialog_fallback_decline_friend".into(),
                                Some(fb_pos),
                                None,
                                format!("from={} streak={}", sig.0, self.dialog_same_sig_streak),
                            ));
                        }
                    }
                    device.tap(pos.0, pos.1)?;
                    if ocr_reason == Some("ocr_dialog_np_unusable") {
                        if self.last_turn_np_slots.is_empty() {
                            self.turn_sealed_np = [true; 3];
                        } else {
                            for &slot in &self.last_turn_np_slots {
                                if slot < 3 {
                                    self.turn_sealed_np[slot] = true;
                                }
                            }
                        }
                        self.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
                        return Ok((
                            "dismiss_np_unusable".into(),
                            Some(pos),
                            None,
                            format!(
                                "sealed={:?} pre_cards={:?}",
                                self.turn_sealed_np, self.pre_seal_cmd_cards
                            ),
                        ));
                    }
                    if ocr_reason == Some("ocr_dialog_close_btn")
                        && matches!(self.state, FlowState::SelectingSupport)
                    {
                        self.state = FlowState::Init;
                    }
                    let reason = ocr_reason.unwrap_or_default();
                    let detail = if reason == "ocr_dialog_close_btn" {
                        let preview = summarize_ocr_boxes(ocr_boxes, 3);
                        if preview.is_empty() {
                            reason.to_string()
                        } else {
                            format!("{reason} {preview}")
                        }
                    } else {
                        reason.to_string()
                    };
                    Ok(("confirm".into(), Some(pos), None, detail))
                } else {
                    Ok(("confirm_miss".into(), None, None, String::new()))
                }
            }
            Screen::Banner => {
                let pos = ocr_tap.unwrap_or((1245, 34));
                device.tap(pos.0, pos.1)?;
                Ok((
                    "close_banner".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("ocr_banner").into(),
                ))
            }
            Screen::FriendRequest => {
                const FRIEND_REQUEST_STUCK_LIMIT: u32 = 20;
                if self.streak >= FRIEND_REQUEST_STUCK_LIMIT {
                    return Ok((
                        "friend_request_stuck".into(),
                        None,
                        Some("friend_request_stuck".into()),
                        summarize_ocr_boxes(ocr_boxes, 8),
                    ));
                }
                if self.friend_cool > 0 {
                    self.friend_cool -= 1;
                    return Ok(("wait".into(), None, None, "friend_request_cooldown".into()));
                }
                // If declining repeatedly fails to dismiss the screen (streak >= 6), alternate
                // probing the centered notice `关闭` button (640, 560) to escape translucent
                // foreground modals (e.g. friend-list full) that OCR bleed-through can obscure.
                if self.streak >= 6 && self.streak % 2 == 0 {
                    let close_pos = (640, 560);
                    self.friend_cool = 2;
                    device.tap(close_pos.0, close_pos.1)?;
                    return Ok((
                        "friend_request_probe_close".into(),
                        Some(close_pos),
                        None,
                        format!("streak={}", self.streak),
                    ));
                }
                let pos = ocr_tap.unwrap_or((330, 610));
                self.friend_cool = 2;
                device.tap(pos.0, pos.1)?;
                Ok((
                    "decline_friend".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("ocr_friend_request").into(),
                ))
            }
            Screen::EmptySpot => {
                // Guard against cancelling a just-tapped `QuestDetail` card: right after `decide`
                // taps a quest card (`quest_cool > 0`), the right card slides out before `Support`
                // / `Dialog` / `Story` fades in while top-left `关闭` is still visible for 1–2 ticks.
                if self.quest_cool > 0 {
                    self.quest_cool -= 1;
                    let preview = summarize_ocr_boxes(ocr_boxes, 8);
                    let detail = if preview.is_empty() {
                        format!("post_quest_tap_wait cool={}", self.quest_cool)
                    } else {
                        format!("post_quest_tap_wait cool={} {preview}", self.quest_cool)
                    };
                    return Ok(("wait".into(), None, None, detail));
                }
                self.phase_advanced_this_quest = false;
                self.active_quest_is_main = false;
                let is_chaldea_list_done = self.config.nav_mode == QuestNavMode::ChaldeaGate
                    && matches!(
                        ocr_reason,
                        Some("ocr_interlude_list_done" | "ocr_rankup_list_done")
                    );
                if is_chaldea_list_done && self.empty_spot_cool == 0 {
                    let sig = if ocr_reason == Some("ocr_interlude_list_done") {
                        1u64
                    } else {
                        2u64
                    };
                    if let SettleStatus::Waiting { mad, wait_ticks } =
                        self.empty_spot_settle.observe(frame, sig)
                    {
                        return Ok((
                            "wait".into(),
                            None,
                            None,
                            format!("empty_spot_settle_wait(t={wait_ticks} mad={mad:.1})"),
                        ));
                    }
                }
                if self.empty_spot_cool > 0 {
                    self.empty_spot_cool -= 1;
                    return Ok(("wait".into(), None, None, "empty_spot_cooldown".into()));
                }
                if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                    if ocr_reason == Some("ocr_interlude_list_done") {
                        self.chaldea_interlude_done = true;
                    } else if ocr_reason == Some("ocr_rankup_list_done") {
                        self.chaldea_rankup_done = true;
                    }
                }
                let blacklisted = if self.config.nav_mode == QuestNavMode::MainStory {
                    if let Some(spot) = self.last_progress_spot.take() {
                        if self.last_map_node_name.as_deref() == Some(spot.as_str()) {
                            self.last_map_node_name = None;
                        }
                        self.empty_progress_spots.insert(spot.clone());
                        Some(spot)
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.empty_spot_cool = 2;
                let pos = ocr_tap.unwrap_or((95, 42));
                device.tap(pos.0, pos.1)?;
                let reason = ocr_reason.unwrap_or("ocr_empty_spot_close");
                let preview = summarize_ocr_boxes(ocr_boxes, 6);
                let mut detail = match blacklisted {
                    Some(spot) => format!("{reason} blacklisted={spot}"),
                    None => reason.into(),
                };
                if !preview.is_empty() {
                    detail.push(' ');
                    detail.push_str(&preview);
                }
                Ok(("close_empty_spot".into(), Some(pos), None, detail))
            }
            Screen::Loading => Ok((
                "loading_wait".into(),
                None,
                None,
                format!(
                    "{} streak={}/{}",
                    ocr_reason.unwrap_or("ocr_loading"),
                    self.loading_streak,
                    LOADING_STOP_LIMIT
                ),
            )),
            Screen::Movie => {
                let (has_sub, step_mad, win_mad, static_s, total_s) = self
                    .last_liveness
                    .as_ref()
                    .map(|r| {
                        (
                            r.has_bottom_subtitle,
                            r.step_mad,
                            r.window_mad,
                            r.static_streak,
                            r.total_streak,
                        )
                    })
                    .unwrap_or((false, 0.0, 0.0, 0, self.streak));
                let diag = format!(
                    "cutscene sub={has_sub} mad={step_mad:.1}/{win_mad:.1} static={static_s} active={total_s}/{MAX_ACTIVE_CUTSCENE_TICKS}"
                );
                // For subtitle-less pure video PVs, periodically tap center once to reveal any
                // hidden top-right `跳过`/`SKIP` button; for live-subtitled cutscenes, wait calmly.
                if !has_sub && self.streak >= 8 && (self.streak - 8) % 12 == 0 {
                    let pos = (640, 360);
                    device.tap(pos.0, pos.1)?;
                    Ok(("movie_probe_skip".into(), Some(pos), None, diag))
                } else {
                    Ok(("movie_wait".into(), None, None, diag))
                }
            }
            Screen::Story => {
                let is_choice = ocr_reason == Some("ocr_story_choice");
                let pos = if is_choice {
                    ocr_tap.unwrap_or((640, 216))
                } else if self.streak >= STORY_SWITCH_AFTER {
                    if self.streak % 2 == 0 {
                        (640, 360)
                    } else {
                        STORY_NUDGE
                    }
                } else {
                    ocr_tap
                        .or_else(|| self.detect.find_skip(frame))
                        .unwrap_or((1200, 42))
                };
                device.tap(pos.0, pos.1)?;
                let name = if is_choice || self.streak >= STORY_SWITCH_AFTER {
                    "story_choice"
                } else {
                    "skip"
                };
                Ok((
                    name.into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or_default().into(),
                ))
            }
            Screen::Unknown => {
                if matches!(self.state, FlowState::InBattle(BattlePhase::Animating)) {
                    if let Some(tot) = parse_total_damage_from_ocr(ocr_boxes) {
                        let prev = self.last_turn_ocr_total_dmg.unwrap_or(0);
                        self.last_turn_ocr_total_dmg = Some(prev.max(tot));
                    }
                    if self.last_turn_np_slots.len() == 1 {
                        let slot = self.last_turn_np_slots[0];
                        let sid = self.field_servants.get(slot).copied().unwrap_or(0);
                        let is_owned = sid > 0
                            && !self.frontline_stats[slot].is_support
                            && (self.formation_scans > 0 || slot < 2);
                        if is_owned {
                            if let Some(np_lv) = ocr_boxes
                                .iter()
                                .find_map(|b| parse_np_banner_level(&b.text))
                            {
                                let acct = self.story_progress.active_account().to_string();
                                self.frontline_stats[slot].np_level = Some(np_lv);
                                if self.roster.record_np_level_for(&acct, sid, np_lv) {
                                    if let Some(path) = &self.roster_path {
                                        let _ = self.roster.save(path);
                                    }
                                }
                            }
                        }
                    }
                    let has_status_modal = ocr_boxes.iter().any(|b| {
                        b.text.contains("状态数值")
                            || b.text.contains("状态变化")
                            || b.text.contains("宝具详细")
                    });
                    if has_status_modal {
                        let pos = if (self.streak / 4) % 2 == 0 {
                            (1090, 80)
                        } else {
                            (40, 360)
                        };
                        device.tap(pos.0, pos.1)?;
                        return Ok((
                            "close_status_modal".into(),
                            Some(pos),
                            None,
                            format!("modal=状态详情 tap={pos:?}"),
                        ));
                    }
                    // Escape hatch: if the game is still sitting on `BattleCommand` >= 8 ticks
                    // after `select_card` (e.g. a sealed NP popup was dismissed by tap #2 or a
                    // tap was dropped), bounce back to `AwaitingCommand` to finish selecting cards.
                    if self.streak >= 8
                        && !ocr_boxes.is_empty()
                        && has_command_back_button(ocr_boxes)
                        && fgo_detect::cardstrip::has_command_cards(frame)
                    {
                        for &slot in &self.last_turn_np_slots {
                            if slot < 3 {
                                self.turn_sealed_np[slot] = true;
                            }
                        }
                        let sealed = self::battle_exec::detect_sealed_np_slots(ocr_boxes);
                        for i in 0..3 {
                            if sealed[i] {
                                self.turn_sealed_np[i] = true;
                            }
                        }
                        for ch in self::battle_exec::detect_selected_cmd_cards(ocr_boxes) {
                            if !self.pre_seal_cmd_cards.contains(&ch) {
                                self.pre_seal_cmd_cards.push(ch);
                            }
                        }
                        self.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
                        return Ok((
                            "recover_battle_command".into(),
                            None,
                            None,
                            format!(
                                "sealed={:?} selected={:?}",
                                self.turn_sealed_np, self.pre_seal_cmd_cards
                            ),
                        ));
                    }
                    return Ok(("wait".into(), None, None, String::new()));
                }
                // Closed-loop retry for `peek_cards_back`: if the `(1150, 658)` Back tap was
                // swallowed during the command-card flyout animation, `SkillPlanning` lands on
                // `UNKNOWN` while the 5 command cards remain on screen. Re-tap `◀返回` until
                // `BattleSkill` returns.
                if matches!(self.state, FlowState::InBattle(BattlePhase::SkillPlanning))
                    && self.streak >= 2
                    && self.streak % 2 == 0
                    && fgo_detect::cardstrip::has_command_cards(frame)
                    && (has_command_back_button(ocr_boxes) || self.peeked_hand.is_some())
                {
                    let pos = (1150, 658);
                    device.tap(pos.0, pos.1)?;
                    return Ok((
                        "peek_cards_back_retry".into(),
                        Some(pos),
                        None,
                        format!("streak={} still_on_battle_command", self.streak),
                    ));
                }
                if self.battle_turn > 0
                    && (self.streak <= 3 || self.streak == 6 || self.streak == 10)
                {
                    if let Some(action) = self.try_resolve_skill_modal(frame, device)? {
                        return Ok(action);
                    }
                }
                if self.streak < UNKNOWN_CLOSE_AFTER
                    || (self.streak - UNKNOWN_CLOSE_AFTER) % UNKNOWN_CLOSE_COOLDOWN != 0
                {
                    return Ok(("wait".into(), None, None, String::new()));
                }
                if let Some(pos) = self.detect.find_close(frame, Some(UNKNOWN_CLOSE_THRESHOLD)) {
                    device.tap(pos.0, pos.1)?;
                    Ok(("unknown_close".into(), Some(pos), None, String::new()))
                } else if let Some(pos) = find_servant_detail_close_tap(ocr_boxes) {
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "unknown_close".into(),
                        Some(pos),
                        None,
                        "servant_detail_close".into(),
                    ))
                } else if !is_loading_or_battle_transition(ocr_boxes) {
                    if let Some(pos) = self.detect.find_banner_close(frame) {
                        device.tap(pos.0, pos.1)?;
                        Ok((
                            "unknown_close".into(),
                            Some(pos),
                            None,
                            "banner_close_x".into(),
                        ))
                    } else {
                        Ok(("unknown_close_miss".into(), None, None, String::new()))
                    }
                } else {
                    Ok(("unknown_close_miss".into(), None, None, String::new()))
                }
            }
            Screen::Home => {
                // Fade-in debounce: wait 1 tick when first landing on HOME so chapter list
                // animations settle before tapping (prevents swallowed streak=1 taps).
                if self.streak == 1 {
                    return Ok(("wait".into(), None, None, "home_fadein_wait".into()));
                }

                // Short-circuit cooldown / scroll settle BEFORE running any extra ROI OCR!
                if self.home_cool > 0 {
                    self.home_cool -= 1;
                    let was_settling = self.home_scroll_settling;
                    if self.home_cool == 0 {
                        self.home_scroll_settling = false;
                    }
                    let detail = if was_settling {
                        "home_scroll_settle".into()
                    } else {
                        String::new()
                    };
                    return Ok(("wait".into(), None, None, detail));
                }
                self.home_scroll_settling = false;

                // Guard: close bottom menu drawer if accidentally opened.
                if let Some(pos) = find_home_menu_close_in_ocr(ocr_boxes) {
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    return Ok((
                        "close_home_menu".into(),
                        Some(pos),
                        None,
                        "ocr_home_menu_close".into(),
                    ));
                }

                // Chaldea Gate mode: navigate straight to `迦勒底之门` without touching `story_progress`.
                if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                    let mut gate_pos = find_chaldea_gate_in_home_ocr(ocr_boxes);
                    let mut roi_boxes: Vec<OcrBox> = Vec::new();
                    if gate_pos.is_none() {
                        let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                        roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                        gate_pos = find_chaldea_gate_in_home_ocr(&roi_boxes);
                        if gate_pos.is_none() {
                            let roi_2x = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                            gate_pos = find_chaldea_gate_in_home_ocr(&roi_2x);
                            if roi_boxes.is_empty() {
                                roi_boxes = roi_2x;
                            }
                        }
                    }
                    if let Some(pos) = gate_pos {
                        self.home_scroll.reset();
                        self.home_cool = TAP_COOLDOWN;
                        device.tap(pos.0, pos.1)?;
                        return Ok((
                            "open_chaldea_gate".into(),
                            Some(pos),
                            None,
                            "ocr_chaldea_gate".into(),
                        ));
                    } else if self.streak < 2 {
                        return Ok(("wait".into(), None, None, String::new()));
                    } else if self.streak < HOME_STUCK_AFTER {
                        let ref_boxes = if !roi_boxes.is_empty() {
                            &roi_boxes
                        } else {
                            ocr_boxes
                        };
                        let dir_hint = home_scroll_prefers_up_for_chaldea_gate(ref_boxes)
                            .map(|up| if up { ScrollDir::Up } else { ScrollDir::Down });
                        match self.home_scroll.next_action(
                            frame,
                            ref_boxes,
                            dir_hint,
                            ScrollDir::Up,
                        ) {
                            ScrollDecision::Swipe {
                                dir,
                                from,
                                to,
                                duration_ms,
                                step,
                                max_steps,
                                flipped_at_edge,
                            } => {
                                device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                                self.home_scrolls = step;
                                self.home_cool = 1;
                                self.home_scroll_settling = true;
                                let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                                return Ok((
                                    "home_scroll".into(),
                                    None,
                                    None,
                                    format!(
                                        "chaldea_gate dir={} scroll={step}/{max_steps}{edge_tag}",
                                        dir.as_str()
                                    ),
                                ));
                            }
                            ScrollDecision::Exhausted { .. } => {
                                let preview = summarize_ocr_boxes(ref_boxes, 12);
                                return Ok((
                                    "home_stuck".into(),
                                    None,
                                    Some("home_stuck".into()),
                                    preview,
                                ));
                            }
                        }
                    } else {
                        let preview = summarize_ocr_boxes(ocr_boxes, 12);
                        return Ok((
                            "home_stuck".into(),
                            None,
                            Some("home_stuck".into()),
                            preview,
                        ));
                    }
                }

                // Lookup target in right-side chapter list: full-frame OCR first, then focused
                // chapter-list ROI OCR (1x, then 2x upscale for stylized yellow `下一个` badges).
                let mut chapter_next = find_chapter_next_in_ocr(ocr_boxes);
                let mut chapter_named = self
                    .story_progress
                    .find_target_chapter_in_home_ocr(ocr_boxes);
                let mut roi_boxes: Vec<OcrBox> = Vec::new();
                if chapter_next.is_none() && chapter_named.is_none() {
                    let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                    roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                    chapter_next = find_chapter_next_in_ocr(&roi_boxes);
                    chapter_named = self
                        .story_progress
                        .find_target_chapter_in_home_ocr(&roi_boxes);
                    if chapter_next.is_none() && chapter_named.is_none() {
                        let roi_2x = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                        chapter_next = find_chapter_next_in_ocr(&roi_2x);
                        chapter_named =
                            self.story_progress.find_target_chapter_in_home_ocr(&roi_2x);
                        if roi_boxes.is_empty() {
                            roi_boxes = roi_2x;
                        }
                    }
                }

                if let Some((x, y)) = chapter_next {
                    self.home_scroll.reset();
                    self.home_cool = TAP_COOLDOWN;
                    let tx = (x + CHAPTER_TAP_DX).min(1180);
                    let ty = (y + CHAPTER_TAP_DY).min(LOGIC_HEIGHT as i32 - 1);
                    device.tap(tx, ty)?;
                    Ok((
                        "open_chapter".into(),
                        Some((tx, ty)),
                        None,
                        format!("ocr_chapter_next=({x},{y})"),
                    ))
                } else if let Some((pos, label)) = chapter_named {
                    self.home_scroll.reset();
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "open_chapter".into(),
                        Some(pos),
                        None,
                        format!("ocr_chapter_name={label}"),
                    ))
                } else if let Some((x, y)) = self
                    .detect
                    .find_chapter_next(frame)
                    .or_else(|| self.detect.find_chapter_next_tip(frame))
                {
                    self.home_scroll.reset();
                    self.home_cool = TAP_COOLDOWN;
                    let ty = (y + CHAPTER_TAP_DY).min(LOGIC_HEIGHT as i32 - 1);
                    device.tap(x, ty)?;
                    Ok((
                        "open_chapter".into(),
                        Some((x, ty)),
                        None,
                        format!("tmpl_chapter_next=({x},{y})"),
                    ))
                } else if self.streak < 2 {
                    Ok(("wait".into(), None, None, String::new()))
                } else if self.home_scrolls == 0 && find_latest_record_in_ocr(ocr_boxes).is_some() {
                    let pos = find_latest_record_in_ocr(ocr_boxes).unwrap();
                    self.home_scrolls += 1;
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "home_latest_record".into(),
                        Some(pos),
                        None,
                        "ocr_latest_record".into(),
                    ))
                } else if self.streak < HOME_STUCK_AFTER {
                    let ref_boxes = if !roi_boxes.is_empty() {
                        &roi_boxes
                    } else {
                        ocr_boxes
                    };
                    let dir_hint = self
                        .story_progress
                        .home_scroll_prefers_up(ref_boxes)
                        .map(|up| if up { ScrollDir::Up } else { ScrollDir::Down });
                    match self
                        .home_scroll
                        .next_action(frame, ref_boxes, dir_hint, ScrollDir::Down)
                    {
                        ScrollDecision::Swipe {
                            dir,
                            from,
                            to,
                            duration_ms,
                            step,
                            max_steps,
                            flipped_at_edge,
                        } => {
                            device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                            self.home_scrolls = step;
                            self.home_cool = 1;
                            self.home_scroll_settling = true;
                            let hint_tag = match dir_hint {
                                Some(ScrollDir::Up) => " hint=up",
                                Some(ScrollDir::Down) => " hint=down",
                                None => "",
                            };
                            let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                            Ok((
                                "home_scroll".into(),
                                None,
                                None,
                                format!(
                                    "dir={} scroll={step}/{max_steps}{hint_tag}{edge_tag}",
                                    dir.as_str()
                                ),
                            ))
                        }
                        ScrollDecision::Exhausted { .. } => {
                            let right_boxes: Vec<OcrBox> = if !roi_boxes.is_empty() {
                                roi_boxes
                            } else {
                                ocr_boxes
                                    .iter()
                                    .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0)
                                    .cloned()
                                    .collect()
                            };
                            let preview = if right_boxes.is_empty() {
                                summarize_ocr_boxes(ocr_boxes, 12)
                            } else {
                                summarize_ocr_boxes(&right_boxes, 16)
                            };
                            Ok((
                                "home_stuck".into(),
                                None,
                                Some("home_stuck".into()),
                                preview,
                            ))
                        }
                    }
                } else {
                    let right_boxes: Vec<OcrBox> = if !roi_boxes.is_empty() {
                        roi_boxes
                    } else {
                        ocr_boxes
                            .iter()
                            .filter(|b| 0.5 * (b.x0 + b.x1) >= 460.0)
                            .cloned()
                            .collect()
                    };
                    let preview = if right_boxes.is_empty() {
                        summarize_ocr_boxes(ocr_boxes, 12)
                    } else {
                        summarize_ocr_boxes(&right_boxes, 16)
                    };
                    Ok((
                        "home_stuck".into(),
                        None,
                        Some("home_stuck".into()),
                        preview,
                    ))
                }
            }
            Screen::ChaldeaGate => {
                if self.streak == 1 {
                    return Ok(("wait".into(), None, None, "chaldea_gate_fadein_wait".into()));
                }
                let want_rankup = if self.config.chaldea_gate_scope.includes_rank_up()
                    && !self.chaldea_rankup_done
                {
                    Some(true)
                } else if self.config.chaldea_gate_scope.includes_interlude()
                    && !self.chaldea_interlude_done
                {
                    Some(false)
                } else {
                    None
                };
                let Some(want_rankup) = want_rankup else {
                    return Ok((
                        "chaldea_gate_done".into(),
                        None,
                        Some("chaldea_gate_done".into()),
                        format!(
                            "scope={} cleared_quests={}",
                            self.config.chaldea_gate_scope.label(),
                            self.quests_completed
                        ),
                    ));
                };
                // Short-circuit cooldown / post-swipe settle BEFORE paying for extra 1x/2x ROI OCR!
                if self.chaldea_cool > 0 {
                    self.chaldea_cool -= 1;
                    let was_settling = self.chaldea_scroll_settling;
                    if self.chaldea_cool == 0 {
                        self.chaldea_scroll_settling = false;
                    }
                    let detail = if was_settling {
                        "chaldea_scroll_settle".into()
                    } else {
                        String::new()
                    };
                    return Ok(("wait".into(), None, None, detail));
                }
                self.chaldea_scroll_settling = false;

                let target_label = if want_rankup {
                    "强化任务"
                } else {
                    "幕间物语"
                };
                let mut banner_pos = find_chaldea_category_banner(ocr_boxes, want_rankup);
                let mut roi_boxes: Vec<OcrBox> = Vec::new();
                if banner_pos.is_none() {
                    let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                    roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                    banner_pos = find_chaldea_category_banner(&roi_boxes, want_rankup);
                    if banner_pos.is_none() {
                        let roi_2x = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                        banner_pos = find_chaldea_category_banner(&roi_2x, want_rankup);
                        if roi_boxes.is_empty() {
                            roi_boxes = roi_2x;
                        }
                    }
                }
                if let Some(pos) = banner_pos {
                    self.chaldea_scroll.reset();
                    self.chaldea_scrolls = 0;
                    self.chaldea_cool = TAP_COOLDOWN;
                    self.empty_spot_settle.seed_transition(frame);
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "open_chaldea_category".into(),
                        Some(pos),
                        None,
                        format!("target={target_label}"),
                    ))
                } else {
                    let ref_boxes = if !roi_boxes.is_empty() {
                        &roi_boxes
                    } else {
                        ocr_boxes
                    };
                    let dir_hint = chaldea_gate_scroll_prefers_up(ref_boxes, want_rankup)
                        .map(|up| if up { ScrollDir::Up } else { ScrollDir::Down });
                    match self.chaldea_scroll.next_action(
                        frame,
                        ref_boxes,
                        dir_hint,
                        ScrollDir::Down,
                    ) {
                        ScrollDecision::Swipe {
                            dir,
                            from,
                            to,
                            duration_ms,
                            step,
                            max_steps,
                            flipped_at_edge,
                        } => {
                            device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                            self.chaldea_scrolls = step;
                            self.chaldea_cool = 1;
                            self.chaldea_scroll_settling = true;
                            let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                            Ok((
                                "chaldea_scroll".into(),
                                None,
                                None,
                                format!(
                                    "target={target_label} dir={} scroll={step}/{max_steps}{edge_tag}",
                                    dir.as_str()
                                ),
                            ))
                        }
                        ScrollDecision::Exhausted { .. } => {
                            if want_rankup {
                                self.chaldea_rankup_done = true;
                            } else {
                                self.chaldea_interlude_done = true;
                            }
                            self.chaldea_scroll.reset();
                            self.chaldea_scrolls = 0;
                            Ok((
                                "skip_missing_chaldea_category".into(),
                                None,
                                None,
                                format!("missing={target_label}"),
                            ))
                        }
                    }
                }
            }
            Screen::StoryMap => {
                self.phase_advanced_this_quest = false;
                if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                    if self.streak == 1 {
                        return Ok(("wait".into(), None, None, "map_fadein_wait".into()));
                    }
                    if self.map_cool > 0 {
                        self.map_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.map_cool = TAP_COOLDOWN;
                    if let Some(pos) = find_goto_interlude_button(ocr_boxes) {
                        device.tap(pos.0, pos.1)?;
                        return Ok((
                            "chaldea_map_goto_interlude".into(),
                            Some(pos),
                            None,
                            "goto=前往幕间物语".into(),
                        ));
                    }
                    let pos = ocr_tap
                        .or_else(|| find_map_exit_in_ocr(ocr_boxes))
                        .unwrap_or(MAP_EXIT_FALLBACK);
                    device.tap(pos.0, pos.1)?;
                    return Ok((
                        "chaldea_map_exit".into(),
                        Some(pos),
                        None,
                        format!("exit={pos:?}"),
                    ));
                }
                self.story_progress.sync_from_map_ocr(ocr_boxes);
                if self.streak == 1 {
                    return Ok(("wait".into(), None, None, "map_fadein_wait".into()));
                }

                let solomon_map = is_solomon_raid_map(ocr_boxes);
                let solomon_min_x: u32 = if solomon_map { 235 } else { 0 };
                let mut upscaled_map_boxes: Vec<OcrBox> = Vec::new();
                let mut anchor = find_next_arrow_in_ocr_filtered(ocr_boxes, solomon_map)
                    .or_else(|| self.detect.find_next_node_min_x(frame, solomon_min_x))
                    .or_else(|| {
                        if self.streak >= 3 {
                            self.detect.find_next_node_tip_min_x(frame, solomon_min_x)
                        } else {
                            None
                        }
                    });
                if anchor.is_none() && self.streak >= 2 {
                    let (fw, fh) = frame.dimensions();
                    let rx0 = (if solomon_map { 235u32 } else { 80u32 }).min(fw);
                    let rx1 = 1240u32.min(fw);
                    let ry0 = 70u32.min(fh);
                    let ry1 = 540u32.min(fh);
                    if rx1 > rx0 + 16 && ry1 > ry0 + 16 {
                        upscaled_map_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                        anchor = find_next_arrow_in_ocr_filtered(&upscaled_map_boxes, solomon_map);
                    }
                }

                if let Some((ax, ay)) = anchor {
                    if self.map_cool > 0 {
                        self.map_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.map_cool = TAP_COOLDOWN;
                    let (fw, fh) = frame.dimensions();
                    let rx0 = (ax - 110).max(0) as u32;
                    let rx1 = ((ax + 110) as u32).min(fw);
                    let ry0 = (ay + 55).max(0) as u32;
                    let ry1 = ((ay + 355) as u32).min(fh);
                    let local_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);

                    let (tap_pos, detail) = if let Some((mut pos, node_name)) =
                        pick_map_node_from_boxes((ax, ay), &local_boxes)
                    {
                        let retry_delta = match self.map_tap_attempts % 3 {
                            1 => -15,
                            2 => 15,
                            _ => 0,
                        };
                        pos.1 = (pos.1 + retry_delta).clamp(ay + 70, LOGIC_HEIGHT as i32 - 1);
                        self.story_progress.sync_from_map_node_name(&node_name);
                        self.last_map_node_name = Some(node_name.clone());
                        self.last_progress_spot = Some(node_name.clone());
                        (pos, format!("arrow=({ax},{ay}) node={node_name}"))
                    } else {
                        let dy = MAP_FALLBACK_DYS
                            [(self.map_tap_attempts as usize) % MAP_FALLBACK_DYS.len()];
                        let ty = if ay >= 520 {
                            ay
                        } else {
                            (ay + dy).min(LOGIC_HEIGHT as i32 - 1)
                        };
                        ((ax, ty), format!("arrow=({ax},{ay}) fallback_dy={dy}"))
                    };
                    self.active_quest_is_main = true;
                    self.map_recenter_attempts = 0;
                    self.map_pan_steps = 0;
                    self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                    device.tap(tap_pos.0, tap_pos.1)?;
                    Ok(("tap_next".into(), Some(tap_pos), None, detail))
                } else if self.streak >= 3 {
                    let mut combined_boxes: Vec<OcrBox> =
                        Vec::with_capacity(ocr_boxes.len() + upscaled_map_boxes.len());
                    combined_boxes.extend_from_slice(ocr_boxes);
                    combined_boxes.extend_from_slice(&upscaled_map_boxes);

                    let allow_progress_spot = !(solomon_map && self.map_tap_attempts >= 2);
                    let tier3_spot = if allow_progress_spot {
                        self.story_progress
                            .find_target_spot_in_map_ocr(&combined_boxes)
                            .filter(|&(pos, ref name)| {
                                !self.empty_progress_spots.contains(name)
                                    && !(solomon_map && in_solomon_sidebar(pos.0, pos.1))
                            })
                    } else {
                        None
                    };
                    let remembered_spot = if allow_progress_spot && tier3_spot.is_none() {
                        self.last_map_node_name.as_deref().and_then(|remembered| {
                            if self.empty_progress_spots.contains(remembered) {
                                return None;
                            }
                            combined_boxes.iter().find_map(|b| {
                                let t = b.text.trim();
                                let cx = (0.5 * (b.x0 + b.x1)).round() as i32;
                                let cy = (0.5 * (b.y0 + b.y1)).round() as i32;
                                if (80..=670).contains(&cy)
                                    && !(cx < 400 && cy > 500)
                                    && !(solomon_map && in_solomon_sidebar(cx, cy))
                                    && (t == remembered
                                        || t.contains(remembered)
                                        || remembered.contains(t))
                                {
                                    Some((
                                        (cx, map_node_tap_y(cy, self.map_tap_attempts)),
                                        remembered.to_string(),
                                    ))
                                } else {
                                    None
                                }
                            })
                        })
                    } else {
                        None
                    };

                    if let Some((tap_pos, spot_name)) = tier3_spot.or(remembered_spot) {
                        if self.map_cool > 0 {
                            self.map_cool -= 1;
                            return Ok(("wait".into(), None, None, String::new()));
                        }
                        self.map_cool = TAP_COOLDOWN;
                        self.active_quest_is_main = true;
                        self.map_recenter_attempts = 0;
                        self.map_pan_steps = 0;
                        self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                        self.last_progress_spot = Some(spot_name.clone());
                        device.tap(tap_pos.0, tap_pos.1)?;
                        Ok((
                            "tap_progress_spot".into(),
                            Some(tap_pos),
                            None,
                            format!("progress_spot={spot_name}"),
                        ))
                    } else {
                        let solomon_any = solomon_map || is_solomon_raid_map(&combined_boxes);
                        let mut badges = find_map_quest_badges(frame);
                        if solomon_any {
                            badges.retain(|&(bx, by)| !in_solomon_sidebar(bx, by));
                        }
                        let mut badge_hit = pick_badged_spot_from_boxes(
                            &badges,
                            &combined_boxes,
                            &self.empty_progress_spots,
                            self.last_map_node_name.as_deref(),
                            self.map_tap_attempts,
                        );
                        // If full-frame OCR missed the plaque near an orange badge, run a tight 2x
                        // crop directly below-left of the primary badge before giving up.
                        if badge_hit.is_none() {
                            if let Some(&(bx, by)) = badges.first() {
                                let (fw, fh) = frame.dimensions();
                                let rx0 = (bx - 140).max(0) as u32;
                                let rx1 = ((bx + 40) as u32).min(fw);
                                let ry0 = (by - 10).max(0) as u32;
                                let ry1 = ((by + 125) as u32).min(fh);
                                if rx1 > rx0 + 16 && ry1 > ry0 + 16 {
                                    let tight_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 2);
                                    badge_hit = pick_badged_spot_from_boxes(
                                        &badges,
                                        &tight_boxes,
                                        &self.empty_progress_spots,
                                        self.last_map_node_name.as_deref(),
                                        self.map_tap_attempts,
                                    );
                                }
                            }
                        }
                        let direct_badge_tap = if badge_hit.is_none() && self.streak >= 5 {
                            badges.first().map(|&(bx, by)| {
                                (
                                    (
                                        (bx - 42).clamp(40, 1240),
                                        (by + 10).clamp(80, LOGIC_HEIGHT as i32 - 1),
                                    ),
                                    format!("badge({bx},{by})"),
                                )
                            })
                        } else {
                            None
                        };

                        if let Some((tap_pos, spot_name)) = badge_hit {
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, String::new()));
                            }
                            self.map_cool = TAP_COOLDOWN;
                            self.active_quest_is_main = true;
                            self.map_recenter_attempts = 0;
                            self.map_pan_steps = 0;
                            self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                            self.last_progress_spot = Some(spot_name.clone());
                            device.tap(tap_pos.0, tap_pos.1)?;
                            Ok((
                                "tap_badged_spot".into(),
                                Some(tap_pos),
                                None,
                                format!("badge_spot={spot_name}"),
                            ))
                        } else if let Some((tap_pos, badge_tag)) = direct_badge_tap {
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, String::new()));
                            }
                            self.map_cool = TAP_COOLDOWN;
                            self.active_quest_is_main = true;
                            self.map_recenter_attempts = 0;
                            self.map_pan_steps = 0;
                            self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                            device.tap(tap_pos.0, tap_pos.1)?;
                            Ok((
                                "tap_badged_spot".into(),
                                Some(tap_pos),
                                None,
                                format!("badge_fallback={badge_tag}"),
                            ))
                        } else if self.streak >= MAP_PAN_AFTER
                            && (self.map_pan_steps as usize) < MAP_PAN_SWIPES.len()
                        {
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, "map_pan_wait".into()));
                            }
                            let idx = self.map_pan_steps as usize;
                            let (dir, (x1, y1), (x2, y2)) = MAP_PAN_SWIPES[idx];
                            device.swipe(x1, y1, x2, y2, MAP_PAN_SWIPE_MS)?;
                            self.map_pan_steps += 1;
                            self.map_cool = MAP_PAN_COOLDOWN;
                            Ok((
                                "pan_map".into(),
                                None,
                                None,
                                format!(
                                    "dir={dir} step={}/{}",
                                    self.map_pan_steps,
                                    MAP_PAN_SWIPES.len()
                                ),
                            ))
                        } else if self.streak >= MAP_RECENTER_AFTER {
                            if self.map_recenter_attempts >= MAX_MAP_RECENTER_ATTEMPTS {
                                let preview = summarize_ocr_boxes(&combined_boxes, 8);
                                return Ok((
                                    "map_stuck".into(),
                                    None,
                                    Some("map_stuck".into()),
                                    format!(
                                        "recenter_attempts={} pan_steps={} {preview}",
                                        self.map_recenter_attempts, self.map_pan_steps
                                    ),
                                ));
                            }
                            if self.map_cool > 0 {
                                self.map_cool -= 1;
                                return Ok(("wait".into(), None, None, String::new()));
                            }
                            self.map_cool = TAP_COOLDOWN;
                            self.map_recenter_attempts += 1;
                            let pos = find_home_exit_in_ocr(ocr_boxes).unwrap_or(MAP_EXIT_FALLBACK);
                            device.tap(pos.0, pos.1)?;
                            Ok((
                                "recenter_map_home".into(),
                                Some(pos),
                                None,
                                format!(
                                    "exit=管理室 attempt={}/{} pan_steps={}",
                                    self.map_recenter_attempts,
                                    MAX_MAP_RECENTER_ATTEMPTS,
                                    self.map_pan_steps
                                ),
                            ))
                        } else {
                            Ok(("wait".into(), None, None, String::new()))
                        }
                    }
                } else {
                    Ok(("wait".into(), None, None, String::new()))
                }
            }
            Screen::QuestDetail => {
                self.phase_advanced_this_quest = false;
                if self.config.nav_mode == QuestNavMode::ChaldeaGate {
                    self.active_quest_is_main = false;
                    if self.last_quest_detail_reason != ocr_reason {
                        self.quest_tap_attempts = 0;
                        self.last_quest_detail_reason = ocr_reason;
                    }
                    const MAX_QUEST_ATTEMPTS: u32 = 4;
                    if self.quest_cool > 0 {
                        self.quest_cool -= 1;
                        return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                    }
                    if self.streak == 1 {
                        return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                    }
                    if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                        return Ok((
                            "quest_stuck".into(),
                            None,
                            Some("quest_stuck".into()),
                            format!(
                                "chaldea_reason={} attempts={}",
                                ocr_reason.unwrap_or("unknown"),
                                self.quest_tap_attempts
                            ),
                        ));
                    }
                    let tap = ocr_tap.map(|(x, y)| match self.quest_tap_attempts {
                        0 => (x.clamp(680, 1060), y.clamp(140, 540)),
                        1 => ((x - 80).clamp(640, 1060), y.clamp(140, 540)),
                        2 => ((x + 60).clamp(640, 1060), (y + 18).clamp(140, 545)),
                        _ => (x.clamp(640, 1060), (y - 18).clamp(140, 540)),
                    });
                    if let Some((x, ty)) = tap {
                        self.quest_tap_attempts += 1;
                        self.quest_cool = TAP_COOLDOWN;
                        device.tap(x, ty)?;
                        return Ok((
                            "decide".into(),
                            Some((x, ty)),
                            None,
                            format!(
                                "chaldea={} attempt={}/{}",
                                ocr_reason.unwrap_or("quest"),
                                self.quest_tap_attempts,
                                MAX_QUEST_ATTEMPTS
                            ),
                        ));
                    }
                    return Ok(("decide_miss".into(), None, None, String::new()));
                }
                if self.config.nav_mode == QuestNavMode::GrandDuel {
                    self.active_quest_is_main = false;
                    const MAX_QUEST_ATTEMPTS: u32 = 4;
                    if self.quest_cool > 0 {
                        self.quest_cool -= 1;
                        return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                    }
                    if self.streak == 1 {
                        return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                    }
                    // Focused 2× ROI OCR strictly on the right-hand quest card list (`x=480..1245, y=100..615`)
                    // using native HD frames when available so small digits (`通关次数 0/1`), `新!`, and
                    // `首次报酬`/`-完成-` are read cleanly without left-side portrait/HUD clutter.
                    let hd_src = self.active_hd_frame.as_ref().unwrap_or(frame);
                    let roi_boxes = ocr_roi_logical(hd_src, 480, 100, 1245, 615, 2);
                    let card_boxes: &[OcrBox] = if roi_boxes.is_empty() {
                        ocr_boxes
                    } else {
                        &roi_boxes
                    };
                    let scan = scan_grand_duel_cards(card_boxes);
                    if scan.cleared_vii.is_some() || (self.confirmed_duel_stage == Some(7) && self.quest_counted_this_clear) {
                        return Ok(("grand_duel_all_cleared".into(), None, Some("grand_duel_all_cleared".into()), "VII confirmed".into()));
                    }
                    if scan.has_locked_progression {
                        self.grand_duel_saw_locked = true;
                    }
                    if let Some((x, y)) = scan.target_tap {
                        if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                            return Ok((
                                "quest_stuck".into(),
                                None,
                                Some("quest_stuck".into()),
                                format!(
                                    "grand_duel target='{}' attempts={}",
                                    scan.target_label, self.quest_tap_attempts
                                ),
                            ));
                        }
                        let (tx, ty) = match self.quest_tap_attempts {
                            0 => (x.clamp(640, 1080), y.clamp(135, 560)),
                            1 => ((x - 70).clamp(620, 1080), y.clamp(135, 560)),
                            2 => ((x + 50).clamp(620, 1080), (y + 16).clamp(135, 560)),
                            _ => (x.clamp(620, 1080), (y - 16).clamp(135, 560)),
                        };
                        self.quest_tap_attempts += 1;
                        self.requested_duel_stage = duel_stage(&scan.target_label);
                        self.grand_duel_scroll.reset();
                        self.grand_duel_saw_locked = false;
                        self.quest_cool = TAP_COOLDOWN;
                        device.tap(tx, ty)?;
                        return Ok((
                            "decide".into(),
                            Some((tx, ty)),
                            None,
                            format!(
                                "grand_duel target='{}' cleared={} attempt={}/{}",
                                scan.target_label,
                                self.quests_completed,
                                self.quest_tap_attempts,
                                MAX_QUEST_ATTEMPTS
                            ),
                        ));
                    }
                    match self.grand_duel_scroll.next_action(
                        frame,
                        card_boxes,
                        None,
                        ScrollDir::Down,
                    ) {
                        ScrollDecision::Swipe {
                            dir,
                            from,
                            to,
                            duration_ms,
                            step,
                            max_steps,
                            flipped_at_edge,
                        } => {
                            device.swipe(from.0, from.1, to.0, to.1, duration_ms)?;
                            self.quest_cool = 2;
                            let edge_tag = if flipped_at_edge { " edge_flip" } else { "" };
                            return Ok((
                                "grand_duel_scroll".into(),
                                None,
                                None,
                                format!(
                                    "dir={} scroll={step}/{max_steps}{edge_tag} visible={} locked={}",
                                    dir.as_str(),
                                    scan.visible_cards,
                                    scan.has_locked_progression
                                ),
                            ));
                        }
                        ScrollDecision::Exhausted {
                            total_swipes,
                            touched_top,
                            touched_bottom,
                        } => {
                            let (reason, detail) = if self.grand_duel_saw_locked {
                                (
                                    "grand_duel_blocked",
                                    format!(
                                        "locked_remaining swipes={total_swipes} top={touched_top} bot={touched_bottom}"
                                    ),
                                )
                            } else {
                                (
                                    "grand_duel_unverified",
                                    format!(
                                        "cleared={} swipes={total_swipes} top={touched_top} bot={touched_bottom}",
                                        self.quests_completed
                                    ),
                                )
                            };
                            return Ok((
                                reason.into(),
                                None,
                                Some(reason.into()),
                                detail,
                            ));
                        }
                    }
                }
                if self.config.nav_mode == QuestNavMode::FreeFarm {
                    self.active_quest_is_main = false;
                    if self.config.farm_max_runs > 0
                        && self.quests_completed >= self.config.farm_max_runs
                    {
                        return Ok((
                            "farm_runs_completed".into(),
                            None,
                            Some("farm_runs_completed".into()),
                            format!(
                                "runs={}/{}",
                                self.quests_completed, self.config.farm_max_runs
                            ),
                        ));
                    }
                    const MAX_QUEST_ATTEMPTS: u32 = 4;
                    const MAX_FARM_SCROLLS: u32 = 8;
                    if self.quest_cool > 0 {
                        self.quest_cool -= 1;
                        return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                    }
                    if self.streak == 1
                        && self.quest_tap_attempts == 0
                        && self.farm_list_scrolls == 0
                    {
                        return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                    }
                    let kw = self.config.farm_quest_keyword.trim();
                    let target = if let Some(stage @ 1..=7) = duel_stage(kw) {
                        let hd = self.active_hd_frame.as_ref().unwrap_or(frame);
                        let boxes = ocr_roi_logical(hd, 480, 100, 1245, 615, 2);
                        scan_grand_duel_cards(&boxes).cleared_stages[usize::from(stage - 1)]
                    } else {
                        find_farm_quest_card_in_ocr(ocr_boxes, kw)
                    };
                    if let Some((x, y)) = target {
                        if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                            return Ok((
                                "quest_stuck".into(),
                                None,
                                Some("quest_stuck".into()),
                                format!(
                                    "free_farm kw='{}' attempts={}",
                                    kw, self.quest_tap_attempts
                                ),
                            ));
                        }
                        let (tx, ty) = match self.quest_tap_attempts {
                            0 => (x.clamp(640, 1080), y.clamp(120, 620)),
                            1 => ((x - 80).clamp(620, 1080), y.clamp(120, 620)),
                            2 => ((x + 60).clamp(620, 1080), (y + 18).clamp(120, 620)),
                            _ => (x.clamp(620, 1080), (y - 18).clamp(120, 620)),
                        };
                        self.quest_tap_attempts += 1;
                        self.farm_list_scrolls = 0;
                        self.quest_cool = TAP_COOLDOWN;
                        device.tap(tx, ty)?;
                        return Ok((
                            "decide".into(),
                            Some((tx, ty)),
                            None,
                            format!(
                                "free_farm kw='{}' runs={}/{} attempt={}/{}",
                                kw,
                                self.quests_completed,
                                self.config.farm_max_runs,
                                self.quest_tap_attempts,
                                MAX_QUEST_ATTEMPTS
                            ),
                        ));
                    }
                    if self.farm_list_scrolls < MAX_FARM_SCROLLS {
                        let (from, to, dir) = if self.farm_list_scrolls < 4 {
                            ((900, 540), (900, 220), "down")
                        } else {
                            ((900, 220), (900, 540), "up")
                        };
                        self.farm_list_scrolls += 1;
                        self.quest_cool = 2;
                        device.swipe(from.0, from.1, to.0, to.1, 320)?;
                        return Ok((
                            "farm_quest_scroll".into(),
                            None,
                            None,
                            format!(
                                "free_farm kw='{}' dir={} scroll={}/{}",
                                kw, dir, self.farm_list_scrolls, MAX_FARM_SCROLLS
                            ),
                        ));
                    }
                    return Ok((
                        "farm_quest_not_found".into(),
                        None,
                        Some("farm_quest_not_found".into()),
                        format!("kw='{}' scrolls={}", kw, self.farm_list_scrolls),
                    ));
                }
                let synced_main = self.story_progress.sync_from_quest_detail_ocr(ocr_boxes);
                let has_main_badge = ocr_boxes.iter().any(|b| {
                    let cx = 0.5 * (b.x0 + b.x1);
                    cx >= 520.0 && b.text.trim().contains("主线")
                });
                if let Some(ref q_name) = synced_main {
                    self.current_quest = q_name.clone();
                    self.active_quest_is_main = true;
                } else if has_main_badge {
                    self.active_quest_is_main = true;
                }
                const MAX_QUEST_ATTEMPTS: u32 = 4;
                if self.quest_cool > 0 {
                    self.quest_cool -= 1;
                    return Ok(("wait".into(), None, None, "quest_cooldown".into()));
                }
                if self.streak == 1 && self.quest_tap_attempts == 0 {
                    return Ok(("wait".into(), None, None, "quest_fadein_wait".into()));
                }
                if self.quest_tap_attempts >= MAX_QUEST_ATTEMPTS {
                    return Ok((
                        "quest_stuck".into(),
                        None,
                        Some("quest_stuck".into()),
                        format!(
                            "quest={} attempts={}",
                            self.current_quest, self.quest_tap_attempts
                        ),
                    ));
                }
                let progress_tap = self
                    .story_progress
                    .find_target_quest_in_detail_ocr(ocr_boxes)
                    .map(|((x, y), _)| (x.clamp(700, 1080), (y + 35).clamp(175, 620)));
                let base_tap = self
                    .detect
                    .find_quest(frame)
                    .map(|(x, y)| (x, (y + QUEST_TAP_DY).clamp(160, 240)))
                    .or(ocr_tap);
                let tap = match self.quest_tap_attempts {
                    0 => progress_tap.or(base_tap),
                    1 => base_tap
                        .map(|(x, ty)| ((x - 140).clamp(620, 1080), ty.clamp(160, 235)))
                        .or(progress_tap),
                    2 => base_tap
                        .map(|(x, ty)| ((x - 60).clamp(620, 1080), (ty + 45).clamp(170, 245))),
                    _ => base_tap
                        .map(|(x, ty)| ((x + 80).clamp(640, 1060), (ty - 25).clamp(160, 235)))
                        .or(ocr_tap),
                };
                if let Some((x, ty)) = tap {
                    self.quest_tap_attempts += 1;
                    self.quest_cool = TAP_COOLDOWN;
                    device.tap(x, ty)?;
                    Ok((
                        "decide".into(),
                        Some((x, ty)),
                        None,
                        format!(
                            "quest={} attempt={}/{}",
                            self.current_quest, self.quest_tap_attempts, MAX_QUEST_ATTEMPTS
                        ),
                    ))
                } else {
                    Ok(("decide_miss".into(), None, None, String::new()))
                }
            }
            Screen::Support => {
                let hd = self.active_hd_frame.take();
                self.step_support_with_context(frame, hd.as_ref(), ocr_boxes, device)
            }
            Screen::Formation => {
                if self.form_cool > 0 {
                    self.form_cool -= 1;
                    return Ok(("wait".into(), None, None, String::new()));
                }
                if self.streak == 1 && self.formation_scans == 0 {
                    return Ok(("wait".into(), None, None, "formation_fadein_wait".into()));
                }
                // Account-aware quest strategy preparation on `队伍确认`:
                // - `SoloAnchor`: switch party preset / swap `+ 助战` into backline slot via `变更配置`
                // - `AntiNukeFrontline`: auto-substitute required owned Solemn Defense servant into frontline
                const MAX_FORMATION_TACTIC_ATTEMPTS: u32 = 6;
                if self.formation_tactic_attempts < MAX_FORMATION_TACTIC_ATTEMPTS {
                    match self.resolve_battle_plan() {
                        BattlePlan::SoloAnchor {
                            support_slot,
                            party_preset,
                            ..
                        } => match plan_solo_anchor_formation_step(
                            ocr_boxes,
                            support_slot,
                            party_preset,
                        ) {
                            SoloAnchorFormationAction::Ready => {}
                            SoloAnchorFormationAction::SwitchPreset { tap, cur, want } => {
                                self.formation_tactic_attempts += 1;
                                self.form_cool = 1;
                                self.formation_scans = 0;
                                if !self.config.dry_run {
                                    device.tap(tap.0, tap.1)?;
                                }
                                return Ok((
                                    "tactic_switch_preset".into(),
                                    Some(tap),
                                    None,
                                    format!("solo_anchor preset={cur}->{want}"),
                                ));
                            }
                            SoloAnchorFormationAction::SwapSupport { from_slot, to_slot } => {
                                self.formation_tactic_attempts += 1;
                                self.form_cool = 1;
                                self.formation_scans = 0;
                                if !self.config.dry_run {
                                    let wait = if self.config.skill_wait_ms > 0 {
                                        500
                                    } else {
                                        0
                                    };
                                    execute_formation_slot_swap(device, from_slot, to_slot, wait)?;
                                }
                                return Ok((
                                    "tactic_swap_support".into(),
                                    None,
                                    None,
                                    format!("solo_anchor swap_slot={from_slot}->{to_slot}"),
                                ));
                            }
                            SoloAnchorFormationAction::BlockedByLockedSlot { slot } => {
                                return Ok((
                                    "tactic_blocked".into(),
                                    None,
                                    Some("formation_locked_slot".into()),
                                    format!("solo_anchor locked_slot={slot} (无法出击)"),
                                ));
                            }
                            SoloAnchorFormationAction::TargetSlotEmpty { slot } => {
                                return Ok((
                                    "tactic_blocked".into(),
                                    None,
                                    Some("formation_target_empty".into()),
                                    format!("solo_anchor target_slot={slot} empty (选择)"),
                                ));
                            }
                        },
                        BattlePlan::AntiNukeFrontline {
                            required_frontline_servants,
                            ..
                        } if !required_frontline_servants.is_empty() => {
                            let wait = if self.config.skill_wait_ms > 0 {
                                650
                            } else {
                                0
                            };
                            // If `+ 助战` is still sitting in the backline (e.g. left over from a
                            // previous `SoloAnchor` run), bring it back to frontline slot 2 first.
                            if let Some(cur_sup) = detect_support_slot_in_formation(ocr_boxes) {
                                if cur_sup >= 3 {
                                    self.formation_tactic_attempts += 1;
                                    self.form_cool = 1;
                                    self.formation_scans = 0;
                                    if !self.config.dry_run {
                                        execute_formation_slot_swap(
                                            device,
                                            cur_sup,
                                            2,
                                            wait.min(500),
                                        )?;
                                    }
                                    return Ok((
                                        "tactic_swap_support".into(),
                                        None,
                                        None,
                                        format!("anti_nuke bring_support_front={cur_sup}->2"),
                                    ));
                                }
                            }
                            let sample = read_frontline_stats_with_ce(frame, &self.ce_bank);
                            let acct = self.story_progress.active_account().to_string();
                            if !self.config.dry_run {
                                match ensure_required_servants_in_formation(
                                    device,
                                    ocr_boxes,
                                    &self.roster,
                                    &acct,
                                    &sample,
                                    &required_frontline_servants,
                                    self.detect.assets_dir(),
                                    5,
                                    wait,
                                )? {
                                    FormationSubstituteOutcome::AlreadyPresent => {}
                                    FormationSubstituteOutcome::Substituted {
                                        slot,
                                        servant_id,
                                    } => {
                                        self.formation_tactic_attempts += 1;
                                        self.form_cool = 1;
                                        self.formation_scans = 0;
                                        return Ok((
                                            "tactic_substitute_servant".into(),
                                            None,
                                            None,
                                            format!(
                                                "anti_nuke slot={} sid=#{servant_id}",
                                                slot + 1
                                            ),
                                        ));
                                    }
                                    FormationSubstituteOutcome::NotFound { servant_id } => {
                                        return Ok((
                                            "tactic_blocked".into(),
                                            None,
                                            Some("anti_nuke_servant_not_found".into()),
                                            format!(
                                                "anti_nuke missing_sid=#{servant_id} in 选择从者"
                                            ),
                                        ));
                                    }
                                    FormationSubstituteOutcome::NoReplaceableSlot => {
                                        self.formation_tactic_attempts =
                                            MAX_FORMATION_TACTIC_ATTEMPTS;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(pos) = ocr_tap.or_else(|| self.detect.find_start(frame)) {
                    if self.formation_scans == 0 {
                        self.frontline_stats = Default::default();
                        self.backline_stats = Default::default();
                    }
                    let prev_stats = self.frontline_stats.clone();
                    let prev_backline = self.backline_stats.clone();
                    let sample_all = read_all_formation_stats_with_ce(frame, &self.ce_bank);
                    for i in 0..3 {
                        self.frontline_stats[i].merge_sample(&sample_all[i]);
                        if self.frontline_stats[i].is_support {
                            self.frontline_stats[i].skill_form = self.picked_support_form;
                            if let Some((lv, np, sk)) = self.picked_support_stats {
                                if self.frontline_stats[i].level.is_none() {
                                    self.frontline_stats[i].level = lv;
                                }
                                if self.frontline_stats[i].np_level.is_none() {
                                    self.frontline_stats[i].np_level = np;
                                }
                                if self.frontline_stats[i].skills.is_none() {
                                    self.frontline_stats[i].skills = sk;
                                }
                            }
                        } else {
                            let acct = self.story_progress.active_account();
                            self.roster
                                .apply_to_slot_for(acct, &mut self.frontline_stats[i]);
                        }
                    }
                    for i in 0..3 {
                        self.backline_stats[i].merge_sample(&sample_all[i + 3]);
                        if self.backline_stats[i].is_support {
                            self.backline_stats[i].skill_form = self.picked_support_form;
                            if let Some((lv, np, sk)) = self.picked_support_stats {
                                if self.backline_stats[i].level.is_none() {
                                    self.backline_stats[i].level = lv;
                                }
                                if self.backline_stats[i].np_level.is_none() {
                                    self.backline_stats[i].np_level = np;
                                }
                                if self.backline_stats[i].skills.is_none() {
                                    self.backline_stats[i].skills = sk;
                                }
                            }
                        } else {
                            let acct = self.story_progress.active_account();
                            self.roster
                                .apply_to_slot_for(acct, &mut self.backline_stats[i]);
                        }
                    }
                    self.formation_scans += 1;

                    let missing_owned_skills = self
                        .frontline_stats
                        .iter()
                        .chain(self.backline_stats.iter())
                        .any(|s| {
                            !s.is_support
                                && (s.level.is_some()
                                    || s.atk.is_some()
                                    || s.hp.is_some()
                                    || !s.class_text.is_empty())
                                && s.skills.is_none()
                        });
                    let gained_new_info = self.formation_scans == 1
                        || self.frontline_stats != prev_stats
                        || self.backline_stats != prev_backline;
                    if missing_owned_skills && self.formation_scans < 3 && gained_new_info {
                        let summary = format!(
                            "scan={}/3 front=[{}, {}, {}] back=[{}, {}, {}]",
                            self.formation_scans,
                            self.frontline_stats[0].compact_label(),
                            self.frontline_stats[1].compact_label(),
                            self.frontline_stats[2].compact_label(),
                            self.backline_stats[0].compact_label(),
                            self.backline_stats[1].compact_label(),
                            self.backline_stats[2].compact_label(),
                        );
                        return Ok(("formation_scan".into(), None, None, summary));
                    }

                    let acct = self.story_progress.active_account().to_string();
                    let mut cache_updated = false;
                    for s in self.frontline_stats.iter().chain(self.backline_stats.iter()) {
                        if self.roster.record_slot_for(&acct, s) {
                            cache_updated = true;
                        }
                    }
                    // Populate live backline reserve roster for physics-driven Lookahead OrderChange
                    // while preserving fixed 3-slot indexing (slots 4..=6).
                    self.backline_servants.clear();
                    self.backline_skill_cd.clear();
                    self.backline_np.clear();
                    for s in &self.backline_stats {
                        let occupied = s.level.is_some()
                            || s.atk.is_some()
                            || s.hp.is_some()
                            || s.is_support;
                        if !occupied {
                            self.backline_servants.push(0);
                            self.backline_skill_cd.push([0; 3]);
                            self.backline_np.push(0);
                            continue;
                        }
                        let sid = if s.is_support {
                            self.picked_support_id.unwrap_or(0)
                        } else {
                            self.roster.find_servant_id_for_slot(&acct, s).unwrap_or(0)
                        };
                        let start_np = s
                            .ce_name
                            .as_deref()
                            .and_then(|name| fgo_battle::ce_passive_by_name(name, s.ce_mlb))
                            .map_or(0, |e| e.start_np);
                        self.backline_servants.push(sid);
                        self.backline_skill_cd.push([0; 3]);
                        self.backline_np.push(start_np);
                    }
                    if self.roster.record_last_frontline(
                        &acct,
                        &self.frontline_stats,
                        self.picked_support_id,
                        [0; 3],
                    ) {
                        cache_updated = true;
                    }
                    let back_ids: [i32; 3] = std::array::from_fn(|i| {
                        self.backline_servants.get(i).copied().unwrap_or(0)
                    });
                    if self.roster.record_last_backline(
                        &acct,
                        &self.backline_stats,
                        back_ids,
                        self.picked_support_id,
                        [0; 3],
                    ) {
                        cache_updated = true;
                    }
                    if cache_updated {
                        if let Some(path) = &self.roster_path {
                            let _ = self.roster.save(path);
                        }
                    }

                    let mut mc_note = String::new();
                    if (self.config.auto_switch_mystic_code
                        || self.config.preferred_mystic_code_id.is_some())
                        && !self.formation_mc_checked
                    {
                        self.formation_mc_checked = true;
                        match self.maybe_auto_switch_mystic_code(frame, device, &acct) {
                            Ok((true, note)) => {
                                return Ok(("switch_mystic_code".into(), None, None, note));
                            }
                            Ok((false, note)) => {
                                mc_note = note;
                            }
                            Err(err) => {
                                warn!(error = %err, "auto_switch_mystic_code failed");
                                mc_note = format!("mc_err={err}");
                            }
                        }
                    }

                    let mc_suffix = if mc_note.is_empty() {
                        String::new()
                    } else {
                        format!(" | {mc_note}")
                    };
                    let summary = format!(
                        "front=[{}, {}, {}]{mc_suffix}",
                        self.frontline_stats[0].compact_label(),
                        self.frontline_stats[1].compact_label(),
                        self.frontline_stats[2].compact_label(),
                    );
                    self.form_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    Ok(("start_quest".into(), Some(pos), None, summary))
                } else {
                    Ok(("start_miss".into(), None, None, String::new()))
                }
            }
            Screen::BattleSkill => self.step_battle_skill(frame, device),
            Screen::BattleCommand => self.step_battle_command(frame, device),
            Screen::Result => {
                let mut final_dmg_suffix = String::new();
                if !self.quest_counted_this_clear && ocr_reason != Some("ocr_result_card") {
                    self.quests_completed += 1;
                    self.quest_counted_this_clear = true;
                }
                if self.streak == 1 {
                    if self.last_turn_pred_raw_dmg > 0 {
                        let mut report = format_damage_check(
                            self.last_turn_pred_raw_dmg,
                            self.last_turn_pred_eff_dmg,
                            self.last_turn_enemy_hp,
                            None,
                            self.last_turn_stage,
                            self.last_turn_ocr_total_dmg,
                        );
                        self.update_calibration_from_last_turn(None, None);
                        if let Some(path) = &self.calibration_path {
                            let _ = self.calibration.save(path);
                        }
                        let cal_str = self.calibration.compact_summary(self.field_servants);
                        if !cal_str.is_empty() {
                            report.push(' ');
                            report.push_str(&cal_str);
                        }
                        info!(report = %report, "dmg_check");
                        final_dmg_suffix = format!(" | {report}");
                        self.last_turn_pred_raw_dmg = 0;
                        self.last_turn_pred_eff_dmg = 0;
                        self.last_turn_ocr_total_dmg = None;
                    }
                    if !self.config.battle_script.trim().is_empty()
                        && self.config.farm_support_servant.trim().is_empty()
                    {
                        if let Some(p) = cleared_support_id.and_then(find_exact_profile) {
                            self.config.farm_support_servant = p.name.to_string();
                            self.support_cfg = self.support_cfg.with_farm_override(p.name);
                            self.pending_auto_filled_support = Some(p.name.to_string());
                            final_dmg_suffix.push_str(&format!(" | 自动锁定助战={}", p.name));
                        }
                    }
                    if self.config.nav_mode == QuestNavMode::MainStory {
                        if ocr_reason == Some("ocr_result_chapter_clear") {
                            if !self.chapter_advanced_this_clear {
                                self.story_progress.advance_chapter();
                                self.chapter_advanced_this_clear = true;
                                self.phase_advanced_this_quest = true;
                            }
                        } else if self.active_quest_is_main
                            && !self.phase_advanced_this_quest
                            && matches!(ocr_reason, Some("ocr_result_title" | "ocr_result_panel"))
                        {
                            self.story_progress.advance_phase();
                            self.phase_advanced_this_quest = true;
                            self.active_quest_is_main = false;
                        }
                    }
                }
                // Never blind-tap bottom-right `(1105, 650)` on bond/EXP title screens — that
                // coordinate overlaps the right `申请好友` button on the subsequent FriendRequest
                // modal during transition races (`SAK-32`). Use center `(640, 360)` for generic
                // tap-through, and apply a short cooldown after tapping the explicit `下一步`
                // button on `ocr_result_drop` so a stale frame never double-taps `申请好友`.
                if let Some(p) = ocr_tap {
                    let is_bottom_right_next = p.0 >= 900 && p.1 >= 560;
                    if is_bottom_right_next && self.result_next_cool > 0 {
                        self.result_next_cool -= 1;
                        return Ok((
                            "wait".into(),
                            None,
                            None,
                            format!(
                                "result_next_cooldown({})",
                                ocr_reason.unwrap_or("result_next")
                            ),
                        ));
                    }
                    if is_bottom_right_next {
                        self.result_next_cool = 2;
                    }
                    device.tap(p.0, p.1)?;
                    return Ok((
                        "tap_through".into(),
                        Some(p),
                        None,
                        format!("{}{final_dmg_suffix}", ocr_reason.unwrap_or("result_next")),
                    ));
                }
                let pos = if self.streak % 2 == 1 {
                    (640, 360)
                } else {
                    RESULT_FALLBACK
                };
                device.tap(pos.0, pos.1)?;
                Ok((
                    "tap_through".into(),
                    Some(pos),
                    None,
                    format!("{}{final_dmg_suffix}", ocr_reason.unwrap_or("result_next")),
                ))
            }
            _ => Ok(("wait".into(), None, None, String::new())),
        }
    }
}
