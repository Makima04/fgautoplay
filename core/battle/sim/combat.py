"""Resolve player attack sequences (up to 3 cards + Brave Extra)."""

from __future__ import annotations

import random
from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.formulas import (
    CombatConstants,
    DamageInput,
    NpGainInput,
    calc_damage,
    calc_np_gain_hit,
)
from core.battle.sim.buffs import merge_damage_mods
from core.battle.sim.party import EnemyActor, PartyState, ServantActor
from core.battle.sim.stars import (
    allocate_and_roll_crits,
    generate_stars_from_hits,
)
from core.battle.sim.targeting import (
    FocusTarget,
    TargetLock,
    ensure_focus,
    resolve_aoe_targets,
    resolve_st_target,
)


@dataclass
class AttackCard:
    """One card in the ordered attack chain (command card or NP)."""

    servant_slot: int
    color: str = "buster"
    is_np: bool = False
    is_aoe: bool = False  # NP AoE; ignored for normal cards
    servant_id: str = ""
    # Optional forced crit (None = use star allocation)
    force_crit: bool | None = None


@dataclass
class HitRecord:
    damage: float
    overkill: bool
    blocked: bool = False


@dataclass
class CardAttackResult:
    card: AttackCard
    position: int
    attacker_name: str
    is_critical: bool
    is_miss: bool
    total_damage: float
    np_gain: float
    stars_gained: float
    targets: list[str] = field(default_factory=list)
    hits: list[HitRecord] = field(default_factory=list)
    log: str = ""


@dataclass
class AttackSequenceResult:
    cards: list[CardAttackResult] = field(default_factory=list)
    first_card: str = "buster"
    buster_chain: bool = False
    brave: bool = False
    extra: CardAttackResult | None = None
    stars_after: float = 0.0
    log: list[str] = field(default_factory=list)


def _hit_ratios(hits: list[int]) -> list[float]:
    """Normalize hit distribution to fractions summing to 1.0."""
    if not hits:
        return [1.0]
    total = float(sum(hits)) or 100.0
    return [h / total for h in hits]


def _np_super_effective(
    attacker: Any,
    defender: Any,
    *,
    is_np: bool,
) -> tuple[bool, float]:
    """Return (is_super_effective, modifier) for NP trait special."""
    if not is_np:
        return False, 1.0
    traits = list(getattr(attacker, "np_trait_special", None) or [])
    if not traits:
        return False, 1.0
    mod = float(getattr(attacker, "np_se_modifier", 1.5) or 1.5)
    def_traits = {str(t).lower() for t in (getattr(defender, "traits", None) or [])}
    for t in traits:
        tl = str(t).lower()
        if tl in def_traits:
            return True, mod
        if hasattr(defender, "has_trait") and defender.has_trait(t):
            return True, mod
        # substring match (trait names vs ids)
        if any(tl in dt or dt in tl for dt in def_traits if tl and dt):
            return True, mod
    return False, 1.0


def _check_hit(
    attacker: ServantActor,
    defender: EnemyActor | ServantActor,
) -> tuple[bool, str]:
    """Return (hit_success, reason)."""
    # Evade: miss unless sure hit
    if defender.buffs.has_evade() and not attacker.buffs.has_sure_hit():
        defender.buffs.consume_times_on_hit(blocked_by_evade=True)
        return False, "evade"
    # Invincible: block damage unless ignore invincible
    if defender.buffs.has_invincible() and not attacker.buffs.has_ignore_invincible():
        defender.buffs.consume_times_on_hit(blocked_by_invincible=True)
        return False, "invincible"
    return True, "ok"


def _split_damage_hits(
    total: float,
    ratios: list[float],
) -> list[float]:
    if not ratios:
        return [total]
    return [total * r for r in ratios]


def resolve_single_target_card(
    *,
    attacker: ServantActor,
    defender: EnemyActor,
    card: AttackCard,
    position: int,
    first_card: str,
    buster_chain: bool,
    is_brave_extra: bool,
    is_critical: bool,
    const: CombatConstants,
    random_mod: float | None = 1.0,
    star_mode: str = "expected",
    rng: random.Random | None = None,
) -> CardAttackResult:
    """Resolve one ST card / Extra against one defender."""
    color = (card.color or "buster").lower()
    is_np = bool(card.is_np)
    if is_np:
        is_critical = False

    hit_ok, reason = _check_hit(attacker, defender)
    if not hit_ok:
        return CardAttackResult(
            card=card,
            position=position,
            attacker_name=attacker.name,
            is_critical=is_critical,
            is_miss=True,
            total_damage=0.0,
            np_gain=0.0,
            stars_gained=0.0,
            targets=[defender.name],
            log=f"  atk pos{position} {attacker.name} [{color}] MISS ({reason}) vs {defender.name}",
        )

    atk_mods = attacker.buffs.damage_mods(color)
    # Trait power
    atk_mods.power_mod += attacker.buffs.power_mod_for_traits(
        attacker.traits, defender.traits
    )
    def_mods = defender.buffs.damage_mods(color)
    merged = merge_damage_mods(atk_mods, def_mods)

    is_se, se_mod = _np_super_effective(attacker, defender, is_np=is_np)

    pos = 3 if is_brave_extra else max(1, min(3, position))
    inp = DamageInput(
        servant_atk=attacker.atk,
        np_multiplier=attacker.np_multiplier if is_np else 1.0,
        card=color if not is_brave_extra else "extra",  # type: ignore[arg-type]
        card_position=pos,
        first_card=first_card,  # type: ignore[arg-type]
        attacker_class=attacker.class_name,
        defender_class=defender.class_name,
        attacker_attribute=attacker.attribute,
        defender_attribute=defender.attribute,
        is_critical=is_critical,
        is_np=is_np,
        is_brave_extra=is_brave_extra,
        is_super_effective=is_se,
        super_effective_modifier=se_mod if is_se else 1.0,
        card_mod=merged.card_mod,
        atk_mod=merged.atk_mod,
        def_mod=merged.def_mod,
        power_mod=merged.power_mod,
        crit_damage_mod=merged.crit_damage_mod,
        np_damage_mod=merged.np_damage_mod,
        special_def_mod=merged.special_def_mod,
        dmg_plus_add=merged.dmg_plus_add,
        buster_chain=buster_chain and color == "buster" and not is_np,
        random_mod=random_mod,
    )
    total_dmg = calc_damage(inp, const).damage

    hits_dist = attacker.hits_for(
        "extra" if is_brave_extra else color, is_np=is_np
    )
    ratios = _hit_ratios(hits_dist)
    per_hit_dmg = _split_damage_hits(total_dmg, ratios)

    hit_records: list[HitRecord] = []
    overkill_flags: list[bool] = []
    running_hp = defender.hp
    dealt_total = 0.0
    break_notes: list[str] = []
    for dmg_h in per_hit_dmg:
        ok = running_hp <= 0
        overkill_flags.append(ok)
        if running_hp > 0:
            applied = defender.take_damage(dmg_h)
            dealt_total += applied
            running_hp = defender.hp
            # Surface multi-bar break events
            elog = getattr(defender, "event_log", None)
            if elog:
                break_notes.extend(elog)
                elog.clear()
        else:
            # overkill: damage already conceptually applied for NP/star, HP stays 0
            applied = 0.0
        hit_records.append(HitRecord(damage=dmg_h, overkill=ok, blocked=False))

    # NP gain
    np_gain_total = 0.0
    if not is_np:
        for ok in overkill_flags:
            np_gain_total += calc_np_gain_hit(
                NpGainInput(
                    np_gain_rate=attacker.np_gain_rate_for(color, is_np=False),
                    card=color,  # type: ignore[arg-type]
                    card_position=pos,
                    first_card=first_card,  # type: ignore[arg-type]
                    enemy_server_mod=defender.server_mod_td,
                    card_mod=attacker.buffs.card_mod_for(color),
                    np_gain_mod=attacker.buffs.damage_mods(color).np_gain_mod,
                    is_critical=is_critical,
                    is_overkill=ok,
                ),
                const,
            )
        attacker.charge_np(np_gain_total)
    else:
        attacker.spend_np(100.0)

    # Stars
    star_res = generate_stars_from_hits(
        star_gen_rate=attacker.star_gen,
        card="extra" if is_brave_extra else color,
        card_position=pos,
        first_card=first_card,
        card_mod=attacker.buffs.card_mod_for(color),
        star_gen_mod=attacker.buffs.damage_mods(color).star_gen_mod,
        enemy_star_mod=defender.server_mod_star,
        is_critical=is_critical,
        overkill_flags=overkill_flags,
        hit_count=len(ratios),
        mode=star_mode,
        rng=rng,
        const=const,
    )

    tag = "NP" if is_np else ("extra" if is_brave_extra else color)
    crit_s = " CRIT" if is_critical else ""
    se_s = " SE" if is_se else ""
    log = (
        f"  atk pos{position} {attacker.name} [{tag}]{crit_s}{se_s} -> {defender.name}: "
        f"{dealt_total:.0f} dmg (hp {defender.hp:.0f}/{defender.max_hp:.0f}) "
        f"NP={attacker.np_gauge:.1f} stars+={star_res.actual:.2f}"
    )
    if break_notes:
        log += " | " + "; ".join(break_notes)
    return CardAttackResult(
        card=card,
        position=position,
        attacker_name=attacker.name,
        is_critical=is_critical,
        is_miss=False,
        total_damage=dealt_total,
        np_gain=np_gain_total,
        stars_gained=star_res.actual,
        targets=[defender.name],
        hits=hit_records,
        log=log,
    )


def resolve_aoe_np(
    *,
    attacker: ServantActor,
    enemies: Sequence[EnemyActor],
    card: AttackCard,
    position: int,
    first_card: str,
    const: CombatConstants,
    random_mod: float | None = 1.0,
    star_mode: str = "expected",
    rng: random.Random | None = None,
) -> CardAttackResult:
    """AoE NP: full damage formula per living enemy; NP spent once."""
    targets = resolve_aoe_targets(enemies)
    if not targets:
        return CardAttackResult(
            card=card,
            position=position,
            attacker_name=attacker.name,
            is_critical=False,
            is_miss=True,
            total_damage=0.0,
            np_gain=0.0,
            stars_gained=0.0,
            log=f"  NP AoE {attacker.name}: no targets",
        )

    total_dealt = 0.0
    total_stars = 0.0
    names: list[str] = []
    hit_records: list[HitRecord] = []
    color = (card.color or attacker.np_card or "buster").lower()

    for defender in targets:
        # Nested ST-style resolve without spending NP each time
        sub_card = AttackCard(
            servant_slot=card.servant_slot,
            color=color,
            is_np=True,
            is_aoe=True,
            servant_id=card.servant_id,
        )
        # Manually compute without spend — temporarily is_np path spends; fix below
        # Use internal path: call damage only
        hit_ok, reason = _check_hit(attacker, defender)
        if not hit_ok:
            names.append(f"{defender.name}(miss:{reason})")
            continue

        atk_mods = attacker.buffs.damage_mods(color)
        atk_mods.power_mod += attacker.buffs.power_mod_for_traits(
            attacker.traits, defender.traits
        )
        def_mods = defender.buffs.damage_mods(color)
        merged = merge_damage_mods(atk_mods, def_mods)
        is_se, se_mod = _np_super_effective(attacker, defender, is_np=True)
        inp = DamageInput(
            servant_atk=attacker.atk,
            np_multiplier=attacker.np_multiplier,
            card=color,  # type: ignore[arg-type]
            card_position=max(1, min(3, position)),
            first_card=first_card,  # type: ignore[arg-type]
            attacker_class=attacker.class_name,
            defender_class=defender.class_name,
            attacker_attribute=attacker.attribute,
            defender_attribute=defender.attribute,
            is_critical=False,
            is_np=True,
            is_super_effective=is_se,
            super_effective_modifier=se_mod if is_se else 1.0,
            card_mod=merged.card_mod,
            atk_mod=merged.atk_mod,
            def_mod=merged.def_mod,
            power_mod=merged.power_mod,
            np_damage_mod=merged.np_damage_mod,
            special_def_mod=merged.special_def_mod,
            dmg_plus_add=merged.dmg_plus_add,
            random_mod=random_mod,
        )
        total_dmg = calc_damage(inp, const).damage
        ratios = _hit_ratios(attacker.hits_for(color, is_np=True))
        per_hit = _split_damage_hits(total_dmg, ratios)
        running = defender.hp
        ok_flags: list[bool] = []
        dealt = 0.0
        for dmg_h in per_hit:
            ok_flags.append(running <= 0)
            if running > 0:
                dealt += defender.take_damage(dmg_h)
                running = defender.hp
            hit_records.append(HitRecord(damage=dmg_h, overkill=running <= 0))
        total_dealt += dealt
        names.append(defender.name)

        star_res = generate_stars_from_hits(
            star_gen_rate=attacker.star_gen,
            card=color,
            card_position=max(1, min(3, position)),
            first_card=first_card,
            card_mod=attacker.buffs.card_mod_for(color),
            star_gen_mod=attacker.buffs.damage_mods(color).star_gen_mod,
            enemy_star_mod=defender.server_mod_star,
            is_critical=False,
            overkill_flags=ok_flags,
            hit_count=len(ratios),
            mode=star_mode,
            rng=rng,
            const=const,
        )
        total_stars += star_res.actual

    attacker.spend_np(100.0)
    log = (
        f"  atk pos{position} {attacker.name} [NP-AoE] -> {', '.join(names)}: "
        f"{total_dealt:.0f} dmg stars+={total_stars:.2f} NP={attacker.np_gauge:.1f}"
    )
    return CardAttackResult(
        card=card,
        position=position,
        attacker_name=attacker.name,
        is_critical=False,
        is_miss=total_dealt <= 0 and not names,
        total_damage=total_dealt,
        np_gain=0.0,
        stars_gained=total_stars,
        targets=names,
        hits=hit_records,
        log=log,
    )


def resolve_attack_sequence(
    party: PartyState,
    enemies: list[EnemyActor],
    cards: Sequence[AttackCard],
    *,
    focus: FocusTarget | None = None,
    const: CombatConstants | None = None,
    random_mod: float | None = 1.0,
    star_mode: str = "expected",
    rng: random.Random | None = None,
    crit_map: dict[int, bool] | None = None,
    pre_clear_stars: bool = True,
) -> AttackSequenceResult:
    """Resolve ordered list of up to 3 cards (+ Brave Extra).

    Stars are distributed and crits rolled at start (unless crit_map given);
    star pool cleared after crit resolution.
    """
    const = const or CombatConstants.from_data()
    rng = rng or random.Random()
    result = AttackSequenceResult()
    ordered = list(cards)[:3]
    if not ordered:
        result.stars_after = party.stars
        return result

    first = (ordered[0].color or "buster").lower()
    result.first_card = first
    result.buster_chain = len(ordered) == 3 and all(
        (c.color or "").lower() == "buster" and not c.is_np for c in ordered
    )
    slots = [c.servant_slot for c in ordered]
    result.brave = (
        len(slots) == 3
        and len(set(slots)) == 1
        and not any(c.is_np for c in ordered)
    )

    # Crit allocation from stars
    if crit_map is None:
        crit_map = allocate_and_roll_crits(
            party.stars,
            party.alive_frontline(),
            rng=rng,
            clear_pool=pre_clear_stars,
            party=party if pre_clear_stars else None,
        )
    elif pre_clear_stars:
        party.clear_stars()

    focus = ensure_focus(enemies, focus)
    lock = TargetLock()

    for pos, card in enumerate(ordered, start=1):
        if not any(e.is_alive for e in enemies):
            break
        attacker = party.get(card.servant_slot)
        if attacker is None or not attacker.is_alive:
            continue

        is_crit = False
        if card.force_crit is not None:
            is_crit = card.force_crit and not card.is_np
        else:
            is_crit = bool(crit_map.get(card.servant_slot, False)) and not card.is_np

        # AoE NP
        if card.is_np and (card.is_aoe or attacker.np_is_aoe):
            car = resolve_aoe_np(
                attacker=attacker,
                enemies=enemies,
                card=card,
                position=pos,
                first_card=first,
                const=const,
                random_mod=random_mod,
                star_mode=star_mode,
                rng=rng,
            )
            party.add_stars(car.stars_gained)
            result.cards.append(car)
            result.log.append(car.log)
            lock = TargetLock()  # AoE doesn't keep ST lock meaningfully
            continue

        target, lock = resolve_st_target(
            enemies, focus, card.servant_slot, lock
        )
        if target is None:
            break

        car = resolve_single_target_card(
            attacker=attacker,
            defender=target,
            card=card,
            position=pos,
            first_card=first,
            buster_chain=result.buster_chain,
            is_brave_extra=False,
            is_critical=is_crit,
            const=const,
            random_mod=random_mod,
            star_mode=star_mode,
            rng=rng,
        )
        party.add_stars(car.stars_gained)
        result.cards.append(car)
        result.log.append(car.log)

        # If target died mid-chain, next resolve_st_target retargets
        if not target.is_alive:
            focus = ensure_focus(enemies, focus)

    # Brave Extra
    if result.brave and any(e.is_alive for e in enemies):
        attacker = party.get(slots[0])
        if attacker is not None and attacker.is_alive:
            target, lock = resolve_st_target(enemies, focus, slots[0], lock)
            if target is not None:
                extra_card = AttackCard(
                    servant_slot=slots[0],
                    color="extra",
                    is_np=False,
                    servant_id=ordered[0].servant_id,
                )
                # Extra can crit in game; use same servant crit map
                is_crit = bool(crit_map.get(slots[0], False))
                car = resolve_single_target_card(
                    attacker=attacker,
                    defender=target,
                    card=extra_card,
                    position=4,
                    first_card=first,
                    buster_chain=False,
                    is_brave_extra=True,
                    is_critical=is_crit,
                    const=const,
                    random_mod=random_mod,
                    star_mode=star_mode,
                    rng=rng,
                )
                party.add_stars(car.stars_gained)
                result.extra = car
                result.log.append(car.log)

    result.stars_after = party.stars
    return result


# ---------------------------------------------------------------------------
# BattleState bridge (engine / planner integration)
# ---------------------------------------------------------------------------


def _buff_sum_mods(buffs: Any, color: str) -> dict[str, float]:
    """Support both sim.ActorBuffs and legacy BuffState."""
    if hasattr(buffs, "damage_mods"):
        m = buffs.damage_mods(color)
        return m.as_damage_kwargs() if hasattr(m, "as_damage_kwargs") else {
            "atk_mod": m.atk_mod,
            "def_mod": m.def_mod,
            "card_mod": m.card_mod,
            "np_damage_mod": m.np_damage_mod,
            "crit_damage_mod": m.crit_damage_mod,
            "power_mod": m.power_mod,
            "special_def_mod": getattr(m, "special_def_mod", 0.0),
            "dmg_plus_add": getattr(m, "dmg_plus_add", 0.0),
        }
    if hasattr(buffs, "sum_mods_for_damage"):
        return buffs.sum_mods_for_damage(color)
    return {}


def _np_gain_mod(buffs: Any) -> float:
    if hasattr(buffs, "damage_mods"):
        return buffs.damage_mods("arts").np_gain_mod
    if hasattr(buffs, "np_gain_mod"):
        return float(buffs.np_gain_mod())
    return 0.0


def _star_gen_mod(buffs: Any) -> float:
    if hasattr(buffs, "damage_mods"):
        return buffs.damage_mods("quick").star_gen_mod
    if hasattr(buffs, "star_gen_mod"):
        return float(buffs.star_gen_mod())
    return 0.0


def _card_mod(buffs: Any, color: str) -> float:
    if hasattr(buffs, "card_mod_for"):
        return float(buffs.card_mod_for(color))
    mods = _buff_sum_mods(buffs, color)
    return float(mods.get("card_mod", 0.0))


def _resolve_card_on_state(
    state: Any,
    *,
    attacker: Any,
    defender: Any,
    color: str,
    position: int,
    first_card: str,
    is_np: bool,
    is_critical: bool,
    buster_chain: bool,
    is_brave_extra: bool,
) -> float:
    """Deal one card vs one target on BattleState; update NP/stars. Returns damage dealt."""
    cfg = getattr(state, "config", None)
    random_mod = getattr(cfg, "damage_random", 1.0) if cfg is not None else 1.0
    star_mode = (
        "expected"
        if (cfg is None or getattr(cfg, "use_expected_stars", True))
        else "rng"
    )
    const = getattr(state, "const", None) or CombatConstants.from_data()
    rng = getattr(state, "rng", None)

    # Hit checks (if ActorBuffs API present)
    ab = getattr(attacker, "buffs", None)
    db = getattr(defender, "buffs", None)
    if db is not None and hasattr(db, "has_evade"):
        if db.has_evade() and not (hasattr(ab, "has_sure_hit") and ab.has_sure_hit()):
            db.consume_times_on_hit(blocked_by_evade=True)
            state.append_log(
                f"  atk pos{position} {attacker.name} [{color}] MISS (evade) vs {defender.name}"
            )
            return 0.0
        if db.has_invincible() and not (
            hasattr(ab, "has_ignore_invincible") and ab.has_ignore_invincible()
        ):
            db.consume_times_on_hit(blocked_by_invincible=True)
            state.append_log(
                f"  atk pos{position} {attacker.name} [{color}] BLOCK (invuln) vs {defender.name}"
            )
            return 0.0

    card_color = "extra" if is_brave_extra else color
    mods = _buff_sum_mods(ab, card_color if not is_brave_extra else color)
    def_mods = _buff_sum_mods(db, card_color) if db is not None else {}
    def_mod = float(def_mods.get("def_mod", 0.0))
    special_def = float(def_mods.get("special_def_mod", 0.0))

    is_se, se_mod = _np_super_effective(attacker, defender, is_np=is_np)

    pos = 3 if is_brave_extra else max(1, min(3, position))
    np_mult = float(getattr(attacker, "np_multiplier", 1.0) or 1.0) if is_np else 1.0
    inp = DamageInput(
        servant_atk=float(attacker.atk),
        np_multiplier=np_mult,
        card=card_color,  # type: ignore[arg-type]
        card_position=pos,
        first_card=first_card,  # type: ignore[arg-type]
        attacker_class=str(attacker.class_name),
        defender_class=str(defender.class_name),
        attacker_attribute=str(getattr(attacker, "attribute", "man")),
        defender_attribute=str(getattr(defender, "attribute", "man")),
        is_critical=is_critical and not is_np,
        is_np=is_np,
        is_brave_extra=is_brave_extra,
        is_super_effective=is_se,
        super_effective_modifier=se_mod if is_se else 1.0,
        card_mod=float(mods.get("card_mod", 0.0)),
        atk_mod=float(mods.get("atk_mod", 0.0)),
        def_mod=def_mod,
        power_mod=float(mods.get("power_mod", 0.0)),
        crit_damage_mod=float(mods.get("crit_damage_mod", 0.0)),
        np_damage_mod=float(mods.get("np_damage_mod", 0.0)),
        special_def_mod=special_def,
        dmg_plus_add=float(mods.get("dmg_plus_add", 0.0)),
        buster_chain=buster_chain and color == "buster" and not is_np,
        random_mod=random_mod,
    )
    total_dmg = calc_damage(inp, const).damage
    hits = attacker.hits_for(card_color, is_np=is_np)
    hit_count = max(1, len(hits))
    ratios = _hit_ratios(list(hits) if hits else [100])
    per_hit = _split_damage_hits(total_dmg, ratios)

    running_hp = float(defender.hp)
    overkill_flags: list[bool] = []
    dealt_total = 0.0
    for dmg_h in per_hit:
        overkill_flags.append(running_hp <= 0)
        if running_hp > 0:
            dealt_total += float(defender.take_damage(dmg_h))
            running_hp = float(defender.hp)

    np_gain_total = 0.0
    if is_np:
        if hasattr(attacker, "spend_np"):
            attacker.spend_np(100.0)
        else:
            attacker.np_gauge = max(0.0, float(attacker.np_gauge) - 100.0)
    else:
        for ok in overkill_flags:
            np_gain_total += calc_np_gain_hit(
                NpGainInput(
                    np_gain_rate=attacker.np_gain_rate_for(color, is_np=False),
                    card=color,  # type: ignore[arg-type]
                    card_position=pos,
                    first_card=first_card,  # type: ignore[arg-type]
                    enemy_server_mod=float(getattr(defender, "server_mod_td", 1.0) or 1.0),
                    card_mod=_card_mod(ab, color),
                    np_gain_mod=_np_gain_mod(ab),
                    is_critical=is_critical,
                    is_overkill=ok,
                ),
                const,
            )
        attacker.charge_np(np_gain_total)

    star_res = generate_stars_from_hits(
        star_gen_rate=float(getattr(attacker, "star_gen", 0.1) or 0.1),
        card=card_color,
        card_position=pos,
        first_card=first_card,
        card_mod=_card_mod(ab, color),
        star_gen_mod=_star_gen_mod(ab),
        enemy_star_mod=float(getattr(defender, "server_mod_star", 0.0) or 0.0),
        is_critical=is_critical and not is_np,
        overkill_flags=overkill_flags,
        hit_count=hit_count,
        mode=star_mode,
        rng=rng,
        const=const,
    )
    state.stars = min(99.0, float(state.stars) + star_res.actual)

    tag = "NP" if is_np else card_color
    crit_s = " CRIT" if (is_critical and not is_np) else ""
    state.append_log(
        f"  atk pos{position} {attacker.name} [{tag}]{crit_s} -> {defender.name}: "
        f"{dealt_total:.0f} dmg (hp {defender.hp:.0f}/{defender.max_hp:.0f}) "
        f"NP={attacker.np_gauge:.1f} stars+={star_res.actual:.2f}"
    )
    return dealt_total


def resolve_chain(state: Any, card_actions: Sequence[Any]) -> None:
    """Resolve ordered CardAction list on ``BattleState`` (engine entrypoint).

    Uses focus_enemy_id, crit_rates, targeting lock rules, Brave Extra, AoE NP.
    """
    if not card_actions:
        return

    cards_raw = []
    for a in card_actions:
        card = getattr(a, "card", a)
        is_np = bool(getattr(a, "is_np", getattr(card, "is_np", False)))
        cards_raw.append((card, is_np))

    first = str(getattr(cards_raw[0][0], "color", "buster") or "buster").lower()
    buster_chain = len(cards_raw) == 3 and all(
        str(getattr(c, "color", "")).lower() == "buster" and not n
        for c, n in cards_raw
    )
    slots = [int(getattr(c, "servant_slot", 0)) for c, _ in cards_raw]
    is_brave = (
        len(slots) == 3
        and len(set(slots)) == 1
        and not any(n for _, n in cards_raw)
    )

    focus_id = getattr(state, "focus_enemy_id", None)
    focus = FocusTarget(enemy_id=focus_id) if focus_id else FocusTarget()
    enemies = list(getattr(state, "current_wave_enemies", []) or [])
    focus = ensure_focus(enemies, focus)
    lock = TargetLock()
    crit_rates: dict[int, float] = dict(getattr(state, "crit_rates", {}) or {})
    rng = getattr(state, "rng", None) or random.Random()

    for pos, (card, is_np) in enumerate(cards_raw, start=1):
        if not any(getattr(e, "is_alive", False) for e in enemies):
            break
        slot = int(getattr(card, "servant_slot", 0))
        attacker = state.party.get(slot)
        if attacker is None or not attacker.is_alive:
            continue

        rate = float(crit_rates.get(slot, 0.0))
        is_crit = (not is_np) and (rng.random() < rate)

        # AoE NP detection
        np_tt = str(getattr(attacker, "np_target_type", "aoe") or "aoe").lower()
        is_aoe = is_np and np_tt in ("aoe", "all", "enemy_all")
        if hasattr(attacker, "np_is_aoe"):
            is_aoe = is_np and bool(attacker.np_is_aoe)

        color = str(getattr(card, "color", "buster") or "buster").lower()
        if is_np:
            color = str(getattr(attacker, "np_card", color) or color).lower()

        if is_aoe:
            targets = resolve_aoe_targets(enemies)
            # Spend NP once after all targets
            total = 0.0
            names: list[str] = []
            # Temporarily resolve without double-spend: set is_np False for NP bar, manual spend
            saved_np = float(attacker.np_gauge)
            for ti, defender in enumerate(targets):
                # Force NP damage path without spending each time
                dmg = _resolve_card_on_state(
                    state,
                    attacker=attacker,
                    defender=defender,
                    color=color,
                    position=pos,
                    first_card=first,
                    is_np=True,
                    is_critical=False,
                    buster_chain=False,
                    is_brave_extra=False,
                )
                # _resolve_card_on_state spends NP each call — restore between
                if ti < len(targets) - 1:
                    attacker.np_gauge = saved_np
                total += dmg
                names.append(defender.name)
            if not targets:
                state.append_log(f"  NP AoE {attacker.name}: no targets")
            lock = TargetLock()
            continue

        target, lock = resolve_st_target(enemies, focus, slot, lock)
        if target is None:
            break
        _resolve_card_on_state(
            state,
            attacker=attacker,
            defender=target,
            color=color,
            position=pos,
            first_card=first,
            is_np=is_np,
            is_critical=is_crit,
            buster_chain=buster_chain,
            is_brave_extra=False,
        )
        if not target.is_alive:
            focus = ensure_focus(enemies, focus)
            if focus.enemy_id:
                state.focus_enemy_id = focus.enemy_id

    if is_brave and any(getattr(e, "is_alive", False) for e in enemies):
        attacker = state.party.get(slots[0])
        if attacker is not None and attacker.is_alive:
            target, lock = resolve_st_target(enemies, focus, slots[0], lock)
            if target is not None:
                rate = float(crit_rates.get(slots[0], 0.0))
                is_crit = rng.random() < rate
                _resolve_card_on_state(
                    state,
                    attacker=attacker,
                    defender=target,
                    color="extra",
                    position=4,
                    first_card=first,
                    is_np=False,
                    is_critical=is_crit,
                    buster_chain=False,
                    is_brave_extra=True,
                )


__all__ = [
    "AttackCard",
    "AttackSequenceResult",
    "CardAttackResult",
    "HitRecord",
    "resolve_aoe_np",
    "resolve_attack_sequence",
    "resolve_chain",
    "resolve_single_target_card",
]

