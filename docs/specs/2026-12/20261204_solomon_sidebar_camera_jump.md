# Spec: 通用大地图 2D 拖动搜寻视野外节点（修复所罗门及任意地图视野外目标卡死）与进度同步

## 1. 目标与问题 (Goal)
- 解决 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) `L76958–L77065` 与真机实测复现的大地图视野外目标卡死问题：
  1. 在 **终局特异点 所罗门**（或任何玩家手动拖偏/并行节点大地图）中，当前视野内的 `Ⅱ之座` 已 `镇压完毕`，其余 5 根未镇压魔神柱（`Ⅲ之座`～`Ⅶ之座`）全部位于当前视野之外；
  2. 实机验证确认：点击所罗门左侧魔神柱列表仅切换顶部状态栏（`攻击诱导中` / `原理抑制中`），**不会移动地图镜头**；退回 `管理室 (HOME)` 再重进也仍落回原视野，导致反复 `recenter_map_home` 直至 `map_stuck`；
  3. [0108_终局特异点.json](file:///Users/makima/program/fgo_autoplay/data/quests/main/0108_终局特异点.json) 使用 Unicode 罗马数字 `Ⅰ..Ⅹ` 与 `Ⅱ／情报室佛劳洛斯` 格式，与 Vision OCR 输出的 ASCII `I`/`II` 及 Boss 卡去前缀标题 `情报室佛劳洛斯 最终战` 不匹配，导致 `story_progress` 停留在 `Ⅰ之座`。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - 本项目 [loop_runner/mod.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/loop_runner/mod.rs) 已有 `HOME` 章节列表双向滑动搜寻（`home_scroll`）与 `STORY_MAP` 左侧栏屏蔽（`in_solomon_sidebar`）；
  - 真机实测（`live_before.png` / `live_after_jump.png`）证实 FGO 大地图探索视野外节点的原生交互是拖动地图画布（`swipe`）。
- **采用/借鉴的核心思路**：
  - 在 `Screen::StoryMap` 保持现有主地图检测（`下一个` / 2× 放大 OCR / `story_progress` / 橙红角标，所罗门排除 `x < 235` 左侧栏）绝对优先；
  - 当当前视野连续无目标（`streak >= 4`）时，在中央安全画布区（`x: 360..920, y: 195..485`，避开所罗门左侧栏、顶栏和底栏 HUD）按 **10 步 2D 螺旋扫描（`MAP_PAN_SWIPES`：上→左→左→下→下→右→右→右→上→上）** 主动拖动地图，每步拖动后冷却 `MAP_PAN_COOLDOWN = 2` 帧等待地图惯性静止，再由主地图检测立刻识别并点击新露出的未通关节点；
  - 仅在 10 步全图扫描仍未找到任何目标时，才回退到 `recenter_map_home`（退回 `管理室` 重进）与 `map_stuck`；
  - 在 `story_progress.rs` 中归一化 Unicode 罗马数字 `Ⅰ..Ⅹ` → `i..x`（并防止 `ii之座` 误子串匹配 `i之座`），同时支持按 `／`/`/` 去前缀匹配所罗门 Boss 战标题。
- **不采用某些方案的原因**：
  - 实机验证点击所罗门左侧栏仅切换顶栏信息而不移动镜头，故放弃侧边栏点击跳镜头方案，采用对所有特异点/异闻带都通用的 2D 画布拖动搜寻。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：新增 `MAP_PAN_SWIPES` 10 步 2D 扫描与 `map_pan_steps` 状态管理（找到节点/离开地图后清零）；
  - `rust/crates/fgo-scene/src/story_progress.rs`：Unicode 罗马数字归一化、防 `i之座`/`ii之座` 子串误配、去 `／` 前缀匹配；
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs` & `story_progress.rs`：单元测试与真机实测验证。
- **不改（Non-Goals）**：
  - 不修改 `fgo-battle`、`fgo-detect` 模板或战斗策略。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：`rust/crates/fgo-scene/src/{loop_runner/mod.rs, loop_runner/tests.rs, story_progress.rs}`。
- 边界情况：
  - 当前视野内已有可点目标时，`pan_map` 绝不触发；
  - 拖动起终点严格限制在 `x: 360..920, y: 195..485`，不会误触左侧魔神柱列表或底栏按钮；
  - 10 步扫描耗尽仍无目标时，仍按原机制触发 `recenter_map_home` 及最终 `map_stuck`。

## 5. 验收标准 (Definition of Done)
- [ ] 单测验证：视野内无目标时按 2D 螺旋扫描主动 `pan_map`，待目标进入视野后立即 `tap_next` 并清零 `map_pan_steps`；
- [ ] 单测验证：全图扫描耗尽后仍正确回退 `recenter_map_home` 与 `map_stuck`；
- [ ] 单测验证：`story_progress` 正确同步所罗门罗马数字与 Boss 标题且不发生 `Ⅰ之座`/`Ⅱ之座` 子串误配；
- [ ] `fgo-scene` / `fgo-gui` 编译测试通过且 `cargo build --release -p fgo-gui` 无新增警告；
- [ ] 真机实测（`127.0.0.1:5555`）：当目标节点不在当前视野内时，自动拖动地图找到视野外的未镇压魔神柱节点并成功点击进入关卡抽屉。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
