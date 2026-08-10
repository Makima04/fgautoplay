# FGO Autoplay — 自动化核心框架

面向 **Fate/Grand Order** 的本地学习用自动化框架：ADB 控制、OpenCV 视觉、状态机流程、助战选择、指令卡决策，以及 **Atlas 游戏数据 / 战斗数值公式**。

**重要：** 自动化通常违反游戏 ToS，可能导致封号。仅供本地研究，后果自负。

---

## 能力一览

| 模块 | 路径 | 说明 |
|------|------|------|
| 设备控制 | `core/device` | ADB 截图归一化 + 设计坐标点击 |
| 视觉识别 | `core/vision` | 模板匹配、状态/卡牌/UI |
| 状态机 | `core/state_machine` | 主页 → 关卡 → 助战 → 战斗 → 结算 |
| 导航 | `core/navigation` | 主线进本等动作 |
| 助战 | `core/support` | 职阶筛选、头像识别、列表更新 |
| 战斗选卡 | `core/battle` | 启发式评分 + **伤害/NP/星公式** |
| 离线模拟 | `core/battle/simulator` | 队伍 YAML + 关卡数据推演通关（MVP） |
| 游戏数据 | `core/data` + `data/` | Atlas 常量、关卡敌人、从者面板 |

**多分辨率：** 模板 / 配置统一 **1920×1080**；模拟器 1280×720 / 1920×1080 / 2560×1440
等 16:9 横屏时，截图默认压到 design 再匹配，点击按比例映射到设备。

---

## 目录结构

详见 [`docs/architecture/overview.md`](docs/architecture/overview.md)。

```
config/          # YAML
core/            # 设备 / 视觉 / 状态机 / 助战 / 战斗 / 数据
data/            # Atlas 拉取的常量、关卡、从者（可重建）
assets/templates # UI / 状态 / 从者 Face
docs/formulas    # 伤害·暴击·NP·出星公式说明
docs/simulator   # 离线战斗模拟器用法
scripts/         # 工具与拉取脚本
```

---

## 安装

```bash
cd fgo_autoplay
python -m venv .venv
source .venv/bin/activate
pip install -r requirements.txt
python scripts/setup_adb.py
```

编辑 `config/settings.yaml`（BlueStacks 常见 `adb_port: 5555`）。

```bash
python main.py --dry-run
python main.py --max-ticks 50
```

---

## 游戏数据与战斗公式

### 刷新常量（职阶相性、ATTACK_RATE 等）

```bash
python scripts/fetch_combat_constants.py
python scripts/test_formulas.py
```

### 关卡怪物数值（HP / ATK / 职阶 / 充能 / 特性 / 技能）

```bash
# 单关
python scripts/fetch_quest_enemies.py --quest 94061601 --phase 1

# 搜索
python scripts/fetch_quest_enemies.py --search "種火" --limit 3
```

输出：`data/quests/{questId}_p{phase}.json`

### 从者面板与技能摘要

```bash
python scripts/fetch_servant_stats.py --collection 355
# 全 5★（体积较大）
python scripts/fetch_servant_stats.py --all --rarity 5
```

### 全从者 Face 图标

```bash
python scripts/fetch_all_servant_icons.py --workers 16 --costumes
```

### 公式文档

- **[`docs/formulas/combat.md`](docs/formulas/combat.md)** — 伤害总式、暴击、技能进公式字段、NP、出星、敌人字段说明  
- 代码：`core/battle/formulas.py`（`calc_damage` / `calc_np_gain_hit` / `calc_star_gen_hit`）

示例：

```python
from core.battle.formulas import CombatConstants, DamageInput, damage_range

const = CombatConstants.from_data()
lo, avg, hi = damage_range(DamageInput(
    servant_atk=12000,
    card="buster",
    first_card="buster",
    attacker_class="berserker",
    defender_class="saber",
    is_critical=True,
    atk_mod=0.3,
    card_mod=0.5,
), const)
```

选卡 `scorer` 仍是启发式权重；完整击杀判定需组合 **敌人 HP + 公式估伤**（数据与公式已就绪）。

### 离线战斗模拟器

用本地 `data/quests` + `data/servants` 推演通关（默认忽略敌方伤害）。详见 **[`docs/simulator/`](docs/simulator/)**。

```bash
python scripts/simulate_battle.py --team config/teams/example_e5_ibuki.yaml
python scripts/simulate_battle.py --quest 1000501 --phase 1 --servants 355 --seed 42
python scripts/simulate_battle.py --quest 1000501 --phase 1 --servants 355 --runs 20
python scripts/test_simulator_smoke.py
```

队伍配置示例：`config/teams/example_e5_ibuki.yaml`。  
MVP 编队 1–3 人；不足 3 人时牌库为 `5×n` 张（不填充空槽），见模拟器文档。

---

## 助战与主线脚本

```bash
python scripts/select_support_once.py
python scripts/run_story.py
python scripts/screenshot_once.py --logic
python scripts/test_card_scoring.py
```

助战配置：`config/support.yaml`（默认狂战 伊吹童子 No.355）。

---

## 配置要点

| 文件 | 用途 |
|------|------|
| `config/settings.yaml` | 设备、分辨率、ROI、循环 |
| `config/support.yaml` | 助战职阶/从者/阈值/滚动 |
| `config/card_priority.yaml` | 选卡色权重与链加成 |
| `config/thresholds.yaml` | 模板匹配阈值 |

---

## 边界

不含：协议破解、内存修改、商业代肝、绕过安全检测。

学习研究用途；账号与合规风险由使用者自行承担。
