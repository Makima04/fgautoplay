    use super::*;
    use fgo_device::{DeviceError, DeviceIo};

    struct DummyDevice {
        taps: Vec<(i32, i32)>,
        swipes: usize,
        last_swipe: Option<(i32, i32, i32, i32)>,
    }

    impl DummyDevice {
        fn new() -> Self {
            Self {
                taps: Vec::new(),
                swipes: 0,
                last_swipe: None,
            }
        }
    }

    impl DeviceIo for DummyDevice {
        fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
            Ok(RgbImage::new(1280, 720))
        }
        fn tap(&mut self, x: i32, y: i32) -> Result<(), DeviceError> {
            self.taps.push((x, y));
            Ok(())
        }
        fn swipe(&mut self, x: i32, y: i32, tx: i32, ty: i32, _: u32) -> Result<(), DeviceError> {
            self.last_swipe = Some((x, y, tx, ty));
            self.swipes += 1;
            Ok(())
        }
        fn reconnect(&mut self) -> Result<(), DeviceError> {
            Ok(())
        }
    }

    fn ob(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        }
    }

    fn ce_screen(lv_str: &str, ready_to_exec: bool) -> Vec<OcrBox> {
        let mut v = vec![
            ob("概念礼装强化", 180.0, 20.0, 380.0, 60.0),
            ob(lv_str, 440.0, 460.0, 560.0, 495.0),
            ob("重新选择", 210.0, 30.0, 300.0, 60.0),
            ob("推荐选择", 1040.0, 155.0, 1140.0, 185.0),
            ob("强化", 1080.0, 645.0, 1200.0, 685.0),
        ];
        if ready_to_exec {
            v.push(ob("请点击「强化」按钮", 460.0, 100.0, 780.0, 130.0));
        }
        v
    }

    fn run_one_enhance_round(
        op: &mut CeBombOp,
        frame: &RgbImage,
        dev: &mut DummyDevice,
        lv_before: &str,
    ) {
        let s_before = ce_screen(lv_before, false);
        let _ = op.step(frame, &s_before, false, dev); // taps 推荐选择
        let _ = op.step(frame, &s_before, false, dev); // cooldown
        if op.phase == CeBombPhase::FeedBigBomb {
            // Simulate the separately tested picker returning a submitted batch.
            let star = op.material_rarity().unwrap();
            let picker = op.merge_picker.as_mut().unwrap();
            picker.filter = merge::MaterialFilter::Applied(star);
            picker.selected = op.mini_bombs_batch.min(20);
            picker.submitted = true;
        } else {
            let rec_modal = vec![
                ob("推荐素材选择", 540.0, 40.0, 740.0, 80.0),
                ob("执行", 990.0, 610.0, 1110.0, 650.0),
            ];
            let mut opts = RgbImage::from_pixel(1280, 720, image::Rgb([35, 75, 145]));
            for (cx, cy) in [(534, 362), (357, 440), (359, 362), (710, 362)] {
                if (cx == 710 && !op.cfg.use_star3_fodder) || (cx == 534 && op.saving()) {
                    continue;
                }
                if cx == 359 && op.phase == CeBombPhase::MakeMiniBombs {
                    continue;
                }
                for x in cx - 50..cx + 50 {
                    for y in cy - 15..cy + 15 {
                        opts.put_pixel(x, y, image::Rgb([225, 225, 225]));
                    }
                }
            }
            let res = op.step(&opts, &rec_modal, false, dev);
            assert!(
                matches!(res,OperationRoundResult::Retry{ref detail,..} if detail=="confirm_ce_recommend_select"),
                "{res:?}"
            );
            let _ = op.step(frame, &rec_modal, false, dev); // cooldown
        }
        execute_preview(op, frame, dev, lv_before);
    }

    fn execute_preview(
        op: &mut CeBombOp,
        frame: &RgbImage,
        dev: &mut DummyDevice,
        lv_before: &str,
    ) {
        let mut s_ready = ce_screen(lv_before, true);
        if op.saving() && op.phase == CeBombPhase::MakeMiniBombs {
            s_ready.push(ob(
                if op.stock.second { "15/15" } else { "10/10" },
                880.,
                450.,
                950.,
                475.,
            ));
        }
        let _ = op.step(frame, &s_ready, false, dev); // taps 强化
        let _ = op.step(frame, &s_ready, false, dev); // cooldown
        let confirm = vec![
            ob("是否进行强化合成？", 480.0, 240.0, 780.0, 280.0),
            ob("决定", 790.0, 570.0, 880.0, 610.0),
        ];
        let _ = op.step(frame, &confirm, false, dev); // taps 决定
        let _ = op.step(frame, &confirm, false, dev); // cooldown
        let _ = op.step(frame, &[], false, dev); // cutscene (screen=None)
    }

    #[test]
    fn submitted_mini_survives_wrong_picker_without_navigation_or_double_credit() {
        let mut op = CeBombOp::new(CeBombConfig {
            use_star3_fodder: true,
            ..Default::default()
        });
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        op.mini_bombs_batch = 15;
        op.mini_bombs_total = 35;
        op.rounds_done = 36;
        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv.1/10");
        let banner = [ob("大成功", 480., 240., 780., 280.)];
        op.step(&frame, &banner, false, &mut dev);
        let taps = dev.taps.len();
        let picker = vec![
            ob("从者强化", 180., 20., 380., 60.),
            ob("持有从者", 220., 160., 320., 190.),
        ];
        assert_eq!(
            classify_nav_screen(&picker),
            Some(NavScreen::ServantEnhancePicker)
        );
        for boxes in [
            picker,
            ce_screen("Lv.1/10", false),
            ce_screen("Lv.10/15", false),
            ce_screen("Lv.10/10", true),
        ] {
            let result = op.step(&frame, &boxes, false, &mut dev);
            assert!(
                matches!(result, OperationRoundResult::Wait { .. }),
                "{result:?}"
            );
            assert_eq!(dev.taps.len(), taps);
            assert_eq!(dev.swipes, 0);
            assert!(op.goto_op.is_none());
            assert_eq!(
                (op.rounds_done(), op.mini_bombs_batch, op.mini_bombs_total()),
                (37, 15, 35)
            );
        }
        let after = ce_screen("Lv.10/10", false);
        for _ in 0..3 {
            op.step(&frame, &after, false, &mut dev);
        }
        assert_eq!(dev.taps.len(), taps + 1);
        assert_eq!(
            (op.rounds_done(), op.mini_bombs_batch, op.mini_bombs_total()),
            (37, 16, 36)
        );
    }

    #[test]
    fn lost_base_never_opens_picker_or_spends_pending_stock() {
        let mut op = CeBombOp::new(CeBombConfig::default());
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        op.phase = CeBombPhase::FeedBigBomb;
        op.mini_bombs_batch = 20;
        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv.15/50");
        let taps = dev.taps.len();
        let mut empty = ce_screen("Lv.28/50", false);
        empty.push(ob("请先选择", 450., 100., 680., 130.));
        for _ in 0..30 {
            op.step(&frame, &empty, false, &mut dev);
        }
        assert!(matches!(
            op.stop_reason(),
            Some(CeBombStopReason::UnsafeMaterials { .. })
        ));
        assert_eq!((op.minis_used(), op.mini_bombs_batch), (0, 20));
        assert_eq!(op.rounds_done(), 1);
        assert_eq!(dev.taps.len(), taps);
        assert_eq!(dev.swipes, 0);
    }

    #[test]
    fn unchanged_direct_level_requires_result_evidence() {
        let mut op = CeBombOp::new(CeBombConfig {
            base_mode: CeBombBaseMode::CurrentSelected,
            ..Default::default()
        });
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv.49/50");
        let unchanged = ce_screen("Lv.49/50", false);
        let taps = dev.taps.len();
        op.step(&frame, &unchanged, false, &mut dev);
        assert_eq!(dev.taps.len(), taps);
        op.step(
            &frame,
            &[ob("大成功", 480., 240., 780., 280.)],
            false,
            &mut dev,
        );
        op.step(&frame, &unchanged, false, &mut dev);
        assert_eq!(op.round, Round::Idle);
        assert_eq!(op.rounds_done(), 1);
        assert_eq!(dev.taps.len(), taps + 2);
    }

    #[test]
    fn resume_existing_stock_until_verified_short_batch() {
        let mut dev = DummyDevice::new();
        let mut op = CeBombOp::new(CeBombConfig::default());
        let frame = RgbImage::from_fn(1280, 720, |x, _| {
            image::Rgb(if x < 500 { [92; 3] } else { [30; 3] })
        });
        op.step(&frame, &ce_screen("Lv.28/50", false), false, &mut dev);
        assert_eq!(dev.taps, [(430, 235)]);
        for (before, after, n) in [(28, 35, 20), (35, 40, 20), (40, 44, 20), (44, 45, 5)] {
            let before = format!("Lv.{before}/50");
            op.step(&frame, &ce_screen(&before, false), false, &mut dev); // cooldown
            assert_eq!(op.mini_bombs_batch, 0);
            let picker = op.merge_picker.as_mut().unwrap();
            picker.filter = merge::MaterialFilter::Applied(1);
            picker.selected = n;
            let mut labels = vec![
                ob(&format!("已选中: {n}/20"), 450., 110., 620., 145.),
                ob("决定", 1080., 640., 1200., 680.),
            ];
            for col in 0..5 {
                let x = 145. + col as f64 * 187.;
                labels.push(ob("等级1/10", x, 207., x + 85., 229.));
            }
            if n < 20 {
                let first = op.select_minis(&frame, &labels, false, &mut dev);
                assert!(
                    matches!(first, OperationRoundResult::Wait { .. }),
                    "{first:?}"
                );
                assert!(!op.stock.minis_exhausted);
            }
            let r = op.select_minis(&frame, &labels, false, &mut dev);
            assert!(
                matches!(r,OperationRoundResult::Retry{ref detail,..} if detail=="preview_ce_mini_merge"),
                "{r:?}"
            );
            op.step(&frame, &labels, false, &mut dev); // cooldown
            execute_preview(&mut op, &frame, &mut dev, &before);
            let banner = [ob("大成功", 480., 240., 780., 280.)];
            let taps = dev.taps.len();
            for _ in 0..4 {
                op.step(&frame, &banner, false, &mut dev);
            }
            assert_eq!(dev.taps.len(), taps + 1);
            let r = op.step(
                &frame,
                &ce_screen(&format!("Lv.{after}/50"), false),
                false,
                &mut dev,
            );
            let expected = if n == 20 {
                "open_ce_mini_materials"
            } else {
                "open_ce_base_picker"
            };
            assert!(
                matches!(r,OperationRoundResult::Retry{ref detail,..} if detail==expected),
                "{r:?}"
            );
        }
        assert_eq!(op.minis_used(), 65);
        assert_eq!(op.stock.big_level, Some(45));
        assert_eq!(op.phase, CeBombPhase::MakeMiniBombs);
        assert_eq!(dev.swipes, 0);
        assert_eq!(dev.taps.iter().filter(|&&tap| tap == (255, 45)).count(), 1);
    }

    #[test]
    fn stock_merge_rechecks_before_switching_to_two_star_and_finishes_same_target() {
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.phase = CeBombPhase::FeedBigBomb;
        op.mini_bombs_batch = 20;
        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv.15/50");
        op.step(&frame, &ce_screen("Lv.29/50", false), false, &mut dev);
        assert_eq!(op.minis_used(), 20);
        assert_eq!(op.stock.big_level, Some(29));
        assert_eq!(op.phase, CeBombPhase::FeedBigBomb);
        op.step(&frame, &[], false, &mut dev); // cooldown
        op.merge_picker.as_mut().unwrap().filter = merge::MaterialFilter::CancellingEmpty;
        let empty = [
            ob("已选中: 0/20", 450., 110., 620., 145.),
            ob("关闭", 40., 20., 120., 60.),
        ];
        op.select_minis(&frame, &empty, false, &mut dev);
        assert!(op.stock.minis_exhausted);
        for _ in 0..2 {
            op.step(&frame, &ce_screen("Lv.29/50", false), false, &mut dev);
        }
        assert_eq!(op.phase, CeBombPhase::MakeMiniBombs);
        assert!(op.stop_reason.is_none());
        op.exhausted_base_page(&[], false, &mut dev);
        assert_eq!(op.picker_mode(), CeBombBaseMode::TwoStageStar2);
        assert!(op.accepts_base((1, 15)));
        assert!(!op.accepts_base((1, 10)));
        assert!(merge::is_mini(op.mini_mode(), (15, 15)));
        assert!(!merge::is_mini(op.mini_mode(), (10, 10)));
        op.stock.stored_on_page = true;
        op.exhausted_base_page(&[], false, &mut dev);
        assert_eq!(op.phase, CeBombPhase::FeedBigBomb);
        assert!(op.accepts_base((29, 50)));
        assert!(!op.accepts_base((15, 50)));
        assert!(!op.accepts_base((29, 55)));
        op.step(&frame, &ce_screen("Lv.29/50", false), false, &mut dev);
        op.mini_bombs_batch = 8;
        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv.29/50");
        let result = op.step(&frame, &ce_screen("Lv.50/50", false), false, &mut dev);
        assert!(
            matches!(result, OperationRoundResult::Success { .. }),
            "{result:?}"
        );
        assert_eq!(op.minis_used(), 28);
        assert_eq!(op.bombs_completed(), 1);
    }

    #[test]
    fn lower_tiers_preserve_a_base_and_respect_disabled_rarities() {
        let mut op = CeBombOp::new(CeBombConfig {
            use_star3_fodder: true,
            ..Default::default()
        });
        assert_eq!(op.stock.fodder, Some(3));
        op.lower_tier();
        assert_eq!(op.stock.fodder, Some(2));
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        let mut labels = vec![
            ob("已选中: 0/20", 450., 110., 620., 145.),
            ob("等级1/15", 145., 207., 230., 229.),
            ob("等级1/50", 332., 207., 417., 229.),
            ob("等级1/10", 520., 207., 605., 229.),
        ];
        op.merge_picker = Some(merge::MergePicker::default());
        op.merge_picker.as_mut().unwrap().filter = merge::MaterialFilter::Applied(2);
        op.select_minis(&frame, &labels, false, &mut dev);
        assert!(dev.taps.is_empty());
        labels.push(ob("等级1/15", 702., 207., 790., 229.));
        op.merge_picker = Some(merge::MergePicker::default());
        op.merge_picker.as_mut().unwrap().filter = merge::MaterialFilter::Applied(2);
        op.select_minis(&frame, &labels, false, &mut dev);
        assert_eq!(dev.taps, vec![(157, 288)]);
        op.lower_tier();
        assert_eq!(op.stock.fodder, Some(1));
        op.lower_tier();
        assert_eq!(op.stock.fodder, None);
        let mut op = CeBombOp::new(CeBombConfig {
            use_star2_fodder: false,
            use_star3_fodder: true,
            ..Default::default()
        });
        op.lower_tier();
        assert_eq!(op.stock.fodder, Some(1));
    }

    #[test]
    fn recommendation_empty_switches_once_to_guarded_two_star_picker() {
        let mut op = CeBombOp::new(CeBombConfig {
            use_star3_fodder: true,
            ..Default::default()
        });
        let mut dev = DummyDevice::new();
        let f = RgbImage::new(1280, 720);
        op.just_executed_recommend = true;
        let empty = [
            ob("没有符合条件的强化素材", 480., 320., 780., 360.),
            ob("关闭", 590., 570., 690., 610.),
        ];
        for _ in 0..3 {
            op.step(&f, &empty, false, &mut dev);
        }
        assert_eq!(op.stock.fodder, Some(2));
        let res = op.step(&f, &ce_screen("Lv.1/10", false), false, &mut dev);
        assert!(
            matches!(res,OperationRoundResult::Retry{ref detail,..} if detail=="open_ce_reserved_fodder"),
            "{res:?}"
        );
        assert_eq!(
            op.merge_picker.unwrap().filter,
            merge::MaterialFilter::Pending
        );
        assert_eq!(dev.taps.len(), 2);
    }

    #[test]
    fn second_star_underfilled_is_retained_and_not_counted() {
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stock.second = true;
        op.round = Round::request(op.phase, (1, 15), None);
        op.record_synthesis();
        op.anim_state = CeAnimState::Idle;
        op.step(
            &RgbImage::new(1280, 720),
            &ce_screen("Lv.11/15", false),
            false,
            &mut DummyDevice::new(),
        );
        assert_eq!((op.incomplete_minis(), op.mini_bombs_total()), (1, 0));
        assert_eq!(op.phase, CeBombPhase::MakeMiniBombs);
        let outcome = op.exhausted_base_page(&[], true, &mut DummyDevice::new());
        assert!(matches!(outcome, OperationRoundResult::Fail { .. }));
        assert_ne!(op.stage(), CeBombStage::Done);
    }

    #[test]
    fn stale_picker_cannot_replace_a_selected_big_bomb() {
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.phase = CeBombPhase::FeedBigBomb;
        op.stage = CeBombStage::SelectBase;
        op.base_filter = BaseFilter::Applied;
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        let boxes = [
            ob("关闭", 40., 20., 120., 60.),
            ob("概念礼装强化&进化", 780., 20., 1220., 65.),
            ob("持有概念礼装: 922/1000", 80., 110., 340., 145.),
            ob("等级23/50", 145., 207., 230., 229.),
            ob("等级15/50", 332., 207., 417., 229.),
        ];
        for _ in 0..8 {
            op.step(&frame, &boxes, false, &mut dev);
        }
        assert_eq!(dev.taps, vec![(157, 288)]);
        op.step(&frame, &ce_screen("Lv.15/50", false), false, &mut dev);
        assert_eq!(op.stage, CeBombStage::SelectBase);
        op.step(&frame, &ce_screen("Lv.23/50", false), false, &mut dev);
        assert_eq!(op.stage, CeBombStage::FeedFodder);
    }

    #[test]
    fn config_sanitize_preserves_safety_invariants() {
        let mut cfg = CeBombConfig {
            base_mode: CeBombBaseMode::TwoStageStar1,
            use_star1_fodder: false,
            use_star2_fodder: false,
            use_star3_fodder: false,
            use_exp_fodder: false,
            max_bombs: 5,
            mini_bombs_per_merge: 1,
            max_enhance_rounds: 0,
        };
        cfg.sanitize();
        assert!(!cfg.use_star1_fodder && !cfg.use_star2_fodder);
        assert_eq!(cfg.mini_bombs_per_merge, 5);
        assert!(cfg.max_enhance_rounds >= 5 * 160);
    }

    #[test]
    fn two_stage_crafts_mini_bombs_then_merges_to_lv50_big_bomb() {
        let cfg = CeBombConfig {
            base_mode: CeBombBaseMode::TwoStageStar1,
            max_bombs: 1,
            mini_bombs_per_merge: 5,
            use_star3_fodder: true,
            ..Default::default()
        };
        let mut op = CeBombOp::new(cfg);
        let frame = RgbImage::new(1280, 720);
        let mut dev = DummyDevice::new();

        assert_eq!(op.phase(), CeBombPhase::MakeMiniBombs);

        // Craft 5 mini-bombs (1 round each on Lv.1/10 un-MLB bases).
        for idx in 1..=5u32 {
            run_one_enhance_round(&mut op, &frame, &mut dev, "Lv. 1/10");
            // Return to CeEnhance at Lv.10/10 -> records mini-bomb and opens base picker!
            let after_mini = ce_screen("Lv. 10/10", false);
            let res = op.step(&frame, &after_mini, false, &mut dev);
            assert!(matches!(res, OperationRoundResult::Retry { .. }));
            assert_eq!(op.mini_bombs_total(), idx);
            let _ = op.step(&frame, &after_mini, false, &mut dev); // cooldown
            if idx < 5 {
                assert_eq!(op.phase(), CeBombPhase::MakeMiniBombs);
                // Simulate returning from picker to next Lv.1/10 base.
                let next_base = ce_screen("Lv. 1/10", false);
                let _ = op.step(&frame, &next_base, false, &mut dev); // SelectBase -> FeedFodder
            } else {
                // After 5th mini-bomb, automatically switches to FeedBigBomb!
                assert_eq!(op.phase(), CeBombPhase::FeedBigBomb);
            }
        }

        // In FeedBigBomb: if picker lands on an un-MLB Lv.1/15, reject it and re-open picker.
        let wrong_base = ce_screen("Lv. 1/15", false);
        let _ = op.step(&frame, &wrong_base, false, &mut dev); // SelectBase -> FeedFodder
        let reject = op.step(&frame, &wrong_base, false, &mut dev);
        assert!(matches!(reject, OperationRoundResult::Retry { .. }));
        assert_eq!(op.stage(), CeBombStage::SelectBase);
        let _ = op.step(&frame, &wrong_base, false, &mut dev); // cooldown

        // Now picker lands on MLB 1★ Lv.1/50 -> feed 1 merge round -> hits Lv.50/50 -> TargetBombsCompleted!
        let mlb_base = ce_screen("Lv. 1/50", false);
        let _ = op.step(&frame, &mlb_base, false, &mut dev); // SelectBase -> FeedFodder
        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv. 1/50");
        let maxed = ce_screen("Lv. 50/50", false);
        let done = op.step(&frame, &maxed, false, &mut dev);
        assert!(matches!(done, OperationRoundResult::Success { .. }));
        assert!(matches!(
            op.stop_reason(),
            Some(CeBombStopReason::TargetBombsCompleted {
                bombs_completed: 1,
                mini_bombs_total: 5,
                rounds_done: 6,
            })
        ));
    }

    #[test]
    fn ce_bomb_feeds_current_base_and_stops_on_maxed() {
        let cfg = CeBombConfig {
            base_mode: CeBombBaseMode::CurrentSelected,
            ..Default::default()
        };
        let mut op = CeBombOp::new(cfg);
        let frame = RgbImage::new(1280, 720);
        let mut dev = DummyDevice::new();

        run_one_enhance_round(&mut op, &frame, &mut dev, "Lv. 1/50");
        assert_eq!(op.rounds_done(), 1);

        let maxed = ce_screen("Lv. 50/50", false);
        let r5 = op.step(&frame, &maxed, false, &mut dev);
        assert!(matches!(r5, OperationRoundResult::Success { .. }));
        assert!(matches!(
            op.stop_reason(),
            Some(CeBombStopReason::CurrentBaseMaxed {
                current_level: 50,
                cap_level: 50,
                rounds_done: 1
            })
        ));
    }

    #[test]
    fn ce_bomb_stops_safely_on_qp_or_fodder_shortage() {
        let frame = RgbImage::new(1280, 720);
        let mut dev = DummyDevice::new();

        let mut op_qp = CeBombOp::new(CeBombConfig::default());
        let qp_box = vec![ob("强化所需量子不足", 480.0, 320.0, 780.0, 360.0)];
        let res_qp = op_qp.step(&frame, &qp_box, true, &mut dev);
        assert!(matches!(res_qp, OperationRoundResult::Fail { .. }));
        assert!(matches!(
            op_qp.stop_reason(),
            Some(CeBombStopReason::InsufficientQp { .. })
        ));

        let mut op_fod = CeBombOp::new(CeBombConfig::default());
        let fod_box = vec![ob("没有符合条件的强化素材", 480.0, 320.0, 780.0, 360.0)];
        let res_fod = op_fod.step(&frame, &fod_box, true, &mut dev);
        assert!(matches!(res_fod, OperationRoundResult::Fail { .. }));
        assert!(matches!(
            op_fod.stop_reason(),
            Some(CeBombStopReason::InsufficientFodder { .. })
        ));
    }

    #[test]
    fn picker_levels_reject_maxed_wrong_rarity_and_conflicts() {
        use CeBombBaseMode::*;
        use CeBombPhase::*;
        for (mode, small, big) in [(TwoStageStar1, 10, 50), (TwoStageStar2, 15, 55)] {
            assert!(eligible_base(mode, MakeMiniBombs, (1, small)));
            assert!(!eligible_base(mode, MakeMiniBombs, (small, small)));
            assert!(!eligible_base(mode, MakeMiniBombs, (1, big)));
            assert!(eligible_base(mode, FeedBigBomb, (23, big)));
            assert!(!eligible_base(mode, FeedBigBomb, (big, big)));
        }
        assert!(!eligible_base(TwoStageStar1, MakeMiniBombs, (1, 15)));
        assert!(!eligible_base(Star1Mlb, Direct, (1, 55)));
        assert!(eligible_base(Star2Mlb, Direct, (1, 55)));
        assert_eq!(picker_pair("等级 10／10"), Some((10, 10)));
        assert_eq!(picker_pair("等级1O/10"), None);
        let frame = RgbImage::new(1280, 720);
        let cards = picker_cards(
            &frame,
            &[
                ob("等级1/10", 145., 207., 230., 229.),
                ob("等級10/10", 140., 207., 230., 229.),
                ob("等级1/10", 332., 207., 417., 229.),
            ],
        );
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].slot, 1);
    }

    #[test]
    fn base_scan_checks_bottom_before_returning_to_top_and_stops_on_stall() {
        let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/ce_bomb");
        let frame = image::open(raw.join("16_ce_remaining_mini_bases.png"))
            .unwrap()
            .resize_exact(1280, 720, image::imageops::FilterType::Triangle)
            .to_rgb8();
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stage = CeBombStage::SelectBase;
        op.base_filter = BaseFilter::Applied;
        op.scan.saw_top = true;
        let mut dev = DummyDevice::new();
        let labels = [
            ob("关闭", 40., 20., 120., 60.),
            ob("概念礼装强化&进化", 780., 20., 1220., 65.),
            ob("持有概念礼装: 922/1000", 80., 110., 340., 145.),
            ob("等级1/10", 520., 597., 605., 619.),
        ];
        let result = op.step(&frame, &labels, false, &mut dev);
        assert_eq!(dev.taps.len(), 1, "{result:?}");
        assert_eq!(dev.swipes, 0);
        let mut op = CeBombOp::new(CeBombConfig::default());
        let cards = (0..5)
            .map(|slot| PickerCard {
                slot,
                tap: (157 + 187 * slot as i32, 410),
                pair: (10, 10),
            })
            .collect::<Vec<_>>();
        assert!(matches!(
            op.advance_scan(&frame, &cards[..1], false, false, &mut dev),
            Some(OperationRoundResult::Wait { .. })
        ));
        assert!(matches!(
            op.advance_scan(&frame, &[], false, false, &mut dev),
            Some(OperationRoundResult::Wait { .. })
        ));
        for _ in 0..2 {
            assert!(matches!(
                op.advance_scan(&frame, &cards, false, false, &mut dev),
                Some(OperationRoundResult::Retry { .. })
            ));
        }
        assert_eq!(dev.swipes, 2);
        assert!(matches!(
            op.advance_scan(&frame, &cards, false, false, &mut dev),
            Some(OperationRoundResult::Fail { .. })
        ));
        assert_eq!(op.phase, CeBombPhase::MakeMiniBombs);
    }

    #[test]
    fn picker_swipes_without_blind_taps_then_checks_shifted_row_again() {
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stage = CeBombStage::SelectBase;
        op.base_filter = BaseFilter::Applied;
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        let mut page = vec![
            ob("关闭", 40., 20., 120., 60.),
            ob("概念礼装强化&进化", 780., 20., 1220., 65.),
            ob("持有概念礼装: 922/1000", 80., 110., 340., 145.),
            ob("等级10/10", 145., 207., 230., 229.),
            ob("等级?/10", 332., 207., 417., 229.),
        ];
        let _ = op.step(&frame, &page, false, &mut dev);
        assert_eq!(dev.swipes, 1);
        assert!(dev.taps.is_empty());
        page.truncate(3);
        page.push(ob("等级1/10", 520., 283., 605., 305.));
        for _ in 0..3 {
            let _ = op.step(&frame, &page, false, &mut dev);
        }
        assert_eq!(dev.taps, vec![(531, 364)]);
        let wrong = ce_screen("Lv. 10/10", false);
        let _ = op.step(&frame, &wrong, false, &mut dev); // cooldown
        let _ = op.step(&frame, &wrong, false, &mut dev); // return
        let unknown = ce_screen("Lv. ?/10", false);
        let result = op.step(&frame, &unknown, false, &mut dev);
        assert!(matches!(result, OperationRoundResult::Wait { .. }));
        assert_eq!(dev.taps.len(), 1);
        let _ = op.step(&frame, &wrong, false, &mut dev);
        assert_eq!(op.stage(), CeBombStage::SelectBase);
        assert_eq!(op.rounds_done(), 0);
        assert_eq!(dev.taps.last(), Some(&(255, 45)));
    }

    #[test]
    fn select_base_guards_against_material_picker_remove_slot_and_transition_race() {
        let mut op = CeBombOp::new(CeBombConfig::default());
        let frame = RgbImage::new(1280, 720);
        let mut dev = DummyDevice::new();

        // Enter SelectBase from empty CeEnhance.
        let empty = vec![
            ob("关闭", 40.0, 20.0, 120.0, 60.0),
            ob("概念礼装强化&进化", 780.0, 20.0, 1220.0, 65.0),
            ob("点击选择", 120.0, 480.0, 260.0, 520.0),
            ob("请先选择想要强化的概念礼装", 640.0, 290.0, 980.0, 330.0),
            ob("强化", 1080.0, 645.0, 1200.0, 685.0),
        ];
        let r0 = op.step(&frame, &empty, false, &mut dev);
        assert!(matches!(
            r0,
            OperationRoundResult::Retry {
                tap: Some(ENHANCE_EMPTY_CARD_POS),
                ..
            }
        ));
        assert_eq!(op.stage(), CeBombStage::SelectBase);
        let _ = op.step(&frame, &empty, false, &mut dev); // cooldown

        // 1. If accidentally in CeEnhanceMaterialPicker, dismiss via 关闭 and never tap a base slot.
        let mat_picker = vec![
            ob("关闭", 40.0, 20.0, 120.0, 60.0),
            ob("概念礼装强化&进化", 780.0, 20.0, 1220.0, 65.0),
            ob("请选择作为强化素材的概念礼装。", 180.0, 12.0, 480.0, 35.0),
            ob("已选中: 0/20", 420.0, 110.0, 620.0, 145.0),
            ob("决定", 1080.0, 635.0, 1210.0, 685.0),
        ];
        let r_mat = op.step(&frame, &mat_picker, false, &mut dev);
        assert!(matches!(
            r_mat,
            OperationRoundResult::Retry { ref detail, .. } if detail == "dismiss_ce_material_picker_in_select_base"
        ));
        let _ = op.step(&frame, &mat_picker, false, &mut dev); // cooldown

        // 2. Now on CeEnhancePicker (base picker) with filter already applied and slot 0 showing 卸除:
        op.base_filter = BaseFilter::Applied;
        let base_picker_remove = vec![
            ob("关闭", 40.0, 20.0, 120.0, 60.0),
            ob("概念礼装强化&进化", 780.0, 20.0, 1220.0, 65.0),
            ob("持有概念礼装: 922/1000", 80.0, 110.0, 340.0, 145.0),
            ob("卸除", 140.0, 310.0, 220.0, 350.0),
            ob("等级1/10", 145.0, 207.0, 230.0, 229.0),
            ob("等级1/10", 332.0, 207.0, 417.0, 229.0),
        ];
        let r_pick = op.step(&frame, &base_picker_remove, false, &mut dev);
        assert!(matches!(
            r_pick,
            OperationRoundResult::Retry {
                tap: Some(slot1),
                ..
            } if slot1 == (344, 288)
        ));
        let _ = op.step(&frame, &base_picker_remove, false, &mut dev); // cooldown

        // 3. During transition settle ticks right after tapping slot 1, MUST Wait and NOT tap slot 2!
        let taps_before_settle = dev.taps.len();
        let r_settle = op.step(&frame, &base_picker_remove, false, &mut dev);
        assert!(matches!(r_settle, OperationRoundResult::Wait { .. }));
        assert_eq!(dev.taps.len(), taps_before_settle);

        // Once CeEnhance arrives, immediately resumes FeedFodder!
        let loaded = ce_screen("Lv. 1/10", false);
        let r_resume = op.step(&frame, &loaded, false, &mut dev);
        assert!(matches!(
            r_resume,
            OperationRoundResult::Retry { ref detail, .. } if detail == "ce_base_selected_resume"
        ));
        assert_eq!(op.stage(), CeBombStage::FeedFodder);
    }

    #[test]
    fn recommend_modal_disables_rare_cards_and_rejects_phase_2() {
        let mut frame = RgbImage::from_pixel(1280, 720, image::Rgb([35, 75, 145]));
        let paint_white = |img: &mut RgbImage, cx: i32, cy: i32| {
            for x in (cx - 50)..=(cx + 50) {
                for y in (cy - 15)..=(cy + 15) {
                    img.put_pixel(x as u32, y as u32, image::Rgb([225, 225, 225]));
                }
            }
        };
        // Simulate dangerous user state: ★4 and ★5 selected, ★1 off, 未强化 on, 已强化 off.
        paint_white(&mut frame, 884, 362); // ★4 ON (must disable!)
        paint_white(&mut frame, 1059, 362); // ★5 ON (must disable!)
        paint_white(&mut frame, 357, 440); // 未强化 ON

        let rec_modal = vec![
            ob("推荐素材选择", 540.0, 50.0, 740.0, 90.0),
            ob("★1", 342.0, 351.0, 376.0, 372.0),
            ob("★2", 515.0, 351.0, 553.0, 372.0),
            ob("★3", 692.0, 351.0, 727.0, 372.0),
            ob("★4", 865.0, 351.0, 902.0, 372.0),
            ob("★5", 1040.0, 351.0, 1077.0, 372.0),
            ob("未强化", 324.0, 428.0, 391.0, 452.0),
            ob("已强化", 500.0, 428.0, 566.0, 450.0),
            ob("执行", 1023.0, 619.0, 1087.0, 651.0),
        ];

        let mut op = CeBombOp::new(CeBombConfig {
            use_star3_fodder: true,
            ..Default::default()
        });
        let mut dev = DummyDevice::new();
        // Priority 1: turn OFF ★4.
        let r1 = op.step(&frame, &rec_modal, false, &mut dev);
        assert!(matches!(
            r1,
            OperationRoundResult::Retry { ref detail, .. } if detail == "sync_ce_recommend_disable_4star"
        ));
        let _ = op.step(&frame, &rec_modal, false, &mut dev); // cooldown

        op.phase = CeBombPhase::FeedBigBomb;
        let r2 = op.step(&frame, &rec_modal, false, &mut dev);
        assert!(matches!(r2, OperationRoundResult::Fail { .. }));
        assert_eq!(dev.taps.len(), 1);
    }

    #[test]
    fn warning_unknown_options_and_unverified_synthesis_never_confirm() {
        let blank = RgbImage::new(1280, 720);
        let mut dev = DummyDevice::new();
        let mut op = CeBombOp::new(CeBombConfig::default());
        let settings = [
            ob("推荐素材选择", 500., 30., 750., 80.),
            ob("执行", 990., 615., 1110., 655.),
        ];
        assert!(matches!(
            op.step(&blank, &settings, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));
        let mut warning = settings.to_vec();
        warning.push(ob("推荐素材选择对象确认", 420., 110., 850., 150.));
        warning.push(ob("决定", 790., 530., 880., 590.));
        warning.push(ob("是否进行强化合成", 450., 290., 850., 350.));
        for _ in 0..2 {
            assert!(matches!(
                op.step(&blank, &warning, false, &mut dev),
                OperationRoundResult::Fail { .. }
            ));
        }
        let mut fresh = CeBombOp::new(CeBombConfig::default());
        assert!(matches!(
            fresh.step(&blank, &warning[3..], false, &mut dev),
            OperationRoundResult::Fail { .. }
        ));
        assert!(dev.taps.is_empty());
        assert_eq!(op.rounds_done(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn merge_live_fixtures_skip_mlb_and_check_count_and_outline() {
        let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/ce_bomb");
        let load = |name: &str| {
            let frame = image::open(raw.join(name))
                .unwrap()
                .resize_exact(1280, 720, image::imageops::FilterType::Triangle)
                .to_rgb8();
            let boxes = crate::vision_ocr::ocr_image(&frame);
            (frame, boxes)
        };
        let mut dev = DummyDevice::new();
        let (existing, preselected) = load("24_ce_two_star_preselected.png");
        assert_eq!(projected_level(&preselected), Some((15, 15)));
        let mut restarted = CeBombOp::new(CeBombConfig::default());
        let res = restarted.step(&existing, &preselected, false, &mut dev);
        assert!(matches!(res, OperationRoundResult::Fail { .. }), "{res:?}");
        assert!(dev.taps.is_empty());
        for name in ["12_ce_recommend_warning.png", "15_ce_mixed_mlb_preview.png"] {
            let (frame, boxes) = load(name);
            let mut op = CeBombOp::new(CeBombConfig::default());
            op.phase = CeBombPhase::FeedBigBomb;
            let res = op.step(&frame, &boxes, false, &mut dev);
            assert!(
                matches!(res, OperationRoundResult::Fail { .. }),
                "{name} {res:?}"
            );
            assert!(dev.taps.is_empty());
        }
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stage = CeBombStage::SelectBase;
        op.base_filter = BaseFilter::Applied;
        op.scan.saw_top = true;
        let (frame, boxes) = load("16_ce_remaining_mini_bases.png");
        assert!(matches!(
            op.step(&frame, &boxes, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));
        let result = op.step(&frame, &boxes, false, &mut dev);
        assert_eq!(dev.swipes, 0);
        assert_eq!(op.phase, CeBombPhase::FeedBigBomb, "{result:?}");
        let base = ce_screen("Lv. 12/50", false);
        op.step(&frame, &base, false, &mut dev);
        op.step(&frame, &base, false, &mut dev);
        assert_eq!(dev.taps, vec![(430, 235)]);
        // The recorded picker is already filtered. Skip only the filter dialog here.
        op.merge_picker.as_mut().unwrap().filter = merge::MaterialFilter::Applied(1);
        let (empty, boxes) = load("13_ce_merge_picker.png");
        op.step(&empty, &boxes, false, &mut dev);
        let res = op.step(&empty, &boxes, false, &mut dev);
        assert_eq!(dev.taps.last().unwrap().0, 344, "{res:?}");
        op.step(&empty, &boxes, false, &mut dev);
        op.step(&empty, &boxes, false, &mut dev);
        assert_eq!(dev.taps.len(), 2);
        let (one, boxes) = load("14_ce_merge_one_selected.png");
        let res = op.step(&one, &boxes, false, &mut dev);
        assert_eq!(dev.taps.last().unwrap().0, 531, "{res:?}");
        assert_eq!(op.rounds_done(), 0);
        let (scrolled, boxes) = load("18_ce_merge_scrolled.png");
        let mut picker = merge::MergePicker::default();
        picker.filter = merge::MaterialFilter::Applied(1);
        picker.selected = 12;
        op.merge_picker = Some(picker);
        op.guard.reset();
        let r = op.step(&scrolled, &boxes, false, &mut dev);
        assert!(
            matches!(
                r,
                OperationRoundResult::Retry {
                    tap: Some((157, 330..=350)),
                    ..
                }
            ),
            "{r:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn actual_preview_requires_our_selection_and_consumes_one_confirmation() {
        let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/ce_bomb");
        let frame = image::open(raw.join("17_ce_verified_20_preview.png"))
            .unwrap()
            .to_rgb8();
        let boxes = crate::vision_ocr::ocr_image(&frame);
        let mut dev = DummyDevice::new();
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.phase = CeBombPhase::FeedBigBomb;
        op.mini_bombs_batch = 20;
        let mut picker = merge::MergePicker::default();
        picker.filter = merge::MaterialFilter::Applied(1);
        picker.selected = 20;
        picker.submitted = true;
        op.merge_picker = Some(picker);
        let r = op.step(&frame, &boxes, false, &mut dev);
        assert!(
            matches!(r,OperationRoundResult::Retry{ref detail,..} if detail=="tap_execute_ce_enhance"),
            "{r:?}"
        );
        let confirmation = [
            ob("是否进行强化合成？", 480., 240., 780., 280.),
            ob("决定", 790., 570., 880., 610.),
        ];
        for _ in 0..4 {
            op.step(&frame, &confirmation, false, &mut dev);
        }
        assert_eq!(op.rounds_done(), 1);
        assert_eq!(dev.taps.len(), 2);
        assert_eq!(op.mini_bombs_batch, 20);
        op.step(&frame, &[], false, &mut dev);
        op.step(&frame, &ce_screen("Lv.28/50", false), false, &mut dev);
        assert_eq!(op.phase, CeBombPhase::FeedBigBomb);
        assert_eq!(dev.taps.last(), Some(&(430, 235)));
        assert_eq!(op.mini_bombs_batch, 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn material_lock_ignores_list_geometry_and_requires_unlock_feedback() {
        let load = |name: &str| {
            let f = image::open(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../artifacts/raw/ce_bomb")
                    .join(name),
            )
            .unwrap()
            .resize_exact(1280, 720, image::imageops::FilterType::Triangle)
            .to_rgb8();
            let b = crate::vision_ocr::ocr_image(&f);
            (f, b)
        };
        for (n, name) in [
            (6, "22_ce_six_locked.png"),
            (9, "26_ce_nine_locked.png"),
            (20, "19_ce_locked.png"),
            (20, "20_ce_lock_bottom.png"),
            (20, "25_ce_lock_shifted.png"),
        ] {
            let (f, b) = load(name);
            let mut op = pending_merge(n);
            let mut dev = DummyDevice::new();
            for _ in 0..3 {
                let res = op.step(&f, &b, false, &mut dev);
                assert!(
                    !matches!(res, OperationRoundResult::Fail { .. }),
                    "{name}: {res:?}"
                );
            }
            assert_eq!(dev.swipes, 1, "{name}");
            assert_eq!(dev.last_swipe, Some((370, 524, 990, 524)));
            assert!(dev.taps.is_empty());
            if n == 9 {
                continue;
            } // Captured while locked, no live confirmation.
            let (ready, r) = load(if n == 6 {
                "23_ce_six_ready.png"
            } else {
                "21_ce_unlocked.png"
            });
            for _ in 0..3 {
                op.step(&ready, &r, false, &mut dev);
            }
            assert_eq!(dev.taps.len(), 1, "{name}");
            assert_eq!(op.rounds_done(), 0);
            let followup = if n == 6 {
                vec![ob("大成功", 480., 240., 780., 280.)]
            } else {
                vec![
                    ob("是否进行强化合成？", 480., 240., 780., 280.),
                    ob("决定", 790., 570., 880., 610.),
                ]
            };
            let repeats = if n == 6 { 1 } else { 3 };
            for _ in 0..repeats {
                op.step(&ready, &followup, false, &mut dev);
            }
            assert_eq!(op.rounds_done(), 1);
            assert_eq!(op.mini_bombs_batch, n);
            assert_eq!(dev.taps.len(), 2);
        }
    }

    fn lock_controls() -> (RgbImage, RgbImage, Vec<OcrBox>) {
        // Only the two controls are painted. No list, scrollbar or card labels.
        let mut locked = RgbImage::new(1280, 720);
        let mut ready = locked.clone();
        for x in [355, 385] {
            locked.put_pixel(x, 524, image::Rgb([20, 100, 220]));
        }
        for x in [898, 927] {
            ready.put_pixel(x, 524, image::Rgb([20, 100, 220]));
        }
        ready.put_pixel(910, 627, image::Rgb([230; 3]));
        (
            locked,
            ready,
            vec![
                ob("强化用素材的灵基确认", 400., 25., 900., 65.),
                ob("包含已经完成强化的灵基 滑动条", 300., 350., 900., 440.),
                ob("取消", 395., 610., 470., 645.),
                ob("决定", 795., 610., 880., 645.),
            ],
        )
    }

    #[test]
    fn every_verified_batch_unlocks_once_and_accounts_only_after_result() {
        let (locked, ready, dialog) = lock_controls();
        for n in 1..=20 {
            let mut op = CeBombOp::new(CeBombConfig::default());
            op.phase = CeBombPhase::FeedBigBomb;
            op.mini_bombs_batch = n;
            op.open_material_search();
            let picker = op.merge_picker.as_mut().unwrap();
            picker.filter = merge::MaterialFilter::Applied(1);
            picker.selected = n;
            picker.submitted = true;
            let mut dev = DummyDevice::new();
            op.step(&locked, &ce_screen("Lv.28/50", true), false, &mut dev);
            assert!(op.merge_picker.is_none());
            for f in [&locked, &locked, &locked, &locked, &ready, &ready, &ready] {
                let res = op.step(f, &dialog, false, &mut dev);
                assert!(
                    !matches!(res, OperationRoundResult::Fail { .. }),
                    "{n}: {res:?}"
                );
            }
            assert_eq!(dev.swipes, 1);
            assert_eq!(dev.last_swipe, Some((370, 524, 990, 524)));
            assert_eq!(dev.taps.len(), 2); // 强化 and exactly one 决定
            assert_eq!((op.rounds_done(), op.minis_used()), (0, 0));
            op.step(
                &ready,
                &[ob("大成功", 480., 240., 780., 280.)],
                false,
                &mut dev,
            );
            op.step(&ready, &[], false, &mut dev);
            for _ in 0..2 {
                op.step(&ready, &ce_screen("Lv.31/50", false), false, &mut dev);
            }
            assert_eq!(
                (op.rounds_done(), op.minis_used(), op.mini_bombs_batch),
                (1, n, 0)
            );
        }
    }

    #[test]
    fn material_lock_rejects_unverified_or_unexpected_dialogs() {
        let (locked, ready, dialog) = lock_controls();
        let mut dev = DummyDevice::new();
        let mut wrong = pending_merge(9);
        wrong.phase = CeBombPhase::MakeMiniBombs;
        for mut op in [
            CeBombOp::new(CeBombConfig::default()),
            wrong,
            pending_merge(0),
            pending_merge(21),
        ] {
            assert!(matches!(
                op.step(&locked, &dialog, false, &mut dev),
                OperationRoundResult::Fail { .. }
            ));
        }
        assert!(matches!(
            pending_merge(9).step(&ready, &dialog, false, &mut dev),
            OperationRoundResult::Fail { .. }
        ));
        let mut risk = dialog.clone();
        risk.push(ob("高稀有度", 400., 350., 700., 390.));
        assert!(matches!(
            pending_merge(9).step(&locked, &risk, false, &mut dev),
            OperationRoundResult::Fail { .. }
        ));
        for (filter, submitted) in [
            (merge::MaterialFilter::Pending, true),
            (merge::MaterialFilter::Applied(2), true),
            (merge::MaterialFilter::Applied(1), false),
        ] {
            let mut op = CeBombOp::new(CeBombConfig::default());
            op.phase = CeBombPhase::FeedBigBomb;
            op.open_material_search();
            let picker = op.merge_picker.as_mut().unwrap();
            picker.filter = filter;
            picker.selected = 9;
            picker.submitted = submitted;
            assert!(matches!(
                op.step(&locked, &ce_screen("Lv.28/50", true), false, &mut dev),
                OperationRoundResult::Fail { .. }
            ));
        }
        assert!(dev.taps.is_empty());
        assert_eq!(dev.swipes, 0);
        let mut op = pending_merge(9);
        for _ in 0..30 {
            op.step(&locked, &dialog, false, &mut dev);
        }
        assert!(op.stop_reason().is_some());
        assert_eq!(dev.swipes, 1);
        assert!(dev.taps.is_empty());
    }

    #[test]
    fn unknown_filter_footer_neither_switches_tier_nor_confirms() {
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stage = CeBombStage::SelectBase;
        op.base_filter = BaseFilter::Confirm;
        op.guard = OperationGuard::new(2, 1);
        let mut dev = DummyDevice::new();
        let frame = RgbImage::new(1280, 720);
        let boxes = [
            ob("筛选设定", 500., 45., 780., 85.),
            ob("决定", 600., 300., 720., 350.),
            ob("对象不存在", 500., 350., 780., 400.),
        ];
        for _ in 0..2 {
            assert!(matches!(
                op.step(&frame, &boxes, false, &mut dev),
                OperationRoundResult::Wait { .. }
            ));
        }
        assert!(matches!(
            op.step(&frame, &boxes, false, &mut dev),
            OperationRoundResult::Fail { .. }
        ));
        assert!(!op.stock.second);
        assert_eq!(op.base_filter, BaseFilter::Confirm);
        assert_eq!(dev.swipes, 0);
        assert!(dev.taps.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn empty_filter_switches_once_then_stops_without_tapping_disabled_button() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/ce_bomb/27_ce_filter_no_object.png");
        let frame = image::open(path).unwrap().to_rgb8();
        let boxes = crate::vision_ocr::ocr_image_logical(&frame);
        let text = join_text(&boxes);
        assert!(is_filter_modal(&text), "{text}");
        assert_eq!(
            filter::filter_outcome(&frame, &boxes),
            filter::FilterOutcome::Empty,
            "{text}"
        );
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stage = CeBombStage::SelectBase;
        op.stock.big_level = Some(45);
        op.stock.minis_exhausted = true;
        op.base_filter = BaseFilter::Evolution;
        let mut dev = DummyDevice::new();
        let r = op.step(&frame, &boxes, false, &mut dev);
        assert!(op.stock.second, "{r:?} {text}");
        assert_eq!(op.stock.big_level, Some(45));
        assert_eq!(op.base_filter, BaseFilter::Reset);
        op.base_filter = BaseFilter::Evolution;
        op.step(&frame, &boxes, false, &mut dev);
        assert!(matches!(
            op.stop_reason,
            Some(CeBombStopReason::NoEligibleBase { .. })
        ));
        assert!(dev.taps.is_empty());
        assert_eq!(dev.swipes, 0);
    }

    #[test]
    fn material_filter_is_fresh_for_each_tier_and_independent_of_base() {
        let mut frame = RgbImage::from_pixel(1280, 720, image::Rgb([35, 75, 145]));
        let paint = |frame: &mut RgbImage, star, enabled| {
            let (cx, cy) = filter_rarity_pos(star);
            for x in cx - 50..cx + 50 {
                for y in cy - 15..cy + 15 {
                    frame.put_pixel(
                        x as u32,
                        y as u32,
                        image::Rgb(if enabled { [225; 3] } else { [35, 75, 145] }),
                    );
                }
            }
        };
        let page = [
            ob("已选中: 0/20", 450., 110., 620., 145.),
            ob("筛选", 930., 110., 1010., 145.),
        ];
        let dialog = [
            ob("筛选设定", 500., 45., 780., 85.),
            ob("稀有度", 530., 150., 690., 185.),
            ob("回到初始设定", 100., 610., 340., 655.),
            ob("决定", 1010., 607., 1090., 652.),
        ];
        for phase in [CeBombPhase::MakeMiniBombs, CeBombPhase::FeedBigBomb] {
            for star in [1, 2] {
                let mut dev = DummyDevice::new();
                let mut op = CeBombOp::new(CeBombConfig::default());
                op.phase = phase;
                op.stock.second = star == 2;
                op.stock.fodder = Some(star);
                op.base_filter = BaseFilter::Applied;
                op.open_material_search();
                op.select_minis(&frame, &page, false, &mut dev);
                assert_eq!(dev.taps, vec![(970, 128)]);
                let mut step = |frame: &RgbImage, dev: &mut DummyDevice| {
                    op.step(frame, &dialog, false, dev); // cooldown
                    op.step(frame, &dialog, false, dev)
                };
                step(&frame, &mut dev);
                assert_eq!(dev.taps.last(), Some(&(220, 633)));
                paint(&mut frame, 5, true);
                step(&frame, &mut dev);
                assert_eq!(dev.taps.last(), Some(&filter_rarity_pos(5)));
                paint(&mut frame, 5, false);
                step(&frame, &mut dev);
                assert_eq!(dev.taps.last(), Some(&filter_rarity_pos(star)));
                paint(&mut frame, star, true);
                step(&frame, &mut dev);
                assert_eq!(dev.taps.last(), Some(&(1050, 630)));
                assert_eq!(
                    op.merge_picker.as_ref().unwrap().filter,
                    merge::MaterialFilter::Applied(star)
                );
                op.open_material_search();
                assert_eq!(
                    op.merge_picker.as_ref().unwrap().filter,
                    merge::MaterialFilter::Pending
                );
                let start = dev.taps.len();
                op.step(&frame, &dialog, false, &mut dev); // cooldown
                op.step(&frame, &dialog, false, &mut dev);
                assert_eq!(&dev.taps[start..], &[(1050, 630)]);
                op.open_material_search();
                paint(&mut frame, 4, true);
                op.step(&frame, &dialog, false, &mut dev);
                op.step(&frame, &dialog, false, &mut dev);
                assert_eq!(dev.taps.last(), Some(&filter_rarity_pos(4)));
                paint(&mut frame, 4, false);
                let mut empty = dialog[..3].to_vec();
                empty.push(ob("对象不存在", 980., 610., 1140., 660.));
                empty.push(ob("取消", 790., 610., 850., 660.));
                let start = dev.taps.len();
                for _ in 0..5 {
                    op.step(&frame, &empty, false, &mut dev);
                }
                assert_eq!(&dev.taps[start..], &[(820, 635)]);
                assert_eq!(
                    op.merge_picker.as_ref().unwrap().filter,
                    merge::MaterialFilter::CancellingEmpty
                );
                paint(&mut frame, star, false);
            }
        }
    }

    fn pending_merge(n: u32) -> CeBombOp {
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.phase = CeBombPhase::FeedBigBomb;
        op.mini_bombs_batch = n;
        op.round = Round::request(op.phase, (1, 50), Some(n));
        op
    }

    #[ignore = "Live preview only. Requires the selected MLB base with empty slots."]
    #[test]
    fn live_ce_merge_preview_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut dev = fgo_device::AdbDevice::new("127.0.0.1:5555", Some(&root));
        dev.connect().unwrap();
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.phase = CeBombPhase::FeedBigBomb;
        op.mini_bombs_batch = 20;
        for i in 0..100 {
            let f = dev.screenshot().unwrap();
            let b = if op.in_cooldown() {
                vec![]
            } else {
                crate::vision_ocr::ocr_image(&f)
            };
            let res = op.step(&f, &b, true, &mut dev);
            eprintln!("{i}: {res:?}");
            let delay = match res {
                OperationRoundResult::Retry {
                    tap,
                    detail,
                    wait_ms,
                } => {
                    if detail == "tap_execute_ce_enhance" {
                        assert!(matches!(op.round, Round::Confirming { used: 1..=20, .. }));
                        f.save("/tmp/ce-verified-preview.png").unwrap();
                        return;
                    }
                    match detail.as_str() {
                        d if matches!(
                            d,
                            "open_ce_mini_materials"
                                | "preview_ce_mini_merge"
                                | "open_ce_material_filter"
                                | "ce_material_filter_reset"
                                | "ce_material_filter_rarity"
                                | "ce_material_filter_confirm"
                        ) || d.starts_with("pick_ce_finished_mini ") =>
                        {
                            let (x, y) = tap.unwrap();
                            dev.tap(x, y).unwrap();
                        }
                        "ce_material_filter_top" => dev.swipe(640, 230, 640, 520, 360).unwrap(),
                        d if d.starts_with("scroll_ce_mini_materials") => {
                            dev.swipe(540, 550, 540, 245, 500).unwrap()
                        }
                        _ => panic!("unapproved step {detail}"),
                    }
                    wait_ms
                }
                OperationRoundResult::Wait { wait_ms, .. } => wait_ms,
                other => panic!("{other:?}"),
            };
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        panic!("no verified preview");
    }

    #[test]
    fn real_screenshots_ce_bomb_classify_base_detection_and_recommend_sync() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let raw = root.join("artifacts/raw/ce_bomb");
        if !raw.exists() {
            return;
        }
        let load_and_ocr = |name: &str| -> (RgbImage, Vec<OcrBox>) {
            let img = image::open(raw.join(name))
                .expect("open ce_bomb fixture")
                .to_rgb8();
            let boxes = crate::vision_ocr::ocr_image_logical(&img);
            (img, boxes)
        };

        // 1. Loaded base Lv.23/50 still has blue banner `请选择想要强化的概念礼装`.
        let (_img1, b1) = load_and_ocr("01_ce_enhance_selected_lv23.png");
        let t1 = join_text(&b1);
        assert_eq!(
            classify_nav_screen(&b1),
            Some(NavScreen::CeEnhance),
            "ocr={t1}"
        );
        assert!(is_ce_base_selected(&b1, &t1), "ocr={t1}");
        assert_eq!(parse_ce_level_pair(&b1), Some((23, 50)));

        // 2. Loaded Lv.1/10 un-MLB 1★ base.
        let (_img7, b7) = load_and_ocr("07_ce_enhance_selected_lv1.png");
        let t7 = join_text(&b7);
        assert_eq!(
            classify_nav_screen(&b7),
            Some(NavScreen::CeEnhance),
            "ocr={t7}"
        );
        assert!(is_ce_base_selected(&b7, &t7), "ocr={t7}");
        assert_eq!(parse_ce_level_pair(&b7), Some((1, 10)));

        // 3. Empty CeEnhance screen.
        let (_img3, b3) = load_and_ocr("03_ce_enhance_empty.png");
        let t3 = join_text(&b3);
        assert_eq!(
            classify_nav_screen(&b3),
            Some(NavScreen::CeEnhance),
            "ocr={t3}"
        );
        assert!(!is_ce_base_selected(&b3, &t3), "ocr={t3}");

        // 4. Base Picker with `卸除` badge on slot 0 vs empty Base Picker vs only-remove-left.
        let (img2, b2) = load_and_ocr("02_ce_base_picker_with_remove.png");
        assert_eq!(classify_nav_screen(&b2), Some(NavScreen::CeEnhancePicker));
        assert!(has_remove_badge_in_slot0(&b2));
        assert_eq!(is_picker_slot_blank(&img2, 360, 290), Some(false));

        // Retain only one label in the full-screen OCR. The row batch must
        // recover slot 5 (1/10) after the remove slot and three MLB cards.
        let logical =
            image::imageops::resize(&img2, 1280, 720, image::imageops::FilterType::Triangle);
        let header: Vec<_> = b2
            .iter()
            .filter(|b| picker_label(b).is_none() || b.text.contains("23/50"))
            .cloned()
            .collect();
        let mut op = CeBombOp::new(CeBombConfig::default());
        op.stage = CeBombStage::SelectBase;
        op.base_filter = BaseFilter::Applied;
        let mut dev = DummyDevice::new();
        let selected = op.step(&logical, &header, false, &mut dev);
        assert!(
            matches!(selected, OperationRoundResult::Retry { ref detail, .. }
            if detail.contains("slot=5 lv=1/10")),
            "{selected:?}"
        );
        assert_eq!(dev.taps[0].0, 905);
        assert!((275..300).contains(&dev.taps[0].1));

        let mut merge = CeBombOp::new(CeBombConfig::default());
        merge.stage = CeBombStage::SelectBase;
        merge.phase = CeBombPhase::FeedBigBomb;
        merge.base_filter = BaseFilter::Applied;
        let selected = merge.step(&logical, &b2, false, &mut dev);
        assert!(
            matches!(selected, OperationRoundResult::Retry { ref detail, .. }
            if detail.contains("slot=2 lv=15/50")),
            "{selected:?}"
        );
        assert_eq!(dev.taps[1].0, 344);

        let (_img4, b4) = load_and_ocr("04_ce_base_picker_empty.png");
        assert_eq!(classify_nav_screen(&b4), Some(NavScreen::CeEnhancePicker));
        assert!(!has_remove_badge_in_slot0(&b4));

        let (img11, b11) = load_and_ocr("11_ce_base_picker_only_remove_left.png");
        assert_eq!(classify_nav_screen(&b11), Some(NavScreen::CeEnhancePicker));
        assert!(has_remove_badge_in_slot0(&b11));
        assert!(!has_any_picker_card_outside_slot0(&b11));
        assert_eq!(is_picker_slot_blank(&img11, 360, 290), Some(true));
        // With 11 mini-bombs already crafted, running out of 1★ bases switches to FeedBigBomb!
        let mut op11 = CeBombOp::new(CeBombConfig::default());
        let mut dev11 = DummyDevice::new();
        op11.stage = CeBombStage::SelectBase;
        op11.base_filter = BaseFilter::Applied;
        op11.mini_bombs_batch = 11;
        op11.step(&img11, &b11, false, &mut dev11);
        let r11 = op11.step(&img11, &b11, false, &mut dev11);
        assert!(matches!(
            r11,
            OperationRoundResult::Retry { ref detail, .. } if detail == "no_more_mini_bases_switch_to_merge_big_bomb"
        ));
        assert_eq!(op11.phase(), CeBombPhase::FeedBigBomb);

        // 5. Material Picker MUST be distinct from Base Picker!
        let (_img9, b9) = load_and_ocr("09_ce_material_picker.png");
        assert_eq!(
            classify_nav_screen(&b9),
            Some(NavScreen::CeEnhanceMaterialPicker)
        );

        // 6. Filter modal top (`★1..★5`) and scrolled (`强化状况`) handling.
        let (img5, b5) = load_and_ocr("05_ce_filter_top.png");
        let t5 = join_text(&b5);
        assert!(is_filter_modal(&t5), "ocr={t5}");
        assert_eq!(is_pill_button_selected(&img5, 1018, 235), Some(true)); // ★1 ON in fixture

        let mut material = CeBombOp::new(CeBombConfig::default());
        material.phase = CeBombPhase::FeedBigBomb;
        material.open_material_search();
        material.merge_picker.as_mut().unwrap().filter = merge::MaterialFilter::Reset;
        let mut filter_dev = DummyDevice::new();
        let applied = material.step(&img5, &b5, false, &mut filter_dev);
        assert!(
            matches!(applied,OperationRoundResult::Retry{ ref detail,.. } if detail=="ce_material_filter_confirm"),
            "{applied:?} {t5}"
        );
        assert_eq!(
            material.merge_picker.unwrap().filter,
            merge::MaterialFilter::Applied(1)
        );

        let mut base = CeBombOp::new(CeBombConfig::default());
        base.stage = CeBombStage::SelectBase;
        base.base_filter = BaseFilter::Confirm;
        let mut dev = DummyDevice::new();
        for _ in 0..5 {
            base.step(&img5, &b5, false, &mut dev);
        }
        assert_eq!(base.base_filter, BaseFilter::Applied);
        assert_eq!(dev.taps.len(), 1);
        assert_eq!(dev.swipes, 0);

        let (img6, b6) = load_and_ocr("06_ce_filter_scrolled.png");
        let t6 = join_text(&b6);
        assert!(is_filter_modal(&t6), "ocr={t6}");
        // When filter modal opens scrolled down at Step 1 (rarity), MUST scroll UP instead of misclicking!
        let mut op_f = CeBombOp::new(CeBombConfig::default());
        let mut dev_f = DummyDevice::new();
        op_f.stage = CeBombStage::SelectBase;
        op_f.base_filter = BaseFilter::Rarity;
        let r_up = op_f.step(&img6, &b6, false, &mut dev_f);
        assert!(matches!(
            r_up,
            OperationRoundResult::Retry { ref detail, .. } if detail == "ce_base_filter_scroll_top_1"
        ));
        assert_eq!(dev_f.swipes, 1);
        assert!(dev_f.taps.is_empty());
        assert!(find_button(&b6, &["未进化"], [140.0, 240.0, 940.0, 390.0]).is_some());
        assert!(find_button(&b6, &["未强化"], [250.0, 330.0, 860.0, 460.0]).is_some());
        assert!(find_button(&b6, &["已最大进化"], [140.0, 240.0, 940.0, 390.0]).is_some());
        assert!(find_button(&b6, &["可强化"], [250.0, 330.0, 860.0, 460.0]).is_some());

        // 7. Recommend modal (`★2 + ★3 + 未强化` selected, `★1` unselected) triggers `sync_ce_recommend_1star`!
        let (img8, b8) = load_and_ocr("08_ce_recommend_modal.png");
        assert_eq!(is_pill_button_selected(&img8, 359, 362), Some(false)); // ★1 OFF
        assert_eq!(is_pill_button_selected(&img8, 534, 362), Some(true)); // ★2 ON
        assert_eq!(is_pill_button_selected(&img8, 710, 362), Some(true)); // ★3 ON
        assert_eq!(is_pill_button_selected(&img8, 884, 362), Some(false)); // ★4 OFF
        assert_eq!(is_pill_button_selected(&img8, 1059, 362), Some(false)); // ★5 OFF
        assert_eq!(is_pill_button_selected(&img8, 357, 440), Some(true)); // 未强化 ON
        assert_eq!(is_pill_button_selected(&img8, 533, 439), Some(false)); // 已强化 OFF

        // A 10 -> 50 limit break is never an ordinary mini-bomb feed.
        let (img10, b10) = load_and_ocr("10_ce_enhance_populated_mlb_preview.png");
        let t10 = join_text(&b10);
        assert_eq!(
            classify_nav_screen(&b10),
            Some(NavScreen::CeEnhance),
            "ocr={t10}"
        );
        assert!(is_ce_base_selected(&b10, &t10), "ocr={t10}");
        assert_eq!(parse_ce_level_pair(&b10), Some((1, 10)));
        let mut op10 = CeBombOp::new(CeBombConfig {
            use_star3_fodder: true,
            ..Default::default()
        });
        let mut dev10 = DummyDevice::new();
        op10.just_executed_recommend = true;
        let r10 = op10.step(&img10, &b10, false, &mut dev10);
        assert!(matches!(r10, OperationRoundResult::Fail { .. }));
        assert!(dev10.taps.is_empty());

        // Only 3★ is allowed in recommendation. Lower tiers use the guarded card picker.
        let mut op = CeBombOp::new(CeBombConfig {
            use_star3_fodder: true,
            ..Default::default()
        });
        let mut dev = DummyDevice::new();
        let result = op.step(&img8, &b8, false, &mut dev);
        assert!(
            matches!(result,OperationRoundResult::Retry{ref detail,..} if detail=="sync_ce_recommend_2star"),
            "{result:?}"
        );
    }

    #[test]
    fn make_mini_bombs_preserves_base_rarity_until_other_fodder_exhausted() {
        let mut frame = RgbImage::from_pixel(1280, 720, image::Rgb([35, 75, 145]));
        let paint_white = |img: &mut RgbImage, cx: i32, cy: i32| {
            for x in (cx - 50)..=(cx + 50) {
                for y in (cy - 15)..=(cy + 15) {
                    img.put_pixel(x as u32, y as u32, image::Rgb([225, 225, 225]));
                }
            }
        };
        // ★1, ★2, ★3, 未强化 all ON (e.g. user enabled 1★+2★+3★ in config).
        paint_white(&mut frame, 359, 362); // ★1 ON -> must be turned OFF first!
        paint_white(&mut frame, 534, 362); // ★2 ON
        paint_white(&mut frame, 710, 362); // ★3 ON
        paint_white(&mut frame, 357, 440); // 未强化 ON

        let rec_modal = vec![
            ob("推荐素材选择", 540.0, 50.0, 740.0, 90.0),
            ob("★1", 342.0, 351.0, 376.0, 372.0),
            ob("★2", 515.0, 351.0, 553.0, 372.0),
            ob("★3", 692.0, 351.0, 727.0, 372.0),
            ob("★4", 865.0, 351.0, 902.0, 372.0),
            ob("★5", 1040.0, 351.0, 1077.0, 372.0),
            ob("未强化", 324.0, 428.0, 391.0, 452.0),
            ob("已强化", 500.0, 428.0, 566.0, 450.0),
            ob("执行", 1023.0, 619.0, 1087.0, 651.0),
        ];

        let mut op = CeBombOp::new(CeBombConfig {
            use_star1_fodder: true,
            use_star2_fodder: true,
            use_star3_fodder: true,
            ..Default::default()
        });
        let mut dev = DummyDevice::new();
        let r = op.step(&frame, &rec_modal, false, &mut dev);
        assert!(matches!(
            r,
            OperationRoundResult::Retry { ref detail, .. } if detail == "sync_ce_recommend_1star"
        ));
    }

    #[test]
    #[ignore = "requires live ADB device at 127.0.0.1:5555"]
    fn live_ce_bomb_one_mini_bomb_round() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut dev = fgo_device::AdbDevice::new("127.0.0.1:5555", Some(&root));
        dev.connect().expect("connect adb 127.0.0.1:5555");
        let cfg = CeBombConfig {
            base_mode: CeBombBaseMode::TwoStageStar1,
            use_star1_fodder: true,
            use_star2_fodder: true,
            use_star3_fodder: false,
            use_exp_fodder: true,
            max_bombs: 1,
            mini_bombs_per_merge: 20,
            max_enhance_rounds: 600,
        };
        let mut op = CeBombOp::new(cfg);
        for step_n in 1..=80u32 {
            let frame = dev.screenshot().expect("screenshot");
            let boxes = if op.in_cooldown() {
                Vec::new()
            } else {
                crate::vision_ocr::ocr_image_logical(&frame)
            };
            let res = op.step(&frame, &boxes, false, &mut dev);
            let (wait_ms, tap, detail, done) = match &res {
                OperationRoundResult::Success { tap, detail, .. } => {
                    (0, *tap, detail.clone(), true)
                }
                OperationRoundResult::Retry {
                    wait_ms,
                    tap,
                    detail,
                } => (*wait_ms, *tap, detail.clone(), false),
                OperationRoundResult::Wait { wait_ms, detail } => {
                    (*wait_ms, None, detail.clone(), false)
                }
                OperationRoundResult::Fail { reason } => (0, None, reason.clone(), true),
            };
            eprintln!(
                "[LIVE #{step_n:03}] phase={:?} stage={:?} lv={}/{} mini={} rounds={} tap={tap:?} | {detail}",
                op.phase(),
                op.stage(),
                op.current_level(),
                op.current_cap(),
                op.mini_bombs_total(),
                op.rounds_done(),
            );
            assert!(
                !matches!(res, OperationRoundResult::Fail { .. }),
                "live run failed: {detail}"
            );
            if op.mini_bombs_total() >= 1 && op.stage() == CeBombStage::SelectBase {
                break;
            }
            if done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(wait_ms.max(250)));
        }
        assert!(
            op.mini_bombs_total() >= 1,
            "expected at least 1 mini-bomb completed, got rounds={}",
            op.rounds_done()
        );
    }
