//! Bridge between live/mock `BattleVision` snapshots and `BattleSimEnv`.

use crate::policy::{BattleVision, ServantRuntimeStats, UpcomingEnemySpec, reconcile_np_observation};

use super::{BattleSimEnv, SimEnemy, SimQuest, SimServant, TimedBuff};

impl BattleSimEnv {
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
                    let bar_hps = vision.get_enemy_bar_hps(pos);
                    let break_triggers = vision.get_enemy_break_triggers(pos);
                    let np_is_aoe = vision.get_enemy_np_is_aoe(pos);
                    let np_pre_buff_clear = vision.get_enemy_np_pre_buff_clear(pos);
                    let t1_pre_clear = vision.get_enemy_t1_pre_attack_buff_clear(pos);
                    let attr = vision.get_enemy_attribute(pos);
                    let traits = vision.get_enemy_traits(pos);
                    let invul = vision.get_enemy_invul_turns(pos);
                    let evade = vision.get_enemy_evade_turns(pos);
                    let def_up = vision.get_enemy_def_up_pct(pos);
                    let guts = vision.get_enemy_guts(pos);
                    let mut en = SimEnemy::new(format!("E{}", pos + 1), class_id, hp, np_max)
                        .with_base_atk(vision.get_enemy_base_atk(pos))
                        .with_attribute(attr)
                        .with_traits(traits)
                        .with_break_bars(break_bars)
                        .with_break_triggers(break_triggers)
                        .with_np(en_np)
                        .with_np_is_aoe(np_is_aoe)
                        .with_np_pre_buff_clear(np_pre_buff_clear)
                        .with_t1_pre_attack_buff_clear(t1_pre_clear)
                        .with_invul(invul)
                        .with_evade(evade)
                        .with_guts(guts);
                    if !bar_hps.is_empty() {
                        en.bar_hps = bar_hps;
                    }
                    if def_up > 0 {
                        en.def_up_pct = def_up;
                        en.def_up_turns = 1;
                    }
                    current_wave.push(en);
                } else {
                    current_wave.push(SimEnemy::new(format!("E{}", pos + 1), 0, 0, 4));
                }
            }
        } else {
            current_wave.push(SimEnemy::new("E1", 0, 30_000, 4));
        }

        let (np_res_pct, np_res_turns) = vision.get_enemy_np_resist();
        let pierce_nuke = vision.has_enemy_pierce_nuke_this_turn();
        for en in &mut current_wave {
            if en.is_alive() {
                if np_res_turns > 0 && np_res_pct > 0 {
                    en.np_resist_pct = np_res_pct.min(100);
                    en.np_resist_turns = np_res_turns;
                }
                if pierce_nuke {
                    en.pierce_nuke_this_turn = true;
                }
            }
        }

        let mut waves = vec![current_wave];
        let stage = vision.get_stage().max(1);
        let stage_total = vision.get_stage_total().max(stage);
        let rem = (stage_total - stage).max(0) as usize;
        if rem > 0 {
            let upcoming_rich = vision.upcoming_wave_enemies();
            let upcoming = if upcoming_rich.is_empty() {
                vision.upcoming_waves()
            } else {
                Vec::new()
            };
            if !upcoming_rich.is_empty() {
                for (idx, wave_specs) in upcoming_rich.into_iter().take(rem).enumerate() {
                    let enemies: Vec<SimEnemy> = wave_specs
                        .into_iter()
                        .enumerate()
                        .filter(|(_, sp)| sp.hp > 0)
                        .map(|(e_i, sp)| {
                            let label = if sp.name.is_empty() {
                                format!("W{}-E{}", idx + 2, e_i + 1)
                            } else {
                                sp.name
                            };
                            let np_max = if sp.charge_turn > 0 { sp.charge_turn } else { 4 };
                            let break_bars = sp.bar_hps.len().saturating_sub(1).min(3) as u8;
                            let mut en = SimEnemy::new(label, sp.class_id, sp.hp, np_max)
                                .with_base_atk(sp.atk)
                                .with_attribute(sp.attribute)
                                .with_traits(sp.traits)
                                .with_break_bars(break_bars);
                            if sp.bar_hps.len() > 1 {
                                en.bar_hps = sp.bar_hps[1..].to_vec();
                            }
                            en
                        })
                        .collect();
                    if !enemies.is_empty() {
                        waves.push(enemies);
                    }
                }
            } else if !upcoming.is_empty() {
                for (idx, wave_hps) in upcoming.into_iter().take(rem).enumerate() {
                    let enemies: Vec<SimEnemy> = wave_hps
                        .into_iter()
                        .enumerate()
                        .filter(|&(_, hp)| hp > 0)
                        .map(|(e_i, hp)| {
                            SimEnemy::new(format!("W{}-E{}", idx + 2, e_i + 1), 0, hp, 4)
                        })
                        .collect();
                    if !enemies.is_empty() {
                        waves.push(enemies);
                    }
                }
            } else {
                let cur_max_hp = waves[0].iter().map(|e| e.max_hp).max().unwrap_or(45_000);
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
                        vec![SimEnemy::new(
                            if is_last { "Boss" } else { "Mid" },
                            0,
                            hp,
                            4,
                        )]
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
            let np =
                reconcile_np_observation(np_raw, np_raw, hougu_ready[i], hougu_sealed[i]).max(0);
            let hp_raw = vision.get_field_servant_hp(i);
            let hp = if hp_raw > 0 { hp_raw } else { 14_000 };
            let max_hp = initial_hp[i].max(hp);
            let skill_cd = std::array::from_fn(|k| {
                vision.skill_cooldown(i, k).unwrap_or_else(|| {
                    if vision.is_skill_ready(i, k) { 0 } else { u8::MAX }
                })
            });
            let runtime = vision.get_field_servant_runtime(i);
            let mut s = SimServant::new(id, np)
                .with_runtime(runtime)
                .with_hp(hp, max_hp)
                .with_skill_cd(skill_cd);
            s.np_sealed_turns = if hougu_sealed[i] { 1 } else { 0 };
            s.buffs = tracked_buffs[i].clone();
            let (obs_solemn, obs_invul, obs_evade) = vision.get_ally_observed_defense(i);
            if obs_solemn {
                s.solemn_def_turns = s.solemn_def_turns.max(1);
                s.solemn_def_hits = s.solemn_def_hits.max(1);
            }
            if obs_invul || obs_evade {
                s.invul_turns = s.invul_turns.max(1);
            }
            if vision.get_ally_pierce_invul(i) {
                s.pierce_invul_turns = s.pierce_invul_turns.max(1);
            }
            if vision.get_ally_sure_hit(i) {
                s.sure_hit_turns = s.sure_hit_turns.max(1);
            }
            if runtime.ce_effect.guts_hp > 0 && s.guts_hp == 0 {
                s.guts_hp = runtime.ce_effect.guts_hp;
                s.guts_turns = 99;
            }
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
        env.field_damage_bonus = vision.field_damage_bonus();
        let bl_len = vision.get_backline_len().min(3);
        if bl_len > 0 {
            let mut bl = Vec::with_capacity(bl_len);
            for idx in 0..bl_len {
                let bid = vision.get_backline_servant(idx);
                if bid > 0 {
                    let bnp = vision.get_backline_servant_np(idx).clamp(0, 300);
                    let bhp_raw = vision.get_backline_servant_hp(idx);
                    let bhp = if bhp_raw > 0 { bhp_raw } else { 14_000 };
                    bl.push(
                        SimServant::new(bid, bnp)
                            .with_runtime(vision.get_backline_servant_runtime(idx))
                            .with_hp(bhp, bhp),
                    );
                }
            }
            env.backline = bl;
        }
        env.mystic_code = vision.get_mystic_code();
        env.master_skill_cd = std::array::from_fn(|k| {
            vision.master_cooldown(k).unwrap_or_else(|| {
                if vision.is_master_skill_ready(k) { 0 } else { u8::MAX }
            })
        });
        env.stars = vision.get_stars().clamp(0, 99);
        // Populate reinforcement reserves for multi-enemy reinforcement waves (`敌方单位 还剩N名`).
        let rem_total = vision.get_wave_remaining_enemies();
        let living_now = env
            .current_enemies()
            .iter()
            .filter(|e| e.is_alive())
            .count();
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
            env.observe_card_crits(vision.get_card_critical_rate());
        } else if env.stars > 0 {
            env.apply_stars_to_hand_crit();
        }
        env
    }
}

impl BattleVision for BattleSimEnv {
    fn field_damage_bonus(&self) -> Option<crate::policy::FieldDamageBonus> {
        self.field_damage_bonus
    }
    fn simulated_state(&self) -> Option<&BattleSimEnv> { Some(self) }
    fn skill_cooldown(&self, slot: usize, skill: usize) -> Option<u8> {
        self.party.get(slot)?.skill_cd.get(skill).copied()
    }
    fn master_cooldown(&self, skill: usize) -> Option<u8> {
        self.master_skill_cd.get(skill).copied()
    }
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
        self.party
            .get(pos)
            .map_or_else(ServantRuntimeStats::default, |s| s.runtime)
    }

    fn get_backline_len(&self) -> usize {
        self.backline.len()
    }

    fn get_backline_servant(&self, idx: usize) -> i32 {
        self.backline
            .get(idx)
            .map_or(0, |s| if s.hp > 0 { s.id } else { 0 })
    }

    fn get_backline_servant_np(&self, idx: usize) -> i32 {
        self.backline.get(idx).map_or(0, |s| s.np)
    }

    fn get_backline_servant_hp(&self, idx: usize) -> i32 {
        self.backline.get(idx).map_or(0, |s| s.hp)
    }

    fn get_backline_servant_runtime(&self, idx: usize) -> ServantRuntimeStats {
        self.backline
            .get(idx)
            .map_or_else(ServantRuntimeStats::default, |s| s.runtime)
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

    fn get_enemy_bar_hps(&self, pos: usize) -> Vec<i32> {
        self.current_enemies()
            .get(pos)
            .map_or_else(Vec::new, |e| e.bar_hps.clone())
    }

    fn get_enemy_break_triggers(&self, pos: usize) -> Vec<Vec<crate::sim_env::BreakTrigger>> {
        self.current_enemies()
            .get(pos)
            .map_or_else(Vec::new, |e| e.break_triggers.clone())
    }

    fn get_enemy_np_is_aoe(&self, pos: usize) -> bool {
        self.current_enemies()
            .get(pos)
            .is_some_and(|e| e.np_is_aoe)
    }

    fn get_enemy_np_pre_buff_clear(&self, pos: usize) -> bool {
        self.current_enemies()
            .get(pos)
            .is_some_and(|e| e.np_pre_buff_clear)
    }

    fn get_enemy_t1_pre_attack_buff_clear(&self, pos: usize) -> u8 {
        self.current_enemies()
            .get(pos)
            .map_or(0, |e| e.t1_pre_attack_buff_clear)
    }

    fn get_enemy_base_atk(&self, pos: usize) -> i32 {
        self.current_enemies().get(pos).map_or(0, |e| e.base_atk)
    }

    fn get_enemy_attribute(&self, pos: usize) -> u8 {
        self.current_enemies().get(pos).map_or(0, |e| e.attribute)
    }

    fn get_enemy_traits(&self, pos: usize) -> u64 {
        self.current_enemies().get(pos).map_or(0, |e| e.traits)
    }

    fn get_enemy_invul_turns(&self, pos: usize) -> u8 {
        self.current_enemies().get(pos).map_or(0, |e| e.invul_turns)
    }

    fn get_enemy_evade_turns(&self, pos: usize) -> u8 {
        self.current_enemies().get(pos).map_or(0, |e| e.evade_turns)
    }

    fn get_enemy_def_up_pct(&self, pos: usize) -> i32 {
        self.current_enemies()
            .get(pos)
            .map_or(0, |e| if e.def_up_turns > 0 { e.def_up_pct } else { 0 })
    }

    fn get_enemy_guts(&self, pos: usize) -> i32 {
        self.current_enemies().get(pos).map_or(0, |e| e.guts_hp)
    }

    fn get_ally_observed_defense(&self, pos: usize) -> (bool, bool, bool) {
        self.party.get(pos).map_or((false, false, false), |s| {
            (
                s.solemn_def_turns > 0 && s.solemn_def_hits > 0,
                s.invul_turns > 0,
                false,
            )
        })
    }

    fn get_ally_pierce_invul(&self, pos: usize) -> bool {
        self.party
            .get(pos)
            .is_some_and(SimServant::has_pierce_invul)
    }

    fn get_ally_sure_hit(&self, pos: usize) -> bool {
        self.party.get(pos).is_some_and(SimServant::has_sure_hit)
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

    fn get_enemy_np_resist(&self) -> (u8, u8) {
        self.current_enemies()
            .iter()
            .find(|e| e.is_alive() && e.np_resist_turns > 0 && e.np_resist_pct > 0)
            .map(|e| (e.np_resist_pct, e.np_resist_turns))
            .unwrap_or((0, 0))
    }

    fn has_enemy_pierce_nuke_this_turn(&self) -> bool {
        self.current_enemies()
            .iter()
            .any(|e| e.is_alive() && e.pierce_nuke_this_turn)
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

    fn upcoming_wave_enemies(&self) -> Vec<Vec<UpcomingEnemySpec>> {
        self.quest
            .waves
            .iter()
            .skip(self.wave_idx + 1)
            .map(|w| {
                w.iter()
                    .filter(|e| e.hp.max(e.max_hp) > 0)
                    .map(|e| {
                        let hp = e.hp.max(e.max_hp);
                        let mut bar_hps = vec![hp];
                        bar_hps.extend(e.bar_hps.iter().copied());
                        UpcomingEnemySpec {
                            name: e.name.clone(),
                            hp,
                            class_id: e.class_id,
                            attribute: e.attribute,
                            traits: e.traits,
                            charge_turn: e.np_max,
                            atk: e.base_atk,
                            bar_hps,
                        }
                    })
                    .collect()
            })
            .filter(|w: &Vec<UpcomingEnemySpec>| !w.is_empty())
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
