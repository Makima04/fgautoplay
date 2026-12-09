# Feature Spec: 基于在线多波次前瞻搜索的智能战斗策略 (`LookaheadPolicy`)

## 1. 目标与问题 (Goal)
- **现状痛点**：当前 [turn.rs](../../rust/crates/fgo-battle/src/turn.rs) 为单回合（Horizon = 1）启发式策略，在多波次且第 3 面含高血量 Boss 的主线关卡（如 `logs/latest.log` `T3808`–`T4163`，第六特异点「神王奥斯曼狄斯（3/3）(4/4)」）中，会在第 1/2 面倾泻全部技能和主手宝具，导致进入第 3 面 Boss 时 0 技能可用、低 NP 刮痧并硬吃敌方宝具与异常状态。
- **核心目标**：用**在线多波次前瞻搜索（MPC / Determinized Rollout）**替代硬编码的血量/波次 `if/else` 规则，直接复用纯 Rust 内存模拟器 [sim_env.rs](../../rust/crates/fgo-battle/src/sim_env.rs)，在每回合决策前模拟推演至通关，自然涌现出“前两面省技能攒 NP / 交 1 留 1 / 关键保命 / 第 3 面集中爆发”的智能策略，同时无感兼容**老号多核队**（如希耶尔 + C 呆 + 水伊吹）与**新号单核抱大腿队**（如孔明 + 低星嘲讽工具人 + 顶配助战）。

## 2. 开源方案调研 (Prior Art)
- **FGO-py (`hgjazhgj/FGO-py`)**：基于 `stage == stageTotal` 划分前期/最终阶段，但缺乏后续波次血量预测，且非最终面放行阈值偏低（`enemy > 1` 放行光炮、`max(enemy) > 23000` 放行单体），在第六章等 1/2 面即有 5 万–10 万精英怪的关卡仍会提前交空宝具。
- **社区攻略共识（NGA 2026 新手开荒指南 / Mooncell 新人入门）**：
  - 主线多面 Boss 战遵循“最小够用原则”：长效缓充（≥5T）开局释放，核弹/锁卡/短爆发留给最终 Boss 面，前两面靠平 A / 蓝链攒 NP 或交 1 留 1 过渡；
  - 新号速通多为“1 顶配助战（所长/水伊吹/摩根/学姐/汇呆/兽尼禄/雪城 B 叔）+ 孔明 + 1 级嘲讽/一面清杂手（乔老师/炎头/陈宫/大英雄）”，核心是保护单核大腿并把充能/保命留到高压回合。
- **本项目选型（Online Determinized Rollout）**：
  - 不采用战中 LLM（延迟 1–3s/回合且不擅长精确伤害计算）；
  - 不先做离线 PPO 训练（调参成本高且换阵容/版本需重训）；
  - 直接复用本项目已有的纯 Rust `BattleSimEnv`（单局推演 <0.1ms），通过 4–8 组随机发牌种子做信息集前瞻推演（总预算 <10ms/回合），零训练、零硬规则、全阵容泛化，且未来可平滑接入轻量 Value Network。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `rust/crates/fgo-battle/src/policy.rs`：`BattleVision` 新增可选方法 `upcoming_waves(&self) -> Vec<Vec<i32>>`，传递后续各波敌方血量配置（默认返回空）。
  2. `rust/crates/fgo-battle/src/sim_env.rs`：补齐模拟器与实战的对齐精度——支持导入 `ServantRuntimeStats`（实测 ATK / 宝具等级 / 技能等级 / 礼装被动）、按实际 `buff_turns` 追踪 Buff 持续回合、建模长效每回合缓充/防御（无敌/回避/减伤/嘲讽）与敌方满充能宝具伤害、提供 `BattleSimEnv::from_vision(...)` 从当前真实战局一键构造推演环境。
  3. `rust/crates/fgo-battle/src/lookahead.rs`（新增）：实现 `LookaheadPolicy`（实现 `BattlePolicy`），在 `begin_turn` / `skill_actions` / `select_cards` 中执行宏决策前瞻推演，选出最优的本回合技能计划与宝具使用约束。
  4. `rust/crates/fgo-scene/src/quest_intel.rs` 与 `loop_runner.rs`：支持按 `(quest_name, phase)` 区分多阶段主线关的波次情报，并通过 `FrameBattleVision::upcoming_waves()` 喂给策略层。
- **不改（Non-Goals）**：
  - 本次不重构 `fgo-scene` 的战斗状态机（留待独立 Spec 处理）；
  - 本次不引入外部神经网络推理库或在线 LLM API；
  - 保留原有 `HeuristicPolicy` 作为 Rollout 内部的快速 rollout policy 以及单波次/超时回退方案，不破坏现有单元测试。

## 4. 接口与状态契约 (Design Contract)

### 4.1 后续波次情报接口 (`BattleVision`)
```rust
/// Remaining waves after the current stage: each inner Vec holds enemy max HPs.
/// Empty when quest intel is unavailable or already on the final wave.
fn upcoming_waves(&self) -> Vec<Vec<i32>> { Vec::new() }
```
- **未知情报兜底**：若 `stage < stage_total` 但 `upcoming_waves()` 为空，则按主线 3 面关的保守先验合成后续波次（中间波 `[35_000, 35_000]`，最终波 `[180_000, 50_000]`），确保初见未知关卡也能自动留力。

### 4.2 候选宏决策（Macro Plans，零从者 ID 硬编码）
仅在 `stage < stage_total` 或存在敌方高压威胁时触发多波次 Rollout；每个候选方案由通用的 `SkillEffect` 属性自动生成，不写死任何从者编号：
1. **`SaveAll`（极致攒 NP）**：仅释放长效缓充/持续回血技能（`buff_turns >= 5`）及紧急保命，不交短爆发/锁卡/主动充能，本回合禁止交攻击宝具（选卡优先蓝链/暴击攒 NP）。
2. **`SpendOne(slot)`（交 1 留 N，针对每个有效输出位生成一个候选）**：仅围绕 `slot` 充能并释放其必要增伤，本回合仅允许 `slot` 释放宝具，其余从者的充能、锁卡与宝具全部保留。
3. **`BurstAll`（全力爆发）**：按当前 `HeuristicPolicy` 逻辑释放全部可用进攻技能与宝具，追求最快清掉当前波。
4. **`Survive`（防守过渡）**：仅当存在敌方满充能或我方残血时生成，优先交防御/无敌/回避/嘲讽/治疗技能，避免减员。

### 4.3 Determinized Rollout 与统一打分函数
- 对每个候选宏决策 `m`，克隆当前 `BattleSimEnv` 快照，使用 `K = 6` 个固定/确定性随机种子（覆盖不同后续发牌顺序）：
  - 第 1 步（当前回合）：严格执行候选 `m` 的技能集 + 受 `m` 约束的 8 选 3 选卡；
  - 后续回合（直至通关、团灭或达到 `horizon = 12` 回合）：由轻量快速的 `HeuristicPolicy` 自动推演打完剩余波次。
- 统一目标函数（跨所有 `K` 个种子取均值）：
  $$\text{Score}(m) = 1{,}000{,}000 \cdot P(\text{cleared}) - 1{,}000 \cdot \mathbb{E}[\text{turns}] + 500 \cdot \mathbb{E}[\text{hp\_ratio}] - 300 \cdot \mathbb{E}[\text{deaths}]$$
- **耗时预算保护**：单回合 Rollout 总耗时目标 `< 10ms`；若超过 `25ms` 预算，立即停止剩余候选并取当前最优（或回退 `HeuristicPolicy`）。

### 4.4 边界情况处理
- **最终波次（`stage >= stage_total`）**：无后续波次需要留力，跳过跨波次 Rollout（仅在敌方有 Break 血条或满充能时评估 `BurstAll` vs `Survive`），保持零额外延迟。
- **中途接管（`turn == 0` / 阵容未知）**：若 `field_servants` 全为 0 或敌方 HP 全为 `UNKNOWN`，直接透明回退到 `HeuristicPolicy`。
- **与技能 CD / 宝具封印兼容**：推演环境直接继承真实的 `skill_cd` 与 `is_hougu_ready()` 状态，绝不规划已在 CD 或被封印的技能/宝具。

## 5. 验收标准 (Definition of Done)
- [ ] **回归测试 1（第六特异点拉二真影 3/3 (4/4)）**：在 `sim_env` 中构造 `W1=[90k, 50k] / W2=[101k, 57k] / W3=[300k, 136k]` + `[希耶尔, C呆, 120黑杯水伊吹]`，对比 `HeuristicPolicy` 与 `LookaheadPolicy`，验证新策略自动在第 1/2 面保留核心技能或宝具、通关率更高且平均总回合数显著下降。
- [ ] **回归测试 2（新号单核抱大腿 3 面 Boss）**：构造 `[孔明, 乔尔乔斯, 120助战打手]` 对阵 3 面含 `200k` 关底 Boss 关卡，验证新策略自动为第 3 面保留大腿充能/爆发与嘲讽保命，通关率与剩余血量优于旧策略。
- [ ] **回归测试 3（未知情报兜底）**：`upcoming_waves()` 为空且 `stage = 1/3` 时，仍能合理保守留力且不卡死。
- [ ] **性能断言**：单回合 `LookaheadPolicy` 决策耗时在 release 模式下 `< 15ms`。
- [ ] `cargo test --workspace` 全部通过且 `fgo-gui` 编译无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
