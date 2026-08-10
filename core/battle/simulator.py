"""Compatibility facade over ``core.battle.sim.engine``.

Prefer importing from ``core.battle.sim`` for new code.
Old names (``BattleSimulator``, ``SimulatorConfig``) still work.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any

from core.battle.sim.engine import BattleEngine, BattleResult, EngineConfig
from core.battle.sim.loader import load_quest, load_quest_enemies, load_team, load_team_from_dict
from core.battle.sim.planner import GreedyPlanner
from core.battle.sim.state import PartyState
from core.battle.units import Party

# Re-export result type
__all__ = [
    "BattleResult",
    "BattleSimulator",
    "EngineConfig",
    "SimulatorConfig",
    "simulate",
    "simulate_quest",
]


@dataclass
class SimulatorConfig:
    """Legacy config; maps to ``EngineConfig``.

    Default **full mode**: enemy damage ON
    (``ignore_enemy_damage=False`` ↔ ``enable_enemy_damage=True``).
    """

    max_turns: int = 100
    max_turns_per_wave: int = 40
    # DEFAULT False → full mode: enemy damage ON
    ignore_enemy_damage: bool = False
    auto_skills: bool = True
    seed: int | None = 42
    random_mod: float | None = 1.0
    stars_for_full_crit: float = 50.0
    enemy_rough_damage_factor: float = 0.15
    use_expected_stars: bool = True
    # Optional explicit enable (takes precedence if set via field after init)
    enable_enemy_damage: bool | None = None

    def to_engine_config(self) -> EngineConfig:
        if self.enable_enemy_damage is not None:
            enable = bool(self.enable_enemy_damage)
        else:
            enable = not bool(self.ignore_enemy_damage)
        return EngineConfig(
            seed=self.seed,
            max_turns=self.max_turns,
            max_turns_per_wave=self.max_turns_per_wave,
            enable_enemy_damage=enable,
            damage_random=self.random_mod,
            auto_skills=self.auto_skills,
            use_expected_stars=self.use_expected_stars,
            stars_for_full_crit=self.stars_for_full_crit,
            enemy_rough_damage_factor=self.enemy_rough_damage_factor,
        )


class BattleSimulator:
    """Thin wrapper: delegates to ``BattleEngine``."""

    def __init__(
        self,
        party: Party | PartyState | Any,
        waves: list[list[Any]],
        *,
        config: SimulatorConfig | EngineConfig | None = None,
        planner: GreedyPlanner | None = None,
        const: Any = None,
        quest_meta: dict[str, Any] | None = None,
    ) -> None:
        if isinstance(config, EngineConfig):
            eng_cfg = config
            self.config = SimulatorConfig(
                max_turns=eng_cfg.max_turns,
                max_turns_per_wave=eng_cfg.max_turns_per_wave,
                ignore_enemy_damage=not eng_cfg.enable_enemy_damage,
                enable_enemy_damage=eng_cfg.enable_enemy_damage,
                auto_skills=eng_cfg.auto_skills,
                seed=eng_cfg.seed,
                random_mod=eng_cfg.damage_random,
                stars_for_full_crit=eng_cfg.stars_for_full_crit,
                enemy_rough_damage_factor=eng_cfg.enemy_rough_damage_factor,
                use_expected_stars=eng_cfg.use_expected_stars,
            )
        else:
            self.config = config or SimulatorConfig()
            eng_cfg = self.config.to_engine_config()

        self._engine = BattleEngine(
            party,
            waves,
            config=eng_cfg,
            planner=planner,
            const=const,
            quest_meta=quest_meta,
        )
        # Expose common attributes for tests that poke internals
        self.party = self._engine.state.party
        self.waves = self._engine.state.waves
        self.const = self._engine.const
        self.planner = self._engine.planner
        self.quest_meta = self._engine.quest_meta
        self.log = self._engine.state.log
        self.deck = self._engine.state.deck
        self.stars = 0.0
        self.turn = 0

    @classmethod
    def from_quest_and_team(
        cls,
        quest_id: int | str,
        phase: int,
        team: Party | PartyState | dict[str, Any] | str,
        *,
        config: SimulatorConfig | EngineConfig | None = None,
        **kwargs: Any,
    ) -> BattleSimulator:
        if isinstance(team, PartyState):
            party: Any = team
        elif isinstance(team, Party):
            party = team
        elif isinstance(team, dict):
            party = load_team_from_dict(team)
        else:
            party = load_team(team)
        waves = load_quest_enemies(quest_id, phase)
        meta: dict[str, Any] = {}
        try:
            meta = load_quest(quest_id, phase)
        except FileNotFoundError:
            pass
        return cls(party, waves, config=config, quest_meta=meta, **kwargs)

    def run(self) -> BattleResult:
        result = self._engine.run()
        self.stars = self._engine.state.stars
        self.turn = self._engine.state.turn
        self.log = self._engine.state.log
        return result

    # Pass-through helpers used by older smoke tests
    def apply_skill(self, action: Any) -> None:
        self._engine.apply_skill(action)

    def end_of_turn(self, enemies: list[Any] | None = None) -> None:
        if enemies is not None:
            self._engine.state.current_wave_enemies = enemies  # type: ignore[assignment]
        self._engine.end_of_turn()


def simulate_quest(
    quest_id: int | str,
    phase: int,
    team: Party | PartyState | dict[str, Any] | str,
    *,
    config: SimulatorConfig | EngineConfig | None = None,
    seed: int | None = 42,
) -> BattleResult:
    if isinstance(config, EngineConfig):
        cfg: SimulatorConfig | EngineConfig = config
        if seed is not None and isinstance(cfg, EngineConfig):
            cfg.seed = seed
    else:
        cfg = config or SimulatorConfig(seed=seed)
        if seed is not None and isinstance(cfg, SimulatorConfig):
            cfg.seed = seed
    sim = BattleSimulator.from_quest_and_team(quest_id, phase, team, config=cfg)
    return sim.run()


def simulate(
    battle_config: Any,
    *,
    quest: dict[str, Any] | None = None,
) -> BattleResult:
    """Run from ``BattleConfig`` (sim or legacy)."""
    cfg = battle_config
    ignore = bool(getattr(cfg, "ignore_enemy_damage", False))
    enable = getattr(cfg, "enable_enemy_damage", None)
    if enable is None:
        enable = not ignore
    sim_cfg = SimulatorConfig(
        max_turns=int(getattr(cfg, "max_turns", 30)),
        ignore_enemy_damage=not bool(enable),
        enable_enemy_damage=bool(enable),
        seed=getattr(cfg, "seed", 42),
    )
    party = getattr(cfg, "party", None)
    if party is None:
        team_dict = getattr(cfg, "team_dict", None) or {}
        party = load_team_from_dict(team_dict)
    waves = load_quest_enemies(cfg.quest_id, getattr(cfg, "phase", 1))
    meta = quest
    if meta is None:
        try:
            meta = load_quest(cfg.quest_id, getattr(cfg, "phase", 1))
        except FileNotFoundError:
            meta = {}
    sim = BattleSimulator(party, waves, config=sim_cfg, quest_meta=meta or {})
    return sim.run()
