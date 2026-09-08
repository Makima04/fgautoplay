"""Viewport scale math. No ADB required."""

from __future__ import annotations

import unittest

import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.device.viewport import Viewport, ensure_landscape


class Viewport1080pTests(unittest.TestCase):
    def setUp(self) -> None:
        self.vp = Viewport.from_frame(1920, 1080)

    def test_exact_16_9_scale(self) -> None:
        self.assertAlmostEqual(self.vp.scale, 1280 / 1920)
        self.assertEqual(self.vp.border, (0, 0))
        self.assertEqual(self.vp.content_rect, (0, 0, 1920, 1080))

    def test_center_maps_to_center(self) -> None:
        self.assertEqual(self.vp.to_device(640, 360), (960, 540))
        self.assertEqual(self.vp.to_logic(960, 540), (640, 360))

    def test_attack_key_maps_1_5x(self) -> None:
        # 1231 / (2/3) = 1846.5 → Python round half-to-even = 1846
        self.assertEqual(self.vp.to_device(1231, 687), (1846, 1030))

    def test_normalize_size(self) -> None:
        frame = np.zeros((1080, 1920, 3), dtype=np.uint8)
        frame[540, 960] = (0, 0, 255)
        out = self.vp.normalize(frame)
        self.assertEqual(out.shape[1], LOGIC_WIDTH)
        self.assertEqual(out.shape[0], LOGIC_HEIGHT)
        # Center pixel should survive the 1.5x downscale near (640, 360).
        b, g, r = out[360, 640]
        self.assertGreater(int(r), 0)
        self.assertEqual((int(b), int(g)), (0, 0))


class ViewportIdentityTests(unittest.TestCase):
    def test_720p_is_identity(self) -> None:
        vp = Viewport.from_frame(1280, 720)
        self.assertEqual(vp.scale, 1.0)
        self.assertEqual(vp.border, (0, 0))
        self.assertEqual(vp.to_device(1231, 687), (1231, 687))
        frame = np.full((720, 1280, 3), 7, dtype=np.uint8)
        out = vp.normalize(frame)
        self.assertEqual(out.shape, (720, 1280, 3))
        self.assertEqual(int(out[0, 0, 0]), 7)


class ViewportLetterboxTests(unittest.TestCase):
    def test_wider_than_16_9(self) -> None:
        # 2340×1080 → crop 210px each side, scale by height.
        vp = Viewport.from_frame(2340, 1080)
        self.assertAlmostEqual(vp.scale, 720 / 1080)
        self.assertEqual(vp.border, (210, 0))
        self.assertEqual(vp.to_device(640, 360), (1170, 540))

    def test_taller_than_16_9(self) -> None:
        # 1920×1200 → crop 60px top/bottom, scale by width.
        vp = Viewport.from_frame(1920, 1200)
        self.assertAlmostEqual(vp.scale, 1280 / 1920)
        self.assertEqual(vp.border, (0, 60))
        self.assertEqual(vp.to_device(640, 360), (960, 600))

    def test_1440p_is_2x(self) -> None:
        vp = Viewport.from_frame(2560, 1440)
        self.assertAlmostEqual(vp.scale, 0.5)
        self.assertEqual(vp.border, (0, 0))
        self.assertEqual(vp.to_device(640, 360), (1280, 720))


class LandscapeTests(unittest.TestCase):
    def test_portrait_rotates(self) -> None:
        frame = np.zeros((1920, 1080, 3), dtype=np.uint8)
        out = ensure_landscape(frame)
        self.assertEqual(out.shape[1], 1920)
        self.assertEqual(out.shape[0], 1080)

    def test_landscape_unchanged(self) -> None:
        frame = np.zeros((1080, 1920, 3), dtype=np.uint8)
        out = ensure_landscape(frame)
        self.assertIs(out, frame)


if __name__ == "__main__":
    unittest.main()
