# Fix Spec: BattleCommand 卡死恢复改用 `◀ 返回` 重置 + 阵亡空位 NP 守卫

## 1. 目标与问题 (Goal)
- 修复 `Battle:Anim` 期间停留在选卡界面时，`recover_battle_command` 依赖易碎 OCR（`行动一`/`行动二`）补点导致的 13-tick 死循环（`T27061–T28180+`，`sealed=[true, false, false] selected=['3']`，`keys=12` ↔ `keys=21` 来回对调 `行动一` 且永不凑齐 3 张卡）。
- 修复阵亡空位（`field_servants[i] == 0`）因露出亮色背景导致 `is_hougu_ready` / `scan_and_record_sealed_np_slots` 误触发满 NP 或宝具封印，以及 `last_turn_np_slots` 未随回合/战斗结束清空的陈旧状态问题。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (`FGA`)**：没有自动点 `Back` 恢复选卡死锁的内置策略，文档主要靠调大 `Wait before Cards` / `Wait Multiplier` 并建议卡住时手动点 FGO 的 `Back` 按钮回退再重来。
- **FGO-py**：`selectCard()` 直接合并 `isHouguReady()` / `getFieldServantNp()` 与 `self.servant` 数组；开源 issue 中常见坑点正是阵亡空槽未过滤导致索引/就绪位误判。
- **本项目采用思路**：
  - 借鉴 FGA 手动兜底语义（利用 FGO 原生 `◀ 返回` 一键清空已选卡，回到确定态），升级为自动闭环恢复，并复用已有 `peek_cards_back_retry` 防止 `◀ 返回` 动画吞点击。
  - 在 `field_servants` 已知（至少存在 1 名存活从者）时对 `0` 槽位做空位过滤，避免亮色地图背景被亮度阈值 `> 110.0` 误判为满 NP。
- **不采用方案**：
  - 不在 `detect_selected_cmd_cards` 上继续堆叠 `丁码/老量士升` 之类模糊 OCR 补丁或额外模板——在发光文字 + 旋转白圈遮挡下依旧脆弱，且仍会触发 `card_owners` 压暗误归属。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `rust/crates/fgo-scene/src/loop_runner/apply.rs`：
     - `recover_battle_command` 改为点击 `◀ 返回`（`COMMAND_BACK_POS = (1150, 658)`），清空 `pre_seal_cmd_cards`，保留本回合已确认封印位，切回 `BattlePhase::SkillPlanning`（保持本回合 `skills_done = true`、`skills_planned = true`、`peek_attempted_this_turn = true`，避免重复放技能或重看牌），由 `BattleSkill` 重进 `ATTACK` 以 0 张已选卡干净重选。
     - `new_turn` 时清空 `last_turn_np_slots`。
     - `recover_battle_command` 仅在 `ocr_boxes` 明确命中封印文本时追加 `detect_sealed_np_slots`，且仅在 `last_turn_np_slots` 非空（本回合确实点过对应宝具）时才将其标入 `turn_sealed_np`（避免无条件误标；同时因空位已过滤，阵亡位不会再进入 `last_turn_np_slots`）。
  2. `rust/crates/fgo-scene/src/loop_runner/state_memory.rs`：离战/重置分支同步清空 `last_turn_np_slots`。
  3. `rust/crates/fgo-scene/src/loop_runner/battle_vision.rs` 与 `battle_exec.rs`：
     - 当 `field_servants[i] == 0 && field_servants.iter().any(|&id| id > 0)` 时，`FrameBattleVision::is_hougu_ready`、`get_field_servant_np` 像素兜底及 `scan_and_record_sealed_np_slots` 均跳过槽位 `i`。
  4. `rust/crates/fgo-scene/src/loop_runner/tests/mod.rs`：更新 `battle_animating_recovers_when_stuck_on_command_screen_with_selected_card` 并补充阵亡空位 NP 守卫与 `last_turn_np_slots` 清理断言。
- **不改（Non-Goals）**：
  - 不重构 `card_owners` / `CardFaces` 对已选压暗卡的识别（回到 `ATTACK` 重选时 5 张卡全部未选中，自然避开该问题）。
  - 不修改 `card_wait_ms`、战斗规划/模拟评分逻辑或 Linear 未确认的其它需求。
  - 当前 `fgo-gpui` 进程（`Dec 25 00:26`）需在修复验证后重新编译重启，以同时生效 `member_runner.rs`（`Dec 25 08:52`）的日志落盘（不在本 spec 修改 `member_runner.rs`）。

## 4. 接口与状态契约 (Design Contract)
- **复用常量**：`COMMAND_BACK_POS = (1150, 658)`（统一常量供 `apply.rs` 使用）。
- **状态转换**：
  - `Battle:Anim` 且 `streak >= 8` 且检测到 `BattleCommand`（`has_command_back_button` + `has_command_cards`）→ 点击 `(1150, 658)`，`pre_seal_cmd_cards.clear()`，设置 `skills_done = true`、`skills_planned = true`、`pending_skills.clear()`、`peek_attempted_this_turn = true`、`state = InBattle(SkillPlanning)`，返回 `recover_battle_command`。
  - 若 `◀ 返回` 点击被吞，复用现有 `peek_cards_back_retry`（[apply.rs:L1022-L1035](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/loop_runner/apply.rs#L1022-L1035)）每 2 tick 重试直到回到 `BattleSkill`。
  - 边界情况：中途接管且 `field_servants == [0, 0, 0]` 时，`field_servants.iter().any(|&id| id > 0)` 为 `false`，空位守卫不误杀未知从者；`detect_selected_cmd_cards` 若无其他调用方则在本次提交一并清理或保留测试覆盖。

## 5. 验收标准 (Definition of Done)
- [x] 更新 `battle_animating_recovers_when_stuck_on_command_screen_with_selected_card`：断言 `recover_battle_command` 点击 `(1150, 658)`、清空 `pre_seal_cmd_cards`、切到 `SkillPlanning` 且保留 `skills_done = false` / `skills_planned = true` / `turn_opened = true`、仅对真实封印/本回合点过的 `last_turn_np_slots` 置封印位。
- [x] 新增单测：
  - `dead_slot_ignores_bright_background_np_readiness_and_seal_scan`：验证 `field_servants = [0, 94, 309]` 且 Slot 0 下方全亮时 `is_hougu_ready()[0] == false`、不触发空位封印扫描；而中途接管 `[0, 0, 0]` 时仍保留原有像素检测。
  - `new_turn_and_battle_exit_clear_last_turn_np_slots`：验证跨回合/离战后 `last_turn_np_slots` 被清空，不污染下一回合恢复。
- [x] `cargo test --workspace` 全通过，无新增编译警告（`fgo-battle` 143 / `fgo-detect` 30 / `fgo-device` 27 / `fgo-dispatch` 13 / `fgo-gpui` 30 / `fgo-scene` 373 / `fgo-server` 7，0 失败）。
- [ ] 若用户需要，复跑 `cargo build --release -p fgo-gpui` 供下次重启生效（确保 `member_runner` 日志落盘）。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
