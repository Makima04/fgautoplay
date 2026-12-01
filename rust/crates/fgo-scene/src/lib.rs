pub mod formation;
pub mod fsm;
pub mod loop_runner;
pub mod mystic_code;
pub mod ocr_rois;
pub mod ocr_screen;
pub mod pixel_digits;
pub mod quest_intel;
pub mod story_progress;
pub mod support;
pub mod vision_ocr;

pub use fgo_battle::TurnPlanSummary;
pub use formation::{
    CeTemplateBank, FormationSlotStats, OwnedMysticCode, RosterCache, RosterEntry,
    read_frontline_stats, read_frontline_stats_with_ce,
};
pub use fsm::{BattlePhase, FlowState};
pub use loop_runner::{
    DEFAULT_DEVICE_ERROR_LIMIT, DEFAULT_INTERVAL_MS, DEFAULT_MAX_TURNS, DEFAULT_UNKNOWN_LIMIT,
    SceneConfig, SceneRunner, TickResult,
};
pub use mystic_code::{
    MasterEquipPanel, MysticCodeScanResult, equip_mystic_code_from_formation,
    is_master_equip_screen, read_master_equip_panel, scan_owned_mystic_codes,
};
pub use ocr_rois::{OcrRoiConfig, RoiTarget};
pub use quest_intel::{QuestIntelBank, QuestRecord, WaveIntel};
pub use story_progress::{AccountProgress, MainChapter, MainQuestEntry, StoryProgressTracker};
pub use support::{
    SupportConfig, SupportOcr, SupportRow, normalize_servant_name, servant_name_matches,
};
pub use vision_ocr::{
    NativeSupportOcr, NumericOcrMode, OcrBox, benchmark_numeric_ocr, ocr_image, ocr_roi,
};
