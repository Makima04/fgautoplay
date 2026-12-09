# Spec: Layer 1 基础物理引擎完善、真机暴击星接入与选卡候选多样化

> 遵循 `docs/design/self-learning-battle-policy.md`（完善客观游戏基础物理原语，严禁从者特判硬规则）与 `AGENTS.md`。

## 1. 目标与问题 (Goal)
1. **补齐 Layer 1 基础物理原语**：目前 `gen_servant_db.py` → `skill_effects.rs` → `BattleSimEnv` 缺失多项 FGO 核心力学（NP 发动前提与消耗 `lossNp`、自充与群充分离、真实技能 CD 与减 CD `shortenSkill`、真实出星 `gainStar`、Extra 追击 `cardExtra(4004)` 独立倍率、敌方宝具封印 `donotNoble` 与回合末睡眠副作用），导致模拟器无法如实反映所长（`#444`）、杀狐、奥伯龙等从者的真实机制，后续自学习/序列搜索也会被失真物理带偏。
2. **接入真机暴击星观测**：技能界面右下角 `× 0 暴击星` 尚未接入 `BattleVision`，导致 `BattleSimEnv::from_vision()` 在技能阶段无法感知当前已有暴击星数。
3. **修复选卡候选池偏向三蓝问题**：高血量未清面时 `card_eval.rs` 的硬权重（`np_weight = 420`）可能只把三蓝组合送进前瞻，导致 Phase 2 多回合前瞻看不到“纯高伤打手暴击组合”。

## 2. 开源方案调研 (Prior Art)
- **Chaldea / Laplace (`chaldea-center/chaldea`)**：直接解析 Atlas Academy `nice_servant.json` 中的 `funcType`（`gainNp`/`lossNp`/`gainStar`/`shortenSkill`）、`tvals`（`4001..4004` 四卡特性）与 `coolDown` 数组，将技能建模为纯数据驱动的原语集合，不针对单个从者写策略逻辑。
- **采用思路**：延续本项目已有的 `tools/gen_servant_db.py` 自动代码生成链路，将上述通用原语直接导出为 `SkillEffect` 字段并在 `BattleSimEnv` 中真实结算；不引入重型 Python 运行时，保持纯 Rust `< 0.1ms` 模拟速度。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `tools/gen_servant_db.py` & `rust/crates/fgo-battle/src/skill_effects.rs`：扩展 `SkillEffect` 通用物理原语并重新生成 447 位国服从者库：
     - `self_np_charge: i32`（与 `np_charge` 分离，精确支持“自充 + 群充”叠加，如三破所长 S2 自身 +20% + 全体 +30%）
     - `np_cost: i32` & `drains_self_np: bool`（由 `lossNp` 自动导出，发动前提 `np >= np_cost`，释放后扣除/清零自身 NP）
     - `star_gain: i32`（由 `gainStar` 自动导出，替代 `sim_env.rs` 里 `crit_up >= 30 -> +20星` 的拍脑袋猜测）
     - `extra_up: i32`（识别 `TRAIT_EXTRA = 4004`，从 `card_up[0..3]` 剔除并独立结算在 Brave Chain Extra 攻击上）
     - `cooldown: u8`（读取 Atlas `coolDown[-1]` 真实 Lv.10 CD，替代写死的 `6`）与 `cd_reduce: u8`（由 `shortenSkill` 自动导出）
     - `np_seal_turns: u8`（由 `donotNoble` 自动导出）与 `end_turn_sleep: bool`（由 `selfturnendFunction` / 睡眠类副作用识别）
  2. `rust/crates/fgo-battle/src/sim_env.rs`：
     - `apply_skill_action` 严格校验发动前提（`np >= np_cost`）并如实结算上述全部原语（含 `cd_reduce`、真实 `cooldown`、`star_gain`、`extra_up`、`np_seal_turns`、`end_turn_sleep`）。
     - `execute_cards` 在 Brave Chain Extra 追击伤害中乘入 `1.0 + extra_up / 100.0`。
     - `BattleSimEnv::from_vision` 读取 `vision.get_stars()` 初始化当前暴击星。
     - 将 `LookaheadPolicy` 评分（同步微调）改为纯终局词典序对齐文档原则：**移除 `avg_hp_ratio` 我方血量加分**。
  3. `rust/crates/fgo-battle/src/policy.rs` + `rust/crates/fgo-scene/src/ocr_rois.rs` + `rust/crates/fgo-scene/src/loop_runner/battle_vision.rs` + `rust/crates/fgo-gui`（校准下拉项）：
     - `BattleVision` 新增 `fn get_stars(&self) -> i32 { 0 }`。
     - `OcrRoiConfig` 新增 `crit_stars: [u32; 4]`（默认 `[985, 655, 1080, 705]`，带 `#[serde(default)]` 兼容旧 `config/ocr_rois.json`），接入 `FrameBattleVision::get_stars()` 与 GUI 校准列表。
  4. `rust/crates/fgo-battle/src/turn/mod.rs`：
     - `top_card_candidates` 在返回候选手牌时，除了各宝具掩码最优解外，额外保证包含「**纯最高有效伤害手牌**」（不计 `np_weight` 偏置），让 Phase 2 多回合前瞻直接按真实总回合数在“凑三蓝（含 C呆 蓝卡）”与“打手纯高伤暴击”之间做客观裁决。
- **不改（Non-Goals）**：
  - 本 Spec **不改** `LookaheadPolicy` 的 5 宏模板为 Beam Search（留作下一步独立 Spec，确保每步改动边界清晰、可独立回归验证）。
  - 本 Spec **不加**后排 3 人替补队列（P1 独立 Spec）。
  - **严禁**添加任何针对从者 ID（如 `444`、`316`）的策略 `if` 硬规则。

## 4. 接口与状态契约 (Design Contract)
- `SkillEffect` 新增字段均在 `SkillEffect::EMPTY` 有零值默认，不破坏现有单测构造。
- `OcrRoiConfig.crit_stars` 使用 `#[serde(default = "default_crit_stars")]`，旧配置文件无需手工迁移；OCR 未识别时安全回退为 `0`。
- `SimServant` 新增 `extra_up` 聚合（来自 `TimedBuff.extra_up`）与 `sleep_turns: u8`（睡眠期间无法出卡/放技能）。
- `SimEnemy` 新增 `np_sealed_turns: u8`（宝具封印期间不释放敌方宝具且不涨充能）。

## 5. 验收标准 (Definition of Done)
- [ ] `python3 tools/gen_servant_db.py` 生成成功且 `#444`（所长）S1 `star_gain == 50, cd_reduce == 2, np_seal_turns == 1`、S2 `self_np_charge == 20, np_charge == 30`、S3 `np_cost == 100, drains_self_np == true, card_up == [0, 0, 30], extra_up == 100`。
- [ ] `fgo-battle` 新增离线物理单元测试：
  - `olga_444_s3_requires_100_np_drains_np_and_boosts_extra_chain`
  - `cd_reduce_and_real_cooldown_enable_skill_refresh`
  - `star_gain_flows_into_hand_crit_rate`
  - `top_card_candidates_includes_pure_damage_hand_against_high_hp_boss`
- [ ] `fgo-scene` 真机截图回归测试：使用 `artifacts/raw/10_attack.png` 验证 `crit_stars` ROI 正确识别为 `0`。
- [ ] `cargo test --workspace` 全部通过且 `fgo-gui` 编译无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
