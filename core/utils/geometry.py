"""坐标与 ROI 几何工具 / Coordinate and ROI geometry helpers.

纯函数，无副作用，便于在截图坐标与设备坐标之间换算。
Pure functions for scaling points/rects between screenshot and device spaces.
"""

from __future__ import annotations

import random
from typing import NamedTuple


class Point(NamedTuple):
    """二维点 / 2D point (x, y)."""

    x: int
    y: int


class Rect(NamedTuple):
    """矩形区域 / Axis-aligned rectangle (x, y, w, h).

    Attributes:
        x: 左上角 x / top-left x
        y: 左上角 y / top-left y
        w: 宽度 / width
        h: 高度 / height
    """

    x: int
    y: int
    w: int
    h: int

    def center(self) -> Point:
        """返回矩形中心点（整数截断）/ Return integer center point."""
        return Point(self.x + self.w // 2, self.y + self.h // 2)

    def as_slice(self) -> tuple[slice, slice]:
        """转为 numpy 风格 ``[y:y+h, x:x+w]`` 切片。

        Convert to numpy-style ``(row_slice, col_slice)`` for image arrays
        indexed as ``img[y:y+h, x:x+w]``.
        """
        return slice(self.y, self.y + self.h), slice(self.x, self.x + self.w)

    def contains(self, point: Point) -> bool:
        """判断点是否落在矩形内（半开区间 [x, x+w) × [y, y+h)）。

        Whether *point* lies in the half-open rect ``[x, x+w) × [y, y+h)``.
        """
        return (
            self.x <= point.x < self.x + self.w
            and self.y <= point.y < self.y + self.h
        )


def scale_point(
    point: Point,
    from_size: tuple[int, int],
    to_size: tuple[int, int],
) -> Point:
    """按分辨率比例缩放点坐标。

    Scale a point from one resolution to another.

    Args:
        point: 原始坐标 / Source point.
        from_size: 源分辨率 ``(width, height)`` / Source (width, height).
        to_size: 目标分辨率 ``(width, height)`` / Target (width, height).

    Returns:
        缩放后的整型坐标 / Scaled integer point.

    Raises:
        ValueError: 源分辨率为 0。
    """
    from_w, from_h = from_size
    to_w, to_h = to_size
    if from_w == 0 or from_h == 0:
        raise ValueError(
            f"源分辨率不能为 0 / from_size must be non-zero, got {from_size}"
        )
    return Point(
        int(round(point.x * to_w / from_w)),
        int(round(point.y * to_h / from_h)),
    )


def scale_rect(
    rect: Rect,
    from_size: tuple[int, int],
    to_size: tuple[int, int],
) -> Rect:
    """按分辨率比例缩放矩形。

    Scale a rect from one resolution to another (position and size).

    Args:
        rect: 原始矩形 / Source rect.
        from_size: 源分辨率 ``(width, height)`` / Source (width, height).
        to_size: 目标分辨率 ``(width, height)`` / Target (width, height).

    Returns:
        缩放后的整型矩形 / Scaled integer rect.

    Raises:
        ValueError: 源分辨率为 0。
    """
    from_w, from_h = from_size
    to_w, to_h = to_size
    if from_w == 0 or from_h == 0:
        raise ValueError(
            f"源分辨率不能为 0 / from_size must be non-zero, got {from_size}"
        )
    return Rect(
        int(round(rect.x * to_w / from_w)),
        int(round(rect.y * to_h / from_h)),
        int(round(rect.w * to_w / from_w)),
        int(round(rect.h * to_h / from_h)),
    )


def clamp_point(point: Point, width: int, height: int) -> Point:
    """将点限制在 ``[0, width) × [0, height)`` 范围内。

    Clamp point into the half-open bounds ``[0, width) × [0, height)``.

    Args:
        point: 原始点 / Input point.
        width: 画布宽度 / Canvas width.
        height: 画布高度 / Canvas height.

    Returns:
        钳制后的点 / Clamped point.
    """
    if width <= 0 or height <= 0:
        return Point(0, 0)
    return Point(
        max(0, min(point.x, width - 1)),
        max(0, min(point.y, height - 1)),
    )


def add_random_offset(
    point: Point,
    offset: int,
    rng: random.Random | None = None,
) -> Point:
    """为点添加均匀随机偏移，模拟人类点击抖动。

    Add a uniform random offset in ``[-offset, offset]`` on each axis
    to simulate human-like click jitter.

    Args:
        point: 原始点 / Base point.
        offset: 最大偏移像素（非负）；0 则原样返回。
            Max absolute offset in pixels (non-negative); 0 returns *point*.
        rng: 可选随机源，便于单测复现；默认使用模块级 ``random``。
            Optional RNG for reproducible tests; defaults to module ``random``.

    Returns:
        抖动后的点（不自动钳制边界）/ Jittered point (not auto-clamped).
    """
    if offset <= 0:
        return point
    r = rng if rng is not None else random
    dx = r.randint(-offset, offset)
    dy = r.randint(-offset, offset)
    return Point(point.x + dx, point.y + dy)
