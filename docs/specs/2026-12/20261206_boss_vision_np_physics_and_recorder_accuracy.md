# Spec: Boss Break 血条/敌方职介视觉根治、数据驱动宝具物理原语与录制器真回合对齐

> 基于真实录制样本 `artifacts/recordings/20261206_161817_manual`（LB1 伊凡雷帝 3 血终战 8T 手打通关）暴露的感知盲区与 Layer 1 物理缺口，按 [self-learning-battle-policy.md](../design/self-learning-battle-policy.md) 零硬编码原则进行结构化根治。

## 1. 目标与问题 (Goal)
- 根治实机高难 Boss 战中的 4 类系统性问题：
  1. **Break 血条漏检 (`bb=[0]`)**：旧检测器仅扫描 `(92+250*pos..+60, 66..76)` 且漏掉了蓝色/绿色 Break 宝石，而实测 FGO CN Break 宝石位于 `(82+250*pos + 17*g, 57..65)`。
  2. **战中敌方职介盲区**：无关卡库记录的 Boss（如 LB1 伊凡雷帝骑兵）默认 1.0x 职介，导致暗匿者 2.0x 克制与术阶 0.5x 抵抗完全失真，伤害低估 48%–83%。
  3. **Layer 1 宝具物理缺失**：`BattleSimEnv` 未建模 Atlas Academy 中的客观宝具效果原语（每回合全体 NP/HP/产星缓充、攻击宝具自带增伤/无视防御/全队或自身后置充能），导致梅林/烟雾镜/希耶尔等从者 NP 与伤害预测误差高达 30%–80%。
  4. **录制复盘失准**：动画帧误触发 `cardstrip` 导致 8 回合被拆成 13T、未对齐 `回合数 N`、`与从者的羁绊` 未判通关、冷却 `剩余 N` 退化为 1、总星数 `(25)` 读成 0、编队 `10/10/10 宝具5` 漏读及跨回合 Buff 未延续。

## 2. 开源方案调研 (Prior Art)
- **Atlas Academy CN Static JSON (`tools/.cache/nice_servant_cn.json`)**：直接提供全部 447 名国服从者宝具的标准化 `functions`（`addState`/`addStateShort` 的 `regainNp`/`regainHp`/`regainStar`/`upAtk`/`upNpdamage`/`upCommandall`/`specialInvincible`/`pierceDefence`/`pierceInvincible`，以及 `gainNp`）。
- **FGO-py / FGA 视觉实践**：Break 菱形宝石固定位于血条左下固定 17px 步距格位，且严格左对齐连续填充（左起第 `g` 格暗则后续必为空，可完全免疫雪景闪电背景干扰）；指令卡界面必须以右下角 `返回` 按钮文字为硬锚点。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `fgo-detect/src/battle_vision.rs`：重构 `get_enemy_break_bars` 为 3 格左起连续饱和色宝石检测（支持紫/蓝/红橙/黄/绿全色系），并添加真实 LB1 2血/1血/0血 3 帧回归测试。
  2. `fgo-battle/src/skill_effects.rs` & `sim_env/`：新增数据驱动 `NpEffect`（全 447 名从者自动由 `nice_servant_cn.json` 生成，零从者 ID 硬编码）；在 `TimedBuff` 补 `star_per_turn`/`hp_per_turn`；在 `BattleSimEnv::execute_cards` / `finish_turn_phase` 接入通用宝具前/后置原语与保守受击 NP 回充。
  3. `fgo-scene`：
     - 新增战中敌方职介 OCR `ocr_enemy_class_slot` 并接入 `FrameBattleVision`（关卡库缺失时自动兜底）与 `battle_recorder`；
     - 增强 `formation.rs` 读取国服新版中段 `10/10/10 宝具5`（兼容 `tap_0013.png` 静态编队图）；
     - 升级 `battle_recorder/{capture,reconstruct,analyze}.rs`：`BattleCommand` 增加 `返回` OCR 硬校验、读取 `回合数 N` 精准对齐回合、`与从者的羁绊` 通关 OCR、冷却 `剩余 N` 与总星 `(N)` OCR、跨回合延续 `TimedBuff`。
- **不改（Non-Goals）**：
  - 绝不写针对梅林/烟雾镜/希耶尔或伊凡雷帝的任何 ID/关卡特判规则。
  - 不改动 `fgo-device` 与 `fgo-gui` 布局。

## 4. 接口与状态契约 (Design Contract)
- `fgo_battle::NpEffect` 挂载在 `ExactServantProfile.np_effect`（提供 `NpEffect::EMPTY` 常量默认值）。
- `fgo_scene::RecordedEnemyState` 新增 `#[serde(default)] pub class_id: Option<u8>`，`RecordedTurn` 新增 `#[serde(default)] pub game_turn: Option<u32>`（向后兼容旧 `session.json`）。
- 保留 `fgo_battle::BattleVision`、`BattlePolicy`、`LookaheadPolicy` 全部现有签名不变。

## 5. 验收标准 (Definition of Done)
- [ ] `fgo-detect` 真实截图回归：`kf_skill_0003.png` → `break_bars == 2`、`kf_skill_0025.png` → `1`、`kf_skill_0042.png` → `0`、`10_attack.png` → `0`。
- [ ] `fgo-battle` 单测：新增数据驱动 `NpEffect`（每回合 NP/星/HP 缓充、宝具前置增伤/无视防御、宝具后置全体/自身充能）测试，且原有 87 项单测全部通过。
- [ ] `fgo-scene` 真实录制回归：离线重跑 `artifacts/recordings/20261206_161817_manual`，精准还原为 **8 回合 · 通关**、识别敌方 `骑兵 (class_id=4)` 与 `2→1→0` Break 条、识别编队 `NP5 / 10-10-10`、显著降低伤害与 NP 预测误差。
- [ ] `cargo test -p fgo-device -p fgo-detect -p fgo-battle -p fgo-gui` 与 `cargo test -p fgo-scene battle_recorder` 全通过，`cargo build --release -p fgo-gui` 编译通过。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
