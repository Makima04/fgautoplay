//! Pre-Support Quest Strategy Planner (`关卡客观物理 × 账号从者配置 -> 作战方案`).
//!
//! Instead of unconditionally forcing a single hardcoded tactic (such as `SoloAnchor` Heracles
//! on Goetia), this planner evaluates the quest's objective physics (`enemy_class`, `max_hp`,
//! `enemy_np_resist`, `t1_pierce_nuke`, `fallback_tactic`) against the active account's owned
//! servant roster (`RosterCache`) BEFORE Support selection:
//!
//! - **Main / developed account** with a trained Solemn Defense (`对肃正防御`) servant (e.g. Castoria
//!   `#284`, Lv >= 60) facing a Turn-1 Pierce-Invincibility nuke (e.g. Goetia): selects
//!   `BattlePlan::AntiNukeFrontline`, keeping the owned Solemn Defense servant in the frontline
//!   and borrowing a class-advantaged DPS (e.g. Cavalry/Berserker vs Beast I) instead of solo-fodder.
//! - **New / alt account** without Solemn Defense: automatically falls back to `BattlePlan::SoloAnchor`
//!   (e.g. borrowed Snow Castle Heracles in slot 4) whenever the quest has a `SoloAnchor` fallback tactic.

use fgo_battle::{CLASS_BEAST_I, grants_solemn_defense_np};

use crate::formation::RosterCache;
use crate::quest_intel::{QuestIntelBank, QuestTactic};

/// Minimum level for an owned servant to be considered combat-ready for frontline boss gimmicks.
pub const MIN_READY_SERVANT_LEVEL: u32 = 60;

/// Objective physical parameters of a quest extracted from `QuestIntelBank`.
#[derive(Debug, Clone, Default)]
pub struct QuestPhysics {
    pub quest_key: String,
    pub enemy_class: Option<u8>,
    pub max_hp: i32,
    pub enemy_np_resist_pct: u8,
    pub enemy_np_resist_turns: u8,
    pub t1_pierce_nuke: bool,
    pub fallback_tactic: Option<QuestTactic>,
}

impl QuestPhysics {
    pub fn from_intel(bank: &QuestIntelBank, quest_key: &str) -> Self {
        let (resist_pct, resist_turns) = bank.enemy_np_resist(quest_key);
        Self {
            quest_key: quest_key.to_string(),
            enemy_class: bank.dominant_enemy_class(quest_key),
            max_hp: bank.upcoming_wave_max_hp(quest_key, 0).unwrap_or(0),
            enemy_np_resist_pct: resist_pct,
            enemy_np_resist_turns: resist_turns,
            t1_pierce_nuke: bank.has_t1_pierce_nuke(quest_key),
            fallback_tactic: bank.quest_tactic(quest_key).cloned(),
        }
    }
}

/// Concrete pre-battle strategy resolved from `QuestPhysics × AccountRoster`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BattlePlan {
    /// Normal frontline sortie using default support scoring & user's current party.
    StandardFrontline,
    /// Frontline counter against Turn-1 Pierce-Invincibility Nuke (e.g. Goetia):
    /// ensures the account's owned Solemn Defense (`对肃正防御`) servant is placed in the
    /// frontline (auto-substituting on `队伍确认` if missing) and borrows a class-advantaged DPS.
    AntiNukeFrontline {
        required_frontline_servants: Vec<i32>,
        support_class: Option<String>,
        prefer_servants: Vec<String>,
        reason: String,
    },
    /// Fallback solo-anchor carry tactic for accounts that lack the frontline gimmick counter
    /// (e.g. new/alt accounts borrowing Bond CE Heracles in slot 4).
    SoloAnchor {
        support_slot: usize,
        support_class: String,
        prefer_servants: Vec<String>,
        party_preset: Option<u8>,
        clear_backline: bool,
        reason: String,
    },
}

impl BattlePlan {
    pub fn is_solo_anchor(&self) -> bool {
        matches!(self, BattlePlan::SoloAnchor { .. })
    }

    pub fn summary(&self) -> String {
        match self {
            BattlePlan::StandardFrontline => "常规前排强攻".to_string(),
            BattlePlan::AntiNukeFrontline {
                required_frontline_servants,
                support_class,
                reason,
                ..
            } => format!(
                "对肃正前排解法(必带={required_frontline_servants:?}, 助战职阶={}, {reason})",
                support_class.as_deref().unwrap_or("all")
            ),
            BattlePlan::SoloAnchor {
                support_slot,
                support_class,
                prefer_servants,
                reason,
                ..
            } => format!(
                "单挑压轴解法(slot={}, class={support_class}, prefer={prefer_servants:?}, {reason})",
                support_slot + 1
            ),
        }
    }
}

/// Resolve the optimal pre-battle `BattlePlan` for `account` given `physics` and `roster`.
pub fn plan_quest_strategy(
    physics: &QuestPhysics,
    roster: &RosterCache,
    account: &str,
) -> BattlePlan {
    // 1. Objective gimmick counter: Turn-1 Pierce-Invincibility AoE nuke -> Solemn Defense (`对肃正防御`).
    if physics.t1_pierce_nuke {
        if let Some(defender) =
            roster.find_owned_servant_by(account, MIN_READY_SERVANT_LEVEL, grants_solemn_defense_np)
        {
            // Against Beast I (Goetia), Cavalry (Rider/Caster/Assassin) & Berserker deal 2.0x/1.5x;
            // Knights take 2.0x. Borrowing a Berserker/Rider DPS alongside Castoria clears fast
            // once the 3-turn Nega-Summon NP resistance expires.
            let support_class = match physics.enemy_class {
                Some(CLASS_BEAST_I) => Some("berserker".to_string()),
                _ => None,
            };
            return BattlePlan::AntiNukeFrontline {
                required_frontline_servants: vec![defender.servant_id],
                support_class,
                prefer_servants: Vec::new(),
                reason: format!(
                    "账号拥有 Lv.{} #{} 可开对肃正防御抗 T1 贯通核弹",
                    defender.level.unwrap_or(0),
                    defender.servant_id
                ),
            };
        }
    }

    // 2. Fallback to quest's configured SoloAnchor tactic when account lacks a frontline counter.
    if let Some(QuestTactic::SoloAnchor {
        support_slot,
        support_class,
        prefer_servants,
        party_preset,
        clear_backline,
    }) = &physics.fallback_tactic
    {
        return BattlePlan::SoloAnchor {
            support_slot: *support_slot,
            support_class: support_class.clone(),
            prefer_servants: prefer_servants.clone(),
            party_preset: *party_preset,
            clear_backline: *clear_backline,
            reason: "账号缺少对肃正防御主力，回退至单挑压轴方案".to_string(),
        };
    }

    BattlePlan::StandardFrontline
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formation::AccountServantProfile;

    fn goetia_physics() -> QuestPhysics {
        QuestPhysics {
            quest_key: "未来".into(),
            enemy_class: Some(CLASS_BEAST_I),
            max_hp: 1_500_000,
            enemy_np_resist_pct: 100,
            enemy_np_resist_turns: 3,
            t1_pierce_nuke: true,
            fallback_tactic: Some(QuestTactic::SoloAnchor {
                support_slot: 3,
                support_class: "berserker".into(),
                prefer_servants: vec!["赫拉克勒斯".into()],
                party_preset: Some(2),
                clear_backline: true,
            }),
        }
    }

    #[test]
    fn main_account_with_castoria_chooses_anti_nuke_frontline_over_solo_anchor() {
        let mut roster = RosterCache::default();
        roster.upsert_scanned_servants(
            "main",
            &[
                AccountServantProfile {
                    servant_id: 284, // Castoria
                    level: Some(90),
                    atk: Some(11_860),
                    skills: Some([8, 8, 8]),
                    ..Default::default()
                },
                AccountServantProfile {
                    servant_id: 418, // Ciel
                    level: Some(100),
                    atk: Some(14_727),
                    ..Default::default()
                },
            ],
        );

        let plan = plan_quest_strategy(&goetia_physics(), &roster, "main");
        match plan {
            BattlePlan::AntiNukeFrontline {
                required_frontline_servants,
                support_class,
                ..
            } => {
                assert_eq!(required_frontline_servants, vec![284]);
                assert_eq!(support_class.as_deref(), Some("berserker"));
            }
            other => panic!("expected AntiNukeFrontline for main account with Castoria, got {other:?}"),
        }
    }

    #[test]
    fn new_account_without_castoria_falls_back_to_solo_anchor() {
        let mut roster = RosterCache::default();
        roster.upsert_scanned_servants(
            "newbie",
            &[AccountServantProfile {
                servant_id: 37, // Waver (no Solemn Defense)
                level: Some(70),
                ..Default::default()
            }],
        );

        let plan = plan_quest_strategy(&goetia_physics(), &roster, "newbie");
        match plan {
            BattlePlan::SoloAnchor {
                support_slot,
                support_class,
                prefer_servants,
                party_preset,
                ..
            } => {
                assert_eq!(support_slot, 3);
                assert_eq!(support_class, "berserker");
                assert!(prefer_servants.iter().any(|s| s.contains("赫拉克勒斯")));
                assert_eq!(party_preset, Some(2));
            }
            other => panic!("expected SoloAnchor fallback for new account, got {other:?}"),
        }
    }

    #[test]
    fn underleveled_castoria_still_falls_back_to_solo_anchor() {
        let mut roster = RosterCache::default();
        roster.upsert_scanned_servants(
            "fresh_reroll",
            &[AccountServantProfile {
                servant_id: 284,
                level: Some(25), // Below MIN_READY_SERVANT_LEVEL (60)
                ..Default::default()
            }],
        );

        let plan = plan_quest_strategy(&goetia_physics(), &roster, "fresh_reroll");
        assert!(
            plan.is_solo_anchor(),
            "Lv.25 Castoria should fall back to SoloAnchor, got {plan:?}"
        );
    }

    #[test]
    fn normal_quest_without_gimmick_uses_standard_frontline() {
        let roster = RosterCache::default();
        let normal = QuestPhysics {
            quest_key: "普通周回本".into(),
            enemy_class: Some(1),
            max_hp: 150_000,
            ..Default::default()
        };
        assert_eq!(
            plan_quest_strategy(&normal, &roster, "default"),
            BattlePlan::StandardFrontline
        );
    }
}
