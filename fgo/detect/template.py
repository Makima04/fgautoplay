"""Load region templates and run FGO-py-style SQDIFF matching.

Templates are BGR (optional alpha). RGB crops have no mask: do not treat
#000 as transparent — 「是」is black on white and would punch out.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH

# FGO-py ``_compare`` default. Lower SQDIFF is a better match.
DEFAULT_THRESHOLD = 0.05

Point = tuple[int, int]
Rect = tuple[int, int, int, int]  # x1, y1, x2, y2


def assets_dir(region: str = "CN") -> Path:
    return Path(__file__).resolve().parents[1] / "assets" / region.lower()


@dataclass(frozen=True)
class Template:
    name: str
    bgr: np.ndarray
    mask: np.ndarray | None

    @property
    def size(self) -> tuple[int, int]:
        h, w = self.bgr.shape[:2]
        return w, h


@dataclass(frozen=True)
class Hit:
    name: str
    score: float
    threshold: float
    top_left: Point | None
    center: Point | None
    missing: bool = False

    @property
    def found(self) -> bool:
        return (
            not self.missing
            and self.top_left is not None
            and self.score < self.threshold
        )


def load_template(path: Path, name: str | None = None) -> Template:
    image = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
    if image is None:
        raise FileNotFoundError(f"cannot read template {path}")
    stem = name if name is not None else path.stem
    if image.ndim == 3 and image.shape[2] == 4:
        return Template(stem, image[:, :, :3], image[:, :, 3])
    if image.ndim == 2:
        image = cv2.cvtColor(image, cv2.COLOR_GRAY2BGR)
    return Template(stem, image, None)


def load_templates(region: str = "CN", directory: Path | None = None) -> dict[str, Template]:
    root = directory if directory is not None else assets_dir(region)
    if not root.is_dir():
        return {}
    bank: dict[str, Template] = {}
    for path in sorted(root.glob("*.png")):
        bank[path.stem] = load_template(path)
    return bank


def clamp_rect(rect: Rect, width: int, height: int) -> Rect:
    x1, y1, x2, y2 = rect
    x1 = max(0, min(x1, width))
    y1 = max(0, min(y1, height))
    x2 = max(x1, min(x2, width))
    y2 = max(y1, min(y2, height))
    return x1, y1, x2, y2


def crop(image: np.ndarray, rect: Rect) -> np.ndarray:
    x1, y1, x2, y2 = clamp_rect(rect, image.shape[1], image.shape[0])
    return image[y1:y2, x1:x2]


def loc(
    image: np.ndarray,
    tmpl: Template,
    rect: Rect = (0, 0, LOGIC_WIDTH, LOGIC_HEIGHT),
) -> tuple[float, Point]:
    """Return ``(min_sqdiff, top_left)`` inside ``rect``. 1.0 if ROI is too small."""
    region = crop(image, rect)
    th, tw = tmpl.bgr.shape[:2]
    if region.shape[0] < th or region.shape[1] < tw:
        return 1.0, (rect[0], rect[1])
    kwargs = {}
    if tmpl.mask is not None:
        kwargs["mask"] = tmpl.mask
    min_val, _, min_loc, _ = cv2.minMaxLoc(
        cv2.matchTemplate(region, tmpl.bgr, cv2.TM_SQDIFF_NORMED, **kwargs)
    )
    return float(min_val), (rect[0] + int(min_loc[0]), rect[1] + int(min_loc[1]))


def match(
    image: np.ndarray,
    tmpl: Template,
    rect: Rect = (0, 0, LOGIC_WIDTH, LOGIC_HEIGHT),
    threshold: float = DEFAULT_THRESHOLD,
) -> Hit:
    score, top_left = loc(image, tmpl, rect)
    tw, th = tmpl.size
    center = (top_left[0] + (tw >> 1), top_left[1] + (th >> 1))
    return Hit(tmpl.name, score, threshold, top_left, center)


def compare(
    image: np.ndarray,
    tmpl: Template,
    rect: Rect = (0, 0, LOGIC_WIDTH, LOGIC_HEIGHT),
    threshold: float = DEFAULT_THRESHOLD,
) -> bool:
    return match(image, tmpl, rect, threshold).found


def find(
    image: np.ndarray,
    tmpl: Template,
    rect: Rect = (0, 0, LOGIC_WIDTH, LOGIC_HEIGHT),
    threshold: float = DEFAULT_THRESHOLD,
) -> Point | None:
    hit = match(image, tmpl, rect, threshold)
    return hit.center if hit.found else None
