"""Enemy turn resolution (charge, normal attack, simple NP)."""

from __future__ import annotations

import random
from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.formulas import CombatConstants, DamageInput, calc_damage
from core.battle.sim.buffs import merge_damage_mods
from core.battle.sim.effects import BattleEffectState, apply_effects
from core.battle.sim.party import EnemyActor, PartyState, ServantActor


@dataclass
class EnemyActionResult:
    enemy_name: str
    action: str  # "skip" | "attack" | "np" | "skill"
    targets: list[str] = field(default_factory=list)
    damage: float = 0.0
    log: str = ""


@dataclass
class EnemyTurnResult:
    actions: list[EnemyActionResult] = field(default_factory=list)
    log: list[str] = field(default_factory=list)


def _pick_player_target(
    party: PartyState,
    *,
    prefer_lowest_hp: bool = False,
    rng: random.Random | None = None,
) -> ServantActor | None:
    """Prefer taunt later; default first alive or lowest HP / random."""
    alive = party.alive_frontline()
    if not alive:
        return None
    # Taunt hook: POWER not used; check meta or future TAUNT buff type via has
    taunt = [s for s in alive if s.buffs.has("def") and False]  # placeholder
    _ = taunt
    if prefer_lowest_hp:
        return min(alive, key=lambda s: s.hp)
    # default: first alive (slot order)
    return min(alive, key=lambda s: s.slot)


def _enemy_card_color(turn_index: int) -> str:
    """Rough B/A/Q cycle for enemy normal attacks."""
    cycle = ("buster", "arts", "quick")
    return cycle[turn_index % 3]


def _apply_enemy_damage(
    enemy: Any,
    target: Any,
    *,
    card: str,
    is_np: bool,
    np_multiplier: float,
    const: CombatConstants,
    random_mod: float | None,
) -> float:
    tb = getattr(target, "buffs", None)
    eb = getattr(enemy, "buffs", None)
    # Evade / invincible on player (ActorBuffs API)
    if tb is not None and hasattr(tb, "has_evade"):
        sure = hasattr(eb, "has_sure_hit") and eb.has_sure_hit()
        ign = hasattr(eb, "has_ignore_invincible") and eb.has_ignore_invincible()
        if tb.has_evade() and not sure:
            tb.consume_times_on_hit(blocked_by_evade=True)
            return 0.0
        if tb.has_invincible() and not ign:
            tb.consume_times_on_hit(blocked_by_invincible=True)
            return 0.0

    # Mods: ActorBuffs or legacy BuffState
    atk_mod = def_mod = card_mod = power_mod = np_dmg = special_def = dmg_plus = 0.0
    if eb is not None and hasattr(eb, "damage_mods"):
        am = eb.damage_mods(card)
        atk_mod, card_mod, power_mod = am.atk_mod, am.card_mod, am.power_mod
        np_dmg, dmg_plus = am.np_damage_mod, am.dmg_plus_add
    elif eb is not None and hasattr(eb, "sum_mods_for_damage"):
        m = eb.sum_mods_for_damage(card)
        atk_mod = float(m.get("atk_mod", 0))
        card_mod = float(m.get("card_mod", 0))
        power_mod = float(m.get("power_mod", 0))
        np_dmg = float(m.get("np_damage_mod", 0))
    if tb is not None and hasattr(tb, "damage_mods"):
        dm = tb.damage_mods(card)
        def_mod, special_def = dm.def_mod, dm.special_def_mod
    elif tb is not None and hasattr(tb, "sum_mods_for_damage"):
        m = tb.sum_mods_for_damage(card)
        def_mod = float(m.get("def_mod", 0))

    inp = DamageInput(
        servant_atk=float(enemy.atk),
        np_multiplier=np_multiplier if is_np else 1.0,
        card=card,  # type: ignore[arg-type]
        card_position=1,
        first_card=card,  # type: ignore[arg-type]
        attacker_class=str(enemy.class_name),
        defender_class=str(target.class_name),
        attacker_attribute=str(getattr(enemy, "attribute", "human")),
        defender_attribute=str(getattr(target, "attribute", "man")),
        is_critical=False,
        is_np=is_np,
        card_mod=card_mod,
        atk_mod=atk_mod,
        def_mod=def_mod,
        power_mod=power_mod,
        np_damage_mod=np_dmg if is_np else 0.0,
        special_def_mod=special_def,
        dmg_plus_add=dmg_plus,
        random_mod=random_mod,
    )
    dmg = calc_damage(inp, const).damage
    return float(target.take_damage(dmg))


def maybe_cast_enemy_skills(
    enemy: EnemyActor,
    party: PartyState,
    enemies: Sequence[EnemyActor],
    *,
    rng: random.Random | None = None,
) -> list[str]:
    """Hook: if enemy has structured skill_effects, apply first set simply.

    skill_names-only enemies are skipped (no data).
    Simple fallback: if name suggests atk up, apply +20% ATK 3T on self.
    """
    logs: list[str] = []
    if enemy.skill_effects:
        state = BattleEffectState(
            party=party, enemies=list(enemies), rng=rng
        )
        # Apply first skill's effects once (MVP — no real CD tracking)
        apply_effects(state, enemy, enemy.skill_effects[0], target_hint=None)
        logs.extend(state.log)
        return logs

    # Name-only heuristic hook
    for name in enemy.skill_names:
        lower = name.lower()
        if "attack" in lower or "atk" in lower or "攻撃" in name:
            enemy.buffs.apply("atk", 0.20, turns=3, source=name)
            logs.append(f"  enemy skill {enemy.name}: {name} -> ATK+20% 3T")
            break
    return logs


def resolve_enemy_action(
    enemy: EnemyActor,
    party: PartyState,
    enemies: Sequence[EnemyActor],
    *,
    const: CombatConstants | None = None,
    random_mod: float | None = 1.0,
    rng: random.Random | None = None,
    attack_index: int = 0,
    fire_skills: bool = True,
) -> EnemyActionResult:
    """One living enemy: charge; NP if full else normal attack."""
    const = const or CombatConstants.from_data()
    rng = rng or random.Random()

    if not enemy.can_act():
        return EnemyActionResult(
            enemy_name=enemy.name,
            action="skip",
            log=f"enemy {enemy.name} cannot act (stun/dead)",
        )

    skill_logs: list[str] = []
    if fire_skills:
        skill_logs = maybe_cast_enemy_skills(
            enemy, party, enemies, rng=rng
        )

    # Charge +1; if NP ready, fire
    np_ready = enemy.advance_charge()
    if np_ready:
        return _enemy_np(
            enemy,
            party,
            const=const,
            random_mod=random_mod,
            rng=rng,
            extra_logs=skill_logs,
        )

    # Normal attack
    target = _pick_player_target(party, rng=rng)
    if target is None:
        return EnemyActionResult(
            enemy_name=enemy.name,
            action="skip",
            log=f"enemy {enemy.name} no targets",
        )
    color = _enemy_card_color(attack_index)
    dealt = _apply_enemy_damage(
        enemy,
        target,
        card=color,
        is_np=False,
        np_multiplier=1.0,
        const=const,
        random_mod=random_mod,
    )
    log_parts = skill_logs + [
        f"enemy {enemy.name} attacks {target.name} [{color}] for {dealt:.0f} "
        f"(hp {target.hp:.0f}/{target.max_hp:.0f}) charge={enemy.charge}/{enemy.charge_turn}"
    ]
    return EnemyActionResult(
        enemy_name=enemy.name,
        action="attack",
        targets=[target.name],
        damage=dealt,
        log=" | ".join(log_parts),
    )


def _enemy_np(
    enemy: EnemyActor,
    party: PartyState,
    *,
    const: CombatConstants,
    random_mod: float | None,
    rng: random.Random,
    extra_logs: list[str] | None = None,
) -> EnemyActionResult:
    """Enemy NP: AoE all frontline or single random/lowest."""
    alive = party.alive_frontline()
    if not alive:
        return EnemyActionResult(
            enemy_name=enemy.name,
            action="np",
            log=f"enemy {enemy.name} NP but no targets",
        )

    targets: list[ServantActor]
    if enemy.np_is_aoe:
        targets = list(alive)
    else:
        # single: random or lowest HP
        if rng.random() < 0.5:
            targets = [min(alive, key=lambda s: s.hp)]
        else:
            targets = [rng.choice(alive)]

    total = 0.0
    names: list[str] = []
    for t in targets:
        dealt = _apply_enemy_damage(
            enemy,
            t,
            card="buster",
            is_np=True,
            np_multiplier=enemy.np_multiplier,
            const=const,
            random_mod=random_mod,
        )
        total += dealt
        names.append(f"{t.name}:{dealt:.0f}")

    parts = list(extra_logs or [])
    parts.append(
        f"enemy {enemy.name} NP -> {', '.join(names)} total={total:.0f}"
    )
    return EnemyActionResult(
        enemy_name=enemy.name,
        action="np",
        targets=[t.name for t in targets],
        damage=total,
        log=" | ".join(parts),
    )


def resolve_enemy_turn(
    party: PartyState,
    enemies: Sequence[EnemyActor],
    *,
    const: CombatConstants | None = None,
    random_mod: float | None = 1.0,
    rng: random.Random | None = None,
    fire_skills: bool = True,
) -> EnemyTurnResult:
    """Each living enemy acts in slot order."""
    const = const or CombatConstants.from_data()
    rng = rng or random.Random()
    result = EnemyTurnResult()
    idx = 0
    for enemy in enemies:
        if not enemy.is_alive:
            continue
        if not party.is_party_alive():
            break
        action = resolve_enemy_action(
            enemy,
            party,
            enemies,
            const=const,
            random_mod=random_mod,
            rng=rng,
            attack_index=idx,
            fire_skills=fire_skills,
        )
        idx += 1
        result.actions.append(action)
        result.log.append(action.log)
        # Death substitute after each enemy hit
        sub = party.substitute()
        for line in sub:
            result.log.append(line)

    # Enemy buff tick (optional shared clock — callers may also tick player side only)
    for enemy in enemies:
        if enemy.is_alive:
            enemy.buffs.tick_end_enemy_turn()

    return result


def pick_default_focus(enemies: Sequence[Any]) -> Any | None:
    """Default focus: lowest HP, then highest threat, then stable id order."""
    alive = [e for e in enemies if getattr(e, "is_alive", False)]
    if not alive:
        return None
    return min(
        alive,
        key=lambda e: (
            float(getattr(e, "hp", 0.0) or 0.0),
            -float(getattr(e, "threat", 0.0) or 0.0),
            str(getattr(e, "enemy_id", getattr(e, "actor_id", ""))),
        ),
    )


def enemy_phase(
    state: Any,
    *,
    enable_damage: bool = True,
    damage_factor: float = 0.15,
) -> list[str]:
    """Engine enemy phase: charge each living enemy; optional damage to frontline.

    When ``enable_damage`` is False, still advances charge bars (log only).
    Uses rough ATK * damage_factor if full formula data is incomplete, else
    ``resolve_enemy_turn`` path when party is sim PartyState with ActorBuffs.
    """
    logs: list[str] = []
    enemies = list(getattr(state, "current_wave_enemies", []) or [])
    party = getattr(state, "party", None)
    if party is None:
        return logs

    const = getattr(state, "const", None) or CombatConstants.from_data()
    rng = getattr(state, "rng", None) or random.Random()
    append = getattr(state, "append_log", None)

    def _log(msg: str) -> None:
        logs.append(msg)
        if callable(append):
            append(msg)

    for idx, enemy in enumerate(enemies):
        if not getattr(enemy, "is_alive", False):
            continue
        # cannot act
        buffs = getattr(enemy, "buffs", None)
        if buffs is not None and hasattr(buffs, "cannot_act") and buffs.cannot_act():
            _log(f"enemy {enemy.name} cannot act")
            continue

        # charge
        fired = False
        if hasattr(enemy, "tick_charge"):
            fired = bool(enemy.tick_charge())
        elif hasattr(enemy, "advance_charge"):
            fired = bool(enemy.advance_charge())
        else:
            enemy.charge = int(getattr(enemy, "charge", 0)) + 1
            cmax = int(getattr(enemy, "charge_max", getattr(enemy, "charge_turn", 3)))
            if enemy.charge >= cmax:
                enemy.charge = 0
                fired = True

        if not enable_damage:
            if fired:
                _log(f"enemy {enemy.name} NP-bar full (damage ignored)")
            continue

        alive_front = party.alive_frontline()
        if not alive_front:
            break

        if fired:
            # AoE rough NP on all frontline via formula when possible
            np_mult = float(getattr(enemy, "np_multiplier", 3.0) or 3.0)
            total = 0.0
            names: list[str] = []
            for t in list(alive_front):
                try:
                    dealt = _apply_enemy_damage(
                        enemy if isinstance(enemy, EnemyActor) else _as_enemy_actor(enemy),
                        t if isinstance(t, ServantActor) else t,  # type: ignore[arg-type]
                        card="buster",
                        is_np=True,
                        np_multiplier=np_mult,
                        const=const,
                        random_mod=getattr(getattr(state, "config", None), "damage_random", 1.0),
                    )
                except Exception:
                    # Fallback rough damage for legacy BuffState servants
                    dmg = float(enemy.atk) * float(damage_factor) * np_mult
                    dealt = float(t.take_damage(dmg))
                total += dealt
                names.append(f"{t.name}:{dealt:.0f}")
            _log(f"enemy {enemy.name} NP -> {', '.join(names)} total={total:.0f}")
        else:
            target = min(alive_front, key=lambda s: s.slot)
            color = _enemy_card_color(idx)
            try:
                if isinstance(enemy, EnemyActor) and isinstance(target, ServantActor):
                    dealt = _apply_enemy_damage(
                        enemy,
                        target,
                        card=color,
                        is_np=False,
                        np_multiplier=1.0,
                        const=const,
                        random_mod=getattr(
                            getattr(state, "config", None), "damage_random", 1.0
                        ),
                    )
                else:
                    dmg = float(enemy.atk) * float(damage_factor)
                    # still use formula if possible
                    inp = DamageInput(
                        servant_atk=float(enemy.atk),
                        card=color,  # type: ignore[arg-type]
                        card_position=1,
                        first_card=color,  # type: ignore[arg-type]
                        attacker_class=str(enemy.class_name),
                        defender_class=str(target.class_name),
                        attacker_attribute=str(getattr(enemy, "attribute", "human")),
                        defender_attribute=str(getattr(target, "attribute", "man")),
                        random_mod=getattr(
                            getattr(state, "config", None), "damage_random", 1.0
                        ),
                    )
                    dmg = calc_damage(inp, const).damage
                    dealt = float(target.take_damage(dmg))
            except Exception:
                dealt = float(target.take_damage(float(enemy.atk) * float(damage_factor)))
            charge = getattr(enemy, "charge", 0)
            cmax = getattr(enemy, "charge_max", getattr(enemy, "charge_turn", 3))
            _log(
                f"enemy {enemy.name} attacks {target.name} [{color}] for {dealt:.0f} "
                f"(hp {target.hp:.0f}/{target.max_hp:.0f}) charge={charge}/{cmax}"
            )

        # substitute after hits
        if hasattr(party, "substitute_on_death"):
            for line in party.substitute_on_death():
                _log(line)
        elif hasattr(party, "substitute"):
            for line in party.substitute():
                _log(line)

    return logs


def _as_enemy_actor(e: Any) -> EnemyActor:
    """Best-effort wrap of state.EnemyActor into party.EnemyActor for formula path."""
    return EnemyActor(
        actor_id=str(getattr(e, "enemy_id", getattr(e, "actor_id", e.name))),
        name=str(e.name),
        slot=int(getattr(e, "slot", 0) or 0),
        class_name=str(e.class_name),
        attribute=str(getattr(e, "attribute", "human")),
        atk=float(e.atk),
        hp=float(e.hp),
        max_hp=float(e.max_hp),
        charge=int(getattr(e, "charge", 0) or 0),
        charge_turn=int(getattr(e, "charge_max", getattr(e, "charge_turn", 3)) or 3),
        traits=list(getattr(e, "traits", []) or []),
        server_mod_td=float(getattr(e, "server_mod_td", 1.0) or 1.0),
        server_mod_star=float(getattr(e, "server_mod_star", 0.0) or 0.0),
        np_multiplier=float(getattr(e, "np_multiplier", 3.0) or 3.0),
    )


__all__ = [
    "EnemyActionResult",
    "EnemyTurnResult",
    "enemy_phase",
    "maybe_cast_enemy_skills",
    "pick_default_focus",
    "resolve_enemy_action",
    "resolve_enemy_turn",
]

