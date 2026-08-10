"""Skill effect presets and JSON loaders for the sim package.

Priority for resolving a skill's effects:
1. ``manual_effects`` (team YAML / config override)
2. servant JSON ``skill_effects`` / ``skills[].effects``
3. presets (``skills_data`` skill_id / collectionNo tables)
4. ``atlas_funcs.parse_skill_functions(skills[i].functions)``
5. empty list

Values in presets are community approximations; Atlas-parsed values use
milli scaling documented in ``atlas_funcs``.
"""

from __future__ import annotations

from typing import Any

SkillEffectDict = dict[str, Any]
SkillPreset = list[SkillEffectDict]

# ---------------------------------------------------------------------------
# Ibuki-Douji (collectionNo 355, summer Berserker) approx
# S1 Midsummer Goddess B: party ATK + crit dmg ~3T
# S2 Summer Cheerleader C: ally Arts/Buster + skill charge 1
# S3 Beach Apocalypse A+: self NP charge + stars/turn + star absorb
# ---------------------------------------------------------------------------

IBUKI_355_SKILLS: dict[int, SkillPreset] = {
    1: [
        {"type": "atk", "value": 0.20, "turns": 3, "target": "party"},
        {"type": "crit_damage", "value": 0.30, "turns": 3, "target": "party"},
    ],
    2: [
        {"type": "card_arts", "value": 0.30, "turns": 3, "target": "ally"},
        {"type": "card_buster", "value": 0.30, "turns": 3, "target": "ally"},
        {"type": "skill_charge", "value": 1, "target": "ally"},
    ],
    3: [
        {"type": "np_charge", "value": 30.0, "target": "self"},
        {"type": "stars_per_turn", "value": 10.0, "turns": 3, "target": "self"},
        # +300% star weight ≈ base * (1+3)
        {"type": "star_absorb", "value": 3.0, "turns": 3, "target": "self"},
    ],
}

SKILL_ID_PRESETS: dict[int, SkillPreset] = {
    2118450: IBUKI_355_SKILLS[1],
    2119350: IBUKI_355_SKILLS[2],
    2120551: IBUKI_355_SKILLS[3],
}

COLLECTION_SKILL_PRESETS: dict[int, dict[int, SkillPreset]] = {
    355: IBUKI_355_SKILLS,
}


def load_skill_effects_from_servant_json(
    servant_json: dict[str, Any],
    skill_num: int = 1,
    skill_id: int | None = None,
) -> SkillPreset | None:
    """Extract effects from servant JSON if present; else None."""
    se = servant_json.get("skill_effects")
    if isinstance(se, dict):
        key = str(skill_num)
        if key in se and se[key]:
            return list(se[key])
        if skill_num in se and se[skill_num]:
            return list(se[skill_num])

    skills = servant_json.get("skills") or []
    for sk in skills:
        if not isinstance(sk, dict):
            continue
        if int(sk.get("num", -1)) == skill_num and sk.get("effects"):
            return list(sk["effects"])
        if (
            skill_id is not None
            and int(sk.get("id", -1)) == skill_id
            and sk.get("effects")
        ):
            return list(sk["effects"])
    return None


def _atlas_effects_from_servant(
    servant_json: dict[str, Any] | None,
    *,
    skill_num: int,
    skill_id: int | None,
    skill_level: int = 10,
) -> SkillPreset:
    """Parse compact Atlas ``skills[].functions`` when present."""
    if not servant_json:
        return []
    skills = servant_json.get("skills") or []
    matched: dict[str, Any] | None = None
    for sk in skills:
        if not isinstance(sk, dict):
            continue
        if skill_id is not None and int(sk.get("id", -1)) == int(skill_id):
            matched = sk
            break
        if int(sk.get("num", -1)) == int(skill_num):
            matched = sk
            break
    if matched is None and 0 <= skill_num - 1 < len(skills):
        sk = skills[skill_num - 1]
        if isinstance(sk, dict):
            matched = sk
    if not matched or not matched.get("functions"):
        return []
    from core.battle.sim.atlas_funcs import effects_from_skill_dict

    return list(effects_from_skill_dict(matched, skill_level=skill_level))


def get_skill_effects(
    *,
    collection_no: int | None = None,
    skill_num: int = 1,
    skill_id: int | None = None,
    servant_json: dict[str, Any] | None = None,
    manual_effects: list[SkillEffectDict] | None = None,
    skill_level: int = 10,
    allow_atlas: bool = True,
) -> SkillPreset:
    """Resolve skill effects with the documented priority chain.

    1. team YAML ``skill_effects`` (``manual_effects``)
    2. servant JSON ``skill_effects`` / ``skills[].effects``
    3. presets (``skills_data``)
    4. ``atlas_funcs.parse_skill_functions`` on ``skills[].functions``
    """
    if manual_effects:
        return list(manual_effects)

    if servant_json:
        loaded = load_skill_effects_from_servant_json(
            servant_json, skill_num=skill_num, skill_id=skill_id
        )
        if loaded is not None:
            return loaded

    if skill_id is not None and skill_id in SKILL_ID_PRESETS:
        return list(SKILL_ID_PRESETS[skill_id])

    if collection_no is not None and collection_no in COLLECTION_SKILL_PRESETS:
        by_num = COLLECTION_SKILL_PRESETS[collection_no]
        if skill_num in by_num:
            return list(by_num[skill_num])

    if allow_atlas:
        atlas = _atlas_effects_from_servant(
            servant_json,
            skill_num=skill_num,
            skill_id=skill_id,
            skill_level=skill_level,
        )
        if atlas:
            return atlas

    return []


def normalize_effect(effect: SkillEffectDict) -> SkillEffectDict:
    """Ensure type/value/target fields exist."""
    out = dict(effect)
    out.setdefault("type", "atk")
    out.setdefault("value", 0.0)
    out.setdefault("target", "self")
    return out


def register_collection_preset(
    collection_no: int, skills: dict[int, SkillPreset]
) -> None:
    """Register or replace a collectionNo skill preset map."""
    COLLECTION_SKILL_PRESETS[collection_no] = skills


def register_skill_id_preset(skill_id: int, effects: SkillPreset) -> None:
    SKILL_ID_PRESETS[skill_id] = effects


__all__ = [
    "COLLECTION_SKILL_PRESETS",
    "IBUKI_355_SKILLS",
    "SKILL_ID_PRESETS",
    "SkillEffectDict",
    "SkillPreset",
    "get_skill_effects",
    "load_skill_effects_from_servant_json",
    "normalize_effect",
    "register_collection_preset",
    "register_skill_id_preset",
]
