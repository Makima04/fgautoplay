//! Composable, closed-loop automation primitives shared across `SceneRunner`, `AutoRaiseOp`,
//! and `PipelineRunner`.

pub mod scroll_list;
pub mod settle;

pub use scroll_list::{ScrollDecision, ScrollDir, ScrollListConfig, ScrollListOp};
pub use settle::{SettleGate, SettleStatus, roi_has_visual_content, roi_mean_abs_diff};
