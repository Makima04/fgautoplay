//! BattlePolicy trait, SkillAction, TurnPlanSummary, and BattleVision sentinel contract.

use serde::{Deserialize, Serialize};

/// Sentinel returned by vision getters when a frame value cannot be read.
/// Never coerced to 0 (dead) or 2 (Buster).
pub const UNKNOWN: i32 = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillKind {
    Servant,
    Master,
    OrderChange,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAction {
    pub kind: SkillKind,
    pub servant: usize,
    pub skill: usize,
    pub target: usize,
    pub swap: Option<(usize, usize)>,
    pub enemy: Option<usize>,
}

impl SkillAction {
    pub fn servant(servant: usize, skill: usize, target: usize) -> Self {
        Self {
            kind: SkillKind::Servant,
            servant,
            skill,
            target,
            swap: None,
            enemy: None,
        }
    }

    pub fn master(skill: usize, target: usize) -> Self {
        Self {
            kind: SkillKind::Master,
            servant: 0,
            skill,
            target,
            swap: None,
            enemy: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CePassiveEffect {
    /// Noble Phantasm damage up % (e.g. Black Grail: 60 non-MLB / 80 MLB; Heaven's Feel: 40 / 50).
    pub np_dmg_up: i32,
    /// [Arts, Quick, Buster] card performance up %.
    pub card_up: [i32; 3],
    /// Critical damage up %.
    pub crit_up: i32,
    /// ATK up % (e.g. Golden Sumo: 10 / 15).
    pub atk_up: i32,
}

/// Lookup combat passive multipliers for common high-impact FGO Craft Essences by CN/EN name.
pub fn ce_passive_by_name(name: &str, mlb: bool) -> Option<CePassiveEffect> {
    let n = name.trim().to_ascii_lowercase();
    if n.is_empty() {
        return None;
    }
    let pick = |base: i32, max: i32| if mlb { max } else { base };
    if n.contains("黑之圣杯") || n.contains("黑杯") || n.contains("black grail") {
        Some(CePassiveEffect { np_dmg_up: pick(60, 80), ..Default::default() })
    } else if n.contains("天之杯") || n.contains("heaven") || n.contains("逆堕") {
        Some(CePassiveEffect { np_dmg_up: pick(40, 50), ..Default::default() })
    } else if n.contains("黄金相扑") || n.contains("相扑") || n.contains("sumo") {
        Some(CePassiveEffect { atk_up: pick(10, 15), ..Default::default() })
    } else if n.contains("圣夜的晚餐") || n.contains("醉贞") {
        Some(CePassiveEffect { np_dmg_up: pick(10, 15), crit_up: pick(10, 15), ..Default::default() })
    } else if n.contains("海洋飞行员") || n.contains("空之轨迹") || n.contains("笑脸印记") || n.contains("涂鸦") {
        Some(CePassiveEffect { card_up: [pick(8, 10), 0, 0], np_dmg_up: pick(8, 10), ..Default::default() })
    } else if n.contains("元素转换") || n.contains("formal craft") {
        Some(CePassiveEffect { card_up: [pick(25, 30), 0, 0], ..Default::default() })
    } else if n.contains("限制") || n.contains("零毁") {
        Some(CePassiveEffect { card_up: [0, 0, pick(25, 30)], ..Default::default() })
    } else if n.contains("虚数环") {
        Some(CePassiveEffect { card_up: [0, pick(25, 30), 0], ..Default::default() })
    } else if n.contains("万华镜") || n.contains("宝石翁") || n.contains("kaleidoscope") {
        Some(CePassiveEffect::default())
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServantRuntimeStats {
    /// Real total ATK read from Formation screen (includes Grails, Gold Fous, and CE ATK).
    pub real_atk: Option<i32>,
    /// Real Noble Phantasm level (1..=5).
    pub np_level: Option<u32>,
    /// Real active skill levels (1..=10, 0 = locked).
    pub skill_levels: Option<[u32; 3]>,
    /// Combat passive multipliers from the equipped Craft Essence (e.g. Black Grail +60%/+80% NP dmg).
    #[serde(default)]
    pub ce_effect: CePassiveEffect,
    /// Ascension-gated skill kit selector for dual-form servants (0 = default / Asc 1-2, 1 = alt / Asc 3).
    #[serde(default)]
    pub skill_form: u8,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnPlanSummary {
    pub cards: String,
    pub expected_kills: u8,
    pub chain_label: String,
    pub avoided_corpse_lock: bool,
    #[serde(default)]
    pub expected_damage: i32,
    #[serde(default)]
    pub expected_effective_damage: i32,
    #[serde(default)]
    pub wave_cleared: bool,
}

pub trait BattleVision {
    fn get_stage(&self) -> i32 { 1 }
    fn get_stage_total(&self) -> i32 { 1 }
    fn get_field_servant(&self, _pos: usize) -> i32 { 0 }
    fn get_field_servant_runtime(&self, _pos: usize) -> ServantRuntimeStats {
        ServantRuntimeStats::default()
    }
    fn get_enemy_hp(&self, _pos: usize) -> i32 { UNKNOWN }
    fn get_enemy_np(&self, _pos: usize) -> (i32, i32) { (0, 0) }
    /// Remaining Break Bars (0 for normal enemies, 1..=3 for multi-bar Bosses).
    fn get_enemy_break_bars(&self, _pos: usize) -> u8 { 0 }
    fn get_field_servant_np(&self, _pos: usize) -> i32 { UNKNOWN }
    fn get_field_servant_hp(&self, _pos: usize) -> i32 { UNKNOWN }
    fn is_skill_ready(&self, _servant: usize, _skill: usize) -> bool { false }
    fn is_hougu_ready(&self) -> [bool; 3] { [false; 3] }
    /// Ally NP-seal flags (`宝具封印` / `无法行动`) for the current turn, known before card taps.
    fn is_hougu_sealed(&self) -> [bool; 3] { [false; 3] }
    fn get_card_color(&self) -> [i32; 5] { [UNKNOWN; 5] }
    /// Servant slot owner (0..=2) for each of the 5 command cards (used for Brave Chain & corpse-locking).
    fn get_card_groups(&self) -> [usize; 5] { [0, 1, 2, 0, 1] }
    fn is_card_sealed(&self) -> [bool; 5] { [false; 5] }
    fn get_card_resist(&self) -> [i32; 8] { [0; 8] }
    fn get_card_critical_rate(&self) -> [i32; 5] { [0; 5] }
    /// Current crit stars visible on the battle skill screen (`0..=99`).
    fn get_stars(&self) -> i32 { 0 }
    /// Total remaining enemies in the current wave (including those currently on field,
    /// e.g. `敌方单位 还剩4名` -> `4`, meaning 3 on field + 1 reinforcement in reserve).
    fn get_wave_remaining_enemies(&self) -> i32 { UNKNOWN }
    /// Optional max enemy HP in upcoming waves (from quest knowledge base), if known.
    fn upcoming_wave_max_hp(&self) -> Option<i32> { None }
    /// Optional per-wave enemy HPs for upcoming waves (after current stage), used by lookahead search.
    fn upcoming_waves(&self) -> Vec<[i32; 3]> {
        self.upcoming_wave_max_hp()
            .map(|hp| vec![[hp, 0, 0]])
            .unwrap_or_default()
    }
    /// Optional enemy class ID (`0..=14`, matching `ExactServantProfile.class_id`) for class affinity.
    fn get_enemy_class(&self, _pos: usize) -> Option<u8> { None }
    /// Equipped Master Mystic Code `(mc_id, level 1..=10)`, if known.
    fn get_mystic_code(&self) -> Option<(u32, u8)> { None }
    /// Whether Master skill slot `0..=2` is off cooldown and ready to cast.
    fn is_master_skill_ready(&self, _skill: usize) -> bool { true }
    /// Online-calibrated NP damage multiplier for `servant_id` (default `1.0`).
    fn get_np_dmg_scale(&self, _servant_id: i32) -> f64 { 1.0 }
    /// Online-calibrated global facecard damage multiplier (default `1.0`).
    fn get_facecard_dmg_scale(&self) -> f64 { 1.0 }
    /// Online-calibrated per-servant facecard damage multiplier (defaults to global `get_facecard_dmg_scale()`).
    fn get_facecard_dmg_scale_for(&self, _servant_id: i32) -> f64 {
        self.get_facecard_dmg_scale()
    }
    /// Online-calibrated NP refund multiplier for `servant_id` (default `1.0`).
    fn get_np_refund_scale(&self, _servant_id: i32) -> f64 { 1.0 }
}

pub struct NullVision;
impl BattleVision for NullVision {}

pub trait BattlePolicy: Send {
    fn reset(&mut self);
    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32);
    fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction>;
    fn select_cards(&mut self, vision: &dyn BattleVision) -> String;
    fn take_stop(&mut self) -> Option<String> { None }
    fn allows_mid_fight(&self) -> bool { true }
    fn target(&self) -> i32 { UNKNOWN }
    fn plan_summary(&self) -> Option<TurnPlanSummary> { None }
    fn eval_report(&self) -> Option<String> { None }
}
