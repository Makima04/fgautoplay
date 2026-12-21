//! Composable `Operation` primitives (`OperationRoundResult`, `OperationGuard`,
//! `GotoScreenOp`, `ApRecoveryOp`) inspired by `ZenlessZoneZero-OneDragon`.
//!
//! Replaces scattered manual retry/cooldown counters with explicit bounded-retry
//! sub-operations that compose cleanly inside `SceneRunner` and `TaskPipeline`.

mod ap_list;
mod ap_quantity;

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

#[derive(Debug, Clone)]
struct PendingRefill {
    kind: usize,
    wait_frames: u32,
}

/// Stateful AP recovery sub-operation for FGO CN `行动力回复` modal.
#[derive(Debug, Clone)]
pub struct ApRecoveryOp {
    policy: ApplePolicy,
    stage: ApRecoveryStage,
    guard: OperationGuard,
    apples_used: u32,
    pending_refill: Option<PendingRefill>,
    exchange_guard: OperationGuard,
    read_guard: OperationGuard,
    last_selected_kind: Option<usize>,
    // A missed tap is not evidence of an empty inventory.
    ignored: [bool; 4],
    insufficient: [bool; 4],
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
            pending_refill: None,
            exchange_guard: OperationGuard::new(8, 1),
            read_guard: OperationGuard::new(8, 1),
            last_selected_kind: None,
            ignored: [false; 4],
            insufficient: [false; 4],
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

    pub fn awaiting_result(&self) -> bool {
        self.pending_refill.is_some()
    }

    /// Only unresolved modal observations consume this confirmation's budget.
    pub(crate) fn observe_pending_modal(&mut self) -> Option<(u32, u32)> {
        const WAIT_LIMIT: u32 = 12;
        let pending = self.pending_refill.as_mut()?;
        pending.wait_frames = pending.wait_frames.saturating_add(1);
        Some((pending.wait_frames, WAIT_LIMIT))
    }

    pub fn confirm_transition(&mut self) {
        if let Some(PendingRefill { kind, .. }) = self.pending_refill.take() {
            if let Some(stock) = &mut self.known_counts[kind] {
                *stock = stock.saturating_sub(1);
            }
            self.apples_used += 1;
            self.reset_cycle();
        }
    }

    pub fn known_counts(&self) -> [Option<u32>; 4] {
        self.known_counts
    }

    pub fn reset_cycle(&mut self) {
        self.stage = ApRecoveryStage::SelectApple;
        self.guard.reset();
        self.exchange_guard.reset();
        self.read_guard.reset();
        self.last_selected_kind = None;
        self.ignored = [false; 4];
        self.insufficient = [false; 4];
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
                '０' | '⓪' | '⓿' => '0',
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

    #[cfg(test)]
    fn is_zero_count_text(text: &str) -> bool {
        Self::parse_count_text(text) == Some(0)
    }

    /// Detect the Bronze Sapling crafting sub-modal (`兑换青铜树苗` -> `需要 青铜树苗 / 交换 / 取消`)
    /// without false-triggering on the bottom-right `兑换青铜树苗` button on the main AP list.
    fn is_sapling_exchange_modal(full_text: &str) -> bool {
        (full_text.contains("需要")
            && (full_text.contains("青铜树苗") || full_text.contains("交换")))
            || full_text.contains("交换时间")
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

    // Item rows behind the translucent dialog can also be recognized, including quartz.
    // Bind the quantity and item to the consumption verb in the foreground prompt.
    fn confirms_one(boxes: &[OcrBox], kind: usize) -> bool {
        let body: String = boxes.iter().filter(|b| (165.0..=430.0).contains(&b.cy())
            && (260.0..=1020.0).contains(&((b.x0+b.x1)*0.5)))
            .flat_map(|b| b.text.chars()).filter(|c| !c.is_whitespace()).collect();
        let mut amounts = ["消耗", "使用"].iter().flat_map(|verb| body.match_indices(*verb))
            .map(|(i, v)| &body[i + v.len()..]);
        let Some(request) = amounts.next() else {return false};
        amounts.next().is_none() && !body.contains("圣晶石")
            && Self::kind_keywords(kind).iter().any(|name|
                request.starts_with(&format!("1个{name}")) || request.starts_with(&format!("１个{name}")))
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

    pub(crate) fn step_with_frame(
        &mut self,
        frame: &RgbImage,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        self.step_inner(Some(frame), boxes, dry_run, device)
    }

    /// Without a source frame, incomplete quantity rows cannot be confirmed.
    pub fn step(
        &mut self,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        self.step_inner(None, boxes, dry_run, device)
    }

    fn step_inner(
        &mut self,
        frame: Option<&RgbImage>,
        boxes: &[OcrBox],
        dry_run: bool,
        device: &mut dyn DeviceIo,
    ) -> OperationRoundResult {
        if self.awaiting_result() {
            return OperationRoundResult::Wait { wait_ms: 450, detail: "ap_pending".into() };
        }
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

        // A shortage warning can also appear over the list. Never dismiss
        // the main list via its own Close button on that text alone.
        let exchange = Self::is_sapling_exchange_modal(&full_text);
        let notice = full_text.contains("行动力不足")
            && !full_text.contains("消耗道具")
            && !full_text.contains("决定")
            && ap_list::scan(boxes).iter().all(Option::is_none)
            && Self::find_cancel_button(boxes).is_some();
        if exchange || notice {
            let Some(tap) = Self::find_cancel_button(boxes) else {
                return OperationRoundResult::Fail { reason: "ap_unverified field=exchange_cancel".into() };
            };
            if let Err(reason) = self.exchange_guard.record_retry("ap_close_exchange") {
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
                detail: if exchange { "ap_close_sapling_exchange" } else { "ap_close_notice" }.into(),
            };
        }

        // If confirmation dialog ("要使用...回复行动力吗" + "决定") is visible, confirm it.
        let confirm_btn = Self::find_confirm_button(boxes);
        let has_confirm_prompt = (full_text.contains("使用") || full_text.contains("消耗"))
            && (full_text.contains("恢复") || full_text.contains("回复"))
            && (full_text.contains("决定") || confirm_btn.is_some());
        let quantity = ap_quantity::is_quantity(boxes, &full_text);
        if quantity || has_confirm_prompt || (self.stage == ApRecoveryStage::ConfirmUse && confirm_btn.is_some())
        {
            let reject = |field: &str| OperationRoundResult::Fail {
                reason: format!("ap_unverified field={field}"),
            };
            let Some(kind) = self.last_selected_kind else { return reject("selection") };
            if self.stage != ApRecoveryStage::ConfirmUse
                || !self.policy.keyword_order().contains(&Self::kind_keywords(kind))
            {
                return reject("policy");
            }
            let Some(tap) = confirm_btn else { return reject("button") };
            let mut evidence = String::new();
            if quantity {
                // Only the quantity layout needs the inventory header. Some OCR
                // profiles omit this strip. Never overwrite conflicting evidence.
                let mut enriched;
                let header_missing = !boxes.iter().any(|b| {
                    (b.cy() - 138.).abs() <= 15. && (410.0..1010.0).contains(&b.x0)
                });
                let boxes = if let Some(frame) = frame.filter(|_| header_missing) {
                    enriched = boxes.to_vec();
                    enriched.extend(crate::vision_ocr::ocr_roi_logical(frame, 420, 109, 993, 163, 2));
                    &enriched[..]
                } else {
                    boxes
                };
                if boxes.iter().map(|b| b.text.trim()).collect::<String>().contains("圣晶石") {
                    return reject("quartz");
                }
                if !(710..980).contains(&tap.0) || (tap.1 - 583).abs() > 15 {
                    return reject("button");
                }
                let row = ap_quantity::quantity_row(boxes);
                evidence = format!(" quantity_row={row:?}");
                if ap_quantity::needs_recheck(&row) {
                    let Some(frame) = frame else {
                        return reject(&format!("quantity{evidence}"));
                    };
                    let crop = crate::vision_ocr::ocr_roi_logical(frame, 480, 349, 800, 389, 2);
                    let readback = ap_quantity::quantity_row(&crop);
                    evidence.push_str(&format!(" quantity_roi={readback:?}"));
                    if !ap_quantity::agrees(&row, &readback) {
                        return reject(&format!("quantity{evidence}"));
                    }
                }
                match ap_quantity::verify(boxes, kind, self.known_counts[kind]) {
                    Ok(stock) => self.known_counts[kind] = Some(stock),
                    Err(field) => return reject(&format!("{field}{evidence}")),
                }
            } else if !has_confirm_prompt || !Self::confirms_one(boxes, kind) {
                return reject("legacy_prompt");
            }
            if !dry_run {
                if let Err(err) = device.tap(tap.0, tap.1) {
                    return OperationRoundResult::Fail {
                        reason: format!("device_error:{err}"),
                    };
                }
            }
            self.pending_refill = Some(PendingRefill { kind, wait_frames: 0 });
            return OperationRoundResult::Retry {
                wait_ms: 450,
                tap: Some(tap),
                detail: format!("ap_confirm_pending kind={kind}{evidence}"),
            };
        }
        self.select_from_list(frame, boxes, dry_run, device)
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
        gestures: Vec<(i32,i32)>,
    }

    impl DummyDevice {
        fn new() -> Self {
            Self {
                taps: Vec::new(),
                swipes: 0,
                gestures: vec![],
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
        fn swipe(&mut self, _: i32, y: i32, _: i32, end: i32, _: u32) -> Result<(), DeviceError> {
            self.gestures.push((y,end));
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
    fn ap_stock_requires_current_evidence_and_respects_policy() {
        let mut dev = DummyDevice::new();
        let mut op = ApRecoveryOp::new(ApplePolicy::Bronze);
        let mut list = [
            ob("行动力不足", 450., 60., 600., 90.),
            ob("关闭", 580., 600., 690., 630.),
            ob("赤铜果实", 450., 450., 580., 480.),
            ob("1个持有", 850., 450., 960., 480.),
            ob("消耗３个，回复行动力+30", 450., 510., 760., 540.),
            ob("黄金果实", 450., 270., 580., 300.),
            ob("192个持有", 850., 270., 960., 300.),
            ob("消耗1个", 450., 330., 760., 360.),
        ];
        assert!(matches!(op.step(&list, false, &mut dev),
            OperationRoundResult::Fail { reason } if reason == "ap_empty_no_apple"));
        list[3].text = "3个持有".into();
        assert!(matches!(op.step(&list[..4], false, &mut dev), OperationRoundResult::Wait { .. }));
        assert!(matches!(op.step(&list[..3], false, &mut dev), OperationRoundResult::Wait { .. }));
        assert!(dev.taps.is_empty());
        op.step(&list, false, &mut dev);
        assert_eq!(dev.taps, [(515, 465)]);
        op.step(&list, false, &mut dev);
        assert!(matches!(op.step(&list, false, &mut dev),
            OperationRoundResult::Fail { reason } if reason == "ap_selection_unresponsive"));
        assert_eq!(op.known_counts()[1], Some(3));
    }

    #[test]
    fn ap_exhaustion_requires_all_allowed_rows_and_stalls_are_distinct() {
        let rows = [
            ob("青铜果实", 450., 300., 580., 330.),
            ob("⓪个持有", 850., 300., 960., 330.),
            ob("赤铜果实", 450., 450., 580., 480.),
            ob("0个持有", 850., 450., 960., 480.),
            ob("白银果实", 450., 160., 580., 190.),
            ob("0个持有", 850., 160., 960., 190.),
        ];
        let top = [ob("黄金果实", 450., 280., 580., 310.), ob("0个持有", 850., 280., 960., 310.)];
        let mut dev = DummyDevice::new();
        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        op.step(&rows, false, &mut dev);
        op.step(&top, false, &mut dev);
        assert!(matches!(op.step(&top, false, &mut dev),
            OperationRoundResult::Fail { reason } if reason == "ap_empty_no_apple"));
        for (screen, expected) in [(&rows[..], "ap_scroll_stalled"), (&top[..1], "ap_unverified field=stock")] {
            let mut op = ApRecoveryOp::new(ApplePolicy::Gold);
            let failure = (0..20).find_map(|_| match op.step(screen, false, &mut dev) {
                OperationRoundResult::Fail { reason } => Some(reason),
                _ => None,
            }).unwrap();
            assert!(failure.starts_with(expected), "{failure}");
        }
        assert!(dev.taps.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ap_t1397_bottom_returns_to_gold_after_exchange_retries() {
        let frame = image::open(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/21_ap_bottom.png")).unwrap().to_rgb8();
        let bottom = crate::vision_ocr::ocr_image_logical(&frame);
        let top = [
            ob("黄金果实", 450., 280., 580., 310.),
            ob("192个持有", 830., 280., 960., 310.),
            ob("消耗1个，回复行动力100%", 450., 340., 770., 370.),
            ob("白银果实", 450., 425., 580., 455.),
            ob("⓪个持有", 830., 425., 960., 455.),
        ];
        for from_bottom in [false, true] {
            let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
            let mut dev = DummyDevice::new();
            if !from_bottom {
                let modal = [ob("需要青铜树苗", 380., 360., 550., 390.),
                    ob("取消", 400., 565., 510., 610.)];
                for _ in 0..5 {
                    op.step(&modal, false, &mut dev);
                    op.step(&modal, false, &mut dev);
                }
                assert_eq!(dev.taps.len(), 5);
                dev.taps.clear();
                op.step(&top, false, &mut dev);
                op.step(&top, false, &mut dev);
                assert_eq!(dev.gestures, [(500, 220)]);
            }
            let result = op.step_with_frame(&frame, &bottom, false, &mut dev);
            assert_eq!(dev.gestures.last(), Some(&(240, 520)), "{result:?} {bottom:?}");
            assert!(dev.taps.is_empty());
            assert_eq!(&op.known_counts()[..3], &[Some(0), Some(1), Some(0)]);
            op.step(&top, false, &mut dev);
            op.step(&top, false, &mut dev);
            assert_eq!(dev.taps, [(515, 295)]);
        }
    }

    fn ap_quantity_ready() -> ApRecoveryOp {
        let mut dev = DummyDevice::new();
        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let list = [
            ob("青铜果实", 450., 300., 580., 340.),
            ob("3个持有", 850., 300., 960., 340.),
            ob("消耗1个，回复行动力", 450., 367., 750., 397.),
        ];
        assert!(matches!(
            op.step(&list, false, &mut dev),
            OperationRoundResult::Retry { .. }
        ));
        assert_eq!(dev.taps, vec![(515, 320)]);
        assert!(matches!(
            op.step(&list, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));
        op
    }

    fn gold_ready() -> ApRecoveryOp {
        let mut op = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        op.stage = ApRecoveryStage::ConfirmUse;
        op.last_selected_kind = Some(ApRecoveryOp::KIND_GOLD);
        op
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ap_single_gold_t1105_real_vision_confirms_once() {
        let frame = image::open(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw/20_ap_single_gold.png")).unwrap().to_rgb8();
        let mut boxes = crate::vision_ocr::ocr_image_logical(&frame);
        // The dim inventory label is not always read on the scaled desktop capture.
        boxes.push(ob("圣晶石", 450., 130., 540., 160.));
        let mut op = gold_ready();
        let mut dev = DummyDevice::new();
        let result = op.step_with_frame(&frame, &boxes, false, &mut dev);
        assert!(op.awaiting_result(), "{result:?}");
        op.step_with_frame(&frame, &boxes, false, &mut dev);
        assert_eq!(dev.taps.len(), 1);
        let (x, y) = dev.taps[0];
        assert!((760..920).contains(&x) && (540..590).contains(&y));
        assert_eq!(op.apples_used, 0);
    }

    #[test]
    fn ap_preview_layout_requires_unambiguous_single_item_position() {
        let preview = "恢复后行动力：145/139";
        let single = ob(preview, 430., 390., 840., 425.);
        let slider = ob(preview, 430., 455., 840., 485.);
        assert!(!ap_quantity::is_quantity(std::slice::from_ref(&single), preview));
        assert!(ap_quantity::is_quantity(std::slice::from_ref(&slider), preview));
        assert!(ap_quantity::is_quantity(&[single, slider], &preview.repeat(2)));
    }

    #[test]
    fn ap_single_gold_rejects_conflicting_or_missing_evidence() {
        let mut dev = DummyDevice::new();
        for (item, extra) in [
            ("消耗1个圣晶石", "黄金果实"),
            ("消耗1个白银果实", ""),
            ("消耗2个黄金果实", ""),
            ("消耗1个黄金果实", "圣晶石"),
            ("消耗1个黄金果实", "消耗1个白银果实"),
            ("消耗1个黄金果实", "黄金果实的消耗数：2个"),
            ("", ""),
        ] {
            let boxes = [
                ob(item, 500., 200., 780., 240.),
                ob(extra, 500., 280., 780., 310.),
                ob("回复后行动力：145/139", 430., 390., 840., 425.),
                ob("决定", 780., 540., 890., 585.),
            ];
            let result = gold_ready().step(&boxes, false, &mut dev);
            assert!(matches!(result, OperationRoundResult::Fail { .. }), "{result:?}");
        }
        assert!(dev.taps.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ap_quantity_t549_real_vision_confirms_once() {
        check_ap_quantity_frame("18_ap_quantity.png");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ap_quantity_t007_real_vision_confirms_once() {
        check_ap_quantity_frame("19_ap_quantity_28.png");
    }

    #[cfg(target_os = "macos")]
    fn check_ap_quantity_frame(file: &str) {
        let frame = image::open(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../artifacts/raw").join(file))
        .unwrap()
        .to_rgb8();
        let full = crate::vision_ocr::ocr_image_logical(&frame);
        // Force the recorded omission even on Vision versions that read the full row.
        let mut omitted = full.clone();
        for b in &mut omitted {
            b.text = b.text.replace("的消耗数", "消耗数");
        }
        assert!(ap_quantity::needs_recheck(&ap_quantity::quantity_row(&omitted)));
        let mut blocked = DummyDevice::new();
        let blank = RgbImage::new(1280, 720);
        let rejected = ap_quantity_ready().step_with_frame(&blank, &omitted, false, &mut blocked);
        assert!(matches!(rejected, OperationRoundResult::Fail { .. }));
        assert!(blocked.taps.is_empty());
        let mut scoped = omitted.clone();
        scoped.retain(|b| (b.cy() - 138.).abs() > 15.);
        assert!(ap_quantity::verify(&scoped, 0, Some(3)).is_err());
        for boxes in [
            full,
            omitted,
            scoped,
            crate::vision_ocr::ocr_roi_logical(&frame, 280, 40, 1040, 620, 2),
        ] {
            assert!(!ApRecoveryOp::confirms_one(&boxes, ApRecoveryOp::KIND_BLUE));
            let mut op = ap_quantity_ready();
            let mut dev = DummyDevice::new();
            let result = op.step_with_frame(&frame, &boxes, false, &mut dev);
            if let OperationRoundResult::Retry { detail, .. } = &result {
                assert_eq!(detail.contains("quantity_roi="),
                    ap_quantity::needs_recheck(&ap_quantity::quantity_row(&boxes)));
            }
            assert!(
                matches!(result, OperationRoundResult::Retry { .. }),
                "{result:?}"
            );
            assert!(matches!(
                op.step(&boxes, false, &mut dev),
                OperationRoundResult::Wait { .. }
            ));
            assert_eq!(dev.taps.len(), 1);
            let (x, y) = dev.taps[0];
            assert!((810..870).contains(&x) && (565..600).contains(&y));
            assert_eq!(op.apples_used(), 0);
            assert_eq!(op.known_counts()[0], Some(3));
            op.confirm_transition();
            op.confirm_transition();
            assert_eq!(op.apples_used(), 1);
            assert_eq!(op.known_counts()[0], Some(2));
        }
    }

    #[test]
    fn ap_recovery_single_bronze_debits_one_after_transition() {
        let mut op = ApRecoveryOp::new(ApplePolicy::Bronze);
        let mut dev = DummyDevice::new();
        let list = [ob("赤铜果实", 460., 300., 560., 330.), ob("3个持有", 860., 300., 960., 330.), ob("消耗1个", 460., 362., 760., 392.)];
        op.step(&list, false, &mut dev);
        op.step(&list, false, &mut dev);
        let confirm = [
            ob("要使用1个赤铜果实回复行动力吗？", 400., 260., 880., 310.),
            ob("决定", 780., 530., 920., 580.),
        ];
        op.step(&confirm, false, &mut dev);
        assert_eq!(op.known_counts()[1], Some(3));
        op.confirm_transition();
        assert_eq!(op.known_counts()[1], Some(2));
    }

    #[test]
    fn ap_quantity_requires_consistent_foreground_evidence() {
        let boxes = vec![
            ob("青铜果实", 450., 120., 580., 155.),
            ob("3个持有", 855., 120., 965., 155.),
            ob("消耗1个，回复行动力+40", 450., 185., 730., 215.),
            ob("青铜果实的消耗数：", 490., 360., 720., 385.),
            ob("１个", 730., 360., 790., 385.),
            ob("现在行动力：17/139", 500., 396., 780., 420.),
            ob("回复后行动力：57/139", 490., 455., 790., 485.),
            ob("是否执行消耗青铜果实来回复行动力？", 400., 505., 870., 535.),
            ob("决定", 790., 560., 890., 605.),
            ob("1", 260., 290., 280., 310.),
            ob("3", 990., 290., 1010., 310.),
        ];
        let mut dev = DummyDevice::new();
        let mut op = ap_quantity_ready();
        assert_eq!(ap_quantity::verify(&boxes, 0, Some(3)), Ok(3));
        for (i, text, field) in [
            (0, "黄金果实", "apple_kind"),
            (0, "圣晶石", "quartz"),
            (1, "0个持有", "stock"),
            (1, "2个持有", "stock"),
            (2, "消耗2个，回复行动力+40", "gain"),
            (3, "赤铜果实的消耗数：", "quantity"),
            (3, "青铜果实消耗数：", "quantity"),
            (4, "2个", "quantity"),
            (4, "11个", "quantity"),
            (4, "", "quantity"),
            (5, "", "current_ap"),
            (6, "回复后行动力：97/139", "ap_delta"),
            (6, "回复后行动力：57/140", "ap_delta"),
            (7, "是否执行消耗黄金果实来回复行动力？", "prompt"),
            (8, "", "button"),
        ] {
            let mut bad = boxes.clone();
            bad[i].text = text.into();
            let result = op.step(&bad, false, &mut dev);
            assert!(
                matches!(&result, OperationRoundResult::Fail {reason} if reason.starts_with(&format!("ap_unverified field={field}"))),
                "{text} {result:?}"
            );
        }
        let mut fresh = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        assert!(matches!(
            fresh.step(&boxes, false, &mut dev),
            OperationRoundResult::Fail { .. }
        ));
        op.set_policy(ApplePolicy::Gold);
        assert!(matches!(
            op.step(&boxes, false, &mut dev),
            OperationRoundResult::Fail { .. }
        ));
        assert!(dev.taps.is_empty());
        assert!(!op.awaiting_result());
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
            ob("赤铜果实", 460., 500., 600., 530.),
            ob("0个持有", 780., 500., 900., 530.),
            ob("白银果实", 460.0, 380.0, 620.0, 420.0),
            ob("42 持有", 780.0, 385.0, 900.0, 415.0),
            ob("消耗1个，回复行动力", 450., 447., 750., 477.),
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

        for item in ["消耗2个白银果实", "消耗1个黄金果实", "消耗1个圣晶石", "消耗白银果实"] {
            let bad = [ob(item,400.,200.,900.,240.),ob("回复行动力",400.,250.,900.,290.),ob("决定",780.,530.,920.,580.)];
            assert!(matches!(op.step(&bad, false, &mut dev), OperationRoundResult::Fail {..}));
        }
        // Confirmation modal -> tap "决定"
        let confirm = vec![
            ob("要使用1个白银果实回复行动力吗？", 400.0, 260.0, 880.0, 310.0),
            ob("取消", 360.0, 530.0, 500.0, 580.0),
            ob("决定", 780.0, 530.0, 920.0, 580.0),
        ];
        let r2 = op.step(&confirm, false, &mut dev);
        assert!(matches!(
            r2,
            OperationRoundResult::Retry {
                tap: Some((850, 555)),
                ..
            }
        ));
        assert_eq!(op.apples_used(), 0);
        assert!(matches!(op.step(&confirm, false, &mut dev), OperationRoundResult::Wait { .. }));
        op.confirm_transition();
        op.confirm_transition();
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
            ob("消耗1个，回复行动力", 450., 480., 750., 510.),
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
            ob("消耗1个，回复行动力", 450., 287., 750., 317.),
            ob("青铜果实", 460.0, 340.0, 620.0, 380.0),
            ob("0个持有", 780.0, 340.0, 900.0, 380.0),
            ob("赤铜果实", 460.0, 460.0, 620.0, 500.0),
            ob("6个持有", 780.0, 460.0, 900.0, 500.0),
            ob("消耗1个，回复行动力", 450., 527., 750., 557.),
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

        // A verified row can still ignore a tap. Preserve the observed count.
        let mut op2 = ApRecoveryOp::new(ApplePolicy::PreferSmall);
        let available = vec![
            ob("2个持有", 780., 345., 900., 375.),
            ob("消耗1个", 460., 407., 760., 437.),
            ob("行动力回复", 540.0, 80.0, 720.0, 120.0),
            ob("青铜果实", 460.0, 340.0, 620.0, 380.0),
            ob("赤铜果实", 460.0, 460.0, 620.0, 500.0),
            ob("6个持有", 780.0, 460.0, 900.0, 500.0),
            ob("消耗1个，回复行动力", 450., 527., 750., 557.),
        ];
        let first = op2.step(&available, false, &mut dev);
        assert!(matches!(
            first,
            OperationRoundResult::Retry {
                tap: Some((540, 360)),
                ..
            }
        ));
        // Cooldown tick
        assert!(matches!(
            op2.step(&available, false, &mut dev),
            OperationRoundResult::Wait { .. }
        ));
        // Still on AP list (no confirm modal appeared) -> must fall back to Bronze at (540, 480).
        let second = op2.step(&available, false, &mut dev);
        assert_eq!(op2.known_counts()[0], Some(2));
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
            ob("消耗1个，回复行动力", 450., 287., 750., 317.),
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
            ob("要使用1个白银果实回复行动力吗？", 400.0, 260.0, 880.0, 310.0),
            ob("决定", 780.0, 530.0, 920.0, 580.0),
        ];
        assert!(matches!(
            op.step(&confirm, false, &mut dev),
            OperationRoundResult::Retry { .. }
        ));
        op.confirm_transition();
        assert_eq!(op.known_counts(), [Some(0), Some(0), Some(1), None]);

        // Cycle 2: top page opens with Gold=199, Silver=0. Since 青铜=0 & 赤铜=0 are remembered,
        // PreferSmall MUST NOT scroll down; it directly picks Gold at (540, 278).
        let top_page_silver_empty = vec![
            ob("行动力回复", 560.0, 125.0, 720.0, 160.0),
            ob("黄金果实", 460.0, 260.0, 620.0, 295.0),
            ob("199个持有", 760.0, 260.0, 880.0, 295.0),
            ob("消耗1个，回复行动力", 450., 325., 750., 355.),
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
