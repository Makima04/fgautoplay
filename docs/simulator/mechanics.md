# 完整战斗引擎：规则清单与实现状态

本文是 **完整离线战斗引擎** 的规则 checklist，不是「MVP 估伤 demo」说明。  
每条规则标注：

| 状态 | 含义 |
|------|------|
| **Implemented** | 引擎路径已按该口径落地，可用测试/CLI 验证主路径 |
| **Partial** | 主路径可用，但细节与客户端/Atlas 仍有已知简化 |
| **Planned** | 目标规则已定，代码尚未对齐或仅占位 |

数值总式仍以 [`docs/formulas/combat.md`](../formulas/combat.md) 与 `core/battle/formulas.py` 为准。  
模块归属见 [`architecture.md`](architecture.md)。

> **说明**：仓库由早期扁平 MVP（`simulator.py` 等）向 `core/battle/sim/` 完整引擎演进。下表描述 **完整引擎目标口径**；状态反映当前代码与目标的差距，会随实现更新。

---

## 1. 指令卡组（Deck）

| 规则 | 状态 | 说明 |
|------|------|------|
| 前排 3 人 × 5 卡 = **15** 张牌库 | **Implemented** | 按存活前线 `cards` 构建；不足 3 人时为 `5×alive`（不补空白卡，对齐客户端） |
| 宝具卡 **不进** 15 库 | **Implemented** | NP≥100% 时作为当回合可选行动 |
| 每回合从抽牌堆发 **5** 张 | **Implemented** | `deal_hand(5)`；用/未用整手进 discard；`deals_since_shuffle` 计数 |
| 从 5 张 **有序选 3** | **Implemented** | 顺序影响位置倍率、首卡色、链 |
| 满 **3** 个指令回合后重洗 | **Implemented** | `deals_since_shuffle >= 3` 或 remaining 不足时重建+洗牌；引擎记 `deck reshuffle (3-turn cycle)` |
| 前排 **阵亡 / 替补** 后重建并重洗 | **Implemented** | `on_servant_death` / frontline 回调立即 `command_shuffle` 并重置周期 |
| **指令卡重排**（技能/礼装类）触发重洗 | **Partial** | `command_shuffle()` API 已就绪；技能/礼装 effect 接线仍待补全 |
| 洗牌 RNG 可注入 seed | **Implemented** | 主 seed / 注入 `rng` 控制；同 seed 同首手 |

---

## 2. 目标锁定（Targeting）

| 规则 | 状态 | 说明 |
|------|------|------|
| 每个攻击阶段 **一个焦点敌人** | **Implemented** | `FocusTarget`；planner 指定 / 默认存活优先 |
| 焦点存活时 ST 优先打焦点 | **Implemented** | 换从者仍优先焦点；焦点死了才换下一只存活 |
| **同从者连续卡** 共享目标锁 | **Implemented** | `TargetLock`：222 共锁一只；斩杀后 **不换目标**（后序 overkill） |
| 换从者后可重锁存活敌人 | **Implemented** | 202/212 等可清多只低血杂兵；测例见 strategy_planner |
| AoE 宝具 / 全体效果无视焦点锁 | **Implemented** | `np_is_aoe` / `resolve_aoe_targets` 对存活列表逐个结算 |

---

## 3. 卡链、Brave、Extra、首卡

| 规则 | 状态 | 说明 |
|------|------|------|
| 三卡同色 → **Color Chain** | **Partial** | Buster Chain 额外伤害在公式侧有项；Arts/Quick 链的 NP/星队加成为 Partial |
| 三卡同一从者 → **Brave** → 追加 **Extra** | **Implemented** | Extra 倍率 Brave 3.5 / 非 Brave 2.0（formulas） |
| 首卡 **Buster** → 伤害侧 firstCardBonus | **Implemented** | 见 formulas |
| 首卡 **Arts** → NP 侧 first card bonus | **Implemented** | |
| 首卡 **Quick** → 出星侧 first card bonus | **Implemented** | |
| 卡序位置倍率 1/2/3 | **Implemented** | 伤害 / NP / 星各自位置表 |

---

## 4. 宝具：单体 vs 全体

| 规则 | 状态 | 说明 |
|------|------|------|
| 从 NP 数据读 `attackType`（`one` / `enemyAll` 等） | **Partial** | 已读常用字段；稀有类型待补 |
| **ST 宝具** 打焦点（或指定单体） | **Partial** | |
| **AoE 宝具** 对当前波次全部存活敌人各结算一遍 | **Partial** | 伤害与 NP/星按敌人分别算 |
| 宝具 **不暴击** | **Implemented** | `is_np` 时 crit 强制 1 |
| 宝具倍率 / OC / 等级 | **Partial** | 等级倍率有；完整 OC 条件 Planned |

---

## 5. Hits 分布与 Overkill

| 规则 | 状态 | 说明 |
|------|------|------|
| 指令卡 / 宝具按 **hits 分布** 切段 | **Partial** | 可用从者 hits 数据；均分或权重分布简化 |
| **逐 hit** 调用伤害（或总伤再按 hit 比例拆） | **Partial** | |
| 每 hit 判定 **overkill**（累计伤已超剩余 HP） | **Partial** | NP/星 overkill 倍率走 formulas 常量 |
| Overkill 影响 NP（×1.5）与出星加成 | **Implemented** | 公式层；引擎侧标记准确性 Partial |
| 击杀瞬间后续 hit 仍按 OK 规则 | **Partial** | 需与客户端 hit 时序对齐测试 |

---

## 6. Buff 类别 ↔ 公式字段

技能 / 宝具 / 被动力 **不另写总式**，只改输入字段。

| 游戏概念 | 公式字段 | 状态 |
|----------|----------|------|
| 攻击力提升 / 下降 | `atk_mod` | **Partial** |
| 防御力提升 / 下降 | `def_mod` | **Partial** |
| B/A/Q 色卡性能 | `card_mod`（分色） | **Partial** |
| 宝具威力 | `np_damage_mod` | **Partial** |
| 暴击威力 | `crit_damage_mod` | **Partial** |
| NP 获得量 | `np_gain_mod` | **Partial** |
| 出星率 | `star_gen_mod` | **Partial** |
| 集星 | `star_absorb` / `star_absorb_mod` | **Partial** |
| 特防 / 无视防御相关 | `special_def_mod` | **Partial** |
| 特攻 / 特性 SE | `power_mod` / `super_effective` | **Partial** | buff `power` + NP `np_trait_special` / `np_se_modifier` → `DamageInput.is_super_effective` |
| 固定伤害 | `dmg_plus_add` 等 | **Partial** |
| 叠层、回合、次数、不可解除 | buff 实例生命周期 | **Partial** |
| 强化解除 / 弱体解除 / 净化 | purge API | **Planned** |

职阶技能（class passive）：进场并入面板或常驻 mod — **Partial**。

---

## 7. 特殊状态（命中层与复活）

| 规则 | 状态 | 说明 |
|------|------|------|
| **无敌** Invincible | **Partial** | `buffs` 次数型；主路径可挡伤 |
| **闪避** Evade | **Partial** | 次数型；与必中交互已接 |
| **必中** Sure Hit | **Partial** | 穿透闪避 |
| **无视无敌** Ignore Invuln | **Partial** | 穿透无敌 |
| **毅力** Guts | **Partial** | 致死残血钩子有；全规则未齐 |
| **即死** Instant death（基础） | **Planned** | 基础成功率与耐性；完整即死体系后续 |

完整引擎在 `combat` / `enemy` 结算伤害前插入 **命中层**，再进入 formulas 数值。

---

## 8. 敌方伤害与行动

| 规则 | 状态 | 说明 |
|------|------|------|
| 敌方伤害用 **同一 `calc_damage`**，攻防角色对调 | **Implemented** | `enemy.py`：`DamageInput` + 职阶/属性/色卡；敌技能树仍 Partial |
| 敌 ATK / 职阶 / 属性来自关卡数据 | **Partial** | |
| 敌指令色默认 **Buster**（或数据指定） | **Partial** | |
| `chargeTurn` 充能，满条敌宝具 | **Partial** | 简化 AI |
| 敌技能（粗）：加攻、减防、充能等 | **Partial** | 非完整 AI 树 |
| **默认开启敌伤**（`ignore_enemy_damage=false`） | **Implemented** | `enable_enemy_damage=True` 默认；`--no-enemy-damage` 可关 |
| 敌方目标选择（集火 / 随机 / 嘲讽） | **Planned** | |

---

## 9. 多血条（Break）

| 规则 | 状态 | 说明 |
|------|------|------|
| 敌人数据含多个 `hp` 值 → 多 bar | **Implemented** | `hp_bars` / `hps` / `hpBars` / list `hp`；否则单 bar |
| 当前 bar 清空 → break：切下一血条 | **Implemented** | 击破当 hit 不溢出到下一 bar；后续 hit 可打新 bar |
| break 时 NP 条 / 部分 buff 重置规则 | **Partial** | 默认可解除 buff purge；敌 NP 条重置未做 |
| 通关判定：全部 bar + 全部波次 | **Implemented** | 末 bar 清空 → `is_alive=False`；与单 HP 共存 |

---

## 10. 礼装 CE / 御主礼装 MC

| 规则 | 状态 | 说明 |
|------|------|------|
| CE 结构（槽位、LB、效果列表） | **Implemented** | `equipment.py` + `data/ce/` + `fetch_craft_essence.py` |
| 进场 ATK/HP、开战 NP、被动 buff | **Implemented** | `apply_ce_on_enter`；不可解除被动 |
| MC 技能 3 槽 + CD + 释放 | **Implemented** | `SkillAction(kind="mc")`；planner 可选用 |
| 换人礼装（Order Change） | **Partial** | 技能可解析；换人位逻辑仍简化/noop |
| 每回合 NP/星类 CE、复杂条件 CE | **Partial** | 常见 effect 可走 atlas_funcs |

---

## 11. Atlas function 解析

| 规则 | 状态 | 说明 |
|------|------|------|
| 解析技能/宝具 `functions[]` 常用类型 | **Partial** | `sim/atlas_funcs.py`：addState upAtk/upDefence/upCommand*/upNpdamage/upCriticaldamage、gainNp/chargeNp、gainStar 等；preset 缺失时 loader 接入 |
| 条件（HP、职阶、特性、字段） | **Planned** | |
| 概率成功 / 短命中 | **Partial** | sval `Rate` → chance；完整概率层 Planned |
| 目标类型（self / ptOne / enemyAll …） | **Partial** | 枚举子集（self/ptOne/ptAll/enemy/enemyAll…） |
| 与 Chaldea Effect/Buff 概念对齐但 **自研** | — | 见 opensource；**不**拷贝 AGPL |

---

## 12. 暴击星与暴击率

| 规则 | 状态 | 说明 |
|------|------|------|
| `calc_star_gen_hit` 累加出星 | **Implemented** | 公式层 |
| 全局星池 | **Partial** | |
| 按 `starAbsorb` **权重分配** 到从者/卡 | **Partial** | 简化权重有；完整敌补正 Planned |
| 暴击率 ≈ 星相关 × `CRITICAL_RATE_PER_STAR` 风格 | **Partial** | 常量来自 NiceConstant / combat_summary |
| **在卡牌结算前** 完成分配与掷骰 | **Partial** | 时序见 architecture §4 |
| 分配后星池清零（客户端对齐） | **Partial** | |
| 敌方 `starRate` 等对出星/吸星补正 | **Planned** | |

---

## 13. RNG 与可复现

| 规则 | 状态 | 说明 |
|------|------|------|
| 主 `seed` 注入 | **Implemented** | |
| **牌组洗牌** 子流 | **Partial** | 与主 RNG 分离更利于回归 |
| **伤害 random ∈ [0.9, 1.1)** | **Partial** | 可固定为期望 `1.0` |
| **暴击骰** 子流 | **Partial** | |
| 多 run 扫 seed 统计通关率 | **Partial** | CLI `--runs` |

---

## 14. 波次、编队与胜负

| 规则 | 状态 | 说明 |
|------|------|------|
| 多 wave：一波全灭进下一波 | **Implemented** | |
| 全部 wave 清空 → 胜利 | **Implemented** | |
| 6 槽：3 前排 + 3 替补 | **Partial** | 数据结构可扩展；死替流程 Partial |
| 前排全灭且无替补 → 败北 | **Partial** | |
| `max_turns` 超时 | **Implemented** | |

---

## 15. 与公式层衔接（硬约束）

结算一击时组装 `DamageInput` / `NpGainInput` / `StarGenInput`，**只**调用：

- `calc_damage` / `damage_range`
- `calc_np_gain_hit`
- `calc_star_gen_hit`

常量：`CombatConstants.from_data()` ← `data/constants/`。

| 约束 | 状态 |
|------|------|
| 模拟器内不重写伤害总式 | **Implemented**（架构约定） |
| Buff 只改输入字段 | **Partial**（字段覆盖仍在扩展） |

---

## 16. 总览：按优先级的 Planned 队列

| 优先级 | 主题 |
|--------|------|
| P0 | 敌伤默认开 + 公式反演对齐；焦点/连击锁；3 回合重洗 |
| P0 | 星分配 → 暴击率 → 卡前掷骰时序固定 |
| P1 | 命中层（无敌/闪避/必中/无视无敌）；Guts；基础即死 |
| P1 | ~~多血条 break~~（主路径已落地）；hits/OK 精细测试 |
| P2 | Atlas function 条件与概率；净化 |
| P2 | ~~CE / MC 主路径~~（已落地）；换人礼装 / 条件 CE |
| P3 | 完整敌 AI；活动加成；与 autoplay scorer 共用估伤 |

**本文不编造通关率或测试覆盖数字。** 以实现与 CI 为准。

---

## 17. 相关路径

| 路径 | 用途 |
|------|------|
| [`architecture.md`](architecture.md) | `sim/` 包布局与回合时序 |
| [`README.md`](README.md) | CLI、默认敌伤、数据依赖 |
| [`opensource.md`](opensource.md) | 借鉴边界 |
| [`docs/formulas/combat.md`](../formulas/combat.md) | 公式权威中文说明 |
| `core/battle/formulas.py` | 公式实现 |
| `core/battle/sim/`（目标） / 现有扁平 `core/battle/*` | 引擎实现 |
| `data/quests/`、`data/servants/`、`data/constants/` | 数据 |
| `scripts/simulate_battle.py` | 模拟入口 |
