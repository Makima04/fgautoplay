//! Modal dialog and notice overlay OCR matchers.

use super::*;

/// Detect a translucent centered friend-limit notice modal (e.g. `"XXX的好友数已达上限。"`).
///
/// Strictly scoped to the center modal body (`x: 240..1040, y: 260..460`) so the top-left
/// `FriendRequest` counter (`"好友数 0/106"`) never combines with the inline red warning
/// (`"对方收到的好友申请数已达上限"`) to masquerade as a centered notice modal.
pub(super) fn has_friend_limit_modal(boxes: &[OcrBox]) -> bool {
    let center = joined_text_in(boxes, 240.0, 260.0, 1040.0, 460.0);
    if contains_any(&center, &["好友申请数", "收到的好友申请"]) {
        return false;
    }
    contains_any(&center, &["好友数", "好友上限"]) && contains_any(&center, &["上限", "已满"])
}

pub(super) fn match_dialog(boxes: &[OcrBox], full_text: &str, scope: DialogScope) -> Option<OcrScreenHit> {
    // Centered blocking notice modal overlaid on Formation (e.g. Grand Duel `编制限制`:
    // `在本关卡中，只有[魔术师]职阶可以编队。` + centered `关闭`) where bottom-right `开始任务`
    // and bottom `队伍编成` remain visible in the dimmed background.
    let centered_close_btn = find_exact_button(boxes, 420.0, 410.0, 860.0, 650.0, &["关闭"]);
    if full_text.contains("编制限制") && contains_any(full_text, &["在本关卡中", "可以编队"]) {
        let tap = centered_close_btn.map(box_center).or(Some((640, 560)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_formation_restriction",
        ));
    }

    // Exclude main menu/result/support/formation screens from generic dialog heuristics.
    // Note: check Formation's bottom-right "开始任务" button by position rather than raw
    // substring so centered modals asking "是否开始任务？" are never falsely excluded.
    let is_formation_btn =
        find_box_in(boxes, 980.0, 580.0, 1280.0, 720.0, &["开始任务", "开始出击", "战斗开始"])
            .is_some();
    if is_formation_btn {
        if let Some(close_btn) = centered_close_btn {
            return Some(OcrScreenHit::new(
                Screen::Dialog,
                Some(box_center(close_btn)),
                "ocr_dialog_close_btn",
            ));
        }
        return None;
    }

    // Multi-page parchment tutorial info cards (e.g. `队伍编成是什么？`, `好友与关注是`) with a
    // bottom-right `前进` button. Evaluated before the `"队伍编成"` substring guard below so
    // the card title never suppresses its own button, and strictly requires both the exact
    // bottom-right `前进`/`下一页` button and an explanatory heading/prompt cue.
    if let Some(next_btn) = find_exact_button(
        boxes,
        940.0,
        560.0,
        1280.0,
        720.0,
        &["前进", "下一页"],
    ) {
        let top_title = joined_text_in(boxes, 60.0, 20.0, 1000.0, 190.0);
        if contains_any(&top_title, &["是什么", "什么是", "与关注是"])
            || contains_any(full_text, &["点击此处", "点击选择", "可设定", "可保存"])
        {
            return Some(OcrScreenHit::new(
                Screen::Dialog,
                Some(box_center(next_btn)),
                "ocr_dialog_tutorial_next",
            ));
        }
    }

    // Check Support's top header ("助战选择") by position rather than raw substring so centered
    // modals mentioning it in body text (e.g. repeat-quest "将在助战选择之后，使用前次关卡的编队，")
    // are never falsely excluded.
    let is_support_header =
        find_box_in(boxes, 0.0, 0.0, 1280.0, 115.0, &["助战选择"]).is_some();
    if is_support_header
        || contains_any(
            full_text,
            &["队伍编成", "战斗结果", "获得的战利品", "与从者的牵绊"],
        )
    {
        return None;
    }

    let allow_story_skip = matches!(
        scope,
        DialogScope::Any | DialogScope::InStory | DialogScope::PostBattle(_) | DialogScope::InBattle
    );
    let allow_movie_skip = matches!(
        scope,
        DialogScope::Any | DialogScope::InStory | DialogScope::PostBattle(_) | DialogScope::PreBattle
    );
    let allow_title_enter = matches!(scope, DialogScope::Any | DialogScope::PreBattle);
    let allow_post_battle =
        matches!(scope, DialogScope::Any | DialogScope::PostBattle(_) | DialogScope::InStory);
    let allow_pre_battle = matches!(scope, DialogScope::Any | DialogScope::PreBattle);
    let allow_in_battle = matches!(scope, DialogScope::Any | DialogScope::InBattle);
    let allow_friend_limit = matches!(
        scope,
        DialogScope::Any
            | DialogScope::PostBattle(PostBattlePhase::ResultTap | PostBattlePhase::FriendPrompt)
            | DialogScope::InStory
    );
    let allow_non_battle = !matches!(scope, DialogScope::InBattle);

    // 1. Story skip confirmation ("要跳过剧情吗" / "跳过")
    if allow_story_skip && contains_any(full_text, &["跳过剧情", "是否跳过", "跳过这段", "跳过此"]) {
        let tap = find_exact_button(boxes, 620.0, 420.0, 1060.0, 640.0, &["是", "决定", "确认"])
            .or_else(|| find_box_in(boxes, 620.0, 420.0, 1060.0, 640.0, &["是", "决定", "确认"]))
            .map(box_center)
            .or(Some((832, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_skip"));
    }

    // 1b. Movie/PV playback confirmation ("播放影片" / "是否播放该影片？" with `不收看` vs `收看`)
    // -> always tap left `不收看` so auto-push skips downloading and playing long PVs.
    if allow_movie_skip
        && (contains_any(full_text, &["播放影片", "是否播放该影片", "是否播放影片"])
            || (full_text.contains("不收看") && full_text.contains("收看")))
    {
        let tap = find_exact_button(
            boxes,
            200.0,
            470.0,
            660.0,
            660.0,
            &["不收看", "不播放", "取消"],
        )
        .or_else(|| {
            find_box_in(
                boxes,
                200.0,
                470.0,
                660.0,
                660.0,
                &["不收看", "不播放", "取消"],
            )
        })
        .map(box_center)
        .or(Some((440, 562)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_skip_movie",
        ));
    }

    // 1c. Title screen ("点击屏幕" / "清除缓存" + "区服选择") -> tap center to enter the game
    // instead of letting the animated background fall through to `Screen::Movie` (`movie_wait`).
    let is_title_screen = full_text.contains("点击屏幕")
        || full_text.to_ascii_uppercase().contains("TOUCH SCREEN")
        || (full_text.contains("清除缓存") && full_text.contains("区服选择"))
        || (contains_any(full_text, &["清除缓存", "区服选择"])
            && contains_any(
                full_text,
                &["版本号", "冠位指定", "TYPE-MOON", "FGO PROJECT", "适龄提示"],
            ));
    if allow_title_enter && is_title_screen {
        let tap = find_box_in(boxes, 360.0, 420.0, 920.0, 650.0, &["点击屏幕", "TOUCH"])
            .map(box_center)
            .or(Some((640, 450)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_title_enter",
        ));
    }

    // 2. Repeat quest prompt (`是否连续进行同一关卡？` / `连续出击`) -> handled by loop_runner
    //    according to nav_mode (`FreeFarm` taps right-side `连续出击`, story closes to return to map).
    if allow_post_battle
        && contains_any(
            full_text,
            &["连续出击", "连续进行同一关卡", "使用前次关卡的编队"],
        )
    {
        let tap = find_box_in(boxes, 200.0, 420.0, 680.0, 660.0, &["关闭", "取消"])
            .map(box_center)
            .or(Some((427, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_repeat"));
    }

    // 3. Quest clear / progress reward / free-exchange unlock / first-clear modal with bottom button.
    // Guard against `迦勒底之门` banner captions like `"限时 完成首次通关前 消耗AP 0!"` unless an
    // explicit lower-band modal confirm button (`确认`/`关闭`/`决定`) is actually present.
    if allow_post_battle
        && contains_any(
            full_text,
            &[
                "通关报酬",
                "关卡完成",
                "首次通关",
                "获得报酬",
                "剧情通关",
                "进度报酬",
                "度报酬",
                "免费条件达成",
                "达·芬奇工房",
            ],
        )
    {
        let btn = find_box_in(boxes, 320.0, 420.0, 960.0, 660.0, &["确认", "关闭", "决定"]);
        if !is_chaldea_gate_menu(boxes) || btn.is_some() {
            let tap = btn.map(box_center).or(Some((640, 560)));
            return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_reward"));
        }
    }

    // 3b. Daily/Weekly mission completion popup ("每日任务" + "关闭" / "完成").
    // Never hijack `迦勒底之门` (which displays the `每日任务` banner) or the `每日任务`
    // (`Daily Quest`) quest list screen (top-right header + right-panel quest cards +
    // top-left `关闭` + card `-完成-` / HUD `完成 0/17`). Require `每日任务` inside the
    // centered modal body and reject frames with right-panel quest-card cues.
    let right_quest_panel = joined_text_in(boxes, 500.0, 95.0, 1245.0, 600.0);
    let has_right_quest_card_cues = contains_any(
        &right_quest_panel,
        &["任务进行度", "上次执行", "职阶倾向"],
    ) || right_quest_panel
        .to_ascii_lowercase()
        .contains("daily quest");
    if allow_post_battle
        && !is_chaldea_gate_menu(boxes)
        && !is_daily_quest_list_header(boxes)
        && !has_right_quest_card_cues
        && find_box_in(boxes, 200.0, 120.0, 1080.0, 460.0, &["每日任务"]).is_some()
        && contains_any(full_text, &["关闭", "完成", "获得"])
    {
        let tap = find_exact_button(boxes, 200.0, 420.0, 1080.0, 660.0, &["关闭", "确认"])
            .or_else(|| find_box_in(boxes, 200.0, 420.0, 1080.0, 660.0, &["关闭", "确认"]))
            .map(box_center)
            .or(Some((841, 563)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_daily_mission",
        ));
    }

    // 3c. Post-Interlude / Post-Rank-Up NP/Skill upgrade confirmation modal (`宝具强化` /
    // `技能强化` / `已强化` / `习得新技能`), guarded against the Servant Enhancement menu.
    let is_enhance_menu = boxes.iter().any(|b| {
        b.cy() <= 95.0
            && 0.5 * (b.x0 + b.x1) >= 820.0
            && contains_any(
                b.text.trim(),
                &["技能强化", "从者强化", "灵基再临", "强化任务", "灵基一览", "达·芬奇工房"],
            )
    });
    if allow_post_battle
        && !is_enhance_menu
        && !is_chaldea_gate_menu(boxes)
        && contains_any(
            full_text,
            &[
                "宝具强化",
                "宝具已强化",
                "宝具变化",
                "技能已强化",
                "技能变化",
                "习得新技能",
                "获得了新技能",
                "强化完成",
            ],
        )
    {
        if let Some(btn) = find_box_in(boxes, 320.0, 410.0, 960.0, 660.0, &["确认", "关闭", "决定"])
        {
            return Some(OcrScreenHit::new(
                Screen::Dialog,
                Some(box_center(btn)),
                "ocr_dialog_upgrade_reward",
            ));
        }
    }

    // 4. Servant / Craft Essence / Command Code box full blocker -> stop cleanly instead of
    // closing and retrying the quest card 4 times.
    if allow_pre_battle
        && contains_any(full_text, &["持有数", "所持数", "持有上限", "灵基保管室"])
        && contains_any(full_text, &["上限", "已满", "超出"])
    {
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            None,
            "ocr_dialog_box_full",
        ));
    }

    // 4b. In-battle "无法使用宝具" notice modal (e.g. NP Seal / Stun) whose centered `关闭`
    // button sits slightly higher (~y=455) than standard full-height notice dialogs.
    if allow_in_battle && contains_any(full_text, &["无法使用宝具", "不能使用宝具", "宝具无法使用"]) {
        let tap = find_exact_button(boxes, 420.0, 380.0, 860.0, 650.0, &["关闭", "确认"])
            .or_else(|| find_box_in(boxes, 420.0, 380.0, 860.0, 650.0, &["关闭", "确认"]))
            .map(box_center)
            .or(Some((640, 460)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_np_unusable",
        ));
    }

    // 4c. In-battle "由于能量不足，无法使用技能" / skill-unusable notice modal.
    if allow_in_battle
        && contains_any(
            full_text,
            &["无法使用技能", "能量不足", "不能使用技能", "技能无法使用"],
        )
    {
        let tap = find_exact_button(boxes, 420.0, 410.0, 860.0, 650.0, &["关闭", "确认"])
            .or_else(|| find_box_in(boxes, 420.0, 410.0, 860.0, 650.0, &["关闭", "确认"]))
            .map(box_center)
            .or(Some((640, 560)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_skill_unusable",
        ));
    }

    // 5. Any generic single-button notice modal with an explicit centered `关闭` button
    // (evaluated before `Screen::Banner` so modals mentioning "特异点"/"开放权" never misfire
    // onto top-right `(1247, 40)`).
    if let Some(close_btn) = find_exact_button(boxes, 420.0, 410.0, 860.0, 650.0, &["关闭"]) {
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            Some(box_center(close_btn)),
            "ocr_dialog_close_btn",
        ));
    }

    // 5b. Friend-list full notice modal overlaid translucently over `FriendRequest`
    // ("XXX的好友数已达上限。" + centered `关闭` button), even if OCR misses `关闭`.
    if allow_friend_limit && has_friend_limit_modal(boxes) {
        let tap = find_box_in(boxes, 420.0, 410.0, 860.0, 650.0, &["关闭", "确认"])
            .map(box_center)
            .or(Some((640, 560)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_friend_limit",
        ));
    }

    // 6. Expired/removed support servant notice ("该支援角色不存在" + "退出").
    if allow_pre_battle && (full_text.contains("该支援角色") || full_text.contains("支援角色不")) {
        let tap = find_box_in(boxes, 320.0, 420.0, 960.0, 660.0, &["退出", "关闭", "确认", "决定"])
            .map(box_center)
            .or(Some((640, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_support_gone"));
    }

    if !allow_non_battle {
        return None;
    }

    // 6b. Master Equip (`御主装备`) overlay left open -> close via top-left `关闭` back to Formation.
    if (full_text.contains("御主装备") || full_text.contains("滑动可更换魔术礼装"))
        && full_text.contains("魔术礼装")
    {
        let tap = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"])
            .map(box_center)
            .or(Some((85, 45)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_master_equip_close",
        ));
    }

    // 6b2. Servant profile / Spirit Origin detail overlay (e.g. post-chapter / interlude /
    // rank-up unlock showing the 4-tab bar `能力 / 资料 / 战斗形象 / 语音`, or `个人资料` /
    // `角色详细` + `攻击力`/`生命值` with top-left `◀关闭` button).
    if let Some(tap) = find_servant_detail_close_tap(boxes) {
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            Some(tap),
            "ocr_dialog_servant_profile_close",
        ));
    }
    let is_servant_profile = contains_any(full_text, &["个人资料", "角色详细"])
        || (full_text.contains("资料")
            && full_text.contains("攻击力")
            && full_text.contains("生命值"));
    if is_servant_profile {
        let tap = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"])
            .or_else(|| find_box_in(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"]))
            .map(box_center)
            .or(Some((45, 45)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_servant_profile_close",
        ));
    }

    // 6c. Full Master Mission (`御主任务`) menu accidentally entered -> close via top-left `关闭`/`返回`.
    // Evaluated after rule 5 (`ocr_dialog_close_btn`) so any centered Mission Detail popup closes first.
    if is_master_mission_menu(boxes, full_text) {
        let tap = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"])
            .map(box_center)
            .or(Some((100, 45)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_master_mission_close",
        ));
    }

    // 6d. Generic off-track full-screen submenu recovery driven by `ScreenGraph` BFS
    // (e.g. accidentally opened Present Box or expanded Menu Overlay).
    if let Some((nav, tap, reason)) =
        crate::screen_graph::ScreenGraph::default_cn().recovery_exit_tap(boxes)
    {
        if !matches!(
            nav,
            crate::screen_graph::NavScreen::MasterMission
                | crate::screen_graph::NavScreen::MasterEquip
        ) {
            return Some(OcrScreenHit::new(Screen::Dialog, Some(tap), reason));
        }
    }

    // 7. Generic yes/no modal with explicit button pair in the centered lower dialog band
    // (includes story-only "该任务没有战斗 / 是否开始任务？" and pre-battle formation
    // "该关卡将在战斗前进行编队。是否开始关卡？" modals with `取消` + `开始`/`任务开始`).
    let has_no = find_exact_button(boxes, 260.0, 470.0, 620.0, 620.0, &["否", "取消", "关闭"]).is_some();
    if has_no {
        if let Some(yes_btn) = find_exact_button(
            boxes,
            660.0,
            470.0,
            1020.0,
            620.0,
            &["是", "决定", "确认", "开始", "任务开始", "开始关卡", "开始任务"],
        ) {
            return Some(OcrScreenHit::new(
                Screen::Dialog,
                Some(box_center(yes_btn)),
                "ocr_dialog_yes",
            ));
        }
    }

    // 7b. Semantic fallback for pre-battle / story-start confirmation modals even if OCR
    // drops the left `取消` button.
    if contains_any(
        full_text,
        &["是否开始关卡", "将在战斗前进行编队", "在战斗前进行编队", "是否开始任务"],
    ) {
        let tap = find_exact_button(
            boxes,
            620.0,
            450.0,
            1060.0,
            640.0,
            &["开始", "任务开始", "开始关卡", "开始任务", "是", "决定", "确认"],
        )
        .or_else(|| {
            find_box_in(
                boxes,
                620.0,
                450.0,
                1060.0,
                640.0,
                &["开始", "决定", "确认"],
            )
        })
        .map(box_center)
        .or(Some((835, 560)));
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            tap,
            "ocr_dialog_start_quest",
        ));
    }

    None
}
