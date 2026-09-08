"""SceneLoop: classify, safe taps, stop rules."""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect.template import Template
from fgo.device.keymap import key_pos
from fgo.scene import INTENDED, STORY_NUDGE, SceneLoop, WalkActor, intended, stop_reason
from fgo.scene.actions import (
    DIALOG_STUCK_AFTER,
    STORY_SWITCH_AFTER,
    UNKNOWN_CLOSE_AFTER,
    UNKNOWN_CLOSE_COOLDOWN,
    SafeActor,
)

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"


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


class PolicyTests(unittest.TestCase):
    def test_every_screen_has_an_intent(self) -> None:
        for screen in Screen:
            self.assertIn(screen, INTENDED)

    def test_ap_empty_stops(self) -> None:
        self.assertEqual(stop_reason(Screen.AP_EMPTY, 0, 20), "ap_empty")
        self.assertEqual(intended(Screen.AP_EMPTY), "stop")

    def test_unknown_needs_streak(self) -> None:
        self.assertIsNone(stop_reason(Screen.UNKNOWN, 19, 20))
        self.assertEqual(stop_reason(Screen.UNKNOWN, 20, 20), "unknown_limit")

    def test_home_does_not_stop(self) -> None:
        self.assertIsNone(stop_reason(Screen.HOME, 100, 20))


class SceneLoopTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")

    def _home(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["home"], 74, 25)

    def _apple(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["apple"], 568, 38)

    def test_classifies_and_counts_streak(self) -> None:
        loop = SceneLoop(FakeGrab([self._home(), self._home()]), interval=0)
        first = loop.tick()
        second = loop.tick()
        self.assertEqual(first.screen, Screen.HOME)
        self.assertEqual(first.streak, 1)
        self.assertEqual(first.intend, "open_chapter")
        self.assertIsNone(first.stop)
        self.assertEqual(second.streak, 2)
        self.assertLess(first.score, 0.05)

    def test_run_ticks_cap(self) -> None:
        grab = FakeGrab([self._home()])
        last = SceneLoop(grab, interval=0).run(ticks=3)
        self.assertEqual(last.n, 3)
        self.assertEqual(grab.i, 3)
        self.assertIsNone(last.stop)

    def test_ap_empty_stops_before_cap(self) -> None:
        grab = FakeGrab([self._home(), self._apple(), self._home()])
        last = SceneLoop(grab, interval=0).run(ticks=10)
        self.assertEqual(last.screen, Screen.AP_EMPTY)
        self.assertEqual(last.stop, "ap_empty")
        self.assertEqual(last.n, 2)
        self.assertEqual(grab.i, 2)

    def test_unknown_limit_dumps(self) -> None:
        dumped: list[str] = []

        def dump(_image: np.ndarray, reason: str) -> None:
            dumped.append(reason)

        last = SceneLoop(
            FakeGrab([_canvas()]),
            interval=0,
            unknown_limit=3,
            dump=dump,
        ).run(ticks=10)
        self.assertEqual(last.stop, "unknown_limit")
        self.assertEqual(last.n, 3)
        self.assertEqual(dumped, ["unknown_limit"])

    def test_without_tap_fn_never_taps(self) -> None:
        loop = SceneLoop(FakeGrab([self._home()]), interval=0)
        tick = loop.tick()
        self.assertIsNone(tick.tap)
        self.assertEqual(tick.act, "open_chapter")

    def _skip(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["skip"], 1156, 20)

    def _dialog(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["confirm_yes"], 791, 535)

    def _attack(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["attack"], 1074, 567)

    def _formation(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["formation"], 1097, 644)

    def test_dialog_taps_yes(self) -> None:
        taps: list[tuple[int, int]] = []
        tick = SceneLoop(
            FakeGrab([self._dialog()]),
            interval=0,
            tap=taps.append,
        ).tick()
        self.assertEqual(tick.screen, Screen.DIALOG)
        self.assertEqual(tick.act, "confirm")
        self.assertEqual(len(taps), 1)
        self.assertEqual(taps[0], tick.tap)

    def test_story_taps_skip(self) -> None:
        taps: list[tuple[int, int]] = []
        tick = SceneLoop(
            FakeGrab([self._skip()]),
            interval=0,
            tap=taps.append,
        ).tick()
        self.assertEqual(tick.screen, Screen.STORY)
        self.assertEqual(tick.act, "skip")
        self.assertEqual(len(taps), 1)
        self.assertGreater(taps[0][0], 1100)
        self.assertLess(taps[0][1], 80)

    def test_story_switches_to_nudge(self) -> None:
        taps: list[tuple[int, int]] = []
        last = SceneLoop(
            FakeGrab([self._skip()]),
            interval=0,
            tap=taps.append,
        ).run(ticks=STORY_SWITCH_AFTER)
        self.assertEqual(last.act, "story_nudge")
        self.assertEqual(taps[-1], STORY_NUDGE)
        self.assertEqual(len(taps), STORY_SWITCH_AFTER)
        self.assertNotEqual(taps[0], STORY_NUDGE)

    def test_dangerous_screens_do_not_tap(self) -> None:
        taps: list[tuple[int, int]] = []
        grab = FakeGrab([self._home(), self._attack(), self._apple()])
        last = SceneLoop(grab, interval=0, tap=taps.append).run(ticks=10)
        self.assertEqual(last.stop, "ap_empty")
        self.assertEqual(last.screen, Screen.AP_EMPTY)
        # home has no banner; attack taps ATTACK; apple stops before apply
        self.assertEqual(taps, [key_pos("ATTACK")])

    def test_unknown_waits(self) -> None:
        taps: list[tuple[int, int]] = []
        tick = SceneLoop(
            FakeGrab([_canvas()]),
            interval=0,
            tap=taps.append,
        ).tick()
        self.assertEqual(tick.screen, Screen.UNKNOWN)
        self.assertEqual(tick.act, "wait")
        self.assertIsNone(tick.tap)
        self.assertEqual(taps, [])

    def _close_button(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["confirm_close"], 300, 640)

    def test_unknown_waits_before_closing(self) -> None:
        taps: list[tuple[int, int]] = []
        actor = SafeActor(taps.append)
        detect = Detect(self._close_button())
        for streak in range(1, UNKNOWN_CLOSE_AFTER):
            self.assertEqual(actor.apply(Screen.UNKNOWN, detect, streak).name, "wait")
        self.assertEqual(taps, [])

    def test_unknown_taps_close_button(self) -> None:
        taps: list[tuple[int, int]] = []
        detect = Detect(self._close_button())
        act = SafeActor(taps.append).apply(Screen.UNKNOWN, detect, UNKNOWN_CLOSE_AFTER)
        self.assertEqual(act.name, "unknown_close")
        self.assertEqual(taps, [act.pos])
        self.assertEqual(act.pos, (300 + 222 // 2, 640 + 54 // 2))

    def test_unknown_close_respects_cooldown(self) -> None:
        taps: list[tuple[int, int]] = []
        actor = SafeActor(taps.append)
        detect = Detect(self._close_button())
        actor.apply(Screen.UNKNOWN, detect, UNKNOWN_CLOSE_AFTER)
        self.assertEqual(len(taps), 1)
        self.assertEqual(
            actor.apply(Screen.UNKNOWN, detect, UNKNOWN_CLOSE_AFTER + 1).name, "wait"
        )
        self.assertEqual(len(taps), 1)
        actor.apply(
            Screen.UNKNOWN, detect, UNKNOWN_CLOSE_AFTER + UNKNOWN_CLOSE_COOLDOWN
        )
        self.assertEqual(len(taps), 2)

    def test_unknown_never_taps_confirm_yes(self) -> None:
        """A 「是」 button must never be tapped on an unseen popup."""
        taps: list[tuple[int, int]] = []
        image = _paint(_canvas(), self.bank["confirm_yes"], 791, 535)
        act = SafeActor(taps.append).apply(
            Screen.UNKNOWN, Detect(image), UNKNOWN_CLOSE_AFTER
        )
        self.assertEqual(act.name, "unknown_close_miss")
        self.assertIsNone(act.pos)
        self.assertEqual(taps, [])

    def test_unknown_close_miss_without_template(self) -> None:
        taps: list[tuple[int, int]] = []
        act = SafeActor(taps.append).apply(
            Screen.UNKNOWN, Detect(_canvas()), UNKNOWN_CLOSE_AFTER
        )
        self.assertEqual(act.name, "unknown_close_miss")
        self.assertEqual(taps, [])

    def test_walk_actor_routes_unknown_to_close(self) -> None:
        taps: list[tuple[int, int]] = []
        act = WalkActor(taps.append).apply(
            Screen.UNKNOWN, Detect(self._close_button()), UNKNOWN_CLOSE_AFTER
        )
        self.assertEqual(act.name, "unknown_close")
        self.assertEqual(taps, [act.pos])

    def test_dialog_stuck_increments_once(self) -> None:
        loop = SceneLoop(FakeGrab([self._dialog()]), interval=0, tap=lambda _p: None)
        for _ in range(DIALOG_STUCK_AFTER - 1):
            self.assertEqual(loop.tick().stuck, 0)
        self.assertEqual(loop.tick().stuck, 1)

    def test_safe_actor_ignores_home(self) -> None:
        detect = Detect(self._home())
        taps: list[tuple[int, int]] = []
        act = SafeActor(taps.append).apply(Screen.HOME, detect, 1)
        self.assertEqual(act.name, "open_chapter")
        self.assertIsNone(act.pos)
        self.assertEqual(taps, [])


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class ReplayRawTests(unittest.TestCase):
    def test_replay_raw_dir_never_taps(self) -> None:
        Detect.clear_cache()
        frames = []
        for path in sorted(RAW_DIR.glob("*.png")):
            image = cv2.imread(str(path), cv2.IMREAD_COLOR)
            self.assertIsNotNone(image, str(path))
            assert image is not None
            frames.append(image)
        grab = FakeGrab(frames)
        last = SceneLoop(grab, interval=0, honor_stop=False).run(ticks=len(frames))
        self.assertEqual(last.n, len(frames))
        self.assertIn(last.screen, Screen)

    def test_unknown_dialog_frame_closes(self) -> None:
        """06b_dialog has no probe match; a close-type button must be tapped."""
        path = RAW_DIR / "06b_dialog.png"
        if not path.is_file():
            self.skipTest("06b_dialog.png not present")
        Detect.clear_cache()
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        assert image is not None
        taps: list[tuple[int, int]] = []
        last = SceneLoop(
            FakeGrab([image]),
            interval=0,
            tap=taps.append,
        ).run(ticks=UNKNOWN_CLOSE_AFTER)
        self.assertEqual(last.screen, Screen.UNKNOWN)
        self.assertEqual(last.act, "unknown_close")
        self.assertEqual(len(taps), 1)
        # Bottom-left dialog button found by a relaxed confirm_close match.
        self.assertEqual(taps, [last.tap])
        self.assertGreater(taps[0][0], 200)
        self.assertLess(taps[0][0], 460)
        self.assertGreater(taps[0][1], 600)


if __name__ == "__main__":
    unittest.main()
