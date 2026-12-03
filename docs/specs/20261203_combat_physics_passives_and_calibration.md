# Spec: 补齐战斗物理模型与分从者在线校准（职阶被动 / ExtraBuff / 1.5x克制与敌方职阶 / 分从者校准）

## 1. 目标与问题 (Goal)
- 修复 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) 中纯指令卡（尤其 `#444` 暴击与配拐回合）预测大幅偏低（`actual / pred` 达 `1.59x–3.33x`，如 `L67806: 1.70x`、`L68533: 2.73x`、`L68801: 3.33x`、`L69510: 1.59x`）及 `RESIST_MUL` 误把 `1.5x` 克制算成 `2.0x` 的物理建模缺口：
  1. 补齐全部 447+ 名从者的 **Atlas Academy 职阶被动技能（Class Passives）**；
  2. 修复 `Turn::ActiveBuffs::add_scaled` 漏加 `extra_up`、Extra 攻击漏加 `support_np_atk_bonus` 与固定加伤 `flat_dmg`（如神性）；
  3. 纠正 `RESIST_MUL` 粗暴的 `[1.0, 2.0, 0.5]` 假设，打通 `QuestIntel::dominant_enemy_class` → `FrameBattleVision::get_enemy_class` 的实时敌方职阶链；
  4. 将全局单一 `facecard_dmg_scale`（上限 `1.50`）升级为 **分从者指令卡在线校准**（上限 `2.50`），并将校准目标对齐 `1.00` 预期均值而非 `0.90` 保守下限。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - **Atlas Academy CN 静态库**（本地已缓存 [nice_servant_cn.json](file:///Users/makima/program/fgo_autoplay/tools/.cache/nice_servant_cn.json)，461 名从者）与 **Chaldea Laplace / FGO 官方伤害公式**；
  - **Fate-Grand-Automata (FGA)** / **FGO-py**：两者面向固定周回脚本，仅做硬编码技能序列，不建伤害/NP 物理模型。
- **采用/借鉴的核心思路**：
  - 从 `nice_servant_cn.json` 的 `classPassive` 自动抽取 `upCommandall`（361 条，含 A/Q/B/Extra）、`upCriticaldamage`（176 条）、`addDamage`（132 条，固定伤加算）、`regainNp`（34 条）、`regainStar`（30 条）、`upNpdamage`（7 条）、`upDropnp`（5 条）、`upAtk`（4 条），数据驱动生成到 `skill_effects.rs`（零从者硬编码规则）；
  - 按 Chaldea Laplace 标准公式：`total_card_dmg = card_mul_term + flat_dmg`（固定加伤不受色卡/暴击/宝具倍率放大，每张普通卡/宝具/Extra 分别结算）；`class_affinity` 严格区分标准 `2.0x` 与狂/AE/伪阶/Beast 典型的 `1.5x`。
- **不采用某些方案的原因**：
  - 不为 `#444` 等特定从者写特判系数（违反 `AGENTS.md` Rule 1 零硬编码约束）；
  - 不靠盲目堆高无界全局倍率替代物理公式，而是先补物理机制，再由分从者校准吸收圣杯/金芙芙/未识别礼装/星图差异。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `tools/gen_servant_db.py` 与生成的 `rust/crates/fgo-battle/src/skill_effects.rs`：新增 `PassiveEffect` 并附加到 `ExactServantProfile.passive`。
  - `rust/crates/fgo-battle/src/turn/mod.rs`、`turn/card_eval.rs`、`sim_env.rs`：
    - `ActiveBuffs::add_scaled` 补齐 `extra_up`；
    - 普攻 / 宝具 / Extra 统一纳入 `profile.passive`（含 `flat_dmg`、`crit_up`、`card_up`、`extra_up`、`np_dmg_up`、`atk_up`、`np_gain_up`、`np_per_turn`、`star_per_turn`）；
    - `card_eval.rs` Extra 补齐 `support_np_atk_bonus`，并用 `effective_class_affinity` 替换粗暴的 `RESIST_MUL[WEAK]=2.0x`。
  - `rust/crates/fgo-battle/src/policy.rs`、`calibration.rs` 与 `rust/crates/fgo-scene/src/loop_runner/{battle_vision.rs, battle_exec.rs, mod.rs}`：
    - `FrameBattleVision` 接入当前主敌方职阶（`with_enemy_class`）；
    - `BattleCalibration` 新增 `facecard_scale_by_servant: BTreeMap<i32, f64>`（`[0.50, 2.50]`，兼容旧 JSON），校准比值对齐 `pred / MIN_ROLL`（保留 `0.90` 清面安全下限）。
- **不改（Non-Goals）**：
  - 不修改 Phase 1 / Phase 2 卡牌搜索结构与刚合并的 `wave_cleared` 1T 清面守卫；
  - 不改动与本次无关的既有 10 条旧测试失败（如 `#444` S2 表单差异测试）；
  - 不新增复杂动态 UI OCR（职阶星图 / 敌方单怪特攻属性仍由分从者校准吸收）。

## 4. 接口与状态契约 (Design Contract)
- **新增数据结构**：
  - `skill_effects.rs`: `pub struct PassiveEffect { pub atk_up: i32, pub card_up: [i32; 3], pub extra_up: i32, pub np_dmg_up: i32, pub crit_up: i32, pub np_gain_up: i32, pub np_per_turn: i32, pub star_per_turn: i32, pub flat_dmg: i32 }`，`ExactServantProfile.passive: PassiveEffect`。
  - `calibration.rs`: `#[serde(default)] pub facecard_scale_by_servant: BTreeMap<i32, f64>`，`facecard_scale_for(servant_id: i32) -> f64`（优先用从者专属倍率，否则回退 `facecard_dmg_scale`，范围 `[0.50, 2.50]`）。
  - `policy.rs`: `BattleVision::get_facecard_dmg_scale_for(&self, _servant_id: i32) -> f64 { self.get_facecard_dmg_scale() }`。
- **兼容性与边界**：
  - `calibration.json` 反序列化缺失 `facecard_scale_by_servant` 时默认空 map，不破坏线上持久化缓存；
  - `get_enemy_class(pos)` 在未知或混编波次时回退 `None`，仍可通过卡面 `WEAK`/`RESIST` 结合攻击方职阶推断 `1.5x` vs `2.0x`；
  - `MIN_ROLL = 0.90` 对清面 `wave_cleared` 判定保持不变，仅在 `update_calibration_from_last_turn` 算误差比率时把 `pred` 还原为 `pred / MIN_ROLL`（均值对齐）。

## 5. 验收标准 (Definition of Done)
- [ ] 运行 `python3 tools/gen_servant_db.py` 重新生成 `skill_effects.rs`，验证 `#284`/`#418`/`#444` 被动字段数值与 `nice_servant_cn.json` 完全一致；
- [ ] 新增单元测试并全部通过：
  - `skill_effects`：验证从者职阶被动（如 `#284` 阵地建造 A+12% / 独自魔术 暴伤+10%、`#418` 单独行动 暴伤+12%、`#444` 阵地建造 A+10% / 神性 +250）准确生成；
  - `turn::tests`：`Turn::ActiveBuffs::add_scaled` 正确累加 `extra_up`，Extra 攻击正确包含 `support_np_atk_bonus` 与 `passive`，且 `WEAK` 对 `UnBeast`/`Berserker` 使用 `1.5x` 而对常规克制使用 `2.0x`；
  - `sim_env::tests`：`BattleSimEnv` 在 `execute_cards` 与 `tick_end_of_turn` 中正确生效被动暴伤/色卡/固定伤害/每回合 NP 与出星，且已知 `enemy_class` 时走精确 `class_affinity`；
  - `calibration::tests`：验证分从者指令卡倍率独立学习（不被队友均值拖平）、兼容旧 JSON、且均值对齐 `pred / MIN_ROLL` 不抵消 `0.90` 安全边际；
- [ ] `cargo check --workspace` 与 `cargo build --release -p fgo-gui` 编译通过且无新增告警，上述新增测试及受影响回归测试全绿。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
