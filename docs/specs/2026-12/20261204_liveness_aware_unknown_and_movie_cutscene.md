# Feature Spec: 活性感知（Liveness-Aware）防卡死判定与 `Screen::Movie` 过场演出识别

> Date: 2026-12-04  
> Log & Sample Evidence: `logs/latest.log` (`T747`–`T783`), `artifacts/regression/1796361013_unknown`

## 1. 目标与问题 (Goal)
- 解决主线长过场演出/动画/Boss 开场动画（如终局特异点盖提亚开场 25–45 秒台词与动画演出，无 `跳过` 按钮）被固定 `unknown_limit = 35` 帧误判卡死停机的问题。
- 用基于视觉帧差（`64×36` 缩略图步间差 + 窗口跨帧差）与 OCR 字幕推进的**双信号活性监测**替代单纯固定帧计数，并正式启用预留的 `Screen::Movie` 状态，做到：**动态演出耐心等、真静止未知页按时停、可跳过视频轻触唤出 `SKIP`**。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`ZenlessZoneZero-OneDragon`（过场/加载等待与超时分离）、`Fate-Grand-Automata`（动画等待与点击唤出跳过）、通用视觉卡死检测（降采样 MAD 帧差 + 长窗口锚点防微动粒子作弊）。
- **采用的核心思路**：
  1. 极速 `64×36` 灰度缩略图计算步间 MAD (`step_mad`) + 6 帧窗口锚点 MAD (`window_mad`)，耗时 `< 0.1ms`；
  2. 结合归一化 OCR 文本变化（忽略标点/破折号抖动，要求字符变化 `>= 2`），将单一 `unknown_streak` 拆为 `static_streak`（真静止卡死）与 `active_streak`（动态演出时长熔断）；
  3. 识别无菜单按钮 + 底部居中字幕 / 黑边 / 持续运动为 `Screen::Movie`，日志与 GUI 直接展示 `MOVIE` 演出状态。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - 新增 `rust/crates/fgo-scene/src/liveness.rs`（`LivenessTracker`、`LivenessReport`、`has_bottom_subtitle`、`has_cinema_letterbox`）。
  - `rust/crates/fgo-detect/src/screens.rs`：将 `Screen::Movie` 移出 `UNIMPLEMENTED`。
  - `rust/crates/fgo-scene/src/fsm.rs`：在 `Navigating` / `FormingParty` / `InStory` / `PostBattle` 允许 `Screen::Movie`。
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：接入 `LivenessTracker`、`Screen::Movie` 识别、无字幕纯视频试探轻触唤出跳过，以及动态/静止双熔断。
- **不改（Non-Goals）**：
  - 不修改 `Battle:Anim` 已有的 200 帧战斗动画容忍逻辑。
  - 不修改 `fgo-battle` 战斗策略。

## 4. 验收标准 (Definition of Done)
- [x] `liveness.rs` 单元测试：
  - 真实回归样本 `artifacts/regression/1796361013_unknown/frame.png` 识别出底部居中字幕与无菜单特征；
  - 模拟盖提亚开场连续 50 帧动态/字幕推进：不断重置 `static_streak`，识别为 `is_movie = true`，绝不触发 `unknown_limit`；
  - 模拟静止未知菜单（含微弱粒子抖动 `step_mad < 4` 且文本不变）：`static_streak` 稳步累加并在 `unknown_limit` 准确停机；
  - 模拟超过安全总上限（`MAX_ACTIVE_TICKS`）的死循环动态画面：仍触发熔断停机。
- [x] `cargo test -p fgo-scene -- liveness fsm movie_cutscene` 全过，且 `cargo check --release -p fgo-gui` 0 警告。
