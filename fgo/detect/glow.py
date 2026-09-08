"""HSV finder for the story-map next-node glow.

P0 GlowNodeMap: gold/white highlight ring, no templates and no taps.
"""

from __future__ import annotations

import cv2
import numpy as np

from fgo.detect.template import Rect, clamp_rect

MAP_ROI: Rect = (40, 70, 1260, 520)  # exclude 管理室 / 菜单 / 礼物 / 御主任务

# OpenCV H is 0–179. 「下一个」triangle sits near H=22, S>200; orange AP
# badges are H≈10–12. White sparkle is any H, low S, high V.
_GOLD_LO = (10, 80, 150)
_GOLD_HI = (40, 255, 255)
_WHITE_LO = (0, 0, 220)
_WHITE_HI = (180, 40, 255)
_NEXT_HUE = 22.0

_MIN_DIM = 18
_MAX_DIM = 140
_MIN_AREA = 80
_MAX_ASPECT = 4.0
_MIN_MEAN_S = 120.0
_WHITE_WASH = 0.10


def find_glow(image, rect: Rect = MAP_ROI) -> tuple[int, int] | None:
    """Return logical-canvas center of the strongest gold/white node glow, or None."""
    if not isinstance(image, np.ndarray) or image.size == 0 or image.ndim < 2:
        return None
    if image.ndim == 2:
        image = cv2.cvtColor(image, cv2.COLOR_GRAY2BGR)
    elif image.ndim != 3:
        return None

    x1, y1, x2, y2 = clamp_rect(rect, int(image.shape[1]), int(image.shape[0]))
    roi = image[y1:y2, x1:x2]
    if roi.size == 0 or roi.shape[0] < 2 or roi.shape[1] < 2:
        return None

    hsv = cv2.cvtColor(roi, cv2.COLOR_BGR2HSV)
    gold = cv2.inRange(hsv, _GOLD_LO, _GOLD_HI)
    best = _best_blob(gold, hsv, goldish=True)

    white = cv2.inRange(hsv, _WHITE_LO, _WHITE_HI)
    if white.size and (int(np.count_nonzero(white)) / white.size) < _WHITE_WASH:
        white_hit = _best_blob(white, hsv, goldish=False)
        if white_hit is not None and (best is None or white_hit[0] > best[0]):
            best = white_hit

    if best is None:
        return None
    _, cx, cy = best
    return (x1 + int(round(cx)), y1 + int(round(cy)))


def _best_blob(
    mask: np.ndarray, hsv: np.ndarray, goldish: bool
) -> tuple[float, float, float] | None:
    """Return ``(score, cx, cy)`` of the best node-sized blob, or None."""
    if mask.size == 0 or not mask.any():
        return None
    kernel = cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (3, 3))
    closed = cv2.morphologyEx(mask, cv2.MORPH_CLOSE, kernel)
    n_labels, labels, stats, cents = cv2.connectedComponentsWithStats(closed, 8)
    best: tuple[float, float, float] | None = None
    for i in range(1, n_labels):
        _x, _y, w, h, area = stats[i]
        if w < _MIN_DIM or h < _MIN_DIM or w > _MAX_DIM or h > _MAX_DIM:
            continue
        if int(area) < _MIN_AREA:
            continue
        if max(w, h) / max(int(min(w, h)), 1) > _MAX_ASPECT:
            continue
        pixels = hsv[labels == i]
        mean_s = float(pixels[:, 1].mean())
        if goldish and mean_s < _MIN_MEAN_S:
            continue
        mean_h = float(pixels[:, 0].mean())
        if goldish:
            # Prefer 「下一个」gold over orange badges / tan parchment.
            score = mean_s - 6.0 * abs(mean_h - _NEXT_HUE)
        else:
            score = mean_s * 0.25
        cx, cy = float(cents[i][0]), float(cents[i][1])
        if best is None or score > best[0]:
            best = (score, cx, cy)
    return best
