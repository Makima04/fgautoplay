"""nodefinder: corpus-driven checks for the story-map next-node locator.

Geometry used below was measured on the 1280x720 CN corpus (see
``artifacts/reports/next_node.md`` and ``tools/next_node_probe.py``):

* ``03_map.png`` and ``04_new_node.png`` are the same singularity map panned by
  (+119, -134) px, verified by three independent template matches at scale 1.00
  (布拉克山 0.032, road 0.057, 得梅因 crystal 0.076) and by four AP badges
  translating consistently.
* Artwork centers via an iterative radial-gradient circle fit:
  得梅因 on 03 = (646.7, 338.5) r=49 and on 04 = (765.4, 202.4) r=50;
  卡尼 (revealed only in 04) = (532.4, 285.6) r=40.
* The 「下一个」 badge floats above its node: on 03 it sits over 得梅因, on 04
  over the newly revealed 卡尼. The two frames therefore mark *different* nodes
  -- what has to be frame-invariant is the badge -> node mapping, not the node.
"""

from __future__ import annotations

import unittest
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.detect.glow import MAP_ROI, find_glow
from fgo.detect.nodefinder import AGREE_RADIUS, find_next_node, match_badge
from fgo.detect.template import assets_dir, load_template

RAW_DIR = Path(__file__).resolve().parents[1] / "artifacts" / "raw"

MAP_FRAMES = ("03_map", "04_new_node")
OTHER_FRAMES = (
    "01_home",
    "02_chapter",
    "05_skip",
    "06_close",
    "06b_dialog",
    "07_quest",
    "08_support",
    "09_formation",
    "10_attack",
    "11_result",
    "12_apple",
    "12_result",
)

# frame -> (artwork center x, y, radius), radial-gradient circle fit.
ARTWORK = {
    "03_map": (646.7, 338.5, 49.0),  # 得梅因, the marker's target on 03
    "04_new_node": (532.4, 285.6, 39.8),  # 卡尼, revealed in 04
}
# frame -> badge top-left found by the masked template match.
BADGE_TL = {"03_map": (588, 169), "04_new_node": (484, 114)}
# Map pan from 03_map to 04_new_node, measured by template matching.
MAP_PAN = (119, -134)


def _read_raw(stem: str) -> np.ndarray:
    image = cv2.imread(str(RAW_DIR / f"{stem}.png"), cv2.IMREAD_COLOR)
    if image is None:
        raise unittest.SkipTest(f"artifacts/raw/{stem}.png unreadable")
    return image


def _inside_roi(point: tuple[int, int] | None) -> bool:
    if point is None:
        return False
    x1, y1, x2, y2 = MAP_ROI
    return x1 <= point[0] <= x2 and y1 <= point[1] <= y2


def _dist(a: tuple[float, float], b: tuple[float, float]) -> float:
    return ((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2) ** 0.5


def _canvas() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


def _paint_badge(image: np.ndarray, x: int, y: int) -> np.ndarray:
    tmpl = load_template(assets_dir("CN") / "next_node.png", "next_node")
    h, w = tmpl.bgr.shape[:2]
    image[y : y + h, x : x + w] = tmpl.bgr
    return image


class SyntheticTests(unittest.TestCase):
    """No corpus needed: empty frames and a painted badge."""

    def test_blank_frame_is_none(self) -> None:
        self.assertIsNone(find_next_node(_canvas()))

    def test_noise_frame_is_none(self) -> None:
        rng = np.random.default_rng(1234)
        self.assertIsNone(find_next_node(rng.integers(0, 256, _canvas().shape, dtype=np.uint8)))

    def test_painted_badge_returns_node_body(self) -> None:
        x, y = 485, 113
        pos = find_next_node(_paint_badge(_canvas(), x, y))
        self.assertIsNotNone(pos)
        assert pos is not None
        tmpl = load_template(assets_dir("CN") / "next_node.png", "next_node")
        w, h = tmpl.size
        # Node body sits well below the badge box, never on the badge itself.
        self.assertGreaterEqual(pos[1], y + h + 80)
        self.assertLessEqual(abs(pos[0] - (x + w // 2)), 2)

    def test_badge_too_low_is_rejected(self) -> None:
        # Badge inside MAP_ROI, but its node body would fall under the HUD.
        x, y = 485, 420
        self.assertIsNone(find_next_node(_paint_badge(_canvas(), x, y)))

    def test_small_and_gray_frames_do_not_crash(self) -> None:
        self.assertIsNone(find_next_node(np.zeros((4, 4, 3), dtype=np.uint8)))
        self.assertIsNone(find_next_node(np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH), dtype=np.uint8)))


@unittest.skipUnless(RAW_DIR.is_dir(), "artifacts/raw not present")
class CorpusTests(unittest.TestCase):
    def test_new_node_frame_finds_node_body(self) -> None:
        pos = find_next_node(_read_raw("04_new_node"))
        self.assertIsNotNone(pos, "04_new_node.png must yield a tap point")
        assert pos is not None
        self.assertTrue(_inside_roi(pos), pos)
        cx, cy, radius = ARTWORK["04_new_node"]
        self.assertLess(_dist(pos, (cx, cy)), radius, f"{pos} must sit on the node artwork")
        # Not the floating badge tip: the badge box bottom is 184.
        self.assertGreaterEqual(pos[1], BADGE_TL["04_new_node"][1] + 150)

    def test_map_frame_finds_node_body(self) -> None:
        pos = find_next_node(_read_raw("03_map"))
        self.assertIsNotNone(pos, "03_map.png must yield a tap point")
        assert pos is not None
        self.assertTrue(_inside_roi(pos), pos)
        cx, cy, radius = ARTWORK["03_map"]
        self.assertLess(_dist(pos, (cx, cy)), radius, f"{pos} must sit on the node artwork")
        self.assertGreaterEqual(pos[1], BADGE_TL["03_map"][1] + 150)

    def test_badge_to_node_offset_is_frame_invariant(self) -> None:
        offsets = {}
        for stem in MAP_FRAMES:
            pos = find_next_node(_read_raw(stem))
            self.assertIsNotNone(pos, stem)
            assert pos is not None
            bx, by = BADGE_TL[stem]
            offsets[stem] = (pos[0] - bx, pos[1] - by)
        dx = offsets["03_map"][0] - offsets["04_new_node"][0]
        dy = offsets["03_map"][1] - offsets["04_new_node"][1]
        self.assertLessEqual((dx * dx + dy * dy) ** 0.5, 5.0, offsets)

    def test_markers_point_at_different_nodes_not_the_same_one(self) -> None:
        """03 and 04 do NOT mark the same node; assert the measured truth.

        得梅因's artwork center on 03 is (646.7, 338.5); under the measured map
        pan it lands at (765.7, 204.5) on 04. The 04 marker instead floats over
        卡尼 (532.4, 285.6), a node that does not exist in 03 at all (its
        artwork matches 03 at 0.39, i.e. absent). So the two frames' tap points
        must be ~230 px apart, each on its own node.
        """
        pos03 = find_next_node(_read_raw("03_map"))
        pos04 = find_next_node(_read_raw("04_new_node"))
        assert pos03 is not None and pos04 is not None
        shared = (
            ARTWORK["03_map"][0] + MAP_PAN[0],
            ARTWORK["03_map"][1] + MAP_PAN[1],
        )
        self.assertGreater(_dist(pos04, shared), 100.0, "04 must not point at 得梅因")
        self.assertGreater(_dist(pos03, pos04), 100.0)

    def test_other_frames_are_none_or_inside_roi(self) -> None:
        for stem in OTHER_FRAMES:
            with self.subTest(stem=stem):
                pos = find_next_node(_read_raw(stem))
                self.assertTrue(pos is None or _inside_roi(pos), pos)

    def test_quest_overlay_marker_is_rejected(self) -> None:
        # 07_quest.png really does show the badge, but dimmed behind the quest
        # card (masked score 0.0437 vs 0.0121 on 03_map.png), so tapping it
        # would tap the overlay. The score gate must reject it.
        image = _read_raw("07_quest")
        score, top_left = match_badge(image)
        self.assertIsNotNone(top_left)
        self.assertGreater(score, 0.03)
        self.assertIsNone(find_next_node(image))

    def test_agreement_radius_covers_measured_gap(self) -> None:
        for stem in MAP_FRAMES:
            with self.subTest(stem=stem):
                image = _read_raw(stem)
                score, top_left = match_badge(image)
                self.assertLess(score, 0.03)
                assert top_left is not None
                glow = find_glow(image)
                self.assertIsNotNone(glow, "find_glow must independently see the badge")
                assert glow is not None
                # Glow sits badge box center + (-1, +15) on both frames.
                tmpl = load_template(assets_dir("CN") / "next_node.png", "next_node")
                w, h = tmpl.size
                box = (top_left[0] + w // 2, top_left[1] + h // 2)
                self.assertLess(_dist(glow, (box[0] - 1, box[1] + 15)), 10.0)
                self.assertGreater(AGREE_RADIUS, 2.0)


if __name__ == "__main__":
    unittest.main()
