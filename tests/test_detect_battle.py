"""Battle-vision methods on Detect. Optional templates must degrade."""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect.probes import OPTIONAL_TEMPLATES, REQUIRED_TEMPLATES
from fgo.detect.template import Template

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"

BATTLE_OPTIONAL = ("arts", "quick", "buster", "defeated")


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template, x: int, y: int) -> np.ndarray:
    h, w = tmpl.bgr.shape[:2]
    image[y : y + h, x : x + w] = tmpl.bgr
    return image


def _read_raw(stem: str) -> np.ndarray:
    path = RAW_DIR / f"{stem}.png"
    image = cv2.imread(str(path), cv2.IMREAD_COLOR)
    if image is None:
        raise FileNotFoundError(path)
    return image


class OptionalTemplatePolicyTests(unittest.TestCase):
    def test_battle_templates_not_required(self) -> None:
        required = set(REQUIRED_TEMPLATES)
        for name in BATTLE_OPTIONAL:
            self.assertIn(name, OPTIONAL_TEMPLATES)
            self.assertNotIn(name, required)
        self.assertNotIn("network", required)
        self.assertIn("attack", required)
        self.assertIn("result", required)


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class AttackFrameTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        Detect.clear_cache()
        cls.detect = Detect(_read_raw("10_attack"))

    def test_skill_screen_not_command(self) -> None:
        self.assertTrue(self.detect.is_battle_skill())
        self.assertTrue(self.detect.is_turn_begin())
        self.assertFalse(self.detect.is_battle_command())
        self.assertEqual(self.detect.classify(), Screen.BATTLE_SKILL)

    def test_card_and_skill_types(self) -> None:
        colors = self.detect.get_card_color()
        self.assertEqual(len(colors), 5)
        self.assertTrue(all(isinstance(c, int) for c in colors))
        hougu = self.detect.is_hougu_ready()
        self.assertEqual(len(hougu), 3)
        self.assertTrue(all(isinstance(flag, bool) for flag in hougu))
        self.assertIsInstance(self.detect.is_skill_ready(0, 0), bool)

    def test_remaining_api_does_not_raise(self) -> None:
        detect = self.detect
        self.assertIsInstance(detect.get_stage(), int)
        self.assertIsInstance(detect.get_stage_total(), int)
        self.assertGreaterEqual(detect.get_stage(), 1)
        self.assertGreaterEqual(detect.get_stage_total(), 1)
        field0 = detect.get_field_servant(0)
        self.assertIsInstance(field0, int)
        self.assertGreaterEqual(field0, 0)
        self.assertFalse(detect.is_servant_dead(1))
        self.assertIsInstance(detect.get_field_servant_hp(0), int)
        self.assertIsInstance(detect.get_field_servant_np(0), int)
        self.assertIsInstance(detect.get_enemy_hp(0), int)
        np_pair = detect.get_enemy_np(0)
        self.assertIsInstance(np_pair, tuple)
        self.assertEqual(len(np_pair), 2)
        self.assertEqual(len(detect.is_card_sealed()), 5)
        self.assertEqual(len(detect.get_card_resist()), 8)
        self.assertEqual(len(detect.get_card_critical_rate()), 5)
        cards = detect.get_card_servant([1, 2, 3])
        self.assertEqual(len(cards), 5)
        self.assertTrue(all(isinstance(n, int) and n >= 0 for n in cards))
        self.assertIsInstance(detect.is_servant_friend(0), bool)
        self.assertFalse(detect.is_defeat())


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class ResultAndMapTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        Detect.clear_cache()

    def test_result_not_defeat(self) -> None:
        detect = Detect(_read_raw("11_result"))
        self.assertFalse(detect.is_defeat())
        self.assertFalse(detect.is_battle_command())
        self.assertEqual(detect.classify(), Screen.RESULT)

    def test_map_not_battle(self) -> None:
        detect = Detect(_read_raw("03_map"))
        self.assertFalse(detect.is_battle_command())
        self.assertFalse(detect.is_defeat())
        self.assertEqual(detect.classify(), Screen.STORY_MAP)


class DegradeTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()

    def test_empty_bank_returns_defaults(self) -> None:
        detect = Detect(_canvas())
        detect._bank = {}
        self.assertFalse(detect.is_battle_command())
        self.assertFalse(detect.is_defeat())
        self.assertEqual(detect.get_stage(), 1)
        self.assertEqual(detect.get_stage_total(), 1)
        self.assertEqual(detect.get_field_servant(0), 0)
        self.assertFalse(detect.is_servant_dead(0))
        self.assertTrue(detect.is_skill_ready(0, 0))
        self.assertEqual(detect.get_field_servant_np(0), 0)
        self.assertEqual(detect.get_field_servant_hp(0), 0)
        self.assertEqual(detect.get_enemy_hp(0), 0)
        self.assertEqual(detect.get_enemy_np(0), (0, 0))
        self.assertEqual(detect.is_hougu_ready(), [False, False, False])
        self.assertEqual(detect.get_card_color(), [2, 2, 2, 2, 2])
        self.assertEqual(detect.is_card_sealed(), [False] * 5)
        self.assertEqual(detect.get_card_resist(), [0] * 8)
        self.assertEqual(detect.get_card_critical_rate(), [0] * 5)
        self.assertEqual(detect.get_card_servant([]), [0, 0, 0, 0, 0])
        self.assertFalse(detect.is_servant_friend(0))

    def test_cleared_entries_degrade(self) -> None:
        detect = Detect(_canvas())
        detect._bank = dict(detect._bank)
        for name in (
            "arts",
            "quick",
            "buster",
            "still",
            "defeated",
            "hougusealed",
            "charasealed",
            "weak",
            "resist",
            "charge0",
            "charge1",
            "charge2",
        ):
            detect._bank.pop(name, None)
        self.assertFalse(detect.is_battle_command())
        self.assertFalse(detect.is_defeat())
        self.assertTrue(detect.is_skill_ready(1, 2))
        self.assertEqual(detect.get_card_color(), [2, 2, 2, 2, 2])
        self.assertEqual(detect.get_enemy_np(1), (0, 0))


class PaintedCardColorTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")

    def test_painted_arts_is_color_zero(self) -> None:
        tmpl = self.bank.get("arts")
        if tmpl is None:
            self.skipTest("arts.png not in CN pack")
        image = _canvas()
        _paint(image, tmpl, 80, 537)
        detect = Detect(image)
        colors = detect.get_card_color()
        self.assertEqual(len(colors), 5)
        self.assertEqual(colors[0], 0)
        self.assertTrue(detect.is_battle_command())
        self.assertEqual(detect.classify(), Screen.BATTLE_COMMAND)

    def test_painted_quick_and_buster(self) -> None:
        missing = [name for name in ("quick", "buster") if name not in self.bank]
        if missing:
            self.skipTest(f"missing {missing}")
        image = _canvas()
        _paint(image, self.bank["quick"], 80 + 257, 537)
        _paint(image, self.bank["buster"], 80 + 257 * 2, 537)
        detect = Detect(image)
        colors = detect.get_card_color()
        self.assertEqual(colors[1], 1)
        self.assertEqual(colors[2], 2)

    def test_painted_five_card_color_strip(self) -> None:
        missing = [name for name in ("arts", "quick", "buster") if name not in self.bank]
        if missing:
            self.skipTest(f"missing {missing}")
        image = _canvas()
        pattern = ("arts", "quick", "buster", "arts", "quick")
        for i, name in enumerate(pattern):
            _paint(image, self.bank[name], 80 + 257 * i, 537)
        detect = Detect(image)
        self.assertEqual(detect.get_card_color(), [0, 1, 2, 0, 1])
        self.assertEqual(detect.card_color_names(), ["arts", "quick", "buster", "arts", "quick"])

    def test_painted_defeated_classifies(self) -> None:
        tmpl = self.bank.get("defeated")
        if tmpl is None:
            self.skipTest("defeated.png not in CN pack")
        image = _canvas()
        _paint(image, tmpl, 603, 100)
        detect = Detect(image)
        self.assertTrue(detect.is_defeat())
        self.assertEqual(detect.classify(), Screen.DEFEAT)


if __name__ == "__main__":
    unittest.main()
