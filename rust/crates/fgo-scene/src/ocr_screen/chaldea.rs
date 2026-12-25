//! Chaldea Gate, Free Farm, and Grand Duel OCR classifiers.

use super::*;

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

/// For capped orders, require the exact title and one readable AP value on the
/// same card. Reject clipped cards, ambiguous rows and generic keyword matches.
pub fn verified_farm_card(boxes: &[OcrBox], title: &str, max_ap: u32) -> Option<(i32, i32)> {
    let normalize = |s: &str| s.split_whitespace().collect::<String>();
    let expected = normalize(title);
    if expected.is_empty() {
        return None;
    }
    let mut matches = boxes
        .iter()
        .filter(|b| in_rect(b, 500., 95., 1245., 600.) && normalize(&b.text) == expected);
    let row = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let band: Vec<_> = boxes
        .iter()
        .filter(|b| in_rect(b, 500., row.cy(), 1245., (row.cy() + 115.).min(600.)))
        .collect();
    if band.iter().any(|b| is_locked_quest_card_text(&b.text)) {
        return None;
    }
    let mut costs = band.iter().filter_map(|b| {
        let raw = normalize(&b.text);
        let cost = raw.strip_prefix("AP")?.parse::<u32>().ok()?;
        Some((cost, b.cy()))
    });
    let (cost, cy) = costs.next()?;
    if costs.next().is_some() || cost > max_ap {
        return None;
    }
    Some((880, ((cy + row.cy()) * 0.5).round() as i32))
}

/// Locate a specific quest card in FGO's right-side quest list (`x: 500..1240, y: 95..600`) for
/// `QuestNavMode::FreeFarm` (Event Quests, Free Quests, Daily Quests).
/// - When `keyword` is non-empty, matches cards whose vertical band (`±85px`) contains all
///   whitespace-separated tokens (case-insensitive, space-tolerant, e.g. `"90++"`,
///   `"最终物资补给作战 V"`, or `"补给作战 90++"`).
/// - When `keyword` is empty, requires a unique visible last-run marker on an unlocked row.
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
            let band_top = (cy - f64::from(FARM_CARD_BAND_RADIUS)).max(90.0);
            let band_bot = (cy + f64::from(FARM_CARD_BAND_RADIUS)).min(615.0);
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
        || right_boxes.iter().any(|b| {
            (b.cy() - last.cy()).abs() < f64::from(FARM_CARD_BAND_RADIUS)
                && is_locked_quest_card_text(&b.text)
        })
    {
        return None;
    }
    let (cx, cy) = box_center(last);
    Some((cx.clamp(720, 1060), (cy + 40).clamp(145, 535)))
}

pub(super) fn match_free_farm_quest_detail(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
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

pub(super) fn match_free_farm_empty_spot(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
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

pub(super) fn match_grand_duel_quest_detail(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrandDuelHubAction {
    Enter((i32, i32)),
    TapCard((i32, i32)),
    ScrollCarousel,
}

fn alpha_lower(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn parse_duel_hub_class(keyword: &str) -> Option<(&'static str, &'static str)> {
    let lower = alpha_lower(keyword);
    const CLASSES: &[(&str, &str)] = &[
        ("saber", "剑士"),
        ("archer", "弓兵"),
        ("lancer", "枪兵"),
        ("rider", "骑兵"),
        ("caster", "魔术师"),
        ("assassin", "暗匿者"),
        ("berserker", "狂战士"),
        ("extra", "特殊"),
    ];
    CLASSES
        .iter()
        .copied()
        .find(|(en, zh)| lower.contains(en) || keyword.contains(zh))
}

fn find_grand_duel_hub_enter(boxes: &[OcrBox]) -> Option<(i32, i32)> {
    boxes.iter().find_map(|b| {
        if !in_rect(b, 860.0, 470.0, 1210.0, 625.0) {
            return None;
        }
        let t = b.text.trim();
        let a = alpha_lower(t);
        if t == "挑战" || a.contains("entertheduel") || a == "duel" {
            Some(box_center(b))
        } else {
            None
        }
    })
}

/// Match the `冠位戴冠战` class-carousel hub screen (` 返回` + top-right `冠位戴冠战` + bottom-right `挑战`).
pub(super) fn match_grand_duel_hub(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
    if contains_any(
        full_text,
        &[
            "助战选择",
            "队伍编成",
            "战斗结果",
            "获得的战利品",
            "与从者的牵绊",
            "冠位钻研战",
            "冠位解放战",
            "冠位认定战",
        ],
    ) || is_chaldea_gate_menu(boxes)
    {
        return None;
    }
    let has_back = find_exact_button(boxes, 0.0, 0.0, 240.0, 100.0, &["返回"]).is_some();
    let hdr = top_right_header_text(boxes);
    let has_header = hdr.contains("冠位戴冠") || alpha_lower(&hdr).contains("grandduel");
    let enter_tap = find_grand_duel_hub_enter(boxes)?;
    if has_back && has_header {
        return Some(OcrScreenHit::new(
            Screen::QuestDetail,
            Some(enter_tap),
            "ocr_grand_duel_hub",
        ));
    }
    None
}

/// Decide whether to enter the selected Grand Duel class, tap a visible sibling card on the
/// left carousel, or scroll the carousel when `keyword` specifies a different class.
pub fn grand_duel_hub_class_action(boxes: &[OcrBox], keyword: &str) -> GrandDuelHubAction {
    let enter = find_grand_duel_hub_enter(boxes).unwrap_or((1015, 570));
    let Some((en, zh)) = parse_duel_hub_class(keyword) else {
        return GrandDuelHubAction::Enter(enter);
    };
    let matches_band = |y0: f64, y1: f64| -> bool {
        let band_text = joined_text_in(boxes, 20.0, y0, 460.0, y1);
        alpha_lower(&band_text).contains(en) || band_text.contains(zh)
    };
    if matches_band(270.0, 445.0) {
        return GrandDuelHubAction::Enter(enter);
    }
    if matches_band(120.0, 269.0) {
        return GrandDuelHubAction::TapCard((245, 200));
    }
    if matches_band(446.0, 610.0) {
        return GrandDuelHubAction::TapCard((245, 525));
    }
    GrandDuelHubAction::ScrollCarousel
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

pub(super) fn match_chaldea_gate_menu(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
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
pub(super) enum RankupList {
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
pub(super) fn rankup_strip_lit(frame: &image::RgbImage, y: i32) -> Option<bool> {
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

pub(super) fn rankup_list(boxes: &[OcrBox], frame: Option<&image::RgbImage>) -> RankupList {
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

pub(super) fn match_chaldea_quest_detail(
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

pub(super) fn match_chaldea_empty_spot(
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
pub(super) fn match_chaldea_story_map(boxes: &[OcrBox], full_text: &str) -> Option<OcrScreenHit> {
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
