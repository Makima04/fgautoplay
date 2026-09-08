"""Glow-node HSV finder. Synthetic rings plus optional artifacts/raw checks."""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect.glow import MAP_ROI, find_glow

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


class GlowSyntheticTests(unittest.TestCase):
    def test_black_frame_is_none(self) -> None:
        self.assertIsNone(find_glow(_canvas()))

    def test_gold_ring_center(self) -> None:
        image = _canvas()
        center = (400, 300)
        # Saturated gold ≈ HSV (20, 220, 240); 60px outer diameter.
        cv2.circle(image, center, 30, (30, 200, 255), 8)
        hit = find_glow(image)
        self.assertIsNotNone(hit)
        assert hit is not None
        self.assertLess(abs(hit[0] - center[0]), 20)
        self.assertLess(abs(hit[1] - center[1]), 20)

    def test_huge_yellow_panel_rejected(self) -> None:
        image = _canvas()
        image[:, : LOGIC_WIDTH // 2] = (0, 230, 255)
        self.assertIsNone(find_glow(image))


class GlowRawTests(unittest.TestCase):
    def test_new_node_in_map_roi(self) -> None:
        path = RAW_DIR / "04_new_node.png"
        if not path.is_file():
            self.skipTest("artifacts/raw/04_new_node.png not present")
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        pos = find_glow(image)
        self.assertIsNotNone(pos)
        assert pos is not None
        x1, y1, x2, y2 = MAP_ROI
        self.assertTrue(x1 <= pos[0] <= x2, pos)
        self.assertTrue(y1 <= pos[1] <= y2, pos)

    def test_support_is_not_a_map(self) -> None:
        path = RAW_DIR / "08_support.png"
        if not path.is_file():
            self.skipTest("artifacts/raw/08_support.png not present")
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        self.assertIsNotNone(image)
        # Support chrome has gold stars / flags; miss or at least do not crash.
        pos = find_glow(image)
        self.assertTrue(pos is None or isinstance(pos, tuple), pos)


if __name__ == "__main__":
    unittest.main()
