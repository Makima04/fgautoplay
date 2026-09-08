"""Formation party read + command-card search restricted to that queue."""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect, Screen, load_templates
from fgo.detect.formation import crop_card, identify_party, is_empty_card, occupied_ids
from fgo.detect.portraits import card_servant_rect, load_bank
from fgo.detect.template import Template, assets_dir, load_template
from fgo.scene import SceneLoop, WalkActor

RAW = Path(__file__).resolve().parents[1] / "artifacts" / "raw"
FORMATION = RAW / "09_formation.png"
IBUKI = 355
EXPECTED = [418, 284, 355, 385, 37, 0]


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template | np.ndarray, x: int, y: int) -> np.ndarray:
    bgr = tmpl.bgr if isinstance(tmpl, Template) else tmpl
    h, w = bgr.shape[:2]
    image[y : y + h, x : x + w] = bgr[: h, : w]
    return image


class OccupiedTests(unittest.TestCase):
    def test_drops_zeros_and_dupes(self) -> None:
        self.assertEqual(occupied_ids([418, 0, 284, 418, 355]), [418, 284, 355])
        self.assertEqual(occupied_ids(None), [])


class EmptySlotTests(unittest.TestCase):
    @unittest.skipUnless(FORMATION.is_file(), "09_formation.png missing")
    def test_sixth_slot_is_empty(self) -> None:
        image = cv2.imread(str(FORMATION), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        assert image is not None
        self.assertTrue(is_empty_card(crop_card(image, 5)))
        for slot in range(5):
            self.assertFalse(is_empty_card(crop_card(image, slot)), slot)


class PartyReadTests(unittest.TestCase):
    @unittest.skipUnless(FORMATION.is_file(), "09_formation.png missing")
    def test_live_team_queue(self) -> None:
        Detect.clear_cache()
        bank = load_bank("CN")
        missing = [sid for sid in EXPECTED[:-1] if sid not in bank.servants]
        if missing:
            self.skipTest(f"no bank entry {missing}")
        image = cv2.imread(str(FORMATION), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        assert image is not None
        self.assertEqual(identify_party(image), EXPECTED)
        detect = Detect(image)
        self.assertEqual(detect.classify(), Screen.FORMATION)
        self.assertEqual(detect.identify_party(), EXPECTED)
        self.assertEqual(detect.party_ids, occupied_ids(EXPECTED))


class CardHintTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.bank = load_templates("CN")

    def _ibuki_card(self) -> Template:
        path = assets_dir("CN") / "servants" / "ibuki_douji_berserker" / "card_wiki.png"
        if not path.is_file():
            raise unittest.SkipTest("card_wiki.png missing")
        return load_template(path)

    def test_cards_only_search_party(self) -> None:
        tmpl = self._ibuki_card()
        image = _canvas()
        x1, y1, _x2, _y2 = card_servant_rect(0)
        _paint(image, tmpl, x1, y1)
        detect = Detect(image)
        detect.set_party([IBUKI, 284, 418])
        owners = detect.get_card_servant([])
        self.assertEqual(owners[0], IBUKI)
        detect.set_party([1])
        self.assertEqual(detect.get_card_servant([])[0], 0)


class WalkPartyTests(unittest.TestCase):
    @unittest.skipUnless(FORMATION.is_file(), "09_formation.png missing")
    def test_formation_tick_stores_party(self) -> None:
        Detect.clear_cache()
        image = cv2.imread(str(FORMATION), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        assert image is not None
        taps: list[tuple[int, int]] = []
        actor = WalkActor(taps.append)
        detect = Detect(image)
        act = actor.apply(Screen.FORMATION, detect, 1)
        self.assertEqual(actor.party_ids, EXPECTED)
        self.assertEqual(detect.party_ids, occupied_ids(EXPECTED))
        self.assertEqual(act.name, "start_quest")
        self.assertEqual(len(taps), 1)

    def test_painted_start_button_does_not_invent_party(self) -> None:
        Detect.clear_cache()
        bank = load_templates("CN")
        image = _paint(_canvas(), bank["formation"], 1097, 644)
        actor = WalkActor(lambda _p: None)
        detect = Detect(image)
        actor.apply(Screen.FORMATION, detect, 1)
        self.assertEqual(actor.party_ids, [])
        self.assertEqual(detect.party_ids, [])


class ScenePartyTests(unittest.TestCase):
    @unittest.skipUnless(FORMATION.is_file(), "09_formation.png missing")
    def test_scene_loop_keeps_party_for_cards(self) -> None:
        Detect.clear_cache()
        image = cv2.imread(str(FORMATION), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        assert image is not None
        grabs = [image]

        def grab() -> np.ndarray:
            return grabs[0]

        loop = SceneLoop(grab, interval=0, tap=lambda _p: None)
        tick = loop.tick()
        self.assertEqual(tick.screen, Screen.FORMATION)
        self.assertEqual(loop.actor.party_ids, EXPECTED)  # type: ignore[attr-defined]


if __name__ == "__main__":
    unittest.main()
