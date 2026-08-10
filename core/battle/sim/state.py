"""BattleState: mutable full-battle container for ``BattleEngine``."""

from __future__ import annotations

import random
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any

from core.battle.formulas import CombatConstants
from core.battle.sim.party import EnemyActor, PartyState, ServantActor

if TYPE_CHECKING:
    from core.battle.sim.deck import CommandDeck
    from core.battle.sim.engine import EngineConfig


@dataclass
class BattleState:
    """Mutable full-battle state.

    Fields required by the engine contract:
    party, waves, current_wave_enemies, deck, stars, turn, log, rng,
    config, const, focus_enemy_id
    """

    party: PartyState
    waves: list[list[EnemyActor]]
    current_wave_enemies: list[EnemyActor] = field(default_factory=list)
    deck: Any = None  # CommandDeck
    turn: int = 0
    log: list[str] = field(default_factory=list)
    rng: random.Random = field(default_factory=random.Random)
    config: Any = None  # EngineConfig
    const: CombatConstants = field(default_factory=CombatConstants.from_data)
    focus_enemy_id: str | None = None
    wave_index: int = 0
    crit_map: dict[int, bool] = field(default_factory=dict)

    @property
    def stars(self) -> float:
        return self.party.stars

    @stars.setter
    def stars(self, value: float) -> None:
        self.party.stars = max(0.0, min(99.0, float(value)))

    def append_log(self, msg: str) -> None:
        self.log.append(msg)

    def alive_enemies(self) -> list[EnemyActor]:
        return [e for e in self.current_wave_enemies if e.is_alive]

    def enemy_by_id(self, enemy_id: str | None) -> EnemyActor | None:
        if enemy_id is None:
            return None
        for e in self.current_wave_enemies:
            if e.actor_id == enemy_id:
                return e
        return None

    def set_wave(self, index: int) -> None:
        self.wave_index = index
        if 0 <= index < len(self.waves):
            self.current_wave_enemies = self.waves[index]
        else:
            self.current_wave_enemies = []
        self.focus_enemy_id = None


__all__ = ["BattleState", "EnemyActor", "PartyState", "ServantActor"]
