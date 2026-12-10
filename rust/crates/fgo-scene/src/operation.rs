//! Composable `Operation` primitives (`OperationRoundResult`, `OperationGuard`,
//! `GotoScreenOp`, `ApRecoveryOp`) inspired by `ZenlessZoneZero-OneDragon`.
//!
//! Replaces scattered manual retry/cooldown counters with explicit bounded-retry
//! sub-operations that compose cleanly inside `SceneRunner` and `TaskPipeline`.

use fgo_device::DeviceIo;
use image::RgbImage;
use serde::{Deserialize, Serialize};

use crate::screen_graph::{NavScreen, ScreenGraph, classify_nav_screen};
use crate::vision_ocr::OcrBox;

/// Fast subsampled full-frame mean absolute RGB difference (0..=255) for dynamic cutscene /
/// transition motion detection (`SAK-21`). Samples ~64×36 points in <20µs on 1280×720 frames.
pub fn frame_mean_abs_diff(a: &RgbImage, b: &RgbImage) -> f64 {
    if a.dimensions() != b.dimensions() {
        return 255.0;
    }
    let (fw, fh) = a.dimensions();
    if fw == 0 || fh == 0 {
        return 0.0;
    }
    let sx = (fw / 64).max(1) as usize;
    let sy = (fh / 36).max(1) as usize;
    let mut sum = 0.0f64;
    let mut cnt = 0usize;
    for y in (0..fh).step_by(sy) {
        for x in (0..fw).step_by(sx) {
            let pa = a.get_pixel(x, y).0;
            let pb = b.get_pixel(x, y).0;
            sum += (pa[0].abs_diff(pb[0]) as f64
                + pa[1].abs_diff(pb[1]) as f64
                + pa[2].abs_diff(pb[2]) as f64)
                / 3.0;
            cnt += 1;
        }
    }
    if cnt == 0 {
        0.0
    } else {
        sum / cnt as f64
    }
}

/// Returns `true` when Vision OCR shows an active FGO network/loading indicator.
pub fn has_loading_indicator(boxes: &[OcrBox]) -> bool {
    boxes.iter().any(|b| {
        let t = b.text.trim();
        [
            "Connecting",
            "CONNECTING",
            "Now Loading",
            "NOW LOADING",
            "Loading",
            "通信中",
            "连接中",
            "读取中",
            "数据读取",
        ]
        .iter()
        .any(|kw| t.contains(kw))
    })
}

fn ocr_snippet(boxes: &[OcrBox]) -> String {
    let parts: Vec<&str> = boxes
        .iter()
        .map(|b| b.text.trim())
        .filter(|t| !t.is_empty())
        .take(4)
        .collect();
    parts.join("|")
}

/// Uniform outcome returned by one tick/round of any sub-operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationRoundResult {
    /// Sub-operation finished its goal (or completed a single discrete transition).
    Success {
        status: &'static str,
        tap: Option<(i32, i32)>,
        detail: String,
    },
    /// Action dispatched or condition not yet met; keep polling until retry limit.
    Retry {
        wait_ms: u64,
        tap: Option<(i32, i32)>,
        detail: String,
    },
    /// Cooldown or animation transition in progress; do not count against retries.
    Wait { wait_ms: u64, detail: String },
    /// Unrecoverable error or retry budget exhausted.
    Fail { reason: String },
}

/// Reusable bounded-retry + tap-cooldown guard shared across sub-operations.
#[derive(Debug, Clone)]
pub struct OperationGuard {
    max_retries: u32,
    retry_count: u32,
    cooldown_ticks: u32,
    cooldown_left: u32,
}

impl OperationGuard {
    pub fn new(max_retries: u32, cooldown_ticks: u32) -> Self {
        Self {
            max_retries: max_retries.max(1),
            retry_count: 0,
            cooldown_ticks,
            cooldown_left: 0,
        }
    }

    pub fn retry_count(&self) -> u32 {
        self.retry_count
    }

    pub fn max_retries(&self) -> u32 {
        self.max_retries
    }

    /// Returns `true` while cooldown ticks remain (caller may skip heavy OCR before ticking).
    pub fn in_cooldown(&self) -> bool {
        self.cooldown_left > 0
    }

    /// Decrements cooldown if active; returns `true` when this tick should wait.
    pub fn tick_cooldown(&mut self) -> bool {
        if self.cooldown_left > 0 {
            self.cooldown_left -= 1;
            true
        } else {
            false
        }
    }

    pub fn trigger_cooldown(&mut self) {
        self.cooldown_left = self.cooldown_ticks;
    }

    /// Record one retry attempt; returns `Err` when `max_retries` is exceeded.
    pub fn record_retry(&mut self, op_name: &str) -> Result<u32, String> {
        self.retry_count += 1;
        if self.retry_count > self.max_retries {
            Err(format!("{op_name}_retry_limit({})", self.max_retries))
        } else {
            Ok(self.retry_count)
        }
    }

    pub fn reset(&mut self) {
        self.retry_count = 0;
        self.cooldown_left = 0;
    }
}

/// Navigates from the currently recognized `NavScreen` to `target` using `ScreenGraph` BFS.
/// Uses dynamic motion- & loading-aware waiting (`SAK-21`): active transitions (`frame_diff >= 2.0`)
/// or network loading (`Connecting`/`通信中`) hold the static unknown-screen budget instead of
/// tripping a fixed tick timeout, bounded by a generous total safety cap.
#[derive(Debug, Clone)]
pub struct GotoScreenOp {
    graph: ScreenGraph,
    target: NavScreen,
    guard: OperationGuard,
    unknown_ticks: u32,
    total_unknown_ticks: u32,
    max_unknown_ticks: u32,
    max_total_unknown_ticks: u32,
    prev_unknown_frame: Option<RgbImage>,
}

impl GotoScreenOp {
    pub fn new(target: NavScreen) -> Self {
        Self {
            graph: ScreenGraph::default_cn(),
            target,
            guard: OperationGuard::new(10, 2),
            unknown_ticks: 0,
            total_unknown_ticks: 0,
            max_unknown_ticks: 8,
            max_total_unknown_ticks: 40,
            prev_unknown_frame: None,
        }
    }

    pub fn with_graph(mut self, graph: ScreenGraph) -> Self {
        self.graph = graph;
        self
    }

    pub fn with_limits(mut self, max_retries: u32, cooldown_ticks: u32, max_unknown: u32) -> Self {
        self.guard = OperationGuard::new(max_retries, cooldown_ticks);
        self.max_unknown_ticks = max_unknown.max(1);
        self.max_total_unknown_ticks = self.max_unknown_ticks.saturating_mul(5).max(40);
        self
    }

    pub fn target(&self) -> NavScreen {
        self.target
    }

    pub fn in_cooldown(&self) -> bool {
        self.guard.in_cooldown()
    }

    pub fn reset(&mut self) {
        self.guard.reset();
        self.unknown_ticks = 0;
        self.total_unknown_ticks = 0;
        self.prev_unknown_frame = None;
    }

    /// Advance one tick of screen navigation without frame motion context.
    pub fn step(
        &mut self,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        self.step_with_frame(None, boxes, dry_run, device)
    }

    /// Advance one tick of screen navigation with optional live frame for motion-aware waiting.
    pub fn step_with_frame(
        &mut self,
        frame: Option<&RgbImage>,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if self.guard.tick_cooldown() {
            return OperationRoundResult::Wait {
                wait_ms: 450,
                detail: format!("goto_{}_cooldown", self.target.as_str()),
            };
        }

        let Some(current) = classify_nav_screen(boxes) else {
            self.total_unknown_ticks += 1;
            let loading = has_loading_indicator(boxes);
            let moving = frame
                .and_then(|f| {
                    self.prev_unknown_frame
                        .as_ref()
                        .map(|prev| frame_mean_abs_diff(prev, f) >= 2.0)
                })
                .unwrap_or(false);
            if let Some(f) = frame {
                self.prev_unknown_frame = Some(f.clone());
            }

            if loading || moving {
                self.unknown_ticks = 0;
                if self.total_unknown_ticks > self.max_total_unknown_ticks {
                    let snip = ocr_snippet(boxes);
                    let suffix = if snip.is_empty() {
                        String::new()
                    } else {
                        format!("(ocr=[{snip}])")
                    };
                    return OperationRoundResult::Fail {
                        reason: format!("goto_{}_unknown_screen{suffix}", self.target.as_str()),
                    };
                }
                return OperationRoundResult::Wait {
                    wait_ms: if loading { 600 } else { 450 },
                    detail: format!(
                        "goto_{}_loading_or_anim({}/{})",
                        self.target.as_str(),
                        self.total_unknown_ticks,
                        self.max_total_unknown_ticks
                    ),
                };
            }

            self.unknown_ticks += 1;
            if self.unknown_ticks > self.max_unknown_ticks
                || self.total_unknown_ticks > self.max_total_unknown_ticks
            {
                let snip = ocr_snippet(boxes);
                let suffix = if snip.is_empty() {
                    String::new()
                } else {
                    format!("(ocr=[{snip}])")
                };
                return OperationRoundResult::Fail {
                    reason: format!("goto_{}_unknown_screen{suffix}", self.target.as_str()),
                };
            }
            return OperationRoundResult::Wait {
                wait_ms: 450,
                detail: format!(
                    "goto_{}_waiting_screen({}/{})",
                    self.target.as_str(),
                    self.unknown_ticks,
                    self.max_unknown_ticks
                ),
            };
        };

        self.unknown_ticks = 0;
        self.total_unknown_ticks = 0;
        self.prev_unknown_frame = None;
        if current == self.target {
            self.guard.reset();
            return OperationRoundResult::Success {
                status: "arrived",
                tap: None,
                detail: format!("arrived={}", self.target.as_str()),
            };
        }

        let Some(step) = self.graph.next_step(current, self.target, boxes) else {
            return OperationRoundResult::Fail {
                reason: format!(
                    "goto_unreachable({}->{})",
                    current.as_str(),
                    self.target.as_str()
                ),
            };
        };

        if let Err(reason) = self.guard.record_retry("goto_screen") {
            return OperationRoundResult::Fail { reason };
        }
        if !dry_run {
            if let Err(err) = device.tap(step.tap.0, step.tap.1) {
                return OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                };
            }
        }
        self.guard.trigger_cooldown();
        OperationRoundResult::Retry {
            wait_ms: 500,
            tap: Some(step.tap),
            detail: format!(
                "{} ({}->{}, hops={})",
                step.reason,
                step.from.as_str(),
                step.next.as_str(),
                step.remaining_hops
            ),
        }
    }
}

/// Safe AP refill policy (never consumes Saint Quartz).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplePolicy {
    /// Stop cleanly with `"ap_empty"` (default, preserves legacy behavior).
    #[default]
    Stop,
    /// Consume 青铜果实 only (never taps 兑换青铜树苗).
    Blue,
    /// Consume 赤铜果实 only.
    Bronze,
    /// Consume 白银果实 only.
    Silver,
    /// Consume 黄金果实 only.
    Gold,
    /// Prefer smallest apples first: 青铜果实 -> 赤铜果实 -> 白银果实 -> 黄金果实.
    PreferSmall,
    /// Prefer gold apples first: 黄金果实 -> 白银果实 -> 赤铜果实 -> 青铜果实.
    PreferGold,
}

impl ApplePolicy {
    pub fn label(self) -> &'static str {
        match self {
            ApplePolicy::Stop => "AP 耗尽即停机",
            ApplePolicy::Blue => "仅吃青苹果 (青铜果实)",
            ApplePolicy::Bronze => "仅吃铜苹果 (赤铜果实)",
            ApplePolicy::Silver => "仅吃银苹果 (白银果实)",
            ApplePolicy::Gold => "仅吃金苹果 (黄金果实)",
            ApplePolicy::PreferSmall => "优先小苹果 (青→铜→银→金)",
            ApplePolicy::PreferGold => "优先金苹果 (金→银→铜→青)",
        }
    }

    pub const ALL: &'static [ApplePolicy] = &[
        ApplePolicy::Stop,
        ApplePolicy::Blue,
        ApplePolicy::Bronze,
        ApplePolicy::Silver,
        ApplePolicy::Gold,
        ApplePolicy::PreferSmall,
        ApplePolicy::PreferGold,
    ];

    const BLUE_KEYWORDS: &'static [&'static str] = &["青铜果实", "青铜之果", "青苹果"];
    const BRONZE_KEYWORDS: &'static [&'static str] = &["赤铜果实", "赤铜之果", "铜苹果"];
    const SILVER_KEYWORDS: &'static [&'static str] = &["白银果实", "白银之果", "银苹果"];
    const GOLD_KEYWORDS: &'static [&'static str] = &["黄金果实", "黄金之果", "金苹果"];

    fn keyword_order(self) -> &'static [&'static [&'static str]] {
        match self {
            ApplePolicy::Stop => &[],
            ApplePolicy::Blue => &[Self::BLUE_KEYWORDS],
            ApplePolicy::Bronze => &[Self::BRONZE_KEYWORDS],
            ApplePolicy::Silver => &[Self::SILVER_KEYWORDS],
            ApplePolicy::Gold => &[Self::GOLD_KEYWORDS],
            ApplePolicy::PreferSmall => &[
                Self::BLUE_KEYWORDS,
                Self::BRONZE_KEYWORDS,
                Self::SILVER_KEYWORDS,
                Self::GOLD_KEYWORDS,
            ],
            ApplePolicy::PreferGold => &[
                Self::GOLD_KEYWORDS,
                Self::SILVER_KEYWORDS,
                Self::BRONZE_KEYWORDS,
                Self::BLUE_KEYWORDS,
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApRecoveryStage {
    SelectApple,
    ConfirmUse,
}

/// Stateful AP recovery sub-operation for FGO CN `行动力回复` modal.
#[derive(Debug, Clone)]
pub struct ApRecoveryOp {
    policy: ApplePolicy,
    stage: ApRecoveryStage,
    guard: OperationGuard,
    apples_used: u32,
    scrolled_bottom: bool,
    /// Index in `policy.keyword_order()` of the apple tapped on the previous tick.
    last_selected_order_idx: Option<usize>,
    /// Canonical apple kind index (`0=青铜`, `1=赤铜`, `2=白银`, `3=黄金`) tapped on the previous tick.
    last_selected_kind: Option<usize>,
    /// Bitmask of `keyword_order()` indices that were tapped in this cycle without
    /// opening a confirmation modal (e.g. greyed-out `0个持有` row missed by OCR).
    unavailable_order_mask: u8,
    /// Session-persistent observed stock counts for `[青铜, 赤铜, 白银, 黄金]`.
    /// Preserved across refill cycles so empty lower-fold apples (e.g. 青铜=0, 赤铜=0)
    /// do not trigger redundant downward scrolling on subsequent AP refills.
    known_counts: [Option<u32>; 4],
}

impl ApRecoveryOp {
    const KIND_BLUE: usize = 0;
    const KIND_BRONZE: usize = 1;
    const KIND_SILVER: usize = 2;
    const KIND_GOLD: usize = 3;

    pub fn new(policy: ApplePolicy) -> Self {
        Self {
            policy,
            stage: ApRecoveryStage::SelectApple,
            guard: OperationGuard::new(8, 1),
            apples_used: 0,
            scrolled_bottom: false,
            last_selected_order_idx: None,
            last_selected_kind: None,
            unavailable_order_mask: 0,
            known_counts: [None; 4],
        }
    }

    pub fn set_policy(&mut self, policy: ApplePolicy) {
        self.policy = policy;
    }

    pub fn policy(&self) -> ApplePolicy {
        self.policy
    }

    pub fn apples_used(&self) -> u32 {
        self.apples_used
    }

    pub fn known_counts(&self) -> [Option<u32>; 4] {
        self.known_counts
    }

    pub fn reset_cycle(&mut self) {
        self.stage = ApRecoveryStage::SelectApple;
        self.guard.reset();
        self.scrolled_bottom = false;
        self.last_selected_order_idx = None;
        self.last_selected_kind = None;
        self.unavailable_order_mask = 0;
    }

    fn kind_from_keywords(keywords: &[&str]) -> Option<usize> {
        if keywords == ApplePolicy::BLUE_KEYWORDS {
            Some(Self::KIND_BLUE)
        } else if keywords == ApplePolicy::BRONZE_KEYWORDS {
            Some(Self::KIND_BRONZE)
        } else if keywords == ApplePolicy::SILVER_KEYWORDS {
            Some(Self::KIND_SILVER)
        } else if keywords == ApplePolicy::GOLD_KEYWORDS {
            Some(Self::KIND_GOLD)
        } else {
            None
        }
    }

    fn kind_keywords(kind: usize) -> &'static [&'static str] {
        match kind {
            Self::KIND_BLUE => ApplePolicy::BLUE_KEYWORDS,
            Self::KIND_BRONZE => ApplePolicy::BRONZE_KEYWORDS,
            Self::KIND_SILVER => ApplePolicy::SILVER_KEYWORDS,
            _ => ApplePolicy::GOLD_KEYWORDS,
        }
    }

    fn stock_summary(&self) -> String {
        let fmt = |v: Option<u32>| v.map_or_else(|| "?".to_string(), |n| n.to_string());
        format!(
            "青{}/铜{}/银{}/金{}",
            fmt(self.known_counts[Self::KIND_BLUE]),
            fmt(self.known_counts[Self::KIND_BRONZE]),
            fmt(self.known_counts[Self::KIND_SILVER]),
            fmt(self.known_counts[Self::KIND_GOLD]),
        )
    }

    fn is_excluded_apple_box(text: &str) -> bool {
        let t = text.trim();
        t.contains("兑换")
            || t.contains("交换")
            || t.contains("树苗")
            || t.contains("需要")
            || t.contains("生成")
            || t.contains("圣晶石")
    }

    /// Parse apple stock count from FGO CN count text (`0个持有`, `2个持有`, `199 持有`,
    /// `持有0个`, `持有数0`, `0个`, `0`, including merged row text like `青铜果实0个持有`
    /// or OCR misreads `O个持有`/`〇个持有`).
    fn parse_count_text(text: &str) -> Option<u32> {
        let t: String = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| match c {
                '０' => '0',
                '１' => '1',
                '２' => '2',
                '３' => '3',
                '４' => '4',
                '５' => '5',
                '６' => '6',
                '７' => '7',
                '８' => '8',
                '９' => '9',
                _ => c,
            })
            .collect();
        if matches!(t.as_str(), "0" | "0个" | "O个" | "o个" | "〇个") {
            return Some(0);
        }
        if let Some(num_str) = t.strip_suffix('个').or_else(|| t.strip_suffix('個')) {
            if !num_str.is_empty() && num_str.chars().all(|c| c.is_ascii_digit()) {
                return num_str.parse::<u32>().ok();
            }
        }
        if let Some(pos) = t.find("持有") {
            let before = t[..pos].trim_end_matches(['个', '個']);
            if let Some(last_ch) = before.chars().last() {
                if matches!(last_ch, 'O' | 'o' | '〇') {
                    let prev = before[..before.len() - last_ch.len_utf8()].chars().last();
                    if !prev.is_some_and(|c| c.is_ascii_digit()) {
                        return Some(0);
                    }
                } else if last_ch.is_ascii_digit() {
                    let digits: String = before
                        .chars()
                        .rev()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    if let Ok(v) = digits.parse::<u32>() {
                        return Some(v);
                    }
                }
            }
            let after = t[pos + "持有".len()..].trim_start_matches(['数', '數', ':', '：']);
            if let Some(first_ch) = after.chars().next() {
                if matches!(first_ch, 'O' | 'o' | '〇') {
                    let next = after[first_ch.len_utf8()..].chars().next();
                    if !next.is_some_and(|c| c.is_ascii_digit()) {
                        return Some(0);
                    }
                } else if first_ch.is_ascii_digit() {
                    let digits: String = after
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    if let Ok(v) = digits.parse::<u32>() {
                        return Some(v);
                    }
                }
            }
        }
        None
    }

    fn is_zero_count_text(text: &str) -> bool {
        Self::parse_count_text(text) == Some(0)
    }

    /// Scan all visible apple rows on the current AP modal frame and record their stock counts.
    fn observe_visible_counts(&mut self, boxes: &[OcrBox]) {
        for kind in 0..4 {
            let keywords = Self::kind_keywords(kind);
            let Some(apple_box) = boxes.iter().find(|b| {
                let cy = b.cy();
                cy >= 160.0
                    && cy <= 575.0
                    && !Self::is_excluded_apple_box(&b.text)
                    && keywords.iter().any(|k| b.text.contains(k))
            }) else {
                continue;
            };
            if let Some(cnt) = boxes
                .iter()
                .filter(|b| (b.cy() - apple_box.cy()).abs() <= 45.0)
                .find_map(|b| Self::parse_count_text(&b.text))
            {
                self.known_counts[kind] = Some(cnt);
            }
        }
    }

    /// Detect the Bronze Sapling crafting sub-modal (`兑换青铜树苗` -> `需要 青铜树苗 / 交换 / 取消`)
    /// without false-triggering on the bottom-right `兑换青铜树苗` button on the main AP list.
    fn is_sapling_exchange_modal(full_text: &str) -> bool {
        (full_text.contains("需要")
            && (full_text.contains("青铜树苗") || full_text.contains("交换")))
            || full_text.contains("交换时间")
            || full_text.contains("行动力不足")
            || (full_text.contains("兑换")
                && full_text.contains("取消")
                && full_text.contains("交换"))
    }

    fn find_cancel_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
        boxes
            .iter()
            .find(|b| {
                let cx = 0.5 * (b.x0 + b.x1);
                let cy = b.cy();
                cx >= 220.0
                    && cx <= 660.0
                    && cy >= 480.0
                    && cy <= 660.0
                    && matches!(b.text.trim(), "取消" | "关闭")
            })
            .map(|b| {
                (
                    (0.5 * (b.x0 + b.x1)).round() as i32,
                    (0.5 * (b.y0 + b.y1)).round() as i32,
                )
            })
    }

    /// Find an apple row inside the scrollable list (`y: 160..575`, excluding the bottom
    /// `兑换青铜树苗` button and any crafting/exchange text) whose visible count is non-zero.
    fn find_apple_box<'a>(boxes: &'a [OcrBox], keywords: &[&str]) -> Option<&'a OcrBox> {
        let apple_box = boxes.iter().find(|b| {
            let cy = b.cy();
            cy >= 160.0
                && cy <= 575.0
                && !Self::is_excluded_apple_box(&b.text)
                && keywords.iter().any(|k| b.text.contains(k))
        })?;
        // Reject explicitly empty apple row (`0持有` / `持有数 0` / `0个` on same horizontal band).
        let row_empty = boxes.iter().any(|b| {
            (b.cy() - apple_box.cy()).abs() <= 45.0 && Self::is_zero_count_text(&b.text)
        });
        if row_empty { None } else { Some(apple_box) }
    }

    fn find_confirm_button(boxes: &[OcrBox]) -> Option<(i32, i32)> {
        boxes
            .iter()
            .find(|b| {
                let cx = 0.5 * (b.x0 + b.x1);
                let cy = b.cy();
                cx >= 620.0
                    && cx <= 1060.0
                    && cy >= 440.0
                    && cy <= 660.0
                    && matches!(b.text.trim(), "决定" | "确认" | "恢复" | "使用" | "是")
            })
            .map(|b| {
                (
                    (0.5 * (b.x0 + b.x1)).round() as i32,
                    (0.5 * (b.y0 + b.y1)).round() as i32,
                )
            })
    }

    /// Execute one tick while on `Screen::ApEmpty` (or its confirmation / exchange sub-modal).
    pub fn step(
        &mut self,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if self.policy == ApplePolicy::Stop {
            return OperationRoundResult::Fail {
                reason: "ap_empty".to_string(),
            };
        }
        if self.guard.tick_cooldown() {
            return OperationRoundResult::Wait {
                wait_ms: 450,
                detail: "ap_recovery_cooldown".to_string(),
            };
        }

        let full_text: String = boxes.iter().map(|b| b.text.trim()).collect();

        // Escape the Bronze Sapling crafting sub-modal if it was accidentally opened.
        if Self::is_sapling_exchange_modal(&full_text) {
            let tap = Self::find_cancel_button(boxes).unwrap_or((455, 588));
            if let Err(reason) = self.guard.record_retry("ap_close_exchange") {
                return OperationRoundResult::Fail { reason };
            }
            if !dry_run {
                if let Err(err) = device.tap(tap.0, tap.1) {
                    return OperationRoundResult::Fail {
                        reason: format!("device_error:{err}"),
                    };
                }
            }
            self.stage = ApRecoveryStage::SelectApple;
            self.guard.trigger_cooldown();
            return OperationRoundResult::Retry {
                wait_ms: 450,
                tap: Some(tap),
                detail: "ap_close_sapling_exchange".to_string(),
            };
        }

        // If confirmation dialog ("要使用...回复行动力吗" + "决定") is visible, confirm it.
        let confirm_btn = Self::find_confirm_button(boxes);
        let has_confirm_prompt = (full_text.contains("使用") || full_text.contains("消耗"))
            && (full_text.contains("恢复") || full_text.contains("回复"))
            && (full_text.contains("决定") || confirm_btn.is_some());
        if has_confirm_prompt || (self.stage == ApRecoveryStage::ConfirmUse && confirm_btn.is_some())
        {
            let tap = confirm_btn.unwrap_or((835, 560));
            if let Err(reason) = self.guard.record_retry("ap_confirm") {
                return OperationRoundResult::Fail { reason };
            }
            if !dry_run {
                if let Err(err) = device.tap(tap.0, tap.1) {
                    return OperationRoundResult::Fail {
                        reason: format!("device_error:{err}"),
                    };
                }
            }
            if let Some(kind) = self.last_selected_kind {
                if let Some(cnt) = self.known_counts[kind].as_mut() {
                    let cost = if kind == Self::KIND_BRONZE { 2 } else { 1 };
                    *cnt = cnt.saturating_sub(cost);
                }
            }
            self.apples_used += 1;
            let stock = self.stock_summary();
            self.reset_cycle();
            return OperationRoundResult::Success {
                status: "ap_refilled",
                tap: Some(tap),
                detail: format!(
                    "ap_refill_confirm total_apples={} stock=[{stock}]",
                    self.apples_used
                ),
            };
        }
        // Observe all visible apple stock counts on the list page.
        self.observe_visible_counts(boxes);

        // Previous tap did not open the confirmation dialog -> mark that apple tier unavailable
        // for this cycle AND record its stock as 0 so future refills skip scrolling to it.
        if self.stage == ApRecoveryStage::ConfirmUse {
            if let Some(idx) = self.last_selected_order_idx.take() {
                if idx < 8 {
                    self.unavailable_order_mask |= 1u8 << idx;
                }
            }
            if let Some(kind) = self.last_selected_kind.take() {
                self.known_counts[kind] = Some(0);
            }
            self.stage = ApRecoveryStage::SelectApple;
        }

        // For PreferSmall (青→铜→银→金), FGO CN places 黄金果实/白银果实 at the top and
        // 青铜果实/赤铜果实 below the fold. Scroll down once ONLY if lower-fold small apples
        // are not already known to be empty (`青铜==0 && 赤铜==0`).
        let sees_blue_row = boxes.iter().any(|b| {
            let cy = b.cy();
            cy >= 160.0
                && cy <= 575.0
                && !Self::is_excluded_apple_box(&b.text)
                && ApplePolicy::BLUE_KEYWORDS.iter().any(|k| b.text.contains(k))
        });
        let lower_small_may_exist = self.known_counts[Self::KIND_BLUE] != Some(0)
            || self.known_counts[Self::KIND_BRONZE] != Some(0);
        if self.policy == ApplePolicy::PreferSmall
            && !self.scrolled_bottom
            && !sees_blue_row
            && lower_small_may_exist
        {
            if let Err(_) = self.guard.record_retry("ap_scroll") {
                return OperationRoundResult::Fail {
                    reason: "ap_empty_no_apple".to_string(),
                };
            }
            if !dry_run {
                if let Err(err) = device.swipe(640, 500, 640, 220, 300) {
                    return OperationRoundResult::Fail {
                        reason: format!("device_error:{err}"),
                    };
                }
            }
            self.scrolled_bottom = true;
            self.guard.trigger_cooldown();
            return OperationRoundResult::Retry {
                wait_ms: 450,
                tap: None,
                detail: format!("ap_scroll_for_small_apple stock=[{}]", self.stock_summary()),
            };
        }

        // Select preferred apple from visible list.
        for (order_idx, keywords) in self.policy.keyword_order().iter().enumerate() {
            if order_idx < 8 && (self.unavailable_order_mask & (1u8 << order_idx)) != 0 {
                continue;
            }
            let kind = Self::kind_from_keywords(keywords);
            if kind.is_some_and(|k| self.known_counts[k] == Some(0)) {
                continue;
            }
            if let Some(hit) = Self::find_apple_box(boxes, keywords) {
                let tap = (
                    (0.5 * (hit.x0 + hit.x1)).round() as i32,
                    (0.5 * (hit.y0 + hit.y1)).round() as i32,
                );
                if let Err(reason) = self.guard.record_retry("ap_select") {
                    return OperationRoundResult::Fail { reason };
                }
                if !dry_run {
                    if let Err(err) = device.tap(tap.0, tap.1) {
                        return OperationRoundResult::Fail {
                            reason: format!("device_error:{err}"),
                        };
                    }
                }
                self.last_selected_order_idx = Some(order_idx);
                self.last_selected_kind = kind;
                self.stage = ApRecoveryStage::ConfirmUse;
                self.guard.trigger_cooldown();
                return OperationRoundResult::Retry {
                    wait_ms: 500,
                    tap: Some(tap),
                    detail: format!(
                        "ap_select_apple({}) stock=[{}]",
                        hit.text.trim(),
                        self.stock_summary()
                    ),
                };
            }
        }

        // Preferred apple not visible yet: scroll down (or back up if PreferSmall already checked bottom).
        if let Err(_) = self.guard.record_retry("ap_scroll") {
            return OperationRoundResult::Fail {
                reason: "ap_empty_no_apple".to_string(),
            };
        }
        let scroll_up = self.scrolled_bottom && self.policy == ApplePolicy::PreferSmall;
        if !dry_run {
            let res = if scroll_up {
                device.swipe(640, 240, 640, 520, 300)
            } else {
                device.swipe(640, 500, 640, 220, 300)
            };
            if let Err(err) = res {
                return OperationRoundResult::Fail {
                    reason: format!("device_error:{err}"),
                };
            }
        }
        if !scroll_up {
            self.scrolled_bottom = true;
        }
        self.guard.trigger_cooldown();
        OperationRoundResult::Retry {
            wait_ms: 450,
            tap: None,
            detail: if scroll_up {
                "ap_scroll_up_for_apple".to_string()
            } else {
                "ap_scroll_for_apple".to_string()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fgo_device::{DeviceError, DeviceIo};
    use image::RgbImage;

    struct DummyDevice {
        taps: Vec<(i32, i32)>,
        swipes: usize,
    }

    impl DummyDevice {
        fn new() -> Self {
            Self {
                taps: Vec::new(),
                swipes: 0,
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
        fn swipe(&mut self, _: i32, _: i32, _: i32, _: i32, _: u32) -> Result<(), DeviceError> {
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

    #[test]
    fn operation_guard_enforces_cooldown_and_retry_limit() {
        let mut g = OperationGuard::new(2, 2);
        assert!(!g.tick_cooldown());
        assert_eq!(g.record_retry("demo"), Ok(1));
        g.trigger_cooldown();
        assert!(g.tick_cooldown());
        assert!(g.tick_cooldown());
        assert!(!g.tick_cooldown());
        assert_eq!(g.record_retry("demo"), Ok(2));
        assert!(g.record_retry("demo").is_err());
    }

    #[test]
    fn goto_screen_op_navigates_present_box_to_home_and_succeeds() {
        let mut op = GotoScreenOp::new(NavScreen::Home).with_limits(5, 0, 4);
        let mut dev = DummyDevice::new();

        let present_box = vec![
            ob("关闭", 52.0, 22.0, 148.0, 62.0),
            ob("礼物箱", 210.0, 24.0, 340.0, 64.0),
            ob("全部领取", 980.0, 635.0, 1180.0, 685.0),
        ];
        let r1 = op.step(&present_box, false, &mut dev);
        assert!(matches!(
            r1,
            OperationRoundResult::Retry {
                tap: Some((100, 42)),
                ..
            }
        ));
        assert_eq!(dev.taps, vec![(100, 42)]);

        let home = vec![
            ob("迦勒底之门", 700.0, 220.0, 920.0, 260.0),
            ob("最新记录", 700.0, 120.0, 880.0, 160.0),
        ];
        let r2 = op.step(&home, false, &mut dev);
        assert!(matches!(
            r2,
            OperationRoundResult::Success {
                status: "arrived",
                ..
            }
        ));
    }

    #[test]
    fn ap_recovery_op_respects_stop_and_prefers_small_nonempty_apple() {
        let mut stop_op = ApRecoveryOp::new(ApplePolicy::Stop);
        let mut dev = DummyDevice::new();
        assert_eq!(
            stop_op.step(&[], false, &mut dev),
            OperationRoundResult::Fail {
                reason: "ap_empty".to_string()
            }
        );

        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let ap_list = vec![
            ob("行动力回复", 540.0, 80.0, 720.0, 120.0),
            ob("青铜果实", 460.0, 240.0, 620.0, 280.0),
            ob("0 持有", 780.0, 245.0, 900.0, 275.0),
            ob("白银果实", 460.0, 380.0, 620.0, 420.0),
            ob("42 持有", 780.0, 385.0, 900.0, 415.0),
        ];
        // Blue has 0 -> must skip Blue and tap Silver at (540, 400).
        let r1 = op.step(&ap_list, false, &mut dev);
        assert!(matches!(
            r1,
            OperationRoundResult::Retry {
                tap: Some((540, 400)),
                ..
            }
        ));

        // Cooldown tick
        let r_wait = op.step(&ap_list, false, &mut dev);
        assert!(matches!(r_wait, OperationRoundResult::Wait { .. }));

        // Confirmation modal -> tap "决定"
        let confirm = vec![
            ob("要使用白银果实回复行动力吗？", 400.0, 260.0, 880.0, 310.0),
            ob("取消", 360.0, 530.0, 500.0, 580.0),
            ob("决定", 780.0, 530.0, 920.0, 580.0),
        ];
        let r2 = op.step(&confirm, false, &mut dev);
        assert!(matches!(
            r2,
            OperationRoundResult::Success {
                status: "ap_refilled",
                tap: Some((850, 555)),
                ..
            }
        ));
        assert_eq!(op.apples_used(), 1);
    }

    #[test]
    fn ap_recovery_op_rejects_sapling_exchange_and_scrolls_for_blue_apple() {
        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let mut dev = DummyDevice::new();

        // 1. Live bug regression: if the Bronze Sapling exchange sub-modal is open, tap "取消".
        let exchange_modal = vec![
            ob("青铜果实", 480.0, 200.0, 580.0, 235.0),
            ob("兑换【回复40点行动力的果实】", 480.0, 240.0, 760.0, 265.0),
            ob("需要 青铜树苗", 340.0, 360.0, 500.0, 390.0),
            ob("交换 青铜果实", 340.0, 460.0, 500.0, 490.0),
            ob("行动力不足。", 560.0, 505.0, 700.0, 535.0),
            ob("取消", 400.0, 565.0, 510.0, 610.0),
            ob("交换", 720.0, 565.0, 830.0, 610.0),
        ];
        let r_esc = op.step(&exchange_modal, false, &mut dev);
        assert!(matches!(
            r_esc,
            OperationRoundResult::Retry {
                tap: Some((455, 588)),
                ref detail,
                ..
            } if detail == "ap_close_sapling_exchange"
        ));
        assert!(matches!(
            op.step(&exchange_modal, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));

        // 2. Top page of 行动力回复: Gold + Silver + bottom-right 兑换青铜树苗 button.
        //    PreferSmall MUST scroll down first (never tap 兑换青铜树苗, never eat Silver yet).
        let top_page = vec![
            ob("行动力回复", 560.0, 125.0, 720.0, 160.0),
            ob("黄金果实", 460.0, 260.0, 600.0, 295.0),
            ob("199 持有", 760.0, 260.0, 880.0, 295.0),
            ob("白银果实", 460.0, 415.0, 600.0, 450.0),
            ob("21 持有", 760.0, 415.0, 880.0, 450.0),
            ob("关闭", 560.0, 585.0, 700.0, 625.0),
            ob("兑换青铜树苗", 815.0, 585.0, 960.0, 625.0),
        ];
        let r_scroll = op.step(&top_page, false, &mut dev);
        assert!(matches!(
            r_scroll,
            OperationRoundResult::Retry {
                tap: None,
                ref detail,
                ..
            } if detail.starts_with("ap_scroll_for_small_apple")
        ));
        assert_eq!(dev.swipes, 1);
        assert!(matches!(
            op.step(&top_page, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));

        // 3. After scrolling down, 青铜果实 (2 持有) is visible -> tap it!
        let bottom_page = vec![
            ob("行动力回复", 560.0, 125.0, 720.0, 160.0),
            ob("赤铜果实", 460.0, 260.0, 600.0, 295.0),
            ob("0 持有", 760.0, 260.0, 880.0, 295.0),
            ob("青铜果实", 460.0, 415.0, 600.0, 450.0),
            ob("2 持有", 760.0, 415.0, 880.0, 450.0),
            ob("兑换青铜树苗", 815.0, 585.0, 960.0, 625.0),
        ];
        let r_pick = op.step(&bottom_page, false, &mut dev);
        assert!(matches!(
            r_pick,
            OperationRoundResult::Retry {
                tap: Some((530, 433)),
                ref detail,
                ..
            } if detail.contains("青铜果实")
        ));
    }

    #[test]
    fn goto_screen_op_extends_wait_during_motion_or_loading_and_fails_fast_when_static() {
        use image::Rgb;

        let mut op = GotoScreenOp::new(NavScreen::Ascension).with_limits(8, 1, 3);
        let mut dev = DummyDevice::new();

        // 12 ticks of actively animating frames (exceeds static limit=3) MUST keep waiting!
        for i in 0..12u8 {
            let f = RgbImage::from_pixel(64, 64, Rgb([i.wrapping_mul(18), 40, 80]));
            let r = op.step_with_frame(Some(&f), &[], false, &mut dev);
            assert!(
                matches!(r, OperationRoundResult::Wait { .. }),
                "moving frames should not trip static timeout on tick {i}: {r:?}"
            );
        }

        // Loading indicator on a static frame ALSO holds static timeout!
        let static_f = RgbImage::from_pixel(64, 64, Rgb([20, 20, 20]));
        let loading_boxes = vec![ob("Connecting...", 950.0, 660.0, 1200.0, 700.0)];
        for i in 0..6 {
            let r = op.step_with_frame(Some(&static_f), &loading_boxes, false, &mut dev);
            assert!(
                matches!(r, OperationRoundResult::Wait { ref detail, .. } if detail.contains("loading_or_anim")),
                "loading indicator should wait dynamically on tick {i}: {r:?}"
            );
        }

        // Genuinely static unrecognized screen -> fails after 3 static ticks with OCR snippet!
        let unknown_boxes = vec![ob("未知弹窗", 500.0, 300.0, 700.0, 350.0)];
        for _ in 0..3 {
            let r = op.step_with_frame(Some(&static_f), &unknown_boxes, false, &mut dev);
            assert!(matches!(r, OperationRoundResult::Wait { .. }));
        }
        let r_fail = op.step_with_frame(Some(&static_f), &unknown_boxes, false, &mut dev);
        assert!(
            matches!(r_fail, OperationRoundResult::Fail { ref reason } if reason.contains("goto_ASCENSION_unknown_screen") && reason.contains("未知弹窗")),
            "expected static unknown screen fail with OCR snippet, got {r_fail:?}"
        );
    }

    #[test]
    fn ap_recovery_op_skips_zero_ge_chiyou_and_falls_back_when_tap_ignored() {
        // Regression for FGO CN `0个持有` text (and non-zero `10个持有` / `2个持有` must NOT match).
        assert!(ApRecoveryOp::is_zero_count_text("0个持有"));
        assert!(ApRecoveryOp::is_zero_count_text("0 个持有"));
        assert!(ApRecoveryOp::is_zero_count_text("O个持有"));
        assert!(ApRecoveryOp::is_zero_count_text("青铜果实 0个持有"));
        assert!(!ApRecoveryOp::is_zero_count_text("10个持有"));
        assert!(!ApRecoveryOp::is_zero_count_text("2个持有"));
        assert!(!ApRecoveryOp::is_zero_count_text("6个持有"));

        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let mut dev = DummyDevice::new();
        let ap_list_with_zero_text = vec![
            ob("行动力回复", 540.0, 80.0, 720.0, 120.0),
            ob("白银果实", 460.0, 220.0, 620.0, 260.0),
            ob("2个持有", 780.0, 220.0, 900.0, 260.0),
            ob("青铜果实", 460.0, 340.0, 620.0, 380.0),
            ob("0个持有", 780.0, 340.0, 900.0, 380.0),
            ob("赤铜果实", 460.0, 460.0, 620.0, 500.0),
            ob("6个持有", 780.0, 460.0, 900.0, 500.0),
        ];
        // Blue is `0个持有` -> must immediately pick Bronze (`赤铜果实`) at (540, 480).
        let r1 = op.step(&ap_list_with_zero_text, false, &mut dev);
        assert!(matches!(
            r1,
            OperationRoundResult::Retry {
                tap: Some((540, 480)),
                ref detail,
                ..
            } if detail.contains("赤铜果实")
        ));

        // Fallback test: even if OCR completely misses the greyed-out `0个持有` text on Blue,
        // tapping Blue once without a confirmation modal must mark Blue unavailable and move
        // straight to Bronze on the next active tick instead of looping 8 times on Blue.
        let mut op2 = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let ap_list_ocr_missed_zero = vec![
            ob("行动力回复", 540.0, 80.0, 720.0, 120.0),
            ob("青铜果实", 460.0, 340.0, 620.0, 380.0),
            ob("赤铜果实", 460.0, 460.0, 620.0, 500.0),
            ob("6个持有", 780.0, 460.0, 900.0, 500.0),
        ];
        let first = op2.step(&ap_list_ocr_missed_zero, false, &mut dev);
        assert!(matches!(
            first,
            OperationRoundResult::Retry {
                tap: Some((540, 360)),
                ..
            }
        ));
        // Cooldown tick
        assert!(matches!(
            op2.step(&ap_list_ocr_missed_zero, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));
        // Still on AP list (no confirm modal appeared) -> must fall back to Bronze at (540, 480).
        let second = op2.step(&ap_list_ocr_missed_zero, false, &mut dev);
        assert!(matches!(
            second,
            OperationRoundResult::Retry {
                tap: Some((540, 480)),
                ref detail,
                ..
            } if detail.contains("赤铜果实")
        ));
    }

    #[test]
    fn ap_recovery_op_remembers_empty_small_apples_and_skips_scroll() {
        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let mut dev = DummyDevice::new();

        // Cycle 1: saw bottom page where 青铜=0, 赤铜=0, 白银=2.
        let bottom_empty_small = vec![
            ob("行动力回复", 540.0, 80.0, 720.0, 120.0),
            ob("白银果实", 460.0, 220.0, 620.0, 260.0),
            ob("2个持有", 780.0, 220.0, 900.0, 260.0),
            ob("青铜果实", 460.0, 340.0, 620.0, 380.0),
            ob("0个持有", 780.0, 340.0, 900.0, 380.0),
            ob("赤铜果实", 460.0, 460.0, 620.0, 500.0),
            ob("0个持有", 780.0, 460.0, 900.0, 500.0),
        ];
        let r1 = op.step(&bottom_empty_small, false, &mut dev);
        assert!(matches!(
            r1,
            OperationRoundResult::Retry {
                tap: Some((540, 240)),
                ref detail,
                ..
            } if detail.contains("白银果实")
        ));
        assert_eq!(op.known_counts(), [Some(0), Some(0), Some(2), None]);

        // Cooldown + confirm Silver (consumes 1 -> Silver becomes 1).
        let _ = op.step(&bottom_empty_small, false, &mut dev);
        let confirm = vec![
            ob("要使用白银果实回复行动力吗？", 400.0, 260.0, 880.0, 310.0),
            ob("决定", 780.0, 530.0, 920.0, 580.0),
        ];
        assert!(matches!(
            op.step(&confirm, false, &mut dev),
            OperationRoundResult::Success { status: "ap_refilled", .. }
        ));
        assert_eq!(op.known_counts(), [Some(0), Some(0), Some(1), None]);

        // Cycle 2: top page opens with Gold=199, Silver=0. Since 青铜=0 & 赤铜=0 are remembered,
        // PreferSmall MUST NOT scroll down; it directly picks Gold at (540, 278).
        let top_page_silver_empty = vec![
            ob("行动力回复", 560.0, 125.0, 720.0, 160.0),
            ob("黄金果实", 460.0, 260.0, 620.0, 295.0),
            ob("199个持有", 760.0, 260.0, 880.0, 295.0),
            ob("白银果实", 460.0, 415.0, 620.0, 450.0),
            ob("0个持有", 760.0, 415.0, 880.0, 450.0),
        ];
        let swipes_before = dev.swipes;
        let r2 = op.step(&top_page_silver_empty, false, &mut dev);
        assert_eq!(dev.swipes, swipes_before, "must skip redundant downward scroll");
        assert!(matches!(
            r2,
            OperationRoundResult::Retry {
                tap: Some((540, 278)),
                ref detail,
                ..
            } if detail.contains("黄金果实")
        ));
    }
}
