"""Locate the story-map 「下一个」 marker and return a tap point on the node body.

The marker itself is a gold badge that floats above the node it points at, so a
template hit gives the badge, not the node. ``find_next_node`` combines two
independent estimates of the *node* and only returns a point when they agree:

* (a) a glow-robust masked template match of ``next_node.png`` inside
  :data:`fgo.detect.glow.MAP_ROI`, shifted down by the measured badge -> node
  offset;
* (b) :func:`fgo.detect.glow.find_glow`, the HSV gold/white blob finder, which
  finds the badge's gold mass independently of any template.

Measurements behind every constant (1280x720 CN corpus in ``artifacts/raw``,
full table in ``artifacts/reports/next_node.md``):

* ``next_node.png`` is a 104x70 crop of ``04_new_node.png`` at (484, 114) whose
  4-channel alpha mask covers only the badge glyphs and their dark outline
  (2323 of 7280 px). Excluding the map background is what makes the match
  glow-robust: SQDIFF drops from 0.2501 (unmasked, one animation phase away from
  the old 0.26 limit) to 0.0121 on ``03_map.png``.
* The badge box center -> node artwork center offset is (0, +135): radial circle
  fits put 得梅因 at (646.7, 338.5) r=49 on ``03_map.png`` and the freshly
  revealed 卡尼 at (532.4, 285.6) r=40 on ``04_new_node.png``; both are within
  7 px of that offset.
* ``find_glow`` returns badge box center + (-1, +15) on both frames (exactly),
  so its own node estimate is glow + (3, +120), which lands within 6 px of the
  same artwork centers.
* The two node estimates agree within 7 px on both frames, so
  :data:`AGREE_RADIUS` = 45 px (about one artwork radius, and less than half the
  104 px badge width) leaves ~6x headroom while still rejecting a signal that
  latched onto a different gold object.
"""

from __future__ import annotations

import cv2
import numpy as np

from fgo.detect.glow import MAP_ROI, find_glow
from fgo.detect.template import Rect, Template, assets_dir, clamp_rect, load_template

TEMPLATE_NAME = "next_node"

# Masked SQDIFF_NORMED ceiling. 03_map.png = 0.0121 and 04_new_node.png = 0.0000
# pass; the best non-map frame is 07_quest.png = 0.0437 (the real badge, but
# 70% occluded by the quest card) and 02_chapter.png = 0.1103 (a chevron in the
# chapter list). 0.03 sits between them with 2.5x headroom on the good side.
SCORE_MAX = 0.03

# Badge box center -> node artwork center, and find_glow point -> node artwork
# center. Both were calibrated from the two map frames above.
NODE_OFFSET = (0, 135)
GLOW_NODE_OFFSET = (3, 120)

# Two estimates further apart than this are not the same node.
AGREE_RADIUS = 45.0

_cached: Template | None = None


def _template() -> Template | None:
    """Cached ``next_node`` template, or None when the CN pack lacks it."""
    global _cached
    if _cached is None:
        path = assets_dir("CN") / f"{TEMPLATE_NAME}.png"
        if not path.is_file():
            return None
        _cached = load_template(path, TEMPLATE_NAME)
    return _cached


def _bgr(image: np.ndarray) -> np.ndarray | None:
    if not isinstance(image, np.ndarray) or image.size == 0 or image.ndim < 2:
        return None
    if image.ndim == 2:
        return cv2.cvtColor(image, cv2.COLOR_GRAY2BGR)
    if image.ndim != 3:
        return None
    return image


def match_badge(
    image: np.ndarray, rect: Rect = MAP_ROI
) -> tuple[float, tuple[int, int] | None]:
    """``(score, top_left)`` of the masked badge match inside ``rect``.

    ``score`` is 1.0 (worst) when the template or the ROI is unusable.
    """
    frame = _bgr(image)
    tmpl = _template()
    if frame is None or tmpl is None:
        return 1.0, None
    x1, y1, x2, y2 = clamp_rect(rect, int(frame.shape[1]), int(frame.shape[0]))
    region = frame[y1:y2, x1:x2]
    th, tw = tmpl.bgr.shape[:2]
    if region.shape[0] < th or region.shape[1] < tw:
        return 1.0, None
    kwargs = {}
    if tmpl.mask is not None:
        kwargs["mask"] = tmpl.mask
    min_val, _, min_loc, _ = cv2.minMaxLoc(
        cv2.matchTemplate(region, tmpl.bgr, cv2.TM_SQDIFF_NORMED, **kwargs)
    )
    return float(min_val), (x1 + int(min_loc[0]), y1 + int(min_loc[1]))


def _center(top_left: tuple[int, int], tmpl: Template) -> tuple[int, int]:
    w, h = tmpl.size
    return top_left[0] + (w >> 1), top_left[1] + (h >> 1)


def _shift(point: tuple[int, int], offset: tuple[int, int]) -> tuple[int, int]:
    return point[0] + offset[0], point[1] + offset[1]


def _inside(point: tuple[int, int], rect: Rect = MAP_ROI) -> bool:
    x1, y1, x2, y2 = rect
    return x1 <= point[0] <= x2 and y1 <= point[1] <= y2


def find_next_node(image: np.ndarray) -> tuple[int, int] | None:
    """Tap point on the next story-map node, or None when there is no marker.

    The returned point is the node body (artwork center), not the floating
    badge tip. None means: no badge, a badge that matched too poorly (e.g. one
    dimmed behind a modal overlay), signals that disagree, or a node that would
    fall outside :data:`fgo.detect.glow.MAP_ROI`.
    """
    frame = _bgr(image)
    tmpl = _template()
    if frame is None or tmpl is None:
        return None
    score, top_left = match_badge(frame)
    if top_left is None or score >= SCORE_MAX:
        return None

    node = _shift(_center(top_left, tmpl), NODE_OFFSET)
    glow = find_glow(frame)
    if glow is not None:
        node_glow = _shift(glow, GLOW_NODE_OFFSET)
        dx = node[0] - node_glow[0]
        dy = node[1] - node_glow[1]
        if (dx * dx + dy * dy) ** 0.5 > AGREE_RADIUS:
            return None
        # Average the two estimates; they are within a few px on the corpus.
        node = ((node[0] + node_glow[0]) >> 1, (node[1] + node_glow[1]) >> 1)

    if not _inside(node):
        return None
    return node
