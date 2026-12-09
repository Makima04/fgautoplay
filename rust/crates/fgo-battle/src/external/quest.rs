//! External quest enemy data (`data/quests/external/chaldea_quests.json`, produced by
//! `tools/sync_quest_waves.py --chaldea`) → `SimQuest` + in-wave reinforcement reserves.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::QuestRef;
use crate::sim_env::{SimEnemy, SimQuest};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalEnemy {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub class_id: u8,
    #[serde(default)]
    pub attribute: u8,
    #[serde(default)]
    pub traits: u64,
    #[serde(default)]
    pub bar_hps: Vec<i32>,
    #[serde(default)]
    pub atk: i32,
    #[serde(default)]
    pub charge_turn: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalWave {
    #[serde(default)]
    pub stage: u32,
    #[serde(default = "default_field_pos")]
    pub field_pos_count: usize,
    #[serde(default)]
    pub enemies: Vec<ExternalEnemy>,
}

fn default_field_pos() -> usize {
    3
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalQuestWaves {
    #[serde(default)]
    pub quest_id: u32,
    #[serde(default)]
    pub phase: u32,
    #[serde(default)]
    pub enemy_hash: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default = "default_true")]
    pub hash_matched: bool,
    #[serde(default)]
    pub waves: Vec<ExternalWave>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default)]
pub struct ExternalQuestBank {
    pub by_key: HashMap<String, ExternalQuestWaves>,
}

impl ExternalQuestBank {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let by_key: HashMap<String, ExternalQuestWaves> = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(Self { by_key })
    }

    pub fn load_from_project(project_root: &Path) -> std::io::Result<Self> {
        Self::load(&project_root.join("data/quests/external/chaldea_quests.json"))
    }

    /// Exact `(id, phase, hash)` first, then any version of `(id, phase)`.
    pub fn get(&self, q: &QuestRef) -> Option<&ExternalQuestWaves> {
        self.by_key.get(&q.key()).or_else(|| {
            let prefix = format!("{}/{}/", q.id, q.phase);
            self.by_key
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .map(|(_, v)| v)
                .next()
        })
    }

    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

fn to_sim_enemy(e: &ExternalEnemy) -> Option<SimEnemy> {
    let first = *e.bar_hps.first()?;
    if first <= 0 {
        return None;
    }
    let np_max = if e.charge_turn > 0 { e.charge_turn } else { 4 };
    Some(
        SimEnemy::new(e.name.clone(), e.class_id, first, np_max)
            .with_attribute(e.attribute)
            .with_traits(e.traits)
            .with_bar_hps(e.bar_hps[1..].to_vec()),
    )
}

/// Build the simulator quest: the first `field_pos_count` enemies of each wave start on the
/// field, the rest become reinforcements (`BattleSimEnv::wave_reserves`, popped from the end).
pub fn sim_quest_from_waves(q: &ExternalQuestWaves) -> (SimQuest, Vec<Vec<SimEnemy>>) {
    let mut waves = Vec::with_capacity(q.waves.len());
    let mut reserves = Vec::with_capacity(q.waves.len());
    for w in &q.waves {
        let enemies: Vec<SimEnemy> = w.enemies.iter().filter_map(to_sim_enemy).collect();
        let field = w.field_pos_count.clamp(1, 6).min(enemies.len());
        let mut on_field = enemies;
        let mut rest = on_field.split_off(field);
        rest.reverse();
        waves.push(on_field);
        reserves.push(rest);
    }
    (
        SimQuest {
            name: q.name.clone(),
            waves,
        },
        reserves,
    )
}
