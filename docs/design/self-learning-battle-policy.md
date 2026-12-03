# Self-Learning Battle Policy Architecture (Physics-First, Zero Hard Rules)

> Canonical design principle for `fgo-battle`. Every future battle-AI iteration MUST follow this document instead of adding servant-specific rules or ad-hoc macro patches.

## 1. 核心原则 (Core Principle)

**完善客观游戏基础效果规则，让策略机自己学会连招，绝不手写从者硬规则。**

- **允许且鼓励（Layer 1：基础物理引擎）**：把 FGO 客观存在的通用技能/战斗机制从 Atlas Academy 数据自动抽取并精确建模到 `BattleSimEnv`（类似象棋的走子规则，与具体从者无关）。
- **严格禁止（Layer 2：策略硬编码）**：
  - 禁止按从者 ID 写特判（例如 `if id == 444`、`if id == 418`、`if id == 316`）。
  - 禁止手写固定连招顺序模板（例如硬编码「先充能 → 再 3 技能 → 再 2 技能 → 再 1 技能」）。
  - 禁止为了绕开模拟器缺失的物理效果，在 `turn/mod.rs` 或 `lookahead.rs` 里打补丁阈值。

只要某套打法（如所长烧 NP 后回充 + 50 星三连、双杀狐减 CD 刷技能、奥伯龙 3 技能仅在斩杀回合施放、希耶尔锁卡暴击）策略机没打出来，**第一反应必须检查：是不是 Layer 1 物理引擎漏了基础效果，或者 Layer 2 搜索空间被手写模板卡死了**，而不是加一条 `if` 规则。

## 2. 两层解耦架构 (Two-Layer Separation)

### Layer 1：客观游戏物理原语（Data-Driven, Servant-Agnostic）

数据链路：`Atlas Academy CN JSON` → `tools/gen_servant_db.py` → `skill_effects.rs` (`EXACT_PROFILES`, 唯一数据源) → `servants_data.rs` → `BattleSimEnv`。

`SkillEffect` 与 `BattleSimEnv::apply_skill_action` 负责如实模拟以下通用力学原语：

1. **发动前提与代价（Preconditions & Demerits）**
   - `np_cost` / `drains_self_np`：要求 `np >= np_cost` 才合法，施放后扣除/清零自身 NP（如 `lossNp`）。
   - `self_sleep` / `hp_cost` / `sacrifice`：回合末眩晕睡眠（如奥伯龙 3 技能）、扣血、即死退场等副作用。
2. **精准充能与冷却（NP & Cooldowns）**
   - `self_np_charge` 与 `party_np_charge` / `target_np_charge` 分离，支持同一技能同时给自己和队友不同充能（如自身 +20% + 全体 +30% = 自身 +50%）。
   - `cd_reduce`：减少自身或目标技能冷却（支持一回合内二次刷新已冷却技能）。
3. **暴击星与指令卡力学（Stars, Cards & Extra）**
   - `star_gain`：实时增加当前暴击星，直接转化为下一阶段平 A 暴击率分布。
   - `extra_up`：独立作用于 Brave Chain 的 Extra 追击倍率，禁止混入红/蓝/绿三色魔放。
   - `card_lock` / `card_shuffle` / `np_oc_up`：锁卡洗牌、宝具 OC 阶段提升。
4. **生存与特殊机制（Survival & Gimmicks）**
   - 无敌/回避/毅力/嘲讽/防御提升/宝具封印/无敌贯通/弱化无效。
   - 阵营与伤害校准（`BattleCalibration` 在线根据实战伤害与回收率修正模拟器倍率）。

### Layer 2：自发现与自学习策略机（Search + Self-Play Learning）

决策层只看 `BattleSimEnv` 的合法动作与推演收益，不依赖手写“宏套餐”：

1. **Phase 1 — 合法技能序列搜索（Online Skill-Sequence Beam Search / MCTS）**
   - 取代 `LookaheadPolicy` 当前写死的 5 个 `MacroPlan` 模板。
   - 将单回合技能规划建模为短序列决策树：每步从当前**所有合法技能**（含御主技能 + `EnterAttack` 立即出牌）中展开，在 `BattleSimEnv` 中前向执行一步。
   - 使用 **Beam Search**（束宽 `B = 8..16`）+ **可交换无序 Buff 对称性去重**（仅在存在 `drains_self_np`、`cd_reduce`、`card_lock` 等顺序敏感原语时保留不同排列），控制纯 Rust 单回合耗时 `< 20ms`。
   - 末端接 8 选 3 选卡评估 + 多面 CRN Rollout，自然涌现出“先凑 100 NP → 烧 NP 开大 Buff → 回充 → 出星/锁卡 → 宝具平A平A”等任意复杂连招。
2. **Phase 2 — 离线自博弈价值/策略学习（Offline Self-Play Distillation）**
   - 利用纯 Rust `BattleSimEnv` 每秒数千局的高吞吐，在各类常见阵容与 1–3 面/高难关卡上离线运行 Beam Search / MCTS 生成高质量轨迹。
   - 蒸馏出极轻量的纯 Rust 价值/先验网络（推理 `< 0.2ms`），替代多面 Rollout 尾部的 `HeuristicPolicy`，并指导在线搜索剪枝。
   - 结合实战日志（`logs/latest.log` 与 `BattleCalibration`）持续校准环境模型，形成「模拟器物理完善 → 搜索发现最优解 → 离线自博弈泛化 → 实战校准闭环」。

## 3. 极简终局评分原则 (Minimalist Terminal Objective)

**策略限制越少、目标函数越纯粹，策略上限越高，且不会出现 Reward Hacking；同时对 Layer 1 物理引擎真实度的要求也越高。**

评分采用严格无混合权重的词典序比较：

1. **主目标 1 — 通关胜率（`win_rate`）**：唯一最高优先级；不设我方从者剩余血量加分（残血通关、黑杯扣血、卖拐嘲讽送死换后排与满血通关完全等价；若掉血真导致团灭会自然反映在胜率下降）。
2. **主目标 2 — 通关回合数（`-avg_turns`）**：胜率相同时，总回合越少越好，直接驱动搜索机自发发现高速连招。
3. **末位平局消歧（仅在胜率与回合数完全相等时生效，绝不干扰主目标）**：
   - 通关分支打平时：优先按键/技能动画次数更少的方案，避免真机空放无意义技能。
   - 全员未通关分支（0% 胜率）打平时：按「推进波次 → 削血比例」排序，且严格低于任意通关分支。
4. **离线基准集回归护栏**：用 `BattleSimEnv` 固化多类代表关卡，任何物理或搜索改动必须通过胜率与平均回合数回归校验。

## 4. 验收红线 (Checklist for Future Changes)

- [ ] 新增战斗能力时，是否只往 Layer 1 增加了通用物理原语，而没有写针对某个从者 ID 的策略 `if`？
- [ ] 评分函数是否严格遵守「胜率 ≫ 总回合 ≫ 极微弱技能节省」的词典序，且无中间过程刷分项与我方血量刷分项？
- [ ] `gen_servant_db.py` 生成的 `EXACT_PROFILES` 是否为唯一数据源（`servants_data.rs` 不再维护重复静态表）？
- [ ] 在 `BattleSimEnv` 离线基准回归测试中，策略机能否**不靠硬规则提示**，自主搜出目标连招并稳定少回合通关？
