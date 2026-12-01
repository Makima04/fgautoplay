"""Battle kernel: dispatchSkill / selectCard against FakeVision (no OpenCV, no device)."""

from __future__ import annotations

import unittest
from dataclasses import dataclass, field

from fgo.battle import DEFAULT_SERVANT, Turn, select_cards, skill_actions
from fgo.battle.turn import UNKNOWN, _color_chain, _last_living, _living, _np_needs_charge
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


def _score(turn: Turn, card: tuple[int, ...], color: list[int], **overrides: object) -> float:
    """_score_card with a neutral board so only colour terms can differ."""
    kwargs: dict[str, object] = {
        "color": color,
        "sealed": [False] * 5,
        "resist": [1.0] * 5,
        "critical": [0.0] * 5,
        "group": [0] * 5,
        "needs_np": [True, False, False],
        "enemy": [0] * 6,
        "target": 0,
    }
    kwargs.update(overrides)
    return turn._score_card(list(card), **kwargs)  # type: ignore[arg-type]


class UnknownColorTests(unittest.TestCase):
    """UNKNOWN colour must disable every colour bonus, never stand in for Buster."""

    def setUp(self) -> None:
        self.turn = Turn()

    def test_color_chain_is_unknown_when_any_card_is_unknown(self) -> None:
        self.assertEqual(_color_chain([UNKNOWN] * 5, [0, 1, 2]), UNKNOWN)
        self.assertEqual(_color_chain([0, UNKNOWN, 0, 0, 0], [0, 1, 2]), UNKNOWN)
        self.assertEqual(_color_chain([0, 1, 2, 0, 1], [0, 1, 2]), 3)
        self.assertEqual(_color_chain([0] * 5, [0, 1, 2]), 0)
        self.assertEqual(_color_chain([2] * 5, [0, 1, 2]), 2)
        # FGO-py parity: an all-Quick set never gets a chain.
        self.assertEqual(_color_chain([1] * 5, [0, 1, 2]), UNKNOWN)

    def test_unknown_color_scores_no_chain_no_first_bonus(self) -> None:
        """Hand-computed baseline: positions 1.0+1.2+1.4 plus the 1.8 brave term."""
        score = _score(self.turn, (0, 1, 2), [UNKNOWN] * 5)
        self.assertAlmostEqual(score, 5.4, places=9)

    def test_known_buster_chain_scores_higher(self) -> None:
        """All-Buster earns first-card + chain + full brave: 10.86, not 5.4."""
        self.assertAlmostEqual(_score(self.turn, (0, 1, 2), [2] * 5), 10.86, places=9)

    def test_known_arts_chain_scores_higher(self) -> None:
        """All-Arts earns first-card + brave + the Arts-NP term: 9.2, not 5.4."""
        self.assertAlmostEqual(_score(self.turn, (0, 1, 2), [0] * 5), 9.2, places=9)

    def test_unknown_color_is_not_substituted_with_buster(self) -> None:
        unknown = _score(self.turn, (0, 1, 2), [UNKNOWN] * 5)
        buster = _score(self.turn, (0, 1, 2), [2] * 5)
        self.assertLess(unknown, buster)

    def test_select_cards_with_all_unknown_colors_does_not_raise(self) -> None:
        """Regression: 1 << UNKNOWN used to raise ValueError on the first card."""
        vision = FakeVision(card_color=[UNKNOWN] * 5)
        turn = Turn()
        turn.begin_turn(vision, 1)
        keys = turn.select_cards(vision)
        self.assertEqual(len(keys), 5)
        self.assertTrue(set(keys) <= set("12345"))

    def test_select_cards_pads_short_color_list_with_unknown(self) -> None:
        vision = FakeVision(card_color=[2])
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(len(turn.select_cards(vision)), 5)


class UnknownHpTests(unittest.TestCase):
    """UNKNOWN HP is never dead, never living, never a low-HP condition."""

    def test_living_excludes_unknown(self) -> None:
        self.assertEqual(_living([UNKNOWN, 0, 5000, -1]), [5000])
        self.assertEqual(_living([UNKNOWN] * 6), [])

    def test_last_living_never_returns_unknown_slot(self) -> None:
        self.assertEqual(_last_living([0, 5000, 0, 0, 0, UNKNOWN], default=0), 1)
        self.assertEqual(_last_living([0, 0, 0, 0, 0, UNKNOWN], default=3), 3)

    def test_area_np_does_not_turn_unknown_hp_into_zero(self) -> None:
        """Old code did max(0, hp - dmg) on UNKNOWN, i.e. dead, then re-targeted.

        Servant 2 has an area NP (npType 1), so the area-NP damage is subtracted
        from every enemy. The target's known HP drops to 0 and the only other
        non-zero entry is UNKNOWN — which must not be chosen as the new target.
        """
        vision = FakeVision(
            stage=1,
            stage_total=1,
            field_ids=[2, 0, 0],
            hougu_ready=[True, False, False],
            enemy_hp=[5000, 0, 0, 0, 0, UNKNOWN],
        )
        turn = Turn()
        turn.begin_turn(vision, 1)
        keys = turn.select_cards(vision)
        self.assertEqual(turn.target, 0)
        self.assertEqual(keys[0], "6")

    def test_known_values_keep_old_targeting(self) -> None:
        """With readable HP the old rule still holds: move to the last living."""
        vision = FakeVision(
            stage=1,
            stage_total=1,
            field_ids=[2, 0, 0],
            hougu_ready=[True, False, False],
            enemy_hp=[5000, 9399, 0, 0, 0, 0],
        )
        turn = Turn()
        turn.begin_turn(vision, 1)
        turn.select_cards(vision)
        self.assertEqual(turn.target, 1)

    def test_unknown_hp_does_not_shrink_the_known_total(self) -> None:
        """The area-NP HP total sums known HP only; -1 neither adds nor subtracts."""
        vision = FakeVision(
            stage=1,
            stage_total=3,
            field_ids=[2, 0, 0],
            hougu_ready=[True, False, False],
            enemy_hp=[6001, 6000, UNKNOWN, 0, 0, 0],
        )
        turn = Turn()
        turn.begin_turn(vision, 1)
        keys = turn.select_cards(vision)
        self.assertEqual(keys[0], "6")

    def test_unknown_servant_hp_skips_emergency_evade(self) -> None:
        """Servant 17 skill 0 is type 9 (evade when self HP < 3300)."""
        vision = FakeVision(
            field_ids=[17, 0, 0],
            skill_ready=_ready(0, 0),
            hp=[UNKNOWN, 10000, 10000],
        )
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.skill_actions(vision), [])

        vision.hp = [3000, 10000, 10000]
        known = Turn()
        known.begin_turn(vision, 1)
        self.assertEqual(known.skill_actions(vision), [(0, 0, 1)])

    def test_unknown_servant_hp_skips_heal(self) -> None:
        """Servant 17 skill 2 is type 7 (heal the lowest HP ally)."""
        vision = FakeVision(
            field_ids=[17, 0, 0],
            skill_ready=_ready(0, 2),
            hp=[UNKNOWN, 10000, 10000],
        )
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.skill_actions(vision), [])

        vision.hp = [5000, 10000, 10000]
        known = Turn()
        known.begin_turn(vision, 1)
        self.assertEqual(known.skill_actions(vision), [(0, 2, 1)])


class UnknownNpTests(unittest.TestCase):
    """UNKNOWN gauge is neither "needs charge" nor "NP ready"."""

    def test_needs_charge_requires_a_known_gauge(self) -> None:
        self.assertTrue(_np_needs_charge(0))
        self.assertTrue(_np_needs_charge(99))
        self.assertFalse(_np_needs_charge(100))
        self.assertFalse(_np_needs_charge(UNKNOWN))

    def test_unknown_np_does_not_trigger_charge_skill(self) -> None:
        """Servant 1 skill 1 is type 2 mode 1 (charge the lowest gauge)."""
        vision = FakeVision(
            field_ids=[1, 0, 0],
            skill_ready=_ready(0, 1),
            np=[UNKNOWN, 100, 100],
        )
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.skill_actions(vision), [])

    def test_known_zero_np_still_charges(self) -> None:
        vision = FakeVision(field_ids=[1, 0, 0], skill_ready=_ready(0, 1), np=[0, 100, 100])
        turn = Turn()
        turn.begin_turn(vision, 1)
        self.assertEqual(turn.skill_actions(vision), [(0, 1, 1)])

    def test_unknown_np_grants_no_arts_np_bonus(self) -> None:
        vision = FakeVision(field_ids=[1, 0, 0], np=[UNKNOWN, UNKNOWN, UNKNOWN])
        turn = Turn()
        turn.begin_turn(vision, 1)
        keys = turn.select_cards(vision)
        self.assertEqual(len(keys), 5)
        self.assertTrue(set(keys) <= set("12345"))


if __name__ == "__main__":
    unittest.main()
