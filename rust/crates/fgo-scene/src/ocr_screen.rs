//! OCR-first screen classifier for FGO CN (1280×720 logical coordinates).
//!
//! All text-bearing screens (Result, Dialog, Story, Support, Formation, ApEmpty, Network,
//! Defeat, QuestDetail) are classified from a single Vision OCR pass so semi-transparent
//! battle/event backgrounds never break screen detection. Purely graphic screens (`ATTACK`
//! button, 5-card `BattleCommand` strip, and map `NEXT` node icons) remain in `fgo-detect`.

use fgo_detect::{SCREEN_PRIORITY, Screen};

use crate::vision_ocr::OcrBox;

/// Result of classifying a frame from its OCR text boxes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrScreenHit {
    pub screen: Screen,
    /// Optional exact button center derived directly from the matched `OcrBox`.
    pub tap: Option<(i32, i32)>,
    /// Short diagnostic tag explaining which OCR rule matched.
    pub reason: &'static str,
}

impl OcrScreenHit {
    fn new(screen: Screen, tap: Option<(i32, i32)>, reason: &'static str) -> Self {
        Self { screen, tap, reason }
    }
}

fn box_center(b: &OcrBox) -> (i32, i32) {
    (
        (0.5 * (b.x0 + b.x1)).round() as i32,
        (0.5 * (b.y0 + b.y1)).round() as i32,
    )
}

fn in_rect(b: &OcrBox, x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
    let cx = 0.5 * (b.x0 + b.x1);
    let cy = 0.5 * (b.y0 + b.y1);
    cx >= x0 && cx <= x1 && cy >= y0 && cy <= y1
}

fn joined_text_in(boxes: &[OcrBox], x0: f64, y0: f64, x1: f64, y1: f64) -> String {
    let mut out = String::new();
    for b in boxes {
        if in_rect(b, x0, y0, x1, y1) {
            out.push_str(b.text.trim());
        }
    }
    out
}

fn find_box_in<'a>(
    boxes: &'a [OcrBox],
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    keywords: &[&str],
) -> Option<&'a OcrBox> {
    boxes.iter().find(|b| {
        if !in_rect(b, x0, y0, x1, y1) {
            return false;
        }
        let t = b.text.trim();
        keywords.iter().any(|k| t.contains(k))
    })
}

fn find_exact_button<'a>(
    boxes: &'a [OcrBox],
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    labels: &[&str],
) -> Option<&'a OcrBox> {
    boxes.iter().find(|b| {
        if !in_rect(b, x0, y0, x1, y1) {
            return false;
        }
        let t = b.text.trim();
        labels.iter().any(|&lbl| t == lbl)
    })
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Classify a frame's OCR boxes strictly within the FSM's `allowed` screen set,
/// respecting `SCREEN_PRIORITY`.
pub fn classify_ocr_boxes(boxes: &[OcrBox], allowed: &[Screen]) -> Option<OcrScreenHit> {
    if boxes.is_empty() {
        return None;
    }

    let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();

    // Never misclassify in-battle skill/status modals as generic Dialog/Result.
    let is_battle_modal = contains_any(
        &full_text,
        &["技能使用", "使用技能", "请选择对象", "状态数值", "状态变化", "宝具详细"],
    );

    for &screen in SCREEN_PRIORITY {
        if !allowed.contains(&screen) {
            continue;
        }
        let hit = match screen {
            Screen::Network => match_network(boxes, &full_text),
            Screen::ApEmpty => match_ap_empty(boxes, &full_text),
            Screen::FriendRequest if !is_battle_modal => match_friend_request(boxes, &full_text),
            Screen::Dialog if !is_battle_modal => match_dialog(boxes, &full_text),
            Screen::Banner if !is_battle_modal => match_banner(boxes, &full_text),
            Screen::Story => match_story(boxes),
            Screen::Support => match_support(boxes),
            Screen::Formation => match_formation(boxes),
            Screen::QuestDetail => match_quest_detail(boxes),
            Screen::EmptySpot if !is_battle_modal => match_empty_spot(boxes, &full_text),
            Screen::Defeat => match_defeat(boxes),
            Screen::Result if !is_battle_modal => match_result(boxes),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// Check whether full-frame OCR detected the bottom-right `返回`/`BACK` button unique to
/// FGO's 5-card `BattleCommand` screen (prevents Layer 3 false positives during battle fade-in).
pub fn has_command_back_button(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        in_rect(b, 1000.0, 580.0, 1280.0, 720.0)
            && (b.text.contains("返回") || b.text.to_ascii_uppercase().contains("BACK"))
    })
}

/// Returns `true` when OCR explicitly confirms a benign loading/download screen or
/// battle intro/transition HUD, allowing extended wait headroom past `unknown_limit`.
/// Never treats an active `BattleCommand` screen (with bottom-right `返回`/`BACK`) as loading.
pub fn is_loading_or_battle_transition(boxes: &[OcrBox]) -> bool {
    if has_command_back_button(boxes) {
        return false;
    }
    boxes.iter().any(|b| {
        contains_any(
            b.text.trim(),
            &[
                "加载中",
                "下载中",
                "连接中",
                "小贴士",
                "战斗场次",
                "御主技能",
                "战斗菜单",
                "令咒",
                "充能",
            ],
        )
    })
}

/// Format a compact diagnostic preview of OCR text boxes for `UNKNOWN` frames.
pub fn summarize_ocr_boxes(boxes: &[OcrBox], limit: usize) -> String {
    let items: Vec<&str> = boxes
        .iter()
        .map(|b| b.text.trim())
        .filter(|t| !t.is_empty())
        .take(limit)
        .collect();
    if items.is_empty() {
        String::new()
    } else {
        format!("ocr=[{}]", items.join("|"))
    }
}

fn match_network(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if !contains_any(
        full_text,
        &["通信失败", "通信错误", "连接失败", "连接超时", "重新连接"],
    ) {
        return None;
    }
    let tap = find_box_in(boxes, 320.0, 400.0, 1080.0, 660.0, &["重试", "再试一次", "决定", "确认"])
        .map(box_center)
        .or(Some((832, 560)));
    Some(OcrScreenHit::new(Screen::Network, tap, "ocr_network"))
}

fn match_ap_empty(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    let header = joined_text_in(boxes, 260.0, 0.0, 1020.0, 220.0);
    if contains_any(&header, &["行动力恢复", "补充行动力", "恢复行动力", "AP恢复"])
        || contains_any(full_text, &["黄金果实", "白银果实", "赤铜果实", "青铜树苗"])
    {
        return Some(OcrScreenHit::new(Screen::ApEmpty, None, "ocr_ap_empty"));
    }
    None
}

fn match_dialog(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    // Exclude main menu/result/support/formation screens from generic dialog heuristics.
    // Note: check Formation's bottom-right "开始任务" button by position rather than raw
    // substring so centered modals asking "是否开始任务？" are never falsely excluded.
    let is_formation_btn =
        find_box_in(boxes, 980.0, 580.0, 1280.0, 720.0, &["开始任务", "开始出击", "战斗开始"])
            .is_some();
    if is_formation_btn
        || contains_any(
            full_text,
            &["助战选择", "队伍编成", "战斗结果", "获得的战利品", "与从者的牵绊"],
        )
    {
        return None;
    }

    // 1. Story skip confirmation ("要跳过剧情吗" / "跳过")
    if contains_any(full_text, &["跳过剧情", "是否跳过", "跳过这段", "跳过此"]) {
        let tap = find_exact_button(boxes, 620.0, 420.0, 1060.0, 640.0, &["是", "决定", "确认"])
            .or_else(|| find_box_in(boxes, 620.0, 420.0, 1060.0, 640.0, &["是", "决定", "确认"]))
            .map(box_center)
            .or(Some((832, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_skip"));
    }

    // 2. Repeat quest prompt -> close to return to story map.
    if full_text.contains("连续出击") {
        let tap = find_box_in(boxes, 200.0, 420.0, 680.0, 660.0, &["关闭", "取消"])
            .map(box_center)
            .or(Some((427, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_repeat"));
    }

    // 3. Quest clear / progress reward / free-exchange unlock / first-clear modal with bottom button.
    if contains_any(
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
    ) {
        let tap = find_box_in(boxes, 320.0, 420.0, 960.0, 660.0, &["确认", "关闭", "决定"])
            .map(box_center)
            .or(Some((640, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_reward"));
    }

    // 3b. Daily/Weekly mission completion popup ("每日任务" + "关闭" / "完成").
    // Search the lower dialog button band first so a background top-left "关闭" never hijacks the tap.
    if full_text.contains("每日任务") && contains_any(full_text, &["关闭", "完成", "获得"]) {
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

    // 4. Servant / Craft Essence / Command Code box full blocker -> stop cleanly instead of
    // closing and retrying the quest card 4 times.
    if contains_any(full_text, &["持有数", "所持数", "持有上限", "灵基保管室"])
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
    if contains_any(full_text, &["无法使用宝具", "不能使用宝具", "宝具无法使用"]) {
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
    if contains_any(
        full_text,
        &["无法使用技能", "能量不足", "不能使用技能", "技能无法使用"],
    ) {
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

    // 6. Expired/removed support servant notice ("该支援角色不存在" + "退出").
    if full_text.contains("该支援角色") || full_text.contains("支援角色不") {
        let tap = find_box_in(boxes, 320.0, 420.0, 960.0, 660.0, &["退出", "关闭", "确认", "决定"])
            .map(box_center)
            .or(Some((640, 560)));
        return Some(OcrScreenHit::new(Screen::Dialog, tap, "ocr_dialog_support_gone"));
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

    // 7. Generic yes/no modal with explicit button pair in the centered lower dialog band
    // (includes story-only "该任务没有战斗 / 是否开始任务？" modal with "取消" + "任务开始").
    let has_no = find_exact_button(boxes, 260.0, 470.0, 620.0, 620.0, &["否", "取消", "关闭"]).is_some();
    if has_no {
        if let Some(yes_btn) =
            find_exact_button(boxes, 660.0, 470.0, 1020.0, 620.0, &["是", "决定", "确认", "任务开始"])
        {
            return Some(OcrScreenHit::new(
                Screen::Dialog,
                Some(box_center(yes_btn)),
                "ocr_dialog_yes",
            ));
        }
    }

    None
}

/// Post-battle friend request prompt -> decline so auto-push continues.
fn match_friend_request(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(full_text, &["助战选择", "队伍编成", "开始任务"]) {
        return None;
    }
    if contains_any(full_text, &["好友申请", "申请好友"]) {
        let tap = find_box_in(boxes, 140.0, 480.0, 620.0, 690.0, &["结束", "不申请", "取消", "关闭"])
            .map(box_center)
            .or(Some((330, 610)));
        return Some(OcrScreenHit::new(
            Screen::FriendRequest,
            tap,
            "ocr_friend_request",
        ));
    }
    None
}

/// Full-screen campaign announcement, tutorial, or chapter unlock banners with top-right `×`.
fn match_banner(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &[
            "助战选择",
            "队伍编成",
            "开始任务",
            "战斗结果",
            "获得的战利品",
            "与从者的牵绊",
        ],
    ) || has_command_back_button(boxes)
    {
        return None;
    }

    if contains_any(full_text, &["限定任务举办中", "最终冲刺纪念活动"])
        || (full_text.contains("Final Order") && full_text.contains("举办期间"))
    {
        return Some(OcrScreenHit::new(
            Screen::Banner,
            Some((1245, 34)),
            "ocr_banner_campaign",
        ));
    }

    // New chapter / singularity / lostbelt unlock banner ("第六特异点 ... 开放！" + "攻略特异点可获得").
    // Never hijack QuestDetail panels or StoryMap screens (which show "第六特异点" + "管理室" / "消费AP"
    // alongside quest descriptions mentioning "开放").
    let is_map_or_quest_panel =
        contains_any(full_text, &["消费AP", "消耗AP", "推荐等级", "管理室"]);
    let has_chapter_open = (full_text.contains("开放！") || full_text.contains("开放!"))
        && !full_text.contains("开放权");
    if !is_map_or_quest_panel
        && ((has_chapter_open && contains_any(full_text, &["特异点", "异闻带", "奏章", "亚种特异点"]))
            || contains_any(full_text, &["攻略特异点可获得", "攻略异闻带可获得"]))
    {
        let tap = find_exact_button(boxes, 1200.0, 0.0, 1280.0, 85.0, &["×", "X", "x", "✕"])
            .map(box_center)
            .unwrap_or((1247, 40));
        return Some(OcrScreenHit::new(
            Screen::Banner,
            Some(tap),
            "ocr_banner_chapter_unlock",
        ));
    }

    // Feature / Mission Tutorial popups with top-right diamond `×` (e.g. Solomon bond ATK bonus
    // "在「终局特异点冠位时间神殿 所罗门」的关卡中..." / "攻击威力提升！" / "Mission Tutorial").
    let is_story_or_subdrawer = contains_any(full_text, &["跳过剧情", "是否跳过"])
        || find_box_in(boxes, 1060.0, 0.0, 1280.0, 110.0, &["跳过", "SKIP"]).is_some()
        || find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"]).is_some();
    if !is_map_or_quest_panel
        && !is_story_or_subdrawer
        && !is_loading_or_battle_transition(boxes)
    {
        let top_right_x = find_exact_button(boxes, 1200.0, 0.0, 1280.0, 85.0, &["×", "X", "x", "✕"]);
        let has_tutorial_text = full_text.to_ascii_lowercase().contains("mission tutorial")
            || (contains_any(full_text, &["羁绊等级", "攻击威力提升", "和羁绊最深的从者们一起战斗吧"])
                && contains_any(full_text, &["终局特异点", "所罗门", "的关卡中", "加成效果"]));
        if top_right_x.is_some() || has_tutorial_text {
            let tap = top_right_x.map(box_center).unwrap_or((1245, 34));
            return Some(OcrScreenHit::new(
                Screen::Banner,
                Some(tap),
                "ocr_banner_tutorial",
            ));
        }
    }

    None
}

/// Returns `true` when the TOP quest card (`y: 90..295`) is a non-main quest
/// (e.g. `自由关卡`, `幕间物语`, `强化关卡`, or a locked Interlude showing `后开放` / `开放条件` /
/// `Interlude` / `灵基再临` / `牵绊`). FGO always sorts active `主线` quests above
/// free/interlude quests, so if the top slot is already a non-main quest, no main quest remains
/// at this spot — even when OCR misses the stylized `主线` art badge on a real main card
/// sitting above a `自由关卡` card (e.g. Camelot 东之村).
fn right_panel_only_non_main_quests(boxes: &[OcrBox]) -> bool {
    let top_card: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| in_rect(b, 480.0, 90.0, 1280.0, 295.0))
        .collect();
    if top_card.is_empty() || top_card.iter().any(|b| b.text.trim().contains("主线")) {
        return false;
    }
    top_card.iter().any(|b| {
        let t = b.text.trim();
        !t.contains("开放自由关卡")
            && (t == "自由"
                || t == "自由关卡"
                || t.starts_with("自由关卡")
                || t.contains("幕间物语")
                || t.contains("强化关卡")
                || t.to_ascii_lowercase().contains("interlude")
                || t.contains("后开放")
                || t.contains("开放条件")
                || t.contains("灵基再临")
                || t.contains("牵绊"))
    })
}

/// Spot quest drawer with NO main-story quest left to push:
/// 1) Empty drawer (`没有相关任务。` / no AP cards, top-left `关闭` + bottom AP/level HUD);
/// 2) Free/Interlude/Rank-Up only drawer (e.g. green `自由关卡` unlocked after clearing the
///    spot's final main phase) -> close back to `StoryMap` so auto-push never farms free quests.
fn match_empty_spot(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &[
            "管理室",
            "助战选择",
            "队伍编成",
            "开始任务",
            "战斗结果",
            "获得的战利品",
            "与从者的牵绊",
            "从者的牵绊",
            "获得经验值",
            "御主经验",
            "请点击游戏界面",
            "魔术礼装",
        ],
    ) {
        return None;
    }
    // Every real spot drawer has the top-left `关闭` button; requiring it structurally prevents
    // Result/Bond screens (which mention `牵绊` on the right) from ever firing `EmptySpot`.
    let close_pos = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭"]).map(box_center)?;

    // Case A: Only Free / Interlude / Rank-Up quests remain on this spot (no main quest).
    if right_panel_only_non_main_quests(boxes) {
        return Some(OcrScreenHit::new(
            Screen::EmptySpot,
            Some(close_pos),
            "ocr_empty_spot_only_free_quest",
        ));
    }

    // Case B: Truly empty spot drawer (no quest cards at all).
    if contains_any(full_text, &["消费AP", "消耗AP", "推荐等级"]) {
        return None;
    }
    let bottom_hud = joined_text_in(boxes, 0.0, 520.0, 700.0, 720.0);
    let has_empty_notice = full_text.contains("没有相关任务");
    let has_map_hud = contains_any(
        &bottom_hud,
        &["行动力", "等级", "等級", "完全回复", "距离下一次"],
    );
    if has_empty_notice || has_map_hud {
        return Some(OcrScreenHit::new(
            Screen::EmptySpot,
            Some(close_pos),
            "ocr_empty_spot_close",
        ));
    }
    None
}

fn match_story(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    if let Some(skip_box) = boxes.iter().find(|b| {
        in_rect(b, 1060.0, 0.0, 1280.0, 110.0)
            && (b.text.contains("跳过") || b.text.to_ascii_uppercase().contains("SKIP"))
    }) {
        return Some(OcrScreenHit::new(
            Screen::Story,
            Some(box_center(skip_box)),
            "ocr_story_skip",
        ));
    }
    let br = joined_text_in(boxes, 1100.0, 530.0, 1280.0, 710.0);
    if br.contains("记录") && br.contains("自动") {
        return Some(OcrScreenHit::new(
            Screen::Story,
            Some((1200, 42)),
            "ocr_story_controls",
        ));
    }
    None
}

fn match_support(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    let top_header = joined_text_in(boxes, 0.0, 0.0, 1280.0, 115.0);
    if contains_any(&top_header, &["助战选择", "选择助战", "列表更新"]) {
        return Some(OcrScreenHit::new(Screen::Support, None, "ocr_support"));
    }
    None
}

fn match_formation(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    if let Some(start_box) =
        find_box_in(boxes, 980.0, 580.0, 1280.0, 720.0, &["开始任务", "开始出击", "战斗开始"])
    {
        return Some(OcrScreenHit::new(
            Screen::Formation,
            Some(box_center(start_box)),
            "ocr_formation",
        ));
    }
    None
}

fn match_quest_detail(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    // Reject Free-Quest-only drawers so they fall through to `Screen::EmptySpot` and close.
    if right_panel_only_non_main_quests(boxes) {
        return None;
    }
    // Scoped strictly to the right quest-card column (excludes chapter header y<110 and scrollbar x>1230).
    // Includes `无战斗` / `任务进行度` for story-only cards where `消耗` and `AP 0` sit on separate lines,
    // and Solomon Raid Boss Battle cards where `最终战` / `APO` / split `推荐`+`等级` appear.
    let right_panel = joined_text_in(boxes, 520.0, 110.0, 1230.0, 520.0);
    let has_standard_card = contains_any(
        &right_panel,
        &["消费AP", "消耗AP", "推荐等级", "无战斗", "任务进行度"],
    );
    let has_raid_card = contains_any(&right_panel, &["最终战", "Boss Battle", "BossBattle"])
        && contains_any(
            &right_panel,
            &["AP", "APO", "推荐", "举办期间", "职阶倾向", "失败时无消耗"],
        );
    if has_standard_card || has_raid_card {
        let tap = find_box_in(boxes, 540.0, 120.0, 1220.0, 285.0, &["主线关卡", "主线"])
            .map(|b| {
                let (cx, cy) = box_center(b);
                (cx.max(820), cy.max(165))
            })
            .or_else(|| {
                find_box_in(
                    boxes,
                    540.0,
                    120.0,
                    1220.0,
                    285.0,
                    &[
                        "消费AP",
                        "消耗AP",
                        "AP",
                        "APO",
                        "任务进行度",
                        "Main Quest",
                        "最终战",
                    ],
                )
                .map(box_center)
            })
            .or_else(|| {
                find_box_in(boxes, 540.0, 120.0, 1220.0, 285.0, &["无战斗"]).map(|b| {
                    let (cx, cy) = box_center(b);
                    ((cx - 120).max(760), (cy + 45).min(245))
                })
            })
            .or_else(|| {
                find_box_in(boxes, 540.0, 120.0, 1220.0, 420.0, &["消费AP", "消耗AP", "AP", "APO"])
                    .map(box_center)
            });
        return Some(OcrScreenHit::new(Screen::QuestDetail, tap, "ocr_quest_detail"));
    }
    None
}

fn match_defeat(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    let center = joined_text_in(boxes, 260.0, 80.0, 1020.0, 480.0);
    if contains_any(&center, &["败北", "全军覆没"]) {
        return Some(OcrScreenHit::new(Screen::Defeat, None, "ocr_defeat"));
    }
    None
}

fn match_result(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    let next_tap = find_box_in(boxes, 900.0, 560.0, 1260.0, 710.0, &["下一步"]).map(box_center);

    let top_center = joined_text_in(boxes, 440.0, 0.0, 860.0, 130.0);
    if top_center.contains("战斗结果") {
        return Some(OcrScreenHit::new(Screen::Result, next_tap, "ocr_result_title"));
    }

    let top_left = joined_text_in(boxes, 40.0, 0.0, 540.0, 130.0);
    if contains_any(&top_left, &["获得的战利品", "战利品"]) {
        return Some(OcrScreenHit::new(Screen::Result, next_tap, "ocr_result_drop"));
    }

    let panel_header = joined_text_in(boxes, 40.0, 95.0, 520.0, 290.0);
    if contains_any(
        &panel_header,
        &[
            "与从者的牵绊",
            "从者的牵绊",
            "获得的经验值",
            "获得经验值",
            "御主经验",
            "魔术礼装",
        ],
    ) {
        return Some(OcrScreenHit::new(Screen::Result, next_tap, "ocr_result_panel"));
    }

    let bottom_prompt = joined_text_in(boxes, 360.0, 540.0, 920.0, 710.0);
    if contains_any(&bottom_prompt, &["请点击游戏界面", "点击游戏界面"]) {
        return Some(OcrScreenHit::new(Screen::Result, next_tap, "ocr_result_prompt"));
    }

    let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();
    // Singularity / Lostbelt chapter clear splash ("Order Complete" / "奠基复原" / "人理奠基值").
    if contains_any(
        &full_text,
        &[
            "Order Complete",
            "Lostbelt Complete",
            "奠基复原",
            "人理奠基值",
            "空想树切除",
        ],
    ) {
        return Some(OcrScreenHit::new(
            Screen::Result,
            next_tap.or(Some((640, 400))),
            "ocr_result_chapter_clear",
        ));
    }

    let has_mission_en = full_text.to_ascii_lowercase().contains("mission");
    let has_mission_cn = full_text.contains("御主任务")
        && contains_any(&full_text, &["周常", "每日", "限定", "主线", "完成", "通关"]);
    if (has_mission_en || has_mission_cn)
        && !contains_any(&full_text, &["全部领取", "返回"])
    {
        return Some(OcrScreenHit::new(
            Screen::Result,
            next_tap.or(Some((640, 400))),
            "ocr_result_mission",
        ));
    }

    if let Some(tap) = next_tap {
        return Some(OcrScreenHit::new(Screen::Result, Some(tap), "ocr_result_next"));
    }

    None
}

#[cfg(test)]
mod tests {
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
    fn classifies_battle_result_bond_screen_over_dark_background() {
        let boxes = vec![
            b("战斗结果", 525.0, 25.0, 755.0, 88.0),
            b("与从者的牵绊", 110.0, 165.0, 310.0, 205.0),
            b("请点击游戏界面", 500.0, 625.0, 780.0, 670.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Result);
        assert_eq!(hit.reason, "ocr_result_title");
        assert_eq!(hit.tap, None);
    }

    #[test]
    fn classifies_result_drop_with_exact_next_button_center() {
        let boxes = vec![
            b("获得的战利品", 110.0, 24.0, 360.0, 78.0),
            b("下一步", 1040.0, 620.0, 1170.0, 670.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Result);
        assert_eq!(hit.tap, Some((1105, 645)));
    }

    #[test]
    fn classifies_story_skip_with_button_coords() {
        let boxes = vec![b("跳过", 1165.0, 20.0, 1245.0, 62.0)];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Story);
        assert_eq!(hit.tap, Some((1205, 41)));
    }

    #[test]
    fn classifies_friend_request_dialog_to_decline() {
        let boxes = vec![
            b("好友申请", 540.0, 160.0, 740.0, 210.0),
            b("不申请", 320.0, 530.0, 440.0, 580.0),
            b("申请", 820.0, 530.0, 940.0, 580.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::FriendRequest);
        assert_eq!(hit.tap, Some((380, 555)));

        // CN live layout uses "结束" on the left button around (330, 610).
        let cn_boxes = vec![
            b("是否向提供支援的玩家发送好友申请？", 380.0, 140.0, 900.0, 220.0),
            b("结束", 260.0, 585.0, 400.0, 635.0),
            b("申请好友", 820.0, 585.0, 980.0, 635.0),
        ];
        let hit2 = classify_ocr_boxes(&cn_boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::FriendRequest);
        assert_eq!(hit2.reason, "ocr_friend_request");
        assert_eq!(hit2.tap, Some((330, 610)));
    }

    #[test]
    fn does_not_hijack_skill_confirm_modal_as_dialog() {
        let boxes = vec![
            b("技能使用", 560.0, 160.0, 720.0, 205.0),
            b("取消", 380.0, 460.0, 480.0, 510.0),
            b("决定", 800.0, 460.0, 900.0, 510.0),
        ];
        assert!(classify_ocr_boxes(&boxes, SCREEN_PRIORITY).is_none());
    }

    #[test]
    fn classifies_support_and_formation_by_ocr() {
        let sup = vec![b("助战选择", 80.0, 20.0, 240.0, 70.0)];
        assert_eq!(
            classify_ocr_boxes(&sup, SCREEN_PRIORITY).unwrap().screen,
            Screen::Support
        );

        let form = vec![
            b("队伍编成", 80.0, 20.0, 240.0, 70.0),
            b("开始任务", 1090.0, 635.0, 1250.0, 695.0),
        ];
        let hit = classify_ocr_boxes(&form, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Formation);
        assert_eq!(hit.tap, Some((1170, 665)));

        // Pre-battle party confirmation screen ("队伍确认" -> "战斗开始").
        let confirm_form = vec![
            b("队伍确认", 1040.0, 15.0, 1250.0, 70.0),
            b("战斗开始", 1090.0, 635.0, 1250.0, 695.0),
        ];
        let hit2 = classify_ocr_boxes(&confirm_form, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Formation);
        assert_eq!(hit2.tap, Some((1170, 665)));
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
    fn classifies_post_battle_mission_and_progress_reward_popups() {
        let mission_popup = vec![
            b("御主任务", 500.0, 200.0, 620.0, 240.0),
            b("周常", 640.0, 200.0, 720.0, 240.0),
            b("-完成-", 560.0, 260.0, 680.0, 300.0),
        ];
        let hit = classify_ocr_boxes(&mission_popup, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Result);
        assert_eq!(hit.reason, "ocr_result_mission");
        assert_eq!(hit.tap, Some((640, 400)));

        // Live log [T210]/[T239]: garbled CN title/description ("通美") but reliable English "Mission".
        let garbled_mission_popup = vec![
            b("通美10次任意美卡", 440.0, 190.0, 680.0, 220.0),
            b("御毒多8A0", 500.0, 220.0, 620.0, 245.0),
            b("Mission", 520.0, 165.0, 620.0, 190.0),
        ];
        let hit_garbled = classify_ocr_boxes(&garbled_mission_popup, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_garbled.screen, Screen::Result);
        assert_eq!(hit_garbled.reason, "ocr_result_mission");

        // Live log [T204]: "▶▶获得经验值" (without "的") + "御主经验".
        let exp_panel = vec![
            b("▶▶获得经验值", 100.0, 110.0, 320.0, 145.0),
            b("御主经验", 100.0, 265.0, 240.0, 290.0),
        ];
        let hit_exp = classify_ocr_boxes(&exp_panel, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit_exp.screen, Screen::Result);
        assert_eq!(hit_exp.reason, "ocr_result_panel");

        // Never hijack the actual Master Mission menu screen (has 返回/全部领取).
        let mission_menu = vec![
            b("返回", 40.0, 20.0, 120.0, 60.0),
            b("御主任务", 500.0, 20.0, 640.0, 60.0),
            b("周常", 200.0, 100.0, 280.0, 140.0),
            b("全部领取", 1050.0, 100.0, 1200.0, 140.0),
        ];
        assert!(classify_ocr_boxes(&mission_menu, SCREEN_PRIORITY).is_none());

        let progress_reward = vec![
            b("迸度报酬", 540.0, 180.0, 720.0, 220.0),
            b("获得", 600.0, 250.0, 680.0, 290.0),
            b("关闭", 590.0, 540.0, 690.0, 580.0),
        ];
        let hit2 = classify_ocr_boxes(&progress_reward, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_reward");
        assert_eq!(hit2.tap, Some((640, 560)));

        let event_banner = vec![
            b("Final Order", 120.0, 100.0, 260.0, 140.0),
            b("「第2部 终章」临近！最终冲刺纪念活动", 300.0, 80.0, 900.0, 120.0),
            b("「主线关卡进度」限定任务举办中！", 300.0, 130.0, 900.0, 170.0),
            b("举办期间，可以获得最多20次的限定任务报酬作为礼物！", 260.0, 180.0, 900.0, 220.0),
        ];
        let hit3 = classify_ocr_boxes(&event_banner, &[Screen::Dialog, Screen::Banner, Screen::Support]).unwrap();
        assert_eq!(hit3.screen, Screen::Banner);
        assert_eq!(hit3.reason, "ocr_banner_campaign");
        assert_eq!(hit3.tap, Some((1245, 34)));

        let support_gone = vec![
            b("该支援角色不仔住。", 420.0, 260.0, 860.0, 310.0),
            b("退出", 590.0, 540.0, 690.0, 585.0),
        ];
        let hit4 = classify_ocr_boxes(&support_gone, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit4.screen, Screen::Dialog);
        assert_eq!(hit4.reason, "ocr_dialog_support_gone");
        assert_eq!(hit4.tap, Some((640, 563)));

        assert!(has_command_back_button(&[b("返回", 1100.0, 635.0, 1200.0, 680.0)]));
        assert!(!has_command_back_button(&[b("影从者A", 420.0, 40.0, 560.0, 75.0)]));
        assert!(is_loading_or_battle_transition(&[b("加载中.", 900.0, 650.0, 1000.0, 690.0)]));
        assert!(is_loading_or_battle_transition(&[b("魔神哈帕斯", 350.0, 30.0, 480.0, 60.0), b("充能", 350.0, 60.0, 400.0, 80.0)]));
        assert!(!is_loading_or_battle_transition(&[b("先发成员", 100.0, 100.0, 200.0, 130.0)]));

        let chapter_clear = vec![
            b("第五特异点", 140.0, 120.0, 340.0, 160.0),
            b("人理奠基值 A+", 760.0, 120.0, 960.0, 160.0),
            b("Order Complete", 440.0, 260.0, 840.0, 310.0),
            b("奠基复原", 440.0, 330.0, 840.0, 410.0),
        ];
        let hit5 = classify_ocr_boxes(&chapter_clear, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit5.screen, Screen::Result);
        assert_eq!(hit5.reason, "ocr_result_chapter_clear");
        assert_eq!(hit5.tap, Some((640, 400)));

        let chapter_unlock = vec![
            b("第六特异点", 420.0, 70.0, 620.0, 110.0),
            b("神圣圆桌领域 卡美洛开放！", 280.0, 120.0, 780.0, 170.0),
        ];
        let hit6 = classify_ocr_boxes(&chapter_unlock, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit6.screen, Screen::Banner);
        assert_eq!(hit6.reason, "ocr_banner_chapter_unlock");
        assert_eq!(hit6.tap, Some((1247, 40)));

        // "免费条件达成" notice mentioning "第五特异点" + "开放权" must tap bottom "关闭", never (1247, 40).
        let free_unlock = vec![
            b("通关『第五特异点 北美神话大战 合众为一』", 300.0, 15.0, 820.0, 45.0),
            b("免费条件达成", 520.0, 110.0, 760.0, 150.0),
            b("『灵衣「夏日猎手」开放权』", 440.0, 270.0, 840.0, 305.0),
            b("关闭", 580.0, 535.0, 700.0, 585.0),
        ];
        let hit7 = classify_ocr_boxes(&free_unlock, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit7.screen, Screen::Dialog);
        assert_eq!(hit7.reason, "ocr_dialog_reward");
        assert_eq!(hit7.tap, Some((640, 560)));

        // Live log [T153]-[T852]: QuestDetail in Camelot shows "第六特异点" + "管理室" + "消费AP"
        // and a quest card mentioning "开放" — must classify as QuestDetail, never Dialog close.
        let camelot_quest_detail = vec![
            b("管理室", 90.0, 30.0, 170.0, 60.0),
            b("第六特异点 A.D.1273", 880.0, 55.0, 1180.0, 85.0),
            b("东之村的冒险", 720.0, 180.0, 960.0, 220.0),
            b("消费AP 19", 980.0, 180.0, 1120.0, 220.0),
            b("通关后开放自由关卡", 720.0, 320.0, 1020.0, 360.0),
        ];
        let hit8 = classify_ocr_boxes(&camelot_quest_detail, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit8.screen, Screen::QuestDetail);
        assert_eq!(hit8.reason, "ocr_quest_detail");

        // Servant / CE inventory full modal -> stop cleanly with ocr_dialog_box_full.
        let box_full = vec![
            b("概念礼装持有数已达上限，无法开始任务。", 320.0, 220.0, 960.0, 280.0),
            b("关闭", 580.0, 540.0, 700.0, 590.0),
        ];
        let hit9 = classify_ocr_boxes(&box_full, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit9.screen, Screen::Dialog);
        assert_eq!(hit9.reason, "ocr_dialog_box_full");
        assert_eq!(hit9.tap, None);

        // Regular quest/mission "任务完成" banner must NOT trigger ocr_result_chapter_clear.
        let plain_mission_done = vec![b("任务完成", 540.0, 260.0, 740.0, 310.0)];
        assert!(classify_ocr_boxes(&plain_mission_done, &[Screen::Result]).is_none());

        // Daily mission completion popup (live log [T383]) over background top-left "关闭".
        let daily_mission = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("每日任务", 420.0, 230.0, 560.0, 270.0),
            b("获得", 600.0, 290.0, 680.0, 330.0),
            b("一完成一", 540.0, 340.0, 680.0, 380.0),
        ];
        let hit10 = classify_ocr_boxes(&daily_mission, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit10.screen, Screen::Dialog);
        assert_eq!(hit10.reason, "ocr_dialog_daily_mission");
        assert_eq!(hit10.tap, Some((841, 563)));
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
    }

    #[test]
    fn classifies_in_battle_np_unusable_modal_with_higher_close_button() {
        // Reproduces live screenshot [T4163]-[T4174]: "无法使用宝具" modal over BattleCommand
        // with its centered "关闭" button sitting around y=455 (< old 480 threshold).
        let np_sealed_modal = vec![
            b("奥斯曼狄斯〔真影〕", 240.0, 20.0, 400.0, 45.0),
            b("无法使用宝具", 470.0, 355.0, 680.0, 395.0),
            b("关闭", 525.0, 435.0, 625.0, 475.0),
        ];
        let hit = classify_ocr_boxes(&np_sealed_modal, &[Screen::Dialog, Screen::BattleSkill]).unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_np_unusable");
        assert_eq!(hit.tap, Some((575, 455)));
    }

    #[test]
    fn classifies_story_only_quest_start_modal_with_renwu_kaishi() {
        let modal = vec![
            b("人类最古老的要塞都市", 460.0, 165.0, 820.0, 205.0),
            b("该任务没有战斗", 520.0, 320.0, 760.0, 360.0),
            b("是否开始任务？", 520.0, 460.0, 760.0, 500.0),
            b("取消", 390.0, 540.0, 510.0, 585.0),
            b("任务开始", 760.0, 540.0, 910.0, 585.0),
        ];
        let hit = classify_ocr_boxes(&modal, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_yes");
        assert_eq!(hit.tap, Some((835, 563)));
    }

    #[test]
    fn classifies_story_only_quest_detail_card_with_split_ap_and_no_battle() {
        let card = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("人类最古老的要塞都市", 610.0, 140.0, 880.0, 170.0),
            b("无战斗", 1120.0, 125.0, 1215.0, 153.0),
            b("消耗", 620.0, 185.0, 680.0, 205.0),
            b("任务进行度", 760.0, 185.0, 860.0, 205.0),
            b("AP 0", 620.0, 215.0, 680.0, 240.0),
        ];
        let hit = classify_ocr_boxes(&card, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_quest_detail");
        let tap = hit.tap.unwrap();
        assert!(tap.1 >= 180 && tap.0 < 1100, "must anchor card body not top-right 无战斗 badge: {tap:?}");
    }

    #[test]
    fn bond_result_screen_with_kizuna_never_misclassifies_as_empty_spot() {
        // Reproduces live log [T1099]: Result/Bond screen mentioning "牵绊" on the right
        // without a top-left "关闭" button must NEVER trigger `Screen::EmptySpot`.
        let bond_boxes = vec![
            b("与从者的牵绊", 110.0, 165.0, 310.0, 205.0),
            b("牵绊点数 +815", 720.0, 180.0, 920.0, 215.0),
        ];
        let hit = classify_ocr_boxes(&bond_boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Result);
        assert_eq!(hit.reason, "ocr_result_panel");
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
    }

    #[test]
    fn classifies_solomon_boss_battle_quest_detail_with_apo_and_split_recommend() {
        // Reproduces live Solomon Raid screenshot OCR where "任务进行度" is missed,
        // "AP 0" reads as "APO", and "推荐"/"等级85" sit on separate lines.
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
        let hit = classify_ocr_boxes(&solomon_card, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_quest_detail");
        assert!(hit.tap.is_some());
    }
}
