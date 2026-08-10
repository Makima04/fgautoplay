"""战斗层：指令卡评分、组合选择、数值公式与离线模拟。

Battle layer: card scoring, combo selection, formulas, offline simulator.

New full sim API: ``core.battle.sim`` (``BattleEngine``, ``EngineConfig``).
Legacy facade: ``BattleSimulator`` / ``SimulatorConfig``.
"""

from __future__ import annotations

from typing import Any

from core.battle.deck import CommandCard, CommandDeck, build_deck_from_frontline, parse_card_type
from core.battle.formulas import (
    CombatConstants,
    DamageInput,
    DamageResult,
    calc_damage,
    calc_np_gain_hit,
    calc_star_gen_hit,
    damage_range,
)
from core.battle.loader import load_servant_data
from core.battle.scorer import CardScorer
from core.battle.selector import CardSelector
from core.battle.sim.engine import BattleEngine, EngineConfig
from core.battle.sim.loader import (
    BattleConfig,
    build_config_from_cli,
    load_quest,
    load_quest_enemies,
    load_servant,
    load_team,
    load_team_config,
    load_team_from_dict,
)
from core.battle.simulator import (
    BattleResult,
    BattleSimulator,
    SimulatorConfig,
    simulate,
    simulate_quest,
)
from core.battle.types import CardInfo, ScoredCombo, to_card_info
from core.battle.units import EnemyCombatant, Party, ServantCombatant

try:
    from core.battle.live_policy import LiveBattlePolicy, SkillPlanItem
except Exception:  # pragma: no cover - optional if OpenCV missing in tests
    LiveBattlePolicy = None  # type: ignore[misc, assignment]
    SkillPlanItem = None  # type: ignore[misc, assignment]

__all__ = [
    "CardInfo",
    "ScoredCombo",
    "CardScorer",
    "CardSelector",
    "LiveBattlePolicy",
    "SkillPlanItem",
    "to_card_info",
    "build_card_selector",
    "CombatConstants",
    "DamageInput",
    "DamageResult",
    "calc_damage",
    "calc_np_gain_hit",
    "calc_star_gen_hit",
    "damage_range",
    "BattleConfig",
    "BattleEngine",
    "BattleResult",
    "BattleSimulator",
    "EngineConfig",
    "SimulatorConfig",
    "CommandCard",
    "CommandDeck",
    "Party",
    "ServantCombatant",
    "EnemyCombatant",
    "build_config_from_cli",
    "build_deck_from_frontline",
    "parse_card_type",
    "load_quest",
    "load_quest_enemies",
    "load_servant",
    "load_servant_data",
    "load_team",
    "load_team_config",
    "load_team_from_dict",
    "simulate",
    "simulate_quest",
]


def build_card_selector(priority_config: dict[str, Any] | None = None) -> CardSelector:
    scorer = CardScorer(priority_config)
    return CardSelector(scorer=scorer, select_count=scorer.select_count)
