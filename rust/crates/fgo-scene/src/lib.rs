pub mod account_switch;
pub mod auto_raise;
pub mod battle_recorder;
mod card_owner;
pub mod cn_field;
pub mod ce_bomb;
pub mod ephemeral_login;
mod field_identity;
pub mod formation;
pub mod fsm;
pub mod liveness;
pub mod loop_runner;
pub mod mystic_code;
pub mod ocr_rois;
pub mod ocr_screen;
mod ocr_utils;
pub mod operation;
pub mod ops;
pub mod pipeline;
pub mod pixel_digits;
pub mod quest_intel;
pub mod quest_planner;
pub mod regression_pack;
pub mod roster_scanner;
pub mod run_record;
pub mod screen_graph;
pub mod story_progress;
pub mod support;
pub mod support_ocr;
pub mod vision_ocr;

pub use account_switch::{
    AccountSwitchResult, DROPDOWN_DELETE_GUARD_X, find_login_history_dropdown_toggle,
    find_modal_login_button, find_return_title_button, find_return_title_confirm_yes,
    find_saved_account_row, find_welcome_switch_button, is_credential_or_captcha_screen,
    is_login_dropdown_expanded, is_login_history_modal, list_cached_account_names,
    switch_account_in_game,
};
pub use ephemeral_login::{
    EphemeralLoginInput, LoginEvent, find_agreement_checkbox, find_agreement_confirm_button,
    find_get_sms_button, find_password_account_field, find_password_login_tab,
    find_password_secret_field, find_sdk_submit_button, find_sms_code_field, find_sms_login_tab,
    find_sms_phone_field, find_switch_other_account_button, is_bilibili_password_form,
    is_bilibili_sms_form, is_captcha_challenge, login_with_ephemeral_credentials,
};
pub use auto_raise::{
    AutoRaiseConfig, AutoRaiseOp, AutoRaiseStage, AutoRaiseStopReason, AutoRaiseTarget, EnhanceDb,
    EnhanceItemCost, EnhanceStageCost, MaterialGap, MaterialPreviewRow, ServantEnhanceRecord,
    ServantRaiseOutcome, ServantRaiseReport,
};
pub use ce_bomb::{
    CeBombBaseMode, CeBombConfig, CeBombOp, CeBombPhase, CeBombStage, CeBombStopReason,
};
pub use battle_recorder::{
    KeyframeKind, LiveRecorderEvent, LiveRecordingConfig, RawRecordingManifest, RawTapEvent,
    RecordedBattleSession, RecordedEnemyState, RecordedHand, RecordedServantState, RecordedTurn,
    RecordedTurnOutcome, RecordedTurnState, RecordingSessionSummary, SemanticAction,
    SessionSource, ShadowAiComparison, TurnKeyframeMeta, analyze_and_export_session,
    delete_recorded_session, export_session_to_fga, format_cst_pretty, import_external_strategy,
    list_recorded_sessions, load_recorded_session, reconstruct_and_analyze_session,
    recordings_root, render_markdown_report, script_to_recorded_session,
    session_to_external_script, spawn_live_recorder, tap_markers_for_turn,
};
pub use fgo_battle::{
    TurnPlanSummary, describe_battle_script, find_exact_profile, grants_solemn_defense_np,
};
pub use formation::{
    AccountServantProfile, CeTemplateBank, FormationSlotStats, OwnedMysticCode, RosterCache,
    RosterEntry, SoloAnchorFormationAction, read_frontline_stats, read_frontline_stats_with_ce,
};
pub use fsm::{BattlePhase, ChaldeaGateScope, DialogScope, FlowState, PostBattlePhase, QuestNavMode};
pub use liveness::{
    LivenessReport, LivenessTracker, MAX_ACTIVE_CUTSCENE_TICKS, has_bottom_subtitle,
    has_cinema_letterbox, has_menu_or_button_ui, is_structured_ui,
};
pub use loop_runner::{
    DEFAULT_DEVICE_ERROR_LIMIT, DEFAULT_INTERVAL_MS, DEFAULT_MAX_TURNS, DEFAULT_UNKNOWN_LIMIT,
    SceneConfig, SceneRunner, TickResult, TickTimings,
};
pub use mystic_code::{
    MasterEquipPanel, MysticCodeScanResult, equip_mystic_code_from_formation,
    is_master_equip_screen, read_master_equip_panel, scan_owned_mystic_codes,
    scan_owned_mystic_codes_with_cancel,
};
pub use ocr_rois::{
    OcrRoiConfig, RoiTarget, benchmark_numeric_ocr, read_battle_numeric_hud_batched,
};
pub use operation::{
    ApRecoveryOp, ApplePolicy, GotoScreenOp, OperationGuard, OperationRoundResult,
};
pub use ops::{
    ScrollDecision, ScrollDir, ScrollListConfig, ScrollListOp, SettleGate, SettleStatus,
    roi_has_visual_content, roi_mean_abs_diff,
};
pub use pipeline::{
    PipelineConfig, PipelineRunner, PipelineSummary, PipelineTaskKind, PipelineTaskSpec,
};
pub use quest_intel::{QuestIntelBank, QuestRecord, QuestTactic, WaveIntel};
pub use quest_planner::{BattlePlan, MIN_READY_SERVANT_LEVEL, QuestPhysics, plan_quest_strategy};
pub use roster_scanner::{
    DexCellObservation, DexCellState, DexScanResult, FormationSubstituteOutcome, RosterScanResult,
    ensure_required_servants_in_formation, is_formation_screen, is_servant_list_screen,
    scan_account_servants, scan_servant_dex,
};
pub use regression_pack::{
    RegressionMeta, RegressionSample, export_regression_pack, load_regression_pack,
};
pub use run_record::{
    RunRecordStore, TaskRunRecord, TaskRunStatus, fgo_cn_game_day, now_unix_secs,
};
pub use screen_graph::{NavAction, NavEdge, NavScreen, NavStep, ScreenGraph, classify_nav_screen};
pub use story_progress::{AccountProgress, MainChapter, MainQuestEntry, StoryProgressTracker};
pub use support::{
    SupportConfig, SupportOcr, SupportRow, class_id_to_support_tab, normalize_servant_name,
    resolve_support_alias_and_class, servant_name_matches,
};
pub use support_ocr::NativeSupportOcr;
pub use vision_ocr::{
    BattleNumericHudOcr, NumericOcrMode, OcrBox, ocr_image, ocr_image_accurate_en,
    ocr_image_logical, ocr_roi, ocr_roi_logical, ocr_rois_logical_batched,
};
