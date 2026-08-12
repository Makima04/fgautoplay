# 离线战斗引擎架构

本文描述 **完整战斗引擎**（非 MVP 估伤 demo）的包布局、职责切分与回合时序。  
数值总式见 [`docs/formulas/combat.md`](../formulas/combat.md)；规则清单与实现状态见 [`mechanics.md`](mechanics.md)。

> **现状说明**：仓库中已有扁平的 `core/battle/*`（`simulator.py` / `deck.py` / `buffs.py` 等）作为早期原型。完整引擎目标形态是将 **离线状态机与结算** 收敛到 `core/battle/sim/`，与 **纯公式**（`formulas.py`）和 **真机选卡启发式**（`scorer` / `selector`）解耦。下文以目标布局为准。

---

## 1. 目标与边界

| 项 | 说明 |
|----|------|
| 目标 | 在本地用关卡数据 + 队伍数据，完整推演波次 / 回合 / 技能 / 指令卡 / 敌方行动，输出通关与 plan 日志 |
| 不连设备 | 无截图、无 ADB；与 autoplay 状态机独立 |
| 不复制 AGPL | 规则与公式自研；借鉴社区概念边界见 [`opensource.md`](opensource.md) |
| 公式唯一源 | 伤害 / NP / 出星只调用 `formulas.py`；引擎只组装输入字段与状态 |

---

## 2. 包布局

```
core/battle/
  formulas.py              # 纯函数：伤害 / NP / 星（已有，与引擎解耦）
  scorer.py                # autoplay 启发式权重（已有，真机路径）
  selector.py              # autoplay 选卡（已有，真机路径）
  sim/                     # 完整离线战斗引擎（目标模块）
    state.py               # BattleState、回合/波次计数、全局星池、RNG 句柄
    deck.py                # 15 卡牌库：洗牌、发 5、弃牌、重洗触发
    targeting.py           # 敌方焦点锁定、同从者连击目标锁
    buffs.py               # buff 实例、叠层、回合/次数、净化
    effects.py             # 技能 / 宝具 function → 挂 buff 或瞬时效果
    combat.py              # 结算 3 卡 + Extra；逐 hit 伤害与 overkill
    stars.py               # 出星累加、按 starAbsorb 分配、暴击率
    enemy.py               # 敌方回合：充能、粗粒度技能、伤害公式反演
    party.py               # 6 槽、阵亡、替补、重建牌库接口
    skills.py              # 技能 CD、施放、目标选择
    engine.py              # 主循环：波次 → 回合 → 阶段编排
    planner.py             # 贪心 / 搜索型行动规划
    loader.py              # 关卡 / 队伍 / 常量加载为引擎输入
```

### 2.1 与现有文件的对应关系

| 目标 `sim/*` | 当前近似来源（扁平模块） | 迁移方向 |
|--------------|--------------------------|----------|
| `engine.py` | `simulator.py` 中的 `BattleSimulator.run` | 只保留阶段编排，结算下沉 |
| `deck.py` | `deck.py` | 补齐 3 回合重洗、指令重洗、死替重建 |
| `buffs.py` / `effects.py` | `buffs.py` + `skills_presets.py` | 实例化生命周期 + function 映射 |
| `combat.py` | `simulator.py` 单卡结算 | 独立卡序 / Extra / hit 循环 |
| `stars.py` | 星池逻辑散落在 simulator | 分配与暴击率集中 |
| `enemy.py` | `ignore_enemy_damage` 粗伤 | 默认开启，对齐伤害公式 |
| `party.py` | `units.py` 中 `Party` | 6 槽 + 替补流程 |
| `planner.py` / `loader.py` | 同名扁平模块 | 接口对齐 `BattleState` |

`formulas.py`、`scorer.py`、`selector.py` **不进入** `sim/`：  
- 公式层可被 sim 与测试直接调用；  
- scorer/selector 服务真机 autoplay，可用 sim 估伤结果做后续增强，但依赖方向应为「autoplay → sim」，而非反过来。

---

## 3. 模块职责

### 3.1 `state.py` — 战斗状态

- `BattleState`：当前波次、敌人列表、前排/后排、牌库句柄、全局暴击星、回合计数器、日志缓冲。
- 持有 **可复现 RNG**（见 mechanics：牌组 / 伤害 random / 暴击骰）。
- 只存状态与只读查询；不直接写伤害公式。

### 3.2 `deck.py` — 指令卡组

- 前排最多 3 人 × 5 张 = **15** 张指令卡（宝具卡不进库）。
- 洗牌、每回合发 **5**、选 **3**、未选手牌与已出牌入弃牌模型。
- 重洗触发：满 3 个指令回合、前排阵亡/替补导致构成变化、指令卡重排类技能等。
- 输出当回合 `hand: list[CommandCard]` 与可选 NP 卡列表。

### 3.3 `targeting.py` — 目标锁定

- **攻击阶段一个焦点敌人**：ST 卡默认打焦点。
- 焦点死亡 → 按规则 **重选焦点**（通常下一存活敌人），后续卡打新焦点。
- **同从者连续指令卡** 共享同一目标锁；目标死亡后仍砸该目标（overkill），**不中途换下一只**；换从者才重选存活敌人。
- 全体宝具 / 全体技能不走焦点锁，对存活列表结算。

### 3.4 `buffs.py` — Buff 生命周期

- 实例字段：类型、数值、剩余回合、剩余次数、不可解除标记、来源（技能/宝具/礼装/被动力）。
- 叠层：同类加算 / 覆盖 / 独立实例（按类型策略表）。
- 净化：弱体解除 / 强化解除 / 驱散次数。
- **汇总接口**：`sum_mods_for_damage(card_color)` → 填入 `DamageInput` 等公式字段。

### 3.5 `effects.py` — 效果施加

- 将技能/宝具的简化 effect 或 Atlas function 摘要 → 调用 `buffs` 挂状态，或瞬时改 NP/星/HP。
- 与完整 function 解析渐进打通（状态见 mechanics「Atlas function」）。

### 3.6 `combat.py` — 我方攻击结算

- 输入：有序 3 卡（可含宝具位）+ 是否 Brave + 首卡色。
- 判定同色链 / Brave / 追加 Extra。
- 每张卡：按 hits 分布切伤；逐 hit 判 **overkill**，再调 `calc_np_gain_hit` / `calc_star_gen_hit`。
- 汇总伤害写回敌人 HP（含多血条 break 钩子）。

### 3.7 `stars.py` — 星与暴击

- 我方攻击阶段累计出星 → 全局星池。
- 下一次发牌/出牌前：按前排 `starAbsorb`（及 buff）**权重分配**星 → 每卡暴击率（`CRITICAL_RATE_PER_STAR` 风格）。
- 暴击骰用 seed；宝具强制不暴击。

### 3.8 `enemy.py` — 敌方回合

- 充能条 `chargeTurn`：满则放敌宝具（或数据驱动技能）。
- 敌方对从者伤害：同一套 `calc_damage`，角色对调（敌 atk、职阶、属性；指令色默认 Buster 等可配置）。
- 粗粒度敌技能：减益/充能/加攻等映射到 buff 字段。

### 3.9 `party.py` — 编队

- 6 槽：前 3 开战，后 3 替补。
- 阵亡 → 尝试替补上场 → 通知 deck 重建。
- 前排全灭且无替补 → 败北。

### 3.10 `skills.py` — 技能

- 每从者 S1/S2/S3：CD、是否可放、目标合法性。
- 施放窗口：默认在 **指令卡选择之前**（完整引擎主路径）；后续可扩「回合中插技能」若规则需要。
- 冷却在约定 tick 点 −1（与回合末 buff tick 对齐，见下节时序）。

### 3.11 `engine.py` — 主循环

- 加载完成后：`for wave in waves: while enemies alive: turn()`。
- 单回合严格按 **§4 时序** 调用各子模块。
- 产出 `BattleResult`（胜负、回合数、日志、残留 HP 等）。

### 3.12 `planner.py` — 规划器

- 贪心：估伤选技能 + 5 选 3 卡序。
- 可扩展：有限深度搜索 / 采样多 seed 统计通关率。
- 只读 `BattleState` 快照或轻量拷贝做 what-if，不绕过 `engine` 私自改正式状态（推荐）。

### 3.13 `loader.py` — 数据入口

- `data/quests/{id}_p{phase}.json` → 波次敌人。
- `data/servants/` + 队伍 YAML → 6 槽面板、技能等级、宝具。
- `data/constants/` → `CombatConstants`。
- 输出可注入 `engine` 的初始 `BattleState` / 配置对象。

---

## 4. 回合时序（完整引擎）

单波内，**一个指令回合**的推荐顺序：

```
1. 回合开始
   · 回合计数 +1
   · （可选）回合开始型 CE/MC/被动瞬时效果

2. 我方技能阶段
   · planner 决定释放顺序
   · skills.cast → effects → buffs
   · 即时 NP / 星 / 伤害类瞬时效果在此结算

3. 指令卡阶段准备
   · deck 发 5 张（不足则按规则重洗再建）
   · stars：用当前星池按 starAbsorb 分配 → 标记手牌暴击率 / 掷骰
   · 宝具可用则作为额外可选项（不占 15 库）

4. 选卡与目标
   · planner：5 选 3（有序）± 宝具位策略
   · targeting：锁定本攻击阶段焦点敌人

5. 攻击结算（combat）
   · 按卡序 1→2→3 结算普攻/宝具
   · 同从者连卡共享目标锁；焦点死亡则 retarget
   · 判定 Brave → 追加 Extra
   · 每卡多 hit：伤害 → overkill 标记 → NP / 出星
   · 敌人死亡、多血条 break、波次清空检查穿插其中

6. 星池结算（stars settle）
   · 本回合新产生的星写入全局星池（供下回合分配）
   · 本回合已消耗于暴击分配的星按规则清零或残留（对齐客户端：通常分配后星清零）

7. 敌方阶段（enemy）
   · 存活敌人：技能（粗）→ 充能 → 攻击 / 宝具
   · 对我方造成伤害（默认开启）；从者阵亡触发 party 替补钩子

8. Buff / CD tick
   · 持续回合类 buff remaining_turns −1，到 0 移除
   · 技能 CD −1（与「我方指令回合结束」对齐）
   · 次数型 buff 仅在触发时扣次，不在此重复扣回合（除非双维度）

9. 替补与牌库维护（party + deck）
   · 确认死替完成
   · 若牌库构成变化或到达 3 回合重洗点 → 重建 / 重洗

10. 胜负
    · 该波敌人全灭 → 进入下一波（重置该波相关状态，星/NP 按规则保留）
    · 全部波次清空 → 胜利
    · 我方全灭 → 失败
    · 超过 max_turns → 超时失败
```

### 4.1 时序简图

```
┌─────────────────────────────────────────────────────────┐
│  ally skills → deal 5 / crit assign → choose 3 cards    │
│       → resolve attacks (+ Extra, hits, OK)             │
│       → stars settle → enemy turn → buff/CD tick        │
│       → substitute / rebuild deck → next turn or wave   │
└─────────────────────────────────────────────────────────┘
```

---

## 5. 依赖方向

```
loader ──► engine ──► skills / deck / targeting / combat / enemy / party
                │              │
                │              ├── effects ──► buffs
                │              └── stars
                │
                └── formulas   （纯函数，无状态）
                └── planner    （建议只通过 engine API 或 state 快照决策）

autoplay: scorer / selector ──（可选）估伤──► formulas 或 sim 封装
```

原则：

1. **`formulas` 不依赖 `sim`**。  
2. **`sim` 不依赖视觉 / 设备**。  
3. Buff 只改公式输入字段，不在 `combat` 内手写第二套乘法。

---

## 6. 配置与可复现性

| 配置项 | 含义 |
|--------|------|
| `seed` | 主种子；派生 deck / damage random / crit 子流 |
| `max_turns` | 全局回合上限 |
| `ignore_enemy_damage` | **完整引擎默认 `false`（吃敌伤）**；估伤调试可显式关闭 |
| `random_mod` | 固定伤害 random（如 `1.0` 期望）或 `None` 表示掷骰 |
| planner 策略 | 贪心 / 搜索深度 / 是否自动放技能 |

CLI 与 YAML 约定见 [`README.md`](README.md)。

---

## 7. 相关文档

| 文档 | 内容 |
|------|------|
| [`README.md`](README.md) | 快速开始、CLI、数据依赖 |
| [`mechanics.md`](mechanics.md) | 完整规则清单与 Implemented / Partial / Planned |
| [`opensource.md`](opensource.md) | 社区项目对照与许可证边界 |
| [`docs/formulas/combat.md`](../formulas/combat.md) | 伤害 / NP / 星公式 |
| [`docs/architecture/overview.md`](../architecture/overview.md) | 全仓库架构 |
