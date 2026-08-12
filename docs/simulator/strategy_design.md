# 面向多用户的动态策略模拟场 — 设计文档

> 状态：**v3**（LLM=API 已定；L1 战术层已实现；QuestProfile 关卡感知已实现）
> 目标：把 `core/battle/sim/` 从"固定队伍 + 每回合贪心"升级为 **输入驱动的动态模拟场**。
> 输入 = 任意用户的从者池（各自等级/技能/宝具/礼装）+ 任意关卡 Boss；输出 = 配队建议、技能节奏、NP 循环、胜率模拟与实机实时策略。
> 铁律：**策略一律从从者真实技能数据动态推导；LLM 只做"技能/宝具文本→规范化效果"的兜底解析（离线、缓存、可校验），模拟数值与战术决策永不经过 LLM。**

---

## 0. 产品形态（已确认）

- **部署**：本地程序（CLI + 设备控制）。
- **用户数值**：队列识别自动预填 roster（从者/等级/技能等级识别）→ 用户确认/修改。
- **配队**：自动建议 + 用户手动指定两种。
- **从者池**：全 FGO 从者库（`data/servants/` 现仅 12 个为调试样例，正式走按需抓取）。
- **两种模拟模式**：
  - **模式A 纯模拟**：roster + quest → 离线推演 → 胜率/回合数/技能脚本。
  - **模式B 实机同步**：ADB/OpenCV 读实机状态 → 转 sim 状态 → 每回合重规划 → 指令回实机。

## 1. 分层架构（LLM 定位：只做"文本→结构化"）

| 层 | 职责 | 实现 | LLM |
|---|---|---|---|
| **L0 数据解析** | 技能/宝具 JSON → 规范化效果（EffectSpec 词汇表） | 硬规则优先（现有 atlas_funcs 链），**解析失败的走 LLM 读日文 detail** | ✅ 兜底解析 |
| **L0' 机制** | 角色分类、效果语义 | 确定性代码 | ❌ |
| **L1 战术** | 技能节奏、NP 循环、选卡、实机实时重规划 | 公式 + **模拟器自搜**（sim 即评估函数） | ❌ |
| **L2 战略** | 配队建议、波次战术（可选增强） | 规则底座；LLM 建议必须 sim 验证 | ✅(可选) |

**核心分工**：LLM 解决"技能/宝具文字看不懂"（从者技能是日文描述，硬规则无法穷举
400+ 从者的新机制/未知 funcType）；**分类完成之后，怎么打完全由程序算法决定**。

**LLM 作为兜底解析器的守则**：
1. 不是主通道：functions 能硬规则解析的效果绝不走 LLM，只有解析缺口/未知 funcType 才路由；
2. 交叉校验：LLM 输出与 functions 可解析部分对拍，不一致 → 标记人工/规则兜底，不直接采信；
3. 离线批处理：新从者抓取时跑一次 → 存规范化缓存；**模拟运行时永不调用 LLM**（确定性）；
4. 输出接现有 EffectSpec 词汇表（type/value/turns/target），下游管道全部复用；
5. 可测性：12 个现有从者作为人工标注地面真值，断言 LLM 分类与人工一致率 ≥95%。
6. **选型（已定）**：走 API（只在新从者抓取时调用，频次低——每次版本更新几十个从者，成本可控）。

**L1 为什么用"模拟器自搜"而非手写规则**：规则表无法穷举新从者/新机制。
搜索方案：候选"全局技能计划"（谁/哪回合/开哪个技能）→ 每个计划用 sim 完整跑 1 场（~50-100ms）
→ 以胜率/回合数为分评分取最优。任何从者、任何关卡天然适配，无需维护策略规则。
搜索规模估算：每从者 3 技能 × 前排 3 人 × 5 回合的可行计划 ≈ 数百个候选 → 数秒出结果。

**LLM 不碰 L1 的原因**：模式B 每回合决策要求毫秒级，LLM 秒级延迟不可行 → 实时规划必须确定性搜索；回归测试需要确定性 → 模拟数值永不经 LLM。

---

## 2. 数据管道（全从者库）

```
collectionNo ──► 缓存检查（data/servants/）──► 缺失 ──► Atlas API 抓取（fetch_servant_stats.py 扩展）
   ──► 归一化 JSON ──► sim 可直接加载
```

- **即取即缓存**：任意用户池从者自动补齐，不预先灌全库（400+ 从者按需抓，总量小）。
- **效果解析链（LLM 兜底）**：
  ```
  functions 硬规则解析 ──► 覆盖率达标? ──► 是：结束
        └─ 否/未知 funcType ──► LLM 读 name+detail+functions(日文文本)
              ──► 规范化 EffectSpec 列表 ──► 与 functions 可解析部分交叉校验
              ──► 存 data/effects_norm/<collectionNo>.json 缓存（模拟运行时不调用 LLM）
  ```
- **分类器全库回归**：随机抽 50+ 从者，断言角色标签非空且类别分布合理 → 证明规则覆盖面。
- **等级→数值**：`atkBase/atkMax` 线性插值（P0）；growth curve 抓取（P1）。
- **未知效果兜底**：解析与 LLM 都失败 → 日志 + 低分占位（现有 presets 链继续生效）。

## 3. 输入模型

### 3.1 用户 roster（队列识别预填 + 用户确认）

```yaml
profile: "player_a"
quest_id: 1000501
phase: 1
servants:
  - collection: 355
    level: 120
    np_level: 3
    skill_levels: [10, 10, 10]
    fou_atk: 2000
    fou_hp: 2000
    append_skills: {2: 10}          # 附加技能2（初始NP）
    ce: {id: 40, mlb: true, level: 100}
  - collection: 284
    ...
team_mode: auto | manual            # 配队：自动建议 / 用户指定
manual_slots: [355, 284, 316]       # manual 时用户选前排
```

### 3.2 关卡输入

`data/quests/` JSON 已是结构化输入（waves/hp/atk/class/chargeTurn/roleType/skills），不变。

---

## 4. 关卡画像 QuestProfile（sim/quest_profile.py，已实现）

**回答"单怪面要单体主C、全多怪要群体主C"**——从 quest JSON 推导：

- `wave_sizes`：每波敌人数 → `carry_preference` = single / aoe / mixed；
- `carry_style_weight(np_is_aoe)`：按多敌波次占比在 [0.6, 1.4] 加权——
  全多怪 → 群体 1.4/单体 0.6；全单怪 → 反过来；混合按占比；
- `class_advantage_vs_quest(class)`：该职阶对整关敌人的加权克制倍率（多怪波权重 ×2）；
- `earliest_enemy_charge`：敌方最早宝具回合（供生存技节奏）；
- 权重已接入 RoleClassifier：**同一主C在全单怪关与全多怪关的主C分数不同**（单怪关单体主C分更高，反之亦然），配队建议自然偏向匹配形态的主C。

## 5. 动态角色分类器 `RoleClassifier`（sim/roles.py，已实现）

### 4.1 原理

技能 functions + NP + 面板 → 效果类型计分 → 阈值定标签（画像式，非互斥）。

| 效果类别 | 判定来源 | 权重方向 |
|---|---|---|
| 充能 | `gainNp`（ptAll=群/ptOne=单/self） | 拐 + 自充算打手价值 |
| 色卡 buff | `upArts/upQuick/upBuster` | 拐 |
| 宝威 | `upNpDamage`（1T 高权） | 爆发拐 |
| 暴击 | `upCriticalDamage`/`upStarAbsorb`/`gainStar` | 暴击拐 |
| 攻击 | `upAtk`（群/单） | 拐 |
| 生存 | `upEvade`/`upInvincible`/`upGuts`/`gainHp` | 生存拐 |
| 嘲讽 | `upTargetFocus` | 坦克 |
| 输出 | NP卡色/段数/面板 atk/attackType/traits 特攻 | 主C |

标签：`main_carry / np_support / card_support / burst_support / crit_support / survival_support / tank / hybrid`。

**已实现要点**：
- 主C门槛：`np_multiplier > 0.5`（无伤害宝具的纯辅助不可能是主C）；
- 拐向惩罚：效果全给队友、自身零输出信号 → 主C分 ×0.4；
- 关卡形态权重已接入（见 §4）；`suggest_team()` 给出确定性基线配队。

> 附带修复（units.py）：**辅助宝具（无 damageNp 函数）的 np_multiplier 从默认 4.5 改为 0**——
> 修复前术呆等辅助的宝具在模拟里打 450% 伤害，属隐性 bug。

### 4.2 现役 12 从者分类示例（真实数据预演）

| # | 从者 | 关键数据（满级） | 分类 |
|---|---|---|---|
| 355 | 伊吹童子 | atk 12961；Buster AOE；自充50%；3T 增伤×2 | **main_carry** |
| 418 | C.I.E.L | atk 11658；5T 100%自增伤+每回合NP；1T无敌+指令重置 | main_carry / survival |
| 237 | 紫式部 | atk 11374；Arts AOE+特攻；自充30% | main_carry（蓝） |
| 385 | Aesc | atk 11828；群充50%+全队卡性能 3T | hybrid |
| 316 | 奥伯龙 | atk 11810；AOE Buster；单充50%；**1T 宝威100%+红放100%** | burst_support + main_carry |
| 2 | 阿尔托莉雅 | ST Buster；自充30% | main_carry（单体） |
| 194 | 示巴女王 | ST Arts；1T 宝威100% | main_carry（单体） |
| 284 | 术呆 | 群攻20% 3T + 群充30% + 单充20% + 蓝放50% 3T | np_support + card_support |
| 37 | 孔明 | 群攻30%/防50% 3T + 单充30% | np_support |
| 314 | 光之高扬斯卡娅 | 单充50% + 红放50% 3T | card_support（红） |
| 215 | 斯卡蒂 | 绿放50% + 暴伤100% 3T + 单充50% | card_support（绿）+ crit_support |
| 62 | 玉藻前 | 蓝放50% + 回血2500 | card_support / survival |

> 全库场景：绿卡主C（如项羽/迦摩/总司等）由分类器自动识别并与斯卡蒂匹配——分类器按画像匹配，不查 collectionNo。

### 4.3 配队建议（L2 LLM + L0 规则混合）

- 规则底座：`main_carry×1-2 + np_support/card_support/burst_support×1-2`，匹配色卡属性（红拐配红宝具主C等），无匹配拐自动降级；
- LLM 增强：在规则过滤后的候选集里给策略性理由与非常规组合（如双核）；
- **验证**：所有建议跑 sim 定胜率，`胜率 < 基线(纯规则最佳)` → 弃用 LLM 建议。

---

## 5. 战术层 L1（已实现：np_cycle.py / timing.py / strategy.py）

### 5.0 实现状态

| 模块 | 状态 |
|---|---|
| `sim/quest_profile.py` | ✅ 关卡画像 + ST/AoE 权重 |
| `sim/roles.py` | ✅ 动态角色分类（12 从者真值回归通过） |
| `sim/np_cycle.py` | ✅ NP 回收预测（复用 calc_np_gain_hit） |
| `sim/timing.py` | ✅ 技能节奏规则（长buff提前/1T憋宝具/充能按缺口） |
| `sim/strategy.py` | ✅ RosterAwarePlanner 接入 engine（回退贪心） |
| 计划搜索（模拟器自搜） | ⏳ 待做（当前为规则节奏，非搜索） |

### 5.1 全局技能计划搜索

```
候选计划 = {slot: [(turn, skill_idx)] 组合}   （CD 可行、每从者每回合 ≤1 技能）
评分   = sim.run(计划) 的平均胜率 / 平均回合数 / 首面击杀回合
计划生成时机：战斗开始（模式A）、每波开始 / 状态偏差过大时（模式B 重规划）
```

### 5.2 确定性公式部分（不走搜索）

- **NP 循环**：`formulas.calc_np_gain_hit` + 真实 npGain/段数/Overkill 预测宝具回合序列，注入选卡（不足时 Arts 卡/暴击倾向主C）；
- **技能节奏规则（作为搜索的初始排序/剪枝）**：
  - T≥2 增伤提前开：最优回合 = 目标宝具回合 − T + 1；
  - T==1 增伤（奥伯龙宝威类）只在宝具回合开；
  - 充能按缺口先群后单，溢出扣分；
  - 生存技在敌方宝具回合前 1 回合（charge 预测：quest `chargeTurn` 已有）。
  - buff/CD tick 在回合末（party.py:484-504），第 N 回合开的 T 回合 buff 覆盖 N..N+T-1 —— 语义已正确，无需改。

### 5.3 每回合选卡

保留现有 P(5,3) 贪心（~60 组合 × 期望伤），注入：本回合是否目标宝具回合 / 是否需回收 NP。

### 5.4 与现有代码接合

- 施放点仍是 `engine.py:337-340`（plan_skills 替换为计划查表 + 偏差修正）；
- 无计划/计划失效 → 回退现有 `GreedyPlanner` 贪心（planner.py:67）；
- 偏差修正：目标阵亡 / NP 偏差>20 / 敌方破条 → 局部重规划。

---

## 6. 模式B：实机实时同步（sim + 现有设备层）

```
设备屏幕 ──► 现有 ADB/OpenCV 识别（LiveBattlePolicy/navigation）
   ──► 实机状态 → sim BattleState 适配器（新：NP条/卡片/血量/敌方波次）
   ──► L1 每回合重规划（毫秒级确定性搜索）
   ──► 指令回实机（现有 tap/技能执行链路，navigation.skill_mode）
```

- **共用同一 planner 核心**：唯一新增 = 实机状态→sim 状态适配器；
- **识别不完整时降级**：NP 条识别失败 → 用 sim 预测值填充 → 下回合识别校准；
- **回退**：视觉状态不可用 → 现有 `LiveBattlePolicy` 行为不变。

---

## 7. 敌方侧动态化（sim/enemy.py 增强）

- P0：按 `chargeTurn` 预测敌方宝具回合（供生存技节奏）；
- P1：`roleType=danger` 优先集火主C（替代"固定最低槽位"）；
- P2：敌方技能数值（现有仅名称）→ 扩展抓取，本期搁置。

---

## 8. 验证方案

1. **回归**：`test_simulator_smoke.py` / `test_deck_cycle.py` / `test_equipment_smoke.py` 全绿（含 units.py 辅助宝具修复后）；
2. **新用例（已实现）**：`test_strategy_planner.py` 13 项——
   - 关卡画像：多怪→aoe 权重、单怪→single 权重、职阶克制；
   - 角色分类：12 从者全库真值、关卡形态翻转主C分、全拐队无主C；
   - NP 循环：T1 三充能 100 连发断言、Arts 回收区间；
   - 技能节奏：奥伯龙 1T 宝威只在宝具回合、无主C空计划回退；
   - 策略规划器：计划执行/防溢出跳过/每波重规划/无 quest 回退；
3. **端到端**：355+284+316 三连发队 quest 1000501 20/20 胜（vs 贪心 20/20，回合数持平）；
4. **差异化**：同队伊吹 np_level 3→1 或删附加技能2 → 计划输出不同（证明动态性）；
5. **LLM 层**：12 从者人工真值对拍一致率 ≥95% 才启用。

---

## 9. 开放问题（一起讨论）

1. 队列识别（识别用户持有从者/等级/技能等级）用现有设备视觉能力还是先手填 roster？
2. 模式B 的实机状态识别粒度：NP条精确读数 vs 粗略档位，先做哪档？
3. 计划搜索（模拟器自搜）的候选上限（时间预算）：离线数秒 vs 实时每回合 ~200ms 的取舍；
4. **LLM 解析器（已定 API）**：失败率 >5% 时是否需要人工 review 流程？API key 配置方式？
5. 全库抓取的频率与缓存策略（每日增量 / 手动刷新）；
6. 多波次的 NP 目标：当前只规划首个宝具回合（wave 1），wave 2/3 的连发规划待做。
