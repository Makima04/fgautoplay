use super::*;
use crate::policy::NullVision;

struct CustomVision {
    stage: i32,
    stage_total: i32,
    servants: [i32; 3],
    enemy_hp: [i32; 6],
    enemy_np: [(i32, i32); 6],
    servant_np: [i32; 3],
    colors: [i32; 5],
    groups: [usize; 5],
    skills_ready: bool,
}

impl BattleVision for CustomVision {
    fn get_stage(&self) -> i32 { self.stage }
    fn get_stage_total(&self) -> i32 { self.stage_total }
    fn get_field_servant(&self, pos: usize) -> i32 { self.servants[pos] }
    fn get_enemy_hp(&self, pos: usize) -> i32 { self.enemy_hp[pos] }
    fn get_enemy_np(&self, pos: usize) -> (i32, i32) { self.enemy_np[pos] }
    fn get_field_servant_np(&self, pos: usize) -> i32 { self.servant_np[pos] }
    fn is_skill_ready(&self, _: usize, _: usize) -> bool { self.skills_ready }
    fn get_card_color(&self) -> [i32; 5] { self.colors }
    fn get_card_groups(&self) -> [usize; 5] { self.groups }
}

#[test]
fn all_unknown_vision_selects_five_unique_keys() {
    let mut turn = Turn::new();
    turn.begin_turn(&NullVision, 1);
    assert_eq!(turn.target, UNKNOWN);
    let cards = turn.select_cards(&NullVision);
    assert_eq!(cards.len(), 5);
}

#[test]
fn avoids_corpse_locking_on_three_low_hp_enemies() {
    let vision = CustomVision {
        stage: 1,
        stage_total: 3,
        servants: [355, 284, 316],
        enemy_hp: [7961, 7961, 7961, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [50, 100, 50],
        colors: [2, 2, 2, 2, 2],
        groups: [0, 0, 0, 1, 2],
        skills_ready: false,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    let keys = turn.select_cards(&vision);
    let top3: Vec<usize> = keys
        .chars()
        .take(3)
        .map(|c| (c as usize) - ('1' as usize))
        .collect();
    let owners: Vec<usize> = top3.iter().map(|&i| vision.groups[i]).collect();
    assert_ne!(owners, vec![0, 0, 0], "corpse-locked on {keys}");
    assert!(turn.last_plan.as_ref().unwrap().expected_kills >= 2);
}

#[test]
fn weak_wave_one_casts_3t_buffs_but_conserves_1t_burst() {
    let vision = CustomVision {
        stage: 1,
        stage_total: 3,
        servants: [355, 284, 2],
        enemy_hp: [7961, 7961, 7961, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [50, 50, 50],
        colors: [0, 0, 2, 2, 2],
        groups: [0, 1, 2, 0, 2],
        skills_ready: true,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    let actions = turn.skill_actions(&vision);
    assert!(actions.iter().any(|a| a.servant == 0 && a.skill == 0), "{actions:?}");
    assert!(actions.iter().any(|a| a.servant == 0 && a.skill == 1), "{actions:?}");
    assert!(actions.iter().any(|a| a.servant == 2 && a.skill == 0), "{actions:?}");
    assert!(
        actions.iter().all(|a| !(a.servant == 2 && a.skill == 1)),
        "1T Mana Burst should be conserved on weak Wave 1: {actions:?}"
    );
}

#[test]
fn lv60_full_hp_castoria_does_not_trigger_low_hp_and_card_damage_calibrated() {
    // Reproduces live log [T067]: Lv60 Castoria has 6,200/6,200 full HP (< old 6,600 magic number!).
    struct Wave1Vision;
    impl BattleVision for Wave1Vision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_hp(&self, pos: usize) -> i32 { [14_000, 6_200, 16_000][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos < 2 { 10_875 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [50, 100, 50][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, true, false] }
        fn get_card_color(&self) -> [i32; 5] { [2, 0, 0, 0, 2] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 1, 1, 1, 0] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&Wave1Vision, 1);
    let keys = turn.select_cards(&Wave1Vision);
    let top3: String = keys.chars().take(3).collect();
    assert!(!top3.contains('7'), "full-HP Lv60 Castoria NP must not fire on mob wave: {top3}");
    assert!(
        turn.last_plan.as_ref().unwrap().expected_kills < 2,
        "calibrated min-roll damage should not overestimate unbuffed kills: {:?}",
        turn.last_plan
    );
}

#[test]
fn three_wave_dual_core_ciel_castoria_ibuki_plan() {
    struct WaveSimVision {
        stage: i32,
        enemy_hp: [i32; 6],
        servant_np: [i32; 3],
        hougu_ready: [bool; 3],
        skills_ready: [[bool; 3]; 3],
        colors: [i32; 5],
        groups: [usize; 5],
    }
    impl BattleVision for WaveSimVision {
        fn get_stage(&self) -> i32 { self.stage }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_hp(&self, pos: usize) -> i32 { [14_000, 6_200, 16_000][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { self.enemy_hp[pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { self.servant_np[pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { self.hougu_ready }
        fn is_skill_ready(&self, s: usize, k: usize) -> bool { self.skills_ready[s][k] }
        fn get_card_color(&self) -> [i32; 5] { self.colors }
        fn get_card_groups(&self) -> [usize; 5] { self.groups }
    }

    let mut turn = Turn::new();

    // Wave 1 (1/3): 2x 10,875 HP -> 3T buffs fire, Castoria NP loses to facecards.
    let w1 = WaveSimVision {
        stage: 1,
        enemy_hp: [10_875, 10_875, 0, 0, 0, 0],
        servant_np: [50, 100, 50],
        hougu_ready: [false, true, false],
        skills_ready: [[true; 3]; 3],
        colors: [2, 2, 0, 2, 0],
        groups: [0, 2, 1, 0, 2],
    };
    turn.begin_turn(&w1, 1);
    let acts1 = turn.skill_actions(&w1);
    assert!(acts1.iter().any(|a| a.servant == 2 && a.skill == 0), "Ibuki S1 3T buff should fire on W1");
    assert!(acts1.iter().any(|a| a.servant == 0 && a.skill == 1), "Ciel S2 3T buff should fire on W1");
    let keys1: String = turn.select_cards(&w1).chars().take(3).collect();
    assert!(!keys1.contains('7'), "Castoria NP must not fire on W1: {keys1}");

    // Wave 2 (2/3): 2 enemies (36k & 16k), both Ciel (ST) & Ibuki (AoE) ready ->
    // Unified opportunity cost naturally chooses ST NP ('6') + facecards and saves AoE ('8')!
    let w2 = WaveSimVision {
        stage: 2,
        enemy_hp: [36_000, 16_000, 0, 0, 0, 0],
        servant_np: [100, 100, 100],
        hougu_ready: [true, true, true],
        skills_ready: [[false; 3]; 3],
        colors: [2, 2, 0, 2, 0],
        groups: [0, 2, 1, 2, 0],
    };
    turn.begin_turn(&w2, 2);
    let keys2: String = turn.select_cards(&w2).chars().take(3).collect();
    assert!(keys2.contains('6'), "W2 2-enemy wave should fire Ciel ST NP ('6'): {keys2}");
    assert!(!keys2.contains('8'), "W2 2-enemy wave should save Ibuki AoE NP ('8') for W3: {keys2}");
    assert!(!keys2.contains('7'), "W2 non-boss wave should not fire Castoria NP ('7'): {keys2}");

    // Wave 3 (3/3): 3 enemies -> Ibuki AoE NP ('8') fires to wipe the final wave!
    let w3 = WaveSimVision {
        stage: 3,
        enemy_hp: [45_000, 35_000, 35_000, 0, 0, 0],
        servant_np: [0, 100, 100],
        hougu_ready: [false, true, true],
        skills_ready: [[false; 3]; 3],
        colors: [2, 0, 0, 2, 1],
        groups: [2, 0, 1, 2, 0],
    };
    turn.begin_turn(&w3, 3);
    let keys3: String = turn.select_cards(&w3).chars().take(3).collect();
    assert!(keys3.contains('8'), "W3 3-enemy wave should fire Ibuki AoE NP ('8'): {keys3}");
}

#[test]
fn final_wave_aoe_wipe_skips_redundant_st_np() {
    // Reproduces live log [T179]: Lv120 Black Grail Ibuki wipes 44,317 + 24,771 + 24,771 alone,
    // so Ciel's ST NP ('6') must NOT be stacked redundantly behind Ibuki's AoE NP ('8').
    struct FinalWaveVision;
    impl BattleVision for FinalWaveVision {
        fn get_stage(&self) -> i32 { 3 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 2 {
                ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: None, // even worst-case NP1 with Berserker 1.5x wipes 44,317!
                    skill_levels: None,
                    ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [44_317, 24_771, 24_771, 0, 0, 0][pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 0, 100][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, false, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 2, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 2, 1, 0, 2] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&FinalWaveVision, 1);
    let keys: String = turn.select_cards(&FinalWaveVision).chars().take(3).collect();
    assert!(keys.contains('8'), "Ibuki AoE NP ('8') should clear W3: {keys}");
    assert!(!keys.contains('6'), "redundant Ciel ST NP ('6') should not stack on wipe: {keys}");
}

#[test]
fn ciel_skips_card_lock_on_single_low_hp_mob() {
    // Reproduces live log [T237]: 1 remaining mob with 19,962 HP on Wave 2 should not burn Ciel S3.
    let vision = CustomVision {
        stage: 2,
        stage_total: 3,
        servants: [418, 284, 355],
        enemy_hp: [19_962, 0, 0, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [40, 20, 100],
        colors: [2, 2, 0, 0, 1],
        groups: [0, 2, 1, 0, 2],
        skills_ready: true,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    let actions = turn.skill_actions(&vision);
    assert!(
        actions.iter().all(|a| !(a.servant == 0 && a.skill == 2)),
        "Ciel S3 card-lock should not fire on single 19.9k mob: {actions:?}"
    );
}

#[test]
fn final_wave_aoe_wipe_skips_trailing_support_np() {
    // Reproduces live log [T280]: when Ibuki AoE NP ('8') wipes W3 (>=50k boss), do not queue Castoria ('7') behind it.
    struct WipeWithSupportVision;
    impl BattleVision for WipeWithSupportVision {
        fn get_stage(&self) -> i32 { 3 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 2 {
                ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(2),
                    skill_levels: None,
                    ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [55_000, 30_000, 30_000, 0, 0, 0][pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 100, 100][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 0, 1, 0, 2] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 1, 2, 1, 0] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&WipeWithSupportVision, 1);
    let keys: String = turn.select_cards(&WipeWithSupportVision).chars().take(3).collect();
    assert!(keys.contains('8'), "Ibuki AoE NP ('8') should clear W3: {keys}");
    assert!(!keys.contains('7'), "trailing Castoria NP ('7') should not queue after wipe: {keys}");
    assert!(!keys.contains('6'), "redundant Ciel ST NP ('6') should not queue after wipe: {keys}");
}

#[test]
fn unknown_np_does_not_waste_self_charge() {
    // Reproduces live log [T105]: glowing 100% NP OCR miss (UNKNOWN = -1) must not trigger S3-3.
    let vision = CustomVision {
        stage: 1,
        stage_total: 2,
        servants: [418, 284, 355],
        enemy_hp: [12_746, 0, 0, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [100, 100, UNKNOWN],
        colors: [2, 0, 1, 0, 2],
        groups: [0, 0, 1, 2, 1],
        skills_ready: true,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    let actions = turn.skill_actions(&vision);
    assert!(
        actions.iter().all(|a| !(a.servant == 2 && a.skill == 2)),
        "Ibuki S3-3 self-charge must not fire when NP OCR is UNKNOWN: {actions:?}"
    );
}

#[test]
fn final_wave_fewer_np_beats_mighty_chain_double_np() {
    // Reproduces live log [T142]: 69,069 + 29,491 + 29,491 where Ibuki AoE ('8') wipes alone,
    // so 1-NP wipe must beat 2-NP '682' even though '682' forms a Mighty Chain + Overcharge.
    struct MightyTrapVision;
    impl BattleVision for MightyTrapVision {
        fn get_stage(&self) -> i32 { 2 }
        fn get_stage_total(&self) -> i32 { 2 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 2 {
                ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: None,
                    skill_levels: None,
                    ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [29_491, 69_069, 29_491, 0, 0, 0][pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 50, 100][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, false, true] }
        fn get_card_color(&self) -> [i32; 5] { [0, 1, 0, 0, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 1, 1, 1] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&MightyTrapVision, 1);
    turn.active_buffs[2] = ActiveBuffs { atk_up: 40, card_up: [30, 0, 30], np_dmg_up: 0, crit_up: 30, turns_left: 3, ..Default::default() };
    let keys: String = turn.select_cards(&MightyTrapVision).chars().take(3).collect();
    assert!(keys.contains('8'), "Ibuki AoE ('8') should clear final wave: {keys}");
    assert!(!keys.contains('6'), "1-NP wipe must beat 2-NP Mighty Chain '682': {keys}");
}

#[test]
fn unknown_np_with_hougu_ready_fallback_counts_as_100_in_skill_planning() {
    struct PixelReadyVision;
    impl BattleVision for PixelReadyVision {
        fn get_stage(&self) -> i32 { 3 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 2 {
                ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [45_000, 35_000, 35_000, 0, 0, 0][pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 100, UNKNOWN][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, true] }
        fn is_skill_ready(&self, _: usize, _: usize) -> bool { true }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&PixelReadyVision, 1);
    let actions = turn.skill_actions(&PixelReadyVision);
    assert!(
        actions.iter().all(|a| !(a.servant == 2 && a.skill == 2)),
        "Ibuki S3-3 should not fire when pixel fallback confirms 100% NP: {actions:?}"
    );
    assert!(
        actions.iter().all(|a| !(a.servant == 0 && a.skill == 2)),
        "Ciel S3 card-lock should be skipped when Ibuki AoE (via pixel fallback) already wipes: {actions:?}"
    );
}

#[test]
fn unified_search_places_buster_before_arts_np_for_first_card_bonus() {
    // Against a 150k Boss with Ibuki Arts NP ('8') + Buster facecards, putting Buster in Slot 1
    // before Arts NP gives +0.5 Buster first-card bonus to both facecards!
    struct BossChainVision;
    impl BattleVision for BossChainVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 150_000 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [0, 0, 100][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [2, 2, 1, 1, 0] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&BossChainVision, 1);
    let keys: String = turn.select_cards(&BossChainVision).chars().take(3).collect();
    assert!(keys.contains('8'), "Ibuki NP should fire on 150k Boss: {keys}");
    assert!(
        !keys.starts_with('8'),
        "unified search should lead with Buster before Arts NP for first-card bonus: {keys}"
    );
}

#[test]
fn ciel_skips_card_lock_skill_without_np_on_multi_enemy_wave() {
    let vision = CustomVision {
        stage: 2,
        stage_total: 2,
        servants: [418, 0, 0],
        enemy_hp: [20000, 20000, 0, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [20, 0, 0],
        colors: [0, 0, 2, 2, 2],
        groups: [0, 1, 2, 1, 1],
        skills_ready: true,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    let actions = turn.skill_actions(&vision);
    assert!(
        actions.iter().all(|a| !(a.servant == 0 && a.skill == 2)),
        "Ciel S3 should not fire without NP on 2 enemies: {actions:?}"
    );
}

#[test]
fn t1_single_boss_funnels_castoria_charge_and_buffs_into_ciel_with_card_lock() {
    let vision = CustomVision {
        stage: 1,
        stage_total: 1,
        servants: [418, 284, 355],
        enemy_hp: [180_000, 0, 0, 0, 0, 0],
        enemy_np: [(0, 4); 6],
        servant_np: [50, 100, 50],
        colors: [0, 0, 2, 2, 2],
        groups: [0, 1, 2, 0, 0],
        skills_ready: true,
    };
    let mut default_turn = Turn::new();
    default_turn.begin_turn(&vision, 1);
    let default_actions = default_turn.skill_actions(&vision);
    assert!(
        default_actions.iter().all(|a| a.kind != crate::policy::SkillKind::Master),
        "master skill should be disabled by default: {default_actions:?}"
    );

    let mut unknown = Turn::new();
    unknown.auto_master_skill = true;
    unknown.begin_turn(&vision, 1);
    unknown.apply_planned_buffs(&[SkillAction::master(0, 1)]);
    assert_eq!(unknown.active_buffs[0].atk_up, 0);
    assert_eq!(unknown.active_buffs[0].np_dmg_up, 0);
    assert!(unknown.skill_actions(&vision).iter().all(|a| a.kind != crate::policy::SkillKind::Master));

    let mut turn = Turn::new();
    turn.auto_master_skill = true;
    turn.begin_turn(&vision, 1);
    turn.mystic_code = Some((50, 10));
    let actions = turn.skill_actions(&vision);
    assert!(actions.iter().any(|a| a.servant == 1 && a.skill == 0 && a.target == 0), "{actions:?}");
    assert!(actions.iter().any(|a| a.servant == 0 && a.skill == 2), "{actions:?}");
    assert!(actions.iter().any(|a| a.servant == 2 && a.skill == 1 && a.target == 1), "{actions:?}");
    assert!(actions.iter().any(|a| a.kind == crate::policy::SkillKind::Master && a.skill == 0 && a.target == 1), "{actions:?}");
}

#[test]
fn break_bar_caps_single_target_np_stacking() {
    struct BreakBossVision;
    impl BattleVision for BreakBossVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 400, 284][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 120_000 } else { 0 } }
        fn get_enemy_break_bars(&self, pos: usize) -> u8 { if pos == 0 { 1 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 100, 0][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, false] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 1, 2, 0, 1] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&BreakBossVision, 1);
    let keys = turn.select_cards(&BreakBossVision);
    let np_count = keys.chars().take(3).filter(|c| matches!(c, '6' | '7' | '8')).count();
    assert_eq!(np_count, 1, "should not stack 2 ST NPs onto a single Break bar: {keys}");
}

#[test]
fn buff_stacking_and_black_grail_boost_np_damage_simulation() {
    let ciel = servant_spec(418);
    let base_dmg = estimate_np_dmg(ciel, ServantRuntimeStats::default(), ActiveBuffs::default(), false);
    let buffed_rt = ServantRuntimeStats {
        real_atk: Some(14_647),
        np_level: Some(2),
        skill_levels: Some([10, 10, 10]),
        ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
        ..Default::default()
    };
    let buffs = ActiveBuffs {
        atk_up: 70,
        card_up: [0, 0, 60],
        np_dmg_up: 20,
        crit_up: 80,
        turns_left: 3,
        ..Default::default()
    };
    let boosted = estimate_np_dmg(ciel, buffed_rt, buffs, false);
    assert!(boosted > base_dmg * 4, "expected 3-bracket buff + Black Grail to >4x base NP dmg: base={base_dmg}, boosted={boosted}");
}

#[test]
fn support_np_leads_before_attacking_nps_instead_of_678() {
    struct DualBossVision;
    impl BattleVision for DualBossVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [213_233, 250_000, 0, 0, 0, 0][pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 100, 100][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 1, 2, 2] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&DualBossVision, 1);
    let keys: String = turn.select_cards(&DualBossVision).chars().take(3).collect();
    if let Some(sup_pos) = keys.find('7') {
        assert_eq!(sup_pos, 0, "Castoria support NP ('7') should lead NP chain, got {keys}");
    }
}

#[test]
fn final_wave_boss_prefers_ready_np_over_risky_facecard_kill() {
    struct ResidualBossVision;
    impl BattleVision for ResidualBossVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 82_462 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [100, 0, 0][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, false, false] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 2, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 2, 0, 1, 2] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 0, 0] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&ResidualBossVision, 1);
    turn.active_buffs[0] = ActiveBuffs { atk_up: 70, card_up: [0, 0, 50], np_dmg_up: 20, crit_up: 80, turns_left: 2, ..Default::default() };
    let keys: String = turn.select_cards(&ResidualBossVision).chars().take(3).collect();
    assert!(keys.contains('6'), "ready ST NP ('6') should finish 82k final-wave Boss instead of risky facecards: {keys}");
}

#[test]
fn leftover_mob_on_wave_one_conserves_self_charge_and_card_lock() {
    let vision = CustomVision {
        stage: 1,
        stage_total: 3,
        servants: [418, 284, 355],
        enemy_hp: [23_370, 0, 0, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [81, 100, 96],
        colors: [2, 0, 1, 2, 0],
        groups: [0, 1, 2, 0, 2],
        skills_ready: true,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    let actions = turn.skill_actions(&vision);
    assert!(
        actions.iter().all(|a| !(a.servant == 2 && a.skill == 2)),
        "Ibuki S3-3 (50% self-charge) should be conserved at 96% NP vs 23k leftover W1 mob: {actions:?}"
    );
    assert!(
        actions.iter().all(|a| !(a.servant == 0 && a.skill == 2)),
        "Ciel S1-3 card-lock should be conserved vs 23k leftover W1 mob: {actions:?}"
    );
}

#[test]
fn multi_enemy_ciel_buster_brave_prefers_np_first_over_red_red_np() {
    // Reproduces live log [T045]: 3x 71,495 HP Enforcement Knights with Ciel S3 card-lock
    // and Ciel Buster ST NP ('6') ready. Even with conservative NP1 simulation, '634' (NP-B-B)
    // must beat '346' (B-B-NP) so facecards are not wasted chipping the first enemy.
    let vision = CustomVision {
        stage: 1,
        stage_total: 2,
        servants: [418, 284, 355],
        enemy_hp: [71_495, 71_495, 71_495, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [100, 100, 70],
        colors: [1, 0, 2, 2, 2],
        groups: [0, 0, 0, 0, 0],
        skills_ready: false,
    };
    struct CielReadyVision(CustomVision);
    impl BattleVision for CielReadyVision {
        fn get_stage(&self) -> i32 { self.0.stage }
        fn get_stage_total(&self) -> i32 { self.0.stage_total }
        fn get_field_servant(&self, pos: usize) -> i32 { self.0.servants[pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { self.0.enemy_hp[pos] }
        fn get_enemy_np(&self, pos: usize) -> (i32, i32) { self.0.enemy_np[pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { self.0.servant_np[pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, false] }
        fn get_card_color(&self) -> [i32; 5] { self.0.colors }
        fn get_card_groups(&self) -> [usize; 5] { self.0.groups }
    }
    let v = CielReadyVision(vision);
    let mut turn = Turn::new();
    turn.begin_turn(&v, 1);
    turn.active_buffs[0] = ActiveBuffs { atk_up: 60, card_up: [30, 0, 30], np_dmg_up: 0, crit_up: 80, turns_left: 3, ..Default::default() };
    let keys: String = turn.select_cards(&v).chars().take(3).collect();
    assert!(keys.starts_with('6'), "Ciel Buster ST NP should lead multi-enemy Brave chain (got {keys})");
}

#[test]
fn replan_after_underleveled_charge_tops_off_ibuki_from_91_np() {
    // Reproduces live log [T048]-[T086]: initial planning assumes Lv10 Castoria skills
    // (50 + 30 + 20 = 100) and skips Ibuki S3-3; when post-skill NP is actually 91%,
    // a closed-loop second call to `skill_actions` immediately queues Ibuki S3-3.
    let pass1 = CustomVision {
        stage: 1,
        stage_total: 3,
        servants: [418, 284, 355],
        enemy_hp: [35_000, 35_000, 35_000, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [50, 100, 50],
        colors: [2, 0, 1, 2, 0],
        groups: [0, 1, 2, 0, 2],
        skills_ready: true,
    };
    let mut turn = Turn::new();
    turn.begin_turn(&pass1, 1);
    let first_actions = turn.skill_actions(&pass1);
    assert!(
        first_actions.iter().all(|a| !(a.servant == 2 && a.skill == 2)),
        "first pass assumes Castoria S1+S2 reaches 100% and skips S3-3: {first_actions:?}"
    );

    let pass2 = CustomVision {
        servant_np: [75, 100, 91],
        ..pass1
    };
    let replan_actions = turn.skill_actions(&pass2);
    assert!(
        replan_actions.iter().any(|a| a.servant == 2 && a.skill == 2),
        "closed-loop replan at 91% NP must queue Ibuki S3-3: {replan_actions:?}"
    );
}

#[test]
fn implausible_truncated_real_atk_falls_back_to_profile_atk_max_for_ibuki_np() {
    // Reproduces live log [T031]/[T189]: OCR truncated 19,687 -> 687 on Black Grail Ibuki
    // against Wave 2/2 (240,942 + 25,642 + 25,642). Plausibility guard must fall back to
    // profile.atk_max so `select_cards` fires Ibuki AoE NP ('8') instead of normal cards.
    struct TruncatedAtkVision;
    impl BattleVision for TruncatedAtkVision {
        fn get_stage(&self) -> i32 { 2 }
        fn get_stage_total(&self) -> i32 { 2 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 2 {
                ServantRuntimeStats {
                    real_atk: Some(687),
                    np_level: None,
                    skill_levels: None,
                    ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [240_942, 25_642, 25_642, 0, 0, 0][pos] }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [0, 0, 141][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 0, 1, 2, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 1, 2, 0, 2] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&TruncatedAtkVision, 2);
    turn.active_buffs[2] = ActiveBuffs {
        atk_up: 20,
        card_up: [80, 0, 0],
        np_dmg_up: 30,
        crit_up: 30,
        turns_left: 2,
        ..Default::default()
    };
    let keys: String = turn.select_cards(&TruncatedAtkVision).chars().take(3).collect();
    assert!(
        keys.contains('8'),
        "plausibility guard should fall back from ATK 687 to atk_max and fire Ibuki NP ('8'): {keys}"
    );
}

#[test]
fn locked_ciel_crit_buster_beats_castoria_np_in_3np_boss_burst() {
    // Reproduces live log [T345] (496,367 HP Tristan, Ciel #418 + Castoria #284 + Zerktoria #386):
    // After Ciel S3 locks all 5 cards to Ciel with 100% crit and all 3 NPs are ready,
    // 2 attacking NPs + Ciel Crit Buster must beat 3-NP '768' (which wasted all 5 locked cards).
    struct TristanBossVision;
    impl BattleVision for TristanBossVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 386][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            match pos {
                0 => ServantRuntimeStats {
                    real_atk: Some(14_647),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: Default::default(),
                    ..Default::default()
                },
                2 => ServantRuntimeStats {
                    real_atk: Some(17_976),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: crate::policy::ce_passive_by_name("黑之圣杯", false).unwrap(),
                    ..Default::default()
                },
                _ => ServantRuntimeStats::default(),
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 496_367 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [107, 100, 145][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 0, 0] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 10, 10] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&TristanBossVision, 1);
    turn.active_buffs[0] = ActiveBuffs {
        atk_up: 70,
        card_up: [30, 0, 50],
        np_dmg_up: 20,
        crit_up: 100,
        turns_left: 3,
        ..Default::default()
    };
    turn.active_buffs[2] = ActiveBuffs {
        atk_up: 70,
        card_up: [80, 0, 0],
        np_dmg_up: 0,
        crit_up: 50,
        turns_left: 3,
        ..Default::default()
    };
    let keys: String = turn.select_cards(&TristanBossVision).chars().take(3).collect();
    assert!(
        !keys.contains('7'),
        "with 5 locked 100%-crit Ciel cards and heavy ATK buffs, 2 attacking NPs + crit Buster should beat Castoria NP '768': got {keys}"
    );
    assert!(
        keys.chars().any(|c| matches!(c, '1' | '2')),
        "should include at least one Ciel crit Buster card: got {keys}"
    );
}

#[test]
fn post_np_arts_chain_beats_trailing_buster_on_high_hp_boss_t587() {
    // Reproduces live log [T587]: 1,455,847 HP Boss, Castoria ('7', Arts) & Zerktoria ('8', Arts)
    // both at >=100% NP. Firing their NPs resets their gauge to 0%, so '785' (Arts Chain)
    // must beat '781' (breaking Arts Chain with Ciel Buster).
    struct T587Vision;
    impl BattleVision for T587Vision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 386][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 1_455_847 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [75, 100, 103][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, true, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 0, 1, 2, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 1, 1, 0, 2] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [0, 5, 1, 0, 4] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&T587Vision, 1);
    let keys: String = turn.select_cards(&T587Vision).chars().take(3).collect();
    assert!(
        keys.contains('7') && keys.contains('8') && (keys.contains('5') || keys.contains('2')),
        "T587 high-HP boss should complete Arts Chain ('785'/'782') after firing Arts NPs, got {keys}"
    );
}

#[test]
fn solid_buster_brave_clear_beats_razor_thin_q_first_mighty_clear_t079() {
    // Reproduces live log [T079]: W1/3 131,405 HP with Ciel S3 card-lock (all 5 cards Ciel: Q,B,A,A,B).
    // Both '162' (Q-NP-B) and '625' (B-NP-B-B) clear with 1 NP, but '625' (Buster Brave) has huge
    // kill-safety margin and must beat razor-thin '162'.
    struct T079Vision;
    impl BattleVision for T079Vision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 386][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 0 {
                ServantRuntimeStats {
                    real_atk: Some(14_647),
                    np_level: Some(2),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: Default::default(),
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 131_405 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [107, 100, 145][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, true] }
        fn get_card_color(&self) -> [i32; 5] { [1, 2, 0, 0, 2] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 0, 0] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&T079Vision, 1);
    turn.active_buffs[0] = ActiveBuffs {
        atk_up: 40,
        card_up: [30, 0, 30],
        np_dmg_up: 0,
        crit_up: 50,
        turns_left: 3,
        ..Default::default()
    };
    let keys: String = turn.select_cards(&T079Vision).chars().take(3).collect();
    assert!(
        !keys.contains('1'),
        "T079 should pick solid Buster Brave ('625'/'265') instead of Q-first '162', got {keys}"
    );
    assert!(
        keys.contains('6') && keys.contains('2') && keys.contains('5'),
        "T079 should pick Ciel NP + both Busters ('625'/'265'/'256'), got {keys}"
    );
}

#[test]
fn high_hp_boss_prefers_arts_chain_over_stray_crit_quick_t552() {
    // Reproduces live log [T552]: 1,510,465 HP Boss, np=[65, 36, 97], cards=[Q(100%crit), A, A, A, A].
    // Must pick an Arts Chain (cards from 2..=5) instead of breaking it with '1' (145).
    struct T552Vision;
    impl BattleVision for T552Vision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 386][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 1_510_465 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [65, 36, 97][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, false] }
        fn get_card_color(&self) -> [i32; 5] { [1, 0, 0, 0, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 1, 1, 2, 2] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 0, 5, 3, 4] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&T552Vision, 1);
    let keys: String = turn.select_cards(&T552Vision).chars().take(3).collect();
    assert!(
        !keys.contains('1'),
        "T552 high-HP boss should pick Arts Chain instead of breaking it with Quick card '1', got {keys}"
    );
}

#[test]
fn u_olga_marie_444_casts_skills_in_live_party_418_284_444() {
    // Reproduces live log [T957]: servants=[418, 284, 444 (Asc 3 Form 1)], W1/2 hp=[27137, 29136, 27137],
    // np=[50, 100, 50]. Because `servants_data::TABLE` stopped at #434, `servant_spec(444)`
    // previously returned `DEFAULT_SERVANT (id=0)` and skipped all of slot 3's skills.
    struct Live444Asc3Vision(CustomVision);
    impl BattleVision for Live444Asc3Vision {
        fn get_stage(&self) -> i32 { self.0.get_stage() }
        fn get_stage_total(&self) -> i32 { self.0.get_stage_total() }
        fn get_field_servant(&self, pos: usize) -> i32 { self.0.get_field_servant(pos) }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            if pos == 2 {
                ServantRuntimeStats {
                    skill_form: 1, // Asc 3 (Form 1): S2 = +30% party NP + +20% self NP
                    ..Default::default()
                }
            } else {
                ServantRuntimeStats::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 { self.0.get_enemy_hp(pos) }
        fn get_enemy_np(&self, pos: usize) -> (i32, i32) { self.0.get_enemy_np(pos) }
        fn get_field_servant_np(&self, pos: usize) -> i32 { self.0.get_field_servant_np(pos) }
        fn is_skill_ready(&self, servant: usize, skill: usize) -> bool { self.0.is_skill_ready(servant, skill) }
        fn is_hougu_ready(&self) -> [bool; 3] { self.0.is_hougu_ready() }
        fn get_card_color(&self) -> [i32; 5] { self.0.get_card_color() }
        fn get_card_groups(&self) -> [usize; 5] { self.0.get_card_groups() }
    }
    let vision = Live444Asc3Vision(CustomVision {
        stage: 1,
        stage_total: 2,
        servants: [418, 284, 444],
        enemy_hp: [27_137, 29_136, 27_137, 0, 0, 0],
        enemy_np: [(0, 3); 6],
        servant_np: [50, 100, 50],
        colors: [2, 0, 2, 0, 1],
        groups: [0, 1, 2, 2, 0],
        skills_ready: true,
    });
    let mut turn = Turn::new();
    turn.begin_turn(&vision, 1);
    assert_eq!(turn.servants[2].id, 444);
    let actions = turn.skill_actions(&vision);
    assert!(
        actions.iter().any(|a| a.servant == 2 && a.skill == 0),
        "U-Olga Marie (#444) S1 party buff should be queued: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| a.servant == 2 && a.skill == 1),
        "U-Olga Marie (#444) S2 party NP charge should be queued: {actions:?}"
    );
    assert!(
        actions.iter().any(|a| a.servant == 2 && a.skill == 2),
        "U-Olga Marie (#444) S3 party offense buff should be queued: {actions:?}"
    );
}

#[test]
fn top_card_candidates_includes_pure_damage_hand_against_high_hp_boss() {
    // Against a 500k Boss where Castoria Arts cards form an Arts Chain (preferred by static
    // `np_weight=420`), `top_card_candidates` must ALSO include the pure highest-damage
    // DPS facecard hand so Phase-2 lookahead can decide strictly by multi-turn clear turns.
    struct HighHpBossVision;
    impl BattleVision for HighHpBossVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 355][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 500_000 } else { 0 } }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [40, 40, 40][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, false] }
        // Cards 1,2,3 = Ciel Buster/Arts (100% crit), Cards 4,5 = Castoria Arts (0% crit)
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 0, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 1, 1] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 0, 0] }
    }
    let mut turn = Turn::new();
    turn.begin_turn(&HighHpBossVision, 1);
    let cands = turn.top_card_candidates(&HighHpBossVision, CardPlanHint::Default, 4);
    assert!(
        cands.iter().any(|(k, _)| {
            let top3: String = k.chars().take(3).collect();
            top3.contains('1') && top3.contains('2') && top3.contains('3')
        }),
        "candidate pool should expose Ciel crit Brave Chain (123) alongside Arts Chain: {cands:?}"
    );
}

#[test]
fn extra_up_passive_affinity_and_support_np_atk_bonus_apply_in_turn_eval() {
    // 1. ActiveBuffs::add_scaled must accumulate `extra_up` (e.g. U-Olga S3 = +100% Extra).
    let olga = servant_spec(444);
    let s3 = skill_effect_for_form(olga, 2, 0);
    assert_eq!(s3.extra_up, 100);
    let mut buffs = ActiveBuffs::default();
    buffs.add_scaled(s3, Some(10), s3.buff_turns.max(1));
    assert_eq!(buffs.extra_up, 100);

    // 2. infer_resist_mul must distinguish 1.5x WEAK (UnBeast/Berserker vs normal classes) from 2.0x.
    assert!((card_eval::infer_resist_mul(14, 1, None) - 1.5).abs() < 1e-6);
    assert!((card_eval::infer_resist_mul(14, 1, Some(1)) - 1.5).abs() < 1e-6);
    assert!((card_eval::infer_resist_mul(14, 1, Some(7)) - 2.0).abs() < 1e-6);
    assert!((card_eval::infer_resist_mul(1, 1, None) - 2.0).abs() < 1e-6);
    assert!((card_eval::infer_resist_mul(1, 2, Some(3)) - 0.5).abs() < 1e-6);

    // 3. Turn::top_card_candidates on UnBeast #444 vs Avenger (class=9, 2.0x) should give strictly
    //    higher expected damage for Brave with S3 `extra_up=100` & passive Arts+10% / flat+250.
    struct OlgaVsAvengerVision {
        enemy_class: Option<u8>,
    }
    impl BattleVision for OlgaVsAvengerVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 500_000 } else { 0 } }
        fn get_enemy_class(&self, _pos: usize) -> Option<u8> { self.enemy_class }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [0, 100, 0][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, true, false] }
        fn get_card_color(&self) -> [i32; 5] { [0, 0, 2, 1, 2] }
        fn get_card_groups(&self) -> [usize; 5] { [2, 2, 2, 1, 0] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 0, 0] }
    }
    let mut turn_neutral = Turn::new();
    let vis_neutral = OlgaVsAvengerVision { enemy_class: None };
    turn_neutral.begin_turn(&vis_neutral, 1);
    let mut turn_adv = Turn::new();
    let vis_adv = OlgaVsAvengerVision { enemy_class: Some(9) };
    turn_adv.begin_turn(&vis_adv, 1);

    // Inject S3 extra_up directly and compare Brave "123" with and without enemy_class=Avenger (2.0x).
    turn_neutral.active_buffs[2].extra_up = 100;
    turn_adv.active_buffs[2].extra_up = 100;
    let d_neutral = turn_neutral
        .top_card_candidates(&vis_neutral, CardPlanHint::Default, 4)
        .into_iter()
        .find(|(k, _)| k.starts_with("123") || k.starts_with("312") || k.starts_with("321"))
        .map(|(_, s)| s.expected_damage)
        .unwrap_or(0);
    let d_adv = turn_adv
        .top_card_candidates(&vis_adv, CardPlanHint::Default, 4)
        .into_iter()
        .find(|(k, _)| k.starts_with("123") || k.starts_with("312") || k.starts_with("321"))
        .map(|(_, s)| s.expected_damage)
        .unwrap_or(0);
    assert!(
        d_adv > (d_neutral * 18 / 10),
        "enemy_class=Avenger should boost UnBeast #444 Brave damage by ~2.0x (neutral={d_neutral}, avenger={d_adv})"
    );
}
