from __future__ import annotations

import unittest

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.device.adb import detect_package
from fgo.device.exceptions import UnknownKeyError
from fgo.device.keymap import KEYMAP, assert_keymap_bounds, key_pos, resolve_key


class KeymapTests(unittest.TestCase):
    def test_all_keys_inside_logic_canvas(self) -> None:
        assert_keymap_bounds()
        for x, y in KEYMAP.values():
            self.assertGreaterEqual(x, 0)
            self.assertGreaterEqual(y, 0)
            self.assertLess(x, LOGIC_WIDTH)
            self.assertLess(y, LOGIC_HEIGHT)

    def test_aliases(self) -> None:
        self.assertEqual(resolve_key("ATTACK"), " ")
        self.assertEqual(resolve_key("attack"), " ")
        self.assertEqual(resolve_key(" "), " ")
        self.assertEqual(resolve_key("A"), "A")
        self.assertEqual(resolve_key("SKILL1"), "A")
        self.assertEqual(resolve_key("CARD1"), "1")
        self.assertEqual(key_pos("ATTACK"), (1231, 687))

    def test_front_enemies_are_on_hp_bars(self) -> None:
        xs = [key_pos("\x67")[0], key_pos("\x68")[0], key_pos("\x69")[0]]
        ys = [key_pos("\x67")[1], key_pos("\x68")[1], key_pos("\x69")[1]]
        self.assertEqual(xs, [220, 420, 620])
        self.assertTrue(all(40 <= y <= 60 for y in ys))
        self.assertTrue(all(x > 180 for x in xs))

    def test_unknown_key(self) -> None:
        with self.assertRaises(UnknownKeyError):
            resolve_key("not-a-key")


class PackageDetectTests(unittest.TestCase):
    def test_picks_cn_package(self) -> None:
        dump = (
            "ACTIVITY com.android.systemui/.Recents\n"
            "ACTIVITY com.bilibili.fatego/.FGOActivity\n"
        )
        self.assertEqual(detect_package(dump), "com.bilibili.fatego")

    def test_empty(self) -> None:
        self.assertIsNone(detect_package(""))


if __name__ == "__main__":
    unittest.main()
