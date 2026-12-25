//! OCR-first screen classifier for FGO CN (1280×720 logical coordinates).
//!
//! All text-bearing screens (Result, Dialog, Story, Support, Formation, ApEmpty, Network,
//! Defeat, QuestDetail) are classified from a single Vision OCR pass so semi-transparent
//! battle/event backgrounds never break screen detection. Purely graphic screens (`ATTACK`
//! button, 5-card `BattleCommand` strip, and map `NEXT` node icons) remain in `fgo-detect`.

use fgo_detect::{SCREEN_PRIORITY, Screen};

use crate::fsm::{DialogScope, FlowState, PostBattlePhase, QuestNavMode};
use crate::ocr_utils::{box_center, contains_any};
use crate::vision_ocr::OcrBox;

mod chaldea;
mod dialog;
mod duel_title;
pub(crate) use duel_title::read_duel_stage;
#[cfg(test)]
mod tests;

pub use self::chaldea::{
    GrandDuelHubAction, GrandDuelScan, find_farm_quest_card_in_ocr, find_goto_interlude_button,
    grand_duel_hub_class_action, scan_grand_duel_cards, verified_farm_card,
};
pub(crate) use self::chaldea::{
    duel_challenge, duel_stage, is_chaldea_gate_menu, is_daily_quest_list_header,
    is_rankup_list_header,
};
use self::chaldea::{
    match_chaldea_empty_spot, match_chaldea_gate_menu, match_chaldea_quest_detail,
    match_chaldea_story_map, match_free_farm_empty_spot, match_free_farm_quest_detail,
    match_grand_duel_hub, match_grand_duel_quest_detail, rankup_list,
};
use self::dialog::{has_friend_limit_modal, match_dialog};
#[cfg(test)]
use self::chaldea::{RankupList, rankup_strip_lit};

/// Logical pixels around the anchor used for free-farm card lookup and retry validation.
pub(crate) const FARM_CARD_BAND_RADIUS: u32 = 85;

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

/// Returns `true` for the full Master Mission (`御主任务`) menu screen, distinguishing it from
/// transient post-battle Master Mission progress popups (`ocr_result_mission`).
pub(crate) fn is_master_mission_menu(boxes: &[OcrBox], full_text: &str) -> bool {
    if is_present_box_screen(boxes, full_text) {
        return false;
    }
    // Never misclassify transient top progress toast banners (`将3个技能升到9级或以上 / 御主任务 额外 2/3`)
    // that pop over Enhancement / Shop / Dex screens as the full Master Mission menu!
    let has_other_page_header = boxes.iter().any(|b| {
        b.cy() <= 90.0
            && 0.5 * (b.x0 + b.x1) >= 880.0
            && contains_any(
                b.text.trim(),
                &[
                    "技能强化",
                    "从者强化",
                    "灵基再临",
                    "达·芬奇工房",
                    "达•芬奇工房",
                    "达。芬奇工房",
                    "达芬奇工房",
                    "芬奇工房",
                    "纯净棱镜",
                    "灵基一览",
                ],
            )
    });
    if has_other_page_header
        || contains_any(
            full_text,
            &[
                "所持数",
                "纯净棱镜",
                "交换时间还剩",
                "灵基再临素材",
                "技能强化素材",
                "达·芬奇",
                "达•芬奇",
                "达。芬奇",
                "达芬奇",
            ],
        )
    {
        return false;
    }
    let has_menu_marker = contains_any(
        full_text,
        &["统一领取", "全部领取", "已完成任务", "圣晶片交换"],
    );
    let has_top_left_close =
        find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"]).is_some();
    if has_menu_marker && has_top_left_close {
        return true;
    }
    let has_header = full_text.contains("御主任务")
        || full_text.to_ascii_lowercase().contains("master mission");
    if !has_header {
        return false;
    }
    if has_menu_marker || has_top_left_close {
        return true;
    }
    let tab_hits = ["日常", "周常", "特殊", "限定"]
        .iter()
        .filter(|&&tab| full_text.contains(tab))
        .count();
    tab_hits >= 2
}

/// Returns `true` for the full Present Box (`礼物箱` / `礼物盒`) menu screen.
pub(crate) fn is_present_box_screen(boxes: &[OcrBox], full_text: &str) -> bool {
    let has_header = contains_any(full_text, &["礼物箱", "礼物盒", "Present Box"]);
    if !has_header {
        return false;
    }
    let has_action = contains_any(
        full_text,
        &["全部领取", "领取记录", "筛选", "礼物履历", "没有可领取"],
    );
    let has_top_left_close =
        find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"]).is_some();
    has_action || has_top_left_close
}

/// Returns `true` for FGO's full-screen rotated 90° Saint Graph card preview
/// (`全屏横屏从者卡面预览`, e.g. accidental tap-through onto the card art), where all OCR
/// boxes are vertically oriented (`height > width * 1.4`) along the right-edge stat/name strip
/// (`x0 >= 940`), with ATK/HP numeric boxes at `x0 >= 1120` spanning above and below `y = 360`.
pub(crate) fn is_fullscreen_servant_card_preview(boxes: &[OcrBox]) -> bool {
    if !(2..=10).contains(&boxes.len()) {
        return false;
    }
    if has_top_left_menu_button(boxes) || has_command_back_button(boxes) {
        return false;
    }
    let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();
    if contains_any(
        &full_text,
        &[
            "战斗场次",
            "回合数",
            "充能",
            "助战选择",
            "队伍编成",
            "开始任务",
            "战斗结果",
            "获得的战利品",
            "与从者的牵绊",
            "好友申请",
            "申请好友",
            "加载中",
            "连接中",
            "小贴士",
            "跳过",
        ],
    ) {
        return false;
    }
    if !boxes
        .iter()
        .all(|b| b.x0 >= 940.0 && (b.y1 - b.y0) > (b.x1 - b.x0) * 1.4)
    {
        return false;
    }
    let stat_boxes: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| {
            if b.x0 < 1120.0 {
                return false;
            }
            let digits: String = b
                .text
                .trim()
                .chars()
                .filter(|c| !c.is_whitespace() && *c != ',')
                .collect();
            digits.len() >= 3 && digits.chars().all(|c| c.is_ascii_digit())
        })
        .collect();
    (stat_boxes.len() >= 2
        && stat_boxes.iter().any(|b| b.cy() < 360.0)
        && stat_boxes.iter().any(|b| b.cy() > 360.0))
        || (!stat_boxes.is_empty()
            && contains_any(&full_text, &["攻击力", "生命值", "生虾值", "攻击", "生命"]))
}

/// Classify a frame's OCR boxes strictly within the FSM's `allowed` screen set,
/// respecting `SCREEN_PRIORITY`, under default `QuestNavMode::MainStory`.
pub fn classify_ocr_boxes(boxes: &[OcrBox], allowed: &[Screen]) -> Option<OcrScreenHit> {
    classify_ocr_boxes_for_mode(boxes, allowed, QuestNavMode::MainStory)
}

/// Mode-aware OCR screen classifier:
/// - `QuestNavMode::MainStory`: rejects Free/Interlude/Rank-Up drawers as `EmptySpot` (existing behavior).
/// - `QuestNavMode::ChaldeaGate`: recognizes `迦勒底之门` menu, `幕间物语` / `强化任务` lists
///   (including `前往故事的舞台` Quick Link cards), and Quick-Linked Singularity spot drawers.
pub fn classify_ocr_boxes_for_mode(
    boxes: &[OcrBox],
    allowed: &[Screen],
    nav_mode: QuestNavMode,
) -> Option<OcrScreenHit> {
    classify_ocr_boxes_in_state(boxes, allowed, nav_mode, FlowState::Init)
}

/// State-scoped logical `1280×720` ROIs for Tier 2.5 fast batched OCR.
///
/// Each returned ROI set is non-overlapping, strictly within `1280×720`, and covers both the
/// primary expected screen anchors and any centered blocking modals (`Dialog`, `ApEmpty`,
/// `Network`, `FriendRequest`) that can overlay them so priority ordering is preserved.
/// When Tier 2.5 yields `None`, the caller falls back to Tier 3 full-frame 720p OCR.
pub fn tier2_5_rois_for_state(state: FlowState) -> Option<&'static [[u32; 4]]> {
    const SUPPORT_ROIS: &[[u32; 4]] = &[
        [0, 0, 1280, 115],     // Support header (`助战选择`/`列表更新`), `ApEmpty` header, Story `跳过`
        [260, 150, 1020, 620], // Centered modals (`该支援角色不存在`, `编制限制`, `ApEmpty`, `Network`, `关闭`)
        [980, 621, 1280, 720], // Formation bottom-right `开始任务`/`战斗开始` on Support->Formation transition
    ];
    const FORMATION_ROIS: &[[u32; 4]] = &[
        [260, 0, 1280, 115],   // `ApEmpty` header, `队伍确认`, Story `跳过`
        [260, 150, 1020, 620], // Centered modals (`编制限制`, `持有数已达上限`, `Network`, `关闭`)
        [980, 621, 1280, 720], // Formation bottom-right `开始任务`/`开始出击`/`战斗开始`
    ];
    const STORY_ROIS: &[[u32; 4]] = &[
        [1060, 0, 1280, 110],  // Top-right `跳过`/`SKIP`
        [340, 140, 1060, 640], // Skip confirmation modal (`是否跳过` + `是`), dialogue choices, PV modal
    ];
    const POST_BATTLE_ROIS: &[[u32; 4]] = &[
        [40, 0, 860, 130],     // Result title/drops (`战斗结果`, `获得的战利品`), excluding top-right battle HUD
        [100, 135, 1180, 685], // Bond/EXP panel, `下一步`, `请点击游戏界面`, FriendRequest, Repeat/Reward modals
    ];

    match state {
        FlowState::SelectingSupport => Some(SUPPORT_ROIS),
        FlowState::FormingParty => Some(FORMATION_ROIS),
        FlowState::InStory => Some(STORY_ROIS),
        FlowState::PostBattle(PostBattlePhase::ResultTap | PostBattlePhase::FriendPrompt) => {
            Some(POST_BATTLE_ROIS)
        }
        _ => None,
    }
}

/// Flow-state-aware OCR screen classifier.
///
/// In addition to the FSM's `allowed` screen whitelist and `nav_mode`, this passes
/// `state.dialog_scope()` into `match_dialog` so phase-specific dialog rules (e.g.
/// pre-battle box-full, in-battle NP/skill unusable, post-battle repeat/reward) never
/// hijack unrelated screens across phases.
pub fn classify_ocr_boxes_in_state(
    boxes: &[OcrBox],
    allowed: &[Screen],
    nav_mode: QuestNavMode,
    state: FlowState,
) -> Option<OcrScreenHit> {
    classify_ocr_with_frame(boxes, allowed, nav_mode, state, None)
}

/// Use the same frame as Vision for graphic enabled/disabled state.
pub(crate) fn classify_ocr_with_frame(
    boxes: &[OcrBox],
    allowed: &[Screen],
    nav_mode: QuestNavMode,
    state: FlowState,
    frame: Option<&image::RgbImage>,
) -> Option<OcrScreenHit> {
    if boxes.is_empty() {
        return None;
    }

    let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();

    // An illustrated help sheet can contain a whole AP or quest UI in its example.
    // Never let text from that example drive an action behind the sheet.
    if is_explanation_sheet(boxes) {
        if !allowed.contains(&Screen::Banner) {
            return None;
        }
        let pos = frame.and_then(fgo_detect::find_banner_close)?;
        return Some(OcrScreenHit::new(Screen::Banner, Some(pos), "ocr_banner_tutorial"));
    }

    // Never misclassify in-battle skill/status modals as generic Dialog/Result.
    let is_battle_modal = contains_any(&full_text, BATTLE_MODAL_TERMS);

    let rankup = (nav_mode == QuestNavMode::ChaldeaGate && is_rankup_list_header(boxes))
        .then(|| rankup_list(boxes, frame));

    for &screen in SCREEN_PRIORITY {
        if !allowed.contains(&screen) {
            continue;
        }
        let hit = match screen {
            Screen::Network => match_network(boxes, &full_text),
            Screen::ApEmpty => match_ap_empty(boxes, &full_text),
            Screen::FriendRequest if !is_battle_modal => match_friend_request(boxes, &full_text),
            Screen::Dialog => match_tutorial_spotlight(boxes, &full_text, frame).or_else(|| {
                (!is_battle_modal && !is_interrupted_battle_prompt(boxes))
                    .then(|| match_dialog(boxes, &full_text, state.dialog_scope()))
                    .flatten()
            }),
            Screen::Banner if !is_battle_modal => match_banner(boxes, &full_text, frame),
            Screen::Story => match_story(boxes),
            Screen::BattleSkill => match_battle_skill(boxes, is_battle_modal),
            Screen::Support => match_support(boxes),
            Screen::Formation => match_formation(boxes),
            Screen::ChaldeaGate if nav_mode == QuestNavMode::ChaldeaGate && !is_battle_modal => {
                match_chaldea_gate_menu(boxes, &full_text)
            }
            Screen::QuestDetail => match nav_mode {
                QuestNavMode::MainStory => match_quest_detail(boxes),
                QuestNavMode::ChaldeaGate => match_chaldea_quest_detail(boxes, &full_text, rankup),
                QuestNavMode::FreeFarm => match_free_farm_quest_detail(boxes, &full_text)
                    .or_else(|| match_grand_duel_quest_detail(boxes, &full_text))
                    .or_else(|| match_grand_duel_hub(boxes, &full_text)),
                QuestNavMode::GrandDuel => match_grand_duel_quest_detail(boxes, &full_text)
                    .or_else(|| match_grand_duel_hub(boxes, &full_text)),
            },
            Screen::EmptySpot if !is_battle_modal => match nav_mode {
                QuestNavMode::MainStory => match_empty_spot(boxes, &full_text),
                QuestNavMode::ChaldeaGate => match_chaldea_empty_spot(boxes, &full_text, rankup),
                QuestNavMode::FreeFarm => match_free_farm_empty_spot(boxes, &full_text),
                QuestNavMode::GrandDuel => None,
            },
            Screen::BattleCommand if !is_battle_modal => match_battle_command(boxes, &full_text),
            Screen::Defeat => match_defeat(boxes),
            Screen::Result if !is_battle_modal => match_result(boxes),
            Screen::StoryMap
                if matches!(
                    nav_mode,
                    QuestNavMode::ChaldeaGate | QuestNavMode::GrandDuel | QuestNavMode::FreeFarm
                ) && !is_battle_modal =>
            {
                match_chaldea_story_map(boxes, &full_text)
            }
            Screen::Loading if !is_battle_modal => match_loading(boxes, &full_text),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// Battle-only modals that must map to `Screen::BattleSkill` (never generic `Dialog`/`Result`).
pub const BATTLE_MODAL_TERMS: &[&str] = &[
    "技能使用",
    "使用技能",
    "请选择对象",
    "状态数值",
    "状态变化",
    "宝具详细",
];

/// Right-side `BattleSkill` HUD text anchor shared by `ocr_screen` and `battle_recorder`.
/// Visible only on `BattleSkill` (hidden during `BattleCommand`, `BattleAnim`, and menus).
pub fn has_battle_skill_hud_text(text: &str) -> bool {
    contains_any(text, &["御主", "主技能", "战斗菜单", "斗菜单"])
}

/// Full-frame OCR check for `BattleSkill`'s right-side `战斗菜单` / `御主技能` buttons.
pub fn has_battle_skill_hud_ocr(boxes: &[OcrBox]) -> bool {
    let text = joined_text_in(boxes, 1080.0, 160.0, 1280.0, 460.0);
    has_battle_skill_hud_text(&text)
}

/// Detect FGO's cold-relaunch mid-battle recovery confirmation dialog (`尚在战斗中。是否继续之前战斗？`
/// or legacy `是否继续中断的战斗？`), tolerating Vision's `入`→`人` serif glyph confusion (`不进人`/`进人`).
/// Kept strictly separate from `Screen::Dialog` auto-confirm rules so background title prompts never
/// hijack it and callers can explicitly verify the no-AP-loss guarantee before declining.
pub fn is_interrupted_battle_prompt(boxes: &[OcrBox]) -> bool {
    if crate::account_switch::is_credential_or_captcha_screen(boxes)
        || crate::account_switch::is_login_history_modal(boxes)
    {
        return false;
    }
    let body = joined_text_in(boxes, 220.0, 140.0, 1060.0, 480.0);
    let has_prompt = contains_any(
        &body,
        &[
            "尚在战斗中",
            "是否继续之前战斗",
            "继续之前战斗",
            "中断的战斗",
            "中断战斗",
            "从上次中断",
        ],
    ) || (body.contains("中断") && body.contains("战斗") && body.contains("继续"));
    if !has_prompt {
        return false;
    }
    let has_yes = boxes.iter().any(|b| {
        in_rect(b, 600.0, 400.0, 1080.0, 680.0)
            && matches!(b.text.trim(), "是" | "继续" | "再战" | "进入" | "进人")
    });
    let has_no = boxes.iter().any(|b| {
        in_rect(b, 200.0, 400.0, 660.0, 680.0)
            && matches!(b.text.trim(), "否" | "放弃" | "结束" | "不进入" | "不进人")
    });
    has_yes && has_no
}

/// Locate the left `不进入` button (`不进人` under Vision serif OCR) on the interrupted-battle
/// dialog, ONLY when the dialog body explicitly states `不会消耗` (AP/items/QP refunded).
pub fn find_interrupted_battle_decline_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if !is_interrupted_battle_prompt(boxes) {
        return None;
    }
    let body = joined_text_in(boxes, 220.0, 160.0, 1060.0, 480.0);
    if !contains_any(&body, &["不会消耗", "不消耗"]) {
        return None;
    }
    find_exact_button(
        boxes,
        200.0,
        400.0,
        660.0,
        680.0,
        &["不进入", "不进人", "否"],
    )
    .map(box_center)
}

fn match_battle_skill(boxes: &[OcrBox], is_battle_modal: bool) -> Option<OcrScreenHit> {
    if is_battle_modal {
        return Some(OcrScreenHit::new(
            Screen::BattleSkill,
            None,
            "ocr_battle_modal",
        ));
    }
    if !has_top_left_menu_button(boxes) && has_battle_skill_hud_ocr(boxes) {
        return Some(OcrScreenHit::new(
            Screen::BattleSkill,
            None,
            "ocr_battle_skill_hud",
        ));
    }
    None
}

/// Check whether OCR detected a top-left menu navigation button (`返回`/`关闭`/`BACK`/`CLOSE`)
/// in `(0..220, 0..100)`. Semantic replacement for fragile RGB silver-pixel heuristics:
/// FGO menus place `返回`/`关闭` at top-left, whereas in-battle screens never do.
pub fn has_top_left_menu_button(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        in_rect(b, 0.0, 0.0, 220.0, 100.0)
            && (b.text.contains("返回")
                || b.text.contains("关闭")
                || b.text.to_ascii_uppercase().contains("BACK")
                || b.text.to_ascii_uppercase().contains("CLOSE"))
    })
}

/// Check whether full-frame OCR detected the bottom-right `返回`/`BACK` button unique to
/// FGO's 5-card `BattleCommand` screen (prevents Layer 3 false positives during battle fade-in).
pub fn has_command_back_button(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        in_rect(b, 1000.0, 580.0, 1280.0, 720.0)
            && (b.text.contains("返回") || b.text.to_ascii_uppercase().contains("BACK"))
    })
}

/// Check whether OCR read FGO command-card banner labels (`技击`/`力击`/`迅击` or
/// `Arts`/`Buster`/`Quick`) inside the 5-card banner band `(0..1280, 480..630)`.
pub fn has_command_card_labels(boxes: &[OcrBox]) -> bool {
    let hits = boxes
        .iter()
        .filter(|b| {
            if !in_rect(b, 0.0, 480.0, 1280.0, 630.0) {
                return false;
            }
            let t = b.text.trim();
            let lower = t.to_ascii_lowercase();
            contains_any(t, &["技击", "力击", "迅击"])
                || lower.contains("arts")
                || lower.contains("buster")
                || lower.contains("quick")
        })
        .count();
    hits >= 2
}

/// OCR-first `BattleCommand` anchor fallback: requires the bottom-right `返回`/`BACK` anchor
/// (absent on all non-battle menu screens) paired with command-card or combat-HUD cues, while
/// strictly rejecting any screen bearing a top-left menu `返回`/`关闭` button.
fn match_battle_command(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if has_top_left_menu_button(boxes) || !has_command_back_button(boxes) {
        return None;
    }
    let has_battle_context = has_command_card_labels(boxes)
        || contains_any(
            full_text,
            &["技击", "力击", "迅击", "暴击星", "战斗场次", "回合数", "战斗速度"],
        );
    if has_battle_context {
        Some(OcrScreenHit::new(
            Screen::BattleCommand,
            None,
            "ocr_battle_command",
        ))
    } else {
        None
    }
}

/// First-class `Screen::Loading` classifier for FGO loading tips (`小贴士` + `加载中`) and
/// network Connecting overlays, keeping benign loads out of `UNKNOWN` / `unknown_close_miss`.
fn match_loading(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if has_command_back_button(boxes)
        || contains_any(
            full_text,
            &[
                "战斗场次",
                "助战选择",
                "队伍编成",
                "开始任务",
                "战斗结果",
                "获得的战利品",
                "迦勒底之门",
                "管理室",
            ],
        )
    {
        return None;
    }
    let lower = full_text.to_ascii_lowercase();
    if contains_any(full_text, &["小贴士", "加载中", "下载中", "数据读取", "读取中"])
        || lower.contains("now loading")
    {
        return Some(OcrScreenHit::new(Screen::Loading, None, "ocr_loading"));
    }
    if !has_top_left_menu_button(boxes)
        && (contains_any(full_text, &["连接中", "通信中"]) || lower.contains("connecting"))
    {
        return Some(OcrScreenHit::new(Screen::Loading, None, "ocr_connecting"));
    }
    None
}

/// Returns `true` when OCR explicitly confirms a benign loading/download screen or
/// battle intro/transition HUD, allowing extended wait headroom past `unknown_limit`.
/// Never treats an active `BattleCommand` screen (with bottom-right `返回`/`BACK`) as loading.
pub fn is_loading_or_battle_transition(boxes: &[OcrBox]) -> bool {
    if has_command_back_button(boxes) {
        return false;
    }
    boxes.iter().any(|b| {
        let t = b.text.trim();
        contains_any(
            t,
            &[
                "加载中",
                "下载中",
                "连接中",
                "小贴士",
                "战斗场次",
                "御主技能",
                "战斗菜单",
                "令咒",
            ],
        ) || (t.contains("充能") && !t.contains("充能时间") && b.cy() <= 160.0)
    })
}

/// Detect FGO's Servant Detail / Spirit Origin screen via its top tab bar
/// (`能力` / `资料` / `战斗形象` / `语音` inside `x: 420..1270, y: 70..200`, tolerating
/// rightmost-tab `语音` → `语言` OCR confusion) and return its top-left `◀关闭` tap position
/// (or safe center `(42, 42)` when Vision OCR misses the low-contrast silver button).
pub fn find_servant_detail_close_tap(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    if has_command_back_button(boxes) {
        return None;
    }
    let tab_boxes: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| in_rect(b, 420.0, 70.0, 1270.0, 200.0))
        .collect();
    let hit_status = tab_boxes.iter().any(|b| b.text.trim().contains("能力"));
    let hit_profile = tab_boxes.iter().any(|b| b.text.trim().contains("资料"));
    let hit_sprite = tab_boxes.iter().any(|b| b.text.trim().contains("战斗形象"));
    let hit_voice = tab_boxes.iter().any(|b| {
        let t = b.text.trim();
        t.contains("语音") || (t.contains("语言") && 0.5 * (b.x0 + b.x1) >= 1040.0)
    });
    let hits = [hit_status, hit_profile, hit_sprite, hit_voice]
        .into_iter()
        .filter(|&v| v)
        .count();
    if hits < 3 {
        return None;
    }
    if let Some(b) = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭", "返回"])
        .or_else(|| find_box_in(boxes, 0.0, 0.0, 160.0, 95.0, &["关闭", "返回"]))
    {
        return Some(box_center(b));
    }
    Some((42, 42))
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

/// Illustrated CN help sheets have a parchment headline (`y: 38..108`, centered or left-aligned)
/// and explanatory prose (`>= 3` lines or `>= 2` lines paired with a guide headline / `※` note).
/// The body or inset example screenshot may mention items, AP costs, or small sample buttons
/// without offering real interactive actions.
pub(crate) fn is_explanation_sheet(boxes: &[OcrBox]) -> bool {
    let title = joined_text_in(boxes, 80., 38., 1020., 108.);
    let body = joined_text_in(boxes, 220., 120., 1240., 640.);
    if title.chars().count() < 5 || !contains_any(&body, &["可以", "能够", "道具", "获得", "进行"]) {
        return false;
    }
    if contains_any(
        &title,
        &[
            "行动力回复", "行动力恢复", "补充行动力", "恢复行动力", "AP回复", "AP恢复",
            "纪念活动", "限定任务", "战斗场次", "敌方单位", "好友数", "关注数",
            "助战选择", "队伍编成", "战斗结果", "获得的战利品",
        ],
    ) {
        return false;
    }
    let prose_count = boxes
        .iter()
        .filter(|b| in_rect(b, 220., 120., 1240., 640.) && b.text.chars().count() >= 8)
        .count();
    let has_guide_marker = title.starts_with("关于")
        || title.ends_with('是')
        || contains_any(&title, &["是什么", "说明", "介绍", "指南", "方法", "教程"])
        || body.contains('※');
    let has_prose = prose_count >= 3 || (prose_count >= 2 && has_guide_marker);
    let has_real_close_btn = boxes.iter().any(|b| {
        b.text.trim() == "关闭"
            && (in_rect(b, 460., 450., 820., 690.) || in_rect(b, 0., 0., 220., 100.))
    });
    has_prose
        && !has_real_close_btn
        && !boxes.iter().any(|b| {
            matches!(
                b.text.trim(),
                "取消"
                    | "确认"
                    | "决定"
                    | "是"
                    | "否"
                    | "交换"
                    | "登录"
                    | "同意"
                    | "开始任务"
                    | "结束"
                    | "申请好友"
                    | "下一步"
            ) || contains_any(
                &b.text,
                &[
                    "验证码", "安全验证", "密码", "登录记录", "是否执行", "持有数", "消耗数",
                    "购买", "充值", "好友申请", "申请好友", "提供助战", "提供支援",
                ],
            )
        })
}

/// Safe single-button centered informational notice modal (e.g. Bronze Sapling exchange notice)
/// with explanatory prose and one centered `关闭` button, no competing actions, and no
/// credential/AP-consumption/purchase terms.
pub(crate) fn info_notice_close_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    const FORBIDDEN_ANY: &[&str] = &[
        "验证码", "安全验证", "密码", "登录记录", "短信", "扫码", "注销", "清除缓存",
        "协议", "隐私", "绑定", "购买", "充值", "消费", "消耗数", "持有数", "是否执行",
        "更新", "下载", "维护", "客服", "战斗结果", "助战选择", "队伍编成", "开始任务",
        "登录奖励", "友情点数", "支援编队",
    ];
    if boxes
        .iter()
        .any(|b| FORBIDDEN_ANY.iter().any(|kw| b.text.contains(kw)))
    {
        return None;
    }
    let header = joined_text_in(boxes, 260., 0., 1020., 200.);
    if contains_any(
        &header,
        &["行动力回复", "行动力恢复", "补充行动力", "恢复行动力", "AP回复", "AP恢复"],
    ) {
        return None;
    }
    let has_competing_action = boxes.iter().any(|b| {
        in_rect(b, 120., 400., 1180., 690.)
            && matches!(
                b.text.trim(),
                "取消" | "否" | "确认" | "决定" | "同意" | "是" | "登录" | "交换" | "开始任务"
            )
    });
    if has_competing_action {
        return None;
    }
    let body = joined_text_in(boxes, 200., 150., 1080., 460.);
    if !contains_any(&body, &["可以", "能够", "兑换", "获得", "使用", "功能", "说明", "开放"]) {
        return None;
    }
    let prose_lines = boxes
        .iter()
        .filter(|b| in_rect(b, 200., 150., 1080., 460.) && b.text.trim().chars().count() >= 6)
        .count();
    if prose_lines < 2 {
        return None;
    }
    let mut closes = boxes
        .iter()
        .filter(|b| b.text.trim() == "关闭" && in_rect(b, 420., 450., 860., 660.));
    let btn = closes.next()?;
    if closes.next().is_some() {
        return None;
    }
    Some(box_center(btn))
}

fn match_ap_empty(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if info_notice_close_button(boxes).is_some() {
        return None;
    }
    let header = joined_text_in(boxes, 260.0, 0.0, 1020.0, 220.0);
    if contains_any(
        &header,
        &[
            "行动力回复",
            "行动力恢复",
            "补充行动力",
            "恢复行动力",
            "AP回复",
            "AP恢复",
        ],
    ) || contains_any(
        full_text,
        &["黄金果实", "白银果实", "赤铜果实", "青铜果实", "青铜树苗"],
    ) {
        return Some(OcrScreenHit::new(Screen::ApEmpty, None, "ocr_ap_empty"));
    }
    None
}


/// Post-battle friend request prompt -> decline so auto-push continues.
/// Yields to `Screen::Dialog` when a translucent foreground notice modal (e.g.
/// "XXX的好友数已达上限。" with a centered `关闭` button) is stacked on top, so OCR
/// bleed-through of background `"好友申请"` never traps taps on the dimmed `结束` button.
fn match_friend_request(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(full_text, &["助战选择", "队伍编成", "开始任务"]) {
        return None;
    }
    if find_exact_button(boxes, 420.0, 410.0, 860.0, 650.0, &["关闭"]).is_some()
        || has_friend_limit_modal(boxes)
    {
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

/// Collect centers of short `点击` arrow labels (excluding instruction sentences like `请点击图标`).
pub(crate) fn tutorial_label_centers(boxes: &[OcrBox]) -> Vec<(f32, f32)> {
    boxes
        .iter()
        .filter(|b| {
            let t = b.text.trim();
            in_rect(b, 20.0, 40.0, 1260.0, 680.0)
                && t.contains("点击")
                && !t.contains("请点击")
                && t.chars().count() <= 6
        })
        .map(|b| ((0.5 * (b.x0 + b.x1)) as f32, b.cy() as f32))
        .collect()
}

/// Generic dark-masked tutorial spotlight detector shared across StoryMap, Battle, and
/// pre-battle flows via `Screen::Dialog` (so `Screen::Banner` stays banned inside `InBattle`).
/// When `frame` is available, triple-locking (dark mask + cyan double-chevron + `点击` OCR
/// label) requires NO phrase whitelist, covering speed toggle, command cards, and future prompts.
fn match_tutorial_spotlight(
    boxes: &[OcrBox],
    full_text: &str,
    frame: Option<&image::RgbImage>,
) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &["请点击游戏界面", "点击游戏界面", "请点击「强化」", "点击屏幕"],
    ) {
        return None;
    }

    let has_map_prompt = full_text.contains("标有下一步的地标")
        || full_text.contains("来进行下一个剧情任务")
        || (full_text.contains("请点击")
            && full_text.contains("下一步")
            && full_text.contains("地标"));

    if let Some(img) = frame {
        let label_centers = tutorial_label_centers(boxes);
        let hits = if !label_centers.is_empty() {
            fgo_detect::detect_tutorial_spotlights(img, &label_centers)
        } else {
            Vec::new()
        };

        let hit = if let Some(first) = hits.first().copied() {
            first
        } else {
            let has_explicit_prompt = has_map_prompt
                || full_text.contains("请点击")
                || contains_any(full_text, &["发动技能", "使用技能", "发动宝具", "选择指令卡"]);
            if !has_explicit_prompt {
                return None;
            }
            fgo_detect::detect_tutorial_spotlight(img, None)?
        };
        let reason = match hit.dir {
            fgo_detect::ArrowDir::Right => "ocr_tutorial_spotlight_right",
            fgo_detect::ArrowDir::Down => "ocr_tutorial_spotlight_down",
            fgo_detect::ArrowDir::Left => "ocr_tutorial_spotlight_left",
            fgo_detect::ArrowDir::Up => "ocr_tutorial_spotlight_up",
        };
        return Some(OcrScreenHit::new(Screen::Dialog, Some(hit.tap), reason));
    }

    // Frame-less fallback (pure-OCR StoryMap unit tests).
    if !has_map_prompt {
        return None;
    }
    if let Some(next_box) = boxes.iter().find(|b| {
        let t = b.text.trim();
        in_rect(b, 160.0, 150.0, 1120.0, 520.0)
            && (t == "下一个" || t.eq_ignore_ascii_case("NEXT"))
    }) {
        let (cx, cy) = box_center(next_box);
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            Some((cx.clamp(160, 1120), (cy + 125).clamp(160, 560))),
            "ocr_tutorial_spotlight_next",
        ));
    }
    if let Some(arrow_box) = boxes.iter().find(|b| {
        let t = b.text.trim();
        in_rect(b, 80.0, 160.0, 950.0, 560.0) && t.contains("点击")
    }) {
        let x = (arrow_box.x1.round() as i32 + 150).clamp(160, 1120);
        let y = arrow_box.cy().round() as i32;
        return Some(OcrScreenHit::new(
            Screen::Dialog,
            Some((x, y.clamp(160, 560))),
            "ocr_tutorial_spotlight_arrow",
        ));
    }
    None
}

/// Full-screen campaign announcement, tutorial, or chapter unlock banners with top-right `×`.
fn match_banner(
    boxes: &[OcrBox],
    full_text: &str,
    frame: Option<&image::RgbImage>,
) -> Option<OcrScreenHit> {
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
        let top_right_x = find_exact_button(boxes, 1200.0, 0.0, 1280.0, 85.0, &["×", "X", "x", "✕"])
            .map(box_center)
            .or_else(|| frame.and_then(fgo_detect::find_banner_close));
        let has_tutorial_text = full_text.to_ascii_lowercase().contains("mission tutorial")
            || (contains_any(full_text, &["羁绊等级", "攻击威力提升", "和羁绊最深的从者们一起战斗吧"])
                && contains_any(full_text, &["终局特异点", "所罗门", "的关卡中", "加成效果"]));
        if top_right_x.is_some() || has_tutorial_text {
            let tap = top_right_x.unwrap_or((1245, 34));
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
            "是否开始关卡",
            "是否开始任务",
            "将在战斗前进行编队",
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
    let right_panel = joined_text_in(boxes, 520.0, 110.0, 1230.0, 520.0);
    if contains_any(
        full_text,
        &[
            "消费AP",
            "消耗AP",
            "推荐等级",
            "任务进行度",
            "失败时无消耗",
            "可使用续关道具",
        ],
    ) || contains_any(
        &right_panel,
        &["Main Quest", "MainQuest", "职阶倾向", "AP0", "AP 0"],
    ) {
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

/// Detect FGO's centered 2- or 3-bar story dialogue choice prompt (where bottom `记录`/`自动`
/// hides and top-right `跳过` dims so Vision OCR often only reads the choice bars themselves).
fn match_story_choice(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    if !(2..=5).contains(&boxes.len()) {
        return None;
    }
    let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();
    if contains_any(
        &full_text,
        &[
            "关闭",
            "返回",
            "取消",
            "决定",
            "确认",
            "开始任务",
            "助战",
            "队伍",
            "消耗AP",
            "消费AP",
            "AP",
            "战斗结果",
            "下一步",
            "加载中",
            "下载中",
            "连接中",
            "行动力",
            "菜单",
            "令咒",
            "充能",
            "跳过剧情",
            "任务完成",
        ],
    ) {
        return None;
    }

    let mut choices: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| {
            let cx = 0.5 * (b.x0 + b.x1);
            let cy = 0.5 * (b.y0 + b.y1);
            let t = b.text.trim();
            (cx - 640.0).abs() <= 130.0
                && (140.0..=540.0).contains(&cy)
                && t.chars().count() >= 2
                && !t.contains("跳过")
                && !t.eq_ignore_ascii_case("SKIP")
        })
        .collect();
    if !(2..=3).contains(&choices.len()) {
        return None;
    }
    choices.sort_by(|a, b| a.cy().total_cmp(&b.cy()));
    let aligned = choices.windows(2).all(|w| {
        let dy = w[1].cy() - w[0].cy();
        let dx = (0.5 * (w[1].x0 + w[1].x1) - 0.5 * (w[0].x0 + w[0].x1)).abs();
        (70.0..=210.0).contains(&dy) && dx <= 60.0
    });
    if !aligned {
        return None;
    }
    Some(OcrScreenHit::new(
        Screen::Story,
        Some(box_center(choices[0])),
        "ocr_story_choice",
    ))
}

fn match_story(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    if boxes.iter().any(|b| contains_any(&b.text, &["免费条件达成", "Order Complete", "Lostbelt Complete", "奠基复原", "空想树切除", "请点击游戏界面"])) {
        return None;
    }
    // Check centered story choice bars before `跳过` because `跳过` is disabled/dimmed during choices.
    if let Some(choice_hit) = match_story_choice(boxes) {
        return Some(choice_hit);
    }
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
        &[
            "消费AP",
            "消耗AP",
            "推荐等级",
            "无战斗",
            "任务进行度",
            "Main Quest",
            "MainQuest",
            "失败时无消耗",
            "可使用续关道具",
        ],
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
    let center = joined_text_in(boxes, 200.0, 80.0, 1080.0, 620.0);
    if contains_any(&center, &["败北", "全军覆没"])
        || (center.contains("续关")
            && contains_any(
                &center,
                &[
                    "使用灵脉石",
                    "使用令咒",
                    "使用圣晶石",
                    "撤退",
                    "无法获得战利品",
                    "令咒续关",
                    "或者灵脉石",
                ],
            ))
    {
        return Some(OcrScreenHit::new(Screen::Defeat, None, "ocr_defeat"));
    }
    None
}

fn match_result(boxes: &[OcrBox]) -> Option<OcrScreenHit> {
    if crate::account_switch::is_startup_prompt(boxes)
        || crate::account_switch::is_title_screen(boxes)
    {
        return None;
    }
    let next_tap = find_box_in(boxes, 900.0, 560.0, 1260.0, 710.0, &["下一步"]).map(box_center);

    let top_center = joined_text_in(boxes, 440.0, 0.0, 860.0, 130.0);
    if top_center.contains("战斗结果") {
        return Some(OcrScreenHit::new(Screen::Result, next_tap, "ocr_result_title"));
    }

    if find_box_in(boxes, 300.0, 610.0, 980.0, 720.0, &["请点击游戏界面"]).is_some() {
        return Some(OcrScreenHit::new(Screen::Result, Some((640, 400)), "ocr_result_card"));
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
        && !is_master_mission_menu(boxes, &full_text)
        && !contains_any(
            &full_text,
            &["统一领取", "全部领取", "已完成任务", "圣晶片交换", "返回"],
        )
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

    // Post-Interlude / Post-Rank-Up full-screen upgrade splash (`宝具强化` / `宝具已强化` /
    // `技能已强化` / `习得新技能`) that advances on tap even when bottom prompt OCR drops.
    let is_enhance_header = boxes.iter().any(|b| {
        b.cy() <= 95.0
            && 0.5 * (b.x0 + b.x1) >= 820.0
            && contains_any(
                b.text.trim(),
                &["技能强化", "从者强化", "灵基再临", "强化任务", "灵基一览", "达·芬奇工房"],
            )
    });
    if !is_enhance_header
        && !has_top_left_menu_button(boxes)
        && contains_any(
            &full_text,
            &[
                "宝具已强化",
                "技能已强化",
                "宝具变化",
                "技能变化",
                "习得新技能",
                "获得了新技能",
            ],
        )
    {
        return Some(OcrScreenHit::new(
            Screen::Result,
            Some((640, 400)),
            "ocr_result_upgrade",
        ));
    }

    None
}

