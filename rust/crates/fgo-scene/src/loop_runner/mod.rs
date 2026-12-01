//! Priority-driven SceneLoop with story walk, battle policy, quest wave intel, overlay preservation, and device recovery.

mod battle_exec;
mod battle_vision;
mod map_nav;
#[cfg(test)]
mod tests;

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

use fgo_battle::{
    BattleCalibration, BattlePolicy, BattleVision, HeuristicPolicy, LookaheadPolicy, SkillKind,
    TurnPlanSummary, UNKNOWN,
};
use fgo_detect::{BattleHudSnapshot, Detect, Screen};
use fgo_device::{DeviceIo, LOGIC_HEIGHT};
use image::RgbImage;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use self::battle_vision::{FrameBattleVision, format_damage_check};
use crate::formation::{
    CeTemplateBank, FormationSlotStats, RosterCache, parse_np_banner_level,
    read_frontline_stats_with_ce,
};
use crate::fsm::{BattlePhase, FlowState};
use crate::ocr_rois::OcrRoiConfig;
use crate::ocr_screen::{
    classify_ocr_boxes, has_command_back_button, is_loading_or_battle_transition,
    summarize_ocr_boxes,
};
use crate::quest_intel::QuestIntelBank;
use crate::story_progress::StoryProgressTracker;
use crate::support::{SupportConfig, SupportOcr};
use crate::vision_ocr::{
    NativeSupportOcr, NumericOcrMode, OcrBox, ocr_image, ocr_roi, ocr_stage_pair_roi,
};

pub use self::battle_exec::parse_skill_modal_cooldown;
pub use self::battle_vision::parse_total_damage_from_ocr;
pub use self::map_nav::{
    find_chapter_next_in_ocr, find_home_exit_in_ocr, find_home_menu_close_in_ocr,
    find_latest_record_in_ocr, find_next_arrow_in_ocr, pick_map_node_from_boxes,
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
const HOME_SCROLL_DOWN_LIMIT: u32 = 3;
const MAX_HOME_SCROLLS: u32 = 6;
const HOME_STUCK_AFTER: u32 = 28;
const MAP_FALLBACK_DYS: [i32; 3] = [135, 175, 95];
const MAP_RECENTER_AFTER: u32 = 8;
const MAX_MAP_RECENTER_ATTEMPTS: u32 = 2;
const MAP_EXIT_FALLBACK: (i32, i32) = (115, 42);
const QUEST_TAP_DY: i32 = 55;
const TAP_COOLDOWN: u32 = 3;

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
    #[serde(default = "default_use_lookahead")]
    pub use_lookahead: bool,
    #[serde(default)]
    pub numeric_ocr_mode: NumericOcrMode,
    #[serde(default = "default_bench_numeric_ocr")]
    pub bench_numeric_ocr: bool,
    #[serde(default = "default_skill_wait_ms")]
    pub skill_wait_ms: u64,
    #[serde(default = "default_card_wait_ms")]
    pub card_wait_ms: u64,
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
            use_lookahead: default_use_lookahead(),
            numeric_ocr_mode: NumericOcrMode::Accurate,
            bench_numeric_ocr: default_bench_numeric_ocr(),
            skill_wait_ms: default_skill_wait_ms(),
            card_wait_ms: default_card_wait_ms(),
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
    pub battle_hud: Option<BattleHudSnapshot>,
    pub plan_summary: Option<TurnPlanSummary>,
    pub story_progress: String,
    pub detail: String,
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
    pub(super) active_quest_is_main: bool,
    pub(super) roster: RosterCache,
    pub(super) roster_path: Option<PathBuf>,
    pub(super) ce_bank: CeTemplateBank,
    pub(super) current_quest: String,
    pub(super) field_servants: [i32; 3],
    pub(super) frontline_stats: [FormationSlotStats; 3],
    pub(super) picked_support_id: Option<i32>,
    pub(super) picked_support_stats: Option<(Option<u32>, Option<u32>, Option<[u32; 3]>)>,
    pub(super) formation_scans: u32,
    pub(super) formation_mc_checked: bool,
    pub(super) equipped_mystic_code: Option<(u32, u8)>,
    pub(super) last_turn_np_slots: Vec<usize>,
    pub(super) pending_skills: VecDeque<fgo_battle::SkillAction>,
    pub(super) last_skill_target: usize,
    pub(super) last_dispatched_skill: Option<(SkillKind, usize, usize)>,
    pub(super) skill_cd: [[u8; 3]; 3],
    pub(super) skill_ready_patches: [[Option<Vec<u8>>; 3]; 3],
    pub(super) master_skill_cd: [u8; 3],
    pub(super) modal_confirm_attempts: u32,
    pub(super) last_battle_hud: Option<BattleHudSnapshot>,
    pub(super) skills_planned: bool,
    pub(super) skill_replan_done: bool,
    pub(super) skills_cast_this_turn: bool,
    pub(super) turn_eval_report: Option<String>,
    pub(super) last_known_np: [i32; 3],
    pub(super) last_turn_stage: i32,
    pub(super) last_turn_enemy_hp: [i32; 3],
    pub(super) last_turn_pred_raw_dmg: i32,
    pub(super) last_turn_pred_eff_dmg: i32,
    pub(super) last_turn_ocr_total_dmg: Option<i32>,
    pub(super) last_turn_np_refund_est: Option<(usize, i32, i32)>,
    pub(super) pending_dmg_report: Option<String>,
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
    pub(super) map_cool: u32,
    pub(super) map_tap_attempts: u32,
    pub(super) map_recenter_attempts: u32,
    pub(super) last_progress_spot: Option<String>,
    pub(super) empty_progress_spots: HashSet<String>,
    pub(super) quest_tap_attempts: u32,
    pub(super) form_cool: u32,
    pub(super) support_scrolls: u32,
    pub(super) support_refreshes: u32,
    pub(super) support_class_attempts: u32,
    pub(super) anim_ocr_counter: u32,
    pub(super) fadein_debounced: bool,
    pub(super) last_planned_np: [i32; 3],
    pub(super) pre_attack_hougu_ready: Option<[bool; 3]>,
    pub(super) turn_sealed_np: [bool; 3],
    pub(super) pre_seal_cmd_cards: Vec<char>,
    pub(super) ocr_rois: OcrRoiConfig,
}

impl SceneRunner {
    pub fn new(detect: Detect, config: SceneConfig, support_cfg: SupportConfig) -> Self {
        #[cfg(target_os = "macos")]
        let support_ocr: Option<Box<dyn SupportOcr>> = Some(Box::new(NativeSupportOcr::new()));
        #[cfg(not(target_os = "macos"))]
        let support_ocr: Option<Box<dyn SupportOcr>> = None;

        let policy: Box<dyn BattlePolicy> = if config.use_lookahead {
            Box::new(LookaheadPolicy::new().with_auto_master_skill(config.auto_master_skill))
        } else {
            Box::new(HeuristicPolicy::new().with_auto_master_skill(config.auto_master_skill))
        };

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
            active_quest_is_main: false,
            roster: RosterCache::default(),
            roster_path: None,
            ce_bank: CeTemplateBank::default(),
            current_quest: "default".to_string(),
            field_servants: [0; 3],
            frontline_stats: Default::default(),
            picked_support_id: None,
            picked_support_stats: None,
            formation_scans: 0,
            formation_mc_checked: false,
            equipped_mystic_code: None,
            last_turn_np_slots: Vec::new(),
            pending_skills: VecDeque::new(),
            last_skill_target: 0,
            last_dispatched_skill: None,
            skill_cd: [[0; 3]; 3],
            skill_ready_patches: Default::default(),
            master_skill_cd: [0; 3],
            modal_confirm_attempts: 0,
            last_battle_hud: None,
            skills_planned: false,
            skill_replan_done: false,
            skills_cast_this_turn: false,
            turn_eval_report: None,
            last_known_np: [UNKNOWN; 3],
            last_turn_stage: 0,
            last_turn_enemy_hp: [0; 3],
            last_turn_pred_raw_dmg: 0,
            last_turn_pred_eff_dmg: 0,
            last_turn_ocr_total_dmg: None,
            last_turn_np_refund_est: None,
            pending_dmg_report: None,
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
            map_cool: 0,
            map_tap_attempts: 0,
            map_recenter_attempts: 0,
            last_progress_spot: None,
            empty_progress_spots: HashSet::new(),
            quest_tap_attempts: 0,
            form_cool: 0,
            support_scrolls: 0,
            support_refreshes: 0,
            support_class_attempts: 0,
            anim_ocr_counter: 0,
            fadein_debounced: false,
            last_planned_np: [UNKNOWN; 3],
            pre_attack_hougu_ready: None,
            turn_sealed_np: [false; 3],
            pre_seal_cmd_cards: Vec::new(),
            ocr_rois: OcrRoiConfig::default(),
        }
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
        self.quest_intel = QuestIntelBank::load(&path);
        self.quest_intel_path = Some(path);
        self
    }

    pub fn with_calibration_path(mut self, path: PathBuf) -> Self {
        self.calibration = BattleCalibration::load(&path);
        self.calibration_path = Some(path);
        self
    }

    fn update_calibration_from_last_turn(
        &mut self,
        after_wave: Option<(i32, [i32; 3])>,
        observed_np: Option<[i32; 3]>,
    ) {
        let before_sum: i32 = self.last_turn_enemy_hp.iter().filter(|&&h| h > 0).sum();
        let same_wave = after_wave.is_some_and(|(st, _)| st == self.last_turn_stage);
        let actual_eff = if same_wave {
            let after_sum: i32 = after_wave.unwrap().1.iter().filter(|&&h| h > 0).sum();
            (before_sum - after_sum).max(0)
        } else {
            0
        };
        if self.last_turn_np_slots.is_empty() && same_wave {
            self.calibration
                .observe_facecard_damage(actual_eff, self.last_turn_pred_eff_dmg);
        } else if self.last_turn_np_slots.len() == 1 {
            let slot = self.last_turn_np_slots[0];
            let sid = self.field_servants.get(slot).copied().unwrap_or(0);
            if let Some(tot) = self.last_turn_ocr_total_dmg {
                self.calibration
                    .observe_np_damage(sid, tot, self.last_turn_pred_raw_dmg);
            } else if same_wave && actual_eff > 0 {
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

    pub(super) fn active_mystic_code(&self) -> Option<(u32, u8)> {
        self.equipped_mystic_code.or_else(|| {
            self.roster
                .equipped_mystic_code(self.story_progress.active_account())
        })
    }

    pub(super) fn upcoming_max_hp(&self, stage_hint: i32) -> Option<i32> {
        self.quest_intel
            .upcoming_wave_max_hp(&self.current_quest, stage_hint)
    }

    pub(super) fn upcoming_waves_intel(&self, stage_hint: i32) -> Vec<[i32; 3]> {
        self.quest_intel
            .upcoming_waves(&self.current_quest, stage_hint)
    }

    pub fn tick(&mut self, device: &mut dyn DeviceIo) -> (TickResult, Option<RgbImage>) {
        let t0 = Instant::now();
        let frame = match device.screenshot() {
            Ok(im) => {
                self.device_errors = 0;
                im
            }
            Err(err) => {
                return (self.handle_device_error(device, &err.to_string(), t0), None);
            }
        };

        let allowed = self.state.allowed_screens();
        let mut screen = Screen::Unknown;
        let mut score: Option<f64> = None;
        let mut ocr_tap: Option<(i32, i32)> = None;
        let mut ocr_reason: Option<&'static str> = None;
        let mut ocr_boxes = Vec::new();

        // Layer 1: Fast pure-graphic combat probes (<3ms, zero OCR overhead during battle).
        if allowed.contains(&Screen::BattleSkill) {
            let atk = self.detect.hit(&frame, "attack");
            if atk.found() {
                screen = Screen::BattleSkill;
                score = Some(atk.score);
            }
        }
        if screen == Screen::Unknown
            && self.state == FlowState::InBattle(BattlePhase::AwaitingCommand)
            && allowed.contains(&Screen::BattleCommand)
            && self.detect.inspect_allowed(&frame, &[Screen::BattleCommand]).0
                == Screen::BattleCommand
        {
            screen = Screen::BattleCommand;
        }

        // During `Battle:Anim`, Layer 1 `attack` probe already ran (<3ms). Throttle full-frame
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

        // Layer 2: Single-pass Vision OCR classifier for all text-bearing screens
        // (Network, ApEmpty, Dialog, Story, Support, Formation, QuestDetail, Defeat, Result).
        if screen == Screen::Unknown && run_heavy_probes {
            ocr_boxes = ocr_image(&frame);
            if let Some(hit) = classify_ocr_boxes(&ocr_boxes, allowed) {
                screen = hit.screen;
                ocr_tap = hit.tap;
                ocr_reason = Some(hit.reason);
            }
        }

        // Layer 3: Graphic/icon fallback (BattleCommand from Init, StoryMap, Home, QuestDetail,
        // and non-macOS template fallback when Vision OCR is unavailable).
        if screen == Screen::Unknown && run_heavy_probes {
            let (tmpl_screen, hits) = self.detect.inspect_allowed(&frame, allowed);
            // Guard against cutscene/fade-in false positives when resynced to `Init`:
            // always require the command-phase bottom-right `返回`/`BACK` button before
            // accepting `BattleCommand` from `Init` (even when `ocr_boxes` is empty).
            let reject_init_cmd = tmpl_screen == Screen::BattleCommand
                && self.state == FlowState::Init
                && !has_command_back_button(&ocr_boxes);
            if !reject_init_cmd {
                screen = tmpl_screen;
                score = hits
                    .values()
                    .filter(|h| h.found())
                    .map(|h| h.score)
                    .min_by(|a, b| a.total_cmp(b));
            }
        }

        self.n += 1;
        if self.last_screen == Some(screen) {
            self.streak += 1;
        } else {
            self.streak = 1;
            self.last_screen = Some(screen);
        }
        // Stop screens evaluated before actions.
        let mut stop = if screen == Screen::Unknown {
            self.advance_unknown_counters(&ocr_boxes)
        } else {
            self.unknown_streak = 0;
            self.loading_streak = 0;
            self.state = self.state.on_screen(screen);
            match screen {
                Screen::ApEmpty => Some("ap_empty".to_string()),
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
            && (self.streak == 1 || self.streak % 5 == 0 || stop.is_some())
        {
            let tmpl_diag = self.detect.diagnose_unknown(&frame);
            let ocr_diag = summarize_ocr_boxes(&ocr_boxes, 8);
            detail = if ocr_diag.is_empty() {
                tmpl_diag
            } else {
                format!("{ocr_diag} | {tmpl_diag}")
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
            let is_modal_step = matches!(
                act_name.as_str(),
                "skill_confirm"
                    | "skill_cancel"
                    | "skill_select_ally"
                    | "dispatch_skill"
                    | "dispatch_master_skill"
            );
            if is_modal_step {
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
                let upcoming = self.upcoming_max_hp(1);
                let upcoming_w = self.upcoming_waves_intel(1);
                let rt = self.frontline_runtime_stats();
                let vision = FrameBattleVision::new(
                    &self.detect,
                    &frame,
                    &self.ocr_rois,
                    self.field_servants,
                    rt,
                    self.skill_cd,
                    upcoming,
                    upcoming_w,
                );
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
                battle_hud,
                plan_summary,
                story_progress: self.story_progress.summary_label(),
                detail,
            },
            Some(frame),
        )
    }

    pub(super) fn advance_unknown_counters(&mut self, ocr_boxes: &[OcrBox]) -> Option<String> {
        if is_loading_or_battle_transition(ocr_boxes) {
            self.loading_streak += 1;
            self.unknown_streak = 0;
            if self.loading_streak >= LOADING_STOP_LIMIT {
                return Some("unknown_limit".to_string());
            }
            return None;
        }
        self.unknown_streak += 1;
        if self.state != FlowState::Init
            && self.unknown_streak >= self.state.unknown_resync_threshold()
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
            battle_hud: None,
            plan_summary: None,
            story_progress: self.story_progress.summary_label(),
            detail: format!("err={msg}"),
        }
    }

    pub(super) fn remember(&mut self, screen: Screen) {
        if screen != Screen::Home {
            self.home_cool = 0;
            self.home_scrolls = 0;
        }
        if screen != Screen::StoryMap {
            self.map_cool = 0;
            self.map_tap_attempts = 0;
        }
        if screen != Screen::Formation {
            self.form_cool = 0;
            self.formation_mc_checked = false;
        }
        if matches!(
            screen,
            Screen::Home | Screen::StoryMap | Screen::QuestDetail | Screen::Support | Screen::Result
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
                | Screen::EmptySpot
        ) {
            self.quest_tap_attempts = 0;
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
            self.last_progress_spot = None;
            self.empty_progress_spots.clear();
        }
        if screen == Screen::Home {
            self.last_progress_spot = None;
            self.empty_progress_spots.clear();
        }
        if !matches!(
            screen,
            Screen::Support | Screen::Dialog | Screen::Banner | Screen::Unknown
        ) {
            self.support_scrolls = 0;
            self.support_refreshes = 0;
            self.support_class_attempts = 0;
        }

        // Transient overlays and black animation frames inside a fight preserve policy state.
        if matches!(
            screen,
            Screen::Dialog
                | Screen::Banner
                | Screen::FriendRequest
                | Screen::Network
                | Screen::Unknown
        ) {
            return;
        }
        if matches!(screen, Screen::Result | Screen::Home) {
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
            self.turn_eval_report = None;
            self.last_known_np = [UNKNOWN; 3];
            if screen != Screen::Result {
                self.last_turn_pred_raw_dmg = 0;
                self.last_turn_pred_eff_dmg = 0;
                self.last_turn_ocr_total_dmg = None;
                self.last_turn_np_refund_est = None;
                self.pending_dmg_report = None;
            }
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.skill_cd = [[0; 3]; 3];
            self.skill_ready_patches = Default::default();
            self.master_skill_cd = [0; 3];
            self.modal_confirm_attempts = 0;
            self.last_battle_hud = None;
            self.turn_opened = false;
            self.seen_setup = false;
            self.field_servants = [0; 3];
            self.picked_support_id = None;
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.pre_seal_cmd_cards.clear();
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
            self.turn_eval_report = None;
            self.last_known_np = [UNKNOWN; 3];
            self.last_turn_pred_raw_dmg = 0;
            self.last_turn_pred_eff_dmg = 0;
            self.last_turn_ocr_total_dmg = None;
            self.last_turn_np_refund_est = None;
            self.pending_dmg_report = None;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.skill_cd = [[0; 3]; 3];
            self.skill_ready_patches = Default::default();
            self.master_skill_cd = [0; 3];
            self.modal_confirm_attempts = 0;
            self.last_battle_hud = None;
            self.turn_opened = false;
            self.field_servants = [0; 3];
            self.picked_support_id = None;
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.pre_seal_cmd_cards.clear();
        } else if screen == Screen::BattleCommand {
            self.skills_done = false;
            self.skills_planned = false;
            self.skill_replan_done = false;
            self.skills_cast_this_turn = false;
            self.turn_eval_report = None;
            self.pending_skills.clear();
            self.last_skill_target = 0;
            self.last_dispatched_skill = None;
            self.modal_confirm_attempts = 0;
            self.turn_opened = false;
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
    ) -> Result<(String, Option<(i32, i32)>, Option<String>, String), fgo_device::DeviceError>
    {
        if matches!(
            screen,
            Screen::QuestDetail | Screen::Support | Screen::Formation
        ) {
            self.seen_setup = true;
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
                            "上次执行" | "无战斗" | "主线关卡" | "主线" | "Main Quest" | "消耗" | "任务进行度"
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
                warn!(max_turns = self.config.max_turns, "battle turn limit reached");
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
            // Sync per-account owned servant profiles (backfill mid-battle starts, or bind Formation stats).
            {
                let acct = self.story_progress.active_account().to_string();
                let mut roster_dirty = false;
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
            self.sync_skill_states_from_frame(frame);

            let stage = ocr_stage_pair_roi(frame, self.ocr_rois.stage_pair).0;
            let rt = self.frontline_runtime_stats();
            let upcoming = self.upcoming_max_hp(stage);
            let upcoming_w = self.upcoming_waves_intel(stage);
            let active_mc = self.active_mystic_code();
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
            .with_fallback_np(self.last_known_np)
            .with_mystic_code(active_mc, self.master_skill_cd)
            .with_calibration(&self.calibration);
            let enemy_hp = [
                vision.get_enemy_hp(0),
                vision.get_enemy_hp(1),
                vision.get_enemy_hp(2),
            ];
            let observed_np = [
                vision.get_field_servant_np(0),
                vision.get_field_servant_np(1),
                vision.get_field_servant_np(2),
            ];
            self.policy.begin_turn(&vision, self.battle_turn);
            drop(vision);

            let stage_total = ocr_stage_pair_roi(frame, self.ocr_rois.stage_pair).1;
            self.quest_intel
                .record_wave(&self.current_quest, stage, stage_total, enemy_hp);
            // Compare previous turn's predicted damage against observed HP delta / `总伤害` OCR,
            // and update online Adaptive MPC calibration before skill planning runs.
            if self.last_turn_pred_raw_dmg > 0 {
                let mut report = format_damage_check(
                    self.last_turn_pred_raw_dmg,
                    self.last_turn_pred_eff_dmg,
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
                self.pending_dmg_report = Some(report);
                self.last_turn_pred_raw_dmg = 0;
                self.last_turn_pred_eff_dmg = 0;
                self.last_turn_ocr_total_dmg = None;
            }
            if let Some(reason) = self.policy.take_stop() {
                return Ok((reason.clone(), None, Some(reason), String::new()));
            }
            self.pre_attack_hougu_ready = None;
            self.turn_sealed_np = [false; 3];
            self.pre_seal_cmd_cards.clear();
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
                if ocr_reason == Some("ocr_dialog_box_full") {
                    let preview = summarize_ocr_boxes(ocr_boxes, 4);
                    return Ok((
                        "box_full".into(),
                        None,
                        Some("box_full".into()),
                        format!("ocr_dialog_box_full {preview}"),
                    ));
                }
                if ocr_reason == Some("ocr_dialog_reward")
                    && self.streak == 1
                    && self.active_quest_is_main
                    && !self.phase_advanced_this_quest
                {
                    self.story_progress.advance_phase();
                    self.phase_advanced_this_quest = true;
                    self.active_quest_is_main = false;
                }
                if let Some(pos) = ocr_tap.or_else(|| self.detect.find_confirm(frame)) {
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
                let pos = ocr_tap.unwrap_or((330, 610));
                device.tap(pos.0, pos.1)?;
                Ok((
                    "decline_friend".into(),
                    Some(pos),
                    None,
                    ocr_reason.unwrap_or("ocr_friend_request").into(),
                ))
            }
            Screen::EmptySpot => {
                self.phase_advanced_this_quest = false;
                self.active_quest_is_main = false;
                let blacklisted = if let Some(spot) = self.last_progress_spot.take() {
                    self.empty_progress_spots.insert(spot.clone());
                    Some(spot)
                } else {
                    None
                };
                if self.streak > 1 && (self.streak - 1) % 3 != 0 {
                    return Ok(("wait".into(), None, None, "empty_spot_cooldown".into()));
                }
                let pos = ocr_tap.unwrap_or((95, 42));
                device.tap(pos.0, pos.1)?;
                let reason = ocr_reason.unwrap_or("ocr_empty_spot_close");
                let detail = match blacklisted {
                    Some(spot) => format!("{reason} blacklisted={spot}"),
                    None => reason.into(),
                };
                Ok(("close_empty_spot".into(), Some(pos), None, detail))
            }
            Screen::Story => {
                let pos = if self.streak >= STORY_SWITCH_AFTER {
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
                let name = if self.streak >= STORY_SWITCH_AFTER {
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
                            if let Some(np_lv) =
                                ocr_boxes.iter().find_map(|b| parse_np_banner_level(&b.text))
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
                    return Ok(("wait".into(), None, None, String::new()));
                }
                if self.battle_turn > 0 && (self.streak <= 3 || self.streak == 6 || self.streak == 10)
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
                } else {
                    Ok(("unknown_close_miss".into(), None, None, String::new()))
                }
            }
            Screen::Home => {
                // Guard: close bottom menu drawer if accidentally opened.
                if let Some(pos) = find_home_menu_close_in_ocr(ocr_boxes) {
                    if self.home_cool > 0 {
                        self.home_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    return Ok((
                        "close_home_menu".into(),
                        Some(pos),
                        None,
                        "ocr_home_menu_close".into(),
                    ));
                }

                // Lookup target in right-side chapter list: full-frame OCR first, then focused
                // chapter-list ROI OCR if missed (eliminates left-side servant/HUD clutter).
                let mut chapter_next = find_chapter_next_in_ocr(ocr_boxes);
                let mut chapter_named = self.story_progress.find_target_chapter_in_home_ocr(ocr_boxes);
                let mut roi_boxes: Vec<OcrBox> = Vec::new();
                if chapter_next.is_none() && chapter_named.is_none() {
                    let (rx0, ry0, rx1, ry1) = HOME_CHAPTER_LIST_ROI;
                    roi_boxes = ocr_roi(frame, rx0, ry0, rx1, ry1, 1);
                    chapter_next = find_chapter_next_in_ocr(&roi_boxes);
                    chapter_named = self.story_progress.find_target_chapter_in_home_ocr(&roi_boxes);
                }

                if let Some((x, y)) = chapter_next {
                    if self.home_cool > 0 {
                        self.home_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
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
                    if self.home_cool > 0 {
                        self.home_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.home_cool = TAP_COOLDOWN;
                    device.tap(pos.0, pos.1)?;
                    Ok((
                        "open_chapter".into(),
                        Some(pos),
                        None,
                        format!("ocr_chapter_name={label}"),
                    ))
                } else if let Some((x, y)) = self.detect.find_chapter_next(frame) {
                    if self.home_cool > 0 {
                        self.home_cool -= 1;
                        return Ok(("wait".into(), None, None, String::new()));
                    }
                    self.home_cool = TAP_COOLDOWN;
                    let ty = (y + CHAPTER_TAP_DY).min(LOGIC_HEIGHT as i32 - 1);
                    device.tap(x, ty)?;
                    Ok((
                        "open_chapter".into(),
                        Some((x, ty)),
                        None,
                        format!("tmpl_chapter_next=({x},{y})"),
                    ))
                } else if self.home_cool > 0 {
                    self.home_cool -= 1;
                    Ok(("wait".into(), None, None, String::new()))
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
                } else if self.home_scrolls < MAX_HOME_SCROLLS && self.streak < HOME_STUCK_AFTER {
                    let (y1, y2, dir) = if self.home_scrolls < HOME_SCROLL_DOWN_LIMIT {
                        (520, 220, "down")
                    } else {
                        (220, 520, "up")
                    };
                    device.swipe(900, y1, 900, y2, 350)?;
                    self.home_scrolls += 1;
                    self.home_cool = TAP_COOLDOWN;
                    Ok((
                        "home_scroll".into(),
                        None,
                        None,
                        format!("dir={dir} scroll={}/{MAX_HOME_SCROLLS}", self.home_scrolls),
                    ))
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
                    Ok(("home_stuck".into(), None, Some("home_stuck".into()), preview))
                }
            }
            Screen::StoryMap => {
                self.phase_advanced_this_quest = false;
                self.story_progress.sync_from_map_ocr(ocr_boxes);
                let anchor = find_next_arrow_in_ocr(ocr_boxes)
                    .or_else(|| self.detect.find_next_node(frame))
                    .or_else(|| {
                        if self.streak >= 3 {
                            self.detect.find_next_node_tip(frame)
                        } else {
                            None
                        }
                    });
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

                    let (tap_pos, detail) = if let Some((pos, node_name)) =
                        pick_map_node_from_boxes((ax, ay), &local_boxes)
                    {
                        self.story_progress.sync_from_map_node_name(&node_name);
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
                    self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                    device.tap(tap_pos.0, tap_pos.1)?;
                    Ok(("tap_next".into(), Some(tap_pos), None, detail))
                } else if self.streak >= 4 {
                    let tier3_spot = self
                        .story_progress
                        .find_target_spot_in_map_ocr(ocr_boxes)
                        .filter(|(_, name)| !self.empty_progress_spots.contains(name));
                    if let Some((tap_pos, spot_name)) = tier3_spot {
                        if self.map_cool > 0 {
                            self.map_cool -= 1;
                            return Ok(("wait".into(), None, None, String::new()));
                        }
                        self.map_cool = TAP_COOLDOWN;
                        self.active_quest_is_main = true;
                        self.map_recenter_attempts = 0;
                        self.map_tap_attempts = self.map_tap_attempts.saturating_add(1);
                        self.last_progress_spot = Some(spot_name.clone());
                        device.tap(tap_pos.0, tap_pos.1)?;
                        Ok((
                            "tap_progress_spot".into(),
                            Some(tap_pos),
                            None,
                            format!("progress_spot={spot_name}"),
                        ))
                    } else if self.streak >= MAP_RECENTER_AFTER {
                        if self.map_recenter_attempts >= MAX_MAP_RECENTER_ATTEMPTS {
                            return Ok((
                                "map_stuck".into(),
                                None,
                                Some("map_stuck".into()),
                                format!("recenter_attempts={}", self.map_recenter_attempts),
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
                                "exit=管理室 attempt={}/{}",
                                self.map_recenter_attempts, MAX_MAP_RECENTER_ATTEMPTS
                            ),
                        ))
                    } else {
                        Ok(("wait".into(), None, None, String::new()))
                    }
                } else {
                    Ok(("wait".into(), None, None, String::new()))
                }
            }
            Screen::QuestDetail => {
                self.phase_advanced_this_quest = false;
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
                    .map(|(p, _)| p);
                let base_tap = self
                    .detect
                    .find_quest(frame)
                    .map(|(x, y)| (x, (y + QUEST_TAP_DY).min(LOGIC_HEIGHT as i32 - 1)))
                    .or(ocr_tap);
                let tap = match self.quest_tap_attempts {
                    0 => progress_tap.or(base_tap),
                    1 => base_tap
                        .map(|(x, ty)| ((x - 160).max(560), ty))
                        .or(progress_tap),
                    2 => base_tap.map(|(x, ty)| {
                        ((x - 120).max(560), (ty + 135).min(LOGIC_HEIGHT as i32 - 80))
                    }),
                    _ => ocr_tap.or_else(|| {
                        base_tap.map(|(x, ty)| {
                            ((x - 160).max(560), (ty + 70).min(LOGIC_HEIGHT as i32 - 80))
                        })
                    }),
                };
                if let Some((x, ty)) = tap {
                    self.quest_tap_attempts += 1;
                    device.tap(x, ty)?;
                    self.state = FlowState::SelectingSupport;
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
            Screen::Support => self.step_support(frame, device),
            Screen::Formation => {
                if self.form_cool > 0 {
                    self.form_cool -= 1;
                    return Ok(("wait".into(), None, None, String::new()));
                }
                if let Some(pos) = ocr_tap.or_else(|| self.detect.find_start(frame)) {
                    if self.formation_scans == 0 {
                        self.frontline_stats = Default::default();
                    }
                    let sample = read_frontline_stats_with_ce(frame, &self.ce_bank);
                    for i in 0..3 {
                        self.frontline_stats[i].merge_sample(&sample[i]);
                        if self.frontline_stats[i].is_support {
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
                    self.formation_scans += 1;

                    let missing_owned_skills = self.frontline_stats.iter().any(|s| {
                        !s.is_support && s.level.is_some() && s.skills.is_none()
                    });
                    if missing_owned_skills && self.formation_scans < 3 {
                        let summary = format!(
                            "scan={}/3 front=[{}, {}, {}]",
                            self.formation_scans,
                            self.frontline_stats[0].compact_label(),
                            self.frontline_stats[1].compact_label(),
                            self.frontline_stats[2].compact_label(),
                        );
                        return Ok(("formation_scan".into(), None, None, summary));
                    }

                    let acct = self.story_progress.active_account().to_string();
                    let mut cache_updated = false;
                    for s in &self.frontline_stats {
                        if self.roster.record_slot_for(&acct, s) {
                            cache_updated = true;
                        }
                    }
                    if cache_updated {
                        if let Some(path) = &self.roster_path {
                            let _ = self.roster.save(path);
                        }
                    }

                    let mut mc_note = String::new();
                    if self.config.auto_switch_mystic_code && !self.formation_mc_checked {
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
                    if ocr_reason == Some("ocr_result_chapter_clear") {
                        self.story_progress.advance_chapter();
                        self.phase_advanced_this_quest = true;
                    } else if self.active_quest_is_main
                        && !self.phase_advanced_this_quest
                        && matches!(ocr_reason, Some("ocr_result_title" | "ocr_result_panel"))
                    {
                        self.story_progress.advance_phase();
                        self.phase_advanced_this_quest = true;
                        self.active_quest_is_main = false;
                    }
                }
                let pos = if let Some(p) = ocr_tap {
                    p
                } else if self.streak % 2 == 1 {
                    (1105, 650)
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
