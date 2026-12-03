# Spec: 修复所罗门魔神柱地图侧边栏卡死与 `QuestDetail` 状态锁死问题

## 1. 目标与问题 (Goal)
- 解决 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) `T857..T976` 及真机截图复现的两段卡死问题：
  1. `T857..T922`：所罗门魔神柱地图（`冠位时间神殿 所罗门`）左侧 `x < 235` 的 6 柱魔神柱侧边列表持续拦截 `next_node` / 橙红角标，导致连续 66 帧点击侧边栏（`x=95..116`）原地切换焦点，无法点开地图中间节点；
  2. `T945..T976`：`Screen::QuestDetail` 首帧抢点后提前强制切入 `FlowState::SelectingSupport`，锁死 `QuestDetail` 自身 `attempt 2/4..4/4` 重试通道；同时 `advance_unknown_counters` 因偶发加载关键词清零 `unknown_streak` 阻断 `12 帧回退 Init`，且所罗门 Boss 卡在 `任务进行度` 漏检时缺少对 `最终战`/`Boss Battle`/`APO`/分行 `推荐`+`等级` 的兜底识别。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - 本项目 `fsm.rs`：`FlowState::Navigating` 白名单已完整覆盖 `QuestDetail`、`StoryMap`、`Support`、`Formation`、`Story`、`Dialog`、`Banner`、`EmptySpot`，且 `fsm::tests::state_transitions_follow_fgo_lifecycle` 明确由 `Screen::Support` 触发向 `FlowState::SelectingSupport` 的转移。
  - 本项目 `map_nav.rs`：已有对左下御主/活动角标区域（`x < 500 && y > 500`）和顶栏/右下菜单的排除机制。
- **采用/借鉴的核心思路**：
  - 遵循 `fsm.rs` 原生状态契约：在 `Screen::QuestDetail` 保持 `FlowState::Navigating`，配合首帧防抖，使未跳入助战时 `attempt 2/4..4/4` 自动变坐标重试直至进入 `Support` 或触发 `quest_stuck`；
  - 将 `advance_unknown_counters` 的非动画态 `Init` 重同步改为基于总连续 `UNKNOWN` 帧 `self.streak >= unknown_resync_threshold()`；
  - 检测到所罗门魔神柱侧边列表时，过滤 `x < 235, y: 80..500` 侧边栏区域对 `next_node` / `下一个` / `find_map_quest_badges` 的干扰；
  - 扩展 `match_quest_detail` 兼容所罗门 `最终战` / `Boss Battle` / `APO` / 分行 `推荐`+`等级` 卡片。
- **不采用某些方案的原因**：
  - 不为特定魔神柱写死固定屏幕坐标（因为地图可手动拖动/缩放），只排除固定位置的左侧列表区域。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：
    - 移除 `Screen::QuestDetail` 提前强设 `FlowState::SelectingSupport`；新增 `streak == 1 && quest_tap_attempts == 0` 1 帧防抖；
    - `advance_unknown_counters` 使用 `self.streak` 触发 `unknown_resync_threshold()` 回退 `Init`；
    - `Screen::StoryMap` 在所罗门侧边栏存在时过滤 `x < 235, y: 80..500` 侧边栏命中。
  - `rust/crates/fgo-scene/src/ocr_screen.rs`：扩展 `match_quest_detail` 兼容所罗门 Boss Battle 卡片。
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs` & `ocr_screen.rs`：补齐单元测试与真机回归测试。
- **不改（Non-Goals）**：
  - 不修改 `fgo-battle`、`fgo-detect/src/battle_vision.rs` 与战斗动画超时阈值。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：`rust/crates/fgo-scene/src/{loop_runner/mod.rs, loop_runner/tests.rs, ocr_screen.rs}`。
- 边界情况：
  - 普通章节地图无所罗门侧边栏特征时，全图检索行为保持不变；
  - 正常 `EmptySpot`（无卡片）仍正确返回 `EmptySpot` 并关闭，不被所罗门地图误触发。

## 5. 验收标准 (Definition of Done)
- [ ] `QuestDetail` 未跳转时自动在 `Navigating` 状态下重试 `attempt 1..4` 并在第 5 次停机 `quest_stuck`；
- [ ] `advance_unknown_counters` 在偶发加载 OCR 闪烁下仍于 `streak == 12` 回退 `Init`；
- [ ] 所罗门地图存在左侧魔神柱列表时，过滤 `x < 235` 侧边栏并准确点击地图主节点（如 `II之座`）；
- [ ] 所罗门 Boss Battle 卡实测 OCR 框（含 `APO`、分行 `推荐`+`等级`、`最终战`）准确判为 `Screen::QuestDetail`；
- [ ] `fgo-scene` 与 `fgo-gui` 测试通过，且 `cargo build --release -p fgo-gui` 编译无新增警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
