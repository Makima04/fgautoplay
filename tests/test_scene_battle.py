"""BattleActor: skills, command cards, result tap-through, defeat stop."""

from __future__ import annotations

import unittest

import numpy as np

from fgo.battle import Turn
from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect.template import Template
from fgo.device.keymap import key_pos
from fgo.scene import BattleActor, SceneLoop


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template, x: int, y: int) -> np.ndarray:
    h, w = tmpl.bgr.shape[:2]
    image[y : y + h, x : x + w] = tmpl.bgr
    return image


class FakeGrab:
    def __init__(self, frames: list[np.ndarray]) -> None:
        self.frames = frames
        self.i = 0

    def __call__(self) -> np.ndarray:
        image = self.frames[min(self.i, len(self.frames) - 1)]
        self.i += 1
        return image


class FakeTurn:
    """Stub Turn: fixed cards, no enemy tap (target out of range)."""

    target = -1

    def begin_turn(self, vision: object, turn: int) -> None:
        return None

    def skill_actions(self, vision: object) -> list[tuple[int, int, int]]:
        return []

    def select_cards(self, vision: object) -> str:
        return "12345"


class BattleActorTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")
        self.taps: list[tuple[int, int]] = []

    def _loop(self, frames: list[np.ndarray], **kwargs: object) -> SceneLoop:
        return SceneLoop(
            FakeGrab(frames),
            interval=0,
            tap=self.taps.append,
            **kwargs,
        )

    def _attack(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["attack"], 1074, 567)

    def _result(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["result"], 500, 30)

    def _apple(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["apple"], 568, 38)

    def _command(self) -> np.ndarray:
        tmpl = self.bank.get("arts")
        if tmpl is None:
            self.skipTest("arts.png not in CN pack")
        return _paint(_canvas(), tmpl, 80, 537)

    def _defeated(self) -> np.ndarray:
        tmpl = self.bank.get("defeated")
        if tmpl is None:
            self.skipTest("defeated.png not in CN pack")
        return _paint(_canvas(), tmpl, 603, 100)

    def test_attack_frame_taps_attack(self) -> None:
        tick = self._loop([self._attack()]).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_SKILL)
        self.assertIn(tick.act, ("dispatch_skill", "attack"))
        self.assertIn(key_pos("ATTACK"), self.taps)
        self.assertEqual(tick.tap, key_pos("ATTACK"))

    def test_dry_attack_never_taps(self) -> None:
        tick = SceneLoop(FakeGrab([self._attack()]), interval=0).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_SKILL)
        self.assertIsNone(tick.tap)
        self.assertEqual(self.taps, [])

    def test_result_taps_through_once(self) -> None:
        tick = self._loop([self._result()]).tick()
        self.assertEqual(tick.screen, Screen.RESULT)
        self.assertEqual(tick.act, "tap_through")
        self.assertEqual(len(self.taps), 1)
        self.assertEqual(self.taps[0], tick.tap)
        self.assertIsNotNone(tick.tap)

    def test_two_skill_ticks_same_turn(self) -> None:
        turn = Turn()
        begins: list[int] = []
        inner = turn.begin_turn

        def begin_turn(vision: object, n: int) -> None:
            begins.append(n)
            inner(vision, n)

        turn.begin_turn = begin_turn  # type: ignore[method-assign]
        actor = BattleActor(self.taps.append, turn=turn, skill_gap=0)
        detect = Detect(self._attack())
        first = actor.apply(Screen.BATTLE_SKILL, detect, 1)
        self.assertEqual(actor.battle_turn, 1)
        self.assertIs(actor.turn, turn)
        self.assertEqual(begins, [1])
        self.assertIn(first.name, ("dispatch_skill", "attack"))
        second = actor.apply(Screen.BATTLE_SKILL, detect, 2)
        self.assertEqual(actor.battle_turn, 1)
        self.assertIs(actor.turn, turn)
        self.assertEqual(begins, [1])
        self.assertEqual(second.name, "wait")

    def test_skills_then_ally_then_attack(self) -> None:
        class SkillTurn:
            target = -1

            def begin_turn(self, vision: object, turn: int) -> None:
                return None

            def skill_actions(self, vision: object) -> list[tuple[int, int, int]]:
                return [(0, 0, 1), (2, 1, 0)]

            def select_cards(self, vision: object) -> str:
                return "12345"

        actor = BattleActor(self.taps.append, turn=SkillTurn(), skill_gap=0)
        detect = Detect(self._attack())
        act = actor.apply(Screen.BATTLE_SKILL, detect, 1)
        self.assertEqual(act.name, "dispatch_skill")
        self.assertEqual(
            self.taps,
            [key_pos("A"), key_pos("1"), key_pos("K"), key_pos("ATTACK")],
        )

    def test_command_taps_enemy_hp_bar(self) -> None:
        class AimedTurn:
            target = 0

            def begin_turn(self, vision: object, turn: int) -> None:
                return None

            def skill_actions(self, vision: object) -> list[tuple[int, int, int]]:
                return []

            def select_cards(self, vision: object) -> str:
                return "12345"

        actor = BattleActor(self.taps.append, turn=AimedTurn(), skill_gap=0)
        tick = SceneLoop(
            FakeGrab([self._command()]),
            interval=0,
            actor=actor,
        ).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_COMMAND)
        self.assertEqual(self.taps[0], key_pos("\x67"))
        self.assertGreater(self.taps[0][0], 180)
        self.assertEqual(self.taps[1:], [key_pos("1"), key_pos("2"), key_pos("3")])

    def test_command_taps_first_three_cards(self) -> None:
        actor = BattleActor(self.taps.append, turn=FakeTurn())
        tick = SceneLoop(
            FakeGrab([self._command()]),
            interval=0,
            actor=actor,
        ).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_COMMAND)
        self.assertEqual(tick.act, "select_card")
        self.assertEqual(
            self.taps,
            [key_pos("1"), key_pos("2"), key_pos("3")],
        )
        self.assertEqual(tick.tap, key_pos("3"))

    def test_ap_empty_stops_without_taps(self) -> None:
        last = self._loop([self._apple()]).tick()
        self.assertEqual(last.screen, Screen.AP_EMPTY)
        self.assertEqual(last.stop, "ap_empty")
        self.assertEqual(self.taps, [])

    def test_defeat_stops_without_taps(self) -> None:
        last = self._loop([self._defeated()]).tick()
        self.assertEqual(last.screen, Screen.DEFEAT)
        self.assertEqual(last.stop, "defeat")
        self.assertEqual(self.taps, [])


if __name__ == "__main__":
    unittest.main()
