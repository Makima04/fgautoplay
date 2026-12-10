# 迦勒底之门自动清本模式（幕间物语 / 强化任务）

## 1. 目标与问题 (Goal)
- 现有 `SceneRunner` 主线推图模式刻意将 `Interlude` / `强化关卡` / `自由关卡` 抽屉判为 `Screen::EmptySpot` 并关闭（见 [ocr_screen.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/ocr_screen.rs#L713-L775)），无法用来清理账号积压的幕间物语与强化任务小红点。
- 经实机 BlueStacks 验证，`迦勒底之门` 已聚合全部可打的 `强化任务` 与 `幕间物语`（含 `前往故事的舞台 / Quick Link` 一键传送到特异点对应地点并置顶该关，以及左上角 `◀ 前往幕间物语` 一键返回列表），**全程无需大地图滑屏**。
- 目标：新增与主线推进完全隔离的 **`迦勒底之门清本`（`QuestNavMode::ChaldeaGate`）** 模式，复用现有选助战、编队、跳剧情、战斗求解器与结算链路，自动连清 `强化任务` 与 `幕间物语`，且绝对不篡改 `story_progress.json` 主线进度。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (FGA)** / **FGO-py**：两者均定位为「单关重复刷本」工具（需用户手动进到助战选择界面后设定刷本次数），不支持自动巡航迦勒底之门列表、处理 Quick Link 跳转、跳过未解锁灰卡或识别多种抽屉混排。
- **采用的核心思路**：利用 FGO 官方 `迦勒底之门` 聚合入口 + `Quick Link` / `◀ 前往幕间物语` 双向直达，结合本项目现有的 macOS Vision OCR-First 分类器与 `SceneRunner` 显式 FSM，以最小改动实现零滑屏全自动清本。
- **不采用大地图滑屏的原因**：按用户确认，本阶段仅做迦勒底之门清本（幕间 + 强化）；未来若扩展自由本，可在 `QuestNavMode` 下独立追加地图扫红点模式。

## 3. 范围与非目标 (Scope & Non-Goals)
### 要改（In Scope）
1. **`fgo-detect/src/screens.rs`**：新增 `Screen::ChaldeaGate`（在 `SCREEN_PRIORITY` 中置于 `Screen::QuestDetail` 之前，防止迦勒底之门顶部的活动测试关卡卡片劫持分类）。
2. **`fgo-scene/src/fsm.rs`**：将 `Screen::ChaldeaGate` 加入 `Init` / `Navigating` / `InStory` / `PostBattle` 白名单并转移到 `FlowState::Navigating`。
3. **`fgo-scene/src/ocr_screen.rs`**：
   - 新增模式感知入口 `classify_ocr_boxes_for_mode(boxes, allowed, nav_mode)`（原有 `classify_ocr_boxes` 保持委托 `MainStory`，零破坏兼容）。
   - `ChaldeaGate` 模式下识别：
     - `迦勒底之门` / `Chaldea Gate` 菜单页 → `Screen::ChaldeaGate`。
     - `主线记录` 子菜单页（若退图误入）→ `Screen::EmptySpot`（点左上角 `关闭` 回到 `Home`）。
     - `幕间物语` / `强化任务` 列表页：按 `y: 105..565` 安全区自上而下扫描（避开顶部裁切残卡与底部 `菜单` 遮挡），点第一张**可打卡**（含 `前往故事的舞台` / `Quick Link` / `AP` / `任务进行度` / `无战斗` / `强化关卡` / `Strengthen Quest`，且不含未解锁标记 `后开放`、非「缓和中」的 `开放条件`、`灵基再临`、`牵绊`、`-完成-`、`已获取`）；若无任何可打卡则判为 `Screen::EmptySpot`（区分 `ocr_interlude_list_done` / `ocr_rankup_list_done`）。
     - Quick Link 传送后的特异点抽屉页：顶卡（`y: 95..295`）是可打幕间/强化（显式放行 `开放条件缓和中!` 活动条幅，拒绝 `自由关卡` / `-完成-` / `已获取` / 灰卡）→ `Screen::QuestDetail`；否则 → `Screen::EmptySpot`，优先点击左上角 `◀ 前往幕间物语`（`x: 0..240, y: 95..195`），回退 `关闭`。
   - 补齐幕间/强化通关后的技能/宝具强化弹窗识别（`宝具强化` / `技能强化` / `已强化` / `强化完成` / `习得新技能`，避开从者强化主菜单），防止结算后卡 `UNKNOWN`。
4. **`fgo-scene/src/loop_runner/mod.rs` & `map_nav.rs`**：
   - `SceneConfig` 新增 `nav_mode: QuestNavMode`（默认 `MainStory`）与 `chaldea_gate_scope: ChaldeaGateScope`（默认 `Both`，可选 `InterludeOnly` / `RankUpOnly`），均带 `#[serde(default)]`。
   - `Screen::Home`（`ChaldeaGate` 模式）：查找并点击 `迦勒底之门`；未命中时按当前可见横幅智能判方向滑动（见到 `主线记录`/`Lostbelt`/`Ordeal Call`/`奏章`/`主线物语` 则上滑，见到顶部活动条幅则下滑）。
   - `Screen::ChaldeaGate`：按 `chaldea_gate_scope` 与运行期完成标记（`chaldea_rankup_done` / `chaldea_interlude_done`）顺序进入 `强化任务` → `幕间物语`；横幅被底部 `菜单` 遮挡或未露全时自动上下微滚；若选定分类全部清空，干净停机 `stop = Some("chaldea_gate_done")`。
   - `Screen::StoryMap`（`ChaldeaGate` 模式）：优先点击 `◀ 前往幕间物语`，否则点击左上角 `管理室`/`返回` 回到终端，绝不滑地图、绝不读写 `story_progress`。
   - `Screen::QuestDetail` / `Screen::EmptySpot` / `Screen::Dialog` / `Screen::Result`：`ChaldeaGate` 模式下全程跳过 `story_progress` 同步与推进；`EmptySpot` 收到 `ocr_interlude_list_done` / `ocr_rankup_list_done` 时标记对应分类已清空。
5. **`fgo-gui`（`config_store.rs`、`main.rs`、`worker.rs`）**：
   - `UiSettings` 持久化 `nav_mode` 与 `chaldea_gate_scope`（兼容旧版 `config/ui_settings.json`）。
   - `Dashboard` 右侧栏顶部提供简洁模式切换（`主线推进` / `迦勒底之门清本`）与范围选择（`强化+幕间` / `仅幕间` / `仅强化`）；顶部主操作按钮随之切换文案为 **`启动迦勒底之门清本`**，并展示当前清本目标，杜绝误点推主线。

### 不改（Non-Goals）
- 不在本期做大地图滑屏扫红点 / 自由关卡（`自由关卡`）清本。
- 不自动清理 `进阶关卡`（高难机制本）与 `每日任务`（周回狗粮/修炼场）。
- 不修改 `fgo-battle` 战斗求解器、助战评分逻辑或 `MainStory` 模式的任何已有行为。
- 不自动篡改玩家编队预设来满足特殊「必须编入指定从者」限制的幕间；遇到编队限制无法出击时保持现有停机保护并清晰提示。

## 4. 接口与状态契约 (Design Contract)
- 涉及 crate / 文件：
  - `rust/crates/fgo-detect/src/screens.rs`
  - `rust/crates/fgo-scene/src/fsm.rs`
  - `rust/crates/fgo-scene/src/ocr_screen.rs`
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`、`map_nav.rs`、`tests.rs`
  - `rust/crates/fgo-scene/src/lib.rs`
  - `rust/crates/fgo-gui/src/config_store.rs`、`main.rs`、`worker.rs`
- 新增配置与默认值（全向后兼容）：
  - `QuestNavMode::MainStory`（默认）| `QuestNavMode::ChaldeaGate`
  - `ChaldeaGateScope::Both`（默认，先 `强化任务` 后 `幕间物语`）| `InterludeOnly` | `RankUpOnly`
- 边界情况处理：
  - **中途接管**：用户无论从主界面、迦勒底之门、幕间物语、强化任务、Quick Link 抽屉还是战斗中启动，均能直接接管继续。
  - **活动条幅误伤防护**：`开放条件缓和中! 剩余 12日` 明确不视为未解锁灰卡；顶部 `Trial Quest` 明确不劫持 `Screen::ChaldeaGate`。
  - **顶部半截卡与底部菜单遮挡**：列表扫描限定安全区 `y: 105..565`，避免点到返回后顶部露出一半的卡或被右下 `菜单` 盖住的横幅。
  - **连续出击弹窗**：`ChaldeaGate` 模式永不触发连续出击，弹窗按取消关闭。

## 5. 验收标准 (Definition of Done)
- [ ] `ocr_screen.rs` 单元测试全绿：
  - `chaldea_gate_menu_not_hijacked_by_top_trial_quest`
  - `interlude_list_picks_quick_link_and_skips_top_clipped_or_locked_cards`
  - `rankup_list_picks_playable_and_marks_done_when_empty_or_locked`
  - `chaldea_spot_drawer_allows_relaxed_interlude_and_returns_via_goto_interlude_when_only_free_left`
  - `main_story_mode_still_rejects_interlude_and_free_quest_drawers`
- [ ] `loop_runner/tests.rs` 状态流单测全绿：验证 `Home` → `ChaldeaGate` → `强化任务` → 清空切 `幕间物语` → `Quick Link` → 抽屉 → `◀ 前往幕间物语` → `chaldea_gate_done`，且 `story_progress` 全程零变化。
- [ ] `config_store.rs` 序列化向后兼容单测全绿。
- [ ] `cargo test --workspace` 全部通过且 `fgo-gui` 编译零警告；在 BlueStacks 真机上用 Dry-run / 实跑验证从主界面/迦勒底之门进入并识别跳转无误。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
