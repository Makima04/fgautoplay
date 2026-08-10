"""FGO 战斗数值公式：伤害 / NP / 暴击星。

公式与常量对齐社区共识与 Atlas ``NiceConstant`` / ``NiceClassRelation``：
- 伤害：KyteM / Atlas 文档口径（见 ``docs/formulas/combat.md``）
- 常量优先从 ``data/constants/`` 加载，缺省用内置默认值

所有 rate 类配置若来自 Atlas，通常为 **千分比**（1000 = 1.0）。
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal

from core.utils.config import get_project_root

CardColor = Literal["buster", "arts", "quick", "extra", "unknown"]

# ---------------------------------------------------------------------------
# 默认常量（与 JP NiceConstant 一致；加载失败时使用）
# ---------------------------------------------------------------------------

DEFAULT_ATTACK_RATE = 0.23  # ATTACK_RATE=230
DEFAULT_RANDOM_MIN = 0.9  # 900/1000
DEFAULT_RANDOM_MAX = 1.1  # 1100/1000
DEFAULT_CRITICAL_MULTIPLIER = 2.0  # CRITICAL_ATTACK_RATE=2000
DEFAULT_OVERKILL_NP = 1.5  # OVER_KILL_NP_RATE=1500
DEFAULT_OVERKILL_STAR_RATE = 1.0  # OVER_KILL_STAR_RATE=1000
DEFAULT_OVERKILL_STAR_ADD = 0.3  # OVER_KILL_STAR_ADD=300
DEFAULT_CRITICAL_STAR_RATE = 0.2  # CRITICAL_STAR_RATE=200 (base?)
DEFAULT_CRITICAL_RATE_PER_STAR = 0.1  # CRITICAL_RATE_PER_STAR=100 → 10%/星？实际 0.1% 需见文档

# 指令卡伤害倍率（非首卡位置修正前的基础值；位置修正另计）
CARD_DAMAGE_VALUE: dict[str, float] = {
    "buster": 1.5,
    "arts": 1.0,
    "quick": 0.8,
    "extra": 1.0,
    "unknown": 1.0,
}

# 位置修正（第 1/2/3 张指令卡对 cardDamageValue 的乘数）
CARD_POSITION_DAMAGE: dict[str, tuple[float, float, float]] = {
    "buster": (1.0, 1.2, 1.4),
    "arts": (1.0, 1.2, 1.4),
    "quick": (1.0, 1.2, 1.4),
    "extra": (1.0, 1.0, 1.0),
    "unknown": (1.0, 1.0, 1.0),
}

# 首卡加成（第一张为 B/A/Q 时，后续卡伤害侧 firstCardBonus）
FIRST_CARD_DAMAGE_BONUS: dict[str, float] = {
    "buster": 0.5,  # 首 B → 全体伤害 +50% card 侧
    "arts": 0.0,
    "quick": 0.0,
    "extra": 0.0,
    "unknown": 0.0,
}

# 职阶固有 AT ATK（攻击方）
CLASS_ATTACK_RATE: dict[str, float] = {
    "saber": 1.00,
    "archer": 0.95,
    "lancer": 1.05,
    "rider": 1.00,
    "caster": 0.90,
    "assassin": 0.90,
    "berserker": 1.10,
    "shielder": 1.00,
    "ruler": 1.10,
    "alterego": 1.00,
    "alterEgo": 1.00,
    "avenger": 1.10,
    "mooncancer": 1.00,
    "moonCancer": 1.00,
    "foreigner": 1.00,
    "pretender": 1.00,
    "beast": 1.00,
    "unknown": 1.00,
}

# Extra 攻击倍率：Brave（同从者三卡）用 GRAND=3.5，否则 SINGLE=2.0
EXTRA_RATE_BRAVE = 3.5  # EXTRA_ATTACK_RATE_GRAND=3500
EXTRA_RATE_SINGLE = 2.0  # EXTRA_ATTACK_RATE_SINGLE=2000

# NP 卡基础（相对）与位置修正见 NP 公式
CARD_NP_VALUE: dict[str, float] = {
    "buster": 0.0,
    "arts": 3.0,
    "quick": 1.0,
    "extra": 1.0,  # Extra 有 NP，系数另表
    "unknown": 0.0,
}
CARD_POSITION_NP: dict[str, tuple[float, float, float]] = {
    "buster": (0.0, 0.0, 0.0),
    "arts": (1.0, 1.5, 2.0),
    "quick": (1.0, 1.5, 2.0),
    "extra": (1.0, 1.0, 1.0),
    "unknown": (0.0, 0.0, 0.0),
}
FIRST_CARD_NP_BONUS: dict[str, float] = {
    "buster": 0.0,
    "arts": 1.0,  # 首 A → NP 侧加成
    "quick": 0.0,
    "extra": 0.0,
    "unknown": 0.0,
}
CRITICAL_NP_RATE = 2.0  # CRITICAL_TD_POINT_RATE=2000

# 暴击星生成（卡基础）
CARD_STAR_VALUE: dict[str, float] = {
    "buster": 0.1,
    "arts": 0.0,
    "quick": 0.8,
    "extra": 1.0,
    "unknown": 0.0,
}
CARD_POSITION_STAR: dict[str, tuple[float, float, float]] = {
    "buster": (1.0, 1.5, 2.0),
    "arts": (1.0, 1.5, 2.0),
    "quick": (1.0, 1.5, 2.0),
    "extra": (1.0, 1.0, 1.0),
    "unknown": (1.0, 1.0, 1.0),
}
FIRST_CARD_STAR_BONUS: dict[str, float] = {
    "buster": 0.0,
    "arts": 0.0,
    "quick": 0.2,  # 首 Q
    "extra": 0.0,
    "unknown": 0.0,
}


def _milli(v: int | float, default: float) -> float:
    """Atlas 千分比 → 浮点倍率。"""
    try:
        return float(v) / 1000.0
    except (TypeError, ValueError):
        return default


def load_constants(data_root: Path | None = None) -> dict[str, Any]:
    """从 ``data/constants/NiceConstant.json`` 读取关键战斗常量。"""
    root = data_root or (get_project_root() / "data" / "constants")
    path = root / "NiceConstant.json"
    if not path.is_file():
        return {}
    import json

    return json.loads(path.read_text(encoding="utf-8"))


def load_class_relation(data_root: Path | None = None) -> dict[str, dict[str, float]]:
    """职阶相性表 attacker -> defender -> rate(1.0=等倍)。"""
    root = data_root or (get_project_root() / "data" / "constants")
    path = root / "NiceClassRelation.json"
    if not path.is_file():
        return {}
    import json

    raw = json.loads(path.read_text(encoding="utf-8"))
    out: dict[str, dict[str, float]] = {}
    for atk, row in raw.items():
        out[str(atk)] = {str(df): _milli(v, 1.0) for df, v in row.items()}
    return out


def load_attribute_relation(data_root: Path | None = None) -> dict[str, dict[str, float]]:
    root = data_root or (get_project_root() / "data" / "constants")
    path = root / "NiceAttributeRelation.json"
    if not path.is_file():
        return {}
    import json

    raw = json.loads(path.read_text(encoding="utf-8"))
    out: dict[str, dict[str, float]] = {}
    for atk, row in raw.items():
        out[str(atk)] = {str(df): _milli(v, 1.0) for df, v in row.items()}
    return out


@dataclass
class CombatConstants:
    """运行时战斗常量包。"""

    attack_rate: float = DEFAULT_ATTACK_RATE
    random_min: float = DEFAULT_RANDOM_MIN
    random_max: float = DEFAULT_RANDOM_MAX
    critical_multiplier: float = DEFAULT_CRITICAL_MULTIPLIER
    overkill_np: float = DEFAULT_OVERKILL_NP
    overkill_star_rate: float = DEFAULT_OVERKILL_STAR_RATE
    overkill_star_add: float = DEFAULT_OVERKILL_STAR_ADD
    class_relation: dict[str, dict[str, float]] = field(default_factory=dict)
    attribute_relation: dict[str, dict[str, float]] = field(default_factory=dict)
    class_attack_rate: dict[str, float] = field(default_factory=lambda: dict(CLASS_ATTACK_RATE))

    @classmethod
    def from_data(cls, data_root: Path | None = None) -> CombatConstants:
        c = load_constants(data_root)
        return cls(
            attack_rate=_milli(c.get("ATTACK_RATE", 230), DEFAULT_ATTACK_RATE),
            random_min=_milli(c.get("ATTACK_RATE_RANDOM_MIN", 900), DEFAULT_RANDOM_MIN),
            random_max=_milli(c.get("ATTACK_RATE_RANDOM_MAX", 1100), DEFAULT_RANDOM_MAX),
            critical_multiplier=_milli(
                c.get("CRITICAL_ATTACK_RATE", 2000), DEFAULT_CRITICAL_MULTIPLIER
            ),
            overkill_np=_milli(c.get("OVER_KILL_NP_RATE", 1500), DEFAULT_OVERKILL_NP),
            overkill_star_rate=_milli(
                c.get("OVER_KILL_STAR_RATE", 1000), DEFAULT_OVERKILL_STAR_RATE
            ),
            overkill_star_add=_milli(
                c.get("OVER_KILL_STAR_ADD", 300), DEFAULT_OVERKILL_STAR_ADD
            ),
            class_relation=load_class_relation(data_root),
            attribute_relation=load_attribute_relation(data_root),
        )


@dataclass
class DamageInput:
    """单次攻击伤害输入（一击 / 一张指令卡总伤估算用）。"""

    servant_atk: float
    # 指令卡：np 伤害倍率对宝具用；普攻用 1.0
    np_multiplier: float = 1.0
    card: CardColor = "buster"
    # 卡序 1/2/3（Extra 用 4 或忽略位置表）
    card_position: int = 1
    first_card: CardColor = "buster"
    attacker_class: str = "saber"
    defender_class: str = "saber"
    attacker_attribute: str = "man"
    defender_attribute: str = "man"
    # 是否暴击 / 宝具
    is_critical: bool = False
    is_np: bool = False
    is_super_effective: bool = False
    super_effective_modifier: float = 1.0  # 特攻倍率，如 1.5 / 2.0
    # Extra：是否 Brave Chain
    is_brave_extra: bool = False
    # Buff（小数，如 0.3 = +30%）
    card_mod: float = 0.0  # 色卡性能
    atk_mod: float = 0.0  # 攻击力
    def_mod: float = 0.0  # 敌方防御（正=敌方加防）
    power_mod: float = 0.0  # 威力/特攻类 powerMod
    self_damage_mod: float = 0.0
    crit_damage_mod: float = 0.0  # 暴击威力（在 2.0 之外再乘的加值侧）
    np_damage_mod: float = 0.0  # 宝具威力
    special_def_mod: float = 0.0  # 特防
    dmg_plus_add: float = 0.0  # 固定伤害加值
    self_dmg_cut_add: float = 0.0
    # Buster chain 额外：每张 B 额外 atk*0.2（仅色链全 B）
    buster_chain: bool = False
    # 随机倍率；None 表示用平均值 1.0
    random_mod: float | None = 1.0


@dataclass
class DamageResult:
    damage: float
    breakdown: dict[str, float] = field(default_factory=dict)


def class_advantage(
    attacker: str,
    defender: str,
    table: dict[str, dict[str, float]] | None = None,
) -> float:
    """职阶克制倍率。"""
    table = table if table is not None else load_class_relation()
    if not table:
        # 最小内置：三角 + 狂战打全 1.5 / 被全打 2.0 简化
        a, d = attacker.lower(), defender.lower()
        if a == "berserker" and d != "foreigner":
            return 1.5
        if d == "berserker" and a not in ("berserker", "foreigner", "shielder"):
            return 2.0
        tri = {
            ("saber", "archer"): 0.5,
            ("saber", "lancer"): 2.0,
            ("archer", "lancer"): 0.5,
            ("archer", "saber"): 2.0,
            ("lancer", "saber"): 0.5,
            ("lancer", "archer"): 2.0,
        }
        return tri.get((a, d), 1.0)
    row = table.get(attacker) or table.get(attacker.lower()) or {}
    if defender in row:
        return row[defender]
    return row.get(defender[0].lower() + defender[1:], 1.0) if defender else 1.0


def attribute_advantage(
    attacker: str,
    defender: str,
    table: dict[str, dict[str, float]] | None = None,
) -> float:
    table = table if table is not None else load_attribute_relation()
    if not table:
        return 1.0
    row = table.get(attacker) or table.get(attacker.lower()) or {}
    return float(row.get(defender, row.get(defender.lower(), 1.0)))


def calc_damage(inp: DamageInput, const: CombatConstants | None = None) -> DamageResult:
    """计算单张指令卡 / 宝具的期望伤害（可指定 random_mod）。

    标准公式（社区 / Atlas）::

        damage = base
          * npMultiplier
          * (firstCardBonus + cardDamageValue * (1 + cardMod))
          * classAtk
          * triangle
          * attribute
          * random
          * 0.23
          * (1 + atkMod - defMod)
          * criticalMultiplier
          * extraModifier
          * (1 - specialDefMod)
          * {1 + powerMod + selfDamageMod + critDamageMod*isCrit + npDamageMod*isNP}
          * superEffective
          + flatAdds
          + busterChainBonus
    """
    const = const or CombatConstants()
    card = (inp.card or "unknown").lower()  # type: ignore[assignment]
    pos = max(1, min(3, int(inp.card_position)))
    pos_i = pos - 1

    if card == "extra":
        card_dmg_val = (
            EXTRA_RATE_BRAVE if inp.is_brave_extra else EXTRA_RATE_SINGLE
        )
        first_bonus = 0.0
        pos_mul = 1.0
    else:
        base_card = CARD_DAMAGE_VALUE.get(card, 1.0)
        pos_mul = CARD_POSITION_DAMAGE.get(card, (1.0, 1.0, 1.0))[pos_i]
        card_dmg_val = base_card * pos_mul
        fc = (inp.first_card or "unknown").lower()
        first_bonus = FIRST_CARD_DAMAGE_BONUS.get(fc, 0.0) if pos > 1 or True else 0.0
        # 首卡加成作用于整队后续卡：B 首卡时 firstCardBonus=0.5 加在括号内
        if pos == 1:
            # 首卡自身也吃 firstCardBonus（B 首：0.5+1.5=2.0 有效）
            pass

    class_atk = const.class_attack_rate.get(
        inp.attacker_class,
        const.class_attack_rate.get(inp.attacker_class.lower(), 1.0),
    )
    tri = class_advantage(
        inp.attacker_class, inp.defender_class, const.class_relation or None
    )
    attr = attribute_advantage(
        inp.attacker_attribute, inp.defender_attribute, const.attribute_relation or None
    )
    rnd = (
        float(inp.random_mod)
        if inp.random_mod is not None
        else (const.random_min + const.random_max) / 2.0
    )
    crit_mul = const.critical_multiplier if inp.is_critical and not inp.is_np else 1.0
    # 宝具不可暴击（通常）
    if inp.is_np:
        crit_mul = 1.0

    atk_def = max(0.0, 1.0 + inp.atk_mod - inp.def_mod)
    special_def = max(0.0, 1.0 - inp.special_def_mod)
    power_bracket = (
        1.0
        + inp.power_mod
        + inp.self_damage_mod
        + (inp.crit_damage_mod if inp.is_critical and not inp.is_np else 0.0)
        + (inp.np_damage_mod if inp.is_np else 0.0)
    )
    se = 1.0
    if inp.is_super_effective:
        se = float(inp.super_effective_modifier)

    card_bracket = first_bonus + card_dmg_val * (1.0 + inp.card_mod)
    np_mul = float(inp.np_multiplier) if inp.is_np else 1.0

    base = float(inp.servant_atk) * np_mul
    core = (
        base
        * card_bracket
        * class_atk
        * tri
        * attr
        * rnd
        * const.attack_rate
        * atk_def
        * crit_mul
        * special_def
        * power_bracket
        * se
    )
    flat = inp.dmg_plus_add + inp.self_dmg_cut_add
    buster_chain_add = 0.0
    if inp.buster_chain and card == "buster" and not inp.is_np:
        buster_chain_add = float(inp.servant_atk) * 0.2

    total = max(0.0, core + flat + buster_chain_add)
    breakdown = {
        "base_atk_np": base,
        "card_bracket": card_bracket,
        "class_atk": class_atk,
        "class_advantage": tri,
        "attribute": attr,
        "random": rnd,
        "attack_rate": const.attack_rate,
        "atk_def": atk_def,
        "critical": crit_mul,
        "power_bracket": power_bracket,
        "super_effective": se,
        "flat": flat,
        "buster_chain_add": buster_chain_add,
        "total": total,
    }
    return DamageResult(damage=total, breakdown=breakdown)


@dataclass
class NpGainInput:
    """单 hit NP 获取输入（再对 hits 求和）。"""

    np_gain_rate: float  # 从者 NP 获得 A 数值，如 0.51 表示 0.51%
    card: CardColor = "arts"
    card_position: int = 1
    first_card: CardColor = "arts"
    enemy_server_mod: float = 1.0  # 敌方 NP 补正，常 1.0
    card_mod: float = 0.0  # 色卡 NP 性能
    np_gain_mod: float = 0.0  # NP 获得量 buff
    is_critical: bool = False
    is_overkill: bool = False
    # 敌方对 Arts/Quick/Buster 的补正（千分比已转浮点）
    enemy_card_mod: float = 1.0


def calc_np_gain_hit(inp: NpGainInput, const: CombatConstants | None = None) -> float:
    """单 hit NP%（百分比点数，如 1.2 表示 1.2%）。"""
    const = const or CombatConstants()
    card = (inp.card or "unknown").lower()
    pos = max(1, min(3, int(inp.card_position)))
    pos_i = pos - 1
    if card == "buster":
        return 0.0
    card_np = CARD_NP_VALUE.get(card, 0.0)
    pos_mul = CARD_POSITION_NP.get(card, (1.0, 1.0, 1.0))[pos_i]
    fc = (inp.first_card or "unknown").lower()
    first = FIRST_CARD_NP_BONUS.get(fc, 0.0)
    # 常见形式：
    # NP% = npGain * (first + cardNp * pos * (1+cardMod)) * enemyMod * (1+npGainMod)
    #       * crit * overkill * enemyCardMod
    crit = CRITICAL_NP_RATE if inp.is_critical else 1.0
    ok = const.overkill_np if inp.is_overkill else 1.0
    card_part = first + card_np * pos_mul * (1.0 + inp.card_mod)
    return max(
        0.0,
        float(inp.np_gain_rate)
        * card_part
        * float(inp.enemy_server_mod)
        * (1.0 + inp.np_gain_mod)
        * crit
        * ok
        * float(inp.enemy_card_mod),
    )


@dataclass
class StarGenInput:
    """单 hit 暴击星生成期望。"""

    star_gen_rate: float  # 从者出星率，如 0.1
    card: CardColor = "quick"
    card_position: int = 1
    first_card: CardColor = "quick"
    card_mod: float = 0.0
    star_gen_mod: float = 0.0
    enemy_star_mod: float = 0.0  # 敌方被出星补正
    is_critical: bool = False
    is_overkill: bool = False


def calc_star_gen_hit(inp: StarGenInput, const: CombatConstants | None = None) -> float:
    """单 hit 出星期望（颗）。"""
    const = const or CombatConstants()
    card = (inp.card or "unknown").lower()
    pos = max(1, min(3, int(inp.card_position)))
    pos_i = pos - 1
    card_star = CARD_STAR_VALUE.get(card, 0.0)
    pos_mul = CARD_POSITION_STAR.get(card, (1.0, 1.0, 1.0))[pos_i]
    fc = (inp.first_card or "unknown").lower()
    first = FIRST_CARD_STAR_BONUS.get(fc, 0.0)
    crit = 0.2 if inp.is_critical else 0.0  # 暴击额外出星加成项（简化）
    ok_rate = const.overkill_star_rate if inp.is_overkill else 1.0
    ok_add = const.overkill_star_add if inp.is_overkill else 0.0
    # 简化社区公式：
    # stars ≈ starRate * (first + cardStar*pos*(1+cardMod)) * (1+starGenMod+enemyStar) * okRate + okAdd
    # 再对暴击加 flat
    base = (
        float(inp.star_gen_rate)
        * (first + card_star * pos_mul * (1.0 + inp.card_mod))
        * (1.0 + inp.star_gen_mod + inp.enemy_star_mod)
        * ok_rate
    )
    return max(0.0, base + ok_add + crit)


def damage_range(
    inp: DamageInput, const: CombatConstants | None = None
) -> tuple[float, float, float]:
    """返回 (min, avg, max) 伤害，随机 0.9~1.1。"""
    const = const or CombatConstants()
    lo_i = DamageInput(**{**inp.__dict__, "random_mod": const.random_min})
    hi_i = DamageInput(**{**inp.__dict__, "random_mod": const.random_max})
    avg_i = DamageInput(**{**inp.__dict__, "random_mod": 1.0})
    return (
        calc_damage(lo_i, const).damage,
        calc_damage(avg_i, const).damage,
        calc_damage(hi_i, const).damage,
    )
