//! High-speed pure-Rust in-memory FGO multi-turn battle simulator.
//!
//! Designed for online multi-wave lookahead search (MPC / Rollout), offline policy
//! benchmarking, and future RL (PPO) training.
//! Models:
//! - 447-servant exact ATK, NP multipliers, NP types/colors, real 5-card decks, and structured skills
//! - Live `ServantRuntimeStats` (real ATK with plausibility fallback, NP1..5 scaling, skill-lv scaling, CE passives)
//! - Full 15-class FGO class affinity matrix (2.0x / 1.5x / 0.5x) & class ATK bonus
//! - Survival mechanics: Taunt target redirection, Evade/Invul negation, Defense Up mitigation, Guts revival
//! - Arts/Quick NP hit refund & per-turn NP regeneration (`np_per_turn`)
//! - Independent per-buff turn countdowns (`TimedBuff`) so 1T bursts and 3T/5T buffs expire accurately
//! - Multi-wave progression, Break bars, enemy NP cycles, card-lock skills, and corpse-locking rules

use crate::mystic_codes::master_skill_effect;
use crate::policy::{BattlePolicy, BattleVision, ServantRuntimeStats, SkillAction, SkillKind};
use crate::servants_data::servant_spec;
use crate::skill_effects::{PassiveEffect, TargetMode, find_exact_profile, skill_effect_for_form};
use crate::turn::{NP_LV_SCALE, class_atk_bonus, effective_atk, scale_by_skill_lv};

/// Standard FGO 15-class affinity multiplier (`attacker_class` hitting `defender_class`).
/// Class IDs match `skill_effects.rs` (`0=Shielder, 1=Saber, 2=Archer, 3=Lancer, 4=Rider,
/// 5=Caster, 6=Assassin, 7=Berserker, 8=Ruler, 9=Avenger, 10=AlterEgo, 11=MoonCancer,
/// 12=Foreigner, 13=Pretender, 14=Beast`).
pub fn class_affinity(attacker: u8, defender: u8) -> f64 {
    if attacker == 0 || defender == 0 {
        return 1.0;
    }
    match attacker {
        1 => match defender {
            3 | 7 => 2.0,
            2 | 8 => 0.5,
            _ => 1.0,
        },
        2 => match defender {
            1 | 7 => 2.0,
            3 | 8 => 0.5,
            _ => 1.0,
        },
        3 => match defender {
            2 | 7 => 2.0,
            1 | 8 => 0.5,
            _ => 1.0,
        },
        4 => match defender {
            5 | 7 => 2.0,
            6 | 8 => 0.5,
            _ => 1.0,
        },
        5 => match defender {
            6 | 7 => 2.0,
            4 | 8 => 0.5,
            _ => 1.0,
        },
        6 => match defender {
            4 | 7 => 2.0,
            5 | 8 => 0.5,
            _ => 1.0,
        },
        7 => match defender {
            12 => 0.5, // Berserker deals 0.5x to Foreigner
            _ => 1.5,  // Universal 1.5x vs all other non-Shielder classes
        },
        8 => match defender {
            7 | 11 => 2.0,
            9 => 0.5,
            _ => 1.0,
        },
        9 => match defender {
            7 | 8 => 2.0,
            11 => 0.5,
            _ => 1.0,
        },
        10 => match defender {
            4 | 5 | 6 => 1.5,
            7 | 12 => 2.0,
            1 | 2 | 3 | 13 => 0.5,
            _ => 1.0,
        },
        11 => match defender {
            7 | 9 => 2.0,
            8 => 0.5,
            _ => 1.0,
        },
        12 => match defender {
            7 | 12 | 13 => 2.0,
            10 => 0.5,
            _ => 1.0,
        },
        13 => match defender {
            1 | 2 | 3 => 1.5,
            7 | 10 => 2.0,
            4 | 5 | 6 | 12 => 0.5,
            _ => 1.0,
        },
        14 => match defender {
            1..=6 => 1.5,
            7 => 2.0,
            _ => 1.0,
        },
        _ => 1.0,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimedBuff {
    pub atk_up: i32,
    pub card_up: [i32; 3],
    pub extra_up: i32,
    pub np_dmg_up: i32,
    pub crit_up: i32,
    pub np_gain_up: i32,
    pub def_up: i32,
    pub np_per_turn: i32,
    pub turns_left: u8,
}

#[derive(Debug, Clone)]
pub struct SimEnemy {
    pub name: String,
    pub class_id: u8,
    pub max_hp: i32,
    pub hp: i32,
    pub break_bars: u8,
    pub np: i32,
    pub np_max: i32,
    pub stunned_turns: u8,
    pub np_sealed_turns: u8,
}

impl SimEnemy {
    pub fn new(name: impl Into<String>, class_id: u8, hp: i32, np_max: i32) -> Self {
        Self {
            name: name.into(),
            class_id,
            max_hp: hp,
            hp,
            break_bars: 0,
            np: 0,
            np_max,
            stunned_turns: 0,
            np_sealed_turns: 0,
        }
    }

    pub fn with_break_bars(mut self, bars: u8) -> Self {
        self.break_bars = bars;
        self
    }

    pub fn with_np(mut self, np: i32) -> Self {
        self.np = np.max(0);
        self
    }

    pub fn is_alive(&self) -> bool {
        self.hp > 0
    }
}

#[derive(Debug, Clone)]
pub struct SimServant {
    pub id: i32,
    pub hp: i32,
    pub max_hp: i32,
    pub np: i32,
    pub skill_cd: [u8; 3],
    pub runtime: ServantRuntimeStats,
    pub buffs: Vec<TimedBuff>,
    pub card_lock_turns: u8,
    pub taunt_turns: u8,
    pub invul_turns: u8,
    pub guts_hp: i32,
    pub guts_turns: u8,
    pub sleep_turns: u8,
    pub pending_sleep: bool,
    pub np_sealed_turns: u8,
}

impl SimServant {
    pub fn new(id: i32, start_np: i32) -> Self {
        Self {
            id,
            hp: 14_000,
            max_hp: 14_000,
            np: start_np,
            skill_cd: [0; 3],
            runtime: ServantRuntimeStats::default(),
            buffs: Vec::new(),
            card_lock_turns: 0,
            taunt_turns: 0,
            invul_turns: 0,
            guts_hp: 0,
            guts_turns: 0,
            sleep_turns: 0,
            pending_sleep: false,
            np_sealed_turns: 0,
        }
    }

    pub fn with_runtime(mut self, runtime: ServantRuntimeStats) -> Self {
        self.runtime = runtime;
        self
    }

    pub fn with_hp(mut self, hp: i32, max_hp: i32) -> Self {
        self.hp = hp.max(0);
        self.max_hp = max_hp.max(hp).max(1);
        self
    }

    pub fn with_skill_cd(mut self, skill_cd: [u8; 3]) -> Self {
        self.skill_cd = skill_cd;
        self
    }

    pub fn class_id(&self) -> u8 {
        find_exact_profile(self.id).map_or(0, |p| p.class_id)
    }

    fn atk_effective(&self) -> f64 {
        let profile = find_exact_profile(self.id);
        effective_atk(self.runtime, profile).unwrap_or(10_500) as f64
    }

    fn np_mul_scaled(&self) -> f64 {
        let base = find_exact_profile(self.id)
            .map(|p| p.np_mul as f64 / 100.0)
            .unwrap_or(4.5);
        let scale = self
            .runtime
            .np_level
            .map_or(1.0, |lv| NP_LV_SCALE[lv.clamp(1, 5) as usize - 1]);
        base * scale
    }

    pub fn np_type(&self) -> u8 {
        find_exact_profile(self.id)
            .map(|p| p.np_type)
            .unwrap_or_else(|| servant_spec(self.id).np_type)
    }

    fn np_color(&self) -> usize {
        find_exact_profile(self.id)
            .map(|p| p.np_color as usize)
            .unwrap_or_else(|| servant_spec(self.id).np_color as usize)
    }

    fn deck_cards(&self) -> [i32; 5] {
        find_exact_profile(self.id)
            .map(|p| p.deck_cards.map(|c| c as i32))
            .unwrap_or([0, 0, 1, 2, 2])
    }

    pub fn extra_aoe(&self) -> bool {
        find_exact_profile(self.id).is_some_and(|p| p.extra_aoe)
    }

    pub fn passive(&self) -> PassiveEffect {
        find_exact_profile(self.id).map_or(PassiveEffect::EMPTY, |p| p.passive)
    }

    pub fn total_atk_up(&self) -> i32 {
        self.passive().atk_up
            + self.runtime.ce_effect.atk_up
            + self.buffs.iter().map(|b| b.atk_up).sum::<i32>()
    }

    pub fn total_card_up(&self, col: usize) -> i32 {
        let c = col.min(2);
        self.passive().card_up[c]
            + self.runtime.ce_effect.card_up[c]
            + self.buffs.iter().map(|b| b.card_up[c]).sum::<i32>()
    }

    pub fn total_extra_up(&self) -> i32 {
        self.passive().extra_up + self.buffs.iter().map(|b| b.extra_up).sum::<i32>()
    }

    pub fn total_np_dmg_up(&self) -> i32 {
        self.passive().np_dmg_up
            + self.runtime.ce_effect.np_dmg_up
            + self.buffs.iter().map(|b| b.np_dmg_up).sum::<i32>()
    }

    pub fn total_crit_up(&self) -> i32 {
        self.passive().crit_up
            + self.runtime.ce_effect.crit_up
            + self.buffs.iter().map(|b| b.crit_up).sum::<i32>()
    }

    pub fn total_np_gain_up(&self) -> i32 {
        self.passive().np_gain_up + self.buffs.iter().map(|b| b.np_gain_up).sum::<i32>()
    }

    pub fn total_def_up(&self) -> i32 {
        self.buffs.iter().map(|b| b.def_up).sum::<i32>().clamp(0, 100)
    }

    pub fn total_np_per_turn(&self) -> i32 {
        self.passive().np_per_turn + self.buffs.iter().map(|b| b.np_per_turn).sum::<i32>()
    }

    pub fn flat_dmg(&self) -> i32 {
        self.passive().flat_dmg
    }

    pub fn star_per_turn(&self) -> i32 {
        self.passive().star_per_turn
    }

    fn take_enemy_damage(&mut self, raw_dmg: i32, attacker_class: u8) {
        if self.hp <= 0 || self.invul_turns > 0 {
            return;
        }
        let aff = class_affinity(attacker_class, self.class_id());
        let def_mul = 1.0 - (self.total_def_up() as f64) / 100.0;
        let final_dmg = ((raw_dmg as f64) * aff * def_mul).max(0.0) as i32;
        self.hp = (self.hp - final_dmg).max(0);
        if self.hp == 0 && self.guts_turns > 0 && self.guts_hp > 0 {
            self.hp = self.guts_hp.min(self.max_hp).max(1);
            self.guts_hp = 0;
            self.guts_turns = 0;
        } else if self.hp > 0 {
            self.np = (self.np + 5).min(300);
        }
    }

    fn tick_end_of_turn(&mut self) {
        if self.hp > 0 && self.sleep_turns == 0 {
            let regen = self.total_np_per_turn();
            if regen > 0 {
                self.np = (self.np + regen).min(300);
            }
        }
        for cd in &mut self.skill_cd {
            *cd = cd.saturating_sub(1);
        }
        self.card_lock_turns = self.card_lock_turns.saturating_sub(1);
        self.taunt_turns = self.taunt_turns.saturating_sub(1);
        self.invul_turns = self.invul_turns.saturating_sub(1);
        self.guts_turns = self.guts_turns.saturating_sub(1);
        if self.guts_turns == 0 {
            self.guts_hp = 0;
        }
        self.sleep_turns = self.sleep_turns.saturating_sub(1);
        self.np_sealed_turns = self.np_sealed_turns.saturating_sub(1);
        for b in &mut self.buffs {
            b.turns_left = b.turns_left.saturating_sub(1);
        }
        self.buffs.retain(|b| b.turns_left > 0);
        if self.pending_sleep {
            self.pending_sleep = false;
            self.buffs.clear();
            self.sleep_turns = 10;
            self.taunt_turns = self.taunt_turns.max(3);
        }
    }
}

#[derive(Debug, Clone)]
pub struct SimQuest {
    pub name: String,
    pub waves: Vec<Vec<SimEnemy>>,
}

#[derive(Debug, Clone)]
pub struct SimResult {
    pub cleared: bool,
    pub turns: u32,
    pub total_skills_cast: u32,
    pub final_party_hp: [i32; 3],
    pub hp_ratio: f64,
}

#[derive(Debug, Clone)]
pub struct BattleSimEnv {
    pub quest: SimQuest,
    pub wave_reserves: Vec<Vec<SimEnemy>>,
    pub party: [SimServant; 3],
    pub wave_idx: usize,
    pub turn: u32,
    pub hand_colors: [i32; 5],
    pub hand_groups: [usize; 5],
    pub hand_crit: [i32; 5],
    pub stars: i32,
    pub mystic_code: Option<(u32, u8)>,
    pub master_skill_cd: [u8; 3],
    pub facecard_dmg_scale: f64,
    pub facecard_dmg_scales: [f64; 3],
    pub np_dmg_scales: [f64; 3],
    pub np_refund_scales: [f64; 3],
    deck_cursor: usize,
    rng_state: u64,
    pub total_skills_cast: u32,
}

impl BattleSimEnv {
    pub fn new(quest: SimQuest, party: [SimServant; 3], seed: u64) -> Self {
        let reserve_len = quest.waves.len();
        let mut env = Self {
            quest,
            wave_reserves: vec![Vec::new(); reserve_len],
            party,
            wave_idx: 0,
            turn: 0,
            hand_colors: [0, 1, 2, 0, 2],
            hand_groups: [0, 1, 2, 0, 1],
            hand_crit: [0; 5],
            stars: 0,
            mystic_code: None,
            master_skill_cd: [0; 3],
            facecard_dmg_scale: 1.0,
            facecard_dmg_scales: [1.0; 3],
            np_dmg_scales: [1.0; 3],
            np_refund_scales: [1.0; 3],
            deck_cursor: 0,
            rng_state: seed.max(1),
            total_skills_cast: 0,
        };
        env.deal_hand();
        env
    }

    pub fn with_mystic_code(mut self, mc: Option<(u32, u8)>) -> Self {
        self.mystic_code = mc;
        self
    }

    pub fn with_master_skill_cd(mut self, cds: [u8; 3]) -> Self {
        self.master_skill_cd = cds;
        self
    }

    /// Construct a live multi-wave simulation snapshot directly from `BattleVision`.
    pub fn from_vision(
        vision: &dyn BattleVision,
        tracked_buffs: &[Vec<TimedBuff>; 3],
        initial_hp: &[i32; 3],
        seed: u64,
    ) -> Self {
        let mut current_wave = Vec::new();
        let rem_total = vision.get_wave_remaining_enemies();
        let last_alive_slot = (0..3).rev().find(|&pos| vision.get_enemy_hp(pos) > 0);
        if let Some(last_pos) = last_alive_slot {
            let alive_cnt = (0..3).filter(|&p| vision.get_enemy_hp(p) > 0).count() as i32;
            let end_pos = if rem_total > alive_cnt { 2 } else { last_pos };
            for pos in 0..=end_pos {
                let hp = vision.get_enemy_hp(pos);
                if hp > 0 {
                    let (en_np, en_np_max) = vision.get_enemy_np(pos);
                    let np_max = if en_np_max > 0 { en_np_max } else { 4 };
                    let class_id = vision.get_enemy_class(pos).unwrap_or(0);
                    let break_bars = vision.get_enemy_break_bars(pos);
                    current_wave.push(
                        SimEnemy::new(format!("E{}", pos + 1), class_id, hp, np_max)
                            .with_break_bars(break_bars)
                            .with_np(en_np),
                    );
                } else {
                    current_wave.push(SimEnemy::new(format!("E{}", pos + 1), 0, 0, 4));
                }
            }
        } else {
            current_wave.push(SimEnemy::new("E1", 0, 30_000, 4));
        }

        let mut waves = vec![current_wave];
        let stage = vision.get_stage().max(1);
        let stage_total = vision.get_stage_total().max(stage);
        let rem = (stage_total - stage).max(0) as usize;
        if rem > 0 {
            let upcoming = vision.upcoming_waves();
            if !upcoming.is_empty() {
                for (idx, wave_hps) in upcoming.into_iter().take(rem).enumerate() {
                    let enemies: Vec<SimEnemy> = wave_hps
                        .into_iter()
                        .enumerate()
                        .filter(|&(_, hp)| hp > 0)
                        .map(|(e_i, hp)| SimEnemy::new(format!("W{}-E{}", idx + 2, e_i + 1), 0, hp, 4))
                        .collect();
                    if !enemies.is_empty() {
                        waves.push(enemies);
                    }
                }
            } else {
                let cur_max_hp = waves[0]
                    .iter()
                    .map(|e| e.max_hp)
                    .max()
                    .unwrap_or(45_000);
                let cur_count = waves[0].len();
                let fallback_hp = vision
                    .upcoming_wave_max_hp()
                    .unwrap_or_else(|| ((cur_max_hp as f64) * 1.25).round() as i32)
                    .clamp(25_000, 220_000);
                for w in 0..rem {
                    let is_last = w + 1 == rem;
                    let enemies = if cur_count == 1 {
                        let hp = if is_last {
                            ((fallback_hp as f64) * 1.15).round().min(240_000.0) as i32
                        } else {
                            fallback_hp
                        };
                        vec![SimEnemy::new(if is_last { "Boss" } else { "Mid" }, 0, hp, 4)]
                    } else if is_last {
                        vec![
                            SimEnemy::new("Boss", 0, fallback_hp, 4),
                            SimEnemy::new("MobA", 0, (fallback_hp / 3).max(12_000), 3),
                        ]
                    } else {
                        vec![
                            SimEnemy::new("MidA", 0, (fallback_hp / 2).max(18_000), 3),
                            SimEnemy::new("MidB", 0, (fallback_hp / 2).max(18_000), 3),
                        ]
                    };
                    waves.push(enemies);
                }
            }
        }

        let hougu_ready = vision.is_hougu_ready();
        let hougu_sealed = vision.is_hougu_sealed();
        let party: [SimServant; 3] = std::array::from_fn(|i| {
            let id = vision.get_field_servant(i);
            let np_raw = vision.get_field_servant_np(i);
            let np = if np_raw >= 0 {
                np_raw
            } else if hougu_ready[i] {
                100
            } else {
                0
            };
            let hp_raw = vision.get_field_servant_hp(i);
            let hp = if hp_raw > 0 { hp_raw } else { 14_000 };
            let max_hp = initial_hp[i].max(hp);
            let skill_cd = std::array::from_fn(|k| {
                if vision.is_skill_ready(i, k) { 0 } else { 3 }
            });
            let mut s = SimServant::new(id, np)
                .with_runtime(vision.get_field_servant_runtime(i))
                .with_hp(hp, max_hp)
                .with_skill_cd(skill_cd);
            s.np_sealed_turns = if hougu_sealed[i] { 1 } else { 0 };
            s.buffs = tracked_buffs[i].clone();
            s
        });

        let mut env = Self::new(
            SimQuest {
                name: "live_snapshot".into(),
                waves,
            },
            party,
            seed,
        );
        env.mystic_code = vision.get_mystic_code();
        env.master_skill_cd = std::array::from_fn(|k| {
            if vision.is_master_skill_ready(k) { 0 } else { 5 }
        });
        env.stars = vision.get_stars().clamp(0, 99);
        // Populate reinforcement reserves for multi-enemy reinforcement waves (`敌方单位 还剩N名`).
        let rem_total = vision.get_wave_remaining_enemies();
        let living_now = env.current_enemies().iter().filter(|e| e.is_alive()).count();
        if rem_total > living_now as i32 && living_now > 0 {
            let reserve_cnt = ((rem_total as usize) - living_now).min(24);
            let avg_hp: i32 = (env
                .current_enemies()
                .iter()
                .filter(|e| e.is_alive())
                .map(|e| e.hp as i64)
                .sum::<i64>()
                / (living_now as i64)) as i32;
            let template_class = env
                .current_enemies()
                .iter()
                .find(|e| e.is_alive())
                .map_or(0, |e| e.class_id);
            if let Some(reserves) = env.wave_reserves.get_mut(0) {
                for r_idx in 0..reserve_cnt {
                    reserves.push(SimEnemy::new(
                        format!("W1R{}", r_idx + 1),
                        template_class,
                        avg_hp.max(5_000),
                        4,
                    ));
                }
            }
        }
        env.facecard_dmg_scale = vision.get_facecard_dmg_scale();
        env.facecard_dmg_scales =
            std::array::from_fn(|i| vision.get_facecard_dmg_scale_for(env.party[i].id));
        env.np_dmg_scales = std::array::from_fn(|i| vision.get_np_dmg_scale(env.party[i].id));
        env.np_refund_scales = std::array::from_fn(|i| vision.get_np_refund_scale(env.party[i].id));
        // If real command cards are already visible (e.g. unit tests), sync them;
        // otherwise reflect observed skill-screen crit stars into dealt hand crit rates.
        let v_cols = vision.get_card_color();
        if v_cols.iter().all(|&c| (0..=2).contains(&c)) {
            env.hand_colors = v_cols;
            env.hand_groups = vision.get_card_groups();
            let v_crit = vision.get_card_critical_rate();
            for i in 0..5 {
                env.hand_crit[i] = v_crit[i].clamp(0, 10);
            }
        } else if env.stars > 0 {
            env.apply_stars_to_hand_crit();
        }
        env
    }

    /// Clone an existing snapshot with a fresh CRN seed without re-querying `BattleVision`.
    pub fn clone_with_seed(&self, seed: u64, keep_initial_hand: bool) -> Self {
        let mut env = self.clone();
        env.rng_state = seed.max(1);
        env.deck_cursor = 0;
        if !keep_initial_hand {
            env.deal_hand();
        }
        env
    }

    fn next_rand(&mut self) -> u64 {
        // Fast deterministic xorshift64* PRNG for reproducible offline benchmarks & MPC rollouts.
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    fn apply_stars_to_hand_crit(&mut self) {
        let star_base = (self.stars / 5).clamp(0, 10);
        for i in 0..5 {
            let g = self.hand_groups[i].min(2);
            let crit_focus_bonus = if self.party[g].total_crit_up() >= 30 { 2 } else { 0 };
            let jitter = (self.next_rand() % 3) as i32;
            self.hand_crit[i] = (star_base + crit_focus_bonus + jitter).clamp(0, 10);
        }
    }

    fn deal_hand(&mut self) {
        // Check if any alive servant has an active card-lock buff (e.g. Ciel S3).
        if let Some(lock_pos) = self
            .party
            .iter()
            .position(|s| s.hp > 0 && s.card_lock_turns > 0)
        {
            self.hand_groups = [lock_pos; 5];
            self.hand_colors = self.party[lock_pos].deck_cards();
            let base = (self.stars / 5).clamp(7, 10);
            self.hand_crit = [base, base, (base - 1).max(6), (base - 1).max(6), (base - 2).max(5)];
            return;
        }
        // Build deterministic 15-card deck from each alive servant's real 5-card distribution.
        let mut deck: Vec<(usize, i32)> = Vec::with_capacity(15);
        for (pos, s) in self.party.iter().enumerate() {
            if s.hp <= 0 || s.id == 0 {
                continue;
            }
            for c in s.deck_cards() {
                deck.push((pos, c));
            }
        }
        if deck.is_empty() {
            return;
        }
        for i in (1..deck.len()).rev() {
            let j = (self.next_rand() as usize) % (i + 1);
            deck.swap(i, j);
        }
        let start = (self.deck_cursor * 5) % deck.len();
        self.deck_cursor = (self.deck_cursor + 1) % 3;
        for i in 0..5 {
            let (g, c) = deck[(start + i) % deck.len()];
            self.hand_groups[i] = g;
            self.hand_colors[i] = c;
        }
        self.apply_stars_to_hand_crit();
    }

    pub fn is_cleared(&self) -> bool {
        self.wave_idx >= self.quest.waves.len()
    }

    pub fn is_defeated(&self) -> bool {
        self.party.iter().all(|s| s.id == 0 || s.hp <= 0)
    }

    pub fn party_hp_ratio(&self) -> f64 {
        let mut cur = 0i64;
        let mut max = 0i64;
        for s in &self.party {
            if s.id != 0 {
                cur += s.hp.max(0) as i64;
                max += s.max_hp.max(1) as i64;
            }
        }
        if max <= 0 { 0.0 } else { (cur as f64) / (max as f64) }
    }

    pub fn current_enemies(&self) -> &[SimEnemy] {
        self.quest.waves.get(self.wave_idx).map_or(&[], Vec::as_slice)
    }

    pub fn apply_skill_action(&mut self, act: SkillAction) {
        match act.kind {
            SkillKind::Servant => {
                if act.servant >= 3
                    || act.skill >= 3
                    || self.party[act.servant].hp <= 0
                    || self.party[act.servant].sleep_turns > 0
                    || self.party[act.servant].skill_cd[act.skill] > 0
                {
                    return;
                }
                let spec = servant_spec(self.party[act.servant].id);
                let eff = skill_effect_for_form(
                    spec,
                    act.skill,
                    self.party[act.servant].runtime.skill_form,
                );
                if eff.is_empty() {
                    return;
                }
                // Enforce objective NP-cost prerequisite (e.g. skills requiring >= 100% NP).
                if eff.np_cost > 0 && self.party[act.servant].np < eff.np_cost {
                    return;
                }
                if eff.drains_self_np {
                    self.party[act.servant].np = 0;
                } else if eff.np_cost > 0 {
                    self.party[act.servant].np = (self.party[act.servant].np - eff.np_cost).max(0);
                }
                let sk_lv = self.party[act.servant]
                    .runtime
                    .skill_levels
                    .map(|lvs| lvs[act.skill]);
                self.party[act.servant].skill_cd[act.skill] = eff.cooldown.max(1);
                self.total_skills_cast += 1;

                let recipients: Vec<usize> = match eff.target {
                    TargetMode::Party => (0..3).filter(|&i| self.party[i].hp > 0).collect(),
                    TargetMode::SingleAlly => {
                        let t = act.target.saturating_sub(1).min(2);
                        if self.party[t].hp > 0 { vec![t] } else { vec![] }
                    }
                    TargetMode::OtherAllies => (0..3)
                        .filter(|&i| i != act.servant && self.party[i].hp > 0)
                        .collect(),
                    TargetMode::SelfOnly => vec![act.servant],
                    TargetMode::Enemy => (0..3).filter(|&i| self.party[i].hp > 0).collect(),
                };

                let scaled_charge = scale_by_skill_lv(eff.np_charge, sk_lv);
                let scaled_self_charge = scale_by_skill_lv(eff.self_np_charge, sk_lv);
                let scaled_regen = scale_by_skill_lv(eff.np_per_turn, sk_lv);
                let scaled_np_gain = scale_by_skill_lv(eff.np_gain_up, sk_lv);
                let scaled_atk = scale_by_skill_lv(eff.atk_up, sk_lv);
                let scaled_card = [
                    scale_by_skill_lv(eff.card_up[0], sk_lv),
                    scale_by_skill_lv(eff.card_up[1], sk_lv),
                    scale_by_skill_lv(eff.card_up[2], sk_lv),
                ];
                let scaled_extra = scale_by_skill_lv(eff.extra_up, sk_lv);
                let scaled_np_dmg = scale_by_skill_lv(eff.np_dmg_up, sk_lv);
                let scaled_crit = scale_by_skill_lv(eff.crit_up, sk_lv);
                let scaled_def = scale_by_skill_lv(eff.def_up, sk_lv);
                let dur = eff.buff_turns.max(1);

                if scaled_self_charge > 0 {
                    let caster = &mut self.party[act.servant];
                    caster.np = (caster.np + scaled_self_charge).min(300);
                }

                let local_np_gain = if eff.np_gain_party { 0 } else { scaled_np_gain };
                if eff.np_gain_party && scaled_np_gain > 0 {
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.buffs.push(TimedBuff {
                                np_gain_up: scaled_np_gain,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                    }
                }

                for &r in &recipients {
                    let s = &mut self.party[r];
                    s.np = (s.np + scaled_charge).min(300);
                    if scaled_atk > 0
                        || scaled_card != [0, 0, 0]
                        || scaled_extra > 0
                        || scaled_np_dmg > 0
                        || scaled_crit > 0
                        || local_np_gain > 0
                        || scaled_def > 0
                        || scaled_regen > 0
                    {
                        s.buffs.push(TimedBuff {
                            atk_up: scaled_atk,
                            card_up: scaled_card,
                            extra_up: scaled_extra,
                            np_dmg_up: scaled_np_dmg,
                            crit_up: scaled_crit,
                            np_gain_up: local_np_gain,
                            def_up: scaled_def,
                            np_per_turn: scaled_regen,
                            turns_left: dur,
                        });
                    }
                    if eff.heal {
                        s.hp = (s.hp + 3_000).min(s.max_hp);
                    }
                    if eff.taunt_turns > 0 {
                        s.taunt_turns = s.taunt_turns.max(eff.taunt_turns);
                    }
                    if eff.invul_turns > 0 {
                        s.invul_turns = s.invul_turns.max(eff.invul_turns);
                    }
                    if eff.guts_hp > 0 && s.guts_turns == 0 {
                        s.guts_hp = eff.guts_hp;
                        s.guts_turns = eff.buff_turns.max(3);
                    }
                    if eff.end_turn_sleep {
                        s.pending_sleep = true;
                    }
                }
                if eff.cd_reduce > 0 {
                    if eff.cd_reduce_self {
                        for k in 0..3 {
                            if k != act.skill {
                                self.party[act.servant].skill_cd[k] =
                                    self.party[act.servant].skill_cd[k].saturating_sub(eff.cd_reduce);
                            }
                        }
                    } else {
                        for &r in &recipients {
                            for k in 0..3 {
                                if r == act.servant && k == act.skill {
                                    continue;
                                }
                                self.party[r].skill_cd[k] =
                                    self.party[r].skill_cd[k].saturating_sub(eff.cd_reduce);
                            }
                        }
                    }
                }
                if eff.np_seal_turns > 0 {
                    if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                        for en in wave.iter_mut().filter(|e| e.is_alive()) {
                            en.np_sealed_turns = en.np_sealed_turns.max(eff.np_seal_turns);
                        }
                    }
                }
                if eff.star_gain > 0 {
                    self.stars = (self.stars + eff.star_gain).min(99);
                    self.apply_stars_to_hand_crit();
                }
                if eff.card_lock {
                    self.party[act.servant].card_lock_turns = 1;
                    self.deal_hand();
                }
            }
            SkillKind::Master => {
                if act.skill >= 3 || self.master_skill_cd[act.skill] > 0 {
                    return;
                }
                if let Some((mc_id, lv)) = self.mystic_code {
                    let Some(eff) = master_skill_effect(mc_id, lv, act.skill) else {
                        return;
                    };
                    if eff.is_order_change {
                        return;
                    }
                    self.master_skill_cd[act.skill] = eff.cooldown;
                    self.total_skills_cast += 1;

                    let recipients: Vec<usize> = match eff.target {
                        TargetMode::Party | TargetMode::Enemy => {
                            (0..3).filter(|&i| self.party[i].hp > 0).collect()
                        }
                        TargetMode::SingleAlly => {
                            let t = act.target.saturating_sub(1).min(2);
                            if self.party[t].hp > 0 { vec![t] } else { vec![] }
                        }
                        TargetMode::OtherAllies => {
                            (0..3).filter(|&i| self.party[i].hp > 0).collect()
                        }
                        TargetMode::SelfOnly => {
                            let t = act.target.saturating_sub(1).min(2);
                            if self.party[t].hp > 0 { vec![t] } else { vec![0] }
                        }
                    };

                    let dur = eff.buff_turns.max(1);
                    for r in recipients {
                        let s = &mut self.party[r];
                        s.np = (s.np + eff.np_charge).min(300);
                        if eff.atk_up > 0
                            || eff.card_up != [0, 0, 0]
                            || eff.np_dmg_up > 0
                            || eff.crit_up > 0
                            || eff.np_gain_up > 0
                        {
                            s.buffs.push(TimedBuff {
                                atk_up: eff.atk_up,
                                card_up: eff.card_up,
                                np_dmg_up: eff.np_dmg_up,
                                crit_up: eff.crit_up,
                                np_gain_up: eff.np_gain_up,
                                turns_left: dur,
                                ..Default::default()
                            });
                        }
                        if eff.heal_hp > 0 {
                            s.hp = (s.hp + eff.heal_hp).min(s.max_hp);
                        }
                        if eff.invul_turns > 0 {
                            s.invul_turns = s.invul_turns.max(eff.invul_turns);
                        }
                        if eff.guts_hp > 0 && s.guts_turns == 0 {
                            s.guts_hp = eff.guts_hp;
                            s.guts_turns = dur;
                        }
                        if eff.cd_reduce > 0 {
                            for cd in &mut s.skill_cd {
                                *cd = cd.saturating_sub(eff.cd_reduce);
                            }
                        }
                    }
                    if eff.stars > 0 {
                        self.stars = (self.stars + eff.stars).min(50);
                        self.apply_stars_to_hand_crit();
                    }
                    if eff.enemy_stun {
                        if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                            if let Some(en) = wave.iter_mut().filter(|e| e.is_alive()).max_by_key(|e| e.hp) {
                                en.stunned_turns = en.stunned_turns.max(1);
                            }
                        }
                    }
                    if eff.enemy_np_drain > 0 {
                        if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
                            for en in wave.iter_mut().filter(|e| e.is_alive()) {
                                en.np = (en.np - eff.enemy_np_drain).max(0);
                            }
                        }
                    }
                    if eff.is_card_shuffle {
                        self.deal_hand();
                    }
                } else {
                    // Legacy fallback when no Mystic Code is specified: +30% ATK & +20% NP dmg for 1 turn.
                    self.master_skill_cd[act.skill] = 10;
                    self.total_skills_cast += 1;
                    let r = act.target.saturating_sub(1).min(2);
                    if self.party[r].hp > 0 {
                        self.party[r].buffs.push(TimedBuff {
                            atk_up: 30,
                            np_dmg_up: 20,
                            turns_left: 1,
                            ..Default::default()
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn deal_damage_to_enemy(&mut self, enemy_idx: usize, dmg: i32) {
        let Some(wave) = self.quest.waves.get_mut(self.wave_idx) else {
            return;
        };
        let Some(en) = wave.get_mut(enemy_idx) else {
            return;
        };
        if en.hp <= 0 {
            return;
        }
        en.hp = (en.hp - dmg).max(0);
    }

    pub fn execute_cards(&mut self, keys: &str, initial_target: i32) {
        let chosen: Vec<usize> = keys
            .chars()
            .take(3)
            .filter_map(|c| match c {
                '1'..='5' => Some((c as usize) - ('1' as usize)),
                '6'..='8' => Some(5 + (c as usize) - ('6' as usize)),
                _ => None,
            })
            .collect();
        if chosen.is_empty() {
            return;
        }

        let mut cur_target = if initial_target >= 0
            && self
                .current_enemies()
                .get(initial_target as usize)
                .is_some_and(SimEnemy::is_alive)
        {
            initial_target as usize
        } else {
            self.current_enemies()
                .iter()
                .position(SimEnemy::is_alive)
                .unwrap_or(0)
        };

        let colors: Vec<i32> = chosen
            .iter()
            .map(|&idx| {
                if idx < 5 {
                    self.hand_colors[idx]
                } else {
                    self.party[idx - 5].np_color() as i32
                }
            })
            .collect();
        let groups: Vec<usize> = chosen
            .iter()
            .map(|&idx| if idx < 5 { self.hand_groups[idx] } else { idx - 5 })
            .collect();

        let is_mighty =
            colors.len() == 3 && colors.contains(&0) && colors.contains(&1) && colors.contains(&2);
        let is_buster_chain = colors.len() == 3 && colors.iter().all(|&c| c == 2);
        let is_arts_chain = colors.len() == 3 && colors.iter().all(|&c| c == 0);
        let is_quick_chain = colors.len() == 3 && colors.iter().all(|&c| c == 1);
        let first_buster = is_mighty || colors.first() == Some(&2);
        let first_arts = is_mighty || colors.first() == Some(&0);

        let mut prev_servant: Option<usize> = None;
        // Current turn's stars were already distributed into `hand_crit`; accumulate next turn's stars.
        let mut next_stars = 0i32;

        for (pos, &idx) in chosen.iter().enumerate() {
            if idx >= 5 {
                let s_idx = idx - 5;
                if self.party[s_idx].np < 100
                    || self.party[s_idx].hp <= 0
                    || self.party[s_idx].sleep_turns > 0
                    || self.party[s_idx].np_sealed_turns > 0
                {
                    continue;
                }
                self.party[s_idx].np = 0;
                prev_servant = None;
                let np_type = self.party[s_idx].np_type();
                let np_col = self.party[s_idx].np_color();
                if np_type == 2 {
                    // Support NP (e.g. Castoria: +30% ATK & 1T invul/protection to party).
                    for s in &mut self.party {
                        if s.hp > 0 {
                            s.buffs.push(TimedBuff {
                                atk_up: 30,
                                turns_left: 3,
                                ..Default::default()
                            });
                            s.invul_turns = s.invul_turns.max(1);
                        }
                    }
                    continue;
                }
                let s = &self.party[s_idx];
                let atk_class = s.class_id();
                let col_mod = [1.0, 0.8, 1.5][np_col.min(2)];
                let atk_mul = 1.0 + (s.total_atk_up() as f64) / 100.0;
                let card_mul = 1.0 + (s.total_card_up(np_col) as f64) / 100.0;
                let np_mul_buff = 1.0 + (s.total_np_dmg_up() as f64) / 100.0;
                let base_dmg = 0.23
                    * s.atk_effective()
                    * s.np_mul_scaled()
                    * col_mod
                    * class_atk_bonus(atk_class)
                    * atk_mul
                    * card_mul
                    * np_mul_buff
                    * self.np_dmg_scales[s_idx];

                let mut hits_alive = 0usize;
                let flat_dmg = s.flat_dmg();
                if np_type == 1 {
                    let count = self.current_enemies().len();
                    for e in 0..count {
                        if self.current_enemies()[e].is_alive() {
                            hits_alive += 1;
                            let def_class = self.current_enemies()[e].class_id;
                            let dmg = (base_dmg * class_affinity(atk_class, def_class)) as i32
                                + flat_dmg;
                            self.deal_damage_to_enemy(e, dmg);
                        }
                    }
                } else {
                    if !self
                        .current_enemies()
                        .get(cur_target)
                        .is_some_and(SimEnemy::is_alive)
                    {
                        if let Some(nt) = self.current_enemies().iter().position(SimEnemy::is_alive)
                        {
                            cur_target = nt;
                        }
                    }
                    if let Some(en) = self.current_enemies().get(cur_target) {
                        if en.is_alive() {
                            hits_alive = 1;
                            let dmg =
                                (base_dmg * class_affinity(atk_class, en.class_id)) as i32
                                    + flat_dmg;
                            self.deal_damage_to_enemy(cur_target, dmg);
                        }
                    }
                }

                // Arts / Quick NP refund estimation (enables Arts/Quick looping evaluation).
                if hits_alive > 0 {
                    let base_refund = match np_col {
                        0 => 14.0, // Arts NP base refund per living target
                        1 => 7.0,  // Quick NP base refund per living target
                        _ => 0.0,  // Buster NP
                    };
                    if base_refund > 0.0 {
                        let np_gain_mul = 1.0 + (self.party[s_idx].total_np_gain_up() as f64) / 100.0;
                        let refund = ((base_refund
                            * (hits_alive as f64)
                            * card_mul
                            * np_gain_mul
                            * self.np_refund_scales[s_idx]) as i32)
                            .clamp(0, 100);
                        self.party[s_idx].np = (self.party[s_idx].np + refund).min(300);
                    }
                }
                continue;
            }

            let srv = self.hand_groups[idx];
            if self.party[srv].hp <= 0 || self.party[srv].sleep_turns > 0 {
                continue;
            }
            // Exact FGO corpse-locking vs target-switching rule.
            let target_dead = !self
                .current_enemies()
                .get(cur_target)
                .is_some_and(SimEnemy::is_alive);
            let mut corpse_locked = false;
            if target_dead {
                if prev_servant != Some(srv) {
                    if let Some(nt) = self.current_enemies().iter().position(SimEnemy::is_alive) {
                        cur_target = nt;
                    } else {
                        corpse_locked = true;
                    }
                } else {
                    corpse_locked = true;
                }
            }
            prev_servant = Some(srv);

            let col = self.hand_colors[idx].clamp(0, 2) as usize;
            let pos_mul = [1.0, 1.2, 1.4][pos.min(2)];
            let col_atk = [1.0, 0.8, 1.5][col];
            let s = &self.party[srv];
            let atk_class = s.class_id();
            let def_class = self
                .current_enemies()
                .get(cur_target)
                .map_or(0, |e| e.class_id);
            let atk_mul = 1.0 + (s.total_atk_up() as f64) / 100.0;
            let card_mul = 1.0 + (s.total_card_up(col) as f64) / 100.0;
            let crit_rate = (self.hand_crit[idx] as f64 / 10.0).min(1.0);
            // True FGO crit expectation: (1-p)*1 + p*2*(1+crit_up) = 1 + p*(1 + 2*crit_up).
            let crit_mul = 1.0 + crit_rate * (1.0 + 2.0 * (s.total_crit_up() as f64 / 100.0));
            let first_add = if first_buster { 0.5 } else { 0.0 };
            let chain_add = if is_buster_chain && col == 2 { 0.2 } else { 0.0 };
            let dmg = (0.23
                * s.atk_effective()
                * class_atk_bonus(atk_class)
                * class_affinity(atk_class, def_class)
                * (pos_mul * col_atk * card_mul + first_add + chain_add)
                * atk_mul
                * crit_mul
                * self.facecard_dmg_scales[srv]) as i32
                + s.flat_dmg();

            let np_gain_mul = 1.0 + (s.total_np_gain_up() as f64) / 100.0;
            let np_gain =
                ([3.0, 1.0, 0.0][col] * pos_mul + if first_arts { 1.0 } else { 0.0 })
                    * 4.5
                    * card_mul
                    * np_gain_mul;

            if !corpse_locked {
                self.deal_damage_to_enemy(cur_target, dmg);
            }
            self.party[srv].np = (self.party[srv].np + np_gain as i32).min(300);
            next_stars += match col {
                1 => 6, // Quick card star drop
                _ => 2, // Arts / Buster star drop
            };
        }

        // Brave Chain Extra attack:
        // - Servants with `extra_aoe` (e.g. U-Olga Marie passive "额外攻击全体攻击化") strike
        //   ALL living enemies independently (0.5x per target when >=2 alive, 1.0x when 1 alive).
        // - Normal servants retarget only if Card 3 was an NP (`prev_servant.is_none()`);
        //   after a normal Card 3 kill, Extra corpse-locks onto the dead target.
        if groups.len() == 3 && groups[0] == groups[1] && groups[1] == groups[2] {
            let srv = groups[0];
            if self.party[srv].hp > 0 && self.party[srv].sleep_turns == 0 {
                next_stars += 5;
                let extra_mul = if is_buster_chain || is_arts_chain || is_quick_chain {
                    3.5
                } else {
                    2.0
                };
                let s = &self.party[srv];
                let is_extra_aoe = s.extra_aoe();
                let atk_class = s.class_id();
                let atk_effective = s.atk_effective();
                let atk_mul = 1.0 + (s.total_atk_up() as f64) / 100.0;
                let extra_buff_mul = 1.0 + (s.total_extra_up() as f64) / 100.0;
                let flat_dmg = s.flat_dmg();
                let base_extra = 0.23
                    * atk_effective
                    * class_atk_bonus(atk_class)
                    * extra_mul
                    * extra_buff_mul
                    * atk_mul
                    * self.facecard_dmg_scales[srv];

                if is_extra_aoe {
                    let count = self.current_enemies().len();
                    let living = self
                        .current_enemies()
                        .iter()
                        .filter(|e| e.is_alive())
                        .count();
                    if living > 0 {
                        let aoe_scale = if living > 1 { 0.5 } else { 1.0 };
                        for e in 0..count {
                            if self.current_enemies()[e].is_alive() {
                                let def_class = self.current_enemies()[e].class_id;
                                let dmg = (base_extra
                                    * aoe_scale
                                    * class_affinity(atk_class, def_class))
                                    as i32
                                    + flat_dmg;
                                self.deal_damage_to_enemy(e, dmg);
                            }
                        }
                    }
                } else {
                    if prev_servant.is_none()
                        && !self
                            .current_enemies()
                            .get(cur_target)
                            .is_some_and(SimEnemy::is_alive)
                    {
                        if let Some(nt) = self.current_enemies().iter().position(SimEnemy::is_alive)
                        {
                            cur_target = nt;
                        }
                    }
                    if let Some(en) = self
                        .current_enemies()
                        .get(cur_target)
                        .filter(|e| e.is_alive())
                    {
                        let dmg = (base_extra * class_affinity(atk_class, en.class_id)) as i32
                            + flat_dmg;
                        self.deal_damage_to_enemy(cur_target, dmg);
                    }
                }
            }
        }
        if is_arts_chain {
            for &g in &groups {
                self.party[g].np = (self.party[g].np + 20).min(300);
            }
        }
        if is_quick_chain {
            next_stars += 10;
        }
        next_stars += self
            .party
            .iter()
            .filter(|s| s.hp > 0 && s.sleep_turns == 0)
            .map(SimServant::star_per_turn)
            .sum::<i32>();
        self.stars = next_stars.clamp(0, 99);
    }

    pub fn finish_turn_phase(&mut self) {
        // Process Break Bars on enemies whose current bar hit 0 HP.
        if let Some(wave) = self.quest.waves.get_mut(self.wave_idx) {
            for en in wave.iter_mut() {
                if en.hp == 0 && en.break_bars > 0 {
                    en.break_bars -= 1;
                    en.hp = en.max_hp;
                }
            }
        }

        // Spawn reinforcements into vacated enemy slots if this wave still has reserves.
        if let (Some(wave), Some(reserves)) = (
            self.quest.waves.get_mut(self.wave_idx),
            self.wave_reserves.get_mut(self.wave_idx),
        ) {
            if !reserves.is_empty() {
                for en in wave.iter_mut() {
                    if !en.is_alive() {
                        if let Some(next_en) = reserves.pop() {
                            *en = next_en;
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        // Advance wave if all enemies in current wave are dead; otherwise enemies act.
        if self.current_enemies().iter().all(|e| !e.is_alive()) {
            self.wave_idx += 1;
        } else {
            let enemy_attacks: Vec<(u8, i32)> = self
                .quest
                .waves
                .get_mut(self.wave_idx)
                .map(|wave| {
                    wave.iter_mut()
                        .filter(|e| e.is_alive())
                        .filter_map(|en| {
                            if en.stunned_turns > 0 {
                                en.stunned_turns -= 1;
                                return None;
                            }
                            let is_np = if en.np_sealed_turns > 0 {
                                en.np_sealed_turns -= 1;
                                false
                            } else {
                                en.np += 1;
                                let fire = en.np_max > 0 && en.np >= en.np_max;
                                if fire {
                                    en.np = 0;
                                }
                                fire
                            };
                            let dmg = if is_np {
                                (en.max_hp / 18).clamp(3_200, 9_500)
                            } else {
                                (en.max_hp / 55).clamp(900, 2_800)
                            };
                            Some((en.class_id, dmg))
                        })
                        .collect()
                })
                .unwrap_or_default();

            for (en_class, dmg) in enemy_attacks {
                let target_slot = if let Some(taunt_i) = self
                    .party
                    .iter()
                    .position(|s| s.hp > 0 && s.id != 0 && s.taunt_turns > 0)
                {
                    Some(taunt_i)
                } else {
                    let alive: Vec<usize> = (0..3)
                        .filter(|&i| self.party[i].hp > 0 && self.party[i].id != 0)
                        .collect();
                    if alive.is_empty() {
                        None
                    } else {
                        let pick = (self.next_rand() as usize) % alive.len();
                        Some(alive[pick])
                    }
                };
                if let Some(slot) = target_slot {
                    self.party[slot].take_enemy_damage(dmg, en_class);
                }
            }
        }

        // End-of-turn NP regen + cooldown & independent buff countdowns.
        for s in &mut self.party {
            s.tick_end_of_turn();
        }
        for cd in &mut self.master_skill_cd {
            *cd = cd.saturating_sub(1);
        }

        if !self.is_cleared() {
            self.deal_hand();
        }
    }

    pub fn step_turn_with_actions(&mut self, actions: Vec<SkillAction>, keys: &str, target: i32) {
        if self.is_cleared() || self.is_defeated() {
            return;
        }
        self.turn += 1;
        for act in actions {
            self.apply_skill_action(act);
        }
        self.execute_cards(keys, target);
        self.finish_turn_phase();
    }

    pub fn step_turn(&mut self, policy: &mut dyn BattlePolicy) {
        if self.is_cleared() || self.is_defeated() {
            return;
        }
        self.turn += 1;
        policy.begin_turn(self, self.turn);
        let actions = policy.skill_actions(self);
        for act in actions {
            self.apply_skill_action(act);
        }
        let keys = policy.select_cards(self);
        let target = policy.target();
        self.execute_cards(&keys, target);
        self.finish_turn_phase();
    }
}

impl BattleVision for BattleSimEnv {
    fn get_stage(&self) -> i32 {
        (self.wave_idx + 1) as i32
    }

    fn get_stage_total(&self) -> i32 {
        self.quest.waves.len().max(1) as i32
    }

    fn get_field_servant(&self, pos: usize) -> i32 {
        self.party
            .get(pos)
            .map_or(0, |s| if s.hp > 0 { s.id } else { 0 })
    }

    fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
        self.party.get(pos).map_or_else(ServantRuntimeStats::default, |s| s.runtime)
    }

    fn get_enemy_hp(&self, pos: usize) -> i32 {
        self.current_enemies().get(pos).map_or(0, |e| e.hp)
    }

    fn get_enemy_np(&self, pos: usize) -> (i32, i32) {
        self.current_enemies()
            .get(pos)
            .map_or((0, 0), |e| (e.np, e.np_max))
    }

    fn get_enemy_break_bars(&self, pos: usize) -> u8 {
        self.current_enemies().get(pos).map_or(0, |e| e.break_bars)
    }

    fn get_enemy_class(&self, pos: usize) -> Option<u8> {
        self.current_enemies()
            .get(pos)
            .map(|e| e.class_id)
            .filter(|&c| c > 0)
    }

    fn get_field_servant_np(&self, pos: usize) -> i32 {
        self.party.get(pos).map_or(0, |s| s.np)
    }

    fn get_field_servant_hp(&self, pos: usize) -> i32 {
        self.party.get(pos).map_or(0, |s| s.hp)
    }

    fn is_skill_ready(&self, servant: usize, skill: usize) -> bool {
        self.party
            .get(servant)
            .is_some_and(|s| s.hp > 0 && skill < 3 && s.skill_cd[skill] == 0)
    }

    fn is_hougu_ready(&self) -> [bool; 3] {
        [
            self.party[0].hp > 0 && self.party[0].np >= 100 && self.party[0].np_sealed_turns == 0,
            self.party[1].hp > 0 && self.party[1].np >= 100 && self.party[1].np_sealed_turns == 0,
            self.party[2].hp > 0 && self.party[2].np >= 100 && self.party[2].np_sealed_turns == 0,
        ]
    }

    fn is_hougu_sealed(&self) -> [bool; 3] {
        [
            self.party[0].np_sealed_turns > 0,
            self.party[1].np_sealed_turns > 0,
            self.party[2].np_sealed_turns > 0,
        ]
    }

    fn get_card_color(&self) -> [i32; 5] {
        self.hand_colors
    }

    fn get_card_groups(&self) -> [usize; 5] {
        self.hand_groups
    }

    fn get_card_critical_rate(&self) -> [i32; 5] {
        self.hand_crit
    }

    fn get_stars(&self) -> i32 {
        self.stars
    }

    fn upcoming_wave_max_hp(&self) -> Option<i32> {
        self.quest
            .waves
            .iter()
            .skip(self.wave_idx + 1)
            .flat_map(|w| w.iter().map(|e| e.max_hp))
            .max()
    }

    fn upcoming_waves(&self) -> Vec<[i32; 3]> {
        self.quest
            .waves
            .iter()
            .skip(self.wave_idx + 1)
            .map(|w| {
                let mut arr = [0i32; 3];
                for (i, e) in w.iter().take(3).enumerate() {
                    arr[i] = e.hp.max(e.max_hp);
                }
                arr
            })
            .collect()
    }

    fn get_mystic_code(&self) -> Option<(u32, u8)> {
        self.mystic_code
    }

    fn is_master_skill_ready(&self, skill: usize) -> bool {
        skill < 3 && self.master_skill_cd[skill] == 0
    }

    fn get_np_dmg_scale(&self, servant_id: i32) -> f64 {
        self.party
            .iter()
            .position(|s| s.id == servant_id && servant_id > 0)
            .map_or(1.0, |i| self.np_dmg_scales[i])
    }

    fn get_facecard_dmg_scale(&self) -> f64 {
        self.facecard_dmg_scale
    }

    fn get_facecard_dmg_scale_for(&self, servant_id: i32) -> f64 {
        self.party
            .iter()
            .position(|s| s.id == servant_id && servant_id > 0)
            .map_or(self.facecard_dmg_scale, |i| self.facecard_dmg_scales[i])
    }

    fn get_np_refund_scale(&self, servant_id: i32) -> f64 {
        self.party
            .iter()
            .position(|s| s.id == servant_id && servant_id > 0)
            .map_or(1.0, |i| self.np_refund_scales[i])
    }
}

pub fn run_episode(
    env: &mut BattleSimEnv,
    policy: &mut dyn BattlePolicy,
    max_turns: u32,
) -> SimResult {
    policy.reset();
    while !env.is_cleared() && !env.is_defeated() && env.turn < max_turns {
        env.step_turn(policy);
    }
    SimResult {
        cleared: env.is_cleared(),
        turns: env.turn,
        total_skills_cast: env.total_skills_cast,
        final_party_hp: [env.party[0].hp, env.party[1].hp, env.party[2].hp],
        hp_ratio: env.party_hp_ratio(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::ce_passive_by_name;
    use crate::turn::HeuristicPolicy;

    #[test]
    fn clears_three_wave_main_story_quest_with_user_party() {
        let quest = SimQuest {
            name: "测试3面主线本".into(),
            waves: vec![
                vec![
                    SimEnemy::new("机械化步兵A", 2, 7_961, 3),
                    SimEnemy::new("机械化步兵B", 2, 7_961, 3),
                    SimEnemy::new("机械化步兵C", 2, 7_961, 3),
                ],
                vec![
                    SimEnemy::new("精英步兵A", 2, 18_500, 3),
                    SimEnemy::new("精英步兵B", 2, 18_500, 3),
                ],
                vec![SimEnemy::new("关底Boss", 2, 110_000, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 50), // 星之希耶尔
            SimServant::new(284, 50), // 阿尔托莉雅·卡斯特
            SimServant::new(355, 50), // 狂阶伊吹童子
        ];
        let mut env = BattleSimEnv::new(quest, party, 42);
        let mut policy = HeuristicPolicy::new();
        let res = run_episode(&mut env, &mut policy, 15);
        assert!(res.cleared, "failed to clear 3-wave quest: {res:?}");
        assert!(res.turns <= 8, "took too many turns: {res:?}");
    }

    #[test]
    fn clears_single_boss_with_break_bar() {
        let quest = SimQuest {
            name: "测试单Boss双血条".into(),
            waves: vec![vec![SimEnemy::new("双血条Boss", 1, 95_000, 4).with_break_bars(1)]],
        };
        let party = [
            SimServant::new(418, 50),
            SimServant::new(284, 100),
            SimServant::new(355, 50),
        ];
        let mut env = BattleSimEnv::new(quest, party, 7);
        let mut policy = HeuristicPolicy::new();
        let res = run_episode(&mut env, &mut policy, 10);
        assert!(res.cleared, "failed to clear break-bar boss: {res:?}");
        assert!(res.turns <= 5, "took too many turns: {res:?}");
    }

    #[test]
    fn class_affinity_and_runtime_stats_scale_damage_accurately() {
        assert_eq!(class_affinity(1, 3), 2.0); // Saber > Lancer
        assert_eq!(class_affinity(1, 2), 0.5); // Saber < Archer
        assert_eq!(class_affinity(7, 1), 1.5); // Berserker > Saber
        assert_eq!(class_affinity(7, 12), 0.5); // Berserker < Foreigner

        let make_env = |enemy_class: u8, rt: ServantRuntimeStats| {
            let q = SimQuest {
                name: "affinity".into(),
                waves: vec![vec![SimEnemy::new("Target", enemy_class, 500_000, 4)]],
            };
            let party = [
                SimServant::new(2, 100).with_runtime(rt), // Saber Artoria
                SimServant::new(0, 0),
                SimServant::new(0, 0),
            ];
            BattleSimEnv::new(q, party, 1)
        };

        let mut env_lancer = make_env(3, ServantRuntimeStats::default());
        env_lancer.execute_cards("6", 0);
        let dmg_vs_lancer = 500_000 - env_lancer.get_enemy_hp(0);

        let mut env_archer = make_env(2, ServantRuntimeStats::default());
        env_archer.execute_cards("6", 0);
        let dmg_vs_archer = 500_000 - env_archer.get_enemy_hp(0);

        assert!(
            dmg_vs_lancer > dmg_vs_archer * 3,
            "Saber vs Lancer ({dmg_vs_lancer}) should be ~4x Saber vs Archer ({dmg_vs_archer})"
        );

        let bg_rt = ServantRuntimeStats {
            real_atk: Some(15_000),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
            ..Default::default()
        };
        let mut env_bg = make_env(3, bg_rt);
        env_bg.execute_cards("6", 0);
        let dmg_bg = 500_000 - env_bg.get_enemy_hp(0);
        assert!(
            dmg_bg > dmg_vs_lancer * 3,
            "NP5 + MLB Black Grail ({dmg_bg}) should be >3x NP1 unequipped ({dmg_vs_lancer})"
        );
    }

    #[test]
    fn taunt_invul_guts_and_independent_buff_durations_work() {
        let q = SimQuest {
            name: "survival".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 300_000, 1).with_np(1)]],
        };
        // Georgios (#24) taunts & defends; Heracles (#47) uses Evade & Guts; Artoria (#2) has 3T S1 & 1T S2.
        let party = [
            SimServant::new(24, 0).with_hp(10_000, 10_000),
            SimServant::new(47, 0).with_hp(1_000, 14_000),
            SimServant::new(2, 0).with_hp(14_000, 14_000),
        ];
        let mut env = BattleSimEnv::new(q, party, 3);
        env.apply_skill_action(SkillAction::servant(0, 0, 0)); // Georgios S1: 3T Taunt + 40% Def Up
        env.apply_skill_action(SkillAction::servant(1, 2, 0)); // Heracles S3: Guts
        env.apply_skill_action(SkillAction::servant(2, 0, 0)); // Artoria S1: 3T ATK up
        env.apply_skill_action(SkillAction::servant(2, 1, 0)); // Artoria S2: 1T Buster + NP dmg up

        assert_eq!(env.party[0].taunt_turns, 3);
        assert!(env.party[1].guts_hp >= 1_000);
        assert!(env.party[2].total_card_up(2) >= 50);

        env.finish_turn_phase();
        // Boss attack must have hit taunting Georgios (slot 0), leaving Heracles & Artoria untouched.
        assert!(env.party[0].hp < 10_000, "taunting Georgios should absorb boss hit");
        assert_eq!(env.party[1].hp, 1_000, "Heracles should be protected by Georgios taunt");
        // After 1 turn, Artoria's 1T S2 Buster buff must expire while 3T S1 ATK buff persists!
        assert_eq!(env.party[2].total_card_up(2), 0, "1T Buster burst should expire after 1 turn");
        assert!(env.party[2].total_atk_up() > 0, "3T Charisma ATK up should remain active");

        // Now test Guts revival on Heracles when Georgios taunt is cleared.
        env.party[0].taunt_turns = 0;
        env.party[1].take_enemy_damage(99_999, 1);
        assert!(env.party[1].hp >= 1_000, "Guts should revive Heracles instead of dying");
        assert_eq!(env.party[1].guts_turns, 0, "Guts should be consumed after reviving");
    }

    #[test]
    fn arts_aoe_np_refunds_np_and_per_turn_regen_ticks() {
        let q = SimQuest {
            name: "arts_loop".into(),
            waves: vec![
                vec![
                    SimEnemy::new("M1", 1, 20_000, 3),
                    SimEnemy::new("M2", 1, 20_000, 3),
                    SimEnemy::new("M3", 1, 20_000, 3),
                ],
                vec![SimEnemy::new("Boss", 1, 80_000, 4)],
            ],
        };
        let party = [
            SimServant::new(418, 0),   // Ciel S1 grants +10% NP/turn
            SimServant::new(355, 100), // Summer Ibuki Arts AoE NP
            SimServant::new(284, 0),
        ];
        let mut env = BattleSimEnv::new(q, party, 5);
        env.apply_skill_action(SkillAction::servant(0, 0, 0)); // Ciel S1 (+10% NP/turn)
        env.apply_skill_action(SkillAction::servant(1, 1, 2)); // Ibuki S2 (+30% Arts on self)
        env.execute_cards("7", 0); // Ibuki Arts AoE NP hits 3 enemies
        assert!(
            env.party[1].np >= 40,
            "Arts AoE NP hitting 3 enemies should refund significant NP, got {}",
            env.party[1].np
        );
        env.finish_turn_phase();
        assert!(
            env.party[0].np >= 10,
            "Ciel S1 np_per_turn should grant +10% NP at end of turn, got {}",
            env.party[0].np
        );
    }

    #[test]
    fn from_vision_ignores_stale_upcoming_waves_on_single_wave_boss() {
        struct SingleWaveBossWithStaleIntel;
        impl BattleVision for SingleWaveBossWithStaleIntel {
            fn get_stage(&self) -> i32 { 1 }
            fn get_stage_total(&self) -> i32 { 1 }
            fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 592_242 } else { 0 } }
            fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
            fn upcoming_waves(&self) -> Vec<[i32; 3]> {
                vec![[30_000, 30_000, 0], [180_000, 0, 0]]
            }
        }
        let env = BattleSimEnv::from_vision(
            &SingleWaveBossWithStaleIntel,
            &[Vec::new(), Vec::new(), Vec::new()],
            &[14_000, 11_000, 16_000],
            11,
        );
        assert_eq!(
            env.quest.waves.len(),
            1,
            "1/1 single-wave boss must ignore stale upcoming_waves cache"
        );
    }

    #[test]
    fn olga_444_s3_requires_100_np_drains_np_and_boosts_extra_chain() {
        let quest = SimQuest {
            name: "所长物理原语校验".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 500_000, 4)]],
        };
        let party = [
            SimServant::new(418, 0),
            SimServant::new(284, 0),
            SimServant::new(444, 50), // < 100% NP
        ];
        let mut env = BattleSimEnv::new(quest.clone(), party, 11);
        // S3 requires >= 100% NP: casting at 50% must be rejected as illegal (no-op).
        env.apply_skill_action(SkillAction::servant(2, 2, 0));
        assert_eq!(env.party[2].np, 50, "S3 must not cast below 100% NP");
        assert_eq!(env.party[2].skill_cd[2], 0, "rejected S3 must not enter CD");

        // S2 grants +30% party + +20% extra self = +50% to #444 (50 -> 100) and +30% to allies!
        env.apply_skill_action(SkillAction::servant(2, 1, 0));
        assert_eq!(env.party[2].np, 100, "S2 should grant 30% party + 20% self = 50%");
        assert_eq!(env.party[0].np, 30, "S2 should grant 30% party to allies");
        assert_eq!(env.party[2].skill_cd[1], 7, "S2 must enter real Lv10 CD=7");

        // Now at 100% NP, S3 is legal, drains #444 NP to 0, and grants +100% Extra up & +30% Buster!
        env.apply_skill_action(SkillAction::servant(2, 2, 0));
        assert_eq!(env.party[2].np, 0, "S3 must drain caster NP to 0");
        assert_eq!(env.party[2].total_card_up(2), 30, "S3 Buster up must be 30% (not 100%)");
        assert_eq!(env.party[2].total_card_up(0), 0, "S3 must not grant Arts up");
        assert_eq!(env.party[2].total_extra_up(), 100, "S3 must grant +100% Extra up");

        // Verify Extra up boosts Brave Chain Extra damage vs an identical env without extra_up.
        env.hand_colors = [2, 2, 0, 1, 0];
        env.hand_groups = [2, 2, 2, 0, 1];
        env.hand_crit = [0; 5];
        let mut env_no_extra = env.clone();
        for b in &mut env_no_extra.party[2].buffs {
            b.extra_up = 0;
        }
        env.execute_cards("123", 0);
        env_no_extra.execute_cards("123", 0);
        assert!(
            env.get_enemy_hp(0) < env_no_extra.get_enemy_hp(0),
            "100% extra_up must strictly increase Brave Chain damage"
        );
    }

    #[test]
    fn cd_reduce_and_real_cooldown_enable_skill_refresh() {
        let quest = SimQuest {
            name: "减CD与真实冷却校验".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 300_000, 4)]],
        };
        let party = [
            SimServant::new(418, 0),
            SimServant::new(314, 0), // Koyanskaya of Light (S1: SingleAlly +50% NP & CD-2)
            SimServant::new(444, 0), // U-Olga Marie (S1: Self CD-2, 50 stars, enemy NP seal)
        ];
        let mut env = BattleSimEnv::new(quest, party, 7);
        env.apply_skill_action(SkillAction::servant(2, 1, 0)); // #444 S2 -> CD=7
        assert_eq!(env.party[2].skill_cd[1], 7);
        env.apply_skill_action(SkillAction::servant(2, 0, 0)); // #444 S1 -> self CD-2 (S2: 7->5, S1 stays 7)
        assert_eq!(env.party[2].skill_cd[1], 5, "S1 self CD-2 should reduce S2 from 7 to 5");
        assert_eq!(env.party[2].skill_cd[0], 7, "S1 should not reduce its own newly-triggered CD");
        assert_eq!(env.quest.waves[0][0].np_sealed_turns, 1, "S1 should seal enemy NP for 1T");

        env.apply_skill_action(SkillAction::servant(1, 0, 3)); // Koyan S1 on slot 3 (#444) -> CD-2
        assert_eq!(env.party[2].skill_cd[1], 3, "Koyan S1 CD-2 should reduce #444 S2 from 5 to 3");
        assert_eq!(env.party[2].skill_cd[0], 5, "Koyan S1 CD-2 should reduce #444 S1 from 7 to 5");
    }

    #[test]
    fn star_gain_and_vision_stars_flow_into_hand_crit_rate() {
        struct StarVision;
        impl BattleVision for StarVision {
            fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 100_000 } else { 0 } }
            fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
            fn get_stars(&self) -> i32 { 50 }
        }
        let env_from_vis = BattleSimEnv::from_vision(
            &StarVision,
            &[Vec::new(), Vec::new(), Vec::new()],
            &[14_000, 11_000, 16_000],
            11,
        );
        assert_eq!(env_from_vis.stars, 50);
        assert!(
            env_from_vis.hand_crit.iter().all(|&c| c == 10),
            "50 stars from BattleVision should yield 100% crit on all 5 cards: {:?}",
            env_from_vis.hand_crit
        );

        let quest = SimQuest {
            name: "出星校验".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 100_000, 4)]],
        };
        let mut env = BattleSimEnv::new(
            quest,
            [SimServant::new(418, 0), SimServant::new(284, 0), SimServant::new(444, 0)],
            11,
        );
        assert_eq!(env.stars, 0);
        env.apply_skill_action(SkillAction::servant(2, 0, 0)); // #444 S1 -> +50 stars
        assert_eq!(env.stars, 50);
        assert!(
            env.hand_crit.iter().all(|&c| c == 10),
            "#444 S1 50 stars should immediately saturate hand crit to 100%: {:?}",
            env.hand_crit
        );
    }

    #[test]
    fn ciel_b_np_b_clears_3_mobs_while_np_b_b_corpse_locks_to_2_kills() {
        let make_env = || {
            let quest = SimQuest {
                name: "三小怪转火物理校验".into(),
                waves: vec![vec![
                    SimEnemy::new("MobA", 6, 12_000, 3),
                    SimEnemy::new("MobB", 6, 12_000, 3),
                    SimEnemy::new("MobC", 6, 12_000, 3),
                ]],
            };
            let mut env = BattleSimEnv::new(
                quest,
                [SimServant::new(418, 100), SimServant::new(284, 0), SimServant::new(444, 0)],
                11,
            );
            // All 5 cards belong to Ciel (slot 0), 100% crit Buster/Arts.
            env.hand_groups = [0, 0, 0, 0, 0];
            env.hand_colors = [2, 2, 0, 0, 1];
            env.hand_crit = [10, 10, 10, 10, 10];
            env.party[0].buffs.push(TimedBuff {
                atk_up: 40,
                card_up: [30, 0, 30],
                crit_up: 50,
                turns_left: 3,
                ..Default::default()
            });
            env
        };

        // B(kills A) -> ST NP(retargets & kills B) -> B(retargets & kills C) => 3 kills!
        let mut env_bnb = make_env();
        env_bnb.execute_cards("162", 0);
        let alive_bnb = env_bnb.current_enemies().iter().filter(|e| e.is_alive()).count();
        assert_eq!(alive_bnb, 0, "红-宝-红 should clear all 3 mobs via NP retargeting");

        // ST NP(kills A) -> B(retargets & kills B) -> B(corpse-locks on B!) -> EX(corpse-locks on B!) => 2 kills!
        let mut env_nbb = make_env();
        env_nbb.execute_cards("612", 0);
        let alive_nbb = env_nbb.current_enemies().iter().filter(|e| e.is_alive()).count();
        assert_eq!(alive_nbb, 1, "宝-红-红 should corpse-lock on MobB and leave MobC alive");
    }

    #[test]
    fn olga_444_aoe_extra_hits_all_living_enemies_without_corpse_lock() {
        let olga = SimServant::new(444, 0);
        assert!(olga.extra_aoe(), "#444 U-Olga Marie must have extra_aoe == true from Atlas passive");
        assert!(!SimServant::new(418, 0).extra_aoe(), "#418 Ciel must have normal ST Extra");

        let quest = SimQuest {
            name: "所长全体EX校验".into(),
            waves: vec![vec![
                SimEnemy::new("MobA", 1, 5_000, 3),
                SimEnemy::new("MobB", 1, 100_000, 3),
                SimEnemy::new("MobC", 1, 100_000, 3),
            ]],
        };
        let mut env = BattleSimEnv::new(
            quest,
            [SimServant::new(418, 0), SimServant::new(284, 0), olga],
            11,
        );
        env.hand_groups = [2, 2, 2, 0, 1];
        env.hand_colors = [2, 2, 2, 0, 0];
        env.hand_crit = [10, 10, 10, 0, 0];
        env.execute_cards("123", 0);
        // Card 1 kills MobA; Cards 2 & 3 corpse-lock on MobA; AoE Extra still damages BOTH MobB & MobC!
        assert_eq!(env.current_enemies()[0].hp, 0);
        assert!(
            env.current_enemies()[1].hp < 100_000 && env.current_enemies()[2].hp < 100_000,
            "U-Olga Marie AoE Extra must hit all living enemies even after normal-card corpse-lock: {:?}",
            env.current_enemies().iter().map(|e| e.hp).collect::<Vec<_>>()
        );
        let multi_dmg = 100_000 - env.current_enemies()[1].hp;

        // With only 1 living enemy, AoE Extra deals full 1.0x (approx 2x the multi-target per-enemy damage).
        let quest_single = SimQuest {
            name: "所长单体目标EX校验".into(),
            waves: vec![vec![
                SimEnemy::new("MobA", 1, 5_000, 3),
                SimEnemy::new("MobB", 1, 100_000, 3),
            ]],
        };
        let mut env_single = BattleSimEnv::new(
            quest_single,
            [SimServant::new(418, 0), SimServant::new(284, 0), SimServant::new(444, 0)],
            11,
        );
        env_single.hand_groups = [2, 2, 2, 0, 1];
        env_single.hand_colors = [2, 2, 2, 0, 0];
        env_single.hand_crit = [10, 10, 10, 0, 0];
        env_single.execute_cards("123", 0);
        let single_dmg = 100_000 - env_single.current_enemies()[1].hp;
        assert!(
            single_dmg >= multi_dmg * 19 / 10,
            "single living target should take full 1.0x AoE Extra (~2x of multi 0.5x): single={single_dmg}, multi={multi_dmg}"
        );
    }

    #[test]
    fn from_vision_preserves_enemy_slot_indices_after_slot0_dies() {
        struct Slot0DeadVision;
        impl BattleVision for Slot0DeadVision {
            fn get_stage(&self) -> i32 { 2 }
            fn get_stage_total(&self) -> i32 { 2 }
            fn get_enemy_hp(&self, pos: usize) -> i32 { [0, 27_204, 1_645][pos] }
            fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
        }
        let env = BattleSimEnv::from_vision(
            &Slot0DeadVision,
            &[Vec::new(), Vec::new(), Vec::new()],
            &[14_000, 11_000, 16_000],
            11,
        );
        assert_eq!(env.current_enemies().len(), 3);
        assert_eq!(env.current_enemies()[0].hp, 0);
        assert_eq!(env.current_enemies()[1].hp, 27_204);
        assert_eq!(env.current_enemies()[2].hp, 1_645);
    }

    #[test]
    fn ciel_vs_olga_three_buster_1t_clear_on_three_15k_mobs() {
        let make_mobs = || {
            vec![vec![
                SimEnemy::new("MobA", 1, 15_000, 3),
                SimEnemy::new("MobB", 1, 15_000, 3),
                SimEnemy::new("MobC", 1, 15_000, 3),
            ]]
        };
        // 1. Ciel (#418, no AoE Extra): 3 Buster crits kill MobA on Card 1, then Cards 2 & 3 + Extra
        //    corpse-lock on MobA -> only 1 kill without NP!
        let mut ciel_env = BattleSimEnv::new(
            SimQuest { name: "希耶尔三红对比".into(), waves: make_mobs() },
            [SimServant::new(418, 0), SimServant::new(284, 0), SimServant::new(444, 0)],
            11,
        );
        ciel_env.hand_groups = [0, 0, 0, 1, 2];
        ciel_env.hand_colors = [2, 2, 2, 0, 0];
        ciel_env.hand_crit = [10, 10, 10, 0, 0];
        ciel_env.execute_cards("123", 0);
        let ciel_alive = ciel_env.current_enemies().iter().filter(|e| e.is_alive()).count();
        assert_eq!(ciel_alive, 2, "Ciel without NP/extra_aoe corpse-locks to 1 kill");

        // 2. U-Olga Marie (#444, with extra_aoe): 3 Buster crits kill MobA on Card 1, and her AoE
        //    Extra clears both MobB & MobC in 1T when buffed (Lv120 ATK + S3 +100% Extra + ATK/Buster).
        let mut olga = SimServant::new(444, 0);
        olga.runtime.real_atk = Some(18_896);
        olga.buffs.push(TimedBuff {
            atk_up: 30,
            card_up: [0, 0, 30],
            extra_up: 100,
            turns_left: 3,
            ..Default::default()
        });
        let mut olga_env = BattleSimEnv::new(
            SimQuest { name: "所长三红对比".into(), waves: make_mobs() },
            [SimServant::new(418, 0), SimServant::new(284, 0), olga],
            11,
        );
        olga_env.hand_groups = [2, 2, 2, 0, 1];
        olga_env.hand_colors = [2, 2, 2, 0, 0];
        olga_env.hand_crit = [10, 10, 10, 0, 0];
        olga_env.execute_cards("123", 0);
        let olga_alive = olga_env.current_enemies().iter().filter(|e| e.is_alive()).count();
        assert_eq!(olga_alive, 0, "Olga with extra_aoe clears all 3x15k mobs in 1T");
    }

    #[test]
    fn class_passives_apply_card_crit_flat_dmg_and_regen_in_sim_env() {
        let ciel = SimServant::new(418, 0);
        let olga = SimServant::new(444, 0);
        let dioscuri = SimServant::new(278, 10);
        assert_eq!(ciel.total_crit_up(), 12, "Ciel passive 单独行动 EX +12% crit_up");
        assert_eq!(olga.total_card_up(0), 10, "Olga passive 阵地建造 A +10% Arts");
        assert_eq!(olga.flat_dmg(), 250, "Olga passive 神性 EX +250 flat_dmg");
        assert_eq!(dioscuri.total_np_per_turn(), 3, "Dioscuri passive 自我回复 +3% NP/turn");

        let mut env = BattleSimEnv::new(
            SimQuest {
                name: "被动与独立校准检验".into(),
                waves: vec![vec![SimEnemy::new("Target", 1, 500_000, 4)]],
            },
            [ciel, olga, dioscuri],
            11,
        );
        env.facecard_dmg_scales = [1.0, 2.0, 1.0];
        env.hand_groups = [1, 1, 1, 0, 2]; // Olga Arts crits
        env.hand_colors = [0, 0, 0, 2, 1];
        env.hand_crit = [10, 10, 10, 0, 0];
        env.execute_cards("123", 0);
        let dmg_dealt = 500_000 - env.current_enemies()[0].hp;
        env.finish_turn_phase();
        // Dioscuri had 10 NP -> passive +3 NP regen end of turn (no NP cards used) => 13 NP!
        assert_eq!(env.party[2].np, 13, "Dioscuri passive regainNp should add +3% NP on end of turn");
        assert!(dmg_dealt > 80_000, "Olga 2.0x facecard scale + 阵地建造 + 神性 should deal heavy Arts crit dmg: {dmg_dealt}");
    }
}
