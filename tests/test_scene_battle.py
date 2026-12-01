"""BattleActor: skills, command cards, result tap-through, defeat stop."""

from __future__ import annotations

import contextlib
import unittest
from unittest.mock import patch

import numpy as np

import fgo.support.digits as digits
from fgo.battle import HeuristicPolicy, SkillAction, Turn
from fgo.battle.turn import UNKNOWN
from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect import battle as battle_vision
from fgo.detect.template import Template
from fgo.device.keymap import key_pos
from fgo.scene import BattleActor, SceneLoop


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _no_ocr():
    """Force both OCR paths to fail, whether or not pponnxcr is installed."""
    stack = contextlib.ExitStack()
    stack.enter_context(patch.object(battle_vision, "_ocr_engine", lambda: None))
    stack.enter_context(patch.object(digits, "read_number", lambda *a, **k: None))
    return stack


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
        policy = HeuristicPolicy.from_turn(turn)
        actor = BattleActor(self.taps.append, policy=policy, skill_gap=0)
        detect = Detect(self._attack())
        first = actor.apply(Screen.BATTLE_SKILL, detect, 1)
        self.assertEqual(actor.battle_turn, 1)
        self.assertIs(actor.policy, policy)
        self.assertEqual(begins, [1])
        self.assertIn(first.name, ("dispatch_skill", "attack"))
        second = actor.apply(Screen.BATTLE_SKILL, detect, 2)
        self.assertEqual(actor.battle_turn, 1)
        self.assertIs(actor.policy, policy)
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

        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(SkillTurn()),
            skill_gap=0,
        )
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

        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(AimedTurn()),
            skill_gap=0,
        )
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
        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(FakeTurn()),
        )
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


class SentinelPassthroughTests(unittest.TestCase):
    """BattleActor hands Detect's sentinels to policy untouched (no 0/False coercion)."""

    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")
        self.taps: list[tuple[int, int]] = []

    def _command(self) -> np.ndarray:
        tmpl = self.bank.get("arts")
        if tmpl is None:
            self.skipTest("arts.png not in CN pack")
        return _paint(_canvas(), tmpl, 80, 537)

    def test_vision_sentinels_reach_turn_unchanged(self) -> None:
        class RecordingTurn:
            target = UNKNOWN

            def __init__(self) -> None:
                self.inner = Turn()
                self.seen: dict[str, object] = {}

            def begin_turn(self, vision: object, turn: int) -> None:
                self.seen["enemy_hp"] = [vision.get_enemy_hp(i) for i in range(6)]  # type: ignore[attr-defined]
                self.seen["servant_hp"] = [vision.get_field_servant_hp(i) for i in range(3)]  # type: ignore[attr-defined]
                self.seen["servant_np"] = [vision.get_field_servant_np(i) for i in range(3)]  # type: ignore[attr-defined]
                self.seen["card_color"] = list(vision.get_card_color())  # type: ignore[attr-defined]
                self.inner.begin_turn(vision, turn)

            def skill_actions(self, vision: object) -> list[tuple[int, int, int]]:
                return []

            def select_cards(self, vision: object) -> str:
                return "12345"

        turn = RecordingTurn()
        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(turn),
            skill_gap=0,
        )
        detect = Detect(_canvas())
        with _no_ocr(), patch.object(battle_vision, "cardstrip", None):
            actor.apply(Screen.BATTLE_SKILL, detect, 1)
        # UNKNOWN (-1) survives; only the non-existent enemy slots 3-5 stay 0.
        self.assertEqual(turn.seen["enemy_hp"], [UNKNOWN, UNKNOWN, UNKNOWN, 0, 0, 0])
        self.assertEqual(turn.seen["servant_hp"], [UNKNOWN] * 3)
        self.assertEqual(turn.seen["servant_np"], [UNKNOWN] * 3)
        self.assertEqual(turn.seen["card_color"], [UNKNOWN] * 5)

    def test_command_unknown_target_taps_no_enemy(self) -> None:
        class UnknownTargetTurn(FakeTurn):
            target = UNKNOWN

        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(UnknownTargetTurn()),
        )
        tick = SceneLoop(FakeGrab([self._command()]), interval=0, actor=actor).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_COMMAND)
        self.assertEqual(self.taps, [key_pos("1"), key_pos("2"), key_pos("3")])

    def test_command_out_of_range_target_taps_no_enemy(self) -> None:
        class OffBoardTurn(FakeTurn):
            target = 9

        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(OffBoardTurn()),
        )
        tick = SceneLoop(FakeGrab([self._command()]), interval=0, actor=actor).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_COMMAND)
        self.assertEqual(self.taps, [key_pos("1"), key_pos("2"), key_pos("3")])

    def test_real_turn_survives_all_unknown_vision(self) -> None:
        """Blank command frame: every getter is UNKNOWN and nothing crashes."""
        actor = BattleActor(self.taps.append, policy=HeuristicPolicy(), skill_gap=0)
        with _no_ocr(), patch.object(battle_vision, "cardstrip", None):
            tick = SceneLoop(FakeGrab([self._command()]), interval=0, actor=actor).tick()
        self.assertEqual(tick.screen, Screen.BATTLE_COMMAND)
        self.assertEqual(tick.act, "select_card")
        self.assertEqual(self.taps[-3:], [key_pos("1"), key_pos("2"), key_pos("3")])


class BattleStateAndTurnLimitTests(unittest.TestCase):
    """Policy survives transient overlays/black frames and enforces stop/turn limits."""

    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")
        self.taps: list[tuple[int, int]] = []

    def _attack(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["attack"], 1074, 567)

    def _command(self) -> np.ndarray:
        tmpl = self.bank.get("arts")
        if tmpl is None:
            self.skipTest("arts.png not in CN pack")
        return _paint(_canvas(), tmpl, 80, 537)

    def _dialog(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["confirm_yes"], 700, 500)

    def _result(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["result"], 500, 30)

    def test_dialog_and_unknown_during_skill_phase_preserve_policy(self) -> None:
        begins: list[int] = []

        class CountingTurn(FakeTurn):
            def begin_turn(self, vision: object, turn: int) -> None:
                begins.append(turn)

        turn = CountingTurn()
        policy = HeuristicPolicy.from_turn(turn)
        actor = BattleActor(self.taps.append, policy=policy, skill_gap=0)
        attack_detect = Detect(self._attack())
        dialog_detect = Detect(self._dialog())
        blank_detect = Detect(_canvas())

        first = actor.apply(Screen.BATTLE_SKILL, attack_detect, 1)
        self.assertEqual(first.name, "attack")
        self.assertEqual(actor.battle_turn, 1)
        self.assertIs(actor.policy, policy)

        # Transient popup + black frame inside the same skill phase must not reset policy.
        actor.apply(Screen.DIALOG, dialog_detect, 1)
        actor.apply(Screen.UNKNOWN, blank_detect, 1)
        self.assertIs(actor.policy._turn, turn)  # type: ignore[attr-defined]
        self.assertEqual(actor.battle_turn, 1)

        # Returning to BATTLE_SKILL keeps _skills_done=True (does not re-open turn 1).
        again = actor.apply(Screen.BATTLE_SKILL, attack_detect, 1)
        self.assertEqual(again.name, "wait")
        self.assertEqual(begins, [1])
        self.assertEqual(actor.battle_turn, 1)

    def test_unknown_animation_and_network_between_turns_preserve_policy(self) -> None:
        begins: list[int] = []

        class CountingTurn(FakeTurn):
            def begin_turn(self, vision: object, turn: int) -> None:
                begins.append(turn)

        turn = CountingTurn()
        policy = HeuristicPolicy.from_turn(turn)
        actor = BattleActor(self.taps.append, policy=policy, skill_gap=0)
        attack_detect = Detect(self._attack())
        cmd_detect = Detect(_canvas())

        actor.apply(Screen.BATTLE_SKILL, attack_detect, 1)
        actor.apply(Screen.BATTLE_COMMAND, cmd_detect, 1)
        actor.apply(Screen.UNKNOWN, cmd_detect, 1)
        actor.apply(Screen.UNKNOWN, cmd_detect, 2)
        actor.apply(Screen.NETWORK, cmd_detect, 1)

        self.assertIs(actor.policy._turn, turn)  # type: ignore[attr-defined]
        self.assertEqual(actor.battle_turn, 1)

        actor.apply(Screen.BATTLE_SKILL, attack_detect, 1)
        self.assertIs(actor.policy._turn, turn)  # type: ignore[attr-defined]
        self.assertEqual(actor.battle_turn, 2)
        self.assertEqual(begins, [1, 2])

    def test_result_and_home_reset_policy_state(self) -> None:
        for exit_screen in (Screen.RESULT, Screen.HOME):
            with self.subTest(exit_screen=exit_screen):
                turn = FakeTurn()
                policy = HeuristicPolicy.from_turn(turn)
                actor = BattleActor(self.taps.append, policy=policy, skill_gap=0)
                detect = Detect(self._attack())
                actor.apply(Screen.BATTLE_SKILL, detect, 1)
                self.assertEqual(actor.battle_turn, 1)

                actor.apply(exit_screen, Detect(self._result()), 1)
                self.assertIsNot(policy._turn, turn)
                self.assertIsInstance(policy._turn, Turn)
                self.assertEqual(actor.battle_turn, 0)

    def test_policy_take_stop_and_mid_fight_guard(self) -> None:
        class StrictScriptStub:
            target = -1

            def __init__(self, stop_on_begin: str | None = None) -> None:
                self._stop_on_begin = stop_on_begin
                self._stop: str | None = None

            def reset(self) -> None:
                self._stop = None

            def begin_turn(self, vision: object, turn: int) -> None:
                self._stop = self._stop_on_begin

            def skill_actions(self, vision: object) -> list[SkillAction]:
                return [SkillAction("servant", 0, 0, 0)]

            def select_cards(self, vision: object) -> str:
                return "12345"

            def take_stop(self) -> str | None:
                return self._stop

            def allows_mid_fight(self) -> bool:
                return False

        # Mid-fight without seeing setup stops immediately even in dry-run (tap=None).
        dry_actor = BattleActor(None, policy=StrictScriptStub(), skill_gap=0)
        act = dry_actor.apply(Screen.BATTLE_SKILL, Detect(_canvas()), 1)
        self.assertEqual(act.stop, "farm_not_at_start")

        # After seeing FORMATION, take_stop() stops before tapping skills or ATTACK.
        actor = BattleActor(
            self.taps.append,
            policy=StrictScriptStub(stop_on_begin="farm_desync"),
            skill_gap=0,
        )
        actor.apply(Screen.FORMATION, Detect(_canvas()), 1)
        act = actor.apply(Screen.BATTLE_SKILL, Detect(_canvas()), 1)
        self.assertEqual(act.stop, "farm_desync")
        self.assertEqual(self.taps, [])

    def test_max_turns_stops_before_tapping_and_dumps(self) -> None:
        dumped: list[str] = []
        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(FakeTurn()),
            skill_gap=0,
            max_turns=2,
        )
        frames = [
            self._attack(),
            self._command(),
            _canvas(),  # UNKNOWN animation frame between turn 1 and turn 2
            self._attack(),
            self._command(),
            _canvas(),  # UNKNOWN animation frame between turn 2 and turn 3
            self._attack(),  # turn 3 exceeds max_turns=2 -> stop before tapping
        ]
        loop = SceneLoop(
            FakeGrab(frames),
            interval=0,
            actor=actor,
            dump=lambda _im, reason: dumped.append(reason),
        )
        last = loop.run(ticks=len(frames))
        self.assertEqual(last.screen, Screen.BATTLE_SKILL)
        self.assertEqual(last.act, "turn_limit")
        self.assertEqual(last.stop, "turn_limit")
        self.assertEqual(actor.battle_turn, 2)
        self.assertEqual(dumped, ["turn_limit"])
        # Only turns 1 and 2 tapped (1 ATTACK + 3 cards each = 8 taps total).
        self.assertEqual(len(self.taps), 8)

    def test_scene_loop_forwards_max_turns(self) -> None:
        loop = SceneLoop(
            FakeGrab([self._attack()]),
            interval=0,
            tap=self.taps.append,
            max_turns=5,
        )
        self.assertIsInstance(loop.actor, BattleActor)
        self.assertEqual(loop.actor.max_turns, 5)  # type: ignore[attr-defined]

    def test_max_turns_disabled_when_none_or_zero(self) -> None:
        for cap in (None, 0):
            with self.subTest(max_turns=cap):
                actor = BattleActor(
                    self.taps.append,
                    policy=HeuristicPolicy.from_turn(FakeTurn()),
                    skill_gap=0,
                    max_turns=cap,
                )
                detect = Detect(_canvas())
                for expected_turn in (1, 2, 3):
                    act = actor.apply(Screen.BATTLE_SKILL, detect, 1)
                    self.assertIsNone(act.stop)
                    self.assertEqual(actor.battle_turn, expected_turn)
                    actor.apply(Screen.BATTLE_COMMAND, detect, 1)

    def test_max_turns_resets_after_result(self) -> None:
        actor = BattleActor(
            self.taps.append,
            policy=HeuristicPolicy.from_turn(FakeTurn()),
            skill_gap=0,
            max_turns=1,
        )
        detect = Detect(_canvas())
        first = actor.apply(Screen.BATTLE_SKILL, detect, 1)
        self.assertIsNone(first.stop)
        actor.apply(Screen.BATTLE_COMMAND, detect, 1)
        actor.apply(Screen.RESULT, Detect(self._result()), 1)
        self.assertEqual(actor.battle_turn, 0)
        next_fight = actor.apply(Screen.BATTLE_SKILL, detect, 1)
        self.assertIsNone(next_fight.stop)
        self.assertEqual(actor.battle_turn, 1)


if __name__ == "__main__":
    unittest.main()
