# Feature Spec: 统筹架构升级 Phase 1 — 闭环 ScrollListOp、SettleGate 滞回守卫、Loading 一等公民与 AutoRaise 队列容错

> Date: 2026-12-08  
> Parent Roadmap: 五支柱统筹型全局架构优化方案（Phase 1 / P0 立即止血）

## 1. 目标与问题 (Goal)
1. **根治 `CHALDEA_GATE` / `HOME` 滚动死循环与假阴性跳过**（Run #239，`logs/latest.log` L117633–L117683）：
   - 现有固定步数 `CHALDEA_SCROLL_PRIMARY_LIMIT = 3` / `MAX_CHALDEA_SCROLLS = 6` 在活动期顶部叠加 4+ 张限时横幅时，滑 3 下未到达即强行反转上滑回顶，随后误标 `missing=强化任务` 并死循环。
   - 同时 `CHALDEA_GATE` 与 `HOME` 在检查冷却前空跑 2 次额外 ROI OCR（1x/2x），纯冷却帧每帧白耗 450–526ms。
2. **根治 `EmptySpot` 滑入过渡帧抢判污染状态**（Runs #208/#209/#210，L105638–L105669）：
   - 点击 `强化任务` 后下一帧（`streak=1`）卡片尚未滑入，即被判为 `EMPTY_SPOT | ocr_rankup_list_done` 并永久置位 `chaldea_rankup_done = true` 且误点 `关闭`。
3. **根治 `peek_cards` 飞入抢读脏手牌 & 35 次返回重试**（L109389–L109725）：
   - 指令卡飞入中途若未包含 `-1`，在 `streak=1`（46ms）直接读出 `col=[0,0,0,0,0], crit=[0,0,0,0,0]` 喂给 Lookahead，且返回点击被动画吞掉触发连环 `peek_cards_back_retry`。
4. **消除 Loading 屏 297 次无效 `unknown_close_miss`**（L105697 / L115538 / L116054）：
   - `小贴士 / 加载中...` 落入 `UNKNOWN`，每 4 帧空跑关闭模板匹配。
5. **修复 `AutoRaiseOp` 多从者队列遇白方块库存不足无视 `skip_blocked`**（Run #237，L117307）+ 消除冷却帧无条件全图 OCR。

## 2. 开源方案调研 (Prior Art)
- **MaaFramework (MAA)**：闭环列表滚动以「视口静止差 + 边界锚点/帧哈希」判定触底/触顶，绝不按固定步数盲目反转。
- **AzurLaneAutoScript (ALAS)**：状态滞回确认（连续帧稳定门禁）与单帧按需 OCR 缓存。
- **ZZZ-OneDragon**：组合式原子 `Operation` 原语（复用至全仓所有列表页面）。

## 3. 范围与非目标 (Scope & Non-Goals)
### 要改（In Scope）
1. **新增 `fgo-scene/src/ops/` 原子底座**：
   - `ops/scroll_list.rs`：通用闭环 `ScrollListOp`（语义方向引导 + 视口区域帧差 `< 2.5` / OCR 文本指纹集合变化双信号物理边界判定 + 单向扫到底再反向全覆盖 `[Top, Bottom]` + 滑后视口静止感知，附带安全上限防无限循环）。
   - `ops/settle.rs`：通用 `SettleGate`（ROI 帧差 + 连续稳定帧确认，兼顾真实画面与空白单测帧）。
2. **`fgo-detect/src/screens.rs` & `fgo-scene/src/fsm.rs` & `ocr_screen.rs`**：
   - 新增 `Screen::Loading` 一等公民（识别 `小贴士`+`加载中`、`Connecting` / `Now Loading` / `通信中` / `数据读取`），加入各 `FlowState` 白名单且保持当前状态不污染，永不触发 `unknown_close_miss`，沿用长加载上限 `LOADING_STOP_LIMIT`。
   - 补齐 `chaldea_gate_scroll_prefers_up` 限时置顶活动横幅词库（`魔术礼装任务` / `Mystic Code` / `纪念关卡` / `举办期间` / `Arcade`）。
3. **`fgo-scene/src/loop_runner/mod.rs` & `battle_exec.rs` & `map_nav.rs`**：
   - `Screen::ChaldeaGate` 与 `Screen::Home` 全面接入 `ScrollListOp`；同时**先判冷却/滑屏静止再做 ROI OCR**，冷却与滑屏过渡期实现零额外 OCR；`CHALDEA_GATE` 在 `Scope::Both` 扫描时记住另一目标的相对方向/可见性。
   - `Screen::EmptySpot` 接入 `SettleGate`：`streak == 1` 或列表区未静止时仅 `wait (empty_spot_settle_wait)`，绝不置位 `chaldea_*_done`、绝不拉黑据点、绝不抢点 `关闭`。
   - `step_battle_command` 在 `peeking_cards`（及 `streak == 1` 飞入首帧）通过 `SettleGate` 等待指令卡条带区 `[60, 350, 1220, 620]` 静止后再读手牌并点击 `◀返回`（上限等待 4 帧保底）。
4. **`fgo-scene/src/auto_raise.rs` & `fgo-gui/src/worker.rs`**：
   - `ServantRaiseOutcome` 新增 `BlockedPurePrismStock` / `BlockedInsufficientPrisms` / `BlockedPurePrismBudget`；当 `continue_on_servant_blocked == true` 且队列未空时，记录该从者阻塞原因并自动切换至队列下一名从者继续养成（退出商店并回强化页）。
   - `AutoRaiseOp::is_waiting_cooldown()` 暴露给 `worker.rs`，纯冷却帧跳过无意义全帧 `ocr_image()`。

### 不改（Non-Goals）
- Phase 2（拆解 `auto_raise.rs` 巨石、全仓 12 处滑屏迁移、`FrameContext` 全局接入）与 Phase 3（战斗 50ms 探针替换 `sleep`、声明式 `ScreenRule` 表）留待后续独立里程碑实施。
- 不改动 `fgo-battle` 物理战斗模型与打分策略。

## 4. 验收标准 (Definition of Done)
- [x] `ops/scroll_list.rs` 单测全绿：覆盖「5+ 顶部活动横幅下持续下滑直至找到目标（不提前第 3 步反转）」「真实画面帧差触底后翻转扫顶」「双端扫完才返回 Exhausted」「合成空白帧 OCR 指纹判端」。
- [x] `ops/settle.rs` 与 `loop_runner/tests.rs` 回归测试全绿：
  - `CHALDEA_GATE` 4+ 活动横幅场景下正确下滑超过 3 步并找到 `强化任务` / `幕间物语`，冷却帧不触发冗余 OCR；
  - `EmptySpot (ocr_rankup_list_done)` 在 `streak=1` 滑入帧不置位 `chaldea_rankup_done`、不误点 `关闭`，第 2 帧出现 `QuestDetail` 时正常进入关卡；
  - `Screen::Loading` 正确拦截 `小贴士 / 加载中...`，零触发 `unknown_close_miss`；
  - `peek_cards` 在指令卡飞入帧等待静止后再读牌与返回。
- [x] `auto_raise.rs` 队列容错单测全绿：`queue=[385, 415], continue_on_servant_blocked=true` 时，第一名从者遇到白方块商店库存不足自动跳过并继续推进第二名从者。
- [x] Phase 1 涉及 crate（`fgo-detect`、`fgo-scene`、`fgo-gui`）全部单测及 macOS Vision 真机截图回归测试通过，release 编译零新增警告。

## 5. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚重查根因。
