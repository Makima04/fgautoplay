//! External battle-script importers (Step 2 of `docs/specs/20261206_external_strategy_importers.md`).
//!
//! Every external source (Chaldea Laplace teams, FGA AutoSkill strings, later local MP4 video)
//! is normalized into one source-agnostic IR, [`ExternalBattleScript`], which can be:
//! - replayed in [`crate::BattleSimEnv`] as a world-model fidelity benchmark ([`replay`]),
//! - converted into a `RecordedBattleSession` for the GUI replay page (in `fgo-scene`),
//! - serialized back to FGA AutoSkill syntax for interop ([`fga::to_fga_string`]).
//!
//! All indices in the IR are **0-based** (slot 0..3, skill 0..3, enemy 0..3, backline 0..3).

pub mod atlas_map;
pub mod chaldea;
pub mod fga;
pub mod quest;
pub mod replay;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use atlas_map::AtlasIdMap;
pub use chaldea::{decode_chaldea_payload, parse_chaldea_share, ChaldeaParseError};
pub use fga::{parse_fga, to_fga_string, FgaParseError};
pub use quest::{sim_quest_from_waves, ExternalQuestBank, ExternalQuestWaves};
pub use replay::{replay_script, FailureKind, ReplayOptions, ReplayOutcome, TurnTrace};

/// Where an external script came from (kept for attribution and report grouping).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScriptSource {
    /// Community team uploaded to Chaldea (`api.chaldea.center/api/v1/teams/<id>`).
    Chaldea {
        #[serde(default)]
        team_id: u64,
        #[serde(default)]
        up: i32,
        #[serde(default)]
        down: i32,
    },
    /// Fate-Grand-Automata AutoSkill command string.
    Fga { raw: String },
    /// Local MP4 video import (Step 2C).
    Video { path: String },
    /// Exported from one of our own recorded sessions.
    Local { session_id: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestRef {
    pub id: u32,
    pub phase: u32,
    #[serde(default)]
    pub enemy_hash: String,
}

impl QuestRef {
    /// Key used by `data/quests/external/chaldea_quests.json` (`"<id>/<phase>/<hash>"`).
    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.id, self.phase, self.enemy_hash)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalServant {
    /// Atlas internal servant id (e.g. `100100`), when known.
    #[serde(default)]
    pub atlas_id: Option<i64>,
    /// Our DB key (`skill_effects.rs` collectionNo). `0` = unmapped.
    pub collection_no: i32,
    #[serde(default)]
    pub lv: u32,
    #[serde(default)]
    pub limit_count: u8,
    #[serde(default)]
    pub skill_lvs: [u32; 3],
    /// Append skill 2 (魔力装填) level → battle-start NP (`0` = locked).
    #[serde(default)]
    pub append_np_lv: u32,
    /// Append skill 5 (技能再装填) level → -1 CD on cast (`0` = locked).
    #[serde(default)]
    pub append5_lv: u32,
    /// Selected Noble Phantasm ID from Chaldea (`tdId`), used to disambiguate dual-form servants & costumes.
    #[serde(default)]
    pub td_id: Option<u32>,
    #[serde(default)]
    pub td_lv: u32,
    /// Total ATK incl. Fou and CE ATK (from Atlas growth curves or `fixedAtk`).
    #[serde(default)]
    pub real_atk: Option<i32>,
    #[serde(default)]
    pub ce_collection_no: Option<u32>,
    #[serde(default)]
    pub ce_mlb: bool,
    #[serde(default)]
    pub is_support: bool,
}

/// Objective one-shot actions inside a turn (before Attack).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalAction {
    ServantSkill {
        slot: u8,
        skill: u8,
        #[serde(default)]
        targets: Vec<u8>,
    },
    MasterSkill {
        skill: u8,
        #[serde(default)]
        target: Option<u8>,
    },
    /// Order change via Mystic Code skill `skill` (FGA `x` always means skill 3 = index 2).
    OrderChange { skill: u8, front: u8, back: u8 },
    TargetEnemy { enemy: u8 },
    CommandSpellNp { target: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CardPickKind {
    Np,
    /// Face card; `color` uses the simulator convention `0 = Arts, 1 = Quick, 2 = Buster`.
    Face {
        #[serde(default)]
        deck_idx: Option<u8>,
        color: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardPick {
    pub slot: u8,
    pub kind: CardPickKind,
    #[serde(default)]
    pub critical: bool,
}

impl CardPick {
    pub fn is_np(&self) -> bool {
        matches!(self.kind, CardPickKind::Np)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalTurn {
    /// 0-based wave this turn belongs to (FGA scripts are wave-relative); `None` = linear.
    #[serde(default)]
    pub wave: Option<u8>,
    #[serde(default)]
    pub actions: Vec<ExternalAction>,
    /// Enemy target active when Attack is pressed.
    #[serde(default)]
    pub enemy_target: Option<u8>,
    /// Exact 3-card chain (Chaldea / recordings). `None` = let the replayer fill face cards.
    #[serde(default)]
    pub cards: Option<Vec<CardPick>>,
    /// FGA-style NP order (slots) when `cards` is `None`.
    #[serde(default)]
    pub np_order: Vec<u8>,
    /// FGA `n<k>`: face cards before the first NP.
    #[serde(default)]
    pub cards_before_np: u8,
}

impl ExternalTurn {
    /// NP slots fired this turn, regardless of representation.
    pub fn nps(&self) -> Vec<u8> {
        match &self.cards {
            Some(cards) => cards.iter().filter(|c| c.is_np()).map(|c| c.slot).collect(),
            None => self.np_order.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptFlags {
    /// Atlas servant ids not present in our CN DB.
    #[serde(default)]
    pub unmapped_servants: Vec<i64>,
    #[serde(default)]
    pub unmapped_ces: Vec<i64>,
    /// Mystic Code id not present in `mystic_codes.rs`.
    #[serde(default)]
    pub unknown_mystic_code: Option<u32>,
    /// Event point buffs active (not modeled by `BattleSimEnv`).
    #[serde(default)]
    pub event_bonus: bool,
    #[serde(default)]
    pub crit_team: bool,
}

impl ScriptFlags {
    pub fn is_replayable(&self) -> bool {
        self.unmapped_servants.is_empty() && self.unmapped_ces.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalBattleScript {
    pub source: ScriptSource,
    #[serde(default)]
    pub quest: Option<QuestRef>,
    /// Slots 0..3 frontline, 3..6 backline.
    #[serde(default)]
    pub party: Vec<Option<ExternalServant>>,
    #[serde(default)]
    pub mystic_code: Option<(u32, u8)>,
    #[serde(default)]
    pub turns: Vec<ExternalTurn>,
    #[serde(default)]
    pub flags: ScriptFlags,
}

impl ExternalBattleScript {
    pub fn empty(source: ScriptSource) -> Self {
        Self {
            source,
            quest: None,
            party: Vec::new(),
            mystic_code: None,
            turns: Vec::new(),
            flags: ScriptFlags::default(),
        }
    }

    pub fn frontline(&self) -> [Option<&ExternalServant>; 3] {
        [0, 1, 2].map(|i| self.party.get(i).and_then(Option::as_ref))
    }

    pub fn backline(&self) -> Vec<&ExternalServant> {
        self.party.iter().skip(3).filter_map(Option::as_ref).collect()
    }

    /// Backline slots `3..6` preserving empty `None` holes (required for Chaldea OrderChange indices).
    pub fn backline_slots(&self) -> [Option<&ExternalServant>; 3] {
        [3, 4, 5].map(|i| self.party.get(i).and_then(Option::as_ref))
    }

    /// Number of distinct waves referenced (FGA) or `None` for linear scripts.
    pub fn wave_count_hint(&self) -> Option<usize> {
        self.turns.iter().filter_map(|t| t.wave).max().map(|w| w as usize + 1)
    }
}

/// Append skill 2 (魔力装填) battle-start NP by level (Lv.1 = 10% … Lv.10 = 20%).
pub fn append_start_np(lv: u32) -> i32 {
    const TABLE: [i32; 11] = [0, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20];
    TABLE[lv.min(10) as usize]
}
