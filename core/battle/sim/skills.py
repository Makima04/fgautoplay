"""Cast servant skills with cooldown and effect application."""

from __future__ import annotations

import random
from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.sim.effects import (
    BattleEffectState,
    EffectResult,
    apply_effect,
    apply_effects,
)
from core.battle.sim.party import EnemyActor, PartyState, ServantActor, SkillSlot
from core.battle.sim.skills_data import get_skill_effects, normalize_effect


@dataclass
class SkillCastResult:
    success: bool
    servant_name: str
    skill_index: int
    skill_name: str
    reason: str = ""
    effects: list[EffectResult] = field(default_factory=list)
    log: list[str] = field(default_factory=list)


def _ensure_skill_slots(actor: ServantActor) -> None:
    """If skills empty, try to populate from raw / presets."""
    if actor.skills:
        return
    raw = actor.raw or {}
    cno = int(raw.get("collectionNo") or 0)
    for i in range(3):
        effects = get_skill_effects(
            collection_no=cno,
            skill_num=i + 1,
            servant_json=raw or None,
        )
        actor.skills.append(
            SkillSlot(
                name=f"Skill{i+1}",
                skill_index=i,
                cd_max=7,
                cd_left=0,
                effects=effects,
            )
        )


def skill_effects_for(actor: ServantActor, skill_index: int) -> list[dict[str, Any]]:
    """Effects list for skill_index (0-based)."""
    _ensure_skill_slots(actor)
    if 0 <= skill_index < len(actor.skills):
        slot = actor.skills[skill_index]
        if slot.effects:
            return [normalize_effect(e) for e in slot.effects]
    raw = actor.raw or {}
    cno = int(raw.get("collectionNo") or 0)
    sid = None
    if 0 <= skill_index < len(actor.skills):
        sid = actor.skills[skill_index].skill_id
    return [
        normalize_effect(e)
        for e in get_skill_effects(
            collection_no=cno,
            skill_num=skill_index + 1,
            skill_id=sid,
            servant_json=raw or None,
        )
    ]


def cast_skill(
    party: PartyState,
    caster: ServantActor,
    skill_index: int,
    *,
    target_slot: int | None = None,
    enemies: Sequence[EnemyActor] | None = None,
    rng: random.Random | None = None,
    force: bool = False,
) -> SkillCastResult:
    """Cast skill by index; start CD; apply effects from actor.skill lists / presets."""
    _ensure_skill_slots(caster)
    name = (
        caster.skills[skill_index].name
        if 0 <= skill_index < len(caster.skills)
        else f"S{skill_index+1}"
    )

    if not caster.is_alive:
        return SkillCastResult(
            False, caster.name, skill_index, name, reason="dead"
        )
    if caster.buffs.skill_sealed() and not force:
        return SkillCastResult(
            False, caster.name, skill_index, name, reason="skill_seal"
        )
    if skill_index < 0 or skill_index >= len(caster.skills):
        return SkillCastResult(
            False, caster.name, skill_index, name, reason="bad_index"
        )
    slot = caster.skills[skill_index]
    if not slot.ready() and not force:
        return SkillCastResult(
            False,
            caster.name,
            skill_index,
            name,
            reason=f"cd={slot.cd_left}",
        )

    effects = skill_effects_for(caster, skill_index)
    state = BattleEffectState(
        party=party,
        enemies=list(enemies or []),
        rng=rng,
    )
    state.note(
        f"skill: slot{caster.slot} {caster.name} {name} -> target={target_slot}"
    )
    results = apply_effects(state, caster, effects, target_hint=target_slot)
    slot.start_cooldown(slot.cd_max)

    return SkillCastResult(
        success=True,
        servant_name=caster.name,
        skill_index=skill_index,
        skill_name=name,
        effects=results,
        log=list(state.log),
    )


def cast_skill_by_slot(
    party: PartyState,
    servant_slot: int,
    skill_index: int,
    *,
    target_slot: int | None = None,
    enemies: Sequence[EnemyActor] | None = None,
    rng: random.Random | None = None,
    force: bool = False,
) -> SkillCastResult:
    """Cast skill for party slot."""
    caster = party.get(servant_slot)
    if caster is None:
        return SkillCastResult(
            False, "?", skill_index, f"S{skill_index+1}", reason="no_servant"
        )
    return cast_skill(
        party,
        caster,
        skill_index,
        target_slot=target_slot,
        enemies=enemies,
        rng=rng,
        force=force,
    )


def cast_mc_skill(
    party: PartyState,
    skill_index: int,
    *,
    target_slot: int | None = None,
    enemies: Sequence[EnemyActor] | None = None,
    rng: random.Random | None = None,
    force: bool = False,
) -> SkillCastResult:
    """Cast a Mystic Code skill (``party.mc_skills[skill_index]``).

    Uses the highest-ATK living frontline servant as the effect caster for
    targeting (self/ally/party resolve relative to them).
    """
    mc_skills = getattr(party, "mc_skills", None) or []
    mc = getattr(party, "mystic_code", None)
    mc_name = getattr(mc, "name", None) or "Mystic Code"

    if skill_index < 0 or skill_index >= len(mc_skills):
        return SkillCastResult(
            False, mc_name, skill_index, f"MC{skill_index+1}", reason="bad_index"
        )
    slot = mc_skills[skill_index]
    name = slot.name or f"MC{skill_index+1}"
    if not slot.ready() and not force:
        return SkillCastResult(
            False, mc_name, skill_index, name, reason=f"cd={slot.cd_left}"
        )

    front = party.alive_frontline()
    if not front:
        return SkillCastResult(
            False, mc_name, skill_index, name, reason="no_frontline"
        )
    # Prefer explicit target as caster when ally-targeted; else highest ATK
    caster = front[0]
    if target_slot is not None:
        t = party.get(target_slot)
        if t is not None and t.is_alive and t in party.frontline:
            caster = t
        elif t is not None and t.is_alive:
            caster = t
    else:
        caster = max(front, key=lambda s: s.atk)

    effects = [normalize_effect(e) for e in (slot.effects or [])]
    state = BattleEffectState(
        party=party,
        enemies=list(enemies or []),
        rng=rng,
    )
    state.note(f"skill: MC {mc_name} {name} -> target={target_slot}")
    if not effects:
        state.note(f"  MC {name}: no parsed effects (noop)")
        slot.start_cooldown(slot.cd_max)
        return SkillCastResult(
            success=True,
            servant_name=mc_name,
            skill_index=skill_index,
            skill_name=name,
            effects=[],
            log=list(state.log),
        )
    results = apply_effects(state, caster, effects, target_hint=target_slot)
    slot.start_cooldown(slot.cd_max)
    return SkillCastResult(
        success=True,
        servant_name=mc_name,
        skill_index=skill_index,
        skill_name=name,
        effects=results,
        log=list(state.log),
    )


def tick_all_skill_cds(party: PartyState) -> None:
    for s in party.alive_members():
        s.tick_skill_cds()
    if hasattr(party, "tick_mc_cds"):
        party.tick_mc_cds()


__all__ = [
    "SkillCastResult",
    "cast_mc_skill",
    "cast_skill",
    "cast_skill_by_slot",
    "skill_effects_for",
    "tick_all_skill_cds",
]
