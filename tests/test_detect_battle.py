"""Battle-vision methods on Detect. Optional templates must degrade.

Sentinel contract under test: an unreadable value is ``battle.UNKNOWN`` (-1),
never a plausible 0 HP (dead) or 2 (Buster). A genuine 0 stays 0.
"""

from __future__ import annotations

import contextlib
import unittest
from pathlib import Path
from unittest.mock import patch

import cv2
import numpy as np

import fgo.support.digits as digits
from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect import battle as battle_vision
from fgo.detect.battle import UNKNOWN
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


def _no_ocr():
    """Force both OCR paths to fail, whether or not pponnxcr is installed."""
    stack = contextlib.ExitStack()
    stack.enter_context(patch.object(battle_vision, "_ocr_engine", lambda: None))
    stack.enter_context(patch.object(digits, "read_number", lambda *a, **k: None))
    return stack


class FakeEngine:
    """Minimal pponnxcr stand-in: returns a fixed single-line string."""

    def __init__(self, text: str) -> None:
        self.text = text

    def ocr_single_line(self, patch: np.ndarray) -> str:
        del patch
        return self.text


class FakeCardStrip:
    """cardstrip stand-in with the real module's two-function surface."""

    def __init__(self, colors: list[int], has_strip: bool = True) -> None:
        self.colors = colors
        self.has_strip = has_strip
        self.slots: list[int] = []

    def has_card_strip(self, image: np.ndarray) -> bool:
        del image
        return self.has_strip

    def card_color(self, image: np.ndarray, slot: int) -> int:
        del image
        self.slots.append(slot)
        return self.colors[slot]


class OptionalTemplatePolicyTests(unittest.TestCase):
    def test_battle_templates_not_required(self) -> None:
        required = set(REQUIRED_TEMPLATES)
        for name in BATTLE_OPTIONAL:
            self.assertIn(name, OPTIONAL_TEMPLATES)
            self.assertNotIn(name, required)
        self.assertNotIn("network", required)
        self.assertIn("attack", required)
        self.assertIn("result", required)


class OcrIntSentinelTests(unittest.TestCase):
    """ocr_int(default=...) keeps its behaviour; default=None surfaces failure."""

    def test_failure_returns_default(self) -> None:
        with _no_ocr():
            self.assertEqual(battle_vision.ocr_int(_canvas(), (10, 10, 40, 40), default=7), 7)
            self.assertEqual(
                battle_vision.ocr_int(_canvas(), (10, 10, 40, 40), default=UNKNOWN), UNKNOWN
            )

    def test_failure_returns_none_when_default_is_none(self) -> None:
        with _no_ocr():
            self.assertIsNone(battle_vision.ocr_int(_canvas(), (10, 10, 40, 40), default=None))

    def test_real_zero_is_not_failure(self) -> None:
        with patch.object(battle_vision, "_ocr_engine", lambda: FakeEngine("0")):
            self.assertEqual(battle_vision.ocr_int(_canvas(), (10, 10, 40, 40), default=None), 0)
            self.assertEqual(battle_vision.get_enemy_hp(_canvas(), 0), 0)
            self.assertEqual(battle_vision.get_field_servant_hp(_canvas(), 0), 0)
            self.assertEqual(battle_vision.get_field_servant_np(_canvas(), 0), 0)


class GetterSentinelTests(unittest.TestCase):
    """Every numeric battle getter distinguishes "unreadable" from 0."""

    def setUp(self) -> None:
        self.image = _canvas()

    def test_hp_and_np_getters_return_unknown(self) -> None:
        with _no_ocr():
            for pos in range(3):
                self.assertEqual(battle_vision.get_enemy_hp(self.image, pos), UNKNOWN)
                self.assertEqual(battle_vision.get_field_servant_hp(self.image, pos), UNKNOWN)
                self.assertEqual(battle_vision.get_field_servant_np(self.image, pos), UNKNOWN)

    def test_enemy_hp_out_of_range_is_absent_slot(self) -> None:
        """pos 3-5 is not an enemy slot: structural 0, not a failed read."""
        with _no_ocr():
            self.assertEqual(battle_vision.get_enemy_hp(self.image, 3), 0)
            self.assertEqual(battle_vision.get_enemy_hp(self.image, -1), 0)

    def test_stage_keeps_safe_default_one(self) -> None:
        """A missing stage number is never a death signal: 1, not UNKNOWN."""
        with _no_ocr():
            self.assertEqual(battle_vision.get_stage(self.image), 1)
            self.assertEqual(battle_vision.get_stage_total(self.image), 1)

    def test_skill_ready_is_fail_safe_when_still_missing(self) -> None:
        detect = Detect(self.image)
        detect._bank = dict(detect._bank)
        detect._bank.pop("still", None)
        self.assertTrue(detect.is_skill_ready(0, 0))

    def test_card_color_name_never_falls_back_to_buster(self) -> None:
        self.assertEqual(battle_vision.card_color_name(0), "arts")
        self.assertEqual(battle_vision.card_color_name(1), "quick")
        self.assertEqual(battle_vision.card_color_name(2), "buster")
        for idx in (-1, -7, 3, 5, 99):
            self.assertEqual(battle_vision.card_color_name(idx), "unknown", idx)

    def test_card_color_names_renders_unknown(self) -> None:
        self.assertEqual(
            battle_vision.card_color_names([UNKNOWN, 0, 1, 2, 9]),
            ["unknown", "arts", "quick", "buster", "unknown"],
        )
        self.assertEqual(battle_vision.card_color_names(), ["arts", "quick", "buster"])


class CardColorPathTests(unittest.TestCase):
    """Both cardstrip-absent and cardstrip-present paths, never dependent on install."""

    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")
        self.image = _canvas()

    def test_no_cardstrip_module_uses_templates(self) -> None:
        tmpl = self.bank.get("arts")
        if tmpl is None:
            self.skipTest("arts.png not in CN pack")
        _paint(self.image, tmpl, 80, 537)
        with patch.object(battle_vision, "cardstrip", None):
            colors = battle_vision.get_card_color(self.image, self.bank)
        self.assertEqual(colors, [0, UNKNOWN, UNKNOWN, UNKNOWN, UNKNOWN])

    def test_no_cardstrip_module_never_fabricates_buster(self) -> None:
        with patch.object(battle_vision, "cardstrip", None):
            colors = battle_vision.get_card_color(self.image, self.bank)
        self.assertEqual(colors, [UNKNOWN] * 5)
        self.assertNotIn(2, colors)

    def test_cardstrip_without_strip_returns_all_unknown(self) -> None:
        fake = FakeCardStrip([0, 1, 2, 0, 1], has_strip=False)
        with patch.object(battle_vision, "cardstrip", fake):
            colors = battle_vision.get_card_color(self.image, self.bank)
        self.assertEqual(colors, [UNKNOWN] * 5)
        self.assertEqual(fake.slots, [])

    def test_cardstrip_answers_are_used(self) -> None:
        fake = FakeCardStrip([1, 2, 0, 2, 1])
        with patch.object(battle_vision, "cardstrip", fake):
            colors = battle_vision.get_card_color(self.image, self.bank)
        self.assertEqual(colors, [1, 2, 0, 2, 1])
        self.assertEqual(fake.slots, [0, 1, 2, 3, 4])

    def test_cardstrip_unknown_slot_falls_back_to_template(self) -> None:
        tmpl = self.bank.get("buster")
        if tmpl is None:
            self.skipTest("buster.png not in CN pack")
        _paint(self.image, tmpl, 80 + 257 * 2, 537)
        fake = FakeCardStrip([UNKNOWN, UNKNOWN, UNKNOWN, UNKNOWN, UNKNOWN])
        with patch.object(battle_vision, "cardstrip", fake):
            colors = battle_vision.get_card_color(self.image, self.bank)
        self.assertEqual(colors, [UNKNOWN, UNKNOWN, 2, UNKNOWN, UNKNOWN])

    def test_cardstrip_errors_degrade_to_unknown(self) -> None:
        class Broken:
            @staticmethod
            def has_card_strip(image: np.ndarray) -> bool:
                del image
                raise RuntimeError("boom")

        with patch.object(battle_vision, "cardstrip", Broken):
            self.assertEqual(battle_vision.get_card_color(self.image, self.bank), [UNKNOWN] * 5)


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
        self.assertTrue(all(c in (UNKNOWN, 0, 1, 2) for c in colors), colors)
        hougu = self.detect.is_hougu_ready()
        self.assertEqual(len(hougu), 3)
        self.assertTrue(all(isinstance(flag, bool) for flag in hougu))
        self.assertIsInstance(self.detect.is_skill_ready(0, 0), bool)

    def test_card_color_is_not_all_buster(self) -> None:
        """Measured: every slot's best template score is 0.32-0.84 vs 0.2 threshold."""
        with patch.object(battle_vision, "cardstrip", None):
            colors = self.detect.get_card_color()
        self.assertEqual(colors, [UNKNOWN] * 5)
        self.assertNotEqual(colors, [2, 2, 2, 2, 2])
        self.assertEqual(self.detect.card_color_names(), ["unknown"] * 5)

    def test_enemy_hp_is_not_a_bare_zero(self) -> None:
        """Enemies on this frame have 9,399 HP; 0 would only mean a genuine read."""
        for pos in range(3):
            hp = self.detect.get_enemy_hp(pos)
            self.assertTrue(hp == UNKNOWN or hp > 0, hp)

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
        self.assertEqual(detect.get_field_servant_np(0), UNKNOWN)
        self.assertEqual(detect.get_field_servant_hp(0), UNKNOWN)
        self.assertEqual(detect.get_enemy_hp(0), UNKNOWN)
        self.assertEqual(detect.get_enemy_np(0), (0, 0))
        self.assertEqual(detect.is_hougu_ready(), [False, False, False])
        with patch.object(battle_vision, "cardstrip", None):
            self.assertEqual(detect.get_card_color(), [UNKNOWN] * 5)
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
        with patch.object(battle_vision, "cardstrip", None):
            self.assertEqual(detect.get_card_color(), [UNKNOWN] * 5)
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
        with patch.object(battle_vision, "cardstrip", None):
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
        with patch.object(battle_vision, "cardstrip", None):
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
        with patch.object(battle_vision, "cardstrip", None):
            self.assertEqual(detect.get_card_color(), [0, 1, 2, 0, 1])
            self.assertEqual(
                detect.card_color_names(), ["arts", "quick", "buster", "arts", "quick"]
            )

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
