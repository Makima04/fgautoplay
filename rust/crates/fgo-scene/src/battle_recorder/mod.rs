//! Manual battle trajectory recorder, offline semantic action reconstructor, and
//! Human-vs-AI shadow strategy analyzer (`artifacts/recordings/<session_id>/`).

pub mod analyze;
pub mod capture;
pub mod external;
pub mod reconstruct;
pub mod types;

#[cfg(test)]
mod tests;

use std::io;
use std::path::Path;

use fgo_detect::Detect;

use crate::formation::{CeTemplateBank, RosterCache};
use crate::ocr_rois::OcrRoiConfig;

pub use analyze::{RecordedTurnVision, analyze_and_export_session, analyze_turn, render_markdown_report};
pub use capture::{LiveRecorderEvent, LiveRecordingConfig, spawn_live_recorder};
pub use external::{
    export_session_to_fga, import_external_strategy, script_to_recorded_session,
    session_to_external_script,
};
pub use reconstruct::{
    ClassifiedTap, FoldedTurn, TapScreenKind, classify_pre_tap_frame, compute_turn_outcome,
    extract_turn_state_from_frames, fold_classified_taps, hit_ally_target_modal,
    hit_attack_button, hit_command_back, hit_command_card, hit_enemy_target, hit_master_drawer,
    hit_master_skill, hit_servant_skill, identify_field_servant_slot, reconstruct_session,
    tap_markers_for_turn,
};
pub use types::{
    KeyframeKind, RECORDING_FORMAT_VERSION, RawRecordingManifest, RawTapEvent,
    RecordedBattleSession, RecordedEnemyState, RecordedHand, RecordedServantState, RecordedTurn,
    RecordedTurnOutcome, RecordedTurnState, RecordingSessionSummary, SemanticAction,
    SessionSource, ShadowAiComparison, TurnKeyframeMeta, delete_recorded_session,
    format_cst_compact,
    format_cst_pretty, list_recorded_sessions, load_raw_manifest, load_recorded_session,
    recordings_root, save_raw_manifest, save_recorded_session,
};

/// One-shot convenience pipeline: reconstruct raw frames + taps into structured turns,
/// run Human-vs-AI shadow evaluation (`BattleSimEnv` + `LookaheadPolicy` + `MCTS`),
/// and write both `session.json` and `report.md` into `session_dir`.
pub fn reconstruct_and_analyze_session(
    session_dir: &Path,
    detect: &Detect,
    ocr_rois: &OcrRoiConfig,
    ce_bank: Option<&CeTemplateBank>,
    roster: Option<&RosterCache>,
    run_mcts: bool,
) -> io::Result<(RecordedBattleSession, String)> {
    let mut session = reconstruct_session(session_dir, detect, ocr_rois, ce_bank, roster)?;
    let report = analyze_and_export_session(session_dir, &mut session, roster, run_mcts)?;
    Ok((session, report))
}
