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
    """同从者连续指令卡的目标锁。

    连续同一从者时：整段共锁一只怪；目标死亡后 **不换目标**（后续卡继续
    砸同一只 → overkill / 空挥），直到换从者才重新选活怪。
    """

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

    def resolve(self, enemies: Sequence[Any], *, living_only: bool = True) -> Any | None:
        """按 id/slot 找回锁定目标。

        living_only=True：仅存活（换从者/焦点解析用）。
        living_only=False：含尸体（同从者连卡 overkill）。
        """
        if self.enemy_id is not None:
            for e in enemies:
                if _enemy_id(e) == self.enemy_id:
                    if living_only and not _is_alive(e):
                        continue
                    return e
        if self.enemy_slot is not None:
            for e in enemies:
                if _enemy_slot(e) == self.enemy_slot:
                    if living_only and not _is_alive(e):
                        continue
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
    """解析攻击链中一张 ST 指令卡的目标。

    规则（与实机「同从者连卡共锁」对齐）::

      1. **同从者连续卡**：共享 TargetLock；目标存活则一直打它；
         目标已死则 **仍锁尸体 overkill**，不在中途换下一只怪。
         （因此 222 清低血群时通常只有 1 次有效斩杀。）
      2. **换从者**：解除「连续同从者」共锁，在 **存活** 敌人中按焦点重选。
      3. 焦点仍存活时，新从者优先打焦点；焦点已死则 retarget 下一存活。
      4. 场上已无存活且非同从者 overkill 路径 → 无目标。
    """
    lock = previous_lock or TargetLock()
    alive = living(enemies)

    # --- 同从者连续：共锁一只（含尸体 overkill）---
    if lock.servant_slot is not None and lock.servant_slot == card_owner_slot:
        locked_live = lock.resolve(enemies, living_only=True)
        if locked_live is not None:
            return locked_live, lock
        # 已死：继续砸同一只，不换目标
        locked_dead = lock.resolve(enemies, living_only=False)
        if locked_dead is not None:
            return locked_dead, lock
        # 锁丢了（异常）才在存活里补锁
        if not alive:
            lock.clear()
            return None, lock
        nxt = retarget_after_death(alive, focus)
        if nxt is None:
            lock.clear()
            return None, lock
        lock.set_from_enemy(card_owner_slot, nxt)
        return nxt, lock

    # --- 换从者 / 首卡：只在存活中选 ---
    if not alive:
        lock.clear()
        return None, lock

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
            # 焦点已死 → 下一存活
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
