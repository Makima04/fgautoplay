# Spec: 手动战斗录制与人类/AI 策略复盘系统

> 对应架构原则：[self-learning-battle-policy.md](../design/self-learning-battle-policy.md)（Layer 1 物理校准 + Layer 2 搜索策略诊断，零从者硬编码规则）

## 1. 目标与问题 (Goal)
- 新增**外部模拟器手动打法录制与离线策略复盘**能力：玩家直接在模拟器原窗口正常手打，后台零阻塞捕获 `adb getevent` 触控与 `Scrcpy` 点击前帧，停录后自动离线还原 FGO 语义动作（技能、目标、换人、偷看发牌、选卡），并在同状态下运行 `BattleSimEnv` + `LookaheadPolicy` / `DeterminizedMctsSolver` 影子对比。
- 解决当前难以定量定位「人类能打过 / 少回合通关，而 AI 没打出相同轴」到底是 **Layer 1 物理误差（伤害/NP 回收/特攻/Buff 缺失）**、**视觉/OCR 漏读** 还是 **Layer 2 搜索空间/剪枝差距** 的问题，并在 `fgo-gui` 中提供内置**「战斗复盘」**标签页与可导出 `report.md`。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (FGA)**：不提供实时手打录制，仅提供手动编排命令脚本编辑器（适合固定周回宏，无法记录动态发牌与实战状态差分）。
- **Android 触控录制生态（`Cartucho/android-touch-record-replay`、`adb exec-out getevent -lt` + `scrcpy`）**：通过 `getevent -lp` 探测多点触控节点（`ABS_MT_POSITION_X/Y` + `ABS_MT_TRACKING_ID` / `BTN_TOUCH`），结合 `wm size` 与 `dumpsys display/input` 的旋转角映射到屏幕像素。
- **实机预探（已在本机 `127.0.0.1:5555` 只读验证）**：
  - 触控节点 `/dev/input/event2`（`BlueStacks Virtual Touch`），原始范围 `X/Y: 0..32767`，屏幕 `1920×1080`，`ORIENTATION_0`。
- **采用的核心思路**：
  1. **录屏采集与 OCR/搜索彻底解耦**：录制时零 OCR，仅在 `TouchDown` 瞬间从 `ScrcpyFrameStream::latest()` 零拷贝抓取点击前帧（`< 1ms`），辅以纯像素轻量关键帧监听（回合开始 / 指令卡界面 / 战斗结束），保证手打完全无延迟。
  2. **离线语义重建 + 影子评估**：停录后在后台线程批量运行 Vision OCR、状态机动作折叠、`BattleSimEnv` 人类打法重演（计算预测伤害/NP 误差）和 `LookaheadPolicy`/`MCTS` 影子推荐，输出 `session.json` + `report.md` 供 GUI 复盘与后续回归测试。
- **不采用的方案**：
  - 不录 60fps 全帧 MP4（占磁盘且无法结构化对比）；只存关键帧与点击前帧（单场 3–10T 仅数 MB）。
  - 不在录制回调里做同步 OCR（连点技能必然丢事件或卡顿）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `fgo-device`：
     - `Viewport::to_logic`（设备坐标 → `1280×720` 逻辑坐标逆映射）。
     - 新增 `touch_monitor.rs`：`getevent -lp` 自动探测触控设备、`dumpsys` 分辨率与旋转角解析（支持 0°/90°/180°/270°）、Type-B/Type-A 多点触控流解析器（`TouchDown` 立即触发截帧、`TouchComplete` 输出点击/滑动事件）、`AdbTouchMonitor` 生命周期管理。
  2. `fgo-scene`：
     - 新增模块目录 `battle_recorder/`（`mod.rs` / `types.rs` / `capture.rs` / `reconstruct.rs` / `analyze.rs` / `tests.rs`）。
     - 录制落盘目录：`artifacts/recordings/<YYYYMMDD_HHMMSS>_<slug>/`（含 `raw_manifest.json`、`frames/*.png`、`session.json`、`report.md`）。
     - 语义动作折叠：从者技能（含「技能使用」确认/取消与 `充能时间` 提取、「请选择对象」1/2/3 人居中布局反推）、御主技能与换人弹窗（`Q → W/E/R → T/Y/U + I/O/P + Z`）、敌方集火切换、`ATTACK`、偷看手牌（`PeekCards`）与 3 卡选择。
     - 离线分析器：在 `BattleSimEnv` 中重演人类动作并与下回合实测 HP/NP/星数差分；同状态运行 `LookaheadPolicy` 与轻量 `DeterminizedMctsSolver` 产出对比与中文 `report.md`。
  3. `fgo-gui`：
     - 顶部/控制台新增「录制手打 / 停止录制」控制（与自动推进/一条龙/自动养成互斥），录制中在实时画面叠加触控命中涟漪与实时事件计数。
     - 新增左侧导航项与模块 `replay_tab.rs`（「战斗复盘」标签页）：历史录制列表、逐回合时间轴（高亮人类/AI 分歧回合）、关键帧与点击序号叠加预览、左右分栏「人类打法 & 实战结果 vs AI 推荐 & 模拟误差」、支持一键重新分析 / 复制 `report.md` / 打开目录 / 删除录制。
- **不改（Non-Goals）**：
  - 不改 `fgo-battle` 现有战斗策略算法与任何公开 trait 签名（仅复用现有公开 API）。
  - 不做「录完直接回放自动刷本的宏播放器」（与项目零硬编码物理搜索路线冲突）。
  - 不做 GUI 内透传点击录制（按用户确认仅监听外部模拟器原窗口 `adb getevent`）。

## 4. 接口与状态契约 (Design Contract)
- **涉及的 crate / 文件**：
  - `rust/crates/fgo-device/src/viewport.rs`（新增 `to_logic`）
  - `rust/crates/fgo-device/src/touch_monitor.rs` & `lib.rs`
  - `rust/crates/fgo-scene/src/battle_recorder/{mod.rs, types.rs, capture.rs, reconstruct.rs, analyze.rs, tests.rs}` & `lib.rs`
  - `rust/crates/fgo-gui/src/{main.rs, worker.rs, viewport.rs, replay_tab.rs}`
- **核心数据结构（均有 `#[serde(default)]` 兼容向后演进）**：
  - `TouchDeviceInfo` / `TouchMonitorEvent::{Down, Up}`（`fgo-device`）
  - `RawRecordingManifest` / `RawTapEvent` / `TurnKeyframeMeta`（原始可重解析资产）
  - `RecordedBattleSession` / `RecordedTurn` / `SemanticAction` / `RecordedTurnState` / `RecordedTurnOutcome` / `ShadowAiComparison`（分析产物）
- **边界情况处理**：
  - **中途开始录制**：若从编队界面开始，自动复用 `read_frontline_stats_with_ce` 抓取练度/礼装；若从战斗中途开始，回退至 `RosterCache` + 战中 OCR，绝不崩溃。
  - **无 Scrcpy 回退**：若 Scrcpy 连接失败，自动回退 `AdbDevice` 截屏模式（仍记录点击坐标并在关键点抓帧，明确在状态栏提示延迟较高）。
  - **触控节点探测失败 / 设备断开**：显式报错并优雅停止录制，同时保留已落盘帧与 `raw_manifest.json` 不丢数据。
  - **多指误触 / 滑动**：只跟踪主触点（slot 0），位移 `> 40px` 标记为 `is_swipe = true` 不误判为技能点击。
  - **非 macOS 回退**：Vision OCR 在非 macOS 平台已有空结果回退，离线重建和 UI 均安全降级。

## 5. 验收标准 (Definition of Done)
- [ ] `fgo-device` 单测：
  - `viewport::tests::to_logic_inverts_to_device_across_resolutions`
  - `touch_monitor::tests::parses_bluestacks_getevent_lp_and_maps_four_orientations`
  - `touch_monitor::tests::parses_mt_type_b_tap_and_swipe_events`
- [ ] `fgo-scene` 单测：
  - `battle_recorder::tests::reconstructs_skill_confirm_cancel_ally_order_change_and_peek_cards`
  - `battle_recorder::tests::analyzes_recorded_turn_against_sim_and_lookahead_and_exports_markdown`
  - `battle_recorder::tests::reconstructs_real_attack_screenshot_state`（基于 `artifacts/raw/10_attack.png` 真实截图回归）
- [ ] 真机连接只读校验：在本机 `127.0.0.1:5555` 上验证 `probe_touch_device` 成功识别 `/dev/input/event2` 与 `1920×1080` 映射。
- [ ] `cargo test -p fgo-device -p fgo-battle -p fgo-gui` 全通过、`cargo test -p fgo-scene battle_recorder` 全通过，且 `cargo build --release -p fgo-gui` 编译无新增警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
