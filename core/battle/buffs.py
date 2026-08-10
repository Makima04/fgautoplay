"""简易 Buff 栈 / Simple buff stack for MVP battle sim.

伤害公式字段对齐 ``formulas.DamageInput``：
atk_mod / def_mod / card_*_mod / np_damage_mod / crit_damage_mod 等。
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Iterable


class BuffType(str, Enum):
    """可叠层 buff 类型（value 为小数倍率，如 0.2 = +20%）。"""

    ATK_MOD = "atk_mod"
    DEF_MOD = "def_mod"  # 正值=加防（使伤害下降）
    CARD_BUSTER_MOD = "card_buster_mod"
    CARD_ARTS_MOD = "card_arts_mod"
    CARD_QUICK_MOD = "card_quick_mod"
    NP_DAMAGE_MOD = "np_damage_mod"
    CRIT_DAMAGE_MOD = "crit_damage_mod"
    NP_GAIN_MOD = "np_gain_mod"
    STAR_GEN_MOD = "star_gen_mod"
    STAR_ABSORB_MOD = "star_absorb_mod"  # 集星倍率加成（加到权重上）
    STARS_PER_TURN = "stars_per_turn"  # 每回合结束给队伍加星
    POWER_MOD = "power_mod"
    # 瞬时效果（apply 时立即结算，不进持续栈）
    NP_CHARGE = "np_charge"
    SKILL_CHARGE = "skill_charge"  # 技能冷却推进（减 CD）
    GAIN_STARS = "gain_stars"  # 立即获得暴击星


# 进入伤害 / NP / 出星 公式的持续类 buff
_FORMULA_BUFFS = frozenset(
    {
        BuffType.ATK_MOD,
        BuffType.DEF_MOD,
        BuffType.CARD_BUSTER_MOD,
        BuffType.CARD_ARTS_MOD,
        BuffType.CARD_QUICK_MOD,
        BuffType.NP_DAMAGE_MOD,
        BuffType.CRIT_DAMAGE_MOD,
        BuffType.NP_GAIN_MOD,
        BuffType.STAR_GEN_MOD,
        BuffType.STAR_ABSORB_MOD,
        BuffType.POWER_MOD,
        BuffType.STARS_PER_TURN,
    }
)

_INSTANT_BUFFS = frozenset(
    {
        BuffType.NP_CHARGE,
        BuffType.SKILL_CHARGE,
        BuffType.GAIN_STARS,
    }
)


def parse_buff_type(raw: str | BuffType) -> BuffType:
    if isinstance(raw, BuffType):
        return raw
    key = str(raw).strip().lower()
    # 别名
    aliases = {
        "atk": BuffType.ATK_MOD,
        "attack": BuffType.ATK_MOD,
        "def": BuffType.DEF_MOD,
        "defence": BuffType.DEF_MOD,
        "defense": BuffType.DEF_MOD,
        "buster": BuffType.CARD_BUSTER_MOD,
        "buster_mod": BuffType.CARD_BUSTER_MOD,
        "card_buster": BuffType.CARD_BUSTER_MOD,
        "arts": BuffType.CARD_ARTS_MOD,
        "arts_mod": BuffType.CARD_ARTS_MOD,
        "card_arts": BuffType.CARD_ARTS_MOD,
        "quick": BuffType.CARD_QUICK_MOD,
        "quick_mod": BuffType.CARD_QUICK_MOD,
        "card_quick": BuffType.CARD_QUICK_MOD,
        "np_damage": BuffType.NP_DAMAGE_MOD,
        "np_dmg": BuffType.NP_DAMAGE_MOD,
        "crit_damage": BuffType.CRIT_DAMAGE_MOD,
        "crit_dmg": BuffType.CRIT_DAMAGE_MOD,
        "np_gain": BuffType.NP_GAIN_MOD,
        "star_gen": BuffType.STAR_GEN_MOD,
        "star_absorb": BuffType.STAR_ABSORB_MOD,
        "stars_turn": BuffType.STARS_PER_TURN,
        "stars_per_turn": BuffType.STARS_PER_TURN,
        "np": BuffType.NP_CHARGE,
        "np_charge": BuffType.NP_CHARGE,
        "charge": BuffType.NP_CHARGE,
        "skill_charge": BuffType.SKILL_CHARGE,
        "cd": BuffType.SKILL_CHARGE,
        "stars": BuffType.GAIN_STARS,
        "gain_stars": BuffType.GAIN_STARS,
        "power": BuffType.POWER_MOD,
        "power_mod": BuffType.POWER_MOD,
    }
    if key in aliases:
        return aliases[key]
    return BuffType(key)


@dataclass
class ActiveBuff:
    """一条生效中的 buff。"""

    buff_type: BuffType
    value: float
    turns_left: int | None = None  # None = 永久（到退场/解场）
    source: str = ""
    # 可选：限定目标卡色等元数据
    meta: dict[str, Any] = field(default_factory=dict)

    def is_expired(self) -> bool:
        return self.turns_left is not None and self.turns_left <= 0


@dataclass
class BuffState:
    """单位身上的 buff 列表 + 聚合查询。"""

    buffs: list[ActiveBuff] = field(default_factory=list)

    def apply(
        self,
        buff_type: str | BuffType,
        value: float,
        turns: int | None = None,
        source: str = "",
        **meta: Any,
    ) -> ActiveBuff | None:
        """施加持续 buff；瞬时类型返回 None（由调用方处理瞬时逻辑）。"""
        bt = parse_buff_type(buff_type)
        if bt in _INSTANT_BUFFS:
            # 瞬时：不入栈，调用方读取返回的临时对象
            return ActiveBuff(buff_type=bt, value=value, turns_left=0, source=source, meta=meta)
        ab = ActiveBuff(
            buff_type=bt,
            value=float(value),
            turns_left=turns,
            source=source,
            meta=dict(meta),
        )
        self.buffs.append(ab)
        return ab

    def apply_many(self, effects: Iterable[dict[str, Any] | ActiveBuff], source: str = "") -> list[ActiveBuff]:
        """批量施加（dict 需含 type/value，可选 turns）。"""
        out: list[ActiveBuff] = []
        for e in effects:
            if isinstance(e, ActiveBuff):
                if e.buff_type not in _INSTANT_BUFFS:
                    self.buffs.append(e)
                out.append(e)
                continue
            bt = e.get("type") or e.get("buff_type") or e.get("buff")
            val = float(e.get("value", 0))
            turns = e.get("turns", e.get("turns_left"))
            src = str(e.get("source", source))
            ab = self.apply(bt, val, turns=turns, source=src)
            if ab is not None:
                out.append(ab)
        return out

    def tick_end_of_turn(self) -> list[ActiveBuff]:
        """回合结束：持续回合 -1，移除过期。返回刚过期的列表。"""
        expired: list[ActiveBuff] = []
        remain: list[ActiveBuff] = []
        for b in self.buffs:
            if b.turns_left is None:
                remain.append(b)
                continue
            b.turns_left -= 1
            if b.turns_left <= 0:
                expired.append(b)
            else:
                remain.append(b)
        self.buffs = remain
        return expired

    def sum_mod(self, buff_type: str | BuffType) -> float:
        """同类型 value 求和。"""
        bt = parse_buff_type(buff_type)
        return sum(b.value for b in self.buffs if b.buff_type == bt and not b.is_expired())

    def card_mod_for(self, color: str) -> float:
        """按卡色取 card performance mod。"""
        c = (color or "").lower()
        if c == "buster":
            return self.sum_mod(BuffType.CARD_BUSTER_MOD)
        if c == "arts":
            return self.sum_mod(BuffType.CARD_ARTS_MOD)
        if c == "quick":
            return self.sum_mod(BuffType.CARD_QUICK_MOD)
        # extra：吃首卡色性能的简化——取三者平均或 0；MVP 用 0
        return 0.0

    def sum_mods_for_damage(self, card_color: str = "buster") -> dict[str, float]:
        """汇总供 ``DamageInput`` 使用的字段。"""
        return {
            "atk_mod": self.sum_mod(BuffType.ATK_MOD),
            "def_mod": self.sum_mod(BuffType.DEF_MOD),
            "card_mod": self.card_mod_for(card_color),
            "np_damage_mod": self.sum_mod(BuffType.NP_DAMAGE_MOD),
            "crit_damage_mod": self.sum_mod(BuffType.CRIT_DAMAGE_MOD),
            "power_mod": self.sum_mod(BuffType.POWER_MOD),
        }

    def np_gain_mod(self) -> float:
        return self.sum_mod(BuffType.NP_GAIN_MOD)

    def star_gen_mod(self) -> float:
        return self.sum_mod(BuffType.STAR_GEN_MOD)

    def star_absorb_bonus(self) -> float:
        """集星权重加成（加到基础 starAbsorb 上的比例或绝对值，MVP 当加值比例）。"""
        return self.sum_mod(BuffType.STAR_ABSORB_MOD)

    def stars_per_turn_total(self) -> float:
        return self.sum_mod(BuffType.STARS_PER_TURN)

    def clear(self) -> None:
        self.buffs.clear()


@dataclass
class SkillCooldownState:
    """从者三技能 CD：0 = 可用。"""

    cds: list[int] = field(default_factory=lambda: [0, 0, 0])

    def ready(self, skill_index: int) -> bool:
        if skill_index < 0 or skill_index >= len(self.cds):
            return False
        return self.cds[skill_index] <= 0

    def start_cooldown(self, skill_index: int, cd: int) -> None:
        if 0 <= skill_index < len(self.cds):
            self.cds[skill_index] = max(0, int(cd))

    def tick(self) -> None:
        """回合结束：所有 CD -1（到 0 为止）。"""
        self.cds = [max(0, c - 1) for c in self.cds]

    def charge(self, amount: int = 1) -> None:
        """技能充能：所有 CD 减少 amount。"""
        self.cds = [max(0, c - int(amount)) for c in self.cds]

    def as_list(self) -> list[int]:
        return list(self.cds)
