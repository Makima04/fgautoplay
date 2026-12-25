//! BattlePolicy trait, SkillAction, TurnPlanSummary, and BattleVision sentinel contract.

use serde::{Deserialize, Serialize};

/// Sentinel returned by vision getters when a frame value cannot be read.
/// Never coerced to 0 (dead) or 2 (Buster).
pub const UNKNOWN: i32 = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillKind {
    Servant,
    Master,
    OrderChange,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

    /// Order Change (战斗服换人): swaps frontline `front_idx` (`0..3`) with backline `back_idx` (`0..3`).
    pub fn order_change(skill: usize, front_idx: usize, back_idx: usize) -> Self {
        Self {
            kind: SkillKind::OrderChange,
            servant: 0,
            skill,
            target: 0,
            swap: Some((front_idx, back_idx)),
            enemy: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CePassiveEffect {
    /// Noble Phantasm damage up % (e.g. Black Grail: 60 non-MLB / 80 MLB; Heaven's Feel: 40 / 50).
    #[serde(default)]
    pub np_dmg_up: i32,
    /// [Arts, Quick, Buster] card performance up %.
    #[serde(default)]
    pub card_up: [i32; 3],
    /// Critical damage up %.
    #[serde(default)]
    pub crit_up: i32,
    /// ATK up % (e.g. Golden Sumo: 10 / 15).
    #[serde(default)]
    pub atk_up: i32,
    /// Initial NP gauge % at battle start (e.g. Kaleidoscope: 80 / 100; Golden Sumo: 30 / 50).
    #[serde(default)]
    pub start_np: i32,
    /// NP gain up % (e.g. Miyu CE: 25 / 30).
    #[serde(default)]
    pub np_gain_up: i32,
    /// Passive crit stars gained per turn (e.g. Fragment of 2030: 8 / 10).
    #[serde(default)]
    pub star_per_turn: i32,
    /// Passive NP gained per turn (e.g. Prisma Cosmos: 8 / 10).
    #[serde(default)]
    pub np_per_turn: i32,
    /// Passive Pierce Invincibility (e.g. Origin Bullet, Sweet Crystal).
    #[serde(default)]
    pub pierce_invul: bool,
    /// Passive Sure Hit (bypasses Evade).
    #[serde(default)]
    pub sure_hit: bool,
    /// Passive Guts revival HP (e.g. Castle of the Snow: 500).
    #[serde(default)]
    pub guts_hp: i32,
    /// Passive Target Focus / Taunt turns on entry (e.g. GUDAGUDA Poster Girl: 3).
    #[serde(default)]
    pub taunt_turns: u8,
    /// Passive trait powermod mask (`TRAIT_*`, `0` = none, `u64::MAX` = universal).
    #[serde(default)]
    pub powermod_trait: u64,
    /// Passive trait powermod % (e.g. Victorious Eye +30% vs Riding, Art of Death +30% vs Humanoid).
    #[serde(default)]
    pub powermod_pct: i32,
    /// Battle-start Overcharge stage up (e.g. Demonic Bodhisattva: +2 OC on first NP).
    #[serde(default)]
    pub oc_up: u8,
    /// Party NP charge triggered when the holder dies (`deadFunction`, e.g. Battle of Camlann +10%/+15%, Merciless One +15%/+20%).
    #[serde(default)]
    pub on_death_party_np: i32,
    /// True if this CE has an event-only `upDamage` (+100%/+200%) bonus in Atlas.
    #[serde(default)]
    pub event_bonus: bool,
}

/// Lookup combat passive multipliers for any CN Craft Essence from the auto-generated Atlas DB.
pub fn ce_passive_by_name(name: &str, mlb: bool) -> Option<CePassiveEffect> {
    crate::ce_data::lookup_ce_passive(name, mlb)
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
    /// `BattleSimEnv` 1.00x expected raw damage (including overkill) for calibration alignment.
    #[serde(default)]
    pub sim_expected_raw_dmg: i32,
    /// `BattleSimEnv` 1.00x expected effective HP delta for calibration alignment.
    #[serde(default)]
    pub sim_expected_eff_dmg: i32,
    /// `BattleSimEnv` expected post-NP refund per slot (`0` if slot did not fire NP).
    #[serde(default)]
    pub sim_expected_np_refund: [i32; 3],
}

/// Structured enemy metadata for upcoming waves (after current stage), populated from static
/// Atlas Academy quest data so lookahead search models real class/attribute/trait multipliers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpcomingEnemySpec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hp: i32,
    #[serde(default)]
    pub class_id: u8,
    #[serde(default)]
    pub attribute: u8,
    #[serde(default)]
    pub traits: u64,
    #[serde(default)]
    pub charge_turn: i32,
    #[serde(default)]
    pub atk: i32,
    #[serde(default)]
    pub bar_hps: Vec<i32>,
}

/// Persistent class-filtered upDamageSpecial from a verified field skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldDamageBonus {
    pub class_id: u8,
    #[serde(default)]
    pub additional_classes: u32,
    pub per_mille: i32,
}

impl FieldDamageBonus {
    pub fn applies_to(self, class: u8) -> bool {
        class == self.class_id || (class < 32 && self.additional_classes & (1 << class) != 0)
    }
}

pub trait BattleVision {
    fn field_damage_bonus(&self) -> Option<FieldDamageBonus> { None }
    /// An offline simulation already owns exact cooldowns, buffs and enemy state.
    fn simulated_state(&self) -> Option<&crate::BattleSimEnv> { None }
    fn skill_cooldown(&self, _slot: usize, _skill: usize) -> Option<u8> { None }
    fn master_cooldown(&self, _skill: usize) -> Option<u8> { None }
    fn get_stage(&self) -> i32 {
        1
    }
    fn get_stage_total(&self) -> i32 {
        1
    }
    fn get_field_servant(&self, _pos: usize) -> i32 {
        0
    }
    fn get_field_servant_runtime(&self, _pos: usize) -> ServantRuntimeStats {
        ServantRuntimeStats::default()
    }
    /// Number of backline reserve servants (default `0` for backward compatibility).
    fn get_backline_len(&self) -> usize {
        0
    }
    /// Backline reserve servant ID at `idx` (`0..3`), `0` if empty/unknown.
    fn get_backline_servant(&self, _idx: usize) -> i32 {
        0
    }
    /// Backline reserve servant NP (`0..=300`) at `idx`.
    fn get_backline_servant_np(&self, _idx: usize) -> i32 {
        0
    }
    /// Backline reserve servant HP at `idx` (`UNKNOWN` = default).
    fn get_backline_servant_hp(&self, _idx: usize) -> i32 {
        UNKNOWN
    }
    /// Backline reserve servant runtime stats at `idx`.
    fn get_backline_servant_runtime(&self, _idx: usize) -> ServantRuntimeStats {
        ServantRuntimeStats::default()
    }
    fn get_enemy_hp(&self, _pos: usize) -> i32 {
        UNKNOWN
    }
    fn get_enemy_np(&self, _pos: usize) -> (i32, i32) {
        (0, 0)
    }
    /// Remaining Break Bars (0 for normal enemies, 1..=3 for multi-bar Bosses).
    fn get_enemy_break_bars(&self, _pos: usize) -> u8 {
        0
    }
    /// Objective subsequent Break Bar HPs (after the current bar), when known from Atlas quest DB.
    fn get_enemy_bar_hps(&self, _pos: usize) -> Vec<i32> {
        Vec::new()
    }
    /// Objective structured Break Triggers for subsequent Break Bars, when known from quest DB.
    fn get_enemy_break_triggers(&self, _pos: usize) -> Vec<Vec<crate::sim_env::BreakTrigger>> {
        Vec::new()
    }
    /// True when enemy `pos`'s Noble Phantasm hits all frontline allies (AoE NP).
    fn get_enemy_np_is_aoe(&self, _pos: usize) -> bool {
        false
    }
    /// True when enemy `pos`'s Noble Phantasm removes all buffs before dealing damage.
    fn get_enemy_np_pre_buff_clear(&self, _pos: usize) -> bool {
        false
    }
    /// Number of newest buffs stripped from all frontline allies before enemy `pos`'s T1 action.
    fn get_enemy_t1_pre_attack_buff_clear(&self, _pos: usize) -> u8 {
        0
    }
    /// Raw quest enemy ATK, if known (zero otherwise).
    fn get_enemy_base_atk(&self, _pos: usize) -> i32 {
        0
    }
    /// Objective enemy attribute (`ATTR_SKY..ATTR_BEAST`, `0` = Unknown).
    fn get_enemy_attribute(&self, _pos: usize) -> u8 {
        0
    }
    /// Objective enemy trait bitmask (`TRAIT_*` flags in `skill_effects`).
    fn get_enemy_traits(&self, _pos: usize) -> u64 {
        0
    }
    /// Observed active Invincible turns on enemy `pos` (`> 0` blocks attacks without Pierce Invul).
    fn get_enemy_invul_turns(&self, _pos: usize) -> u8 {
        0
    }
    /// Observed active Evade turns on enemy `pos` (`> 0` blocks attacks without Sure Hit / Pierce Invul).
    fn get_enemy_evade_turns(&self, _pos: usize) -> u8 {
        0
    }
    /// Observed active Defense Up % on enemy `pos` (e.g. `20..50` when Def Up icon visible).
    fn get_enemy_def_up_pct(&self, _pos: usize) -> i32 {
        0
    }
    /// Observed active Guts revival HP on enemy `pos` (`0` = none).
    fn get_enemy_guts(&self, _pos: usize) -> i32 {
        0
    }
    /// Visually observed defense icons on ally `pos`: `(solemn_def, invul, evade)`.
    fn get_ally_observed_defense(&self, _pos: usize) -> (bool, bool, bool) {
        (false, false, false)
    }
    /// Visually observed Pierce Invincibility status on ally `pos`.
    fn get_ally_pierce_invul(&self, _pos: usize) -> bool {
        false
    }
    /// Visually observed Sure Hit status on ally `pos`.
    fn get_ally_sure_hit(&self, _pos: usize) -> bool {
        false
    }
    fn get_field_servant_np(&self, _pos: usize) -> i32 {
        UNKNOWN
    }
    fn get_field_servant_hp(&self, _pos: usize) -> i32 {
        UNKNOWN
    }
    fn is_skill_ready(&self, _servant: usize, _skill: usize) -> bool {
        false
    }
    fn is_hougu_ready(&self) -> [bool; 3] {
        [false; 3]
    }
    /// Ally NP-seal flags (`宝具封印` / `无法行动`) for the current turn, known before card taps.
    fn is_hougu_sealed(&self) -> [bool; 3] {
        [false; 3]
    }
    /// Active enemy Noble Phantasm damage resistance `(resist_pct 0..=100, remaining_turns)`
    /// from objective quest/boss buffs (e.g. Goetia's Nega-Summon: `(100, 3)`).
    fn get_enemy_np_resist(&self) -> (u8, u8) {
        (0, 0)
    }
    /// True when an enemy will unleash a lethal AoE Pierce-Invincibility Noble Phantasm at the
    /// end of this turn (e.g. Goetia Turn 1 Reloading Humanity -> Ars Almadel Salomonis).
    fn has_enemy_pierce_nuke_this_turn(&self) -> bool {
        false
    }
    fn get_card_color(&self) -> [i32; 5] {
        [UNKNOWN; 5]
    }
    /// Servant slot owner (0..=2) for each of the 5 command cards (used for Brave Chain & corpse-locking).
    fn get_card_groups(&self) -> [usize; 5] {
        [0, 1, 2, 0, 1]
    }
    fn is_card_sealed(&self) -> [bool; 5] {
        [false; 5]
    }
    fn get_card_resist(&self) -> [i32; 8] {
        [0; 8]
    }
    fn get_card_critical_rate(&self) -> [i32; 5] {
        [0; 5]
    }
    /// Current crit stars visible on the battle skill screen (`0..=99`).
    fn get_stars(&self) -> i32 {
        0
    }
    /// Total remaining enemies in the current wave (including those currently on field,
    /// e.g. `敌方单位 还剩4名` -> `4`, meaning 3 on field + 1 reinforcement in reserve).
    fn get_wave_remaining_enemies(&self) -> i32 {
        UNKNOWN
    }
    /// Optional max enemy HP in upcoming waves (from quest knowledge base), if known.
    fn upcoming_wave_max_hp(&self) -> Option<i32> {
        None
    }
    /// Optional per-wave enemy HPs for upcoming waves (after current stage), used by lookahead search.
    fn upcoming_waves(&self) -> Vec<[i32; 3]> {
        self.upcoming_wave_max_hp()
            .map(|hp| vec![[hp, 0, 0]])
            .unwrap_or_default()
    }
    /// Optional rich per-wave enemy metadata (class, attribute, traits, charge turn, break bars)
    /// for upcoming waves after the current stage. When non-empty, `BattleSimEnv::from_vision`
    /// uses this instead of bare `upcoming_waves()` HP arrays.
    fn upcoming_wave_enemies(&self) -> Vec<Vec<UpcomingEnemySpec>> {
        Vec::new()
    }
    /// Optional enemy class ID (`0..=14`, matching `ExactServantProfile.class_id`) for class affinity.
    fn get_enemy_class(&self, _pos: usize) -> Option<u8> {
        None
    }
    /// Equipped Master Mystic Code `(mc_id, level 1..=10)`, if known.
    fn get_mystic_code(&self) -> Option<(u32, u8)> {
        None
    }
    /// Whether Master skill slot `0..=2` is off cooldown and ready to cast.
    fn is_master_skill_ready(&self, _skill: usize) -> bool {
        true
    }
    /// Online-calibrated NP damage multiplier for `servant_id` (default `1.0`).
    fn get_np_dmg_scale(&self, _servant_id: i32) -> f64 {
        1.0
    }
    /// Online-calibrated global facecard damage multiplier (default `1.0`).
    fn get_facecard_dmg_scale(&self) -> f64 {
        1.0
    }
    /// Online-calibrated per-servant facecard damage multiplier (defaults to global `get_facecard_dmg_scale()`).
    fn get_facecard_dmg_scale_for(&self, _servant_id: i32) -> f64 {
        self.get_facecard_dmg_scale()
    }
    /// Online-calibrated NP refund multiplier for `servant_id` (default `1.0`).
    fn get_np_refund_scale(&self, _servant_id: i32) -> f64 {
        1.0
    }
}

/// Reconcile an observed NP value with the pixel-level ready invariant and model prior.
/// A ready, unsealed NP bar proves at least 100%, while a prior can retain overcharge.
pub fn reconcile_np_observation(observed: i32, prior: i32, pixel_ready: bool, sealed: bool) -> i32 {
    if pixel_ready && !sealed && observed < 100 {
        return prior.max(100);
    }
    if observed >= 0 { observed } else { prior }
}

#[cfg(test)]
mod np_reconciliation_tests {
    use super::reconcile_np_observation;

    #[test]
    fn ready_pixel_rejects_low_ocr_and_preserves_overcharge_prior() {
        assert_eq!(reconcile_np_observation(0, -1, true, false), 100);
        assert_eq!(reconcile_np_observation(0, 300, true, false), 300);
        assert_eq!(reconcile_np_observation(-1, 200, true, false), 200);
    }

    #[test]
    fn sealed_np_does_not_use_ready_pixel_as_a_lower_bound() {
        assert_eq!(reconcile_np_observation(0, 300, true, true), 0);
        assert_eq!(reconcile_np_observation(-1, 300, true, true), 300);
    }
}

pub struct NullVision;
impl BattleVision for NullVision {}

pub trait BattlePolicy: Send {
    fn reset(&mut self);
    fn begin_turn(&mut self, vision: &dyn BattleVision, turn: u32);
    /// Synchronize internal live-turn snapshot from `vision` without running skill search.
    /// Wrapper policies (e.g. `ScriptedFallbackPolicy`) call this before emitting scripted
    /// skills so subsequent `skill_confirmed()` callbacks preserve all buffs and cooldowns.
    fn sync_live_snapshot(&mut self, _vision: &dyn BattleVision) {}
    fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<SkillAction>;
    fn skill_confirmed(&mut self, _action: SkillAction) {}
    fn select_cards(&mut self, vision: &dyn BattleVision) -> String;
    /// Stage only the sequence actually dispatched. A later command retry replaces it.
    fn cards_dispatched(&mut self, _vision: &dyn BattleVision, _keys: &str, _target: i32) {}
    fn requires_script(&self) -> bool { false }
    /// Whether this policy benefits from peeking at the dealt command hand before casting skills.
    /// Policies executing a fixed turn with no skills return `false` to skip the round-trip.
    fn needs_hand_peek_before_skills(&self, _turn: u32) -> bool {
        true
    }
    fn take_stop(&mut self) -> Option<String> {
        None
    }
    fn allows_mid_fight(&self) -> bool {
        true
    }
    fn target(&self) -> i32 {
        UNKNOWN
    }
    fn plan_summary(&self) -> Option<TurnPlanSummary> {
        None
    }
    fn eval_report(&self) -> Option<String> {
        None
    }
}
