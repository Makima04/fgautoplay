"""高层设备控制器 / High-level device controller.

**统一多分辨率约定（16:9 横屏）：**

1. 配置 / 模板 / 业务坐标一律使用 **设计分辨率**（默认 1920×1080）。
2. ``screenshot()`` 默认把设备截图 **归一化到设计分辨率** 再返回，
   视觉匹配与 ROI 始终在同一画布上。
3. ``click_logic`` / ``swipe_logic`` 接收设计坐标，经
   ``ResolutionMapper`` 映射到设备物理像素再 tap。

原图像素仅通过 ``screenshot_raw()`` / ``screenshot(normalize=False)`` 获取
（调试、裁模板、分辨率探针用）。
"""

from __future__ import annotations

import time
from typing import Any, Sequence

import numpy as np

from core.device.adb_device import AdbDevice
from core.device.exceptions import DeviceError
from core.utils.coords import (
    DEFAULT_DESIGN_SIZE,
    scale_roi,
    scale_xy,
)
from core.utils.geometry import Point, add_random_offset
from core.utils.logger import get_logger
from core.utils.resolution import ResolutionMapper, ScaleMode

logger = get_logger("device.controller")


class DeviceController:
    """面向业务的设备 API：设计坐标点击 + 自动分辨率探测。

    Args:
        device: 底层 ``AdbDevice``。
        design_size: 配置/标定坐标所用分辨率（默认 1920×1080）。
        auto_resolution: True 时连接后读取设备真实分辨率（推荐，用于点击映射）。
        click_random_offset: 设计坐标下的点击抖动半径。
        post_click_delay: 点击后等待秒数。
        scale_mode: stretch / letterbox（截图归一化与坐标映射共用）。
        normalize_screenshot: 默认截图是否压到设计分辨率。
            true/auto → 是（推荐）；false → 返回设备原图像素。
    """

    def __init__(
        self,
        device: AdbDevice,
        design_size: tuple[int, int] = DEFAULT_DESIGN_SIZE,
        auto_resolution: bool = True,
        click_random_offset: int = 5,
        post_click_delay: float = 0.3,
        scale_mode: ScaleMode | str = "stretch",
        normalize_screenshot: bool | str = True,
        logic_size: tuple[int, int] | None = None,
    ) -> None:
        self._device = device
        dw, dh = int(design_size[0]), int(design_size[1])
        if dw <= 0 or dh <= 0:
            raise ValueError(f"design_size must be positive, got {design_size}")
        self._design_size: tuple[int, int] = (dw, dh)
        # 兼容旧参数名 logic_size：仅作 design 别名
        if logic_size is not None:
            self._design_size = (int(logic_size[0]), int(logic_size[1]))

        self._auto_resolution = bool(auto_resolution)
        self._click_random_offset = max(0, int(click_random_offset))
        self._post_click_delay = float(post_click_delay)
        mode = str(scale_mode).lower()
        self._scale_mode: ScaleMode = (
            "letterbox" if mode == "letterbox" else "stretch"
        )

        if isinstance(normalize_screenshot, str):
            self._normalize_mode = str(normalize_screenshot).lower()
        elif normalize_screenshot is True:
            self._normalize_mode = "true"
        elif normalize_screenshot is False:
            self._normalize_mode = "false"
        else:
            self._normalize_mode = "auto"

        self._device_size: tuple[int, int] | None = None
        self._mapper: ResolutionMapper | None = None

    # ------------------------------------------------------------------
    # Factory
    # ------------------------------------------------------------------

    @classmethod
    def from_settings(cls, settings: dict[str, Any]) -> DeviceController:
        device_cfg = settings.get("device") or {}
        logic_cfg = settings.get("logic_resolution") or {}
        click_cfg = settings.get("click") or {}

        host = str(device_cfg.get("adb_host", "127.0.0.1"))
        port = int(device_cfg.get("adb_port", 16384))
        serial = device_cfg.get("adb_serial", None)
        if serial is not None:
            serial = str(serial)
        connect_timeout = float(device_cfg.get("connect_timeout", 10))
        screenshot_retries = int(device_cfg.get("screenshot_retries", 3))

        # 设计分辨率：配置坐标的基准（可写 design_width 或 width）
        design_w = int(
            logic_cfg.get("design_width", logic_cfg.get("width", 1920))
        )
        design_h = int(
            logic_cfg.get("design_height", logic_cfg.get("height", 1080))
        )
        auto_resolution = bool(logic_cfg.get("auto", logic_cfg.get("auto_resolution", True)))
        scale_mode = str(logic_cfg.get("scale_mode", "stretch"))
        # 默认 true：任意设备分辨率截图统一到 design，模板/ROI 只维护一套
        normalize_screenshot = logic_cfg.get("normalize_screenshot", True)

        random_offset = int(click_cfg.get("random_offset", 5))
        post_click_delay = float(click_cfg.get("post_click_delay", 0.3))

        adb = AdbDevice(
            host=host,
            port=port,
            serial=serial,
            connect_timeout=connect_timeout,
            screenshot_retries=screenshot_retries,
        )
        controller = cls(
            device=adb,
            design_size=(design_w, design_h),
            auto_resolution=auto_resolution,
            click_random_offset=random_offset,
            post_click_delay=post_click_delay,
            scale_mode=scale_mode,
            normalize_screenshot=normalize_screenshot,
        )
        logger.info(
            "DeviceController.from_settings: serial={}, design={}x{}, "
            "auto_resolution={}, normalize={}, offset={}, delay={}",
            adb.serial,
            design_w,
            design_h,
            auto_resolution,
            normalize_screenshot,
            random_offset,
            post_click_delay,
        )
        return controller

    # ------------------------------------------------------------------
    # Connection / screenshot
    # ------------------------------------------------------------------

    def connect(self) -> None:
        self._device.connect()
        try:
            self._device_size = self._device.get_resolution()
            self._rebuild_mapper()
            logger.info(
                "分辨率 / resolution: design={}x{} device={}x{} auto={} "
                "scale=({:.4f},{:.4f}) screenshot_norm={}",
                self._design_size[0],
                self._design_size[1],
                self._device_size[0],
                self._device_size[1],
                self._auto_resolution,
                self.scale_x,
                self.scale_y,
                self._should_normalize(),
            )
        except DeviceError as exc:
            logger.warning("连接后刷新分辨率失败 / resolution refresh failed: {}", exc)

    def disconnect(self) -> None:
        self._device.disconnect()
        self._device_size = None
        self._mapper = None

    def is_connected(self) -> bool:
        return bool(self._device.is_connected())

    def _should_normalize(self) -> bool:
        """默认截图是否归一化到设计分辨率。

        true / auto / 未识别 → 归一化（推荐主路径）；
        false → 返回设备原图（仅调试/裁模板）。
        """
        if self._normalize_mode in ("false", "0", "no", "off"):
            return False
        # true / auto / yes / 1 / 默认
        return True

    def screenshot(self, *, normalize: bool | None = None) -> np.ndarray:
        """截图。默认返回 **设计分辨率** 画布（模板匹配 / ROI 统一坐标系）。

        Args:
            normalize: None 用配置；True 强制设计分辨率；False 强制设备原图。
        """
        image = self._device.screenshot()
        h, w = image.shape[:2]
        self._set_device_size((int(w), int(h)))
        use_norm = self._should_normalize() if normalize is None else bool(normalize)
        if use_norm:
            return self.get_mapper().normalize_image(image)
        return image

    def screenshot_raw(self) -> np.ndarray:
        """设备原图像素（不归一化）。"""
        return self.screenshot(normalize=False)

    def screenshot_logic(self) -> np.ndarray:
        """归一化到设计分辨率（兼容旧名）。"""
        return self.screenshot(normalize=True)

    def screenshot_design(self) -> np.ndarray:
        return self.screenshot(normalize=True)

    # ------------------------------------------------------------------
    # Coordinate mapping (design → device)
    # ------------------------------------------------------------------

    @property
    def scale_x(self) -> float:
        """设备宽 / 设计宽（stretch 下的点击缩放因子）。"""
        dw = self._device_size[0] if self._device_size else self._design_size[0]
        return float(dw) / float(self._design_size[0])

    @property
    def scale_y(self) -> float:
        """设备高 / 设计高。"""
        dh = self._device_size[1] if self._device_size else self._design_size[1]
        return float(dh) / float(self._design_size[1])

    def design_to_device(self, x: float, y: float) -> tuple[int, int]:
        """设计坐标 → 设备物理像素（点击坐标系；走 ResolutionMapper）。"""
        return self.get_mapper().to_device(float(x), float(y))

    def design_to_image(
        self, x: float, y: float, image: np.ndarray
    ) -> tuple[int, int]:
        """设计坐标 → 当前截图像素。

        主路径截图已是设计分辨率时恒等；若传入原图则按宽高比例缩放。
        """
        if image is None or getattr(image, "size", 0) == 0:
            return int(round(x)), int(round(y))
        h, w = image.shape[:2]
        if (int(w), int(h)) == self._design_size:
            return int(round(x)), int(round(y))
        return scale_xy(x, y, self._design_size, (int(w), int(h)))

    def design_roi_to_image(
        self, roi: Sequence[int | float], image: np.ndarray
    ) -> tuple[int, int, int, int]:
        h, w = image.shape[:2]
        if (int(w), int(h)) == self._design_size:
            x, y, rw, rh = [int(round(float(v))) for v in roi[:4]]
            return x, y, max(1, rw), max(1, rh)
        return scale_roi(roi, self._design_size, (int(w), int(h)))

    def logic_to_device(self, x: int | float, y: int | float) -> tuple[int, int]:
        """兼容旧 API：逻辑=设计坐标 → 设备像素。"""
        return self.design_to_device(float(x), float(y))

    def device_to_logic(self, x: int | float, y: int | float) -> tuple[int, int]:
        return self.get_mapper().to_logic(float(x), float(y))

    def device_to_design(self, x: int | float, y: int | float) -> tuple[int, int]:
        """设备像素 → 设计坐标。"""
        return self.device_to_logic(x, y)

    # ------------------------------------------------------------------
    # Input (design coordinates)
    # ------------------------------------------------------------------

    def click_logic(
        self,
        x: int | float,
        y: int | float,
        random_offset: int | None = None,
    ) -> None:
        """在 **设计坐标** 点击，内部换算为设备像素后 tap。"""
        offset = (
            self._click_random_offset
            if random_offset is None
            else max(0, int(random_offset))
        )
        logic_pt = Point(int(round(x)), int(round(y)))
        if offset > 0:
            logic_pt = add_random_offset(logic_pt, offset)

        dx, dy = self.design_to_device(logic_pt.x, logic_pt.y)
        logger.info(
            "click design=({}, {}) offset={} -> device=({}, {}) "
            "[device={}x{} scale={:.3f}x{:.3f}]",
            x,
            y,
            offset,
            dx,
            dy,
            *(self._device_size or (0, 0)),
            self.scale_x,
            self.scale_y,
        )
        self._device.tap(dx, dy)
        if self._post_click_delay > 0:
            time.sleep(self._post_click_delay)

    def long_press_logic(
        self,
        x: int | float,
        y: int | float,
        duration_ms: int = 900,
        random_offset: int | None = 0,
    ) -> None:
        offset = 0 if random_offset is None else max(0, int(random_offset))
        logic_pt = Point(int(round(x)), int(round(y)))
        if offset > 0:
            logic_pt = add_random_offset(logic_pt, offset)
        dx, dy = self.design_to_device(logic_pt.x, logic_pt.y)
        logger.info(
            "long_press design=({}, {}) {}ms -> device=({}, {})",
            x,
            y,
            duration_ms,
            dx,
            dy,
        )
        self._device.long_press(dx, dy, duration_ms=duration_ms)
        if self._post_click_delay > 0:
            time.sleep(self._post_click_delay)

    def swipe_logic(
        self,
        x1: int | float,
        y1: int | float,
        x2: int | float,
        y2: int | float,
        duration_ms: int = 300,
    ) -> None:
        sx, sy = self.design_to_device(x1, y1)
        ex, ey = self.design_to_device(x2, y2)
        logger.info(
            "swipe design=({},{})->({},{}) -> device=({},{})->({},{}) {}ms",
            x1,
            y1,
            x2,
            y2,
            sx,
            sy,
            ex,
            ey,
            duration_ms,
        )
        self._device.swipe(sx, sy, ex, ey, duration_ms=duration_ms)

    # ------------------------------------------------------------------
    # Size helpers
    # ------------------------------------------------------------------

    def get_design_size(self) -> tuple[int, int]:
        return self._design_size

    def get_logic_size(self) -> tuple[int, int]:
        """兼容：返回设计分辨率（配置坐标空间）。"""
        return self._design_size

    def get_device_size(self) -> tuple[int, int]:
        return self._ensure_device_size()

    def get_mapper(self) -> ResolutionMapper:
        self._ensure_device_size()
        if self._mapper is None:
            self._rebuild_mapper()
        assert self._mapper is not None
        return self._mapper

    def get_scale_mode(self) -> ScaleMode:
        return self._scale_mode

    def set_scale_mode(self, mode: ScaleMode | str) -> None:
        m = str(mode).lower()
        self._scale_mode = "letterbox" if m == "letterbox" else "stretch"
        self._rebuild_mapper()

    def _ensure_device_size(self) -> tuple[int, int]:
        if self._device_size is not None:
            return self._device_size
        size = self._device.get_resolution()
        self._set_device_size((int(size[0]), int(size[1])))
        return self._device_size  # type: ignore[return-value]

    def _set_device_size(self, size: tuple[int, int]) -> None:
        if self._device_size != size:
            logger.info(
                "设备分辨率更新 / device size: {}x{} (was {})",
                size[0],
                size[1],
                self._device_size,
            )
            self._device_size = size
            self._rebuild_mapper()
        elif self._mapper is None:
            self._rebuild_mapper()

    def _rebuild_mapper(self) -> None:
        if self._device_size is None:
            self._mapper = None
            return
        # Mapper: design canvas ↔ device pixels
        self._mapper = ResolutionMapper.create(
            self._design_size,
            self._device_size,
            self._scale_mode,
        )

    @property
    def device(self) -> AdbDevice:
        return self._device
