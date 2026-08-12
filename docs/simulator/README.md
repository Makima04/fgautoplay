# 离线战斗模拟器

纯数值推演，不连设备。数据来自 `data/quests/` 与 `data/servants/`，伤害用 `core/battle/formulas.py`。

**完整引擎**在 `core/battle/sim/`；`core/battle/simulator.py` 为兼容门面。

## 快速开始

```bash
# 基础队 / 万花筒+制服队
.venv/bin/python scripts/simulate_battle.py --team config/teams/example_e5_ibuki.yaml
.venv/bin/python scripts/simulate_battle.py --team config/teams/example_e5_ibuki_ce.yaml

# CLI 直传
.venv/bin/python scripts/simulate_battle.py --quest 1000501 --phase 1 --servants 355 --seed 42
.venv/bin/python scripts/simulate_battle.py --quest 1000501 --phase 1 --servants 355 --runs 20

# 关闭敌伤（仅估输出）
.venv/bin/python scripts/simulate_battle.py --team ... --no-enemy-damage

# 回归
.venv/bin/python scripts/test_simulator_smoke.py
.venv/bin/python scripts/test_deck_cycle.py
.venv/bin/python scripts/test_equipment_smoke.py
```

## 模块

| 路径 | 说明 |
|------|------|
| `core/battle/sim/engine.py` | `BattleEngine` / `EngineConfig` / `BattleResult` |
| `core/battle/sim/combat.py` | 攻击链 + focus / 同从者锁 |
| `core/battle/sim/deck.py` | 15 卡、3 回合周期重洗、`command_shuffle` |
| `core/battle/sim/equipment.py` | 概念礼装 CE / 魔术礼装 MC |
| `core/battle/sim/atlas_funcs.py` | Atlas function → 技能效果 |
| `core/battle/sim/stars.py` | 星分配 → 暴击率 |
| `core/battle/sim/enemy.py` | 敌方阶段（`calc_damage`） |
| `core/battle/sim/planner.py` | 贪心技能 / MC / 选卡 |
| `core/battle/sim/quest_profile.py` | 关卡画像（波次形态 → ST/AoE 偏好） |
| `core/battle/sim/roles.py` | 动态角色分类（主C/拐，自动推导） |
| `core/battle/sim/np_cycle.py` | NP 回收预测 + 宝具回合序列 |
| `core/battle/sim/timing.py` | 技能节奏规划（长buff提前/1T憋宝具） |
| `core/battle/sim/strategy.py` | RosterAwarePlanner（角色+节奏策略，回退贪心） |
| `core/battle/sim/loader.py` | 关卡 / 队伍 YAML |
| `config/teams/*.yaml` | 队伍配置（可挂 `ce` / `mystic_code`） |
| `scripts/simulate_battle.py` | CLI |

规则细节：[`mechanics.md`](mechanics.md)。

## 默认值（full sim）

| 开关 | 默认 |
|------|------|
| `enable_enemy_damage` | **true**（敌方用 `calc_damage` 结算） |
| `ignore_enemy_damage` | **false**（与上互为反义，兼容旧字段） |
| `damage_random` | `1.0`（期望伤；`None` 则每 hit 0.9–1.1） |
| `use_expected_stars` | **true**（星→暴击用期望伤，不每卡掷骰） |
| `auto_skills` | **true** |

CLI：`--no-enemy-damage` / `--ignore-enemy-damage` 关闭敌伤；`--enemy-damage` 强制开启。

## 编队与卡组

- 真实 FGO 前排固定 3 槽；本实现允许 **1–3** 名从者。
- 若不足 3 人，**不**用空白卡填充：牌库大小为 **`5 × n`**。
- 每回合从抽牌堆发 **`min(5, remaining)`** 张；抽干或阵亡后 `command_shuffle` 按前线重建。
- **目标锁定**：链开始时 planner 选定 focus；击杀后剩余指令卡锁定到下一存活敌人。

## 队伍 YAML 示例

见 [`config/teams/example_e5_ibuki.yaml`](../../config/teams/example_e5_ibuki.yaml)。

```yaml
quest_id: 1000501
phase: 1
seed: 42
max_turns: 30
ignore_enemy_damage: false
enable_enemy_damage: true
runs: 1
servants:
  - collection: 355
    skill_levels: [10, 10, 10]
    np_level: 1
    use_max_stats: true
  # optional support / dummy:
  # - collection: 2
  #   skill_levels: [10, 10, 10]
```

## 数据依赖

```bash
python scripts/fetch_quest_enemies.py --quest 1000501 --phase 1
python scripts/fetch_servant_stats.py --collection 355
python scripts/fetch_combat_constants.py
```

公式说明：[`docs/formulas/combat.md`](../formulas/combat.md)。
