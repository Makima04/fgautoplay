"""Structured effect application (skills, NPs, simple enemy skills)."""

from __future__ import annotations

import random
from dataclasses import dataclass, field
from typing import Any, Literal, Sequence

from core.battle.sim.buffs import ActorBuffs, BuffType, parse_buff_type
from core.battle.sim.party import EnemyActor, PartyState, ServantActor

TargetKind = Literal[
    "self", "ally", "party", "enemy", "all_enemies", "all", "other_ally"
]

# Instant effect type names (not BuffType stack entries)
_INSTANT_TYPES = frozenset(
    {
        "np_charge",
        "heal",
        "gain_stars",
        "skill_charge",
        "damage_fixed",
        "instant_death",
        "charge_gauge",  # enemy bar
    }
)

# Atlas-like / short aliases → canonical effect type string
_TYPE_ALIASES: dict[str, str] = {
    "upatk": "atk",
    "up_atk": "atk",
    "atk_mod": "atk",
    "attack": "atk",
    "updef": "def",
    "down_def": "def",
    "def_mod": "def",
    "defence": "def",
    "defense": "def",
    "upbuster": "card_buster",
    "buster": "card_buster",
    "card_buster_mod": "card_buster",
    "uparts": "card_arts",
    "arts": "card_arts",
    "card_arts_mod": "card_arts",
    "upquick": "card_quick",
    "quick": "card_quick",
    "card_quick_mod": "card_quick",
    "upnpdamage": "np_damage",
    "np_damage_mod": "np_damage",
    "np_dmg": "np_damage",
    "upcriticaldamage": "crit_damage",
    "crit_damage_mod": "crit_damage",
    "crit_dmg": "crit_damage",
    "updropnp": "np_gain",
    "np_gain_mod": "np_gain",
    "upcriticalstar": "star_gen",
    "star_gen_mod": "star_gen",
    "upstarweight": "star_absorb",
    "star_absorb_mod": "star_absorb",
    "power_mod": "power",
    "dmg_plus": "damage_plus",
    "dmg_plus_add": "damage_plus",
    "stars_turn": "stars_per_turn",
    "np": "np_charge",
    "charge": "np_charge",
    "addnp": "np_charge",
    "cd": "skill_charge",
    "reduce_cd": "skill_charge",
    "stars": "gain_stars",
    "critical_stars": "gain_stars",
    "hprecover": "heal",
    "recover": "heal",
    "fixed_damage": "damage_fixed",
    "damage": "damage_fixed",
    "invul": "invincible",
    "surehit": "sure_hit",
    "pierceinvincible": "ignore_invincible",
    "ignore_def": "def_pierce",
    "cannot_act": "stun",
    "dontact": "stun",
}


def normalize_effect_type(raw: str) -> str:
    key = str(raw).strip().lower().replace("-", "_").replace(" ", "_")
    return _TYPE_ALIASES.get(key, key)


@dataclass
class EffectSpec:
    """One structured effect (buff or instant)."""

    type: str
    value: float = 0.0
    turns: int | None = None
    times: int | None = None
    target: TargetKind | str = "self"
    chance: float = 1.0  # 0–1
    trait_filter: list[str] | None = None
    irremovable: bool = False
    positive: bool | None = None
    source: str = ""
    meta: dict[str, Any] = field(default_factory=dict)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> EffectSpec:
        etype = normalize_effect_type(
            str(data.get("type") or data.get("buff_type") or data.get("buff") or "atk")
        )
        turns = data.get("turns", data.get("turns_left"))
        times = data.get("times", data.get("times_left"))
        chance = data.get("chance", data.get("prob", 1.0))
        # Atlas often uses 1000 = 100%
        try:
            ch = float(chance)
            if ch > 1.0:
                ch = ch / 1000.0 if ch > 10 else ch / 100.0
        except (TypeError, ValueError):
            ch = 1.0
        trait = data.get("trait_filter") or data.get("traits") or data.get("trait")
        if isinstance(trait, str):
            trait = [trait]
        return cls(
            type=etype,
            value=float(data.get("value", 0) or 0),
            turns=int(turns) if turns is not None else None,
            times=int(times) if times is not None else None,
            target=str(data.get("target", "self")).lower(),
            chance=max(0.0, min(1.0, ch)),
            trait_filter=list(trait) if trait else None,
            irremovable=bool(data.get("irremovable", False)),
            positive=data.get("positive"),
            source=str(data.get("source", "")),
            meta={
                k: v
                for k, v in data.items()
                if k
                not in {
                    "type",
                    "buff_type",
                    "buff",
                    "value",
                    "turns",
                    "turns_left",
                    "times",
                    "times_left",
                    "target",
                    "chance",
                    "prob",
                    "trait_filter",
                    "traits",
                    "trait",
                    "irremovable",
                    "positive",
                    "source",
                }
            },
        )


@dataclass
class EffectResult:
    """Outcome of applying one effect."""

    applied: bool
    effect_type: str
    detail: str = ""
    targets: list[str] = field(default_factory=list)


@dataclass
class BattleEffectState:
    """Minimal state surface for effect application."""

    party: PartyState
    enemies: list[EnemyActor] = field(default_factory=list)
    rng: random.Random | None = None
    log: list[str] = field(default_factory=list)

    def note(self, msg: str) -> None:
        self.log.append(msg)


def _rng(state: BattleEffectState) -> random.Random:
    return state.rng if state.rng is not None else random.Random()


def _trait_ok(actor: ServantActor | EnemyActor, filt: list[str] | None) -> bool:
    if not filt:
        return True
    need = {str(t).lower() for t in filt}
    have = {str(t).lower() for t in actor.traits}
    return bool(need & have)


def resolve_servant_targets(
    state: BattleEffectState,
    caster: ServantActor,
    target: str,
    target_hint: int | None = None,
) -> list[ServantActor]:
    kind = (target or "self").lower()
    if kind == "self":
        return [caster] if caster.is_alive else []
    if kind == "party" or kind == "all":
        return state.party.alive_frontline()
    if kind in ("ally", "other_ally"):
        if target_hint is not None:
            t = state.party.get(target_hint)
            if t and t.is_alive:
                if kind == "other_ally" and t is caster:
                    pass
                else:
                    return [t]
        alive = state.party.alive_frontline()
        if kind == "other_ally":
            alive = [a for a in alive if a is not caster]
        if not alive:
            return [caster] if caster.is_alive and kind != "other_ally" else []
        return [max(alive, key=lambda s: s.atk)]
    return []


def resolve_enemy_targets(
    state: BattleEffectState,
    target: str,
    target_hint: int | None = None,
) -> list[EnemyActor]:
    kind = (target or "enemy").lower()
    alive = [e for e in state.enemies if e.is_alive]
    if not alive:
        return []
    if kind in ("all_enemies", "all", "party"):  # party of enemies
        return alive
    # single enemy
    if target_hint is not None:
        for e in alive:
            if e.slot == target_hint:
                return [e]
        # by list index
        if 0 <= target_hint < len(alive):
            return [alive[target_hint]]
    return [min(alive, key=lambda e: e.hp)]


def apply_effect(
    state: BattleEffectState,
    caster: ServantActor | EnemyActor,
    effect: EffectSpec | dict[str, Any],
    target_hint: int | None = None,
) -> EffectResult:
    """Apply one effect. Returns EffectResult."""
    spec = effect if isinstance(effect, EffectSpec) else EffectSpec.from_dict(effect)
    etype = normalize_effect_type(spec.type)
    source = spec.source or getattr(caster, "name", "unknown")

    # Chance roll
    if spec.chance < 1.0:
        if _rng(state).random() > spec.chance:
            return EffectResult(
                applied=False,
                effect_type=etype,
                detail=f"miss chance={spec.chance:.2f}",
            )

    # Instant effects -------------------------------------------------
    if etype in _INSTANT_TYPES or etype in (
        "np_charge",
        "heal",
        "gain_stars",
        "skill_charge",
        "damage_fixed",
    ):
        return _apply_instant(state, caster, spec, etype, target_hint, source)

    # Buff apply ------------------------------------------------------
    return _apply_buff(state, caster, spec, etype, target_hint, source)


def _apply_instant(
    state: BattleEffectState,
    caster: ServantActor | EnemyActor,
    spec: EffectSpec,
    etype: str,
    target_hint: int | None,
    source: str,
) -> EffectResult:
    names: list[str] = []

    if etype == "gain_stars":
        state.party.add_stars(spec.value)
        state.note(f"  gain_stars +{spec.value:.0f} -> {state.party.stars:.0f}")
        return EffectResult(True, etype, f"+{spec.value}", ["party_stars"])

    if etype == "np_charge":
        if isinstance(caster, ServantActor):
            targets = resolve_servant_targets(
                state, caster, str(spec.target), target_hint
            )
        else:
            targets = []
        for t in targets:
            if not _trait_ok(t, spec.trait_filter):
                continue
            t.charge_np(spec.value)
            names.append(t.name)
            state.note(f"  np_charge {t.name} +{spec.value:.0f}% -> {t.np_gauge:.0f}")
        return EffectResult(bool(names), etype, f"+{spec.value}", names)

    if etype == "heal":
        if isinstance(caster, ServantActor):
            targets_s = resolve_servant_targets(
                state, caster, str(spec.target), target_hint
            )
            for t in targets_s:
                if not _trait_ok(t, spec.trait_filter):
                    continue
                healed = t.heal(spec.value)
                names.append(t.name)
                state.note(f"  heal {t.name} +{healed:.0f}")
        else:
            for e in resolve_enemy_targets(state, str(spec.target), target_hint):
                if not _trait_ok(e, spec.trait_filter):
                    continue
                healed = e.heal(spec.value)
                names.append(e.name)
                state.note(f"  heal {e.name} +{healed:.0f}")
        return EffectResult(bool(names), etype, f"+{spec.value}", names)

    if etype == "skill_charge":
        if not isinstance(caster, ServantActor):
            return EffectResult(False, etype, "no servant targets")
        targets = resolve_servant_targets(state, caster, str(spec.target), target_hint)
        for t in targets:
            t.charge_skill_cds(int(spec.value))
            names.append(t.name)
            cds = [sk.cd_left for sk in t.skills]
            state.note(f"  skill_charge {t.name} -{int(spec.value)} CD -> {cds}")
        return EffectResult(bool(names), etype, f"-{int(spec.value)} cd", names)

    if etype == "damage_fixed":
        # Flat damage to enemies (or ally if mis-targeted)
        tgt = str(spec.target).lower()
        if tgt in ("self", "ally", "party") and isinstance(caster, ServantActor):
            for t in resolve_servant_targets(state, caster, tgt, target_hint):
                dealt = t.take_damage(spec.value)
                names.append(t.name)
                state.note(f"  damage_fixed {t.name} {dealt:.0f}")
        else:
            for e in resolve_enemy_targets(
                state,
                tgt if tgt in ("enemy", "all_enemies") else "enemy",
                target_hint,
            ):
                dealt = e.take_damage(spec.value)
                names.append(e.name)
                state.note(f"  damage_fixed {e.name} {dealt:.0f}")
        return EffectResult(bool(names), etype, f"{spec.value}", names)

    return EffectResult(False, etype, "unknown instant")


def _apply_buff(
    state: BattleEffectState,
    caster: ServantActor | EnemyActor,
    spec: EffectSpec,
    etype: str,
    target_hint: int | None,
    source: str,
) -> EffectResult:
    try:
        bt = parse_buff_type(etype)
    except ValueError:
        return EffectResult(False, etype, f"unknown buff type {etype}")

    names: list[str] = []
    tgt = str(spec.target).lower()
    meta = dict(spec.meta)
    if spec.trait_filter:
        meta["trait_filter"] = list(spec.trait_filter)

    def _put(buffs: ActorBuffs, who: str) -> None:
        buffs.apply(
            bt,
            spec.value,
            turns=spec.turns,
            times=spec.times,
            irremovable=spec.irremovable,
            source=source,
            positive=spec.positive,
            **meta,
        )
        names.append(who)
        state.note(
            f"  buff {bt.value}={spec.value} turns={spec.turns} times={spec.times} on {who}"
        )

    # Enemy-targeted buffs/debuffs
    if tgt in ("enemy", "all_enemies"):
        for e in resolve_enemy_targets(state, tgt, target_hint):
            if not _trait_ok(e, spec.trait_filter):
                continue
            _put(e.buffs, e.name)
        return EffectResult(bool(names), etype, bt.value, names)

    # Servant targets (caster must be servant for self/ally/party)
    if isinstance(caster, ServantActor):
        for s in resolve_servant_targets(state, caster, tgt, target_hint):
            # trait filter on recipient
            if not _trait_ok(s, spec.trait_filter):
                continue
            _put(s.buffs, s.name)
        return EffectResult(bool(names), etype, bt.value, names)

    # Enemy casting on self / all enemies
    if isinstance(caster, EnemyActor):
        if tgt in ("self",):
            if _trait_ok(caster, spec.trait_filter):
                _put(caster.buffs, caster.name)
        elif tgt in ("party", "all_enemies", "all"):
            for e in state.enemies:
                if e.is_alive and _trait_ok(e, spec.trait_filter):
                    _put(e.buffs, e.name)
        elif tgt in ("ally", "enemy"):
            # enemy "ally" = other enemies; "enemy" from enemy PoV = player frontline
            if tgt == "enemy":
                for s in state.party.alive_frontline():
                    if _trait_ok(s, spec.trait_filter):
                        _put(s.buffs, s.name)
            else:
                for e in state.enemies:
                    if e.is_alive and e is not caster and _trait_ok(e, spec.trait_filter):
                        _put(e.buffs, e.name)
        return EffectResult(bool(names), etype, bt.value, names)

    return EffectResult(False, etype, "no targets")


def apply_effects(
    state: BattleEffectState,
    caster: ServantActor | EnemyActor,
    effects: Sequence[EffectSpec | dict[str, Any]],
    target_hint: int | None = None,
) -> list[EffectResult]:
    return [apply_effect(state, caster, e, target_hint) for e in effects]


__all__ = [
    "BattleEffectState",
    "EffectResult",
    "EffectSpec",
    "apply_effect",
    "apply_effects",
    "normalize_effect_type",
    "resolve_enemy_targets",
    "resolve_servant_targets",
]
