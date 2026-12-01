    use super::*;
    use crate::vision_ocr::ocr_stage_pair;
    use fgo_detect::{Template, probe_by_name};
    use fgo_device::{DeviceError, key_pos};
    use image::Rgb;
    use std::collections::HashMap;

    struct FakeDevice {
        frames: Vec<Result<RgbImage, String>>,
        idx: usize,
        taps: Vec<(i32, i32)>,
        swipes: Vec<(i32, i32, i32, i32)>,
        reconnects: u32,
    }

    impl FakeDevice {
        fn new(frames: Vec<Result<RgbImage, String>>) -> Self {
            Self {
                frames,
                idx: 0,
                taps: Vec::new(),
                swipes: Vec::new(),
                reconnects: 0,
            }
        }
    }

    impl DeviceIo for FakeDevice {
        fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
            let i = self.idx.min(self.frames.len().saturating_sub(1));
            self.idx += 1;
            match &self.frames[i] {
                Ok(im) => Ok(im.clone()),
                Err(msg) => Err(DeviceError::Screenshot(msg.clone())),
            }
        }

        fn tap(&mut self, lx: i32, ly: i32) -> Result<(), DeviceError> {
            self.taps.push((lx, ly));
            Ok(())
        }

        fn swipe(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, _: u32) -> Result<(), DeviceError> {
            self.swipes.push((x1, y1, x2, y2));
            Ok(())
        }

        fn reconnect(&mut self) -> Result<(), DeviceError> {
            self.reconnects += 1;
            Ok(())
        }
    }

    fn painted_probe_frame(name: &str, color: [u8; 3]) -> (Template, RgbImage) {
        let probe = probe_by_name(name).unwrap();
        let tmpl = Template::from_rgb(name, 20, 20, color.repeat(20 * 20));
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        for y in 0..20 {
            for x in 0..20 {
                frame.put_pixel(probe.rect.x1 + x, probe.rect.y1 + y, Rgb(color));
            }
        }
        (tmpl, frame)
    }

    fn painted_command_frame() -> RgbImage {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([10, 10, 10]));
        for slot in 0..5usize {
            let rgb = if slot < 2 {
                Rgb([20, 80, 240])
            } else {
                Rgb([240, 30, 20])
            };
            let x0 = (55 + 257 * slot) as u32;
            for y in 520..592u32 {
                for x in x0..(x0 + 60) {
                    frame.put_pixel(x, y, rgb);
                }
            }
        }
        for y in 640..675u32 {
            for x in 1080..1210u32 {
                frame.put_pixel(x, y, Rgb([40, 180, 245]));
            }
        }
        frame
    }

    #[test]
    fn overlay_preserves_battle_turn_and_stops_at_max_turns() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let cmd_f = painted_command_frame();
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));

        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                max_turns: 2,
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![
            Ok(atk_f.clone()),
            Ok(cmd_f.clone()),
            Ok(blank.clone()), // animation frame between turns
            Ok(atk_f.clone()),
            Ok(cmd_f.clone()),
            Ok(blank),
            Ok(atk_f), // turn 3 > max_turns=2 -> stop before tapping
        ]);

        let mut last = None;
        for _ in 0..7 {
            let (t, _) = runner.tick(&mut dev);
            let done = t.stop.is_some();
            last = Some(t);
            if done {
                break;
            }
        }
        let last = last.unwrap();
        assert_eq!(last.stop.as_deref(), Some("turn_limit"));
        assert_eq!(runner.battle_turn(), 2);
        // 2 turns * (1 ATTACK + 3 cards) = 8 taps; turn 3 issued 0 taps.
        assert_eq!(dev.taps.len(), 8);
    }

    #[test]
    fn device_error_recovers_then_stops_at_limit() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                device_error_limit: 2,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Err("lost".into()), Err("lost".into())]);
        let (t1, _) = runner.tick(&mut dev);
        assert_eq!(t1.act, "device_recover");
        assert!(t1.stop.is_none());
        assert_eq!(dev.reconnects, 1);

        let (t2, _) = runner.tick(&mut dev);
        assert_eq!(t2.stop.as_deref(), Some("device_error"));
    }

    #[test]
    fn parses_skill_modal_cooldown_and_tracks_turns() {
        assert_eq!(parse_skill_modal_cooldown("充能时间 6"), Some(6));
        assert_eq!(parse_skill_modal_cooldown("沙滩启示录 A+ 等级10 充能时间 7"), Some(7));
        assert_eq!(parse_skill_modal_cooldown("无冷却文本"), None);
        assert_eq!(parse_skill_modal_cooldown("1回合内无法选择"), None);
        assert_eq!(parse_skill_modal_cooldown("充能时间 1"), None);

        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.skill_cd[0][0] = 6;
        runner.master_skill_cd[0] = 10;
        runner.tick_skill_cooldowns();
        assert_eq!(runner.skill_cd[0][0], 5);
        assert_eq!(runner.master_skill_cd[0], 9);
        for _ in 0..5 {
            runner.tick_skill_cooldowns();
        }
        assert_eq!(runner.skill_cd[0][0], 0);
        assert_eq!(runner.master_skill_cd[0], 4);
    }

    #[test]
    fn battle_animating_suppresses_unknown_close_taps() {
        let (close_t, close_f) = painted_probe_frame("confirm_close", [220, 190, 90]);
        let mut bank = HashMap::new();
        bank.insert("confirm_close".into(), close_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                unknown_limit: 20,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        runner.battle_turn = 1;

        let mut dev = FakeDevice::new(vec![Ok(close_f); 8]);
        for _ in 0..8 {
            let (t, _) = runner.tick(&mut dev);
            assert_eq!(t.act, "wait");
        }
        assert!(dev.taps.is_empty(), "should not tap unknown_close during Battle:Anim");
    }

    #[test]
    fn default_ally_target_prefers_highest_atk_slot_over_self() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.frontline_stats[0].atk = Some(14_647);
        runner.frontline_stats[1].atk = Some(9_669);
        runner.frontline_stats[2].atk = Some(19_687);
        assert_eq!(runner.default_ally_target(), 3);
    }

    #[test]
    fn battle_animating_survives_past_45_unknown_frames_into_next_turn() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                unknown_limit: 35,
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        runner.battle_turn = 1;

        let mut frames = vec![Ok(blank); 60];
        frames.push(Ok(atk_f));
        let mut dev = FakeDevice::new(frames);

        for i in 0..60 {
            let (t, _) = runner.tick(&mut dev);
            assert!(t.stop.is_none(), "unexpectedly stopped at tick {i}: {t:?}");
            assert_eq!(t.act, "wait");
        }
        let (next_turn, _) = runner.tick(&mut dev);
        assert_eq!(next_turn.screen, Screen::BattleSkill);
        assert!(next_turn.stop.is_none());
    }

    #[test]
    fn battle_animating_throttles_heavy_probes_and_resets_on_attack() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                unknown_limit: 20,
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        runner.battle_turn = 1;

        let mut dev = FakeDevice::new(vec![Ok(blank.clone()), Ok(blank.clone()), Ok(blank), Ok(atk_f)]);
        for i in 1..=3u32 {
            let (t, _) = runner.tick(&mut dev);
            assert_eq!(t.screen, Screen::Unknown);
            assert_eq!(runner.anim_ocr_counter, i);
        }
        // Next frame shows ATTACK: Layer 1 catches it immediately even on a throttled tick!
        let (t4, _) = runner.tick(&mut dev);
        assert_eq!(t4.screen, Screen::BattleSkill);
        assert_eq!(runner.anim_ocr_counter, 0);
    }

    #[test]
    fn battle_skill_fadein_high_score_waits_one_tick_before_opening_turn() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        // Slightly dimmed fade-in frame: matches `attack` (<0.05) but with score > 0.03.
        let mut dim_f = atk_f.clone();
        let probe = probe_by_name("attack").unwrap();
        for y in 0..20 {
            for x in 0..20 {
                dim_f.put_pixel(probe.rect.x1 + x, probe.rect.y1 + y, Rgb([170, 65, 32]));
            }
        }
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(dim_f), Ok(atk_f)]);

        let (t1, _) = runner.tick(&mut dev);
        assert_eq!(t1.screen, Screen::BattleSkill);
        assert_eq!(t1.act, "wait");
        assert!(t1.detail.contains("battle_fadein_wait"), "got: {}", t1.detail);
        assert_eq!(runner.battle_turn(), 0);
        assert!(dev.taps.is_empty());

        let (t2, _) = runner.tick(&mut dev);
        assert_eq!(t2.screen, Screen::BattleSkill);
        assert_eq!(runner.battle_turn(), 1);
        assert!(!dev.taps.is_empty());
    }

    #[test]
    fn picks_map_node_plaque_below_next_arrow_montgomery_layout() {
        let arrow_boxes = vec![OcrBox {
            text: "下一个".into(),
            score: 0.99,
            x0: 716.0,
            y0: 192.0,
            x1: 796.0,
            y1: 224.0,
        }];
        let anchor = find_next_arrow_in_ocr(&arrow_boxes).unwrap();
        assert_eq!(anchor, (756, 208));

        let local_boxes = vec![
            OcrBox { text: "1".into(), score: 0.99, x0: 785.0, y0: 320.0, x1: 805.0, y1: 344.0 },
            OcrBox { text: "蒙哥马利".into(), score: 0.99, x0: 710.0, y0: 392.0, x1: 802.0, y1: 418.0 },
            OcrBox { text: "亚历山德里亚".into(), score: 0.99, x0: 460.0, y0: 420.0, x1: 580.0, y1: 446.0 },
        ];
        let (tap, name) = pick_map_node_from_boxes(anchor, &local_boxes).unwrap();
        assert_eq!(name, "蒙哥马利");
        assert_eq!(tap, (756, 370));
    }

    #[test]
    fn quest_detail_shifts_taps_and_stops_instead_of_looping() {
        let (quest_t, quest_f) = painted_probe_frame("quest", [220, 170, 60]);
        let mut bank = HashMap::new();
        bank.insert("quest".into(), quest_t);
        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig { skill_wait_ms: 0, card_wait_ms: 0, ..Default::default() },
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(quest_f.clone()); 5]);

        for expected in 1..=4 {
            runner.state = FlowState::Init;
            let (t, _) = runner.tick(&mut dev);
            assert_eq!(t.screen, Screen::QuestDetail);
            assert_eq!(t.act, "decide");
            assert!(t.stop.is_none());
            assert_eq!(runner.quest_tap_attempts, expected);
        }
        // Retries must vary coordinates instead of tapping the same point 51 times.
        assert_ne!(dev.taps[0], dev.taps[1]);
        assert_ne!(dev.taps[1], dev.taps[2]);

        // 5th consecutive QuestDetail without reaching Support/Battle stops cleanly.
        runner.state = FlowState::Init;
        let (t5, _) = runner.tick(&mut dev);
        assert_eq!(t5.act, "quest_stuck");
        assert_eq!(t5.stop.as_deref(), Some("quest_stuck"));
    }

    #[test]
    fn battle_animating_recovers_from_accidental_status_modal() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        runner.battle_turn = 1;
        let mut dev = FakeDevice::new(vec![Ok(blank.clone())]);
        let status_boxes = vec![OcrBox {
            text: "状态数值".into(),
            score: 0.99,
            x0: 240.0,
            y0: 110.0,
            x1: 360.0,
            y1: 145.0,
        }];
        let (act, pos, stop, _) = runner
            .apply(Screen::Unknown, &blank, &status_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "close_status_modal");
        assert_eq!(pos, Some((1090, 80)));
        assert!(stop.is_none());
        assert_eq!(dev.taps, vec![(1090, 80)]);
    }

    #[test]
    fn empty_spot_taps_close_with_cooldown_and_resets_quest_attempts() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.state = FlowState::InStory;
        runner.quest_tap_attempts = 2;
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 4]);

        // Tick 1: taps top-left close button and resets quest_tap_attempts.
        runner.streak = 1;
        runner.state = runner.state.on_screen(Screen::EmptySpot);
        let (act1, pos1, stop1, _) = runner
            .apply(Screen::EmptySpot, &blank, &[], Some((95, 42)), Some("ocr_empty_spot_close"), &mut dev)
            .unwrap();
        assert_eq!(runner.state, FlowState::Navigating);
        assert_eq!(runner.quest_tap_attempts, 0);
        assert_eq!(act1, "close_empty_spot");
        assert_eq!(pos1, Some((95, 42)));
        assert!(stop1.is_none());

        // Ticks 2-3: cooldown suppresses double-taps during drawer close fade-out.
        for s in 2..=3 {
            runner.streak = s;
            let (act, pos, _, _) = runner
                .apply(Screen::EmptySpot, &blank, &[], Some((95, 42)), Some("ocr_empty_spot_close"), &mut dev)
                .unwrap();
            assert_eq!(act, "wait");
            assert!(pos.is_none());
        }

        // Tick 4: retries if drawer is still open.
        runner.streak = 4;
        let (act4, pos4, _, _) = runner
            .apply(Screen::EmptySpot, &blank, &[], Some((95, 42)), Some("ocr_empty_spot_close"), &mut dev)
            .unwrap();
        assert_eq!(act4, "close_empty_spot");
        assert_eq!(pos4, Some((95, 42)));
        assert_eq!(dev.taps, vec![(95, 42), (95, 42)]);
    }

    struct MockSupportOcr {
        pages: Vec<Vec<crate::support::SupportRow>>,
        idx: usize,
    }

    impl SupportOcr for MockSupportOcr {
        fn read_rows(&mut self, _frame: &RgbImage) -> Vec<crate::support::SupportRow> {
            let i = self.idx.min(self.pages.len().saturating_sub(1));
            self.idx += 1;
            self.pages[i].clone()
        }
    }

    fn mock_row(name: &str, click: (i32, i32)) -> crate::support::SupportRow {
        crate::support::SupportRow {
            anchor_y: click.1,
            servant_name: name.to_string(),
            level: Some(120),
            np_level: Some(5),
            skills: Some([10, 10, 10]),
            click,
        }
    }

    #[test]
    fn support_two_phase_search_prefers_primary_across_scrolls_and_falls_back_after_refresh() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let cfg = SupportConfig {
            class_filter: String::new(),
            servant_names: vec!["伊吹童子".into(), "阿尔托莉雅·卡斯特".into()],
            max_scrolls_per_refresh: 1,
            max_list_refresh: 2,
            ..Default::default()
        };

        // Case 1 (multi-enemy): Page 1 has secondary Castoria, Page 2 has primary Ibuki.
        // Must scroll past Castoria on Page 1 and pick Ibuki on Page 2.
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            cfg.clone(),
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![
                vec![mock_row("阿尔托莉雅。卡斯特", (480, 299))],
                vec![mock_row("伊吹童子", (480, 380))],
            ],
            idx: 0,
        }));
        runner.quest_intel.record_wave("multi", 1, 1, [10_000, 10_000, 10_000]);
        runner.current_quest = "multi".into();
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 2]);

        let (act1, _, _, d1) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(act1, "scroll_support");
        assert!(d1.contains("phase=primary"), "got: {d1}");

        let (act2, pos2, _, d2) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(act2, "pick_friend");
        assert_eq!(pos2, Some((480, 380)));
        assert!(d2.contains("picked=伊吹童子") && d2.contains("phase=primary"), "got: {d2}");

        // Case 2 (single-enemy): Page 1 has Ibuki, Page 2 has primary Castoria.
        let mut runner_st = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            cfg.clone(),
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![
                vec![mock_row("伊吹童子", (480, 299))],
                vec![mock_row("阿尔托莉雅。卡斯特", (480, 410))],
            ],
            idx: 0,
        }));
        runner_st.quest_intel.record_wave("single", 1, 1, [200_000, 0, 0]);
        runner_st.current_quest = "single".into();
        let mut dev_st = FakeDevice::new(vec![Ok(blank.clone()); 2]);

        let (a1, _, _, _) = runner_st.step_support(&blank, &mut dev_st).unwrap();
        assert_eq!(a1, "scroll_support");
        let (a2, p2, _, d_st) = runner_st.step_support(&blank, &mut dev_st).unwrap();
        assert_eq!(a2, "pick_friend");
        assert_eq!(p2, Some((480, 410)));
        assert!(d_st.contains("picked=阿尔托莉雅。卡斯特") && d_st.contains("mode=single_enemy"));

        // Case 3 (fallback after refresh): No primary anywhere in Pass 0 -> refresh -> pick secondary.
        let mut runner_fb = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            cfg,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![
                vec![mock_row("阿尔托莉雅。卡斯特", (480, 299))],
                vec![mock_row("摩根", (480, 320))],
                vec![mock_row("阿尔托莉雅。卡斯特", (480, 299))],
            ],
            idx: 0,
        }));
        runner_fb.quest_intel.record_wave("multi", 1, 1, [10_000, 10_000, 10_000]);
        runner_fb.current_quest = "multi".into();
        let mut dev_fb = FakeDevice::new(vec![Ok(blank.clone()); 3]);

        assert_eq!(runner_fb.step_support(&blank, &mut dev_fb).unwrap().0, "scroll_support");
        assert_eq!(runner_fb.step_support(&blank, &mut dev_fb).unwrap().0, "refresh_support");
        let (afb, pfb, _, dfb) = runner_fb.step_support(&blank, &mut dev_fb).unwrap();
        assert_eq!(afb, "pick_friend");
        assert_eq!(pfb, Some((480, 299)));
        assert!(
            dfb.contains("picked=阿尔托莉雅。卡斯特") && dfb.contains("phase=fallback"),
            "got: {dfb}"
        );
    }

    #[test]
    #[ignore = "inspects real 10_attack.png bottom bar OCR and class resolution"]
    fn inspects_real_10_attack_bottom_bar() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("fgo/assets/cn");
        for rel in ["artifacts/raw/10_attack.png", "logs/last_unknown.png"] {
            let sample = root.join(rel);
            if !sample.is_file() {
                continue;
            }
            let detect = Detect::from_dir(&assets);
            let frame = image::open(&sample).expect("open sample").to_rgb8();

            let mut runner = SceneRunner::new(detect, SceneConfig::default(), SupportConfig::default());
            runner.refresh_field_servants(&frame);
            let hud = runner.detect.battle_hud_snapshot(&frame);
            let stage = ocr_stage_pair(&frame);
            println!(
                "{rel}: servants={:?} stage={stage:?} skills_ready={:?} hougu={:?}",
                runner.field_servants, hud.skills_ready, hud.hougu_ready
            );
            assert_eq!(runner.field_servants, [418, 284, 355]);
        }
    }

    #[test]
    fn support_ranks_same_page_candidates_by_np_level_and_logs_skipped_stats() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let cfg = SupportConfig {
            class_filter: String::new(),
            servant_names: vec!["伊吹童子".into()],
            min_level: 90,
            skill_min: [6, 6, 6],
            max_scrolls_per_refresh: 2,
            max_list_refresh: 1,
            ..Default::default()
        };

        // Case 1: Same page has NP1 Lv100 above NP5 Lv120 -> must pick NP5 Lv120.
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            cfg.clone(),
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![
                crate::support::SupportRow {
                    anchor_y: 260,
                    servant_name: "伊吹童子".into(),
                    level: Some(100),
                    np_level: Some(1),
                    skills: Some([10, 10, 10]),
                    click: (480, 260),
                },
                crate::support::SupportRow {
                    anchor_y: 440,
                    servant_name: "伊吹童子".into(),
                    level: Some(120),
                    np_level: Some(5),
                    skills: Some([10, 10, 10]),
                    click: (480, 440),
                },
            ]],
            idx: 0,
        }));
        let mut dev = FakeDevice::new(vec![Ok(blank.clone())]);
        let (act, pos, _, detail) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(act, "pick_friend");
        assert_eq!(pos, Some((480, 440)));
        assert!(detail.contains("np=Some(5)") && detail.contains("lv=Some(120)"), "got: {detail}");

        // Case 2: Target row fails min_level -> scroll log records compact (lv/np/sk).
        let mut runner_skip = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            cfg,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![crate::support::SupportRow {
                anchor_y: 260,
                servant_name: "伊吹童子".into(),
                level: Some(70),
                np_level: Some(1),
                skills: Some([4, 4, 4]),
                click: (480, 260),
            }]],
            idx: 0,
        }));
        let mut dev_skip = FakeDevice::new(vec![Ok(blank.clone())]);
        let (act_s, _, _, detail_s) = runner_skip.step_support(&blank, &mut dev_skip).unwrap();
        assert_eq!(act_s, "scroll_support");
        assert!(
            detail_s.contains("伊吹童子(lv70/np1/sk4-4-4)"),
            "expected skipped target stats in log, got: {detail_s}"
        );
    }

    #[test]
    fn support_waits_one_tick_on_first_frame_before_selecting_class() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let cfg = SupportConfig {
            class_filter: "berserker".into(),
            ..Default::default()
        };
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { skill_wait_ms: 0, ..Default::default() },
            cfg,
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 2]);

        runner.streak = 1;
        let (act1, pos1, _, d1) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(act1, "wait");
        assert!(pos1.is_none());
        assert!(d1.contains("support_fadein_wait"), "got: {d1}");
        assert!(dev.taps.is_empty());

        runner.streak = 2;
        let (act2, pos2, _, d2) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(act2, "select_class");
        assert_eq!(pos2, Some((576, 128)));
        assert!(d2.contains("attempt=1/3"), "got: {d2}");
        assert_eq!(dev.taps, vec![(576, 128)]);
    }

    #[test]
    fn story_map_recenters_via_home_after_stall_and_stops_at_limit() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 5]);
        let map_boxes = vec![
            OcrBox {
                text: "管理室".into(),
                score: 0.99,
                x0: 90.0,
                y0: 28.0,
                x1: 160.0,
                y1: 56.0,
            },
            OcrBox {
                text: "管理室".into(),
                score: 0.99,
                x0: 800.0,
                y0: 400.0,
                x1: 870.0,
                y1: 428.0,
            },
        ];
        assert_eq!(find_home_exit_in_ocr(&map_boxes), Some((125, 42)));

        // Below threshold (streak=7) -> still wait.
        runner.streak = 7;
        let (a0, p0, s0, _) = runner
            .apply(Screen::StoryMap, &blank, &map_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(a0, "wait");
        assert!(p0.is_none() && s0.is_none());

        // Streak=8 -> taps `管理室` to exit to Home (attempt 1/2).
        runner.streak = 8;
        let (a1, p1, s1, d1) = runner
            .apply(Screen::StoryMap, &blank, &map_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(a1, "recenter_map_home");
        assert_eq!(p1, Some((125, 42)));
        assert!(s1.is_none() && d1.contains("attempt=1/2"), "got: {d1}");

        // Transitioning through Home must preserve `map_recenter_attempts`.
        runner.remember(Screen::Home);
        assert_eq!(runner.map_recenter_attempts, 1);

        // Second stall -> attempt 2/2.
        runner.streak = 8;
        let (a2, p2, s2, d2) = runner
            .apply(Screen::StoryMap, &blank, &map_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(a2, "recenter_map_home");
        assert_eq!(p2, Some((125, 42)));
        assert!(s2.is_none() && d2.contains("attempt=2/2"), "got: {d2}");

        // Third stall -> cleanly stops with `map_stuck`.
        runner.remember(Screen::Home);
        runner.streak = 8;
        let (a3, p3, s3, _) = runner
            .apply(Screen::StoryMap, &blank, &map_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(a3, "map_stuck");
        assert!(p3.is_none());
        assert_eq!(s3.as_deref(), Some("map_stuck"));
    }

    #[test]
    fn np_unusable_modal_dismisses_seals_slot_and_finishes_remaining_cards() {
        // Reproduces live log [T4163]-[T4174]:
        // 1. First BattleCommand taps `284` (card 2 selected as 行动一, NP 8 triggers "无法使用宝具").
        // 2. Dialog `ocr_dialog_np_unusable` taps 关闭, seals slot 2 for this turn, and switches
        //    FSM back to `BattlePhase::AwaitingCommand`.
        // 3. Recovery BattleCommand masks slot 2 NP, skips already-selected card `2`, and taps
        //    only the remaining 2 unselected normal cards.
        struct FixedPolicy;
        impl BattlePolicy for FixedPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                Vec::new()
            }
            fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
                if vision.is_hougu_ready()[2] {
                    "28413".into()
                } else {
                    "24135".into()
                }
            }
        }

        let cmd_f = painted_command_frame();
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_policy(Box::new(FixedPolicy));

        runner.battle_turn = 5;
        runner.pre_attack_hougu_ready = Some([false, false, true]);
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        let mut dev = FakeDevice::new(vec![Ok(cmd_f.clone()); 3]);

        // Step 1: Initial BattleCommand taps `2`, `8`, `4` and remembers `2` preceded NP `8`.
        runner.streak = 1;
        let (act1, _, _, d1) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "select_card");
        assert!(d1.contains("keys=284"), "got: {d1}");
        assert_eq!(runner.last_turn_np_slots, vec![2]);
        assert_eq!(runner.pre_seal_cmd_cards, vec!['2']);
        assert_eq!(runner.state, FlowState::InBattle(BattlePhase::Animating));

        // Step 2: "无法使用宝具" modal -> closes modal, marks slot 2 sealed, returns to AwaitingCommand.
        let (act2, pos2, stop2, _) = runner
            .apply(
                Screen::Dialog,
                &cmd_f,
                &[],
                Some((575, 455)),
                Some("ocr_dialog_np_unusable"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act2, "dismiss_np_unusable");
        assert_eq!(pos2, Some((575, 455)));
        assert!(stop2.is_none());
        assert_eq!(runner.turn_sealed_np, [false, false, true]);
        assert_eq!(runner.state, FlowState::InBattle(BattlePhase::AwaitingCommand));

        // Step 3: Recovery BattleCommand skips already-selected `2` and taps only `4` and `1`.
        dev.taps.clear();
        runner.streak = 1;
        let (act3, _, _, d3) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act3, "select_card");
        assert!(d3.contains("keys=41"), "got: {d3}");
        assert!(d3.contains("np_ready=[false, false, false]"), "got: {d3}");
        assert_eq!(dev.taps, vec![key_pos("4").unwrap(), key_pos("1").unwrap()]);
        assert_eq!(runner.state, FlowState::InBattle(BattlePhase::Animating));
    }

    #[test]
    fn mid_battle_takeover_respects_turn_sealed_np_without_pre_attack_cache() {
        // Reproduces live log [T001]-[T009]: starting mid-battle directly on `BATTLE_COMMAND`
        // (`turn=0`, `pre_attack_hougu_ready = None`) with slot 2 NP bar bright/full.
        // After `dismiss_np_unusable` marks slot 2 sealed, the recovery `BATTLE_COMMAND` must
        // mask slot 2 to `false` instead of looping on `keys=824`.
        struct FixedPolicy;
        impl BattlePolicy for FixedPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                Vec::new()
            }
            fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
                if vision.is_hougu_ready()[2] {
                    "82413".into()
                } else {
                    "24513".into()
                }
            }
        }

        let mut cmd_f = painted_command_frame();
        // Brighten slot 2's right-end NP bar (`x: 245+319*2..+17, y: 678..684`) so `pixel_ready[2]` is true.
        for y in 678..684u32 {
            for x in (245 + 319 * 2)..(262 + 319 * 2) {
                cmd_f.put_pixel(x, y, Rgb([240, 220, 120]));
            }
        }

        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_policy(Box::new(FixedPolicy));

        // Mid-battle takeover: `battle_turn == 0` and `pre_attack_hougu_ready == None`.
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        let mut dev = FakeDevice::new(vec![Ok(cmd_f.clone()); 3]);

        // Tick 1: tries `824`, pops "无法使用宝具".
        runner.streak = 1;
        let (_, _, _, d1) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert!(d1.contains("keys=824"), "got: {d1}");

        // Tick 2: dismisses modal and marks slot 2 sealed.
        let (act2, _, _, _) = runner
            .apply(
                Screen::Dialog,
                &cmd_f,
                &[],
                Some((641, 447)),
                Some("ocr_dialog_np_unusable"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act2, "dismiss_np_unusable");
        assert_eq!(runner.turn_sealed_np, [false, false, true]);

        // Tick 3: recovery must report `np_ready=[false, false, false]` and pick normal cards `245`.
        runner.streak = 1;
        let (_, _, _, d3) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert!(d3.contains("np_ready=[false, false, false]"), "got: {d3}");
        assert!(d3.contains("keys=245"), "got: {d3}");
    }

    #[test]
    fn empty_spot_blacklists_stale_progress_spot_and_allows_recenter() {
        // Reproduces live log [T3845]-[T3846]: tapping a stale `progress_spot` (`大神殿`) that
        // opens to `EMPTY_SPOT (ocr_empty_spot_only_free_quest)` must blacklist it so the next
        // `STORY_MAP` pass skips Tier 3 and reaches Tier 4 `recenter_map_home`.
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 3]);

        // Simulate Tier 3 having just tapped `大神殿`, then landing on `EMPTY_SPOT`.
        runner.last_progress_spot = Some("大神殿".into());
        runner.streak = 1;
        let (act, _, _, detail) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &[],
                Some((108, 44)),
                Some("ocr_empty_spot_only_free_quest"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act, "close_empty_spot");
        assert!(detail.contains("blacklisted=大神殿"), "got: {detail}");
        assert!(runner.empty_progress_spots.contains("大神殿"));
        assert!(runner.last_progress_spot.is_none());

        // Returning to `STORY_MAP` and reaching streak=8 must now trigger `recenter_map_home`.
        let map_boxes = vec![OcrBox {
            text: "管理室".into(),
            score: 0.99,
            x0: 80.0,
            y0: 28.0,
            x1: 150.0,
            y1: 56.0,
        }];
        runner.streak = 8;
        let (act2, pos2, stop2, _) = runner
            .apply(Screen::StoryMap, &blank, &map_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "recenter_map_home");
        assert_eq!(pos2, Some((115, 42)));
        assert!(stop2.is_none());
    }

    #[test]
    fn home_closes_bottom_menu_drawer_then_opens_chapter_via_ocr_next() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 4]);

        // Frame 1: Live Babylonia HOME screenshot with bottom menu drawer accidentally open.
        // Even though "下一个" is visible, the open menu drawer must be closed first.
        let home_with_menu = vec![
            OcrBox { text: "下一个".into(), score: 0.99, x0: 575.0, y0: 120.0, x1: 645.0, y1: 156.0 },
            OcrBox { text: "巴比伦尼亚".into(), score: 0.99, x0: 760.0, y0: 210.0, x1: 960.0, y1: 255.0 },
            OcrBox { text: "关闭".into(), score: 0.99, x0: 1120.0, y0: 465.0, x1: 1210.0, y1: 505.0 },
            OcrBox { text: "终端".into(), score: 0.99, x0: 100.0, y0: 580.0, x1: 180.0, y1: 625.0 },
            OcrBox { text: "编队".into(), score: 0.99, x0: 260.0, y0: 580.0, x1: 340.0, y1: 625.0 },
        ];
        runner.streak = 1;
        let (act1, pos1, stop1, d1) = runner
            .apply(Screen::Home, &blank, &home_with_menu, None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "close_home_menu");
        assert_eq!(pos1, Some((1165, 485)));
        assert!(stop1.is_none());
        assert_eq!(d1, "ocr_home_menu_close");

        // Frame 2 (after cooldown expires): Menu closed, template bank empty (simulating
        // `chapter_next.png` mismatch on Babylonia dark crest) -> Tier 1 OCR opens chapter.
        let home_clean = vec![
            OcrBox { text: "下一个".into(), score: 0.99, x0: 575.0, y0: 120.0, x1: 645.0, y1: 156.0 },
            OcrBox { text: "巴比伦尼亚".into(), score: 0.99, x0: 760.0, y0: 210.0, x1: 960.0, y1: 255.0 },
        ];
        runner.home_cool = 0;
        runner.streak = 2;
        let (act2, pos2, stop2, d2) = runner
            .apply(Screen::Home, &blank, &home_clean, None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "open_chapter");
        assert_eq!(pos2, Some((730, 208)));
        assert!(stop2.is_none());
        assert!(d2.contains("ocr_chapter_next=(610,138)"), "got: {d2}");
    }

    #[test]
    fn home_opens_chapter_by_progress_name_when_next_art_text_is_missed() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        if !quests_dir.is_dir() {
            return;
        }
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.story_progress = StoryProgressTracker::load(&quests_dir, None);
        runner.story_progress.set_position(107, 0, 0); // 第七特异点 巴比伦尼亚
        let mut dev = FakeDevice::new(vec![Ok(blank.clone())]);

        // Reproduces live Babylonia HOME where stylized "下一个" art text is missed by OCR,
        // while printed chapter banner text ("第七特异点" / "巴比伦尼亚") is clean.
        let babylonia_boxes = vec![
            OcrBox { text: "蓝图".into(), score: 0.99, x0: 460.0, y0: 210.0, x1: 505.0, y1: 240.0 },
            OcrBox { text: "第七特异点".into(), score: 0.99, x0: 980.0, y0: 145.0, x1: 1120.0, y1: 178.0 },
            OcrBox { text: "巴比伦尼亚".into(), score: 0.99, x0: 860.0, y0: 220.0, x1: 1020.0, y1: 258.0 },
        ];
        runner.streak = 1;
        let (act, pos, stop, detail) = runner
            .apply(Screen::Home, &blank, &babylonia_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "open_chapter");
        assert!(pos.is_some());
        assert!(stop.is_none());
        assert!(detail.contains("ocr_chapter_name=第七特异点"), "got: {detail}");
    }

    #[test]
    fn home_scrolls_chapter_list_down_and_up_then_stops_with_home_stuck() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 10]);

        let other_boxes = vec![
            OcrBox { text: "第四特异点".into(), score: 0.99, x0: 720.0, y0: 420.0, x1: 880.0, y1: 455.0 },
        ];

        // Streak 1 -> 1-frame debounce wait.
        runner.streak = 1;
        let (a0, _, s0, _) = runner
            .apply(Screen::Home, &blank, &other_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(a0, "wait");
        assert!(s0.is_none());

        // Scrolls 1..=3 swipe down, scrolls 4..=6 swipe up.
        for i in 1..=6u32 {
            runner.home_cool = 0;
            runner.streak = i + 1;
            let (act, _, stop, detail) = runner
                .apply(Screen::Home, &blank, &other_boxes, None, None, &mut dev)
                .unwrap();
            assert_eq!(act, "home_scroll");
            assert!(stop.is_none());
            let expect_dir = if i <= 3 { "dir=down" } else { "dir=up" };
            assert!(detail.contains(expect_dir), "scroll {i}: {detail}");
        }
        assert_eq!(dev.swipes.len(), 6);
        assert!(dev.swipes[0].1 > dev.swipes[0].3, "expected downward swipe");
        assert!(dev.swipes[3].1 < dev.swipes[3].3, "expected upward swipe");

        // After exhausting scrolls -> cleanly stops with `home_stuck` and right-side OCR preview.
        runner.home_cool = 0;
        runner.streak = 8;
        let (a_end, p_end, s_end, d_end) = runner
            .apply(Screen::Home, &blank, &other_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(a_end, "home_stuck");
        assert!(p_end.is_none());
        assert_eq!(s_end.as_deref(), Some("home_stuck"));
        assert!(d_end.contains("第四特异点"), "got: {d_end}");
    }

    #[test]
    fn loading_frames_do_not_exhaust_unknown_limit_for_post_load_transition() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                unknown_limit: 35,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let loading_boxes = vec![OcrBox {
            text: "连接中..".into(),
            score: 0.99,
            x0: 960.0,
            y0: 650.0,
            x1: 1100.0,
            y1: 690.0,
        }];

        // 14 frames black fade-out + 20 frames "连接中.." + 15 frames blue map-entry cutscene
        // (total 49 frames > unknown_limit=35) must NOT trigger `unknown_limit`.
        for _ in 0..14 {
            assert!(runner.advance_unknown_counters(&[]).is_none());
        }
        for _ in 0..20 {
            assert!(runner.advance_unknown_counters(&loading_boxes).is_none());
        }
        assert_eq!(runner.unknown_streak, 0);
        assert_eq!(runner.loading_streak, 20);

        for _ in 0..15 {
            assert!(runner.advance_unknown_counters(&[]).is_none());
        }
        assert_eq!(runner.unknown_streak, 15);

        // Frozen infinite loading still stops cleanly at LOADING_STOP_LIMIT (100).
        let mut frozen_stop = None;
        for _ in 0..85 {
            if let Some(reason) = runner.advance_unknown_counters(&loading_boxes) {
                frozen_stop = Some(reason);
                break;
            }
        }
        assert_eq!(frozen_stop.as_deref(), Some("unknown_limit"));
    }


