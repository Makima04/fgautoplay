//! Data types, configuration, report models, and UI coordinate constants for Auto-Raise.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Fixed horizontal centers of the 3 skill slots on `技能强化` (1280×720, calibrated on `13`/`14`/`15`).
pub const SKILL_SLOT_CENTERS: [(i32, i32); 3] = [(475, 265), (760, 265), (1045, 265)];
/// Fixed left-edge X coordinates of the 5 material slots on `灵基再临` & `技能强化` (pitch 176px).
pub const MATERIAL_SLOT_X0: [u32; 5] = [388, 564, 740, 916, 1092];
/// Fixed Y-starts of the 3 visible material title bands on `纯净棱镜兑换` (`18_pure_prism_shop.png`).
pub const SHOP_ROW_Y0: [u32; 3] = [120, 320, 520];
/// Bottom-right `强化` execution button center on `从者强化` / `灵基再临` / `技能强化`.
pub const ENHANCE_EXEC_BTN_POS: (i32, i32) = (1140, 670);
/// Pure Prism exchange modal controls (`19_pure_prism_modal.png`, 1280×720).
pub const SHOP_MODAL_MINUS_POS: (i32, i32) = (372, 330);
pub const SHOP_MODAL_PLUS_POS: (i32, i32) = (908, 330);
pub const SHOP_MODAL_SLIDER_X0: i32 = 418;
pub const SHOP_MODAL_SLIDER_X1: i32 = 852;
pub const SHOP_MODAL_SLIDER_Y: i32 = 330;
pub const SHOP_MODAL_CANCEL_POS: (i32, i32) = (468, 600);
pub const SHOP_MODAL_EXCHANGE_POS: (i32, i32) = (812, 599);
/// `主要获取来源` button center on `灵基再临` & `技能强化`, and its modal `关闭` center (1280×720).
pub const SOURCES_BTN_POS: (i32, i32) = (749, 400);
pub const SOURCES_MODAL_CLOSE_POS: (i32, i32) = (640, 638);
/// Direct in-place shortcut buttons keeping the selected servant loaded across `从者强化 <-> 灵基再临`.
/// - `前往灵基再临` sits in the lower-right box on `从者强化` (`07_servant_enhance_at_cap.png`: `(1052, 559)`).
/// - `前往强化从者` sits in the upper-right `灵基再临结果` box on `灵基再临` (`37_ascension_final_goto_enhance.png`: `(1048, 286)`).
pub(super) const GOTO_ASCENSION_BTN_ROI: [f64; 4] = [860.0, 510.0, 1220.0, 610.0];
pub(super) const GOTO_ASCENSION_BTN_POS: (i32, i32) = (1052, 559);
pub(super) const GOTO_SERVANT_ENHANCE_BTN_ROI: [f64; 4] = [860.0, 220.0, 1220.0, 360.0];
pub(super) const GOTO_SERVANT_ENHANCE_BTN_POS: (i32, i32) = (1048, 286);

/// Single material entry required for an ascension or skill upgrade step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnhanceItemCost {
    pub id: i32,
    pub name: String,
    pub amount: u32,
    pub pure_prism_buyable: bool,
    pub unit_pure_prisms: u32,
}

/// Material and QP requirements for one ascension or skill upgrade step.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnhanceStageCost {
    pub qp: u64,
    pub items: Vec<EnhanceItemCost>,
}

/// Full enhancement profile for a single CN servant loaded from `data/enhance_materials_cn.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServantEnhanceRecord {
    pub id: i32,
    pub name: String,
    #[serde(default)]
    pub class_name: String,
    #[serde(default)]
    pub class_cn: String,
    pub rarity: u8,
    pub natural_max_level: u8,
    /// 4 ascension stages: index 0 = Asc 0->1 .. index 3 = Asc 3->4.
    pub ascensions: Vec<EnhanceStageCost>,
    /// 8 skill stages: index 0 = Lv.1->2 .. index 7 = Lv.8->9 (never Lv.9->10).
    pub skills: Vec<EnhanceStageCost>,
}

impl ServantEnhanceRecord {
    /// Natural level cap for a given ascension stage (0..=4) without Holy Grails.
    pub fn cap_for_ascension(&self, asc: u8) -> u8 {
        let base = match self.rarity {
            5 => [50, 60, 70, 80, 90],
            4 => [40, 50, 60, 70, 80],
            3 => [30, 40, 50, 60, 70],
            2 => [25, 35, 45, 55, 65],
            _ => [20, 30, 40, 50, 60],
        };
        let idx = (asc as usize).min(4);
        base[idx].min(self.natural_max_level)
    }

    /// Infer the current ascension stage (0..=4) from the visible level cap (e.g. `60/60` -> Asc 2 for 4★).
    pub fn ascension_from_cap(&self, cap: u8) -> u8 {
        for asc in 0..=4u8 {
            if self.cap_for_ascension(asc) >= cap {
                return asc;
            }
        }
        4
    }

    /// Material requirement for ascending from `asc` -> `asc + 1` (0..=3).
    pub fn ascension_cost(&self, asc: u8) -> Option<&EnhanceStageCost> {
        self.ascensions.get(asc as usize)
    }

    /// Material requirement for upgrading a skill from `cur_lv` -> `cur_lv + 1` (`1..=8`).
    pub fn skill_cost(&self, cur_lv: u8) -> Option<&EnhanceStageCost> {
        if !(1..=8).contains(&cur_lv) {
            return None;
        }
        self.skills.get((cur_lv - 1) as usize)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct EnhanceDbFile {
    servants: Vec<ServantEnhanceRecord>,
}

/// Aggregated material summary used by GUI preview tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialPreviewRow {
    pub id: i32,
    pub name: String,
    pub total_amount: u32,
    pub pure_prism_buyable: bool,
    pub unit_pure_prisms: u32,
}

/// Static CN servant enhancement database loaded from `data/enhance_materials_cn.json`.
#[derive(Debug, Clone, Default)]
pub struct EnhanceDb {
    pub(super) servants: Vec<ServantEnhanceRecord>,
}

impl EnhanceDb {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let parsed: EnhanceDbFile = serde_json::from_str(&raw).unwrap_or_default();
        let mut servants = parsed.servants;
        servants.sort_by_key(|s| s.id);
        Self { servants }
    }

    pub fn from_records(mut servants: Vec<ServantEnhanceRecord>) -> Self {
        servants.sort_by_key(|s| s.id);
        Self { servants }
    }

    pub fn len(&self) -> usize {
        self.servants.len()
    }

    pub fn is_empty(&self) -> bool {
        self.servants.is_empty()
    }

    pub fn all(&self) -> &[ServantEnhanceRecord] {
        &self.servants
    }

    pub fn get(&self, id: i32) -> Option<&ServantEnhanceRecord> {
        self.servants
            .binary_search_by_key(&id, |s| s.id)
            .ok()
            .map(|i| &self.servants[i])
    }

    /// Estimate full material & QP requirements from Lv.1/1-1-1 to target for one servant.
    pub fn preview_requirements(
        &self,
        servant_id: i32,
        target_level: u8,
        target_skills: [u8; 3],
    ) -> (u64, Vec<MaterialPreviewRow>) {
        self.preview_queue_requirements(&[(servant_id, target_level, target_skills)])
    }

    /// Aggregate full material & QP requirements across an entire multi-servant queue
    /// (both ascensions and skills).
    pub fn preview_queue_requirements(
        &self,
        targets: &[(i32, u8, [u8; 3])],
    ) -> (u64, Vec<MaterialPreviewRow>) {
        self.preview_queue_requirements_scoped(targets, true, true)
    }

    /// Aggregate material & QP requirements across a multi-servant queue filtered by enabled
    /// stages (`include_level` for ascensions, `include_skills` for skill upgrades Lv.1..target).
    pub fn preview_queue_requirements_scoped(
        &self,
        targets: &[(i32, u8, [u8; 3])],
        include_level: bool,
        include_skills: bool,
    ) -> (u64, Vec<MaterialPreviewRow>) {
        let mut total_qp = 0u64;
        let mut agg: BTreeMap<i32, MaterialPreviewRow> = BTreeMap::new();

        for &(servant_id, target_level, target_skills) in targets {
            let Some(rec) = self.get(servant_id) else {
                continue;
            };
            let eff_lv = target_level.min(rec.natural_max_level);
            let mut add_stage = |stage: &EnhanceStageCost| {
                total_qp = total_qp.saturating_add(stage.qp);
                for item in &stage.items {
                    agg.entry(item.id)
                        .and_modify(|row| row.total_amount += item.amount)
                        .or_insert_with(|| MaterialPreviewRow {
                            id: item.id,
                            name: item.name.clone(),
                            total_amount: item.amount,
                            pure_prism_buyable: item.pure_prism_buyable,
                            unit_pure_prisms: item.unit_pure_prisms,
                        });
                }
            };

            if include_level {
                for asc in 0..4u8 {
                    if rec.cap_for_ascension(asc) < eff_lv {
                        if let Some(st) = rec.ascension_cost(asc) {
                            add_stage(st);
                        }
                    }
                }
            }
            if include_skills {
                for &target_sk in &target_skills {
                    let clamped = target_sk.min(9);
                    for lv in 1..clamped {
                        if let Some(st) = rec.skill_cost(lv) {
                            add_stage(st);
                        }
                    }
                }
            }
        }

        let mut rows: Vec<MaterialPreviewRow> = agg.into_values().collect();
        rows.sort_by(|a, b| {
            b.pure_prism_buyable
                .cmp(&a.pure_prism_buyable)
                .then_with(|| b.total_amount.cmp(&a.total_amount))
                .then_with(|| a.id.cmp(&b.id))
        });
        (total_qp, rows)
    }
}

/// One servant entry inside the multi-select Auto-Raise queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoRaiseTarget {
    pub servant_id: i32,
    /// Optional per-servant target level override (`None` inherits global `target_level`).
    #[serde(default)]
    pub target_level: Option<u8>,
    /// Optional per-servant target skill levels override (`None` inherits global `target_skills`).
    #[serde(default)]
    pub target_skills: Option<[u8; 3]>,
}

impl AutoRaiseTarget {
    pub fn new(servant_id: i32) -> Self {
        Self {
            servant_id,
            target_level: None,
            target_skills: None,
        }
    }
}

/// User-facing configuration for Auto-Raise (`config/auto_raise.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoRaiseConfig {
    /// Ordered multi-select queue of servants to automatically select and raise.
    pub queue: Vec<AutoRaiseTarget>,
    /// Legacy single-servant field kept for backward compatibility when `queue` is empty.
    pub servant_id: Option<i32>,
    /// Enable Servant Level-Up + Ascension (`从者强化` + `灵基再临`).
    pub raise_level: bool,
    /// Enable Servant Skill Enhancement (`技能强化`).
    pub raise_skills: bool,
    /// Default target level (always clamped to natural non-grail max level at runtime).
    pub target_level: u8,
    /// Default target levels for Skills 1/2/3 (always clamped to `<= 9`; never consumes Lore).
    pub target_skills: [u8; 3],
    /// Automatically purchase missing buyable materials with Pure Prisms (白方块).
    pub auto_buy_pure_prism: bool,
    /// Hard safety ceiling on Pure Prisms spent across the entire run.
    pub max_pure_prisms: u32,
    /// When a servant in the queue is missing unbuyable materials or not in active box,
    /// record the reason and continue to the next queued servant instead of halting the whole queue.
    pub continue_on_servant_blocked: bool,
}

impl Default for AutoRaiseConfig {
    fn default() -> Self {
        Self {
            queue: Vec::new(),
            servant_id: None,
            raise_level: true,
            raise_skills: true,
            target_level: 90,
            target_skills: [9, 9, 9],
            auto_buy_pure_prism: true,
            max_pure_prisms: 200,
            continue_on_servant_blocked: true,
        }
    }
}

impl AutoRaiseConfig {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
        cfg.sanitize();
        cfg
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        fs::write(path, body)
    }

    /// Enforce hard safety invariants (never auto-grail above 90, never upgrade skill to 10,
    /// and ensure at least one of `raise_level` / `raise_skills` is enabled).
    pub fn sanitize(&mut self) {
        if !self.raise_level && !self.raise_skills {
            self.raise_level = true;
            self.raise_skills = true;
        }
        self.target_level = self.target_level.clamp(1, 90);
        for sk in &mut self.target_skills {
            *sk = (*sk).clamp(1, 9);
        }
        // Migrate legacy single `servant_id` into `queue` if `queue` is empty.
        if self.queue.is_empty() {
            if let Some(id) = self.servant_id {
                if id > 0 {
                    self.queue.push(AutoRaiseTarget::new(id));
                }
            }
        }
        let mut seen = Vec::new();
        self.queue.retain(|t| {
            if t.servant_id <= 0 || seen.contains(&t.servant_id) {
                return false;
            }
            seen.push(t.servant_id);
            true
        });
        for t in &mut self.queue {
            if let Some(lv) = &mut t.target_level {
                *lv = (*lv).clamp(1, 90);
            }
            if let Some(sk) = &mut t.target_skills {
                for s in sk.iter_mut() {
                    *s = (*s).clamp(1, 9);
                }
            }
        }
    }

    /// Effective ordered targets; empty means "raise whichever servant is currently selected in game".
    pub fn effective_queue(&self) -> Vec<AutoRaiseTarget> {
        if !self.queue.is_empty() {
            return self.queue.clone();
        }
        if let Some(id) = self.servant_id {
            if id > 0 {
                return vec![AutoRaiseTarget::new(id)];
            }
        }
        Vec::new()
    }

    pub fn effective_target_level_for(
        &self,
        target: Option<&AutoRaiseTarget>,
        rec: Option<&ServantEnhanceRecord>,
    ) -> u8 {
        let desired = target
            .and_then(|t| t.target_level)
            .unwrap_or(self.target_level);
        let cap = rec.map(|r| r.natural_max_level).unwrap_or(90);
        desired.clamp(1, cap)
    }

    pub fn effective_target_skills_for(&self, target: Option<&AutoRaiseTarget>) -> [u8; 3] {
        let raw = target
            .and_then(|t| t.target_skills)
            .unwrap_or(self.target_skills);
        [raw[0].clamp(1, 9), raw[1].clamp(1, 9), raw[2].clamp(1, 9)]
    }

    pub fn effective_target_level(&self, rec: Option<&ServantEnhanceRecord>) -> u8 {
        self.effective_target_level_for(None, rec)
    }

    pub fn effective_target_skills(&self) -> [u8; 3] {
        self.effective_target_skills_for(None)
    }

    /// Initial execution stage honoring decoupled `raise_level` / `raise_skills` switches.
    pub fn initial_stage(&self) -> AutoRaiseStage {
        if self.raise_level {
            AutoRaiseStage::LevelUp
        } else {
            AutoRaiseStage::UpgradeSkills
        }
    }

    /// Concise CN mode label (`完整养成` / `仅升等级` / `仅升技能`).
    pub fn mode_label(&self) -> &'static str {
        match (self.raise_level, self.raise_skills) {
            (true, false) => "仅升等级",
            (false, true) => "仅升技能",
            _ => "完整养成",
        }
    }
}

/// Detected shortage of a specific enhancement material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialGap {
    pub item_name: String,
    pub needed: u32,
    pub owned: u32,
    pub deficit: u32,
    /// Minimum deficit required to unblock the immediate current stage (`<= deficit`).
    /// When future-stage batch expansion merges multiple remaining stages, `deficit` may exceed
    /// `step_deficit`; budget/balance/stock limits can gracefully clamp toward `step_deficit`.
    #[serde(default)]
    pub step_deficit: u32,
    pub buyable_with_pure_prism: bool,
    pub unit_pure_prisms: u32,
}

impl MaterialGap {
    pub fn min_step_deficit(&self) -> u32 {
        if self.step_deficit > 0 {
            self.step_deficit.min(self.deficit)
        } else {
            self.deficit
        }
    }

    pub fn total_pure_prisms(&self) -> u32 {
        self.deficit.saturating_mul(self.unit_pure_prisms)
    }

    pub fn min_step_pure_prisms(&self) -> u32 {
        self.min_step_deficit().saturating_mul(self.unit_pure_prisms)
    }
}

/// Per-servant outcome recorded when processing a multi-select queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServantRaiseOutcome {
    Completed,
    SkippedNotInBox,
    BlockedUnbuyable {
        stage: &'static str,
        gaps: Vec<MaterialGap>,
    },
    BlockedAutoBuyOff {
        stage: &'static str,
        gaps: Vec<MaterialGap>,
    },
    BlockedPurePrismStock {
        item_name: String,
        deficit: u32,
        remaining_stock: u32,
    },
    BlockedInsufficientPrisms {
        item_name: String,
        needed_prisms: u32,
        balance: u32,
    },
    BlockedPurePrismBudget {
        spent: u32,
        limit: u32,
        next_item: String,
        next_cost: u32,
    },
}

/// Execution summary for a single servant inside the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServantRaiseReport {
    pub servant_id: Option<i32>,
    pub servant_name: String,
    pub final_level: u8,
    pub final_skills: [u8; 3],
    pub outcome: ServantRaiseOutcome,
}

impl ServantRaiseReport {
    pub fn compact_cn(&self) -> String {
        let id_tag = self
            .servant_id
            .map_or_else(|| "当前从者".to_string(), |id| format!("#{id} {}", self.servant_name));
        match &self.outcome {
            ServantRaiseOutcome::Completed => format!(
                "{id_tag}: 完成 (Lv.{} / {}-{}-{})",
                self.final_level, self.final_skills[0], self.final_skills[1], self.final_skills[2]
            ),
            ServantRaiseOutcome::SkippedNotInBox => {
                format!("{id_tag}: 已跳过（未在持有从者中找到，可能在灵基保管室或已变还）")
            }
            ServantRaiseOutcome::BlockedUnbuyable { stage, gaps } => {
                let items = format_gaps(gaps);
                format!("{id_tag}: 已跳过（{stage}缺不可购买素材: {items}）")
            }
            ServantRaiseOutcome::BlockedAutoBuyOff { stage, gaps } => {
                let items = format_gaps(gaps);
                format!("{id_tag}: 已跳过（{stage}缺素材且未开白方块补货: {items}）")
            }
            ServantRaiseOutcome::BlockedPurePrismStock {
                item_name,
                deficit,
                remaining_stock,
            } => format!(
                "{id_tag}: 已跳过（白方块商店「{item_name}」库存不足: 缺 {deficit}，剩 {remaining_stock}）"
            ),
            ServantRaiseOutcome::BlockedInsufficientPrisms {
                item_name,
                needed_prisms,
                balance,
            } => format!(
                "{id_tag}: 已跳过（白方块余额不足: 买「{item_name}」需 {needed_prisms}，余 {balance}）"
            ),
            ServantRaiseOutcome::BlockedPurePrismBudget {
                spent,
                limit,
                next_item,
                next_cost,
            } => format!(
                "{id_tag}: 已跳过（白方块预算不足: 已耗 {spent}/{limit}，买「{next_item}」需 {next_cost}）"
            ),
        }
    }
}

fn format_gaps(gaps: &[MaterialGap]) -> String {
    gaps.iter()
        .map(|g| format!("{} 缺{}({}/{})", g.item_name, g.deficit, g.owned, g.needed))
        .collect::<Vec<_>>()
        .join("、")
}

/// Structured stop reason returned when Auto-Raise completes or halts safely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoRaiseStopReason {
    Completed {
        final_level: u8,
        final_skills: [u8; 3],
        pure_prisms_spent: u32,
    },
    QueueFinished {
        reports: Vec<ServantRaiseReport>,
        pure_prisms_spent: u32,
    },
    InsufficientEmbers {
        current_level: u8,
        target_level: u8,
    },
    InsufficientQp {
        stage: &'static str,
    },
    UnbuyableMaterial {
        stage: &'static str,
        gaps: Vec<MaterialGap>,
    },
    MaterialShortageAutoBuyOff {
        stage: &'static str,
        gaps: Vec<MaterialGap>,
    },
    InsufficientPurePrisms {
        item_name: String,
        needed_prisms: u32,
        balance: u32,
    },
    PurePrismStockExhausted {
        item_name: String,
        deficit: u32,
        remaining_stock: u32,
    },
    PurePrismBudgetExceeded {
        spent: u32,
        limit: u32,
        next_item: String,
        next_cost: u32,
    },
    RetryLimitExceeded {
        detail: String,
    },
}

impl AutoRaiseStopReason {
    pub fn is_completed(&self) -> bool {
        matches!(
            self,
            AutoRaiseStopReason::Completed { .. } | AutoRaiseStopReason::QueueFinished { .. }
        )
    }

    pub fn summary_cn(&self) -> String {
        match self {
            AutoRaiseStopReason::Completed {
                final_level,
                final_skills,
                pure_prisms_spent,
            } => format!(
                "养成完成: Lv.{final_level} | 技能 {}-{}-{} | 消耗白方块 {pure_prisms_spent}",
                final_skills[0], final_skills[1], final_skills[2]
            ),
            AutoRaiseStopReason::QueueFinished {
                reports,
                pure_prisms_spent,
            } => {
                let done = reports
                    .iter()
                    .filter(|r| matches!(r.outcome, ServantRaiseOutcome::Completed))
                    .count();
                let skipped = reports.len().saturating_sub(done);
                let details = reports
                    .iter()
                    .map(|r| r.compact_cn())
                    .collect::<Vec<_>>()
                    .join("；");
                format!(
                    "队列养成结束: 完成 {done} 名，跳过/阻塞 {skipped} 名 | 消耗白方块 {pure_prisms_spent} | {details}"
                )
            }
            AutoRaiseStopReason::InsufficientEmbers {
                current_level,
                target_level,
            } => format!("种火不足已停机: 当前 Lv.{current_level} / 目标 Lv.{target_level}"),
            AutoRaiseStopReason::InsufficientQp { stage } => {
                format!("量子 (QP) 不足已停机 (阶段: {stage})")
            }
            AutoRaiseStopReason::UnbuyableMaterial { stage, gaps } => {
                format!("素材不足且白方块无法购买 ({stage}): {}", format_gaps(gaps))
            }
            AutoRaiseStopReason::MaterialShortageAutoBuyOff { stage, gaps } => {
                format!(
                    "素材不足 (未开启白方块自动购买, {stage}): {}",
                    format_gaps(gaps)
                )
            }
            AutoRaiseStopReason::InsufficientPurePrisms {
                item_name,
                needed_prisms,
                balance,
            } => format!(
                "白方块余额不足已停机: 购买「{item_name}」需 {needed_prisms} 白方块，当前仅剩 {balance}"
            ),
            AutoRaiseStopReason::PurePrismStockExhausted {
                item_name,
                deficit,
                remaining_stock,
            } => format!(
                "白方块商店库存不足已停机: 「{item_name}」缺 {deficit} 个，商店仅剩 {remaining_stock} 个"
            ),
            AutoRaiseStopReason::PurePrismBudgetExceeded {
                spent,
                limit,
                next_item,
                next_cost,
            } => format!(
                "触发白方块预算上限 ({limit}): 已耗 {spent}，继续买「{next_item}」还需 {next_cost}"
            ),
            AutoRaiseStopReason::RetryLimitExceeded { detail } => {
                if detail.starts_with("pure_prism_qty_ocr") {
                    "白方块兑换弹窗数量识别超时，已安全停机".to_string()
                } else if detail.starts_with("pure_prism_qty") {
                    "白方块兑换数量调节多次未收敛，已安全停机".to_string()
                } else if detail.starts_with("pure_prism_restock_no_progress") {
                    format!("白方块补货后素材缺口未减少，已触发防死循环熔断停机（{detail}）")
                } else if detail.starts_with("goto_") && detail.contains("unknown_screen") {
                    "自动导航长时间处于未识别画面，已安全停机（请确认游戏在主页或菜单界面）".to_string()
                } else if detail.starts_with("goto_") {
                    format!("自动导航切换界面超时已停机（{detail}）")
                } else {
                    format!("连续重试超限已停机: {detail}")
                }
            }
        }
    }
}

/// Active phase inside `AutoRaiseOp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRaiseStage {
    SelectServant,
    LevelUp,
    Ascend,
    UpgradeSkills,
    BuyPurePrism,
    Done,
}

impl AutoRaiseStage {
    pub fn label(self) -> &'static str {
        match self {
            AutoRaiseStage::SelectServant => "自动选人",
            AutoRaiseStage::LevelUp => "从者升级",
            AutoRaiseStage::Ascend => "灵基再临",
            AutoRaiseStage::UpgradeSkills => "技能强化",
            AutoRaiseStage::BuyPurePrism => "白方块补货",
            AutoRaiseStage::Done => "已完成",
        }
    }
}

