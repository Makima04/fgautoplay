use std::path::PathBuf;

use super::chaldea::{decode_chaldea_payload, parse_chaldea_share};
use super::fga::{parse_fga, to_fga_string};
use super::quest::{ExternalEnemy, ExternalQuestWaves, ExternalWave};
use super::replay::{FailureKind, ReplayOptions, replay_script};
use super::{
    AtlasIdMap, CardPick, CardPickKind, ExternalAction, ExternalBattleScript, ExternalServant,
    ExternalTurn, ScriptSource,
};
use crate::skill_effects::{CLASS_SABER, CLASS_ARCHER};

fn project_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

// 3 real Chaldea Laplace fixtures (quest 93000001 phase 3):
// 1. Plain 1T clear (`G` prefix)
const FIXTURE_PLAIN_G: &str = "GH4sIAH7TRWUC_71TTW_bMAz9LzxrgGRbaexjuxULkNtyG4JCjbhaiCx7lmwgCPLfR8nORy_tVmxLAjOkn8X3nskjNMbdD8ZqqMo8Z6C67pwWJYOfA_oA1RFMAvD4EQy6WnmEivDosDl8Vb6GCsQTz7l4ytSyWEgJJwYBVROfdqohuBusZdC6R4NWfxuDh-r7EfwYVnR4RodLzhlY05jw0A6O-hYM_N5Yu9IRm_FSSMkZxSyfYr6QfDuD1mMECc7Sb5u0oNNTmTP6Ui3oazMR0_UIFf2xFErqrsL-sR2oxCOXurtJdrhKtnApFildR6b3Pao9VKEfMNXGBCdKQ9e1fdgcOlIOrnVIhrxSm7-tVpYyipXlokjh7uNS8z-Xeqvth7L-Iu5daSUX4m1laTw4WxZ3U1jKDylLjbJ_LYzaPavdfujmgU1DfLnQ3ebgg9k9tBrjpF-zZL6IRuCINhI40UZo49WzxS8jRl9mAhotvqgQDyCI2gXTumk5wkRFhUAcgJanm-8dobPqgP1G9S8YEvu0ijd5r5xum2gJJaHu0ddtXOzoRGyTzrzsYHJwp3qdnjV-8_nqT29Ik7LXAsFemxTf_8w1vca_SzXR4_OEUPWm239xhp-d-STO1sz7_hvObE-_AMF6vFhlBQAA";

// 2. Team with Order Change (`delegate.replaceMemberIndexes = [[1, 0]]`, `G` prefix)
const FIXTURE_OC_G: &str = "GH4sIAH7TRWUC_8WUTW_bMAyG_4vOHiDJshP72G7FAnSn9VYEhRJzjRH5Y5IcLAjy30fKqpu1QJsCWxYEYUjTeslHlA6sqduroTYVK4s0TZju-ydXFQn7OYDzrDywOiRw-oiE9RvtgJWYDy00-6_abVjJxANPuXiQeq7yLGPHhHnQDb3d6gbT28GYhHXtTQ2m-r7zjpX3B-Z2foGLZ1xlnCfM1E3tr7uhRVmVMLetjVlUlDrLBaYks1xmwaR5xpcx43ZHGYIn4bsMfUBbjWFFUYVBX01KgrzbHXooiaZAae23N93ASsGpkE1_4qzhluq6sqC3rPyhjYMQxDfxqRv6vrP-bt9jl6ztWmD4tGsa3VbXXQVj_XPFeZbyhOw8G62KvpSjnWHxx2SCIgTH75tUCqkIRyGzPJj8XCon4ZHLKPYSjJAnZOQpGRnJLMKwcJ6qV6C8HSZOoY-zSQkpAhHBi9GKLNr5SCot_iCleCrfBoX6BCqbz0dTnAsK9U6mJwjJJ0jy30zPEeVWer0d-pfHJOfqnT4LbJMmgeejmWVn9llQtJgaDUrTNKiLHhMl4nFI4xBEK1Tc_JQ2P9wn9IM1N3vn6zWtQvfNs0ed0CgxAzswVOcR76Wqdnpl4MsOiF-sswIDj9qHBSz0Rq_hGzQrsIu2gl9Atd2LhC9Rmem1r7t23Bk_9qO9xx3Djro-PjswXGQP9k7bR_ABQbguT3yLrXcNcUXHbyy4TUeXL-EkmbDmNAAYR2DaYsIn_Fe7u8_TGbM1dqzNM3VMi6S1xRk6htMSaw3D8HdLHZcs5UdUxMdVIoSoxi-gxi-m9lrl_ZkS_2mmVoPzYGmqlsffgmJWikUIAAA=";

// 3. Team with critical face card (legacy bare `H4s...` without leading `G`)
const FIXTURE_CRIT_H4S: &str = "H4sIAH7TRWUC_71TTYvbMBD9L3PWQfJXYh9326WB3JpbCYsSazcisuRKsiGE_PfOyK43bKEECg0mw4zGM-89P12h0_Zp0KaFps5zBrLvf6dFzeDnoEKE5go6NXD6CQb9SQYFDfYrq7rLNxlO0IB45TkXr5lcF1VZwo1BVLKjt63ssN0OxjBw9kUr034fY4DmxxXCGDc4vORFyTkDozsdn91gcW3BIJy1MZuWWleVwBa2qrIyhbwq-X7u2I7UIThLzz7xULadygVVCyzGdtkkKNuOmOFKDDWulvH84gZoBCcgp_4uOaot4XrySp6heZMmqFTEN_E0DH3vfNxdemQJ1lkFeOq6Ttr22bVqwr8uOC9zziiuyykWc55lU1wh-BtbRBGC4_NXVeqsIDnqrKxSqB5V5a486TIt-yyMyO6Uye6VyWZlNsksnOfFH0JFPyw6JR4PKyUykRQRvJ6iKOe4npTKa1KKLIUEDvJ4HvrZUslmyx-edpcQ9ZHGkxc_MgJOa8CoURlCeEPPtjrIg1FfR0Viz5-6VUa9y0gDsEUeo3Z2sm-cqMgYEQOScf18doXeyIvyO-nfVUw-SZflLvfI2nVkPkziyatwcnT1yHO0Js1cbgnWUSvp22QBHXZfPpzoNXKSZlEcu2aND0OIysMt2ep_guX_AJZ9Jpw_PkN6dAHS3d9-AX6FKWDdBAAA";

#[test]
fn fga_parse_and_roundtrip_all_tokens() {
    let raw = "a1d(12)g[Ch2A]j2t2n14,#,x110,#,o156";
    let script = parse_fga(raw).expect("parse FGA");
    assert_eq!(script.turns.len(), 3);

    // Wave 0 turn 0
    let t0 = &script.turns[0];
    assert_eq!(t0.wave, Some(0));
    assert_eq!(t0.cards_before_np, 1);
    assert_eq!(t0.np_order, vec![0]);
    assert_eq!(t0.enemy_target, Some(1));
    assert_eq!(
        t0.actions,
        vec![
            ExternalAction::ServantSkill {
                slot: 0,
                skill: 0,
                targets: vec![0],
            },
            ExternalAction::ServantSkill {
                slot: 1,
                skill: 0,
                targets: vec![0, 1],
            },
            ExternalAction::ServantSkill {
                slot: 2,
                skill: 0,
                targets: vec![30], // Ch2A
            },
            ExternalAction::MasterSkill {
                skill: 0,
                target: Some(1),
            },
            ExternalAction::TargetEnemy { enemy: 1 },
        ]
    );

    // Wave 1 turn 0: order change x11 + 0 (no-op)
    let t1 = &script.turns[1];
    assert_eq!(t1.wave, Some(1));
    assert_eq!(
        t1.actions,
        vec![ExternalAction::OrderChange {
            skill: 2,
            front: 0,
            back: 0,
        }]
    );
    assert!(t1.np_order.is_empty());

    // Wave 2 turn 0: command spell NP + NPs 5 & 6 (slots 1 & 2)
    let t2 = &script.turns[2];
    assert_eq!(t2.wave, Some(2));
    assert_eq!(t2.actions, vec![ExternalAction::CommandSpellNp { target: 0 }]);
    assert_eq!(t2.np_order, vec![1, 2]);

    // Round-trip: parse(to_fga_string(script)) preserves semantics.
    let serialized = to_fga_string(&script, None);
    let reparsed = parse_fga(&serialized).expect("reparse serialized FGA");
    assert_eq!(reparsed.turns, script.turns);
}

#[test]
fn fga_multi_turn_within_wave() {
    let script = parse_fga("a14,0,#,b25,#,c36").expect("parse multi-turn wave");
    assert_eq!(script.turns.len(), 4);
    assert_eq!(script.turns[0].wave, Some(0));
    assert_eq!(script.turns[1].wave, Some(0));
    assert_eq!(script.turns[2].wave, Some(1));
    assert_eq!(script.turns[3].wave, Some(2));
    let out = to_fga_string(&script, None);
    assert_eq!(out, "a14,0,#,b25,#,c36");
}

#[test]
fn chaldea_decode_real_fixtures_g_and_h4s() {
    let map = AtlasIdMap::load_from_project(&project_root()).expect("load id_map_cn.json");

    // 1. Plain `G` fixture
    let s1 = parse_chaldea_share(
        FIXTURE_PLAIN_G,
        &map,
        ScriptSource::Chaldea {
            team_id: 11114,
            up: 1,
            down: 0,
        },
    )
    .expect("parse plain G fixture");
    assert_eq!(s1.quest.as_ref().map(|q| (q.id, q.phase)), Some((93000001, 3)));
    assert!(s1.flags.is_replayable(), "flags: {:?}", s1.flags);
    assert_eq!(s1.frontline().iter().flatten().count(), 3);
    assert!(s1.party[0].as_ref().unwrap().ce_collection_no.is_some());
    assert!(!s1.turns.is_empty());

    // 2. Order-change `G` fixture via full share URL
    let url = format!(
        "https://chaldea.center/laplace/share?data={FIXTURE_OC_G}&questId=93000001&phase=3"
    );
    let s2 = parse_chaldea_share(
        &url,
        &map,
        ScriptSource::Chaldea {
            team_id: 11129,
            up: 1,
            down: 0,
        },
    )
    .expect("parse OC URL fixture");
    assert!(s2.flags.is_replayable(), "flags: {:?}", s2.flags);
    assert_eq!(s2.backline().len(), 1);
    let has_oc = s2
        .turns
        .iter()
        .flat_map(|t| &t.actions)
        .any(|a| matches!(a, ExternalAction::OrderChange { front: 1, back: 0, .. }));
    assert!(has_oc, "expected OrderChange(1, 0) in turns: {:?}", s2.turns);

    // 3. Legacy `H4s` fixture (no leading `G`) with critical face card
    let val = decode_chaldea_payload(FIXTURE_CRIT_H4S).expect("decode H4s");
    assert_eq!(val["quest"]["id"].as_u64(), Some(93000001));
    let s3 = parse_chaldea_share(
        FIXTURE_CRIT_H4S,
        &map,
        ScriptSource::Chaldea {
            team_id: 11128,
            up: 1,
            down: 0,
        },
    )
    .expect("parse H4s fixture");
    assert!(s3.flags.is_replayable(), "flags: {:?}", s3.flags);
    assert!(s3.flags.crit_team, "expected crit_team flag on crit fixture");
    let has_crit = s3
        .turns
        .iter()
        .filter_map(|t| t.cards.as_ref())
        .flatten()
        .any(|c| c.critical);
    assert!(has_crit, "expected at least one critical card pick");
}

#[test]
fn replay_synthetic_clear_and_failure_classification() {
    let quest = ExternalQuestWaves {
        quest_id: 1,
        phase: 1,
        enemy_hash: "test".into(),
        name: "Test 1W".into(),
        region: Some("CN".into()),
        hash_matched: true,
        waves: vec![ExternalWave {
            stage: 1,
            field_pos_count: 3,
            enemies: vec![ExternalEnemy {
                name: "Slime".into(),
                class_id: CLASS_ARCHER,
                attribute: 0,
                traits: 0,
                bar_hps: vec![5_000],
                atk: 100,
                charge_turn: 4,
                ..Default::default()
            }],
        }],
    };

    // High-ATK Saber with 3 Buster crits should easily clear a 5,000 HP enemy in 1T.
    let mut script = ExternalBattleScript::empty(ScriptSource::Local {
        session_id: "synth".into(),
    });
    script.party = vec![Some(ExternalServant {
        collection_no: 2, // Artoria Pendragon (Saber)
        lv: 90,
        skill_lvs: [10, 10, 10],
        td_lv: 1,
        real_atk: Some(12_000),
        ..Default::default()
    })];
    script.turns = vec![ExternalTurn {
        cards: Some(vec![
            CardPick {
                slot: 0,
                kind: CardPickKind::Face {
                    deck_idx: Some(0),
                    color: 2,
                },
                critical: true,
            },
            CardPick {
                slot: 0,
                kind: CardPickKind::Face {
                    deck_idx: Some(1),
                    color: 2,
                },
                critical: true,
            },
            CardPick {
                slot: 0,
                kind: CardPickKind::Face {
                    deck_idx: Some(2),
                    color: 2,
                },
                critical: true,
            },
        ]),
        ..Default::default()
    }];

    let out = replay_script(&script, Some(&quest), ReplayOptions::default());
    assert!(out.cleared, "expected clear, got {:?}", out.primary);
    assert_eq!(out.turns, 1);

    // Asking for an NP at 0% gauge on a huge HP enemy should classify NpNotReady.
    let mut huge_quest = quest.clone();
    huge_quest.waves[0].enemies[0].class_id = CLASS_SABER;
    huge_quest.waves[0].enemies[0].bar_hps = vec![500_000];
    script.turns[0].cards = Some(vec![
        CardPick {
            slot: 0,
            kind: CardPickKind::Np,
            critical: false,
        },
        CardPick {
            slot: 0,
            kind: CardPickKind::Face {
                deck_idx: Some(0),
                color: 0,
            },
            critical: false,
        },
        CardPick {
            slot: 0,
            kind: CardPickKind::Face {
                deck_idx: Some(1),
                color: 0,
            },
            critical: false,
        },
    ]);
    let fail = replay_script(&script, Some(&huge_quest), ReplayOptions::default());
    assert!(!fail.cleared);
    assert!(matches!(fail.primary, Some(FailureKind::NpNotReady { .. })));
}

#[test]
fn chaldea_replay_golden_subset() {
    #[derive(serde::Deserialize)]
    struct GoldenEntry {
        team_id: u64,
        quest_id: u32,
        phase: u32,
        turns: u32,
        payload: String,
    }

    let root = project_root();
    let golden_path = root.join("data/quests/external/chaldea_golden_20.json");
    let raw = std::fs::read_to_string(&golden_path).expect("read chaldea_golden_20.json");
    let entries: Vec<GoldenEntry> = serde_json::from_str(&raw).expect("parse golden entries");
    assert_eq!(entries.len(), 20, "golden subset must contain 20 teams");

    let map = AtlasIdMap::load_from_project(&root).expect("load id_map_cn.json");
    let quests = super::ExternalQuestBank::load_from_project(&root).expect("load chaldea_quests.json");

    for entry in &entries {
        let script = parse_chaldea_share(
            &entry.payload,
            &map,
            ScriptSource::Chaldea {
                team_id: entry.team_id,
                up: 0,
                down: 0,
            },
        )
        .unwrap_or_else(|e| panic!("team {} parse failed: {e}", entry.team_id));
        let qref = script.quest.as_ref().expect("quest ref");
        assert_eq!((qref.id, qref.phase), (entry.quest_id, entry.phase));
        let quest = quests
            .get(qref)
            .unwrap_or_else(|| panic!("missing quest {}/{}", qref.id, qref.phase));
        let outcome = replay_script(&script, Some(quest), ReplayOptions::default());
        assert!(
            outcome.cleared && outcome.issues.is_empty(),
            "golden team {} (quest {}/{}) regressed: cleared={}, turns={} (expected {}), primary={:?}",
            entry.team_id,
            entry.quest_id,
            entry.phase,
            outcome.cleared,
            outcome.turns,
            entry.turns,
            outcome.primary
        );
    }
}

#[test]
fn sparse_backline_order_change_preserves_slot_index() {
    // Party with sparse backline `[None, Some(Oberon #316), None]` (slot 4 populated, slot 3 empty):
    // OrderChange swapping front slot 2 with back = 1 MUST swap in Oberon (#316), NOT shift across the None hole!
    let mk_svt = |col: i32, np_lv: u32| ExternalServant {
        collection_no: col,
        lv: 90,
        real_atk: Some(12_000),
        td_lv: 1,
        skill_lvs: [10, 10, 10],
        append_np_lv: np_lv,
        limit_count: 4,
        ..Default::default()
    };
    let mut script = ExternalBattleScript::empty(ScriptSource::Local {
        session_id: "sparse_oc".into(),
    });
    script.mystic_code = Some((210, 10));
    script.party = vec![
        Some(mk_svt(2, 10)),   // front 0: Artoria (20% start NP)
        Some(mk_svt(284, 0)),  // front 1: Castoria
        Some(mk_svt(314, 0)),  // front 2: Koyan
        None,                  // back 0: EMPTY HOLE!
        Some(mk_svt(316, 0)),  // back 1: Oberon (+20% party S1 + 50% single S2)
        None,                  // back 2: empty
    ];
    script.turns = vec![ExternalTurn {
        actions: vec![
            ExternalAction::OrderChange {
                skill: 2,
                front: 2,
                back: 1,
            },
            ExternalAction::ServantSkill {
                slot: 2,
                skill: 0, // Oberon S1 (+20% party NP)
                targets: vec![],
            },
            ExternalAction::ServantSkill {
                slot: 2,
                skill: 1, // Oberon S2 (+50% single NP) on Artoria (slot 0)
                targets: vec![0],
            },
            ExternalAction::ServantSkill {
                slot: 0,
                skill: 2, // Artoria S3 (+30% self NP -> 20+20+50+30 = 120%)
                targets: vec![],
            },
        ],
        cards: Some(vec![CardPick {
            slot: 0,
            kind: CardPickKind::Np,
            critical: false,
        }]),
        ..Default::default()
    }];
    let quest = ExternalQuestWaves {
        quest_id: 1,
        phase: 1,
        enemy_hash: "sparse_oc".into(),
        name: "sparse_oc".into(),
        region: Some("CN".into()),
        hash_matched: true,
        waves: vec![ExternalWave {
            stage: 1,
            field_pos_count: 3,
            enemies: vec![ExternalEnemy {
                name: "Mob".into(),
                class_id: 3, // Lancer (2.0x advantage for Saber Artoria)
                attribute: 1,
                traits: 0,
                bar_hps: vec![20_000],
                atk: 100,
                charge_turn: 4,
                ..Default::default()
            }],
        }],
    };
    let out = replay_script(&script, Some(&quest), ReplayOptions::default());
    assert!(
        out.cleared,
        "Sparse backline OrderChange (back=1 over None hole at 0) must swap in Oberon and clear, got primary={:?} issues={:?}",
        out.primary, out.issues
    );
}
