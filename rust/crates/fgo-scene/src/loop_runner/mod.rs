//! Priority-driven SceneLoop with story walk, battle policy, quest wave intel, overlay preservation, and device recovery.

mod apply;
pub(crate) mod battle_exec;
pub(crate) mod battle_vision;
mod farm_selection;
mod intel;
mod map_nav;
mod support_choice;
mod state_memory;
#[cfg(test)]
mod tests;

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Instant;
use std::sync::{Arc, atomic::{AtomicU32, Ordering}};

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
use crate::ocr_rois::{OcrRoiConfig, read_battle_numeric_hud_batched};
use crate::ocr_screen::{
    GrandDuelHubAction, classify_ocr_with_frame, duel_challenge, duel_stage,
    find_farm_quest_card_in_ocr, find_goto_interlude_button, find_servant_detail_close_tap,
    grand_duel_hub_class_action, has_command_back_button, has_top_left_menu_button,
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
use crate::support_ocr::NativeSupportOcr;
use crate::vision_ocr::{
    BattleNumericHudOcr, NumericOcrMode, OcrBox, ocr_image_logical, ocr_roi, ocr_roi_logical,
    ocr_rois_logical_batched,
};

pub use self::battle_exec::parse_skill_modal_cooldown;
pub use self::battle_vision::parse_total_damage_from_ocr;
pub use self::map_nav::{
    chaldea_gate_scroll_prefers_up, find_chaldea_category_banner, find_chaldea_gate_in_home_ocr,
    find_chapter_next_in_ocr, find_grand_duel_in_home_ocr, find_home_banner_in_ocr,
    find_home_exit_in_ocr, find_home_menu_close_in_ocr, find_latest_record_in_ocr,
    find_map_exit_in_ocr, find_map_quest_badges, find_next_arrow_in_ocr,
    find_next_arrow_in_ocr_filtered, find_uncompleted_main_chapter_in_home_ocr,
    home_scroll_prefers_up_for_chaldea_gate,
    home_scroll_prefers_up_for_grand_duel, in_solomon_sidebar, is_solomon_raid_map, map_node_tap_y,
    pick_badged_spot_from_boxes, pick_map_node_from_boxes,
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
    120
}

const MIN_FAST_INTERVAL_MS: u64 = 120;
const NAV_POLL_INTERVAL_MS: u64 = 200;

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

/// Per-tick wall-clock timing breakdown (milliseconds) for diagnosing latency spikes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TickTimings {
    pub capture_ms: f64,
    pub ocr_ms: f64,
    pub logic_ms: f64,
    pub tap_ms: f64,
    pub sleep_ms: f64,
}

impl TickTimings {
    pub fn accounted_ms(self) -> f64 {
        self.capture_ms + self.ocr_ms + self.tap_ms + self.sleep_ms
    }
}

struct TimedDevice<'a> {
    inner: &'a mut dyn DeviceIo,
    tap_ms: f64,
}

impl<'a> TimedDevice<'a> {
    fn new(inner: &'a mut dyn DeviceIo) -> Self {
        Self { inner, tap_ms: 0.0 }
    }
}

impl DeviceIo for TimedDevice<'_> {
    fn screenshot(&mut self) -> Result<RgbImage, fgo_device::DeviceError> {
        self.inner.screenshot()
    }
    fn screenshot_pair(&mut self) -> Result<(RgbImage, Option<RgbImage>), fgo_device::DeviceError> {
        self.inner.screenshot_pair()
    }
    fn tap(&mut self, lx: i32, ly: i32) -> Result<(), fgo_device::DeviceError> {
        let t = Instant::now();
        let res = self.inner.tap(lx, ly);
        self.tap_ms += t.elapsed().as_secs_f64() * 1000.0;
        res
    }
    fn swipe(
        &mut self,
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    ) -> Result<(), fgo_device::DeviceError> {
        let t = Instant::now();
        let res = self.inner.swipe(x1, y1, x2, y2, duration_ms);
        self.tap_ms += t.elapsed().as_secs_f64() * 1000.0;
        res
    }
    fn before_sortie(&mut self, kind: &str) -> Result<(), fgo_device::DeviceError> {
        self.inner.before_sortie(kind)
    }
    fn input_text_ascii(&mut self, text: &str) -> Result<(), fgo_device::DeviceError> {
        self.inner.input_text_ascii(text)
    }
    fn reconnect(&mut self) -> Result<(), fgo_device::DeviceError> {
        self.inner.reconnect()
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
    pub timings: TickTimings,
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
    live_farm_runs: Option<Arc<AtomicU32>>,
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
    unattended_farm: bool,
    farm_ap_limit: Option<u32>,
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
    pub(super) unknown_budget_ms: u64,
    pub(super) loading_budget_ms: u64,
    pub(super) last_poll_interval_ms: u64,
    pub(super) tick_sleep_ms: f64,
    pub(super) tick_ocr_ms: f64,
    pub(super) device_errors: u32,
    pub(super) battle_turn: u32,
    pub(super) battle_speed_toggled: bool,
    pub(super) skills_done: bool,
    pub(super) turn_opened: bool,
    pub(super) seen_setup: bool,
    pub(super) home_cool: u32,
    pub(super) home_scrolls: u32,
    pub(super) home_scroll: ScrollListOp,
    pub(super) home_scroll_settling: bool,
    pub(super) home_uncompleted_fallback_used: bool,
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
    pub(super) tutorial_tap_idx: usize,
    pub(super) grand_duel_scroll: ScrollListOp,
    pub(super) grand_duel_saw_locked: bool,
    requested_duel_stage: Option<u8>,
    confirmed_duel_stage: Option<u8>,
    confirmed_field: Option<fgo_battle::policy::FieldDamageBonus>,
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
    farm_selection: Option<farm_selection::FarmSelection>,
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
        let initial_interval_ms = config.interval_ms;
        Self {
            detect,
            policy,
            support_cfg,
            support_ocr,
            config,
            live_farm_runs: None,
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
            unattended_farm: false,
            farm_ap_limit: None,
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
            unknown_budget_ms: 0,
            loading_budget_ms: 0,
            last_poll_interval_ms: initial_interval_ms,
            tick_sleep_ms: 0.0,
            tick_ocr_ms: 0.0,
            device_errors: 0,
            battle_turn: 0,
            battle_speed_toggled: false,
            skills_done: false,
            turn_opened: false,
            seen_setup: false,
            home_cool: 0,
            home_scrolls: 0,
            home_scroll: ScrollListOp::new(ScrollListConfig::home_banner_list()),
            home_scroll_settling: false,
            home_uncompleted_fallback_used: false,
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
            tutorial_tap_idx: 0,
            grand_duel_scroll: ScrollListOp::new(ScrollListConfig {
                swipe_y_top: 250,
                swipe_y_bot: 490,
                ..ScrollListConfig::chaldea_gate()
            }),
            grand_duel_saw_locked: false,
            requested_duel_stage: None,
            confirmed_duel_stage: None,
            confirmed_field: None,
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
            farm_selection: None,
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

    /// Each dashboard run gets a distinct target. Pipeline and CLI keep their config.
    pub fn with_live_farm_runs(mut self, runs: Option<Arc<AtomicU32>>) -> Self {
        self.live_farm_runs = runs;
        self
    }

    fn farm_target(&self) -> u32 {
        self.live_farm_runs.as_ref().map_or(self.config.farm_max_runs, |runs| {
            runs.load(Ordering::Relaxed)
        })
    }

    /// Return the batched numeric battle HUD OCR for the current tick's frame, running at most
    /// one vertical-strip Vision OCR per tick (reused across `begin_turn`, skill planning,
    /// `SaveAll` pre-attack fall-through, and the GUI `battle_hud` snapshot).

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

    /// Attach an in-memory `StoryProgressTracker` without reading or writing any local
    /// `story_progress.json` file (used by member-runner orders so local `default` state
    /// is never overwritten).
    pub fn with_story_progress_in_memory(mut self, quests_dir: &std::path::Path) -> Self {
        self.story_progress = StoryProgressTracker::load(quests_dir, None);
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

    /// A dedicated worker has already navigated to the approved quest list.
    pub fn with_unattended_farm(mut self, ap_limit: Option<u32>) -> Self {
        self.farm_ap_limit = ap_limit;
        self.unattended_farm = true;
        self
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
        if self.farm_selection.take().is_some() {
            self.quest_tap_attempts = 0;
            self.quest_cool = 0;
        }
    }


    pub(super) fn sleep_ms_tracked(&mut self, ms: u64) {
        if ms > 0 {
            let t = Instant::now();
            std::thread::sleep(std::time::Duration::from_millis(ms));
            self.tick_sleep_ms += t.elapsed().as_secs_f64() * 1000.0;
        }
    }

    /// Adaptive polling interval derived from the current FSM state and last tick outcome.
    /// Keeps long battle animations at `config.interval_ms` (low CPU) while accelerating
    /// short transitions, card flyouts, skill modals, and post-battle tap-throughs.
    pub fn next_poll_interval_ms(&self, tick: &TickResult) -> u64 {
        let base = self.config.interval_ms;
        if base <= MIN_FAST_INTERVAL_MS {
            return base;
        }
        if matches!(self.state, FlowState::InBattle(BattlePhase::Animating))
            && tick.screen == Screen::Unknown
            && tick.act == "wait"
        {
            return base;
        }
        let is_fast_phase = matches!(
            self.state,
            FlowState::InBattle(BattlePhase::AwaitingCommand | BattlePhase::SkillDispatching)
                | FlowState::PostBattle(PostBattlePhase::ResultTap)
        ) || tick.screen == Screen::Loading
            || tick.detail.starts_with("battle_fadein_wait")
            || matches!(
                tick.act.as_str(),
                "peek_cards"
                    | "peek_cards_back"
                    | "attack"
                    | "skill_confirm"
                    | "skill_select_ally"
                    | "dispatch_skill"
                    | "dispatch_master_skill"
                    | "dispatch_order_change"
                    | "order_change_confirm"
                    | "tap_through"
                    | "skip"
                    | "confirm"
                    | "story_choice"
            );
        if is_fast_phase {
            base.min(MIN_FAST_INTERVAL_MS)
        } else {
            base.min(NAV_POLL_INTERVAL_MS)
        }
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
        self.tick_sleep_ms = 0.0;
        self.tick_ocr_ms = 0.0;
        self.active_battle_hud_ocr = None;
        let cap_t0 = Instant::now();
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
        let capture_ms = cap_t0.elapsed().as_secs_f64() * 1000.0;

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
                let ot = Instant::now();
                let br_boxes = ocr_roi_logical(&frame, 1050, 620, 1280, 720, 1);
                self.tick_ocr_ms += ot.elapsed().as_secs_f64() * 1000.0;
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
                let ot = Instant::now();
                let scoped_boxes = ocr_rois_logical_batched(&frame, rois);
                self.tick_ocr_ms += ot.elapsed().as_secs_f64() * 1000.0;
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
            let ot = Instant::now();
            ocr_boxes = ocr_image_logical(&frame);
            self.tick_ocr_ms += ot.elapsed().as_secs_f64() * 1000.0;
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
        if !matches!(screen, Screen::Dialog | Screen::Unknown) {
            self.tutorial_tap_idx = 0;
        }
        // Stop screens evaluated before actions.
        let step_ms = self.last_poll_interval_ms.max(1);
        let budget_for = |limit: u32| (limit as u64).saturating_mul(self.config.interval_ms.max(1));
        let mut stop = if screen == Screen::Movie {
            self.loading_streak = 0;
            self.loading_budget_ms = 0;
            self.unknown_budget_ms = 0;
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
            self.unknown_budget_ms = 0;
            self.loading_streak += 1;
            self.loading_budget_ms = self.loading_budget_ms.saturating_add(step_ms);
            if self.state != FlowState::Init
                && self.streak.max(self.loading_streak) >= self.state.unknown_resync_threshold()
            {
                self.state = FlowState::Init;
            }
            if self.loading_budget_ms >= budget_for(LOADING_STOP_LIMIT) {
                Some("unknown_limit".to_string())
            } else {
                None
            }
        } else if screen == Screen::Unknown {
            if in_battle_anim || is_loading_or_battle_transition(&ocr_boxes) {
                self.advance_unknown_counters(&ocr_boxes)
            } else {
                self.loading_streak = 0;
                self.loading_budget_ms = 0;
                self.unknown_budget_ms = 0;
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
            self.unknown_budget_ms = 0;
            self.loading_budget_ms = 0;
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
        let mut tap_ms = 0.0;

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
                let mut timed = TimedDevice::new(device);
                let apply_res =
                    self.apply(screen, &frame, &ocr_boxes, ocr_tap, ocr_reason, &mut timed);
                tap_ms = timed.tap_ms;
                match apply_res {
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
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let timings = TickTimings {
            capture_ms,
            ocr_ms: self.tick_ocr_ms,
            tap_ms,
            sleep_ms: self.tick_sleep_ms,
            logic_ms: (elapsed_ms - capture_ms - self.tick_ocr_ms - tap_ms - self.tick_sleep_ms)
                .max(0.0),
        };
        let tick = TickResult {
            n: self.n,
            state: self.state.label().to_string(),
            screen,
            streak: self.streak,
            act: act_name,
            tap: tap_pos,
            score,
            elapsed_ms,
            timings,
            stop,
            battle_turn: self.battle_turn,
            quests_completed: self.quests_completed,
            battle_hud,
            plan_summary,
            story_progress: self.story_progress.summary_label(),
            detail,
            auto_filled_support: self.pending_auto_filled_support.take(),
        };
        self.last_poll_interval_ms = self.next_poll_interval_ms(&tick);
        (tick, Some(frame))
    }

    pub(super) fn advance_unknown_counters(&mut self, ocr_boxes: &[OcrBox]) -> Option<String> {
        let step_ms = self.last_poll_interval_ms.max(1);
        let budget_for = |limit: u32| (limit as u64).saturating_mul(self.config.interval_ms.max(1));
        // `Battle:Anim` already carries a dedicated `>= 200`-tick headroom; never let
        // persistent battle-HUD keywords (e.g. `充能`) reset `unknown_streak` there.
        if !matches!(self.state, FlowState::InBattle(BattlePhase::Animating))
            && is_loading_or_battle_transition(ocr_boxes)
        {
            self.loading_streak += 1;
            self.loading_budget_ms = self.loading_budget_ms.saturating_add(step_ms);
            self.unknown_streak = 0;
            self.unknown_budget_ms = 0;
            if self.state != FlowState::Init
                && self.streak.max(self.unknown_streak + self.loading_streak)
                    >= self.state.unknown_resync_threshold()
            {
                self.state = FlowState::Init;
            }
            if self.loading_budget_ms >= budget_for(LOADING_STOP_LIMIT) {
                return Some("unknown_limit".to_string());
            }
            return None;
        }
        self.unknown_streak += 1;
        self.unknown_budget_ms = self.unknown_budget_ms.saturating_add(step_ms);
        if self.state != FlowState::Init
            && self.streak.max(self.unknown_streak + self.loading_streak)
                >= self.state.unknown_resync_threshold()
        {
            self.state = FlowState::Init;
        }
        let stop_limit = self.state.unknown_stop_limit(self.config.unknown_limit);
        if self.unknown_budget_ms >= budget_for(stop_limit) {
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
            timings: TickTimings::default(),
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

}
