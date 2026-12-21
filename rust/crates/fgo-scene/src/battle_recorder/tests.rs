use std::fs;
use std::path::Path;

use fgo_battle::UNKNOWN;
use fgo_detect::Detect;

use super::*;
use crate::ocr_rois::OcrRoiConfig;

fn tap(seq: usize, ts_ms: u64, lx: i32, ly: i32, screen: TapScreenKind) -> ClassifiedTap {
    ClassifiedTap {
        seq,
        ts_ms,
        lx,
        ly,
        is_swipe: false,
        screen,
        game_turn: Some(1),
        pre_frame_file: Some(format!("frames/tap_{seq:04}.png")),
    }
}

#[test]
fn reconstructs_skill_confirm_cancel_ally_order_change_and_peek_cards() {
    // Full Turn 1 realistic sequence:
    // 1. S1-1 (73, 573) -> Confirm (853, 427, cd=6) -> Ally 2 (640, 390) => S1-1->T2(CD6)
    // 2. S1-2 (163, 573) -> Cancel (427, 427) => S1-2 [cancelled]
    // 3. Q drawer (1200, 317) -> M3 (1084, 317) -> OrderChange F2 (340, 360) <-> B1 (740, 360) -> Z (640, 629)
    // 4. Select Enemy 2 (420, 46)
    // 5. ATTACK (1130, 600) -> Peek BACK (1150, 658) -> S3-3 (891, 573) -> Confirm (853, 427)
    // 6. ATTACK (1130, 600) -> Card 6 (431, 203), Card 1 (185, 440), deselect Card 1, Card 2 (399, 440), Card 3 (649, 440)
    let taps = vec![
        tap(1, 1000, 73, 573, TapScreenKind::BattleSkill),
        tap(2, 1300, 853, 427, TapScreenKind::SkillConfirmModal { cooldown_ocr: Some(6) }),
        tap(3, 1600, 640, 390, TapScreenKind::AllyTargetModal { living_slots: vec![0, 1, 2] }),
        tap(4, 2100, 163, 573, TapScreenKind::BattleSkill),
        tap(5, 2400, 427, 427, TapScreenKind::SkillConfirmModal { cooldown_ocr: Some(7) }),
        tap(6, 3000, 1200, 317, TapScreenKind::BattleSkill),
        tap(7, 3300, 1084, 317, TapScreenKind::BattleSkill),
        tap(8, 3700, 340, 360, TapScreenKind::OrderChangeModal),
        tap(9, 4000, 740, 360, TapScreenKind::OrderChangeModal),
        tap(10, 4300, 640, 629, TapScreenKind::OrderChangeModal),
        tap(11, 5000, 420, 46, TapScreenKind::BattleSkill),
        tap(12, 5400, 1130, 600, TapScreenKind::BattleSkill),
        tap(13, 5900, 1150, 658, TapScreenKind::BattleCommand),
        tap(14, 6400, 891, 573, TapScreenKind::BattleSkill),
        tap(15, 6700, 853, 427, TapScreenKind::SkillConfirmModal { cooldown_ocr: Some(5) }),
        tap(16, 7200, 1130, 600, TapScreenKind::BattleSkill),
        tap(17, 7700, 431, 203, TapScreenKind::BattleCommand),
        tap(18, 8000, 185, 440, TapScreenKind::BattleCommand),
        tap(19, 8200, 185, 440, TapScreenKind::BattleCommand), // deselect card 1
        tap(20, 8500, 399, 440, TapScreenKind::BattleCommand),
        tap(21, 8800, 649, 440, TapScreenKind::BattleCommand),
    ];

    let turns = fold_classified_taps(&taps);
    assert_eq!(turns.len(), 1, "PeekCards must keep everything in Turn 1");
    assert_eq!(turns[0].first_skill_frame.as_deref(), Some("frames/tap_0001.png"));
    assert_eq!(turns[0].attack_frame.as_deref(), Some("frames/tap_0016.png"));
    assert_eq!(turns[0].first_command_frame.as_deref(), Some("frames/tap_0017.png"));
    let acts = &turns[0].actions;
    assert_eq!(
        acts,
        &vec![
            SemanticAction::ServantSkill {
                servant: 0,
                skill: 0,
                target: Some(2),
                cooldown_ocr: Some(6),
                cancelled: false,
            },
            SemanticAction::ServantSkill {
                servant: 0,
                skill: 1,
                target: None,
                cooldown_ocr: Some(7),
                cancelled: true,
            },
            SemanticAction::MasterSkill {
                skill: 2,
                target: None,
                order_change: Some((1, 0)),
                cancelled: false,
            },
            SemanticAction::SelectEnemyTarget { enemy: 1 },
            SemanticAction::Attack,
            SemanticAction::PeekCards,
            SemanticAction::ServantSkill {
                servant: 2,
                skill: 2,
                target: None,
                cooldown_ocr: Some(5),
                cancelled: false,
            },
            SemanticAction::Attack,
            SemanticAction::SelectCards {
                cards: vec!['6', '2', '3'],
            },
        ]
    );

    // 2-servant centered AllyTarget modal inverse verification.
    assert_eq!(hit_ally_target_modal(480, 390, &[0, 2]), Some(1));
    assert_eq!(hit_ally_target_modal(800, 390, &[0, 2]), Some(3));
    assert_eq!(hit_ally_target_modal(640, 620, &[0, 1, 2]), None);
}

#[test]
fn analyzes_recorded_turn_against_sim_and_lookahead_and_exports_markdown() {
    let tmp = std::env::temp_dir().join("fgo_autoplay_test_battle_recorder_analyze");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // 1-wave encounter: #2 Artoria Saber (NP 100%, skills ready) vs 3x 35k Lancers.
    // Human deliberately skips skills and fires Buster facecards '123' (dealing only partial dmg),
    // while LookaheadPolicy / MCTS should prefer popping buffs & firing Artoria's AOE NP '6'.
    let state_t1 = RecordedTurnState {
        field_damage_bonus: None,
        wave: 1,
        wave_total: 1,
        stars: 10,
        support_slot: None,
        servants: [
            RecordedServantState {
                slot: 0,
                servant_id: 2,
                name: "阿尔托莉雅·潘德拉贡".into(),
                hp: 15_000,
                np: 100,
                skill_cd: [0, 0, 0],
                skill_ready: [true, true, true],
                np_ready: true,
                np_sealed: false,
                skill_form: 0,
                ..Default::default()
            },
            RecordedServantState {
                slot: 1,
                servant_id: 284,
                name: "阿尔托莉雅·卡斯特".into(),
                hp: 14_000,
                np: 0,
                skill_cd: [0, 0, 0],
                skill_ready: [true, true, true],
                np_ready: false,
                np_sealed: false,
                skill_form: 0,
                ..Default::default()
            },
            RecordedServantState {
                slot: 2,
                servant_id: 0,
                name: String::new(),
                hp: 0,
                np: UNKNOWN,
                skill_cd: [0, 0, 0],
                skill_ready: [false, false, false],
                np_ready: false,
                np_sealed: false,
                skill_form: 0,
                ..Default::default()
            },
        ],
        enemies: [
            RecordedEnemyState {
                slot: 0,
                hp: 35_000,
                np_cur: 0,
                np_max: 4,
                break_bars: 0,
                class_id: Some(3),
                ..Default::default()
            },
            RecordedEnemyState {
                slot: 1,
                hp: 35_000,
                np_cur: 0,
                np_max: 4,
                break_bars: 0,
                class_id: Some(3),
                ..Default::default()
            },
            RecordedEnemyState {
                slot: 2,
                hp: 35_000,
                np_cur: 0,
                np_max: 4,
                break_bars: 0,
                class_id: Some(3),
                ..Default::default()
            },
        ],
        master_skill_cd: [0, 0, 0],
        hand: Some(RecordedHand {
            colors: [2, 2, 0, 0, 1],
            groups: [0, 0, 1, 1, 0],
            uncertain: [false; 5],
            crits: [2, 2, 2, 2, 2],
            np_ready: [true, false, false],
            np_sealed: [false, false, false],
        }),
        frame_skill: None,
        frame_cooldown: None,
        frame_command: None,
    };

    let mut session = RecordedBattleSession {
        source: SessionSource::Local,
        manifest: RawRecordingManifest {
            version: RECORDING_FORMAT_VERSION,
            session_id: "20261206_160000_test".into(),
            started_unix: 1_796_544_000,
            finished_unix: Some(1_796_544_060),
            account: "test_acc".into(),
            serial: "127.0.0.1:5555".into(),
            touch_device_name: "BlueStacks Virtual Touch".into(),
            quest_hint: "测试本".into(),
            mystic_code_id: None,
            mystic_code_lv: None,
            formation_frontline: Vec::new(),
            keyframes: Vec::new(),
            raw_events: Vec::new(),
        },
        turns: vec![RecordedTurn {
            turn_index: 1,
            game_turn: Some(1),
            wave: 1,
            state_before: state_t1,
            actions: vec![
                SemanticAction::Attack,
                SemanticAction::SelectCards {
                    cards: vec!['3', '4', '5'],
                },
            ],
            raw_tap_seqs: vec![1, 2, 3, 4],
            outcome: Some(RecordedTurnOutcome {
                next_wave: Some(1),
                wave_cleared: false,
                enemy_hp_delta: [Some(12_000), Some(0), Some(0)],
                total_observed_damage: Some(12_000),
                servant_np_delta: [Some(10), Some(20), None],
                servant_np_after: [Some(110), Some(20), None],
                stars_after: Some(8),
            }),
            shadow_ai: None,
        }],
        total_turns: 1,
        cleared: Some(true),
        generated_at_unix: 0,
    };

    let md = analyze_and_export_session(&tmp, &mut session, None, true).expect("analyze & export");
    let ai = session.turns[0]
        .shadow_ai
        .as_ref()
        .expect("shadow_ai populated");
    assert!(ai.human_sim_pred_damage.is_some());
    assert_eq!(ai.actual_damage, Some(12_000));
    assert!(ai.lookahead_cards.is_some());
    assert!(
        ai.diverged,
        "skipping skills & holding AOE NP on 1-wave encounter must diverge from Lookahead"
    );
    assert!(md.contains("手动战斗复盘与策略对比报告"));
    assert!(md.contains("| T1 | 1/1 |"));
    assert!(tmp.join("session.json").is_file());
    assert!(tmp.join("report.md").is_file());

    let loaded = load_recorded_session(&tmp).expect("reload session.json");
    assert_eq!(loaded.turns.len(), 1);
    assert_eq!(loaded.diverged_turns(), 1);

    let list = list_recorded_sessions(tmp.parent().unwrap());
    assert!(list.iter().any(|s| s.session_id == "20261206_160000_test"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn reconstructs_real_attack_screenshot_state() {
    let img_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/10_attack.png");
    let assets_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../assets/cn");
    if !img_path.is_file() || !assets_dir.is_dir() {
        return;
    }
    let img = image::open(&img_path).expect("open 10_attack.png").to_rgb8();
    let detect = Detect::from_dir(&assets_dir);
    let rois = OcrRoiConfig::default();

    let kind = classify_pre_tap_frame(&detect, &img, &[0, 1, 2]);
    assert_eq!(kind, TapScreenKind::BattleSkill);

    let (state, _) = extract_turn_state_from_frames(
        &detect,
        &rois,
        Some(&img),
        None,
        [0, 0, 0],
        Some("frames/kf_skill_0001.png".into()),
        None,
    );
    assert!(state.wave >= 1);
    assert!(state.wave_total >= state.wave);
    assert!(
        state.enemies.iter().any(|e| e.hp > 0) || state.servants.iter().any(|s| s.hp > 0),
        "real BattleSkill screenshot must parse at least enemy or servant HUD state"
    );
}

#[test]
fn reconstructs_real_lb1_ivan_recording_into_exact_8_turns_with_break_bars_and_rider_class() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let rec_dir = root.join("artifacts/recordings/20261206_161817_manual");
    let assets_dir = root.join("assets/cn");
    if !rec_dir.join("raw_manifest.json").is_file() || !assets_dir.is_dir() {
        return;
    }
    let detect = Detect::from_dir(&assets_dir);
    let rois = OcrRoiConfig::default();
    let ce_bank = crate::formation::CeTemplateBank::load(&assets_dir.join("ce"));
    let ce_opt = if ce_bank.is_empty() {
        None
    } else {
        Some(&ce_bank)
    };
    let roster = crate::formation::RosterCache::load(&root.join("config/roster.json"));

    let (session, report) = reconstruct_and_analyze_session(
        &rec_dir,
        &detect,
        &rois,
        ce_opt,
        Some(&roster),
        true,
    )
    .expect("reconstruct & analyze real LB1 recording");

    println!("{report}");

    assert_eq!(session.cleared, Some(true), "Victory Bond screen must mark cleared=Some(true)");
    assert_eq!(
        session.total_turns, 8,
        "LB1 Ivan fight must fold into exact 8 real turns, got {}",
        session.total_turns
    );
    assert_eq!(
        session.manifest.formation_frontline.get(2).and_then(|s| s.np_level),
        Some(5),
        "Support Tezcatlipoca NP5 must be read from Formation"
    );
    assert_eq!(
        session.manifest.formation_frontline.get(2).and_then(|s| s.skills),
        Some([10, 10, 10]),
        "Support Tezcatlipoca 10/10/10 skills must be read from Formation"
    );
    // Formation evidence cannot pin the departed Caster to slot 2 across replacement.
    assert_eq!(session.turns[5].state_before.servants[1].servant_id, 284);
    assert_eq!(session.turns[6].state_before.servants[1].servant_id, 418);
    // Turn 1: Ivan Rider (class_id=4) with 2 Break Bars remaining + exact Atlas World Model metadata.
    assert_eq!(session.turns[0].state_before.enemies[1].class_id, Some(4));
    assert_eq!(session.turns[0].state_before.enemies[1].break_bars, 2);
    assert_eq!(
        session.turns[0].state_before.enemies[1].bar_hps,
        vec![309_229, 356_803],
        "Turn 1 must resolve exact Atlas subsequent Break Bar HPs [309229, 356803]"
    );
    assert_eq!(
        session.turns[0].state_before.enemies[1].attribute, 3,
        "Turn 1 Ivan must have ATTR_MAN (3)"
    );
    assert!(
        session.turns[0].state_before.enemies[1].traits != 0,
        "Turn 1 Ivan must carry Atlas trait bitmask"
    );
    // Turn 3 (after Break 1): 1 Break Bar remaining ([356803]).
    assert_eq!(session.turns[2].state_before.enemies[1].break_bars, 1);
    assert_eq!(session.turns[2].state_before.enemies[1].bar_hps, vec![356_803]);
    // Turn 5 (after Break 2): 0 Break Bars remaining & total stars read from `(25)`.
    assert_eq!(session.turns[4].state_before.enemies[1].break_bars, 0);
    assert!(
        session.turns[4].state_before.stars >= 20,
        "Turn 5 must read parenthesized total stars (25), got {}",
        session.turns[4].state_before.stars
    );
    // Turn 7: Ivan active Invincible icon detected -> human non-pierce C.I.E.L chain simulates 0 dmg!
    assert!(
        session.turns[6].state_before.enemies[1].invul,
        "Turn 7 must visually detect Ivan's active Invincible buff icon"
    );
    assert_eq!(
        session.turns[6]
            .shadow_ai
            .as_ref()
            .and_then(|ai| ai.human_sim_pred_damage),
        Some(0),
        "Turn 7 C.I.E.L attack into Invincible Ivan must simulate exact 0 damage"
    );
}

#[test]
fn intro_counter_noise_and_np_edges_stay_in_one_turn() {
    let mut intro = tap(1, 100, 748, 437, TapScreenKind::BattleSkill);
    intro.game_turn = Some(9);
    let mut status = tap(2, 200, 1070, 121, TapScreenKind::BattleSkill);
    status.game_turn = Some(11);
    let turns = fold_classified_taps(&[intro, status, tap(3,300,710,585,TapScreenKind::BattleSkill)]);
    assert_eq!(turns.len(), 1);
    assert_eq!(hit_command_card(952,203), Some('8'));
}

#[cfg(target_os = "macos")]
#[test]
fn archer_vii_reconstructs_all_card_owners_without_replacing_initial_hud() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let dir = root.join("artifacts/recordings/20261212_110042_manual");
    if !dir.join("raw_manifest.json").is_file() { return; }
    let detect = Detect::from_dir(&root.join("assets/cn"));
    let session = reconstruct_session(&dir, &detect, &OcrRoiConfig::default(), None, None).unwrap();
    assert_eq!(session.turns.len(), 7);
    assert_eq!(session.cleared, Some(true));
    let classes: Vec<_> = session.manifest.formation_frontline.iter()
        .map(|s| fgo_battle::parse_class_id(&s.class_text)).collect();
    assert_eq!(classes, vec![Some(fgo_battle::CLASS_ARCHER); 3]);
    let first = &session.turns[0].state_before;
    assert_eq!(first.frame_skill.as_deref(), Some("frames/tap_0024.png"));
    assert_eq!(first.servants[2].np, 10);
    assert_eq!(first.servants.each_ref().map(|s| s.np), [51, 50, 10]);
    assert_eq!(first.frame_cooldown.as_deref(), Some("frames/tap_0025.png"));
    assert!(first.servants.iter().all(|s| s.skill_cd == [0; 3] && s.skill_ready == [true; 3]));
    for (turn, expected) in session.turns.iter().zip(["22113","32231","33121","33121","13213","22231","22313"]) {
        let ids = turn.state_before.servants.each_ref().map(|s| s.servant_id);
        assert_eq!(ids, [450, 142, 450], "turn {}", turn.turn_index);
        let hand = turn.state_before.hand.as_ref().expect("missing command frame");
        let slots: String = hand.groups.iter().map(|&s| char::from(b'1' + s as u8)).collect();
        assert_eq!(slots, expected, "turn {}", turn.turn_index);
        assert_eq!(turn.state_before.support_slot, Some(2));
    }
}

#[test]
fn intro_skill_bar_never_uses_a_post_cast_frame() {
    let taps = [
        tap(1, 100, 224, 476, TapScreenKind::BattleSkill),
        tap(2, 200, 79, 589, TapScreenKind::BattleSkill),
        tap(3, 300, 79, 589, TapScreenKind::BattleSkill),
        tap(4, 400, 163, 573, TapScreenKind::BattleSkill),
    ];
    let turns = fold_classified_taps(&taps);
    assert_eq!(turns[0].first_skill_frame.as_deref(), Some("frames/tap_0001.png"));
    assert_eq!(turns[0].cooldown_frame.as_deref(), Some("frames/tap_0002.png"));
}
