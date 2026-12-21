use super::*;
use crate::policy::{ServantRuntimeStats, ce_passive_by_name};
use crate::sim_env::{SimEnemy, SimQuest, SimServant, run_episode};
use crate::turn::HeuristicPolicy;
use std::time::Instant;

fn ozymandias_three_wave_quest() -> SimQuest {
    SimQuest {
        name: "神王奥斯曼狄斯 3/3".into(),
        waves: vec![
            vec![
                SimEnemy::new("肃正骑士A", 1, 14_000, 3),
                SimEnemy::new("肃正骑士B", 1, 14_000, 3),
            ],
            vec![
                SimEnemy::new("斯芬克斯", 4, 38_000, 4),
                SimEnemy::new("守卫兵", 4, 18_000, 3),
            ],
            vec![SimEnemy::new("神王奥斯曼狄斯", 4, 210_000, 4)],
        ],
    }
}

#[test]
fn multi_core_team_clears_ozymandias_efficiently_and_conserves_early_burst() {
    let party = [
        SimServant::new(418, 50).with_runtime(ServantRuntimeStats {
            real_atk: Some(14_647),
            np_level: Some(2),
            skill_levels: Some([10, 10, 10]),
            ce_effect: Default::default(),
            ..Default::default()
        }),
        SimServant::new(284, 50),
        SimServant::new(355, 50).with_runtime(ServantRuntimeStats {
            real_atk: Some(19_687),
            np_level: Some(2),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
            ..Default::default()
        }),
    ];

    let mut env_lookahead = BattleSimEnv::new(ozymandias_three_wave_quest(), party.clone(), 42);
    let mut lookahead = LookaheadPolicy::new().with_search_limits(SearchLimits {
        time_budget_ms: f64::INFINITY,
        max_nodes: 4096,
    });
    let res_la = run_episode(&mut env_lookahead, &mut lookahead, 15);

    let mut env_heur = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 42);
    let mut heur = HeuristicPolicy::new();
    let res_h = run_episode(&mut env_heur, &mut heur, 15);

    assert!(res_la.cleared, "LookaheadPolicy failed to clear Ozymandias 3/3: {res_la:?}");
    assert_eq!(res_la.turns, 3, "lookahead must keep the verified one-turn-per-wave route");
    assert!(
        res_la.turns <= res_h.turns,
        "LookaheadPolicy ({}T) should be <= HeuristicPolicy ({}T)",
        res_la.turns,
        res_h.turns
    );
}

#[test]
fn new_account_support_carry_uses_survival_and_clears_high_damage_boss() {
    // New account: Waver (#37, low HP) + Georgios (#24, Taunt+Def+Guts) + Friend Heracles (#47, NP5 Lv100).
    let quest = SimQuest {
        name: "新号抱大腿3面本".into(),
        waves: vec![
            vec![
                SimEnemy::new("强敌小怪A", 1, 22_000, 3),
                SimEnemy::new("强敌小怪B", 1, 22_000, 3),
            ],
            vec![
                SimEnemy::new("精英骑兵", 4, 48_000, 3),
            ],
            vec![SimEnemy::new("关底强敌", 1, 145_000, 3)],
        ],
    };
    let party = [
        SimServant::new(37, 0).with_hp(8_500, 8_500),  // 孔明
        SimServant::new(24, 0).with_hp(9_500, 9_500),  // 乔尔乔斯
        SimServant::new(47, 50)
            .with_hp(14_500, 14_500)
            .with_runtime(ServantRuntimeStats {
                real_atk: Some(14_200),
                np_level: Some(5),
                skill_levels: Some([10, 10, 10]),
                ce_effect: Default::default(),
                ..Default::default()
            }),
    ];

    let mut env_la = BattleSimEnv::new(quest, party, 19);
    let mut lookahead = LookaheadPolicy::new();
    let res_la = run_episode(&mut env_la, &mut lookahead, 15);
    assert!(
        res_la.cleared,
        "LookaheadPolicy should clear 3-wave quest with Waver+Georgios+Heracles: {res_la:?}"
    );
}

#[test]
fn single_turn_lookahead_respects_node_budget() {
    let party = [
        SimServant::new(418, 50),
        SimServant::new(284, 50),
        SimServant::new(355, 50),
    ];
    let env = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 7);
    let mut policy = LookaheadPolicy::new();
    policy.begin_turn(&env, 1);

    let _actions = policy.skill_actions(&env);
    let limits = policy.search_limits();
    let stats = policy.last_search_stats();
    assert!(
        stats.expanded_nodes <= limits.max_nodes.max(1),
        "expanded_nodes={} must respect max_nodes={}",
        stats.expanded_nodes,
        limits.max_nodes
    );
    assert!(!policy.last_evals().is_empty());
    println!(
        "nodes={} depth={} elapsed={:.1}ms stopped_by_time={} stopped_by_nodes={}",
        stats.expanded_nodes,
        stats.depth_reached,
        stats.elapsed_ms,
        stats.stopped_by_time,
        stats.stopped_by_nodes
    );
}

/// Wall-clock is not a CI gate: this test only catches pathological regressions manually
/// (`cargo test -p fgo-battle --release -- --ignored single_turn_wall_clock_smoke`).
#[test]
#[ignore = "wall-clock smoke; run with --release --ignored"]
fn single_turn_wall_clock_smoke() {
    let party = [
        SimServant::new(418, 50),
        SimServant::new(284, 50),
        SimServant::new(355, 50),
    ];
    let env = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 7);
    let mut policy = LookaheadPolicy::new().with_search_limits(SearchLimits::default());
    policy.begin_turn(&env, 1);

    let t0 = Instant::now();
    let _actions = policy.skill_actions(&env);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let stats = policy.last_search_stats();
    println!(
        "nodes={} depth={} elapsed={:.1}ms stopped_by_time={} stopped_by_nodes={}",
        stats.expanded_nodes,
        stats.depth_reached,
        stats.elapsed_ms,
        stats.stopped_by_time,
        stats.stopped_by_nodes
    );
    assert!(
        elapsed_ms < 600.0,
        "LookaheadPolicy single turn took too long: {elapsed_ms:.1}ms"
    );
    assert!(!policy.last_evals().is_empty());
}

/// Determinism guard: with the wall-clock cut disabled and a fixed node ceiling, repeated
/// fresh policies on the same snapshot must produce byte-identical skill plans regardless
/// of parallel test load.
#[test]
fn search_node_budget_is_deterministic_across_runs() {
    let party = [
        SimServant::new(418, 50),
        SimServant::new(284, 50),
        SimServant::new(355, 50),
    ];
    let env = BattleSimEnv::new(ozymandias_three_wave_quest(), party, 7);
    let mut expected: Option<(Vec<SkillAction>, String)> = None;
    for run in 0..10 {
        let mut policy = LookaheadPolicy::new();
        policy.begin_turn(&env, 1);
        let actions = policy.skill_actions(&env);
        let snapshot = (actions, policy.chosen_label().to_string());
        match &expected {
            None => expected = Some(snapshot),
            Some(want) => assert_eq!(
                &snapshot, want,
                "run {run} diverged under the deterministic node budget"
            ),
        }
    }
}

#[test]
fn mystic_code_mages_association_tops_up_80_np_and_chaldea_casts_s2_not_blind_s1() {
    let quest_np = SimQuest {
        name: "Boss 1T NP-Topup".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 115_000, 4)]],
    };
    let quest_atk = SimQuest {
        name: "Boss 1T ATK-Buff".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 210_000, 4)]],
    };
    // 1. Mages Association Uniform (30, Lv3): S2 +20% NP brings Ibuki from 80% -> 100% for 1T clear.
    let party = [
        SimServant::new(418, 0).with_skill_cd([5, 5, 5]),
        SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
        SimServant::new(355, 80)
            .with_skill_cd([5, 5, 5])
            .with_runtime(ServantRuntimeStats {
                real_atk: Some(19_687),
                np_level: Some(5),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
    ];
    let env = BattleSimEnv::new(quest_np, party.clone(), 11).with_mystic_code(Some((30, 3)));
    let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    assert!(
        actions.iter().any(|a| a.kind == SkillKind::Master && a.skill == 1 && a.target == 3),
        "Mages Association should cast M2 (灵子转让 +20% NP) on Ibuki (slot 3): {actions:?}"
    );

    // 2. Chaldea Uniform (1, Lv4): must NOT cast M1 heal at full HP; should cast M2 ATK up on 100% NP Boss turn.
    let mut party_full = party;
    party_full[2].np = 100;
    let env2 = BattleSimEnv::new(quest_atk, party_full, 11).with_mystic_code(Some((1, 4)));
    let mut policy2 = LookaheadPolicy::new().with_auto_master_skill(true);
    policy2.begin_turn(&env2, 1);
    let actions2 = policy2.skill_actions(&env2);
    assert!(
        !actions2.iter().any(|a| a.kind == SkillKind::Master && a.skill == 0),
        "Chaldea Uniform must NOT waste M1 heal at full HP: {actions2:?}"
    );
    assert!(
        actions2.iter().any(|a| a.kind == SkillKind::Master && a.skill == 1 && a.target == 3),
        "Chaldea Uniform should cast M2 (瞬间强化) on Ibuki: {actions2:?}"
    );
}

#[test]
fn evaluate_mystic_codes_ranks_mages_association_above_atlas_when_needing_20_np() {
    let quest = SimQuest {
        name: "80NP Boss".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 130_000, 3)]],
    };
    let party = [
        SimServant::new(418, 0).with_skill_cd([5, 5, 5]),
        SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
        SimServant::new(355, 80)
            .with_skill_cd([5, 5, 5])
            .with_runtime(ServantRuntimeStats {
                real_atk: Some(19_687),
                np_level: Some(5),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
    ];
    // Compare 30 (魔术协会 +20% NP) vs 40 (阿特拉斯院 CD-2 while skills at CD=5) vs 1 (初始服).
    let ranked = evaluate_mystic_codes(&quest, &party, &[(40, 1), (1, 4), (30, 3)], &[11, 29]);
    assert_eq!(ranked.len(), 3);
    assert_eq!(
        ranked[0].mc_id, 30,
        "Mages Association (+20% NP) should rank #1 for 80% NP Turn-1 clear: {ranked:?}"
    );
}

#[test]
fn calibrated_weak_facecards_and_strong_np_shifts_lookahead_off_save_all() {
    let quest = SimQuest {
        name: "2面校准测试".into(),
        waves: vec![
            vec![
                SimEnemy::new("小怪A", 1, 52_000, 3),
                SimEnemy::new("小怪B", 1, 52_000, 3),
                SimEnemy::new("小怪C", 1, 52_000, 3),
            ],
            vec![SimEnemy::new("Boss", 1, 160_000, 4)],
        ],
    };
    let party = [
        SimServant::new(418, 50),
        SimServant::new(284, 50),
        SimServant::new(355, 100),
    ];
    let mut env = BattleSimEnv::new(quest, party, 11);
    env.facecard_dmg_scale = 0.55;
    env.np_dmg_scales = [1.0, 1.0, 2.0];
    env.np_refund_scales = [1.0, 1.0, 1.6];

    let mut policy = LookaheadPolicy::new();
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    assert!(
        !actions.is_empty(),
        "with weak facecards (0.55x) and strong refunded AoE NP (2.0x/1.6x), Lookahead should spend skills instead of SaveAll; evals={:?}",
        policy.last_evals()
    );
}

#[test]
fn healthy_one_turn_clear_never_wastes_heal_master_skill() {
    // Reproduces live log [T1465]: healthy party (~90% HP) with ready AoE NP that
    // clears W3/1 in 1 turn must NOT waste M1 heal or any unnecessary skill.
    let quest = SimQuest {
        name: "W3 1T清场".into(),
        waves: vec![vec![
            SimEnemy::new("E1", 1, 78_000, 4),
            SimEnemy::new("E2", 1, 54_000, 4),
            SimEnemy::new("E3", 1, 54_000, 4),
        ]],
    };
    let party = [
        SimServant::new(418, 100).with_hp(13_000, 14_000).with_skill_cd([5, 5, 5]),
        SimServant::new(284, 0).with_hp(10_500, 11_500).with_skill_cd([5, 5, 5]),
        SimServant::new(355, 100)
            .with_hp(15_000, 16_500)
            .with_skill_cd([5, 5, 5])
            .with_runtime(ServantRuntimeStats {
                real_atk: Some(19_687),
                np_level: Some(5),
                ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
                ..Default::default()
            }),
    ];
    let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((30, 3)));
    let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    assert_eq!(policy.chosen_label(), "SaveAll");
    assert!(actions.is_empty(), "expected 0 skills wasted on guaranteed 1T clear: {actions:?}");
}

#[test]
fn wave1_avoids_seven_skill_dump_and_wasted_master_skill_t042() {
    // Reproduces live log [T042]: W1/3 131,405 HP with [418 Ciel, 284 Castoria, 386 Zerktoria]
    // at np=[50, 100, 70] and Chaldea Uniform. Must not dump 7 skills or waste M2 on W1.
    let quest = SimQuest {
        name: "T042 复现 3面本".into(),
        waves: vec![
            vec![SimEnemy::new("W1强敌", 1, 131_405, 4)],
            vec![SimEnemy::new("W2强敌", 1, 180_000, 4)],
            vec![SimEnemy::new("W3Boss", 1, 240_000, 4)],
        ],
    };
    let party = [
        SimServant::new(418, 50).with_runtime(ServantRuntimeStats {
            real_atk: Some(14_647),
            np_level: Some(2),
            skill_levels: Some([10, 10, 10]),
            ce_effect: Default::default(),
            ..Default::default()
        }),
        SimServant::new(284, 100).with_runtime(ServantRuntimeStats {
            skill_levels: Some([10, 10, 10]),
            ..Default::default()
        }),
        SimServant::new(386, 70).with_runtime(ServantRuntimeStats {
            real_atk: Some(17_976),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
            ..Default::default()
        }),
    ];
    let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((1, 10)));
    let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    assert!(
        actions.len() <= 5,
        "T042 W1/3 should not dump 7 skills on a 131k first wave: {actions:?}"
    );
    assert!(
        !actions.iter().any(|a| a.kind == SkillKind::Master && a.skill == 1),
        "T042 W1/3 should not waste Chaldea M2 (1T ATK) on Wave 1: {actions:?}"
    );
}

#[test]
fn low_hp_wave_prunes_wasted_card_lock_and_master_skills_t171() {
    // Reproduces live log [T171]: W1/2 41,178 HP with np=[105, 100, 61].
    // Must not waste Ciel S3 card-lock or Master skills on a 41k mob.
    let quest = SimQuest {
        name: "T171 复现 2面本".into(),
        waves: vec![
            vec![SimEnemy::new("W1残血", 1, 41_178, 3)],
            vec![SimEnemy::new("W2Boss", 1, 160_000, 4)],
        ],
    };
    let party = [
        SimServant::new(418, 105).with_runtime(ServantRuntimeStats {
            real_atk: Some(14_647),
            np_level: Some(2),
            skill_levels: Some([10, 10, 10]),
            ce_effect: Default::default(),
            ..Default::default()
        }),
        SimServant::new(284, 100),
        SimServant::new(386, 61).with_runtime(ServantRuntimeStats {
            real_atk: Some(17_976),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", false).unwrap(),
            ..Default::default()
        }),
    ];
    let env = BattleSimEnv::new(quest, party, 11).with_mystic_code(Some((1, 10)));
    let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    assert!(
        !actions.iter().any(|a| a.kind == SkillKind::Servant && a.servant == 0 && a.skill == 2),
        "T171 should not waste Ciel S3 card-lock on 41k W1 enemy: {actions:?}"
    );
    assert!(
        !actions.iter().any(|a| a.kind == SkillKind::Master),
        "T171 should not waste Master skills on 41k W1 enemy: {actions:?}"
    );
}

#[test]
fn atomic_beam_discovers_olga_form0_s3_s2_s1_sequence_on_single_boss() {
    // 1-wave high-HP boss where 1/2-Asc #444 U-Olga Marie starts at 100% NP.
    // Without any hardcoded servant rule, Dual-Track Atomic Beam Search must discover
    // the non-monotonic sequence `S3 (drain NP to 0%) -> S2 (refill to 300%)` (and S1
    // card-lock + 50 stars) to 1-turn clear the boss.
    let quest = SimQuest {
        name: "一面单体Boss检验所长S3-S2-S1".into(),
        // Avenger (class 9): UnBeast (#444) has true 2.0x advantage, making 340k a 1T clear
        // ONLY via the non-monotonic `S3 (drain NP) -> S2 (refill 300%) -> S1` combo.
        waves: vec![vec![SimEnemy::new("Boss", 9, 340_000, 4)]],
    };
    let mut olga = SimServant::new(444, 100);
    olga.runtime = ServantRuntimeStats {
        real_atk: Some(15_000),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        skill_form: 0, // Form 0: 1/2 Ascension
        ..Default::default()
    };
    let mut env = BattleSimEnv::new(
        quest,
        [SimServant::new(284, 0), SimServant::new(0, 0), olga],
        11,
    );
    env.party[0].skill_cd = [5, 5, 5]; // isolate #444's own S1/S2/S3 sequence
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    let s3_pos = actions.iter().position(|a| a.servant == 2 && a.skill == 2);
    let s2_pos = actions.iter().position(|a| a.servant == 2 && a.skill == 1);
    assert!(
        s3_pos.is_some() && s2_pos.is_some() && s3_pos.unwrap() < s2_pos.unwrap(),
        "Atomic beam should discover S3 -> S2 ordering for 1/2-Asc #444: {actions:?}"
    );
}

#[test]
fn best_first_rollout_clears_3_wave_quest_and_prunes_by_turn_bound() {
    let quest = SimQuest {
        name: "三面最优优先分支定界校验".into(),
        waves: vec![
            vec![SimEnemy::new("W1A", 1, 18_000, 3), SimEnemy::new("W1B", 1, 18_000, 3)],
            vec![SimEnemy::new("W2A", 1, 28_000, 3), SimEnemy::new("W2B", 1, 28_000, 3)],
            vec![SimEnemy::new("W3Boss", 1, 95_000, 4)],
        ],
    };
    let env = BattleSimEnv::new(
        quest,
        [SimServant::new(418, 50), SimServant::new(284, 50), SimServant::new(355, 50)],
        11,
    );
    let (cleared, turns, _, _) = rollout_best_first_turns(env, &[], false, 12);
    assert!(cleared, "Best-First multi-wave rollout should clear 3-wave quest");
    assert!(turns <= 5, "Expected fast clear via Best-First search, got {turns}T");
}

#[test]
fn cached_path_seeds_subsequent_battle_with_same_setup() {
    let quest = SimQuest {
        name: "同配置策略路径缓存校验".into(),
        waves: vec![vec![SimEnemy::new("Boss", 9, 340_000, 4)]],
    };
    let mut olga = SimServant::new(444, 100);
    olga.runtime = ServantRuntimeStats {
        real_atk: Some(15_000),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        skill_form: 0,
        ..Default::default()
    };
    let env = BattleSimEnv::new(
        quest,
        [SimServant::new(284, 0), SimServant::new(0, 0), olga],
        11,
    );
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);

    // Battle 1: discovers and caches the winning sequence.
    policy.begin_turn(&env, 1);
    let acts1 = policy.skill_actions(&env);
    assert!(!acts1.is_empty());
    assert!(!policy.path_cache.is_empty(), "winning path should be cached");

    // Battle 2 (after reset): cache persists and seeds the same setup immediately.
    policy.reset();
    assert!(!policy.path_cache.is_empty(), "reset() must preserve path_cache across battles");
    policy.begin_turn(&env, 1);
    let acts2 = policy.skill_actions(&env);
    assert_eq!(acts1, acts2, "second battle with identical setup should reuse cached path");
}

#[test]
fn select_cards_reproduces_l64253_and_clears_w2_without_wasting_ciel_np() {
    // Reproduces L64247-L64253: W2/3 with slot 0 dead, slot 1 = 27,204 HP, slot 2 = 1,645 HP.
    // Olga (#444) has S3-1 active (all 5 cards locked to slot 2, 100% crit), Ciel (#418) has
    // 138% NP, Castoria (#284) has 100% NP. Olga's 0-NP crit Brave Chain clears W2 cleanly
    // and saves Ciel's NP for W3.
    struct L64253Vision;
    impl BattleVision for L64253Vision {
        fn get_stage(&self) -> i32 { 2 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_enemy_hp(&self, pos: usize) -> i32 {
            [0, 27_204, 1_645].get(pos).copied().unwrap_or(0)
        }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> {
            if pos == 1 || pos == 2 { Some(6) } else { None }
        }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            match pos {
                0 => ServantRuntimeStats {
                    real_atk: Some(14_727),
                    np_level: Some(3),
                    ..Default::default()
                },
                2 => ServantRuntimeStats {
                    real_atk: Some(18_896),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                },
                _ => ServantRuntimeStats::default(),
            }
        }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [138, 100, 59][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, false] }
        fn get_card_color(&self) -> [i32; 5] { [0, 2, 2, 1, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [2, 2, 2, 2, 2] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 10, 10] }
        fn get_stars(&self) -> i32 { 50 }
        fn get_facecard_dmg_scale(&self) -> f64 { 1.31 }
        fn upcoming_waves(&self) -> Vec<[i32; 3]> { vec![[65_958, 100_500, 65_958]] }
    }

    let mut policy = LookaheadPolicy::new();
    policy.begin_turn(&L64253Vision, 1);
    policy.begin_turn(&L64253Vision, 4);
    let keys = policy.select_cards(&L64253Vision);
    let first_three: String = keys.chars().take(3).collect();
    assert!(
        !first_three.contains('6') && !first_three.contains('7'),
        "L64253 should clear [27204, 1645] with Olga 0-NP crit Brave Chain without wasting Ciel/Castoria NP, got {keys}"
    );
    assert_eq!(policy.target(), 1);
}

#[test]
fn card_choice_compares_six_seed_quest_outcome_against_immediate_wave_clear() {
    // Reproduces L63735-L63746: W1/3 hp=[27565, 34005], Ciel (#418) has S1-3 card-lock active
    // and 109% NP, Castoria (#284) has 100% NP. Ciel NP + 2 Busters (`615`) 1T-clears W1,
    // and must NOT be overridden by `731` (Castoria NP + Q + B, 0 kills).
    struct L63746Vision;
    impl BattleVision for L63746Vision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 3 }
        fn get_enemy_hp(&self, pos: usize) -> i32 {
            [27_565, 34_005].get(pos).copied().unwrap_or(0)
        }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> {
            if pos < 2 { Some(6) } else { None }
        }
        fn get_field_servant(&self, pos: usize) -> i32 { [418, 284, 444][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            match pos {
                0 => ServantRuntimeStats {
                    real_atk: Some(14_727),
                    np_level: Some(3),
                    ..Default::default()
                },
                2 => ServantRuntimeStats {
                    real_atk: Some(18_896),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                },
                _ => ServantRuntimeStats::default(),
            }
        }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [109, 100, 97][pos] }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, true, false] }
        fn get_card_color(&self) -> [i32; 5] { [2, 0, 1, 0, 2] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 0, 0] }
        fn get_facecard_dmg_scale(&self) -> f64 { 1.25 }
        fn get_np_dmg_scale(&self, servant_id: i32) -> f64 {
            if servant_id == 418 { 1.86 } else { 1.0 }
        }
    }

    let mut policy = LookaheadPolicy::new();
    policy.begin_turn(&L63746Vision, 1);
    let keys = policy.select_cards(&L63746Vision);
    let base = policy.build_command_phase_env(&L63746Vision);
    let eval = |k| policy.evaluate_card_candidate(&base, k, policy.target(), 6);
    let immediate = eval("62134");
    assert_eq!(immediate.2, 1.0);
    let selected = eval(&keys);
    assert_eq!(selected.0.wins, 6);
    assert!(selected.0 >= immediate.0 && selected.0 >= eval("73124").0);
}

#[test]
fn beam_search_short_quest_ties_use_terminal_cost_only() {
    let quest = SimQuest {
        name: "短线减CD顺序消歧".into(),
        waves: vec![vec![
            SimEnemy::new("MobA", 1, 90_000, 4),
            SimEnemy::new("MobB", 1, 90_000, 4),
        ]],
    };
    let mut olga = SimServant::new(444, 0);
    olga.runtime = ServantRuntimeStats {
        real_atk: Some(18_896),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        skill_form: 0,
        ..Default::default()
    };
    let base_env = BattleSimEnv::new(
        quest,
        [
            SimServant::new(418, 0).with_skill_cd([5, 5, 5]),
            SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
            olga,
        ],
        11,
    );
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&base_env, 1);
    let s2_then_s1 = vec![
        SkillAction::servant(2, 1, 0),
        SkillAction::servant(2, 0, 0),
    ];
    let s1_then_s2 = vec![
        SkillAction::servant(2, 0, 0),
        SkillAction::servant(2, 1, 0),
    ];
    let e21 = policy.evaluate_atomic_sequence(&base_env, false, &s2_then_s1, 2);
    let e12 = policy.evaluate_atomic_sequence(&base_env, false, &s1_then_s2, 2);
    assert_eq!(e21.win_rate, e12.win_rate);
    assert_eq!(e21.avg_turns, e12.avg_turns);
    assert_eq!(e21.avg_total_skills, e12.avg_total_skills);
    assert_eq!(e21.score, e12.score, "Unused CD must not change equal terminal outcomes");
}

#[test]
fn sealed_ally_np_forces_skills_instead_of_false_save_all() {
    struct SealedBossVision {
        sealed: [bool; 3],
    }
    impl BattleVision for SealedBossVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 {
            [418, 284, 444].get(pos).copied().unwrap_or(0)
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 {
            if pos == 0 { 83_172 } else { 0 }
        }
        fn get_field_servant_np(&self, pos: usize) -> i32 {
            [116, 71, 231].get(pos).copied().unwrap_or(0)
        }
        fn get_field_servant_runtime(&self, _pos: usize) -> ServantRuntimeStats {
            ServantRuntimeStats {
                real_atk: Some(18_000),
                np_level: Some(5),
                skill_levels: Some([10, 10, 10]),
                ..Default::default()
            }
        }
        fn get_field_servant_hp(&self, _pos: usize) -> i32 { 15_000 }
        fn is_skill_ready(&self, servant: usize, _skill: usize) -> bool {
            matches!(servant, 0 | 2)
        }
        fn is_hougu_ready(&self) -> [bool; 3] {
            [!self.sealed[0], false, !self.sealed[2]]
        }
        fn is_hougu_sealed(&self) -> [bool; 3] {
            self.sealed
        }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 1, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 2, 0, 1, 2] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [0; 5] }
    }

    let unsealed = SealedBossVision { sealed: [false, false, false] };
    let env_unsealed = BattleSimEnv::from_vision(&unsealed, &[Vec::new(), Vec::new(), Vec::new()], &[15_000; 3], 11);
    assert_eq!(env_unsealed.party[0].np_sealed_turns, 0);

    let sealed_vis = SealedBossVision { sealed: [true, false, true] };
    let mut env_sealed = BattleSimEnv::from_vision(&sealed_vis, &[Vec::new(), Vec::new(), Vec::new()], &[15_000; 3], 11);
    assert_eq!(env_sealed.party[0].np_sealed_turns, 1);
    assert_eq!(env_sealed.party[2].np_sealed_turns, 1);
    assert_eq!(env_sealed.is_hougu_ready(), [false, false, false]);
    // Sealed NP card slot `'6'` / `'8'` must deal 0 NP damage in BattleSimEnv even at >=100% NP.
    let before_hp = env_sealed.current_enemies()[0].hp;
    env_sealed.hand_colors = [2, 2, 0, 1, 0];
    env_sealed.hand_groups = [0, 2, 0, 1, 2];
    env_sealed.execute_cards("681", 0);
    assert_eq!(env_sealed.party[0].np, 116, "sealed NP must not drain NP gauge");
    assert_eq!(env_sealed.party[2].np, 231, "sealed NP must not drain NP gauge");
    assert!(before_hp - env_sealed.current_enemies()[0].hp < 40_000);

    let mut unsealed_policy = LookaheadPolicy::new().with_rollout_seeds(4);
    unsealed_policy.begin_turn(&unsealed, 1);
    let unsealed_acts = unsealed_policy.skill_actions(&unsealed);
    assert!(
        unsealed_acts.is_empty(),
        "Unsealed 116%/231% NPs vs 83k boss clears cleanly in 1T with SaveAll; got={unsealed_acts:?}"
    );

    // LookaheadPolicy on BattleSkill must see sealed NPs cannot fire -> must cast offense/star skills instead of SaveAll.
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(4);
    policy.begin_turn(&sealed_vis, 1);
    let acts = policy.skill_actions(&sealed_vis);
    assert!(
        !acts.is_empty(),
        "When both ready NPs are sealed vs 83k HP boss, lookahead must spend skills instead of SaveAll; evals={:?}",
        policy.last_evals
    );
}

#[test]
fn solo_heracles_vs_1500k_beast_i_casts_offense_and_survival_instead_of_save_all() {
    struct SoloGoetiaVision;
    impl BattleVision for SoloGoetiaVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 {
            if pos == 0 { 47 } else { 0 }
        }
        fn get_field_servant_runtime(&self, pos: usize) -> crate::policy::ServantRuntimeStats {
            if pos == 0 {
                crate::policy::ServantRuntimeStats {
                    real_atk: Some(17_248),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }
            } else {
                Default::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 {
            if pos == 0 { 1_500_000 } else { 0 }
        }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> {
            if pos == 0 { Some(crate::skill_effects::CLASS_BEAST_I) } else { None }
        }
        fn get_enemy_np(&self, pos: usize) -> (i32, i32) {
            if pos == 0 { (2, 4) } else { (0, 0) }
        }
        fn get_field_servant_np(&self, pos: usize) -> i32 {
            if pos == 0 { 0 } else { crate::policy::UNKNOWN }
        }
        fn get_field_servant_hp(&self, pos: usize) -> i32 {
            if pos == 0 { 16_816 } else { 0 }
        }
        fn is_skill_ready(&self, servant: usize, _skill: usize) -> bool {
            servant == 0
        }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, false] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 2, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 0, 0] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [0; 5] }
        fn get_mystic_code(&self) -> Option<(u32, u8)> { Some((1, 4)) }
        fn is_master_skill_ready(&self, _skill: usize) -> bool { true }
    }

    let vis = SoloGoetiaVision;
    let mut policy = LookaheadPolicy::new()
        .with_auto_master_skill(true)
        .with_rollout_seeds(4);
    policy.begin_turn(&vis, 1);
    let acts = policy.skill_actions(&vis);
    assert!(
        !acts.is_empty(),
        "Solo Lv.120 Heracles vs 1.5M Beast I must cast offense/survival skills instead of SaveAll; evals={:?}",
        policy.last_evals
    );
    assert!(
        acts.iter().any(|a| a.kind == SkillKind::Servant && a.servant == 0),
        "Expected at least one Heracles skill to be cast; got={acts:?} evals={:?}",
        policy.last_evals
    );
}

#[test]
fn enemy_np_resistance_reduces_damage_and_expiry_restores_np_candidate() {
    struct GoetiaNpResistVision {
        np_resist: (u8, u8),
    }
    impl BattleVision for GoetiaNpResistVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_field_servant(&self, pos: usize) -> i32 {
            if pos == 0 { 47 } else { 0 }
        }
        fn get_field_servant_runtime(&self, pos: usize) -> crate::policy::ServantRuntimeStats {
            if pos == 0 {
                crate::policy::ServantRuntimeStats {
                    real_atk: Some(17_248),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }
            } else {
                Default::default()
            }
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 {
            if pos == 0 { 1_500_000 } else { 0 }
        }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> {
            if pos == 0 { Some(crate::skill_effects::CLASS_BEAST_I) } else { None }
        }
        fn get_enemy_np_resist(&self) -> (u8, u8) {
            self.np_resist
        }
        fn get_field_servant_np(&self, pos: usize) -> i32 {
            if pos == 0 { 150 } else { crate::policy::UNKNOWN }
        }
        fn get_field_servant_hp(&self, pos: usize) -> i32 {
            if pos == 0 { 16_816 } else { 0 }
        }
        fn is_skill_ready(&self, servant: usize, _skill: usize) -> bool {
            servant == 0
        }
        fn is_hougu_ready(&self) -> [bool; 3] { [true, false, false] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 2, 0, 1] }
        fn get_card_groups(&self) -> [usize; 5] { [0, 0, 0, 0, 0] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [0; 5] }
    }

    // Turn 1..=3: Goetia Nega-Summon (100% NP resist, 3 turns remaining).
    // With ZERO hard rules, physics alone makes the policy skip NP ('6') in favor of B-B-B!
    let vis_resisted = GoetiaNpResistVision { np_resist: (100, 3) };
    let env = BattleSimEnv::from_vision(&vis_resisted, &Default::default(), &[16_816, 0, 0], 7);
    assert_eq!(env.quest.waves[0][0].np_resist_pct, 100);
    assert_eq!(env.quest.waves[0][0].np_resist_turns, 3);
    assert_eq!(env.quest.waves[0][0].np_damage_mul(), 0.0);

    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&vis_resisted, 1);
    let _ = policy.skill_actions(&vis_resisted);
    let keys_resisted = policy.select_cards(&vis_resisted);
    let top3_resisted: String = keys_resisted.chars().take(3).collect();
    assert!(
        !top3_resisted.contains('6'),
        "Under 100% NP resist (Nega-Summon), physics policy must naturally skip NP; got top3={top3_resisted}"
    );

    // Turn 4+: Check restored NP damage and compare the full rollout, including the next hand.
    let vis_expired = GoetiaNpResistVision { np_resist: (0, 0) };
    let mut policy_t4 = LookaheadPolicy::new().with_rollout_seeds(2);
    policy_t4.begin_turn(&vis_expired, 4);
    let _ = policy_t4.skill_actions(&vis_expired);
    let keys_t4 = policy_t4.select_cards(&vis_expired);
    let mut resisted = policy.build_command_phase_env(&vis_resisted);
    let mut expired = policy_t4.build_command_phase_env(&vis_expired);
    let score = |k| policy_t4.evaluate_card_candidate(&expired, k, policy_t4.target(), 2).0;
    assert!(score(&keys_t4) >= score("61234"));
    resisted.execute_cards("612", 0);
    expired.execute_cards("612", 0);
    assert!(expired.last_execute_raw_dmg > resisted.last_execute_raw_dmg);
}

#[test]
fn t1_pierce_nuke_physics_requires_solemn_defense_and_charges_castoria_np() {
    // 1. Direct physics check: Pierce-Invuln nuke kills standard invul_turns,
    //    whereas Castoria (#284) NP's solemn_def_turns blocks it completely.
    let quest_nuke = SimQuest {
        name: "T1 无敌贯通核弹物理校验".into(),
        waves: vec![vec![
            SimEnemy::new("盖提亚", crate::skill_effects::CLASS_BEAST_I, 1_500_000, 4)
                .with_np_resist(100, 3)
                .with_pierce_nuke_this_turn(true),
        ]],
    };
    let mut env_invul = BattleSimEnv::new(
        quest_nuke.clone(),
        [
            SimServant::new(418, 0).with_hp(14_000, 14_000),
            SimServant::new(284, 0).with_hp(13_000, 13_000),
            SimServant::new(355, 0).with_hp(15_000, 15_000),
        ],
        11,
    );
    env_invul.party[0].invul_turns = 1;
    env_invul.party[1].invul_turns = 1;
    env_invul.party[2].invul_turns = 1;
    env_invul.finish_turn_phase();
    assert!(
        env_invul.is_defeated(),
        "Standard invul_turns must be pierced by T1 Pierce-Invuln nuke"
    );

    let mut env_solemn = BattleSimEnv::new(
        quest_nuke.clone(),
        [
            SimServant::new(418, 0).with_hp(14_000, 14_000),
            SimServant::new(284, 100).with_hp(13_000, 13_000),
            SimServant::new(355, 0).with_hp(15_000, 15_000),
        ],
        11,
    );
    env_solemn.hand_colors = [1, 2, 0, 1, 2];
    env_solemn.hand_groups = [0, 0, 1, 2, 2];
    env_solemn.execute_cards("712", 0);
    assert!(
        env_solemn.party[0].solemn_def_turns > 0 && env_solemn.party[1].solemn_def_turns > 0,
        "Castoria NP must grant solemn_def_turns to all living allies"
    );
    env_solemn.finish_turn_phase();
    assert!(
        !env_solemn.is_defeated() && env_solemn.party[0].hp == 14_000,
        "Solemn Defense must survive T1 Pierce-Invuln nuke at full HP"
    );

    // 2. Policy check: Castoria starts at 50% NP on T1 vs Goetia (100% NP resist 3T +
    //    pierce_nuke_this_turn). With ZERO hardcoded quest rules, LookaheadPolicy must
    //    charge Castoria to >=100% NP via her skills and fire her NP ('7') on T1!
    let mut env_policy = BattleSimEnv::new(
        quest_nuke,
        [
            SimServant::new(418, 100)
                .with_hp(14_000, 14_000)
                .with_skill_cd([5, 5, 5])
                .with_runtime(ServantRuntimeStats {
                    real_atk: Some(15_000),
                    np_level: Some(5),
                    ..Default::default()
                }),
            SimServant::new(284, 50)
                .with_hp(13_000, 13_000)
                .with_runtime(ServantRuntimeStats {
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                }),
            SimServant::new(355, 100)
                .with_hp(15_000, 15_000)
                .with_skill_cd([5, 5, 5])
                .with_runtime(ServantRuntimeStats {
                    real_atk: Some(19_687),
                    np_level: Some(5),
                    ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
                    ..Default::default()
                }),
        ],
        11,
    );
    env_policy.hand_colors = [2, 1, 2, 1, 0];
    env_policy.hand_groups = [0, 1, 2, 2, 0];
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&env_policy, 1);
    let acts = policy.skill_actions(&env_policy);
    for &act in &acts {
        env_policy.apply_skill_action(act);
    }
    assert!(
        env_policy.party[1].np >= 100,
        "LookaheadPolicy should charge Castoria (#284) to >=100% NP on T1 Pierce-Nuke; np={} acts={acts:?}",
        env_policy.party[1].np
    );
    let keys = policy.select_cards(&env_policy);
    let top3: String = keys.chars().take(3).collect();
    assert!(
        top3.contains('7'),
        "LookaheadPolicy should fire Castoria NP ('7') to block T1 Pierce-Nuke; got top3={top3}"
    );
    assert!(
        !top3.contains('6') && !top3.contains('8'),
        "Under 100% NP resist, LookaheadPolicy should skip attacking NPs ('6'/'8') while firing Castoria NP ('7'); got top3={top3}"
    );
}

#[test]
fn castoria_solemn_defense_oc_chain_scales_hits_and_prefers_trailing_np_chain() {
    let quest = SimQuest {
        name: "对肃正防御OC连锁次数校验".into(),
        waves: vec![vec![
            SimEnemy::new("盖提亚", crate::skill_effects::CLASS_BEAST_I, 1_500_000, 4)
                .with_np_resist(100, 3)
                .with_pierce_nuke_this_turn(true),
        ]],
    };
    let make_env = || {
        let mut env = BattleSimEnv::new(
            quest.clone(),
            [
                SimServant::new(150, 100).with_hp(14_000, 14_000), // 梅林
                SimServant::new(284, 100).with_hp(13_000, 13_000), // C呆
                SimServant::new(440, 100).with_hp(16_000, 16_000), // 莉莉丝
            ],
            11,
        );
        env.hand_colors = [0, 0, 2, 1, 0];
        env.hand_groups = [0, 1, 2, 2, 0];
        env
    };

    // 1. Solo Castoria NP (OC1): grants 1 hit of Solemn Defense -> blocks 1st hit, takes damage on 2nd.
    let mut env_oc1 = make_env();
    env_oc1.execute_cards("712", 0);
    assert_eq!(env_oc1.party[2].solemn_def_hits, 1);
    env_oc1.finish_turn_phase(); // T1 Pierce-Nuke consumes the 1st hit
    assert_eq!(env_oc1.party[2].hp, 16_000);
    assert_eq!(env_oc1.party[2].solemn_def_hits, 0);

    // 2. Merlin NP -> Castoria NP (OC2): grants 2 hits of Solemn Defense -> survives T1 nuke with 1 hit left!
    let mut env_oc2 = make_env();
    env_oc2.execute_cards("672", 0);
    assert_eq!(env_oc2.party[2].solemn_def_hits, 2);
    env_oc2.finish_turn_phase(); // T1 Pierce-Nuke consumes 1 of 2 hits
    assert_eq!(env_oc2.party[2].hp, 16_000);
    assert_eq!(env_oc2.party[2].solemn_def_hits, 1);

    // 3. 3-NP Chain (6-8-7 -> OC3): grants 3 hits of Solemn Defense.
    let mut env_oc3 = make_env();
    env_oc3.execute_cards("687", 0);
    assert_eq!(env_oc3.party[2].solemn_def_hits, 3);

    // 4. Any preceding NP can raise OC. Replay the actual policy decision.
    let mut selected = make_env();
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&selected, 1);
    let cards: String = policy.select_cards(&selected).chars().take(3).collect();
    selected.execute_cards(&cards, 0);
    assert!(selected.party[2].solemn_def_hits >= 2, "expected OC2+ from {cards}");
    selected.finish_turn_phase();
    assert_eq!(selected.party[2].hp, 16_000);
    assert!(selected.party[2].solemn_def_hits >= 1);

    // 5. Reverse the same pair as case 2. OC depends on order, not just NP count.
    let mut reversed = make_env();
    reversed.execute_cards("762", 0);
    assert_eq!(reversed.total_nps_cast, 2);
    assert_eq!(reversed.party[2].solemn_def_hits, 1);
    reversed.finish_turn_phase();
    assert_eq!(reversed.party[2].solemn_def_hits, 0);
}

#[test]
fn search_budget_excludes_slow_vision_ocr_latency() {
    // Reproduces live logs where 9 synchronous Vision OCR calls inside `BattleSimEnv::from_vision()`
    // took >=180ms and prematurely exhausted `SEARCH_BUDGET_MS` before Depth 2 could even run.
    use std::cell::Cell;
    use std::time::Duration;

    struct SlowOcrVision {
        inner: BattleSimEnv,
        slept: Cell<bool>,
    }
    impl BattleVision for SlowOcrVision {
        fn get_stage(&self) -> i32 { self.inner.get_stage() }
        fn get_stage_total(&self) -> i32 { self.inner.get_stage_total() }
        fn get_field_servant(&self, pos: usize) -> i32 { self.inner.get_field_servant(pos) }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            self.inner.get_field_servant_runtime(pos)
        }
        fn get_enemy_hp(&self, pos: usize) -> i32 {
            if pos == 0 && !self.slept.replace(true) {
                std::thread::sleep(Duration::from_millis(200));
            }
            self.inner.get_enemy_hp(pos)
        }
        fn get_enemy_np(&self, pos: usize) -> (i32, i32) { self.inner.get_enemy_np(pos) }
        fn get_enemy_break_bars(&self, pos: usize) -> u8 { self.inner.get_enemy_break_bars(pos) }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> { self.inner.get_enemy_class(pos) }
        fn get_field_servant_np(&self, pos: usize) -> i32 { self.inner.get_field_servant_np(pos) }
        fn get_field_servant_hp(&self, pos: usize) -> i32 { self.inner.get_field_servant_hp(pos) }
        fn is_skill_ready(&self, servant: usize, skill: usize) -> bool {
            self.inner.is_skill_ready(servant, skill)
        }
        fn is_hougu_ready(&self) -> [bool; 3] { self.inner.is_hougu_ready() }
        fn get_card_color(&self) -> [i32; 5] { self.inner.get_card_color() }
        fn get_card_groups(&self) -> [usize; 5] { self.inner.get_card_groups() }
        fn get_card_critical_rate(&self) -> [i32; 5] { self.inner.get_card_critical_rate() }
    }

    let quest = SimQuest {
        name: "慢OCR预算解耦校验".into(),
        waves: vec![vec![SimEnemy::new("Boss", 9, 340_000, 4)]],
    };
    let mut olga = SimServant::new(444, 100);
    olga.runtime = ServantRuntimeStats {
        real_atk: Some(15_000),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        skill_form: 0,
        ..Default::default()
    };
    let mut env = BattleSimEnv::new(
        quest,
        [SimServant::new(284, 0), SimServant::new(0, 0), olga],
        11,
    );
    env.party[0].skill_cd = [5, 5, 5];

    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&env, 1);
    let slow_vision = SlowOcrVision {
        inner: env,
        slept: Cell::new(false),
    };
    let actions = policy.skill_actions(&slow_vision);
    let s3_pos = actions.iter().position(|a| a.servant == 2 && a.skill == 2);
    let s2_pos = actions.iter().position(|a| a.servant == 2 && a.skill == 1);
    assert!(
        s3_pos.is_some() && s2_pos.is_some() && s3_pos.unwrap() < s2_pos.unwrap(),
        "200ms Vision OCR delay must not truncate Beam Search at Depth 1; got={actions:?}"
    );
    assert!(
        policy.last_vision_ms >= 190.0,
        "expected recorded OCR/vision latency >=190ms, got {:.1}ms",
        policy.last_vision_ms
    );
    let report = policy.eval_report().unwrap_or_default();
    assert!(
        report.contains("ocr="),
        "eval_report should expose separated ocr= timing when slow: {report}"
    );
}

#[test]
fn atomic_search_winner_is_never_pruned_back_to_slower_save_all() {
    // Reproduces live log [L104302]: Minotaur W2/1 119,067 HP + 1 break bar with
    // [150 Merlin, 284 Castoria, 309 Morgan] at np=[79, 100, 49], cd=[[0,0,0],[5,0,0],[4,0,6]].
    // Previously, `search_atomic_skill_plan` found a ~2.5T plan vs SaveAll ~3.7T, and legacy
    // `prune_redundant_actions` (running mismatched greedy `evaluate_candidate`) deleted the
    // winning skill back to `SaveAll`.
    let quest = SimQuest {
        name: "L104302 防反剪回归".into(),
        waves: vec![vec![
            SimEnemy::new("弥诺陶洛斯", 7, 119_067, 5).with_break_bars(1),
        ]],
    };
    let mut merlin = SimServant::new(150, 79).with_hp(14_559, 14_559);
    merlin.runtime.real_atk = Some(11_106);
    let mut castoria = SimServant::new(284, 100)
        .with_hp(14_426, 14_426)
        .with_skill_cd([5, 0, 0]);
    castoria.runtime = ServantRuntimeStats {
        real_atk: Some(11_860),
        np_level: Some(1),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    };
    let mut morgan = SimServant::new(309, 49)
        .with_hp(17_173, 17_173)
        .with_skill_cd([4, 0, 6]);
    morgan.runtime = ServantRuntimeStats {
        real_atk: Some(19_830),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
        ..Default::default()
    };
    let mut env = BattleSimEnv::new(quest, [merlin, castoria, morgan], 11)
        .with_mystic_code(Some((50, 10)))
        .with_master_skill_cd([0, 9, 0]);
    env.hand_colors = [0, 2, 1, 0, 0];
    env.hand_groups = [1, 2, 1, 2, 2];
    env.hand_crit = [2, 2, 2, 1, 10];
    env.facecard_dmg_scales = [1.39, 1.19, 1.17];
    env.np_dmg_scales = [1.0, 1.0, 1.70];

    let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    let best_in_evals = policy
        .last_evals()
        .iter().rev()
        .max_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(Ordering::Equal))
        .expect("expected non-empty finalist evals");
    assert_eq!(
        policy.chosen_label(),
        best_in_evals.actions_label,
        "chosen plan must exactly match the search winner without post-hoc legacy pruning; evals={:?}",
        policy.last_evals()
    );
    assert!(
        !actions.is_empty(),
        "L104302 must spend skills instead of reverting to SaveAll; evals={:?}",
        policy.last_evals()
    );
}

#[test]
fn noop_pruning_and_lossless_por_eliminate_redundant_actions() {
    let quest = SimQuest {
        name: "POR与无变更剪枝校验".into(),
        waves: vec![vec![SimEnemy::new("Boss", 1, 200_000, 4)]],
    };
    // 1. Full-HP heal (Chaldea M1) must be pruned as physical no-op; injured heal must NOT.
    let full_env = BattleSimEnv::new(
        quest.clone(),
        [
            SimServant::new(2, 300).with_hp(14_000, 14_000),
            SimServant::new(284, 300).with_hp(14_000, 14_000),
            SimServant::new(355, 300).with_hp(14_000, 14_000),
        ],
        11,
    )
    .with_mystic_code(Some((1, 10)));
    let mut after_full_heal = full_env.clone();
    after_full_heal.apply_skill_action(SkillAction::master(0, 1));
    assert!(
        is_physical_noop(&full_env, &after_full_heal),
        "full-HP Chaldea M1 heal must be pruned as physical no-op"
    );

    let mut injured_env = full_env.clone();
    injured_env.party[0].hp = 9_000;
    let mut after_injured_heal = injured_env.clone();
    after_injured_heal.apply_skill_action(SkillAction::master(0, 1));
    assert!(
        !is_physical_noop(&injured_env, &after_injured_heal),
        "injured-ally heal must NOT be pruned"
    );

    // 2. Association S2 only charges NP. Check the same skill at and below cap.
    let mut charge = full_env.clone().with_mystic_code(Some((30, 10)));
    for (start, end, noop) in [(300, 300, true), (280, 300, false)] {
        charge.party[2].np = start;
        let mut after = charge.clone();
        after.apply_skill_action(SkillAction::master(1, 3));
        assert_eq!(after.total_skills_cast, 1);
        assert_eq!(after.party[2].np, end);
        assert_eq!(is_physical_noop(&charge, &after), noop);
    }

    // Ibuki S3 also changes star distribution, even at the NP cap.
    let mut after_overflow_np = full_env.clone();
    after_overflow_np.apply_skill_action(SkillAction::servant(2, 2, 0));
    assert_eq!(after_overflow_np.party[2].np, 300);
    assert!(after_overflow_np.party[2].buffs.iter().any(|b| b.star_weight != [0; 3]));
    assert!(!is_physical_noop(&full_env, &after_overflow_np));

    // 3. Atlas M3 (CD-2) on a servant with all CDs = 0 is a no-op; with CD = 5 is NOT.
    let atlas_env = BattleSimEnv::new(
        quest.clone(),
        [
            SimServant::new(2, 0).with_skill_cd([0, 0, 0]),
            SimServant::new(284, 0),
            SimServant::new(0, 0),
        ],
        11,
    )
    .with_mystic_code(Some((40, 10)));
    let mut after_noop_cd = atlas_env.clone();
    after_noop_cd.apply_skill_action(SkillAction::master(2, 1));
    assert!(
        is_physical_noop(&atlas_env, &after_noop_cd),
        "Atlas M3 CD-2 when all skills are at CD=0 must be pruned as no-op"
    );

    let mut cd_env = atlas_env.clone();
    cd_env.party[0].skill_cd[0] = 5;
    let mut after_active_cd = cd_env.clone();
    after_active_cd.apply_skill_action(SkillAction::master(2, 1));
    assert!(
        !is_physical_noop(&cd_env, &after_active_cd),
        "Atlas M3 CD-2 reducing CD 5->3 must NOT be pruned"
    );
    assert!(has_cd_reduction_delta(&cd_env, &after_active_cd));

    // 4. Lossless POR classification & OC label formatting.
    let oc_env = BattleSimEnv::new(
        quest.clone(),
        [
            SimServant::new(2, 0),   // Artoria S1: pure commutative ATK buff
            SimServant::new(284, 0), // Castoria S1: party NP + ATK
            SimServant::new(444, 100), // Olga S3: drains_self_np + np_cost=100
        ],
        11,
    )
    .with_backline(vec![SimServant::new(314, 0)])
    .with_mystic_code(Some((20, 10)));
    assert!(
        !is_order_sensitive(&oc_env, SkillAction::servant(0, 0, 0)),
        "Artoria S1 pure ATK buff is commutative"
    );
    assert!(
        is_order_sensitive(&oc_env, SkillAction::servant(1, 0, 0)),
        "Castoria S1 NP charge is order-sensitive while ready NP-draining Olga S3 is on field"
    );
    assert!(
        is_order_sensitive(&oc_env, SkillAction::servant(2, 2, 0)),
        "Olga S3 drains_self_np is order-sensitive"
    );
    assert!(
        is_order_sensitive(&oc_env, SkillAction::order_change(2, 1, 0)),
        "OrderChange is order-sensitive"
    );
    assert_eq!(
        format_atomic_actions(&[SkillAction::order_change(2, 1, 0)]),
        "OC(F2<->B1)"
    );
    // Once Olga S3 goes on CD, Castoria S1 NP charge becomes commutative!
    let mut no_drain_env = oc_env.clone();
    no_drain_env.party[2].skill_cd[2] = 7;
    assert!(
        !is_order_sensitive(&no_drain_env, SkillAction::servant(1, 0, 0)),
        "Castoria S1 becomes commutative once no ready NP-draining skill remains"
    );
}

#[test]
fn lookahead_discovers_order_change_1t_clear_with_backline_charger() {
    // Frontline Artoria (#2, Saber) is at 50% NP with all frontline skills on CD;
    // Backline Koyanskaya (#314) has ready S1 (+50% NP) and S3 (+50% Buster).
    // With Chaldea Combat Uniform (20, Lv10), LookaheadPolicy must autonomously discover
    // `OrderChange -> Koyanskaya S1(T1)` to bring Artoria to 100% NP and 1-turn clear the Lancer Boss!
    let quest = SimQuest {
        name: "换人拉后排充能1T斩杀".into(),
        waves: vec![vec![SimEnemy::new("LancerBoss", 3, 95_000, 4)]],
    };
    let mut artoria = SimServant::new(2, 50).with_skill_cd([5, 5, 5]);
    artoria.runtime = ServantRuntimeStats {
        real_atk: Some(13_500),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    };
    let front_sup1 = SimServant::new(284, 0).with_skill_cd([5, 5, 5]);
    let front_sup2 = SimServant::new(150, 0).with_skill_cd([5, 5, 5]);
    let back_koyan = SimServant::new(314, 0).with_runtime(ServantRuntimeStats {
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });

    let env = BattleSimEnv::new(quest, [artoria, front_sup1, front_sup2], 11)
        .with_backline(vec![back_koyan])
        .with_mystic_code(Some((20, 10)));

    let legal = legal_atomic_actions(&env, true);
    assert!(
        legal.iter().any(|a| a.kind == SkillKind::OrderChange),
        "legal_atomic_actions must expose OrderChange when backline is non-empty"
    );

    let mut policy = LookaheadPolicy::new()
        .with_auto_master_skill(true)
        .with_rollout_seeds(2);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    let oc_pos = actions.iter().position(|a| a.kind == SkillKind::OrderChange);
    assert!(
        oc_pos.is_some(),
        "LookaheadPolicy should autonomously discover OrderChange to pull backline Koyanskaya: actions={actions:?} evals={:?}",
        policy.last_evals()
    );
    let swapped_slot = actions[oc_pos.unwrap()].swap.unwrap().0;
    let charge_after_oc = actions[oc_pos.unwrap() + 1..]
        .iter()
        .any(|a| a.kind == SkillKind::Servant && a.servant == swapped_slot && a.skill == 0 && a.target == 1);
    assert!(
        charge_after_oc,
        "After OrderChange into slot {}, Koyanskaya S1(+50% NP) must target Artoria (T1): actions={actions:?}",
        swapped_slot + 1
    );
    assert!(
        policy.chosen_label().contains("OC(F"),
        "chosen_label should format OrderChange cleanly: {}",
        policy.chosen_label()
    );
}

#[test]
fn min_roll_lethal_prevents_gambling_line() {
    // Measure Artoria (#2) unbuffed 1T Expected (1.0x) vs MinRoll (0.9x) damage on a Lancer Boss,
    // then place Boss HP strictly between 0.90x and 1.00x (e.g. 95% of Expected damage).
    // - Expected mode (`verify_min_roll = false`) clears in 1T with `SaveAll` (gambling on >= 0.95 roll).
    // - MinRoll mode (`verify_min_roll = true`) detects the 0.90x shortfall and casts Artoria's
    //   damage buff to guarantee 100% 1T lethal even on the worst 0.90x roll!
    let make_env = |boss_hp: i32| {
        let mut artoria = SimServant::new(2, 100).with_skill_cd([0, 0, 5]);
        artoria.runtime = ServantRuntimeStats {
            real_atk: Some(12_000),
            np_level: Some(2),
            skill_levels: Some([10, 10, 10]),
            ..Default::default()
        };
        let mut env = BattleSimEnv::new(
            SimQuest {
                name: "0.9x斩杀下限校验".into(),
                waves: vec![vec![SimEnemy::new("LancerBoss", 3, boss_hp, 4)]],
            },
            [
                artoria,
                SimServant::new(284, 0).with_skill_cd([5, 5, 5]),
                SimServant::new(150, 0).with_skill_cd([5, 5, 5]),
            ],
            11,
        );
        env.hand_colors = [2, 0, 1, 0, 0];
        env.hand_groups = [0, 1, 2, 1, 2];
        env.hand_crit = [0; 5];
        env
    };

    // Measure exact unbuffed Turn-1 Expected damage (using <300k HP so card selection matches burst hand).
    let mut probe_exp = make_env(150_000);
    let mut hp_pol = HeuristicPolicy::new();
    hp_pol.begin_turn(&probe_exp, 1);
    let probe_keys = hp_pol.select_cards(&probe_exp);
    probe_exp.step_turn_with_actions(Vec::new(), &probe_keys, 0);
    let unbuffed_exp_dmg = 150_000 - probe_exp.current_enemies()[0].hp;
    // Set boss HP at 95% of unbuffed Expected damage: 1.0x clears, 0.9x leaves ~5% HP!
    let borderline_hp = ((unbuffed_exp_dmg as f64) * 0.95) as i32;

    let env = make_env(borderline_hp);
    let mut pol_exp = LookaheadPolicy::new()
        .with_rollout_seeds(2)
        .with_verify_min_roll(false);
    pol_exp.begin_turn(&env, 1);
    let acts_exp = pol_exp.skill_actions(&env);
    assert!(
        acts_exp.is_empty(),
        "Expected (1.0x) mode should consider unbuffed SaveAll sufficient for borderline HP={borderline_hp} (exp_dmg={unbuffed_exp_dmg}), got {acts_exp:?}"
    );

    let mut pol_min = LookaheadPolicy::new()
        .with_rollout_seeds(2)
        .with_verify_min_roll(true);
    pol_min.begin_turn(&env, 1);
    let acts_min = pol_min.skill_actions(&env);
    assert!(
        !acts_min.is_empty(),
        "MinRoll (0.9x) verification must reject gambling SaveAll at HP={borderline_hp} (0.9x={} < {borderline_hp}) and cast a buff skill; evals={:?}",
        (unbuffed_exp_dmg as f64 * 0.9) as i32,
        pol_min.last_evals()
    );
}

#[test]
fn reproduces_l109436_and_l109485_min_roll_and_six_seed_tied_progress_prevent_false_save_all() {
    // Reproduces real log [L109485] & [L109436]: [150 Merlin, 284 Castoria, 444 U-Olga (Form 0)]
    // vs Wave 3 Lancer Leonidas.
    let make_party = |nps: [i32; 3], cds: [[u8; 3]; 3]| {
        let mut merlin = SimServant::new(150, nps[0]).with_skill_cd(cds[0]);
        merlin.runtime.real_atk = Some(11_500);
        merlin.runtime.skill_levels = Some([10, 10, 10]);
        let mut castoria = SimServant::new(284, nps[1]).with_skill_cd(cds[1]);
        castoria.runtime.real_atk = Some(11_500);
        castoria.runtime.skill_levels = Some([10, 10, 10]);
        let mut olga = SimServant::new(444, nps[2]).with_skill_cd(cds[2]);
        olga.runtime = ServantRuntimeStats {
            real_atk: Some(16_500),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
            skill_form: 0,
            ..Default::default()
        };
        [merlin, castoria, olga]
    };

    // Part A (L109485): Boss 145,085 HP, np=[100, 92, 129], cd=[[0,0,0],[0,0,0],[4,0,0]],
    // hand=[A,A,A,A,A] groups=[0,0,2,2,1]. Under MinRoll (0.9x) with unpoisoned 1.0x calibration,
    // Lookahead must stack enough buffs (e.g. Merlin S3 Buster up / ATK buffs) to guarantee 0.90x 1T kill
    // AND emit calibrated 1.00x `sim_expected_*` predictions on `TurnPlanSummary`.
    let mut env_a = BattleSimEnv::new(
        SimQuest {
            name: "L109485 W3 Boss".into(),
            waves: vec![vec![SimEnemy::new("列奥尼达", 3, 145_085, 4)]],
        },
        make_party([100, 92, 129], [[0, 0, 0], [0, 0, 0], [4, 0, 0]]),
        11,
    );
    env_a.hand_colors = [0, 0, 0, 0, 0];
    env_a.hand_groups = [0, 0, 2, 2, 1];
    env_a.hand_crit = [0; 5];

    let mut pol_a = LookaheadPolicy::new().with_verify_min_roll(true);
    pol_a.begin_turn(&env_a, 1);
    let acts_a = pol_a.skill_actions(&env_a);
    assert!(
        !acts_a.is_empty(),
        "L109485 must cast buffs instead of SaveAll; evals={:?}",
        pol_a.last_evals()
    );
    let mut verify_env = env_a.clone().with_roll_mode(DamageRollMode::MinRoll);
    for act in &acts_a {
        verify_env.apply_skill_action(*act);
    }
    let keys_a = pol_a.select_cards(&verify_env);
    eprintln!("RELEASE_CHECK report={:?} acts={acts_a:?} keys={keys_a}", pol_a.eval_report());
    let summary_a = pol_a.plan_summary().expect("TurnPlanSummary");
    assert!(
        summary_a.sim_expected_raw_dmg >= summary_a.sim_expected_eff_dmg && summary_a.sim_expected_eff_dmg > 100_000,
        "select_cards must populate 1.00x BattleSimEnv expected dmg for calibration: {summary_a:?}"
    );
    verify_env.execute_cards(&keys_a, pol_a.target());
    verify_env.finish_turn_phase();
    assert!(
        verify_env.is_cleared(),
        "L109485 under verify_min_roll=true must achieve guaranteed 0.90x 1T clear; acts={acts_a:?} keys={keys_a} rem_hp={} report={:?} summary={summary_a:?} nps=[{},{},{}]",
        verify_env.get_enemy_hp(0),
        pol_a.eval_report(),
        verify_env.party[0].np,
        verify_env.party[1].np,
        verify_env.party[2].np
    );

    // Part B (L109436): Boss 181,933 HP, np=[95, 86, 98], 8 skills ready (cd=[[0,0,0],[0,0,0],[5,0,0]]),
    // hand=[A,A,A,A,A] groups=[0,0,1,1,2]. Even when SaveAll ties on fast_k=2, 6-seed tied-progress
    // finalist verification must evaluate buffered burst lines and NOT return empty SaveAll with 1 finalist.
    let mut env_b = BattleSimEnv::new(
        SimQuest {
            name: "L109436 W3 Boss".into(),
            waves: vec![vec![SimEnemy::new("列奥尼达", 3, 181_933, 4)]],
        },
        make_party([95, 86, 98], [[0, 0, 0], [0, 0, 0], [5, 0, 0]]),
        11,
    );
    env_b.hand_colors = [0, 0, 0, 0, 0];
    env_b.hand_groups = [0, 0, 1, 1, 2];
    env_b.hand_crit = [0; 5];

    let mut pol_b = LookaheadPolicy::new().with_verify_min_roll(true);
    pol_b.begin_turn(&env_b, 1);
    let acts_b = pol_b.skill_actions(&env_b);
    let evals_b = pol_b.last_evals();
    assert!(
        evals_b.len() >= 2,
        "L109436 6-seed finalist pool must include tied-progress skill candidates alongside SaveAll; evals={evals_b:?}"
    );
    assert!(
        !acts_b.is_empty(),
        "L109436 with 8 ready skills & np=[95,86,98] vs 181k Boss must cast skills to clear faster/reliably; evals={evals_b:?}"
    );
}

#[test]
fn select_cards_fires_ready_np_on_two_turn_boss_instead_of_procrastinating_t2059() {
    // Reproduces live log [T2059] & [T2106]: W3/1 Lancer Cu Chulainn with [150 Merlin, 284 Castoria,
    // 444 U-Olga (UnBeast 1.0x vs Lancer, 300% NP)] and all 5 cards locked to Olga Buster (`crit=[0; 5]`).
    // 1. At 132,000 HP (true 2T clear under 1.0x UnBeast & 0.90x MinRoll: both `'812'` (~118.7k T0 +
    //    ~13.3k T1) and `'123'` (~56.7k T0 + ~78.2k buffed NP T1) clear in 2T using 1 total NP),
    //    firing Olga NP ('8') on Turn 0 delivers far higher Turn-0 progress -> select_cards MUST
    //    fire '8' instead of procrastinating to `123`.
    // 2. At 18,272 HP (1T facecard clear), 0-NP facecards use fewer total NPs (0 vs 1) ->
    //    select_cards MUST still conserve '8'.
    let make_env = |boss_hp: i32| {
        let mut merlin = SimServant::new(150, 100).with_skill_cd([1, 7, 4]);
        merlin.runtime.real_atk = Some(11_484);
        let mut castoria = SimServant::new(284, 7).with_skill_cd([3, 3, 4]);
        castoria.runtime.real_atk = Some(11_860);
        let mut olga = SimServant::new(444, 300).with_skill_cd([7, 6, 4]);
        olga.runtime = ServantRuntimeStats {
            real_atk: Some(17_896),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
            skill_form: 0,
            ..Default::default()
        };
        let mut env = BattleSimEnv::new(
            SimQuest {
                name: "T2059 防宝具拖延回归".into(),
                waves: vec![vec![SimEnemy::new("库·丘林", 3, boss_hp, 4)]],
            },
            [merlin, castoria, olga],
            11,
        );
        env.hand_colors = [2, 2, 2, 2, 2];
        env.hand_groups = [2, 2, 2, 2, 2];
        env.hand_crit = [0, 0, 0, 0, 0];
        env
    };

    // Case 1: 132,000 HP 2T Boss -> must fire Olga NP ('8') now instead of procrastinating to Turn 2.
    let env_boss = make_env(132_000);
    let mut pol_boss = LookaheadPolicy::new().with_verify_min_roll(true);
    pol_boss.begin_turn(&env_boss, 6);
    let keys_boss = pol_boss.select_cards(&env_boss);
    let top3_boss: String = keys_boss.chars().take(3).collect();
    assert!(
        top3_boss.contains('8'),
        "T2059: 300% NP Olga vs 132,000 HP 2T final Boss must fire NP ('8') instead of procrastinating to facecards; got top3={top3_boss}"
    );

    // Case 2: 18,272 HP leftover Boss -> 0-NP facecards 1T clear, must still conserve '8'.
    let env_low = make_env(18_272);
    let mut pol_low = LookaheadPolicy::new().with_verify_min_roll(true);
    pol_low.begin_turn(&env_low, 7);
    let keys_low = pol_low.select_cards(&env_low);
    let top3_low: String = keys_low.chars().take(3).collect();
    assert!(
        !top3_low.contains('8'),
        "T2106: 18,272 HP leftover Boss should still clear with 0-NP facecards without wasting '8'; got top3={top3_low}"
    );
}

#[test]
fn por_orders_np_charges_before_damage_buffs_and_exempts_uncharged_dps_in_prescreen() {
    use super::action_space::{canonical_por_key, is_uncharged_np_buff_target};

    // Reproduces live log [T130]: [150 Merlin, 284 Castoria, 444 U-Olga], np=[65, 70, 20],
    // W2/1 hp=[100026, 300647]. Before charging, #444 is at 20% NP while Castoria has a support NP.
    let quest = SimQuest {
        name: "T130 POR充能顺序校验".into(),
        waves: vec![vec![
            SimEnemy::new("敌人A", 3, 100_026, 4),
            SimEnemy::new("敌人B", 3, 300_647, 4),
        ]],
    };
    let party = [
        SimServant::new(150, 65).with_skill_cd([0, 0, 0]),
        SimServant::new(284, 70).with_skill_cd([0, 0, 0]),
        SimServant::new(444, 20).with_skill_cd([6, 6, 0]),
    ];
    let env = BattleSimEnv::new(quest, party, 7);

    // 1. Canonical POR key puts Castoria's NP charges (Slot 1) strictly BEFORE Merlin's S1-3 (Slot 0),
    //    so charging #444 to 100% NP never locks out S1-3(T3)!
    let s1_3_t3 = SkillAction::servant(0, 2, 3);
    let s2_1 = SkillAction::servant(1, 0, 0);
    let s2_2_t3 = SkillAction::servant(1, 1, 3);
    assert!(canonical_por_key(&env, s2_1) < canonical_por_key(&env, s1_3_t3));
    assert!(canonical_por_key(&env, s2_2_t3) < canonical_por_key(&env, s1_3_t3));

    // 2. Turn-0 pre-screen exempts S1-3(T3) (uncharged Buster AoE DPS #444) while NOT exempting
    //    S1-3(T2) (Castoria, support NP) or S1-3(T1) (Merlin, support NP).
    assert!(is_uncharged_np_buff_target(&env, s1_3_t3));
    assert!(!is_uncharged_np_buff_target(&env, SkillAction::servant(0, 2, 2)));
    assert!(!is_uncharged_np_buff_target(&env, SkillAction::servant(0, 2, 1)));
}

#[test]
fn lookahead_discovers_drain_refill_burst_chain_on_high_threat_boss() {
    use crate::skill_effects::TRAIT_THREAT_TO_HUMANITY;

    // Reproduces 20261209_094055_manual T1: Merlin (NP1) + Castoria (NP1) + Lv.120 NP5 U-Olga (#444)
    // vs 1,803,370 HP Berserker Boss with Threat to Humanity.
    let mut boss = SimEnemy::new("魔神的幻影", 7, 1_803_370, 5);
    boss.traits = TRAIT_THREAT_TO_HUMANITY;
    let quest = SimQuest {
        name: "高威胁狂阶Boss验证".into(),
        waves: vec![vec![boss]],
    };
    let merlin = SimServant::new(150, 50).with_runtime(ServantRuntimeStats {
        real_atk: Some(11_484),
        np_level: Some(1),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });
    let castoria = SimServant::new(284, 50).with_runtime(ServantRuntimeStats {
        real_atk: Some(11_860),
        np_level: Some(1),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });
    let olga = SimServant::new(444, 20).with_runtime(ServantRuntimeStats {
        real_atk: Some(16_896),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });
    let env = BattleSimEnv::new(quest, [merlin, castoria, olga], 42);

    let mut policy = LookaheadPolicy::new();
    policy.begin_turn(&env, 1);
    let mut sim = env.clone();
    let cast = policy.skill_actions(&sim);
    for &act in &cast {
        sim.apply_skill_action(act);
    }
    let cards = policy.select_cards(&sim);

    let s3_3_pos = cast
        .iter()
        .position(|a| a.kind == SkillKind::Servant && a.servant == 2 && a.skill == 2);
    let s3_2_pos = cast
        .iter()
        .position(|a| a.kind == SkillKind::Servant && a.servant == 2 && a.skill == 1);
    assert!(
        matches!((s3_3_pos, s3_2_pos), (Some(p3), Some(p2)) if p3 < p2),
        "Lookahead must cast S3-3 (NP drain) strictly BEFORE S3-2 (+300% NP refill); got {cast:?}"
    );
    assert!(
        sim.party[2].np >= 100 && cards.chars().take(3).any(|c| c == '8'),
        "Lookahead must fire U-Olga NP ('8') after S3-3 -> S3-2; np={}, cards={cards}",
        sim.party[2].np
    );
}

#[test]
fn select_cards_evaluates_all_three_ready_nps_and_logs_top3_and_replan_label() {
    use crate::skill_effects::TRAIT_THREAT_TO_HUMANITY;

    // Reproduces Dec 9 15:27 [T044]: Merlin + Castoria + Lv120 NP5 ATK 18,531 U-Olga (#444)
    // vs 1,803,370 HP Threat-to-Humanity Berserker Boss with all 3 NPs ready ([100, 100, 300]),
    // all 5 facecards locked to U-Olga with 100% crit.
    let mut boss = SimEnemy::new("魔神的幻影", 7, 1_803_370, 5);
    boss.traits = TRAIT_THREAT_TO_HUMANITY;
    let quest = SimQuest {
        name: "三宝具就绪与重规划标签验证".into(),
        waves: vec![vec![boss]],
    };
    let merlin = SimServant::new(150, 80)
        .with_skill_cd([0, 7, 0])
        .with_runtime(ServantRuntimeStats {
            real_atk: Some(11_484),
            np_level: Some(1),
            skill_levels: Some([10, 10, 10]),
            ..Default::default()
        });
    let castoria = SimServant::new(284, 80)
        .with_skill_cd([5, 5, 5])
        .with_runtime(ServantRuntimeStats {
            real_atk: Some(11_860),
            np_level: Some(1),
            skill_levels: Some([10, 10, 10]),
            ..Default::default()
        });
    let olga = SimServant::new(444, 300)
        .with_skill_cd([0, 7, 7])
        .with_runtime(ServantRuntimeStats {
            real_atk: Some(18_531),
            np_level: Some(5),
            skill_levels: Some([10, 10, 10]),
            ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
            ..Default::default()
        });

    let mut env = BattleSimEnv::new(quest, [merlin, castoria, olga], 11);
    env.hand_colors = [2, 1, 2, 0, 0];
    env.hand_groups = [2, 2, 2, 2, 2];
    env.hand_crit = [10, 10, 10, 10, 10];

    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&env, 1);

    // 1. Simulate initial skill cast + same-turn `replan_skills`: chosen_label must append, not overwrite.
    let acts1 = policy.skill_actions(&env);
    for &act in &acts1 {
        env.apply_skill_action(act);
    }
    let label_after_first = policy.chosen_label().to_string();
    // Unlock one additional skill to trigger a second same-turn `skill_actions` (replan_skills).
    env.party[1].skill_cd[2] = 0;
    let acts2 = policy.skill_actions(&env);
    for &act in &acts2 {
        env.apply_skill_action(act);
    }
    if !acts1.is_empty() && !acts2.is_empty() {
        assert!(
            policy.chosen_label().starts_with(&label_after_first)
                && policy.chosen_label().len() > label_after_first.len(),
            "same-turn replan_skills must append to chosen_label rather than overwriting: first={label_after_first}, now={}",
            policy.chosen_label()
        );
    }

    // 2. Ensure all 3 NPs are ready ([100, 100, 300]) and run Phase-2 select_cards.
    env.party[0].np = 100;
    env.party[1].np = 100;
    env.party[2].np = 300;
    let keys = policy.select_cards(&env);
    let top3: String = keys.chars().take(3).collect();
    assert!(
        top3.contains('8'),
        "With real Lv120/NP5/ATK18531 stats and all 3 NPs ready, select_cards must include U-Olga NP ('8'); got top3={top3}, summary={:?}",
        policy.plan_summary()
    );
    let summary = policy.plan_summary().expect("TurnPlanSummary");
    assert!(
        summary.chain_label.contains("top=["),
        "plan_summary().chain_label must include Phase-2 Top-3 card evaluation diagnostics: {}",
        summary.chain_label
    );
}

#[test]
fn confirmed_skills_and_command_screen_occlusion_preserve_full_physics_state() {
    use crate::skill_effects::{TRAIT_CLASS_SEVEN, TRAIT_THREAT_TO_HUMANITY};

    // Reproduces T063/T067/T340:
    // 1. On BattleSkill screen, skills are planned and confirmed one by one via `skill_confirmed`.
    // 2. On BattleCommand screen, cards occlude skill icons (`is_skill_ready == false` for all 9)
    //    and NP OCR misreads slot 2 as `0` while `is_hougu_ready()[2] == true`.
    // `build_command_phase_env` must retain uncast skill CDs (0), reconcile NP to 300%,
    // preserve all confirmed physics buffs (self Buster, Seven Knights powermod, +2 OC),
    // and select U-Olga NP ('8') with full damage prediction.
    struct SkillPhaseVision;
    impl BattleVision for SkillPhaseVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 1_803_370 } else { 0 } }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> { if pos == 0 { Some(7) } else { None } }
        fn get_enemy_traits(&self, pos: usize) -> u64 {
            if pos == 0 { TRAIT_CLASS_SEVEN | TRAIT_THREAT_TO_HUMANITY } else { 0 }
        }
        fn get_field_servant(&self, pos: usize) -> i32 { [150, 284, 444][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            match pos {
                0 => ServantRuntimeStats {
                    real_atk: Some(11_484),
                    np_level: Some(1),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                },
                1 => ServantRuntimeStats {
                    real_atk: Some(11_860),
                    np_level: Some(1),
                    skill_levels: Some([10, 10, 10]),
                    ..Default::default()
                },
                2 => ServantRuntimeStats {
                    real_atk: Some(18_531),
                    np_level: Some(5),
                    skill_levels: Some([10, 10, 10]),
                    ce_effect: ce_passive_by_name("黑之圣杯", true).unwrap(),
                    skill_form: 0,
                    ..Default::default()
                },
                _ => ServantRuntimeStats::default(),
            }
        }
        fn get_field_servant_np(&self, pos: usize) -> i32 { [50, 50, 100][pos] }
        fn get_field_servant_hp(&self, _pos: usize) -> i32 { 16_000 }
        fn is_skill_ready(&self, _servant: usize, _skill: usize) -> bool { true }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, true] }
    }

    struct OccludedCommandVision;
    impl BattleVision for OccludedCommandVision {
        fn get_stage(&self) -> i32 { 1 }
        fn get_stage_total(&self) -> i32 { 1 }
        fn get_enemy_hp(&self, pos: usize) -> i32 { if pos == 0 { 1_803_370 } else { 0 } }
        fn get_enemy_class(&self, pos: usize) -> Option<u8> { if pos == 0 { Some(7) } else { None } }
        fn get_enemy_traits(&self, pos: usize) -> u64 {
            if pos == 0 { TRAIT_CLASS_SEVEN | TRAIT_THREAT_TO_HUMANITY } else { 0 }
        }
        fn get_field_servant(&self, pos: usize) -> i32 { [150, 284, 444][pos] }
        fn get_field_servant_runtime(&self, pos: usize) -> ServantRuntimeStats {
            SkillPhaseVision.get_field_servant_runtime(pos)
        }
        // Simulates T063 OCR misreading slot 2 NP as 0 despite pixel_ready == true.
        fn get_field_servant_np(&self, pos: usize) -> i32 { [50, 50, 0][pos] }
        fn get_field_servant_hp(&self, _pos: usize) -> i32 { 16_000 }
        // Simulates BattleCommand card occlusion: all 9 skill icons read false.
        fn is_skill_ready(&self, _servant: usize, _skill: usize) -> bool { false }
        fn is_hougu_ready(&self) -> [bool; 3] { [false, false, true] }
        fn get_card_color(&self) -> [i32; 5] { [2, 2, 0, 1, 0] }
        fn get_card_groups(&self) -> [usize; 5] { [2, 2, 2, 0, 1] }
        fn get_card_critical_rate(&self) -> [i32; 5] { [10, 10, 10, 0, 0] }
        fn get_stars(&self) -> i32 { 50 }
    }

    let mut policy = LookaheadPolicy::new().with_rollout_seeds(2);
    policy.begin_turn(&SkillPhaseVision, 1);
    let _planned = policy.skill_actions(&SkillPhaseVision);

    // Only confirmed skills advance `live_env`: S3-3 (drain 100->0), S3-2 (+300 NP, +2 OC), S1-3(T3).
    policy.skill_confirmed(SkillAction::servant(2, 2, 0));
    policy.skill_confirmed(SkillAction::servant(2, 1, 0));
    policy.skill_confirmed(SkillAction::servant(0, 2, 3));

    let cmd_env = policy.build_command_phase_env(&OccludedCommandVision);
    assert_eq!(cmd_env.party[0].skill_cd[0], 0, "uncast Merlin S1 must remain CD=0 despite command occlusion");
    assert_eq!(cmd_env.party[1].skill_cd[0], 0, "uncast Castoria S1 must remain CD=0 despite command occlusion");
    assert_eq!(cmd_env.party[2].skill_cd[0], 0, "uncast Olga S1 must remain CD=0 despite command occlusion");
    assert!(cmd_env.party[2].skill_cd[2] > 0 && cmd_env.party[2].skill_cd[1] > 0, "confirmed S3-3/S3-2 must be on CD");
    assert!(cmd_env.party[0].skill_cd[2] > 0, "confirmed S1-3 must be on CD");
    assert_eq!(
        cmd_env.party[2].np, 300,
        "reconcile_np_observation must preserve 300% NP prior when OCR misreads 0 with pixel_ready=true"
    );
    assert!(
        cmd_env.party[2].total_card_up(2) >= 100,
        "live_env must retain Merlin +50% & Olga +50% self Buster without shadow-recorder loss, got {}",
        cmd_env.party[2].total_card_up(2)
    );
    assert!(
        cmd_env.party[2].total_powermod(TRAIT_CLASS_SEVEN) >= 50,
        "live_env must retain Olga +50% Seven Knights powermod, got {}",
        cmd_env.party[2].total_powermod(TRAIT_CLASS_SEVEN)
    );
    assert!(
        cmd_env.party[2].total_oc_up() >= 2,
        "live_env must retain Olga S2 +2 OC, got {}",
        cmd_env.party[2].total_oc_up()
    );

    let keys = policy.select_cards(&OccludedCommandVision);
    let eval = |k| policy.evaluate_card_candidate(&cmd_env, k, policy.target(), 2).0;
    assert!(eval(&keys) >= eval("81234"));
    assert!(policy.pending_cards.is_none());
    let mut actual = cmd_env.clone();
    actual.roll_mode = DamageRollMode::Expected;
    actual.execute_cards("812", policy.target());
    assert!(actual.last_execute_raw_dmg > 300_000);
    // An axis may dispatch a different chain from the one just evaluated.
    policy.cards_dispatched(&OccludedCommandVision, "812", policy.target());
    let summary = policy.plan_summary().unwrap();
    assert_eq!(summary.cards, "812");
    assert_eq!(summary.sim_expected_raw_dmg, actual.last_execute_raw_dmg);
    assert_eq!(policy.pending_cards.as_ref().unwrap().party[2].np, actual.party[2].np);
}

#[test]
fn macro_eval_scores_cross_turn_skills_symmetrically_and_tracks_worst_turns() {
    let quest = SimQuest {
        name: "跨回合技能成本对称与最坏回合统计校验".into(),
        waves: vec![
            vec![SimEnemy::new("W1", 1, 30_000, 3)],
            vec![SimEnemy::new("W2", 1, 140_000, 4)],
        ],
    };
    let party = [
        SimServant::new(2, 50).with_skill_cd([0, 5, 5]),
        SimServant::new(284, 50).with_skill_cd([0, 5, 5]),
        SimServant::new(355, 100).with_skill_cd([5, 5, 5]),
    ];
    let env = BattleSimEnv::new(quest, party, 11);
    let mut policy = LookaheadPolicy::new().with_rollout_seeds(4);
    policy.begin_turn(&env, 1);

    let e_save = policy.evaluate_atomic_sequence(&env, false, &[], 4);
    let e_t0 = policy.evaluate_atomic_sequence(&env, false, &[SkillAction::servant(0, 0, 0)], 4);

    assert!(e_save.worst_turns >= 1 && e_t0.worst_turns >= 1);
    assert!(
        (e_save.worst_turns as f64) >= e_save.avg_turns - 1e-6,
        "worst_turns ({}) must be >= avg_turns ({:.2})",
        e_save.worst_turns,
        e_save.avg_turns
    );
    assert!(
        e_t0.avg_total_skills >= 1.0,
        "avg_total_skills ({:.2}) must count Turn-0 actions",
        e_t0.avg_total_skills
    );
    if e_save.win_rate > 0.0 && e_save.win_rate == e_t0.win_rate
        && e_save.avg_turns == e_t0.avg_turns && e_save.avg_total_skills == e_t0.avg_total_skills {
        assert_eq!(e_save.score, e_t0.score);
    }
}

#[test]
fn lookahead_compares_np_seal_against_alternatives_on_break_pierce_boss() {
    use crate::sim_env::BreakTrigger;

    let mut boss = SimEnemy::new("GenericBreakBoss", crate::CLASS_CASTER, 251_337, 5)
        .with_bar_hps(vec![300_355])
        .with_attribute(crate::ATTR_EARTH)
        .with_np_is_aoe(true)
        .with_np_pre_buff_clear(true)
        .with_t1_pre_attack_buff_clear(2)
        .with_break_triggers(vec![vec![
            BreakTrigger::ChargeNpMax,
            BreakTrigger::PierceNukeThisTurn,
            BreakTrigger::AtkUp { pct: 30, turns: 3 },
        ]]);
    boss.np = boss.np_max;

    let quest = SimQuest {
        name: "通用双血条破血即宝具贯通解除".into(),
        waves: vec![vec![boss]],
    };
    let tonelico = SimServant::new(384, 50).with_runtime(ServantRuntimeStats {
        real_atk: Some(16_500),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });
    let castoria = SimServant::new(284, 0).with_runtime(ServantRuntimeStats {
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });
    let santa_martha = SimServant::new(330, 0).with_runtime(ServantRuntimeStats {
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });
    let merlin = SimServant::new(150, 0).with_runtime(ServantRuntimeStats {
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    });

    let env = BattleSimEnv::new(quest, [tonelico, castoria, santa_martha], 19)
        .with_backline(vec![merlin])
        .with_mystic_code(Some((210, 10)));

    let mut policy = LookaheadPolicy::new().with_rollout_seeds(4);
    policy.begin_turn(&env, 1);
    let t1_skills = policy.skill_actions(&env);
    let seal = SkillAction::servant(2, 1, 0);
    let mut sealed = env.clone();
    sealed.apply_skill_action(seal);
    assert!(sealed.current_enemies()[0].np_sealed_turns > 0);
    let eval = |actions: &[SkillAction]| policy.evaluate_atomic_sequence(&env, true, actions, 4).score;
    assert!(eval(&t1_skills) >= eval(&[seal]));
    assert!(eval(&t1_skills) >= eval(&[]));
}

#[test]
fn lookahead_wave1_compares_card_lock_cost_after_wipe() {
    // Reproduces live log [T327]/[T639]: 打开宝物库之门 极级 3-wave Caster quest with
    // [150 Merlin, 284 Castoria, 444 Lv120 NP5 U-Olga (form=0)] at np=[0, 0, 20].
    // Compare the same plan with and without the card lock over all three waves.
    let quest = SimQuest {
        name: "打开宝物库之门 极级 T639回归".into(),
        waves: vec![
            vec![
                SimEnemy::new("霸者之门C", 5, 23_027, 3),
                SimEnemy::new("霸者之门B", 5, 24_483, 3),
                SimEnemy::new("霸者之门A", 5, 23_755, 3),
            ],
            vec![
                SimEnemy::new("霸者之门C", 5, 31_125, 3),
                SimEnemy::new("霸者之门B", 5, 31_999, 3),
                SimEnemy::new("霸者之门A", 5, 30_252, 3),
            ],
            vec![SimEnemy::new("庄严黄金像", 5, 132_932, 3)],
        ],
    };
    let mut merlin = SimServant::new(150, 0);
    merlin.runtime = ServantRuntimeStats {
        real_atk: Some(11_484),
        np_level: Some(1),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    };
    let mut castoria = SimServant::new(284, 0);
    castoria.runtime = ServantRuntimeStats {
        real_atk: Some(11_860),
        np_level: Some(1),
        skill_levels: Some([10, 10, 10]),
        ..Default::default()
    };
    let mut olga = SimServant::new(444, 20);
    olga.runtime = ServantRuntimeStats {
        real_atk: Some(18_456),
        np_level: Some(5),
        skill_levels: Some([10, 10, 10]),
        skill_form: 0,
        ..Default::default()
    };
    let mut env = BattleSimEnv::new(quest, [merlin, castoria, olga], 11)
        .with_mystic_code(Some((50, 1)));
    env.hand_colors = [0, 1, 0, 0, 1];
    env.hand_groups = [0, 2, 0, 2, 0];
    env.hand_crit = [0, 0, 0, 0, 0];

    let mut policy = LookaheadPolicy::new().with_auto_master_skill(true);
    policy.begin_turn(&env, 1);
    let actions = policy.skill_actions(&env);
    let mut alternative = actions.clone();
    let is_lock = |a: &SkillAction| a.kind == SkillKind::Servant && a.servant == 2 && a.skill == 0;
    if alternative.iter().any(is_lock) {
        alternative.retain(|a| !is_lock(a));
    } else {
        alternative.push(SkillAction::servant(2, 0, 0));
    }
    let eval = |a: &[SkillAction]| policy.evaluate_atomic_sequence(&env, true, a, 6);
    let selected = eval(&actions);
    assert_eq!(selected.win_rate, 1.0);
    assert!(selected.score >= eval(&alternative).score, "{selected:?} vs {:?}", eval(&alternative));
}

#[test]
fn terminal_score_cannot_trade_a_win_or_turn_for_damage_or_skills() {
    let mut fast = Outcomes::default();
    let mut slow = Outcomes::default();
    for i in 0..6 {
        fast.record(true, 3, 10, 0, 0.0);
        slow.record(true, if i == 0 { 4 } else { 3 }, 0, 3, 1.0);
    }
    assert!(fast.score() > slow.score());
    let lost = Outcomes { wins: 5, turns: 6, waves: 100, ..Default::default() };
    assert!(slow.score() > lost.score());
    let zero = Outcomes { waves: 1, damage: 0.1, ..Default::default() };
    assert!(zero.score() > Outcomes { damage: 1.0, ..Default::default() }.score());
}
