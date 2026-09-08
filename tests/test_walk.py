"""WalkActor: HOME / STORY_MAP / QUEST / SUPPORT / FORMATION."""

from __future__ import annotations

import unittest

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect.template import Template, assets_dir
from fgo.device.keymap import key_pos
from fgo.scene import MAP_LOST, SceneLoop, WalkActor
from fgo.scene.walk import (
    CHAPTER_SWIPE,
    CHAPTER_TAP_DY,
    MAP_PANS,
    MAP_TAP_DY,
    MAX_HOME_SWIPES,
    MAX_MAP_PANS,
    QUEST_TAP_DY,
)
from fgo.support import SupportConfig, SupportPicker


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template, x: int, y: int) -> np.ndarray:
    h, w = tmpl.bgr.shape[:2]
    image[y : y + h, x : x + w] = tmpl.bgr
    return image


def _center(tmpl: Template, x: int, y: int) -> tuple[int, int]:
    w, h = tmpl.size
    return (x + (w >> 1), y + (h >> 1))


class FakeGrab:
    def __init__(self, frames: list[np.ndarray]) -> None:
        self.frames = frames
        self.i = 0

    def __call__(self) -> np.ndarray:
        image = self.frames[min(self.i, len(self.frames) - 1)]
        self.i += 1
        return image


class WalkTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")
        self.taps: list[tuple[int, int]] = []
        self.swipes: list[tuple[tuple[int, int], tuple[int, int]]] = []

    def _loop(self, frames: list[np.ndarray], **kwargs: object) -> SceneLoop:
        return SceneLoop(
            FakeGrab(frames),
            interval=0,
            tap=self.taps.append,
            swipe=lambda a, b: self.swipes.append((a, b)),
            **kwargs,
        )

    def _home(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["home"], 74, 25)

    def _home_banner(self) -> np.ndarray:
        return _paint(self._home(), self.bank["chapter_next"], 713, 249)

    def _map(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["map"], 40, 22)

    def _map_next(self) -> np.ndarray:
        return _paint(self._map(), self.bank["next_node"], 485, 113)

    def _quest(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["quest"], 780, 158)

    def _attack(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["attack"], 1074, 567)

    def _formation(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["formation"], 1097, 644)

    def test_home_banner_taps_once(self) -> None:
        tick = self._loop([self._home_banner()]).tick()
        self.assertEqual(tick.screen, Screen.HOME)
        self.assertEqual(tick.act, "open_chapter")
        self.assertEqual(self.taps, [tick.tap])
        cx, cy = _center(self.bank["chapter_next"], 713, 249)
        self.assertEqual(self.taps[0], (cx, cy + CHAPTER_TAP_DY))
        self.assertEqual(self.swipes, [])

    def test_home_without_banner_swipes_then_waits(self) -> None:
        last = self._loop([self._home()]).run(ticks=MAX_HOME_SWIPES + 2)
        self.assertEqual(last.screen, Screen.HOME)
        self.assertIsNone(last.stop)
        self.assertEqual(self.taps, [])
        self.assertEqual(self.swipes, [CHAPTER_SWIPE] * MAX_HOME_SWIPES)
        self.assertEqual(last.act, "wait")

    def test_story_map_taps_next_node(self) -> None:
        tick = self._loop([self._map_next()]).tick()
        self.assertEqual(tick.screen, Screen.STORY_MAP)
        self.assertEqual(tick.act, "tap_next")
        self.assertEqual(self.taps, [tick.tap])
        cx, cy = _center(self.bank["next_node"], 485, 113)
        self.assertEqual(self.taps[0], (cx, cy + MAP_TAP_DY))
        self.assertEqual(self.swipes, [])

    def test_story_map_pans_then_map_lost(self) -> None:
        dumped: list[str] = []

        def dump(_image: np.ndarray, reason: str) -> None:
            dumped.append(reason)

        last = self._loop([self._map()], dump=dump).run(ticks=10)
        self.assertEqual(last.screen, Screen.STORY_MAP)
        self.assertEqual(last.stop, MAP_LOST)
        self.assertEqual(last.n, MAX_MAP_PANS + 1)
        self.assertEqual(last.act, MAP_LOST)
        self.assertEqual(self.taps, [])
        self.assertEqual(self.swipes, list(MAP_PANS))
        self.assertEqual(dumped, [MAP_LOST])

    def test_map_lost_ignored_when_not_honored(self) -> None:
        last = self._loop([self._map()], honor_stop=False).run(ticks=6)
        self.assertIsNone(last.stop)
        self.assertEqual(last.n, 6)
        self.assertEqual(self.taps, [])
        self.assertEqual(len(self.swipes), MAX_MAP_PANS)

    def test_quest_detail_taps_overlay(self) -> None:
        tick = self._loop([self._quest()]).tick()
        self.assertEqual(tick.screen, Screen.QUEST_DETAIL)
        self.assertEqual(tick.act, "decide")
        self.assertEqual(self.taps, [tick.tap])
        cx, cy = _center(self.bank["quest"], 780, 158)
        self.assertEqual(self.taps[0], (cx, cy + QUEST_TAP_DY))
        self.assertEqual(self.swipes, [])

    def _support(self) -> np.ndarray:
        return _paint(_canvas(), self.bank["support"], 920, 10)

    def test_battle_and_formation_do_not_act(self) -> None:
        last = self._loop([self._attack(), self._formation()]).run(ticks=2)
        self.assertEqual(last.screen, Screen.FORMATION)
        self.assertEqual(last.act, "start_quest")
        form = _center(self.bank["formation"], 1097, 644)
        self.assertIn(key_pos("ATTACK"), self.taps)
        self.assertEqual(self.taps[-1], last.tap)
        self.assertEqual(self.taps[-1], form)
        self.assertEqual(self.swipes, [])

    def test_support_first_tick_is_class_or_face(self) -> None:
        last = self._loop([self._support()]).run(ticks=4)
        self.assertEqual(last.screen, Screen.SUPPORT)
        self.assertTrue(self.taps or self.swipes)
        for begin, end in self.swipes:
            self.assertNotEqual((begin, end), MAP_PANS[0])

    def test_support_skip_class_taps_painted_face(self) -> None:
        path = assets_dir("CN") / "servants" / "ibuki_douji_berserker" / "face_support_live_strip.png"
        face = cv2.imread(str(path), cv2.IMREAD_COLOR)
        self.assertIsNotNone(face)
        assert face is not None
        cfg = SupportConfig(min_level=0, skill_min=None)
        picker = SupportPicker(cfg, class_clicked=True)
        image = self._support()
        x1, y1, _x2, _y2 = cfg.face_column_roi
        _paint(image, Template("face", face, None), x1, y1 + 80)
        loop = SceneLoop(
            FakeGrab([image]),
            interval=0,
            actor=WalkActor(self.taps.append, lambda a, b: self.swipes.append((a, b)), support=picker),
        )
        tick = loop.tick()
        self.assertEqual(tick.screen, Screen.SUPPORT)
        self.assertEqual(tick.act, "pick_friend")
        self.assertEqual(len(self.taps), 1)
        self.assertTrue(x1 <= self.taps[0][0] <= x1 + face.shape[1])

    def test_dry_never_taps_or_swipes(self) -> None:
        frames = [self._home_banner(), self._map(), self._quest(), self._support(), self._formation()]
        dry = SceneLoop(FakeGrab(frames), interval=0).run(ticks=5)
        self.assertIsNone(dry.tap)
        self.assertEqual(self.taps, [])
        self.assertEqual(self.swipes, [])

        swipes: list[tuple[tuple[int, int], tuple[int, int]]] = []
        SceneLoop(
            FakeGrab(frames),
            interval=0,
            tap=None,
            swipe=lambda a, b: swipes.append((a, b)),
        ).run(ticks=5)
        self.assertEqual(swipes, [])


if __name__ == "__main__":
    unittest.main()
