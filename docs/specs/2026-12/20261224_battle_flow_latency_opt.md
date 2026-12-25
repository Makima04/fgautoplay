# Battle Flow Latency Optimization (Observability, Peek Skip, Adaptive Polling, Skill/Card Waits)

> Spec 路径：`docs/specs/2026-12/20261224_battle_flow_latency_opt.md`

## 1. 目标与问题 (Goal)
- 基于 `logs/latest.log`（5908 行）统计，当前按 `worker.rs` 主循环公式还原单关均耗为：**FreeFarm 375.6s/关（6.3 分钟，6.08T）**、**MainStory 131.2s/关（2.2 分钟，3.50T）**。
- 主要可控耗时来自：(1) 无技能/固定剧本回合仍执行 `peek_cards → card_flyout_wait → peek_cards_back`（实测 3.2~4.1s/回合，累计浪费 >408s）；(2) 主线结算 `ocr_result_mission` 平均 15.2 次/关（最高 25 次，21.1s/关）；(3) `worker.rs` 全局固定 `interval_ms = 450ms` 放大过渡/结算/技能帧空等；(4) 技能闭环硬睡过长（4.57s/技能，`skill_select_ally` 硬睡 1600ms）与 `select_card` 每次 4×220ms 硬睡；(5) `R04`/`R21`/`R03末尾` 出现 2x~3x 劣化及 11~14.5s 单帧尖峰，且当前日志缺少绝对时间戳与分项耗时（无法拆分 `capture`/`ocr`/`tap`/`sleep`）。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata/FGA**：
  - 采用可配置延迟参数：`Wait after clicking`（默认 300ms）、`Skill Delay`（默认 500ms）、`Wait before Cards`（默认 2000ms），以及独立的高频连点参数 `Multi-Click Interval`（默认 10ms，用于抽池/连点结算类操作），并支持 `useSameSnapIn {}` 复用单帧快照避免重复抓帧。
- **hgjazhgj/FGO-py**：
  - 基于状态检测轮询（`isTurnBegin`、`isBattleFinished`）驱动战斗循环，配合游戏内 2x 倍速推进；动画结束依靠画面特征变化退出，而非固定长睡。
- **采用/借鉴的核心思路**：
  - 借鉴 FGA 的 **“交互连点与长等待分离”**（相当于本项目按 `FlowState` 分态 `interval_ms` + `ocr_result_mission` 短间隔安全连点）与 **“帧复用”**，以及 FGO-py 的 **“事件/画面闭环退出代替硬睡”**。
- **不采用的方案及原因**：
  - 不采用 FGA 的纯固定长 `Wait before Cards`（2000ms）：本项目已有像素级 `cardstrip` + `SettleGate` 视觉稳定门控，配合短轮询比固定 2s 盲等更快更稳。
  - 不强制关闭游戏内「技能使用确认」弹窗：本项目依赖弹窗读取精确 CD（`充能时间 N`）与双形态技能名核验。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. **阶段 1 — 可观测性埋点**：日志行增加本地时间/相对时间戳与 `capture/ocr/tap/sleep` 分项耗时，`[等待结束]` 汇总真实略过等待耗时（ms）。
  2. **阶段 2 — 跳过无必要 `peek_cards`**：`BattlePolicy` 提供 `needs_hand_peek_before_skills` 接口；固定剧本当前回合 `skills` 为空时直接跳过 `peek_cards`。
  3. **阶段 3 — 分态自适应 `interval_ms` + 结算安全连点**：主循环按当前状态/动作选择轮询间隔（仅长动画保持 `config.interval_ms`，交互/飞出/结算/技能态降为 `100~150ms`），同步按墙钟或帧率折算超时护栏；`ocr_result_mission` 命中后以安全坐标 `(640, 400)` 短间隔连点 2 次再 OCR。
  4. **阶段 4 — 技能闭环与选卡等待收敛**：缩短 `skill_select_ally`/`skill_confirm` 硬睡并由轮询状态检测兜底；`card_wait_ms` 默认值下调至 `120ms`（可配置）；单敌波次跳过冗余目标点选。
- **不改（Non-Goals）**：
  - 不修改从者技能效果、伤害模拟或任何硬编码从者策略（严格遵守零硬规则）。
  - 不修改 `fgo-device/src/scrcpy_hybrid.rs` 底层采集协议（待阶段 1 分项埋点拿到真机证据后，如确认是抓帧/控制通道问题再单独开 Spec）。
  - 不修改 `config/support.json`、`config/ui_settings.json` 中的用户自定义剧本、助战目标或配队内容（仅调整代码默认常量与可选策略）。
  - 不修改 `SAK-32` 防误点好友申请规则（结算盲点绝不触碰右下 `(1105, 650)`）。

## 4. 接口与状态契约 (Design Contract)
- **涉及的 crate / 文件**：
  - `rust/crates/fgo-battle/src/policy.rs`、`rust/crates/fgo-battle/src/scripted.rs`
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`、`battle_exec.rs`、`apply.rs`、`state_memory.rs`
  - `rust/crates/fgo-gpui/src/worker.rs`
- **阶段 1 — 时间戳与分项耗时**：
  - `TickResult` 新增可选/默认结构体 `timings: TickTimings`（字段：`capture_ms`, `ocr_ms`, `tap_ms`, `sleep_ms`；均 `f64`，默认 `0.0`），避免破坏现有 `AppEvent::Tick` 消费者。
  - `worker.rs`：`format_tick_log_cn` 前置 `HH:MM:SS.mmm` 时间戳（基于标准库或现有时间依赖，不新增重型依赖）；折叠等待帧时累加 `suppressed_wait_ms` 与 `suppressed_sleep_ms`，在 `[等待结束]` 输出 `共略过 N 帧重复等待 (累计X.Xs)`；常规 tick 仅在慢帧或有显著分项耗时（如 `capture+ocr+tap+sleep >= 50ms`）时追加 `t(cap=.. ocr=.. tap=.. slp=..)`，避免日志膨胀。
  - 为不侵入 `DeviceIo` 所有实现，可在 `loop_runner` 记录 `screenshot_pair()` 耗时为 `capture_ms`，并在 `battle_exec` / `apply` 通过轻量计数或包装 `DeviceIo`（`TimedDevice<'a>`）零入侵自动统计每次 `tap`/`swipe` 的 `tap_ms` 与 `thread::sleep` 的 `sleep_ms`。
- **阶段 2 — `needs_hand_peek_before_skills` 契约**：
  - `BattlePolicy` 新增默认方法：
    ```rust
    fn needs_hand_peek_before_skills(&self, _turn: u32) -> bool { true }
    ```
  - `ScriptedFallbackPolicy` 实现：若已绑定固定剧本且存在当前回合（或当前波次/回合）脚本步骤，且该步骤 `skills.is_empty()`，返回 `false`；其余情况返回 `true`。
  - `battle_exec.rs` `step_battle_skill` 触发 `peek_cards` 的条件追加 `&& self.policy.needs_hand_peek_before_skills(self.battle_turn)`。
  - **边界情况**：当 `self.turn_opened == true` 或固定剧本中途因异常回退至自主前瞻（`requires_script() == false`）时，保持原有 `peek_cards` 行为不变。
  - **已确认**：本期仅对 `ScriptedFallbackPolicy` 空技能回合跳过（零胜率风险）；**二期 follow-up**：扩展至主线自主前瞻策略（无须看牌决定技能时跳过 `peek_cards`）。
- **阶段 3 — 分态轮询间隔与 `ocr_result_mission` 安全连点**：
  - `SceneRunner` 新增：
    ```rust
    pub fn next_poll_interval_ms(&self, tick: &TickResult) -> u64
    ```
    分档规则（均以 `self.config.interval_ms` 为上限、`MIN_FAST_INTERVAL_MS = 100` 为下限）：
    - `FlowState::InBattle(BattlePhase::Animating)` 且 `tick.screen == Screen::Unknown` 且 `tick.act == "wait"` → `self.config.interval_ms`（保持 450ms 低 CPU）。
    - `FlowState::InBattle(BattlePhase::AwaitingCommand | BattlePhase::SkillDispatching)`、`FlowState::PostBattle(PostBattlePhase::ResultTap)`、`FlowState::Loading` / `Screen::Loading`、`battle_fadein_wait`、刚点击完的 `skill_confirm` / `skill_select_ally` / `peek_cards` / `attack` → `self.config.interval_ms.min(120)`。
    - 其余常规导航/剧情/规划帧 → `self.config.interval_ms.min(200)`（或在已确认的 `skip` 剧情态降为 `120ms`）。
  - **超时护栏等价保护**：缩短轮询间隔后，按帧计数的 `unknown_limit` / `LOADING_STOP_LIMIT` 在快态会过早触发；在 `advance_unknown_counters` 中保留现有帧计数语义给单元测试，或在 `worker.rs` 中仅在 `interval_ms` 缩短时按 `wall-clock` 等价（或只对 `InBattle(Animating)` 保持 450ms 原节奏，其余态 `Loading`/`AwaitingCommand` 放宽或按 `elapsed` 计）。本期最简安全实现：记录 `unknown_elapsed` / 或 `effective_limit = base_limit * (450 / interval)` 保持相同墙钟容忍度，确保不回归误停。
  - **`ocr_result_mission` 安全连点**：在 `apply.rs` 的 `Screen::Result` 分支，当 `ocr_reason == Some("ocr_result_mission")` 且命中点处于安全居中区（`!is_bottom_right_next`，即 `(640, 400)` 一带，绝非 `(1105, 650)`）时，最多连点 2 次（间隔 `100ms`，通过 `self.config.card_wait_ms > 0` 门控避免影响单测），然后交回主循环重新 OCR 确认是否已离开任务弹窗。
- **阶段 4 — 技能闭环与选卡等待收敛**：
  - `skill_select_ally`（`battle_exec.rs`）：将 `thread::sleep(self.config.skill_wait_ms)`（1600ms）收敛为 `thread::sleep(self.config.skill_wait_ms.min(350))`（保留 `skill_wait_ms == 0` 跳过休眠的单测契约），剩余动画交由阶段 3 的 120ms 快轮询检测状态退出。
  - `skill_confirm`（`battle_exec.rs`）：将 `450ms` 收敛为 `self.config.skill_wait_ms.min(280)`。
  - `order_change_confirm`：保留较稳妥的 `self.config.skill_wait_ms.min(900)`，不激进下探。
  - `default_card_wait_ms()`：`220ms → 120ms`（`config` 可显式覆盖）；在 `step_battle_command` 的 `select_card` 分支中，若通过当前帧 HUD/enemy HP 确认**仅 1 名存活敌人**（如已知 `enemy_hp` 只有 1 个有效值且无其余敌方），跳过冗余的敌人目标点击，直接点 3 张卡（仍需验证单敌无切换目标需求；若敌人数未知或 ≥ 2 则照常点击目标）。
  - **边界情况**：非 macOS / 无真实设备单测下 `skill_wait_ms = 0`、`card_wait_ms = 0` 保持零休眠确定性行为；`dry_run = true` 不触发连点与点击；一旦设备慢到卡在弹窗，`skill_confirm` 既有的 `modal_confirm_attempts > 2` 取消重试和 `ally_modal_attempts` 兜底不受影响。

## 5. 验收标准 (Definition of Done)
- [ ] 新增/更新单元测试与断言：
  - `timings_wrapper_records_capture_tap_sleep`：验证 `TimedDevice` 与 `TickTimings` 正确累加分项耗时，且 `[等待结束]` 汇总真实略过耗时。
  - `scripted_empty_skill_turn_skips_peek_cards`：验证固定剧本 `skills=0` 回合直接进 `attack` 不发 `peek_cards`，有技能回合仍正常 `peek_cards`。
  - `next_poll_interval_scales_by_phase`：验证战斗动画维持 `config.interval_ms`，飞出/技能/结算/剧情快态返回 `<= 120ms`，且不早于预期触发 `unknown_limit`。
  - `result_mission_burst_taps_safely`：验证 `ocr_result_mission` 仅在安全居中坐标连点最多 2 次，且右下角 `ocr_result_drop` 仍受 `result_next_cool` 保护（不回归 `SAK-32`）。
  - `single_enemy_skips_redundant_target_tap` & `skill_ally_wait_capped`：验证单敌跳过多余目标点击、多敌仍点目标、技能选对象不再硬睡 1600ms。
- [ ] 真机样本截图回归校验：`artifacts/raw/` 与既有 `ocr_screen` 测试全部通过。
- [ ] `cargo test --workspace` 全部通过且 `fgo-gpui` 编译无新增警告。
- [ ] 后续真机验证对比：`latest.log` 中出现时间戳与 `t(cap=.. ocr=.. tap=.. slp=..)`，可定位 `R04`/`R21` 劣化根因；MainStory 单关均耗预期从 ~131s 降至 ~70~85s，FreeFarm 非动画耗时显著下降。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
