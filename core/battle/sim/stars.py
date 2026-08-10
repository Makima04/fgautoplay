"""Critical star generation, distribution, and crit rate.

Crit rate formula (community / Atlas-aligned)::

    CRITICAL_RATE_PER_STAR = 100  # milli from NiceConstant
    # Equivalent form used here:
    #   crit_rate = min(1.0, assigned_stars * star_weight / 1000)
    #
    # With weight=100 and 10 stars on one servant → 10*100/1000 = 1.0 (100%).
    # Same as: stars * (CRITICAL_RATE_PER_STAR/1000) * (weight/100)
    #        = stars * 0.1 * (weight/100).

Stars are cleared after crit resolution at the start of the attack phase
(call :func:`clear_stars_after_crit_resolution`).
"""

from __future__ import annotations

import math
import random
from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.formulas import CombatConstants, StarGenInput, calc_star_gen_hit

# ServantActor from party or state (duck-typed for absorb / slot)


# NiceConstant CRITICAL_RATE_PER_STAR = 100 → 100/1000 = 0.1 per star at weight 100
CRITICAL_RATE_PER_STAR_MILLI = 100
STAR_POOL_MAX = 99.0


@dataclass
class StarGenResult:
    """Stars produced by one card / multi-hit sequence."""

    expected: float
    actual: float
    per_hit: list[float] = field(default_factory=list)


def generate_stars_from_hits(
    *,
    star_gen_rate: float,
    card: str,
    card_position: int,
    first_card: str,
    card_mod: float = 0.0,
    star_gen_mod: float = 0.0,
    enemy_star_mod: float = 0.0,
    is_critical: bool = False,
    overkill_flags: Sequence[bool] | None = None,
    hit_count: int = 1,
    mode: str = "expected",
    rng: random.Random | None = None,
    const: CombatConstants | None = None,
) -> StarGenResult:
    """Generate stars for multi-hit attack.

    Args:
        mode: ``"expected"`` uses formula expectation as actual;
              ``"rng"`` Bernoulli-round each hit expectation into integer stars.
        overkill_flags: per-hit overkill; length may differ from hit_count
            (missing → False).
    """
    const = const or CombatConstants()
    n = max(1, int(hit_count))
    flags = list(overkill_flags or [])
    while len(flags) < n:
        flags.append(False)

    per_hit: list[float] = []
    for i in range(n):
        exp = calc_star_gen_hit(
            StarGenInput(
                star_gen_rate=star_gen_rate,
                card=card,  # type: ignore[arg-type]
                card_position=card_position,
                first_card=first_card,  # type: ignore[arg-type]
                card_mod=card_mod,
                star_gen_mod=star_gen_mod,
                enemy_star_mod=enemy_star_mod,
                is_critical=is_critical,
                is_overkill=bool(flags[i]),
            ),
            const,
        )
        per_hit.append(exp)

    expected = sum(per_hit)
    if mode == "expected":
        return StarGenResult(expected=expected, actual=expected, per_hit=per_hit)

    # rng mode: treat each hit expectation as mean; sample Poisson-ish via
    # floor + fractional Bernoulli (simple FGO-like drop model)
    r = rng or random.Random()
    actual = 0.0
    sampled: list[float] = []
    for exp in per_hit:
        whole = math.floor(exp)
        frac = exp - whole
        got = float(whole + (1 if r.random() < frac else 0))
        sampled.append(got)
        actual += got
    return StarGenResult(expected=expected, actual=actual, per_hit=sampled)


def distribute_stars(
    total_stars: float,
    servants: Sequence[Any],
    *,
    use_effective_absorb: bool = True,
) -> dict[int, float]:
    """Distribute pool stars to frontline by starAbsorb weights.

    Returns mapping slot → assigned star count (float; floor later for rates if needed).
    Also writes ``servant.assigned_stars`` when the attribute exists.
    """
    alive = [s for s in servants if s is not None and getattr(s, "is_alive", True)]
    for s in servants:
        if s is not None and hasattr(s, "assigned_stars"):
            s.assigned_stars = 0.0
    if not alive or total_stars <= 0:
        return {int(getattr(s, "slot", i)): 0.0 for i, s in enumerate(alive)}

    weights: list[float] = []
    for s in alive:
        if use_effective_absorb and hasattr(s, "effective_star_absorb"):
            w = max(0.0, float(s.effective_star_absorb()))
        else:
            w = max(0.0, float(getattr(s, "star_absorb", 100.0) or 100.0))
        weights.append(w if w > 0 else 0.01)

    total_w = sum(weights) or 1.0
    pool = min(STAR_POOL_MAX, max(0.0, float(total_stars)))
    result: dict[int, float] = {}
    for s, w in zip(alive, weights):
        share = pool * (w / total_w)
        if hasattr(s, "assigned_stars"):
            s.assigned_stars = share
        result[int(getattr(s, "slot", 0))] = share
    return result


def crit_rate_for_servant(
    stars_on_svt: float,
    star_absorb: float,
    *,
    critical_rate_per_star_milli: int = CRITICAL_RATE_PER_STAR_MILLI,
) -> float:
    """Critical chance in [0, 1].

    Documented choice::

        rate = min(1.0, stars * star_absorb / 1000)

    which equals::

        stars * (CRITICAL_RATE_PER_STAR/1000) * (star_absorb/100)
        # when CRITICAL_RATE_PER_STAR=100
    """
    # Explicit use of constant for documentation parity
    per_star = critical_rate_per_star_milli / 1000.0  # 0.1
    rate = float(stars_on_svt) * per_star * (float(star_absorb) / 100.0)
    return max(0.0, min(1.0, rate))


def roll_crit(
    stars_on_svt: float,
    star_absorb: float,
    *,
    rng: random.Random | None = None,
    deterministic_threshold: float | None = None,
) -> bool:
    """Roll crit. If deterministic_threshold is set, crit iff rate >= threshold."""
    rate = crit_rate_for_servant(stars_on_svt, star_absorb)
    if deterministic_threshold is not None:
        return rate >= deterministic_threshold
    r = rng or random.Random()
    return r.random() < rate


def clear_stars_after_crit_resolution(
    party_stars_holder: AnyStars | float | None = None,
    servants: Sequence[Any] | None = None,
) -> float:
    """After crit rolls for the command phase, all stars are consumed.

    Returns previous pool value. Accepts an object with ``.stars`` / ``clear_stars``,
    or ignores pool if only clearing assigned_stars on servants.
    """
    prev = 0.0
    if party_stars_holder is not None:
        if hasattr(party_stars_holder, "stars"):
            prev = float(getattr(party_stars_holder, "stars", 0.0))
            if hasattr(party_stars_holder, "clear_stars"):
                party_stars_holder.clear_stars()
            else:
                setattr(party_stars_holder, "stars", 0.0)
        elif isinstance(party_stars_holder, (int, float)):
            prev = float(party_stars_holder)
    if servants:
        for s in servants:
            if s is not None:
                s.assigned_stars = 0.0
    return prev


# Typing helper without importing PartyState cycle issues
class AnyStars:
    stars: float

    def clear_stars(self) -> None: ...


def allocate_and_roll_crits(
    total_stars: float,
    servants: Sequence[Any],
    *,
    rng: random.Random | None = None,
    clear_pool: bool = True,
    party: AnyStars | None = None,
) -> dict[int, bool]:
    """Distribute stars, return slot→will_crit for this attack phase.

    Call once at start of card selection / attack phase; NP never uses this
    result (caller forces is_critical=False for NPs).
    """
    dist = distribute_stars(total_stars, servants)
    result: dict[int, bool] = {}
    for s in servants:
        if s is None or not getattr(s, "is_alive", True):
            continue
        slot = int(getattr(s, "slot", 0))
        stars = dist.get(slot, float(getattr(s, "assigned_stars", 0.0) or 0.0))
        if hasattr(s, "effective_star_absorb"):
            weight = float(s.effective_star_absorb())
        else:
            weight = float(getattr(s, "star_absorb", 100.0) or 100.0)
        result[slot] = roll_crit(stars, weight, rng=rng)
    if clear_pool and party is not None:
        clear_stars_after_crit_resolution(party, servants=None)
        for s in servants:
            if s is not None and hasattr(s, "assigned_stars"):
                s.assigned_stars = 0.0
    elif clear_pool:
        for s in servants:
            if s is not None and hasattr(s, "assigned_stars"):
                s.assigned_stars = 0.0
    return result


def allocate_stars(
    total_stars: float,
    servants: Sequence[Any],
    *,
    stars_for_full_crit: float | None = None,
) -> dict[int, float]:
    """Weighted star share → per-slot crit rate in [0, 1].

    Primary formula (community)::

        assigned = pool * weight / sum(weights)
        rate = min(1.0, assigned * weight / 1000)

    If ``stars_for_full_crit`` is set, also clamp via ``assigned / stars_for_full_crit``
    and take the max of the two models (engine-compat heuristic).
    """
    alive = [s for s in servants if s is not None and getattr(s, "is_alive", True)]
    if not alive or total_stars <= 0:
        return {int(getattr(s, "slot", i)): 0.0 for i, s in enumerate(alive)}

    weights: list[float] = []
    for s in alive:
        if hasattr(s, "effective_star_absorb"):
            w = float(s.effective_star_absorb())
        else:
            w = float(getattr(s, "star_absorb", 100.0) or 100.0)
        weights.append(max(0.01, w))

    total_w = sum(weights) or 1.0
    pool = min(STAR_POOL_MAX, max(0.0, float(total_stars)))
    rates: dict[int, float] = {}
    for s, w in zip(alive, weights):
        slot = int(getattr(s, "slot", 0))
        assigned = pool * (w / total_w)
        if hasattr(s, "assigned_stars"):
            s.assigned_stars = assigned
        rate = crit_rate_for_servant(assigned, w)
        if stars_for_full_crit is not None and stars_for_full_crit > 0:
            rate = max(rate, min(1.0, assigned / float(stars_for_full_crit)))
        rates[slot] = max(0.0, min(1.0, rate))
    return rates


def clear_stars_after_chain(
    stars: float,
    *,
    retain_fraction: float = 0.0,
) -> float:
    """After attack chain: consume stars, optionally retain a fraction (MVP bleed)."""
    return max(0.0, min(STAR_POOL_MAX, float(stars) * max(0.0, float(retain_fraction))))


__all__ = [
    "CRITICAL_RATE_PER_STAR_MILLI",
    "STAR_POOL_MAX",
    "StarGenResult",
    "allocate_and_roll_crits",
    "allocate_stars",
    "clear_stars_after_chain",
    "clear_stars_after_crit_resolution",
    "crit_rate_for_servant",
    "distribute_stars",
    "generate_stars_from_hits",
    "roll_crit",
]
