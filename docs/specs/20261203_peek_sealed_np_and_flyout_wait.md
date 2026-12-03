# Spec: `peek_cards` 宝具封印前瞻感知与飞卡等待修复

> Created: 2026-12-03 | Status: Implemented

## 1. 目标与问题 (Goal)
- 修复高难/Boss 战（如第七特异点 `波斯湾` 提亚马特，[logs/latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log#L74714-L74790)）中「敌方施加宝具封印导致技能规划扣住不用 + 选卡首帧误触被封宝具卡并卡死恢复」的问题。
- 让系统在回合初 `peek_cards` 偷看手牌时一并识别当回合已受「宝具封印 / 无法行动」限制的宝具槽位，并准确传导至 `BattleSkill` 规划与 `BattleSimEnv` 模拟器；同时修复进入 `BATTLE_COMMAND` 首帧（`streak == 1`）漏触发飞卡等待（`col` 含 `-1`）的问题。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata/FGA`（Wait before Cards 固定毫秒延迟机制）、`FGO-py`（选卡阶段等待与封印弹窗避让）。
- **采用/借鉴的核心思路**：
  - 结合「内容就绪门控」与 `FGA` 飞卡缓冲思路：当 5 张指令卡任一卡花色仍为 `-1`（动画未落位）时主动等待，同时在回合前瞻（`peek_cards`）阶段同步采集不可用宝具状态给物理模拟器。
- **不采用某些方案的原因**：
  - 不采用 FGA 式固定 2000ms 盲等（会显著拖慢 Scrcpy 低延迟正常周回，且无法让技能规划提前感知宝具封印）；
  - 不使用硬编码 Boss/从者规避逻辑，继续坚持 `AGENTS.md` Rule 1 的纯物理建模原则。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `fgo-battle`:
     - `BattleVision` trait 新增 `fn is_hougu_sealed(&self) -> [bool; 3] { [false; 3] }`。
     - `SimServant` 新增 `pub np_sealed_turns: u8`（默认 `0`），由 `BattleSimEnv::from_vision` 依据 `vision.is_hougu_sealed()` 初始化（受封槽位置为 `1`，在 `tick_end_of_turn` 衰减），并在 `SimServant::execute_cards`、`BattleSimEnv::is_hougu_ready`、`LookaheadPolicy::can_slot_fire_np_this_turn` 与 `state_hash` 中统一生效。
  2. `fgo-scene`:
     - 修复 `step_battle_command` 的飞卡等待条件：在 `peeking_cards` 与正式 `select_card` 两条路径统一检测，只要 `self.streak < 4 && colors.contains(&-1)`，即返回 `card_flyout_wait`（修正此前 `self.streak >= 2` 漏过刚进 `BATTLE_COMMAND` 的 `streak == 1` 首帧的问题，同时对已完整落位的静态画面不额外拖延）。
     - 在 `step_battle_skill` 触发 `peek_cards` 前快照 `self.pre_attack_hougu_ready`；在 `peeking_cards` 返回前，针对就绪/未知宝具槽位运行统一 `2x` 分槽封印 OCR 与模板检查（`detect_sealed_np_slots` + `is_hougu_sealed_ocr` + `detect.is_hougu_sealed`），结果写入 `self.turn_sealed_np`。
     - 在 `SkillPlanning` 构造 `FrameBattleVision` 时传入 `self.turn_sealed_np`；`FrameBattleVision::is_hougu_ready()` 在非 `on_command_screen`（技能规划）阶段亦遵守 `self.turn_sealed_np` 掩码，同时实现 `is_hougu_sealed(&self)` 返回 `self.turn_sealed_np`。
     - 统一扩大/对齐 `is_hougu_sealed_ocr` 与 `detect_sealed_np_slots` 的纵向 ROI（`y = 120..305`, `scale = 2`）及 OCR 文本关键词集合。
- **不改（Non-Goals）**：
  - 不修改 `BattleSimEnv` 多随机种子（`CRN_SEEDS`）的乱数分布/尾部分位评分（留作后续独立优化项 3）。
  - 不增加任何从者/Boss 特判规则。
  - 不改动地图导航与助战 OCR 模块。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：
  - `rust/crates/fgo-battle/src/policy.rs`
  - `rust/crates/fgo-battle/src/sim_env.rs`
  - `rust/crates/fgo-battle/src/lookahead.rs`
  - `rust/crates/fgo-scene/src/loop_runner/battle_vision.rs`
  - `rust/crates/fgo-scene/src/loop_runner/battle_exec.rs`
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs`
- 状态流转与边界情况：
  - 回合结束进入新回合或离开战斗时，`mod.rs` 照常重置 `turn_sealed_np = [false; 3]`，防止跨回合残留误判；若本回合因敌方首轮行动/上回合末被封，且我方该槽位在技能规划前已 >=100% NP，`peek_cards` 会重新捕获并填充 `turn_sealed_np`。
  - 若 `peek_cards_before_skills == false`、无可用技能跳过了 `peek_cards`、或技能充能后才达到 >=100% NP，则在最终 `select_card` 阶段前仍有飞卡稳态等待 + `2x` 分槽封印前置检查兜底。
  - 若 `S3-3` 等技能需要消耗 `np_cost: 100` 且从者处于 `np_sealed_turns > 0`，技能仍可合法施放（FGO 规则：宝具封印仅禁止使用宝具卡，不禁止消耗 NP 槽的技能）。
  - 所有单元测试中使用默认 `BattleVision` 的 mock 自动继承 `is_hougu_sealed() -> [false; 3]`，零破坏性兼容。

## 5. 验收标准 (Definition of Done)
- [ ] `fgo-battle` 单元测试：模拟我方单/双主手满 NP 但 `is_hougu_sealed() == true`、敌方剩余 HP 需靠暴击平A击杀的场景，验证 `LookaheadPolicy` 不再错误给出 `SaveAll` 误判 1T 宝具清场，而是释放加星/攻击/锁卡等技能并正确在模拟器中禁止被封槽位放出宝具。
- [ ] `fgo-scene` 单元测试：
  - `peek_cards` 阶段捕获 `宝具封印` 并传入 `BattleSkill` 规划 `vision.is_hougu_sealed()` / `vision.is_hougu_ready()`。
  - `BATTLE_COMMAND` 在 `streak == 1` 且手牌含 `-1` 时触发 `card_flyout_wait`，而 5 卡齐全帧（如 `painted_command_frame()`）保持零延迟通过。
  - 已有 `peek_cards` 与 `recover_battle_command` 回归测试全部通过。
- [ ] 全量校验：`cargo test --workspace` 与 `cargo build --release -p fgo-gui` 正常通过。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
