"""cardstrip: structural command-card detection + banner colour classification.

Three independent layers:

* ``SyntheticPatchTests`` / ``DegenerateInputTests`` / ``SyntheticGridTests``
  run everywhere and pin the pure-function contract.
* ``CorpusNegativeTests`` needs ``artifacts/raw`` and asserts the detector is
  False on all 14 non-command frames, with the discriminating numbers.
* ``RealCommandFrameTests`` is the positive test. There is no BATTLE_COMMAND
  frame in the corpus, so it auto-skips with that reason until one is
  imported with ``tools/import_battle_frame.py``.
"""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import cardstrip
from fgo.detect.cardstrip import (
    CARD_PITCH,
    EDGE_PERSIST,
    MIN_CARDS,
    card_color,
    card_color_rect,
    card_strip_evidence,
    has_card_strip,
)

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"
ASSETS = Path(cardstrip.__file__).resolve().parents[1] / "assets" / "cn"

# FGO glyph hues measured on the shipped banner templates (H/S median):
# Arts 99/255, Quick 43/255, Buster 7/249 in OpenCV's 0..179 hue.
FGO_HUES = {"arts": 99, "quick": 43, "buster": 7}
PURE_BGR = {"arts": (255, 0, 0), "quick": (0, 255, 0), "buster": (0, 0, 255)}
INDEX = {"arts": 0, "quick": 1, "buster": 2}


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, slot: int, bgr: tuple[int, int, int]) -> np.ndarray:
    x1, y1, x2, y2 = card_color_rect(slot)
    image[y1:y2, x1:x2] = bgr
    return image


def _hsv_bgr(hue: int, sat: int = 250, val: int = 200) -> tuple[int, int, int]:
    patch = np.uint8([[[hue, sat, val]]])
    b, g, r = cv2.cvtColor(patch, cv2.COLOR_HSV2BGR)[0, 0]
    return int(b), int(g), int(r)


def _command_model(
    cards: int = 5,
    hues: tuple[int, ...] = (99, 43, 7, 99, 43),
    card_x0: int = 10,
    card_w: int = 232,
    seed: int = 7,
) -> np.ndarray:
    """Synthetic stand-in for the command screen: left-aligned 257-px card grid.

    This is a *geometry model*, not real pixels: the card frames are drawn with
    the pitch/height the FGO-py ROIs imply. It exists so the positive branch of
    ``has_card_strip`` is exercised at all before a real frame is available.
    """
    rng = np.random.default_rng(seed)
    image = _canvas()
    image[:, :] = (24, 26, 30)
    for i in range(cards):
        x = card_x0 + CARD_PITCH * i
        art = rng.integers(40, 220, size=(300, card_w, 3), dtype=np.uint8)
        image[320:620, x : x + card_w] = cv2.GaussianBlur(art, (0, 0), 3)
        cv2.rectangle(image, (x, 320), (x + card_w - 1, 619), (240, 240, 240), 3)
        x1, y1, x2, y2 = card_color_rect(i)
        banner = np.zeros((y2 - y1, x2 - x1, 3), dtype=np.uint8)
        banner[:, :] = (30, 30, 30)
        banner[10:34, 10:40] = _hsv_bgr(hues[i])
        image[y1:y2, x1:x2] = banner
    return image


class SyntheticPatchTests(unittest.TestCase):
    """card_color on painted banners: pure primaries, FGO hues, and abstention."""

    def test_pure_primaries(self) -> None:
        for name, bgr in PURE_BGR.items():
            with self.subTest(colour=name):
                image = _paint(_canvas(), 0, bgr)
                self.assertEqual(card_color(image, 0), INDEX[name])

    def test_fgo_banner_hues(self) -> None:
        for name, hue in FGO_HUES.items():
            with self.subTest(colour=name):
                image = _paint(_canvas(), 2, _hsv_bgr(hue))
                self.assertEqual(card_color(image, 2), INDEX[name])

    def test_every_slot_position(self) -> None:
        image = _canvas()
        for slot, name in enumerate(("arts", "quick", "buster", "arts", "buster")):
            _paint(image, slot, PURE_BGR[name])
        self.assertEqual([card_color(image, i) for i in range(5)], [0, 1, 2, 0, 2])

    def test_grey_and_dark_patches_abstain(self) -> None:
        for value in (0, 64, 128, 200, 255):
            with self.subTest(grey=value):
                image = _paint(_canvas(), 1, (value, value, value))
                self.assertEqual(card_color(image, 1), -1)

    def test_low_saturation_tint_abstains(self) -> None:
        """Card art and the battle background sit at S 57..143; that is not a glyph."""
        image = _paint(_canvas(), 3, _hsv_bgr(99, sat=140, val=230))
        self.assertEqual(card_color(image, 3), -1)

    def test_off_window_hue_abstains(self) -> None:
        for hue in (25, 27, 86, 142, 150, 160):
            with self.subTest(hue=hue):
                image = _paint(_canvas(), 0, _hsv_bgr(hue))
                self.assertEqual(card_color(image, 0), -1)

    def test_split_vote_abstains(self) -> None:
        """Half blue / half red glyph pixels: no colour owns 60%."""
        x1, y1, x2, y2 = card_color_rect(0)
        image = _canvas()
        _paint(image, 0, PURE_BGR["arts"])
        image[y1:y2, (x1 + x2) // 2 : x2] = PURE_BGR["buster"]
        self.assertEqual(card_color(image, 0), -1)

    def test_clear_majority_is_classified(self) -> None:
        """70% buster / 30% quick is a real banner, not noise."""
        x1, y1, x2, y2 = card_color_rect(4)
        image = _canvas()
        _paint(image, 4, PURE_BGR["buster"])
        cut = x1 + int((x2 - x1) * 0.3)
        image[y1:y2, x1:cut] = PURE_BGR["quick"]
        self.assertEqual(card_color(image, 4), 2)

    def test_patch_outside_the_slot_does_not_leak(self) -> None:
        image = _paint(_canvas(), 0, PURE_BGR["arts"])
        self.assertEqual(card_color(image, 1), -1)
        self.assertEqual(card_color(image, 4), -1)

    def test_bad_slot_index(self) -> None:
        image = _paint(_canvas(), 0, PURE_BGR["arts"])
        for slot in (-1, 5, 99, "0", None, 1.0, True):
            with self.subTest(slot=slot):
                self.assertEqual(card_color(image, slot), -1)  # type: ignore[arg-type]


class DegenerateInputTests(unittest.TestCase):
    """Empty / 2-D / wrong-size / non-array input never raises."""

    def test_empty_and_none(self) -> None:
        for value in (
            None,
            np.zeros((0, 0, 3), np.uint8),
            np.zeros((0, 0), np.uint8),
            np.array([]),
            [],
            "not an image",
        ):
            with self.subTest(value=type(value).__name__):
                self.assertFalse(has_card_strip(value))
                self.assertEqual(card_color(value, 0), -1)
                self.assertFalse(card_strip_evidence(value)["ok"])

    def test_two_dimensional_is_rejected(self) -> None:
        gray = np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH), np.uint8)
        self.assertFalse(has_card_strip(gray))
        self.assertEqual(card_color(gray, 0), -1)

    def test_wrong_canvas_size_is_rejected(self) -> None:
        for shape in ((1080, 1920, 3), (720, 1280, 3)[::-1], (600, 800, 3), (720, 1280, 2)):
            with self.subTest(shape=shape):
                image = np.zeros(shape, np.uint8)
                self.assertFalse(has_card_strip(image))
                self.assertEqual(card_color(image, 0), -1)

    def test_black_canvas_has_no_strip(self) -> None:
        self.assertFalse(has_card_strip(_canvas()))
        self.assertEqual([card_color(_canvas(), i) for i in range(5)], [-1] * 5)

    def test_float_and_four_channel_canvases_are_supported(self) -> None:
        model = _command_model()
        self.assertTrue(has_card_strip(model.astype(np.float32)))
        rgba = cv2.cvtColor(model, cv2.COLOR_BGR2BGRA)
        self.assertTrue(has_card_strip(rgba))
        self.assertEqual(card_color(rgba, 0), 0)

    def test_no_template_dependency(self) -> None:
        """The whole point: the three broken banner templates are not consulted."""
        source = Path(cardstrip.__file__).read_text(encoding="utf-8")
        for banned in ("load_template", "matchTemplate", "arts.png", "quick.png", "buster.png"):
            with self.subTest(banned=banned):
                self.assertNotIn(banned, source)


class SyntheticGridTests(unittest.TestCase):
    """Geometry model: 257-px left-aligned grid with tall card borders."""

    def test_five_cards(self) -> None:
        evidence = card_strip_evidence(_command_model(5))
        self.assertEqual(evidence["cards"], 5)
        self.assertTrue(has_card_strip(_command_model(5)))
        self.assertGreaterEqual(min(evidence["slots"]), EDGE_PERSIST)

    def test_three_cards_is_enough(self) -> None:
        self.assertTrue(has_card_strip(_command_model(3)))

    def test_one_or_two_cards_is_not_enough(self) -> None:
        for cards in (0, 1, 2):
            with self.subTest(cards=cards):
                self.assertFalse(has_card_strip(_command_model(cards)))

    def test_wrong_pitch_is_rejected(self) -> None:
        """A 200-px grid (the formation screen's pitch) must not read as cards."""
        image = _canvas()
        for i in range(5):
            x = 10 + 200 * i
            image[320:620, x : x + 180] = (60, 70, 80)
            cv2.rectangle(image, (x, 320), (x + 179, 619), (240, 240, 240), 3)
        self.assertFalse(has_card_strip(image))

    def test_horizontal_bands_are_not_cards(self) -> None:
        image = _canvas()
        for y in range(320, 620, 40):
            cv2.line(image, (0, y), (LOGIC_WIDTH - 1, y), (240, 240, 240), 3)
        self.assertFalse(has_card_strip(image))

    def test_purity(self) -> None:
        """Same input, same answer; input is not mutated."""
        image = _command_model(5)
        before = image.copy()
        first = has_card_strip(image)
        second = has_card_strip(image)
        self.assertEqual(first, second)
        self.assertTrue(first)
        np.testing.assert_array_equal(image, before)


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class CorpusNegativeTests(unittest.TestCase):
    """No frame in artifacts/raw is the command screen; the grid must say so."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.frames = sorted(RAW_DIR.glob("*.png"))

    def test_corpus_present(self) -> None:
        self.assertGreaterEqual(len(self.frames), 14, [p.name for p in self.frames])

    def test_has_card_strip_false_on_every_frame(self) -> None:
        for path in self.frames:
            image = cv2.imread(str(path), cv2.IMREAD_COLOR)
            self.assertIsNotNone(image, path.name)
            evidence = card_strip_evidence(image)
            with self.subTest(frame=path.name):
                self.assertFalse(
                    has_card_strip(image),
                    f"{path.name}: cards={evidence['cards']} phase={evidence['phase']} "
                    f"slots={evidence['slots']}",
                )

    def test_no_frame_reaches_the_card_threshold(self) -> None:
        """The discriminating number: aligned 257-px slots per frame."""
        worst = ("", 0)
        for path in self.frames:
            image = cv2.imread(str(path), cv2.IMREAD_COLOR)
            evidence = card_strip_evidence(image)
            cards = int(evidence["cards"])  # type: ignore[arg-type]
            if cards > worst[1]:
                worst = (path.name, cards)
            with self.subTest(frame=path.name):
                self.assertLessEqual(
                    cards,
                    MIN_CARDS - 1,
                    f"{path.name}: cards={cards} slots={evidence['slots']}",
                )
        self.assertLessEqual(worst[1], MIN_CARDS - 1, worst)

    def test_classifier_stays_in_range_on_every_frame(self) -> None:
        """card_color is a classifier, not a detector: it may answer off-screen,
        but never outside {-1,0,1,2} and never raises."""
        for path in self.frames:
            image = cv2.imread(str(path), cv2.IMREAD_COLOR)
            colors = [card_color(image, i) for i in range(5)]
            with self.subTest(frame=path.name):
                self.assertTrue(all(c in (-1, 0, 1, 2) for c in colors), colors)


class RealCommandFrameTests(unittest.TestCase):
    """Positive test: needs a real BATTLE_COMMAND frame in artifacts/raw."""

    SKIP = "no BATTLE_COMMAND frame in artifacts/raw"

    @classmethod
    def setUpClass(cls) -> None:
        if not RAW_DIR.is_dir():
            cls.candidates: list[Path] = []
            return
        names = ("command", "card")
        cls.candidates = sorted(
            p
            for p in RAW_DIR.glob("*.png")
            if any(token in p.stem.lower() for token in names) or p.stem.startswith("13")
        )

    def _require_frame(self) -> Path:
        if not self.candidates:
            self.skipTest(self.SKIP)
        return self.candidates[0]

    def test_strip_detected(self) -> None:
        path = self._require_frame()
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        evidence = card_strip_evidence(image)
        self.assertTrue(has_card_strip(image), f"{path.name}: {evidence}")

    def test_every_visible_card_is_classified(self) -> None:
        path = self._require_frame()
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        cards = int(card_strip_evidence(image)["cards"])  # type: ignore[arg-type]
        colors = [card_color(image, i) for i in range(cards)]
        self.assertTrue(all(c in (0, 1, 2) for c in colors), f"{path.name}: {colors}")

    def test_colour_templates_match_their_own_slot(self) -> None:
        """If banner templates were re-cropped from this frame, each one must win
        on its source slot. Skipped until the templates exist and are 51x44."""
        path = self._require_frame()
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        bank = {
            name: cv2.imread(str(ASSETS / f"{name}.png"), cv2.IMREAD_COLOR)
            for name in ("arts", "quick", "buster")
        }
        missing = [name for name, t in bank.items() if t is None]
        if missing:
            self.skipTest(f"missing banner templates: {missing}")
        for slot in range(5):
            expected = card_color(image, slot)
            if expected == -1:
                continue
            x1, y1, x2, y2 = card_color_rect(slot)
            patch = image[y1:y2, x1:x2]
            scores = {}
            for name, tmpl in bank.items():
                if tmpl.shape != patch.shape:
                    self.skipTest("banner templates are not 51x44 crops yet")
                scores[name] = float(
                    cv2.matchTemplate(patch, tmpl, cv2.TM_SQDIFF_NORMED)[0, 0]
                )
            best = min(scores, key=lambda k: scores[k])
            with self.subTest(slot=slot):
                self.assertEqual(INDEX[best], expected, scores)


if __name__ == "__main__":
    unittest.main()
