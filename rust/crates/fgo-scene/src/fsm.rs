//! Explicit Finite State Machine (FSM) governing the FGO quest & battle lifecycle.
//!
//! Instead of running a stateless classifier over all 16 screens on every frame, each
//! `FlowState` declares the exact subset of `Screen`s that are legally reachable next.
//! This structurally eliminates cross-phase false positives (such as Support list cards
//! triggering `BattleCommand`, or NP animations triggering menu screens) and provides
//! clean animation timeouts + automatic resync to `FlowState::Init` on unexpected screens.

use fgo_detect::Screen;
use serde::{Deserialize, Serialize};

/// Top-level quest navigation mode governing Home / Chaldea Gate / Map / QuestDetail behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestNavMode {
    /// Default: Main Story auto-push (`下一个`, `story_progress.json`, rejects Free/Interlude spots).
    #[default]
    MainStory,
    /// Chaldea Gate auto-clear: clears unlocked Rank-Up (`强化任务`) and/or Interlude (`幕间物语`) quests.
    ChaldeaGate,
    /// Targeted Free/Event Quest farming: selects a specific quest by keyword (or starts in-place
    /// from Support/Formation), repeats via `连续出击` + AP refill, and supports explicit support servant search.
    FreeFarm,
}

impl QuestNavMode {
    pub fn label(self) -> &'static str {
        match self {
            QuestNavMode::MainStory => "主线推进",
            QuestNavMode::ChaldeaGate => "迦勒底之门清本",
            QuestNavMode::FreeFarm => "指定周回",
        }
    }
}

/// Which quest categories to clear inside `迦勒底之门` when `QuestNavMode::ChaldeaGate` is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChaldeaGateScope {
    /// Clear Rank-Up (`强化任务`) first (flat list, no map jump), then Interlude (`幕间物语`).
    #[default]
    Both,
    /// Only Interlude (`幕间物语`).
    InterludeOnly,
    /// Only Rank-Up Quest (`强化任务`).
    RankUpOnly,
}

impl ChaldeaGateScope {
    pub fn label(self) -> &'static str {
        match self {
            ChaldeaGateScope::Both => "强化 + 幕间",
            ChaldeaGateScope::InterludeOnly => "仅幕间物语",
            ChaldeaGateScope::RankUpOnly => "仅强化任务",
        }
    }

    pub fn includes_rank_up(self) -> bool {
        matches!(self, ChaldeaGateScope::Both | ChaldeaGateScope::RankUpOnly)
    }

    pub fn includes_interlude(self) -> bool {
        matches!(self, ChaldeaGateScope::Both | ChaldeaGateScope::InterludeOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BattlePhase {
    /// Entering a battle turn; planning servant & master skills.
    SkillPlanning,
    /// Dispatching planned skills one by one and resolving confirm/target modals.
    SkillDispatching,
    /// `ATTACK` was tapped; waiting for the 5-card `BattleCommand` screen.
    AwaitingCommand,
    /// 3 cards were selected; NP/attack/enemy animations are playing.
    Animating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowState {
    /// Startup or resync: permits all screens to anchor the FSM wherever the user starts.
    Init,
    /// Home -> StoryMap -> QuestDetail navigation.
    Navigating,
    /// Support selection screen (class tab -> OCR -> scroll -> refresh -> pick).
    SelectingSupport,
    /// Party formation screen -> tapping Start Quest -> loading into Story or Battle.
    FormingParty,
    /// Skipping story dialogue before/after quests.
    InStory,
    /// Active combat loop with explicit sub-phases.
    InBattle(BattlePhase),
    /// Victory drops, bond/EXP, friend request, repeat-quest, and reward modals.
    PostBattle,
}

impl Default for FlowState {
    fn default() -> Self {
        Self::Init
    }
}

impl FlowState {
    pub fn label(self) -> &'static str {
        match self {
            FlowState::Init => "Init",
            FlowState::Navigating => "Navigating",
            FlowState::SelectingSupport => "Support",
            FlowState::FormingParty => "Formation",
            FlowState::InStory => "Story",
            FlowState::InBattle(BattlePhase::SkillPlanning) => "Battle:Plan",
            FlowState::InBattle(BattlePhase::SkillDispatching) => "Battle:Skill",
            FlowState::InBattle(BattlePhase::AwaitingCommand) => "Battle:Cmd",
            FlowState::InBattle(BattlePhase::Animating) => "Battle:Anim",
            FlowState::PostBattle => "PostBattle",
        }
    }

    /// Strict whitelist of screens that may be recognized while in this FSM state.
    pub fn allowed_screens(self) -> &'static [Screen] {
        match self {
            FlowState::Init => fgo_detect::SCREEN_PRIORITY,
            FlowState::Navigating => &[
                Screen::Network,
                Screen::ApEmpty,
                Screen::Dialog,
                Screen::Banner,
                Screen::Story,
                Screen::Movie,
                Screen::Support,
                Screen::Formation,
                Screen::ChaldeaGate,
                Screen::QuestDetail,
                Screen::EmptySpot,
                Screen::StoryMap,
                Screen::Home,
                Screen::Loading,
            ],
            FlowState::SelectingSupport => &[
                Screen::Network,
                Screen::ApEmpty,
                Screen::Dialog,
                Screen::Banner,
                Screen::Support,
                Screen::Formation,
                Screen::Story,
                Screen::Loading,
            ],
            FlowState::FormingParty => &[
                Screen::Network,
                Screen::ApEmpty,
                Screen::Dialog,
                Screen::Formation,
                Screen::Story,
                Screen::Movie,
                Screen::BattleSkill,
                Screen::Loading,
            ],
            FlowState::InStory => &[
                Screen::Network,
                Screen::FriendRequest,
                Screen::Dialog,
                Screen::Banner,
                Screen::Story,
                Screen::Movie,
                Screen::BattleSkill,
                Screen::Result,
                Screen::Support,
                Screen::ChaldeaGate,
                Screen::QuestDetail,
                Screen::EmptySpot,
                Screen::StoryMap,
                Screen::Home,
                Screen::Loading,
            ],
            FlowState::InBattle(BattlePhase::SkillPlanning)
            | FlowState::InBattle(BattlePhase::SkillDispatching) => &[
                Screen::Network,
                Screen::Dialog,
                Screen::BattleSkill,
                Screen::Defeat,
                Screen::Result,
                Screen::Story,
                Screen::Loading,
            ],
            FlowState::InBattle(BattlePhase::AwaitingCommand) => &[
                Screen::Network,
                Screen::Dialog,
                Screen::BattleSkill,
                Screen::BattleCommand,
                Screen::Defeat,
                Screen::Result,
                Screen::Story,
                Screen::Loading,
            ],
            FlowState::InBattle(BattlePhase::Animating) => &[
                Screen::Network,
                Screen::Dialog,
                Screen::BattleSkill,
                Screen::Defeat,
                Screen::Result,
                Screen::Story,
            ],
            FlowState::PostBattle => &[
                Screen::Network,
                Screen::FriendRequest,
                Screen::Dialog,
                Screen::Banner,
                Screen::Result,
                Screen::Story,
                Screen::Movie,
                Screen::Support,
                Screen::ChaldeaGate,
                Screen::QuestDetail,
                Screen::EmptySpot,
                Screen::StoryMap,
                Screen::Home,
                Screen::Loading,
            ],
        }
    }

    /// Consecutive `UNKNOWN` ticks before a scoped state widens back to `FlowState::Init`
    /// to recover if the user manually navigated to an unexpected screen.
    pub fn unknown_resync_threshold(self) -> u32 {
        match self {
            FlowState::Init => u32::MAX,
            // Never widen back to Init mid-animation: `Battle:Anim` already permits every legal
            // battle exit (`BattleSkill`, `Result`, `Defeat`, `Story`), and widening to `Init`
            // would immediately collapse `unknown_stop_limit` from 100 down to `base_limit` (35).
            FlowState::InBattle(BattlePhase::Animating) => u32::MAX,
            FlowState::InStory => 30,
            FlowState::FormingParty => 20,
            _ => 12,
        }
    }

    /// Consecutive `UNKNOWN` ticks before hard-stopping (`unknown_limit`).
    /// Battle animations (multi-NP + enemy turn + wave transition) are granted extra headroom.
    pub fn unknown_stop_limit(self, base_limit: u32) -> u32 {
        match self {
            FlowState::InBattle(BattlePhase::Animating) => base_limit.max(200),
            _ => base_limit,
        }
    }

    /// Deterministic state transition upon observing a recognized screen.
    pub fn on_screen(self, screen: Screen) -> Self {
        match screen {
            Screen::Home
            | Screen::ChaldeaGate
            | Screen::StoryMap
            | Screen::QuestDetail
            | Screen::EmptySpot => FlowState::Navigating,
            Screen::Support => FlowState::SelectingSupport,
            Screen::Formation => FlowState::FormingParty,
            Screen::Story => FlowState::InStory,
            Screen::BattleSkill => match self {
                FlowState::InBattle(BattlePhase::SkillDispatching) => {
                    FlowState::InBattle(BattlePhase::SkillDispatching)
                }
                FlowState::InBattle(BattlePhase::AwaitingCommand) => {
                    FlowState::InBattle(BattlePhase::AwaitingCommand)
                }
                _ => FlowState::InBattle(BattlePhase::SkillPlanning),
            },
            Screen::BattleCommand => FlowState::InBattle(BattlePhase::AwaitingCommand),
            Screen::Result => FlowState::PostBattle,
            Screen::Defeat | Screen::ApEmpty => FlowState::Init,
            // Transient screens preserve the current FSM state.
            Screen::Dialog | Screen::Banner | Screen::Network | Screen::Unknown
            | Screen::BattleAnim | Screen::Movie | Screen::Loading | Screen::FriendRequest => self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_state_never_allows_battle_command() {
        let allowed = FlowState::SelectingSupport.allowed_screens();
        assert!(allowed.contains(&Screen::Support));
        assert!(allowed.contains(&Screen::Formation));
        assert!(!allowed.contains(&Screen::BattleCommand));
        assert!(!allowed.contains(&Screen::BattleSkill));
    }

    #[test]
    fn battle_animating_blocks_command_and_tolerates_long_np() {
        let s = FlowState::InBattle(BattlePhase::Animating);
        assert!(!s.allowed_screens().contains(&Screen::BattleCommand));
        assert!(s.allowed_screens().contains(&Screen::BattleSkill));
        assert!(s.allowed_screens().contains(&Screen::Result));
        assert!(s.unknown_stop_limit(35) >= 200);
        assert!(s.unknown_resync_threshold() >= s.unknown_stop_limit(35));
    }

    #[test]
    fn state_transitions_follow_fgo_lifecycle() {
        let mut s = FlowState::Init;
        s = s.on_screen(Screen::QuestDetail);
        assert_eq!(s, FlowState::Navigating);
        s = s.on_screen(Screen::Support);
        assert_eq!(s, FlowState::SelectingSupport);
        s = s.on_screen(Screen::Formation);
        assert_eq!(s, FlowState::FormingParty);
        s = s.on_screen(Screen::BattleSkill);
        assert_eq!(s, FlowState::InBattle(BattlePhase::SkillPlanning));
        s = FlowState::InBattle(BattlePhase::AwaitingCommand);
        assert!(s.allowed_screens().contains(&Screen::BattleCommand));
        s = s.on_screen(Screen::Result);
        assert_eq!(s, FlowState::PostBattle);
    }

    #[test]
    fn empty_spot_transitions_to_navigating_and_stays_out_of_battle_states() {
        for battle_state in [
            FlowState::InBattle(BattlePhase::SkillPlanning),
            FlowState::InBattle(BattlePhase::SkillDispatching),
            FlowState::InBattle(BattlePhase::AwaitingCommand),
            FlowState::InBattle(BattlePhase::Animating),
        ] {
            let allowed = battle_state.allowed_screens();
            assert!(!allowed.contains(&Screen::EmptySpot));
            assert!(!allowed.contains(&Screen::Banner));
            assert!(!allowed.contains(&Screen::FriendRequest));
        }

        assert_eq!(FlowState::InStory.on_screen(Screen::EmptySpot), FlowState::Navigating);
        assert_eq!(FlowState::PostBattle.on_screen(Screen::EmptySpot), FlowState::Navigating);
        assert!(FlowState::PostBattle.allowed_screens().contains(&Screen::FriendRequest));
        assert!(FlowState::SelectingSupport.allowed_screens().contains(&Screen::Banner));
    }
}
