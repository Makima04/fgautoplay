use super::*;
use crate::vision_ocr::ocr_image;
use std::path::Path;
use image::Rgb;
use fgo_device::DeviceError;

struct DummyDevice {
    taps: Vec<(i32, i32)>,
    swipes: usize,
    swipe_coords: Vec<(i32, i32, i32, i32)>,
}

impl DummyDevice {
    fn new() -> Self {
        Self {
            taps: Vec::new(),
            swipes: 0,
            swipe_coords: Vec::new(),
        }
    }
}

impl DeviceIo for DummyDevice {
    fn screenshot(&mut self) -> Result<RgbImage, DeviceError> {
        Ok(RgbImage::new(1280, 720))
    }
    fn tap(&mut self, lx: i32, ly: i32) -> Result<(), DeviceError> {
        self.taps.push((lx, ly));
        Ok(())
    }
    fn swipe(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, _: u32) -> Result<(), DeviceError> {
        self.swipes += 1;
        self.swipe_coords.push((x1, y1, x2, y2));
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

fn sample_5star_record() -> ServantEnhanceRecord {
    ServantEnhanceRecord {
        id: 2,
        name: "阿尔托莉雅·潘德拉贡".into(),
        class_name: "saber".into(),
        class_cn: "剑士".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![
            EnhanceStageCost {
                qp: 100_000,
                items: vec![EnhanceItemCost {
                    id: 7001,
                    name: "剑阶银棋".into(),
                    amount: 5,
                    pure_prism_buyable: false,
                    unit_pure_prisms: 0,
                }],
            },
            EnhanceStageCost {
                qp: 300_000,
                items: vec![EnhanceItemCost {
                    id: 6503,
                    name: "英雄之证".into(),
                    amount: 15,
                    pure_prism_buyable: true,
                    unit_pure_prisms: 1,
                }],
            },
            EnhanceStageCost::default(),
            EnhanceStageCost::default(),
        ],
        skills: vec![
            EnhanceStageCost {
                qp: 200_000,
                items: vec![EnhanceItemCost {
                    id: 6001,
                    name: "剑之辉石".into(),
                    amount: 5,
                    pure_prism_buyable: false,
                    unit_pure_prisms: 0,
                }],
            },
            EnhanceStageCost {
                qp: 400_000,
                items: vec![EnhanceItemCost {
                    id: 6503,
                    name: "英雄之证".into(),
                    amount: 10,
                    pure_prism_buyable: true,
                    unit_pure_prisms: 1,
                }],
            },
        ],
    }
}

#[test]
fn enhances_4star_clamped_to_lv80_and_never_uses_lore() {
    let rec4 = ServantEnhanceRecord {
        id: 115,
        name: "坂田金时(Rider)".into(),
        class_name: "rider".into(),
        class_cn: "骑兵".into(),
        rarity: 4,
        natural_max_level: 80,
        ascensions: vec![],
        skills: vec![],
    };
    let mut cfg = AutoRaiseConfig {
        servant_id: Some(115),
        target_level: 100,
        target_skills: [10, 10, 10],
        ..AutoRaiseConfig::default()
    };
    cfg.sanitize();
    assert_eq!(cfg.effective_target_level(Some(&rec4)), 80);
    assert_eq!(cfg.effective_target_skills(), [9, 9, 9]);
    assert_eq!(cfg.queue.len(), 1);
    assert_eq!(cfg.queue[0].servant_id, 115);
}

#[test]
fn auto_raise_uses_recommend_select_modal_and_confirm_synthesis() {
    let blank = RgbImage::new(64, 64);
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();

    // 1. Servant selected at Lv.1/25, no embers -> taps `推荐选择`
    let lv1_empty = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("重新选择", 202.0, 17.0, 294.0, 49.0),
        ob("请选择想在强化时使用的卡牌", 388.0, 110.0, 716.0, 141.0),
        ob("推荐选择", 1058.0, 159.0, 1122.0, 181.0),
        ob("1/25", 476.0, 460.0, 570.0, 496.0),
    ];
    let r1 = op.step(&blank, &lv1_empty, false, &mut dev);
    assert!(matches!(r1, OperationRoundResult::Retry { tap: Some((1090, 170)), .. }));
    let _ = op.step(&blank, &lv1_empty, false, &mut dev); // cooldown

    // 2. `推荐素材选择` modal -> taps `执行`
    let modal = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("推荐素材选择", 540.0, 55.0, 740.0, 93.0),
        ob("执行", 794.0, 614.0, 878.0, 652.0),
    ];
    let r2 = op.step(&blank, &modal, false, &mut dev);
    assert!(matches!(r2, OperationRoundResult::Retry { tap: Some((836, 633)), .. }));
    let _ = op.step(&blank, &modal, false, &mut dev); // cooldown

    // 3. Embers populated (left 1/25, right preview 25/25) -> MUST NOT think Lv.25 reached; taps `强化`!
    let populated = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("重新选择", 202.0, 17.0, 294.0, 49.0),
        ob("请点击「强化」按钮", 388.0, 110.0, 616.0, 142.0),
        ob("1/25", 476.0, 460.0, 570.0, 496.0),
        ob("25/25", 902.0, 448.0, 1028.0, 496.0),
        ob("强化", 1096.0, 648.0, 1184.0, 694.0),
    ];
    let r3 = op.step(&blank, &populated, false, &mut dev);
    assert!(matches!(r3, OperationRoundResult::Retry { tap: Some((1140, 671)), .. }));
    assert_eq!(op.current_level(), 1);
    let _ = op.step(&blank, &populated, false, &mut dev); // cooldown

    // 4. Confirm synthesis modal (`是否进行强化合成？`) -> taps `决定`!
    let confirm = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("是否进行强化合成？", 498.0, 518.0, 774.0, 558.0),
        ob("取消", 406.0, 572.0, 484.0, 609.0),
        ob("决定", 794.0, 572.0, 878.0, 610.0),
    ];
    let r4 = op.step(&blank, &confirm, false, &mut dev);
    assert!(matches!(r4, OperationRoundResult::Retry { tap: Some((836, 591)), .. }));
}

#[test]
fn auto_raise_stops_levelup_on_grail_prompt_and_switches_to_skills() {
    let blank = RgbImage::new(64, 64);
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();

    // Grail prompt on ServantEnhance -> NEVER clicks `前往圣杯转临`; switches to UpgradeSkills!
    let grail_screen = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("重新选择", 202.0, 17.0, 294.0, 49.0),
        ob("等級100/100", 396.0, 459.0, 592.0, 497.0),
        ob("前往圣杯转临", 974.0, 544.0, 1130.0, 574.0),
    ];
    let r1 = op.step(&blank, &grail_screen, false, &mut dev);
    assert!(matches!(r1, OperationRoundResult::Retry { tap: None, .. }));
    assert_eq!(op.stage(), AutoRaiseStage::UpgradeSkills);
    assert!(dev.taps.is_empty());

    // On SkillEnhance with horizontal 9/10, 9/10, 9/10 -> Completed!
    let skills_999 = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("等级 9/10", 546.0, 296.0, 650.0, 320.0),
        ob("等级 9/10", 832.0, 296.0, 938.0, 320.0),
        ob("等级 9/10", 1120.0, 296.0, 1226.0, 320.0),
    ];
    let r2 = op.step(&blank, &skills_999, false, &mut dev);
    assert!(matches!(
        r2,
        OperationRoundResult::Success {
            status: "auto_raise_completed",
            ..
        }
    ));
}

#[test]
fn auto_raise_adjusts_pure_prism_quantity_before_exchange() {
    let blank = RgbImage::new(64, 64);
    let mut op = AutoRaiseOp::with_single_record(
        AutoRaiseConfig::default(),
        Some(sample_5star_record()),
    );
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.return_stage = AutoRaiseStage::Ascend;
    op.pending_purchases.push(MaterialGap {
        item_name: "英雄之证".into(),
        needed: 15,
        owned: 12,
        deficit: 3,
        step_deficit: 3,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    });
    let mut dev = DummyDevice::new();

    // Modal opens at qty=1, want=3 -> taps `+` (908, 330)
    let modal_qty1 = vec![
        ob("达•芬奇工房", 948.0, 3.0, 1272.0, 67.0),
        ob("需要 纯净棱镜", 340.0, 387.0, 514.0, 419.0),
        ob("最大", 976.0, 278.0, 1030.0, 304.0),
        ob("100", 968.0, 314.0, 1036.0, 346.0),
        ob("1个", 874.0, 468.0, 932.0, 496.0),
        ob("取消", 434.0, 582.0, 502.0, 618.0),
        ob("交换", 782.0, 582.0, 842.0, 616.0),
    ];
    let r1 = op.step(&blank, &modal_qty1, false, &mut dev);
    assert!(matches!(
        r1,
        OperationRoundResult::Retry {
            tap: Some(SHOP_MODAL_PLUS_POS),
            ..
        }
    ));
    assert_eq!(op.pure_prisms_spent(), 0);

    // Once qty=3 -> taps `交换` (812, 599) and deducts 3 prisms!
    let mut modal_qty3 = modal_qty1.clone();
    modal_qty3[4] = ob("3个", 874.0, 468.0, 932.0, 496.0);
    let r2 = op.step(&blank, &modal_qty3, false, &mut dev);
    assert!(matches!(r2, OperationRoundResult::Retry { tap: Some((812, 599)), .. }));
    assert_eq!(op.pure_prisms_spent(), 3);
    assert!(op.pending_purchases.is_empty());
}

#[test]
fn pure_prism_modal_qty_ocr_miss_waits_or_uses_cost_fallback_and_preserves_halted_stage() {
    let blank = RgbImage::new(64, 64);
    let mut op = AutoRaiseOp::with_single_record(
        AutoRaiseConfig::default(),
        Some(sample_5star_record()),
    );
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.return_stage = AutoRaiseStage::UpgradeSkills;
    op.pending_purchases.push(MaterialGap {
        item_name: "禁断书页".into(),
        needed: 20,
        owned: 0,
        deficit: 20,
        step_deficit: 10,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 2,
    });
    let mut dev = DummyDevice::new();

    // 1. If `20个` is missed in full-frame OCR AND cost row is also missing:
    //    MUST wait passively with ZERO taps (never fabricate cur_qty=1 and slam the slider!).
    let modal_missing_both = vec![
        ob("达•芬奇工房", 948.0, 3.0, 1272.0, 67.0),
        ob("需要 纯净棱镜", 340.0, 387.0, 514.0, 419.0),
        ob("最大", 976.0, 278.0, 1030.0, 304.0),
        ob("100", 968.0, 314.0, 1036.0, 346.0),
        ob("取消", 434.0, 582.0, 502.0, 618.0),
        ob("交换", 782.0, 582.0, 842.0, 616.0),
    ];
    let r_wait = op.step(&blank, &modal_missing_both, false, &mut dev);
    assert!(matches!(
        r_wait,
        OperationRoundResult::Wait { ref detail, .. } if detail.contains("wait_pure_prism_qty_ocr")
    ));
    assert!(dev.taps.is_empty(), "OCR miss must not tap slider or +/-");

    // 2. If `20个` is missed but `需要 纯净棱镜` shows `40个` (unit=2 -> 20):
    //    MUST derive qty=20 and immediately tap `交换`!
    let mut modal_cost_only = modal_missing_both.clone();
    modal_cost_only.push(ob("40个", 874.0, 392.0, 932.0, 420.0));
    let r_ok = op.step(&blank, &modal_cost_only, false, &mut dev);
    assert!(matches!(r_ok, OperationRoundResult::Retry { tap: Some((812, 599)), .. }));
    assert_eq!(op.pure_prisms_spent(), 40);

    // 3. On failure stop, `stage` MUST remain on `BuyPurePrism` (NOT `Done`)!
    let mut op_fail = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    op_fail.stage = AutoRaiseStage::BuyPurePrism;
    let _ = op_fail.finish_with(AutoRaiseStopReason::RetryLimitExceeded {
        detail: "pure_prism_qty_retry_limit(35)".to_string(),
    });
    assert_eq!(op_fail.stage(), AutoRaiseStage::BuyPurePrism);
    assert!(
        op_fail
            .stop_reason()
            .unwrap()
            .summary_cn()
            .contains("白方块兑换数量调节多次未收敛")
    );
}

#[test]
fn auto_raise_queue_processes_multiple_servants_and_skips_blocked() {
    let blank = RgbImage::new(64, 64);
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(2), AutoRaiseTarget::new(115)],
        continue_on_servant_blocked: true,
        ..AutoRaiseConfig::default()
    };
    let rec2 = sample_5star_record();
    let rec115 = ServantEnhanceRecord {
        id: 115,
        name: "坂田金时(Rider)".into(),
        class_name: "rider".into(),
        class_cn: "骑兵".into(),
        rarity: 4,
        natural_max_level: 80,
        ascensions: vec![],
        skills: vec![],
    };
    let mut op = AutoRaiseOp::new(cfg, EnhanceDb::from_records(vec![rec2, rec115]));
    let mut dev = DummyDevice::new();

    // Servant #2 blocked on unbuyable `剑阶银棋` on Ascension -> skips #2 and advances to #115!
    op.stage = AutoRaiseStage::Ascend;
    op.current_cap = 50;
    let asc_blocked = vec![
        ob("灵基再临", 1042.0, 8.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 20.0, 294.0, 46.0),
        ob("Saber", 150.0, 592.0, 246.0, 624.0),
        ob("阿尔托莉雅·潘德拉贡", 120.0, 624.0, 274.0, 644.0),
        ob("所需道具不足", 390.0, 111.0, 542.0, 141.0),
        ob("5", 520.0, 544.0, 548.0, 564.0),
        ob("1", 520.0, 568.0, 548.0, 588.0),
    ];
    let r1 = op.step(&blank, &asc_blocked, false, &mut dev);
    assert!(matches!(r1, OperationRoundResult::Retry { .. }));
    assert_eq!(op.active_servant_id(), Some(115));
    assert_eq!(op.reports().len(), 1);
    assert!(matches!(
        op.reports()[0].outcome,
        ServantRaiseOutcome::BlockedUnbuyable { .. }
    ));
}

#[test]
fn select_servant_applies_filter_picks_candidate_and_verifies_saint_graph() {
    let blank = RgbImage::new(64, 64);
    let castoria = ServantEnhanceRecord {
        id: 284,
        name: "阿尔托莉雅·卡斯特".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    };
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(284)],
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::new(cfg, EnhanceDb::from_records(vec![castoria]));
    let mut dev = DummyDevice::new();

    // 1. On empty ServantEnhance -> transitions to SelectServant.
    let empty_enhance = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("点击选择", 138.0, 516.0, 256.0, 552.0),
        ob("请先选择想要强化的从者", 674.0, 270.0, 980.0, 302.0),
        ob("强化所需量子", 546.0, 636.0, 678.0, 662.0),
    ];
    let _ = op.step(&blank, &empty_enhance, false, &mut dev);
    assert_eq!(op.stage(), AutoRaiseStage::SelectServant);

    // 2. Opens picker by tapping left empty card `(190, 380)`.
    let r = op.step(&blank, &empty_enhance, false, &mut dev);
    assert!(matches!(r, OperationRoundResult::Retry { tap: Some(ENHANCE_EMPTY_CARD_POS), .. }));
    let _ = op.step(&blank, &empty_enhance, false, &mut dev); // cooldown

    // 3. On picker -> taps `筛选` `(971, 131)`.
    let picker_screen = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("持有从者：", 64.0, 111.0, 170.0, 145.0),
        ob("筛选", 940.0, 116.0, 1002.0, 146.0),
        ob("等级顺序", 1078.0, 116.0, 1172.0, 142.0),
    ];
    let r = op.step(&blank, &picker_screen, false, &mut dev);
    assert!(matches!(r, OperationRoundResult::Retry { tap: Some((971, 131)), .. }));
    let _ = op.step(&blank, &picker_screen, false, &mut dev); // cooldown

    // 4. Filter modal -> reset -> ★5 -> 魔术师 -> 决定
    let filter_modal = vec![
        ob("筛选设定", 574.0, 49.0, 704.0, 87.0),
        ob("回到初始设定", 134.0, 622.0, 316.0, 654.0),
        ob("决定", 1024.0, 622.0, 1086.0, 654.0),
    ];
    let r_reset = op.step(&blank, &filter_modal, false, &mut dev);
    assert!(matches!(r_reset, OperationRoundResult::Retry { tap: Some((225, 638)), .. }));
    let _ = op.step(&blank, &filter_modal, false, &mut dev);

    let r_rar = op.step(&blank, &filter_modal, false, &mut dev);
    assert!(matches!(r_rar, OperationRoundResult::Retry { tap: Some((266, 245)), .. }));
    let _ = op.step(&blank, &filter_modal, false, &mut dev);

    let r_cls = op.step(&blank, &filter_modal, false, &mut dev);
    assert!(matches!(r_cls, OperationRoundResult::Retry { tap: Some((1017, 401)), .. }));
    let _ = op.step(&blank, &filter_modal, false, &mut dev);

    let r_ok = op.step(&blank, &filter_modal, false, &mut dev);
    assert!(matches!(r_ok, OperationRoundResult::Retry { tap: Some((1055, 638)), .. }));
    let _ = op.step(&blank, &filter_modal, false, &mut dev);

    // 5. Back on picker with filtered Castoria at slot (r0,c0) -> scroll top -> pick slot (r0,c0)
    let mut picker_img = RgbImage::new(1280, 720);
    // Paint slot (r0,c0) bright enough to register occupied alongside OCR `等级90/90`.
    for y in 220..360 {
        for x in 96..220 {
            picker_img.put_pixel(x, y, Rgb([210, 160, 180]));
        }
    }
    let filtered_picker = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("持有从者：", 64.0, 111.0, 170.0, 145.0),
        ob("等级90/90", 112.0, 206.0, 234.0, 228.0),
    ];
    let r_top = op.step(&picker_img, &filtered_picker, false, &mut dev);
    assert!(matches!(r_top, OperationRoundResult::Retry { tap: Some(PICKER5_SCROLLBAR_TOP_POS), .. }));
    let _ = op.step(&picker_img, &filtered_picker, false, &mut dev);

    let r_pick = op.step(&picker_img, &filtered_picker, false, &mut dev);
    assert!(matches!(r_pick, OperationRoundResult::Retry { tap: Some((159, 286)), .. }));
    let _ = op.step(&picker_img, &filtered_picker, false, &mut dev);

    // 6. Lands on ServantEnhance with Castoria Saint Graph -> verified -> transitions to LevelUp!
    let selected_castoria = vec![
        ob("从者强化", 1036.0, 7.0, 1266.0, 65.0),
        ob("重新选择", 204.0, 18.0, 294.0, 46.0),
        ob("Caster", 150.0, 592.0, 246.0, 620.0),
        ob("阿尔托莉雅·卡斯特", 110.0, 624.0, 280.0, 644.0),
        ob("强化所需量子", 546.0, 636.0, 678.0, 662.0),
    ];
    let r_ver = op.step(&blank, &selected_castoria, false, &mut dev);
    assert!(matches!(r_ver, OperationRoundResult::Retry { tap: None, .. }));
    assert_eq!(op.stage(), AutoRaiseStage::LevelUp);
}

#[cfg(target_os = "macos")]
#[test]
fn parses_real_level_skills_materials_and_shop_ocr() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise");
    let db_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../data/enhance_materials_cn.json");
    if !dir.is_dir() || !db_path.is_file() {
        return;
    }
    let db = EnhanceDb::load(&db_path);
    assert!(db.len() >= 440);
    assert_eq!(db.get(284).unwrap().class_cn, "魔术师");

    // 1. 05_embers_populated.png: left Lv.1/25 vs right preview Lv.25/25 -> MUST return (1, 25)!
    let img05 = image::open(dir.join("05_embers_populated.png")).unwrap().to_rgb8();
    let boxes05 = ocr_image(&img05);
    assert_eq!(parse_left_level_pair(&boxes05), Some((1, 25)));

    // 2. 13_skill_enhance_selected.png (Salter): horizontal [Some(2), Some(1), None]!
    let img13 = image::open(dir.join("13_skill_enhance_selected.png")).unwrap().to_rgb8();
    let boxes13 = ocr_image(&img13);
    assert_eq!(parse_skill_levels_horizontal(&boxes13), [Some(2), Some(1), None]);

    // 3. 15_skill_missing_materials.png (Ciel Skill 2 Lv.5->6): horizontal [Some(10), Some(5), Some(2)],
    //    slot 0 (`剑之秘石`) sufficient (red=0), slot 1 (`暗之秘石`) shortage (red>=80)!
    let img15 = image::open(dir.join("15_skill_missing_materials.png")).unwrap().to_rgb8();
    let boxes15 = ocr_image(&img15);
    assert_eq!(parse_skill_levels_horizontal(&boxes15), [Some(10), Some(5), Some(2)]);
    let ciel_cost = db.get(418).unwrap().skill_cost(5);
    let gaps15 = detect_stage_material_gaps(&img15, &boxes15, ciel_cost);
    assert_eq!(gaps15.len(), 1, "expected exactly 1 shortage on Ciel S2, got {gaps15:?}");
    assert_eq!(gaps15[0].item_name, "暗之秘石");
    assert_eq!(gaps15[0].needed, 5);
    assert_eq!(gaps15[0].owned, 0);
    assert_eq!(gaps15[0].deficit, 5);
    assert!(gaps15[0].buyable_with_pure_prism);
    assert_eq!(gaps15[0].unit_pure_prisms, 3);

    // 4. 08_ascension_screen.png (Salter Asc 2->3): all 3 materials sufficient -> 0 gaps!
    let img08 = image::open(dir.join("08_ascension_screen.png")).unwrap().to_rgb8();
    let boxes08 = ocr_image(&img08);
    assert_eq!(parse_ascension_level_pair(&boxes08), Some((60, 60)));
    let salter_asc = db.get(3).unwrap().ascension_cost(2);
    let gaps08 = detect_stage_material_gaps(&img08, &boxes08, salter_asc);
    assert!(gaps08.is_empty(), "expected 0 gaps on 08_ascension, got {gaps08:?}");

    // 5. 18_pure_prism_shop.png: balance=427, finds `英雄之证`, `祸骨` (dark-outline ROI!), `龙之牙`, stock=100!
    let img18 = image::open(dir.join("18_pure_prism_shop.png")).unwrap().to_rgb8();
    let boxes18 = ocr_image(&img18);
    assert_eq!(parse_pure_prism_balance(&boxes18), Some(427));
    let (y_proof, _) = find_shop_item_row(&img18, &boxes18, "英雄之证").expect("find 英雄之证");
    assert_eq!(y_proof, 120);
    assert_eq!(parse_shop_row_stock(&boxes18, y_proof as f64), Some(100));
    let (y_bone, _) = find_shop_item_row(&img18, &boxes18, "祸骨").expect("find 祸骨 via ROI");
    assert_eq!(y_bone, 320);
    assert_eq!(parse_shop_row_stock(&boxes18, y_bone as f64), Some(100));

    // 6. 19_pure_prism_modal.png: qty=1, max=100!
    let img19 = image::open(dir.join("19_pure_prism_modal.png")).unwrap().to_rgb8();
    let boxes19 = ocr_image(&img19);
    assert_eq!(parse_pure_prism_modal_qty(&boxes19), Some(1));
    assert_eq!(parse_pure_prism_modal_max(&boxes19), Some(100));

    // 7. 28_skill_level_up_banner.png & 34_skill_level_up_castoria_s3.png:
    //    MUST dismiss `技能 等级提升 / 请点击游戏界面` with a neutral tap even in `Idle`
    //    (never fall into GotoScreenOp timeout!).
    for banner_file in [
        "28_skill_level_up_banner.png",
        "34_skill_level_up_castoria_s3.png",
    ] {
        let pb = dir.join(banner_file);
        if pb.is_file() {
            let imgb = image::open(&pb).unwrap().to_rgb8();
            let boxesb = ocr_image(&imgb);
            let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
            op.stage = AutoRaiseStage::UpgradeSkills;
            op.anim_state = EnhanceAnimState::Idle;
            let mut dev = DummyDevice::new();
            let res = op.step(&imgb, &boxesb, false, &mut dev);
            assert!(
                matches!(res, OperationRoundResult::Wait { ref detail, .. } if detail == "tap_dismiss_skill_level_up_banner"),
                "expected tap_dismiss_skill_level_up_banner on {banner_file}, got {res:?}"
            );
            assert_eq!(dev.taps, vec![(640, 360)]);
        }
    }

    // 8. 33_red_gem_false_shortage.png (Castoria S3 Lv.3->4, red ruby `术之魔石` 33/5):
    //    MUST return 0 gaps AND `is_material_slot_text_red` MUST be false even if banner/OCR is stripped!
    let p33 = dir.join("33_red_gem_false_shortage.png");
    if p33.is_file() {
        let img33 = image::open(&p33).unwrap().to_rgb8();
        let boxes33 = ocr_image(&img33);
        assert!(
            !is_material_slot_text_red(&img33, MATERIAL_SLOT_X0[0]),
            "sufficient red ruby 术之魔石 must not trigger red-text shortage polarity"
        );
        assert!(
            !is_material_slot_text_red(&img15, MATERIAL_SLOT_X0[0]),
            "sufficient slot0 on 15_skill_missing_materials must be false"
        );
        assert!(
            is_material_slot_text_red(&img15, MATERIAL_SLOT_X0[1]),
            "real shortage slot1 on 15_skill_missing_materials must be true"
        );
        let castoria_s3_cost = db.get(284).unwrap().skill_cost(3);
        let gaps33 = detect_stage_material_gaps(&img33, &boxes33, castoria_s3_cost);
        assert!(
            gaps33.is_empty(),
            "expected 0 gaps on 33_red_gem_false_shortage.png (术之魔石 33/5), got {gaps33:?}"
        );
        // Even with the `请点击「强化」按钮` banner stripped, OCR owned=33 >= 5 + red/white polarity still yield 0 gaps!
        let boxes33_no_banner: Vec<OcrBox> = boxes33
            .into_iter()
            .filter(|b| !b.text.contains("强化") || b.cy() < 100.0)
            .collect();
        let gaps33_nb = detect_stage_material_gaps(&img33, &boxes33_no_banner, castoria_s3_cost);
        assert!(
            gaps33_nb.is_empty(),
            "expected 0 gaps even without ready banner on 33_red_gem_false_shortage.png, got {gaps33_nb:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires live ADB device at 127.0.0.1:5555; performs non-destructive Dex scan + multi-servant filtered selection"]
fn live_device_dex_scan_and_filtered_selection_e2e() {
    use std::thread;
    use std::time::Duration;
    use fgo_device::AdbDevice;
    use crate::formation::RosterCache;
    use crate::roster_scanner::scan_servant_dex;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut adb = AdbDevice::new("127.0.0.1:5555", Some(&root));
    adb.connect().expect("adb connect 127.0.0.1:5555");

    let roster_path = root.join("config").join("roster.json");
    let dex_faces_dir = root.join("config").join("dex_faces");
    let mut roster = RosterCache::load(&roster_path);

    // Calibrate viewport on first screenshot before issuing any taps.
    let _ = adb.screenshot().expect("initial screenshot for viewport calibration");
    // Close any leftover filter modal (`取消`) if open.
    let _ = adb.tap(819, 638);
    thread::sleep(Duration::from_millis(800));

    // Phase 1: Skip re-running full 459-servant Dex scan if already saved with >= 100 entries,
    // or run a fresh scan from scratch when empty.
    let mut dex_ids = roster.dex_servants("default").to_vec();
    if dex_ids.len() < 100 {
        let dex_res = scan_servant_dex(
            &mut adb,
            &mut roster,
            "default",
            Some(&dex_faces_dir),
            65,
            420,
            None,
            |msg| println!("[LIVE_DEX] {msg}"),
        )
        .expect("live dex scan should succeed");
        roster.save(&roster_path).expect("save roster.json");
        dex_ids = dex_res.owned_ids;
    }
    assert!(dex_ids.contains(&284), "Castoria #284 should be in Dex");
    assert!(dex_ids.contains(&3), "Saber Alter #3 should be in Dex");

    // Phase 2: Non-destructive live multi-servant filtered auto-selection:
    // #284 Castoria (5★ Caster), #3 Saber Alter (4★ Saber), #418 Ciel (5★ MoonCancer),
    // with target_level=1, target_skills=[1,1,1] so it verifies selection & completes with ZERO spending!
    let db = EnhanceDb::load(&root.join("data").join("enhance_materials_cn.json"));
    let cfg = AutoRaiseConfig {
        queue: vec![
            AutoRaiseTarget::new(284),
            AutoRaiseTarget::new(3),
            AutoRaiseTarget::new(418),
        ],
        target_level: 1,
        target_skills: [1, 1, 1],
        auto_buy_pure_prism: false,
        max_pure_prisms: 0,
        continue_on_servant_blocked: true,
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::new(cfg, db)
        .with_face_dirs(Some(dex_faces_dir), Some(root.join("assets/cn")));

    for tick in 1..=90 {
        let frame = adb.screenshot().expect("screenshot");
        let boxes = ocr_image(&frame);
        let res = op.step(&frame, &boxes, false, &mut adb);
        println!(
            "[LIVE_AR{:02}] stage={} active={} | {:?}",
            tick,
            op.stage().label(),
            op.active_servant_name(),
            res
        );
        match res {
            OperationRoundResult::Success { .. } => break,
            OperationRoundResult::Fail { reason } => panic!("live auto-select failed: {reason}"),
            OperationRoundResult::Retry { wait_ms, .. }
            | OperationRoundResult::Wait { wait_ms, .. } => {
                thread::sleep(Duration::from_millis(wait_ms.max(400)));
            }
        }
    }
    assert!(
        op.stop_reason().is_some_and(|r| r.is_completed()),
        "expected multi-servant selection to complete cleanly, stop={:?}",
        op.stop_reason()
    );
    assert_eq!(op.reports().len(), 3);
    for r in op.reports() {
        println!("[LIVE_REPORT] {}", r.compact_cn());
        assert!(matches!(r.outcome, ServantRaiseOutcome::Completed));
    }

    // Clean up: reset picker filter to default and return to EnhanceMenu so the user's UI is tidy.
    let _ = adb.tap(248, 45);
    thread::sleep(Duration::from_millis(1200));
    let _ = adb.tap(971, 131);
    thread::sleep(Duration::from_millis(900));
    let _ = adb.tap(225, 638);
    thread::sleep(Duration::from_millis(600));
    let _ = adb.tap(1055, 638);
    thread::sleep(Duration::from_millis(900));
    let _ = adb.tap(100, 45);
    thread::sleep(Duration::from_millis(900));
    let _ = adb.tap(100, 45);
}

#[test]
fn batch_gap_merges_future_skill_needs_and_respects_budget_fallback() {
    let db_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../data/enhance_materials_cn.json");
    let db = EnhanceDb::load(&db_path);
    let castoria = db.get(284).expect("Castoria #284 in enhance_materials_cn.json").clone();

    // Castoria S9-8-3 -> 9-9-9: on S2 8->9 missing `煌星碎片` (need 10, own 0).
    // S3 8->9 also needs 10 `煌星碎片`, so batch expansion MUST merge to needed=20, deficit=20, step_deficit=10!
    let mut gaps = vec![MaterialGap {
        item_name: "煌星碎片".into(),
        needed: 10,
        owned: 0,
        deficit: 10,
        step_deficit: 10,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 3,
    }];
    expand_gaps_for_remaining_stages(
        &castoria,
        AutoRaiseStage::UpgradeSkills,
        90,
        90,
        [Some(9), Some(8), Some(3)],
        [9, 9, 9],
        &mut gaps,
    );
    assert_eq!(gaps[0].needed, 20);
    assert_eq!(gaps[0].deficit, 20);
    assert_eq!(gaps[0].step_deficit, 10);

    // If S3 is locked (`None`), MUST NOT over-buy S3's future materials!
    let mut gaps_locked = vec![MaterialGap {
        item_name: "煌星碎片".into(),
        needed: 10,
        owned: 0,
        deficit: 10,
        step_deficit: 10,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 3,
    }];
    expand_gaps_for_remaining_stages(
        &castoria,
        AutoRaiseStage::UpgradeSkills,
        90,
        90,
        [Some(9), Some(8), None],
        [9, 9, 9],
        &mut gaps_locked,
    );
    assert_eq!(gaps_locked[0].deficit, 10);

    // Budget = 200 -> full batch of 20 (60 prisms).
    let make_op = |max_prisms: u32| {
        let cfg = AutoRaiseConfig {
            queue: vec![AutoRaiseTarget::new(284)],
            target_level: 90,
            target_skills: [9, 9, 9],
            auto_buy_pure_prism: true,
            max_pure_prisms: max_prisms,
            ..AutoRaiseConfig::default()
        };
        let mut op = AutoRaiseOp::new(cfg, EnhanceDb::from_records(vec![castoria.clone()]));
        op.observed_skills = [Some(9), Some(8), Some(3)];
        op.current_skills = [9, 8, 3];
        op
    };
    let raw_step_gap = vec![MaterialGap {
        item_name: "煌星碎片".into(),
        needed: 10,
        owned: 0,
        deficit: 10,
        step_deficit: 10,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 3,
    }];

    let mut op_full = make_op(200);
    let r_full = op_full.handle_material_gaps(
        "技能强化",
        raw_step_gap.clone(),
        AutoRaiseStage::UpgradeSkills,
    );
    assert!(matches!(r_full, OperationRoundResult::Retry { .. }));
    assert_eq!(op_full.stage(), AutoRaiseStage::BuyPurePrism);
    assert_eq!(op_full.pending_purchases[0].deficit, 20);
    assert_eq!(op_full.pending_purchases[0].step_deficit, 10);
    assert!(op_full.try_direct_source_jump);

    // Budget = 45 (enough for current step 10*3=30, less than full batch 60) ->
    // MUST gracefully clamp to max affordable 15 (cost 45 <= 45) instead of halting!
    let mut op_partial = make_op(45);
    let r_partial = op_partial.handle_material_gaps(
        "技能强化",
        raw_step_gap.clone(),
        AutoRaiseStage::UpgradeSkills,
    );
    assert!(matches!(r_partial, OperationRoundResult::Retry { .. }));
    assert_eq!(op_partial.stage(), AutoRaiseStage::BuyPurePrism);
    assert_eq!(op_partial.pending_purchases[0].deficit, 15);
    assert_eq!(op_partial.pending_purchases[0].total_pure_prisms(), 45);

    // Budget = 30 (exact current step cost) -> clamps cleanly to step_deficit=10!
    let mut op_exact = make_op(30);
    let _ = op_exact.handle_material_gaps(
        "技能强化",
        raw_step_gap.clone(),
        AutoRaiseStage::UpgradeSkills,
    );
    assert_eq!(op_exact.stage(), AutoRaiseStage::BuyPurePrism);
    assert_eq!(op_exact.pending_purchases[0].deficit, 10);

    // Budget = 20 (< current step cost 30) -> halts with PurePrismBudgetExceeded!
    let mut op_low = make_op(20);
    let r_low = op_low.handle_material_gaps(
        "技能强化",
        raw_step_gap,
        AutoRaiseStage::UpgradeSkills,
    );
    assert!(matches!(r_low, OperationRoundResult::Fail { .. }));
    assert!(matches!(
        op_low.stop_reason(),
        Some(AutoRaiseStopReason::PurePrismBudgetExceeded { next_cost: 30, .. })
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn direct_source_jump_matches_real_pure_prism_source_card_and_skips_sufficient_item() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise");
    let p30 = dir.join("30_sources_initial.png");
    let p32 = dir.join("32_sources_shortage_prism.png");
    if !p30.is_file() || !p32.is_file() {
        return;
    }

    // The initial screen shows the first prism card for 真理之卵 (31 owned).
    // The requested shortage is the next item, so the first row must be skipped.
    let img30 = image::open(&p30).unwrap().to_rgb8();
    let boxes30 = ocr_image(&img30);
    assert_eq!(ocr_shop::find_visible_pure_prism_source_cards(&img30, &boxes30).len(), 1);

    // 2. Real 32_sources_shortage_prism.png (`通过「純净檯镜兑换亅获得`):
    //    MUST match and tap inside the bright white Pure Prism teleport card!
    let img32 = image::open(&p32).unwrap().to_rgb8();
    let boxes32 = ocr_image(&img32);
    let cards32 = ocr_shop::find_visible_pure_prism_source_cards(&img32, &boxes32);
    assert_eq!(cards32.len(), 1, "32_sources_shortage_prism must detect 1 Pure Prism card");
    let tap32 = cards32[0].0;
    assert_eq!(tap32.0, 700);
    assert!(
        (280..=350).contains(&tap32.1),
        "expected tap inside white card y[280..350], got {tap32:?}"
    );

    // 3. End-to-end FSM flow: SkillEnhance -> tap `主要获取来源` -> scroll on 30 -> tap on 32 ->
    //    arrive in PurePrismShop with offset `煌星碎片` -> select immediately with 0 shop scrolls!
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.return_stage = AutoRaiseStage::UpgradeSkills;
    op.try_direct_source_jump = true;
    op.source_jump_target_prism_ordinals = vec![1];
    op.pending_purchases.push(MaterialGap {
        item_name: "煌星碎片".into(),
        needed: 20,
        owned: 0,
        deficit: 20,
        step_deficit: 10,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 3,
    });

    let skill_screen = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("持有技能", 405.0, 160.0, 528.0, 187.0),
        ob("主要获取来源", 686.0, 387.0, 812.0, 413.0),
        ob("所需道具不足", 390.0, 111.0, 542.0, 141.0),
    ];
    let blank = RgbImage::new(64, 64);
    let r_open = op.step(&blank, &skill_screen, false, &mut dev);
    assert!(matches!(
        r_open,
        OperationRoundResult::Retry {
            tap: Some((749, 400)),
            ref detail,
            ..
        } if detail == "open_material_sources"
    ));
    let _ = op.step(&blank, &skill_screen, false, &mut dev); // cooldown

    // Modal opens on 30_sources_initial.png -> MUST scroll down (NOT close modal, NOT click 真理之卵!).
    let r_scroll = op.step(&img30, &boxes30, false, &mut dev);
    assert!(
        matches!(r_scroll, OperationRoundResult::Retry { tap: None, ref detail, .. } if detail.starts_with("scroll_sources_modal")),
        "expected scroll_sources_modal on 30_sources_initial.png, got {r_scroll:?}"
    );
    assert_eq!(dev.swipes, 1);
    let _ = op.step(&img30, &boxes30, false, &mut dev); // cooldown

    // Scrolled to 32_sources_shortage_prism.png -> taps `通过「纯净棱镜兑换」获得`!
    let r_jump = op.step(&img32, &boxes32, false, &mut dev);
    assert!(
        matches!(r_jump, OperationRoundResult::Retry { tap: Some(pt), ref detail, .. } if pt == tap32 && detail == "tap_pure_prism_source_jump"),
        "expected tap_pure_prism_source_jump on 32_sources_shortage_prism.png, got {r_jump:?}"
    );
    let _ = op.step(&img32, &boxes32, false, &mut dev); // cooldown

    // Lands directly in PurePrismShop with `煌星碎片` offset at y≈178 -> selects immediately with 0 shop scrolls!
    let swipes_before_shop = dev.swipes;
    let shop_teleported = vec![
        ob("达·芬奇工房", 948.0, 3.0, 1272.0, 67.0),
        ob("关闭", 60.0, 25.0, 140.0, 60.0),
        ob("所持数", 120.0, 585.0, 210.0, 615.0),
        ob("397", 210.0, 646.0, 270.0, 668.0),
        ob("煌星碎片", 735.0, 162.0, 845.0, 194.0),
        ob("兑换【技能强化&灵基再临素材】", 735.0, 210.0, 1020.0, 232.0),
        ob("89次", 920.0, 275.0, 995.0, 303.0),
        ob("菜单", 1140.0, 635.0, 1235.0, 675.0),
    ];
    let r_shop = op.step(&blank, &shop_teleported, false, &mut dev);
    assert!(
        matches!(r_shop, OperationRoundResult::Retry { tap: Some(_), ref detail, .. } if detail == "select_pure_prism_item"),
        "expected immediate select_pure_prism_item after teleport, got {r_shop:?}"
    );
    assert_eq!(dev.swipes, swipes_before_shop, "expected 0 shop scrolls after teleport");
    assert!(!op.try_direct_source_jump);
}

#[test]
fn select_servant_skips_redundant_filter_when_returning_for_same_servant() {
    let blank = RgbImage::new(64, 64);
    let castoria = ServantEnhanceRecord {
        id: 284,
        name: "阿尔托莉雅·卡斯特".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    };
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(284)],
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::new(cfg, EnhanceDb::from_records(vec![castoria]));
    let mut dev = DummyDevice::new();

    // Prepare synthetic occupied picker image at slot (r0, c0).
    let mut picker_img = RgbImage::new(1280, 720);
    for y in 220..360 {
        for x in 96..220 {
            picker_img.put_pixel(x, y, Rgb([210, 160, 180]));
        }
    }
    let empty_skill = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("点击选择", 138.0, 516.0, 256.0, 552.0),
        ob("请先选择想要强化的从者", 674.0, 270.0, 980.0, 302.0),
        ob("强化所需量子", 546.0, 636.0, 678.0, 662.0),
    ];
    let skill_picker = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("持有从者：", 64.0, 111.0, 170.0, 145.0),
        ob("筛选", 940.0, 116.0, 1002.0, 146.0),
        ob("等级90/90", 112.0, 206.0, 234.0, 228.0),
    ];
    let filter_modal = vec![
        ob("筛选设定", 574.0, 49.0, 704.0, 87.0),
        ob("回到初始设定", 134.0, 622.0, 316.0, 654.0),
        ob("决定", 1024.0, 622.0, 1086.0, 654.0),
    ];
    let selected_castoria = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 18.0, 294.0, 46.0),
        ob("Caster", 150.0, 592.0, 246.0, 620.0),
        ob("阿尔托莉雅·卡斯特", 110.0, 624.0, 280.0, 644.0),
        ob("强化所需量子", 546.0, 636.0, 678.0, 662.0),
    ];

    // --- Pass 1: First entry to SkillEnhancePicker applies filter and caches `(5, "caster")` ---
    op.stage = AutoRaiseStage::UpgradeSkills;
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // -> SelectServant
    assert_eq!(op.stage(), AutoRaiseStage::SelectServant);
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // open picker
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // cooldown
    let r_filter = op.step(&picker_img, &skill_picker, false, &mut dev);
    assert!(matches!(r_filter, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_picker_filter"));
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev);
    for _ in 0..4 {
        let _ = op.step(&blank, &filter_modal, false, &mut dev); // reset -> 5* -> caster -> confirm
        let _ = op.step(&blank, &filter_modal, false, &mut dev); // cooldown
    }
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev); // scroll top
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev);
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev); // pick slot 0
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev);
    let _ = op.step(&blank, &selected_castoria, false, &mut dev); // verify -> UpgradeSkills
    assert_eq!(op.stage(), AutoRaiseStage::UpgradeSkills);

    // --- Pass 2: Returning to SkillEnhance after Pure Prism shop skips ALL filter taps! ---
    dev.taps.clear();
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // -> SelectServant (cache hit!)
    assert_eq!(op.stage(), AutoRaiseStage::SelectServant);
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // open picker
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // cooldown

    // Next step on SkillEnhancePicker MUST skip `筛选` and go straight to `picker_scroll_top`!
    let r_top = op.step(&picker_img, &skill_picker, false, &mut dev);
    assert!(
        matches!(r_top, OperationRoundResult::Retry { tap: Some(PICKER5_SCROLLBAR_TOP_POS), ref detail, .. } if detail == "picker_scroll_top"),
        "expected cached filter skip straight to picker_scroll_top, got {r_top:?}"
    );
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev); // cooldown
    let r_pick = op.step(&picker_img, &skill_picker, false, &mut dev);
    assert!(matches!(r_pick, OperationRoundResult::Retry { tap: Some((159, 286)), .. }));
    let _ = op.step(&picker_img, &skill_picker, false, &mut dev);
    let _ = op.step(&blank, &selected_castoria, false, &mut dev);
    assert_eq!(op.stage(), AutoRaiseStage::UpgradeSkills);
    assert!(
        !dev.taps.contains(&PICKER_FILTER_BTN_POS) && !dev.taps.contains(&FILTER_RESET_POS),
        "cached pass must NOT tap 筛选 or 回到初始设定, taps={:?}",
        dev.taps
    );

    // --- Pass 3: Drift recovery — if cached picker has 0 candidates, MUST re-apply filter once! ---
    let empty_picker_img = RgbImage::new(1280, 720);
    let empty_skill_picker = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("持有从者：", 64.0, 111.0, 170.0, 145.0),
        ob("筛选", 940.0, 116.0, 1002.0, 146.0),
    ];
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // -> SelectServant (cache hit)
    let _ = op.step(&blank, &empty_skill, false, &mut dev); // open picker
    let _ = op.step(&blank, &empty_skill, false, &mut dev);
    let _ = op.step(&empty_picker_img, &empty_skill_picker, false, &mut dev); // scroll top
    let _ = op.step(&empty_picker_img, &empty_skill_picker, false, &mut dev);
    let r_recover = op.step(&empty_picker_img, &empty_skill_picker, false, &mut dev);
    assert!(
        matches!(r_recover, OperationRoundResult::Retry { tap: Some((971, 131)), ref detail, .. } if detail == "reapply_stale_cached_filter"),
        "expected drift recovery to reopen 筛选, got {r_recover:?}"
    );
    assert_eq!(op.stage(), AutoRaiseStage::SelectServant);
    assert!(op.stop_reason().is_none());
}

#[test]
fn master_mission_progress_toast_does_not_hijack_skill_enhance_screen() {
    let skill_with_toast = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("返回强化菜单", 66.0, 22.0, 152.0, 68.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("将3个技能升到9级或以上", 355.0, 20.0, 600.0, 46.0),
        ob("御主任务", 318.0, 48.0, 382.0, 68.0),
        ob("额外", 322.0, 68.0, 368.0, 86.0),
        ob("2/3", 386.0, 56.0, 430.0, 82.0),
        ob("持有技能", 405.0, 160.0, 528.0, 187.0),
        ob("等级 9/10", 546.0, 296.0, 650.0, 320.0),
    ];
    assert_eq!(
        classify_nav_screen(&skill_with_toast),
        Some(NavScreen::SkillEnhance),
        "transient top Master Mission toast must not override SkillEnhance classification"
    );
}

#[test]
fn upgrade_skills_post_confirm_connecting_race_survives_and_skips_anim() {
    let mut cfg = AutoRaiseConfig::default();
    cfg.target_level = 90;
    cfg.target_skills = [9, 9, 9];
    let mut op = AutoRaiseOp::with_single_record(cfg, None);
    op.stage = AutoRaiseStage::UpgradeSkills;
    op.current_level = 90;
    op.current_cap = 90;
    op.level_observed = true;

    let blank = RgbImage::new(1280, 720);
    let mut dev = DummyDevice::new();

    let skill_screen = |s3_lv: u8, extra: Option<&str>| {
        let mut v = vec![
            ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
            ob("返回强化菜单", 66.0, 22.0, 152.0, 68.0),
            ob("重新选择", 204.0, 20.0, 294.0, 48.0),
            ob("从者", 220.0, 48.0, 278.0, 72.0),
            ob("请点击「强化」按钮", 332.0, 120.0, 504.0, 148.0),
            ob("持有技能", 374.0, 165.0, 468.0, 192.0),
            ob("等级 9/10", 545.0, 290.0, 645.0, 320.0),
            ob("等级 9/10", 835.0, 290.0, 935.0, 320.0),
            ob(&format!("等级 {s3_lv}/10"), 1125.0, 290.0, 1225.0, 320.0),
            ob("强化", 1100.0, 650.0, 1180.0, 690.0),
        ];
        if let Some(ex) = extra {
            v.push(ob(ex, 1080.0, 680.0, 1250.0, 710.0));
        }
        v
    };
    let confirm_modal = vec![
        ob("是否进行技能强化？", 480.0, 200.0, 780.0, 240.0),
        ob("决定", 810.0, 575.0, 865.0, 610.0),
    ];
    let banner_screen = vec![
        ob("技能 等级提升", 453.0, 140.0, 1050.0, 232.0),
        ob("SKILL LEVEL UP", 673.0, 247.0, 982.0, 279.0),
        ob("请点击游戏界面", 507.0, 653.0, 773.0, 694.0),
    ];

    // 1. Select Skill 3, tap `强化`, confirm `决定`.
    let r_sel = op.step(&blank, &skill_screen(3, None), false, &mut dev);
    assert!(matches!(r_sel, OperationRoundResult::Retry { ref detail, .. } if detail == "select_skill_slot"));
    let _ = op.step(&blank, &skill_screen(3, None), false, &mut dev); // cooldown
    let r_exec = op.step(&blank, &skill_screen(3, None), false, &mut dev);
    assert!(matches!(r_exec, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_execute_skill_enhance"));
    let _ = op.step(&blank, &skill_screen(3, None), false, &mut dev); // cooldown
    let r_conf = op.step(&blank, &confirm_modal, false, &mut dev);
    assert!(matches!(r_conf, OperationRoundResult::Retry { ref detail, .. } if detail == "confirm_skill_enhance"));
    let _ = op.step(&blank, &skill_screen(3, None), false, &mut dev); // cooldown

    // 2. Repro exact `[AR055]` connecting race: 2 lingering SkillEnhance(9-9-3) frames
    //    (both without and with `Connecting`) MUST wait passively with ZERO taps!
    dev.taps.clear();
    let r_lag1 = op.step(&blank, &skill_screen(3, None), false, &mut dev);
    assert!(
        matches!(r_lag1, OperationRoundResult::Wait { wait_ms: 450, ref detail } if detail.starts_with("wait_post_confirm_anim")),
        "lingering post-confirm SkillEnhance frame must wait passively, got {r_lag1:?}"
    );
    let r_lag2 = op.step(&blank, &skill_screen(3, Some("Connecting...")), false, &mut dev);
    assert!(
        matches!(r_lag2, OperationRoundResult::Wait { wait_ms: 600, ref detail } if detail.starts_with("wait_post_confirm_anim")),
        "Connecting frame must wait passively with 600ms, got {r_lag2:?}"
    );
    assert!(dev.taps.is_empty(), "must NOT misclick during PendingStart: {:?}", dev.taps);

    // 3. 12 blank cutscene frames (> GotoScreenOp's 10-tick unknown limit!) MUST fast-forward cleanly!
    for i in 0..12 {
        let r_anim = op.step(&blank, &[], false, &mut dev);
        assert!(
            matches!(r_anim, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_skill_anim")),
            "cutscene frame {i} must fast-forward via skip_skill_anim, got {r_anim:?}"
        );
    }
    assert!(op.stop_reason().is_none(), "must NOT fail with goto_SKILL_ENHANCE_unknown_screen");
    assert_eq!(dev.taps.len(), 12);

    // 4. `技能 等级提升 / 请点击游戏界面` banner + 2 blank fade-out frames.
    let r_ban = op.step(&blank, &banner_screen, false, &mut dev);
    assert!(matches!(r_ban, OperationRoundResult::Wait { ref detail, .. } if detail == "tap_dismiss_skill_level_up_banner"));
    for _ in 0..2 {
        let r_fade = op.step(&blank, &[], false, &mut dev);
        assert!(matches!(r_fade, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_skill_anim")));
    }

    // 5. Return to SkillEnhance(9-9-4): anim_state clears to Idle and skips redundant
    //    `select_skill_slot` since Skill 3 remains selected -> taps `强化` directly!
    let r_next = op.step(&blank, &skill_screen(4, None), false, &mut dev);
    assert!(
        matches!(r_next, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_execute_skill_enhance"),
        "after returning to SkillEnhance(9-9-4) on same skill, must skip select_skill_slot and tap enhance, got {r_next:?}"
    );
    assert_eq!(op.current_skills(), [9, 9, 4]);
    assert_eq!(op.anim_state, EnhanceAnimState::Idle);

    // 6. Fast-complete shortcut: if SkillEnhance already shows incremented skill level (9-9-5)
    //    directly after confirm, PendingStart clears immediately and taps `强化` directly!
    let _ = op.step(&blank, &skill_screen(4, None), false, &mut dev); // cooldown
    let _ = op.step(&blank, &confirm_modal, false, &mut dev); // confirm -> PendingStart
    let _ = op.step(&blank, &skill_screen(4, None), false, &mut dev); // cooldown
    let r_fast = op.step(&blank, &skill_screen(5, None), false, &mut dev);
    assert!(
        matches!(r_fast, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_execute_skill_enhance"),
        "fast-complete incremented same skill must clear PendingStart and tap enhance directly, got {r_fast:?}"
    );
    assert_eq!(op.current_skills(), [9, 9, 5]);
    assert_eq!(op.anim_state, EnhanceAnimState::Idle);
}

#[test]
fn level_up_and_ascend_post_confirm_connecting_race_guard() {
    let blank = RgbImage::new(1280, 720);
    let mut dev = DummyDevice::new();

    // --- A. LevelUp: lingering frame waits, cutscene fast-forwards, return redirects to Ascend ---
    let mut cfg = AutoRaiseConfig::default();
    cfg.target_level = 90;
    let mut op = AutoRaiseOp::with_single_record(cfg, None);
    op.stage = AutoRaiseStage::LevelUp;
    op.current_level = 50;
    op.current_cap = 60;
    op.level_observed = true;

    let lv_ready = vec![
        ob("从者强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("返回强化菜单", 66.0, 22.0, 152.0, 68.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("Lv.50/60", 130.0, 620.0, 230.0, 648.0),
        ob("请点击「强化」按钮", 332.0, 120.0, 504.0, 148.0),
        ob("强化", 1100.0, 650.0, 1180.0, 690.0),
    ];
    let lv_confirm = vec![
        ob("是否进行强化合成？", 480.0, 200.0, 780.0, 240.0),
        ob("决定", 810.0, 575.0, 865.0, 610.0),
    ];
    let lv_at_cap = vec![
        ob("从者强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("返回强化菜单", 66.0, 22.0, 152.0, 68.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("Lv.60/60", 130.0, 620.0, 230.0, 648.0),
        ob("前往灵基再临", 960.0, 540.0, 1140.0, 580.0),
    ];

    let _ = op.step(&blank, &lv_confirm, false, &mut dev);
    let _ = op.step(&blank, &lv_ready, false, &mut dev); // cooldown
    dev.taps.clear();
    let r_wait = op.step(&blank, &lv_ready, false, &mut dev);
    assert!(matches!(r_wait, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("wait_post_confirm_anim")));
    assert!(dev.taps.is_empty());
    let r_skip = op.step(&blank, &[], false, &mut dev);
    assert!(matches!(r_skip, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_levelup_anim")));
    let r_asc = op.step(&blank, &lv_at_cap, false, &mut dev);
    assert!(matches!(r_asc, OperationRoundResult::Retry { ref detail, .. } if detail == "redirect_to_ascension"));
    assert_eq!(op.stage(), AutoRaiseStage::Ascend);

    // --- B. Ascend: lingering frame MUST NOT prematurely consume `post_ascend_return`! ---
    let mut op2 = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    op2.stage = AutoRaiseStage::Ascend;
    op2.current_level = 60;
    op2.current_cap = 60;
    op2.level_observed = true;

    let asc_before = vec![
        ob("灵基再临", 1034.0, 6.0, 1268.0, 64.0),
        ob("返回强化菜单", 66.0, 22.0, 152.0, 68.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("60/60", 600.0, 165.0, 680.0, 195.0),
        ob("强化", 1100.0, 650.0, 1180.0, 690.0),
    ];
    let asc_confirm = vec![
        ob("是否进行灵基再临？", 480.0, 200.0, 780.0, 240.0),
        ob("决定", 810.0, 575.0, 865.0, 610.0),
    ];
    let asc_reward_modal = vec![
        ob("获得纯净棱镜", 520.0, 220.0, 760.0, 260.0),
        ob("关闭", 610.0, 600.0, 670.0, 635.0),
    ];
    let asc_after = vec![
        ob("灵基再临", 1034.0, 6.0, 1268.0, 64.0),
        ob("返回强化菜单", 66.0, 22.0, 152.0, 68.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("60/70", 600.0, 165.0, 680.0, 195.0),
        ob("前往从者强化", 960.0, 540.0, 1140.0, 580.0),
    ];

    let _ = op2.step(&blank, &asc_confirm, false, &mut dev);
    let _ = op2.step(&blank, &asc_before, false, &mut dev); // cooldown
    dev.taps.clear();
    let r_asc_wait = op2.step(&blank, &asc_before, false, &mut dev);
    assert!(
        matches!(r_asc_wait, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("wait_post_confirm_anim")),
        "lingering Ascend frame must wait instead of prematurely jumping to LevelUp, got {r_asc_wait:?}"
    );
    assert_eq!(op2.stage(), AutoRaiseStage::Ascend);
    assert!(op2.post_ascend_return);
    assert!(dev.taps.is_empty());

    // Cutscene + reward popup + fade + return to Ascend -> NOW redirects to LevelUp!
    let r_asc_skip = op2.step(&blank, &[], false, &mut dev);
    assert!(matches!(r_asc_skip, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_ascend_anim")));
    let r_modal = op2.step(&blank, &asc_reward_modal, false, &mut dev);
    assert!(matches!(r_modal, OperationRoundResult::Retry { ref detail, .. } if detail == "dismiss_ascension_modal"));
    let _ = op2.step(&blank, &[], false, &mut dev); // cooldown
    let r_ret = op2.step(&blank, &asc_after, false, &mut dev);
    assert!(matches!(r_ret, OperationRoundResult::Retry { ref detail, .. } if detail == "redirect_to_servant_enhance"));
    assert_eq!(op2.stage(), AutoRaiseStage::LevelUp);

    // --- C. Ascend dropped confirm tap recovery: after PendingStart expires, clears `post_ascend_return` ---
    let mut op3 = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    op3.stage = AutoRaiseStage::Ascend;
    op3.current_level = 60;
    op3.current_cap = 60;
    op3.level_observed = true;
    let _ = op3.step(&blank, &asc_confirm, false, &mut dev);
    let _ = op3.step(&blank, &asc_before, false, &mut dev); // cooldown
    for _ in 0..12 {
        let r = op3.step(&blank, &asc_before, false, &mut dev);
        assert!(matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("wait_post_confirm_anim")));
    }
    // 13th unchanged frame -> recovers to Idle, resets `post_ascend_return`, stays in Ascend & retries!
    let r_recover = op3.step(&blank, &asc_before, false, &mut dev);
    assert_eq!(op3.stage(), AutoRaiseStage::Ascend);
    assert!(!op3.post_ascend_return);
    assert!(
        matches!(r_recover, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_execute_ascension"),
        "expired PendingStart on unchanged Ascend must retry tap_execute_ascension, got {r_recover:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn select_servant_merlin_scrcpy_and_9card_picker_never_misclicks_blank_or_unselects() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let raw = root.join("artifacts/raw/auto_raise");
    let p_merlin = raw.join("35_merlin_selected_scrcpy_flicker.png");
    let p_picker = raw.join("36_picker_5star_caster_9cards.png");
    let p_empty = raw.join("01_servant_enhance_empty.png");
    let dex_dir = root.join("config/dex_faces");
    if !p_merlin.is_file() || !p_picker.is_file() || !p_empty.is_file() || !dex_dir.join("150.png").is_file() {
        return;
    }

    let img_merlin = image::open(&p_merlin).unwrap().to_rgb8();
    let boxes_merlin = ocr_image(&img_merlin);
    let img_picker = image::open(&p_picker).unwrap().to_rgb8();
    let boxes_picker = ocr_image(&img_picker);
    let img_empty = image::open(&p_empty).unwrap().to_rgb8();
    let boxes_empty = ocr_image(&img_empty);

    let merlin = ServantEnhanceRecord {
        id: 150,
        name: "梅林".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    };
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(150)],
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::new(cfg, EnhanceDb::from_records(vec![merlin]))
        .with_face_dirs(Some(dex_dir), Some(root.join("assets/cn")));
    let mut dev = DummyDevice::new();

    // Start in SelectServant right after filter confirmed on the 9-card picker (no scrollbar).
    let mut st = SelectServantState::new(NavScreen::ServantEnhance, AutoRaiseStage::LevelUp);
    st.filter_applied = true;
    op.stage = AutoRaiseStage::SelectServant;
    op.select_state = Some(st);

    // 1. Must skip `picker_scroll_top` (no scrollbar!), skip R0C0 `卸除`, and tap Merlin R0C1 (346, 286)!
    let r_pick = op.step(&img_picker, &boxes_picker, false, &mut dev);
    assert!(
        matches!(r_pick, OperationRoundResult::Retry { tap: Some((x, y)), ref detail, .. }
            if (x - 346).abs() <= 16 && (y - 286).abs() <= 16 && detail.starts_with("pick_candidate(#150")),
        "expected immediate pick of Merlin R0C1 without tapping empty scrollbar, got {r_pick:?}"
    );
    assert!(
        !dev.taps.contains(&PICKER5_SCROLLBAR_TOP_POS),
        "must NOT tap blank scrollbar pos (1011, 215) when ≤10 cards have no scrollbar: {:?}",
        dev.taps
    );
    let _ = op.step(&img_picker, &boxes_picker, false, &mut dev); // cooldown

    // 2. Verify on the real Scrcpy flicker frame (`鸩林` on full-frame OCR!): MUST verify Merlin!
    let r_verify = op.step(&img_merlin, &boxes_merlin, false, &mut dev);
    assert!(
        matches!(r_verify, OperationRoundResult::Retry { tap: None, ref detail, .. }
            if detail.contains("已核验选中从者: #150 梅林")),
        "Merlin flicker frame must verify cleanly via zoomed nameplate ROI, got {r_verify:?}"
    );
    assert_eq!(op.stage(), AutoRaiseStage::LevelUp);

    // 3. Next tick in LevelUp on the EXACT SAME flicker frame must NOT bounce back to SelectServant!
    //    Since Merlin is already Lv.90/90 (`前往圣杯转临`), it advances directly to UpgradeSkills.
    let r_lv = op.step(&img_merlin, &boxes_merlin, false, &mut dev);
    assert_eq!(
        op.stage(),
        AutoRaiseStage::UpgradeSkills,
        "verified Merlin must advance Lv.90 -> UpgradeSkills without re-entering SelectServant, got {r_lv:?}"
    );

    // 4. Empty-slot safety during `awaiting_verify`: must tap ENHANCE_EMPTY_CARD_POS (190, 380),
    //    NEVER blank header ENHANCE_RESELECT_BTN_POS (248, 45)!
    let mut st_empty = SelectServantState::new(NavScreen::ServantEnhance, AutoRaiseStage::LevelUp);
    st_empty.filter_applied = true;
    st_empty.awaiting_verify = true;
    op.stage = AutoRaiseStage::SelectServant;
    op.select_state = Some(st_empty);
    op.guard.reset();
    dev.taps.clear();
    let r_empty = op.step(&img_empty, &boxes_empty, false, &mut dev);
    assert!(
        matches!(r_empty, OperationRoundResult::Retry { tap: Some(ENHANCE_EMPTY_CARD_POS), ref detail, .. }
            if detail == "reopen_picker_empty_slot"),
        "empty slot during awaiting_verify must tap empty card (190,380), got {r_empty:?}"
    );
    assert!(!dev.taps.contains(&ENHANCE_RESELECT_BTN_POS));

    // 5. When all 8 selectable cards on the 9-card no-scrollbar picker are tried, must NOT swipe!
    let mut st_done = SelectServantState::new(NavScreen::ServantEnhance, AutoRaiseStage::LevelUp);
    st_done.filter_applied = true;
    st_done.scroll_reset_done = true;
    st_done.tried_positions = vec![
        (346, 286), (533, 286), (720, 286), (907, 286),
        (159, 486), (346, 486), (533, 486), (720, 486),
    ];
    op.stage = AutoRaiseStage::SelectServant;
    op.select_state = Some(st_done);
    op.guard.reset();
    dev.swipes = 0;
    let r_exhaust = op.step(&img_picker, &boxes_picker, false, &mut dev);
    assert_eq!(
        dev.swipes, 0,
        "must NOT swipe unscrollable 9-card picker without scrollbar, got {r_exhaust:?}"
    );
}

#[test]
fn official_cn_db_marks_gems_and_pieces_buyable_and_filters_scoped_preview() {
    let db_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../data/enhance_materials_cn.json");
    if !db_path.is_file() {
        return;
    }
    let db = EnhanceDb::load(&db_path);

    // Merlin (#150): all gems (辉/魔/秘石) and pieces/monuments (银棋/金像) must be Pure-Prism
    // buyable with exact official CN prices (1/2/3 and 1/2).
    let (qp_full, full_rows) = db.preview_queue_requirements_scoped(&[(150, 90, [9, 9, 9])], true, true);
    assert!(qp_full > 0);
    assert!(
        full_rows.iter().all(|r| r.pure_prism_buyable),
        "Merlin has no event-exclusive materials; all should be buyable: {full_rows:?}"
    );
    fn find_row<'a>(rows: &'a [MaterialPreviewRow], name: &str) -> Option<&'a MaterialPreviewRow> {
        rows.iter().find(|r| r.name == name)
    }
    assert_eq!(find_row(&full_rows, "术之辉石").map(|r| r.unit_pure_prisms), Some(1));
    assert_eq!(find_row(&full_rows, "术之魔石").map(|r| r.unit_pure_prisms), Some(2));
    assert_eq!(find_row(&full_rows, "术之秘石").map(|r| r.unit_pure_prisms), Some(3));
    assert_eq!(find_row(&full_rows, "术阶银棋").map(|r| r.unit_pure_prisms), Some(1));
    assert_eq!(find_row(&full_rows, "术阶金像").map(|r| r.unit_pure_prisms), Some(2));

    // Level-only preview excludes skill gems; Skills-only preview excludes pieces/monuments.
    let (qp_lv, lv_rows) = db.preview_queue_requirements_scoped(&[(150, 90, [9, 9, 9])], true, false);
    let (qp_sk, sk_rows) = db.preview_queue_requirements_scoped(&[(150, 90, [9, 9, 9])], false, true);
    assert_eq!(qp_lv + qp_sk, qp_full);
    assert!(find_row(&lv_rows, "术阶银棋").is_some());
    assert!(find_row(&lv_rows, "术阶金像").is_some());
    assert!(find_row(&lv_rows, "术之辉石").is_none());
    assert!(find_row(&sk_rows, "术之秘石").is_some());
    assert!(find_row(&sk_rows, "术阶银棋").is_none());
    assert!(find_row(&sk_rows, "术阶金像").is_none());

    // Event welfare servant (#61 Halloween Elizabeth): event-exclusive `闪烁糖果` stays non-buyable!
    let (_, liz_rows) = db.preview_queue_requirements_scoped(&[(61, 80, [1, 1, 1])], true, false);
    let candy = find_row(&liz_rows, "闪烁糖果").expect("welfare #61 requires 闪烁糖果");
    assert!(!candy.pure_prism_buyable);
    assert_eq!(candy.unit_pure_prisms, 0);
}

#[test]
fn decoupled_raise_level_and_raise_skills_modes_skip_disabled_stages() {
    let blank = RgbImage::new(64, 64);
    let mut dev = DummyDevice::new();

    // 1. Skills-only mode (`raise_level = false, raise_skills = true`):
    //    starts directly in UpgradeSkills and navigates EnhanceMenu -> SkillEnhance directly!
    let mut sk_only = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(150)],
        raise_level: false,
        raise_skills: true,
        target_level: 90,
        target_skills: [9, 9, 9],
        ..AutoRaiseConfig::default()
    };
    sk_only.sanitize();
    assert_eq!(sk_only.mode_label(), "仅升技能");
    assert_eq!(sk_only.initial_stage(), AutoRaiseStage::UpgradeSkills);

    let mut op_sk = AutoRaiseOp::new(sk_only, EnhanceDb::default());
    assert_eq!(op_sk.stage(), AutoRaiseStage::UpgradeSkills);
    let enhance_menu = vec![
        ob("强化", 1040.0, 12.0, 1250.0, 62.0),
        ob("从者强化", 840.0, 130.0, 1080.0, 175.0),
        ob("从者技能强化", 840.0, 285.0, 1080.0, 330.0),
        ob("灵基再临", 840.0, 585.0, 1080.0, 625.0),
    ];
    let r_nav = op_sk.step(&blank, &enhance_menu, false, &mut dev);
    assert!(
        matches!(r_nav, OperationRoundResult::Retry { ref detail, .. } if detail.contains("nav_enhance_to_skill")),
        "skills-only mode must route directly to SkillEnhance without touching ServantEnhance, got {r_nav:?}"
    );

    // 2. Level-only mode (`raise_level = true, raise_skills = false`):
    //    reaching Lv.90/90 completes immediately without transitioning into UpgradeSkills!
    let lv_only = AutoRaiseConfig {
        raise_level: true,
        raise_skills: false,
        target_level: 90,
        target_skills: [9, 9, 9],
        ..AutoRaiseConfig::default()
    };
    assert_eq!(lv_only.mode_label(), "仅升等级");
    let mut op_lv = AutoRaiseOp::new(lv_only, EnhanceDb::default());
    assert_eq!(op_lv.stage(), AutoRaiseStage::LevelUp);
    let lv90_screen = vec![
        ob("从者强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 18.0, 294.0, 46.0),
        ob("强化结果", 420.0, 405.0, 520.0, 435.0),
        ob("90/90", 450.0, 465.0, 560.0, 495.0),
        ob("前往圣杯转临", 960.0, 540.0, 1140.0, 580.0),
    ];
    let r_done = op_lv.step(&blank, &lv90_screen, false, &mut dev);
    assert!(
        matches!(r_done, OperationRoundResult::Success { status: "auto_raise_completed", .. }),
        "level-only mode at Lv.90 must complete immediately instead of upgrading skills, got {r_done:?}"
    );
    assert_eq!(op_lv.stage(), AutoRaiseStage::Done);

    // 3. Guard invariant: disabling both falls back to full mode on sanitize().
    let mut both_off = AutoRaiseConfig {
        raise_level: false,
        raise_skills: false,
        ..AutoRaiseConfig::default()
    };
    both_off.sanitize();
    assert!(both_off.raise_level && both_off.raise_skills);
    assert_eq!(both_off.mode_label(), "完整养成");
}

#[test]
fn select_servant_strong_match_confirms_single_transient_mismatch_before_blacklisting() {
    let blank = RgbImage::new(64, 64);
    let merlin = ServantEnhanceRecord {
        id: 150,
        name: "梅林".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    };
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(150)],
        raise_level: false,
        raise_skills: true,
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::with_single_record(cfg, Some(merlin));
    let mut dev = DummyDevice::new();

    // Put FSM into `awaiting_verify` right after picking Merlin (`dist=0.115`).
    let mut st = SelectServantState::new(NavScreen::SkillEnhance, AutoRaiseStage::UpgradeSkills);
    st.filter_applied = true;
    st.awaiting_verify = true;
    st.last_pick_dist = Some(0.115);
    st.tried_positions.push((346, 286));
    op.stage = AutoRaiseStage::SelectServant;
    op.select_state = Some(st);

    let wrong_frame_boxes = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("持有技能", 405.0, 160.0, 528.0, 187.0),
        ob("Caster", 150.0, 595.0, 230.0, 618.0),
        ob("玉藻前", 155.0, 624.0, 235.0, 646.0),
    ];
    // Tick 1: strong visual match (`0.115 < 0.25`) waits 1 confirmation frame instead of
    // immediately tapping `重新选择从者` and blacklisting Merlin!
    let r1 = op.step(&blank, &wrong_frame_boxes, false, &mut dev);
    assert!(
        matches!(r1, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("confirm_saint_graph_mismatch(1/2,")),
        "strong match must confirm mismatch across 1 extra frame, got {r1:?}"
    );
    assert!(dev.taps.is_empty(), "must not tap reopen on first mismatch frame");

    // Tick 2: crisp Merlin frame arrives -> verifies immediately!
    let merlin_boxes = vec![
        ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
        ob("重新选择", 204.0, 20.0, 294.0, 48.0),
        ob("持有技能", 405.0, 160.0, 528.0, 187.0),
        ob("Caster", 150.0, 595.0, 230.0, 618.0),
        ob("梅林", 160.0, 624.0, 225.0, 646.0),
    ];
    let r2 = op.step(&blank, &merlin_boxes, false, &mut dev);
    assert!(
        matches!(r2, OperationRoundResult::Retry { tap: None, ref detail, .. } if detail.contains("已核验选中从者: #150 梅林")),
        "expected verified Merlin on confirmation frame, got {r2:?}"
    );
    assert_eq!(op.stage(), AutoRaiseStage::UpgradeSkills);

    // Now confirm 2 consecutive mismatches DO reopen the picker cleanly!
    let mut st2 = SelectServantState::new(NavScreen::SkillEnhance, AutoRaiseStage::UpgradeSkills);
    st2.filter_applied = true;
    st2.awaiting_verify = true;
    st2.last_pick_dist = Some(0.115);
    op.stage = AutoRaiseStage::SelectServant;
    op.select_state = Some(st2);
    let _ = op.step(&blank, &wrong_frame_boxes, false, &mut dev); // confirm 1/2
    let r_reopen = op.step(&blank, &wrong_frame_boxes, false, &mut dev);
    assert!(
        matches!(r_reopen, OperationRoundResult::Retry { tap: Some(_), ref detail, .. } if detail.starts_with("reopen_picker_wrong_candidate(")),
        "two consecutive mismatches must reopen picker with diagnostic obs, got {r_reopen:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn post_ascension_uses_direct_goto_servant_enhance_shortcut_on_real_screenshot() {
    let p37 = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise/37_ascension_final_goto_enhance.png");
    if !p37.is_file() {
        return;
    }
    let img37 = image::open(&p37).unwrap().to_rgb8();
    let boxes37 = ocr_image(&img37);

    assert_eq!(classify_nav_screen(&boxes37), Some(NavScreen::Ascension));
    assert_eq!(parse_ascension_level_pair(&boxes37), Some((70, 80)));

    let nightingale = ServantEnhanceRecord {
        id: 271,
        name: "南丁格尔〔圣诞〕".into(),
        class_name: "archer".into(),
        class_cn: "弓兵".into(),
        rarity: 4,
        natural_max_level: 80,
        ascensions: vec![],
        skills: vec![],
    };
    let make_cfg = || AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(271)],
        target_level: 80,
        ..AutoRaiseConfig::default()
    };

    // 1. In `Ascend` stage right after finishing ascension (`post_ascend_return = true`):
    //    MUST tap `前往强化从者` around `(1048, 286)`, switch to `LevelUp`, and carry verified servant!
    let mut op1 = AutoRaiseOp::with_single_record(make_cfg(), Some(nightingale.clone()));
    let mut dev1 = DummyDevice::new();
    op1.stage = AutoRaiseStage::Ascend;
    op1.post_ascend_return = true;
    let r1 = op1.step(&img37, &boxes37, false, &mut dev1);
    assert!(
        matches!(
            r1,
            OperationRoundResult::Retry {
                tap: Some((x, y)),
                ref detail,
                ..
            } if detail == "redirect_to_servant_enhance"
                && (960..=1140).contains(&x)
                && (260..=315).contains(&y)
        ),
        "expected redirect_to_servant_enhance near (1048,286), got {r1:?}"
    );
    assert_eq!(op1.stage(), AutoRaiseStage::LevelUp);
    assert_eq!(op1.current_level(), 70);
    assert_eq!(
        op1.verified_screen_servant,
        Some((NavScreen::ServantEnhance, 271))
    );

    // 2. Starting directly in `LevelUp` stage while already on `灵基再临` with Nightingale loaded:
    //    MUST also tap `前往强化从者` directly instead of detouring via `返回强化菜单`!
    let mut op2 = AutoRaiseOp::with_single_record(make_cfg(), Some(nightingale));
    let mut dev2 = DummyDevice::new();
    op2.stage = AutoRaiseStage::LevelUp;
    let r2 = op2.step(&img37, &boxes37, false, &mut dev2);
    assert!(
        matches!(
            r2,
            OperationRoundResult::Retry {
                tap: Some((x, y)),
                ref detail,
                ..
            } if detail == "redirect_to_servant_enhance"
                && (960..=1140).contains(&x)
                && (260..=315).contains(&y)
        ),
        "LevelUp starting on Ascension with target loaded must use shortcut, got {r2:?}"
    );
    assert_eq!(
        op2.verified_screen_servant,
        Some((NavScreen::ServantEnhance, 271))
    );
}

#[test]
fn dynamic_ascension_anim_survives_long_moving_cutscene_and_exits_on_frozen_screen() {
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::Ascend;

    let confirm_boxes = vec![
        ob("是否进行灵基再临？", 460.0, 260.0, 820.0, 300.0),
        ob("决定", 780.0, 565.0, 890.0, 615.0),
    ];
    let blank = RgbImage::new(64, 64);
    let r_cf = op.step(&blank, &confirm_boxes, false, &mut dev);
    assert!(matches!(r_cf, OperationRoundResult::Retry { ref detail, .. } if detail == "confirm_ascension"));
    let _ = op.step(&blank, &confirm_boxes, false, &mut dev); // cooldown

    // 65 ticks of actively animating frames (exceeds old fixed play_ticks=45!) MUST keep playing!
    for i in 0..65u8 {
        let f = RgbImage::from_pixel(64, 64, Rgb([i.wrapping_mul(17), i.wrapping_mul(9), 120]));
        let r = op.step(&f, &[], false, &mut dev);
        assert!(
            matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_ascend_anim") && detail.contains("stag=0/36")),
            "moving cutscene frame {i} must reset stagnation to 0, got {r:?}"
        );
    }

    // 10 static frames followed by a screen change (tap dismissed a banner) resets stagnation!
    let frozen_a = RgbImage::from_pixel(64, 64, Rgb([50, 50, 50]));
    for _ in 0..10 {
        let r = op.step(&frozen_a, &[], false, &mut dev);
        assert!(matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_ascend_anim")));
    }
    let next_page = RgbImage::from_pixel(64, 64, Rgb([180, 180, 180]));
    let r_adv = op.step(&next_page, &[], false, &mut dev);
    assert!(
        matches!(r_adv, OperationRoundResult::Wait { ref detail, .. } if detail.contains("stag=0/36")),
        "frame change after tap must reset stagnation, got {r_adv:?}"
    );

    // 36 consecutive static unresponsive frames cleanly exit Playing -> Idle (no 90s hang!).
    for _ in 0..35 {
        let r = op.step(&next_page, &[], false, &mut dev);
        assert!(matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("skip_ascend_anim")));
    }
    let r_exit = op.step(&next_page, &[], false, &mut dev);
    assert_eq!(op.anim_state, EnhanceAnimState::Idle);
    assert!(
        matches!(r_exit, OperationRoundResult::Wait { ref detail, .. } if detail.starts_with("goto_ASCENSION_")),
        "after 36 frozen ticks must exit anim to GotoScreenOp, got {r_exit:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn real_40_ascension_final_extra_reward_dismisses_and_does_not_timeout() {
    let p40 = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise/40_ascension_final_extra_reward.png");
    if !p40.is_file() {
        return;
    }
    let img40 = image::open(&p40).unwrap().to_rgb8();
    let boxes40 = ocr_image(&img40);
    let full_text = join_text(&boxes40);

    assert!(
        is_tap_to_continue_result(&full_text),
        "40_ascension_final_extra_reward.png must trigger tap-to-continue, ocr='{full_text}'"
    );

    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::Ascend;
    op.anim_state = EnhanceAnimState::Idle; // even if anim_state is Idle, must dismiss banner!

    let r = op.step(&img40, &boxes40, false, &mut dev);
    assert!(
        matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail == "tap_dismiss_ascend_result_banner"),
        "expected tap_dismiss_ascend_result_banner on screenshot 40, got {r:?}"
    );
    assert_eq!(dev.taps, vec![(640, 360)]);
}

#[test]
fn shop_name_matches_zero_collisions_across_all_buyable_materials() {
    let db_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../data/enhance_materials_cn.json");
    let db = EnhanceDb::load(&db_path);
    assert!(!db.is_empty(), "enhance_materials_cn.json should load");

    let mut names: Vec<String> = Vec::new();
    for s in db.all() {
        for st in s.ascensions.iter().chain(s.skills.iter()) {
            for it in &st.items {
                if it.pure_prism_buyable && !names.contains(&it.name) {
                    names.push(it.name.clone());
                }
            }
        }
    }
    names.sort();
    assert!(names.len() >= 90, "expected >=90 buyable materials, got {}", names.len());

    for a in &names {
        assert!(shop_name_matches(a, a), "exact self-match failed for {a}");
        for b in &names {
            if a != b {
                assert!(
                    !shop_name_matches(a, b),
                    "collision: observed `{a}` wrongly matched target `{b}`"
                );
            }
        }
    }
    // Specific real regressions (`SAK-29`):
    assert!(!shop_name_matches("剑阶银棋", "术阶银棋"));
    assert!(!shop_name_matches("枪阶银棋", "术阶银棋"));
    assert!(!shop_name_matches("骑阶银棋", "术阶银棋"));
    assert!(!shop_name_matches("术之辉石", "术之魔石"));
    assert!(!shop_name_matches("鬼魂提灯", "鬼炎鬼灯"));
    assert!(!shop_name_matches("龙之逆鳞", "龙之牙"));
    // Non-class >=4-char 1-char OCR typo tolerance still works:
    assert!(shop_name_matches("英雄之正", "英雄之证"));
    assert!(shop_name_matches("凤凰羽手", "凤凰羽毛"));
}

#[test]
fn exchange_modal_cancels_wrong_item_and_halts_on_restock_no_progress_and_shop_bottom() {
    let blank = RgbImage::new(64, 64);

    // 1. Wrong-item exchange modal (`剑阶银棋` opened when target is `术阶银棋`) -> taps `取消`!
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.return_stage = AutoRaiseStage::Ascend;
    op.pending_purchases.push(MaterialGap {
        item_name: "术阶银棋".into(),
        needed: 12,
        owned: 6,
        deficit: 6,
        step_deficit: 6,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    });
    let wrong_modal = vec![
        ob("剑阶银棋", 480.0, 125.0, 640.0, 160.0),
        ob("需要 纯净棱镜", 350.0, 390.0, 560.0, 425.0),
        ob("1个", 870.0, 395.0, 930.0, 425.0),
        ob("交换 剑阶银棋", 350.0, 465.0, 580.0, 500.0),
        ob("1个", 870.0, 470.0, 930.0, 500.0),
        ob("最大 100", 960.0, 315.0, 1050.0, 350.0),
        ob("取消", 430.0, 580.0, 510.0, 620.0),
        ob("交换", 780.0, 580.0, 860.0, 620.0),
    ];
    let r_cancel = op.step(&blank, &wrong_modal, false, &mut dev);
    assert!(
        matches!(r_cancel, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("cancel_wrong_pure_prism_modal(")),
        "expected cancel_wrong_pure_prism_modal, got {r_cancel:?}"
    );
    assert_eq!(op.pure_prisms_spent(), 0);
    assert_eq!(op.pending_purchases.len(), 1);

    // 2. Post-restock closed-loop progress guard (`SAK-29`): if returning from buying `术阶银棋`
    //    and `术阶银棋` still shows identical `owned=6, deficit=6` with no upgrade executed -> HALT!
    op.last_restock_check = Some((
        AutoRaiseStage::Ascend,
        op.active_servant_id(),
        vec![("术阶银棋".to_string(), 6, 6)],
    ));
    let r_guard = op.handle_material_gaps(
        "灵基再临",
        vec![MaterialGap {
            item_name: "术阶银棋".into(),
            needed: 12,
            owned: 6,
            deficit: 6,
            step_deficit: 6,
            buyable_with_pure_prism: true,
            unit_pure_prisms: 1,
        }],
        AutoRaiseStage::Ascend,
    );
    assert!(
        matches!(r_guard, OperationRoundResult::Fail { ref reason } if reason.contains("防死循环熔断")),
        "expected no-progress circuit breaker fail, got {r_guard:?}"
    );

    // 3. Non-teleport `shop_at_bottom` 2-frame static exit stops cleanly instead of 60 swipes!
    let mut op_bot = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev_bot = DummyDevice::new();
    op_bot.stage = AutoRaiseStage::BuyPurePrism;
    op_bot.pending_purchases.push(MaterialGap {
        item_name: "术阶银棋".into(),
        needed: 12,
        owned: 6,
        deficit: 6,
        step_deficit: 6,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    });
    let shop_frame = RgbImage::from_pixel(1280, 720, Rgb([40, 50, 60]));
    let shop_boxes = vec![
        ob("达•芬奇工房", 960.0, 20.0, 1240.0, 60.0),
        ob("所持数", 60.0, 580.0, 120.0, 605.0),
        ob("2465", 200.0, 645.0, 275.0, 675.0),
        ob("狂之秘石", 740.0, 480.0, 860.0, 515.0),
    ];
    // Scroll 1 records prev_frame; Scroll 2 -> streak=1; Scroll 3 -> streak=2 -> stop!
    let r1 = op_bot.step(&shop_frame, &shop_boxes, false, &mut dev_bot);
    assert!(matches!(r1, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("scroll_pure_prism_shop")));
    let _ = op_bot.step(&shop_frame, &shop_boxes, false, &mut dev_bot); // cooldown
    let r2 = op_bot.step(&shop_frame, &shop_boxes, false, &mut dev_bot);
    assert!(matches!(r2, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("scroll_pure_prism_shop")));
    let _ = op_bot.step(&shop_frame, &shop_boxes, false, &mut dev_bot); // cooldown
    let r3 = op_bot.step(&shop_frame, &shop_boxes, false, &mut dev_bot);
    assert!(
        matches!(r3, OperationRoundResult::Fail { ref reason } if reason.contains("库存不足")),
        "expected top-down shop bottom early stop, got {r3:?}"
    );
}

#[test]
fn modal_qty_cross_check_defers_disagreement_and_sources_modal_is_never_closed_as_exchange_done() {
    let blank = RgbImage::new(64, 64);

    // 1. Disagreement between `需要 纯净棱镜 3个` and misread `交换 1个` (`AR426`) -> returns `None`!
    let conflicting_modal = vec![
        ob("需要 纯净棱镜", 350.0, 390.0, 560.0, 425.0),
        ob("3个", 870.0, 395.0, 930.0, 425.0),
        ob("交换 术阶银棋", 350.0, 465.0, 580.0, 500.0),
        ob("1个", 870.0, 470.0, 930.0, 500.0),
    ];
    assert_eq!(parse_pure_prism_modal_qty_with_frame(&blank, &conflicting_modal, 1), None);

    // 2. When `last_modal_qty == Some(3)` and a single-row reading drops to `1` while targeting `8`,
    //    step safely with `+` (`SHOP_MODAL_PLUS_POS`) instead of firing a big slider jump!
    let mut op_qty = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev_qty = DummyDevice::new();
    op_qty.stage = AutoRaiseStage::BuyPurePrism;
    op_qty.last_modal_qty = Some(3);
    op_qty.pending_purchases.push(MaterialGap {
        item_name: "术阶银棋".into(),
        needed: 12,
        owned: 4,
        deficit: 8,
        step_deficit: 8,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    });
    let single_row_drop = vec![
        ob("术阶银棋", 480.0, 125.0, 640.0, 160.0),
        ob("需要 纯净棱镜", 350.0, 390.0, 560.0, 425.0),
        ob("1个", 870.0, 470.0, 930.0, 500.0),
        ob("最大 47", 960.0, 315.0, 1050.0, 350.0),
        ob("取消", 430.0, 580.0, 510.0, 620.0),
        ob("交换", 780.0, 580.0, 860.0, 620.0),
    ];
    let r_drop = op_qty.step(&blank, &single_row_drop, false, &mut dev_qty);
    assert!(
        matches!(r_drop, OperationRoundResult::Retry { tap: Some(pos), .. } if pos == SHOP_MODAL_PLUS_POS),
        "suspicious qty drop 3->1 must tap + instead of slider jump, got {r_drop:?}"
    );

    // 3. During `try_direct_source_jump`, even if `主要获取来源` header OCR drops out on 1 frame
    //    leaving only centered `关闭` (`AR470`), MUST NOT fire `close_exchange_done_modal`!
    let mut op_src = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev_src = DummyDevice::new();
    op_src.stage = AutoRaiseStage::BuyPurePrism;
    op_src.return_stage = AutoRaiseStage::Ascend;
    op_src.try_direct_source_jump = true;
    op_src.pending_purchases.push(MaterialGap {
        item_name: "术阶银棋".into(),
        needed: 12,
        owned: 6,
        deficit: 6,
        step_deficit: 6,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    });
    let glitch_sources_frame = vec![
        ob("ENEMY", 558.0, 212.0, 610.0, 222.0),
        ob("DROP ITEM", 798.0, 212.0, 878.0, 224.0),
        ob("关闭", 602.0, 618.0, 676.0, 656.0),
    ];
    let r_src = op_src.step(&blank, &glitch_sources_frame, false, &mut dev_src);
    assert!(
        !matches!(r_src, OperationRoundResult::Retry { ref detail, .. } if detail == "close_exchange_done_modal"),
        "sources modal MUST NEVER be dismissed by close_exchange_done_modal, got {r_src:?}"
    );
    assert!(
        matches!(r_src, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("scroll_sources_modal")),
        "structural sources modal fallback should keep scrolling, got {r_src:?}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn real_pure_prism_shop_44_45_exact_silver_piece_matching() {
    let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/auto_raise");
    let p44 = raw.join("44_pure_prism_shop_other_pieces.png");
    let p45 = raw.join("45_pure_prism_shop_caster_piece.png");
    if !p44.is_file() || !p45.is_file() {
        return;
    }
    let img44 = image::open(&p44).unwrap().to_rgb8();
    let img45 = image::open(&p45).unwrap().to_rgb8();
    let boxes44 = ocr_image(&img44);
    let boxes45 = ocr_image(&img45);

    assert_eq!(classify_nav_screen(&boxes44), Some(NavScreen::PurePrismShop));
    assert_eq!(classify_nav_screen(&boxes45), Some(NavScreen::PurePrismShop));

    // 44 shows `枪阶银棋`, `骑阶银棋`, and clipped bottom peek of `术阶银棋` (cy=686 > 620) -> MUST return None!
    assert_eq!(
        find_shop_item_row(&img44, &boxes44, "术阶银棋"),
        None,
        "44 must NOT match 枪阶银棋/骑阶银棋 or clipped bottom row for 术阶银棋"
    );
    // 45 shows full `术阶银棋` at top row (`remaining = 47`) -> MUST match row 0 cleanly!
    let (row_y0, tap) = find_shop_item_row(&img45, &boxes45, "术阶银棋")
        .expect("45 must match visible 术阶银棋 row");
    assert!(
        (130..=210).contains(&row_y0) && (200..=290).contains(&tap.1),
        "unexpected row_y0={row_y0} tap={tap:?} on 45"
    );
    assert_eq!(parse_shop_row_stock(&boxes45, row_y0 as f64), Some(47));
}

#[cfg(target_os = "macos")]
#[test]
fn real_41_aesc_select_servant_verifies_via_strong_visual_and_class_fallback() {
    let p41 = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise/41_aesc_single_char_nameplate.png");
    if !p41.is_file() {
        return;
    }
    let img41 = image::open(&p41).unwrap().to_rgb8();
    let boxes41 = ocr_image(&img41);
    let aesc = ServantEnhanceRecord {
        id: 385,
        name: "雨之魔女梣".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: Vec::new(),
        skills: Vec::new(),
    };

    // 1. Strong unique visual lock (`dist=0.022, margin=0.300`, reproducing `AR022–AR026`)
    //    + confirmed `Caster` class -> verifies `#385` instead of skipping!
    let mut cfg = AutoRaiseConfig::default();
    cfg.queue = vec![AutoRaiseTarget::new(385)];
    let mut op = AutoRaiseOp::with_single_record(cfg.clone(), Some(aesc.clone()));
    let mut dev = DummyDevice::new();
    let mut st = SelectServantState::new(NavScreen::ServantEnhance, AutoRaiseStage::LevelUp);
    st.filter_applied = true;
    st.awaiting_verify = true;
    st.last_pick_dist = Some(0.022);
    st.last_pick_margin = Some(0.300);
    op.stage = AutoRaiseStage::SelectServant;
    op.select_state = Some(st);

    let mut accepted = false;
    for _ in 0..4 {
        let r = op.step(&img41, &boxes41, false, &mut dev);
        if matches!(r, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("已核验选中从者")) {
            accepted = true;
            break;
        }
    }
    assert!(accepted, "41_aesc_single_char_nameplate with dist=0.022/margin=0.300 MUST verify #385");
    assert_eq!(op.stage, AutoRaiseStage::LevelUp);
    assert_eq!(op.verified_screen_servant, Some((NavScreen::ServantEnhance, 385)));

    // 2. Weak ambiguous match (`dist=0.28, margin=0.04`) MUST still reject via reopen!
    let mut op_weak = AutoRaiseOp::with_single_record(cfg, Some(aesc));
    let mut dev_weak = DummyDevice::new();
    let mut st_weak = SelectServantState::new(NavScreen::ServantEnhance, AutoRaiseStage::LevelUp);
    st_weak.filter_applied = true;
    st_weak.awaiting_verify = true;
    st_weak.last_pick_dist = Some(0.28);
    st_weak.last_pick_margin = Some(0.04);
    op_weak.stage = AutoRaiseStage::SelectServant;
    op_weak.select_state = Some(st_weak);

    let mut reopened = false;
    for _ in 0..4 {
        let r = op_weak.step(&img41, &boxes41, false, &mut dev_weak);
        if matches!(r, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("reopen_picker_unreadable_card")) {
            reopened = true;
            break;
        }
    }
    assert!(reopened, "weak visual match on unreadable 1-char nameplate MUST still reopen picker");
}

#[test]
fn modal_wrong_item_oscillation_halts_and_sources_modal_uses_adaptive_fast_stride() {
    let blank = RgbImage::new(64, 64);

    // 1. Positive contradiction vs non-class OCR glyph noise (`SAK-30`):
    assert_eq!(
        modal_item_contradicts_target(&["木之秘石".into(), "ボ之秘石".into()], "术之秘石"),
        None,
        "katakana/dot-dropped OCR noise on `术` must NOT trigger false cancel"
    );
    assert!(
        modal_item_contradicts_target(&["剑之秘石".into()], "术之秘石").is_some(),
        "different valid class prefix `剑` MUST contradict `术之秘石`"
    );
    assert!(
        modal_item_contradicts_target(&["术之魔石".into()], "术之秘石").is_some(),
        "different gem tier `魔石` MUST contradict `术之秘石`"
    );
    assert!(
        modal_item_contradicts_target(&["英雄之证".into()], "术之秘石").is_some(),
        "unrelated material MUST contradict `术之秘石`"
    );
    // If one row is garbled (`ボ之秘石`) and the other row matches (`术之秘石`), NEVER contradict!
    assert_eq!(
        modal_item_contradicts_target(&["术之秘石".into(), "ボ之秘石".into()], "术之秘石"),
        None
    );

    // 2. Repeated true wrong-item modal halts cleanly on 3rd cancel (no 12-round loop!).
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.pending_purchases.push(MaterialGap {
        item_name: "术阶银棋".into(),
        needed: 12,
        owned: 6,
        deficit: 6,
        step_deficit: 6,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    });
    let wrong_modal = vec![
        ob("剑阶银棋", 480.0, 125.0, 640.0, 160.0),
        ob("需要 纯净棱镜", 350.0, 390.0, 560.0, 425.0),
        ob("取消", 430.0, 580.0, 510.0, 620.0),
        ob("交换", 780.0, 580.0, 860.0, 620.0),
    ];
    for i in 1..=2 {
        let r = op.step(&blank, &wrong_modal, false, &mut dev);
        assert!(
            matches!(r, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("cancel_wrong_pure_prism_modal(")),
            "cancel #{i} should retry, got {r:?}"
        );
        let _ = op.step(&blank, &wrong_modal, false, &mut dev); // cooldown
    }
    let r3 = op.step(&blank, &wrong_modal, false, &mut dev);
    assert!(
        matches!(r3, OperationRoundResult::Fail { ref reason } if reason.contains("pure_prism_modal_wrong_item_loop")),
        "3rd consecutive wrong modal without scrolling MUST halt cleanly, got {r3:?}"
    );

    // 3. Adaptive `主要获取来源` stride (`SAK-30`):
    //    - When `carry=F` (skipping sufficient Material #1 like `术之魔石`), uses fast 370px swipe
    //      `(720, 540) -> (720, 170)` and continues past 12 swipes!
    //    - When `carry=T` (inside missing Material #2 like `禁断书页`), switches to precision
    //      240px swipe `(720, 490) -> (720, 250)`.
    let mut op_src = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev_src = DummyDevice::new();
    op_src.stage = AutoRaiseStage::BuyPurePrism;
    op_src.return_stage = AutoRaiseStage::UpgradeSkills;
    op_src.try_direct_source_jump = true;
    op_src.source_jump_target_prism_ordinals = vec![1];
    op_src.pending_purchases.push(MaterialGap {
        item_name: "禁断书页".into(),
        needed: 5,
        owned: 0,
        deficit: 45,
        step_deficit: 5,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 2,
    });
    let quests_only = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("在每日任务「术之修炼场 超级」获得", 556.0, 184.0, 966.0, 216.0),
    ];
    // Scroll 14 times before reaching 1st Pure Prism entry (exceeding old cap 12!) -> fast 280px!
    for k in 1..=14 {
        let r = op_src.step(&blank, &quests_only, false, &mut dev_src);
        assert!(
            matches!(r, OperationRoundResult::Retry { ref detail, .. } if *detail == format!("scroll_sources_modal({k}/28, prism=0/[1], fast)")),
            "scroll {k} before 1st Pure Prism entry must use controlled fast stride up to 28, got {r:?}"
        );
        let _ = op_src.step(&blank, &quests_only, false, &mut dev_src); // cooldown
    }
    assert_eq!(dev_src.swipe_coords.last().copied(), Some((720, 510, 720, 230)));

    // When Material #1's Pure Prism card appears, it skips ordinal 0 and switches to precision 210px!
    let suf_terminal_prism_boxes = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("通过「纯净棱镜兑换」获得", 556.0, 266.0, 862.0, 298.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    let r15 = op_src.step(&blank, &suf_terminal_prism_boxes, false, &mut dev_src);
    assert!(
        matches!(r15, OperationRoundResult::Retry { ref detail, .. } if detail == "scroll_sources_modal(15/28, prism=1/[1], prec)"),
        "skipping 1st Pure Prism entry must increment prism=1 and switch to prec, got {r15:?}"
    );
    assert_eq!(dev_src.swipe_coords.last().copied(), Some((720, 480, 720, 270)));
    let _ = op_src.step(&blank, &suf_terminal_prism_boxes, false, &mut dev_src); // cooldown

    // Material #2 quests -> stays precision 210px while approaching target ordinal 1!
    let mat2_quests = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("在第1部 第4章『伦敦』的自由关卡获得", 556.0, 184.0, 966.0, 216.0),
    ];
    let r16 = op_src.step(&blank, &mat2_quests, false, &mut dev_src);
    assert!(
        matches!(r16, OperationRoundResult::Retry { ref detail, .. } if detail == "scroll_sources_modal(16/28, prism=1/[1], prec)"),
        "after 1st Pure Prism entry must stay precision stride, got {r16:?}"
    );
    assert_eq!(dev_src.swipe_coords.last().copied(), Some((720, 480, 720, 270)));
}

#[cfg(target_os = "macos")]
#[test]
fn real_46_pure_prism_modal_caster_secret_gem_accepts_target_and_rejects_wrong_class() {
    let p46 = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise/46_pure_prism_modal_caster_secret_gem.png");
    if !p46.is_file() {
        return;
    }
    let img46 = image::open(&p46).unwrap().to_rgb8();
    let boxes46 = ocr_image(&img46);
    let names = parse_pure_prism_modal_item_names(&img46, &boxes46);
    assert!(
        !names.is_empty(),
        "46_pure_prism_modal_caster_secret_gem should extract modal title candidates"
    );
    assert_eq!(
        modal_item_contradicts_target(&names, "术之秘石"),
        None,
        "46 (`ボ之秘石`/`木之秘石`) MUST NOT contradict target `术之秘石`, names={names:?}"
    );
    assert!(
        modal_item_contradicts_target(&names, "术之魔石").is_some(),
        "46 MUST contradict different tier `术之魔石`, names={names:?}"
    );
    assert!(
        modal_item_contradicts_target(&names, "英雄之证").is_some(),
        "46 MUST contradict unrelated `英雄之证`, names={names:?}"
    );

    // End-to-end FSM tick on real screenshot 46 MUST proceed directly to qty adjustment (never cancel!).
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.pending_purchases.push(MaterialGap {
        item_name: "术之秘石".into(),
        needed: 51,
        owned: 0,
        deficit: 19,
        step_deficit: 5,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 3,
    });
    let r = op.step(&img46, &boxes46, false, &mut dev);
    assert!(
        matches!(r, OperationRoundResult::Retry { ref detail, .. } if detail == "adjust_pure_prism_qty(术之秘石: 1->19)"),
        "expected adjust_pure_prism_qty(术之秘石: 1->19) on real screenshot 46, got {r:?}"
    );
}

#[test]
fn auto_raise_queue_skips_pure_prism_stock_exhausted_and_continues_to_next_servant() {
    // Reproduces live Run #237 (L117307): `queue=[385, 415], continue_on_servant_blocked=true`.
    // When servant #1 hits `PurePrismStockExhausted` in the shop, `AutoRaiseOp` must record
    // `BlockedPurePrismStock` and smoothly advance to servant #2 instead of halting the queue.
    let blank = RgbImage::new(1280, 720);
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(385), AutoRaiseTarget::new(415)],
        target_level: 90,
        target_skills: [9, 9, 9],
        auto_buy_pure_prism: true,
        max_pure_prisms: 1000,
        continue_on_servant_blocked: true,
        ..AutoRaiseConfig::default()
    };
    let mut db = EnhanceDb::default();
    db.servants.push(ServantEnhanceRecord {
        id: 385,
        name: "雨之魔女梣".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    });
    db.servants.push(ServantEnhanceRecord {
        id: 415,
        name: "久远寺有珠".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    });
    let mut op = AutoRaiseOp::new(cfg, db);
    let mut dev = DummyDevice::new();

    // Position servant #1 inside PurePrismShop needing 9 `术之辉石` while row only has 3 in stock.
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.try_direct_source_jump = false;
    op.pending_purchases = vec![MaterialGap {
        item_name: "术之辉石".into(),
        needed: 12,
        owned: 3,
        deficit: 9,
        step_deficit: 9,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 1,
    }];
    let shop_boxes = vec![
        ob("关闭", 74.0, 28.0, 136.0, 60.0),
        ob("达·芬奇工房", 945.0, 4.0, 1272.0, 66.0),
        ob("可交换时间还剩", 738.0, 153.0, 876.0, 180.0),
        ob("术之辉石", 700.0, 215.0, 860.0, 255.0),
        ob("3次", 940.0, 320.0, 1020.0, 350.0),
        ob("126", 170.0, 660.0, 230.0, 695.0),
    ];

    assert!(!op.in_cooldown());
    let res = op.step(&blank, &shop_boxes, false, &mut dev);
    assert!(
        matches!(res, OperationRoundResult::Retry { ref detail, .. } if detail.contains("久远寺有珠")),
        "must skip blocked #385 and advance to #415, got {res:?}"
    );
    assert_eq!(op.queue_index(), 1);
    assert_eq!(op.active_servant_id(), Some(415));
    assert!(op.stop_reason().is_none(), "queue must NOT halt on servant #1 stock exhaustion");
    assert_eq!(op.reports().len(), 1);
    assert!(matches!(
        op.reports()[0].outcome,
        ServantRaiseOutcome::BlockedPurePrismStock {
            remaining_stock: 3,
            deficit: 9,
            ..
        }
    ));

    // Verify `in_cooldown()` exposes pure cooldown ticks so GUI worker can skip full OCR.
    op.guard.trigger_cooldown();
    assert!(op.in_cooldown());
    let w = op.step(&blank, &[], false, &mut dev);
    assert!(matches!(w, OperationRoundResult::Wait { .. }));
    assert!(!op.in_cooldown());
}

#[test]
fn skill_enhance_fade_and_banner_do_not_misclassify_as_story_map_or_abort_anim() {
    use crate::screen_graph::classify_nav_screen;

    // 1. Skill-up result banner / fade frame with stray `返回` + `菜单` must stay `None`,
    //    never misclassifying as `NavScreen::StoryMap`.
    let banner_with_nav_leak = vec![
        ob("返回", 45.0, 28.0, 115.0, 58.0),
        ob("技能 等级提升", 510.0, 210.0, 770.0, 260.0),
        ob("请点击游戏界面", 520.0, 580.0, 760.0, 620.0),
        ob("菜单", 1150.0, 636.0, 1222.0, 670.0),
    ];
    assert_eq!(classify_nav_screen(&banner_with_nav_leak), None);

    let skill_fade_no_header = vec![
        ob("返回", 45.0, 28.0, 115.0, 58.0),
        ob("持有技能", 520.0, 140.0, 650.0, 175.0),
        ob("充能时间", 720.0, 220.0, 820.0, 250.0),
        ob("菜单", 1150.0, 636.0, 1222.0, 670.0),
    ];
    assert_eq!(classify_nav_screen(&skill_fade_no_header), None);

    // 2. Even if a 1-frame transient `StoryMap` appears during active skill animation,
    //    `step_enhance_anim` debounces for 2 frames without tapping `nav_map_to_menu` or
    //    clearing `verified_screen_servant`.
    let blank = RgbImage::new(64, 64);
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(385)],
        raise_level: false,
        raise_skills: true,
        target_skills: [9, 9, 9],
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::new(cfg, EnhanceDb::default());
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::UpgradeSkills;
    op.verified_screen_servant = Some((NavScreen::SkillEnhance, 385));
    op.anim_state = EnhanceAnimState::PendingStart {
        pending_ticks: 10,
        max_stagnant: 14,
        max_total: 120,
        prev_level: None,
        prev_cap: None,
        prev_skill: Some((0, 5)),
    };

    let spurious_map = vec![
        ob("返回", 45.0, 28.0, 115.0, 58.0),
        ob("菜单", 1150.0, 636.0, 1222.0, 670.0),
    ];
    assert_eq!(classify_nav_screen(&spurious_map), Some(NavScreen::StoryMap));

    let r1 = op.step(&blank, &spurious_map, false, &mut dev);
    assert!(
        matches!(r1, OperationRoundResult::Wait { ref detail, .. } if detail.contains("confirm_anim_unexpected_screen(1/2, STORY_MAP)")),
        "1-frame unexpected StoryMap must debounce instead of tapping nav_map_to_menu, got {r1:?}"
    );
    assert!(dev.taps.is_empty(), "must not tap during 1-frame debounce");
    assert_eq!(
        op.verified_screen_servant,
        Some((NavScreen::SkillEnhance, 385)),
        "must preserve verified_screen_servant during 1-frame debounce"
    );
}

#[test]
fn pure_prism_modal_persistent_qty_conflict_promotes_stable_qty_instead_of_35_tick_deadlock() {
    let blank = RgbImage::new(64, 64);
    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(385)],
        auto_buy_pure_prism: true,
        max_pure_prisms: 1000,
        ..AutoRaiseConfig::default()
    };
    let mut op = AutoRaiseOp::new(cfg, EnhanceDb::default());
    let mut dev = DummyDevice::new();

    op.stage = AutoRaiseStage::BuyPurePrism;
    op.try_direct_source_jump = false;
    op.pending_purchases = vec![MaterialGap {
        item_name: "术之魔石".into(),
        needed: 10,
        owned: 4,
        deficit: 6,
        step_deficit: 6,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 2,
    }];

    // Persistent disagreement: qty row reads `1个` while cost row reads `4` (4/2 = 2 != 1).
    let conflicting_modal = vec![
        ob("需要 纯净棱镜", 450.0, 390.0, 640.0, 425.0),
        ob("4", 865.0, 392.0, 910.0, 422.0),
        ob("交换 术之魔石", 450.0, 468.0, 660.0, 502.0),
        ob("1个", 865.0, 470.0, 920.0, 500.0),
        ob("最大", 960.0, 320.0, 1010.0, 345.0),
        ob("100", 1015.0, 320.0, 1055.0, 345.0),
        ob("取消", 420.0, 580.0, 520.0, 620.0),
        ob("交换", 780.0, 580.0, 880.0, 620.0),
    ];

    // Ticks 1 & 2 wait and emit diagnostic `(qb=Some(1), cd=Some(2))`.
    let r1 = op.step(&blank, &conflicting_modal, false, &mut dev);
    assert!(
        matches!(r1, OperationRoundResult::Wait { ref detail, .. } if detail.contains("wait_pure_prism_qty_ocr(术之魔石, qb=Some(1), cd=Some(2)")),
        "tick 1 must wait with diagnostics, got {r1:?}"
    );
    let r2 = op.step(&blank, &conflicting_modal, false, &mut dev);
    assert!(
        matches!(r2, OperationRoundResult::Wait { ref detail, .. } if detail.contains("wait_pure_prism_qty_ocr(术之魔石")),
        "tick 2 must wait, got {r2:?}"
    );

    // Tick 3 promotes stable `qty_box=1` and adjusts quantity `1->6` instead of deadlocking 35 ticks.
    let r3 = op.step(&blank, &conflicting_modal, false, &mut dev);
    assert!(
        matches!(r3, OperationRoundResult::Retry { ref detail, tap: Some(_), .. } if detail == "adjust_pure_prism_qty(术之魔石: 1->6)"),
        "tick 3 must promote stable qty_box=1 and adjust 1->6, got {r3:?}"
    );
    assert!(op.stop_reason().is_none());
}

#[test]
fn select_servant_closes_picker_directly_when_deselected_card_matches_target() {
    use crate::roster_scanner::{
        DEX_CARD_H, DEX_CARD_W, PICKER5_COL_X0, PICKER5_ROW_Y0, UPPER_FACE_DX, UPPER_FACE_DY,
        UPPER_FACE_H, UPPER_FACE_W,
    };

    // Build a synthetic 1280x720 picker frame with two distinct cards at slot 0 and slot 1.
    let mut frame = RgbImage::new(1280, 720);
    let (c0x, c0y) = (PICKER5_COL_X0[0], PICKER5_ROW_Y0[0]);
    let (c1x, c1y) = (PICKER5_COL_X0[1], PICKER5_ROW_Y0[0]);
    for dy in 0..DEX_CARD_H {
        for dx in 0..DEX_CARD_W {
            // Slot 0: horizontal + diagonal stripe pattern (target #385).
            let v0 = (((dx * 5 + dy * 3) % 180) + 50) as u8;
            frame.put_pixel(c0x + dx, c0y + dy, image::Rgb([v0, (255 - v0), 160]));
            // Slot 1: very different pattern (decoy servant).
            let v1 = (((dy * 9) % 180) + 40) as u8;
            frame.put_pixel(c1x + dx, c1y + dy, image::Rgb([40, v1, (255 - v1)]));
        }
    }

    // Save slot 0's upper-face sub-band as the dex face template (`{id}.png`) for `#385`.
    let tmp = std::env::temp_dir().join("fgo_auto_raise_deselect_match_test");
    let _ = std::fs::create_dir_all(&tmp);
    let tpl = image::imageops::crop_imm(
        &frame,
        c0x + UPPER_FACE_DX,
        c0y + UPPER_FACE_DY,
        UPPER_FACE_W,
        UPPER_FACE_H,
    )
    .to_image();
    let tpl_path = tmp.join("385.png");
    tpl.save(&tpl_path).expect("save synthetic template");

    let cfg = AutoRaiseConfig {
        queue: vec![AutoRaiseTarget::new(385)],
        raise_level: false,
        raise_skills: true,
        target_skills: [9, 9, 9],
        ..AutoRaiseConfig::default()
    };
    let mut db = EnhanceDb::default();
    db.servants.push(ServantEnhanceRecord {
        id: 385,
        name: "雨之魔女梣".into(),
        class_name: "caster".into(),
        class_cn: "魔术师".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![],
    });
    let mut op = AutoRaiseOp::new(cfg, db).with_face_dirs(Some(tmp.clone()), None);
    let mut dev = DummyDevice::new();

    let mut st = SelectServantState::new(NavScreen::SkillEnhance, AutoRaiseStage::UpgradeSkills);
    st.filter_applied = true;
    st.scroll_reset_done = true;
    op.select_state = Some(st);
    op.stage = AutoRaiseStage::SelectServant;

    // Picker page where slot 0 (`#385`) carries `卸除` (already loaded in skill slot!).
    let picker_boxes = vec![
        ob("关闭", 74.0, 28.0, 136.0, 60.0),
        ob("技能强化", 210.0, 25.0, 350.0, 60.0),
        ob("选择对象", 420.0, 110.0, 560.0, 145.0),
        ob("卸除", c0x as f64 + 30.0, c0y as f64 + 125.0, c0x as f64 + 110.0, c0y as f64 + 155.0),
        ob("等级 90", c1x as f64 + 20.0, c1y as f64 + 150.0, c1x as f64 + 120.0, c1y as f64 + 175.0),
    ];

    let res = op.step(&frame, &picker_boxes, false, &mut dev);
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(
        matches!(res, OperationRoundResult::Retry { ref detail, tap: Some((tx, ty)), .. }
            if detail.starts_with("close_picker_target_already_selected(#385") && tx < 220 && ty < 100),
        "must close picker directly when `卸除` card matches #385, got {res:?}"
    );
    assert_eq!(op.stage(), AutoRaiseStage::UpgradeSkills);
    assert_eq!(op.verified_screen_servant, Some((NavScreen::SkillEnhance, 385)));
}

#[test]
fn same_skill_upgrade_skips_reselect_while_switching_skill_taps_new_slot() {
    let blank = RgbImage::new(1280, 720);
    let mut cfg = AutoRaiseConfig::default();
    cfg.target_skills = [9, 9, 9];
    let mut op = AutoRaiseOp::with_single_record(cfg, None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::UpgradeSkills;

    let skill_screen = |s1: u8, s2: u8, s3: u8| {
        vec![
            ob("技能强化", 1034.0, 6.0, 1268.0, 64.0),
            ob("重新选择", 204.0, 20.0, 294.0, 48.0),
            ob("请点击「强化」按钮", 332.0, 120.0, 504.0, 148.0),
            ob("持有技能", 374.0, 165.0, 468.0, 192.0),
            ob(&format!("等级 {s1}/10"), 545.0, 290.0, 645.0, 320.0),
            ob(&format!("等级 {s2}/10"), 835.0, 290.0, 935.0, 320.0),
            ob(&format!("等级 {s3}/10"), 1125.0, 290.0, 1225.0, 320.0),
            ob("强化", 1100.0, 650.0, 1180.0, 690.0),
        ]
    };
    let confirm_modal = vec![
        ob("是否进行技能强化？", 480.0, 200.0, 780.0, 240.0),
        ob("决定", 810.0, 575.0, 865.0, 610.0),
    ];

    // S1 (Lv.8 -> 9): first selects slot 0, executes, confirms.
    let r1 = op.step(&blank, &skill_screen(8, 1, 1), false, &mut dev);
    assert!(matches!(r1, OperationRoundResult::Retry { ref detail, .. } if detail == "select_skill_slot"));
    let _ = op.step(&blank, &skill_screen(8, 1, 1), false, &mut dev); // cooldown
    let r2 = op.step(&blank, &skill_screen(8, 1, 1), false, &mut dev);
    assert!(matches!(r2, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_execute_skill_enhance"));
    let _ = op.step(&blank, &skill_screen(8, 1, 1), false, &mut dev); // cooldown
    let _ = op.step(&blank, &confirm_modal, false, &mut dev); // confirm
    let _ = op.step(&blank, &skill_screen(8, 1, 1), false, &mut dev); // cooldown

    // S1 reaches Lv.9 -> active_skill_idx advances to S2 (slot 1) -> MUST tap `select_skill_slot` at SKILL_SLOT_CENTERS[1]!
    let r_s2_sel = op.step(&blank, &skill_screen(9, 1, 1), false, &mut dev);
    assert!(
        matches!(r_s2_sel, OperationRoundResult::Retry { tap: Some(pos), ref detail, .. } if detail == "select_skill_slot" && pos == SKILL_SLOT_CENTERS[1]),
        "advancing from S1 to S2 must select slot 1, got {r_s2_sel:?}"
    );
    let _ = op.step(&blank, &skill_screen(9, 1, 1), false, &mut dev); // cooldown
    let _ = op.step(&blank, &skill_screen(9, 1, 1), false, &mut dev); // tap_execute_skill_enhance
    let _ = op.step(&blank, &skill_screen(9, 1, 1), false, &mut dev); // cooldown
    let _ = op.step(&blank, &confirm_modal, false, &mut dev); // confirm
    let _ = op.step(&blank, &skill_screen(9, 1, 1), false, &mut dev); // cooldown

    // S2 advances to Lv.2 (still S2!) -> MUST skip `select_skill_slot` and tap `强化` directly!
    let r_s2_next = op.step(&blank, &skill_screen(9, 2, 1), false, &mut dev);
    assert!(
        matches!(r_s2_next, OperationRoundResult::Retry { ref detail, .. } if detail == "tap_execute_skill_enhance"),
        "same skill S2 Lv.2->3 must skip select_skill_slot, got {r_s2_next:?}"
    );
}

#[test]
fn sources_modal_closed_daily_quests_and_unclicked_modal_fallback_recover_cleanly() {
    let blank = RgbImage::new(1280, 720);

    // 1. Closed gray daily quests + `通过活动获得` + centered `关闭` (even with top title dropped!):
    //    MUST still be recognized by `is_sources_modal` and keep scrolling instead of `wait_direct_shop_jump`!
    let closed_daily_no_header = vec![
        ob("在每日任务「狂之修炼场 超级」获得", 540.0, 175.0, 960.0, 210.0),
        ob("在每日任务「狂之修炼场 上级」获得", 540.0, 340.0, 960.0, 375.0),
        ob("通过活动获得", 540.0, 500.0, 720.0, 535.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    assert!(is_sources_modal(&closed_daily_no_header));

    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    let mut dev = DummyDevice::new();
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.return_stage = AutoRaiseStage::UpgradeSkills;
    op.try_direct_source_jump = true;
    op.source_jump_target_prism_ordinals = vec![1];
    op.pending_purchases.push(MaterialGap {
        item_name: "凤凰羽毛".into(),
        needed: 10,
        owned: 0,
        deficit: 10,
        step_deficit: 10,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 2,
    });
    let r_scroll = op.step(&blank, &closed_daily_no_header, false, &mut dev);
    assert!(
        matches!(r_scroll, OperationRoundResult::Retry { ref detail, .. } if detail.starts_with("scroll_sources_modal(1/28")),
        "closed daily quests modal without header must keep scrolling, got {r_scroll:?}"
    );
    let _ = op.step(&blank, &closed_daily_no_header, false, &mut dev); // cooldown

    // 2. If `source_jump_tapped == false` and an unrecognized modal with centered `关闭` appears:
    //    waits only 3 ticks (`wait_sources_modal`), then closes it via `close_sources_modal_fallback`!
    let unknown_close_modal = vec![
        ob("未知提示弹窗", 540.0, 260.0, 740.0, 300.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    for k in 1..=3 {
        let rw = op.step(&blank, &unknown_close_modal, false, &mut dev);
        assert!(
            matches!(rw, OperationRoundResult::Wait { ref detail, .. } if *detail == format!("wait_sources_modal({k}/3)")),
            "tick {k} must debounce via wait_sources_modal, got {rw:?}"
        );
    }
    let r_close = op.step(&blank, &unknown_close_modal, false, &mut dev);
    assert!(
        matches!(r_close, OperationRoundResult::Retry { tap: Some(_), ref detail, .. } if detail == "close_sources_modal_fallback"),
        "after 3 ticks on unrecognized modal with 关闭 must dismiss modal before GotoScreenOp, got {r_close:?}"
    );
    assert!(!op.try_direct_source_jump);

    // 3. `AutoRaiseStopReason::summary_cn()` preserves `(ocr=[...])` diagnostic snippet!
    let reason = AutoRaiseStopReason::RetryLimitExceeded {
        detail: "goto_PURE_PRISM_SHOP_unknown_screen(ocr=[主要获取来源|狂之修炼场])".to_string(),
    };
    assert!(reason.summary_cn().contains("(ocr=[主要获取来源|狂之修炼场])"));
}

#[cfg(target_os = "macos")]
#[test]
fn real_47_sources_closed_daily_quests_stays_recognized_and_scrolls() {
    let p47 = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../artifacts/raw/auto_raise/47_sources_closed_daily_quests.png");
    if !p47.is_file() {
        return;
    }
    let img47 = image::open(&p47).unwrap().to_rgb8();
    let boxes47 = ocr_image(&img47);
    assert!(
        is_sources_modal(&boxes47),
        "47_sources_closed_daily_quests.png must be recognized as sources modal, ocr={:?}",
        boxes47.iter().map(|b| b.text.as_str()).collect::<Vec<_>>()
    );
    // Even if Vision OCR drops the top `主要获取来源` header under H.264 compression, structural fallback still holds!
    let no_header: Vec<OcrBox> = boxes47
        .into_iter()
        .filter(|b| b.cy() > 125.0)
        .collect();
    assert!(
        is_sources_modal(&no_header),
        "47_sources_closed_daily_quests.png without top header must still match structural sources modal fallback"
    );
}

fn simulate_yuv420(src: &RgbImage) -> RgbImage {
    let mut out = src.clone();
    let (fw, fh) = src.dimensions();
    for y in (0..fh.saturating_sub(1)).step_by(2) {
        for x in (0..fw.saturating_sub(1)).step_by(2) {
            let coords = [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)];
            let mut ys = [0.0f64; 4];
            let (mut cb_sum, mut cr_sum) = (0.0f64, 0.0f64);
            for (k, &(px, py)) in coords.iter().enumerate() {
                let [r, g, b] = src.get_pixel(px, py).0;
                let (rf, gf, bf) = (r as f64, g as f64, b as f64);
                ys[k] = 0.299 * rf + 0.587 * gf + 0.114 * bf;
                cb_sum += -0.1687 * rf - 0.3313 * gf + 0.5 * bf + 128.0;
                cr_sum += 0.5 * rf - 0.4187 * gf - 0.0813 * bf + 128.0;
            }
            let (cb, cr) = (cb_sum / 4.0, cr_sum / 4.0);
            for (k, &(px, py)) in coords.iter().enumerate() {
                let r = (ys[k] + 1.402 * (cr - 128.0)).clamp(0.0, 255.0).round() as u8;
                let g = (ys[k] - 0.34414 * (cb - 128.0) - 0.71414 * (cr - 128.0))
                    .clamp(0.0, 255.0)
                    .round() as u8;
                let b = (ys[k] + 1.772 * (cb - 128.0)).clamp(0.0, 255.0).round() as u8;
                out.put_pixel(px, py, Rgb([r, g, b]));
            }
        }
    }
    out
}

#[test]
fn material_slot_text_red_survives_h264_420_without_false_positive() {
    let raw = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw/auto_raise");
    let p33 = raw.join("33_red_gem_false_shortage.png");
    let p15 = raw.join("15_skill_missing_materials.png");
    if p33.is_file() && p15.is_file() {
        let img33_420 = simulate_yuv420(&image::open(&p33).unwrap().to_rgb8());
        let img15_420 = simulate_yuv420(&image::open(&p15).unwrap().to_rgb8());
        assert!(!is_material_slot_text_red(&img33_420, MATERIAL_SLOT_X0[0]));
        assert!(!is_material_slot_text_red(&img15_420, MATERIAL_SLOT_X0[0]));
        assert!(is_material_slot_text_red(&img15_420, MATERIAL_SLOT_X0[1]));
    }
}

#[ignore = "requires live ADB/Scrcpy device at 127.0.0.1:5555 with 主要获取来源 open; stops cleanly upon reaching PurePrismShop without spending prisms"]
#[test]
fn live_device_sources_modal_jumps_to_phoenix_feather_pure_prism() {
    use std::thread;
    use std::time::Duration;
    use fgo_device::{AdbDevice, ScrcpyDevice};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut sc = ScrcpyDevice::new("127.0.0.1:5555", Some(&root));
    let mut dev: Box<dyn DeviceIo> = match sc.connect() {
        Ok(()) => Box::new(sc),
        Err(err) => {
            println!("[LIVE_SRC] Scrcpy fallback to ADB: {err}");
            let mut adb = AdbDevice::new("127.0.0.1:5555", Some(&root));
            adb.connect().expect("adb connect 127.0.0.1:5555");
            Box::new(adb)
        }
    };

    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    op.stage = AutoRaiseStage::BuyPurePrism;
    op.return_stage = AutoRaiseStage::UpgradeSkills;
    op.try_direct_source_jump = true;
    op.source_jump_target_prism_ordinals = vec![1];
    op.pending_purchases.push(MaterialGap {
        item_name: "凤凰羽毛".into(),
        needed: 4,
        owned: 2,
        deficit: 10,
        step_deficit: 2,
        buyable_with_pure_prism: true,
        unit_pure_prisms: 2,
    });

    let mut jumped_to_shop = false;
    for step_idx in 1..=60 {
        let frame = dev.screenshot().expect("live screenshot");
        let boxes = if op.in_cooldown() {
            Vec::new()
        } else {
            ocr_image(&frame)
        };
        if !boxes.is_empty() && classify_nav_screen(&boxes) == Some(NavScreen::PurePrismShop) {
            let row = find_shop_item_row(&frame, &boxes, "凤凰羽毛");
            println!("[LIVE_SRC] step {step_idx}: landed in PurePrismShop, row={row:?}");
            assert!(row.is_some(), "PurePrismShop must display target `凤凰羽毛` after direct jump");
            jumped_to_shop = true;
            break;
        }
        let res = op.step(&frame, &boxes, false, dev.as_mut());
        println!("[LIVE_SRC] step {step_idx}: {res:?}");
        match res {
            OperationRoundResult::Retry { wait_ms, ref detail, .. } => {
                assert!(
                    detail != "close_sources_modal_fallback",
                    "MUST NOT skip 凤凰羽毛 and fall back to close_sources_modal_fallback!"
                );
                thread::sleep(Duration::from_millis(wait_ms.max(150)));
            }
            OperationRoundResult::Wait { wait_ms, .. } => {
                thread::sleep(Duration::from_millis(wait_ms.max(150)));
            }
            other => panic!("unexpected result during live direct-source jump: {other:?}"),
        }
    }
    assert!(jumped_to_shop, "failed to reach PurePrismShop within 60 steps");
}

#[test]
fn sources_modal_ordinal_mode_skips_first_and_taps_second_pure_prism_entry_without_guessing() {
    let blank = RgbImage::new(64, 64);
    let lilith = ServantEnhanceRecord {
        id: 440,
        name: "莉莉丝".into(),
        class_name: "berserker".into(),
        class_cn: "狂战士".into(),
        rarity: 5,
        natural_max_level: 90,
        ascensions: vec![],
        skills: vec![
            EnhanceStageCost::default(),
            EnhanceStageCost::default(),
            EnhanceStageCost::default(),
            EnhanceStageCost::default(),
            EnhanceStageCost::default(),
            // Skill Lv.6 -> 7 (`skills[5]`): Material #0 sufficient, Material #1 shortage
            EnhanceStageCost {
                qp: 5_000_000,
                items: vec![
                    EnhanceItemCost {
                        id: 6207,
                        name: "狂之秘石".into(),
                        amount: 12,
                        pure_prism_buyable: true,
                        unit_pure_prisms: 3,
                    },
                    EnhanceItemCost {
                        id: 6501,
                        name: "凤凰羽毛".into(),
                        amount: 4,
                        pure_prism_buyable: true,
                        unit_pure_prisms: 2,
                    },
                ],
            },
        ],
    };
    let mut cfg = AutoRaiseConfig::default();
    cfg.queue = vec![AutoRaiseTarget::new(440)];
    cfg.auto_buy_pure_prism = true;
    cfg.max_pure_prisms = 100;
    let mut op = AutoRaiseOp::with_single_record(cfg, Some(lilith));
    op.active_skill_idx = 2;
    op.current_skills = [9, 9, 6];
    op.observed_skills = [Some(9), Some(9), Some(6)];
    let mut dev = DummyDevice::new();

    // Outside the modal: only Material #1 (`凤凰羽毛`) is missing -> records target ordinal `[1]`.
    let r_init = op.handle_material_gaps(
        "技能强化",
        vec![MaterialGap {
            item_name: "凤凰羽毛".into(),
            needed: 4,
            owned: 2,
            deficit: 2,
            step_deficit: 2,
            buyable_with_pure_prism: true,
            unit_pure_prisms: 2,
        }],
        AutoRaiseStage::UpgradeSkills,
    );
    assert!(matches!(r_init, OperationRoundResult::Retry { .. }));
    assert_eq!(op.source_jump_target_prism_ordinals, vec![1]);

    // 1. Inside Material #0 (`狂之秘石`, no Pure Prism card yet) -> fast scroll, prism=0/[1].
    let quests_only = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("在每日任务「狂之修炼场 极级」获得", 556.0, 200.0, 966.0, 230.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    let r1 = op.step(&blank, &quests_only, false, &mut dev);
    assert!(
        matches!(r1, OperationRoundResult::Retry { tap: None, ref detail, .. } if detail == "scroll_sources_modal(1/28, prism=0/[1], fast)"),
        "expected fast scroll before 1st Pure Prism card, got {r1:?}"
    );
    let _ = op.step(&blank, &quests_only, false, &mut dev); // cooldown

    // 2. 1st Pure Prism card (`狂之秘石`) enters at cy=420 -> skipped, seen becomes 1, switches to prec!
    let prism1_low = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("通过「纯净棱镜兑换」获得", 556.0, 405.0, 862.0, 435.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    let r2 = op.step(&blank, &prism1_low, false, &mut dev);
    assert!(
        matches!(r2, OperationRoundResult::Retry { tap: None, ref detail, .. } if detail == "scroll_sources_modal(2/28, prism=1/[1], prec)"),
        "1st Pure Prism card must be skipped and increment seen=1, got {r2:?}"
    );
    let _ = op.step(&blank, &prism1_low, false, &mut dev); // cooldown

    // 3. Same 1st Pure Prism card moved upward to cy=220 on next frame -> MUST deduplicate (NOT tap!).
    let prism1_high = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("通过「纯净棱镜兑换」获得", 556.0, 205.0, 862.0, 235.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    let r3 = op.step(&blank, &prism1_high, false, &mut dev);
    assert!(
        matches!(r3, OperationRoundResult::Retry { tap: None, ref detail, .. } if detail == "scroll_sources_modal(3/28, prism=1/[1], prec)"),
        "same upward-scrolling 1st Pure Prism card must deduplicate without tapping, got {r3:?}"
    );
    let _ = op.step(&blank, &prism1_high, false, &mut dev); // cooldown

    // 4. Intermediate quests of Material #1 (`凤凰羽毛`) with NO left header at all -> prec scroll.
    let r4 = op.step(&blank, &quests_only, false, &mut dev);
    assert!(
        matches!(r4, OperationRoundResult::Retry { tap: None, ref detail, .. } if detail == "scroll_sources_modal(4/28, prism=1/[1], prec)"),
        "expected prec scroll inside target material section, got {r4:?}"
    );
    let _ = op.step(&blank, &quests_only, false, &mut dev); // cooldown

    // 5. 2nd Pure Prism card (`凤凰羽毛`) appears with ZERO left header -> taps immediately!
    let prism2 = vec![
        ob("主要获取来源", 540.0, 35.0, 740.0, 75.0),
        ob("通过「纯净棱镜兑换」获得", 556.0, 280.0, 862.0, 310.0),
        ob("关闭", 605.0, 615.0, 675.0, 655.0),
    ];
    let r5 = op.step(&blank, &prism2, false, &mut dev);
    assert!(
        matches!(r5, OperationRoundResult::Retry { tap: Some((700, 325)), ref detail, .. } if detail == "tap_pure_prism_source_jump"),
        "2nd Pure Prism card must be tapped immediately without modal header guessing, got {r5:?}"
    );
}

#[test]
fn final_ascension_split_ocr_banner_triggers_tap_dismiss_instead_of_waiting_timeout() {
    // Exact OCR from `logs/latest.log:10126` (`last_auto_raise_fail.png` on Final Ascension):
    // `英灵从者圣肖像进化` split across `英灵从` + `者圣銷像 进化` with typo `銷` for `肖`.
    let boxes = vec![
        ob("英灵从", 220.0, 440.0, 430.0, 495.0),
        ob("A rcher", 740.0, 420.0, 860.0, 455.0),
        ob("者圣銷像 进化", 440.0, 440.0, 960.0, 495.0),
        ob("……大海的，记忆。回晕，开不黑暗。", 120.0, 520.0, 760.0, 560.0),
    ];
    let blank = RgbImage::new(64, 64);
    let mut op = AutoRaiseOp::with_single_record(AutoRaiseConfig::default(), None);
    op.stage = AutoRaiseStage::Ascend;
    let mut dev = DummyDevice::new();

    let r = op.step(&blank, &boxes, false, &mut dev);
    assert!(
        matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail == "tap_dismiss_ascend_result_banner"),
        "split Final Ascension OCR must trigger tap_dismiss_ascend_result_banner, got {r:?}"
    );
    assert_eq!(dev.taps.len(), 1);
}
