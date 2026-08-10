"""Attack-phase targeting: focus enemy, ST lock, retarget on death, AoE."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Sequence


def _is_alive(e: Any) -> bool:
    return bool(getattr(e, "is_alive", getattr(e, "hp", 0) > 0))


def _enemy_id(e: Any) -> str | None:
    for attr in ("enemy_id", "actor_id", "id"):
        v = getattr(e, attr, None)
        if v is not None:
            return str(v)
    return None


def _enemy_slot(e: Any) -> int | None:
    if hasattr(e, "slot"):
        return int(e.slot)
    return None


def _enemy_hp(e: Any) -> float:
    return float(getattr(e, "hp", 0.0) or 0.0)


@dataclass
class FocusTarget:
    """Selected enemy for the attack phase (player focus / lock-on)."""

    enemy_slot: int | None = None
    enemy_id: str | None = None
    prefer_lowest_hp: bool = True

    def matches(self, enemy: Any) -> bool:
        eid = _enemy_id(enemy)
        if self.enemy_id is not None and eid == self.enemy_id:
            return True
        eslot = _enemy_slot(enemy)
        if self.enemy_slot is not None and eslot is not None and eslot == self.enemy_slot:
            return True
        return False


@dataclass
class TargetLock:
    """Per-servant consecutive-card lock (same servant shares lock until death)."""

    servant_slot: int | None = None
    enemy_slot: int | None = None
    enemy_id: str | None = None

    def clear(self) -> None:
        self.servant_slot = None
        self.enemy_slot = None
        self.enemy_id = None

    def set_from_enemy(self, servant_slot: int, enemy: Any) -> None:
        self.servant_slot = servant_slot
        self.enemy_slot = _enemy_slot(enemy)
        self.enemy_id = _enemy_id(enemy)

    def resolve(self, enemies: Sequence[Any]) -> Any | None:
        if self.enemy_id is not None:
            for e in enemies:
                if _is_alive(e) and _enemy_id(e) == self.enemy_id:
                    return e
        if self.enemy_slot is not None:
            for e in enemies:
                if _is_alive(e) and _enemy_slot(e) == self.enemy_slot:
                    return e
        return None


def living(enemies: Sequence[Any]) -> list[Any]:
    return [e for e in enemies if _is_alive(e)]


def pick_default_target(
    enemies: Sequence[Any],
    *,
    prefer_lowest_hp: bool = True,
) -> Any | None:
    alive = living(enemies)
    if not alive:
        return None
    if prefer_lowest_hp:
        return min(alive, key=lambda e: (_enemy_hp(e), _enemy_slot(e) or 0))
    return min(alive, key=lambda e: (_enemy_slot(e) if _enemy_slot(e) is not None else 999))


def retarget_after_death(
    enemies: Sequence[Any],
    focus: FocusTarget | None = None,
    *,
    prefer_lowest_hp: bool | None = None,
) -> Any | None:
    """Choose next living enemy after focus dies."""
    prefer = (
        prefer_lowest_hp
        if prefer_lowest_hp is not None
        else (focus.prefer_lowest_hp if focus else True)
    )
    return pick_default_target(enemies, prefer_lowest_hp=prefer)


def resolve_st_target(
    enemies: Sequence[Any],
    focus: FocusTarget | None,
    card_owner_slot: int,
    previous_lock: TargetLock | None,
) -> tuple[Any | None, TargetLock]:
    """Resolve single-target for one card in the attack chain.

    Rules:
    - One focus enemy for the attack chain.
    - All ST attacks hit focus until dead; then retarget to next living
      (prefer lowest HP or original order via FocusTarget.prefer_lowest_hp).
    - Same-servant consecutive cards share the same lock_target; do not
      re-pick mid-servant until target dies.
    """
    lock = previous_lock or TargetLock()
    alive = living(enemies)
    if not alive:
        lock.clear()
        return None, lock

    if lock.servant_slot is not None and lock.servant_slot == card_owner_slot:
        locked = lock.resolve(alive)
        if locked is not None:
            return locked, lock
        nxt = retarget_after_death(alive, focus)
        if nxt is None:
            lock.clear()
            return None, lock
        lock.set_from_enemy(card_owner_slot, nxt)
        return nxt, lock

    target: Any | None = None
    if focus is not None:
        for e in alive:
            if focus.matches(e):
                target = e
                break
    if target is None:
        if focus is not None and (
            focus.enemy_slot is not None or focus.enemy_id is not None
        ):
            target = retarget_after_death(alive, focus)
        else:
            target = pick_default_target(
                alive,
                prefer_lowest_hp=focus.prefer_lowest_hp if focus else True,
            )

    if target is None:
        lock.clear()
        return None, lock

    lock.set_from_enemy(card_owner_slot, target)
    return target, lock


def resolve_aoe_targets(enemies: Sequence[Any]) -> list[Any]:
    """All living enemies (AoE NP / multi-target)."""
    return living(enemies)


def ensure_focus(
    enemies: Sequence[Any],
    focus: FocusTarget | None,
) -> FocusTarget:
    """If focus is None or points to a dead enemy, bind to a default living one."""
    alive = living(enemies)
    if not alive:
        return focus or FocusTarget()
    f = focus or FocusTarget()
    for e in alive:
        if f.matches(e):
            return f
    nxt = retarget_after_death(alive, f)
    if nxt is None:
        return f
    return FocusTarget(
        enemy_slot=_enemy_slot(nxt),
        enemy_id=_enemy_id(nxt),
        prefer_lowest_hp=f.prefer_lowest_hp,
    )


__all__ = [
    "FocusTarget",
    "TargetLock",
    "ensure_focus",
    "living",
    "pick_default_target",
    "resolve_aoe_targets",
    "resolve_st_target",
    "retarget_after_death",
]
