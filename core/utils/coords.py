"""设计坐标（配置 1920×1080）↔ 设备/截图像素 换算。

**多分辨率约定：** YAML / 硬编码点 / 模板一律按 **design**（默认 1920×1080）
编写。运行时截图归一化到 design 做匹配；点击再 design→device。
本模块提供通用 scale 工具；业务主路径优先走 ``DeviceController`` /
``ResolutionMapper``。
"""

from __future__ import annotations

from typing import Sequence

DEFAULT_DESIGN_SIZE: tuple[int, int] = (1920, 1080)


def scale_xy(
    x: float,
    y: float,
    from_size: tuple[int, int],
    to_size: tuple[int, int],
) -> tuple[int, int]:
    fw, fh = int(from_size[0]), int(from_size[1])
    tw, th = int(to_size[0]), int(to_size[1])
    if fw <= 0 or fh <= 0:
        return int(round(x)), int(round(y))
    return int(round(x * tw / fw)), int(round(y * th / fh))


def scale_roi(
    roi: Sequence[int | float],
    from_size: tuple[int, int],
    to_size: tuple[int, int],
) -> tuple[int, int, int, int]:
    """Scale ``(x, y, w, h)`` by mapping opposite corners."""
    x, y, w, h = [float(v) for v in roi[:4]]
    x1, y1 = scale_xy(x, y, from_size, to_size)
    x2, y2 = scale_xy(x + w, y + h, from_size, to_size)
    return x1, y1, max(1, x2 - x1), max(1, y2 - y1)


def scale_point_list(
    points: Sequence[Sequence[int | float]],
    from_size: tuple[int, int],
    to_size: tuple[int, int],
) -> list[tuple[int, int]]:
    out: list[tuple[int, int]] = []
    for p in points:
        if len(p) < 2:
            continue
        out.append(scale_xy(float(p[0]), float(p[1]), from_size, to_size))
    return out


def image_size_wh(image) -> tuple[int, int]:
    """``(width, height)`` from ndarray ``shape (h, w[, c])``."""
    if image is None or getattr(image, "size", 0) == 0:
        return (0, 0)
    h, w = image.shape[:2]
    return int(w), int(h)
