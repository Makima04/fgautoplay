"""Public Device: ADB I/O in 1280×720 logical space + KEYMAP."""

from __future__ import annotations

import logging
import threading
import time

import numpy as np

from fgo.const import LOGIC_SIZE, PACKAGE_TO_REGION
from fgo.device.adb import AdbBackend
from fgo.device.exceptions import DeviceConnectionError
from fgo.device.keymap import KEYMAP, resolve_key
from fgo.device.viewport import Viewport, ensure_landscape

logger = logging.getLogger("fgo.device")


class Device:
    """Screenshot / tap / swipe / press. Strategy code never sees device pixels."""

    def __init__(self, serial: str | None = None) -> None:
        self._adb = AdbBackend(serial=serial)
        self._viewport: Viewport | None = None
        self._package: str | None = None
        self._lock = threading.Lock()

    @property
    def name(self) -> str | None:
        try:
            return self._adb.serial
        except DeviceConnectionError:
            return None

    @property
    def serial(self) -> str | None:
        return self.name

    @property
    def package(self) -> str | None:
        return self._package

    @property
    def region(self) -> str:
        return PACKAGE_TO_REGION.get(self._package or "", "CN")

    @property
    def available(self) -> bool:
        return self._adb.is_connected()

    @property
    def viewport(self) -> Viewport:
        if self._viewport is None:
            raise DeviceConnectionError("no viewport; connect() or screenshot() first")
        return self._viewport

    def connect(self, serial: str | None = None) -> Device:
        self._adb.connect(serial)
        self._package = self._adb.foreground_package()
        raw = ensure_landscape(self._adb.screenshot())
        h, w = raw.shape[:2]
        self._viewport = Viewport.from_frame(w, h)
        logger.info(
            "ready serial=%s package=%s region=%s frame=%sx%s scale=%.4f border=%s",
            self.name,
            self._package,
            self.region,
            w,
            h,
            self._viewport.scale,
            self._viewport.border,
        )
        return self

    def close(self) -> None:
        self._adb.close()
        self._viewport = None

    def __enter__(self) -> Device:
        if not self.available:
            self.connect()
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()

    def screenshot(self) -> np.ndarray:
        with self._lock:
            raw = ensure_landscape(self._adb.screenshot())
            h, w = raw.shape[:2]
            if self._viewport is None or self._viewport.frame_size != (w, h):
                self._viewport = Viewport.from_frame(w, h)
            return self._viewport.normalize(raw)

    def touch(self, pos: tuple[float, float], wait: float = 0) -> tuple[int, int]:
        """Tap a logical 1280×720 point. ``wait`` is milliseconds (FGO-py)."""
        device_pos = self.viewport.to_device(pos[0], pos[1])
        with self._lock:
            self._adb.tap(*device_pos)
        if wait:
            time.sleep(wait * 0.001)
        return device_pos

    def swipe(
        self,
        begin: tuple[float, float],
        end: tuple[float, float],
        duration_ms: int = 300,
    ) -> tuple[tuple[int, int], tuple[int, int]]:
        p1 = self.viewport.to_device(begin[0], begin[1])
        p2 = self.viewport.to_device(end[0], end[1])
        with self._lock:
            self._adb.swipe(*p1, *p2, duration_ms=duration_ms)
        return p1, p2

    def press(self, key: str, wait: float = 0) -> tuple[int, int]:
        raw = resolve_key(key)
        return self.touch(KEYMAP[raw], wait=wait)

    def info(self) -> dict[str, object]:
        vp = self._viewport
        return {
            "serial": self.name,
            "package": self._package,
            "region": self.region,
            "logic": LOGIC_SIZE,
            "frame": None if vp is None else vp.frame_size,
            "render": None if vp is None else vp.render,
            "scale": None if vp is None else vp.scale,
            "border": None if vp is None else vp.border,
            "connected": self.available,
        }


def connect(serial: str | None = None) -> Device:
    return Device(serial=serial).connect()
