# Feature Spec: Headless 战斗模拟器地基补齐与微观战斗求解升级

> 状态：Draft（待用户确认后开始编码）  
> 日期：2026-12-06  
> 关联原则：遵循 `AGENTS.md` 物理引擎优先、零从者硬编码规则、终端优先评分（`win_rate >> -avg_turns >> tiny tie-breaker`）。

---

## 1. 目标与问题 (Goal)

在现有 `fgo-battle`（~80% 模拟器 + ~85% 在线 Beam Search）基础上，按“先补地基、再补微观求解”两阶段补齐高难本与换人 3T 轴的核心短板：
1. **地基（Headless Simulator）**：补齐 6 人完整队伍（后排替补 + 战斗服换人 Order Change）、天地人星兽阵营克制与常见特性/特攻乘区、以及结构化 Break 血条多血量与破血触发器。
2. **微观求解（Micro Battle Solver）**：将换人/洗牌接入动作搜索空间、加入 `0.9×` 伤害下限斩杀校验，并新增面向长线/高难多血条的确定化 MCTS（Determinized MCTS）求解器。

---

## 2. 开源方案调研 (Prior Art)

- **Chaldea App / Laplace 战斗模拟器**（[chaldea.center](https://chaldea.center/)）：支持 6 人队伍、Order Change 换人、御主礼装与完整伤害乘区（职阶/阵营/特攻/乱数），验证了“纯数据驱动 6 槽队伍 + 状态冻结后排”是 FGO 仿真的标准建模方式。
- **Atlas Academy CN 静态数据**（本地已缓存 `tools/.cache/nice_servant_cn.json` 59.7 MB）：直接提供全 447 名从者的 `attribute`（`sky`/`earth`/`man`/`star`/`beast`）、`traits` ID 列表、以及宝具 `damageNpIndividual` 特攻倍率与目标特性。
- **GamePress Break Bar 机制文档**（[fgo.gamepress.gg/break-bar-guide](https://fgo.gamepress.gg/break-bar-guide)）：Break 血条除防止单回合溢出秒杀外，核心机制在于“破血瞬间触发气槽满格 / 耐性 / 强化解除 / 攻防 Buff”，迫使求解器学会卡破血时机或提前留防御技能。
- **不采用的方案**：不引入脚本语言（Lua/JS）来写敌方 AI，避免运行开销与维护复杂度；改为在 Rust 内用零分配枚举原语 `BreakTrigger` 表达常见高难机制，保持每秒数千次纯内存推演速度。

---

## 3. 范围与非目标 (Scope & Non-Goals)

### 要改（In Scope）
- **Phase 1 — 地基（模拟器与数据层）**
  - `tools/gen_servant_db.py` & `rust/crates/fgo-battle/src/skill_effects.rs`：从本地 `nice_servant_cn.json` 提取 `attribute`（天地人星兽）、常用 `traits: u64` 位掩码、宝具特攻（`np_trait_mask: u64`, `np_trait_mul: i32`）。
  - `rust/crates/fgo-battle/src/policy.rs`：补充 `SkillAction::order_change(front, back)` 构造器、`BattleVision` 后排只读查询默认实现（向后兼容现有 `fgo-scene` / `fgo-gui`）。
  - `rust/crates/fgo-battle/src/sim_env.rs`：
    - 6 人队伍模型（`party: [SimServant; 3]` + `backline: Vec<SimServant>`），阵亡自动从后排依序补位。
    - `OrderChange` 换人执行（交换前/后排槽位、后排 Buff/NP/CD 冻结不衰减、触发御主技能 CD、按 FGO 规则刷新当前手牌）。
    - 阵营克制倍率（`1.1x / 0.9x / 1.0x`）与特攻倍率乘区，以及 `DamageRollMode`（`Expected(1.0)` / `MinRoll(0.9)` / `Random`）。
    - `SimEnemy` 结构化多血条 `bar_hps: Vec<i32>` 与 `break_triggers: Vec<Vec<BreakTrigger>>`。
- **Phase 2 — 微观战斗求解**
  - `rust/crates/fgo-battle/src/lookahead.rs`：在 `legal_atomic_actions()` 中开放合法的 `OrderChange` 与 `CardShuffle`；更新 `state_fingerprint()` 纳入后排与破血状态；斩杀判定支持 `MinRoll(0.9)` 校验。
  - `rust/crates/fgo-battle/src/mcts.rs`（新增）& `lib.rs`：实现 `DeterminizedMctsSolver`（多随机种子 CRN + UCB1 选择 + 合法技能/换人/选卡展开 + 终端优先评分 `win_rate >> -avg_turns >> -skills_used`）。

### 不改（Non-Goals）
- **不做宏观配队搜索**（从玩家 Box 自动挑队伍/礼装/遗传算法）——按用户要求暂缓。
- **不改视觉识别与真机点击层**（`fgo-device` / `fgo-detect` / `fgo-gui` / `fgo-scene` 暂不新增换人真机点击流程，仅保证 workspace 零破坏编译通过）。
- **不添加任何从者专属硬编码连招或规则**。

---

## 4. 接口与状态契约 (Design Contract)

### 4.1 阵营与特性位掩码 (`skill_effects.rs`)
```rust
pub const ATTR_UNKNOWN: u8 = 0;
pub const ATTR_SKY: u8 = 1;
pub const ATTR_EARTH: u8 = 2;
pub const ATTR_MAN: u8 = 3;
pub const ATTR_STAR: u8 = 4;
pub const ATTR_BEAST: u8 = 5;

/// FGO 阵营相性：天>地>人>天 (1.1/0.9)，星↔兽 (1.1)，其余 1.0
pub fn attribute_advantage_mul(attacker: u8, defender: u8) -> f64;
```
- `ExactServantProfile` 新增字段：`attribute: u8`、`traits: u64`、`np_trait_mask: u64`、`np_trait_mul: i32`（单位为百分比，无特攻为 `0`，常规 150% 特攻为 `150`）。
- 特性位掩码覆盖 18 个高覆盖核心特性（`DIVINE`, `HUMANOID`, `DRAGON`, `RIDING`, `DEMONIC`, `MALE`, `FEMALE`, `KING`, `THREAT_TO_HUMANITY`, `SERVANT`, `UNDEAD`, `WILD_BEAST`, `ROMAN`, `ARTHUR`, `FAE`, `MECHANICAL`, `EARTH_ATTR`, `SKY_ATTR`）。

### 4.2 6 人队伍、换人与 Break 触发器 (`sim_env.rs`)
```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DamageRollMode {
    Expected, // 1.0x（默认期望）
    MinRoll,  // 0.9x（稳定斩杀下限）
    Random,   // [0.9, 1.1] 随机乱数
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BreakTrigger {
    ChargeNpMax,
    NpResist { pct: i32, turns: u8 },
    PierceNukeNextTurn,
    AtkUp { pct: i32, turns: u8 },
    DefUp { pct: i32, turns: u8 },
    CleanseSelf,
    PartyNpDrain { amount: i32 },
    PartyBuffClear,
}
```
- `BattleSimEnv` 新增字段：`pub backline: Vec<SimServant>`（默认 `Vec::new()`，完全向后兼容现有 3 人测试）、`pub roll_mode: DamageRollMode`（默认 `Expected`）。
- `SimEnemy` 新增字段：`pub attribute: u8`（默认 `0`）、`pub traits: u64`（默认 `0`）、`pub bar_hps: Vec<i32>`（空时沿用旧逻辑 `max_hp`）、`pub break_triggers: Vec<Vec<BreakTrigger>>`（空时无触发）。
- **边界情况**：
  - 后排为空时，`OrderChange` 不出现在合法动作中；前排全灭且后排全灭才判负。
  - 换人进入后排的从者，其 `buffs` 与技能 CD 冻结（不随回合递减），符合 FGO 规则。
  - 若 `bar_hps` 长度小于 `break_bars`，剩余血条自动回退使用 `max_hp`。

### 4.3 确定化 MCTS 求解器 (`mcts.rs`)
```rust
pub struct MctsConfig {
    pub seeds: Vec<u64>,        // 默认 8 组 CRN 种子
    pub iterations_per_seed: usize, // 默认 128
    pub max_turns: usize,       // 默认 20
    pub ucb_c: f64,             // 默认 1.414
    pub roll_mode: DamageRollMode, // 默认 MinRoll 用于稳健性评估
}

pub struct MctsPlan {
    pub first_turn_skills: Vec<SkillAction>,
    pub first_turn_cards: [usize; 3],
    pub win_rate: f64,
    pub avg_turns: f64,
    pub min_roll_verified: bool,
}
```
- 提供 `DeterminizedMctsSolver::solve_turn(&BattleSimEnv, &MctsConfig) -> MctsPlan` 以及全流程评估接口 `evaluate_mcts_battle(...)`，便于在单元测试中直接与 `HeuristicPolicy` / `LookaheadPolicy` 对比胜率与回合数。

---

## 5. 验收标准 (Definition of Done)

- [ ] `python3 tools/gen_servant_db.py` 使用本地缓存无网络成功重新生成 `skill_effects.rs`（447 名从者含 `attribute` / `traits` / 宝具特攻）。
- [ ] 新增单元测试全部通过：
  1. `attribute_and_trait_damage_multipliers`：验证天/地/人/星/兽 `1.1x / 0.9x / 1.0x` 及特攻宝具乘区精确生效。
  2. `backline_auto_sub_in_on_frontline_death`：前排阵亡后后排依序补位，且后排冻结状态正确激活。
  3. `order_change_swaps_and_freezes_backline_state`：战斗服 S3 换人后，离场从者 NP/Buff/CD 冻结，进场从者立即可用技能，御主技能进入 CD。
  4. `break_bar_triggers_fire_on_bar_break`：破血不溢出伤害，正确切换下一条 `bar_hps` 并触发 `ChargeNpMax` / `NpResist` / `PartyNpDrain` 等效果。
  5. `lookahead_discovers_order_change_3t_clear`：3T 换人场景下，求解器自发发现通过战斗服换入后排充能拐完成 3T 斩杀（零硬编码规则）。
  6. `min_roll_lethal_prevents_gambling_line`：`0.9×` 下限校验拦截“1.0× 刚好斩杀但 0.9× 留血”的冒险路线。
  7. `determinized_mcts_beats_heuristic_on_break_bar_boss`：多血条带破血满气槽的高难 Boss 场景，MCTS 胜率显著高于基线策略且自发留存防御/换人应对破血大招。
- [ ] `cargo test --workspace` 全部通过，且 `fgo-gui` 编译无新增警告。

---

## 6. 止损规则

- 任一阶段在 `cargo test -p fgo-battle` 连续修复 3 次仍未通过或导致既有基准回归（例如 3T 周回/常规主线胜率下降），立即停止扩展并回滚至上一个绿灯状态重新定位。
