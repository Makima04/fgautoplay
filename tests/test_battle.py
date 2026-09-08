"""Battle kernel: dispatchSkill / selectCard against FakeVision (no OpenCV, no device)."""

from __future__ import annotations

import unittest
from dataclasses import dataclass, field

from fgo.battle import DEFAULT_SERVANT, Turn, select_cards, skill_actions
from fgo.data import SERVANT_DATA


def _ready(pos: int, skill: int) -> list[list[bool]]:
    grid = [[False, False, False] for _ in range(3)]
    grid[pos][skill] = True
    return grid


@dataclass
class FakeVision:
    stage: int = 1
    stage_total: int = 3
    field_ids: list[int] = field(default_factory=lambda: [0, 0, 0])
    dead: list[bool] = field(default_factory=lambda: [False, False, False])
    skill_ready: list[list[bool]] = field(
        default_factory=lambda: [[False, False, False] for _ in range(3)]
    )
    np: list[int] = field(default_factory=lambda: [0, 0, 0])
    hp: list[int] = field(default_factory=lambda: [10000, 10000, 10000])
    enemy_hp: list[int] = field(default_factory=lambda: [10000, 0, 0, 0, 0, 0])
    enemy_np: list[tuple[int, int]] = field(default_factory=lambda: [(0, 0)] * 6)
    hougu_ready: list[bool] = field(default_factory=lambda: [False, False, False])
    card_color: list[int] = field(default_factory=lambda: [0, 1, 2, 0, 1])
    card_sealed: list[bool] = field(default_factory=lambda: [False] * 5)
    card_resist: list[int] = field(default_factory=lambda: [0] * 8)
    card_crit: list[int] = field(default_factory=lambda: [0] * 5)
    card_owners: list[int] = field(default_factory=lambda: [0, 0, 0, 0, 0])

    def get_stage(self) -> int:
        return self.stage

    def get_stage_total(self) -> int:
        return self.stage_total

    def get_field_servant(self, pos: int) -> int:
        return self.field_ids[pos]

    def is_servant_dead(self, pos: int) -> bool:
        return self.dead[pos]

    def is_skill_ready(self, servant: int, skill: int) -> bool:
        return self.skill_ready[servant][skill]

    def get_field_servant_np(self, pos: int) -> int:
        return self.np[pos]

    def get_field_servant_hp(self, pos: int) -> int:
        return self.hp[pos]

    def get_enemy_hp(self, pos: int) -> int:
        return self.enemy_hp[pos]

    def get_enemy_np(self, pos: int) -> tuple[int, int]:
        return self.enemy_np[pos]

    def is_hougu_ready(self) -> list[bool]:
        return list(self.hougu_ready)

    def get_card_color(self) -> list[int]:
        return list(self.card_color)

    def is_card_sealed(self) -> list[bool]:
        return list(self.card_sealed)

    def get_card_resist(self) -> list[int]:
        return list(self.card_resist)

    def get_card_critical_rate(self) -> list[int]:
        return list(self.card_crit)

    def get_card_servant(self, hint: list[int]) -> list[int]:
        del hint
        return list(self.card_owners)


class DefaultServantTests(unittest.TestCase):
    def test_fallback_shape(self) -> None:
        self.assertEqual(
            DEFAULT_SERVANT,
            (0, 0, 0, 0, 0, (0, 0), ((0, 0), (0, 0), (0, 0))),
        )
        self.assertIn(1, SERVANT_DATA)
        self.assertEqual(SERVANT_DATA[1][4], (2, 0))
        self.assertEqual(SERVANT_DATA[1][5], ((1, 0), (2, 1), (8, 5)))


class SkillActionTests(unittest.TestCase):
    def test_type1_self_buff(self) -> None:
        vision = FakeVision(field_ids=[1, 0, 0], skill_ready=_ready(0, 0))
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.skill_actions(vision), [(0, 0, 1)])
        self.assertEqual(skill_actions(vision, turn), [(0, 0, 1)])

    def test_type2_charge(self) -> None:
        vision = FakeVision(field_ids=[1, 0, 0], skill_ready=_ready(0, 1), np=[100, 100, 100])
        full = Turn()
        full.begin_turn(vision, 1)
        self.assertEqual(full.skill_actions(vision), [])

        vision.np = [50, 100, 100]
        low = Turn()
        low.begin_turn(vision, 1)
        self.assertEqual(low.skill_actions(vision), [(0, 1, 1)])

    def test_type7_heal(self) -> None:
        vision = FakeVision(field_ids=[6, 0, 0], skill_ready=_ready(0, 1), hp=[8000, 10000, 10000])
        high = Turn()
        high.begin_turn(vision, 1)
        self.assertEqual(high.skill_actions(vision), [])

        vision.hp = [5000, 10000, 10000]
        low = Turn()
        low.begin_turn(vision, 1)
        self.assertEqual(low.skill_actions(vision), [(0, 1, 1)])

    def test_type8_evade(self) -> None:
        vision = FakeVision(
            field_ids=[1, 0, 0],
            skill_ready=_ready(0, 2),
            enemy_np=[(2, 2), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)],
        )
        ready = Turn()
        ready.begin_turn(vision, 1)
        self.assertEqual(ready.skill_actions(vision), [(0, 2, 1)])

        vision.enemy_np = [(0, 0)] * 6
        empty = Turn()
        empty.begin_turn(vision, 1)
        self.assertEqual(empty.skill_actions(vision), [])

    def test_unknown_servants_degrade(self) -> None:
        vision = FakeVision()
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.servant, [DEFAULT_SERVANT] * 3)
        self.assertEqual(turn.skill_actions(vision), [])

    def test_countdown_skips_until_begin_turn(self) -> None:
        vision = FakeVision(field_ids=[1, 0, 0], skill_ready=_ready(0, 1), np=[100, 100, 100])
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.skill_actions(vision), [])

        vision.np = [50, 100, 100]
        self.assertEqual(turn.skill_actions(vision), [])

        turn.begin_turn(vision, 2)
        self.assertEqual(turn.skill_actions(vision), [(0, 1, 1)])


class SelectCardTests(unittest.TestCase):
    def test_command_cards_only(self) -> None:
        vision = FakeVision()
        turn = Turn()
        turn.begin_turn(vision, 1)
        keys = turn.select_cards(vision)
        self.assertEqual(len(keys), 5)
        self.assertTrue(set(keys) <= set("12345"))
        self.assertEqual(len(set(keys[:3])), 3)
        self.assertEqual(set(keys[:3]), set(keys[:3]) & set("12345"))
        self.assertEqual(select_cards(vision, turn), keys)

    def test_support_np_leads(self) -> None:
        vision = FakeVision(field_ids=[1, 0, 0], hougu_ready=[True, False, False])
        turn = Turn()
        turn.begin_turn(vision, 1)
        keys = turn.select_cards(vision)
        self.assertEqual(len(keys), 5)
        self.assertEqual(keys[0], "6")
        self.assertTrue(set(keys[1:]) <= set("12345"))


if __name__ == "__main__":
    unittest.main()
