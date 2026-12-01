"""Detect probes. Synthetic matching plus optional artifacts/raw checks."""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates, match
from fgo.detect.probes import REQUIRED_TEMPLATES
from fgo.detect.template import Template, assets_dir, compare, find

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"

RAW_SCREEN = {
    "01_home": Screen.HOME,
    "02_chapter": Screen.HOME,
    "03_map": Screen.STORY_MAP,
    "04_new_node": Screen.STORY_MAP,
    "05_skip": Screen.STORY,
    "06_close": Screen.DIALOG,
    "07_quest": Screen.QUEST_DETAIL,
    "08_support": Screen.SUPPORT,
    "09_formation": Screen.FORMATION,
    "10_attack": Screen.BATTLE_SKILL,
    "11_result": Screen.RESULT,
    "12_apple": Screen.AP_EMPTY,
    "12_result": Screen.RESULT,
}


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template, x: int, y: int) -> np.ndarray:
    h, w = tmpl.bgr.shape[:2]
    image[y : y + h, x : x + w] = tmpl.bgr
    return image


class TemplateBankTests(unittest.TestCase):
    def test_cn_pack_loads(self) -> None:
        bank = load_templates("CN")
        for name in REQUIRED_TEMPLATES:
            self.assertIn(name, bank, name)
            tw, th = bank[name].size
            self.assertGreater(tw, 20)
            self.assertGreater(th, 16)
            self.assertLess(tw, 400)
            self.assertLess(th, 120)

    def test_network_absent(self) -> None:
        self.assertFalse((assets_dir("CN") / "network.png").exists())

    def test_missing_region_empty(self) -> None:
        self.assertEqual(load_templates("JP"), {})


class MatchPrimitiveTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmpl = Template(
            "blob",
            np.full((20, 40, 3), (0, 0, 255), dtype=np.uint8),
            None,
        )

    def test_finds_painted_blob(self) -> None:
        image = _canvas()
        _paint(image, self.tmpl, 200, 100)
        hit = match(image, self.tmpl, (0, 0, LOGIC_WIDTH, LOGIC_HEIGHT))
        self.assertTrue(hit.found)
        self.assertLess(hit.score, 1e-6)
        self.assertEqual(hit.top_left, (200, 100))
        self.assertEqual(hit.center, (220, 110))
        self.assertEqual(find(image, self.tmpl), (220, 110))

    def test_empty_canvas_misses(self) -> None:
        self.assertFalse(compare(_canvas(), self.tmpl))

    def test_roi_too_small(self) -> None:
        image = _canvas()
        _paint(image, self.tmpl, 200, 100)
        hit = match(image, self.tmpl, (0, 0, 10, 10))
        self.assertFalse(hit.found)
        self.assertEqual(hit.score, 1.0)


class DetectApiTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")

    def test_needs_image_or_screenshot(self) -> None:
        with self.assertRaises(ValueError):
            Detect()

    def test_inject_and_setup(self) -> None:
        frame = _canvas()
        Detect.screenshot = lambda: frame
        try:
            detect = Detect()
            self.assertIs(detect.im, frame)
            other = _canvas()
            detect.inject(other)
            self.assertIs(detect.im, other)
        finally:
            Detect.screenshot = None

    def test_missing_network_is_false(self) -> None:
        detect = Detect(_canvas())
        hit = detect.hit("network")
        self.assertTrue(hit.missing)
        self.assertFalse(hit.found)
        self.assertFalse(detect.is_network())
        self.assertEqual(detect.classify(), Screen.UNKNOWN)

    def test_home_template_classifies(self) -> None:
        image = _canvas()
        _paint(image, self.bank["home"], 74, 25)
        detect = Detect(image)
        self.assertTrue(detect.is_home())
        self.assertEqual(detect.classify(), Screen.HOME)
        self.assertFalse(detect.is_story_map())

    def test_result_accepts_either_page(self) -> None:
        image = _canvas()
        _paint(image, self.bank["result_drop"], 153, 32)
        detect = Detect(image)
        self.assertTrue(detect.is_result())
        self.assertEqual(detect.classify(), Screen.RESULT)

    def test_exit_dialog_is_confirm(self) -> None:
        image = _canvas()
        _paint(image, self.bank["confirm_exit"], 515, 536)
        detect = Detect(image)
        self.assertEqual(detect.classify(), Screen.DIALOG)
        self.assertEqual(detect.find_confirm(), (515 + 125, 536 + 27))

    def test_close_dialog_is_confirm(self) -> None:
        image = _canvas()
        _paint(image, self.bank["confirm_close"], 162, 594)
        detect = Detect(image)
        self.assertEqual(detect.classify(), Screen.DIALOG)
        self.assertIsNotNone(detect.find_confirm())


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class RawProbeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        Detect.clear_cache()

    def _detect(self, stem: str) -> Detect:
        path = RAW_DIR / f"{stem}.png"
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image, str(path))
        assert image is not None
        self.assertEqual((image.shape[1], image.shape[0]), (LOGIC_WIDTH, LOGIC_HEIGHT))
        return Detect(image)

    def test_classifies_each_raw(self) -> None:
        for stem, screen in RAW_SCREEN.items():
            with self.subTest(stem=stem):
                self.assertEqual(self._detect(stem).classify(), screen)

    def test_quest_overlay_is_not_map(self) -> None:
        detect = self._detect("07_quest")
        self.assertTrue(detect.is_quest_detail())
        self.assertFalse(detect.is_story_map())
        self.assertIsNone(detect.find_next_node())

    def test_map_finds_next_node(self) -> None:
        detect = self._detect("04_new_node")
        pos = detect.find_next_node()
        self.assertIsNotNone(pos)
        assert pos is not None
        self.assertTrue(40 < pos[0] < 1260)
        self.assertTrue(70 < pos[1] < 640)

    def test_chapter_list_finds_banner(self) -> None:
        detect = self._detect("02_chapter")
        self.assertTrue(detect.is_home())
        self.assertTrue(detect.is_chapter_list())
        self.assertIsNotNone(detect.find_chapter_next())

    def test_skip_confirm_is_dialog_not_story(self) -> None:
        detect = self._detect("06_close")
        self.assertTrue(detect.is_dialog())
        self.assertFalse(detect.is_story())
        self.assertEqual(detect.classify(), Screen.DIALOG)

    def test_unknown_without_close_template(self) -> None:
        self.assertEqual(self._detect("06b_dialog").classify(), Screen.UNKNOWN)

    def test_priority_apple_over_map_chrome(self) -> None:
        self.assertEqual(self._detect("12_apple").classify(), Screen.AP_EMPTY)

    def test_short_circuit_matches_full_inspect_on_all_raw_frames(self) -> None:
        for path in sorted(RAW_DIR.glob("*.png")):
            image = cv2.imread(str(path), cv2.IMREAD_COLOR)
            assert image is not None
            detect = Detect(image)
            fast_screen, fast_hits = detect.inspect()
            full_screen, full_hits = detect.inspect(full=True)
            with self.subTest(frame=path.name):
                self.assertEqual(fast_screen, full_screen)
                self.assertNotIn("chapter_next", fast_hits)
                self.assertNotIn("next_node", fast_hits)
                self.assertIn("chapter_next", full_hits)
                self.assertIn("next_node", full_hits)


class InspectShortCircuitTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")

    def test_inspect_stops_on_first_priority_hit(self) -> None:
        image = _canvas()
        _paint(image, self.bank["apple"], 568, 38)
        detect = Detect(image)
        probed: list[str] = []
        orig_hit = detect.hit

        def spy_hit(name: str):
            probed.append(name)
            return orig_hit(name)

        detect.hit = spy_hit  # type: ignore[method-assign]
        screen, hits = detect.inspect()
        self.assertEqual(screen, Screen.AP_EMPTY)
        self.assertEqual(probed, ["network", "apple"])
        self.assertEqual(set(hits), {"network", "apple"})

    def test_report_still_evaluates_all_probes(self) -> None:
        image = _canvas()
        _paint(image, self.bank["apple"], 568, 38)
        report = Detect(image).report()
        self.assertEqual(report["screen"], "AP_EMPTY")
        self.assertIn("home", report["hits"])  # type: ignore[operator]
        self.assertIn("next_node", report["hits"])  # type: ignore[operator]


if __name__ == "__main__":
    unittest.main()
