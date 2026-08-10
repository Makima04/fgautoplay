"""技能效果预设 / Skill effect presets.

Re-exports from ``core.battle.sim.skills_data`` for backward compatibility.
Legacy importers (``units``, ``simulator``) keep working unchanged.
"""

from __future__ import annotations

from core.battle.sim.skills_data import (
    COLLECTION_SKILL_PRESETS,
    IBUKI_355_SKILLS,
    SKILL_ID_PRESETS,
    SkillEffectDict,
    SkillPreset,
    get_skill_effects,
    load_skill_effects_from_servant_json,
    normalize_effect,
    register_collection_preset,
    register_skill_id_preset,
)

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
