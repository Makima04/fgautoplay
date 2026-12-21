//! OCR-first screen classifier for FGO CN (1280×720 logical coordinates).
//!
//! All text-bearing screens (Result, Dialog, Story, Support, Formation, ApEmpty, Network,
//! Defeat, QuestDetail) are classified from a single Vision OCR pass so semi-transparent
//! battle/event backgrounds never break screen detection. Purely graphic screens (`ATTACK`
//! button, 5-card `BattleCommand` strip, and map `NEXT` node icons) remain in `fgo-detect`.

use fgo_detect::{SCREEN_PRIORITY, Screen};

use crate::fsm::{DialogScope, FlowState, PostBattlePhase, QuestNavMode};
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

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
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

    // Never misclassify in-battle skill/status modals as generic Dialog/Result.
    let is_battle_modal = contains_any(
        &full_text,
        &["技能使用", "使用技能", "请选择对象", "状态数值", "状态变化", "宝具详细"],
    );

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
            Screen::Dialog if !is_battle_modal => {
                match_dialog(boxes, &full_text, state.dialog_scope())
            }
            Screen::Banner if !is_battle_modal => match_banner(boxes, &full_text),
            Screen::Story => match_story(boxes),
            Screen::Support => match_support(boxes),
            Screen::Formation => match_formation(boxes),
            Screen::ChaldeaGate if nav_mode == QuestNavMode::ChaldeaGate && !is_battle_modal => {
                match_chaldea_gate_menu(boxes, &full_text)
            }
            Screen::QuestDetail => match nav_mode {
                QuestNavMode::MainStory => match_quest_detail(boxes),
                QuestNavMode::ChaldeaGate => match_chaldea_quest_detail(boxes, &full_text, rankup),
                QuestNavMode::FreeFarm => match_free_farm_quest_detail(boxes, &full_text)
                    .or_else(|| match_grand_duel_quest_detail(boxes, &full_text)),
                QuestNavMode::GrandDuel => match_grand_duel_quest_detail(boxes, &full_text),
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
            Screen::StoryMap if nav_mode == QuestNavMode::ChaldeaGate && !is_battle_modal => {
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

fn match_ap_empty(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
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

/// Detect a translucent centered friend-limit notice modal (e.g. `"XXX的好友数已达上限。"`).
///
/// Strictly scoped to the center modal body (`x: 240..1040, y: 260..460`) so the top-left
/// `FriendRequest` counter (`"好友数 0/106"`) never combines with the inline red warning
/// (`"对方收到的好友申请数已达上限"`) to masquerade as a centered notice modal.
fn has_friend_limit_modal(boxes: &[OcrBox]) -> bool {
    let center = joined_text_in(boxes, 240.0, 260.0, 1040.0, 460.0);
    if contains_any(&center, &["好友申请数", "收到的好友申请"]) {
        return false;
    }
    contains_any(&center, &["好友数", "好友上限"]) && contains_any(&center, &["上限", "已满"])
}

fn match_dialog(boxes: &[OcrBox], full_text: &str, scope: DialogScope) -> Option<OcrScreenHit> {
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

// ---------------------------------------------------------------------------
// Chaldea Gate (`迦勒底之门`) mode classifiers (Interlude & Rank-Up Quest)
// ---------------------------------------------------------------------------

fn top_right_header_text(boxes: &[OcrBox]) -> String {
    joined_text_in(boxes, 760.0, 0.0, 1280.0, 120.0)
}

/// True when the top-right title header identifies the `迦勒底之门` (`Chaldea Gate`) menu.
pub(crate) fn is_chaldea_gate_menu(boxes: &[OcrBox]) -> bool {
    let hdr = top_right_header_text(boxes);
    let lower = hdr.to_ascii_lowercase();
    hdr.contains("迦勒底之门") || lower.contains("chaldea gate") || lower.contains("chaldeagate")
}

/// True when the top-right title header identifies the `每日任务` (`Daily Quest`) list screen.
pub(crate) fn is_daily_quest_list_header(boxes: &[OcrBox]) -> bool {
    let hdr = top_right_header_text(boxes);
    let lower = hdr.to_ascii_lowercase();
    hdr.contains("每日任务") || lower.contains("daily quest") || lower.contains("dailyquest")
}

/// True when the top-right title header identifies the `幕间物语` (`Interlude`) list screen.
pub(crate) fn is_interlude_list_header(boxes: &[OcrBox]) -> bool {
    let hdr = top_right_header_text(boxes);
    let lower = hdr.to_ascii_lowercase();
    hdr.contains("幕间物语") || lower.contains("interlude")
}

/// True when the top-right title header identifies the `强化任务` (`Rank up Quest`) list screen.
pub(crate) fn is_rankup_list_header(boxes: &[OcrBox]) -> bool {
    let hdr = top_right_header_text(boxes);
    let lower = hdr.to_ascii_lowercase();
    hdr.contains("强化任务") || lower.contains("rank up") || lower.contains("rankup")
}

/// True when the top-right title header identifies a `主线记录` (`Main Record`) sub-list.
fn is_main_record_list_header(boxes: &[OcrBox]) -> bool {
    let hdr = top_right_header_text(boxes);
    let lower = hdr.to_ascii_lowercase();
    hdr.contains("主线记录") || lower.contains("main record")
}

/// Locate a specific quest card in FGO's right-side quest list (`x: 500..1240, y: 95..600`) for
/// `QuestNavMode::FreeFarm` (Event Quests, Free Quests, Daily Quests).
/// - When `keyword` is non-empty, matches cards whose vertical band (`±85px`) contains all
///   whitespace-separated tokens (case-insensitive, space-tolerant, e.g. `"90++"`,
///   `"最终物资补给作战 V"`, or `"补给作战 90++"`).
/// - When `keyword` is empty, prefers the card marked `上次执行`, falling back to the top
///   playable card.
pub fn find_farm_quest_card_in_ocr(boxes: &[OcrBox], keyword: &str) -> Option<(i32, i32)> {
    let kw = keyword.trim();
    let right_boxes: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| in_rect(b, 500.0, 95.0, 1245.0, 600.0))
        .collect();
    if right_boxes.is_empty() {
        return None;
    }

    let mut card_anchors: Vec<f64> = Vec::new();
    for b in &right_boxes {
        let t = b.text.trim();
        let lower = t.to_ascii_lowercase();
        let is_anchor = contains_any(
            t,
            &[
                "消费AP",
                "消耗AP",
                "任务进行度",
                "推荐",
                "等级90",
                "Event Quest",
                "Free Quest",
                "自由关卡",
                "上次执行",
            "上一次执行",
                "AP",
                "APO",
            ],
        ) || lower.contains("event quest")
            || lower.contains("free quest");
        if is_anchor {
            let cy = b.cy();
            if !card_anchors.iter().any(|&ay| (ay - cy).abs() < 115.0) {
                card_anchors.push(cy);
            }
        }
    }
    card_anchors.sort_by(|a, b| a.total_cmp(b));

    if !kw.is_empty() {
        let normalize = |s: &str| -> String {
            s.chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(|c| c.to_lowercase())
                .collect()
        };
        let tokens: Vec<String> = kw
            .split_whitespace()
            .map(normalize)
            .filter(|t| !t.is_empty())
            .collect();
        let full_norm = normalize(kw);

        for &cy in &card_anchors {
            let band_top = (cy - 85.0).max(90.0);
            let band_bot = (cy + 85.0).min(615.0);
            let band_boxes: Vec<&OcrBox> = right_boxes
                .iter()
                .copied()
                .filter(|b| b.cy() >= band_top && b.cy() <= band_bot)
                .collect();
            if band_boxes.iter().any(|b| is_locked_quest_card_text(&b.text)) {
                continue;
            }
            let band_text = normalize(
                &band_boxes
                    .iter()
                    .map(|b| b.text.trim())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            let matched = (!full_norm.is_empty() && band_text.contains(&full_norm))
                || (!tokens.is_empty() && tokens.iter().all(|tok| band_text.contains(tok)));
            if matched {
                let tap_y = (cy.round() as i32).clamp(145, 535);
                return Some((880, tap_y));
            }
        }
        for b in &right_boxes {
            let bn = normalize(&b.text);
            if (!full_norm.is_empty() && bn.contains(&full_norm))
                || (!tokens.is_empty() && tokens.iter().all(|tok| bn.contains(tok)))
            {
                let (cx, cy) = box_center(b);
                return Some((cx.clamp(700, 1060), cy.clamp(145, 535)));
            }
        }
        return None;
    }

    let mut markers = right_boxes.iter().filter(|b| {
        contains_any(&b.text, &["上次执行", "上一次执行"])
    });
    let last = markers.next()?;
    if markers.next().is_some() || last.cy() > 550.0
        || right_boxes.iter().any(|b| (b.cy() - last.cy()).abs() < 85.0 && is_locked_quest_card_text(&b.text))
    {
        return None;
    }
    let (cx, cy) = box_center(last);
    Some((cx.clamp(720, 1060), (cy + 40).clamp(145, 535)))
}

fn match_free_farm_quest_detail(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &[
            "助战选择",
            "队伍编成",
            "开始任务",
            "战斗结果",
            "获得的战利品",
            "与从者的牵绊",
            "先发成员",
            "首发成员",
            "候补成员",
            "进行更替",
            "战斗场次",
            "敌方单位",
            "回合数",
            "充能",
        ],
    ) || is_chaldea_gate_menu(boxes)
    {
        return None;
    }
    let right_panel = joined_text_in(boxes, 500.0, 95.0, 1245.0, 600.0);
    let has_quest_card = contains_any(
        &right_panel,
        &[
            "消费AP",
            "消耗AP",
            "推荐等级",
            "任务进行度",
            "Event Quest",
            "Free Quest",
            "自由关卡",
            "等级90",
            "AP",
            "APO",
            "上次执行",
            "上一次执行",
        ],
    );
    if has_quest_card {
        let tap = find_farm_quest_card_in_ocr(boxes, "");
        return Some(OcrScreenHit::new(
            Screen::QuestDetail,
            tap,
            "ocr_free_farm_quest",
        ));
    }
    None
}

fn match_free_farm_empty_spot(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if !full_text.contains("没有相关任务") {
        return None;
    }
    let close_pos = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭"]).map(box_center)?;
    Some(OcrScreenHit::new(
        Screen::EmptySpot,
        Some(close_pos),
        "ocr_free_farm_empty",
    ))
}

/// Parse only a complete difficulty suffix. In particular, V is not VI or VII.
pub(crate) fn duel_stage(title: &str) -> Option<u8> {
    if title.contains("认定战") || title.contains("通关后") { return None; }
    if title.contains("解放战") { return Some(0); }
    let (_, suffix) = title.split_once("钻研战")?;
    let rank = suffix.rsplit([']', '］', '】']).next()?.trim().to_ascii_uppercase();
    match rank.as_str() {
        "I" | "Ⅰ" => Some(1), "II" | "Ⅱ" => Some(2), "III" | "Ⅲ" => Some(3),
        "IV" | "Ⅳ" => Some(4), "V" | "Ⅴ" => Some(5), "VI" | "Ⅵ" => Some(6),
        "VII" | "Ⅶ" => Some(7), _ => None,
    }
}

pub(crate) fn duel_challenge(boxes: &[OcrBox]) -> bool {
    let body = joined_text_in(boxes, 250., 150., 1030., 525.);
    (body.contains("挑战该关卡") || body.contains("是否挑战"))
        && (body.contains("AP") || body.contains("风暴罐"))
        && find_exact_button(boxes, 660., 470., 1020., 620., &["任务开始", "开始任务"]).is_some()
}

/// Result of scanning the right-hand card list on a Grand Duel (`冠位戴冠战`) screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrandDuelScan {
    /// Tap coordinate for the first unlocked, un-cleared progression card (`冠位钻研战 I..VII` / `冠位解放战`,
    /// explicitly excluding `冠位认定战`).
    pub target_tap: Option<(i32, i32)>,
    /// Recognized title label of the target card for logging.
    pub target_label: String,
    /// True when any progression card (`冠位钻研战` / `冠位解放战`) in the current viewport is still locked.
    pub has_locked_progression: bool,
    /// Number of progression cards detected in the current viewport.
    pub visible_cards: usize,
    pub cleared_vii: Option<(i32, i32)>,
    pub cleared_stages: [Option<(i32, i32)>; 7],
}

fn parse_grand_duel_clear_count(band_boxes: &[&OcrBox]) -> Option<u32> {
    let label = band_boxes.iter().copied().find(|b| b.text.contains("通关次数"))?;
    if let Some(rest) = label.text.split("通关次数").nth(1) {
        let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(v) = digits.parse::<u32>() {
            return Some(v);
        }
    }
    band_boxes
        .iter()
        .copied()
        .filter(|b| {
            !std::ptr::eq(*b, label)
                && b.x0 >= label.x0 - 10.0
                && (b.cy() - label.cy()).abs() <= 35.0
        })
        .filter_map(|b| {
            let t = b.text.trim();
            if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
                t.parse::<u32>().ok().map(|v| ((b.x0 - label.x1).abs(), v))
            } else {
                None
            }
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, v)| v)
}

/// Scan visible Grand Duel (`冠位戴冠战`) quest cards in the right-hand list (`x: 480..1245`).
///
/// Targets unlocked, un-cleared `冠位钻研战` (I..VII) / `冠位解放战` cards (marked by `新!`/`NEW`
/// or `通关次数 0` without a `-完成-`/`CLEAR` stamp) and explicitly skips `冠位认定战`.
pub fn scan_grand_duel_cards(boxes: &[OcrBox]) -> GrandDuelScan {
    let mut out = GrandDuelScan::default();
    let right_boxes: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| in_rect(b, 480.0, 100.0, 1245.0, 615.0))
        .collect();
    if right_boxes.is_empty() {
        return out;
    }

    // Anchor on titles only. AP / count / prerequisite text also appears on locked rows.
    let mut titles: Vec<_> = right_boxes.iter().copied().filter(|b| {
        contains_any(&b.text, &["钻研战", "解放战", "认定战"])
            && !is_locked_quest_card_text(&b.text) && !b.text.contains("通关后")
    }).collect();
    titles.sort_by(|a,b| a.cy().total_cmp(&b.cy()));
    for title in titles {
        let cy = title.cy();
        let band_top = (cy - 48.0).max(100.0);
        let band_bot = (cy + 110.0).min(625.0);
        let band_boxes: Vec<&OcrBox> = right_boxes
            .iter()
            .copied()
            .filter(|b| b.cy() >= band_top && b.cy() <= band_bot)
            .collect();
        if band_boxes.is_empty() {
            continue;
        }
        let band_text: String = band_boxes.iter().map(|b| b.text.trim()).collect();

        // Stop after VII: never auto-enter `冠位认定战` and do not treat its lock as a blocker.
        if contains_any(&band_text, &["冠位认定战", "认定战"]) {
            continue;
        }
        let is_progression_card = contains_any(
            &band_text,
            &[
                "冠位钻研战",
                "钻研战",
                "冠位解放战",
                "解放战",
                "Grand Duel",
                "通关次数",
                "编制需符合要求",
                "通关后开放",
            ],
        );
        if !is_progression_card {
            continue;
        }
        out.visible_cards += 1;

        if band_boxes.iter().any(|b| is_locked_quest_card_text(&b.text)) {
            out.has_locked_progression = true;
            continue;
        }

        let has_clear_stamp = band_boxes.iter().any(|b| {
            let t = b.text.trim();
            let upper = t.to_ascii_uppercase();
            t == "完成"
                || t.contains("-完成-")
                || t.contains("一完成一")
                || upper.contains("CLEAR")
        });
        let clear_count = parse_grand_duel_clear_count(&band_boxes);
        let is_cleared = has_clear_stamp || matches!(clear_count, Some(n) if n > 0);
        if is_cleared && cy <= 565.0 {
            if let Some(stage @ 1..=7) = duel_stage(&title.text) {
                out.cleared_stages[usize::from(stage - 1)] = Some((820, cy.round() as i32));
                out.cleared_vii = out.cleared_stages[6];
            }
        }
        let has_new_badge = band_boxes.iter().any(|b| {
            let t = b.text.trim();
            let upper = t.to_ascii_uppercase();
            b.x0 < 720.0
                && (t == "新"
                    || t.starts_with("新!")
                    || t.starts_with("新！")
                    || t.contains("新!")
                    || upper == "NEW")
        });
        let has_first_clear_reward = contains_any(&band_text, &["首次报酬", "首次"]);
        let is_uncleared = !is_cleared
            && (has_new_badge
                || clear_count == Some(0)
                || (clear_count.is_none() && has_first_clear_reward));

        // Avoid tapping a partially-clipped bottom card behind the `菜单` button (y > 565).
        if is_uncleared && out.target_tap.is_none() && cy <= 565.0 {
            let tap_y = (cy.round() as i32).clamp(145, 550);
            out.target_tap = Some((820, tap_y));
            out.target_label = title.text.trim().to_string();
        }
    }
    out
}

fn match_grand_duel_quest_detail(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &["助战选择", "队伍编成", "战斗结果", "获得的战利品", "与从者的牵绊"],
    ) || is_chaldea_gate_menu(boxes)
    {
        return None;
    }
    let is_grand_duel = contains_any(
        full_text,
        &["冠位戴冠战", "Grand Duel", "冠位钻研战", "冠位解放战"],
    );
    if !is_grand_duel {
        return None;
    }
    let right_panel = joined_text_in(boxes, 480.0, 100.0, 1245.0, 615.0);
    let has_card_cues = contains_any(
        &right_panel,
        &[
            "冠位钻研战",
            "钻研战",
            "冠位解放战",
            "冠位认定战",
            "通关次数",
            "通关后开放",
            "编制需符合要求",
            "AP",
        ],
    );
    if has_card_cues {
        let scan = scan_grand_duel_cards(boxes);
        return Some(OcrScreenHit::new(
            Screen::QuestDetail,
            scan.target_tap,
            "ocr_grand_duel_list",
        ));
    }
    None
}

/// Locate the `◀ 前往幕间物语` quick-return button at top-left below `关闭` (`x: 0..240, y: 90..200`)
/// shown when arriving at a Singularity spot via `前往故事的舞台` (Quick Link).
pub fn find_goto_interlude_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    find_box_in(
        boxes,
        0.0,
        90.0,
        245.0,
        205.0,
        &["前往幕间物语", "前往幕间", "幕间物语"],
    )
    .map(box_center)
}

/// True when `text` belongs to a locked/unreleased Interlude or Rank-Up card.
/// Explicitly allows campaign banners like `"开放条件缓和中! 剩余 12日"`.
fn is_locked_quest_card_text(text: &str) -> bool {
    let t = text.trim();
    if t.contains("开放条件缓和中") || t.contains("缓和中") {
        return false;
    }
    t.contains("后开放")
        || t.contains("开放条件")
        || t.contains("灵基再临")
        || t.contains("牵绊")
}

/// True when `text` belongs to a completed or Free Quest card rather than a playable Interlude/Rank-Up.
fn is_non_target_card_text(text: &str) -> bool {
    let t = text.trim();
    if t.contains("开放自由关卡") {
        return false;
    }
    t == "自由"
        || t == "自由关卡"
        || t.starts_with("自由关卡")
        || t.contains("已获取")
        || t == "完成"
        || t.contains("-完成-")
        || t.contains("已完成")
        || t.contains("主线关卡")
        || t == "主线"
        || t.to_ascii_lowercase().contains("main quest")
}

fn match_chaldea_gate_menu(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &["助战选择", "队伍编成", "开始任务", "战斗结果", "获得的战利品"],
    ) {
        return None;
    }
    if is_chaldea_gate_menu(boxes) {
        return Some(OcrScreenHit::new(
            Screen::ChaldeaGate,
            None,
            "ocr_chaldea_gate_menu",
        ));
    }
    None
}

/// Scan the right quest-card column (`x: 520..1230, y: 120..555`) top-to-bottom for the first
/// playable Interlude or Rank-Up card (skipping top-clipped slivers at `y < 120`, bottom
/// `菜单`-occluded cards at `y > 555`, locked `后开放` cards, and Free/Main/completed cards).
fn find_first_playable_chaldea_card(
    boxes: &[OcrBox],
    allow_quick_link: bool,
    require_non_free_spot_mode: bool,
) -> Option<(i32, i32)> {
    let mut anchors: Vec<&OcrBox> = boxes
        .iter()
        .filter(|b| {
            if !in_rect(b, 540.0, 120.0, 1225.0, 555.0) {
                return false;
            }
            let t = b.text.trim();
            // Skip yellow campaign ribbons (`消耗AP0! 举办期间 12日`, OCR typos like `举亦期间`,
            // split `消耗APO！` at x>900) so a clipped top card's bottom rim never acts as an anchor.
            if t.contains("期间")
                || t.contains("举办")
                || t.contains("剩余")
                || ((t.contains("消耗AP") || t.contains("消费AP"))
                    && (t.contains('!') || t.contains('！')))
            {
                return false;
            }
            let lower = t.to_ascii_lowercase();
            let is_quick = allow_quick_link
                && (t.contains("前往故事")
                    || t.contains("故事的舞")
                    || lower.contains("quick link")
                    || lower.contains("quicklink"));
            let is_quest_anchor = contains_any(
                t,
                &[
                    "消费AP",
                    "消耗AP",
                    "AP0",
                    "AP 0",
                    "APO",
                    "任务进行度",
                    "无战斗",
                    "强化关卡",
                    "幕间物语",
                ],
            ) || lower.contains("interlude")
                || lower.contains("strengthen")
                || (t.starts_with("AP") && t.chars().any(|c| c.is_ascii_digit()));
            is_quick || is_quest_anchor
        })
        .collect();
    anchors.sort_by(|a, b| a.cy().total_cmp(&b.cy()));

    for anchor in anchors {
        let ay = anchor.cy();
        // Inspect the owning card's vertical band (each FGO quest card is ~145px tall).
        let band_top = (ay - 75.0).max(95.0);
        let band_bot = (ay + 65.0).min(610.0);
        let card_boxes: Vec<&OcrBox> = boxes
            .iter()
            .filter(|b| in_rect(b, 520.0, band_top, 1230.0, band_bot))
            .collect();
        if card_boxes.iter().any(|b| is_locked_quest_card_text(&b.text)) {
            continue;
        }
        if card_boxes.iter().any(|b| is_non_target_card_text(&b.text)) {
            continue;
        }
        if require_non_free_spot_mode {
            // In a Singularity spot drawer, require positive evidence this card is an Interlude
            // or Rank-Up (or `新!` with `◀ 前往幕间物语` present) so we never tap an unlabeled
            // non-Interlude card by accident.
            let has_interlude_cue = card_boxes.iter().any(|b| {
                let t = b.text.trim();
                let lower = t.to_ascii_lowercase();
                lower.contains("interlude")
                    || lower.contains("strengthen")
                    || t.contains("幕间物语")
                    || t.contains("强化关卡")
                    || t.contains("新!")
                    || t.contains("新！")
                    || t.contains("开放条件缓和中")
            });
            if !has_interlude_cue && find_goto_interlude_button(boxes).is_none() {
                continue;
            }
        }
        let (ax, cy) = box_center(anchor);
        return Some((ax.clamp(700, 1060), cy.clamp(145, 535)));
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RankupList {
    Playable(i32),
    Done,
    Uncertain,
}

/// Infer the progress strip's center from text in the same row (1280×720).
/// Campaign ribbons sit below the strip and must never seed another row.
fn rankup_strip_y(b: &OcrBox) -> Option<i32> {
    if !in_rect(b, 760.0, 100.0, 1210.0, 620.0) {
        return None;
    }
    let t = b.text.trim();
    let offset = if t.contains("强化关卡") || is_locked_quest_card_text(t) {
        73
    } else if t.contains("推荐") {
        91
    } else if t.to_ascii_lowercase().contains("strengthen") {
        47
    } else if t.contains("任务进行度") {
        27
    } else if box_center(b).0 < 880 && t.starts_with("AP") && t.chars().any(|c| c.is_ascii_digit()) {
        0
    } else {
        return None;
    };
    let y = b.cy().round() as i32 + offset;
    (180..=612).contains(&y).then_some(y)
}

/// Compare the unprinted beige backing to the AP bar on the same strip.
/// Fixtures 07/12 have backing levels near 200/95. Require the local step
/// as well so flat backgrounds during slide-in cannot qualify as a card.
fn rankup_strip_lit(frame: &image::RgbImage, y: i32) -> Option<bool> {
    let (w, h) = frame.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let level = |x: u32| {
        let mut total = 0;
        for dy in -6..=6 {
            for dx in 0..20 {
                let p = frame.get_pixel((x + dx) * w / 1280, (y + dy) as u32 * h / 720);
                total += (u32::from(p[0]) + 2 * u32::from(p[1]) + u32::from(p[2])) / 4;
            }
        }
        total / (13 * 20)
    };
    let backing = level(1020);
    let bar = level(853);
    if backing < bar + 12 {
        None
    } else if backing >= 170 {
        Some(true)
    } else if backing <= 120 {
        Some(false)
    } else {
        None
    }
}

fn rankup_list(boxes: &[OcrBox], frame: Option<&image::RgbImage>) -> RankupList {
    if boxes.iter().any(|b| b.text.contains("没有相关任务")) {
        return RankupList::Done;
    }
    let mut strips: Vec<_> = boxes.iter().filter_map(rankup_strip_y).collect();
    strips.sort_unstable();
    let mut uncertain = strips.is_empty();
    let mut remaining = strips.as_slice();
    while let Some(&first) = remaining.first() {
        // A single row may yield several anchors. Resolve it once, including
        // the title above the AP anchor even when the prerequisite is split.
        let count = remaining.partition_point(|&y| y - first < 60);
        let y = remaining[count / 2];
        remaining = &remaining[count..];
        let mut row = boxes
            .iter()
            .filter(|b| in_rect(b, 620.0, (y - 102) as f64, 1230.0, (y + 35) as f64));
        if row
            .clone()
            .any(|b| is_locked_quest_card_text(&b.text) || is_non_target_card_text(&b.text))
        {
            continue;
        }
        let has_title = row.any(|b| b.text.contains("强化关卡"));
        match frame {
            Some(img) => match rankup_strip_lit(img, y) {
                Some(false) => continue,
                Some(true) => return RankupList::Playable(y - 32),
                None => uncertain = true,
            },
            None if has_title => return RankupList::Playable(y - 32),
            None => uncertain = true,
        }
    }
    if uncertain {
        RankupList::Uncertain
    } else {
        RankupList::Done
    }
}

fn match_chaldea_quest_detail(
    boxes: &[OcrBox],
    full_text: &str,
    rankup: Option<RankupList>,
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
    ) || is_chaldea_gate_menu(boxes)
        || is_main_record_list_header(boxes)
    {
        return None;
    }

    // 1. `幕间物语` list inside `迦勒底之门`: supports direct Interludes & `前往故事的舞台` Quick Links.
    if rankup.is_none() && is_interlude_list_header(boxes) {
        if let Some(tap) = find_first_playable_chaldea_card(boxes, true, false) {
            return Some(OcrScreenHit::new(
                Screen::QuestDetail,
                Some(tap),
                "ocr_interlude_list",
            ));
        }
        return None;
    }

    // 2. `强化任务` list inside `迦勒底之门`: flat list of Rank-Up quests.
    if let Some(list) = rankup {
        if let RankupList::Playable(y) = list {
            let tap = (900, y);
            return Some(OcrScreenHit::new(
                Screen::QuestDetail,
                Some(tap),
                "ocr_rankup_list",
            ));
        }
        return None;
    }

    // 3. Singularity spot drawer reached via `前往故事的舞台` Quick Link (has top-left `关闭`).
    let has_close = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭"]).is_some();
    if has_close && !full_text.contains("管理室") {
        if let Some(tap) = find_first_playable_chaldea_card(boxes, false, true) {
            return Some(OcrScreenHit::new(
                Screen::QuestDetail,
                Some(tap),
                "ocr_chaldea_spot_interlude",
            ));
        }
    }
    None
}

fn match_chaldea_empty_spot(
    boxes: &[OcrBox],
    full_text: &str,
    rankup: Option<RankupList>,
) -> Option<OcrScreenHit> {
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
    ) || is_chaldea_gate_menu(boxes)
    {
        return None;
    }

    let close_pos = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭"]).map(box_center)?;

    // 1. `主线记录` sub-menu accidentally landed on when exiting a Singularity -> close back to Home.
    if is_main_record_list_header(boxes) {
        return Some(OcrScreenHit::new(
            Screen::EmptySpot,
            Some(close_pos),
            "ocr_main_record_close",
        ));
    }

    // 2. `幕间物语` list with no playable cards left (only locked `后开放` cards or empty).
    if rankup.is_none() && is_interlude_list_header(boxes) {
        if find_first_playable_chaldea_card(boxes, true, false).is_none() {
            return Some(OcrScreenHit::new(
                Screen::EmptySpot,
                Some(close_pos),
                "ocr_interlude_list_done",
            ));
        }
        return None;
    }

    // 3. `强化任务` list with no playable cards left.
    if let Some(list) = rankup {
        if list == RankupList::Done {
            return Some(OcrScreenHit::new(
                Screen::EmptySpot,
                Some(close_pos),
                "ocr_rankup_list_done",
            ));
        }
        return None;
    }

    // 4. Singularity spot drawer with no playable Interlude/Rank-Up left -> prefer `◀ 前往幕间物语`!
    if find_first_playable_chaldea_card(boxes, false, true).is_none() {
        let bottom_hud = joined_text_in(boxes, 0.0, 520.0, 700.0, 720.0);
        let has_drawer_cue = find_goto_interlude_button(boxes).is_some()
            || full_text.contains("没有相关任务")
            || contains_any(
                full_text,
                &["自由关卡", "后开放", "开放条件", "已获取", "-完成-"],
            )
            || contains_any(
                &bottom_hud,
                &["行动力", "等级", "等級", "完全回复", "距离下一次"],
            );
        if has_drawer_cue {
            let tap = find_goto_interlude_button(boxes).unwrap_or(close_pos);
            let reason = if find_goto_interlude_button(boxes).is_some() {
                "ocr_chaldea_spot_goto_interlude"
            } else {
                "ocr_chaldea_spot_close"
            };
            return Some(OcrScreenHit::new(Screen::EmptySpot, Some(tap), reason));
        }
    }
    None
}

/// OCR-first `StoryMap` detection for `ChaldeaGate` mode: catches Singularity maps returned to
/// after clearing a Quick-Linked Interlude even when the top-left button reads `返回` (instead of
/// `管理室`) or shows `◀ 前往幕间物语`.
fn match_chaldea_story_map(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &[
            "助战选择",
            "队伍编成",
            "开始任务",
            "战斗结果",
            "获得的战利品",
            "与从者的牵绊",
            "通知",
        ],
    ) || is_chaldea_gate_menu(boxes)
        || is_interlude_list_header(boxes)
        || is_rankup_list_header(boxes)
        || is_main_record_list_header(boxes)
    {
        return None;
    }
    // Spot drawers have top-left `关闭`; pure maps have `管理室` or `返回` (and optionally `前往幕间物语`).
    if find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["关闭"]).is_some() {
        return None;
    }
    if let Some(goto_pos) = find_goto_interlude_button(boxes) {
        return Some(OcrScreenHit::new(
            Screen::StoryMap,
            Some(goto_pos),
            "ocr_chaldea_map_goto_interlude",
        ));
    }
    let exit_btn =
        find_box_in(boxes, 0.0, 0.0, 260.0, 110.0, &["管理室", "理室", "返回"]).map(box_center)?;
    let bottom_hud = joined_text_in(boxes, 0.0, 520.0, 700.0, 720.0);
    let has_map_hud = contains_any(
        &bottom_hud,
        &["行动力", "等级", "等級", "完全回复", "距离下一次"],
    );
    if has_map_hud || contains_any(full_text, &["特异点", "异闻带", "奏章", "亚种"]) {
        return Some(OcrScreenHit::new(
            Screen::StoryMap,
            Some(exit_btn),
            "ocr_chaldea_map_exit",
        ));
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

        // Never hijack the actual Master Mission menu screen as Result; close it via top-left 返回/关闭.
        let mission_menu = vec![
            b("返回", 40.0, 20.0, 120.0, 60.0),
            b("御主任务", 500.0, 20.0, 640.0, 60.0),
            b("周常", 200.0, 100.0, 280.0, 140.0),
            b("全部领取", 1050.0, 100.0, 1200.0, 140.0),
        ];
        assert!(classify_ocr_boxes(&mission_menu, &[Screen::Result]).is_none());
        let menu_close = classify_ocr_boxes(&mission_menu, SCREEN_PRIORITY).unwrap();
        assert_eq!(menu_close.screen, Screen::Dialog);
        assert_eq!(menu_close.reason, "ocr_dialog_master_mission_close");
        assert_eq!(menu_close.tap, Some((80, 40)));

        // Regression from live log [T1725..T2973]: CN Master Mission menu uses `统一领取` + top-left `关闭`.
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
        assert_eq!(cn_menu_close.screen, Screen::Dialog);
        assert_eq!(cn_menu_close.reason, "ocr_dialog_master_mission_close");
        assert_eq!(cn_menu_close.tap, Some((100, 45)));

        // If a centered Mission Detail popup (`关闭` at (639, 512)) is open over the Master Mission menu,
        // close the centered popup first (`ocr_dialog_close_btn`), then the next frame exits the menu.
        let mut cn_mission_with_popup = cn_mission_menu.clone();
        cn_mission_with_popup.push(b("关闭", 590.0, 492.0, 688.0, 532.0));
        let popup_close = classify_ocr_boxes(&cn_mission_with_popup, SCREEN_PRIORITY).unwrap();
        assert_eq!(popup_close.screen, Screen::Dialog);
        assert_eq!(popup_close.reason, "ocr_dialog_close_btn");
        assert_eq!(popup_close.tap, Some((639, 512)));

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

        let reward = [b("请点击游戏界面", 500., 665., 780., 706.)];
        assert_eq!(classify_ocr_boxes(&reward, SCREEN_PRIORITY).unwrap().reason, "ocr_result_card");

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
    fn solomon_band_of_light_card_never_misclassifies_as_empty_spot_when_progress_label_missed() {
        // Reproduces live screenshot of `第11节 光带玉座` where `推荐`/`等级90` split across lines,
        // `消耗`/`AP 0` split with `失败时无消耗`, and OCR misses tiny `任务进行度`.
        let boxes = vec![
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
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_quest_detail");
        assert!(classify_ocr_boxes(&boxes, &[Screen::EmptySpot]).is_none());
    }

    #[test]
    fn classifies_pre_battle_formation_start_quest_modal_with_kaishi_button() {
        // Reproduces live Solomon `第11节 光带玉座` modal:
        // "该关卡 / 将在战斗前进行编队。 / 是否开始关卡？" with `取消` + `开始`.
        let boxes = vec![
            b("关闭", 68.0, 24.0, 148.0, 64.0),
            b("该关卡", 585.0, 290.0, 695.0, 325.0),
            b("将在战斗前进行编队。", 480.0, 325.0, 800.0, 365.0),
            b("是否开始关卡？", 525.0, 385.0, 755.0, 425.0),
            b("取消", 340.0, 535.0, 520.0, 585.0),
            b("开始", 740.0, 535.0, 930.0, 585.0),
            b("行动力 18/131", 210.0, 660.0, 340.0, 690.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_yes");
        assert_eq!(hit.tap, Some((835, 560)));
        assert!(classify_ocr_boxes(&boxes, &[Screen::EmptySpot]).is_none());

        // Even if OCR misses `取消`, semantic fallback still taps `开始`.
        let boxes_no_cancel: Vec<OcrBox> = boxes.into_iter().filter(|x| x.text != "取消").collect();
        let hit2 = classify_ocr_boxes(&boxes_no_cancel, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_start_quest");
        assert_eq!(hit2.tap, Some((835, 560)));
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
    fn closes_servant_profile_detail_overlay_via_top_left_close() {
        // Reproduces post-Solomon profile unlock overlay (`所罗门` / `资料` / `个人资料 1` + top-left `◀关闭`).
        let boxes = vec![
            b("◀关闭", 12.0, 16.0, 78.0, 74.0),
            b("所罗门", 1100.0, 15.0, 1255.0, 62.0),
            b("资料", 730.0, 105.0, 820.0, 150.0),
            b("个人资料 1", 520.0, 195.0, 660.0, 225.0),
            b("攻击力", 95.0, 645.0, 175.0, 675.0),
            b("生命值", 390.0, 645.0, 470.0, 675.0),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_servant_profile_close");
        assert_eq!(hit.tap, Some((45, 45)));

        // Even if top-left `关闭` is missed by OCR, fallback still taps (45, 45).
        let boxes_no_close: Vec<OcrBox> = boxes.into_iter().filter(|x| !x.text.contains("关闭")).collect();
        let hit2 = classify_ocr_boxes(&boxes_no_close, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_servant_profile_close");
        assert_eq!(hit2.tap, Some((45, 45)));
    }

    #[test]
    fn classifies_story_dialogue_choice_when_dimmed_skip_is_missed() {
        // Exact regression from artifacts/regression/1796400458_unknown/ocr_boxes.json
        // (Lostbelt No.1 19/26 choice screen where dimmed top-right `跳过` was missed by OCR).
        let boxes = vec![
            b("我想帮忙采伐林木。", 481.24, 189.96, 789.09, 242.76),
            b("我想帮忙挖掘隧迫。", 481.18, 315.90, 789.04, 368.76),
        ];
        let hit = classify_ocr_boxes(&boxes, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit.screen, Screen::Story);
        assert_eq!(hit.reason, "ocr_story_choice");
        assert_eq!(hit.tap, Some((635, 216)));

        // Even if top-right `跳过` IS read alongside the choice bars, still tap choice #1 directly.
        let mut with_skip = boxes.clone();
        with_skip.push(b("跳过", 1160.0, 20.0, 1240.0, 58.0));
        let hit2 = classify_ocr_boxes(&with_skip, SCREEN_PRIORITY).unwrap();
        assert_eq!(hit2.screen, Screen::Story);
        assert_eq!(hit2.reason, "ocr_story_choice");
        assert_eq!(hit2.tap, Some((635, 216)));

        // Must never misclassify a generic two-line notice with `关闭`/`任务完成`.
        let notice = vec![
            b("任务完成", 540.0, 200.0, 740.0, 240.0),
            b("获得报酬", 540.0, 320.0, 740.0, 360.0),
        ];
        assert_ne!(
            classify_ocr_boxes(&notice, SCREEN_PRIORITY).map(|h| h.reason),
            Some("ocr_story_choice")
        );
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

        let mut with_net_modal = boxes;
        with_net_modal.push(b("通信失败", 520.0, 260.0, 760.0, 310.0));
        with_net_modal.push(b("重试", 780.0, 530.0, 880.0, 580.0));
        let net_hit = classify_ocr_boxes(&with_net_modal, SCREEN_PRIORITY).unwrap();
        assert_eq!(net_hit.screen, Screen::Network);
    }

    #[test]
    fn chaldea_gate_menu_not_hijacked_by_top_trial_quest_or_daily_banner() {
        // Real live capture layout (`screen_23_chaldea_gate_inside.png`):
        // top event Trial Quest (`AP 0`, `推荐等级70`, `任务进行度`), `每日任务` banner,
        // `幕间物语` banner, top-left `关闭`, bottom-left Master Mission `完成 0/12`.
        let boxes = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("迦勒底之门", 980.0, 12.0, 1265.0, 68.0),
            b("Chaldea Gate", 1005.0, 64.0, 1250.0, 90.0),
            b("魔术师测试关卡", 780.0, 125.0, 980.0, 155.0),
            b("推荐等级70", 1120.0, 120.0, 1185.0, 165.0),
            b("AP 0", 780.0, 195.0, 840.0, 225.0),
            b("任务进行度", 920.0, 175.0, 1020.0, 195.0),
            b("每日任务", 920.0, 355.0, 1110.0, 415.0),
            b("幕间物语", 815.0, 520.0, 995.0, 585.0),
            b("完成 0/12", 495.0, 595.0, 575.0, 620.0),
        ];
        let hit = classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .expect("must classify ChaldeaGate");
        assert_eq!(hit.screen, Screen::ChaldeaGate);
        assert_eq!(hit.reason, "ocr_chaldea_gate_menu");
    }

    #[test]
    fn interlude_list_picks_quick_link_and_skips_top_clipped_or_locked_cards() {
        // Real live layout after returning via `◀ 前往幕间物语` (`screen_31`):
        // card 1 (`圣剑觉醒`) is scrolled halfway off-screen at y<120; card 2 (`Alter的系谱`)
        // is a clean Quick Link card in the middle safe band.
        let boxes = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("幕间物语", 1045.0, 12.0, 1265.0, 68.0),
            b("Interlude", 1070.0, 65.0, 1250.0, 90.0),
            b("AP 0", 780.0, 82.0, 840.0, 108.0), // clipped top sliver
            b("Alter的系谱", 780.0, 195.0, 920.0, 225.0),
            b("前往故事的舞台", 795.0, 255.0, 1040.0, 295.0),
            b("消耗AP0! 举办期间 12日", 940.0, 305.0, 1210.0, 330.0),
        ];
        let hit = classify_ocr_boxes_for_mode(&boxes, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .expect("must pick Quick Link card");
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_interlude_list");
        let (tx, ty) = hit.tap.expect("tap coords");
        assert!((700..=1060).contains(&tx));
        assert!((240..=300).contains(&ty), "should tap Alter Quick Link, not clipped card 1: {ty}");

        // Locked-only Interlude list (`后开放` / `灵基再临` / `牵绊`) -> `EmptySpot` done.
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

    #[test]
    fn rankup_list_picks_playable_and_marks_done_when_empty_or_locked() {
        let playable = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("强化任务", 1045.0, 12.0, 1265.0, 68.0),
            b("Rank up Quest", 980.0, 65.0, 1250.0, 90.0),
            b("强化关卡 诸葛孔明", 770.0, 130.0, 1020.0, 160.0),
            b("Strengthen Quest", 775.0, 162.0, 980.0, 182.0),
            b("AP 0", 780.0, 195.0, 840.0, 225.0),
        ];
        let hit = classify_ocr_boxes_for_mode(&playable, SCREEN_PRIORITY, QuestNavMode::ChaldeaGate)
            .expect("must pick playable rank-up");
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_rankup_list");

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
    fn chaldea_spot_drawer_allows_relaxed_interlude_and_returns_via_goto_interlude_when_only_free_left()
    {
        // Real Quick-Linked Fuyuki drawer (`screen_30_quicklink.png`) with `开放条件缓和中! 剩余 12日`
        // campaign banner on a playable Interlude above a completed Free Quest.
        let playable_spot = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("前往幕间物语", 45.0, 112.0, 175.0, 154.0),
            b("燃烧污染都市 冬木", 910.0, 12.0, 1265.0, 56.0),
            b("Alter的系谱", 780.0, 130.0, 920.0, 160.0),
            b("Interlude", 780.0, 162.0, 910.0, 180.0),
            b("AP 0", 780.0, 195.0, 845.0, 225.0),
            b("开放条件缓和中! 剩余 12日", 930.0, 232.0, 1215.0, 258.0),
            b("自由关卡", 660.0, 480.0, 760.0, 565.0),
            b("-完成-", 660.0, 575.0, 760.0, 600.0),
            b("已获取", 1110.0, 535.0, 1185.0, 570.0),
        ];
        let hit = classify_ocr_boxes_for_mode(
            &playable_spot,
            SCREEN_PRIORITY,
            QuestNavMode::ChaldeaGate,
        )
        .expect("relaxed Interlude must be playable in ChaldeaGate mode");
        assert_eq!(hit.screen, Screen::QuestDetail);
        assert_eq!(hit.reason, "ocr_chaldea_spot_interlude");

        // MainStory mode MUST still reject this exact same spot as `EmptySpot`!
        let main_hit = classify_ocr_boxes(&playable_spot, SCREEN_PRIORITY)
            .expect("MainStory mode must still reject Interlude-only spot");
        assert_eq!(main_hit.screen, Screen::EmptySpot);
        assert_eq!(main_hit.reason, "ocr_empty_spot_only_free_quest");

        // Once Interludes are cleared and only completed Free Quest remains, tap `前往幕间物语`.
        let free_only_spot = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("前往幕间物语", 45.0, 112.0, 175.0, 154.0),
            b("燃烧污染都市 冬木", 910.0, 12.0, 1265.0, 56.0),
            b("自由关卡", 660.0, 135.0, 760.0, 220.0),
            b("大空洞", 780.0, 135.0, 870.0, 165.0),
            b("AP 7", 780.0, 195.0, 845.0, 225.0),
            b("-完成-", 660.0, 235.0, 760.0, 260.0),
            b("已获取", 1110.0, 195.0, 1185.0, 230.0),
        ];
        let ret_hit = classify_ocr_boxes_for_mode(
            &free_only_spot,
            SCREEN_PRIORITY,
            QuestNavMode::ChaldeaGate,
        )
        .expect("cleared spot should jump back to Interlude list");
        assert_eq!(ret_hit.screen, Screen::EmptySpot);
        assert_eq!(ret_hit.reason, "ocr_chaldea_spot_goto_interlude");
        assert_eq!(ret_hit.tap, Some((110, 133)));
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
        if !dir.is_dir() {
            return;
        }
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

            let img = image::open(sample.frame_path()).expect("open frame.png").to_rgb8();
            let live_boxes = crate::vision_ocr::ocr_image_logical(&img);
            if !live_boxes.is_empty() {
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
    fn friend_limit_translucent_overlay_yields_to_dialog_close_instead_of_friend_request() {
        // Reproduces SAK-32 real screenshot: translucent "呆毛王的呆毛的好友数已达上限。" modal
        // stacked over the dimmed "是否向提供支援的玩家发送好友申请？" prompt.
        let translucent_full = vec![
            b("是否向提供支援的玩家", 460.0, 210.0, 820.0, 245.0),
            b("发送好友申请？", 515.0, 248.0, 765.0, 282.0),
            b("呆毛王的呆毛的好友数", 440.0, 315.0, 840.0, 355.0),
            b("已达上限。", 550.0, 355.0, 730.0, 392.0),
            b("关闭", 575.0, 535.0, 705.0, 585.0),
            b("结束", 295.0, 598.0, 363.0, 634.0),
            b("申请好友", 880.0, 598.0, 1020.0, 634.0),
        ];
        for nav_mode in [QuestNavMode::MainStory, QuestNavMode::ChaldeaGate] {
            let hit = classify_ocr_boxes_for_mode(&translucent_full, SCREEN_PRIORITY, nav_mode)
                .expect("must classify translucent friend-limit modal");
            assert_eq!(hit.screen, Screen::Dialog, "mode={nav_mode:?} hit={hit:?}");
            assert_eq!(hit.reason, "ocr_dialog_close_btn");
            assert_eq!(hit.tap, Some((640, 560)));
        }

        // Degraded OCR where centered `关闭` text is missed: semantic fallback still wins over FriendRequest!
        let degraded_no_close_text = vec![
            b("是否向提供支援的玩家发送好友申请？", 440.0, 215.0, 840.0, 275.0),
            b("呆毛王的呆毛的好友数", 440.0, 315.0, 840.0, 355.0),
            b("已达上限。", 550.0, 355.0, 730.0, 392.0),
            b("结束", 295.0, 598.0, 363.0, 634.0),
        ];
        let hit2 = classify_ocr_boxes_for_mode(
            &degraded_no_close_text,
            SCREEN_PRIORITY,
            QuestNavMode::ChaldeaGate,
        )
        .expect("must classify degraded friend-limit modal");
        assert_eq!(hit2.screen, Screen::Dialog);
        assert_eq!(hit2.reason, "ocr_dialog_friend_limit");
        assert_eq!(hit2.tap, Some((640, 560)));

        // Plain FriendRequest (once foreground `关闭` modal is dismissed) still declines cleanly!
        let plain_friend_req = vec![
            b("是否向提供支援的玩家发送好友申请？", 440.0, 215.0, 840.0, 275.0),
            b("结束", 295.0, 598.0, 363.0, 634.0),
            b("申请好友", 880.0, 598.0, 1020.0, 634.0),
        ];
        let hit3 = classify_ocr_boxes_for_mode(
            &plain_friend_req,
            SCREEN_PRIORITY,
            QuestNavMode::ChaldeaGate,
        )
        .expect("plain FriendRequest must still classify cleanly");
        assert_eq!(hit3.screen, Screen::FriendRequest);
        assert_eq!(hit3.reason, "ocr_friend_request");
        assert_eq!(hit3.tap, Some((329, 616)));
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
    }

    #[test]
    fn fullscreen_servant_card_preview_recovers_via_screen_graph_and_rejects_negatives() {
        let pack_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/regression/1796922392_unknown");
        let card_boxes = if pack_dir.is_dir() {
            let sample = crate::regression_pack::load_regression_pack(&pack_dir)
                .expect("load 1796922392_unknown pack");
            let img = image::open(sample.frame_path())
                .expect("open 1796922392_unknown/frame.png")
                .to_rgb8();
            let live_boxes = crate::vision_ocr::ocr_image_logical(&img);
            if !live_boxes.is_empty() {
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

        // Centered [T383] daily mission completion popup must still match `ocr_dialog_daily_mission`.
        let daily_mission_popup = vec![
            b("关闭", 40.0, 20.0, 150.0, 64.0),
            b("每日任务", 420.0, 230.0, 560.0, 270.0),
            b("获得", 600.0, 290.0, 680.0, 330.0),
            b("一完成一", 540.0, 340.0, 680.0, 380.0),
        ];
        let popup_hit = classify_ocr_boxes_for_mode(
            &daily_mission_popup,
            SCREEN_PRIORITY,
            QuestNavMode::FreeFarm,
        )
        .expect("centered daily mission popup must still classify as Dialog");
        assert_eq!(popup_hit.screen, Screen::Dialog);
        assert_eq!(popup_hit.reason, "ocr_dialog_daily_mission");
        assert_eq!(popup_hit.tap, Some((841, 563)));
    }

    #[test]
    fn friend_request_inline_red_warning_and_top_left_count_declines_instead_of_friend_limit_modal() {
        // Regression for live screenshot where `FriendRequest` shows top-left `好友数 0/106` and
        // center inline red warning `对方收到的好友申请数已达上限` with NO centered `关闭` modal.
        let boxes = vec![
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
                &boxes,
                state.allowed_screens(),
                QuestNavMode::FreeFarm,
                state,
            )
            .expect("must classify as FriendRequest and tap 结束");
            assert_eq!(hit.screen, Screen::FriendRequest, "state={state:?}");
            assert_eq!(hit.reason, "ocr_friend_request");
            assert_eq!(hit.tap, Some((330, 615)));
        }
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
        assert_eq!(find_farm_quest_card_in_ocr(&live_boxes, ""), None);
        assert_eq!(scan_done.target_tap, None);
        assert!(!scan_done.has_locked_progression);
    }

    #[test]
    fn formation_class_restriction_modal_closes_instead_of_looping_start_quest() {
        let boxes = vec![
            b("队伍确认", 1040.0, 18.0, 1245.0, 68.0),
            b("编制限制", 560.0, 160.0, 720.0, 205.0),
            b("在本关卡中，", 530.0, 325.0, 750.0, 360.0),
            b("只有[魔术师]职阶", 490.0, 360.0, 790.0, 395.0),
            b("可以编队。", 545.0, 395.0, 735.0, 430.0),
            b("关闭", 575.0, 535.0, 705.0, 585.0),
            b("队伍编成", 350.0, 635.0, 435.0, 695.0),
            b("开始任务", 1090.0, 635.0, 1250.0, 695.0),
        ];
        let hit = classify_ocr_boxes_in_state(
            &boxes,
            FlowState::FormingParty.allowed_screens(),
            QuestNavMode::GrandDuel,
            FlowState::FormingParty,
        )
        .expect("must detect Formation 编制限制 modal");
        assert_eq!(hit.screen, Screen::Dialog);
        assert_eq!(hit.reason, "ocr_dialog_formation_restriction");
        assert_eq!(hit.tap, Some((640, 560)));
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
}
