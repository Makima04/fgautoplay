# Spec: 修复 `QuestDetail` 无冷却连点与偏移出界导致的 `quest_stuck`

## 1. 目标与问题 (Goal)
- 解决 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) `T324..T328` 及真机截图复现的 `quest_stuck` 误停机：
  1. 从黑屏过渡结束进入 `QuestDetail` 首帧（`T324 streak=1`）到第 5 帧触发 `quest_stuck`（`T328`）总共仅耗时 **0.9 秒**（`165ms + 200ms + 205ms + 197ms + 159ms`），因为 `Screen::QuestDetail` 没有任何冷却（`quest_cool`）与首帧入场防抖，连续 4 次点击在动画未结束/弹窗未弹出前就已打满并停机；
  2. `ocr_screen.rs` 将 `"无战斗"` 放在 `find_box_in` 前排，导致 `ocr_tap` 优先选中卡片右上角小角标 `(1170, 139)`；同时 `attempt=3` 使用 `+135` 偏移落在 `(688, 354)`（卡片底边 `y≈260` 下方空白处），`attempt=4` 又退回 `(1170, 139)` 重复点击同一边缘位置。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - 本项目 `loop_runner/mod.rs`：同类导航界面 `Home`（`home_cool = TAP_COOLDOWN`）、`StoryMap`（`map_cool = TAP_COOLDOWN` + `streak == 1` `map_fadein_wait`）、`Formation`（`form_cool = TAP_COOLDOWN`）、`EmptySpot`（`empty_cool = TAP_COOLDOWN`）均有 3 tick 冷却，唯有 `QuestDetail` 缺少冷却且直接连点。
- **采用/借鉴的核心思路**：
  - 为 `Screen::QuestDetail` 增加 `quest_cool`（`TAP_COOLDOWN = 3`），在每次点击卡片后等待游戏弹窗/助战页过渡完成再判定是否需要下一轮重试（`quest_tap_attempts` 不再在 0.7s 内打光）；
  - 改善 `QuestDetail` 点击点定位与 4 次重试落点：
    - `ocr_screen.rs` `match_quest_detail` 优先锚定卡片主体文本（`"消费AP"` / `"消耗AP"` / `"AP"` / `"APO"` / `"任务进行度"` / `"最终战"` / `"Main Quest"`），仅在缺失时才退回右上角 `"无战斗"` 并向下偏移回卡片中线（`cy + 45`）；
    - `loop_runner/mod.rs` 4 次重试（`0..4`）统一落在首张任务卡片内部安全区（如主体 `(x, y)`、左移 `(x-140, y)`、下移卡片下半部 `(x-60, (y+45).min(245))`、卡片中心 `(920, 195)`），不再向下跳出 `y=354` 空白区，也不重复同一点。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/ocr_screen.rs`：`match_quest_detail` 优化 `tap` 优先级，避免优先选中顶边 `"无战斗"` 角标 `(1170, 139)`。
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：新增 `quest_cool`（离开 `QuestDetail` 时清零），收紧 4 次重试坐标保持在首张卡片范围内（含单测可控冷却或同步更新对应单测）。
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs`：更新/新增 `QuestDetail` 冷却与落点断言（验证不会在 4 帧连续无冷却连点、且 4 次重试坐标互异并保持在卡片合理范围内）。
- **不改（Non-Goals）**：
  - 不修改 `MAX_QUEST_ATTEMPTS = 4` 上限；若确实连点 4 轮（含冷却等待后）仍无响应，仍按 `quest_stuck` 停机。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：`rust/crates/fgo-scene/src/{ocr_screen.rs, loop_runner/mod.rs, loop_runner/tests.rs}`。
- 边界情况：
  - `quest_cool` 在离开 `Screen::QuestDetail`（例如进入 `Dialog`/`Support`/`Story`）时于 `remember()` 中清零，确保后续回到 `QuestDetail` 时不会多等。

## 5. 验收标准 (Definition of Done)
- [ ] `ocr_screen` 单测验证含右上角 `"无战斗"` + `"AP 0"` 的无战斗任务卡，返回 `tap` 落在卡片主体（`y >= 170`）而非顶边 `(1170, 139)`；
- [ ] `loop_runner` 单测验证 `QuestDetail` 点击后进入 `quest_cool` 等待期，4 次重试落点互异且均位于卡片范围内（`y <= 270`），最终第 5 次才触发 `quest_stuck`；
- [ ] `fgo-scene` 与 `fgo-gui` 测试通过，且 `cargo build --release -p fgo-gui` 编译无新增警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
