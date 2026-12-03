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
        let mut dev = FakeDevice::new(vec![Ok(quest_f.clone()); 25]);

        // Tick 1: fade-in debounce waits before first tap.
        let (t0, _) = runner.tick(&mut dev);
        assert_eq!(t0.screen, Screen::QuestDetail);
        assert_eq!(t0.act, "wait");
        assert_eq!(t0.detail, "quest_fadein_wait");
        assert!(dev.taps.is_empty());

        for expected in 1..=4 {
            let (t, _) = runner.tick(&mut dev);
            assert_eq!(t.screen, Screen::QuestDetail);
            assert_eq!(t.act, "decide");
            assert!(t.stop.is_none());
            assert_eq!(runner.quest_tap_attempts, expected);
            for _ in 0..TAP_COOLDOWN {
                let (tw, _) = runner.tick(&mut dev);
                assert_eq!(tw.act, "wait");
                assert_eq!(tw.detail, "quest_cooldown");
            }
        }
        // Retries must vary coordinates and stay inside the top quest card (`y <= 245`).
        assert_eq!(dev.taps.len(), 4);
        for &(tx, ty) in &dev.taps {
            assert!((500..=1200).contains(&tx) && (140..=250).contains(&ty), "tap out of card: ({tx},{ty})");
        }
        assert_ne!(dev.taps[0], dev.taps[1]);
        assert_ne!(dev.taps[1], dev.taps[2]);
        assert_ne!(dev.taps[2], dev.taps[3]);
        assert_ne!(dev.taps[0], dev.taps[3]);

        // 5th attempt after cooldown expires stops cleanly with quest_stuck.
        let (t_stuck, _) = runner.tick(&mut dev);
        assert_eq!(t_stuck.act, "quest_stuck");
        assert_eq!(t_stuck.stop.as_deref(), Some("quest_stuck"));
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
            smart_selection: false,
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
            smart_selection: false,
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
            smart_selection: false,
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
    fn smart_support_uses_recommend_tab_instant_picks_lv120_np5_and_refreshes_with_confirm() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut cfg = SupportConfig::default();
        cfg.max_scrolls_per_refresh = 1;
        cfg.max_list_refresh = 3;

        // Paint cyan glow on Recommend tab (cx=90, cy=128).
        let mut rec_frame = blank.clone();
        for y in 132..152u32 {
            for x in 80..100u32 {
                rec_frame.put_pixel(x, y, Rgb([70, 195, 250]));
            }
        }

        let mut kama_np2 = mock_row("迦摩", (480, 420));
        kama_np2.np_level = Some(2);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { skill_wait_ms: 0, ..Default::default() },
            cfg,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![
                vec![mock_row("阿尔托莉雅·卡斯特", (480, 260)), kama_np2.clone()],
                vec![kama_np2],
                vec![mock_row("迦摩", (480, 420))],
            ],
            idx: 0,
        }));
        runner.current_quest = "你好，太阳女神".into();
        runner.quest_intel.record_wave("你好，太阳女神", 1, 1, [521_060, 0, 0]);
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 6]);

        // Tick 1: fade-in wait targets `recommend` ("推荐").
        runner.streak = 1;
        let (a1, _, _, d1) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(a1, "wait");
        assert!(d1.contains("class=recommend"), "got: {d1}");

        // Tick 2: taps Recommend tab (90, 128).
        runner.streak = 2;
        let (a2, p2, _, d2) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!(a2, "select_class");
        assert_eq!(p2, Some((90, 128)));
        assert!(d2.contains("class=recommend"), "got: {d2}");

        // Tick 3: Page 1 has Good Castoria (filtered) + Lv.120 NP2 Kama (not NP5) -> keeps scrolling.
        runner.streak = 3;
        let (a3, _, _, _) = runner.step_support(&rec_frame, &mut dev).unwrap();
        assert_eq!(a3, "scroll_support");

        // Tick 4: Scroll budget exhausted without Lv.120 NP5 -> taps 列表更新 (932,128) + 是 (837,563).
        dev.taps.clear();
        runner.streak = 4;
        let (a4, _, _, _) = runner.step_support(&rec_frame, &mut dev).unwrap();
        assert_eq!(a4, "refresh_support");
        assert_eq!(dev.taps, vec![(932, 128), (837, 563)]);

        // Tick 5: Refreshed recommend page has Lv.120 NP5 Kama -> picks immediately.
        runner.streak = 5;
        let (a5, p5, _, d5) = runner.step_support(&rec_frame, &mut dev).unwrap();
        assert_eq!(a5, "pick_friend");
        assert_eq!(p5, Some((480, 420)));
        assert!(
            d5.contains("picked=迦摩") && d5.contains("phase=lv120_np5") && d5.contains("avoid_good=true"),
            "got: {d5}"
        );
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

    #[test]
    fn loading_streak_still_widens_scoped_fsm_to_init_for_resync() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.state = FlowState::Navigating;
        let bg_battle_hud = vec![OcrBox {
            text: "战斗场次".into(),
            score: 0.99,
            x0: 620.0,
            y0: 15.0,
            x1: 720.0,
            y1: 42.0,
        }];
        for _ in 0..12 {
            assert!(runner.advance_unknown_counters(&bg_battle_hud).is_none());
        }
        assert_eq!(
            runner.state,
            FlowState::Init,
            "Navigating seeing background battle HUD should widen to Init after 12 frames"
        );
    }

    #[test]
    fn peek_cards_before_skills_feeds_real_hand_without_double_ticking_turn() {
        use std::sync::{Arc, Mutex};

        struct SpyPolicy {
            seen_colors: Arc<Mutex<Vec<[i32; 5]>>>,
        }
        impl BattlePolicy for SpyPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                self.seen_colors.lock().unwrap().push(vision.get_card_color());
                Vec::new()
            }
            fn select_cards(&mut self, _: &dyn BattleVision) -> String {
                "123".into()
            }
        }

        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let cmd_f = painted_command_frame();
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                auto_master_skill: true,
                peek_cards_before_skills: true,
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_policy(Box::new(SpyPolicy {
            seen_colors: Arc::clone(&seen),
        }));
        runner.skill_cd[0][0] = 4;

        let mut dev = FakeDevice::new(vec![
            Ok(atk_f.clone()),
            Ok(cmd_f.clone()),
            Ok(atk_f),
            Ok(cmd_f),
        ]);

        // Tick 1: BattleSkill -> peeks cards via ATTACK (turn opens once: turn=1).
        let (t1, _) = runner.tick(&mut dev);
        assert_eq!(t1.act, "peek_cards");
        assert_eq!(t1.tap, key_pos("ATTACK"));
        assert_eq!(runner.battle_turn(), 1);
        assert_eq!(runner.skill_cd[0][0], 4);

        // Tick 2: BattleCommand -> captures 5 cards and taps 返回 (1150, 658).
        let (t2, _) = runner.tick(&mut dev);
        assert_eq!(t2.act, "peek_cards_back");
        assert_eq!(t2.tap, Some((1150, 658)));
        assert_eq!(runner.battle_turn(), 1);
        assert!(runner.peeked_hand.is_some());

        // Tick 3: Back on BattleSkill -> turn must stay 1, CD must not double-tick,
        // and policy::skill_actions must receive the exact peeked 5-card colors.
        let (t3, _) = runner.tick(&mut dev);
        assert_eq!(t3.act, "attack");
        assert_eq!(runner.battle_turn(), 1);
        assert_eq!(runner.skill_cd[0][0], 4);
        let recorded = seen.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        // painted_command_frame(): slots 0..2 are blue (Arts=0), slots 2..5 are red (Buster=2).
        assert_eq!(recorded[0], [0, 0, 2, 2, 2]);

        // Tick 4: Real BattleCommand -> selects cards and clears peeked_hand.
        let (t4, _) = runner.tick(&mut dev);
        assert_eq!(t4.act, "select_card");
        assert!(runner.peeked_hand.is_none());
    }

    #[test]
    fn detects_sealed_np_slots_and_selected_command_cards_from_ocr() {
        let boxes = vec![
            OcrBox { text: "宝具封印".into(), score: 0.99, x0: 360.0, y0: 190.0, x1: 500.0, y1: 235.0 },
            OcrBox { text: "宝具封印".into(), score: 0.99, x0: 780.0, y0: 190.0, x1: 920.0, y1: 235.0 },
            OcrBox { text: "行动一".into(), score: 0.99, x0: 820.0, y0: 470.0, x1: 930.0, y1: 515.0 },
        ];
        assert_eq!(
            super::battle_exec::detect_sealed_np_slots(&boxes),
            [true, false, true]
        );
        assert_eq!(
            super::battle_exec::detect_selected_cmd_cards(&boxes),
            vec!['4']
        );
    }

    #[test]
    fn battle_animating_recovers_when_stuck_on_command_screen_with_selected_card() {
        // Reproduces live log [T6694]-[T7011]: NP3 sealed popup was dismissed by tap #2 ('3'),
        // leaving Card 4 selected as 行动一 on BattleCommand while FSM is in Battle:Anim.
        let cmd_f = painted_command_frame();
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.battle_turn = 3;
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        runner.last_turn_np_slots = vec![2];
        runner.streak = 8;

        let stuck_boxes = vec![
            OcrBox { text: "充能".into(), score: 0.99, x0: 420.0, y0: 55.0, x1: 470.0, y1: 80.0 },
            OcrBox { text: "宝具封印".into(), score: 0.99, x0: 360.0, y0: 190.0, x1: 500.0, y1: 235.0 },
            OcrBox { text: "宝具封印".into(), score: 0.99, x0: 780.0, y0: 190.0, x1: 920.0, y1: 235.0 },
            OcrBox { text: "行动一".into(), score: 0.99, x0: 820.0, y0: 470.0, x1: 930.0, y1: 515.0 },
            OcrBox { text: "返回".into(), score: 0.99, x0: 1100.0, y0: 635.0, x1: 1200.0, y1: 680.0 },
        ];
        assert!(!is_loading_or_battle_transition(&stuck_boxes));

        let mut dev = FakeDevice::new(vec![Ok(cmd_f.clone())]);
        let (act, pos, stop, detail) = runner
            .apply(Screen::Unknown, &cmd_f, &stuck_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "recover_battle_command");
        assert!(pos.is_none() && stop.is_none());
        assert_eq!(runner.state, FlowState::InBattle(BattlePhase::AwaitingCommand));
        assert_eq!(runner.turn_sealed_np, [true, false, true]);
        assert_eq!(runner.pre_seal_cmd_cards, vec!['4']);
        assert!(detail.contains("sealed=[true, false, true]"), "got: {detail}");
    }

    #[test]
    fn battle_animating_unknown_counter_ignores_charge_hud_and_stops_at_200() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                unknown_limit: 35,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        let charge_hud = vec![OcrBox {
            text: "充能".into(),
            score: 0.99,
            x0: 420.0,
            y0: 55.0,
            x1: 470.0,
            y1: 80.0,
        }];

        let mut stopped_at = None;
        for tick in 1..=205 {
            let boxes = if tick % 4 == 1 { &charge_hud[..] } else { &[] };
            if runner.advance_unknown_counters(boxes).is_some() {
                stopped_at = Some(tick);
                break;
            }
        }
        assert_eq!(stopped_at, Some(200));
    }

    #[test]
    fn reinforcement_spawn_hp_increase_does_not_pollute_facecard_calibration() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.field_servants = [418, 284, 444];
        runner.last_turn_stage = 1;
        runner.last_turn_enemy_hp = [80_000, 60_000, 0];
        runner.last_turn_pred_raw_dmg = 80_000;
        runner.last_turn_pred_eff_dmg = 80_000;
        runner.last_turn_np_slots.clear();

        // Slot 2 spawned a fresh 65_000 HP reinforcement while Slot 0 dropped to 50_000:
        // total HP delta is a misleading +25_000 (0.31x), which would pass 0.30..=3.00 without the guard.
        runner.update_calibration_from_last_turn(Some((1, [50_000, 0, 65_000])), None);
        assert_eq!(runner.calibration.facecard_samples, 0);
        assert_eq!(runner.calibration.facecard_scale(), 1.0);

        // Single-NP turn with reinforcement still calibrates cleanly when animation OCR captured total damage.
        runner.last_turn_np_slots = vec![2];
        runner.last_turn_pred_raw_dmg = 180_000;
        runner.last_turn_pred_eff_dmg = 180_000;
        runner.last_turn_ocr_total_dmg = Some(198_000);
        runner.update_calibration_from_last_turn(Some((1, [50_000, 0, 120_000])), None);
        assert!(runner.calibration.np_dmg_scale(444) > 1.0);
    }

    #[test]
    fn support_np_plus_single_dps_facecards_calibrates_dps_only_with_min_roll_alignment() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.field_servants = [418, 284, 444];
        runner.last_turn_stage = 1;
        runner.last_turn_enemy_hp = [200_000, 0, 0];
        // Castoria support NP (slot 1) + 2 facecards by #444 (e.g. `keys=735`).
        runner.last_turn_np_slots = vec![1];
        runner.last_turn_facecard_servants = vec![444];

        // If `pred_eff = 27_000` (at 0.90 min-roll), exact 1.00 mean-roll observation (`30_000`)
        // should align to 30_000 / (27_000 / 0.90) = 1.00x and keep scale at 1.00!
        runner.last_turn_pred_raw_dmg = 27_000;
        runner.last_turn_pred_eff_dmg = 27_000;
        runner.update_calibration_from_last_turn(Some((1, [170_000, 0, 0])), None);
        assert!(
            (runner.calibration.facecard_scale_for(444) - 1.0).abs() < 1e-6,
            "exact mean roll after MIN_ROLL alignment must not inflate fc_scale: {}",
            runner.calibration.facecard_scale_for(444)
        );

        // If #444 actually hits 60_000 against mean 30_000 (2.0x unmodeled crit/Grail), only #444 rises;
        // Ciel (#418) and Castoria (#284) stay isolated when #444 later queries its own scale vs theirs.
        runner.last_turn_enemy_hp = [200_000, 0, 0];
        runner.update_calibration_from_last_turn(Some((1, [140_000, 0, 0])), None);
        assert!(runner.calibration.facecard_scale_for(444) > 1.15);
        assert!(
            runner.calibration.facecard_scale_for(444) > runner.calibration.facecard_scale_for(418),
            "per-servant facecard scale for #444 should exceed #418"
        );
    }

    #[test]
    fn story_map_waits_fadein_then_taps_badged_boss_node_when_next_arrow_missing() {
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([28, 18, 22]));
        // Draw orange quest badge `1` on the Boss node around (1080, 538) with a white digit hole.
        for y in 520..=556 {
            for x in 1063..=1097 {
                let dx = x as i32 - 1080;
                let dy = y as i32 - 538;
                if dx * dx + dy * dy <= 17 * 17 {
                    let is_digit = (dx.abs() <= 2) && (dy.abs() <= 9);
                    let px = if is_digit {
                        Rgb([250, 248, 240])
                    } else {
                        Rgb([235, 72, 22])
                    };
                    frame.put_pixel(x, y, px);
                }
            }
        }
        // Draw decoy Final Order HUD orange badge `2` in bottom-left (430, 565) — must be ignored!
        for y in 548..=582 {
            for x in 413..=447 {
                let dx = x as i32 - 430;
                let dy = y as i32 - 565;
                if dx * dx + dy * dy <= 16 * 16 {
                    frame.put_pixel(x, y, Rgb([235, 72, 22]));
                }
            }
        }

        let badges = find_map_quest_badges(&frame);
        assert_eq!(badges.len(), 1, "should detect only the map quest badge, got {badges:?}");
        assert!((badges[0].0 - 1080).abs() <= 2 && (badges[0].1 - 538).abs() <= 2);

        let boxes = vec![
            OcrBox { text: "管理室".into(), score: 0.99, x0: 80.0, y0: 28.0, x1: 150.0, y1: 56.0 },
            OcrBox { text: "波斯湾".into(), score: 0.99, x0: 985.0, y0: 570.0, x1: 1075.0, y1: 605.0 },
            OcrBox { text: "完成 5/9".into(), score: 0.95, x0: 360.0, y0: 540.0, x1: 425.0, y1: 580.0 },
        ];
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(frame.clone()); 4]);

        // Frame 1 (`streak=1`): must wait cleanly for map transition to settle.
        runner.streak = 1;
        let (act1, pos1, stop1, d1) = runner
            .apply(Screen::StoryMap, &frame, &boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "wait");
        assert!(pos1.is_none() && stop1.is_none() && d1 == "map_fadein_wait");

        // Frame 3 (`streak=3`): even with 0px `"下一个"`, pairs orange badge with `波斯湾` plaque.
        runner.streak = 3;
        let (act3, pos3, stop3, d3) = runner
            .apply(Screen::StoryMap, &frame, &boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act3, "tap_badged_spot");
        assert_eq!(pos3, Some((1030, 553)));
        assert!(stop3.is_none() && d3.contains("badge_spot=波斯湾"), "got: {d3}");

        // Next retry with `map_cool=0` shifts tap_y upward (`cy - 50 = 538`) for tall Boss hitboxes.
        runner.map_cool = 0;
        let (act4, pos4, _, _) = runner
            .apply(Screen::StoryMap, &frame, &boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act4, "tap_badged_spot");
        assert_eq!(pos4, Some((1030, 538)));
    }

    #[test]
    fn find_map_quest_badges_matches_real_03_map_nodes() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../artifacts/raw/03_map.png");
        let Ok(img) = image::open(&path) else {
            return;
        };
        let rgb = img.to_rgb8();
        let badges = find_map_quest_badges(&rgb);
        assert!(
            badges.iter().any(|&(bx, by)| (bx - 684).abs() <= 10 && (by - 321).abs() <= 10),
            "expected main-node badge near (684,321) in 03_map.png, got {badges:?}"
        );
    }

    #[test]
    fn peek_cards_captures_sealed_np_for_skill_planning_and_masks_ready() {
        use std::sync::{Arc, Mutex};
        struct CaptureSealPolicy {
            seen_sealed: Arc<Mutex<Vec<[bool; 3]>>>,
            seen_ready: Arc<Mutex<Vec<[bool; 3]>>>,
        }
        impl BattlePolicy for CaptureSealPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, vision: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                self.seen_sealed.lock().unwrap().push(vision.is_hougu_sealed());
                self.seen_ready.lock().unwrap().push(vision.is_hougu_ready());
                Vec::new()
            }
            fn select_cards(&mut self, _: &dyn BattleVision) -> String { "123".into() }
            fn target(&self) -> i32 { 0 }
        }

        let (atk_t, mut atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        // Paint slot 2 NP bar bright white (y: 678..684, x: 883..900) -> pre_attack_hougu_ready[2] = true.
        for y in 678..684u32 {
            for x in (245 + 319 * 2)..(262 + 319 * 2) {
                atk_f.put_pixel(x, y, Rgb([245, 245, 245]));
            }
        }
        // Paint a 16x16 textured `hougusealed` badge on slot 2 NP banner (x=785, y=190).
        let mut seal_bytes = Vec::with_capacity(16 * 16 * 3);
        let mut cmd_f = painted_command_frame();
        for dy in 0..16u32 {
            for dx in 0..16u32 {
                let c = if (dx + dy) % 2 == 0 { [245u8, 40, 40] } else { [60u8, 15, 15] };
                seal_bytes.extend_from_slice(&c);
                cmd_f.put_pixel(315 + 225 * 2 + 20 + dx, 190 + dy, Rgb(c));
            }
        }
        let seal_t = Template::from_rgb("hougusealed", 16, 16, seal_bytes);

        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);
        bank.insert("hougusealed".into(), seal_t);

        let seen_sealed = Arc::new(Mutex::new(Vec::new()));
        let seen_ready = Arc::new(Mutex::new(Vec::new()));
        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                peek_cards_before_skills: true,
                auto_master_skill: true,
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_policy(Box::new(CaptureSealPolicy {
            seen_sealed: Arc::clone(&seen_sealed),
            seen_ready: Arc::clone(&seen_ready),
        }));
        runner.skill_cd[0][0] = 4;

        let mut dev = FakeDevice::new(vec![
            Ok(atk_f.clone()),
            Ok(cmd_f.clone()),
            Ok(atk_f),
            Ok(cmd_f),
        ]);

        let (t1, _) = runner.tick(&mut dev);
        assert_eq!(t1.act, "peek_cards");
        let (t2, _) = runner.tick(&mut dev);
        assert_eq!(t2.act, "peek_cards_back");
        assert!(t2.detail.contains("sealed=[false, false, true]"), "got: {}", t2.detail);
        assert_eq!(runner.turn_sealed_np, [false, false, true]);

        let (t3, _) = runner.tick(&mut dev);
        assert_eq!(t3.act, "attack");
        let sealed_log = seen_sealed.lock().unwrap();
        let ready_log = seen_ready.lock().unwrap();
        assert_eq!(sealed_log[0], [false, false, true]);
        assert!(!ready_log[0][2], "SkillPlanning vision must mask sealed slot 2 NP");
    }

    #[test]
    fn battle_command_waits_on_streak1_when_any_card_color_is_missing() {
        let mut partial_cmd = painted_command_frame();
        // Wipe card slot 4 (x0 = 55 + 257*4 = 1083) so `get_card_color` returns `-1` at idx 4.
        for y in 520..592u32 {
            for x in (55 + 257 * 4)..(55 + 257 * 4 + 60) {
                partial_cmd.put_pixel(x, y, Rgb([10, 10, 10]));
            }
        }
        let settled_cmd = painted_command_frame();

        // 1) Normal card selection: streak=1 with partial `-1` hand must wait (`card_flyout_wait`),
        // then streak=2 with settled hand selects cards cleanly.
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        let mut dev = FakeDevice::new(vec![Ok(partial_cmd.clone()), Ok(settled_cmd.clone())]);
        runner.streak = 1;
        let (act1, pos1, _, d1) = runner
            .apply(Screen::BattleCommand, &partial_cmd, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "wait");
        assert!(pos1.is_none() && d1 == "card_flyout_wait");

        runner.streak = 2;
        let (act2, _, _, _) = runner
            .apply(Screen::BattleCommand, &settled_cmd, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "select_card");

        // 2) `peeking_cards` on streak=1 with partial `-1` hand must also wait before backing out.
        runner.peeking_cards = true;
        runner.streak = 1;
        let (pact, ppos, _, pd) = runner
            .apply(Screen::BattleCommand, &partial_cmd, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(pact, "wait");
        assert!(ppos.is_none() && pd == "card_flyout_wait");
        assert!(runner.peeking_cards, "must keep peeking_cards=true while waiting");
    }

    #[test]
    fn unknown_close_falls_back_to_banner_close_and_last_unknown_sample() {
        // Synthetic frame with FGO's standard top-right diamond `×` badge (no text OCR hit).
        let mut banner_frame = RgbImage::from_pixel(1280, 720, Rgb([45, 55, 75]));
        let (cx, cy) = (1245i32, 32i32);
        for y in (cy - 20)..=(cy + 20) {
            for x in (cx - 20)..=(cx + 20) {
                if (x - cx).abs() + (y - cy).abs() <= 20 {
                    banner_frame.put_pixel(x as u32, y as u32, Rgb([235, 238, 245]));
                }
            }
        }
        for d in -11..=11 {
            for dy in -2..=2 {
                banner_frame.put_pixel((cx + d) as u32, (cy + d + dy) as u32, Rgb([20, 35, 65]));
                banner_frame.put_pixel((cx + d) as u32, (cy - d + dy) as u32, Rgb([20, 35, 65]));
            }
        }

        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(banner_frame.clone())]);
        runner.streak = 6; // UNKNOWN_CLOSE_AFTER
        let (act, pos, stop, detail) = runner
            .apply(Screen::Unknown, &banner_frame, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "unknown_close");
        assert!(stop.is_none());
        assert_eq!(detail, "banner_close_x");
        let tap = pos.expect("must tap top-right diamond X");
        assert!((tap.0 - cx).abs() <= 2 && (tap.1 - cy).abs() <= 2);
        assert_eq!(dev.taps.len(), 1);

        // When loading text is present, `unknown_close` must NOT tap `banner_close_x`.
        let mut dev_load = FakeDevice::new(vec![Ok(banner_frame.clone())]);
        let loading_ocr = vec![OcrBox {
            text: "加载中".into(),
            score: 0.99,
            x0: 900.0,
            y0: 650.0,
            x1: 1000.0,
            y1: 690.0,
        }];
        let (act_load, pos_load, _, _) = runner
            .apply(Screen::Unknown, &banner_frame, &loading_ocr, None, None, &mut dev_load)
            .unwrap();
        assert_eq!(act_load, "unknown_close_miss");
        assert!(pos_load.is_none());
        assert!(dev_load.taps.is_empty());

        // Real-screenshot regression on logs/last_unknown.png (when present on macOS).
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let last_unknown = root.join("logs/last_unknown.png");
        if last_unknown.is_file() {
            let real_frame = image::open(&last_unknown).expect("open last_unknown").to_rgb8();
            let boxes = crate::vision_ocr::ocr_image(&real_frame);
            let ocr_hit = crate::ocr_screen::classify_ocr_boxes(
                &boxes,
                FlowState::SelectingSupport.allowed_screens(),
            );
            let graphic_pos = runner.detect.find_banner_close(&real_frame);
            assert!(
                ocr_hit.as_ref().is_some_and(|h| h.screen == Screen::Banner) || graphic_pos.is_some(),
                "expected Banner OCR or graphic banner_close on last_unknown.png; ocr_hit={ocr_hit:?} graphic_pos={graphic_pos:?}"
            );
            assert!(
                graphic_pos.is_some_and(|p| (1225..=1260).contains(&p.0) && (22..=50).contains(&p.1)),
                "graphic_pos={graphic_pos:?}"
            );
        }

        for rel in [
            "artifacts/raw/01_home.png",
            "artifacts/raw/03_map.png",
            "artifacts/raw/05_skip.png",
            "artifacts/raw/07_quest.png",
            "artifacts/raw/08_support.png",
            "artifacts/raw/09_formation.png",
            "artifacts/raw/10_attack.png",
            "artifacts/raw/11_result.png",
            "artifacts/raw/13_master_equip.png",
        ] {
            let p = root.join(rel);
            if p.is_file() {
                let im = image::open(&p).expect("open raw sample").to_rgb8();
                assert_eq!(
                    runner.detect.find_banner_close(&im),
                    None,
                    "false positive on {rel}"
                );
            }
        }
    }

    #[test]
    fn quest_detail_stays_in_navigating_and_retries_without_support_lockout() {
        let (quest_t, quest_f) = painted_probe_frame("quest", [220, 170, 60]);
        let mut bank = HashMap::new();
        bank.insert("quest".into(), quest_t);
        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig { skill_wait_ms: 0, card_wait_ms: 0, ..Default::default() },
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(quest_f); 25]);

        // Without manually resetting state to Init, QuestDetail must stay in Navigating
        // and retry attempts 1..=4 (respecting quest_fadein_wait + TAP_COOLDOWN) before quest_stuck.
        let (tw, _) = runner.tick(&mut dev);
        assert_eq!(tw.act, "wait");
        assert_eq!(tw.detail, "quest_fadein_wait");
        for expected in 1..=4 {
            let (t, _) = runner.tick(&mut dev);
            assert_eq!(t.screen, Screen::QuestDetail);
            assert_eq!(t.act, "decide");
            assert_eq!(runner.state, FlowState::Navigating);
            assert_eq!(runner.quest_tap_attempts, expected);
            for _ in 0..TAP_COOLDOWN {
                let (tc, _) = runner.tick(&mut dev);
                assert_eq!(tc.act, "wait");
                assert_eq!(tc.detail, "quest_cooldown");
            }
        }
        let (t_stuck, _) = runner.tick(&mut dev);
        assert_eq!(t_stuck.act, "quest_stuck");
        assert_eq!(t_stuck.stop.as_deref(), Some("quest_stuck"));
    }

    #[test]
    fn unknown_streak_plus_loading_flicker_still_resyncs_to_init_at_threshold() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.state = FlowState::SelectingSupport;
        let flicker_loading = vec![OcrBox {
            text: "充能".into(),
            score: 0.99,
            x0: 300.0,
            y0: 50.0,
            x1: 360.0,
            y1: 80.0,
        }];
        for tick in 1..=12u32 {
            runner.streak = tick;
            let boxes = if tick == 6 || tick == 10 {
                &flicker_loading[..]
            } else {
                &[]
            };
            assert!(runner.advance_unknown_counters(boxes).is_none());
        }
        assert_eq!(
            runner.state,
            FlowState::Init,
            "SelectingSupport must still widen to Init at streak=12 despite loading OCR flicker"
        );
    }

    #[test]
    fn solomon_raid_map_ignores_left_pillar_sidebar_and_picks_center_node() {
        let sidebar_boxes = vec![
            OcrBox { text: "冠位时间神殿 所罗门".into(), score: 0.99, x0: 872.0, y0: 22.0, x1: 1278.0, y1: 72.0 },
            OcrBox { text: "情报室 佛劳洛斯".into(), score: 0.99, x0: 30.0, y0: 110.0, x1: 180.0, y1: 135.0 },
            OcrBox { text: "下一个".into(), score: 0.99, x0: 85.0, y0: 110.0, x1: 135.0, y1: 135.0 },
            OcrBox { text: "下一个".into(), score: 0.99, x0: 615.0, y0: 195.0, x1: 675.0, y1: 220.0 },
            OcrBox { text: "II之座".into(), score: 0.99, x0: 604.0, y0: 416.0, x1: 682.0, y1: 442.0 },
        ];
        assert!(is_solomon_raid_map(&sidebar_boxes));
        assert_eq!(
            find_next_arrow_in_ocr_filtered(&sidebar_boxes, true),
            Some((645, 208)),
            "must skip left-sidebar arrow at (110, 123) and pick center map arrow"
        );

        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([20, 25, 40]));
        // Left-sidebar pillar badge inside x<235 (should be filtered out) + real II之座 badge at (752, 379).
        for (bx, by) in [(158u32, 182u32), (752u32, 379u32)] {
            for y in (by - 12)..=(by + 12) {
                for x in (bx - 12)..=(bx + 12) {
                    frame.put_pixel(x, y, Rgb([235, 72, 22]));
                }
            }
        }
        let mut badges = find_map_quest_badges(&frame);
        badges.retain(|&(bx, by)| !in_solomon_sidebar(bx, by));
        assert_eq!(badges.len(), 1);
        assert!((badges[0].0 - 752).abs() <= 2 && (badges[0].1 - 379).abs() <= 2);
    }



