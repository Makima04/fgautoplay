"""Low-level ADB: connect, screenshot (BGR), tap, swipe.

Physical pixels only. Logical 1280×720 mapping lives in ``Device``.
Taps use ``input tap`` so FGO does not treat them as long-press.
"""

from __future__ import annotations

import logging
import re
import time
from typing import Any

import adbutils
import cv2
import numpy as np

from fgo.const import PACKAGE_TO_REGION
from fgo.device.bootstrap import ensure_adb
from fgo.device.exceptions import DeviceConnectionError, DeviceError, ScreenshotError

logger = logging.getLogger("fgo.device.adb")

_ACTIVITY_RE = re.compile(r"ACTIVITY ([A-Za-z0-9_.]+)/")


def list_serials() -> list[str]:
    ensure_adb()
    client = adbutils.AdbClient(host="127.0.0.1", port=5037)
    return [dev.serial for dev in client.device_list()]


def detect_package(dumpsys_top: str) -> str | None:
    """Pick the FGO package from ``dumpsys activity top``, else the last activity."""
    found = _ACTIVITY_RE.findall(dumpsys_top)
    if not found:
        return None
    for pkg in reversed(found):
        if pkg in PACKAGE_TO_REGION:
            return pkg
    return found[-1]


class AdbBackend:
    def __init__(
        self,
        serial: str | None = None,
        connect_timeout: float = 10,
        screenshot_retries: int = 3,
    ) -> None:
        self._serial_override = serial
        self._connect_timeout = float(connect_timeout)
        self._screenshot_retries = max(1, int(screenshot_retries))
        self._client: Any = None
        self._device: Any = None

    @property
    def serial(self) -> str:
        if self._serial_override:
            return self._serial_override
        raise DeviceConnectionError("no serial; pass --serial or connect first")

    def connect(self, serial: str | None = None) -> str:
        ensure_adb()
        if serial:
            self._serial_override = serial
        if not self._serial_override:
            available = list_serials()
            if not available:
                raise DeviceConnectionError(
                    "no ADB device. Start the emulator, then: python -m fgo device list"
                )
            self._serial_override = available[0]
            if len(available) > 1:
                logger.warning("multiple devices %s; using %s", available, self._serial_override)

        serial = self._serial_override
        try:
            self._client = adbutils.AdbClient(host="127.0.0.1", port=5037)
            if _needs_network_connect(serial):
                result = self._client.connect(serial, timeout=self._connect_timeout)
                text = (result or "").lower()
                if any(key in text for key in ("unable", "failed", "cannot", "error", "refused")):
                    raise DeviceConnectionError(f"adb connect {serial} failed: {result}")
            self._device = self._client.device(serial=serial)
            state = self._device.get_state()
            if state != "device":
                raise DeviceConnectionError(f"device {serial} state={state}")
        except DeviceConnectionError:
            self._device = None
            raise
        except Exception as exc:
            self._device = None
            raise DeviceConnectionError(f"cannot connect to {serial}: {exc}") from exc
        logger.info("connected %s", serial)
        return serial

    def close(self) -> None:
        self._device = None
        self._client = None

    def is_connected(self) -> bool:
        if self._device is None:
            return False
        try:
            return self._device.get_state() == "device"
        except Exception:
            return False

    def screenshot(self) -> np.ndarray:
        device = self._require()
        last_error: Exception | None = None
        for attempt in range(1, self._screenshot_retries + 1):
            try:
                return self._capture_bgr(device)
            except Exception as exc:
                last_error = exc
                logger.warning("screenshot failed (%s/%s): %s", attempt, self._screenshot_retries, exc)
                if attempt < self._screenshot_retries:
                    time.sleep(0.15 * attempt)
        raise ScreenshotError(
            f"screenshot failed after {self._screenshot_retries} attempts: {last_error}"
        ) from last_error

    def tap(self, x: int, y: int) -> None:
        device = self._require()
        ix, iy = int(x), int(y)
        try:
            try:
                device.shell(f"input tap {ix} {iy}")
            except Exception:
                device.shell(f"input swipe {ix} {iy} {ix} {iy} 30")
        except Exception as exc:
            try:
                device.click(ix, iy)
            except Exception as exc2:
                raise DeviceError(f"tap failed at ({ix}, {iy}): {exc2}") from exc2

    def swipe(self, x1: int, y1: int, x2: int, y2: int, duration_ms: int = 300) -> None:
        device = self._require()
        duration_s = max(0.05, float(duration_ms) / 1000.0)
        try:
            device.swipe(int(x1), int(y1), int(x2), int(y2), duration_s)
        except Exception as exc:
            try:
                device.shell(
                    f"input swipe {int(x1)} {int(y1)} {int(x2)} {int(y2)} {int(duration_ms)}"
                )
            except Exception as exc2:
                raise DeviceError(
                    f"swipe failed ({x1},{y1})->({x2},{y2}): {exc2}"
                ) from exc2

    def shell(self, command: str, encoding: str | None = "utf-8") -> Any:
        return self._require().shell(command, encoding=encoding)

    def window_size(self) -> tuple[int, int]:
        size = self._require().window_size()
        return int(size[0]), int(size[1])

    def foreground_package(self) -> str | None:
        try:
            raw = self.shell("dumpsys activity top")
        except Exception as exc:
            logger.warning("dumpsys activity top failed: %s", exc)
            return None
        if not isinstance(raw, str):
            raw = str(raw)
        return detect_package(raw)

    def _capture_bgr(self, device: Any) -> np.ndarray:
        try:
            pil_image = device.screenshot(error_ok=False)
            rgb = np.asarray(pil_image)
            if rgb.ndim != 3 or rgb.shape[2] < 3:
                raise ScreenshotError(f"unexpected screenshot shape: {rgb.shape}")
            bgr = cv2.cvtColor(rgb[:, :, :3], cv2.COLOR_RGB2BGR)
            return bgr.astype(np.uint8, copy=False)
        except Exception as pil_exc:
            logger.debug("PIL screenshot failed, shell fallback: %s", pil_exc)

        png_bytes = device.shell("screencap -p", encoding=None)
        if isinstance(png_bytes, str):
            png_bytes = png_bytes.encode("latin-1")
        if not isinstance(png_bytes, (bytes, bytearray)) or len(png_bytes) < 8:
            raise ScreenshotError("empty or invalid screencap payload")
        image = cv2.imdecode(np.frombuffer(png_bytes, dtype=np.uint8), cv2.IMREAD_COLOR)
        if image is None:
            raise ScreenshotError("failed to decode screencap PNG")
        return image

    def _require(self) -> Any:
        if self._device is None:
            raise DeviceConnectionError("device not connected; call connect() first")
        return self._device


def _needs_network_connect(serial: str) -> bool:
    if serial.startswith("emulator-"):
        return False
    return ":" in serial
