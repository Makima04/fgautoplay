"""BattlePolicy protocol, SkillAction, and HeuristicPolicy adapter."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal, Protocol

from fgo.battle.turn import BattleVision, Turn

Kind = Literal["servant", "master", "order_change", "enemy"]


@dataclass(frozen=True)
class SkillAction:
    kind: Kind = "servant"
    servant: int = 0
    skill: int = 0
    target: int = 0
    swap: tuple[int, int] | None = None
    enemy: int | None = None


class BattlePolicy(Protocol):
    def reset(self) -> None: ...
    def begin_turn(self, vision: BattleVision, turn: int) -> None: ...
    def skill_actions(self, vision: BattleVision) -> list[SkillAction]: ...
    def select_cards(self, vision: BattleVision) -> str: ...
    def take_stop(self) -> str | None: ...
    def allows_mid_fight(self) -> bool: ...

    @property
    def target(self) -> int: ...


class HeuristicPolicy:
    """Thin BattlePolicy adapter wrapping FGO-py Turn for story battles."""

    def __init__(self, turn: Turn | None = None) -> None:
        self._turn: Turn = turn if turn is not None else Turn()

    @classmethod
    def from_turn(cls, turn: object) -> HeuristicPolicy:
        """Wrap an existing Turn or test double exposing Turn's methods."""
        inst = cls()
        inst._turn = turn  # type: ignore[assignment]
        return inst

    def reset(self) -> None:
        self._turn = Turn()

    def begin_turn(self, vision: BattleVision, turn: int) -> None:
        self._turn.begin_turn(vision, turn)

    def skill_actions(self, vision: BattleVision) -> list[SkillAction]:
        return [
            SkillAction("servant", i, j, t)
            for i, j, t in self._turn.skill_actions(vision)
        ]

    def select_cards(self, vision: BattleVision) -> str:
        return self._turn.select_cards(vision)

    def take_stop(self) -> str | None:
        return None

    def allows_mid_fight(self) -> bool:
        return True

    @property
    def target(self) -> int:
        return int(getattr(self._turn, "target", -1))
