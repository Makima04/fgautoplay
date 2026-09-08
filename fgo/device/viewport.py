"""16:9 letterbox + 1280×720 normalize, matching FGO-py ``adjustOffset``.

Device framebuffer stays whatever the emulator is (e.g. 1920×1080).
Detect / KEYMAP always see 1280×720. P0 never calls ``wm size``.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_SIZE, LOGIC_WIDTH

Point = tuple[int, int]
RenderRect = tuple[int, int, int, int]  # left, top, width, height


def _letterbox(width: int, height: int) -> tuple[float, Point]:
    """Return ``(scale, (border_x, border_y))`` in render pixels.

    ``scale`` is logic/content so ``device = logic / scale + border + origin``.
    Wider than 16:9 crops left/right; otherwise crop top/bottom.
    """
    if width <= 0 or height <= 0:
        raise ValueError(f"invalid render size {width}x{height}")
    if width * 9 > height * 16:
        scale = LOGIC_HEIGHT / height
        border_x = round(width - height * 16 / 9) >> 1
        return scale, (border_x, 0)
    scale = LOGIC_WIDTH / width
    border_y = round(height - width * 9 / 16) >> 1
    return scale, (0, border_y)


@dataclass(frozen=True)
class Viewport:
    """Maps 1280×720 logical coords onto a framebuffer render rect."""

    render: RenderRect
    scale: float
    border: Point
    source_size: Point

    @classmethod
    def from_frame(
        cls,
        width: int,
        height: int,
        render: RenderRect | None = None,
    ) -> Viewport:
        left, top, rw, rh = render if render is not None else (0, 0, width, height)
        if rw <= 0 or rh <= 0:
            raise ValueError(f"invalid render rect {(left, top, rw, rh)}")
        scale, border = _letterbox(rw, rh)
        return cls(
            render=(left, top, rw, rh),
            scale=scale,
            border=border,
            source_size=(width, height),
        )

    @property
    def frame_size(self) -> Point:
        return self.source_size

    @property
    def content_rect(self) -> RenderRect:
        left, top, width, height = self.render
        bx, by = self.border
        return (left + bx, top + by, width - 2 * bx, height - 2 * by)

    def to_device(self, x: float, y: float) -> Point:
        left, top, width, height = self.render
        bx, by = self.border
        dx = round(x / self.scale + bx + left)
        dy = round(y / self.scale + by + top)
        return (
            max(left, min(dx, left + width - 1)),
            max(top, min(dy, top + height - 1)),
        )

    def to_logic(self, x: float, y: float) -> Point:
        left, top, _, _ = self.render
        bx, by = self.border
        lx = round((x - bx - left) * self.scale)
        ly = round((y - by - top) * self.scale)
        return (
            max(0, min(lx, LOGIC_WIDTH - 1)),
            max(0, min(ly, LOGIC_HEIGHT - 1)),
        )

    def normalize(self, image: np.ndarray) -> np.ndarray:
        """Crop the 16:9 game area and resize to 1280×720 BGR."""
        if image is None or image.size == 0:
            return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)
        cx, cy, cw, ch = self.content_rect
        h, w = image.shape[:2]
        x1 = max(0, min(cx, w))
        y1 = max(0, min(cy, h))
        x2 = max(x1 + 1, min(cx + cw, w))
        y2 = max(y1 + 1, min(cy + ch, h))
        crop = image[y1:y2, x1:x2]
        if crop.shape[1] == LOGIC_WIDTH and crop.shape[0] == LOGIC_HEIGHT:
            return crop
        interp = (
            cv2.INTER_AREA
            if crop.shape[1] >= LOGIC_WIDTH and crop.shape[0] >= LOGIC_HEIGHT
            else cv2.INTER_CUBIC
        )
        return cv2.resize(crop, LOGIC_SIZE, interpolation=interp)


def ensure_landscape(image: np.ndarray) -> np.ndarray:
    """Rotate a portrait framebuffer so Detect always sees landscape."""
    if image is None or image.size == 0:
        return image
    h, w = image.shape[:2]
    if h > w:
        return cv2.rotate(image, cv2.ROTATE_90_CLOCKWISE)
    return image


def load_logic_image(path: Path | str) -> np.ndarray:
    """Read a PNG and normalize to 1280×720 BGR."""
    image = cv2.imread(str(path), cv2.IMREAD_COLOR)
    if image is None:
        raise FileNotFoundError(path)
    image = ensure_landscape(image)
    h, w = image.shape[:2]
    if (w, h) == LOGIC_SIZE:
        return image
    return Viewport.from_frame(w, h).normalize(image)
