//! Screen enum and SceneLoop priority order.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Screen {
    Network,
    ApEmpty,
    Dialog,
    Banner,
    Story,
    Movie,
    Loading,
    BattleSkill,
    BattleCommand,
    BattleAnim,
    Defeat,
    Result,
    FriendRequest,
    Support,
    Formation,
    ChaldeaGate,
    QuestDetail,
    EmptySpot,
    StoryMap,
    Home,
    Unknown,
}

impl Screen {
    pub fn as_str(self) -> &'static str {
        match self {
            Screen::Network => "NETWORK",
            Screen::ApEmpty => "AP_EMPTY",
            Screen::Dialog => "DIALOG",
            Screen::Banner => "BANNER",
            Screen::Story => "STORY",
            Screen::Movie => "MOVIE",
            Screen::Loading => "LOADING",
            Screen::BattleSkill => "BATTLE_SKILL",
            Screen::BattleCommand => "BATTLE_COMMAND",
            Screen::BattleAnim => "BATTLE_ANIM",
            Screen::Defeat => "DEFEAT",
            Screen::Result => "RESULT",
            Screen::FriendRequest => "FRIEND_REQUEST",
            Screen::Support => "SUPPORT",
            Screen::Formation => "FORMATION",
            Screen::ChaldeaGate => "CHALDEA_GATE",
            Screen::QuestDetail => "QUEST_DETAIL",
            Screen::EmptySpot => "EMPTY_SPOT",
            Screen::StoryMap => "STORY_MAP",
            Screen::Home => "HOME",
            Screen::Unknown => "UNKNOWN",
        }
    }
}

/// First hit wins. Exact template-matched menu screens (`Support`, `Formation`, `QuestDetail`)
/// are evaluated before the heuristic `BattleCommand` detector so blue Support cards can never
/// hijack the Support screen as an Arts command hand.
pub const SCREEN_PRIORITY: &[Screen] = &[
    Screen::Network,
    Screen::ApEmpty,
    Screen::FriendRequest,
    Screen::Dialog,
    Screen::Banner,
    Screen::Story,
    Screen::Movie,
    Screen::BattleSkill,
    Screen::Support,
    Screen::Formation,
    Screen::ChaldeaGate,
    Screen::QuestDetail,
    Screen::EmptySpot,
    Screen::BattleCommand,
    Screen::BattleAnim,
    Screen::Defeat,
    Screen::Result,
    Screen::StoryMap,
    Screen::Home,
    Screen::Loading,
];

pub const UNIMPLEMENTED: &[Screen] = &[Screen::Network, Screen::BattleAnim];
