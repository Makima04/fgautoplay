# Feature Spec: 借鉴 ZZZ-OneDragon 工程架构落地 P0–P2

> Date: 2026-12-04  
> Reference: `OneDragon-Anything/ZenlessZoneZero-OneDragon` (`src/one_dragon/base`)

## 1. 目标与问题 (Goal)
- **P0（回归测试闭环）**：在 GUI 中提供“一键导出回归样本包（原始帧 PNG + Vision OCR 框 JSON + FSM/动作元数据 JSON）”，并在触发 `unknown_limit` 停机时自动落盘，把识别问题排查与回归测试变成确定性闭环。
- **P1（声明式页面导航图 + `Operation` 子流程抽象）**：引入声明式 `ScreenGraph`（BFS 最短路径 `goto_screen`）与统一的 `OperationRoundResult` / `OperationGuard` 重试冷却抽象，解耦误入支线菜单（如御主任务、礼物箱、御主装备、主菜单浮层）的通用自愈退出与 AP 恢复策略。
- **P2（FGO 一条龙任务管线 + `RunRecord` 持久化）**：按账号隔离持久化每日任务运行记录（支持国服 04:00 日切判定），提供可编排任务队列（领礼物箱 / 领御主任务 / 主线推进 / 周回定次刷本 + 苹果策略）并在 `fgo-gui` 中提供独立队列管理面板。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`OneDragon-Anything/ZenlessZoneZero-OneDragon`（`screen_info` + BFS `goto_screen`、`Operation` / `OperationRoundResult`、`devtools/screenshot_helper`、`AppRunRecord`、`OneDragonApp`）、`Fate-Grand-Automata (FGA)`、`hgjazhgj/FGO-py`。
- **采用/借鉴的核心思路**：
  1. 页面拓扑图与 BFS 最短路径跳转（解耦当前界面与目标界面路径）。
  2. `OperationRoundResult`（`Success / Retry / Wait / Fail`）+ 节点级重试/冷却守卫。
  3. 现场截图 + OCR 原始结果一键打包离线回归。
  4. 多账号 `RunRecord` + 顺序任务管线。
- **不采用的方案**：
  - 不采用 ZZZ-OneDragon 的 YAML 战斗规则脚本（保持 `fgo-battle` Physics-First 前向搜索）。
  - 不采用外部消息推送渠道（按用户需求省略）。
  - 不新增外部 crates.io 依赖，保持 Pure Rust 零额外依赖。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - **P0**：`fgo-scene/src/vision_ocr.rs`（`OcrBox` 补全 `Serialize`）、`fgo-scene/src/regression_pack.rs`、`fgo-gui/src/worker.rs`、`fgo-gui/src/main.rs`。
  - **P1**：`fgo-scene/src/screen_graph.rs`、`fgo-scene/src/operation.rs`、`fgo-scene/src/loop_runner/mod.rs`、`fgo-scene/src/ocr_screen.rs`。
  - **P2**：`fgo-scene/src/run_record.rs`、`fgo-scene/src/pipeline.rs`、`fgo-gui/src/pipeline_tab.rs`、`fgo-gui/src/worker.rs`、`fgo-gui/src/main.rs`。
- **不改（Non-Goals）**：
  - 不修改 `fgo-battle` 物理战斗模型与打分策略。
  - 不修改 `fgo-device` Scrcpy/ADB 传输层。
  - 不破坏原有“启动自动推进 / 单帧截屏”行为。

## 4. 接口与状态契约 (Design Contract)
- **新增数据/配置路径（均具备安全默认值与损坏回退）**：
  - `artifacts/regression/<ts>_<screen>/{frame.png, ocr_boxes.json, meta.json}`
  - `config/run_records.json`（按 `account_name` 隔离，支持 04:00 日切）
  - `config/pipeline.json`（默认 `ApplePolicy::Stop`，任务可独立勾选）
- **边界情况处理**：
  - 非 macOS 下 `ocr_image` 返回空列表时仍正常落盘与回放。
  - `dry_run` 下所有任务与操作严格只观测不点击。
  - 现有 `SceneRunner` 单模式默认关闭自动吃苹果（`ApplePolicy::Stop`），保持 `Screen::ApEmpty => stop("ap_empty")` 的向后兼容。

## 5. 验收标准 (Definition of Done)
- [x] P0：`regression_pack` 单元测试（含真实样本 `artifacts/raw/03_map.png` 导出与回放）通过，GUI 支持一键导出且 `unknown_limit` 自动落盘。
- [x] P1：`screen_graph`（BFS 最短路径 + 误入菜单退出）、`operation`（重试/冷却/`GotoScreenOp`/`ApRecoveryOp`）单元测试通过，全量旧测试无退化。
- [x] P2：`run_record`（多账号隔离 + 04:00 日切）、`pipeline`（队列推进/跳过已完成/失败中止/战报汇总）单元测试通过，GUI 可编辑并运行一条龙队列。
- [x] `fgo-scene` / `fgo-detect` / `fgo-device` / `fgo-gui` 全部通过且新增代码零编译警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
