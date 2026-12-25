    use super::*;
    use crate::ocr_screen::classify_ocr_boxes_for_mode;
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
        struct AllyTargetPolicy;
        impl BattlePolicy for AllyTargetPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                vec![fgo_battle::SkillAction::servant(0, 0, 0)]
            }
            fn select_cards(&mut self, _: &dyn BattleVision) -> String {
                "123".into()
            }
        }

        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        for (atks, expected_slot) in [
            ([Some(14_647), Some(9_669), Some(19_687)], 3),
            ([None, None, None], 1),
        ] {
            let mut runner = SceneRunner::new(
                Detect::from_bank(bank.clone()),
                SceneConfig {
                    skill_wait_ms: 0,
                    card_wait_ms: 0,
                    ..Default::default()
                },
                SupportConfig::default(),
            )
            .with_policy(Box::new(AllyTargetPolicy));
            for (i, atk) in atks.into_iter().enumerate() {
                runner.frontline_stats[i].atk = atk;
            }
            let mut dev = FakeDevice::new(vec![]);
            let (act, _, stop, _) = runner.step_battle_skill(&atk_f, &mut dev).unwrap();
            assert_eq!(act, "dispatch_skill");
            assert!(stop.is_none());
            assert_eq!(runner.last_skill_target, expected_slot, "atks={atks:?}");
        }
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
    fn hd_downscale_preserves_attack_detection() {
        use fgo_device::Viewport;
        use image::imageops::{resize, FilterType};

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let detect = Detect::from_dir(&root.join("assets/cn"));
        for (name, attack) in [("14_support_friends_1080p.png", false), ("10_attack.png", true)] {
            let mut hd = image::open(root.join("artifacts/raw").join(name)).unwrap().into_rgb8();
            if attack {
                hd = resize(&hd, 1920, 1080, FilterType::Nearest);
            }
            assert_eq!(hd.dimensions(), (1920, 1080));
            let actual = Viewport::from_frame(1920, 1080).normalize(&hd);
            assert_eq!(actual.dimensions(), (1280, 720));
            assert_eq!(detect.hit(&actual, "attack").found(), attack, "{name}");
        }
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
    fn picks_map_node_plaque_below_next_arrow_and_ignores_sidebar_and_hud() {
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

        // Solomon raid map ignores left-pillar sidebar arrow/badges and picks center map node.
        let sidebar_boxes = vec![
            OcrBox { text: "冠位时间神殿 所罗门".into(), score: 0.99, x0: 872.0, y0: 22.0, x1: 1278.0, y1: 72.0 },
            OcrBox { text: "情报室 佛劳洛斯".into(), score: 0.99, x0: 30.0, y0: 110.0, x1: 180.0, y1: 135.0 },
            OcrBox { text: "下一个".into(), score: 0.99, x0: 85.0, y0: 110.0, x1: 135.0, y1: 135.0 },
            OcrBox { text: "下一个".into(), score: 0.99, x0: 615.0, y0: 195.0, x1: 675.0, y1: 220.0 },
            OcrBox { text: "II之座".into(), score: 0.99, x0: 604.0, y0: 416.0, x1: 682.0, y1: 442.0 },
        ];
        assert!(is_solomon_raid_map(&sidebar_boxes));
        assert_eq!(find_next_arrow_in_ocr_filtered(&sidebar_boxes, true), Some((645, 208)));

        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([20, 25, 40]));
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

        // `限时`/`限日` gift badge must never hijack arrow=(340,387) over `IV之座`.
        let near_hud = vec![
            OcrBox { text: "限日".into(), score: 0.90, x0: 385.0, y0: 575.0, x1: 461.0, y1: 615.0 },
            OcrBox { text: "IV之座".into(), score: 0.95, x0: 300.0, y0: 545.0, x1: 380.0, y1: 575.0 },
        ];
        let (picked_pos, picked_name) = pick_map_node_from_boxes((340, 387), &near_hud).unwrap();
        assert_eq!(picked_name, "IV之座");
        assert_eq!(picked_pos.0, 340);
        assert!(picked_pos.1 <= 525 && picked_pos.1 >= 460, "got {picked_pos:?}");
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
            assert_eq!(runner.state, FlowState::Navigating);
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

    #[test]
    fn empty_spot_does_not_cancel_quest_entry_during_post_tap_transition() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 6]);

        // Simulate QuestDetail having just tapped `光带玉座` (sets quest_cool = TAP_COOLDOWN = 3).
        runner.quest_cool = 3;
        runner.quest_tap_attempts = 1;
        runner.streak = 1;
        let transition_boxes = vec![OcrBox {
            text: "关闭".into(),
            score: 0.99,
            x0: 68.0,
            y0: 24.0,
            x1: 148.0,
            y1: 64.0,
        }];

        // Ticks 1..=3 right after quest tap must WAIT instead of tapping `关闭` or resetting attempts.
        for _ in 0..3 {
            let (act, pos, stop, detail) = runner
                .apply(
                    Screen::EmptySpot,
                    &blank,
                    &transition_boxes,
                    Some((108, 44)),
                    Some("ocr_empty_spot_close"),
                    &mut dev,
                )
                .unwrap();
            assert_eq!(act, "wait");
            assert!(pos.is_none());
            assert!(stop.is_none());
            assert!(detail.contains("post_quest_tap_wait"), "got: {detail}");
            assert_eq!(runner.quest_tap_attempts, 1);
        }
        assert!(dev.taps.is_empty(), "must never tap close during quest entry transition");

        // Once cooldown expires on a genuinely persistent empty drawer, close normally.
        runner.streak = 1;
        let (act, pos, _, detail) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &transition_boxes,
                Some((108, 44)),
                Some("ocr_empty_spot_close"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act, "close_empty_spot");
        assert_eq!(pos, Some((108, 44)));
        assert!(detail.contains("关闭"), "close detail should carry OCR preview: {detail}");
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
        assert!(detail.contains("picked=伊吹童子"), "got: {detail}");

        // Case 2: Target row fails min_level -> scrolls instead of picking.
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
        let (act_s, pos_s, _, detail_s) = runner_skip.step_support(&blank, &mut dev_skip).unwrap();
        assert_eq!(act_s, "scroll_support", "got: {detail_s}");
        assert!(pos_s.is_none());
        assert_eq!(dev_skip.taps.len(), 0);
        assert_eq!(dev_skip.swipes.len(), 1);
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
    fn smart_support_recommend_tab_instant_picks_refreshes_and_remembers_best_seen() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        // Paint cyan glow on Recommend tab (cx=90, cy=128).
        let mut rec_frame = blank.clone();
        for y in 132..152u32 {
            for x in 80..100u32 {
                rec_frame.put_pixel(x, y, Rgb([70, 195, 250]));
            }
        }

        // Case 1: Recommend tab selection -> scroll past Good Castoria + NP2 Kama -> refresh with confirm -> pick NP5 Kama.
        let mut cfg = SupportConfig::default();
        cfg.max_scrolls_per_refresh = 1;
        cfg.max_list_refresh = 3;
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

        runner.streak = 1;
        assert_eq!(runner.step_support(&blank, &mut dev).unwrap().0, "wait");
        runner.streak = 2;
        let (a2, p2, _, _) = runner.step_support(&blank, &mut dev).unwrap();
        assert_eq!((a2.as_str(), p2), ("select_class", Some((90, 128))));
        runner.streak = 3;
        assert_eq!(runner.step_support(&rec_frame, &mut dev).unwrap().0, "scroll_support");
        dev.taps.clear();
        runner.streak = 4;
        assert_eq!(runner.step_support(&rec_frame, &mut dev).unwrap().0, "refresh_support");
        assert_eq!(dev.taps, vec![(932, 128), (837, 563)]);
        runner.streak = 5;
        let (a5, p5, _, d5) = runner.step_support(&rec_frame, &mut dev).unwrap();
        assert_eq!((a5.as_str(), p5), ("pick_friend", Some((480, 420))));
        assert!(d5.contains("picked=迦摩") && d5.contains("phase=smart") && d5.contains("avoid_good=true"), "got: {d5}");

        // Case 2 (Plan A): Lv.118 NP5 instant-picks on Pass 0 with zero refreshes.
        let mut olga_118 = mock_row("U-奥尔加玛丽", (480, 300));
        olga_118.level = Some(118);
        let mut cfg_a = SupportConfig::default();
        cfg_a.max_scrolls_per_refresh = 2;
        cfg_a.max_list_refresh = 3;
        let mut runner_a = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { skill_wait_ms: 0, ..Default::default() },
            cfg_a,
        )
        .with_support_ocr(Box::new(MockSupportOcr { pages: vec![vec![olga_118]], idx: 0 }));
        let mut dev_a = FakeDevice::new(vec![Ok(rec_frame.clone()); 3]);
        runner_a.streak = 2;
        let (act_a, tap_a, _, det_a) = runner_a.step_support(&rec_frame, &mut dev_a).unwrap();
        assert_eq!((act_a.as_str(), tap_a), ("pick_friend", Some((480, 300))));
        assert!(det_a.contains("phase=carry_115_np5"), "got: {det_a}");
        assert_eq!(runner_a.support_refreshes, 0);

        // Case 3 (Plan A memory): Pass 0 sees Lv.110 NP5 Morgan -> Pass 1 skips weak Lv.100 NP1 Arcueid and picks Morgan.
        let mut morgan = mock_row("摩根", (480, 320));
        morgan.level = Some(110);
        let mut arc = mock_row("爱尔奎特·布伦史塔德", (480, 320));
        arc.level = Some(100);
        arc.np_level = Some(1);
        let mut cfg_b = SupportConfig::default();
        cfg_b.max_scrolls_per_refresh = 1;
        cfg_b.max_list_refresh = 3;
        let mut runner_b = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { skill_wait_ms: 0, ..Default::default() },
            cfg_b,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![
                vec![morgan.clone()],
                vec![arc.clone()],
                vec![arc],
                vec![morgan],
            ],
            idx: 0,
        }));
        runner_b.current_quest = "多敌测试关".into();
        runner_b.quest_intel.record_wave("多敌测试关", 1, 3, [50_000, 50_000, 50_000]);
        let mut dev_b = FakeDevice::new(vec![Ok(rec_frame.clone()); 6]);
        runner_b.streak = 2;
        assert_eq!(runner_b.step_support(&rec_frame, &mut dev_b).unwrap().0, "scroll_support");
        assert!(runner_b.support_best_seen_score >= 200);
        assert_eq!(runner_b.step_support(&rec_frame, &mut dev_b).unwrap().0, "refresh_support");
        assert_eq!(runner_b.support_refreshes, 1);
        assert_eq!(runner_b.step_support(&rec_frame, &mut dev_b).unwrap().0, "scroll_support");
        let (b4, _, _, d4) = runner_b.step_support(&rec_frame, &mut dev_b).unwrap();
        assert_eq!(b4, "pick_friend", "d4={d4}");
        assert!(d4.contains("picked=摩根") && d4.contains("phase=smart"), "got: {d4}");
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

        // Once 2D pan sweep has exhausted all directions, stall falls back to `recenter_map_home`.
        runner.map_pan_steps = MAP_PAN_SWIPES.len() as u32;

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
    fn np_unusable_modal_recovery_seals_slot_and_finishes_remaining_cards() {
        struct FixedPolicy {
            with_np_cards: &'static str,
            fallback_cards: &'static str,
        }
        impl BattlePolicy for FixedPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                Vec::new()
            }
            fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
                if vision.is_hougu_ready()[2] {
                    self.with_np_cards.into()
                } else {
                    self.fallback_cards.into()
                }
            }
        }

        // Case 1: Normal turn [T4163]-[T4174] with pre-selected card '2' before NP '8'.
        // Case 2: Mid-battle takeover [T001]-[T009] with no pre_attack cache and bright NP pixel bar.
        let mut takeover_frame = painted_command_frame();
        for y in 678..684u32 {
            for x in (245 + 319 * 2)..(262 + 319 * 2) {
                takeover_frame.put_pixel(x, y, Rgb([240, 220, 120]));
            }
        }
        let cases = [
            (
                "normal_pre_attack_cache",
                painted_command_frame(),
                5,
                Some([false, false, true]),
                (575, 455),
                "28413",
                "24135",
                vec!["2", "8", "4"],
                vec!['2'],
                vec!["4", "1"],
            ),
            (
                "mid_battle_takeover_no_cache",
                takeover_frame,
                0,
                None,
                (641, 447),
                "82413",
                "24513",
                vec!["8", "2", "4"],
                vec![],
                vec!["2", "4", "5"],
            ),
        ];

        for (label, cmd_f, turn, pre_attack, modal_pos, with_np, fallback, taps1, pre_seal, taps2) in
            cases
        {
            let mut runner = SceneRunner::new(
                Detect::from_bank(HashMap::new()),
                SceneConfig {
                    skill_wait_ms: 0,
                    card_wait_ms: 0,
                    ..Default::default()
                },
                SupportConfig::default(),
            )
            .with_policy(Box::new(FixedPolicy {
                with_np_cards: with_np,
                fallback_cards: fallback,
            }));
            runner.battle_turn = turn;
            runner.pre_attack_hougu_ready = pre_attack;
            runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
            let mut dev = FakeDevice::new(vec![Ok(cmd_f.clone()); 3]);

            runner.streak = 1;
            let (act1, _, _, _) = runner
                .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
                .unwrap();
            assert_eq!(act1, "select_card", "case={label}");
            let expected_taps1: Vec<_> = taps1.into_iter().map(|k| key_pos(k).unwrap()).collect();
            assert_eq!(dev.taps, expected_taps1, "case={label} initial taps");
            assert_eq!(runner.pre_seal_cmd_cards, pre_seal, "case={label}");

            let (act2, pos2, stop2, _) = runner
                .apply(
                    Screen::Dialog,
                    &cmd_f,
                    &[],
                    Some(modal_pos),
                    Some("ocr_dialog_np_unusable"),
                    &mut dev,
                )
                .unwrap();
            assert_eq!(act2, "dismiss_np_unusable", "case={label}");
            assert_eq!(pos2, Some(modal_pos), "case={label}");
            assert!(stop2.is_none(), "case={label}");
            assert_eq!(runner.turn_sealed_np, [false, false, true], "case={label}");
            assert_eq!(
                runner.state,
                FlowState::InBattle(BattlePhase::AwaitingCommand),
                "case={label}"
            );

            dev.taps.clear();
            runner.streak = 1;
            let (act3, _, _, _) = runner
                .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
                .unwrap();
            assert_eq!(act3, "select_card", "case={label}");
            let expected_taps2: Vec<_> = taps2.into_iter().map(|k| key_pos(k).unwrap()).collect();
            assert_eq!(dev.taps, expected_taps2, "case={label} recovery taps");
            assert_eq!(
                runner.state,
                FlowState::InBattle(BattlePhase::Animating),
                "case={label}"
            );
        }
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

        // Recenter follows the full camera sweep, after the stale spot has been dropped.
        runner.map_pan_steps = MAP_PAN_SWIPES.len() as u32;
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
        // Streak 1: fade-in debounce waits before tapping.
        runner.streak = 1;
        let (act0, pos0, stop0, d0) = runner
            .apply(Screen::Home, &blank, &home_with_menu, None, None, &mut dev)
            .unwrap();
        assert_eq!(act0, "wait");
        assert!(pos0.is_none() && stop0.is_none());
        assert_eq!(d0, "home_fadein_wait");

        runner.streak = 2;
        let (act1, pos1, stop1, d1) = runner
            .apply(Screen::Home, &blank, &home_with_menu, None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "close_home_menu");
        assert_eq!(pos1, Some((1165, 485)));
        assert!(stop1.is_none());
        assert_eq!(d1, "ocr_home_menu_close");

        // Frame 3 (after cooldown expires): Menu closed, template bank empty (simulating
        // `chapter_next.png` mismatch on Babylonia dark crest) -> Tier 1 OCR opens chapter.
        let home_clean = vec![
            OcrBox { text: "下一个".into(), score: 0.99, x0: 575.0, y0: 120.0, x1: 645.0, y1: 156.0 },
            OcrBox { text: "巴比伦尼亚".into(), score: 0.99, x0: 760.0, y0: 210.0, x1: 960.0, y1: 255.0 },
        ];
        runner.home_cool = 0;
        runner.streak = 3;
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
        let (w_act, w_pos, _, w_detail) = runner
            .apply(Screen::Home, &blank, &babylonia_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(w_act, "wait");
        assert!(w_pos.is_none() && w_detail == "home_fadein_wait");

        runner.streak = 2;
        let (act, pos, stop, detail) = runner
            .apply(Screen::Home, &blank, &babylonia_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "open_chapter");
        assert!(pos.is_some());
        assert!(stop.is_none());
        assert!(detail.contains("ocr_chapter_name=第七特异点"), "got: {detail}");
    }

    #[test]
    fn home_scrolls_chapter_list_with_optional_uncompleted_fallback_then_stops() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let cases = [
            (
                "completed_only_no_fallback",
                vec![
                    OcrBox { text: "第四特异点".into(), score: 0.99, x0: 720.0, y0: 420.0, x1: 880.0, y1: 455.0 },
                    OcrBox { text: "-完成-".into(), score: 0.99, x0: 720.0, y0: 515.0, x1: 820.0, y1: 545.0 },
                ],
                0u32,
                Some("第四特异点"),
            ),
            (
                "uncompleted_fallback_once",
                vec![OcrBox { text: "第二特异点".into(), score: 0.99, x0: 720.0, y0: 420.0, x1: 880.0, y1: 455.0 }],
                1u32,
                None,
            ),
        ];

        for (label, boxes, expected_fallbacks, stuck_token) in cases {
            let mut runner = SceneRunner::new(
                Detect::from_bank(HashMap::new()),
                SceneConfig::default(),
                SupportConfig::default(),
            );
            let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 10]);

            runner.streak = 1;
            let (a0, _, s0, _) = runner
                .apply(Screen::Home, &blank, &boxes, None, None, &mut dev)
                .unwrap();
            assert_eq!(a0, "wait", "case={label}");
            assert!(s0.is_none(), "case={label}");

            let mut saw_down = 0u32;
            let mut saw_up = 0u32;
            let mut fallback_hits = 0u32;
            let mut stuck_res = None;
            for step in 1..=28u32 {
                runner.home_cool = 0;
                runner.home_scroll_settling = false;
                runner.streak = step + 1;
                let (act, pos, stop, detail) = runner
                    .apply(Screen::Home, &blank, &boxes, None, None, &mut dev)
                    .unwrap();
                match act.as_str() {
                    "home_stuck" => {
                        stuck_res = Some((pos, stop, detail));
                        break;
                    }
                    "open_chapter" => {
                        assert!(detail.contains("ocr_chapter_uncompleted=第二特异点"), "got: {detail}");
                        assert!(pos.is_some() && stop.is_none());
                        fallback_hits += 1;
                    }
                    "home_scroll" => {
                        assert!(stop.is_none());
                        if detail.contains("dir=down") {
                            saw_down += 1;
                        } else if detail.contains("dir=up") {
                            saw_up += 1;
                        } else {
                            panic!("unexpected home_scroll detail: {detail}");
                        }
                    }
                    other => panic!("unexpected action {other} in {label}"),
                }
            }
            assert!(saw_down >= 3, "case={label} saw_down={saw_down}");
            assert!(saw_up >= 3, "case={label} saw_up={saw_up}");
            assert_eq!(fallback_hits, expected_fallbacks, "case={label}");
            assert!(dev.swipes[0].1 > dev.swipes[0].3, "case={label} initial swipe must be down");
            assert!(dev.swipes.last().unwrap().1 < dev.swipes.last().unwrap().3, "case={label} final swipe must be up");
            let (p_end, s_end, d_end) = stuck_res.expect("must exhaust cleanly with home_stuck");
            assert!(p_end.is_none());
            assert_eq!(s_end.as_deref(), Some("home_stuck"));
            if let Some(tok) = stuck_token {
                assert!(d_end.contains(tok), "got: {d_end}");
            }
        }
    }

    #[test]
    fn home_scrolls_up_immediately_when_target_chapter_is_newer_than_visible_banners() {
        let quests_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../data/quests/main");
        assert!(quests_dir.is_dir(), "missing {}", quests_dir.display());
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.story_progress = crate::story_progress::StoryProgressTracker::load(&quests_dir, None);
        runner.story_progress.set_position(108, 17, 0); // 终局特异点

        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 4]);
        // Reproduces live screenshot: 7th/6th/5th singularities visible while target is Solomon (above).
        let mid_list_boxes = vec![
            OcrBox { text: "第七特异点".into(), score: 0.99, x0: 880.0, y0: 140.0, x1: 1020.0, y1: 170.0 },
            OcrBox { text: "巴比伦尼亚".into(), score: 0.99, x0: 760.0, y0: 210.0, x1: 980.0, y1: 250.0 },
            OcrBox { text: "第六特异点".into(), score: 0.99, x0: 660.0, y0: 310.0, x1: 820.0, y1: 340.0 },
            OcrBox { text: "卡美洛".into(), score: 0.99, x0: 760.0, y0: 360.0, x1: 920.0, y1: 400.0 },
        ];

        runner.streak = 2;
        let (act, _, stop, detail) = runner
            .apply(Screen::Home, &blank, &mid_list_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "home_scroll");
        assert!(stop.is_none());
        assert!(detail.contains("dir=up"), "must immediately scroll up toward Solomon: {detail}");
        assert!(dev.swipes[0].1 < dev.swipes[0].3, "swipe must drag downwards to scroll list up");
    }

    #[test]
    fn movie_cutscene_waits_calmly_during_subtitles_and_probes_skip_on_silent_video() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 4]);

        // Subtitled cutscene (e.g. Goetia opening monologue): must wait calmly, never tap.
        runner.last_liveness = Some(crate::liveness::LivenessReport {
            is_alive: true,
            is_movie: true,
            has_bottom_subtitle: true,
            step_mad: 12.0,
            window_mad: 20.0,
            text_changed: true,
            static_streak: 0,
            total_streak: 8,
        });
        runner.streak = 8;
        let (act1, pos1, stop1, detail1) = runner
            .apply(Screen::Movie, &blank, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "movie_wait");
        assert!(pos1.is_none());
        assert!(stop1.is_none());
        assert!(detail1.contains("sub=true"), "got: {detail1}");
        assert!(dev.taps.is_empty());

        // Pure video PV without subtitles: at streak=8, taps center once to reveal hidden SKIP.
        runner.last_liveness.as_mut().unwrap().has_bottom_subtitle = false;
        let (act2, pos2, stop2, detail2) = runner
            .apply(Screen::Movie, &blank, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "movie_probe_skip");
        assert_eq!(pos2, Some((640, 360)));
        assert!(stop2.is_none());
        assert!(detail2.contains("sub=false"), "got: {detail2}");
        assert_eq!(dev.taps, vec![(640, 360)]);
    }

    #[test]
    fn advance_unknown_counters_handles_loading_resync_flicker_and_anim_limits() {
        let load_box = OcrBox { text: "连接中..".into(), score: 0.99, x0: 960.0, y0: 650.0, x1: 1100.0, y1: 690.0 };
        let hud_box = OcrBox { text: "战斗场次".into(), score: 0.99, x0: 620.0, y0: 15.0, x1: 720.0, y1: 42.0 };
        let charge_box = OcrBox { text: "充能".into(), score: 0.99, x0: 300.0, y0: 50.0, x1: 360.0, y1: 80.0 };

        // Case 1: black fade + loading + transition doesn't exhaust unknown_limit=35; infinite loading stops at 100.
        let mut r1 = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { unknown_limit: 35, ..Default::default() },
            SupportConfig::default(),
        );
        for _ in 0..14 { assert!(r1.advance_unknown_counters(&[]).is_none()); }
        for _ in 0..20 { assert!(r1.advance_unknown_counters(&[load_box.clone()]).is_none()); }
        assert_eq!((r1.unknown_streak, r1.loading_streak), (0, 20));
        for _ in 0..15 { assert!(r1.advance_unknown_counters(&[]).is_none()); }
        assert_eq!(r1.unknown_streak, 15);
        let frozen_stop = (0..85).find_map(|_| r1.advance_unknown_counters(&[load_box.clone()]));
        assert_eq!(frozen_stop.as_deref(), Some("unknown_limit"));

        // Case 2: Scoped FSM widens to Init after 12 frames (both sustained HUD and loading flicker).
        for (start, flicker) in [(FlowState::Navigating, false), (FlowState::SelectingSupport, true)] {
            let mut r = SceneRunner::new(
                Detect::from_bank(HashMap::new()),
                SceneConfig::default(),
                SupportConfig::default(),
            );
            r.state = start;
            for tick in 1..=12u32 {
                r.streak = tick;
                let boxes: &[OcrBox] = if !flicker {
                    std::slice::from_ref(&hud_box)
                } else if tick == 6 || tick == 10 {
                    std::slice::from_ref(&charge_box)
                } else {
                    &[]
                };
                assert!(r.advance_unknown_counters(boxes).is_none());
            }
            assert_eq!(r.state, FlowState::Init, "start={start:?} flicker={flicker}");
        }

        // Case 3: Battle:Anim ignores periodic charge HUD and stops at 200.
        let mut r3 = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { unknown_limit: 35, ..Default::default() },
            SupportConfig::default(),
        );
        r3.state = FlowState::InBattle(BattlePhase::Animating);
        let stopped_at = (1..=205).find(|&tick| {
            let boxes = if tick % 4 == 1 { std::slice::from_ref(&charge_box) } else { &[] };
            r3.advance_unknown_counters(boxes).is_some()
        });
        assert_eq!(stopped_at, Some(200));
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
    fn battle_animating_recovers_when_stuck_on_command_screen_with_selected_card() {
        // Reproduces live deadlocks (`T6694`-`T7011` and `T27061`-`T28180`):
        // instead of guessing partial `行动一`/`行动二` selections from noisy OCR,
        // `recover_battle_command` taps `◀ 返回` to reset selected cards cleanly and
        // re-enters `BattleSkill` -> `ATTACK` without re-opening the turn or re-casting skills.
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
        runner.pre_seal_cmd_cards = vec!['4'];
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
        assert_eq!(pos, Some((1150, 658)));
        assert_eq!(dev.taps, vec![(1150, 658)]);
        assert!(stop.is_none());
        assert_eq!(runner.state, FlowState::InBattle(BattlePhase::SkillPlanning));
        assert!(runner.turn_opened);
        assert!(runner.skills_planned);
        assert!(!runner.skills_done);
        assert!(runner.peek_attempted_this_turn);
        assert!(runner.pre_seal_cmd_cards.is_empty());
        assert!(runner.last_turn_np_slots.is_empty());
        assert_eq!(runner.turn_sealed_np, [true, false, true]);
        assert!(detail.contains("sealed=[true, false, true]"), "got: {detail}");

        // Without seal text or a tapped NP slot this turn, recovery must not mark any slot sealed.
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        runner.turn_sealed_np = [false; 3];
        runner.last_turn_np_slots.clear();
        runner.pre_seal_cmd_cards = vec!['3'];
        runner.streak = 8;
        let plain_boxes = vec![
            OcrBox { text: "30%".into(), score: 0.99, x0: 420.0, y0: 360.0, x1: 470.0, y1: 385.0 },
            OcrBox { text: "返回".into(), score: 0.99, x0: 1100.0, y0: 635.0, x1: 1200.0, y1: 680.0 },
        ];
        let mut dev2 = FakeDevice::new(vec![Ok(cmd_f.clone())]);
        let (act2, pos2, _, _) = runner
            .apply(Screen::Unknown, &cmd_f, &plain_boxes, None, None, &mut dev2)
            .unwrap();
        assert_eq!(act2, "recover_battle_command");
        assert_eq!(pos2, Some((1150, 658)));
        assert_eq!(runner.turn_sealed_np, [false; 3]);
        assert!(runner.pre_seal_cmd_cards.is_empty());
    }

    #[test]
    fn dead_slot_ignores_bright_background_np_readiness_and_seal_scan() {
        let mut frame = painted_command_frame();
        // Paint slot 0's bottom NP bar area bright desert tan (mean RGB >> 110.0).
        for y in 678..684u32 {
            for x in 245..262u32 {
                frame.put_pixel(x, y, Rgb([210, 185, 145]));
            }
        }
        // Build a synthetic hougusealed template matching slot 0's banner patch so a missing
        // dead-slot guard would immediately mark slot 0 sealed during `scan_and_record_sealed_np_slots`.
        let seal_patch = image::imageops::crop_imm(&frame, 320, 175, 24, 24).to_image();
        let mut bank = HashMap::new();
        bank.insert(
            "hougusealed".to_string(),
            Template::from_rgb("hougusealed", 24, 24, seal_patch.into_raw()),
        );
        let detect = Detect::from_bank(bank);
        let rois = OcrRoiConfig::default();

        // Known frontline with slot 0 dead: neither `is_hougu_ready` nor seal scanning touches slot 0.
        let v_dead = FrameBattleVision::new(
            &detect,
            &frame,
            &rois,
            [0, 94, 309],
            [fgo_battle::ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_command_screen(Some([true, false, false]), [false; 3])
        .with_np_seal_scanned(true);
        assert_eq!(v_dead.is_hougu_ready(), [false, false, false]);

        // Mid-battle takeover where identities are unknown (`[0, 0, 0]`) preserves pixel fallback.
        let v_unknown = FrameBattleVision::new(
            &detect,
            &frame,
            &rois,
            [0, 0, 0],
            [fgo_battle::ServantRuntimeStats::default(); 3],
            [[0; 3]; 3],
            None,
            Vec::new(),
        )
        .with_command_screen(None, [false; 3])
        .with_np_seal_scanned(true);
        assert!(v_unknown.is_hougu_ready()[0]);

        let mut runner = SceneRunner::new(
            detect,
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.field_servants = [0, 94, 309];
        runner.pre_attack_hougu_ready = Some([false, false, false]);
        runner.scan_and_record_sealed_np_slots(&frame);
        assert_eq!(runner.turn_sealed_np, [false, false, false]);
    }

    #[test]
    fn new_turn_and_battle_exit_clear_last_turn_np_slots() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        // Case 1: entering a fresh turn clears stale `last_turn_np_slots`.
        runner.battle_turn = 1;
        runner.turn_opened = false;
        runner.last_turn_np_slots = vec![0];
        runner.skills_planned = true;
        runner.skills_done = true;
        let atk_f = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut dev = FakeDevice::new(vec![Ok(atk_f.clone())]);
        let _ = runner
            .apply(Screen::BattleSkill, &atk_f, &[], None, None, &mut dev)
            .unwrap();
        assert!(runner.last_turn_np_slots.is_empty());

        // Case 2: leaving battle clears `last_turn_np_slots`.
        runner.last_turn_np_slots = vec![1];
        runner.remember(Screen::Home);
        assert!(runner.last_turn_np_slots.is_empty());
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
        struct FallbackPlanPolicy;
        impl BattlePolicy for FallbackPlanPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                Vec::new()
            }
            fn select_cards(&mut self, _: &dyn BattleVision) -> String {
                "735".into()
            }
            fn plan_summary(&self) -> Option<fgo_battle::TurnPlanSummary> {
                Some(fgo_battle::TurnPlanSummary {
                    cards: "735".into(),
                    expected_damage: 27_000,
                    expected_effective_damage: 27_000,
                    sim_expected_raw_dmg: 0,
                    sim_expected_eff_dmg: 0,
                    ..Default::default()
                })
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
        .with_policy(Box::new(FallbackPlanPolicy));
        runner.field_servants = [418, 284, 444];
        runner.pre_attack_hougu_ready = Some([false, true, false]);
        runner.active_battle_hud_ocr = Some(BattleNumericHudOcr {
            stage_pair: Some((1, 1)),
            enemy_hp: [Some(200_000), None, None],
            servant_np: [Some(0), Some(100), Some(0)],
            has_bottom_hud: true,
            ..Default::default()
        });
        let mut dev = FakeDevice::new(vec![]);
        // Drive dispatch so `battle_exec.rs` performs the real 0.90 min-roll -> 1.00 mean conversion.
        let (act, _, stop, _) = runner.step_battle_command(&cmd_f, &mut dev).unwrap();
        assert_eq!(act, "select_card");
        assert!(stop.is_none());
        assert_eq!(runner.last_turn_pred_raw_dmg, 30_000);
        assert_eq!(runner.last_turn_pred_eff_dmg, 30_000);
        runner.last_turn_facecard_servants = vec![444];

        runner.update_calibration_from_last_turn(Some((1, [170_000, 0, 0])), None);
        assert!(
            (runner.calibration.facecard_scale_for(444) - 1.0).abs() < 1e-6,
            "exact mean roll after MIN_ROLL alignment must not inflate fc_scale: {}",
            runner.calibration.facecard_scale_for(444)
        );

        // If #444 actually hits 60_000 against mean 30_000 (2.0x), only #444 rises; others stay isolated.
        runner.last_turn_enemy_hp = [200_000, 0, 0];
        runner.update_calibration_from_last_turn(Some((1, [140_000, 0, 0])), None);
        assert!(runner.calibration.facecard_scale_for(444) > 1.15);
        assert!(runner.calibration.facecard_scale_for(444) > runner.calibration.facecard_scale_for(418));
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
            .join("../../../artifacts/raw/03_map.png");
        let img = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()));
        let rgb = img.to_rgb8();
        let badges = find_map_quest_badges(&rgb);
        assert!(
            badges.iter().any(|&(bx, by)| (bx - 684).abs() <= 10 && (by - 321).abs() <= 10),
            "expected main-node badge near (684,321) in 03_map.png, got {badges:?}"
        );
        assert!(
            !badges
                .iter()
                .any(|&(bx, by)| (375..=635).contains(&bx) && by >= 520),
            "bottom Master Mission HUD must never emit a quest badge, got {badges:?}"
        );
    }

    #[test]
    fn master_mission_hud_badge_and_garbled_countdown_never_trigger_map_tap() {
        use super::map_nav::is_countdown_label;
        // Regression from live log [T1712]: orange Master Mission badge near (575, 565) paired with
        // OCR typo `縣余16日` (from `剩余16日`) at (535, 607) must be excluded both geometrically and
        // semantically so StoryMap never clicks into the Master Mission menu.
        let mut frame = RgbImage::from_pixel(1280, 720, Rgb([20, 25, 35]));
        for dy in -12..=12i32 {
            for dx in -12..=12i32 {
                if dx * dx + dy * dy <= 144 {
                    frame.put_pixel((575 + dx) as u32, (565 + dy) as u32, Rgb([225, 85, 25]));
                }
            }
        }
        assert!(
            find_map_quest_badges(&frame).is_empty(),
            "orange badge inside bottom Master Mission HUD (575, 565) must be ignored"
        );

        let hud_boxes = vec![
            OcrBox {
                text: "縣余16日".into(),
                score: 0.90,
                x0: 495.0,
                y0: 595.0,
                x1: 575.0,
                y1: 619.0,
            },
            OcrBox {
                text: "举办期间 剩余14小时".into(),
                score: 0.95,
                x0: 700.0,
                y0: 360.0,
                x1: 860.0,
                y1: 385.0,
            },
        ];
        assert!(
            pick_badged_spot_from_boxes(
                &[(575, 565), (820, 320)],
                &hud_boxes,
                &HashSet::new(),
                None,
                0,
            )
            .is_none(),
            "countdown labels (`縣余16日`, `剩余14小时`) must never be chosen as map spots"
        );
        assert!(is_countdown_label("縣余16日"));
        assert!(is_countdown_label("剩余 128日"));
        assert!(is_countdown_label("剩余14小时"));
        assert!(!is_countdown_label("IV之座"));
        assert!(!is_countdown_label("第2节"));
        assert!(!is_countdown_label("得梅因"));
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
    fn unknown_close_falls_back_to_banner_close_and_servant_detail() {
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

        // Servant Detail screen (`能力 / 资料 / 战斗形象 / 语音`) with top-left `关闭` missed by OCR
        // must auto-close via fallback `(42, 42)` instead of timing out on `unknown_limit`.
        let servant_detail_ocr = vec![
            crate::vision_ocr::OcrBox { text: "能力".into(), score: 0.99, x0: 450.0, y0: 110.0, x1: 530.0, y1: 145.0 },
            crate::vision_ocr::OcrBox { text: "资料".into(), score: 0.99, x0: 570.0, y0: 110.0, x1: 650.0, y1: 145.0 },
            crate::vision_ocr::OcrBox { text: "战斗形象".into(), score: 0.99, x0: 690.0, y0: 110.0, x1: 790.0, y1: 145.0 },
            crate::vision_ocr::OcrBox { text: "语音".into(), score: 0.99, x0: 820.0, y0: 110.0, x1: 900.0, y1: 145.0 },
        ];
        let mut dev_sd = FakeDevice::new(vec![]);
        let (act_sd, pos_sd, _, detail_sd) = runner
            .apply(
                Screen::Unknown,
                &RgbImage::new(1280, 720),
                &servant_detail_ocr,
                None,
                None,
                &mut dev_sd,
            )
            .unwrap();
        assert_eq!(act_sd, "unknown_close");
        assert_eq!(pos_sd, Some((42, 42)));
        assert_eq!(detail_sd, "servant_detail_close");

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");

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
            let im = image::open(&p)
                .unwrap_or_else(|e| panic!("open raw sample {rel}: {e}"))
                .to_rgb8();
            assert_eq!(
                runner.detect.find_banner_close(&im),
                None,
                "false positive on {rel}"
            );
        }
    }

    #[test]
    fn chapter_clear_flicker_advances_chapter_only_once() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let quests_dir = root.join("data/quests/main");
        assert!(quests_dir.is_dir(), "missing {}", quests_dir.display());
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.story_progress = StoryProgressTracker::load(&quests_dir, None);
        runner.story_progress.set_position(107, 21, 0);
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 6]);

        // Reproduces live log [T486]/[T492]/[T614]: RESULT(ocr_result_chapter_clear) flickering
        // across UNKNOWN frames must advance 107 -> 108 strictly ONCE (never jumping to 201/202/203).
        for _ in 0..3 {
            runner.streak = 1;
            let (act, _, stop, _) = runner
                .apply(
                    Screen::Result,
                    &blank,
                    &[],
                    Some((640, 400)),
                    Some("ocr_result_chapter_clear"),
                    &mut dev,
                )
                .unwrap();
            assert_eq!(act, "tap_through");
            assert!(stop.is_none());
            runner.remember(Screen::Unknown);
        }
        assert_eq!(runner.story_progress.current_progress().unwrap().war_id, 108);
        assert!(runner.chapter_advanced_this_clear);

        // Entering StoryMap clears the idempotency guard for the next chapter.
        runner.remember(Screen::StoryMap);
        assert!(!runner.chapter_advanced_this_clear);
    }

    #[test]
    fn story_map_pans_in_2d_spiral_when_target_offscreen_then_taps_found_node() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 16]);

        // Reproduces live Solomon map where II之座 is cleared and all uncleared seats are off-screen.
        let offscreen_boxes = vec![
            OcrBox { text: "管理室".into(), score: 0.99, x0: 30.0, y0: 20.0, x1: 150.0, y1: 60.0 },
            OcrBox { text: "冠位时间神殿 所罗门".into(), score: 0.99, x0: 872.0, y0: 22.0, x1: 1278.0, y1: 72.0 },
            OcrBox { text: "终局特异点".into(), score: 0.99, x0: 1000.0, y0: 74.0, x1: 1140.0, y1: 100.0 },
            OcrBox { text: "II之座".into(), score: 0.99, x0: 604.0, y0: 416.0, x1: 682.0, y1: 442.0 },
            OcrBox { text: "仪式原始圣门".into(), score: 0.99, x0: 1060.0, y0: 465.0, x1: 1210.0, y1: 495.0 },
        ];

        // Streak 1..3: fade-in & initial checks wait before panning.
        for s in 1..=3u32 {
            runner.streak = s;
            let (act, tap, stop, _) = runner
                .apply(Screen::StoryMap, &blank, &offscreen_boxes, None, None, &mut dev)
                .unwrap();
            assert_eq!(act, "wait");
            assert!(tap.is_none() && stop.is_none());
        }

        // Streak 4: first 2D pan step (`dir=up`), drags safely inside central canvas (x >= 360).
        runner.streak = 4;
        let (act, tap, stop, detail) = runner
            .apply(Screen::StoryMap, &blank, &offscreen_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "pan_map");
        assert!(tap.is_none() && stop.is_none());
        assert!(detail.contains("dir=up") && detail.contains("step=1/"), "detail={detail}");
        assert_eq!(dev.swipes.len(), 1);
        assert!(dev.swipes[0].0 >= 360 && dev.swipes[0].2 >= 360);

        // Streak 5..6: cooldown waits for camera inertia to settle (`map_pan_wait`).
        for s in 5..=6u32 {
            runner.streak = s;
            let (act, _, _, detail) = runner
                .apply(Screen::StoryMap, &blank, &offscreen_boxes, None, None, &mut dev)
                .unwrap();
            assert_eq!(act, "wait");
            assert_eq!(detail, "map_pan_wait");
        }

        // Streak 7: second pan step (`dir=left`) moves horizontally across map.
        runner.streak = 7;
        let (act, _, _, detail) = runner
            .apply(Screen::StoryMap, &blank, &offscreen_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "pan_map");
        assert!(detail.contains("dir=left") && detail.contains("step=2/"), "detail={detail}");
        assert_eq!(dev.swipes.len(), 2);

        // Once panning reveals an active node with `下一个`, Phase A immediately taps it & resets pan counter.
        runner.map_cool = 0;
        runner.streak = 8;
        let mut panned_boxes = offscreen_boxes.clone();
        panned_boxes.push(OcrBox {
            text: "下一个".into(),
            score: 0.99,
            x0: 615.0,
            y0: 195.0,
            x1: 675.0,
            y1: 220.0,
        });
        let (act, tap, _, _) = runner
            .apply(Screen::StoryMap, &blank, &panned_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "tap_next");
        assert!(tap.unwrap().0 >= 235);
        assert_eq!(runner.map_pan_steps, 0);
    }

    #[test]
    fn solo_anchor_heracles_scrolls_to_bottom_relaxes_lv100_and_never_swaps() {
        let make_frame = |bar_y: std::ops::RangeInclusive<u32>| {
            let mut frame = RgbImage::from_pixel(1280, 720, Rgb([30, 35, 50]));
            for y in 132..152u32 {
                for x in 566..586u32 {
                    frame.put_pixel(x, y, Rgb([70, 195, 250]));
                }
            }
            for y in bar_y {
                for x in 1246..=1263u32 {
                    frame.put_pixel(x, y, Rgb([245, 245, 248]));
                }
            }
            frame
        };
        let top_frame = make_frame(180..=240);
        let mid_frame = make_frame(420..=480);
        let bot_frame = make_frame(640..=700);
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let cfg = SceneConfig { skill_wait_ms: 0, ..Default::default() };
        let ibuki = mock_row("伊吹童子", (480, 240));
        let mut herc_100 = mock_row("赫拉克勒斯", (480, 460));
        herc_100.level = Some(100);
        let herc_120 = mock_row("赫拉克勒斯", (480, 460));

        // Phase 1: Lv.120 Ibuki alone must NOT instant-pick; page 2 with Lv.120 Heracles picks #47.
        let mut runner1 = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            cfg.clone(),
            SupportConfig::default(),
        )
        .with_static_quests_dir(&root.join("data/quests/main"))
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![ibuki.clone()], vec![ibuki.clone(), herc_120]],
            idx: 0,
        }));
        runner1.current_quest = "未来".into();
        let mut dev1 = FakeDevice::new(vec![]);
        assert_eq!(runner1.step_support(&top_frame, &mut dev1).unwrap().0, "scroll_support");
        assert_eq!(runner1.picked_support_id, None);
        let (a2, t2, _, _) = runner1.step_support(&top_frame, &mut dev1).unwrap();
        assert_eq!((a2.as_str(), t2), ("pick_friend", Some((480, 460))));
        assert_eq!(runner1.picked_support_id, Some(47));

        // Phase 2: Lv.100 Heracles scrolls until scrollbar bottom -> refresh -> relaxes to Lv.100 and picks #47.
        let mut sup_cfg = SupportConfig::default();
        sup_cfg.max_list_refresh = 2;
        let mut runner2 = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            cfg.clone(),
            sup_cfg.clone(),
        )
        .with_static_quests_dir(&root.join("data/quests/main"))
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![ibuki.clone(), herc_100]],
            idx: 0,
        }));
        runner2.current_quest = "未来".into();
        let mut dev2 = FakeDevice::new(vec![]);
        assert_eq!(runner2.step_support(&top_frame, &mut dev2).unwrap().0, "scroll_support");
        assert_eq!(runner2.step_support(&mid_frame, &mut dev2).unwrap().0, "scroll_support");
        let (r_act, _, _, r_det) = runner2.step_support(&bot_frame, &mut dev2).unwrap();
        assert_eq!(r_act, "refresh_support");
        assert!(r_det.contains("bottom=scrollbar"), "det={r_det}");
        let (p_act, p_tap, _, p_det) = runner2.step_support(&top_frame, &mut dev2).unwrap();
        assert_eq!((p_act.as_str(), p_tap), ("pick_friend", Some((480, 460))));
        assert!(p_det.contains("phase=tactic_strict_100"), "det={p_det}");
        assert_eq!(runner2.picked_support_id, Some(47));

        // Phase 3: Exhaustion guard — never degrade to non-target servants when Heracles is absent.
        sup_cfg.max_list_refresh = 1;
        let mut runner3 = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            cfg,
            sup_cfg,
        )
        .with_static_quests_dir(&root.join("data/quests/main"))
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![ibuki, mock_row("阿周那 ［Alter］", (480, 460))]],
            idx: 0,
        }));
        runner3.current_quest = "未来".into();
        let mut dev3 = FakeDevice::new(vec![]);
        assert_eq!(runner3.step_support(&bot_frame, &mut dev3).unwrap().0, "refresh_support");
        let (e_act, e_tap, e_stop, _) = runner3.step_support(&bot_frame, &mut dev3).unwrap();
        assert_eq!(e_act, "support_target_not_found");
        assert_eq!(e_tap, None);
        assert_eq!(e_stop.as_deref(), Some("support_target_not_found"));
        assert_eq!(runner3.picked_support_id, None);
    }

    #[test]
    fn apply_field_slot_change_syncs_empty_slots_support_and_roster_backfill() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.roster.record_servant_for(
            "default",
            37,
            &FormationSlotStats {
                slot: 4,
                level: Some(90),
                atk: Some(10_598),
                np_level: Some(2),
                skills: Some([10, 10, 10]),
                ce_name: Some("万华镜".into()),
                ..Default::default()
            },
        );
        runner.battle_turn = 1;
        runner.picked_support_id = Some(47);
        runner.picked_support_stats = Some((Some(120), Some(5), Some([10, 10, 10])));
        runner.field_servants = [53, 50, 260];
        runner.skill_cd = [[5, 0, 0], [0, 0, 0], [0, 0, 0]];
        runner.last_known_np = [50, 50, 50];
        runner.frontline_stats[0].level = Some(1);
        runner.frontline_stats[0].atk = Some(1097);
        runner.frontline_stats[1].level = Some(1);

        // Front 3 wiped -> support #47 enters slot 0, slots 1 & 2 cleared.
        runner.battle_turn = 2;
        runner.apply_field_slot_change(0, 47);
        runner.apply_field_slot_change(1, 0);
        runner.apply_field_slot_change(2, 0);
        assert_eq!(runner.field_servants, [47, 0, 0]);
        assert_eq!(runner.skill_cd[0], [0, 0, 0]);
        assert_eq!(runner.last_known_np, [UNKNOWN, UNKNOWN, UNKNOWN]);
        assert!(runner.frontline_stats[0].is_support);
        assert_eq!(runner.frontline_stats[0].level, Some(120));
        assert_eq!(runner.frontline_stats[0].np_level, Some(5));
        assert_eq!(runner.frontline_stats[0].skills, Some([10, 10, 10]));
        assert_eq!(runner.frontline_stats[0].atk, None);
        assert_eq!(runner.frontline_stats[1].level, None);
        assert!(!runner.frontline_stats[1].is_support);

        // Uncached backline slot identified via portrait OCR backfills from RosterCache.
        runner.apply_field_slot_change(1, 37);
        assert_eq!(runner.field_servants[1], 37);
        assert_eq!(runner.frontline_stats[1].level, Some(90));
        assert_eq!(runner.frontline_stats[1].atk, Some(10_598));
        assert_eq!(runner.frontline_stats[1].np_level, Some(2));
        assert_eq!(runner.frontline_stats[1].skills, Some([10, 10, 10]));
        assert_eq!(runner.frontline_stats[1].ce_name.as_deref(), Some("万华镜"));
    }

    #[test]
    fn lostbelt_snow_battle_command_regression_recovers_and_support_never_false_positives() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        let snow_cmd_path = root.join("artifacts/regression/1796484661_unknown/frame.png");
        if !assets.is_dir() || !snow_cmd_path.is_file() {
            return;
        }
        let snow_cmd = image::open(&snow_cmd_path).expect("open 1796484661_unknown").to_rgb8();

        // 1) In `Battle:Cmd` during `peek_cards` (exact T528->T529 failure state), first tick must
        // immediately recognize `BattleCommand` and tap back instead of spinning 450 UNKNOWN ticks.
        let mut cfg = SceneConfig::default();
        cfg.skill_wait_ms = 0;
        cfg.card_wait_ms = 0;
        let mut runner = SceneRunner::new(Detect::from_dir(&assets), cfg.clone(), SupportConfig::default());
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner.peeking_cards = true;
        runner.battle_turn = 2;
        let mut dev = FakeDevice::new(vec![Ok(snow_cmd.clone())]);
        let (res, _) = runner.tick(&mut dev);
        assert_eq!(res.screen, Screen::BattleCommand, "detail={}", res.detail);
        assert_eq!(res.act, "peek_cards_back");
        assert_eq!(res.stop, None);

        // 2) Tier 2 single targeted bottom-right ROI OCR fallback: desaturate the cyan back pill
        // so `back_cyan_frac == 0.0` (Tier 1 graphic probe misses) while preserving white `返回` text.
        let mut desaturated_pill = snow_cmd.clone();
        for y in 632..684u32 {
            for x in 1070..1235u32 {
                let p = desaturated_pill.get_pixel(x, y).0;
                let g = ((77u32 * p[0] as u32 + 150u32 * p[1] as u32 + 29u32 * p[2] as u32) >> 8) as u8;
                desaturated_pill.put_pixel(x, y, image::Rgb([g, g, g]));
            }
        }
        assert!(
            !fgo_detect::cardstrip::has_command_cards(&desaturated_pill),
            "cyan pill should be desaturated so Tier 1 misses"
        );
        let mut runner_t2 = SceneRunner::new(Detect::from_dir(&assets), cfg.clone(), SupportConfig::default());
        runner_t2.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner_t2.peeking_cards = true;
        runner_t2.battle_turn = 2;
        let mut dev_t2 = FakeDevice::new(vec![Ok(desaturated_pill)]);
        let (res_t2, _) = runner_t2.tick(&mut dev_t2);
        assert_eq!(
            res_t2.screen,
            Screen::BattleCommand,
            "Tier 2 bottom-right `返回` anchor must recover BattleCommand; detail={}",
            res_t2.detail
        );
        assert_eq!(res_t2.act, "peek_cards_back");

        // 3) From `FlowState::Init` (mid-battle takeover), the real snowy frame also classifies
        // cleanly as `BattleCommand`, while real `08_support.png` still classifies as `Support`.
        let mut runner_init = SceneRunner::new(Detect::from_dir(&assets), cfg.clone(), SupportConfig::default());
        runner_init.state = FlowState::Init;
        runner_init.peeking_cards = true;
        let mut dev_init = FakeDevice::new(vec![Ok(snow_cmd)]);
        let (res_init, _) = runner_init.tick(&mut dev_init);
        assert_eq!(res_init.screen, Screen::BattleCommand, "detail={}", res_init.detail);

        let support_path = root.join("artifacts/raw/08_support.png");
        if support_path.is_file() {
            let support_frame = image::open(&support_path).expect("open 08_support.png").to_rgb8();
            let mut runner_sup = SceneRunner::new(Detect::from_dir(&assets), cfg, SupportConfig::default());
            runner_sup.state = FlowState::Init;
            let mut dev_sup = FakeDevice::new(vec![Ok(support_frame)]);
            let (res_sup, _) = runner_sup.tick(&mut dev_sup);
            assert_eq!(res_sup.screen, Screen::Support, "detail={}", res_sup.detail);
        }
    }

    #[test]
    fn stall_through_modal_penetration_catches_dialog_over_command_cards() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let assets = root.join("assets/cn");
        let snow_cmd_path = root.join("artifacts/regression/1796484661_unknown/frame.png");
        let dialog_path = root.join("artifacts/raw/06_close.png");
        if !assets.is_dir() || !snow_cmd_path.is_file() || !dialog_path.is_file() {
            return;
        }
        let mut composite = image::open(&snow_cmd_path).expect("open snow cmd").to_rgb8();
        let dialog = image::open(&dialog_path).expect("open 06_close.png").to_rgb8();
        // Overlay the upper-center modal prompt (`是否跳过该段剧情?`) while leaving all 5 card
        // banners (y: 520..592) and bottom-right cyan `返回` pill untouched.
        for y in 260..400u32 {
            for x in 340..940u32 {
                composite.put_pixel(x, y, *dialog.get_pixel(x, y));
            }
        }
        assert!(
            fgo_detect::cardstrip::has_command_cards(&composite),
            "underlying BattleCommand graphic anchor must still be visible"
        );

        let mut cfg = SceneConfig::default();
        cfg.skill_wait_ms = 0;
        cfg.card_wait_ms = 0;
        let mut runner = SceneRunner::new(Detect::from_dir(&assets), cfg, SupportConfig::default());
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner.last_screen = Some(Screen::BattleCommand);
        runner.streak = 2; // Stalled on BattleCommand -> force_modal_check penetrates to Tier 3 OCR!
        let mut dev = FakeDevice::new(vec![Ok(composite)]);
        let (res, _) = runner.tick(&mut dev);
        assert_eq!(
            res.screen,
            Screen::Dialog,
            "stalled BattleCommand must penetrate Tier 1 to catch overlaid Dialog; detail={}",
            res.detail
        );
    }

    #[test]
    fn chaldea_gate_mode_navigates_rankup_then_interlude_quick_link_without_touching_story_progress()
    {
        let blank = RgbImage::new(1280, 720);
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 24]);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: QuestNavMode::ChaldeaGate,
                chaldea_gate_scope: ChaldeaGateScope::Both,
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let initial_progress = runner.story_progress.current_progress().cloned();

        let mk = |text: &str, x0: f64, y0: f64, x1: f64, y1: f64| OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        };

        // 1. Home scrolled down on `主线记录 1` -> must scroll UP to reach `迦勒底之门`.
        let home_bottom = vec![
            mk("通知", 40.0, 20.0, 140.0, 60.0),
            mk("主线记录 1", 760.0, 210.0, 1020.0, 270.0),
            mk("主线物语", 760.0, 380.0, 1020.0, 440.0),
        ];
        runner.streak = 2;
        let (act1, _, stop1, det1) = runner
            .apply(Screen::Home, &blank, &home_bottom, None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "home_scroll");
        assert!(stop1.is_none());
        assert!(det1.contains("dir=up"), "det1={det1}");

        // 2. Home shows `迦勒底之门` -> tap it.
        let home_gate = vec![
            mk("通知", 40.0, 20.0, 140.0, 60.0),
            mk("迦勒底之门", 720.0, 440.0, 960.0, 500.0),
        ];
        runner.home_cool = 0;
        runner.streak = 2;
        let (act2, tap2, _, _) = runner
            .apply(Screen::Home, &blank, &home_gate, None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "open_chaldea_gate");
        assert!(tap2.is_some());

        // 3. `ChaldeaGate` menu (`Both` scope): targets `强化任务` first; scrolls down when
        //    only `每日任务` + `幕间物语` are visible, then taps `强化任务` once scrolled into view.
        runner.remember(Screen::ChaldeaGate);
        runner.streak = 2;
        let gate_top = vec![
            mk("关闭", 40.0, 20.0, 140.0, 60.0),
            mk("迦勒底之门", 980.0, 14.0, 1260.0, 65.0),
            mk("每日任务", 840.0, 340.0, 1050.0, 400.0),
            mk("幕间物语", 840.0, 510.0, 1050.0, 560.0),
        ];
        let (act3, _, _, det3) = runner
            .apply(Screen::ChaldeaGate, &blank, &gate_top, None, None, &mut dev)
            .unwrap();
        assert_eq!(act3, "chaldea_scroll");
        assert!(det3.contains("target=强化任务") && det3.contains("dir=down"), "det3={det3}");

        runner.chaldea_cool = 0;
        let gate_mid = vec![
            mk("关闭", 40.0, 20.0, 140.0, 60.0),
            mk("迦勒底之门", 980.0, 14.0, 1260.0, 65.0),
            mk("强化任务", 840.0, 280.0, 1050.0, 340.0),
            mk("进阶关卡", 840.0, 460.0, 1050.0, 520.0),
        ];
        let (act4, tap4, _, det4) = runner
            .apply(Screen::ChaldeaGate, &blank, &gate_mid, None, None, &mut dev)
            .unwrap();
        assert_eq!(act4, "open_chaldea_category");
        assert_eq!(det4, "target=强化任务");
        assert!(tap4.is_some());

        // 4. `强化任务` is exhausted (`ocr_rankup_list_done`): tick 1 must wait via `SettleGate`
        //    without poisoning `chaldea_rankup_done`; tick 2 confirms settled and closes.
        runner.remember(Screen::EmptySpot);
        runner.streak = 1;
        let (act5a, tap5a, _, det5a) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &[],
                Some((95, 42)),
                Some("ocr_rankup_list_done"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act5a, "wait");
        assert!(tap5a.is_none());
        assert!(det5a.contains("empty_spot_settle_wait"), "det5a={det5a}");
        assert!(!runner.chaldea_rankup_done, "must not poison done flag on slide-in tick 1");

        // If slide-in resolves to QuestDetail on the next tick, it enters without poisoning done flag.
        runner.remember(Screen::QuestDetail);
        runner.streak = 2;
        let (act5_q, tap5_q, _, _) = runner
            .apply(
                Screen::QuestDetail,
                &blank,
                &[],
                Some((931, 145)),
                Some("ocr_rankup_list"),
                &mut dev,
            )
            .unwrap();
        assert_eq!((act5_q.as_str(), tap5_q), ("decide", Some((931, 145))));
        assert!(!runner.chaldea_rankup_done);

        // Once settled as EmptySpot for 2 ticks, marks rank-up done and closes.
        runner.quest_cool = 0;
        runner.remember(Screen::EmptySpot);
        runner.streak = 1;
        let (act5b, _, _, det5b) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &[],
                Some((95, 42)),
                Some("ocr_rankup_list_done"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act5b, "wait", "det5b={det5b}");
        assert!(det5b.contains("empty_spot_settle_wait"), "det5b={det5b}");
        assert!(!runner.chaldea_rankup_done);
        runner.streak = 2;
        let (act5, _, _, det5) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &[],
                Some((95, 42)),
                Some("ocr_rankup_list_done"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act5, "close_empty_spot", "det5={det5}");
        assert!(runner.chaldea_rankup_done);
        assert!(!runner.chaldea_interlude_done);

        // 5. Back on `ChaldeaGate` -> automatically switches target to `幕间物语`!
        runner.remember(Screen::ChaldeaGate);
        runner.streak = 2;
        let (act6, _, _, det6) = runner
            .apply(Screen::ChaldeaGate, &blank, &gate_top, None, None, &mut dev)
            .unwrap();
        assert_eq!(act6, "open_chaldea_category");
        assert_eq!(det6, "target=幕间物语");

        // 6. `幕间物语` Quick Link (`ocr_interlude_list`) -> Singularity spot (`ocr_chaldea_spot_interlude`)
        //    must reset `quest_tap_attempts` on reason change and tap the OCR card cleanly.
        runner.remember(Screen::QuestDetail);
        runner.streak = 2;
        let (act7, tap7, _, _) = runner
            .apply(
                Screen::QuestDetail,
                &blank,
                &[],
                Some((910, 270)),
                Some("ocr_interlude_list"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act7, "decide");
        assert_eq!(tap7, Some((910, 270)));
        assert_eq!(runner.quest_tap_attempts, 1);

        runner.quest_cool = 0;
        let (act8, tap8, _, _) = runner
            .apply(
                Screen::QuestDetail,
                &blank,
                &[],
                Some((860, 190)),
                Some("ocr_chaldea_spot_interlude"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act8, "decide");
        assert_eq!(tap8, Some((860, 190)));
        assert_eq!(runner.quest_tap_attempts, 1);
        assert!(!runner.active_quest_is_main);

        // 7. After battle lands on Singularity `StoryMap` with `◀ 前往幕间物语` -> jumps right back!
        runner.remember(Screen::StoryMap);
        runner.streak = 2;
        let map_with_goto = vec![
            mk("返回", 40.0, 20.0, 140.0, 60.0),
            mk("前往幕间物语", 45.0, 112.0, 175.0, 154.0),
        ];
        let (act9, tap9, _, _) = runner
            .apply(Screen::StoryMap, &blank, &map_with_goto, None, None, &mut dev)
            .unwrap();
        assert_eq!(act9, "chaldea_map_goto_interlude");
        assert_eq!(tap9, Some((110, 133)));

        // 8. `幕间物语` exhausted -> settle tick 1 waits, tick 2 marks done -> `chaldea_gate_done`.
        runner.remember(Screen::EmptySpot);
        runner.streak = 1;
        let (act8a, _, _, _) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &[],
                Some((95, 42)),
                Some("ocr_interlude_list_done"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act8a, "wait");
        assert!(!runner.chaldea_interlude_done);

        runner.streak = 2;
        let (act8b, _, _, _) = runner
            .apply(
                Screen::EmptySpot,
                &blank,
                &[],
                Some((95, 42)),
                Some("ocr_interlude_list_done"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act8b, "close_empty_spot");
        assert!(runner.chaldea_interlude_done);

        runner.remember(Screen::ChaldeaGate);
        runner.streak = 2;
        let (act10, _, stop10, _) = runner
            .apply(Screen::ChaldeaGate, &blank, &gate_top, None, None, &mut dev)
            .unwrap();
        assert_eq!(act10, "chaldea_gate_done");
        assert_eq!(stop10.as_deref(), Some("chaldea_gate_done"));
        assert_eq!(runner.story_progress.current_progress().cloned(), initial_progress);
    }

    #[test]
    fn servant_detail_real_regression_pack_closes_immediately_without_movie_oscillation() {
        let pack_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796697886_unknown");
        if !pack_dir.is_dir() {
            return;
        }
        let sample = crate::regression_pack::load_regression_pack(&pack_dir)
            .expect("load 1796697886_unknown");
        let frame = image::open(sample.frame_path()).expect("open frame.png").to_rgb8();
        // Skip only when running on non-macOS CI where native Vision OCR is unavailable.
        if crate::vision_ocr::ocr_image_logical(&frame).is_empty() {
            return;
        }

        for start_state in [FlowState::Init, FlowState::PostBattle(PostBattlePhase::ResultTap)] {
            let mut cfg = SceneConfig::default();
            cfg.nav_mode = QuestNavMode::ChaldeaGate;
            cfg.chaldea_gate_scope = ChaldeaGateScope::Both;
            let mut runner = SceneRunner::new(
                Detect::from_bank(HashMap::new()),
                cfg,
                SupportConfig::default(),
            );
            runner.state = start_state;
            let mut dev = FakeDevice::new(vec![Ok(frame.clone())]);
            let (res, _) = runner.tick(&mut dev);
            assert_eq!(
                res.screen,
                Screen::Dialog,
                "state={start_state:?} must classify Servant Detail as Dialog on tick 1, got {res:?}"
            );
            assert_eq!(res.act, "confirm");
            assert_eq!(res.detail, "ocr_dialog_servant_profile_close");
            assert!(res.stop.is_none());
            assert_eq!(dev.taps.len(), 1);
            let tap = dev.taps[0];
            assert!(
                tap.0 <= 140 && tap.1 <= 95,
                "expected top-left close tap near (42, 42), got {tap:?}"
            );
            assert_eq!(runner.state, start_state, "Dialog must preserve FSM state");
        }
    }

    #[test]
    fn chaldea_gate_reproduces_run239_event_banners_scrolls_past_step3_and_settles_zero_ocr() {
        // Reproduces live Run #239 screenshot: 4+ limited-time Mystic Code / Arcade / Trial banners
        // stacked above `每日任务` -> `幕间物语` -> `强化任务`. `ScrollListOp` must keep scrolling
        // DOWN past step 3 as long as the list moves, use 1-tick fast settle, and tap `强化任务`
        // once it scrolls into view on step 5.
        let make_page = |page: u32| {
            let mut im = RgbImage::from_pixel(1280, 720, Rgb([20, 18, 28]));
            let y0 = 130 + (page % 4) * 95;
            let color = match page % 4 {
                0 => Rgb([40, 160, 220]),
                1 => Rgb([220, 180, 45]),
                2 => Rgb([195, 65, 195]),
                _ => Rgb([75, 200, 100]),
            };
            for y in y0..(y0 + 75).min(555) {
                for x in 560..1180u32 {
                    im.put_pixel(x, y, color);
                }
            }
            im
        };
        let mk = |text: &str, x0: f64, y0: f64, x1: f64, y1: f64| OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        };

        let event_top = vec![
            mk("关闭", 40.0, 20.0, 140.0, 60.0),
            mk("迦勒底之门", 980.0, 14.0, 1260.0, 65.0),
            mk("魔术礼装任务·华美的新年", 680.0, 150.0, 1020.0, 190.0),
            mk("Mystic Code", 760.0, 195.0, 920.0, 225.0),
            mk("Fate/Grand Order Arcade", 720.0, 310.0, 1040.0, 345.0),
            mk("举办期间 11日", 860.0, 405.0, 1080.0, 435.0),
        ];
        // Verify semantic direction hint recognizes top Mystic Code / Arcade banners as above both targets!
        assert_eq!(chaldea_gate_scroll_prefers_up(&event_top, true), Some(false));
        assert_eq!(chaldea_gate_scroll_prefers_up(&event_top, false), Some(false));

        let mut dev = FakeDevice::new(vec![Ok(make_page(0)); 16]);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: QuestNavMode::ChaldeaGate,
                chaldea_gate_scope: ChaldeaGateScope::Both,
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.remember(Screen::ChaldeaGate);

        // 5 consecutive moving pages: scrolls 1..=5 MUST ALL go `dir=down` (never reversing at 3!),
        // with 1-tick `chaldea_scroll_settle` wait between each swipe.
        for page in 0..5u32 {
            let f = make_page(page);
            runner.streak = page * 2 + 2;
            let (act, _, stop, det) = runner
                .apply(Screen::ChaldeaGate, &f, &event_top, None, None, &mut dev)
                .unwrap();
            assert_eq!(act, "chaldea_scroll", "page {page} det={det}");
            assert!(stop.is_none());
            assert!(
                det.contains("dir=down"),
                "page {page} must keep scrolling down past step 3: {det}"
            );
            assert!(runner.chaldea_scroll_settling && runner.chaldea_cool == 1);

            // Next tick: 1-tick fast settle wait (no extra swipe, clears settle flag).
            runner.streak += 1;
            let (w_act, _, _, w_det) = runner
                .apply(Screen::ChaldeaGate, &f, &[], None, None, &mut dev)
                .unwrap();
            assert_eq!(w_act, "wait");
            assert_eq!(w_det, "chaldea_scroll_settle");
            assert!(!runner.chaldea_scroll_settling && runner.chaldea_cool == 0);
        }
        assert_eq!(dev.swipes.len(), 5);
        assert!(dev.swipes.iter().all(|s| s.1 > s.3), "all 5 swipes must drag bottom->top");

        // Page 5 finally reveals `强化任务` -> taps it cleanly!
        let rankup_boxes = vec![
            mk("关闭", 40.0, 20.0, 140.0, 60.0),
            mk("迦勒底之门", 980.0, 14.0, 1260.0, 65.0),
            mk("强化任务", 840.0, 300.0, 1050.0, 355.0),
        ];
        let f5 = make_page(5);
        runner.streak = 12;
        let (act_hit, tap_hit, stop_hit, det_hit) = runner
            .apply(Screen::ChaldeaGate, &f5, &rankup_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act_hit, "open_chaldea_category");
        assert!(tap_hit.is_some());
        assert!(stop_hit.is_none());
        assert_eq!(det_hit, "target=强化任务");
        assert!(!runner.chaldea_rankup_done);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rankup_locked_live_ocr_closes_only_after_settling() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/chaldea_gate/12_rankup_locked.png");
        let frame = image::open(path)
            .unwrap()
            .resize_exact(1280, 720, image::imageops::FilterType::Triangle)
            .to_rgb8();
        let mut dev = FakeDevice::new(vec![Ok(frame.clone())]);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: QuestNavMode::ChaldeaGate,
                chaldea_gate_scope: ChaldeaGateScope::RankUpOnly,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::Navigating;
        let (first, _) = runner.tick(&mut dev);
        assert_eq!(first.act, "wait", "{}", first.detail);
        assert!(!runner.chaldea_rankup_done);
        assert!(dev.taps.is_empty());
        let (second, _) = runner.tick(&mut dev);
        assert_eq!(second.act, "close_empty_spot", "{}", second.detail);
        assert!(runner.chaldea_rankup_done);
        assert_eq!(dev.taps.len(), 1);
        assert!(dev.taps[0].0 < 240 && dev.taps[0].1 < 100);
        runner.remember(Screen::ChaldeaGate);
        runner.streak = 2;
        let (_, _, stop, _) = runner
            .apply(Screen::ChaldeaGate, &frame, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(stop.as_deref(), Some("chaldea_gate_done"));
    }

    #[test]
    fn loading_screen_classified_first_class_without_unknown_close_miss() {
        let tips_boxes = vec![
            OcrBox {
                text: "小贴士".into(),
                score: 0.99,
                x0: 140.0,
                y0: 540.0,
                x1: 230.0,
                y1: 575.0,
            },
            OcrBox {
                text: "【属性】".into(),
                score: 0.99,
                x0: 140.0,
                y0: 585.0,
                x1: 260.0,
                y1: 615.0,
            },
            OcrBox {
                text: "加载中...".into(),
                score: 0.99,
                x0: 960.0,
                y0: 660.0,
                x1: 1120.0,
                y1: 695.0,
            },
        ];
        let allowed = FlowState::FormingParty.allowed_screens();
        let hit = classify_ocr_boxes_for_mode(&tips_boxes, allowed, QuestNavMode::ChaldeaGate)
            .expect("loading tips must classify as Screen::Loading");
        assert_eq!(hit.screen, Screen::Loading);
        assert_eq!(hit.reason, "ocr_loading");
        assert_eq!(FlowState::FormingParty.on_screen(Screen::Loading), FlowState::FormingParty);

        let blank = RgbImage::new(1280, 720);
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 2]);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.state = FlowState::FormingParty;
        runner.streak = 10;
        let (act, tap, stop, det) = runner
            .apply(Screen::Loading, &blank, &tips_boxes, None, Some("ocr_loading"), &mut dev)
            .unwrap();
        assert_eq!(act, "loading_wait");
        assert!(tap.is_none());
        assert!(stop.is_none());
        assert!(det.contains("ocr_loading"), "det={det}");
        assert!(dev.taps.is_empty());
    }

    #[test]
    fn peek_cards_waits_for_visual_card_settle_under_live_card_wait_config() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let cmd_f = painted_command_frame();
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                auto_master_skill: true,
                peek_cards_before_skills: true,
                skill_wait_ms: 0,
                card_wait_ms: 1, // enables live visual SettleGate without slow sleep
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.skill_cd[0][0] = 4;

        let mut dev = FakeDevice::new(vec![
            Ok(atk_f.clone()),
            Ok(cmd_f.clone()), // tick 2: first frame after ATTACK transition -> must settle-wait
            Ok(cmd_f.clone()), // tick 3: visually identical settled frame -> peek_cards_back!
        ]);

        let (t1, _) = runner.tick(&mut dev);
        assert_eq!(t1.act, "peek_cards");

        let (t2, _) = runner.tick(&mut dev);
        assert_eq!(t2.screen, Screen::BattleCommand);
        assert_eq!(t2.act, "wait");
        assert!(t2.detail.contains("card_flyout_settle_wait"), "t2={t2:?}");
        assert!(runner.peeking_cards, "must remain peeking_cards while settling");

        let (t3, _) = runner.tick(&mut dev);
        assert_eq!(t3.screen, Screen::BattleCommand);
        assert_eq!(t3.act, "peek_cards_back");
        assert_eq!(t3.tap, Some((1150, 658)));
        assert!(runner.peeked_hand.is_some());
    }

    #[test]
    fn result_tap_through_avoids_friend_apply_zone_and_debounces_bottom_right_next() {
        let blank = RgbImage::new(1280, 720);
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 8]);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );

        // 1. Bond/EXP title screens without explicit `下一步` OCR tap must stay in safe center
        //    `(640, 360)` / `(640, 400)` — never blind-tapping bottom-right `(1105, 650)`.
        for s in 1..=3u32 {
            runner.streak = s;
            let (act, tap, stop, _) = runner
                .apply(Screen::Result, &blank, &[], None, Some("ocr_result_title"), &mut dev)
                .unwrap();
            assert_eq!(act, "tap_through");
            assert!(stop.is_none());
            let (tx, ty) = tap.expect("must tap safe center");
            assert!(
                !(tx >= 775 && ty >= 580),
                "streak {s} tap ({tx}, {ty}) must never overlap FriendRequest 申请好友 button"
            );
        }

        // 2. Drop screen with explicit bottom-right `下一步` (1112, 642): taps ONCE then waits
        //    2 cooldown ticks so a stale frame during transition cannot double-tap `申请好友`.
        runner.streak = 4;
        let (a1, t1, _, _) = runner
            .apply(
                Screen::Result,
                &blank,
                &[],
                Some((1112, 642)),
                Some("ocr_result_drop"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(a1, "tap_through");
        assert_eq!(t1, Some((1112, 642)));

        for s in 5..=6u32 {
            runner.streak = s;
            let (aw, tw, _, dw) = runner
                .apply(
                    Screen::Result,
                    &blank,
                    &[],
                    Some((1112, 642)),
                    Some("ocr_result_drop"),
                    &mut dev,
                )
                .unwrap();
            assert_eq!(aw, "wait");
            assert!(tw.is_none());
            assert!(dw.contains("result_next_cooldown"), "dw={dw}");
        }

        // Tick 7: cooldown expired -> retries cleanly if drop screen is genuinely still up.
        runner.streak = 7;
        let (a2, t2, _, _) = runner
            .apply(
                Screen::Result,
                &blank,
                &[],
                Some((1112, 642)),
                Some("ocr_result_drop"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(a2, "tap_through");
        assert_eq!(t2, Some((1112, 642)));
    }

    #[test]
    fn friend_request_probes_centered_close_on_stall_and_stops_cleanly_at_limit() {
        let blank = RgbImage::new(1280, 720);
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 8]);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );

        // Tick 1 (streak=1) -> declines normally via left `结束` and starts 2-tick cooldown.
        runner.streak = 1;
        let (a1, t1, s1, _) = runner
            .apply(
                Screen::FriendRequest,
                &blank,
                &[],
                Some((329, 616)),
                Some("ocr_friend_request"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(a1, "decline_friend");
        assert_eq!(t1, Some((329, 616)));
        assert!(s1.is_none());
        assert_eq!(dev.taps.len(), 1);

        // Ticks 2-3 -> wait in cooldown without double-tapping (329, 616).
        for s in 2..=3u32 {
            runner.streak = s;
            let (aw, tw, sw, dw) = runner
                .apply(
                    Screen::FriendRequest,
                    &blank,
                    &[],
                    Some((329, 616)),
                    Some("ocr_friend_request"),
                    &mut dev,
                )
                .unwrap();
            assert_eq!(aw, "wait");
            assert!(tw.is_none());
            assert!(sw.is_none());
            assert_eq!(dw, "friend_request_cooldown");
        }
        assert_eq!(dev.taps.len(), 1);

        // Stalled streak=6 (cooldown expired) -> probes centered notice `关闭` at (640, 560).
        runner.streak = 6;
        let (a6, t6, s6, _) = runner
            .apply(
                Screen::FriendRequest,
                &blank,
                &[],
                Some((329, 616)),
                Some("ocr_friend_request"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(a6, "friend_request_probe_close");
        assert_eq!(t6, Some((640, 560)));
        assert!(s6.is_none());
        assert_eq!(dev.taps.len(), 2);
        assert_eq!(runner.friend_cool, 2);

        // Hard safety limit at streak=20 -> stops immediately even while friend_cool > 0!
        runner.streak = 20;
        let (a20, t20, s20, _) = runner
            .apply(
                Screen::FriendRequest,
                &blank,
                &[],
                Some((329, 616)),
                Some("ocr_friend_request"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(a20, "friend_request_stuck");
        assert!(t20.is_none());
        assert_eq!(s20.as_deref(), Some("friend_request_stuck"));
    }

    #[test]
    fn battle_command_low_density_cn_banner_settles_in_one_tick_and_skips_hud_ocr() {
        let (_atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let mut low_dense_cmd = painted_command_frame();
        // Reduce slot 0 saturated pixels to 10x18 = 180 (< 300 dense_slots threshold,
        // >= 40 GLYPH_MIN_PIX valid color threshold), simulating CN white-outlined banners.
        for y in 520..592u32 {
            for x in 55..115u32 {
                low_dense_cmd.put_pixel(x, y, Rgb([10, 10, 10]));
            }
        }
        for y in 540..558u32 {
            for x in 60..70u32 {
                low_dense_cmd.put_pixel(x, y, Rgb([20, 80, 240]));
            }
        }
        let diag = fgo_detect::cardstrip::diagnose_command_cards(&low_dense_cmd);
        assert!(!diag.colors.contains(&-1), "all 5 colors should be valid: {diag:?}");
        assert_eq!(diag.dense_slots, 4, "slot 0 should be below 300px dense threshold: {diag:?}");
        assert!(fgo_detect::cardstrip::has_command_cards(&low_dense_cmd));

        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 1,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner.cmd_settle.seed_transition(&atk_f);
        let mut cached_hud = BattleHudSnapshot::default();
        cached_hud.stage = 2;
        runner.last_battle_hud = Some(cached_hud);

        let mut dev = FakeDevice::new(vec![
            Ok(low_dense_cmd.clone()),
            Ok(low_dense_cmd.clone()),
        ]);

        // Tick 1: enters SettleGate directly (NOT card_flyout_wait) and skips HUD OCR by
        // reusing `last_battle_hud` (`stage == 2`).
        let (t1, _) = runner.tick(&mut dev);
        assert_eq!(t1.screen, Screen::BattleCommand);
        assert_eq!(t1.act, "wait");
        assert!(
            t1.detail.contains("card_flyout_settle_wait"),
            "must settle via SettleGate instead of 4-tick dense_slots stall: {}",
            t1.detail
        );
        assert_eq!(t1.battle_hud.as_ref().map(|h| h.stage), Some(2));
        assert!(runner.active_battle_hud_ocr.is_none());

        // Tick 2: static settled frame -> immediately executes `select_card` on tick 2!
        let (t2, _) = runner.tick(&mut dev);
        assert_eq!(t2.screen, Screen::BattleCommand);
        assert_eq!(t2.act, "select_card");
    }

    #[test]
    fn battle_command_reuses_peeked_hand_only_when_no_skills_were_cast() {
        use std::sync::{Arc, Mutex};

        struct SpySelectPolicy {
            seen_colors: Arc<Mutex<Vec<[i32; 5]>>>,
            seen_groups: Arc<Mutex<Vec<[usize; 5]>>>,
        }
        impl BattlePolicy for SpySelectPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                Vec::new()
            }
            fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
                self.seen_colors.lock().unwrap().push(vision.get_card_color());
                self.seen_groups.lock().unwrap().push(vision.get_card_groups());
                "123".into()
            }
        }

        let cmd_f = painted_command_frame(); // raw frame colors: [0, 0, 2, 2, 2]
        let seen_colors = Arc::new(Mutex::new(Vec::new()));
        let seen_groups = Arc::new(Mutex::new(Vec::new()));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_policy(Box::new(SpySelectPolicy {
            seen_colors: Arc::clone(&seen_colors),
            seen_groups: Arc::clone(&seen_groups),
        }));
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        let mut dev = FakeDevice::new(vec![Ok(cmd_f.clone()); 2]);

        // Case 1: no skills cast -> reuses peeked hand and clears it on select_card.
        runner.peeked_hand = Some(([0, 1, 2, 0, 1], [2, 1, 0, 2, 1], [100, 80, 60, 40, 20]));
        runner.skills_cast_this_turn = false;
        runner.streak = 1;
        let (act1, _, _, _) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "select_card");
        assert!(runner.peeked_hand.is_none());
        assert_eq!(seen_colors.lock().unwrap()[0], [0, 1, 2, 0, 1]);
        assert_eq!(seen_groups.lock().unwrap()[0], [2, 1, 0, 2, 1]);

        // Case 2: skills were cast -> reads fresh colors from frame instead of stale peeked hand.
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner.peeked_hand = Some(([1, 1, 1, 1, 1], [2, 2, 2, 2, 2], [100; 5]));
        runner.skills_cast_this_turn = true;
        runner.streak = 1;
        let (act2, _, _, _) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "select_card");
        assert!(runner.peeked_hand.is_none());
        assert!(!runner.skills_cast_this_turn);
        assert_eq!(seen_colors.lock().unwrap()[1], [0, 0, 2, 2, 2]);
    }

    #[test]
    fn dialog_stuck_guard_falls_back_to_decline_friend_at_streak_4_and_stops_at_8() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.state = FlowState::PostBattle(PostBattlePhase::FriendPrompt);
        let frame = RgbImage::from_pixel(1280, 720, Rgb([30, 40, 55]));
        let ocr_boxes = vec![
            crate::vision_ocr::OcrBox {
                text: "好友数 0/106".into(),
                x0: 110.0,
                y0: 150.0,
                x1: 260.0,
                y1: 185.0,
                score: 0.98,
            },
            crate::vision_ocr::OcrBox {
                text: "是否向提供支援的玩家发送好友申请？".into(),
                x0: 360.0,
                y0: 210.0,
                x1: 920.0,
                y1: 270.0,
                score: 0.98,
            },
            crate::vision_ocr::OcrBox {
                text: "结束".into(),
                x0: 230.0,
                y0: 585.0,
                x1: 420.0,
                y1: 635.0,
                score: 0.98,
            },
        ];
        let mut dev = FakeDevice::new(vec![]);

        for i in 1..=8 {
            let (act, tap, stop, _) = runner
                .apply(
                    Screen::Dialog,
                    &frame,
                    &ocr_boxes,
                    Some((640, 560)),
                    Some("ocr_dialog_friend_limit"),
                    &mut dev,
                )
                .unwrap();
            match i {
                1..=3 | 5..=7 => {
                    assert_eq!(act, "confirm", "tick {i}");
                    assert_eq!(tap, Some((640, 560)), "tick {i}");
                    assert!(stop.is_none(), "tick {i}");
                }
                4 => {
                    assert_eq!(act, "dialog_fallback_decline_friend");
                    assert_eq!(tap, Some((325, 610)));
                    assert!(stop.is_none());
                }
                8 => {
                    assert_eq!(act, "dialog_stuck");
                    assert_eq!(tap, None);
                    assert_eq!(stop.as_deref(), Some("dialog_stuck"));
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn repeat_dialog_and_grand_duel_completion_routing() {
        let frame = RgbImage::from_pixel(1280, 720, Rgb([20, 20, 20]));
        let repeat_boxes = vec![
            OcrBox { text: "是否连续进行同一关卡？".into(), x0: 360.0, y0: 240.0, x1: 920.0, y1: 290.0, score: 0.98 },
            OcrBox { text: "关闭".into(), x0: 360.0, y0: 530.0, x1: 495.0, y1: 590.0, score: 0.98 },
            OcrBox { text: "连续出击".into(), x0: 760.0, y0: 530.0, x1: 940.0, y1: 590.0, score: 0.98 },
        ];

        // 1. FreeFarm repeats and transitions to RepeatOrExit.
        let mut ff = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { nav_mode: QuestNavMode::FreeFarm, farm_max_runs: 20, ..Default::default() },
            SupportConfig::default(),
        );
        ff.state = FlowState::PostBattle(PostBattlePhase::FriendPrompt);
        let mut dev_ff = FakeDevice::new(vec![]);
        let (act, _, stop, _) = ff
            .apply(Screen::Dialog, &frame, &repeat_boxes, Some((427, 560)), Some("ocr_dialog_repeat"), &mut dev_ff)
            .unwrap();
        assert_eq!(act, "repeat_quest");
        assert!(stop.is_none());
        assert_eq!(ff.state, FlowState::PostBattle(PostBattlePhase::RepeatOrExit));

        // 2. GrandDuel non-repeat closes prompt and stops with `grand_duel_all_cleared` when all cleared.
        let gd_cfg = SceneConfig { nav_mode: QuestNavMode::GrandDuel, ..Default::default() };
        let mut gd = SceneRunner::new(Detect::from_bank(HashMap::new()), gd_cfg.clone(), SupportConfig::default());
        gd.state = FlowState::PostBattle(PostBattlePhase::FriendPrompt);
        let mut dev_gd = FakeDevice::new(vec![]);
        let (act_g, tap_g, stop_g, _) = gd
            .apply(Screen::Dialog, &frame, &repeat_boxes, Some((427, 560)), Some("ocr_dialog_repeat"), &mut dev_gd)
            .unwrap();
        assert_eq!((act_g.as_str(), tap_g, stop_g), ("confirm", Some((427, 560)), None));

        let mut gd_list = SceneRunner::new(Detect::from_bank(HashMap::new()), gd_cfg, SupportConfig::default());
        gd_list.streak = 2;
        let cleared_vii = vec![
            OcrBox { text: "冠位戴冠战".into(), x0: 780.0, y0: 42.0, x1: 1020.0, y1: 88.0, score: 0.98 },
            OcrBox { text: "冠位钻研战[魔术师] VII".into(), x0: 615.0, y0: 155.0, x1: 835.0, y1: 182.0, score: 0.98 },
            OcrBox { text: "通关次数 1".into(), x0: 780.0, y0: 210.0, x1: 875.0, y1: 234.0, score: 0.98 },
        ];
        let mut dev_l = FakeDevice::new(vec![]);
        let final_stop = (0..20).find_map(|_| {
            gd_list.quest_cool = 0;
            gd_list
                .apply(Screen::QuestDetail, &frame, &cleared_vii, None, Some("ocr_grand_duel_list"), &mut dev_l)
                .unwrap()
                .2
        });
        assert_eq!(final_stop.as_deref(), Some("grand_duel_all_cleared"));

        // 3. GrandDuel repeat mode picks cleared VII (or explicit VI), repeats at 1/3, and stops at 3/3.
        let cleared_vi_vii = vec![
            OcrBox { text: "冠位戴冠战".into(), x0: 990.0, y0: 5.0, x1: 1270.0, y1: 65.0, score: 0.99 },
            OcrBox { text: "冠位钻研战 [魔术师] VI".into(), x0: 660.0, y0: 150.0, x1: 950.0, y1: 180.0, score: 0.99 },
            OcrBox { text: "-完成-".into(), x0: 560.0, y0: 210.0, x1: 650.0, y1: 235.0, score: 0.99 },
            OcrBox { text: "通关次数 1".into(), x0: 880.0, y0: 210.0, x1: 990.0, y1: 235.0, score: 0.99 },
            OcrBox { text: "冠位钻研战 [魔术师] VII".into(), x0: 660.0, y0: 360.0, x1: 950.0, y1: 390.0, score: 0.99 },
            OcrBox { text: "-完成-".into(), x0: 560.0, y0: 420.0, x1: 650.0, y1: 445.0, score: 0.99 },
            OcrBox { text: "通关次数 1".into(), x0: 880.0, y0: 420.0, x1: 990.0, y1: 445.0, score: 0.99 },
        ];
        let mut rep = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { nav_mode: QuestNavMode::GrandDuel, farm_quest_keyword: "Caster".into(), farm_max_runs: 3, ..Default::default() },
            SupportConfig::default(),
        );
        rep.streak = 2;
        let mut dev_r = FakeDevice::new(vec![]);
        let (act_r, tap_r, stop_r, det_r) = rep
            .apply(Screen::QuestDetail, &frame, &cleared_vi_vii, None, Some("ocr_grand_duel_list"), &mut dev_r)
            .unwrap();
        assert_eq!(act_r, "decide", "{det_r}");
        assert!(stop_r.is_none());
        assert_eq!(rep.requested_duel_stage, Some(7));
        assert!(tap_r.unwrap().1 >= 340, "expected VII card tap, got {tap_r:?}");

        let mut rep_vi = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { nav_mode: QuestNavMode::GrandDuel, farm_quest_keyword: "冠位钻研战 [魔术师] VI".into(), farm_max_runs: 2, ..Default::default() },
            SupportConfig::default(),
        );
        rep_vi.streak = 2;
        let mut dev_vi = FakeDevice::new(vec![]);
        let (act_vi, tap_vi, stop_vi, _) = rep_vi
            .apply(Screen::QuestDetail, &frame, &cleared_vi_vii, None, Some("ocr_grand_duel_list"), &mut dev_vi)
            .unwrap();
        assert_eq!(act_vi, "decide");
        assert!(stop_vi.is_none());
        assert_eq!(rep_vi.requested_duel_stage, Some(6));
        assert!(tap_vi.unwrap().1 <= 220, "expected VI card tap, got {tap_vi:?}");

        rep.quests_completed = 1;
        let (act_c, tap_c, stop_c, _) = rep
            .apply(Screen::Dialog, &frame, &repeat_boxes, Some((427, 560)), Some("ocr_dialog_repeat"), &mut dev_r)
            .unwrap();
        assert_eq!(act_c, "repeat_quest");
        assert!(stop_c.is_none());
        assert!(tap_c.unwrap().0 >= 700);

        rep.quests_completed = 3;
        let (act_e, tap_e, stop_e, _) = rep
            .apply(Screen::Dialog, &frame, &repeat_boxes, Some((427, 560)), Some("ocr_dialog_repeat"), &mut dev_r)
            .unwrap();
        assert_eq!(act_e, "farm_runs_completed");
        assert_eq!(stop_e.as_deref(), Some("farm_runs_completed"));
        assert!(tap_e.unwrap().0 <= 550);
    }

    #[test]
    fn order_change_swaps_frontline_and_backline_runtime_and_cds() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig::default(),
            SupportConfig::default(),
        );
        runner.field_servants = [284, 150, 385];
        runner.skill_cd = [[6, 5, 5], [5, 7, 6], [0, 0, 0]];
        runner.last_known_np = [0, 0, 70];
        runner.frontline_stats[0].atk = Some(10886);
        runner.backline_servants = vec![284, 37];
        runner.backline_skill_cd = vec![[0, 0, 0], [0, 0, 0]];
        runner.backline_np = vec![0, 50];
        runner.backline_stats[1].atk = Some(11218);

        let (ids, rts, nps, _) = runner.backline_vision_payload();
        assert_eq!(ids, vec![284, 37]);
        assert_eq!(rts[1].real_atk, Some(11218));
        assert_eq!(nps, vec![0, 50]);

        // Swap frontline slot 0 (spent Castoria) with backline slot 1 (ready Waver #37).
        runner.apply_order_change_swap(0, 1);
        assert_eq!(runner.field_servants[0], 37);
        assert_eq!(runner.backline_servants[1], 284);
        assert_eq!(runner.skill_cd[0], [0, 0, 0]);
        assert_eq!(runner.backline_skill_cd[1], [6, 5, 5]);
        assert_eq!(runner.last_known_np[0], 50);
        assert_eq!(runner.backline_np[1], 0);
        assert_eq!(runner.frontline_stats[0].atk, Some(11218));
        assert_eq!(runner.backline_stats[1].atk, Some(10886));
    }

    #[test]
    fn formation_waits_fadein_on_first_frame_and_keeps_three_slot_backline_alignment() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 3]);

        // Tick 1 (`streak == 1 && formation_scans == 0`): must wait for fade-in before tapping `开始任务`.
        runner.streak = 1;
        let (act1, tap1, stop1, det1) = runner
            .apply(Screen::Formation, &blank, &[], Some((1165,670)), Some("ocr_formation"), &mut dev)
            .unwrap();
        assert_eq!(act1, "wait");
        assert!(tap1.is_none() && stop1.is_none());
        assert_eq!(det1, "formation_fadein_wait");
        assert!(dev.taps.is_empty());

        // Simulate an existing sample. A fresh scan deliberately clears stale teams.
        runner.formation_scans = 1;
        // Tick 2 (`streak == 2`): pre-populate backline slot 6 (`backline_stats[2]`) while slot 4 & 5
        // are empty; `backline_servants` must remain length 3 with `[0, 0, sid]`, not shifted to idx 0.
        runner.roster.record_servant_for(
            "default",
            37,
            &FormationSlotStats {
                slot: 5,
                level: Some(90),
                atk: Some(10_598),
                skills: Some([10, 10, 10]),
                ..Default::default()
            },
        );
        runner.frontline_stats[0] = FormationSlotStats {
            slot: 0,
            level: Some(100),
            atk: Some(14_647),
            skills: Some([10, 10, 10]),
            ..Default::default()
        };
        runner.backline_stats[2] = FormationSlotStats {
            slot: 5,
            level: Some(90),
            atk: Some(10_598),
            skills: Some([10, 10, 10]),
            ..Default::default()
        };
        runner.streak = 2;
        let (act2, _, stop2, _) = runner
            .apply(Screen::Formation, &blank, &[], Some((1165,670)), Some("ocr_formation"), &mut dev)
            .unwrap();
        assert_eq!(act2, "start_quest");
        assert!(stop2.is_none());
        assert_eq!(runner.backline_servants, vec![0, 0, 37]);
        assert_eq!(runner.backline_skill_cd.len(), 3);
        assert_eq!(runner.backline_np.len(), 3);
    }

    #[test]
    fn repeat_quest_turn1_restores_last_backline_when_formation_skipped() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                auto_master_skill: false,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let frontline = [
            FormationSlotStats {
                slot: 0,
                level: Some(100),
                atk: Some(14_647),
                skills: Some([10, 10, 10]),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 1,
                level: Some(90),
                atk: Some(11_860),
                skills: Some([10, 10, 10]),
                ..Default::default()
            },
            FormationSlotStats {
                slot: 2,
                level: Some(120),
                atk: Some(18_531),
                is_support: true,
                skills: Some([10, 10, 10]),
                ..Default::default()
            },
        ];
        let backline = [
            FormationSlotStats::default(),
            FormationSlotStats {
                slot: 4,
                level: Some(90),
                atk: Some(10_598),
                skills: Some([10, 10, 10]),
                ..Default::default()
            },
            FormationSlotStats::default(),
        ];
        assert!(runner.roster.record_last_frontline("default", &frontline, Some(444), [418, 284, 444]));
        assert!(runner.roster.record_last_backline("default", &backline, [0, 37, 0], Some(444), [418, 284, 444]));

        // Simulate `再来一次` skipping Formation (`formation_scans == 0`, `backline_servants` empty)
        // entering Turn 1 BattleSkill with matching `field_servants`.
        runner.field_servants = [418, 284, 444];
        runner.battle_turn = 0;
        let mut dev = FakeDevice::new(vec![Ok(atk_f.clone())]);
        runner.streak = 2;
        let (act, _, stop, _) = runner
            .apply(Screen::BattleSkill, &atk_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "attack");
        assert!(stop.is_none());
        assert_eq!(runner.battle_turn, 1);
        assert_eq!(runner.backline_servants, vec![0, 37, 0]);
        assert_eq!(runner.backline_skill_cd.len(), 3);
        assert_eq!(runner.backline_np.len(), 3);
        assert_eq!(runner.backline_stats[1].atk, Some(10_598));
        assert_eq!(runner.frontline_stats[2].atk, Some(18_531));
    }

    #[test]
    fn post_skill_hud_settle_wait_and_stale_np_suppression() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let mut settled_atk_f = atk_f.clone();
        // Paint slot 0 and slot 2 right-end NP bars bright to simulate settled post-skill HUD.
        for slot in [0usize, 2usize] {
            for y in 678..684u32 {
                for x in (245 + 319 * slot as u32)..(262 + 319 * slot as u32) {
                    settled_atk_f.put_pixel(x, y, Rgb([240, 230, 140]));
                }
            }
        }
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                skill_wait_ms: 1,
                card_wait_ms: 0,
                auto_master_skill: false,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.field_servants = [284, 37, 385];
        runner.battle_turn = 2;
        runner.turn_opened = true;
        runner.skills_planned = true;
        runner.skills_cast_this_turn = true;
        runner.last_known_np = [100, 10, 20];

        let mut dev = FakeDevice::new(vec![
            Ok(atk_f.clone()),
            Ok(atk_f.clone()),
            Ok(settled_atk_f.clone()),
        ]);

        // Tick 1 (streak=1): must wait for bottom NP HUD to settle after final skill.
        runner.streak = 1;
        runner.active_battle_hud_ocr = None;
        let (act1, tap1, stop1, d1) = runner
            .apply(Screen::BattleSkill, &atk_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "wait");
        assert!(tap1.is_none() && stop1.is_none());
        assert!(d1.contains("post_skill_hud_settle_wait(t=1"), "got: {d1}");
        assert!(dev.taps.is_empty());

        // Tick 2 (streak=2, living NP still unread): waits one more tick (cap = 2).
        runner.streak = 2;
        runner.active_battle_hud_ocr = None;
        let (act2, tap2, stop2, d2) = runner
            .apply(Screen::BattleSkill, &atk_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act2, "wait");
        assert!(tap2.is_none() && stop2.is_none());
        assert!(d2.contains("post_skill_hud_settle_wait(t=2"), "got: {d2}");
        assert!(dev.taps.is_empty());

        // Tick 3 (settled frame, wait budget reached): snapshots fresh pixel-ready slots [0, 2],
        // clears stale pre-skill `last_known_np[1]` (10 -> UNKNOWN), and taps ATTACK.
        runner.streak = 3;
        runner.active_battle_hud_ocr = None;
        let (act3, tap3, stop3, _) = runner
            .apply(Screen::BattleSkill, &settled_atk_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act3, "attack");
        assert!(tap3.is_some() && stop3.is_none());
        assert_eq!(runner.pre_attack_hougu_ready, Some([true, false, true]));
        assert_eq!(runner.last_known_np, [100, UNKNOWN, 100]);
    }

    #[test]
    fn battle_command_recovers_live_ready_np_slot_and_scans_seal() {
        struct PreferSlot2NpPolicy;
        impl BattlePolicy for PreferSlot2NpPolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> {
                Vec::new()
            }
            fn select_cards(&mut self, vision: &dyn BattleVision) -> String {
                if vision.is_hougu_ready()[2] {
                    "83412".into()
                } else {
                    "63412".into()
                }
            }
        }

        // Case A: Stale `pre_attack_hougu_ready = [true, false, false]` missed slot 2,
        // but live BattleCommand frame shows slot 2 NP bar bright -> recovers slot 2 & picks `834`.
        let mut cmd_f = painted_command_frame();
        for y in 678..684u32 {
            for x in (245 + 319 * 2)..(262 + 319 * 2) {
                cmd_f.put_pixel(x, y, Rgb([240, 230, 140]));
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
        .with_policy(Box::new(PreferSlot2NpPolicy));
        runner.battle_turn = 2;
        runner.field_servants = [284, 37, 385];
        runner.pre_attack_hougu_ready = Some([true, false, false]);
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner.streak = 1;
        let mut dev = FakeDevice::new(vec![Ok(cmd_f.clone())]);
        let (act1, _, _, d1) = runner
            .apply(Screen::BattleCommand, &cmd_f, &[], None, None, &mut dev)
            .unwrap();
        assert_eq!(act1, "select_card");
        assert!(d1.contains("np_ready=[true, false, true]"), "got: {d1}");
        assert!(d1.contains("keys=834"), "got: {d1}");

        // Case B: Live-recovered slot 2 has a `hougusealed` badge -> `scan_and_record_sealed_np_slots`
        // scans it via `live_ready[2]`, marks it sealed, and falls back cleanly to `634`.
        let mut seal_bytes = Vec::with_capacity(16 * 16 * 3);
        let mut cmd_sealed = cmd_f;
        for dy in 0..16u32 {
            for dx in 0..16u32 {
                let c = if (dx + dy) % 2 == 0 {
                    [245u8, 40, 40]
                } else {
                    [60u8, 15, 15]
                };
                seal_bytes.extend_from_slice(&c);
                cmd_sealed.put_pixel(315 + 225 * 2 + 20 + dx, 190 + dy, Rgb(c));
            }
        }
        let mut bank = HashMap::new();
        bank.insert(
            "hougusealed".into(),
            Template::from_rgb("hougusealed", 16, 16, seal_bytes),
        );
        let mut runner2 = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                skill_wait_ms: 0,
                card_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_policy(Box::new(PreferSlot2NpPolicy));
        runner2.battle_turn = 2;
        runner2.field_servants = [284, 37, 385];
        runner2.pre_attack_hougu_ready = Some([true, false, false]);
        runner2.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        runner2.streak = 1;
        let mut dev2 = FakeDevice::new(vec![Ok(cmd_sealed.clone())]);
        let (act2, _, _, d2) = runner2
            .apply(Screen::BattleCommand, &cmd_sealed, &[], None, None, &mut dev2)
            .unwrap();
        assert_eq!(act2, "select_card");
        assert_eq!(runner2.turn_sealed_np, [false, false, true]);
        assert!(d2.contains("np_ready=[true, false, false]"), "got: {d2}");
        assert!(d2.contains("keys=634"), "got: {d2}");
    }

    #[test]
    fn battle_script_skips_3man_sim_auto_locks_on_result_and_sim_blind_never_vetoes_carry() {
        let mut rec_frame = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        for y in 132..152u32 {
            for x in 80..100u32 {
                rec_frame.put_pixel(x, y, Rgb([70, 195, 250]));
            }
        }

        let mut aesc_120_np5 = mock_row("水妃摩根", (480, 260));
        aesc_120_np5.level = Some(120);
        aesc_120_np5.np_level = Some(5);
        aesc_120_np5.skills = Some([10, 10, 10]);

        // Case A: Fixed FGA battle_script + million-HP boss recorded in quest_intel ->
        // must skip 3-man simulation, instant-pick 水妃摩根 (#385) on Pass 0, and auto-lock
        // `farm_support_servant = "雨之魔女梣"` on Run 1 Screen::Result!
        let mut cfg_a = SupportConfig::default();
        cfg_a.max_scrolls_per_refresh = 24;
        cfg_a.max_list_refresh = 3;
        let mut runner_a = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                nav_mode: QuestNavMode::FreeFarm,
                battle_script: "hgf3deajx22fd36,ib3e6".to_string(),
                ..Default::default()
            },
            cfg_a,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![aesc_120_np5.clone()]],
            idx: 0,
        }));
        runner_a.current_quest = "grand_caster_duel".to_string();
        runner_a.field_servants = [284, 385, 0];
        runner_a
            .quest_intel
            .record_wave("grand_caster_duel", 1, 1, [3_500_000, 0, 0]);
        runner_a.streak = 2;
        let mut dev_a = FakeDevice::new(vec![Ok(rec_frame.clone()); 4]);
        let (act_a, tap_a, _, det_a) = runner_a.step_support(&rec_frame, &mut dev_a).unwrap();
        assert_eq!(act_a, "pick_friend", "det={det_a}");
        assert_eq!(tap_a, Some((480, 260)));
        assert_eq!(runner_a.picked_support_id, Some(385));
        assert!(!det_a.contains("sim=0%"), "must skip 3-man sim under battle_script: {det_a}");

        // Clear Run 1 -> Screen::Result auto-locks `farm_support_servant` & emits `pending_auto_filled_support`.
        runner_a.last_screen = Some(Screen::BattleCommand);
        runner_a.streak = 1;
        let (res_act, _, _, res_det) = runner_a
            .apply(Screen::Result, &rec_frame, &[], None, None, &mut dev_a)
            .unwrap();
        assert_eq!(res_act, "tap_through");
        assert_eq!(runner_a.config.farm_support_servant, "雨之魔女梣");
        assert!(!runner_a.support_cfg.smart_selection);
        assert_eq!(runner_a.support_cfg.class_filter, "caster");
        assert!(runner_a.support_cfg.target_names().contains(&"水妃摩根"));
        assert_eq!(
            runner_a.pending_auto_filled_support.as_deref(),
            Some("雨之魔女梣")
        );
        assert!(res_det.contains("自动锁定助战=雨之魔女梣"), "got: {res_det}");

        // Case B: No battle_script + unkillable 9,999,999 HP boss in quest_intel ->
        // 3-man sim returns 0% for all candidates, `sim_blind` guard prevents vetoing
        // Lv.120 NP5 carry so it still instant-picks instead of scrolling 24/24.
        let mut cfg_b = SupportConfig::default();
        cfg_b.max_scrolls_per_refresh = 24;
        cfg_b.max_list_refresh = 3;
        let mut runner_b = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                ..Default::default()
            },
            cfg_b,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![aesc_120_np5]],
            idx: 0,
        }));
        runner_b.current_quest = "unkillable_boss".to_string();
        runner_b.field_servants = [284, 385, 0];
        runner_b
            .quest_intel
            .record_wave("unkillable_boss", 1, 1, [9_999_999, 0, 0]);
        runner_b.streak = 2;
        let mut dev_b = FakeDevice::new(vec![Ok(rec_frame.clone()); 2]);
        let (act_b, tap_b, _, det_b) = runner_b.step_support(&rec_frame, &mut dev_b).unwrap();
        assert_eq!(act_b, "pick_friend", "sim=blind must not veto carry: {det_b}");
        assert_eq!(tap_b, Some((480, 260)));
        assert!(det_b.contains("sim=blind"), "got: {det_b}");
    }

    #[test]
    fn farm_override_ranks_multi_ascension_aliases_jointly_and_picks_np5_water_morgan_over_np2_aesc() {
        let mut caster_frame = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        if let Some((cx, cy)) = crate::support::support_class_tab_pos("caster") {
            for y in (cy as u32)..((cy + 28) as u32) {
                for x in ((cx - 20) as u32)..((cx + 20) as u32) {
                    caster_frame.put_pixel(x, y, Rgb([70, 195, 250]));
                }
            }
        }

        let mut water_morgan_np5 = mock_row("从者水妃摩根", (480, 260));
        water_morgan_np5.level = Some(120);
        water_morgan_np5.np_level = Some(5);
        water_morgan_np5.skills = Some([10, 10, 10]);

        let mut aesc_np2 = mock_row("从者雨之魔女梣", (480, 440));
        aesc_np2.level = Some(120);
        aesc_np2.np_level = Some(2);
        aesc_np2.skills = Some([10, 10, 10]);

        let cfg = SupportConfig::default().with_farm_override("雨之魔女梣");
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                skill_wait_ms: 0,
                farm_support_servant: "雨之魔女梣".to_string(),
                ..Default::default()
            },
            cfg,
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![water_morgan_np5, aesc_np2]],
            idx: 0,
        }));
        runner.streak = 2;
        let mut dev = FakeDevice::new(vec![Ok(caster_frame.clone()); 2]);
        let (act, tap, _, det) = runner.step_support(&caster_frame, &mut dev).unwrap();
        assert_eq!(act, "pick_friend", "det={det}");
        assert_eq!(
            tap,
            Some((480, 260)),
            "must pick NP5 水妃摩根 over NP2 雨之魔女梣 on Pass 0: {det}"
        );
        assert_eq!(runner.picked_support_id, Some(385));
    }

    #[test]
    fn result_screen_clears_backline_skill_cd_so_next_battle_order_change_never_skips_skills() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { skill_wait_ms: 0, ..Default::default() },
            SupportConfig::default(),
        );
        // Simulate Battle 1 OrderChange swapping Merlin (#150, cd=[5,6,6]) into B2.
        runner.field_servants = [284, 150, 385];
        runner.skill_cd = [[6, 0, 0], [5, 6, 6], [7, 5, 0]];
        runner.backline_servants = vec![0, 37, 0];
        runner.backline_skill_cd = vec![[0; 3], [0; 3], [0; 3]];
        runner.backline_np = vec![0, 0, 0];
        runner.apply_order_change_swap(1, 1);
        assert_eq!(runner.backline_servants[1], 150);
        assert_eq!(runner.backline_skill_cd[1], [5, 6, 6]);

        // Battle 1 ends on Screen::Result -> must clear backline caches so Battle 2 repeat
        // ("再次出击" -> Support -> BattleSkill) never inherits Merlin's [5,6,6] CD on OrderChange.
        runner.remember(Screen::Result);
        assert!(runner.backline_servants.is_empty());
        assert!(runner.backline_skill_cd.is_empty());
        assert!(runner.backline_np.is_empty());

        // Battle 2 OrderChange swaps fresh F2 (#150, cd=[5,6,6]) <-> B2 -> F2 skill_cd must reset to [0,0,0].
        runner.field_servants = [284, 150, 385];
        runner.skill_cd = [[6, 0, 0], [5, 6, 6], [7, 5, 0]];
        runner.apply_order_change_swap(1, 1);
        assert_eq!(runner.skill_cd[1], [0, 0, 0]);
    }

    #[test]
    fn unconfirmed_order_change_retries_drawer_and_skill_tap_then_stops() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig { skill_wait_ms: 0, ..Default::default() },
            SupportConfig::default(),
        );
        runner.skills_planned = true;
        runner.skill_resolution_pending = true;
        runner.skill_was_confirmed = false;
        runner.pending_order_change = Some((1, 1));
        runner.last_dispatched_skill = Some((SkillKind::OrderChange, 1, 2));
        runner.modal_confirm_attempts = 0;

        let q = key_pos("Q").unwrap();
        let r = key_pos("R").unwrap();
        let mut dev = FakeDevice::new(vec![Ok(blank.clone()); 4]);
        for expected_try in 1..=2 {
            let (act, tap, stop, _) = runner.step_battle_skill(&blank, &mut dev).unwrap();
            assert_eq!(act, "retry_order_change");
            assert_eq!(tap, Some(r));
            assert!(stop.is_none());
            assert_eq!(dev.taps.len(), expected_try * 2);
        }
        assert_eq!(dev.taps, vec![q, r, q, r]);

        // 3rd attempt exhausts retry budget and stops without extra taps.
        let (act_stop, tap_stop, stop, _) = runner.step_battle_skill(&blank, &mut dev).unwrap();
        assert_eq!(act_stop, "order_change_unverified");
        assert_eq!(tap_stop, None);
        assert_eq!(stop.as_deref(), Some("order_change_unverified"));
        assert_eq!(dev.taps.len(), 4);
    }


    #[test]
    fn archer_duel_preserves_same_name_support_class() {
        let mut runner = SceneRunner::new(Detect::from_bank(HashMap::new()), SceneConfig::default(), SupportConfig::default());
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/grand_duel/archer_v_hud.png");
        let frame = image::open(path).unwrap().to_rgb8();
        runner.battle_turn = 1;
        runner.picked_support_id = Some(450);
        runner.frontline_stats[2].is_support = true;
        runner.refresh_field_servants(&frame);
        assert_eq!(runner.field_servants, [450,142,450]);
    }

    #[test]
    fn support_gate_sim_passes() {
        use super::support_choice::sim_pick;
        // T2209 190 points, T2214 159 points. Prior 233 cannot veto a winning simulation.
        assert_eq!(sim_pick(1., 3., 3, true, false), (true, "sim_fast"));
        assert_eq!(sim_pick(1., 4., 3, true, false), (true, "sim_fast"));
        assert_eq!(sim_pick(1., 5., 3, true, false), (false, "sim_seek_fast"));
        assert_eq!(sim_pick(0.5, 5., 3, false, false), (true, "sim_won"));
        assert_eq!(sim_pick(0., 5., 3, false, false), (false, "sim_all_lost"));
        assert_eq!(
            sim_pick(0., 5., 3, false, true),
            (true, "sim_loss_fallback")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn support_unique_guest_real_frame() {
        check_guest_frame("16_support_guest_unknown.png", None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn support_unique_guest_named_frame() {
        check_guest_frame("17_support_guest_named.png", Some(34));
    }

    #[cfg(target_os = "macos")]
    fn check_guest_frame(file: &str, expected_id: Option<i32>) {
        use super::support_choice::unique_guest;
        use crate::support_ocr::NativeSupportOcr;
        use crate::vision_ocr::ocr_image;
        let frame = image::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../artifacts/raw")
                .join(file),
        )
        .unwrap()
        .to_rgb8();
        let boxes = ocr_image(&frame);
        let rows = NativeSupportOcr.read_rows_with_context(&frame, None, &boxes);
        let guest = unique_guest(&frame, &boxes, &rows).unwrap_or_else(|| {
            panic!(
                "{rows:?} {:?}",
                crate::pixel_digits::detect_support_card_frames(&frame)
            )
        });
        assert_eq!(guest.servant_id(), expected_id);
        if expected_id.is_some() {
            let mut alt = rows.clone();
            alt[0].servant_name = "威廉．莎士比亚".into();
            assert_eq!(unique_guest(&frame, &boxes, &alt).as_ref(), Some(&guest));
        }
        let mut scrollable = frame.clone();
        for y in 180..=240 {
            for x in 1246..=1263 {
                scrollable.put_pixel(x, y, Rgb([245, 245, 248]));
            }
        }
        assert!(unique_guest(&scrollable, &boxes, &rows).is_none());
        let mut loading = rows.clone();
        loading[0].servant_name.clear();
        assert!(unique_guest(&frame, &boxes, &loading).is_none());
        let mut mismatch = rows.clone();
        mismatch[0].servant_name = "Other".into();
        assert!(unique_guest(&frame, &boxes, &mismatch).is_none());
        let mut incomplete = boxes.clone();
        incomplete.retain(|b| !b.text.contains("客将"));
        assert!(unique_guest(&frame, &incomplete, &rows).is_none());
        let mut mixed = rows.clone();
        mixed.push(mock_row("Other", (480, 480)));
        assert!(unique_guest(&frame, &boxes, &mixed).is_none());
        let mut clipped = rows.clone();
        clipped[0].anchor_y = 160;
        assert!(unique_guest(&frame, &boxes, &clipped).is_none());
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: crate::fsm::QuestNavMode::ChaldeaGate,
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_support_ocr(Box::new(NativeSupportOcr));
        let mut dev = FakeDevice::new(vec![]);
        let scoped = crate::vision_ocr::ocr_rois_logical_batched(
            &frame,
            crate::ocr_screen::tier2_5_rois_for_state(FlowState::SelectingSupport).unwrap(),
        );
        if expected_id.is_some() {
            // A previous Unknown at exactly the same position must not count as frame one.
            let anon = image::open(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../artifacts/raw/16_support_guest_unknown.png"
            ))
            .unwrap()
            .to_rgb8();
            let (a, _, _, d) = runner
                .step_support_with_context(&anon, None, &ocr_image(&anon), &mut dev)
                .unwrap();
            assert_eq!(a, "wait", "{d}");
            assert_eq!(d, "guest_verify_1/2");
        }
        for action in ["wait", "pick_friend", "wait"] {
            let (a, _, _, d) = runner
                .step_support_with_context(&frame, None, &scoped, &mut dev)
                .unwrap();
            assert_eq!(a, action, "{d}");
        }
        assert_eq!(runner.picked_support_id, expected_id);
        assert_eq!(
            runner.picked_support_stats,
            expected_id.map(|_| (Some(60), None, Some([6, 6, 0])))
        );
        assert_eq!(dev.taps, vec![guest.click]);
        assert!(dev.swipes.is_empty());
    }

    #[test]
    fn support_gate_no_sim_ignores_old_score_but_respects_manual_selection() {
        let mut frame = RgbImage::new(1280, 720);
        for y in 132..152 {
            for x in 80..100 {
                frame.put_pixel(x, y, Rgb([70, 195, 250]));
            }
        }
        let mut row = mock_row("爱尔奎特·布伦史塔德", (480, 320));
        row.level = Some(100);
        row.np_level = Some(1);
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: crate::fsm::QuestNavMode::ChaldeaGate,
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        )
        .with_support_ocr(Box::new(MockSupportOcr {
            pages: vec![vec![row]],
            idx: 0,
        }));
        runner.current_quest = "多敌测试关".into();
        runner
            .quest_intel
            .record_wave("多敌测试关", 1, 3, [50_000, 50_000, 50_000]);
        runner.support_best_seen_score = 233;
        runner.support_refreshes = 1;
        let mut dev = FakeDevice::new(vec![]);
        let (a, _, _, d) = runner.step_support(&frame, &mut dev).unwrap();
        assert_eq!(a, "pick_friend", "{d}");
        assert!(d.contains("phase=no_sim_score"), "{d}");
        // With a known frontline and low-HP wave, the same NP1 row can clear immediately.
        runner.current_quest = "模拟快通关".into();
        runner
            .quest_intel
            .record_wave("模拟快通关", 1, 3, [100, 100, 100]);
        runner.field_servants[0] = 2;
        runner.field_servants[1] = 3;
        for (refreshes, phase) in [(0, "sim_fast"), (1, "sim_won")] {
            runner.support_refreshes = refreshes;
            let (a, _, _, d) = runner.step_support(&frame, &mut dev).unwrap();
            assert_eq!(a, "pick_friend", "{d}");
            assert!(d.contains(phase), "{d}");
        }
        runner.support_cfg.smart_selection = false;
        runner.support_cfg.class_filter = "recommend".into();
        runner.support_cfg.servant_names = vec!["摩根".into()];
        let (a, _, _, d) = runner.step_support(&frame, &mut dev).unwrap();
        assert_eq!(a, "scroll_support", "{d}");
        assert_eq!(dev.taps.len(), 3);
    }

    #[test]
    fn non_main_modes_never_fall_through_to_main_story_on_home_or_map() {
        let blank = RgbImage::new(1280, 720);
        let home_boxes = vec![
            OcrBox { text: "终端".into(), score: 0.99, x0: 1170.0, y0: 5.0, x1: 1270.0, y1: 55.0 },
            OcrBox { text: "终章".into(), score: 0.99, x0: 780.0, y0: 190.0, x1: 1010.0, y1: 250.0 },
            OcrBox { text: "下一个".into(), score: 0.99, x0: 1020.0, y0: 120.0, x1: 1140.0, y1: 165.0 },
            OcrBox { text: "迦勒底之门".into(), score: 0.99, x0: 765.0, y0: 370.0, x1: 980.0, y1: 420.0 },
            OcrBox { text: "冠位戴冠战".into(), score: 0.99, x0: 785.0, y0: 520.0, x1: 1055.0, y1: 590.0 },
        ];
        // GrandDuel on Home must tap 冠位戴冠战 (y>=480), NEVER 终章 下一个.
        let mut gd_runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: crate::fsm::QuestNavMode::GrandDuel,
                farm_quest_keyword: "Caster".into(),
                ..Default::default()
            },
            SupportConfig::default(),
        );
        gd_runner.streak = 2;
        let mut dev = FakeDevice::new(vec![]);
        let (act, pos, stop, detail) = gd_runner
            .apply(Screen::Home, &blank, &home_boxes, None, None, &mut dev)
            .unwrap();
        assert_eq!(act, "open_grand_duel", "{detail}");
        assert!(stop.is_none());
        assert!(pos.unwrap().1 >= 480, "must tap 冠位戴冠战, got {pos:?}");

        // FreeFarm on Home must stop safely without tapping MainStory NEXT.
        let mut ff_runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                nav_mode: crate::fsm::QuestNavMode::FreeFarm,
                farm_quest_keyword: "打开宝物库之门 初级".into(),
                ..Default::default()
            },
            SupportConfig::default(),
        );
        ff_runner.streak = 2;
        let mut dev2 = FakeDevice::new(vec![]);
        let (act2, pos2, stop2, _) = ff_runner
            .apply(Screen::Home, &blank, &home_boxes, None, None, &mut dev2)
            .unwrap();
        assert_eq!(act2, "home_farm_requires_route");
        assert_eq!(stop2.as_deref(), Some("home_farm_requires_route"));
        assert!(pos2.is_none());
        assert!(dev2.taps.is_empty());

        // GrandDuel on StoryMap (Ordeal Call) must exit via top-left 管理室.
        gd_runner.streak = 2;
        let oc_boxes = vec![
            OcrBox { text: "合管理室".into(), score: 0.99, x0: 22.0, y0: 24.0, x1: 151.0, y1: 61.0 },
            OcrBox { text: "Ordeal Call".into(), score: 0.99, x0: 1043.0, y0: 11.0, x1: 1273.0, y1: 58.0 },
            OcrBox { text: "行动力139/139".into(), score: 0.99, x0: 177.0, y0: 664.0, x1: 316.0, y1: 687.0 },
        ];
        let mut dev3 = FakeDevice::new(vec![]);
        let (act3, pos3, stop3, _) = gd_runner
            .apply(Screen::StoryMap, &blank, &oc_boxes, Some((86, 42)), Some("ocr_chaldea_map_exit"), &mut dev3)
            .unwrap();
        assert_eq!(act3, "map_exit_to_home");
        assert!(stop3.is_none());
        assert_eq!(pos3, Some((86, 42)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "live emulator Home -> GrandDuel hub -> quest list smoke test (zero AP)"]
    fn live_grand_duel_home_to_hub_and_list() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let detect = Detect::from_dir(&root.join("assets/cn"));
        let mut dev = fgo_device::AdbDevice::new("127.0.0.1:5555", Some(&root));
        dev.connect().expect("adb connect");
        let mut runner = SceneRunner::new(
            detect,
            SceneConfig {
                nav_mode: crate::fsm::QuestNavMode::GrandDuel,
                farm_quest_keyword: "Caster".into(),
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let mut saw_home_tap = false;
        let mut saw_hub_enter = false;
        let mut saw_list = false;
        for step in 0..16 {
            let hd = dev.screenshot().expect("screenshot");
            let frame = image::imageops::resize(&hd, 1280, 720, image::imageops::FilterType::Triangle);
            let boxes = crate::vision_ocr::ocr_image_logical(&frame);
            if let Some(hit) = classify_ocr_boxes_for_mode(&boxes, fgo_detect::SCREEN_PRIORITY, crate::fsm::QuestNavMode::GrandDuel) {
                println!("[LIVE #{step}] pre-check screen={:?} reason={} tap={:?}", hit.screen, hit.reason, hit.tap);
                if hit.reason == "ocr_grand_duel_list" {
                    let _ = hd.save(root.join("logs/live_grand_duel_list.png"));
                    saw_list = true;
                    break;
                }
            }
            let (tick, _) = runner.tick(&mut dev);
            println!(
                "[LIVE #{step}] screen={:?} act={} tap={:?} detail={} stop={:?}",
                tick.screen, tick.act, tick.tap, tick.detail, tick.stop
            );
            if tick.act == "open_grand_duel" {
                saw_home_tap = true;
            }
            if tick.act == "grand_duel_enter" {
                saw_hub_enter = true;
            }
            if let Some(s) = tick.stop {
                panic!("unexpected stop during live smoke: {s} ({})", tick.detail);
            }
            std::thread::sleep(std::time::Duration::from_millis(900));
        }
        assert!(saw_home_tap, "expected Home -> open_grand_duel tap");
        assert!(saw_hub_enter, "expected hub -> grand_duel_enter tap");
        assert!(saw_list, "expected to arrive at ocr_grand_duel_list (zero AP spent)");
    }

    #[test]
    fn next_poll_interval_scales_by_phase_and_preserves_unknown_budget() {
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                interval_ms: 450,
                unknown_limit: 4,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        let mk = |state_label: &str, screen: Screen, act: &str, detail: &str| TickResult {
            n: 1,
            state: state_label.to_string(),
            screen,
            streak: 1,
            act: act.into(),
            tap: None,
            score: None,
            elapsed_ms: 10.0,
            timings: TickTimings::default(),
            stop: None,
            battle_turn: 1,
            quests_completed: 0,
            battle_hud: None,
            plan_summary: None,
            story_progress: String::new(),
            detail: detail.into(),
            auto_filled_support: None,
        };

        // Battle animation idle wait stays at configured 450ms (low CPU).
        runner.state = FlowState::InBattle(BattlePhase::Animating);
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::Unknown, "wait", "")), 450);

        // Fast interactive / transition / settle phases drop to 120ms.
        runner.state = FlowState::InBattle(BattlePhase::AwaitingCommand);
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::BattleCommand, "wait", "card_flyout_wait")), 120);
        runner.state = FlowState::InBattle(BattlePhase::SkillDispatching);
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::BattleSkill, "skill_confirm", "")), 120);
        runner.state = FlowState::PostBattle(PostBattlePhase::ResultTap);
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::Result, "tap_through", "ocr_result_mission")), 120);
        runner.state = FlowState::Init;
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::Loading, "loading_wait", "")), 120);
        runner.state = FlowState::InBattle(BattlePhase::SkillPlanning);
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::BattleSkill, "wait", "battle_fadein_wait score=0.04")), 120);

        // Regular navigation stays at <= 200ms.
        runner.state = FlowState::Navigating;
        assert_eq!(runner.next_poll_interval_ms(&mk(runner.state.label(), Screen::StoryMap, "wait", "")), 200);

        // Fast polling scales unknown budget so wall-clock tolerance stays equivalent.
        runner.state = FlowState::InBattle(BattlePhase::SkillDispatching);
        runner.last_poll_interval_ms = 120;
        runner.unknown_streak = 0;
        runner.unknown_budget_ms = 0;
        for i in 0..14 {
            assert!(
                runner.advance_unknown_counters(&[]).is_none(),
                "must not trip unknown_limit early at fast tick {i}"
            );
        }
        assert_eq!(runner.advance_unknown_counters(&[]).as_deref(), Some("unknown_limit"));
    }

    #[test]
    fn scripted_empty_skill_turn_skips_peek_cards() {
        let (atk_t, atk_f) = painted_probe_frame("attack", [210, 80, 40]);
        let mut bank = HashMap::new();
        bank.insert("attack".into(), atk_t);

        let mut runner = SceneRunner::new(
            Detect::from_bank(bank),
            SceneConfig {
                nav_mode: QuestNavMode::FreeFarm,
                peek_cards_before_skills: true,
                battle_script: "6".into(),
                card_wait_ms: 0,
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.field_servants = [284, 150, 385];
        runner.battle_turn = 1;
        runner.turn_opened = true;
        runner.skills_planned = false;
        let vision = FrameBattleVision::new(
            &runner.detect,
            &atk_f,
            &runner.ocr_rois,
            runner.field_servants,
            runner.frontline_runtime_stats(),
            runner.skill_cd,
            None,
            Vec::new(),
        );
        runner.policy.begin_turn(&vision, 1);
        assert!(!runner.policy.needs_hand_peek_before_skills(1));

        let mut dev = FakeDevice::new(vec![]);
        let (act, _tap, stop, _) = runner
            .apply(Screen::BattleSkill, &atk_f, &[], None, None, &mut dev)
            .unwrap();
        assert!(stop.is_none());
        assert_eq!(act, "attack", "empty-skill scripted turn must skip peek_cards and tap attack");
        assert!(!runner.peeking_cards);
    }

    #[test]
    fn result_mission_burst_taps_safely_and_keeps_drop_cooldown() {
        let blank = RgbImage::from_pixel(1280, 720, Rgb([0, 0, 0]));
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                card_wait_ms: 1,
                dry_run: false,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.streak = 2;
        let mut dev = FakeDevice::new(vec![]);
        let (act, tap, stop, detail) = runner
            .apply(
                Screen::Result,
                &blank,
                &[],
                Some((640, 400)),
                Some("ocr_result_mission"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act, "tap_through");
        assert!(stop.is_none());
        assert_eq!(tap, Some((640, 400)));
        assert!(detail.contains("burst=2"), "{detail}");
        assert_eq!(dev.taps, vec![(640, 400), (640, 400)]);

        // Bottom-right `ocr_result_drop` must NEVER burst and still arms `result_next_cool` (SAK-32).
        dev.taps.clear();
        let (act_d, tap_d, _, _) = runner
            .apply(
                Screen::Result,
                &blank,
                &[],
                Some((1111, 640)),
                Some("ocr_result_drop"),
                &mut dev,
            )
            .unwrap();
        assert_eq!(act_d, "tap_through");
        assert_eq!(tap_d, Some((1111, 640)));
        assert_eq!(dev.taps, vec![(1111, 640)]);
        assert_eq!(runner.result_next_cool, 2);
    }

    #[test]
    fn single_enemy_skips_redundant_target_tap() {
        use crate::quest_intel::{QuestRecord, WaveIntel};
        let frame = painted_command_frame();
        let mut runner = SceneRunner::new(
            Detect::from_bank(HashMap::new()),
            SceneConfig {
                card_wait_ms: 0,
                skill_wait_ms: 0,
                ..Default::default()
            },
            SupportConfig::default(),
        );
        runner.current_quest = "test_single_boss".into();
        let mut rec = QuestRecord {
            name: "test_single_boss".into(),
            total_waves: 1,
            ..Default::default()
        };
        rec.waves.insert(
            1,
            WaveIntel {
                enemy_count: 1,
                max_hp: 2_000_000,
                enemy_hp: [0, 2_000_000, 0],
                enemies: Vec::new(),
            },
        );
        runner.quest_intel.quests.insert("test_single_boss".into(), rec);
        assert!(runner.current_wave_is_single_enemy(1, 1, [0, 2_000_000, 0]));
        // Reject when quest intel reports 2 enemies.
        if let Some(r) = runner.quest_intel.quests.get_mut("test_single_boss") {
            r.waves.get_mut(&1).unwrap().enemy_count = 2;
        }
        assert!(!runner.current_wave_is_single_enemy(1, 1, [0, 2_000_000, 0]));

        // Verify single-enemy `step_battle_command` skips tapping ENEMY_KEYS (y < 250) and taps only 3 cards.
        runner.quest_intel.quests.get_mut("test_single_boss").unwrap().waves.get_mut(&1).unwrap().enemy_count = 1;
        runner.field_servants = [284, 150, 385];
        runner.battle_turn = 1;
        runner.last_turn_stage = 1;
        runner.last_turn_enemy_hp = [0, 2_000_000, 0];
        runner.pre_attack_hougu_ready = Some([false, false, false]);
        runner.active_battle_hud_ocr = Some(BattleNumericHudOcr {
            stage_pair: Some((1, 1)),
            enemy_hp: [None, Some(2_000_000), None],
            servant_np: [Some(0), Some(0), Some(0)],
            has_bottom_hud: true,
            ..Default::default()
        });
        struct TargetOnePolicy;
        impl BattlePolicy for TargetOnePolicy {
            fn reset(&mut self) {}
            fn begin_turn(&mut self, _: &dyn BattleVision, _: u32) {}
            fn skill_actions(&mut self, _: &dyn BattleVision) -> Vec<fgo_battle::SkillAction> { Vec::new() }
            fn select_cards(&mut self, _: &dyn BattleVision) -> String { "123".into() }
            fn target(&self) -> i32 { 1 }
        }
        runner.policy = Box::new(TargetOnePolicy);
        let mut dev = FakeDevice::new(vec![]);
        let (act, _, stop, _) = runner.step_battle_command(&frame, &mut dev).unwrap();
        assert_eq!(act, "select_card");
        assert!(stop.is_none());
        assert_eq!(dev.taps.len(), 3, "single-enemy wave must skip enemy target tap, got {:?}", dev.taps);

        // Multi-enemy wave with target=1 must still tap target first (4 taps total).
        runner.quest_intel.quests.get_mut("test_single_boss").unwrap().waves.get_mut(&1).unwrap().enemy_count = 2;
        runner.last_turn_enemy_hp = [50_000, 80_000, 0];
        runner.active_battle_hud_ocr = Some(BattleNumericHudOcr {
            stage_pair: Some((1, 1)),
            enemy_hp: [Some(50_000), Some(80_000), None],
            servant_np: [Some(0), Some(0), Some(0)],
            has_bottom_hud: true,
            ..Default::default()
        });
        dev.taps.clear();
        let (act2, _, stop2, _) = runner.step_battle_command(&frame, &mut dev).unwrap();
        assert_eq!(act2, "select_card");
        assert!(stop2.is_none());
        assert_eq!(dev.taps.len(), 4, "multi-enemy wave must tap target + 3 cards, got {:?}", dev.taps);
    }

    mod ap_replay;
    mod farm_selection;
