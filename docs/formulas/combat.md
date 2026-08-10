# FGO 战斗数值公式（伤害 / 暴击 / NP / 出星）

数据源：

- [Atlas Academy NiceConstant](https://api.atlasacademy.io/export/JP/NiceConstant.json)
- [NiceClassRelation](https://api.atlasacademy.io/export/JP/NiceClassRelation.json) / NiceAttributeRelation
- 社区口径：KyteM 伤害/NP/星公式、Atlas fgo-docs、GamePress calculator

代码实现：`core/battle/formulas.py`  
本地常量：`data/constants/`（`python scripts/fetch_combat_constants.py` 刷新）  
离线战斗模拟（卡组/通关规划）：[`docs/simulator/`](../simulator/)

---

## 1. 伤害

### 1.1 总式

```
Damage =
  ATK
  × NPMultiplier          # 普攻 = 1；宝具 = 宝具倍率（如 600%→6.0）
  × (firstCardBonus + cardDamageValue × (1 + cardMod))
  × classAtkRate          # 职阶固有 AT 攻击（剑 1.0 / 弓 0.95 / 枪 1.05 / 骑 1.0 / 术杀 0.9 / 狂 1.1 / 裁仇 1.1 …）
  × classAdvantage        # 职阶克制（Atlas 千分比 /1000）
  × attributeAdvantage    # 天地人星兽
  × random                # 0.9 ~ 1.1
  × 0.23                  # ATTACK_RATE = 230 → 0.23
  × (1 + atkMod − defMod)
  × criticalMultiplier    # 暴击 ×2.0（CRITICAL_ATTACK_RATE=2000）；宝具通常不暴击
  × extraModifier         # Extra：Brave 3.5 / 非 Brave 2.0
  × (1 − specialDefMod)
  × {1 + powerMod + selfDamageMod + critDamageMod×isCrit + npDamageMod×isNP}
  × superEffective        # 特攻倍率（如对人 1.5）
  + dmgPlusAdd + selfDmgCutAdd
  + (ATK × 0.2 if BusterChain 且本卡 Buster 普攻)
```

### 1.2 指令卡伤害基数与位置

| 卡色 | 基数 cardDamageValue | 第1 / 第2 / 第3 位置乘数 |
|------|----------------------|---------------------------|
| Buster | 1.5 | 1.0 / 1.2 / 1.4 |
| Arts   | 1.0 | 1.0 / 1.2 / 1.4 |
| Quick  | 0.8 | 1.0 / 1.2 / 1.4 |
| Extra  | 2.0 或 3.5 | （Brave Extra = 3.5） |

### 1.3 首卡加成 firstCardBonus（伤害侧）

| 首卡 | firstCardBonus |
|------|----------------|
| Buster | **+0.5**（后续卡与首卡括号内均加） |
| Arts / Quick | 0 |

### 1.4 暴击

- 普攻暴击：`criticalMultiplier = 2.0`
- 另可叠 **暴击威力** buff：进入 `critDamageMod`（在 power 大括号内）
- **宝具不能暴击**（实现中 `is_np` 时强制 crit=1）
- 暴击星 → 暴击率：与星数、从者星权重、敌方补正有关；常量 `CRITICAL_RATE_PER_STAR` 等见 `combat_summary.json`

### 1.5 技能如何进公式

技能不单独乘一层，而是改 **Buff 字段**：

| 技能描述（常见） | 公式字段 |
|------------------|----------|
| 攻击力提升 | `atk_mod` |
| 防御力下降（对敌） | `def_mod` 减少（敌方 def 变负更易被打） |
| B/A/Q 性能提升 | `card_mod` |
| 宝具威力提升 | `np_damage_mod` |
| 暴击威力提升 | `crit_damage_mod` |
| 特攻（对特性） | `power_mod` 或 `super_effective` |
| 无视防御 / 特防 | `special_def_mod` |
| 固定伤害 | `dmg_plus_add` |

职阶技能（如狂化 ATK up）已体现在面板 ATK 或 classPassive 的 atk buff 中，计算时并入 `atk_mod` 或面板。

---

## 2. NP 获得（单 hit，再对 hits 求和）

```
NP% ≈ npGainRate
  × (firstCardNpBonus + cardNpValue × positionMul × (1 + cardMod))
  × enemyServerMod
  × (1 + npGainMod)
  × (2.0 if critical else 1.0)     # CRITICAL_TD_POINT_RATE
  × (1.5 if overkill else 1.0)     # OVER_KILL_NP_RATE
  × enemyCardMod
```

| 卡色 | cardNpValue（相对） | 位置乘数 1/2/3 |
|------|---------------------|----------------|
| Arts | 3 | 1.0 / 1.5 / 2.0 |
| Quick | 1 | 1.0 / 1.5 / 2.0 |
| Buster | 0 | — |
| Extra | 1（有 NP） | — |

首卡 Arts：`firstCardNpBonus = 1`（显著提高后续 NP）。

Overkill：该 hit 在敌方 HP 已归零后仍结算 → NP ×1.5。

---

## 3. 暴击星（单 hit 期望）

```
Stars ≈ starGenRate
  × (firstCardStarBonus + cardStarValue × positionMul × (1 + cardMod))
  × (1 + starGenMod + enemyStarMod)
  × overkillStarRate
  + overkillStarAdd          # OVER_KILL_STAR_ADD ≈ 0.3
  + criticalBonus
```

| 卡色 | 出星倾向 |
|------|----------|
| Quick | 高（基数 ~0.8） |
| Buster | 低（~0.1） |
| Arts | 通常 0 基数 |
| 首 Quick | firstCardStarBonus ≈ 0.2 |

---

## 4. Atlas 关键常量（千分比）

| 常量 | 值 | 含义 |
|------|-----|------|
| ATTACK_RATE | 230 | 伤害 ×0.23 |
| ATTACK_RATE_RANDOM_MIN/MAX | 900/1100 | 随机 0.9~1.1 |
| CRITICAL_ATTACK_RATE | 2000 | 暴击 ×2 |
| CRITICAL_TD_POINT_RATE | 2000 | 暴击 NP ×2 |
| OVER_KILL_NP_RATE | 1500 | OK NP ×1.5 |
| OVER_KILL_STAR_ADD | 300 | OK 星 +0.3 |
| EXTRA_ATTACK_RATE_SINGLE | 2000 | Extra ×2 |
| EXTRA_ATTACK_RATE_GRAND | 3500 | Brave Extra ×3.5 |

刷新：

```bash
python scripts/fetch_combat_constants.py
```

---

## 5. 关卡怪物数值

Atlas `nice/{region}/quest/{id}/{phase}` 的 `stages[].enemies[]` 含：

| 字段 | 含义 |
|------|------|
| `lv` / `hp` / `atk` | 等级与面板 |
| `svt.className` | 职阶 |
| `deathRate` | 即死率（千分比） |
| `criticalRate` | 敌方暴击率相关 |
| `chargeTurn` | 充能条格数（满则放宝具） |
| `traits` | 特性（人/神性/魔性…）→ 特攻判定 |
| `skills` / `noblePhantasm` | 敌方技能与宝具 |
| `serverMod` | 敌方 NP/星等补正 |

```bash
python scripts/fetch_quest_enemies.py --quest 94061601 --phase 1
python scripts/fetch_quest_enemies.py --search "種火" --limit 3
```

输出：`data/quests/{id}_p{phase}.json`

---

## 6. 与本项目选卡的关系

`core/battle/scorer.py` 当前是 **启发式权重**（色卡优先级、链加成），**不是**完整伤害模拟。  
若要做「打该怪是否能击杀 / 是否该暴击」：

1. 用 `fetch_quest_enemies` 取敌方 HP/职阶/特性  
2. 用 `fetch_servant_stats` 取 ATK、hits、NP 倍率、技能 buff  
3. 用 `calc_damage` / `damage_range` 估伤  

```python
from core.battle.formulas import CombatConstants, DamageInput, calc_damage, damage_range

const = CombatConstants.from_data()
lo, avg, hi = damage_range(DamageInput(
    servant_atk=12000,
    np_multiplier=1.0,
    card="buster",
    card_position=1,
    first_card="buster",
    attacker_class="berserker",
    defender_class="saber",
    is_critical=True,
    atk_mod=0.3,
    card_mod=0.5,
), const)
```
