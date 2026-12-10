# Root-Fix Spec: 从者详情页 Tier-3 主动识别与 `LivenessTracker` 静态密集 UI 误判 `MOVIE` 根治

> Date: 2026-12-08  
> Log & Sample Evidence: `logs/latest.log` (`L115324–L115335`, `L115451–L115511`), `artifacts/regression/1796697886_unknown/`  
> Root-Cause Gate: Linear `rc:ocr-gap` (12 ≥ 3) & `rc:fixed-threshold` (9 ≥ 3) — `problem:root-fix`

## 1. 目标与问题 (Goal)
- **现象 1**：迦勒底之门清本（强化/幕间）结算确认「幕间物语开放 / 强化奖励 / 从者币获得」后，游戏自动弹出从者详情页（`能力 / 资料 / 战斗形象 / 语音`）。该页未被 Tier-3 `ocr_screen.rs` 识别，且左上角银白菱形 `◀关闭` 易被 Vision OCR 漏检。
- **现象 2（结构性根因）**：当任何未被识别的静态/密集 UI 界面漏检了 `关闭`/`返回` 按钮时，`LivenessTracker` 的 `subtitle_progress = text_changed && !has_menu_ui` 未限定底部字幕区、也未对框序排序或排除密集 UI，导致 39 框 OCR 抖动（`新1`↔`新！`、框序互换、`标记` 偶发漏检）在画面完全静止（`mad = 0.3..1.2`）时每帧触发 `is_alive = true → Screen::Movie`，造成 `UNKNOWN ↔ MOVIE` 来回横跳、`UNKNOWN` 连续计数反复清零为 `1`，彻底饿死 `UNKNOWN_CLOSE_AFTER = 6` 的兜底关闭并空等 450 帧。
- **目标**：
  1. 在 Tier-3 `ocr_screen.rs` 的 `match_dialog`（Rule 6b2 `ocr_dialog_servant_profile_close`）中统一识别从者详情页（`能力 / 资料 / 战斗形象 / 语音`），首帧直接点击左上角 `关闭` 或安全坐标 `(42, 42)` 关闭；
  2. 在 `liveness.rs` 从结构上根治静态/密集 UI 被误判为 `Screen::Movie` 的缺陷，同时完整保留真正过场动画/底部字幕演出（如盖提亚开场）的等待能力。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：
  - `Fate-Grand-Automata (FGA)` / `FGO-py`：将从者详情、意外弹窗作为一等可关闭状态显式识别，而非依赖通用超时兜底。
  - `ZenlessZoneZero-OneDragon` 及通用视频活性检测：区分“过场字幕推进”与“密集菜单界面”，字幕变化检测严格限定在字幕 ROI 并做空间排序去抖。
- **采用的核心思路**：
  1. **OCR-First 一等分类**：利用从者详情页顶部稳定页签栏（`y ∈ [70, 200]` 命中 `能力 / 资料 / 战斗形象 / 语音` 中至少 3 项，并容忍最右页签 `语音`→`语言` OCR 混淆）直接纳入 `match_dialog` Rule 6b2 分类为 `Screen::Dialog`（`ocr_dialog_servant_profile_close`）并点击 `关闭` 框中心或 `(42, 42)`——既覆盖所有非战斗状态（`Init`/`Navigating`/`SelectingSupport`/`FormingParty`/`InStory`/`PostBattle`），又与既有的 `个人资料`/`角色详细` 归类保持单一事实源；
  2. **正交 UI 守卫 + 底部字幕专属对比**：`LivenessTracker` 增加 `is_structured_ui` 守卫（显式按钮词或密集文本 `boxes.len() > 8` 一律视为 UI 而非电影），并将 `subtitle_progress` 严格限定为 `has_subtitle` 成立时的底部字幕区（`x ∈ [100, 1180], y ∈ [500, 715]`）按 `(y_bucket, x0)` 排序后的文本变化。
- **不采用模板匹配 `◀关闭` 的原因**：银白高光菱形底与不同分辨率缩放会导致模板和单字 OCR 均不稳定；四页签结构锚点抗背景/从者立绘变化，零硬编码从者名。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/ocr_screen.rs`：新增 `pub fn find_servant_detail_close_tap`，并接入 `match_dialog` Rule 6b2 返回 `Screen::Dialog` (`ocr_dialog_servant_profile_close`)。
  - `rust/crates/fgo-scene/src/liveness.rs` & `lib.rs`：新增并导出 `is_structured_ui` 守卫；`subtitle_progress` 仅在 `has_subtitle` 成立时对排序后的底部字幕区文本做变化判定。
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：复用 `ocr_screen::find_servant_detail_close_tap` 消除重复实现。
  - `rust/crates/fgo-scene/src/liveness.rs`、`ocr_screen.rs`、`loop_runner/tests.rs`：补齐单元测试与真实回归样本 `artifacts/regression/1796697886_unknown` 验证；修复 `tests.rs` 对易变 `logs/last_unknown.png` 硬编码右上角 `X` 的断言耦合。
- **不改（Non-Goals）**：
  - 不修改 `auto_raise.rs`、`roster_scanner.rs`、`fgo-battle` 任何策略或 `Battle:Anim` 逻辑。
  - 不新增任何针对特定从者 ID 或名字的特判。

## 4. 接口与状态契约 (Design Contract)
- `ocr_screen::find_servant_detail_close_tap(boxes: &[OcrBox]) -> Option<(i32, i32)>`：
  - 守卫：排除 `BattleCommand`（`has_command_back_button`）及战斗/助战/编队/结算/AP 提示页；
  - 条件：在页签区 `y ∈ [70, 200]` 命中 `["能力", "资料", "战斗形象", "语音"]` 中至少 3 项（允许最右页签 `x ≥ 1040` 将 `语音` 误识为 `语言`）；
  - 返回：优先返回左上角 `(x ≤ 140, y ≤ 95)` 含 `关闭` 的 OCR 框中心，否则回退 `(42, 42)`。
- `liveness::is_structured_ui(boxes: &[OcrBox]) -> bool`：
  - `has_menu_or_button_ui(boxes) || boxes.len() > 8`；
  - `LivenessTracker::observe` 中：`visual_motion`、`subtitle_progress`、`is_movie` 全部要求 `!is_ui`；且 `subtitle_progress` 要求 `has_subtitle && subtitle_text_changed`，仅对比按 `(y / 24, x0)` 排序后的底部字幕区文本。

## 5. 验收标准 (Definition of Done)
- [x] `ocr_screen.rs` 单测：
  - 从者详情页（含真实样本 `artifacts/regression/1796697886_unknown/ocr_boxes.json` 及 `语音`→`语言` 混淆变体）在 `Init`/`PostBattle`/`Navigating`/`SelectingSupport`/`FormingParty` 均直接命中 `Screen::Dialog` (`ocr_dialog_servant_profile_close`, tap `(42, 42)` 或 `关闭` 中心)；
  - 剧情对话正文中偶然提及 `能力`/`资料`/`语音`（不在顶部页签带）绝不误判。
- [x] `liveness.rs` 单测：
  - 真实样本 `artifacts/regression/1796697886_unknown` 连续 35 帧带 OCR 框序互换与 `新1`/`新！`/`标记` 抖动，绝不触发 `is_alive` 或 `is_movie`，`static_streak` 单调递增至 `35`；
  - 稀疏未知静态弹窗（4 框位于画面中上部、无 `关闭`、带文字抖动）同样不触发 `is_alive`/`is_movie`；
  - 既有 `1796361013_unknown`（盖提亚底部字幕过场）与 50 帧字幕推进测试全部保持通过，且多行静止字幕框序互换不伪造活性。
- [x] `loop_runner/tests.rs`：`SceneRunner::tick` 端到端加载真实样本 `1796697886_unknown/frame.png`，首帧即以 `DIALOG / confirm` 点击 `(42, 42)` 关闭，不再出现 `UNKNOWN ↔ MOVIE` 震荡。
- [x] `fgo-scene` 相关测试 19/19 全过，且 `cargo build --release -p fgo-gui` 编译通过（本次改动文件 0 警告）。注：工作区另有未触及的既有 WIP 问题（`fgo-battle` 测试编译失败与 `fgo-detect` 对易变 `last_unknown.png` 硬编码右上角 `X` 断言），保持范围隔离未顺手修改。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
