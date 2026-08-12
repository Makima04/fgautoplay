# 游戏数据目录

本目录内容均可由脚本从 [Atlas Academy API](https://api.atlasacademy.io) 重新生成。

| 路径 | 脚本 | 说明 |
|------|------|------|
| `constants/` | `scripts/fetch_combat_constants.py` | 伤害常量、职阶/属性相性 |
| `quests/` | `scripts/fetch_quest_enemies.py` | 关卡波次敌 HP/ATK/职阶/充能/特性 |
| `servants/` | `scripts/fetch_servant_stats.py` | 从者 ATK/HP/技能/宝具摘要（见下） |
| `skill_target_index.json` | `scripts/build_skill_target_index.py` | 技能是否需 UI 选人（ally/enemy/none） |
| `../assets/templates/skills/` | `scripts/fetch_servant_skill_icons.py` | 从者技能图标（Atlas SkillIcons，按从者分配 skill_1..3） |
| `ce/` | `scripts/fetch_craft_essence.py` | 概念礼装 ATK/HP/开场 NP/效果 |
| `mystic_codes/` | `scripts/fetch_mystic_code.py` | 魔术礼装技能 CD 与效果 |

公式说明见 `docs/formulas/combat.md`。

## 从者数据 `servants/`

```bash
# 按收藏编号拉取（推荐）
.venv/bin/python scripts/fetch_servant_stats.py --collection 355   # 伊吹（狂）
.venv/bin/python scripts/fetch_servant_stats.py --collection 215   # 斯卡蒂
.venv/bin/python scripts/fetch_servant_stats.py --collection 284   # Castoria
.venv/bin/python scripts/fetch_servant_stats.py --id 704300
.venv/bin/python scripts/fetch_servant_stats.py --all --rarity 5   # 全量 5★（较慢）
```

输出文件：`data/servants/{collectionNo}_{id}.json` + `index.json`。

摘要字段（供模拟器用）：

| 字段 | 说明 |
|------|------|
| `cardsNormalized` | `buster` / `arts` / `quick` / `extra` 卡组 |
| `traits` | Atlas trait 名称列表 |
| `skills[].coolDown` | 技能 1–10 级 CD |
| `skills[].functions` | 精简 functions：`funcType`、`funcTargetType`、`buffs[].type`、`sval_lv10`（Value/Turn/Count） |
| `noblePhantasms[].npGrowth` | NP1–5 伤害倍率（permille，如 4500=450%） |
| `noblePhantasms[].cardNormalized` | 宝具卡色 |
| `noblePhantasms[].attackType` / `effectFlags` | AoE/ST/support 等 |
| `classPassive[].functions` / `permanentEffects` | 职阶技能永久效果摘要 |

模拟器加载技能效果优先级：

1. 队伍 YAML `skill_effects`
2. 从者 JSON `skill_effects` / `skills[].effects`
3. `skills_data` 预设
4. `atlas_funcs.parse_skill_functions(skills[i].functions)`

Atlas Value 换算见 `core/battle/sim/atlas_funcs.py`（rate buff 多为 milli：1000=100%；NP 充能 3000→30%）。

## 技能图标 `assets/templates/skills/`

供后续战斗中「按技能图标动态定位点击」使用。

```bash
# data/servants 索引 + story_live 队伍
.venv/bin/python scripts/fetch_servant_skill_icons.py --from-data --from-team config/teams/story_live.yaml

# 指定图鉴号
.venv/bin/python scripts/fetch_servant_skill_icons.py --collection 355 418 284

# 全量（先缓存 nice_servant ~60MB）
.venv/bin/python scripts/fetch_servant_skill_icons.py --all
```

| 路径 | 说明 |
|------|------|
| `atlas/skill_XXXXX.png` | Atlas 全局去重图标 |
| `by_servant/{col}_{class}/skill_1.png` … `skill_3.png` | 该从者当前（强化后）三技能 |
| `by_servant/.../meta.json` | skillId / name / atlas 映射 |
| `index.json` | collectionNo → 目录索引 |

代码加载：`core.data.skill_icons.resolve_servant_skill_icons(collection_no)`。

## 离线战斗模拟

关卡 + 从者数据供 `core/battle/simulator` 使用，详见 [`docs/simulator/`](../docs/simulator/)。

```bash
.venv/bin/python scripts/simulate_battle.py --team config/teams/example_e5_ibuki.yaml
.venv/bin/python scripts/simulate_battle.py --team config/teams/example_e5_ibuki_ce.yaml
.venv/bin/python scripts/test_simulator_smoke.py
.venv/bin/python scripts/test_equipment_smoke.py
```

## 礼装 / 魔术礼装

```bash
.venv/bin/python scripts/fetch_craft_essence.py --id 9400340
.venv/bin/python scripts/fetch_craft_essence.py --search kaleidoscope
.venv/bin/python scripts/fetch_mystic_code.py --id 20
```
