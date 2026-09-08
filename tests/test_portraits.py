"""Portrait bank: card color strip, command-card 立绘, field id, friend crown."""

from __future__ import annotations

import json
import unittest

import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect import Detect
from fgo.detect.battle import CARD_COLOR_INDEX, CARD_COLOR_NAMES, card_color_rect
from fgo.detect.portraits import (
    CLASS_NAME_TO_ID,
    card_servant_rect,
    field_portrait_rect,
    friend_mark_rect,
    load_bank,
)
from fgo.detect.template import Template, assets_dir, load_template, load_templates

IBUKI = 355
SERVANT_DIR = assets_dir("CN") / "servants" / "ibuki_douji_berserker"


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint(image: np.ndarray, tmpl: Template | np.ndarray, x: int, y: int) -> np.ndarray:
    bgr = tmpl.bgr if isinstance(tmpl, Template) else tmpl
    h, w = bgr.shape[:2]
    y2 = min(image.shape[0], y + h)
    x2 = min(image.shape[1], x + w)
    if y2 <= y or x2 <= x:
        return image
    image[y:y2, x:x2] = bgr[: y2 - y, : x2 - x]
    return image


def _ibuki_card() -> Template:
    path = SERVANT_DIR / "card_wiki.png"
    if not path.is_file():
        raise unittest.SkipTest("card_wiki.png missing")
    return load_template(path)


def _first_field_tmpl() -> Template:
    bank = load_bank("CN")
    entry = bank.servants.get(IBUKI)
    if entry is None or not entry.faces:
        raise unittest.SkipTest("no field faces for 355")
    # Prefer a tile that already fits the field ROI (~87×69).
    x1, y1, x2, y2 = field_portrait_rect(0)
    rw, rh = x2 - x1, y2 - y1
    for tmpl in entry.faces:
        tw, th = tmpl.size
        if tw <= rw and th <= rh:
            return tmpl
    return entry.faces[0]


class ColorMappingTests(unittest.TestCase):
    def test_arts_quick_buster_index(self) -> None:
        self.assertEqual(CARD_COLOR_NAMES, ("arts", "quick", "buster"))
        self.assertEqual(CARD_COLOR_INDEX["arts"], 0)
        self.assertEqual(CARD_COLOR_INDEX["quick"], 1)
        self.assertEqual(CARD_COLOR_INDEX["buster"], 2)
        self.assertEqual(CLASS_NAME_TO_ID["berserker"], 7)


class MetaTests(unittest.TestCase):
    def test_ibuki_meta_is_355(self) -> None:
        meta_path = SERVANT_DIR / "meta.json"
        self.assertTrue(meta_path.is_file(), meta_path)
        raw = json.loads(meta_path.read_text(encoding="utf-8"))
        self.assertEqual(int(raw["id"]), IBUKI)
        self.assertEqual(int(raw["class"]), 7)
        self.assertEqual(raw["slug"], "ibuki_douji_berserker")

    def test_bank_loads_ibuki(self) -> None:
        Detect.clear_cache()
        bank = load_bank("CN")
        entry = bank.servants.get(IBUKI)
        self.assertIsNotNone(entry)
        assert entry is not None
        self.assertEqual(entry.slug, "ibuki_douji_berserker")
        self.assertEqual(entry.class_id, 7)
        self.assertGreater(len(entry.cards), 0)
        self.assertGreater(len(entry.faces), 0)
        self.assertEqual(bank.by_slug["ibuki_douji_berserker"].servant_id, IBUKI)

    def test_bank_covers_servant_data(self) -> None:
        from fgo.data import SERVANT_DATA

        Detect.clear_cache()
        bank = load_bank("CN")
        missing = sorted(set(SERVANT_DATA) - set(bank.servants))
        self.assertEqual(missing, [], missing[:12])
        mash = bank.servants[1]
        self.assertEqual(mash.class_id, 0)
        self.assertGreater(len(mash.cards), 0)
        self.assertGreater(len(mash.faces), 0)


class ColorStripTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.screen = load_templates("CN")

    def test_five_card_painted_strip(self) -> None:
        missing = [name for name in CARD_COLOR_NAMES if name not in self.screen]
        if missing:
            self.skipTest(f"missing {missing}")
        image = _canvas()
        order = ("arts", "quick", "buster", "arts", "quick")
        for i, name in enumerate(order):
            x1, y1, _x2, _y2 = card_color_rect(i)
            _paint(image, self.screen[name], x1, y1)
        detect = Detect(image)
        self.assertEqual(detect.get_card_color(), [0, 1, 2, 0, 1])
        self.assertEqual(detect.card_color_names(), ["arts", "quick", "buster", "arts", "quick"])


class CardPortraitTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.card = _ibuki_card()

    def _paint_card0(self) -> np.ndarray:
        image = _canvas()
        x1, y1, _x2, _y2 = card_servant_rect(0)
        return _paint(image, self.card, x1, y1)

    def test_painted_card0_is_355(self) -> None:
        detect = Detect(self._paint_card0())
        self.assertEqual(detect.get_card_servant([IBUKI]), [IBUKI, 0, 0, 0, 0])

    def test_empty_hint_still_finds_355(self) -> None:
        detect = Detect(self._paint_card0())
        self.assertEqual(detect.get_card_servant([]), [IBUKI, 0, 0, 0, 0])

    def test_empty_canvas_is_zeros(self) -> None:
        detect = Detect(_canvas())
        self.assertEqual(detect.get_card_servant([IBUKI]), [0, 0, 0, 0, 0])
        self.assertEqual(detect.get_card_servant([]), [0, 0, 0, 0, 0])
        self.assertEqual(detect.get_field_servant(0), 0)

    def test_unknown_hint_is_zeros(self) -> None:
        detect = Detect(self._paint_card0())
        self.assertEqual(detect.get_card_servant([1, 2, 3]), [0, 0, 0, 0, 0])

    def test_painted_mash_card_is_1(self) -> None:
        path = assets_dir("CN") / "servants" / "1" / "card_fgopy.png"
        if not path.is_file():
            self.skipTest("servant 1 card missing")
        tmpl = load_template(path)
        # First FGO-py tile (~47px) fits the command-card ROI.
        tile = Template(tmpl.name, tmpl.bgr[:47], None if tmpl.mask is None else tmpl.mask[:47])
        image = _canvas()
        x1, y1, _x2, _y2 = card_servant_rect(0)
        _paint(image, tile, x1, y1)
        detect = Detect(image)
        self.assertEqual(detect.get_card_servant([1]), [1, 0, 0, 0, 0])


class FieldPortraitTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()

    def test_painted_face_is_355(self) -> None:
        tmpl = _first_field_tmpl()
        image = _canvas()
        x1, y1, _x2, _y2 = field_portrait_rect(0)
        _paint(image, tmpl, x1, y1)
        detect = Detect(image)
        self.assertEqual(detect.get_field_servant(0), IBUKI)
        self.assertEqual(detect.get_field_servant(1), 0)
        self.assertEqual(detect.get_field_servant(2), 0)


class FriendMarkTests(unittest.TestCase):
    def setUp(self) -> None:
        Detect.clear_cache()
        self.mark_path = assets_dir("CN") / "friend_mark.png"
        if not self.mark_path.is_file():
            self.mark_path = assets_dir("CN") / "support_friend.png"

    def test_painted_friend_mark_pos0(self) -> None:
        if not self.mark_path.is_file():
            detect = Detect(_canvas())
            self.assertFalse(detect.is_servant_friend(0))
            self.assertFalse(detect.is_servant_friend(1))
            self.assertFalse(detect.is_servant_friend(2))
            return
        tmpl = load_template(self.mark_path)
        image = _canvas()
        x1, y1, _x2, _y2 = friend_mark_rect(0)
        _paint(image, tmpl, x1, y1)
        detect = Detect(image)
        self.assertTrue(detect.is_servant_friend(0))
        self.assertFalse(detect.is_servant_friend(1))
        self.assertFalse(detect.is_servant_friend(2))

    def test_missing_template_is_false(self) -> None:
        detect = Detect(_canvas())
        detect._bank = {}
        from fgo.detect import portraits as portrait_mod

        saved = portrait_mod._BANKS.get("CN")
        empty = portrait_mod.PortraitBank(region="CN")
        portrait_mod._BANKS["CN"] = empty
        try:
            self.assertFalse(detect.is_servant_friend(0))
        finally:
            if saved is None:
                portrait_mod._BANKS.pop("CN", None)
            else:
                portrait_mod._BANKS["CN"] = saved


if __name__ == "__main__":
    unittest.main()
