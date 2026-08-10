"""分辨率匹配：设计/逻辑画布 ↔ 设备像素，截图归一化。

主路径（推荐）：
  设备截图 --normalize--> design(1920×1080) 做匹配
  设计坐标 --to_device--> 设备像素 做点击

Modes:
- ``stretch``: independent X/Y scale (same 16:9 aspect ⇒ pure scale).
- ``letterbox``: uniform scale + black bars (non-16:9 devices).
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

import cv2
import numpy as np

from core.utils.geometry import Point, Rect, clamp_point

ScaleMode = Literal["stretch", "letterbox"]


@dataclass(frozen=True)
class ResolutionMapper:
    """逻辑分辨率与设备分辨率之间的双向映射。

    Bidirectional mapping between logic and device resolution.
    """

    logic_size: tuple[int, int]
    device_size: tuple[int, int]
    mode: ScaleMode = "stretch"
    # letterbox 时内容区在逻辑画布上的偏移与缩放后内容尺寸
    # Content origin/size in logic canvas (letterbox); stretch uses full canvas
    content_origin: tuple[int, int] = (0, 0)
    content_size: tuple[int, int] = (0, 0)
    # 设备 → 逻辑 的均匀缩放（letterbox）；stretch 时用 sx/sy
    uniform_scale: float = 1.0
    scale_x: float = 1.0
    scale_y: float = 1.0

    @classmethod
    def create(
        cls,
        logic_size: tuple[int, int],
        device_size: tuple[int, int],
        mode: ScaleMode | str = "stretch",
    ) -> ResolutionMapper:
        lw, lh = int(logic_size[0]), int(logic_size[1])
        dw, dh = int(device_size[0]), int(device_size[1])
        if lw <= 0 or lh <= 0 or dw <= 0 or dh <= 0:
            raise ValueError(
                f"invalid sizes logic={logic_size} device={device_size}"
            )
        mode_norm: ScaleMode = (
            "letterbox" if str(mode).lower() == "letterbox" else "stretch"
        )

        if mode_norm == "stretch":
            sx = lw / dw
            sy = lh / dh
            return cls(
                logic_size=(lw, lh),
                device_size=(dw, dh),
                mode="stretch",
                content_origin=(0, 0),
                content_size=(lw, lh),
                uniform_scale=min(sx, sy),
                scale_x=sx,
                scale_y=sy,
            )

        # letterbox: device → logic canvas with uniform scale
        scale = min(lw / dw, lh / dh)
        cw = max(1, int(round(dw * scale)))
        ch = max(1, int(round(dh * scale)))
        ox = (lw - cw) // 2
        oy = (lh - ch) // 2
        return cls(
            logic_size=(lw, lh),
            device_size=(dw, dh),
            mode="letterbox",
            content_origin=(ox, oy),
            content_size=(cw, ch),
            uniform_scale=scale,
            scale_x=scale,
            scale_y=scale,
        )

    @property
    def same_size(self) -> bool:
        return self.logic_size == self.device_size

    @property
    def same_aspect(self) -> bool:
        lw, lh = self.logic_size
        dw, dh = self.device_size
        # 允许 1px 量级误差 / allow ~1px float noise
        return abs(lw * dh - lh * dw) <= max(lw, lh, dw, dh)

    def to_device(self, x: float, y: float) -> tuple[int, int]:
        """逻辑坐标 → 设备像素 / Logic → device pixels."""
        dw, dh = self.device_size
        if self.mode == "stretch":
            dx = x / self.scale_x if self.scale_x else 0.0
            dy = y / self.scale_y if self.scale_y else 0.0
        else:
            ox, oy = self.content_origin
            scale = self.uniform_scale or 1.0
            dx = (x - ox) / scale
            dy = (y - oy) / scale
        pt = clamp_point(Point(int(round(dx)), int(round(dy))), dw, dh)
        return pt.x, pt.y

    def to_logic(self, x: float, y: float) -> tuple[int, int]:
        """设备像素 → 逻辑坐标 / Device → logic coords."""
        lw, lh = self.logic_size
        if self.mode == "stretch":
            lx = x * self.scale_x
            ly = y * self.scale_y
        else:
            ox, oy = self.content_origin
            scale = self.uniform_scale or 1.0
            lx = x * scale + ox
            ly = y * scale + oy
        pt = clamp_point(Point(int(round(lx)), int(round(ly))), lw, lh)
        return pt.x, pt.y

    def scale_rect_to_device(self, rect: Rect) -> Rect:
        """逻辑 ROI → 设备 ROI（角点映射后取包围盒）。"""
        x1, y1 = self.to_device(rect.x, rect.y)
        x2, y2 = self.to_device(rect.x + rect.w, rect.y + rect.h)
        left, right = min(x1, x2), max(x1, x2)
        top, bottom = min(y1, y2), max(y1, y2)
        return Rect(left, top, max(1, right - left), max(1, bottom - top))

    def normalize_image(self, image: np.ndarray) -> np.ndarray:
        """将设备截图归一化为逻辑分辨率 BGR 图。

        Resize (and letterbox if needed) a device-frame image to logic size.
        If already logic-sized, returns a copy only when shape matches exactly.
        """
        if image is None or getattr(image, "size", 0) == 0:
            lw, lh = self.logic_size
            return np.zeros((lh, lw, 3), dtype=np.uint8)

        h, w = image.shape[:2]
        lw, lh = self.logic_size
        if (w, h) == (lw, lh):
            return image

        # 若传入尺寸与构造时 device 不一致，按当前帧临时重建映射
        if (w, h) != self.device_size:
            tmp = ResolutionMapper.create((lw, lh), (w, h), self.mode)
            return tmp.normalize_image(image)

        # 缩小时用 AREA 抗锯齿；放大用 CUBIC 保边缘（裁模板更准）
        interp = cv2.INTER_AREA if (w >= lw and h >= lh) else cv2.INTER_CUBIC

        if self.mode == "stretch":
            return cv2.resize(image, (lw, lh), interpolation=interp)

        # letterbox: 等比缩放到 content_size，再贴到黑色逻辑画布
        cw, ch = self.content_size
        ox, oy = self.content_origin
        resized = cv2.resize(image, (cw, ch), interpolation=interp)
        canvas = np.zeros((lh, lw, 3), dtype=image.dtype)
        # 源图可能是单通道
        if resized.ndim == 2:
            resized = cv2.cvtColor(resized, cv2.COLOR_GRAY2BGR)
        canvas[oy : oy + ch, ox : ox + cw] = resized
        return canvas

    def describe(self) -> str:
        lw, lh = self.logic_size
        dw, dh = self.device_size
        return (
            f"logic={lw}x{lh} device={dw}x{dh} mode={self.mode} "
            f"aspect_match={self.same_aspect} "
            f"sx={self.scale_x:.4f} sy={self.scale_y:.4f}"
        )


def normalize_to_logic(
    image: np.ndarray,
    logic_size: tuple[int, int],
    mode: ScaleMode | str = "stretch",
) -> np.ndarray:
    """便捷函数：把任意尺寸截图归一化到逻辑分辨率。

    Convenience: normalize any frame to ``logic_size``.
    """
    if image is None or getattr(image, "size", 0) == 0:
        lw, lh = int(logic_size[0]), int(logic_size[1])
        return np.zeros((lh, lw, 3), dtype=np.uint8)
    h, w = image.shape[:2]
    mapper = ResolutionMapper.create(logic_size, (w, h), mode)
    return mapper.normalize_image(image)
