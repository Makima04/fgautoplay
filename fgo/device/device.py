"""Public Device: ADB I/O in 1280×720 logical space + KEYMAP."""

from __future__ import annotations

import logging
import threading
import time

import numpy as np

from fgo.const import LOGIC_SIZE, PACKAGE_TO_REGION
from fgo.device.adb import AdbBackend
from fgo.device.exceptions import DeviceConnectionError, DeviceError
from fgo.device.keymap import KEYMAP, resolve_key
from fgo.device.viewport import Viewport, ensure_landscape

logger = logging.getLogger("fgo.device")

RECONNECT_RETRIES = 3
RECONNECT_DELAY = 0.5


class Device:
    """Screenshot / tap / swipe / press. Strategy code never sees device pixels."""

    def __init__(
        self,
        serial: str | None = None,
        *,
        auto_reconnect: bool = True,
        reconnect_retries: int = RECONNECT_RETRIES,
        reconnect_delay: float = RECONNECT_DELAY,
    ) -> None:
        self._adb = AdbBackend(serial=serial)
        self._viewport: Viewport | None = None
        self._package: str | None = None
        self._lock = threading.Lock()
        self._auto_reconnect = bool(auto_reconnect)
        self._reconnect_retries = max(1, int(reconnect_retries))
        self._reconnect_delay = max(0.0, float(reconnect_delay))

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
        with self._lock:
            self._connect_locked(serial)
        return self

    def reconnect(
        self,
        retries: int | None = None,
        delay: float | None = None,
    ) -> Device:
        """Close and re-establish ADB connection with bounded retries."""
        with self._lock:
            self._reconnect_locked(
                retries=self._reconnect_retries if retries is None else max(1, int(retries)),
                delay=self._reconnect_delay if delay is None else max(0.0, float(delay)),
            )
        return self

    def _connect_locked(self, serial: str | None = None) -> None:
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

    def _reconnect_locked(self, retries: int, delay: float) -> None:
        last_error: Exception | None = None
        for attempt in range(1, retries + 1):
            try:
                self._adb.close()
                self._connect_locked()
                logger.info("reconnected serial=%s attempt=%s/%s", self.name, attempt, retries)
                return
            except Exception as exc:
                last_error = exc
                logger.warning("reconnect failed (%s/%s): %s", attempt, retries, exc)
                if attempt < retries and delay > 0:
                    time.sleep(delay * attempt)
        raise DeviceConnectionError(
            f"reconnect failed after {retries} attempts: {last_error}"
        ) from last_error

    def close(self) -> None:
        with self._lock:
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
            try:
                raw = ensure_landscape(self._adb.screenshot())
            except DeviceError as exc:
                if not self._auto_reconnect:
                    raise
                logger.warning("screenshot error, attempting reconnect: %s", exc)
                self._reconnect_locked(self._reconnect_retries, self._reconnect_delay)
                raw = ensure_landscape(self._adb.screenshot())
            h, w = raw.shape[:2]
            if self._viewport is None or self._viewport.frame_size != (w, h):
                self._viewport = Viewport.from_frame(w, h)
            return self._viewport.normalize(raw)

    def touch(self, pos: tuple[float, float], wait: float = 0) -> tuple[int, int]:
        """Tap a logical 1280×720 point. ``wait`` is milliseconds (FGO-py)."""
        with self._lock:
            device_pos = self.viewport.to_device(pos[0], pos[1])
            try:
                self._adb.tap(*device_pos)
            except DeviceError as exc:
                if not self._auto_reconnect:
                    raise
                logger.warning("tap error, attempting reconnect: %s", exc)
                self._reconnect_locked(self._reconnect_retries, self._reconnect_delay)
                device_pos = self.viewport.to_device(pos[0], pos[1])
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
        with self._lock:
            p1 = self.viewport.to_device(begin[0], begin[1])
            p2 = self.viewport.to_device(end[0], end[1])
            try:
                self._adb.swipe(*p1, *p2, duration_ms=duration_ms)
            except DeviceError as exc:
                if not self._auto_reconnect:
                    raise
                logger.warning("swipe error, attempting reconnect: %s", exc)
                self._reconnect_locked(self._reconnect_retries, self._reconnect_delay)
                p1 = self.viewport.to_device(begin[0], begin[1])
                p2 = self.viewport.to_device(end[0], end[1])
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
