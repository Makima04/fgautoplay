use super::*;
use crate::policy::{BattleVision, ServantRuntimeStats, ce_passive_by_name};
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
    // Exact Atlas per-hit Overkill refund for unbuffed Ibuki (0.38% * 3 * 1.3 * 5 hits * 3 enemies) is ~24%.
    assert!(
        env.party[1].np >= 20,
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
    let mut olga = SimServant::new(444, 50); // < 100% NP
    olga.runtime.skill_form = 1; // Form 1 (Asc 3): S2 = +30% party + +20% self = +50%
    let party = [
        SimServant::new(418, 0),
        SimServant::new(284, 0),
        olga,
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
    assert_eq!(
        env.party[2].buffs.iter().map(|b| b.card_up[0]).sum::<i32>(),
        0,
        "S3 must not grant Arts up (only passive +10% Arts applies)"
    );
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
    env.apply_skill_action(SkillAction::servant(2, 0, 0)); // #444 S1 -> self CD-2 (in real FGO, reduces all skills including S1 itself: 7->5)
    assert_eq!(env.party[2].skill_cd[1], 5, "S1 self CD-2 should reduce S2 from 7 to 5");
    assert_eq!(env.party[2].skill_cd[0], 5, "S1 self CD-2 reduces its own newly-triggered CD from 7 to 5");
    assert_eq!(env.quest.waves[0][0].np_sealed_turns, 1, "S1 should seal enemy NP for 1T");

    env.apply_skill_action(SkillAction::servant(1, 0, 3)); // Koyan S1 on slot 3 (#444) -> CD-2
    assert_eq!(env.party[2].skill_cd[1], 3, "Koyan S1 CD-2 should reduce #444 S2 from 5 to 3");
    assert_eq!(env.party[2].skill_cd[0], 3, "Koyan S1 CD-2 should reduce #444 S1 from 5 to 3");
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
    // Isolate passive NP regeneration from any NP earned by being attacked.
    env.quest.waves[0][0].stunned_turns = 1;
    env.finish_turn_phase();
    // Dioscuri starts at 10 NP and gains 3 NP from the passive.
    assert_eq!(env.party[2].np, 13, "Dioscuri passive regainNp should add +3% NP on end of turn");
    assert!(dmg_dealt > 50_000, "Olga 2.0x facecard scale + 阵地建造 + 神性 should deal heavy Arts crit dmg: {dmg_dealt}");
}

#[test]
fn attribute_and_trait_damage_multipliers_scale_np_damage() {
    use crate::skill_effects::{ATTR_EARTH, ATTR_MAN, ATTR_SKY, TRAIT_DRAGON};
    // Siegfried (#6): Earth attribute, NP 1.5x super-effective vs Dragon.
    let make_env = |attr: u8, traits: u64| {
        let q = SimQuest {
            name: "attr_trait".into(),
            waves: vec![vec![
                SimEnemy::new("Boss", 1, 500_000, 4)
                    .with_attribute(attr)
                    .with_traits(traits),
            ]],
        };
        BattleSimEnv::new(
            q,
            [SimServant::new(6, 100), SimServant::new(0, 0), SimServant::new(0, 0)],
            11,
        )
    };

    let mut env_earth_plain = make_env(ATTR_EARTH, 0);
    env_earth_plain.execute_cards("6", 0);
    let dmg_plain = 500_000 - env_earth_plain.get_enemy_hp(0);

    let mut env_man = make_env(ATTR_MAN, 0); // Earth > Man (1.1x)
    env_man.execute_cards("6", 0);
    let dmg_man = 500_000 - env_man.get_enemy_hp(0);

    let mut env_sky = make_env(ATTR_SKY, 0); // Earth < Sky (0.9x)
    env_sky.execute_cards("6", 0);
    let dmg_sky = 500_000 - env_sky.get_enemy_hp(0);

    let mut env_dragon = make_env(ATTR_EARTH, TRAIT_DRAGON); // 1.5x super-effective
    env_dragon.execute_cards("6", 0);
    let dmg_dragon = 500_000 - env_dragon.get_enemy_hp(0);

    assert!(dmg_man > dmg_plain && dmg_plain > dmg_sky, "Earth>Man>Earth>Sky: {dmg_man}/{dmg_plain}/{dmg_sky}");
    assert!(dmg_dragon > dmg_plain * 14 / 10, "Dragon SE should be ~1.5x: {dmg_dragon} vs {dmg_plain}");
}

#[test]
fn backline_auto_sub_in_on_frontline_death() {
    let q = SimQuest {
        name: "sub_in".into(),
        waves: vec![vec![
            SimEnemy::new("Boss", 1, 500_000, 1).with_pierce_nuke_this_turn(true),
        ]],
    };
    let mut env = BattleSimEnv::new(
        q,
        [
            SimServant::new(24, 0).with_hp(1_000, 10_000),
            SimServant::new(284, 0).with_hp(1_000, 10_000),
            SimServant::new(418, 0).with_hp(1_000, 10_000),
        ],
        11,
    )
    .with_backline(vec![SimServant::new(47, 100).with_hp(14_000, 14_000)]);
    env.finish_turn_phase();
    assert!(!env.is_defeated(), "backline servant should sub in and prevent defeat");
    assert_eq!(env.party[0].id, 47, "Heracles (#47) should sub into slot 0");
    assert_eq!(env.party[0].np, 100, "backline NP should remain intact upon sub-in");
    assert!(env.backline.is_empty());
}

#[test]
fn order_change_swaps_and_freezes_backline_state() {
    let q = SimQuest {
        name: "order_change".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 500_000, 4)]],
    };
    let mut front_sup = SimServant::new(284, 50).with_skill_cd([5, 0, 0]);
    front_sup.buffs.push(TimedBuff {
        atk_up: 30,
        turns_left: 3,
        ..Default::default()
    });
    let back_sup = SimServant::new(314, 0);
    let mut env = BattleSimEnv::new(
        q,
        [SimServant::new(418, 50), front_sup, SimServant::new(444, 50)],
        11,
    )
    .with_backline(vec![back_sup])
    .with_mystic_code(Some((20, 10))); // Chaldea Combat Uniform (M3 = OrderChange)

    env.apply_skill_action(SkillAction::order_change(2, 1, 0));
    assert_eq!(env.party[1].id, 314, "Koyanskaya should enter frontline slot 1");
    assert_eq!(env.backline[0].id, 284, "Castoria should move to backline slot 0");
    assert!(env.master_skill_cd[2] > 0, "OrderChange M3 should enter cooldown");

    env.finish_turn_phase();
    // Backline servant buffs & CDs must remain frozen!
    assert_eq!(env.backline[0].skill_cd[0], 5, "backline CD must stay frozen");
    assert_eq!(env.backline[0].buffs[0].turns_left, 3, "backline buff turns must stay frozen");
}

#[test]
fn break_bar_triggers_fire_on_bar_break() {
    let boss = SimEnemy::new("HighDiffBoss", 1, 50_000, 4)
        .with_bar_hps(vec![120_000])
        .with_break_triggers(vec![vec![
            BreakTrigger::ChargeNpMax,
            BreakTrigger::DefUp { pct: 50, turns: 2 },
            BreakTrigger::PartyNpDrain { amount: 20 },
        ]]);
    let mut env = BattleSimEnv::new(
        SimQuest { name: "break_triggers".into(), waves: vec![vec![boss]] },
        [SimServant::new(418, 100), SimServant::new(284, 50), SimServant::new(444, 40)],
        11,
    );
    env.deal_damage_to_enemy(0, 50_000);
    env.finish_turn_phase();
    let en = &env.quest.waves[0][0];
    assert_eq!(en.break_bars, 0);
    assert_eq!(en.max_hp, 120_000);
    assert_eq!(en.hp, 120_000);
    assert_eq!(en.def_up_pct, 50, "DefUp should still be active (2 -> 1 turn left after enemy phase)");
    assert!(env.party[1].np <= 35, "PartyNpDrain -20% should have drained Castoria NP: {}", env.party[1].np);
}

#[test]
fn min_roll_mode_scales_damage_to_90_percent() {
    let make_env = |mode: DamageRollMode| {
        let q = SimQuest {
            name: "roll".into(),
            waves: vec![vec![SimEnemy::new("Boss", 1, 500_000, 4)]],
        };
        BattleSimEnv::new(
            q,
            [SimServant::new(2, 100), SimServant::new(0, 0), SimServant::new(0, 0)],
            11,
        )
        .with_roll_mode(mode)
    };
    let mut e_exp = make_env(DamageRollMode::Expected);
    e_exp.execute_cards("6", 0);
    let dmg_exp = 500_000 - e_exp.get_enemy_hp(0);

    let mut e_min = make_env(DamageRollMode::MinRoll);
    e_min.execute_cards("6", 0);
    let dmg_min = 500_000 - e_min.get_enemy_hp(0);

    let ratio = (dmg_min as f64) / (dmg_exp as f64);
    assert!((ratio - 0.9).abs() < 0.02, "MinRoll should be ~0.90x Expected, got {ratio:.3}");
}

#[test]
fn data_driven_np_effects_model_merlin_regen_tezcatlipoca_party_charge_and_ciel_pierce_def() {
    // 1. Merlin (#150) NP + Castoria (#284) NP + Tezcatlipoca (#371) Arts card:
    //    - Arts chain grants +20% once per distinct servant
    //    - Merlin NP grants 5T party +5% NP/turn, +1000 HP/turn, and +5 stars/turn
    //    - Castoria NP at OC2 grants +30% ATK (3T) and 2-hit Solemn Defense
    let mut env = BattleSimEnv::new(
        SimQuest {
            name: "lb1_ivan".into(),
            waves: vec![vec![SimEnemy::new("Ivan", 4, 245_005, 5).with_break_bars(2)]],
        },
        [
            SimServant::new(150, 100),
            SimServant::new(284, 100),
            SimServant::new(371, 70),
        ],
        11,
    );
    env.party[0].hp = 10_000;
    env.hand_colors = [0, 0, 2, 2, 1];
    env.hand_groups = [2, 1, 0, 0, 2];
    env.execute_cards("671", 0);
    assert_eq!(env.party[1].solemn_def_hits, 2, "Castoria OC2 must grant 2-hit Solemn Defense");
    assert!(env.stars >= 5, "Merlin NP must generate >=5 stars/turn, got {}", env.stars);
    env.finish_turn_phase();
    assert!(
        env.party[0].np >= 25,
        "Merlin must receive Arts chain +20% + passive +5% + NP regen +5% (got {})",
        env.party[0].np
    );
    assert!(
        env.party[0].hp >= 11_000,
        "Merlin NP must heal +1000 HP/turn (got {})",
        env.party[0].hp
    );
    assert!(
        env.party[2].np >= 100,
        "Tezcatlipoca must exceed 100% NP after Arts chain + Arts card + Merlin regen (got {})",
        env.party[2].np
    );

    // 2. Tezcatlipoca (#371) NP grants +20% pre-damage NP dmg up & +10% post-NP party NP charge.
    let mut env2 = BattleSimEnv::new(
        SimQuest {
            name: "tez_np".into(),
            waves: vec![vec![SimEnemy::new("Rider", 4, 300_000, 5)]],
        },
        [
            SimServant::new(150, 10),
            SimServant::new(284, 20),
            SimServant::new(371, 100),
        ],
        11,
    );
    env2.execute_cards("8", 0);
    assert_eq!(env2.party[0].np, 20, "Tezcatlipoca NP must grant +10% NP to Merlin");
    assert_eq!(env2.party[1].np, 30, "Tezcatlipoca NP must grant +10% NP to Castoria");
    assert!(env2.party[2].total_np_dmg_up() >= 20, "Tezcatlipoca NP must apply +20% 3T NP dmg up");

    // 3. C.I.E.L (#418) NP ignores enemy 80% DEF up (`pierce_def`) and refunds +20% self NP.
    let mut boss_def = SimEnemy::new("Armored", 0, 500_000, 5);
    boss_def.def_up_pct = 80;
    boss_def.def_up_turns = 3;
    let mut env3 = BattleSimEnv::new(
        SimQuest { name: "pierce_def".into(), waves: vec![vec![boss_def]] },
        [SimServant::new(418, 100), SimServant::new(0, 0), SimServant::new(0, 0)],
        11,
    );
    env3.execute_cards("6", 0);
    let dmg_pierce = 500_000 - env3.get_enemy_hp(0);

    let mut env3_plain = BattleSimEnv::new(
        SimQuest {
            name: "no_def".into(),
            waves: vec![vec![SimEnemy::new("Plain", 0, 500_000, 5)]],
        },
        [SimServant::new(418, 100), SimServant::new(0, 0), SimServant::new(0, 0)],
        11,
    );
    env3_plain.execute_cards("6", 0);
    let dmg_plain = 500_000 - env3_plain.get_enemy_hp(0);

    assert_eq!(dmg_pierce, dmg_plain, "C.I.E.L NP must completely ignore 80% DEF up");
    assert_eq!(env3.party[0].np, 20, "C.I.E.L NP must refund +20% self NP");
}

#[test]
fn atlas_ce_db_resolves_all_core_ces_and_enemy_invul_is_bypassed_only_by_pierce_invul() {
    use crate::policy::{BattlePolicy, ce_passive_by_name};
    use crate::turn::HeuristicPolicy;

    // 1. Full Atlas CN CE lookup (exact names & aliases, base vs MLB).
    let bg = ce_passive_by_name("黑之圣杯", true).expect("MLB Black Grail");
    assert_eq!(bg.np_dmg_up, 80);
    let kscope = ce_passive_by_name("万华镜", true).expect("MLB Kaleidoscope");
    assert_eq!(kscope.start_np, 100);
    let frag = ce_passive_by_name("2030年的碎片", true).expect("MLB 2030");
    assert_eq!(frag.star_per_turn, 10);
    let crystal = ce_passive_by_name("甜蜜水晶", true).expect("MLB Sweet Crystal");
    assert!(crystal.pierce_invul);
    assert_eq!(crystal.start_np, 50);
    let dinner = ce_passive_by_name("醉贞", true).expect("MLB Holy Night Supper");
    assert_eq!((dinner.np_dmg_up, dinner.crit_up, dinner.start_np), (15, 15, 50));
    let flier = ce_passive_by_name("海洋飞行员", true).expect("MLB Ocean Flier");
    assert_eq!((flier.np_dmg_up, flier.card_up[0], flier.start_np), (15, 8, 50));

    // 2. Enemy Invincible blocks C.I.E.L (#418) NP & facecards (0 dmg), while Tezcatlipoca (#371)
    //    NP (`pierce_invul = true`) or a servant equipping `甜蜜水晶` (`ce_effect.pierce_invul`) deals full damage!
    let boss_invul = SimEnemy::new("Ivan", 4, 200_000, 5).with_invul(1);
    let mut env_blocked = BattleSimEnv::new(
        SimQuest { name: "invul_block".into(), waves: vec![vec![boss_invul.clone()]] },
        [
            SimServant::new(150, 0),
            SimServant::new(418, 100), // C.I.E.L: no pierce_invul
            SimServant::new(371, 100), // Tezcatlipoca: pierce_invul NP!
        ],
        11,
    );
    env_blocked.hand_groups = [1, 1, 1, 1, 1];
    env_blocked.hand_colors = [2, 2, 0, 0, 1];
    env_blocked.execute_cards("127", 0); // C.I.E.L B -> B -> NP2 into Invincible
    assert_eq!(
        env_blocked.get_enemy_hp(0),
        200_000,
        "Attacks without pierce_invul must deal 0 dmg against an Invincible enemy"
    );

    let mut env_pierce = BattleSimEnv::new(
        SimQuest { name: "invul_pierce".into(), waves: vec![vec![boss_invul.clone()]] },
        [
            SimServant::new(150, 0),
            SimServant::new(418, 100),
            SimServant::new(371, 100),
        ],
        11,
    );
    env_pierce.hand_groups = [1, 1, 1, 1, 1];
    env_pierce.hand_colors = [2, 2, 0, 0, 1];
    let mut pol = HeuristicPolicy::new();
    pol.begin_turn(&env_pierce, 1);
    let chosen = pol.select_cards(&env_pierce);
    assert!(
        chosen.contains('8') && !chosen.contains('7'),
        "Against an Invincible boss, policy must fire Tezcatlipoca pierce-invul NP ('8') and NOT waste C.I.E.L NP ('7'), got {chosen}"
    );
    env_pierce.execute_cards(&chosen, 0);
    assert!(
        env_pierce.get_enemy_hp(0) < 180_000,
        "Tezcatlipoca pierce-invul NP must deal substantial damage through Invincible, remaining HP={}",
        env_pierce.get_enemy_hp(0)
    );

    // 3. Equipping `甜蜜水晶` CE grants `pierce_invul` to C.I.E.L's facecards & NP as well.
    let mut env_ce = BattleSimEnv::new(
        SimQuest { name: "ce_pierce".into(), waves: vec![vec![boss_invul]] },
        [
            SimServant::new(418, 100).with_runtime(ServantRuntimeStats {
                ce_effect: crystal,
                ..Default::default()
            }),
            SimServant::new(0, 0),
            SimServant::new(0, 0),
        ],
        11,
    );
    env_ce.execute_cards("6", 0);
    assert!(
        env_ce.get_enemy_hp(0) < 170_000,
        "Pierce-invul CE must allow C.I.E.L NP to damage an Invincible boss, HP={}",
        env_ce.get_enemy_hp(0)
    );

    // 4. Enemy Guts revives once on final-bar lethal hit.
    let boss_guts = SimEnemy::new("GutsBoss", 4, 20_000, 5).with_guts(5_000);
    let mut env_guts = BattleSimEnv::new(
        SimQuest { name: "guts".into(), waves: vec![vec![boss_guts]] },
        [SimServant::new(371, 100), SimServant::new(0, 0), SimServant::new(0, 0)],
        11,
    );
    env_guts.execute_cards("6", 0);
    assert_eq!(env_guts.get_enemy_hp(0), 5_000, "Enemy Guts must revive to 5,000 HP once");
}

#[test]
fn oberon_np_dmg_boost_doubles_np_dmg_but_not_powermod() {
    // Black Grail MLB (+80% NP dmg) + Oberon S1 (+30% NP dmg) + Oberon S3 (+100% NP dmg boost, +50% Buster):
    // NP dmg bracket becomes (80 + 30) * 2 = +220%, whereas trait powermod (+50% vs Humanoid) is NOT doubled!
    let bg_mlb = ce_passive_by_name("黑之圣杯", true).expect("Black Grail MLB");
    let enemy_base = SimEnemy::new("Dummy", 1, 2_000_000, 5).with_traits(crate::skill_effects::TRAIT_HUMANOID);

    let make_env = |with_oberon_s3: bool, extra_powermod: i32| {
        let mut dps = SimServant::new(2, 100).with_runtime(ServantRuntimeStats {
            real_atk: Some(15_000),
            np_level: Some(1),
            skill_levels: Some([10, 10, 10]),
            ce_effect: bg_mlb,
            ..Default::default()
        });
        if extra_powermod > 0 {
            dps.buffs.push(TimedBuff {
                powermods: [
                    crate::skill_effects::PowerMod {
                        trait_mask: crate::skill_effects::TRAIT_HUMANOID,
                        pct: extra_powermod,
                    },
                    crate::skill_effects::PowerMod::ZERO,
                ],
                turns_left: 3,
                ..Default::default()
            });
        }
        let mut env = BattleSimEnv::new(
            SimQuest { name: "oberon_boost".into(), waves: vec![vec![enemy_base.clone()]] },
            [dps, SimServant::new(316, 0), SimServant::new(0, 0)],
            11,
        );
        env.apply_skill_action(SkillAction::servant(1, 0, 0)); // Oberon S1: +30% party NP dmg (total 110%)
        if with_oberon_s3 {
            env.apply_skill_action(SkillAction::servant(1, 2, 1)); // Oberon S3 on slot 1: +50% Buster & 100% NP dmg boost
        }
        env.execute_cards("6", 0);
        2_000_000 - env.get_enemy_hp(0)
    };

    let dmg_base = make_env(false, 0);
    let dmg_boosted = make_env(true, 0);
    let dmg_boosted_pm = make_env(true, 100);

    // Without S3: power_mul = 1 + 1.10 = 2.10, card_mul = 1.00.
    // With S3:    power_mul = 1 + 2.20 = 3.20, card_mul = 1.50 -> exact ratio = (3.20 * 1.50) / 2.10 = 2.2857x.
    let ratio_s3 = dmg_boosted as f64 / dmg_base as f64;
    assert!(
        (ratio_s3 - (3.20 * 1.50 / 2.10)).abs() < 0.03,
        "Oberon S3 should double 110% NP dmg to 220% (+50% Buster), expected ratio ~2.286, got {ratio_s3:.4} ({dmg_boosted}/{dmg_base})"
    );
    // Adding +100% powermod on top of Oberon S3 must raise power_mul from 3.20 -> 4.20 (NOT 5.20!).
    let ratio_pm = dmg_boosted_pm as f64 / dmg_boosted as f64;
    let expected_not_doubled = 4.20 / 3.20;
    assert!(
        (ratio_pm - expected_not_doubled).abs() < 0.02,
        "Oberon S3 must NOT double trait powermod: expected {expected_not_doubled:.4}, got {ratio_pm:.4}"
    );
}

#[test]
fn arts_np_per_hit_overkill_and_enemy_class_td_mod() {
    // Summer Ibuki (#355, Arts AoE, 5 hits) with Double Castoria S3+S2:
    // 1. Caster enemies (1.2x enemy TD mod) refund strictly more than Berserker enemies (0.8x).
    // 2. Low-HP enemies (early Overkill hits = 1.5x) refund strictly more than high-HP enemies (0 Overkill hits).
    let run_refund = |enemy_class: u8, enemy_hp: i32| {
        let q = SimQuest {
            name: "arts_ok".into(),
            waves: vec![vec![
                SimEnemy::new("E1", enemy_class, enemy_hp, 4),
                SimEnemy::new("E2", enemy_class, enemy_hp, 4),
                SimEnemy::new("E3", enemy_class, enemy_hp, 4),
            ]],
        };
        let mut env = BattleSimEnv::new(
            q,
            [SimServant::new(355, 100), SimServant::new(284, 0), SimServant::new(284, 0)],
            11,
        );
        env.apply_skill_action(SkillAction::servant(0, 0, 0)); // Ibuki S1 (+20% ATK, +30% Summer NP gain)
        env.apply_skill_action(SkillAction::servant(0, 1, 1)); // Ibuki S2 (+30% Arts on self)
        env.apply_skill_action(SkillAction::servant(1, 2, 1)); // Castoria1 S3 (+50% Arts)
        env.apply_skill_action(SkillAction::servant(1, 1, 1)); // Castoria1 S2 (+30% NP gain)
        env.apply_skill_action(SkillAction::servant(2, 2, 1)); // Castoria2 S3 (+50% Arts)
        env.apply_skill_action(SkillAction::servant(2, 1, 1)); // Castoria2 S2 (+30% NP gain)
        env.execute_cards("6", 0);
        env.party[0].np
    };

    let ref_caster_low = run_refund(crate::skill_effects::CLASS_CASTER, 10_000);
    let ref_caster_high = run_refund(crate::skill_effects::CLASS_CASTER, 1_000_000);
    let ref_zerk_high = run_refund(crate::skill_effects::CLASS_BERSERKER, 1_000_000);

    assert!(
        ref_caster_low > ref_caster_high + 20,
        "Overkill on low-HP enemies must substantially raise per-hit refund: low={ref_caster_low} vs high={ref_caster_high}"
    );
    assert!(
        ref_caster_high > ref_zerk_high + 15,
        "Caster 1.2x enemy TD mod must beat Berserker 0.8x: caster={ref_caster_high} vs zerk={ref_zerk_high}"
    );
    assert!(
        ref_caster_low >= 95,
        "Double Castoria Summer Ibuki vs 3 low-HP Casters must loop (~100% refund), got {ref_caster_low}"
    );
}

#[test]
fn append5_reduces_each_skill_cd_once_by_level() {
    // Artoria (#2) has Lv.10 cooldowns [5, 5, 5].
    // Append 5 Lv.1 (1 charge) reduces ONLY the first skill cast by 1 (5 -> 4); subsequent skills stay at 5.
    // Append 5 Lv.10 (3 charges) reduces all 3 skills once each (5 -> 4), and does NOT trigger a 2nd time on the same slot.
    let q = SimQuest {
        name: "append5".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 1_000_000, 5)]],
    };
    let mut env1 = BattleSimEnv::new(
        q.clone(),
        [SimServant::new(2, 0).with_append5(1), SimServant::new(0, 0), SimServant::new(0, 0)],
        11,
    );
    env1.apply_skill_action(SkillAction::servant(0, 0, 0));
    env1.apply_skill_action(SkillAction::servant(0, 1, 0));
    assert_eq!(env1.party[0].skill_cd[0], 4, "Append 5 Lv.1 must reduce first skill CD 5 -> 4");
    assert_eq!(env1.party[0].skill_cd[1], 5, "Append 5 Lv.1 has only 1 charge; second skill must stay at 5");

    let mut env10 = BattleSimEnv::new(
        q,
        [SimServant::new(2, 0).with_append5(10), SimServant::new(0, 0), SimServant::new(0, 0)],
        11,
    );
    env10.apply_skill_action(SkillAction::servant(0, 0, 0));
    env10.apply_skill_action(SkillAction::servant(0, 1, 0));
    env10.apply_skill_action(SkillAction::servant(0, 2, 0));
    assert_eq!(env10.party[0].skill_cd, [4, 4, 4], "Append 5 Lv.10 must reduce all 3 distinct slots once");
    // Simulate S1 coming off CD and being recast: must NOT receive Append 5 a second time.
    env10.party[0].skill_cd[0] = 0;
    env10.party[0].append5_charges = 1; // even if charges remain, slot 0 already used Append 5
    env10.apply_skill_action(SkillAction::servant(0, 0, 0));
    assert_eq!(env10.party[0].skill_cd[0], 5, "Append 5 must trigger at most once per skill slot");
}

#[test]
fn sacrifice_np_and_skill_auto_sub_in_backline() {
    // 1. Arash (#16) STELLA self-sacrifice + Battle of Camlann MLB (+15% party NP on death) auto-subs backline[0].
    let camlann = ce_passive_by_name("卡姆兰之战", true).expect("Battle of Camlann MLB");
    assert_eq!(camlann.on_death_party_np, 15);
    let q = SimQuest {
        name: "sacrifice".into(),
        waves: vec![
            vec![SimEnemy::new("W1", 1, 10_000, 4)],
            vec![SimEnemy::new("W2", 1, 50_000, 4)],
        ],
    };
    let arash = SimServant::new(16, 100).with_runtime(ServantRuntimeStats {
        ce_effect: camlann,
        ..Default::default()
    });
    let mut env = BattleSimEnv::new(
        q.clone(),
        [arash, SimServant::new(284, 0), SimServant::new(355, 0)],
        11,
    )
    .with_backline(vec![SimServant::new(316, 50)]);
    env.execute_cards("6", 0);
    assert_eq!(env.party[0].hp, 0, "Arash NP must self-sacrifice caster");
    assert_eq!(env.party[1].np, 15, "Battle of Camlann MLB must charge surviving allies +15% NP on death");
    assert_eq!(env.party[2].np, 15);
    env.finish_turn_phase();
    assert_eq!(env.party[0].id, 316, "Backline Oberon (#316) must auto-sub into vacated slot 0");
    assert_eq!(env.party[0].np, 50, "Subbed-in backline servant keeps frozen NP");

    // 2. Simultaneous Habetrot (#315, slot 1) end-of-turn sacrifice + Miss Crane (#307, slot 2) NP retreat
    //    must sub in backline in exact FGO left-to-right slot order: slot 1 gets back[0], slot 2 gets back[1].
    let mut env2 = BattleSimEnv::new(
        q,
        [SimServant::new(2, 0), SimServant::new(315, 0), SimServant::new(307, 100)],
        11,
    )
    .with_backline(vec![SimServant::new(314, 0), SimServant::new(316, 0)]);
    env2.apply_skill_action(SkillAction::servant(1, 2, 1)); // Habetrot S3 -> end_turn_sacrifice
    env2.execute_cards("8", 0); // Miss Crane NP -> moveToLastSubmember (vacates slot 2)
    env2.finish_turn_phase();
    assert_eq!(env2.party[1].id, 314, "Slot 1 (Habetrot) must receive backline[0] (Koyan #314)");
    assert_eq!(env2.party[2].id, 316, "Slot 2 (Miss Crane) must receive backline[1] (Oberon #316)");
    assert!(env2.backline.iter().any(|b| b.id == 307), "Miss Crane must retreat to end of backline");
}

#[test]
fn delayed_skill_and_transform_servant_mechanics() {
    // 1. Cu Caster (#38) S3 delayed +80% NP triggers at end of turn even at skill level 1.
    let q = SimQuest {
        name: "delay_transform".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 500_000, 5)]],
    };
    let cu_lv1 = SimServant::new(38, 0).with_runtime(ServantRuntimeStats {
        skill_levels: Some([1, 1, 1]),
        ..Default::default()
    });
    let melusine = SimServant::new(312, 0); // Form 0: ST Arts NP
    let mut env = BattleSimEnv::new(q, [cu_lv1, melusine, SimServant::new(0, 0)], 11);

    assert_eq!(env.party[1].np_type(), 0, "Melusine Form 0 must start as ST (0)");
    assert_eq!(env.party[1].np_color(), 0, "Melusine Form 0 must start as Arts (0)");

    env.apply_skill_action(SkillAction::servant(0, 2, 0)); // Cu Caster S3 -> delayed +80% NP
    assert_eq!(env.party[0].np, 0, "Delayed NP must not apply immediately on the cast turn");

    env.apply_skill_action(SkillAction::servant(1, 2, 0)); // Melusine S3 -> +100% NP & transform to Form 1
    assert_eq!(env.party[1].runtime.skill_form, 1, "Melusine S3 must transform skill_form 0 -> 1");
    assert_eq!(env.party[1].np_type(), 1, "Melusine Form 1 must become AoE (1)");
    assert_eq!(env.party[1].np_color(), 2, "Melusine Form 1 must become Buster (2)");
    assert_eq!(env.party[1].np, 100, "Melusine S3 must charge +100% NP");

    env.finish_turn_phase();
    assert!(
        env.party[0].np >= 80,
        "Cu Caster S3 flat delayed +80% NP must fire at end of turn even at Lv.1, got {}",
        env.party[0].np
    );
}

#[test]
fn np_gauge_cap_respects_np_level_physics() {
    let mut np1 = SimServant::new(150, 50).with_runtime(ServantRuntimeStats {
        np_level: Some(1),
        ..Default::default()
    });
    np1.add_np(100);
    assert_eq!(np1.np, 100, "NP1 servant must cap at 100%");

    let mut np2 = SimServant::new(150, 50).with_runtime(ServantRuntimeStats {
        np_level: Some(2),
        ..Default::default()
    });
    np2.add_np(250);
    assert_eq!(np2.np, 200, "NP2..=4 servant must cap at 200%");

    let mut np5 = SimServant::new(444, 20).with_runtime(ServantRuntimeStats {
        np_level: Some(5),
        ..Default::default()
    });
    np5.add_np(300);
    assert_eq!(np5.np, 300, "NP5 servant must cap at 300%");

    let mut unknown_np = SimServant::new(444, 20);
    unknown_np.add_np(300);
    assert_eq!(unknown_np.np, 300, "Unknown np_level defaults to 300%");
}

#[test]
fn mixed_duration_skills_expire_short_effects_while_retaining_long_buffs() {
    use crate::skill_effects::TRAIT_CLASS_SEVEN;

    let quest = SimQuest {
        name: "混合持续时间技能独立过期校验".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 2_000_000, 5)]],
    };
    let merlin = SimServant::new(150, 0).with_hp(30_000, 30_000);
    let castoria = SimServant::new(284, 0).with_hp(30_000, 30_000);
    let mut olga = SimServant::new(444, 100).with_hp(30_000, 30_000);
    olga.runtime.skill_form = 0;

    let mut env = BattleSimEnv::new(quest, [merlin, castoria, olga], 11);
    // Merlin S3 on #444: +50% Buster (3T) + +100% Crit (1T).
    env.apply_skill_action(SkillAction::servant(0, 2, 3));
    // U-Olga Form 0 S3: +30% party Buster + +20% self Buster (3T) + +30% Crit (3T) + +50% Seven Knights powermod (1T).
    env.apply_skill_action(SkillAction::servant(2, 2, 0));

    assert!(
        env.party[2].total_card_up(2) >= 100,
        "Turn 1 should combine Merlin +50% & Olga +50% Buster, got {}",
        env.party[2].total_card_up(2)
    );
    assert!(
        env.party[2].total_crit_up() >= 130,
        "Turn 1 should combine Merlin +100% & Olga +30% Crit, got {}",
        env.party[2].total_crit_up()
    );
    assert_eq!(
        env.party[2].total_powermod(TRAIT_CLASS_SEVEN),
        50,
        "Turn 1 should grant Olga +50% Seven Knights powermod"
    );

    env.finish_turn_phase();

    // After 1 turn: 1T crit (+100%) and 1T powermod (+50%) must expire; 3T Buster (+100%) & 3T crit (+30%) must remain.
    assert!(
        env.party[2].total_card_up(2) >= 100,
        "3T Buster buffs must persist on Turn 2, got {}",
        env.party[2].total_card_up(2)
    );
    assert_eq!(
        env.party[2].total_crit_up(),
        30,
        "Merlin 1T +100% Crit must expire while Olga 3T +30% Crit persists, got {}",
        env.party[2].total_crit_up()
    );
    assert_eq!(
        env.party[2].total_powermod(TRAIT_CLASS_SEVEN),
        0,
        "Olga 1T +50% Seven Knights powermod must expire after 1 turn"
    );
}

#[test]
fn olga_444_np_individual_sum_scales_with_oc_vs_man_and_star_only() {
    use crate::skill_effects::{ATTR_EARTH, TRAIT_ATTR_MAN, TRAIT_ATTR_STAR};

    let run_np = |traits: u64, np: i32, extra_oc: u8| {
        let quest = SimQuest {
            name: "所长人星特攻OC曲线校验".into(),
            waves: vec![vec![
                SimEnemy::new("Target", 1, 2_000_000, 5)
                    .with_attribute(ATTR_EARTH)
                    .with_traits(traits),
            ]],
        };
        let mut olga = SimServant::new(444, np).with_runtime(ServantRuntimeStats {
            real_atk: Some(16_000),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            skill_form: 0,
            ..Default::default()
        });
        if extra_oc > 0 {
            olga.buffs.push(TimedBuff {
                oc_up: extra_oc,
                turns_left: 3,
                ..Default::default()
            });
        }
        let mut env = BattleSimEnv::new(
            quest,
            [SimServant::new(0, 0), SimServant::new(0, 0), olga],
            11,
        );
        env.execute_cards("8", 0);
        2_000_000 - env.get_enemy_hp(0)
    };

    let dmg_plain_oc1 = run_np(0, 100, 0);
    let dmg_man_oc1 = run_np(TRAIT_ATTR_MAN, 100, 0);
    let dmg_star_oc1 = run_np(TRAIT_ATTR_STAR, 100, 0);
    let dmg_man_oc5 = run_np(TRAIT_ATTR_MAN, 300, 2);

    let r_man_oc1 = dmg_man_oc1 as f64 / dmg_plain_oc1 as f64;
    let r_star_oc1 = dmg_star_oc1 as f64 / dmg_plain_oc1 as f64;
    let r_man_oc5 = dmg_man_oc5 as f64 / dmg_plain_oc1 as f64;

    assert!(
        (r_man_oc1 - 1.50).abs() < 0.03,
        "U-Olga NP OC1 vs Man should be ~1.50x plain Earth, got {r_man_oc1:.3} ({dmg_man_oc1}/{dmg_plain_oc1})"
    );
    assert!(
        (r_star_oc1 - 1.50).abs() < 0.03,
        "U-Olga NP OC1 vs Star should be ~1.50x plain Earth, got {r_star_oc1:.3} ({dmg_star_oc1}/{dmg_plain_oc1})"
    );
    assert!(
        (r_man_oc5 - 2.00).abs() < 0.04,
        "U-Olga NP OC5 vs Man should be ~2.00x plain Earth, got {r_man_oc5:.3} ({dmg_man_oc5}/{dmg_plain_oc1})"
    );
}

#[test]
fn post_damage_np_buff_does_not_inflate_np_hit_but_applies_to_followup_cards() {
    let make_env = |pre_atk_up: i32| {
        let quest = SimQuest {
            name: "宝具伤害后置Buff顺序校验".into(),
            waves: vec![vec![SimEnemy::new("Target", 1, 2_000_000, 5)]],
        };
        let mut olga = SimServant::new(444, 100).with_runtime(ServantRuntimeStats {
            real_atk: Some(16_000),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ..Default::default()
        });
        if pre_atk_up > 0 {
            olga.buffs.push(TimedBuff {
                atk_up: pre_atk_up,
                turns_left: 3,
                ..Default::default()
            });
        }
        BattleSimEnv::new(
            quest,
            [SimServant::new(150, 0), SimServant::new(284, 0), olga],
            11,
        )
    };

    let mut env_plain = make_env(0);
    env_plain.execute_cards("8", 0);
    let dmg_plain = 2_000_000 - env_plain.get_enemy_hp(0);

    let mut env_atk100 = make_env(100);
    env_atk100.execute_cards("8", 0);
    let dmg_atk100 = 2_000_000 - env_atk100.get_enemy_hp(0);

    // Because U-Olga NP's +10% party ATK up is post-damage (`atk_up_pre == false`),
    // dmg_atk100 / dmg_plain must be 2.00 / 1.00 = 2.00x (NOT 2.10 / 1.10 = 1.909x).
    let ratio = dmg_atk100 as f64 / dmg_plain as f64;
    assert!(
        (ratio - 2.00).abs() < 0.025,
        "Post-damage NP ATK buff must not inflate its own NP hit (expected ~2.00x, got {ratio:.4})"
    );
    assert_eq!(
        env_plain.party[0].total_atk_up(),
        10,
        "Post-damage NP +10% party ATK up must apply to allies after NP resolves"
    );
    assert_eq!(
        env_plain.party[2].total_atk_up(),
        10,
        "Post-damage NP +10% party ATK up must apply to caster for follow-up cards"
    );
}

#[test]
fn generic_enemy_t1_buff_clear_np_pre_buff_clear_and_break_pierce_nuke_this_turn() {
    // 1) T1 pre-attack buff clear strips N buffs when enemy is not stunned,
    //    and NP pre-damage buff clear strips Invuln before AoE NP damage.
    let boss = SimEnemy::new("Boss", crate::CLASS_CASTER, 500_000, 5)
        .with_np_is_aoe(true)
        .with_np_pre_buff_clear(true)
        .with_t1_pre_attack_buff_clear(2);
    let mut boss_ready = boss.clone();
    boss_ready.np = boss_ready.np_max;

    let mut s0 = SimServant::new(384, 0);
    s0.invul_turns = 2;
    s0.buffs.push(TimedBuff { atk_up: 30, turns_left: 3, ..Default::default() });
    s0.buffs.push(TimedBuff { card_up: [0, 0, 50], turns_left: 3, ..Default::default() });
    s0.buffs.push(TimedBuff { np_dmg_up: 30, turns_left: 3, ..Default::default() });
    let mut s1 = SimServant::new(284, 0);
    s1.invul_turns = 2;
    let mut s2 = SimServant::new(330, 0);
    s2.invul_turns = 2;

    // Unsealed: AoE pre-buff-clear NP strips Invuln and damages all 3 frontline allies.
    let mut env_unsealed = BattleSimEnv::new(
        SimQuest { name: "PreClearAoE".into(), waves: vec![vec![boss_ready.clone()]] },
        [s0.clone(), s1.clone(), s2.clone()],
        7,
    );
    let hp_before: [i32; 3] = [env_unsealed.party[0].hp, env_unsealed.party[1].hp, env_unsealed.party[2].hp];
    env_unsealed.finish_turn_phase();
    for i in 0..3 {
        assert_eq!(env_unsealed.party[i].invul_turns, 0, "NP pre-buff-clear must strip Invuln on slot {i}");
        assert!(env_unsealed.party[i].hp < hp_before[i], "AoE NP must damage slot {i} after stripping Invuln");
    }

    // NP-sealed: blocks the AoE pre-buff-clear NP, while T1 pre-attack buff clear still removes 2 buffs.
    let mut boss_sealed = boss_ready.clone();
    boss_sealed.np_sealed_turns = 1;
    let mut env_sealed = BattleSimEnv::new(
        SimQuest { name: "SealedT1".into(), waves: vec![vec![boss_sealed]] },
        [s0.clone(), s1.clone(), s2.clone()],
        7,
    );
    env_sealed.finish_turn_phase();
    assert_eq!(
        env_sealed.party[0].buffs.len(),
        1,
        "T1 pre-attack buff clear (count=2) must remove 2 of 3 buffs even when NP is sealed"
    );
    assert!(
        env_sealed.party[0].invul_turns > 0 && env_sealed.party[1].invul_turns == 0,
        "NP Seal blocks the NP, but the separate two-buff dispel still removes unprotected Invuln"
    );

    // 2) BreakTrigger::PierceNukeThisTurn fires immediately on the turn the bar breaks,
    //    unless blocked by NP Seal, and BreakTrigger::PartyBuffClearCount removes N buffs.
    let mut break_boss = SimEnemy::new("BreakBoss", crate::CLASS_CASTER, 100, 5)
        .with_bar_hps(vec![300_000])
        .with_np_is_aoe(true)
        .with_np_pre_buff_clear(true)
        .with_break_triggers(vec![vec![
            BreakTrigger::ChargeNpMax,
            BreakTrigger::PierceNukeThisTurn,
            BreakTrigger::PartyBuffClearCount { count: 1 },
        ]]);
    break_boss.hp = 0; // simulate bar broken this turn
    let mut env_break = BattleSimEnv::new(
        SimQuest { name: "BreakThisTurn".into(), waves: vec![vec![break_boss.clone()]] },
        [s0.clone(), s1.clone(), s2.clone()],
        13,
    );
    env_break.finish_turn_phase();
    assert_eq!(env_break.party[0].hp, 0, "Unsealed BreakTrigger::PierceNukeThisTurn must wipe frontline on break turn");

    break_boss.np_sealed_turns = 1;
    let mut env_break_sealed = BattleSimEnv::new(
        SimQuest { name: "BreakThisTurnSealed".into(), waves: vec![vec![break_boss]] },
        [s0, s1, s2],
        13,
    );
    env_break_sealed.finish_turn_phase();
    assert!(
        env_break_sealed.party[0].hp > 0 && env_break_sealed.party[1].hp > 0 && env_break_sealed.party[2].hp > 0,
        "NP Seal must neutralize BreakTrigger::PierceNukeThisTurn on the break turn"
    );
    assert_eq!(
        env_break_sealed.party[0].buffs.len(),
        2,
        "BreakTrigger::PartyBuffClearCount(1) must clear exactly 1 buff"
    );
}

#[test]
fn aoe_np_wave_wipe_terminates_trailing_cards_and_grants_zero_phantom_np() {
    // Reproduces live log [T357]/[T639]: U-Olga Marie (#444, form 0) at 100% NP with S3-1
    // card-lock + 50 stars (100% crit on all 5 cards) fires `823` (AoE Buster NP + Arts + Arts)
    // against 3 low-HP Caster mobs. In real FGO, the AoE NP wipes the wave immediately so Cards 2,
    // 3, and Extra NEVER execute: Olga must finish with ONLY her post-NP flat +20% charge (not ~83%
    // phantom overkill-crit NP), and trailing NPs queued after a wipe must keep their 100% gauge.
    let quest = SimQuest {
        name: "宝物库一面清场终止回归".into(),
        waves: vec![vec![
            SimEnemy::new("霸者之门C", 5, 23_027, 3),
            SimEnemy::new("霸者之门B", 5, 24_483, 3),
            SimEnemy::new("霸者之门A", 5, 23_755, 3),
        ]],
    };
    let mut olga = SimServant::new(444, 100);
    olga.runtime = ServantRuntimeStats {
        real_atk: Some(18_456),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        skill_form: 0,
        ..Default::default()
    };
    let mut env = BattleSimEnv::new(
        quest.clone(),
        [SimServant::new(150, 100), SimServant::new(284, 100), olga.clone()],
        11,
    );
    env.hand_colors = [2, 0, 0, 1, 2];
    env.hand_groups = [2, 2, 2, 2, 2];
    env.hand_crit = [10, 10, 10, 10, 10];
    env.stars = 50;

    // 1) `823`: AoE NP wipes all 3 mobs -> trailing Arts cards & Extra must NOT run.
    let mut np_only = env.clone();
    np_only.execute_cards("8", 0);
    env.execute_cards("823", 0);
    assert!(
        env.current_enemies().iter().all(|e| !e.is_alive()),
        "Olga AoE NP must wipe all 3 24k Casters"
    );
    assert_eq!(
        env.party[2].np, 20,
        "After AoE NP wipes the wave, trailing Arts cards must grant 0 phantom NP (expected flat +20%, got {})",
        env.party[2].np
    );
    // An AoE wipe should have exactly the drops of the NP alone.
    assert_eq!(env.stars, np_only.stars, "phantom trailing-card/Extra drops");

    // 2) `871`: Trailing Castoria NP ('7') queued after Olga AoE NP ('8') wipes the wave must NOT fire.
    let mut env_np2 = BattleSimEnv::new(
        quest,
        [SimServant::new(150, 100), SimServant::new(284, 100), olga],
        11,
    );
    env_np2.hand_colors = [2, 0, 0, 1, 2];
    env_np2.hand_groups = [2, 2, 2, 2, 2];
    env_np2.execute_cards("871", 0);
    assert_eq!(
        env_np2.party[1].np, 120,
        "Trailing NP after wave wipe must not fire or drain gauge (100% + Olga post-NP +20% = 120%, got {})",
        env_np2.party[1].np
    );
    assert_eq!(
        env_np2.total_nps_cast, 1,
        "Only the wiping NP should count as cast; trailing NP must be skipped"
    );
}

#[test]
fn from_vision_populates_upcoming_waves_with_rich_class_attribute_and_traits() {
    use crate::policy::UpcomingEnemySpec;
    use crate::skill_effects::{ATTR_SKY, CLASS_CASTER, TRAIT_MECHANICAL};

    struct RichUpcomingVision;
    impl BattleVision for RichUpcomingVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_enemy_hp(&self, pos: usize) -> i32 { [23_027, 24_483, 23_755][pos] }
        fn get_field_servant(&self, pos: usize) -> i32 { [150, 284, 444][pos] }
        fn upcoming_wave_enemies(&self) -> Vec<Vec<UpcomingEnemySpec>> {
            vec![
                vec![
                    UpcomingEnemySpec {
                        name: "霸者之门B".into(),
                        hp: 31_125,
                        class_id: CLASS_CASTER,
                        attribute: ATTR_SKY,
                        traits: TRAIT_MECHANICAL,
                        charge_turn: 5,
                        atk: 1000,
                        bar_hps: vec![31_125],
                    },
                    UpcomingEnemySpec {
                        name: "霸者之门A".into(),
                        hp: 31_999,
                        class_id: CLASS_CASTER,
                        attribute: ATTR_SKY,
                        traits: TRAIT_MECHANICAL,
                        charge_turn: 5,
                        atk: 2000,
                        bar_hps: vec![31_999],
                    },
                ],
                vec![UpcomingEnemySpec {
                    name: "霸者之门".into(),
                    hp: 132_932,
                    class_id: CLASS_CASTER,
                    attribute: ATTR_SKY,
                    traits: TRAIT_MECHANICAL,
                    charge_turn: 5,
                    atk: 3000,
                    bar_hps: vec![132_932],
                }],
            ]
        }
    }

    let env = BattleSimEnv::from_vision(
        &RichUpcomingVision,
        &[Vec::new(), Vec::new(), Vec::new()],
        &[13_959, 13_826, 21_893],
        11,
    );
    assert_eq!(env.quest.waves.len(), 3, "should construct all 3 waves");
    assert_eq!(env.quest.waves[1].len(), 2);
    assert_eq!(env.quest.waves[1][0].class_id, CLASS_CASTER);
    assert_eq!(env.quest.waves[1][0].attribute, ATTR_SKY);
    assert_eq!(env.quest.waves[1][0].traits, TRAIT_MECHANICAL);
    assert_eq!(env.quest.waves[1][0].np_max, 5);
    assert_eq!(env.quest.waves[1][0].base_atk, 1000);

    assert_eq!(env.quest.waves[2].len(), 1);
    assert_eq!(env.quest.waves[2][0].name, "霸者之门");
    assert_eq!(env.quest.waves[2][0].hp, 132_932);
    assert_eq!(env.quest.waves[2][0].class_id, CLASS_CASTER);
    assert_eq!(env.quest.waves[2][0].attribute, ATTR_SKY);
    assert_eq!(env.quest.waves[2][0].traits, TRAIT_MECHANICAL);
}

#[test]
fn delayed_card_lock_only_affects_the_following_hand() {
    let mut env = BattleSimEnv::new(
        SimQuest {name: "Delayed".into(), waves: vec![vec![SimEnemy::new("Boss", 1, 1000000, 5)]]},
        [SimServant::new(450,0), SimServant::new(142,0), SimServant::new(450,0)], 7);
    env.apply_skill_action(SkillAction::servant(1, 2, 0));
    assert_eq!(env.party[1].card_lock_turns, 0);
    assert!(env.party[1].delayed_card_lock);
    env.finish_turn_phase();
    assert_eq!(env.party[1].card_lock_turns, 1);
    env.stars = 0;
    env.deal_hand();
    assert_eq!(env.hand_groups, [1; 5]);
    assert_eq!(env.hand_crit, [0; 5], "card lock changes ownership, not star allocation");
    assert_eq!(super::face_card_crit_rate(env.hand_crit[0], false), 0.0);
    assert_eq!(super::face_card_crit_rate(env.hand_crit[0], true), 0.2);
    assert_eq!(super::face_card_crit_rate(9, true), 1.0);
    env.finish_turn_phase();
    assert_eq!(env.party[1].card_lock_turns, 0);
}

fn command_buff_env(ids: [i32; 3]) -> BattleSimEnv {
    BattleSimEnv::new(
        SimQuest {
            name: "宝具增益作用范围".into(),
            waves: vec![vec![SimEnemy::new("Boss", 2, 3_000_000, 5)]],
        },
        ids.map(|id| SimServant::new(id, 100)),
        42,
    )
}

#[test]
fn np_command_party_stacks_by_rank_and_oc_then_expires() {
    let mut env = command_buff_env([450, 142, 450]);
    env.party[0].runtime.np_level = Some(1);
    env.party[2].runtime.np_level = Some(2);
    let before = env.party.clone();
    let rates = env.hand_crit;
    env.execute_cards("68", 0);
    assert_eq!(env.total_nps_cast, 2);
    assert_eq!(env.hand_crit, rates);
    for (s, base) in env.party.iter_mut().zip(before) {
        for color in 0..3 {
            let bonus = if color == 2 { 0 } else { 70 };
            assert_eq!(s.total_card_up(color), base.total_card_up(color) + bonus);
        }
        assert_eq!(s.total_crit_up(), base.total_crit_up() + 125);
        assert_eq!(s.invul_turns, 1);
        s.tick_end_of_turn();
        assert_eq!(s.invul_turns, 0);
        s.tick_end_of_turn();
        assert_eq!(s.total_crit_up(), base.total_crit_up() + 125);
        s.tick_end_of_turn();
        assert_eq!(s.total_card_up(0), base.total_card_up(0));
        assert_eq!(s.total_crit_up(), base.total_crit_up());
    }
}

#[test]
fn np_command_rank_four_preserves_fraction_and_excludes_dead_allies() {
    let mut env = command_buff_env([450, 142, 20]);
    env.party[0].runtime.np_level = Some(4);
    env.party[2].hp = 0;
    let before = env.party.clone();
    env.execute_cards("6", 0);
    assert_eq!(env.party[1].card_up_per_mille(0), before[1].card_up_per_mille(0) + 475);
    assert_eq!(env.party[1].total_crit_up(), before[1].total_crit_up() + 50);
    assert_eq!(env.party[2].buffs, before[2].buffs);
}

#[test]
fn np_command_self_others_and_post_damage_do_not_leak() {
    let mut env = command_buff_env([20, 294, 29]);
    let before = env.party.clone();
    let self_only = env.party[0].np_effect();
    env.apply_np_command_buffs(0, &self_only, 1, true);
    assert_eq!(env.party[0].total_card_up(1), before[0].total_card_up(1) + 20);
    assert_eq!(env.party[1].total_card_up(1), before[1].total_card_up(1));
    let others = env.party[1].np_effect();
    env.apply_np_command_buffs(1, &others, 1, true);
    assert_eq!(env.party[1].total_card_up(2), before[1].total_card_up(2));
    assert!(env.party[2].total_card_up(2) > before[2].total_card_up(2));
    let after = env.party[2].np_effect();
    env.apply_np_command_buffs(2, &after, 1, true);
    assert_eq!(env.party[1].total_crit_up(), before[1].total_crit_up());
    env.apply_np_command_buffs(2, &after, 1, false);
    assert_eq!(env.party[1].total_crit_up(), before[1].total_crit_up() + 20);
}

#[test]
fn field_damage_is_class_scoped_and_excludes_flat_damage() {
    let mut base = command_buff_env([142, 20, 450]);
    base.hand_colors = [0, 1, 0, 1, 2];
    base.hand_groups = [0, 0, 0, 1, 1];
    base.hand_crit = [10; 5];
    let bonus = crate::policy::FieldDamageBonus { class_id: 2, additional_classes: 0, per_mille: 1000 };
    let damage = |keys, field| {
        let mut sim = base.clone();
        sim.field_damage_bonus = field;
        sim.execute_cards(keys, 0);
        sim.last_execute_raw_dmg
    };
    // One card, one NP, then three face cards and an Extra. Each hit group floors once.
    for (keys, groups) in [("1", 1), ("6", 1), ("123", 4)] {
        let plain = damage(keys, None);
        let boosted = damage(keys, Some(bonus));
        let expected = 2 * plain - groups * base.party[0].flat_dmg();
        assert!(plain > 0 && (expected..=expected + groups).contains(&boosted),
            "{keys} plain={plain} boosted={boosted} expected={expected}");
    }
    assert_eq!(damage("4", None), damage("4", Some(bonus)));
    assert_eq!(damage("7", None), damage("7", Some(bonus)));
}

#[test]
fn empty_support_nps_spend_gauge_without_inventing_party_buffs() {
    for profile in crate::skill_effects::EXACT_PROFILES {
        for form in 0..=u8::from(profile.alt_np.is_some()) {
            let np = profile.active_np(form);
            if np.np_type != 2 || np.np_effect != NpEffect::EMPTY {
                continue;
            }
            let mut env = command_buff_env([profile.id, 284, 20]);
            env.party[0].runtime.skill_form = form;
            let before = env.party.clone();
            env.execute_cards("6", 0);
            assert_eq!(env.total_nps_cast, 1, "{} form {form}", profile.name);
            assert_eq!(env.party[0].np, 0, "{} form {form}", profile.name);
            for (s, prev) in env.party.iter().zip(&before) {
                assert_eq!(s.total_atk_up(), prev.total_atk_up(), "{}", profile.name);
                assert_eq!(s.invul_turns, prev.invul_turns, "{}", profile.name);
            }
        }
    }
}

#[test]
fn support_np_still_chains_into_modeled_overcharge() {
    let mut env = command_buff_env([67, 284, 20]);
    env.execute_cards("67", 0);
    assert_eq!(env.total_nps_cast, 2);
    assert_eq!(env.party[2].solemn_def_hits, 2);
}

#[test]
fn master_skill_requires_a_resolved_effect() {
    let mut env = command_buff_env([67, 284, 20]);
    let before = env.party[0].clone();
    for code in [None, Some((u32::MAX, 10))] {
        env.mystic_code = code;
        env.apply_skill_action(SkillAction::master(0, 1));
        assert_eq!(env.total_skills_cast, 0);
        assert_eq!(env.master_skill_cd[0], 0);
        assert_eq!(env.party[0].total_atk_up(), before.total_atk_up());
        assert_eq!(env.party[0].total_np_dmg_up(), before.total_np_dmg_up());
    }
    env.mystic_code = Some((1, 10));
    env.apply_skill_action(SkillAction::master(1, 1));
    assert_eq!(env.party[0].total_atk_up(), before.total_atk_up() + 50);
    assert_eq!(env.total_skills_cast, 1);
    assert!(env.master_skill_cd[1] > 0);
}
