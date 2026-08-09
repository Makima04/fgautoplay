"""高层设备控制器 / High-level device controller with logical coordinates.

业务逻辑只使用逻辑分辨率坐标；本类负责映射到设备物理像素。
Business code uses logical resolution only; this class maps to physical pixels.
"""

from __future__ import annotations

import time
from typing import Any

import numpy as np

from core.device.adb_device import AdbDevice
from core.device.exceptions import DeviceError

try:
    from core.utils.geometry import Point, add_random_offset, scale_point
except Exception:  # pragma: no cover - defensive local fallbacks
    from typing import NamedTuple
    import random as _random

    class Point(NamedTuple):  # type: ignore[no-redef]
        x: int
        y: int

    def scale_point(  # type: ignore[misc]
        point: Point | tuple[int, int],
        from_size: tuple[int, int],
        to_size: tuple[int, int],
    ) -> Point:
        if not isinstance(point, Point):
            point = Point(int(point[0]), int(point[1]))
        fw, fh = from_size
        tw, th = to_size
        if fw == 0 or fh == 0:
            raise ValueError(f"from_size must be non-zero, got {from_size}")
        return Point(int(round(point.x * tw / fw)), int(round(point.y * th / fh)))

    def add_random_offset(  # type: ignore[misc]
        point: Point,
        offset: int,
        rng: Any = None,
    ) -> Point:
        if offset <= 0:
            return point
        r = rng if rng is not None else _random
        return Point(
            point.x + r.randint(-offset, offset),
            point.y + r.randint(-offset, offset),
        )


try:
    from core.utils.logger import get_logger
except Exception:  # pragma: no cover
    import logging

    def get_logger(name: str | None = None) -> Any:  # type: ignore[misc]
        return logging.getLogger(name or "device")


logger = get_logger("device.controller")


class DeviceController:
    """面向业务的设备 API：逻辑坐标点击 / 滑动 / 截图。

    High-level API: click/swipe in logical coordinates, raw screenshots.

    Args:
        device: 底层 ``AdbDevice`` 实例。
        logic_size: 逻辑分辨率 ``(width, height)``，默认 1920×1080。
        click_random_offset: 默认点击抖动（逻辑像素，映射前施加于逻辑点）。
        post_click_delay: 每次点击后的等待秒数。
    """

    def __init__(
        self,
        device: AdbDevice,
        logic_size: tuple[int, int] = (1920, 1080),
        click_random_offset: int = 5,
        post_click_delay: float = 0.3,
    ) -> None:
        self._device = device
        lw, lh = int(logic_size[0]), int(logic_size[1])
        if lw <= 0 or lh <= 0:
            raise ValueError(
                f"logic_size 必须为正 / logic_size must be positive, got {logic_size}"
            )
        self._logic_size: tuple[int, int] = (lw, lh)
        self._click_random_offset = max(0, int(click_random_offset))
        self._post_click_delay = float(post_click_delay)
        # 缓存设备分辨率；截图或 get_resolution 时刷新
        self._device_size: tuple[int, int] | None = None

    # ------------------------------------------------------------------
    # Factory
    # ------------------------------------------------------------------

    @classmethod
    def from_settings(cls, settings: dict[str, Any]) -> DeviceController:
        """从 ``settings.yaml`` 风格字典构建控制器。

        Build a controller from a settings dict (``config/settings.yaml`` shape).

        读取字段：
        - ``device.adb_host`` / ``device.adb_port`` / ``device.adb_serial``
        - ``device.connect_timeout`` / ``device.screenshot_retries``
        - ``logic_resolution.width`` / ``logic_resolution.height``
        - ``click.random_offset`` / ``click.post_click_delay``
        """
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

        logic_w = int(logic_cfg.get("width", 1920))
        logic_h = int(logic_cfg.get("height", 1080))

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
            logic_size=(logic_w, logic_h),
            click_random_offset=random_offset,
            post_click_delay=post_click_delay,
        )
        logger.info(
            "DeviceController.from_settings: serial={}, logic={}x{}, offset={}, delay={}",
            adb.serial,
            logic_w,
            logic_h,
            random_offset,
            post_click_delay,
        )
        return controller

    # ------------------------------------------------------------------
    # Connection / screenshot passthrough
    # ------------------------------------------------------------------

    def connect(self) -> None:
        """连接底层设备 / Connect the underlying AdbDevice."""
        self._device.connect()
        try:
            self._device_size = self._device.get_resolution()
        except DeviceError as exc:
            logger.warning("连接后刷新分辨率失败 / resolution refresh failed: {}", exc)

    def disconnect(self) -> None:
        """断开底层设备 / Disconnect the underlying AdbDevice."""
        self._device.disconnect()
        self._device_size = None

    def is_connected(self) -> bool:
        """设备是否已连接 / Whether the underlying AdbDevice is connected."""
        return bool(self._device.is_connected())

    def screenshot(self) -> np.ndarray:
        """截取设备原始截图（BGR），并刷新设备分辨率缓存。

        Capture a raw BGR screenshot and refresh cached device size.
        """
        image = self._device.screenshot()
        h, w = image.shape[:2]
        self._device_size = (int(w), int(h))
        return image

    # ------------------------------------------------------------------
    # Coordinate mapping
    # ------------------------------------------------------------------

    def logic_to_device(self, x: int | float, y: int | float) -> tuple[int, int]:
        """逻辑坐标 → 设备物理像素。

        Map logical ``(x, y)`` to device pixel coordinates.
        """
        device_size = self._ensure_device_size()
        point = scale_point(
            Point(int(round(x)), int(round(y))),
            self._logic_size,
            device_size,
        )
        return int(point.x), int(point.y)

    def device_to_logic(self, x: int | float, y: int | float) -> tuple[int, int]:
        """设备物理像素 → 逻辑坐标。

        Map device pixel ``(x, y)`` back to logical coordinates.
        """
        device_size = self._ensure_device_size()
        point = scale_point(
            Point(int(round(x)), int(round(y))),
            device_size,
            self._logic_size,
        )
        return int(point.x), int(point.y)

    # ------------------------------------------------------------------
    # Logical input
    # ------------------------------------------------------------------

    def click_logic(
        self,
        x: int | float,
        y: int | float,
        random_offset: int | None = None,
    ) -> None:
        """在逻辑坐标点击（可选抖动），映射后 tap，并 sleep ``post_click_delay``。

        Click at logical coordinates with optional jitter, then wait.

        Args:
            x, y: 逻辑坐标。
            random_offset: 逻辑像素抖动半径；``None`` 使用默认配置；``0`` 关闭。
        """
        offset = (
            self._click_random_offset
            if random_offset is None
            else max(0, int(random_offset))
        )
        logic_pt = Point(int(round(x)), int(round(y)))
        if offset > 0:
            logic_pt = add_random_offset(logic_pt, offset)

        dx, dy = self.logic_to_device(logic_pt.x, logic_pt.y)
        logger.debug(
            "click_logic ({}, {}) +offset={} -> device ({}, {})",
            x,
            y,
            offset,
            dx,
            dy,
        )
        self._device.tap(dx, dy)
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
        """在逻辑坐标间滑动 / Swipe between logical coordinates.

        Args:
            x1, y1: 逻辑起点。
            x2, y2: 逻辑终点。
            duration_ms: 持续时间（毫秒）。
        """
        sx, sy = self.logic_to_device(x1, y1)
        ex, ey = self.logic_to_device(x2, y2)
        logger.debug(
            "swipe_logic ({},{})->({},{}) -> device ({},{})->({},{}) {}ms",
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

    def get_logic_size(self) -> tuple[int, int]:
        """返回逻辑分辨率 ``(width, height)``。"""
        return self._logic_size

    def get_device_size(self) -> tuple[int, int]:
        """返回设备分辨率 ``(width, height)``（必要时查询设备）。"""
        return self._ensure_device_size()

    def _ensure_device_size(self) -> tuple[int, int]:
        """返回缓存的设备尺寸；若无缓存则向设备查询。"""
        if self._device_size is not None:
            return self._device_size
        size = self._device.get_resolution()
        self._device_size = (int(size[0]), int(size[1]))
        return self._device_size

    @property
    def device(self) -> AdbDevice:
        """底层 ``AdbDevice`` 实例 / Underlying AdbDevice."""
        return self._device
