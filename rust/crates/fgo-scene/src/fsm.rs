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
    /// Grand Duel (`冠位戴冠战`) progressive unlock: clears unlocked un-cleared `冠位钻研战` I..VII
    /// one by one (closing post-battle repeat prompt to return to list), stopping once VII is cleared.
    GrandDuel,
}

impl QuestNavMode {
    pub fn label(self) -> &'static str {
        match self {
            QuestNavMode::MainStory => "主线推进",
            QuestNavMode::ChaldeaGate => "迦勒底之门清本",
            QuestNavMode::FreeFarm => "指定周回",
            QuestNavMode::GrandDuel => "冠位戴冠战",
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
pub enum PostBattlePhase {
    /// Tapping through Bond / EXP / Drops (`战斗结果`, `获得的战利品`, `下一步`).
    ResultTap,
    /// Post-battle Friend Request screen (`是否向提供支援的玩家发送好友申请？`).
    FriendPrompt,
    /// Repeat-quest (`连续出击`), post-clear reward modals, or exiting back to Support/Map/Home.
    RepeatOrExit,
}

/// Flow-scoped dialog category used by `ocr_screen` so modal rules only fire in legal phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogScope {
    /// Startup or resync (`FlowState::Init`): all dialog rules enabled.
    Any,
    /// Active combat (`InBattle`): only battle modals (`无法使用宝具`, `无法使用技能`, generic close).
    InBattle,
    /// Pre-battle (`Navigating`, `SelectingSupport`, `FormingParty`).
    PreBattle,
    /// Story (`InStory`).
    InStory,
    /// Post-battle sub-phase (`PostBattle(PostBattlePhase)`).
    PostBattle(PostBattlePhase),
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
    PostBattle(PostBattlePhase),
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
            FlowState::PostBattle(PostBattlePhase::ResultTap) => "PostBattle:Result",
            FlowState::PostBattle(PostBattlePhase::FriendPrompt) => "PostBattle:Friend",
            FlowState::PostBattle(PostBattlePhase::RepeatOrExit) => "PostBattle:Exit",
        }
    }

    /// Scopes `Screen::Dialog` OCR rules to the current flow phase so cross-phase modals
    /// cannot hijack unrelated screens.
    pub fn dialog_scope(self) -> DialogScope {
        match self {
            FlowState::Init => DialogScope::Any,
            FlowState::Navigating | FlowState::SelectingSupport | FlowState::FormingParty => {
                DialogScope::PreBattle
            }
            FlowState::InStory => DialogScope::InStory,
            FlowState::InBattle(_) => DialogScope::InBattle,
            FlowState::PostBattle(phase) => DialogScope::PostBattle(phase),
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
            FlowState::PostBattle(PostBattlePhase::ResultTap)
            | FlowState::PostBattle(PostBattlePhase::FriendPrompt) => &[
                Screen::Network,
                Screen::ApEmpty,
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
            FlowState::PostBattle(PostBattlePhase::RepeatOrExit) => &[
                Screen::Network,
                Screen::ApEmpty,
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
            Screen::Result => FlowState::PostBattle(PostBattlePhase::ResultTap),
            Screen::FriendRequest => FlowState::PostBattle(PostBattlePhase::FriendPrompt),
            Screen::Defeat | Screen::ApEmpty => FlowState::Init,
            // Transient screens preserve the current FSM state.
            Screen::Dialog | Screen::Banner | Screen::Network | Screen::Unknown
            | Screen::BattleAnim | Screen::Movie | Screen::Loading => self,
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
        assert_eq!(s, FlowState::PostBattle(PostBattlePhase::ResultTap));
        s = s.on_screen(Screen::FriendRequest);
        assert_eq!(s, FlowState::PostBattle(PostBattlePhase::FriendPrompt));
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
        assert_eq!(
            FlowState::PostBattle(PostBattlePhase::ResultTap).on_screen(Screen::EmptySpot),
            FlowState::Navigating
        );
        assert!(
            FlowState::PostBattle(PostBattlePhase::ResultTap)
                .allowed_screens()
                .contains(&Screen::FriendRequest)
        );
        assert!(FlowState::SelectingSupport.allowed_screens().contains(&Screen::Banner));
    }

    #[test]
    fn post_battle_subphases_and_dialog_scopes_are_enforced() {
        let res = FlowState::PostBattle(PostBattlePhase::ResultTap);
        let fr = FlowState::PostBattle(PostBattlePhase::FriendPrompt);
        let exit = FlowState::PostBattle(PostBattlePhase::RepeatOrExit);

        assert_eq!(res.label(), "PostBattle:Result");
        assert_eq!(fr.label(), "PostBattle:Friend");
        assert_eq!(exit.label(), "PostBattle:Exit");

        assert!(res.allowed_screens().contains(&Screen::ApEmpty));
        assert!(exit.allowed_screens().contains(&Screen::ApEmpty));
        assert!(!exit.allowed_screens().contains(&Screen::FriendRequest));

        assert_eq!(FlowState::Init.dialog_scope(), DialogScope::Any);
        assert_eq!(FlowState::SelectingSupport.dialog_scope(), DialogScope::PreBattle);
        assert_eq!(
            FlowState::InBattle(BattlePhase::SkillPlanning).dialog_scope(),
            DialogScope::InBattle
        );
        assert_eq!(fr.dialog_scope(), DialogScope::PostBattle(PostBattlePhase::FriendPrompt));
    }
}
