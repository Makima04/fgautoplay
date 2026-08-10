"""Full offline battle simulation package.

Import submodules directly to avoid circular imports with ``core.battle.units``::

    from core.battle.sim.engine import BattleEngine, EngineConfig
    from core.battle.sim.party import PartyState, ServantActor

Heavy re-exports are done lazily via ``__getattr__``.
"""

from __future__ import annotations

from typing import Any

# Safe leaf modules only (no import of core.battle.loader / units)
from core.battle.sim.buffs import (  # noqa: F401
    ActorBuffs,
    BuffInstance,
    BuffType,
    DamageMods,
    merge_damage_mods,
    parse_buff_type,
)
from core.battle.sim.skills_data import (  # noqa: F401
    COLLECTION_SKILL_PRESETS,
    IBUKI_355_SKILLS,
    SKILL_ID_PRESETS,
    get_skill_effects,
    load_skill_effects_from_servant_json,
    normalize_effect,
)
from core.battle.sim.stars import (  # noqa: F401
    CRITICAL_RATE_PER_STAR_MILLI,
    StarGenResult,
    allocate_and_roll_crits,
    clear_stars_after_crit_resolution,
    crit_rate_for_servant,
    distribute_stars,
    generate_stars_from_hits,
    roll_crit,
)
from core.battle.sim.targeting import (  # noqa: F401
    FocusTarget,
    TargetLock,
    ensure_focus,
    resolve_aoe_targets,
    resolve_st_target,
    retarget_after_death,
)

__all__ = [
    "ActorBuffs",
    "AttackCard",
    "AttackSequenceResult",
    "BattleConfig",
    "BattleEngine",
    "BattleResult",
    "BattleState",
    "BuffInstance",
    "BuffType",
    "CardAction",
    "CardAttackResult",
    "CommandCard",
    "CommandDeck",
    "CRITICAL_RATE_PER_STAR_MILLI",
    "COLLECTION_SKILL_PRESETS",
    "DamageMods",
    "EnemyActor",
    "EnemyActionResult",
    "EnemyTurnResult",
    "EngineConfig",
    "FocusTarget",
    "GreedyPlanner",
    "IBUKI_355_SKILLS",
    "PartyState",
    "SKILL_ID_PRESETS",
    "ServantActor",
    "SkillAction",
    "SkillCastResult",
    "SkillSlot",
    "StarGenResult",
    "TargetLock",
    "TurnPlan",
    "allocate_and_roll_crits",
    "build_config_from_cli",
    "build_deck_from_frontline",
    "CraftEssence",
    "MysticCode",
    "apply_ce_on_enter",
    "attach_mystic_code",
    "cast_mc_skill",
    "cast_skill",
    "cast_skill_by_slot",
    "clear_stars_after_crit_resolution",
    "crit_rate_for_servant",
    "distribute_stars",
    "ensure_focus",
    "generate_stars_from_hits",
    "get_skill_effects",
    "living_enemies",
    "load_ce",
    "load_mc",
    "load_quest",
    "load_quest_enemies",
    "load_servant",
    "load_skill_effects_from_servant_json",
    "load_team",
    "load_team_config",
    "load_team_from_dict",
    "merge_damage_mods",
    "normalize_effect",
    "parse_buff_type",
    "parse_card_type",
    "resolve_aoe_np",
    "resolve_aoe_targets",
    "resolve_attack_sequence",
    "resolve_enemy_action",
    "resolve_enemy_turn",
    "resolve_single_target_card",
    "resolve_st_target",
    "retarget_after_death",
    "roll_crit",
    "skill_effects_for",
]


_LAZY: dict[str, tuple[str, str]] = {
    "BattleEngine": ("core.battle.sim.engine", "BattleEngine"),
    "BattleResult": ("core.battle.sim.engine", "BattleResult"),
    "EngineConfig": ("core.battle.sim.engine", "EngineConfig"),
    "BattleState": ("core.battle.sim.state", "BattleState"),
    "BattleConfig": ("core.battle.sim.loader", "BattleConfig"),
    "build_config_from_cli": ("core.battle.sim.loader", "build_config_from_cli"),
    "load_quest": ("core.battle.sim.loader", "load_quest"),
    "load_quest_enemies": ("core.battle.sim.loader", "load_quest_enemies"),
    "load_servant": ("core.battle.sim.loader", "load_servant"),
    "load_team": ("core.battle.sim.loader", "load_team"),
    "load_team_config": ("core.battle.sim.loader", "load_team_config"),
    "load_team_from_dict": ("core.battle.sim.loader", "load_team_from_dict"),
    "CommandCard": ("core.battle.sim.deck", "CommandCard"),
    "CommandDeck": ("core.battle.sim.deck", "CommandDeck"),
    "build_deck_from_frontline": ("core.battle.sim.deck", "build_deck_from_frontline"),
    "parse_card_type": ("core.battle.sim.deck", "parse_card_type"),
    "GreedyPlanner": ("core.battle.sim.planner", "GreedyPlanner"),
    "CardAction": ("core.battle.sim.planner", "CardAction"),
    "SkillAction": ("core.battle.sim.planner", "SkillAction"),
    "TurnPlan": ("core.battle.sim.planner", "TurnPlan"),
    "EnemyActor": ("core.battle.sim.party", "EnemyActor"),
    "PartyState": ("core.battle.sim.party", "PartyState"),
    "ServantActor": ("core.battle.sim.party", "ServantActor"),
    "SkillSlot": ("core.battle.sim.party", "SkillSlot"),
    "living_enemies": ("core.battle.sim.party", "living_enemies"),
    "AttackCard": ("core.battle.sim.combat", "AttackCard"),
    "AttackSequenceResult": ("core.battle.sim.combat", "AttackSequenceResult"),
    "CardAttackResult": ("core.battle.sim.combat", "CardAttackResult"),
    "resolve_aoe_np": ("core.battle.sim.combat", "resolve_aoe_np"),
    "resolve_attack_sequence": ("core.battle.sim.combat", "resolve_attack_sequence"),
    "resolve_single_target_card": ("core.battle.sim.combat", "resolve_single_target_card"),
    "EnemyActionResult": ("core.battle.sim.enemy", "EnemyActionResult"),
    "EnemyTurnResult": ("core.battle.sim.enemy", "EnemyTurnResult"),
    "resolve_enemy_action": ("core.battle.sim.enemy", "resolve_enemy_action"),
    "resolve_enemy_turn": ("core.battle.sim.enemy", "resolve_enemy_turn"),
    "SkillCastResult": ("core.battle.sim.skills", "SkillCastResult"),
    "cast_skill": ("core.battle.sim.skills", "cast_skill"),
    "cast_skill_by_slot": ("core.battle.sim.skills", "cast_skill_by_slot"),
    "cast_mc_skill": ("core.battle.sim.skills", "cast_mc_skill"),
    "skill_effects_for": ("core.battle.sim.skills", "skill_effects_for"),
    "CraftEssence": ("core.battle.sim.equipment", "CraftEssence"),
    "MysticCode": ("core.battle.sim.equipment", "MysticCode"),
    "load_ce": ("core.battle.sim.equipment", "load_ce"),
    "load_mc": ("core.battle.sim.equipment", "load_mc"),
    "apply_ce_on_enter": ("core.battle.sim.equipment", "apply_ce_on_enter"),
    "attach_mystic_code": ("core.battle.sim.equipment", "attach_mystic_code"),
}


def __getattr__(name: str) -> Any:
    if name in _LAZY:
        mod_name, attr = _LAZY[name]
        import importlib

        mod = importlib.import_module(mod_name)
        val = getattr(mod, attr)
        globals()[name] = val
        return val
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
