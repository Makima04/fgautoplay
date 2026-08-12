"""Party / actor state for the battle sim package."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Callable, Iterable, Sequence

from core.battle.formulas import CardColor
from core.battle.sim.buffs import ActorBuffs, BuffType


def _clamp(v: float, lo: float, hi: float) -> float:
    return max(lo, min(hi, v))


@dataclass
class SkillSlot:
    """One skill on an actor."""

    name: str = "Skill"
    skill_index: int = 0  # 0-based
    cd_max: int = 7
    cd_left: int = 0
    effects: list[dict[str, Any]] = field(default_factory=list)
    skill_id: int | None = None

    def ready(self) -> bool:
        return self.cd_left <= 0

    def start_cooldown(self, cd: int | None = None) -> None:
        self.cd_left = max(0, int(cd if cd is not None else self.cd_max))

    def tick(self) -> None:
        self.cd_left = max(0, self.cd_left - 1)

    def charge(self, amount: int = 1) -> None:
        self.cd_left = max(0, self.cd_left - int(amount))


@dataclass
class ServantActor:
    """Front/backline servant combat state."""

    actor_id: str
    name: str
    slot: int = 0
    class_name: str = "saber"
    attribute: str = "man"
    atk: float = 10000.0
    hp: float = 10000.0
    max_hp: float = 10000.0
    np_gauge: float = 0.0  # 0–300
    cards: list[CardColor] = field(
        default_factory=lambda: ["quick", "arts", "arts", "buster", "buster"]
    )
    hits_distribution: dict[str, list[int]] = field(default_factory=dict)
    star_absorb: float = 100.0
    star_gen: float = 0.1
    np_gain_arts: float = 0.5
    np_gain_quick: float = 0.5
    np_gain_buster: float = 0.0
    np_gain_extra: float = 0.5
    np_gain_np: float = 0.5
    np_card: CardColor = "arts"
    np_multiplier: float = 4.5
    np_hits: list[int] = field(default_factory=lambda: [100])
    np_name: str = "NP"
    np_is_aoe: bool = True
    # NP trait super-effective (e.g. damageNpIndividual): traits + SE multiplier
    np_trait_special: list[str] = field(default_factory=list)
    np_se_modifier: float = 1.5
    skills: list[SkillSlot] = field(default_factory=list)
    buffs: ActorBuffs = field(default_factory=ActorBuffs)
    traits: list[str] = field(default_factory=list)
    is_support: bool = False
    # Craft Essence (optional). ``ce_atk`` is already included in ``atk``.
    ce: Any | None = None  # CraftEssence | None
    ce_atk: float = 0.0
    # Assigned stars this command phase (after distribution)
    assigned_stars: float = 0.0
    raw: dict[str, Any] = field(default_factory=dict, repr=False)

    @property
    def is_alive(self) -> bool:
        return self.hp > 0

    def can_act(self) -> bool:
        return self.is_alive and not self.buffs.cannot_act()

    def can_use_skill(self, skill_index: int) -> bool:
        if not self.is_alive or self.buffs.skill_sealed():
            return False
        if skill_index < 0 or skill_index >= len(self.skills):
            return False
        return self.skills[skill_index].ready()

    def can_use_np(self) -> bool:
        return (
            self.is_alive
            and self.np_gauge >= 100.0
            and not self.buffs.np_sealed()
            and not self.buffs.cannot_act()
        )

    def np_gain_rate_for(self, color: str, is_np: bool = False) -> float:
        if is_np:
            return self.np_gain_np
        c = (color or "arts").lower()
        if c == "arts":
            return self.np_gain_arts
        if c == "quick":
            return self.np_gain_quick
        if c == "buster":
            return self.np_gain_buster
        if c == "extra":
            return self.np_gain_extra
        return self.np_gain_arts

    def hits_for(self, color: str, is_np: bool = False) -> list[int]:
        if is_np and self.np_hits:
            return list(self.np_hits)
        color_to_atlas = {"arts": "1", "buster": "2", "quick": "3", "extra": "4"}
        c = (color or "buster").lower()
        for key in (color_to_atlas.get(c, c), c):
            if key in self.hits_distribution and self.hits_distribution[key]:
                return list(self.hits_distribution[key])
        return [100]

    def effective_star_absorb(self) -> float:
        return self.buffs.effective_star_absorb(self.star_absorb)

    def charge_np(self, amount: float) -> float:
        before = self.np_gauge
        self.np_gauge = _clamp(self.np_gauge + amount, 0.0, 300.0)
        return self.np_gauge - before

    def spend_np(self, amount: float = 100.0) -> None:
        self.np_gauge = max(0.0, self.np_gauge - amount)

    def heal(self, amount: float) -> float:
        if not self.is_alive:
            return 0.0
        before = self.hp
        self.hp = min(self.max_hp, self.hp + max(0.0, amount))
        return self.hp - before

    def take_damage(self, dmg: float) -> float:
        """Apply damage; trigger guts if HP would hit 0."""
        if dmg <= 0 or not self.is_alive:
            return 0.0
        if self.hp - dmg <= 0:
            guts = self.buffs.peek_guts_value()
            if guts is not None:
                # value >= 1 → absolute HP; (0,1] → fraction of max_hp
                revive = guts * self.max_hp if 0 < guts <= 1.0 else guts
                revive = max(1.0, float(revive))
                dealt = self.hp  # full remaining
                self.hp = min(self.max_hp, revive)
                self.buffs.consume_times_on_hit(guts_triggered=True)
                return dealt
        dealt = min(self.hp, max(0.0, dmg))
        self.hp -= dealt
        if self.hp < 0:
            self.hp = 0.0
        return dealt

    def tick_skill_cds(self) -> None:
        for sk in self.skills:
            sk.tick()

    def charge_skill_cds(self, amount: int = 1) -> None:
        for sk in self.skills:
            sk.charge(amount)

    def has_trait(self, trait: str) -> bool:
        t = str(trait).lower()
        return any(str(x).lower() == t for x in self.traits)


def _parse_hp_bars(data: dict[str, Any]) -> list[float]:
    """Extract multi-bar HP list from quest enemy fields.

    Accepts ``hp_bars`` / ``hps`` / ``hpBars`` / list ``hp``; else single ``hp``.
    Values are max HP of each remaining bar (current first).
    """
    for key in ("hp_bars", "hps", "hpBars", "multiHp", "multi_hp"):
        raw = data.get(key)
        if isinstance(raw, (list, tuple)) and raw:
            bars = [float(x) for x in raw if float(x) > 0]
            if bars:
                return bars
    hp_field = data.get("hp")
    if isinstance(hp_field, (list, tuple)) and hp_field:
        bars = [float(x) for x in hp_field if float(x) > 0]
        if bars:
            return bars
    try:
        single = float(hp_field or 0)
    except (TypeError, ValueError):
        single = 0.0
    return [single] if single > 0 else [0.0]


@dataclass
class EnemyActor:
    """Wave enemy combat state."""

    actor_id: str
    name: str
    slot: int = 0  # position in wave
    class_name: str = "saber"
    attribute: str = "human"
    atk: float = 5000.0
    hp: float = 10000.0
    max_hp: float = 10000.0
    # Remaining HP bars including current (max of each bar). Empty when dead.
    hp_bars: list[float] = field(default_factory=list)
    # Clear removable buffs on bar break (default True)
    clear_buffs_on_break: bool = True
    charge: int = 0
    charge_turn: int = 3  # bars to NP
    traits: list[str] = field(default_factory=list)
    buffs: ActorBuffs = field(default_factory=ActorBuffs)
    # Enemy server mods (float rates)
    server_mod_td: float = 1.0
    server_mod_star: float = 0.0
    server_mod_td_atk: float = 1.0
    # Optional skill names / simple hooks
    skill_names: list[str] = field(default_factory=list)
    skill_effects: list[list[dict[str, Any]]] = field(default_factory=list)
    np_multiplier: float = 3.0
    np_is_aoe: bool = True
    lv: int = 1
    # 视觉无绝对值时的占位血：planner 应弱依赖 kill_bonus，改用覆盖/多样性启发
    hp_is_placeholder: bool = False
    # Recent break / death event messages (consumers may clear)
    event_log: list[str] = field(default_factory=list)
    raw: dict[str, Any] = field(default_factory=dict, repr=False)

    def __post_init__(self) -> None:
        if not self.hp_bars and self.max_hp > 0:
            self.hp_bars = [float(self.max_hp)]
        elif self.hp_bars:
            # Keep current bar in sync with hp_bars[0]
            bar0 = float(self.hp_bars[0])
            if self.max_hp <= 0 or abs(self.max_hp - bar0) > 1e-6:
                # Prefer explicit bars when they disagree with defaults
                if self.hp == self.max_hp or self.hp <= 0 or self.hp > bar0:
                    self.hp = bar0
                self.max_hp = bar0
            self.hp_bars[0] = self.max_hp

    @property
    def is_alive(self) -> bool:
        return self.hp > 0

    @property
    def bars_remaining(self) -> int:
        """Number of HP bars left (including current if alive)."""
        if not self.is_alive:
            return 0
        return max(1, len(self.hp_bars)) if self.hp_bars else 1

    def can_act(self) -> bool:
        return self.is_alive and not self.buffs.cannot_act()

    def _break_to_next_bar(self) -> bool:
        """Break current bar; set HP to next bar max. Returns True if broke."""
        # hp_bars[0] is current; need at least one more bar after current
        if len(self.hp_bars) <= 1:
            return False
        broken = self.hp_bars.pop(0)
        next_max = float(self.hp_bars[0])
        self.max_hp = next_max
        self.hp = next_max
        if self.clear_buffs_on_break:
            self.buffs.purge_buffs()  # removable only
        msg = (
            f"break {self.name}: bar cleared ({broken:.0f}) → "
            f"next bar {self.hp:.0f}/{self.max_hp:.0f} "
            f"({len(self.hp_bars)} bar(s) left)"
        )
        self.event_log.append(msg)
        return True

    def take_damage(self, dmg: float) -> float:
        """Apply damage; multi-bar break when current bar would die with bars left.

        Residual damage does **not** carry into the next bar on the killing hit.
        Guts only applies on the final bar (no remaining bars after current).
        """
        if dmg <= 0 or not self.is_alive:
            return 0.0

        would_kill = self.hp - dmg <= 0
        if would_kill:
            has_more_bars = len(self.hp_bars) > 1
            if has_more_bars:
                dealt = self.hp  # clear current bar only
                self.hp = 0.0
                self._break_to_next_bar()
                return dealt
            # Final bar: guts may save
            guts = self.buffs.peek_guts_value()
            if guts is not None:
                revive = guts * self.max_hp if 0 < guts <= 1.0 else guts
                revive = max(1.0, float(revive))
                dealt = self.hp
                self.hp = min(self.max_hp, revive)
                self.buffs.consume_times_on_hit(guts_triggered=True)
                return dealt

        dealt = min(self.hp, max(0.0, dmg))
        self.hp -= dealt
        if self.hp < 0:
            self.hp = 0.0
        if self.hp <= 0:
            self.hp = 0.0
            self.hp_bars = []
        return dealt

    def heal(self, amount: float) -> float:
        if not self.is_alive:
            return 0.0
        before = self.hp
        self.hp = min(self.max_hp, self.hp + max(0.0, amount))
        return self.hp - before

    def advance_charge(self) -> bool:
        """+1 charge; return True if NP ready (resets charge)."""
        self.charge += 1
        if self.charge >= max(1, self.charge_turn):
            self.charge = 0
            return True
        return False

    def has_trait(self, trait: str) -> bool:
        t = str(trait).lower()
        return any(str(x).lower() == t for x in self.traits)

    @classmethod
    def from_quest_enemy(cls, data: dict[str, Any], slot: int = 0) -> EnemyActor:
        sm = data.get("serverMod") or {}
        bars = _parse_hp_bars(data)
        current = float(bars[0]) if bars else 0.0

        def milli(v: Any, default: float = 1.0) -> float:
            try:
                return float(v) / 1000.0
            except (TypeError, ValueError):
                return default

        skills = data.get("skills") or []
        skill_names = [str(s.get("name") or "") for s in skills if isinstance(s, dict)]
        clear_on_break = data.get("clear_buffs_on_break")
        if clear_on_break is None:
            clear_on_break = data.get("clearBuffsOnBreak", True)
        return cls(
            actor_id=str(data.get("id") or data.get("name") or f"enemy_{slot}"),
            name=str(data.get("name") or "Enemy"),
            slot=slot,
            class_name=str(data.get("className") or "saber"),
            attribute=str(data.get("attribute") or "human"),
            atk=float(data.get("atk") or 0),
            hp=current,
            max_hp=current,
            hp_bars=list(bars),
            clear_buffs_on_break=bool(clear_on_break),
            charge=0,
            charge_turn=int(data.get("chargeTurn") or 3),
            traits=[str(t) for t in (data.get("traits") or [])],
            server_mod_td=milli(sm.get("tdRate", 1000)),
            server_mod_star=milli(sm.get("starRate", 0), 0.0),
            server_mod_td_atk=milli(sm.get("tdAttackRate", 1000)),
            skill_names=skill_names,
            lv=int(data.get("lv") or 1),
            raw=data,
        )


@dataclass
class PartyState:
    """6-slot party: 0–2 frontline, 3–5 backline; auto-substitute on death."""

    slots: list[ServantActor | None] = field(default_factory=lambda: [None] * 6)
    stars: float = 0.0  # global critical star pool (0–99)
    on_frontline_change: Callable[["PartyState"], None] | None = None
    # Mystic Code (optional)
    mystic_code: Any | None = None  # MysticCode | None
    mc_skills: list[SkillSlot] = field(default_factory=list)

    def __post_init__(self) -> None:
        while len(self.slots) < 6:
            self.slots.append(None)
        self.slots = list(self.slots[:6])
        for i, s in enumerate(self.slots):
            if s is not None:
                s.slot = i

    @property
    def frontline(self) -> list[ServantActor | None]:
        return self.slots[0:3]

    @property
    def backline(self) -> list[ServantActor | None]:
        return self.slots[3:6]

    def get(self, slot: int) -> ServantActor | None:
        if 0 <= slot < len(self.slots):
            return self.slots[slot]
        return None

    def set_slot(self, slot: int, actor: ServantActor | None) -> None:
        if 0 <= slot < 6:
            self.slots[slot] = actor
            if actor is not None:
                actor.slot = slot

    def alive_members(self) -> list[ServantActor]:
        return [s for s in self.slots if s is not None and s.is_alive]

    def alive_frontline(self) -> list[ServantActor]:
        return [s for s in self.frontline if s is not None and s.is_alive]

    def is_party_alive(self) -> bool:
        return any(s is not None and s.is_alive for s in self.slots)

    def mark_death(self, slot: int) -> bool:
        """Force HP to 0 if present. Returns True if died."""
        s = self.get(slot)
        if s is None or not s.is_alive:
            return False
        s.hp = 0.0
        return True

    def substitute(self) -> list[str]:
        """Fill dead/empty frontline from backline in order. Returns log lines."""
        logs: list[str] = []
        changed = False
        for fi in range(3):
            cur = self.slots[fi]
            if cur is not None and cur.is_alive:
                continue
            for bi in range(3, 6):
                back = self.slots[bi]
                if back is not None and back.is_alive:
                    self.slots[fi] = back
                    self.slots[bi] = None
                    back.slot = fi
                    logs.append(f"substitute: slot{bi} {back.name} -> front slot{fi}")
                    changed = True
                    break
            else:
                if cur is not None and not cur.is_alive:
                    logs.append(f"fallen: slot{fi} {cur.name}")
        if changed and callable(self.on_frontline_change):
            self.on_frontline_change(self)
        return logs

    # alias
    substitute_on_death = substitute

    def add_stars(self, amount: float) -> float:
        self.stars = _clamp(self.stars + amount, 0.0, 99.0)
        return self.stars

    def clear_stars(self) -> None:
        self.stars = 0.0

    def frontline_for_deck(self) -> list[ServantActor | None]:
        out: list[ServantActor | None] = []
        for s in self.frontline:
            out.append(s if (s is not None and s.is_alive) else None)
        return out

    def tick_mc_cds(self) -> None:
        """Tick mystic code skill cooldowns."""
        for sk in self.mc_skills:
            sk.tick()

    def can_use_mc_skill(self, skill_index: int) -> bool:
        if skill_index < 0 or skill_index >= len(self.mc_skills):
            return False
        return self.mc_skills[skill_index].ready()

    def tick_end_player_turn(self) -> list[str]:
        """Buff tick + CD tick + per-turn heal/NP/stars for living members."""
        logs: list[str] = []
        for s in self.alive_members():
            spt = s.buffs.stars_per_turn_total()
            if spt:
                self.add_stars(spt)
                logs.append(f"stars_per_turn {s.name} +{spt:.0f}")
            npt = s.buffs.np_per_turn_total()
            if npt:
                s.charge_np(npt)
                logs.append(f"np_per_turn {s.name} +{npt:.0f}")
            hpt = s.buffs.heal_per_turn_total()
            if hpt:
                healed = s.heal(hpt)
                logs.append(f"heal_per_turn {s.name} +{healed:.0f}")
            s.buffs.tick_end_player_turn()
            s.tick_skill_cds()
        # Mystic Code CDs tick at end of player turn as well
        self.tick_mc_cds()
        return logs


def living_enemies(enemies: Sequence[EnemyActor]) -> list[EnemyActor]:
    return [e for e in enemies if e.is_alive]


__all__ = [
    "EnemyActor",
    "PartyState",
    "ServantActor",
    "SkillSlot",
    "living_enemies",
]
