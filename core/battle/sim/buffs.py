"""Buff engine for the battle sim package.

Stacking (FGO community convention):
- Same-type numeric mods (ATK, DEF, card, NP dmg, …) **add**.
- INVINCIBLE / EVADE are **times-based** (consume on successful block).
- turns_left=None → permanent until purge/death; times_left=None → unlimited uses.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Iterable, Sequence


class BuffType(str, Enum):
    """Buff / debuff categories used by formulas and hit resolution."""

    # Damage formula mods (additive same type)
    ATK = "atk"
    DEF = "def"
    CARD_BUSTER = "card_buster"
    CARD_ARTS = "card_arts"
    CARD_QUICK = "card_quick"
    NP_DAMAGE = "np_damage"
    CRIT_DAMAGE = "crit_damage"
    NP_GAIN = "np_gain"
    STAR_GEN = "star_gen"
    STAR_ABSORB = "star_absorb"
    SPECIAL_DEF = "special_def"
    POWER = "power"  # trait special / powerMod
    DAMAGE_PLUS = "damage_plus"  # flat dmg add

    # Hit / death layer
    INVINCIBLE = "invincible"
    EVADE = "evade"
    SURE_HIT = "sure_hit"
    IGNORE_INVINCIBLE = "ignore_invincible"
    GUTS = "guts"
    DEF_PIERCE = "def_pierce"
    DEATH_RESIST = "death_resist"

    # Turn-start / end passives
    HEAL_PER_TURN = "heal_per_turn"
    NP_PER_TURN = "np_per_turn"
    STARS_PER_TURN = "stars_per_turn"

    # Success rates
    BUFF_SUCCESS = "buff_success"
    DEBUFF_SUCCESS = "debuff_success"

    # Action locks
    STUN = "stun"  # cannot act (DONTACT)
    DONTACT = "dontact"  # alias of STUN
    NP_SEAL = "np_seal"
    SKILL_SEAL = "skill_seal"

    # Optional class-relation hooks
    CLASS_RELATION_ATK = "class_relation_atk"
    CLASS_RELATION_DEF = "class_relation_def"


# Types that are "positive" by default (value sign still matters for purge).
_DEFAULT_POSITIVE: frozenset[BuffType] = frozenset(
    {
        BuffType.ATK,
        BuffType.CARD_BUSTER,
        BuffType.CARD_ARTS,
        BuffType.CARD_QUICK,
        BuffType.NP_DAMAGE,
        BuffType.CRIT_DAMAGE,
        BuffType.NP_GAIN,
        BuffType.STAR_GEN,
        BuffType.STAR_ABSORB,
        BuffType.POWER,
        BuffType.DAMAGE_PLUS,
        BuffType.INVINCIBLE,
        BuffType.EVADE,
        BuffType.SURE_HIT,
        BuffType.IGNORE_INVINCIBLE,
        BuffType.GUTS,
        BuffType.DEF_PIERCE,
        BuffType.DEATH_RESIST,
        BuffType.HEAL_PER_TURN,
        BuffType.NP_PER_TURN,
        BuffType.STARS_PER_TURN,
        BuffType.BUFF_SUCCESS,
        BuffType.DEBUFF_SUCCESS,
        BuffType.CLASS_RELATION_ATK,
    }
)

_DEFAULT_NEGATIVE: frozenset[BuffType] = frozenset(
    {
        BuffType.DEF,  # enemy DEF up is negative for attacker; self DEF up is positive
        BuffType.SPECIAL_DEF,
        BuffType.STUN,
        BuffType.DONTACT,
        BuffType.NP_SEAL,
        BuffType.SKILL_SEAL,
        BuffType.CLASS_RELATION_DEF,
    }
)

# Instant-style aliases handled at effect layer; still valid BuffTypes for stack.
_TIMES_BUFFS = frozenset(
    {
        BuffType.INVINCIBLE,
        BuffType.EVADE,
        BuffType.GUTS,
    }
)


def _normalize_buff_key(raw: str) -> str:
    return str(raw).strip().lower().replace("-", "_").replace(" ", "_")


# Common Atlas / short aliases → BuffType
_BUFF_ALIASES: dict[str, BuffType] = {
    "atk": BuffType.ATK,
    "atk_mod": BuffType.ATK,
    "upatk": BuffType.ATK,
    "up_atk": BuffType.ATK,
    "attack": BuffType.ATK,
    "def": BuffType.DEF,
    "def_mod": BuffType.DEF,
    "updef": BuffType.DEF,
    "down_def": BuffType.DEF,
    "defence": BuffType.DEF,
    "defense": BuffType.DEF,
    "card_buster": BuffType.CARD_BUSTER,
    "card_buster_mod": BuffType.CARD_BUSTER,
    "buster": BuffType.CARD_BUSTER,
    "upbuster": BuffType.CARD_BUSTER,
    "card_arts": BuffType.CARD_ARTS,
    "card_arts_mod": BuffType.CARD_ARTS,
    "arts": BuffType.CARD_ARTS,
    "uparts": BuffType.CARD_ARTS,
    "card_quick": BuffType.CARD_QUICK,
    "card_quick_mod": BuffType.CARD_QUICK,
    "quick": BuffType.CARD_QUICK,
    "upquick": BuffType.CARD_QUICK,
    "np_damage": BuffType.NP_DAMAGE,
    "np_damage_mod": BuffType.NP_DAMAGE,
    "np_dmg": BuffType.NP_DAMAGE,
    "upnpdamage": BuffType.NP_DAMAGE,
    "crit_damage": BuffType.CRIT_DAMAGE,
    "crit_damage_mod": BuffType.CRIT_DAMAGE,
    "crit_dmg": BuffType.CRIT_DAMAGE,
    "upcriticaldamage": BuffType.CRIT_DAMAGE,
    "np_gain": BuffType.NP_GAIN,
    "np_gain_mod": BuffType.NP_GAIN,
    "updropnp": BuffType.NP_GAIN,
    "star_gen": BuffType.STAR_GEN,
    "star_gen_mod": BuffType.STAR_GEN,
    "upcriticalstar": BuffType.STAR_GEN,
    "star_absorb": BuffType.STAR_ABSORB,
    "star_absorb_mod": BuffType.STAR_ABSORB,
    "upstarweight": BuffType.STAR_ABSORB,
    "special_def": BuffType.SPECIAL_DEF,
    "special_def_mod": BuffType.SPECIAL_DEF,
    "power": BuffType.POWER,
    "power_mod": BuffType.POWER,
    "damage_plus": BuffType.DAMAGE_PLUS,
    "dmg_plus": BuffType.DAMAGE_PLUS,
    "dmg_plus_add": BuffType.DAMAGE_PLUS,
    "invincible": BuffType.INVINCIBLE,
    "invul": BuffType.INVINCIBLE,
    "evade": BuffType.EVADE,
    "sure_hit": BuffType.SURE_HIT,
    "surehit": BuffType.SURE_HIT,
    "ignore_invincible": BuffType.IGNORE_INVINCIBLE,
    "pierceinvincible": BuffType.IGNORE_INVINCIBLE,
    "guts": BuffType.GUTS,
    "heal_per_turn": BuffType.HEAL_PER_TURN,
    "np_per_turn": BuffType.NP_PER_TURN,
    "stars_per_turn": BuffType.STARS_PER_TURN,
    "stars_turn": BuffType.STARS_PER_TURN,
    "death_resist": BuffType.DEATH_RESIST,
    "buff_success": BuffType.BUFF_SUCCESS,
    "debuff_success": BuffType.DEBUFF_SUCCESS,
    "stun": BuffType.STUN,
    "dontact": BuffType.DONTACT,
    "cannot_act": BuffType.STUN,
    "np_seal": BuffType.NP_SEAL,
    "skill_seal": BuffType.SKILL_SEAL,
    "def_pierce": BuffType.DEF_PIERCE,
    "ignore_def": BuffType.DEF_PIERCE,
    "class_relation_atk": BuffType.CLASS_RELATION_ATK,
    "class_relation_def": BuffType.CLASS_RELATION_DEF,
}


def parse_buff_type(raw: str | BuffType) -> BuffType:
    """Parse BuffType from enum or alias string."""
    if isinstance(raw, BuffType):
        return raw
    key = _normalize_buff_key(raw)
    if key in _BUFF_ALIASES:
        return _BUFF_ALIASES[key]
    # Direct enum value match
    for bt in BuffType:
        if bt.value == key or bt.name.lower() == key:
            return bt
    raise ValueError(f"Unknown buff type: {raw!r}")


def default_is_positive(buff_type: BuffType, value: float = 0.0) -> bool:
    """Heuristic: type defaults + value sign for DEF (DEF down is positive for attacker)."""
    if buff_type in (BuffType.DEF, BuffType.SPECIAL_DEF):
        # Positive DEF buff on self; negative value = DEF down (debuff)
        return value >= 0
    if buff_type in _DEFAULT_NEGATIVE:
        return False
    if buff_type in _DEFAULT_POSITIVE:
        return True
    return value >= 0


@dataclass
class BuffInstance:
    """One active buff/debuff instance on an actor."""

    buff_type: BuffType
    value: float = 0.0
    turns_left: int | None = None  # None = permanent
    times_left: int | None = None  # None = unlimited uses
    irremovable: bool = False
    source: str = ""
    positive: bool = True
    meta: dict[str, Any] = field(default_factory=dict)

    def is_expired(self) -> bool:
        if self.turns_left is not None and self.turns_left <= 0:
            return True
        if self.times_left is not None and self.times_left <= 0:
            return True
        return False

    def copy(self) -> BuffInstance:
        return BuffInstance(
            buff_type=self.buff_type,
            value=self.value,
            turns_left=self.turns_left,
            times_left=self.times_left,
            irremovable=self.irremovable,
            source=self.source,
            positive=self.positive,
            meta=dict(self.meta),
        )


@dataclass
class DamageMods:
    """Aggregated mods for ``formulas.DamageInput``."""

    atk_mod: float = 0.0
    def_mod: float = 0.0
    card_mod: float = 0.0
    np_damage_mod: float = 0.0
    crit_damage_mod: float = 0.0
    power_mod: float = 0.0
    special_def_mod: float = 0.0
    dmg_plus_add: float = 0.0
    # Extra helpers used outside pure damage formula
    np_gain_mod: float = 0.0
    star_gen_mod: float = 0.0
    star_absorb_mod: float = 0.0
    def_pierce: bool = False
    class_relation_atk: float = 0.0
    class_relation_def: float = 0.0

    def as_damage_kwargs(self) -> dict[str, float]:
        return {
            "atk_mod": self.atk_mod,
            "def_mod": self.def_mod,
            "card_mod": self.card_mod,
            "np_damage_mod": self.np_damage_mod,
            "crit_damage_mod": self.crit_damage_mod,
            "power_mod": self.power_mod,
            "special_def_mod": self.special_def_mod,
            "dmg_plus_add": self.dmg_plus_add,
        }


@dataclass
class ActorBuffs:
    """Buff list + query / tick / consume helpers for one actor."""

    buffs: list[BuffInstance] = field(default_factory=list)

    def apply(
        self,
        buff_type: str | BuffType,
        value: float = 0.0,
        *,
        turns: int | None = None,
        times: int | None = None,
        irremovable: bool = False,
        source: str = "",
        positive: bool | None = None,
        **meta: Any,
    ) -> BuffInstance:
        """Append a buff. Times-based types default times=1 if not specified."""
        bt = parse_buff_type(buff_type)
        t_left = times
        if bt in _TIMES_BUFFS and t_left is None and turns is None:
            # Invuln/evade/guts: default 1 time if neither turns nor times given
            t_left = 1
        pos = (
            default_is_positive(bt, value)
            if positive is None
            else bool(positive)
        )
        inst = BuffInstance(
            buff_type=bt,
            value=float(value),
            turns_left=turns,
            times_left=t_left,
            irremovable=irremovable,
            source=source,
            positive=pos,
            meta=dict(meta),
        )
        self.buffs.append(inst)
        return inst

    def apply_instance(self, inst: BuffInstance) -> BuffInstance:
        self.buffs.append(inst)
        return inst

    def remove_by_type(self, buff_type: str | BuffType, *, force: bool = False) -> int:
        """Remove all of type (skip irremovable unless force). Returns count removed."""
        bt = parse_buff_type(buff_type)
        keep: list[BuffInstance] = []
        removed = 0
        for b in self.buffs:
            if b.buff_type == bt and (force or not b.irremovable):
                removed += 1
            else:
                keep.append(b)
        self.buffs = keep
        return removed

    def purge_buffs(
        self,
        *,
        positive: bool | None = None,
        negative: bool | None = None,
        force: bool = False,
    ) -> list[BuffInstance]:
        """Purge buffs by polarity. If both None, purge all removable."""
        purged: list[BuffInstance] = []
        keep: list[BuffInstance] = []
        for b in self.buffs:
            if b.irremovable and not force:
                keep.append(b)
                continue
            drop = False
            if positive is None and negative is None:
                drop = True
            else:
                if positive and b.positive:
                    drop = True
                if negative and not b.positive:
                    drop = True
            if drop:
                purged.append(b)
            else:
                keep.append(b)
        self.buffs = keep
        return purged

    def clear(self) -> None:
        self.buffs.clear()

    def active(self) -> list[BuffInstance]:
        return [b for b in self.buffs if not b.is_expired()]

    def sum_value(self, buff_type: str | BuffType) -> float:
        bt = parse_buff_type(buff_type)
        return sum(b.value for b in self.buffs if b.buff_type == bt and not b.is_expired())

    def has(self, buff_type: str | BuffType) -> bool:
        bt = parse_buff_type(buff_type)
        return any(b.buff_type == bt and not b.is_expired() for b in self.buffs)

    def has_invincible(self) -> bool:
        return self.has(BuffType.INVINCIBLE)

    def has_evade(self) -> bool:
        return self.has(BuffType.EVADE)

    def has_sure_hit(self) -> bool:
        return self.has(BuffType.SURE_HIT)

    def has_ignore_invincible(self) -> bool:
        return self.has(BuffType.IGNORE_INVINCIBLE)

    def has_def_pierce(self) -> bool:
        return self.has(BuffType.DEF_PIERCE)

    def cannot_act(self) -> bool:
        return self.has(BuffType.STUN) or self.has(BuffType.DONTACT)

    def skill_sealed(self) -> bool:
        return self.has(BuffType.SKILL_SEAL)

    def np_sealed(self) -> bool:
        return self.has(BuffType.NP_SEAL)

    def _consume_first(self, buff_type: BuffType) -> bool:
        """Consume one times charge of the first matching buff. Returns True if consumed."""
        for b in self.buffs:
            if b.buff_type != buff_type or b.is_expired():
                continue
            if b.times_left is not None:
                b.times_left -= 1
            # If times-based and exhausted, drop; if only turns, leave until tick
            self._prune_expired()
            return True
        return False

    def consume_times_on_hit(
        self,
        *,
        blocked_by_invincible: bool = False,
        blocked_by_evade: bool = False,
        guts_triggered: bool = False,
    ) -> None:
        """After a hit resolution: consume invuln / evade / guts times."""
        if blocked_by_invincible:
            self._consume_first(BuffType.INVINCIBLE)
        if blocked_by_evade:
            self._consume_first(BuffType.EVADE)
        if guts_triggered:
            self._consume_first(BuffType.GUTS)

    def peek_guts_value(self) -> float | None:
        """Return guts revive HP value (or fraction if value in (0,1]) of first active guts."""
        for b in self.buffs:
            if b.buff_type == BuffType.GUTS and not b.is_expired():
                return b.value
        return None

    def card_mod_for(self, color: str) -> float:
        c = (color or "").lower()
        if c == "buster":
            return self.sum_value(BuffType.CARD_BUSTER)
        if c == "arts":
            return self.sum_value(BuffType.CARD_ARTS)
        if c == "quick":
            return self.sum_value(BuffType.CARD_QUICK)
        return 0.0

    def damage_mods(self, card_color: str = "buster") -> DamageMods:
        """Sum same-type buffs into DamageMods for formulas."""
        return DamageMods(
            atk_mod=self.sum_value(BuffType.ATK),
            def_mod=self.sum_value(BuffType.DEF),
            card_mod=self.card_mod_for(card_color),
            np_damage_mod=self.sum_value(BuffType.NP_DAMAGE),
            crit_damage_mod=self.sum_value(BuffType.CRIT_DAMAGE),
            power_mod=self.sum_value(BuffType.POWER),
            special_def_mod=self.sum_value(BuffType.SPECIAL_DEF),
            dmg_plus_add=self.sum_value(BuffType.DAMAGE_PLUS),
            np_gain_mod=self.sum_value(BuffType.NP_GAIN),
            star_gen_mod=self.sum_value(BuffType.STAR_GEN),
            star_absorb_mod=self.sum_value(BuffType.STAR_ABSORB),
            def_pierce=self.has_def_pierce(),
            class_relation_atk=self.sum_value(BuffType.CLASS_RELATION_ATK),
            class_relation_def=self.sum_value(BuffType.CLASS_RELATION_DEF),
        )

    def stars_per_turn_total(self) -> float:
        return self.sum_value(BuffType.STARS_PER_TURN)

    def np_per_turn_total(self) -> float:
        return self.sum_value(BuffType.NP_PER_TURN)

    def heal_per_turn_total(self) -> float:
        return self.sum_value(BuffType.HEAL_PER_TURN)

    def effective_star_absorb(self, base: float) -> float:
        """base * (1 + star_absorb_mod); mod>=1 treated as multiplicative bonus."""
        bonus = self.sum_value(BuffType.STAR_ABSORB)
        return max(0.0, float(base) * (1.0 + bonus))

    def _tick_turns(self) -> list[BuffInstance]:
        expired: list[BuffInstance] = []
        remain: list[BuffInstance] = []
        for b in self.buffs:
            if b.turns_left is None:
                if not b.is_expired():
                    remain.append(b)
                else:
                    expired.append(b)
                continue
            b.turns_left -= 1
            if b.turns_left <= 0 or b.is_expired():
                expired.append(b)
            else:
                remain.append(b)
        self.buffs = remain
        return expired

    def tick_end_player_turn(self) -> list[BuffInstance]:
        """End of player command phase: decrement turn durations."""
        return self._tick_turns()

    def tick_end_enemy_turn(self) -> list[BuffInstance]:
        """End of enemy phase: same tick policy for MVP (shared turn clock)."""
        # FGO often ticks buffs once per full turn; callers choose which to use.
        # Default: no double-tick if only player tick is used; this exists for hooks.
        return self._tick_turns()

    def _prune_expired(self) -> None:
        self.buffs = [b for b in self.buffs if not b.is_expired()]

    def power_mod_for_traits(
        self,
        attacker_traits: Sequence[str] | None,
        defender_traits: Sequence[str] | None,
    ) -> float:
        """Sum POWER buffs whose meta.trait_filter intersects defender traits.

        If a POWER buff has no trait_filter, it always applies.
        """
        def_traits = {str(t).lower() for t in (defender_traits or [])}
        total = 0.0
        for b in self.buffs:
            if b.buff_type != BuffType.POWER or b.is_expired():
                continue
            filt = b.meta.get("trait_filter") or b.meta.get("traits")
            if not filt:
                total += b.value
                continue
            need = {str(t).lower() for t in filt}
            if need & def_traits:
                total += b.value
        return total


def merge_damage_mods(atk: DamageMods, dfn: DamageMods) -> DamageMods:
    """Combine attacker mods with defender DEF / special DEF (for DamageInput)."""
    def_mod = 0.0 if atk.def_pierce else dfn.def_mod
    return DamageMods(
        atk_mod=atk.atk_mod,
        def_mod=def_mod,
        card_mod=atk.card_mod,
        np_damage_mod=atk.np_damage_mod,
        crit_damage_mod=atk.crit_damage_mod,
        power_mod=atk.power_mod,
        special_def_mod=dfn.special_def_mod,
        dmg_plus_add=atk.dmg_plus_add,
        np_gain_mod=atk.np_gain_mod,
        star_gen_mod=atk.star_gen_mod,
        star_absorb_mod=atk.star_absorb_mod,
        def_pierce=atk.def_pierce,
        class_relation_atk=atk.class_relation_atk,
        class_relation_def=dfn.class_relation_def,
    )


__all__ = [
    "ActorBuffs",
    "BuffInstance",
    "BuffType",
    "DamageMods",
    "default_is_positive",
    "merge_damage_mods",
    "parse_buff_type",
]
