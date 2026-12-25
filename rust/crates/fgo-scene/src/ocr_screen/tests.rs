    use super::*;

    fn b(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> OcrBox {
        OcrBox {
            text: text.to_string(),
            score: 0.99,
            x0,
            y0,
            x1,
            y1,
        }
    }

    #[test]
    fn classifies_basic_ocr_screens_and_anchors() {
        struct SmokeCase {
            label: &'static str,
            boxes: Vec<OcrBox>,
            expected_screen: Screen,
            expected_reason: Option<&'static str>,
            expected_tap: Option<(i32, i32)>,
        }
        let cases = [
            SmokeCase {
                label: "result_bond",
                boxes: vec![
                    b("战斗结果", 525.0, 25.0, 755.0, 88.0),
                    b("与从者的牵绊", 110.0, 165.0, 310.0, 205.0),
                    b("请点击游戏界面", 500.0, 625.0, 780.0, 670.0),
                ],
                expected_screen: Screen::Result,
                expected_reason: Some("ocr_result_title"),
                expected_tap: None,
            },
            SmokeCase {
                label: "result_drop",
                boxes: vec![
                    b("获得的战利品", 110.0, 24.0, 360.0, 78.0),
                    b("下一步", 1040.0, 620.0, 1170.0, 670.0),
                ],
                expected_screen: Screen::Result,
                expected_reason: None,
                expected_tap: Some((1105, 645)),
            },
            SmokeCase {
                // Reproduces live log [T1099]: Result/Bond mentioning "牵绊" must never trigger EmptySpot.
                label: "bond_panel_not_empty_spot",
                boxes: vec![
                    b("与从者的牵绊", 110.0, 165.0, 310.0, 205.0),
                    b("牵绊点数 +815", 720.0, 180.0, 920.0, 215.0),
                ],
                expected_screen: Screen::Result,
                expected_reason: Some("ocr_result_panel"),
                expected_tap: None,
            },
            SmokeCase {
                label: "support",
                boxes: vec![b("助战选择", 80.0, 20.0, 240.0, 70.0)],
                expected_screen: Screen::Support,
                expected_reason: None,
                expected_tap: None,
            },
            SmokeCase {
                label: "formation",
                boxes: vec![
                    b("队伍编成", 80.0, 20.0, 240.0, 70.0),
                    b("开始任务", 1090.0, 635.0, 1250.0, 695.0),
                ],
                expected_screen: Screen::Formation,
                expected_reason: None,
                expected_tap: Some((1170, 665)),
            },
            SmokeCase {
                label: "formation_confirm",
                boxes: vec![
                    b("队伍确认", 1040.0, 15.0, 1250.0, 70.0),
                    b("战斗开始", 1090.0, 635.0, 1250.0, 695.0),
                ],
                expected_screen: Screen::Formation,
                expected_reason: None,
                expected_tap: Some((1170, 665)),
            },
        ];
        for c in cases {
            let hit = classify_ocr_boxes(&c.boxes, SCREEN_PRIORITY)
                .unwrap_or_else(|| panic!("case {} unclassified", c.label));
            assert_eq!(hit.screen, c.expected_screen, "case={}", c.label);
            if let Some(reason) = c.expected_reason {
                assert_eq!(hit.reason, reason, "case={}", c.label);
            }
            if c.expected_tap.is_some() || c.label == "result_bond" {
                assert_eq!(hit.tap, c.expected_tap, "case={}", c.label);
            }
        }
    }

    #[test]
    fn classifies_friend_request_and_friend_limit_overlays() {
        struct FriendCase {
            label: &'static str,
            boxes: Vec<OcrBox>,
            expected_screen: Screen,
            expected_reason: &'static str,
            expected_tap: Option<(i32, i32)>,
            check_not_explanation: bool,
        }
        let cases = [
            FriendCase {
                label: "legacy_decline",
                boxes: vec![
                    b("好友申请", 540.0, 160.0, 740.0, 210.0),
                    b("不申请", 320.0, 530.0, 440.0, 580.0),
                    b("申请", 820.0, 530.0, 940.0, 580.0),
                ],
                expected_screen: Screen::FriendRequest,
                expected_reason: "ocr_friend_request",
                expected_tap: Some((380, 555)),
                check_not_explanation: false,
            },
            FriendCase {
                label: "cn_decline",
                boxes: vec![
                    b("是否向提供支援的玩家发送好友申请？", 380.0, 140.0, 900.0, 220.0),
                    b("结束", 260.0, 585.0, 400.0, 635.0),
                    b("申请好友", 820.0, 585.0, 980.0, 635.0),
                ],
                expected_screen: Screen::FriendRequest,
                expected_reason: "ocr_friend_request",
                expected_tap: Some((330, 610)),
                check_not_explanation: false,
            },
            FriendCase {
                // Live 3-button layout with top-left counts must NOT trip `is_explanation_sheet`.
                label: "three_button_layout",
                boxes: vec![
                    b("好友数", 140.0, 48.0, 210.0, 72.0),
                    b("0/56", 250.0, 48.0, 315.0, 72.0),
                    b("关注数", 140.0, 86.0, 210.0, 110.0),
                    b("1/10", 255.0, 86.0, 315.0, 110.0),
                    b("是否对提供助战的玩家", 480.0, 145.0, 800.0, 180.0),
                    b("发出好友申请或者进行关注?", 440.0, 185.0, 840.0, 220.0),
                    b("教教我吧！希耶尔老师", 480.0, 375.0, 760.0, 405.0),
                    b("第七圣典・断罪死 等级4", 480.0, 415.0, 780.0, 445.0),
                    b("点击可查看从者的详细信息", 500.0, 535.0, 780.0, 565.0),
                    b("结束", 220.0, 600.0, 310.0, 645.0),
                    b("申请好友", 590.0, 600.0, 710.0, 645.0),
                    b("关注", 970.0, 600.0, 1060.0, 645.0),
                ],
                expected_screen: Screen::FriendRequest,
                expected_reason: "ocr_friend_request",
                expected_tap: Some((265, 623)),
                check_not_explanation: true,
            },
            FriendCase {
                // SAK-32 translucent friend-limit modal stacked over dimmed FriendRequest.
                label: "translucent_friend_limit_with_close",
                boxes: vec![
                    b("是否向提供支援的玩家", 460.0, 210.0, 820.0, 245.0),
                    b("发送好友申请？", 515.0, 248.0, 765.0, 282.0),
                    b("呆毛王的呆毛的好友数", 440.0, 315.0, 840.0, 355.0),
                    b("已达上限。", 550.0, 355.0, 730.0, 392.0),
                    b("关闭", 575.0, 535.0, 705.0, 585.0),
                    b("结束", 295.0, 598.0, 363.0, 634.0),
                    b("申请好友", 880.0, 598.0, 1020.0, 634.0),
                ],
                expected_screen: Screen::Dialog,
                expected_reason: "ocr_dialog_close_btn",
                expected_tap: Some((640, 560)),
                check_not_explanation: false,
            },
            FriendCase {
                label: "degraded_friend_limit_no_close_text",
                boxes: vec![
                    b("是否向提供支援的玩家发送好友申请？", 440.0, 215.0, 840.0, 275.0),
                    b("呆毛王的呆毛的好友数", 440.0, 315.0, 840.0, 355.0),
                    b("已达上限。", 550.0, 355.0, 730.0, 392.0),
                    b("结束", 295.0, 598.0, 363.0, 634.0),
                ],
                expected_screen: Screen::Dialog,
                expected_reason: "ocr_dialog_friend_limit",
                expected_tap: Some((640, 560)),
                check_not_explanation: false,
            },
            FriendCase {
                // Inline red warning with no centered `关闭` modal must still decline as FriendRequest.
                label: "inline_red_warning_no_modal",
                boxes: vec![
                    b("好友数", 110.0, 150.0, 175.0, 182.0),
                    b("0/106", 190.0, 150.0, 260.0, 182.0),
                    b("是否向提供支援的玩家", 455.0, 210.0, 825.0, 245.0),
                    b("发送好友申请？", 515.0, 248.0, 765.0, 282.0),
                    b("对方收到的好友申请数已达上限", 430.0, 305.0, 850.0, 340.0),
                    b("结束", 290.0, 595.0, 370.0, 635.0),
                    b("申请好友", 880.0, 595.0, 1020.0, 635.0),
                ],
                expected_screen: Screen::FriendRequest,
                expected_reason: "ocr_friend_request",
                expected_tap: Some((330, 615)),
                check_not_explanation: false,
            },
        ];

        for c in cases {
            if c.check_not_explanation {
                assert!(!is_explanation_sheet(&c.boxes), "case={}", c.label);
            }
            for nav_mode in [QuestNavMode::MainStory, QuestNavMode::ChaldeaGate] {
                let hit = classify_ocr_boxes_for_mode(&c.boxes, SCREEN_PRIORITY, nav_mode)
                    .unwrap_or_else(|| panic!("case {} mode={nav_mode:?} unclassified", c.label));
                assert_eq!(hit.screen, c.expected_screen, "case={} mode={nav_mode:?}", c.label);
                assert_eq!(hit.reason, c.expected_reason, "case={} mode={nav_mode:?}", c.label);
                assert_eq!(hit.tap, c.expected_tap, "case={} mode={nav_mode:?}", c.label);
            }
        }
        // Inline warning must also hold in PostBattle scoped states.
        let inline = vec![
            b("好友数", 110.0, 150.0, 175.0, 182.0),
            b("0/106", 190.0, 150.0, 260.0, 182.0),
            b("是否向提供支援的玩家", 455.0, 210.0, 825.0, 245.0),
            b("发送好友申请？", 515.0, 248.0, 765.0, 282.0),
            b("对方收到的好友申请数已达上限", 430.0, 305.0, 850.0, 340.0),
            b("结束", 290.0, 595.0, 370.0, 635.0),
            b("申请好友", 880.0, 595.0, 1020.0, 635.0),
        ];
        for state in [
            FlowState::PostBattle(PostBattlePhase::ResultTap),
            FlowState::PostBattle(PostBattlePhase::FriendPrompt),
        ] {
            let hit = classify_ocr_boxes_in_state(
                &inline,
                state.allowed_screens(),
                QuestNavMode::FreeFarm,
                state,
            )
            .expect("must classify as FriendRequest in PostBattle");
            assert_eq!(hit.screen, Screen::FriendRequest, "state={state:?}");
            assert_eq!(hit.tap, Some((330, 615)));
        }
    }

    #[test]
    fn classifies_battle_skill_modals_and_hud_without_hijacking_as_dialog() {
        let confirm = vec![
            b("技能使用", 560.0, 160.0, 720.0, 205.0),
            b("取消", 380.0, 460.0, 480.0, 510.0),
            b("决定", 800.0, 460.0, 900.0, 510.0),
        ];
        let hit = classify_ocr_boxes(&confirm, SCREEN_PRIORITY).expect("battle confirm modal");
        assert_eq!(hit.screen, Screen::BattleSkill);
        assert_eq!(hit.reason, "ocr_battle_modal");
        assert_eq!(hit.tap, None);

        let target = vec![
            b("请选择对象", 540.0, 145.0, 740.0, 185.0),
            b("时为朦胧的白垩之壁", 410.0, 230.0, 680.0, 265.0),
            b("战斗菜单", 1140.0, 200.0, 1250.0, 240.0),
            b("御主技能", 1140.0, 320.0, 1250.0, 360.0),
        ];
        let hit_target = classify_ocr_boxes(&target, SCREEN_PRIORITY).expect("battle target modal");
        assert_eq!(hit_target.screen, Screen::BattleSkill);
        assert_eq!(hit_target.reason, "ocr_battle_modal");

        let hud_only = vec![
            b("战斗菜单", 1140.0, 200.0, 1250.0, 240.0),
            b("御主技能", 1140.0, 320.0, 1250.0, 360.0),
        ];
        let hit_hud = classify_ocr_boxes(&hud_only, SCREEN_PRIORITY).expect("battle HUD fallback");
        assert_eq!(hit_hud.screen, Screen::BattleSkill);
        assert_eq!(hit_hud.reason, "ocr_battle_skill_hud");

        // Top-left menu navigation (`返回`/`关闭`) must block BattleSkill HUD fallback.
        let menu_guard = vec![
            b("返回", 40.0, 30.0, 120.0, 70.0),
            b("战斗菜单", 1140.0, 200.0, 1250.0, 240.0),
        ];
        assert!(classify_ocr_boxes(&menu_guard, SCREEN_PRIORITY).is_none());

        // Interrupted-battle recovery dialog is detected distinctly from generic Dialog.
        let interrupted = vec![
            b("是否继续中断的战斗？", 470.0, 250.0, 810.0, 300.0),
            b("否", 390.0, 540.0, 470.0, 585.0),
            b("是", 800.0, 540.0, 880.0, 585.0),
        ];
        assert!(is_interrupted_battle_prompt(&interrupted));
        let mut interrupted_with_login = interrupted;
        interrupted_with_login.push(b("请输入密码", 450.0, 325.0, 680.0, 365.0));
        assert!(!is_interrupted_battle_prompt(&interrupted_with_login));

        // Title screen (`区服选择` / `清除缓存` + `请点击游戏界面`) must never be classified as Result.
        let full_title = vec![
            b("清除缓存", 140.0, 535.0, 270.0, 575.0),
            b("区服选择", 1010.0, 535.0, 1140.0, 575.0),
            b("请点击游戏界面", 490.0, 610.0, 790.0, 655.0),
        ];
        let full_title_hit =
            classify_ocr_boxes(&full_title, SCREEN_PRIORITY).expect("full title classifies as Dialog");
        assert_eq!(full_title_hit.screen, Screen::Dialog);
        assert_eq!(full_title_hit.reason, "ocr_dialog_title_enter");

        let partial_title = vec![
            b("区服选择", 1100.0, 620.0, 1230.0, 665.0),
            b("请点击游戏界面", 490.0, 610.0, 790.0, 655.0),
        ];
        assert!(classify_ocr_boxes(&partial_title, SCREEN_PRIORITY).is_none());
    }

    #[test]
    fn respects_fsm_allowed_screens() {
        let boxes = vec![b("战斗结果", 525.0, 25.0, 755.0, 88.0)];
        assert!(classify_ocr_boxes(&boxes, &[Screen::Support, Screen::Formation]).is_none());
        assert_eq!(
            classify_ocr_boxes(&boxes, &[Screen::Result]).unwrap().screen,
            Screen::Result
        );
    }

    #[test]
    fn classifies_result_and_master_mission_screens() {
        let mission_popup = vec![
            b("御主任务", 500.0, 200.0, 620.0, 240.0),
            b("周常", 640.0, 200.0, 720.0, 240.0),
            b("-完成-", 560.0, 260.0, 680.0, 300.0),
        ];
        let hit = classify_ocr_boxes(&mission_popup, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Result);
        assert_eq!(hit.reason, "ocr_result_mission");
        assert_eq!(hit.tap, Some((640, 400)));

        // Live log [T210]/[T239]: garbled CN title/description ("通美") with reliable "Mission".
        let garbled_mission_popup = vec![
            b("通美10次任意美卡", 440.0, 190.0, 680.0, 220.0),
            b("御毒多8A0", 500.0, 220.0, 620.0, 245.0),
            b("Mission", 520.0, 165.0, 620.0, 190.0),
        ];
        assert_eq!(
            classify_ocr_boxes(&garbled_mission_popup, SCREEN_PRIORITY).unwrap().reason,
            "ocr_result_mission"
        );

        let exp_panel = vec![
            b("▶▶获得经验值", 100.0, 110.0, 320.0, 145.0),
            b("御主经验", 100.0, 265.0, 240.0, 290.0),
        ];
        assert_eq!(
            classify_ocr_boxes(&exp_panel, SCREEN_PRIORITY).unwrap().reason,
            "ocr_result_panel"
        );

        let reward = [b("请点击游戏界面", 500., 665., 780., 706.)];
        assert_eq!(
            classify_ocr_boxes(&reward, SCREEN_PRIORITY).unwrap().reason,
            "ocr_result_card"
        );

        let chapter_clear = vec![
            b("第五特异点", 140.0, 120.0, 340.0, 160.0),
            b("人理奠基值 A+", 760.0, 120.0, 960.0, 160.0),
            b("Order Complete", 440.0, 260.0, 840.0, 310.0),
            b("奠基复原", 440.0, 330.0, 840.0, 410.0),
        ];
        let clear_hit = classify_ocr_boxes(&chapter_clear, SCREEN_PRIORITY).unwrap();
        assert_eq!(clear_hit.screen, Screen::Result);
        assert_eq!(clear_hit.reason, "ocr_result_chapter_clear");
        assert_eq!(clear_hit.tap, Some((640, 400)));

        // Regular quest/mission "任务完成" banner must NOT trigger ocr_result_chapter_clear.
        let plain_mission_done = vec![b("任务完成", 540.0, 260.0, 740.0, 310.0)];
        assert!(classify_ocr_boxes(&plain_mission_done, &[Screen::Result]).is_none());

        // Master Mission menu screens must never be hijacked as Result; close centered popup first.
        let mission_menu = vec![
            b("返回", 40.0, 20.0, 120.0, 60.0),
            b("御主任务", 500.0, 20.0, 640.0, 60.0),
            b("周常", 200.0, 100.0, 280.0, 140.0),
            b("全部领取", 1050.0, 100.0, 1200.0, 140.0),
        ];
        assert!(classify_ocr_boxes(&mission_menu, &[Screen::Result]).is_none());
        let menu_close = classify_ocr_boxes(&mission_menu, SCREEN_PRIORITY).unwrap();
        assert_eq!(menu_close.reason, "ocr_dialog_master_mission_close");
        assert_eq!(menu_close.tap, Some((80, 40)));

        let cn_mission_menu = vec![
            b("关闭", 40.0, 18.0, 160.0, 72.0),
            b("御主任务", 950.0, 15.0, 1220.0, 75.0),
            b("Master Mission", 950.0, 75.0, 1220.0, 100.0),
            b("日常", 520.0, 130.0, 600.0, 170.0),
            b("周常", 640.0, 130.0, 720.0, 170.0),
            b("特殊", 760.0, 130.0, 840.0, 170.0),
            b("限定", 880.0, 130.0, 960.0, 170.0),
            b("圣晶片交换", 1030.0, 120.0, 1200.0, 170.0),
            b("已完成任务", 550.0, 200.0, 700.0, 235.0),
            b("统一领取", 1050.0, 200.0, 1200.0, 235.0),
        ];
        assert!(classify_ocr_boxes(&cn_mission_menu, &[Screen::Result]).is_none());
        let cn_menu_close = classify_ocr_boxes(&cn_mission_menu, SCREEN_PRIORITY).unwrap();
        assert_eq!(cn_menu_close.reason, "ocr_dialog_master_mission_close");
        assert_eq!(cn_menu_close.tap, Some((100, 45)));

        let mut cn_mission_with_popup = cn_mission_menu;
        cn_mission_with_popup.push(b("关闭", 590.0, 492.0, 688.0, 532.0));
        let popup_close = classify_ocr_boxes(&cn_mission_with_popup, SCREEN_PRIORITY).unwrap();
        assert_eq!(popup_close.reason, "ocr_dialog_close_btn");
        assert_eq!(popup_close.tap, Some((639, 512)));
    }

    #[test]
    fn classifies_reward_campaign_and_chapter_popups() {
        let progress_reward = vec![
            b("迸度报酬", 540.0, 180.0, 720.0, 220.0),
            b("获得", 600.0, 250.0, 680.0, 290.0),
            b("关闭", 590.0, 540.0, 690.0, 580.0),
        ];
        let hit_reward = classify_ocr_boxes(&progress_reward, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_reward.screen, Screen::Dialog);
        assert_eq!(hit_reward.reason, "ocr_dialog_reward");
        assert_eq!(hit_reward.tap, Some((640, 560)));

        let event_banner = vec![
            b("Final Order", 120.0, 100.0, 260.0, 140.0),
            b("「第2部 终章」临近！最终冲刺纪念活动", 300.0, 80.0, 900.0, 120.0),
            b("「主线关卡进度」限定任务举办中！", 300.0, 130.0, 900.0, 170.0),
            b("举办期间，可以获得最多20次的限定任务报酬作为礼物！", 260.0, 180.0, 900.0, 220.0),
        ];
        let hit_event = classify_ocr_boxes(
            &event_banner,
            &[Screen::Dialog, Screen::Banner, Screen::Support],
        )
        .unwrap();
        assert_eq!(hit_event.screen, Screen::Banner);
        assert_eq!(hit_event.reason, "ocr_banner_campaign");
        assert!(hit_event.tap.is_some_and(|(x, y)| x >= 1220 && y <= 60));

        let support_gone = vec![
            b("该支援角色不仔住。", 420.0, 260.0, 860.0, 310.0),
            b("退出", 590.0, 540.0, 690.0, 585.0),
        ];
        let hit_gone = classify_ocr_boxes(&support_gone, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_gone.screen, Screen::Dialog);
        assert_eq!(hit_gone.reason, "ocr_dialog_support_gone");
        assert_eq!(hit_gone.tap, Some((640, 563)));

        assert!(is_loading_or_battle_transition(&[b("加载中.", 900.0, 650.0, 1000.0, 690.0)]));
        assert!(is_loading_or_battle_transition(&[
            b("魔神哈帕斯", 350.0, 30.0, 480.0, 60.0),
            b("充能", 350.0, 60.0, 400.0, 80.0),
        ]));
        assert!(!is_loading_or_battle_transition(&[b("先发成员", 100.0, 100.0, 200.0, 130.0)]));

        let chapter_unlock = vec![
            b("第六特异点", 420.0, 70.0, 620.0, 110.0),
            b("神圣圆桌领域 卡美洛开放！", 280.0, 120.0, 780.0, 170.0),
        ];
        let hit_unlock = classify_ocr_boxes(&chapter_unlock, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_unlock.screen, Screen::Banner);
        assert_eq!(hit_unlock.reason, "ocr_banner_chapter_unlock");
        assert!(hit_unlock.tap.is_some_and(|(x, y)| x >= 1220 && y <= 60));

        // "免费条件达成" notice mentioning "第五特异点" + "开放权" must tap bottom "关闭".
        let free_unlock = vec![
            b("通关『第五特异点 北美神话大战 合众为一』", 300.0, 15.0, 820.0, 45.0),
            b("免费条件达成", 520.0, 110.0, 760.0, 150.0),
            b("『灵衣「夏日猎手」开放权』", 440.0, 270.0, 840.0, 305.0),
            b("关闭", 580.0, 535.0, 700.0, 585.0),
        ];
        let hit_free = classify_ocr_boxes(&free_unlock, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_free.screen, Screen::Dialog);
        assert_eq!(hit_free.reason, "ocr_dialog_reward");
        assert_eq!(hit_free.tap, Some((640, 560)));

        // QuestDetail in Camelot mentioning "开放" must classify as QuestDetail, never Dialog close.
        let camelot_quest_detail = vec![
            b("管理室", 90.0, 30.0, 170.0, 60.0),
            b("第六特异点 A.D.1273", 880.0, 55.0, 1180.0, 85.0),
            b("东之村的冒险", 720.0, 180.0, 960.0, 220.0),
            b("消费AP 19", 980.0, 180.0, 1120.0, 220.0),
            b("通关后开放自由关卡", 720.0, 320.0, 1020.0, 360.0),
        ];
        assert_eq!(
            classify_ocr_boxes(&camelot_quest_detail, SCREEN_PRIORITY).unwrap().screen,
            Screen::QuestDetail
        );

        let box_full = vec![
            b("概念礼装持有数已达上限，无法开始任务。", 320.0, 220.0, 960.0, 280.0),
            b("关闭", 580.0, 540.0, 700.0, 590.0),
        ];
        let hit_full = classify_ocr_boxes(&box_full, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_full.screen, Screen::Dialog);
        assert_eq!(hit_full.reason, "ocr_dialog_box_full");
        assert_eq!(hit_full.tap, None);

        // Daily mission completion popup (live log [T383]) over background top-left "关闭".
        let daily_mission = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("每日任务", 420.0, 230.0, 560.0, 270.0),
            b("获得", 600.0, 290.0, 680.0, 330.0),
            b("一完成一", 540.0, 340.0, 680.0, 380.0),
        ];
        let hit_daily = classify_ocr_boxes_for_mode(
            &daily_mission,
            SCREEN_PRIORITY,
            QuestNavMode::FreeFarm,
        )
        .unwrap();
        assert_eq!(hit_daily.screen, Screen::Dialog);
        assert_eq!(hit_daily.reason, "ocr_dialog_daily_mission");
        assert_eq!(hit_daily.tap, Some((841, 563)));
    }

    #[test]
    fn closes_empty_spot_drawer_via_top_left_close_without_hijacking_quest_detail() {
        // Case 1: Empty spot drawer with explicit "没有相关任务。" notice.
        let empty_with_notice = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("西之村", 220.0, 460.0, 310.0, 495.0),
            b("没有相关任务。", 480.0, 330.0, 760.0, 380.0),
        ];
        let hit = classify_ocr_boxes(&empty_with_notice, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::EmptySpot);
        assert_eq!(hit.reason, "ocr_empty_spot_close");
        assert_eq!(hit.tap, Some((95, 42)));

        // Case 2: Live log [T9731] OCR boxes where "没有相关任务。" was omitted/unrecognized,
        // but top-left "关闭" + bottom-left AP/level HUD are present with no quest cards.
        let empty_hud_only = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("西之村", 220.0, 460.0, 310.0, 495.0),
            b("等級108/70", 190.0, 620.0, 340.0, 650.0),
            b("行动力104/129", 190.0, 655.0, 340.0, 680.0),
            b("完全回复剩余02:00:35", 190.0, 685.0, 360.0, 708.0),
        ];
        let hit2 = classify_ocr_boxes(&empty_hud_only, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::EmptySpot);
        assert_eq!(hit2.reason, "ocr_empty_spot_close");
        assert_eq!(hit2.tap, Some((95, 42)));

        // Case 3: Normal QuestDetail drawer also has top-left "关闭" and bottom-left AP HUD,
        // but has right-panel "消费AP" -> must classify as QuestDetail, never Dialog close.
        let normal_spot_drawer = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("东之村", 220.0, 460.0, 310.0, 495.0),
            b("告示死亡之丧钟（1/2）", 720.0, 160.0, 1020.0, 200.0),
            b("消费AP 19", 980.0, 180.0, 1120.0, 220.0),
            b("行动力104/129", 190.0, 655.0, 340.0, 680.0),
        ];
        let hit3 = classify_ocr_boxes(&normal_spot_drawer, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit3.screen, Screen::QuestDetail);
        assert_eq!(hit3.reason, "ocr_quest_detail");

        // Case 4: Free-Quest-only spot drawer (live Camelot 晚钟庙 screenshot: 自由关卡 + 宣告死亡的天使
        // + AP 19 + -完成-) must classify as EmptySpot so auto-push closes back to StoryMap.
        let free_quest_only = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("晚钟庙", 260.0, 460.0, 340.0, 495.0),
            b("上次执行", 600.0, 130.0, 680.0, 152.0),
            b("自由", 650.0, 165.0, 740.0, 205.0),
            b("宣告死亡的天使", 760.0, 135.0, 920.0, 160.0),
            b("自由关卡", 760.0, 165.0, 840.0, 185.0),
            b("消耗AP 19", 760.0, 190.0, 850.0, 220.0),
            b("推荐等级66", 1040.0, 125.0, 1120.0, 165.0),
            b("-完成-", 650.0, 235.0, 740.0, 260.0),
        ];
        let hit4 = classify_ocr_boxes(&free_quest_only, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit4.screen, Screen::EmptySpot);
        assert_eq!(hit4.reason, "ocr_empty_spot_only_free_quest");
        assert_eq!(hit4.tap, Some((95, 42)));

        // Case 5: Spot drawer with BOTH a Main Quest (top) and a Free Quest (bottom) must
        // classify as QuestDetail and anchor its tap on the Main Quest card.
        let main_and_free = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("主线关卡", 650.0, 165.0, 740.0, 205.0),
            b("消费AP 19", 760.0, 190.0, 850.0, 220.0),
            b("自由关卡", 650.0, 325.0, 740.0, 365.0),
            b("消费AP 20", 760.0, 350.0, 850.0, 380.0),
        ];
        let hit5 = classify_ocr_boxes(&main_and_free, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit5.screen, Screen::QuestDetail);
        assert_eq!(hit5.tap, Some((820, 185)));

        // Case 6 (live Camelot 东之村): top card is Main Quest whose stylized "主线" art badge
        // was missed by OCR, while bottom card (y > 265) clearly shows "自由关卡".
        // Must still classify as QuestDetail and tap the top card (y < 265), never EmptySpot.
        let east_village_mixed = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("炎之村", 760.0, 135.0, 860.0, 165.0),
            b("消耗AP 19", 760.0, 190.0, 850.0, 220.0),
            b("自由关卡", 650.0, 325.0, 740.0, 365.0),
            b("消耗AP 19", 760.0, 350.0, 850.0, 380.0),
        ];
        let hit6 = classify_ocr_boxes(&east_village_mixed, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit6.screen, Screen::QuestDetail);
        assert_eq!(hit6.reason, "ocr_quest_detail");
        assert!(hit6.tap.is_some_and(|(_, y)| y < 265));

        // Case 7 (live Camelot 圣都市街 screenshot): top card is a locked gray Interlude
        // ("通关终局特异点后开放" / "开放条件缓和中！" / "AP 0") above a green Free Quest ("自由关卡").
        // Must classify as EmptySpot so auto-push closes back to StoryMap instead of tapping the locked card.
        let locked_interlude_and_free = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("圣都市街", 220.0, 460.0, 330.0, 495.0),
            b("终局特异点通关&灵基再临第2阶段&牵绊Lv.4后开放", 570.0, 135.0, 1020.0, 165.0),
            b("通关终局特异点后开放", 580.0, 195.0, 820.0, 225.0),
            b("AP 0", 580.0, 230.0, 650.0, 255.0),
            b("推荐等级60", 1040.0, 125.0, 1120.0, 165.0),
            b("开放条件缓和中！ 剩余 19日", 720.0, 260.0, 1100.0, 288.0),
            b("自由关卡", 650.0, 340.0, 740.0, 415.0),
            b("理想都市", 760.0, 345.0, 880.0, 375.0),
            b("AP 20", 690.0, 405.0, 770.0, 430.0),
            b("推荐等级70", 1040.0, 335.0, 1120.0, 375.0),
        ];
        let hit7 = classify_ocr_boxes(&locked_interlude_and_free, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit7.screen, Screen::EmptySpot);
        assert_eq!(hit7.reason, "ocr_empty_spot_only_free_quest");
        assert_eq!(hit7.tap, Some((95, 42)));

        // Case 8: Story-only QuestDetail card with split AP and top-right 无战斗 badge.
        let story_card = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("人类最古老的要塞都市", 610.0, 140.0, 880.0, 170.0),
            b("无战斗", 1120.0, 125.0, 1215.0, 153.0),
            b("消耗", 620.0, 185.0, 680.0, 205.0),
            b("任务进行度", 760.0, 185.0, 860.0, 205.0),
            b("AP 0", 620.0, 215.0, 680.0, 240.0),
        ];
        let hit8 = classify_ocr_boxes(&story_card, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit8.screen, Screen::QuestDetail);
        assert_eq!(hit8.reason, "ocr_quest_detail");
        let tap8 = hit8.tap.unwrap();
        assert!(tap8.1 >= 180 && tap8.0 < 1100, "must anchor card body not 无战斗: {tap8:?}");

        // Case 9: Solomon boss card where "AP 0" reads as "APO" and "推荐"/"等级85" split.
        let solomon_card = vec![
            b("关闭", 78.0, 48.0, 138.0, 80.0),
            b("冠位时间神殿 所罗门", 872.0, 22.0, 1278.0, 72.0),
            b("终局特异点", 1002.0, 74.0, 1144.0, 102.0),
            b("情报室佛劳洛斯 最终战、", 782.0, 152.0, 996.0, 176.0),
            b("BOFI BAEER", 786.0, 182.0, 954.0, 200.0),
            b("APO", 790.0, 228.0, 838.0, 252.0),
            b("推荐", 1136.0, 136.0, 1174.0, 158.0),
            b("毎線85傾向", 1128.0, 158.0, 1230.0, 181.0),
        ];
        let hit9 = classify_ocr_boxes(&solomon_card, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit9.screen, Screen::QuestDetail);
        assert_eq!(hit9.reason, "ocr_quest_detail");
        let tap9 = hit9.tap.unwrap();
        assert!((700..=1180).contains(&tap9.0) && (140..=265).contains(&tap9.1), "tap9={tap9:?}");

        // Case 10: Solomon band-of-light card where tiny `任务进行度` is missed.
        let band_of_light = vec![
            b("关闭", 68.0, 24.0, 148.0, 64.0),
            b("冠位时间神殿 所罗门", 872.0, 22.0, 1260.0, 72.0),
            b("终局特异点", 1002.0, 74.0, 1144.0, 102.0),
            b("光带玉座", 772.0, 133.0, 862.0, 157.0),
            b("Main Quest", 772.0, 165.0, 910.0, 185.0),
            b("失败时无消耗", 805.0, 190.0, 915.0, 210.0),
            b("AP 0", 775.0, 212.0, 835.0, 236.0),
            b("可使用续关道具！", 770.0, 250.0, 940.0, 275.0),
            b("行动力 131/131", 210.0, 660.0, 340.0, 690.0),
        ];
        let hit10 = classify_ocr_boxes(&band_of_light, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit10.screen, Screen::QuestDetail);
        assert_eq!(hit10.reason, "ocr_quest_detail");
        assert!(classify_ocr_boxes(&band_of_light, &[Screen::EmptySpot]).is_none());
    }

    #[test]
    fn classifies_quest_start_confirmation_modals() {
        let cases = [
            (
                "story_only_renwu_kaishi",
                vec![
                    b("人类最古老的要塞都市", 460.0, 165.0, 820.0, 205.0),
                    b("该任务没有战斗", 520.0, 320.0, 760.0, 360.0),
                    b("是否开始任务？", 520.0, 460.0, 760.0, 500.0),
                    b("取消", 390.0, 540.0, 510.0, 585.0),
                    b("任务开始", 760.0, 540.0, 910.0, 585.0),
                ],
                "ocr_dialog_yes",
                Some((835, 563)),
                false,
            ),
            (
                "pre_battle_kaishi_with_cancel",
                vec![
                    b("关闭", 68.0, 24.0, 148.0, 64.0),
                    b("该关卡", 585.0, 290.0, 695.0, 325.0),
                    b("将在战斗前进行编队。", 480.0, 325.0, 800.0, 365.0),
                    b("是否开始关卡？", 525.0, 385.0, 755.0, 425.0),
                    b("取消", 340.0, 535.0, 520.0, 585.0),
                    b("开始", 740.0, 535.0, 930.0, 585.0),
                    b("行动力 18/131", 210.0, 660.0, 340.0, 690.0),
                ],
                "ocr_dialog_yes",
                Some((835, 560)),
                true,
            ),
            (
                "pre_battle_kaishi_no_cancel_fallback",
                vec![
                    b("关闭", 68.0, 24.0, 148.0, 64.0),
                    b("该关卡", 585.0, 290.0, 695.0, 325.0),
                    b("将在战斗前进行编队。", 480.0, 325.0, 800.0, 365.0),
                    b("是否开始关卡？", 525.0, 385.0, 755.0, 425.0),
                    b("开始", 740.0, 535.0, 930.0, 585.0),
                    b("行动力 18/131", 210.0, 660.0, 340.0, 690.0),
                ],
                "ocr_dialog_start_quest",
                Some((835, 560)),
                true,
            ),
        ];
        for (label, boxes, reason, tap, reject_empty_spot) in cases {
            let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY)
                .unwrap_or_else(|| panic!("{label} unclassified"));
            assert_eq!(hit.screen, Screen::Dialog, "case={label}");
            assert_eq!(hit.reason, reason, "case={label}");
            assert_eq!(hit.tap, tap, "case={label}");
            if reject_empty_spot {
                assert!(classify_ocr_boxes(&boxes, &[Screen::EmptySpot]).is_none(), "case={label}");
            }
        }
    }

    #[test]
    fn classifies_solomon_bond_tutorial_and_mission_tutorial_as_banner() {
        // Reproduces live log [T653]-[T687] / logs/last_unknown.png:
        // Solomon bond-level ATK bonus tutorial modal over Support.
        let solomon_tutorial = vec![
            b("在「终局特异点 冠位时间神殿 所罗门」的关卡中，", 680.0, 48.0, 1170.0, 80.0),
            b("若己方从者的羁绊等级≥Lv.5时，", 680.0, 88.0, 1050.0, 120.0),
            b("攻击威力提升！", 460.0, 380.0, 740.0, 425.0),
            b("和羁绊最深的从者们一起战斗吧！", 310.0, 625.0, 890.0, 675.0),
        ];
        let hit = classify_ocr_boxes(
            &solomon_tutorial,
            &[Screen::Dialog, Screen::Banner, Screen::Support],
        )
        .unwrap();
        assert_eq!(hit.screen, Screen::Banner);
        assert_eq!(hit.reason, "ocr_banner_tutorial");
        assert_eq!(hit.tap, Some((1245, 34)));

        // Generic tutorial with explicit OCR-detected top-right `×`.
        let generic_tutorial = vec![
            b("×", 1230.0, 18.0, 1260.0, 48.0),
            b("Mission Tutorial", 1180.0, 200.0, 1220.0, 500.0),
            b("新功能说明", 540.0, 120.0, 740.0, 160.0),
        ];
        let hit2 = classify_ocr_boxes(&generic_tutorial, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Banner);
        assert_eq!(hit2.reason, "ocr_banner_tutorial");
        assert_eq!(hit2.tap, Some((1245, 33)));

        // Must never hijack BattleCommand or Story screens that happen to have a stray `X`.
        let battle_cmd = vec![
            b("X", 1220.0, 20.0, 1250.0, 50.0),
            b("返回", 1100.0, 635.0, 1200.0, 680.0),
        ];
        assert!(classify_ocr_boxes(&battle_cmd, SCREEN_PRIORITY).is_none());

        let story = vec![
            b("跳过", 1140.0, 20.0, 1220.0, 55.0),
            b("X", 1235.0, 20.0, 1265.0, 55.0),
        ];
        let hit_story = classify_ocr_boxes(&story, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_story.screen, Screen::Story);
        assert_eq!(hit_story.tap, Some((1180, 38)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn classifies_special_ascension_banner_by_diamond_x_on_tick_one() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/26_banner_special_ascension.png");
        let raw = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()))
            .to_rgb8();
        let logical =
            image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle);
        let boxes = crate::vision_ocr::ocr_image_logical(&logical);
        let hit = classify_ocr_with_frame(
            &boxes,
            FlowState::Navigating.allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::Navigating,
            Some(&logical),
        )
        .unwrap_or_else(|| {
            panic!(
                "special ascension banner unclassified: {}",
                summarize_ocr_boxes(&boxes, 25)
            )
        });
        assert_eq!(hit.screen, Screen::Banner);
        assert_eq!(hit.reason, "ocr_banner_tutorial");
        let (tx, ty) = hit.tap.expect("expected diamond X tap");
        assert!(
            (1242..=1248).contains(&tx) && (28..=34).contains(&ty),
            "unexpected diamond X tap: ({tx},{ty})"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn classifies_multipage_parchment_tutorial_cards_with_next_button() {
        // Real `队伍编成是什么？` card inside `FormingParty` (where `Screen::Banner` is banned
        // and `"队伍编成"` substring would otherwise suppress `match_dialog`).
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/27_tutorial_card_formation.png");
        let raw = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()))
            .to_rgb8();
        let logical =
            image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle);
        let boxes = crate::vision_ocr::ocr_image_logical(&logical);
        let hit = classify_ocr_with_frame(
            &boxes,
            FlowState::FormingParty.allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::FormingParty,
            Some(&logical),
        )
        .unwrap_or_else(|| {
            panic!(
                "formation tutorial card unclassified: {}",
                summarize_ocr_boxes(&boxes, 25)
            )
        });
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_tutorial_next");
        let (tx, ty) = hit.tap.expect("expected 前进 tap");
        assert!(
            (1020..=1255).contains(&tx) && (580..=705).contains(&ty),
            "unexpected 前进 tap: ({tx},{ty})"
        );

        // Synthetic reproduction of `1797923804_unknown` (`好友与关注是` + bottom-right `前进`).
        let friend_card = vec![
            b("好友与关注是", 96.0, 56.0, 420.0, 94.0),
            b("在选择助战从者时，将能够优先显示。", 98.0, 168.0, 558.0, 202.0),
            b("前进", 1100.0, 656.0, 1176.0, 696.0),
        ];
        let f_hit = classify_ocr_boxes_in_state(
            &friend_card,
            FlowState::PostBattle(crate::PostBattlePhase::FriendPrompt).allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::PostBattle(crate::PostBattlePhase::FriendPrompt),
        )
        .expect("expected friend tutorial card hit");
        assert_eq!(f_hit.screen, Screen::Dialog);
        assert_eq!(f_hit.reason, "ocr_dialog_tutorial_next");
        assert_eq!(f_hit.tap, Some((1138, 676)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn classifies_tutorial_spotlight_real_screenshots() {
        // Real dimmed Fuyuki new-player map spotlight (no `×`, `管理室` visible, `下一个` may blur).
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/22_tutorial_spotlight_map.png");
        let img = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()))
            .to_rgb8();
        let boxes = crate::vision_ocr::ocr_image_logical(&img);
        let hit = classify_ocr_with_frame(
            &boxes,
            FlowState::Init.allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::Init,
            Some(&img),
        )
        .unwrap_or_else(|| panic!("unclassified: {}", summarize_ocr_boxes(&boxes, 25)));
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_tutorial_spotlight_right");
        let (tx, ty) = hit.tap.expect("expected spotlight tap");
        assert!(
            (560..=720).contains(&tx) && (320..=450).contains(&ty),
            "tap ({tx},{ty}) missed spotlight node"
        );

        // Real dimmed battle skill spotlight (Mash S2): must classify as `Dialog` even in
        // `Battle:Anim` and `Battle:Plan` (where `Screen::Banner` remains strictly disallowed).
        let skill_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/23_tutorial_spotlight_battle_skill.png");
        let skill_img = image::open(&skill_path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", skill_path.display()))
            .to_rgb8();
        let skill_boxes = crate::vision_ocr::ocr_image_logical(&skill_img);
        for st in [
            FlowState::InBattle(crate::BattlePhase::Animating),
            FlowState::InBattle(crate::BattlePhase::SkillPlanning),
        ] {
            assert!(!st.allowed_screens().contains(&Screen::Banner));
            let s_hit = classify_ocr_with_frame(
                &skill_boxes,
                st.allowed_screens(),
                QuestNavMode::MainStory,
                st,
                Some(&skill_img),
            )
            .unwrap_or_else(|| {
                panic!(
                    "battle spotlight unclassified in {st:?}: {}",
                    summarize_ocr_boxes(&skill_boxes, 25)
                )
            });
            assert_eq!(s_hit.screen, Screen::Dialog);
            assert_eq!(s_hit.reason, "ocr_tutorial_spotlight_down");
            let (sx, sy) = s_hit.tap.expect("expected skill spotlight tap");
            assert!(
                (133..=193).contains(&sx) && (543..=603).contains(&sy),
                "tap ({sx},{sy}) missed Mash S2"
            );
        }

        // Real 3-chevron command-card spotlight (no `请点击` phrase): must classify in
        // `Battle:Plan` / `Battle:Anim` and target the card face (`y ∈ 450..560`), not `20%`.
        let cards_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/24_tutorial_spotlight_command_cards.png");
        let cards_img = image::open(&cards_path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", cards_path.display()))
            .to_rgb8();
        let cards_boxes = crate::vision_ocr::ocr_image_logical(&cards_img);
        let c_hit = classify_ocr_with_frame(
            &cards_boxes,
            FlowState::InBattle(crate::BattlePhase::Animating).allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::InBattle(crate::BattlePhase::Animating),
            Some(&cards_img),
        )
        .unwrap_or_else(|| {
            panic!(
                "command card spotlight unclassified: {}",
                summarize_ocr_boxes(&cards_boxes, 25)
            )
        });
        assert_eq!(c_hit.screen, Screen::Dialog);
        assert_eq!(c_hit.reason, "ocr_tutorial_spotlight_down");
        let (cx, cy) = c_hit.tap.expect("expected card spotlight tap");
        let in_card_x =
            (100..=185).contains(&cx) || (345..=435).contains(&cx) || (595..=685).contains(&cx);
        assert!(
            in_card_x && (450..=560).contains(&cy),
            "card tap ({cx},{cy}) missed all 3 spotlighted card bodies"
        );

        // Real brighter semi-transparent Da Vinci enhance spotlight (`d30=0.492, d60=0.863, p50=30.5`)
        // in `InStory` state: standalone `点击` + right-pointing cyan chevron hits `从者强化`.
        let enh_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/25_tutorial_spotlight_enhance.png");
        let enh_img = image::open(&enh_path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", enh_path.display()))
            .to_rgb8();
        let enh_boxes = crate::vision_ocr::ocr_image_logical(&enh_img);
        let enh_hit = classify_ocr_with_frame(
            &enh_boxes,
            FlowState::InStory.allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::InStory,
            Some(&enh_img),
        )
        .unwrap_or_else(|| {
            panic!(
                "enhance tutorial spotlight unclassified: {}",
                summarize_ocr_boxes(&enh_boxes, 25)
            )
        });
        assert_eq!(enh_hit.screen, Screen::Dialog);
        assert_eq!(enh_hit.reason, "ocr_tutorial_spotlight_right");
        let (ex, ey) = enh_hit.tap.expect("expected enhance spotlight tap");
        assert!(
            (720..=1150).contains(&ex) && (130..=215).contains(&ey),
            "enhance tap ({ex},{ey}) missed 从者强化 button"
        );

        // Even with a non-whitelisted prompt (`可将战斗速度切换为高速模式`), triple-lock
        // (dark mask + cyan chevron + `点击` label) still classifies cleanly.
        let speed_boxes = vec![
            b("可将战斗速度", 740.0, 320.0, 960.0, 356.0),
            b("切换为高速模式", 720.0, 356.0, 980.0, 392.0),
            b("点击", 112.0, 404.0, 218.0, 450.0),
        ];
        let sp_hit = classify_ocr_with_frame(
            &speed_boxes,
            FlowState::InBattle(crate::BattlePhase::SkillPlanning).allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::InBattle(crate::BattlePhase::SkillPlanning),
            Some(&skill_img),
        )
        .expect("non-whitelisted tutorial prompt with 点击 + chevron should match");
        assert_eq!(sp_hit.screen, Screen::Dialog);
        assert_eq!(sp_hit.reason, "ocr_tutorial_spotlight_down");

        // Excluded prompts (`请点击游戏界面`, `请点击「强化」按钮`) must never trigger spotlight.
        let excluded_result = vec![
            b("请点击游戏界面", 500.0, 625.0, 780.0, 670.0),
            b("点击", 112.0, 404.0, 218.0, 450.0),
        ];
        assert!(
            match_tutorial_spotlight(&excluded_result, "请点击游戏界面点击", Some(&skill_img))
                .is_none()
        );
        let excluded_enhance = vec![b("请点击「强化」按钮", 388.0, 110.0, 616.0, 142.0)];
        assert!(
            match_tutorial_spotlight(&excluded_enhance, "请点击「强化」按钮", Some(&skill_img))
                .is_none()
        );

        // Even with battle-modal text (`请选择对象`), a real dark-masked spotlight frame bypasses
        // `is_battle_modal` so target-selection tutorials remain actionable.
        let mut target_tut = skill_boxes.clone();
        target_tut.push(b("请选择对象", 540.0, 160.0, 740.0, 196.0));
        let t_hit = classify_ocr_with_frame(
            &target_tut,
            FlowState::InBattle(crate::BattlePhase::SkillDispatching).allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::InBattle(crate::BattlePhase::SkillDispatching),
            Some(&skill_img),
        )
        .expect("target tutorial spotlight should bypass is_battle_modal");
        assert_eq!(t_hit.screen, Screen::Dialog);
        assert_eq!(t_hit.reason, "ocr_tutorial_spotlight_down");
    }

    #[test]
    fn classifies_tutorial_spotlight_synthetic_fallbacks() {
        // Frame-less StoryMap fallback when `下一个` is misread as `トー` / `-↑`.
        let arrow_only = vec![
            b("请点击标有下一步的地标", 434.0, 48.0, 846.0, 88.0),
            b("来进行下一个剧情任务", 442.0, 82.0, 828.0, 126.0),
            b("トー", 592.0, 244.0, 652.0, 278.0),
            b("点击〉", 322.0, 334.0, 488.0, 438.0),
        ];
        let h_arrow = classify_ocr_boxes(&arrow_only, SCREEN_PRIORITY).unwrap();
        assert_eq!(h_arrow.screen, Screen::Dialog);
        assert_eq!(h_arrow.reason, "ocr_tutorial_spotlight_arrow");
        let (ax, ay) = h_arrow.tap.expect("expected arrow fallback tap");
        assert!((580..=700).contains(&ax) && (330..=440).contains(&ay), "tap=({ax},{ay})");

        // `下一个` primary anchor (frame-less).
        let next_only = vec![
            b("请点击标有下一步的地标", 434.0, 48.0, 846.0, 88.0),
            b("下一个", 595.0, 244.0, 685.0, 278.0),
        ];
        let h_next = classify_ocr_boxes(&next_only, SCREEN_PRIORITY).unwrap();
        assert_eq!(h_next.screen, Screen::Dialog);
        assert_eq!(h_next.reason, "ocr_tutorial_spotlight_next");
        let (nx, ny) = h_next.tap.expect("expected next fallback tap");
        assert!((580..=700).contains(&nx) && (330..=440).contains(&ny), "tap=({nx},{ny})");

        // Without any spotlight anchor, never blindly tap.
        let no_anchor = vec![
            b("请点击标有下一步的地标", 434.0, 48.0, 846.0, 88.0),
            b("管理室", 26.0, 26.0, 150.0, 58.0),
        ];
        assert!(classify_ocr_boxes(&no_anchor, SCREEN_PRIORITY).is_none());
    }

    #[test]
    fn recovers_present_box_via_screen_graph_without_ad_hoc_rules() {
        let present_box = vec![
            b("关闭", 50.0, 20.0, 150.0, 60.0),
            b("礼物箱", 210.0, 22.0, 340.0, 62.0),
            b("全部领取", 980.0, 635.0, 1180.0, 685.0),
        ];
        let hit = classify_ocr_boxes(&present_box, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "nav_exit_present_box");
        assert_eq!(hit.tap, Some((100, 40)));
    }

    #[test]
    fn classifies_cn_continue_defeat_modal_during_battle_animating() {
        // Reproduces live Goetia defeat screenshot: `续关` / `是否使用3划令咒、圣晶石，或者灵脉石续关？`
        // with `使用灵脉石`, `使用令咒`, `使用圣晶石`, `撤退`, `无法获得战利品`.
        let boxes = vec![
            b("魔神王盖提亚", 420.0, 50.0, 560.0, 75.0),
            b("续关", 580.0, 170.0, 700.0, 220.0),
            b("是否使用3划令咒、圣晶石，或者灵脉石续关？", 360.0, 265.0, 920.0, 295.0),
            b("使用灵脉石", 240.0, 340.0, 420.0, 390.0),
            b("使用令咒", 550.0, 340.0, 730.0, 390.0),
            b("使用圣晶石", 860.0, 340.0, 1040.0, 390.0),
            b("撤退", 560.0, 430.0, 720.0, 480.0),
            b("无法获得战利品", 530.0, 540.0, 750.0, 580.0),
        ];
        let hit = classify_ocr_boxes(&boxes, &[Screen::Network, Screen::Dialog, Screen::BattleSkill, Screen::Defeat, Screen::Result, Screen::Story]).unwrap();
        assert_eq!(hit.screen, Screen::Defeat);
        assert_eq!(hit.reason, "ocr_defeat");
    }

    #[test]
    fn classifies_movie_playback_confirmation_modal_to_decline_not_watch() {
        // Reproduces live log RUN #166 [T947..T952] where the Part 1.5 PV modal fell through to
        // UNKNOWN -> unknown_close tapping (838, 562) (`收看`).
        let boxes = vec![
            b("播放影片", 580.0, 125.0, 700.0, 165.0),
            b("「第1.5部 预告」", 520.0, 215.0, 760.0, 255.0),
            b("【下载资源大小：47.44MB】", 450.0, 265.0, 830.0, 300.0),
            b("是否播放该影片？", 530.0, 320.0, 750.0, 355.0),
            b("※推荐连接Wi-Fi后收看。", 480.0, 375.0, 800.0, 405.0),
            b("※即使现在不收看，之后也可以在图鉴中重新收看。", 340.0, 410.0, 940.0, 440.0),
            b("不收看", 370.0, 538.0, 510.0, 586.0),
            b("收看", 778.0, 538.0, 898.0, 586.0),
        ];
        let hit = classify_ocr_boxes(
            &boxes,
            crate::fsm::FlowState::PostBattle(crate::fsm::PostBattlePhase::ResultTap)
                .allowed_screens(),
        )
        .unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_skip_movie");
        assert_eq!(hit.tap, Some((440, 562)));

        // Fallback when OCR misses the `不收看` button box must still tap left (440, 562), never `收看`.
        let boxes_no_btn: Vec<OcrBox> = boxes.into_iter().filter(|x| x.text != "不收看").collect();
        let hit2 = classify_ocr_boxes(
            &boxes_no_btn,
            crate::fsm::FlowState::PostBattle(crate::fsm::PostBattlePhase::ResultTap)
                .allowed_screens(),
        )
        .unwrap();
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_skip_movie");
        assert_eq!(hit2.tap, Some((440, 562)));
    }

    #[test]
    fn classifies_title_screen_tap_to_enter_game() {
        let boxes = vec![
            b("适龄提示", 1090.0, 75.0, 1170.0, 105.0),
            b("命运—冠位指定 断章：残存诗篇", 440.0, 460.0, 840.0, 495.0),
            b("清除缓存", 140.0, 535.0, 270.0, 575.0),
            b("点击屏幕", 555.0, 530.0, 725.0, 575.0),
            b("区服选择", 1010.0, 535.0, 1140.0, 575.0),
            b("版本号 2.129.0", 120.0, 665.0, 260.0, 695.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_title_enter");
        assert_eq!(hit.tap, Some((640, 553)));

        // When pulsing `点击屏幕` blinks out, `清除缓存` + `区服选择` still matches and taps center safely.
        let boxes_blinked: Vec<OcrBox> = boxes.into_iter().filter(|x| x.text != "点击屏幕").collect();
        let hit2 = classify_ocr_boxes(&boxes_blinked, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_title_enter");
        assert_eq!(hit2.tap, Some((640, 450)));
    }

    #[test]
    fn classifies_story_dialogue_choice_when_dimmed_skip_is_missed() {
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796400458_unknown");
        if !pack_dir.is_dir() {
            return;
        }
        let sample = crate::regression_pack::load_regression_pack(&pack_dir)
            .expect("load 1796400458_unknown pack");
        let boxes = sample.ocr_boxes;
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Story);
        assert_eq!(hit.reason, "ocr_story_choice");
        assert_eq!(hit.tap, Some((635, 216)));

        // Even if top-right `跳过` IS read alongside the choice bars, still tap choice #1 directly.
        let mut with_skip = boxes;
        with_skip.push(b("跳过", 1160.0, 20.0, 1240.0, 58.0));
        let hit2 = classify_ocr_boxes(&with_skip, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Story);
        assert_eq!(hit2.reason, "ocr_story_choice");
        assert_eq!(hit2.tap, Some((635, 216)));

        // Must never misclassify a generic two-line notice as a story choice.
        let notice = vec![
            b("任务完成", 540.0, 200.0, 740.0, 240.0),
            b("获得报酬", 540.0, 320.0, 740.0, 360.0),
        ];
        assert!(classify_ocr_boxes(&notice, &[Screen::Story]).is_none());
        let notice_hit = classify_ocr_boxes(&notice, SCREEN_PRIORITY).expect("reward notice hit");
        assert_eq!(notice_hit.screen, Screen::Dialog);
        assert_eq!(notice_hit.reason, "ocr_dialog_reward");
    }

    #[test]
    fn classifies_battle_command_from_real_lostbelt_snow_regression_pack_and_rejects_menus() {
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796484661_unknown");
        let boxes = if pack_dir.is_dir() {
            let sample = crate::regression_pack::load_regression_pack(&pack_dir).expect("load pack");
            sample.ocr_boxes
        } else {
            vec![
                b("战斗场次", 785.0, 14.0, 850.0, 34.0),
                b("技击", 62.0, 522.0, 204.0, 610.0),
                b("迅击", 833.0, 528.0, 972.0, 611.0),
                b("《返回", 1168.0, 672.0, 1232.0, 694.0),
            ]
        };

        assert!(!has_top_left_menu_button(&boxes));
        assert!(has_command_back_button(&boxes));
        assert!(has_command_card_labels(&boxes));

        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).expect("must classify BattleCommand");
        assert_eq!(hit.screen, Screen::BattleCommand);
        assert_eq!(hit.reason, "ocr_battle_command");

        // Top-left menu `返回` button must veto `BattleCommand` semantically (orthogonality).
        let mut with_menu_back = boxes.clone();
        with_menu_back.push(b("返回", 40.0, 22.0, 130.0, 62.0));
        assert!(has_top_left_menu_button(&with_menu_back));
        assert_ne!(
            classify_ocr_boxes(&with_menu_back, SCREEN_PRIORITY).map(|h| h.screen),
            Some(Screen::BattleCommand)
        );

        // High-priority modals (`无法使用宝具` / `通信失败`) overlaid on BattleCommand must still win.
        let mut with_np_modal = boxes.clone();
        with_np_modal.push(b("无法使用宝具", 520.0, 290.0, 760.0, 340.0));
        with_np_modal.push(b("关闭", 590.0, 440.0, 690.0, 485.0));
        let modal_hit = classify_ocr_boxes(&with_np_modal, SCREEN_PRIORITY).unwrap();
        assert_eq!(modal_hit.screen, Screen::Dialog);
        assert_eq!(modal_hit.reason, "ocr_dialog_np_unusable");
        assert_eq!(modal_hit.tap, Some((640, 463)));

        let mut with_net_modal = boxes;
        with_net_modal.push(b("通信失败", 520.0, 260.0, 760.0, 310.0));
        with_net_modal.push(b("重试", 780.0, 530.0, 880.0, 580.0));
        let net_hit = classify_ocr_boxes(&with_net_modal, SCREEN_PRIORITY).unwrap();
        assert_eq!(net_hit.screen, Screen::Network);
    }

    #[test]
    fn interlude_list_marks_locked_only_cards_as_done() {
        let locked_only = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("幕间物语", 1045.0, 12.0, 1265.0, 68.0),
            b("第六特异点通关&灵基再临第3阶段&牵绊Lv.10后开放", 760.0, 145.0, 1140.0, 175.0),
            b("Interlude", 775.0, 180.0, 890.0, 200.0),
            b("AP 23", 780.0, 215.0, 845.0, 240.0),
        ];
        let done_hit =
            classify_ocr_boxes_for_mode(&locked_only, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
                .expect("locked-only interlude list should close");
        assert_eq!(done_hit.screen, Screen::EmptySpot);
        assert_eq!(done_hit.reason, "ocr_interlude_list_done");
    }

    fn rankup_frame(name: &str) -> image::RgbImage {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/chaldea_gate")
            .join(name);
        image::imageops::resize(
            &image::open(path).unwrap().to_rgb8(),
            1280,
            720,
            image::imageops::FilterType::Triangle,
        )
    }

    #[test]
    fn rankup_dark_rows_never_tap() {
        let dark = rankup_frame("12_rankup_locked.png");
        let boxes = [
            b("关闭", 40., 20., 150., 64.),
            b("强化任务", 1045., 12., 1265., 68.),
            b("AP23", 780., 208., 840., 228.),
            b("AP0", 780., 395., 840., 415.),
            b("消耗AP0！举办期间7日", 950., 426., 1200., 452.),
            b("AP0", 780., 582., 840., 602.),
        ];
        for y in [218, 405, 592] {
            assert_eq!(rankup_strip_lit(&dark, y), Some(false));
        }
        assert_eq!(rankup_list(&boxes, Some(&dark)), RankupList::Done);
        assert_eq!(rankup_list(&boxes, None), RankupList::Uncertain);
        assert_eq!(
            rankup_list(&boxes, Some(&image::RgbImage::new(1280, 720))),
            RankupList::Uncertain
        );
        assert_eq!(rankup_list(&boxes[..2], Some(&dark)), RankupList::Uncertain);
        let hit = classify_ocr_with_frame(
            &boxes,
            SCREEN_PRIORITY,
            QuestNavMode::ChaldeaGate,
            FlowState::Navigating,
            Some(&dark),
        )
        .unwrap();
        assert_eq!(hit.reason, "ocr_rankup_list_done");
        assert_eq!(hit.tap, Some((95, 42)));

        let empty = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("强化任务", 1045.0, 12.0, 1265.0, 68.0),
            b("没有相关任务。", 740.0, 260.0, 960.0, 300.0),
        ];
        let done_hit =
            classify_ocr_boxes_for_mode(&empty, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
                .expect("empty rank-up list should mark done");
        assert_eq!(done_hit.screen, Screen::EmptySpot);
        assert_eq!(done_hit.reason, "ocr_rankup_list_done");
    }

    #[test]
    fn rankup_mixed_rows_pick_first_lit() {
        let mut mixed = rankup_frame("12_rankup_locked.png");
        let lit = rankup_frame("07_rankup_list.png");
        let rows = image::imageops::crop_imm(&lit, 620, 300, 610, 340);
        image::imageops::replace(&mut mixed, &rows.to_image(), 620, 300);
        let mut boxes = vec![
            b("AP23", 780., 208., 840., 228.),
            b("强化关卡", 780., 320., 940., 344.),
            b("AP0", 780., 395., 840., 415.),
            b("AP0", 780., 582., 840., 602.),
        ];
        assert_eq!(rankup_list(&boxes, Some(&mixed)), RankupList::Playable(373));
        boxes.push(b("通关后开放", 780., 306., 970., 328.));
        assert_eq!(rankup_list(&boxes, Some(&mixed)), RankupList::Playable(560));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_chaldea_gate_screenshots_classify_and_route_accurately() {
        use crate::loop_runner::{
            chaldea_gate_scroll_prefers_up, find_chaldea_category_banner,
            find_chaldea_gate_in_home_ocr, home_scroll_prefers_up_for_chaldea_gate,
        };
        use crate::vision_ocr::ocr_image_logical;

        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/chaldea_gate");
        assert!(dir.is_dir(), "missing fixture dir: {}", dir.display());
        let ocr_file = |name: &str| {
            let img = image::open(dir.join(name))
                .unwrap_or_else(|e| panic!("open {name}: {e}"))
                .to_rgb8();
            ocr_image_logical(&img)
        };

        // 01: Home scrolled to bottom (`主线记录 1`) -> prefers scrolling UP for `迦勒底之门`.
        let b01 = ocr_file("01_home_bottom.png");
        assert_eq!(
            home_scroll_prefers_up_for_chaldea_gate(&b01),
            Some(true),
            "01 boxes={}",
            summarize_ocr_boxes(&b01, 20)
        );

        // 02: Home with `迦勒底之门` banner visible -> locates tap inside right column.
        let b02 = ocr_file("02_home_gate_visible.png");
        let gate_tap = find_chaldea_gate_in_home_ocr(&b02);
        assert!(
            gate_tap.is_some(),
            "02 must find 迦勒底之门, boxes={}",
            summarize_ocr_boxes(&b02, 20)
        );

        // 03: `迦勒底之门` top (with event Trial Quest + `每日任务` + `幕间物语`) -> Screen::ChaldeaGate!
        let b03 = ocr_file("03_gate_top_with_trial.png");
        let h03 = classify_ocr_boxes_for_mode(&b03, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("03 unclassified: {}", summarize_ocr_boxes(&b03, 25)));
        assert_eq!(h03.screen, Screen::ChaldeaGate, "03 hit={h03:?}");
        assert_eq!(h03.reason, "ocr_chaldea_gate_menu");
        assert_eq!(chaldea_gate_scroll_prefers_up(&b03, true), Some(false));

        // 04: `迦勒底之门` scrolled to `强化任务` -> Screen::ChaldeaGate + finds `强化任务` banner!
        let b04 = ocr_file("04_gate_rankup_visible.png");
        let h04 = classify_ocr_boxes_for_mode(&b04, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("04 unclassified: {}", summarize_ocr_boxes(&b04, 25)));
        assert_eq!(h04.screen, Screen::ChaldeaGate, "04 hit={h04:?}");
        assert!(
            find_chaldea_category_banner(&b04, true).is_some(),
            "04 must locate 强化任务 banner, boxes={}",
            summarize_ocr_boxes(&b04, 25)
        );

        // 05: `幕间物语` top (direct `圣剑觉醒` + `Alter的系谱` Quick Link) -> QuestDetail (`ocr_interlude_list`).
        let b05 = ocr_file("05_interlude_top.png");
        let h05 = classify_ocr_boxes_for_mode(&b05, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("05 unclassified: {}", summarize_ocr_boxes(&b05, 25)));
        assert_eq!(h05.screen, Screen::QuestDetail, "05 hit={h05:?}");
        assert_eq!(h05.reason, "ocr_interlude_list");

        // 06: `幕间物语` after returning via `◀ 前往幕间物语` (top card clipped) -> picks clean 2nd card (`y>=170`)!
        let b06 = ocr_file("06_interlude_after_return_clipped.png");
        let h06 = classify_ocr_boxes_for_mode(&b06, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("06 unclassified: {}", summarize_ocr_boxes(&b06, 25)));
        assert_eq!(h06.screen, Screen::QuestDetail, "06 hit={h06:?}");
        assert_eq!(h06.reason, "ocr_interlude_list");
        let (_, ty06) = h06.tap.expect("06 tap");
        assert!(
            ty06 >= 170,
            "06 must skip clipped top card, got tap={:?}, boxes={:?}",
            h06.tap,
            b06.iter()
                .filter(|b| b.x0 >= 500.0 && b.cy() <= 350.0)
                .map(|b| format!("{}@({:.0},{:.0})", b.text, 0.5 * (b.x0 + b.x1), b.cy()))
                .collect::<Vec<_>>()
        );

        // 07: `强化任务` list -> QuestDetail (`ocr_rankup_list`).
        let frame07 = rankup_frame("07_rankup_list.png");
        let b07 = ocr_image_logical(&frame07);
        let h07 = classify_ocr_with_frame(
            &b07, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate, FlowState::Init, Some(&frame07),
        )
            .unwrap_or_else(|| panic!("07 unclassified: {}", summarize_ocr_boxes(&b07, 25)));
        assert_eq!(h07.screen, Screen::QuestDetail, "07 hit={h07:?}");
        assert_eq!(h07.reason, "ocr_rankup_list");

        // 08: Quick-Linked Fuyuki spot drawer (`开放条件缓和中! 剩余 12日` + `Alter的系谱` + `前往幕间物语`):
        //     ChaldeaGate -> QuestDetail (`ocr_chaldea_spot_interlude`); MainStory -> EmptySpot!
        let b08 = ocr_file("08_quicklink_spot_playable.png");
        let h08 = classify_ocr_boxes_for_mode(&b08, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("08 unclassified: {}", summarize_ocr_boxes(&b08, 25)));
        assert_eq!(h08.screen, Screen::QuestDetail, "08 hit={h08:?}");
        assert_eq!(h08.reason, "ocr_chaldea_spot_interlude");
        assert!(find_goto_interlude_button(&b08).is_some(), "08 must find 前往幕间物语");
        let h08_main = classify_ocr_boxes(&b08, SCREEN_PRIORITY)
            .unwrap_or_else(|| panic!("08 main unclassified"));
        assert_eq!(h08_main.screen, Screen::EmptySpot, "MainStory must still reject 08");

        // 09: Spot drawer with only completed Free Quest (`自由关卡 -完成- 大空洞`) -> EmptySpot!
        let b09 = ocr_file("09_spot_completed_free_only.png");
        let h09 = classify_ocr_boxes_for_mode(&b09, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("09 unclassified: {}", summarize_ocr_boxes(&b09, 25)));
        assert_eq!(h09.screen, Screen::EmptySpot, "09 hit={h09:?}");
        if let Some(btn) = find_goto_interlude_button(&b09) {
            assert_eq!(h09.reason, "ocr_chaldea_spot_goto_interlude");
            assert_eq!(h09.tap, Some(btn));
        }

        // 10: `主线记录 1` sub-menu -> EmptySpot (`ocr_main_record_close`) to return to Home.
        let b10 = ocr_file("10_main_record_submenu.png");
        let h10 = classify_ocr_boxes_for_mode(&b10, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("10 unclassified: {}", summarize_ocr_boxes(&b10, 25)));
        assert_eq!(h10.screen, Screen::EmptySpot, "10 hit={h10:?}");
        assert_eq!(h10.reason, "ocr_main_record_close");

        // 11: Fuyuki `StoryMap` with top-left `返回` -> StoryMap (`ocr_chaldea_map_exit`).
        let b11 = ocr_file("11_fuyuki_map_return_btn.png");
        let h11 = classify_ocr_boxes_for_mode(&b11, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .unwrap_or_else(|| panic!("11 unclassified: {}", summarize_ocr_boxes(&b11, 25)));
        assert_eq!(h11.screen, Screen::StoryMap, "11 hit={h11:?}");
        assert_eq!(h11.reason, "ocr_chaldea_map_exit");
    }

    #[test]
    fn servant_detail_four_tab_screen_classifies_as_dialog_and_rejects_dialogue_prose() {
        // Synthetic 4-tab Servant Detail with top-left `关闭` missed by Vision OCR.
        let detail_no_close = vec![
            b("能力", 550.0, 122.0, 622.0, 152.0),
            b("资料", 746.0, 120.0, 820.0, 152.0),
            b("战斗形象", 930.0, 122.0, 1038.0, 154.0),
            b("语音", 1148.0, 122.0, 1220.0, 150.0),
            b("生可值", 386.0, 642.0, 486.0, 671.0),
            b("充能时间", 535.0, 687.0, 602.0, 707.0),
        ];
        assert!(!is_loading_or_battle_transition(&detail_no_close));
        for nav_mode in [QuestNavMode::MainStory, QuestNavMode::ChaldeaGate] {
            for allowed in [
                SCREEN_PRIORITY,
                crate::fsm::FlowState::PostBattle(crate::fsm::PostBattlePhase::ResultTap)
                    .allowed_screens(),
                crate::fsm::FlowState::Navigating.allowed_screens(),
                crate::fsm::FlowState::SelectingSupport.allowed_screens(),
                crate::fsm::FlowState::FormingParty.allowed_screens(),
            ] {
                let hit = classify_ocr_boxes_for_mode(&detail_no_close, allowed, nav_mode)
                    .expect("Servant Detail must classify directly at Tier 3");
                assert_eq!(hit.screen, Screen::Dialog);
                assert_eq!(hit.reason, "ocr_dialog_servant_profile_close");
                assert_eq!(hit.tap, Some((42, 42)));
            }
        }

        // Explicit top-left `关闭` box -> returns exact box center.
        let mut detail_with_close = detail_no_close.clone();
        detail_with_close.push(b("关闭", 20.0, 26.0, 68.0, 58.0));
        assert_eq!(find_servant_detail_close_tap(&detail_with_close), Some((44, 42)));

        // OCR confusion on rightmost tab (`语音` -> `语言`) + 1 missing tab still hits 3/4.
        let detail_garbled = vec![
            b("能力", 550.0, 122.0, 622.0, 152.0),
            b("资料", 746.0, 120.0, 820.0, 152.0),
            b("语言", 1148.0, 122.0, 1220.0, 150.0),
        ];
        assert_eq!(find_servant_detail_close_tap(&detail_garbled), Some((42, 42)));

        // Story dialogue prose mentioning the same words outside the top tab band must NOT match.
        let story_prose = vec![
            b("能力与资料显示战斗形象的语音记录已更新。", 180.0, 560.0, 1080.0, 610.0),
            b("能力", 220.0, 620.0, 280.0, 650.0),
            b("资料", 320.0, 620.0, 380.0, 650.0),
            b("战斗形象", 420.0, 620.0, 520.0, 650.0),
            b("语音", 560.0, 620.0, 620.0, 650.0),
        ];
        assert_eq!(find_servant_detail_close_tap(&story_prose), None);

        // BattleCommand screen (bottom-right `返回`) must never match Servant Detail.
        let mut battle_cmd = detail_no_close.clone();
        battle_cmd.push(b("返回", 1140.0, 640.0, 1240.0, 690.0));
        assert_eq!(find_servant_detail_close_tap(&battle_cmd), None);

        // Legacy Servant Profile unlock overlay (`所罗门` / `资料` / `个人资料 1`, with or without `◀关闭`).
        let legacy_profile = vec![
            b("◀关闭", 12.0, 16.0, 78.0, 74.0),
            b("所罗门", 1100.0, 15.0, 1255.0, 62.0),
            b("资料", 730.0, 105.0, 820.0, 150.0),
            b("个人资料 1", 520.0, 195.0, 660.0, 225.0),
            b("攻击力", 95.0, 645.0, 175.0, 675.0),
            b("生命值", 390.0, 645.0, 470.0, 675.0),
        ];
        for boxes in [
            legacy_profile.clone(),
            legacy_profile.into_iter().filter(|x| !x.text.contains("关闭")).collect(),
        ] {
            let phit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
            assert_eq!(phit.screen, Screen::Dialog);
            assert_eq!(phit.reason, "ocr_dialog_servant_profile_close");
            assert_eq!(phit.tap, Some((45, 45)));
        }

        // Real regression pack `artifacts/regression/1796697886_unknown` (Tamamo Servant Detail).
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796697886_unknown");
        if pack_dir.is_dir() {
            let sample = crate::regression_pack::load_regression_pack(&pack_dir)
                .expect("load 1796697886_unknown pack");
            assert!(!is_loading_or_battle_transition(&sample.ocr_boxes));
            let hit = classify_ocr_boxes_for_mode(
                &sample.ocr_boxes,
                SCREEN_PRIORITY,
                QuestNavMode::ChaldeaGate,
            )
            .expect("saved ocr_boxes.json must classify directly as Dialog");
            assert_eq!(hit.screen, Screen::Dialog);
            assert_eq!(hit.reason, "ocr_dialog_servant_profile_close");
            assert_eq!(hit.tap, Some((42, 42)));

            #[cfg(target_os = "macos")]
            {
                let img = image::open(sample.frame_path()).expect("open frame.png").to_rgb8();
                let live_boxes = crate::vision_ocr::ocr_image_logical(&img);
                assert!(!live_boxes.is_empty(), "macOS Vision OCR returned empty boxes");
                assert!(!is_loading_or_battle_transition(&live_boxes));
                let live_hit = classify_ocr_boxes_for_mode(
                    &live_boxes,
                    SCREEN_PRIORITY,
                    QuestNavMode::ChaldeaGate,
                )
                .expect("live Vision OCR on 1796697886_unknown/frame.png must classify as Dialog");
                assert_eq!(live_hit.screen, Screen::Dialog);
                assert_eq!(live_hit.reason, "ocr_dialog_servant_profile_close");
                let tap = live_hit.tap.expect("close tap");
                assert!(tap.0 <= 140 && tap.1 <= 95, "unexpected tap={tap:?}");
            }
        }
    }

    #[test]
    fn free_farm_mode_classifies_event_quest_list_and_matches_90pp_card_by_keyword() {
        let boxes = vec![
            b("关闭", 40.0, 20.0, 160.0, 68.0),
            b("最终物资补给作战 III", 670.0, 125.0, 880.0, 152.0),
            b("Event Quest", 670.0, 154.0, 820.0, 174.0),
            b("AP 40", 670.0, 205.0, 745.0, 232.0),
            b("任务进行度", 780.0, 185.0, 880.0, 205.0),
            b("等级90", 1040.0, 130.0, 1110.0, 156.0),
            b("最终物资补给作战 IV", 670.0, 315.0, 880.0, 342.0),
            b("AP 40", 670.0, 395.0, 745.0, 422.0),
            b("等级90+", 1040.0, 320.0, 1115.0, 346.0),
            b("最终物资补给作战 V", 670.0, 495.0, 880.0, 522.0),
            b("AP 40", 670.0, 565.0, 745.0, 590.0),
            b("等级90++", 1040.0, 500.0, 1125.0, 526.0),
        ];
        let hit = classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, QuestNavMode::FreeFarm)
            .expect("FreeFarm must recognize event quest list");
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_free_farm_quest");

        let tap_90pp = find_farm_quest_card_in_ocr(&boxes, "90++").expect("match 90++");
        assert!((470..=550).contains(&tap_90pp.1), "expected V (90++) card, got {tap_90pp:?}");

        let tap_iv = find_farm_quest_card_in_ocr(&boxes, "补给作战 IV").expect("match IV");
        assert!((300..=420).contains(&tap_iv.1), "expected IV card, got {tap_iv:?}");

        assert!(find_farm_quest_card_in_ocr(&boxes, "不存在的关卡").is_none());
        assert_eq!(find_farm_quest_card_in_ocr(&boxes, ""), None);
    }

    #[test]
    fn fullscreen_servant_card_preview_recovers_via_screen_graph_and_rejects_negatives() {
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796922392_unknown");
        let card_boxes = if pack_dir.is_dir() {
            let sample = crate::regression_pack::load_regression_pack(&pack_dir)
                .expect("load 1796922392_unknown pack");
            #[cfg(target_os = "macos")]
            {
                let img = image::open(sample.frame_path())
                    .expect("open 1796922392_unknown/frame.png")
                    .to_rgb8();
                let live_boxes = crate::vision_ocr::ocr_image_logical(&img);
                assert!(!live_boxes.is_empty(), "macOS Vision OCR returned empty boxes");
                assert!(is_fullscreen_servant_card_preview(&live_boxes));
                let live_hit = classify_ocr_boxes(&live_boxes, SCREEN_PRIORITY)
                    .expect("live Vision OCR on 1796922392_unknown/frame.png must recover");
                assert_eq!(live_hit.screen, Screen::Dialog);
                assert_eq!(live_hit.reason, "nav_exit_servant_card_preview");
                assert_eq!(live_hit.tap, Some((640, 360)));
            }
            sample.ocr_boxes
        } else {
            vec![
                b("UnBeast", 1011.76, 211.81, 1099.13, 504.43),
                b("U-奥尔加玛丽", 1090.0, 252.0, 1128.0, 466.0),
                b("16896", 1182.0, 438.0, 1240.0, 626.0),
                b("生虾值", 1126.31, 14.31, 1185.97, 157.53),
                b("22893", 1182.0, 96.0, 1240.0, 286.0),
            ]
        };

        assert!(is_fullscreen_servant_card_preview(&card_boxes));
        let hit = classify_ocr_boxes(&card_boxes, SCREEN_PRIORITY)
            .expect("saved ocr_boxes.json must classify as Dialog recovery");
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "nav_exit_servant_card_preview");
        assert_eq!(hit.tap, Some((640, 360)));

        // Negative 1: FriendRequest screen.
        let friend_req = vec![
            b("是否向提供支援的玩家发送好友申请？", 440.0, 215.0, 840.0, 275.0),
            b("结束", 295.0, 598.0, 363.0, 634.0),
            b("申请好友", 880.0, 598.0, 1020.0, 634.0),
        ];
        assert!(!is_fullscreen_servant_card_preview(&friend_req));

        // Negative 2: BattleSkill / BattleCommand screens.
        let battle_cmd = vec![
            b("战斗场次", 785.0, 14.0, 850.0, 34.0),
            b("技击", 62.0, 522.0, 204.0, 610.0),
            b("返回", 1168.0, 640.0, 1232.0, 694.0),
        ];
        assert!(!is_fullscreen_servant_card_preview(&battle_cmd));

        // Negative 3: Result screen.
        let result = vec![
            b("战斗结果", 525.0, 25.0, 755.0, 88.0),
            b("与从者的牵绊", 110.0, 165.0, 310.0, 205.0),
            b("下一步", 1040.0, 620.0, 1170.0, 670.0),
        ];
        assert!(!is_fullscreen_servant_card_preview(&result));

        // Negative 4: Vertical story/banner text on right edge without ATK/HP stat strip.
        let vertical_banner = vec![
            b("序章", 1020.0, 120.0, 1060.0, 280.0),
            b("燃烧污染都市", 1100.0, 140.0, 1140.0, 420.0),
        ];
        assert!(!is_fullscreen_servant_card_preview(&vertical_banner));
    }

    #[test]
    fn daily_quest_list_in_free_farm_is_not_hijacked_by_daily_mission_dialog() {
        // Reproduces live screenshot [T1078..T1081]: `每日任务` (`Daily Quest`) vault list
        // in `FreeFarm` mode with top-right `每日任务` header, top-left `关闭`, card `-完成-`,
        // and HUD `完成 0/17`.
        let daily_vault_list = vec![
            b("关闭", 40.0, 20.0, 160.0, 70.0),
            b("每日任务", 995.0, 15.0, 1260.0, 68.0),
            b("Daily Quest", 990.0, 70.0, 1255.0, 92.0),
            b("上次执行", 560.0, 205.0, 645.0, 232.0),
            b("打开宝物库之门 极级", 705.0, 212.0, 920.0, 240.0),
            b("Daily Quest", 705.0, 242.0, 880.0, 260.0),
            b("消耗", 705.0, 265.0, 750.0, 285.0),
            b("AP 40", 705.0, 288.0, 785.0, 315.0),
            b("任务进行度", 845.0, 265.0, 945.0, 285.0),
            b("推荐", 1070.0, 200.0, 1115.0, 222.0),
            b("等级60", 1065.0, 222.0, 1120.0, 245.0),
            b("职阶倾向", 1135.0, 202.0, 1185.0, 246.0),
            b("-完成-", 580.0, 322.0, 685.0, 352.0),
            b("完成 0/17", 455.0, 560.0, 535.0, 586.0),
        ];
        assert!(is_daily_quest_list_header(&daily_vault_list));
        let hit = classify_ocr_boxes_for_mode(
            &daily_vault_list,
            SCREEN_PRIORITY,
            QuestNavMode::FreeFarm,
        )
        .expect("Daily Quest list must classify as QuestDetail in FreeFarm");
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_free_farm_quest");
        let (tx, ty) = hit.tap.expect("should tap 上次执行 card");
        assert!((700..=1060).contains(&tx) && (210..=300).contains(&ty), "tap={:?}", hit.tap);
    }

    #[test]
    fn dialog_scope_gates_cross_phase_rules_by_flow_state() {
        // Pre-battle box-full text must NOT trigger during PostBattle or InBattle.
        let box_full = vec![
            b("从者持有数已达上限", 420.0, 300.0, 860.0, 345.0),
        ];
        assert_eq!(
            classify_ocr_boxes_in_state(
                &box_full,
                SCREEN_PRIORITY,
                QuestNavMode::FreeFarm,
                FlowState::FormingParty,
            )
            .map(|h| h.reason),
            Some("ocr_dialog_box_full")
        );
        assert_eq!(
            classify_ocr_boxes_in_state(
                &box_full,
                SCREEN_PRIORITY,
                QuestNavMode::FreeFarm,
                FlowState::PostBattle(PostBattlePhase::ResultTap),
            ),
            None
        );

        // Repeat-quest dialog must NOT trigger during PreBattle or InBattle.
        let repeat = vec![
            b("是否连续进行同一关卡？", 400.0, 260.0, 880.0, 310.0),
            b("连续出击", 760.0, 530.0, 940.0, 585.0),
        ];
        assert_eq!(
            classify_ocr_boxes_in_state(
                &repeat,
                SCREEN_PRIORITY,
                QuestNavMode::FreeFarm,
                FlowState::PostBattle(PostBattlePhase::FriendPrompt),
            )
            .map(|h| h.reason),
            Some("ocr_dialog_repeat")
        );
        assert_eq!(
            classify_ocr_boxes_in_state(
                &repeat,
                SCREEN_PRIORITY,
                QuestNavMode::FreeFarm,
                FlowState::InBattle(crate::fsm::BattlePhase::AwaitingCommand),
            ),
            None
        );

        // In-battle NP unusable modal must NOT trigger during PreBattle.
        let np_unusable = vec![
            b("无法使用宝具", 480.0, 300.0, 800.0, 345.0),
        ];
        assert_eq!(
            classify_ocr_boxes_in_state(
                &np_unusable,
                SCREEN_PRIORITY,
                QuestNavMode::FreeFarm,
                FlowState::InBattle(crate::fsm::BattlePhase::AwaitingCommand),
            )
            .map(|h| h.reason),
            Some("ocr_dialog_np_unusable")
        );
        assert_eq!(
            classify_ocr_boxes_in_state(
                &np_unusable,
                SCREEN_PRIORITY,
                QuestNavMode::FreeFarm,
                FlowState::Navigating,
            ),
            None
        );
    }

    #[test]
    fn grand_duel_list_targets_uncleared_progression_and_skips_locked_and_certification() {
        // Matches live screenshot: IV unlocked with `新!` + `通关次数 0`, V & VI locked (`通关后开放`).
        let live_boxes = vec![
            b("冠位戴冠战", 780.0, 42.0, 1020.0, 88.0),
            b("Grand Duel", 830.0, 88.0, 990.0, 108.0),
            b("新!", 510.0, 130.0, 565.0, 165.0),
            b("冠位钻研战[魔术师] IV", 615.0, 145.0, 825.0, 172.0),
            b("通关次数", 780.0, 200.0, 855.0, 224.0),
            b("0", 858.0, 200.0, 875.0, 224.0),
            b("冠位钻研战[魔术师] V", 615.0, 295.0, 825.0, 322.0),
            b("「冠位钻研战[魔术师] IV」通关后开放", 595.0, 330.0, 895.0, 358.0),
            b("冠位钻研战[魔术师] VI", 615.0, 445.0, 825.0, 472.0),
            b("「冠位钻研战[魔术师] V」通关后开放", 595.0, 480.0, 895.0, 508.0),
        ];
        let hit = classify_ocr_boxes_in_state(
            &live_boxes,
            FlowState::Init.allowed_screens(),
            QuestNavMode::GrandDuel,
            FlowState::Init,
        )
        .expect("must recognize Grand Duel quest list");
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_grand_duel_list");
        assert!(hit.tap.is_some());
        let scan = scan_grand_duel_cards(&live_boxes);
        assert_eq!(scan.target_label, "冠位钻研战[魔术师] IV");
        assert!(scan.has_locked_progression);

        // Once VII is cleared (`通关次数 1`) and only `冠位认定战` remains un-cleared, stop targeting.
        let cleared_vii_and_cert = vec![
            b("冠位戴冠战", 780.0, 42.0, 1020.0, 88.0),
            b("冠位钻研战[魔术师] VII", 615.0, 155.0, 835.0, 182.0),
            b("通关次数", 780.0, 210.0, 855.0, 234.0),
            b("1", 858.0, 210.0, 875.0, 234.0),
            b("新!", 510.0, 295.0, 565.0, 330.0),
            b("冠位认定战[魔术师]", 615.0, 310.0, 825.0, 338.0),
            b("通关次数", 780.0, 365.0, 855.0, 389.0),
            b("0", 858.0, 365.0, 875.0, 389.0),
        ];
        let scan_done = scan_grand_duel_cards(&cleared_vii_and_cert);
        assert!(scan_done.cleared_vii.is_some());
        assert!(scan_grand_duel_cards(&[]).cleared_vii.is_none());
        assert_eq!(scan_done.target_tap, None);
        assert!(!scan_done.has_locked_progression);
    }

    #[test]
    fn repeat_quest_modal_mentioning_support_selection_in_body_classifies_as_dialog_repeat() {
        // Reproduces live log [T282]: FGO CN repeat-quest modal body literally contains
        // "将在助战选择之后，使用前次关卡的编队，", which previously tripped `match_dialog`'s
        // raw-substring `"助战选择"` guard and caused 6 ticks of UNKNOWN -> `unknown_close`.
        let t282_boxes = vec![
            b("战斗场次", 785.0, 14.0, 850.0, 34.0),
            b("敌方单位", 900.0, 14.0, 965.0, 34.0),
            b("1/1", 855.0, 14.0, 890.0, 34.0),
            b("还剩0名", 970.0, 14.0, 1025.0, 34.0),
            b("是否连续进行同一关卡？", 460.0, 220.0, 820.0, 260.0),
            b("如若确认连续进行同一关卡，", 410.0, 290.0, 870.0, 330.0),
            b("将在助战选择之后，使用前次关卡的编队，", 370.0, 335.0, 910.0, 375.0),
        ];
        let state = FlowState::PostBattle(PostBattlePhase::ResultTap);
        let hit = classify_ocr_boxes_in_state(
            &t282_boxes,
            state.allowed_screens(),
            QuestNavMode::FreeFarm,
            state,
        )
        .expect("must classify repeat-quest modal even when body mentions 助战选择");
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_repeat");

        // Same modal when bottom buttons `关闭` + `连续出击` are also read by OCR.
        let mut with_buttons = t282_boxes;
        with_buttons.push(b("关闭", 380.0, 540.0, 500.0, 590.0));
        with_buttons.push(b("连续出击", 760.0, 540.0, 940.0, 590.0));
        let hit2 = classify_ocr_boxes_in_state(
            &with_buttons,
            state.allowed_screens(),
            QuestNavMode::FreeFarm,
            state,
        )
        .expect("must classify repeat-quest modal with buttons");
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_repeat");

        // A real Support screen (top header `助战选择` at y <= 115) must still classify as Support
        // and never be hijacked by `match_dialog`.
        let support_screen = vec![
            b("助战选择", 80.0, 20.0, 240.0, 70.0),
            b("关闭", 590.0, 540.0, 690.0, 585.0),
        ];
        let sup_hit = classify_ocr_boxes_in_state(
            &support_screen,
            SCREEN_PRIORITY,
            QuestNavMode::FreeFarm,
            FlowState::SelectingSupport,
        )
        .expect("real Support screen must classify as Support");
        assert_eq!(sup_hit.screen, Screen::Support);
        assert_eq!(sup_hit.reason, "ocr_support");
    }

    #[test]
    fn tier2_5_state_rois_are_bounded_non_overlapping_and_preserve_classification() {
        let filter_boxes = |boxes: &[OcrBox], rois: &[[u32; 4]]| -> Vec<OcrBox> {
            boxes
                .iter()
                .filter(|bx| {
                    rois.iter().any(|&[x0, y0, x1, y1]| {
                        in_rect(bx, x0 as f64, y0 as f64, x1 as f64, y1 as f64)
                    })
                })
                .cloned()
                .collect()
        };

        for state in [
            FlowState::SelectingSupport,
            FlowState::FormingParty,
            FlowState::InStory,
            FlowState::PostBattle(PostBattlePhase::ResultTap),
            FlowState::PostBattle(PostBattlePhase::FriendPrompt),
        ] {
            let rois = tier2_5_rois_for_state(state).expect("expected Tier 2.5 ROIs");
            let mut area: u64 = 0;
            for (i, &[x0, y0, x1, y1]) in rois.iter().enumerate() {
                assert!(x0 < x1 && y0 < y1 && x1 <= 1280 && y1 <= 720, "bad roi={rois:?}");
                area += (x1 - x0) as u64 * (y1 - y0) as u64;
                for &[ox0, oy0, ox1, oy1] in &rois[i + 1..] {
                    let overlap = x0 < ox1 && x1 > ox0 && y0 < oy1 && y1 > oy0;
                    assert!(!overlap, "overlapping rois in {state:?}: {rois:?}");
                }
            }
            // Must stay well below 720p full-frame (921,600 px) and < 35% of 1080p (2,073,600 px).
            assert!(area < 720_000, "state={state:?} area={area}");
        }

        // 1. SelectingSupport -> Support & Formation transition both classify via Tier 2.5.
        let sup_rois = tier2_5_rois_for_state(FlowState::SelectingSupport).unwrap();
        let sup_boxes = vec![b("助战选择", 80.0, 20.0, 240.0, 70.0)];
        let sup_hit = classify_ocr_boxes_in_state(
            &filter_boxes(&sup_boxes, sup_rois),
            FlowState::SelectingSupport.allowed_screens(),
            QuestNavMode::FreeFarm,
            FlowState::SelectingSupport,
        )
        .unwrap();
        assert_eq!(sup_hit.screen, Screen::Support);

        // 2. FormingParty -> `编制限制` modal still beats background `开始任务` inside Tier 2.5.
        let form_rois = tier2_5_rois_for_state(FlowState::FormingParty).unwrap();
        let restrict_boxes = vec![
            b("队伍确认", 1040.0, 18.0, 1245.0, 68.0),
            b("编制限制", 560.0, 160.0, 720.0, 205.0),
            b("在本关卡中，只有[魔术师]职阶可以编队。", 490.0, 340.0, 790.0, 395.0),
            b("关闭", 575.0, 535.0, 705.0, 585.0),
            b("开始任务", 1090.0, 635.0, 1250.0, 695.0),
        ];
        let restrict_hit = classify_ocr_boxes_in_state(
            &filter_boxes(&restrict_boxes, form_rois),
            FlowState::FormingParty.allowed_screens(),
            QuestNavMode::GrandDuel,
            FlowState::FormingParty,
        )
        .unwrap();
        assert_eq!(restrict_hit.screen, Screen::Dialog);
        assert_eq!(restrict_hit.reason, "ocr_dialog_formation_restriction");
        assert_eq!(restrict_hit.tap, Some((640, 560)));

        // 3. PostBattle -> `[T282]` repeat modal drops top-right battle HUD noise and hits `ocr_dialog_repeat`.
        let pb_state = FlowState::PostBattle(PostBattlePhase::ResultTap);
        let pb_rois = tier2_5_rois_for_state(pb_state).unwrap();
        let t282_boxes = vec![
            b("战斗场次", 785.0, 14.0, 850.0, 34.0),
            b("敌方单位", 900.0, 14.0, 965.0, 34.0),
            b("是否连续进行同一关卡？", 460.0, 220.0, 820.0, 260.0),
            b("将在助战选择之后，使用前次关卡的编队，", 370.0, 335.0, 910.0, 375.0),
            b("连续出击", 760.0, 540.0, 940.0, 590.0),
        ];
        let pb_filtered = filter_boxes(&t282_boxes, pb_rois);
        assert!(!pb_filtered.iter().any(|x| x.text == "敌方单位"));
        let pb_hit = classify_ocr_boxes_in_state(
            &pb_filtered,
            pb_state.allowed_screens(),
            QuestNavMode::FreeFarm,
            pb_state,
        )
        .unwrap();
        assert_eq!(pb_hit.screen, Screen::Dialog);
        assert_eq!(pb_hit.reason, "ocr_dialog_repeat");

        // 4. InStory -> skip confirmation modal beats top-right `跳过` inside Tier 2.5.
        let story_rois = tier2_5_rois_for_state(FlowState::InStory).unwrap();
        let skip_modal = vec![
            b("跳过", 1165.0, 20.0, 1245.0, 62.0),
            b("要跳过剧情吗？", 500.0, 280.0, 780.0, 330.0),
            b("是", 780.0, 530.0, 880.0, 580.0),
        ];
        let story_hit = classify_ocr_boxes_in_state(
            &filter_boxes(&skip_modal, story_rois),
            FlowState::InStory.allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::InStory,
        )
        .unwrap();
        assert_eq!(story_hit.screen, Screen::Dialog);
        assert_eq!(story_hit.reason, "ocr_dialog_skip");
    }

    #[test]
    fn capped_order_requires_matching_title_cost_and_unique_visible_row() {
        let target = "打开宝物库之门 初级";
        let mut rows = vec![
            b("每日任务", 990., 10., 1260., 60.),
            b("AP 40", 780., 165., 850., 190.),
            b("打开宝物库之门初级", 780., 285., 956., 309.),
            b("AP 10", 780., 359., 848., 381.),
            b("打开宝物库之门 中级", 780., 479., 956., 503.),
            b("AP 20", 780., 553., 848., 575.),
        ];
        assert_eq!(verified_farm_card(&rows, target, 10), Some((880, 334)));
        assert_eq!(verified_farm_card(&rows, target, 9), None);
        assert_eq!(verified_farm_card(&rows, "初级", 10), None);
        assert_eq!(verified_farm_card(&rows, "打开宝物库之门 中级", 10), None);
        rows.push(rows[2].clone());
        assert_eq!(verified_farm_card(&rows, target, 10), None);
        rows.pop();
        rows[3].text = "AP ?".into();
        assert_eq!(verified_farm_card(&rows, target, 10), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_grand_duel_home_ordeal_call_and_hub_classify_and_route() {
        use crate::loop_runner::{
            find_grand_duel_in_home_ocr, home_scroll_prefers_up_for_chaldea_gate,
            home_scroll_prefers_up_for_grand_duel,
        };
        use crate::vision_ocr::ocr_image_logical;

        let raw = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../artifacts/raw");
        let ocr = |rel: &str| {
            let img = image::open(raw.join(rel)).unwrap().to_rgb8();
            ocr_image_logical(&img)
        };

        // 1. Live Home with `终章 下一个`, `迦勒底之门`, and `冠位戴冠战`:
        //    must locate `冠位戴冠战` banner directly (below 迦勒底之门, above Ordeal Call).
        let home_boxes = ocr("home_grand_duel.png");
        let duel_pos = find_grand_duel_in_home_ocr(&home_boxes)
            .unwrap_or_else(|| panic!("must locate 冠位戴冠战: {}", summarize_ocr_boxes(&home_boxes, 25)));
        assert!(duel_pos.1 >= 480, "expected red 冠位戴冠战 banner below 迦勒底之门, got {duel_pos:?}");
        assert_eq!(
            home_scroll_prefers_up_for_chaldea_gate(&[b("冠位戴冠战", 785., 520., 1057., 594.)]),
            Some(true),
            "冠位戴冠战 sits below 迦勒底之门"
        );
        assert_eq!(
            home_scroll_prefers_up_for_grand_duel(&[b("Ordeal Call", 850., 220., 1080., 260.)]),
            Some(true)
        );
        assert_eq!(
            home_scroll_prefers_up_for_grand_duel(&[b("迦勒底之门", 850., 220., 1080., 260.)]),
            Some(false)
        );

        // 2. Live Ordeal Call white earth map must classify as StoryMap (`管理室` exit)
        //    in GrandDuel AND FreeFarm modes (previously fell through to Unknown!).
        let oc_boxes = ocr("ordeal_call_map.png");
        for mode in [QuestNavMode::GrandDuel, QuestNavMode::FreeFarm] {
            let hit = classify_ocr_boxes_for_mode(&oc_boxes, SCREEN_PRIORITY, mode)
                .unwrap_or_else(|| panic!("Ordeal Call unclassified for {mode:?}: {}", summarize_ocr_boxes(&oc_boxes, 25)));
            assert_eq!(hit.screen, Screen::StoryMap, "mode={mode:?} hit={hit:?}");
            assert_eq!(hit.reason, "ocr_chaldea_map_exit");
            let tap = hit.tap.expect("管理室 tap");
            assert!(tap.0 <= 200 && tap.1 <= 90, "expected top-left 管理室, got {tap:?}");
        }

        // 3. Live Grand Duel class-carousel hub (`grand_duel_hub.png`):
        //    classifies as `ocr_grand_duel_hub`; Caster hits Enter, Rider taps upper card, Archer scrolls.
        let hub_boxes = ocr("grand_duel/grand_duel_hub.png");
        let hub_hit = classify_ocr_boxes_for_mode(&hub_boxes, SCREEN_PRIORITY, QuestNavMode::GrandDuel)
            .unwrap_or_else(|| panic!("hub unclassified: {}", summarize_ocr_boxes(&hub_boxes, 30)));
        assert_eq!(hub_hit.screen, Screen::QuestDetail);
        assert_eq!(hub_hit.reason, "ocr_grand_duel_hub");
        assert!(matches!(
            grand_duel_hub_class_action(&hub_boxes, "Caster"),
            GrandDuelHubAction::Enter(_)
        ));
        assert!(matches!(
            grand_duel_hub_class_action(&hub_boxes, "魔术师"),
            GrandDuelHubAction::Enter(_)
        ));
        assert!(matches!(
            grand_duel_hub_class_action(&hub_boxes, "Rider"),
            GrandDuelHubAction::TapCard((_, 200))
        ));
        assert!(matches!(
            grand_duel_hub_class_action(&hub_boxes, "Assassin"),
            GrandDuelHubAction::TapCard((_, 525))
        ));
        assert!(matches!(
            grand_duel_hub_class_action(&hub_boxes, "Archer"),
            GrandDuelHubAction::ScrollCarousel
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn startup_servant_intro_and_loading_tip_never_classify_as_result() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/28_startup_servant_intro.png");
        let raw = image::open(&path)
            .unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()))
            .to_rgb8();
        let boxes = crate::vision_ocr::ocr_image_logical(&raw);
        assert!(
            crate::account_switch::is_startup_prompt(&boxes),
            "expected startup servant intro prompt, ocr={}",
            summarize_ocr_boxes(&boxes, 30)
        );
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY);
        assert!(
            !matches!(hit.as_ref().map(|h| h.screen), Some(Screen::Result)),
            "startup intro misclassified as Result: {hit:?}, ocr={}",
            summarize_ocr_boxes(&boxes, 30)
        );

        let tip_boxes = vec![
            b("小贴士", 590.0, 25.0, 690.0, 67.0),
            b("合理编成从者职阶可以提高胜率。", 260.0, 220.0, 920.0, 260.0),
            b("请点击游戏界面", 500.0, 650.0, 780.0, 696.0),
        ];
        assert!(crate::account_switch::is_startup_prompt(&tip_boxes));
        let tip_hit = classify_ocr_boxes(&tip_boxes, SCREEN_PRIORITY).expect("loading tip hit");
        assert_eq!(tip_hit.screen, Screen::Loading);
        assert_eq!(tip_hit.reason, "ocr_loading");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn login_guide_preempts_ap_text_and_needs_an_actual_close_badge() {
        use crate::account_switch::{is_home_screen, login_surface_with_frame, LoginSurface};
        let load = |name: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../artifacts/raw")
                .join(name);
            let raw = image::open(path).unwrap().to_rgb8();
            image::imageops::resize(&raw, 1280, 720, image::imageops::FilterType::Triangle)
        };

        // Layer 1 & Layer 3: illustrated parchment help sheets (`29_login_item_guide`, `31_login_repeat_guide`).
        for name in ["29_login_item_guide.png", "31_login_repeat_guide.png"] {
            let frame = load(name);
            let mut boxes = crate::vision_ocr::ocr_image_logical(&frame);
            assert!(is_explanation_sheet(&boxes), "{name}: {:?}", boxes);
            let hit = classify_ocr_with_frame(
                &boxes,
                FlowState::Navigating.allowed_screens(),
                QuestNavMode::MainStory,
                FlowState::Navigating,
                Some(&frame),
            )
            .unwrap_or_else(|| panic!("{name}: expected Banner hit"));
            assert_eq!(hit.screen, Screen::Banner, "{name}");
            let (x, y) = hit.tap.unwrap();
            assert!(
                (1238..=1255).contains(&x) && (22..=45).contains(&y),
                "{name}: unexpected close tap ({x}, {y})"
            );
            assert_eq!(
                login_surface_with_frame(&boxes, Some(&frame)),
                LoginSurface::Close(x, y),
                "{name}"
            );
            assert_eq!(login_surface_with_frame(&boxes, None), LoginSurface::Blocked, "{name}");
            assert!(classify_ocr_boxes(&boxes, &[Screen::ApEmpty]).is_none(), "{name}");
            boxes.push(b("安全验证", 400., 200., 800., 250.));
            assert_eq!(
                login_surface_with_frame(&boxes, Some(&frame)),
                LoginSurface::Blocked,
                "{name}"
            );
        }

        // Layer 2: centered single-button informational notice modal (`30_login_item_notice.png`)
        // mentioning 青铜树苗 / 青铜果实 / AP回复弹板 over the visible `交换道具` + `菜单` HUD.
        let notice_frame = load("30_login_item_notice.png");
        let mut notice_boxes = crate::vision_ocr::ocr_image_logical(&notice_frame);
        assert!(!is_explanation_sheet(&notice_boxes));
        assert!(!is_home_screen(&notice_boxes));
        let close_tap = info_notice_close_button(&notice_boxes)
            .unwrap_or_else(|| panic!("expected info notice close button, ocr={notice_boxes:?}"));
        assert!(
            (580..=700).contains(&close_tap.0) && (520..=600).contains(&close_tap.1),
            "unexpected notice close tap: {close_tap:?}"
        );
        assert_eq!(
            login_surface_with_frame(&notice_boxes, Some(&notice_frame)),
            LoginSurface::Close(close_tap.0, close_tap.1)
        );
        let notice_hit = classify_ocr_with_frame(
            &notice_boxes,
            FlowState::Navigating.allowed_screens(),
            QuestNavMode::MainStory,
            FlowState::Navigating,
            Some(&notice_frame),
        )
        .expect("expected Dialog hit for 30_login_item_notice");
        assert_eq!(notice_hit.screen, Screen::Dialog);
        assert_eq!(notice_hit.tap, Some(close_tap));
        assert!(classify_ocr_boxes(&notice_boxes, &[Screen::ApEmpty]).is_none());
        notice_boxes.push(b("安全验证", 400., 200., 800., 250.));
        assert_eq!(
            login_surface_with_frame(&notice_boxes, Some(&notice_frame)),
            LoginSurface::Blocked
        );

        // Final home screen with top-right `交换道具 / Shop` instead of `终端` (`32_login_shop_home.png`).
        let home_frame = load("32_login_shop_home.png");
        let home_boxes = crate::vision_ocr::ocr_image_logical(&home_frame);
        assert!(!is_explanation_sheet(&home_boxes));
        assert!(info_notice_close_button(&home_boxes).is_none());
        assert_eq!(
            login_surface_with_frame(&home_boxes, Some(&home_frame)),
            LoginSurface::Terminal,
            "expected Terminal for 32_login_shop_home, ocr={home_boxes:?}"
        );
        assert!(is_home_screen(&home_boxes));

        // Actual shop submenu (top-left `关闭`/`返回`) must NOT be mistaken for Home/Terminal.
        let shop_submenu = vec![
            b("关闭", 74., 28., 136., 60.),
            b("交换道具", 1120., 16., 1245., 54.),
            b("菜单", 1150., 636., 1222., 670.),
        ];
        assert_eq!(
            login_surface_with_frame(&shop_submenu, None),
            LoginSurface::Other
        );

        // Real AP recovery screens must never be treated as explanation sheets or info notices.
        for name in ["12_apple.png", "18_ap_quantity.png", "21_ap_bottom.png"] {
            let frame = load(name);
            let boxes = crate::vision_ocr::ocr_image_logical(&frame);
            assert!(!is_explanation_sheet(&boxes), "{name}");
            assert!(info_notice_close_button(&boxes).is_none(), "{name}");
            assert!(
                !matches!(
                    login_surface_with_frame(&boxes, Some(&frame)),
                    LoginSurface::Close(..)
                ),
                "{name}"
            );
        }
    }
