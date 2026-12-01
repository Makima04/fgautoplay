"""Device auto-reconnect and SceneLoop device-error recovery tests."""

from __future__ import annotations

import unittest

import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.device.device import Device
from fgo.device.exceptions import DeviceConnectionError, DeviceError, ScreenshotError
from fgo.scene import SceneLoop


def _frame() -> np.ndarray:
    return np.zeros((LOGIC_HEIGHT, LOGIC_WIDTH, 3), dtype=np.uint8)


class _StubAdb:
    def __init__(self) -> None:
        self.serial = "127.0.0.1:5555"
        self.connects = 0
        self.closes = 0
        self.taps: list[tuple[int, int]] = []
        self.fail_screenshots = 0
        self.fail_taps = 0
        self.fail_connects = 0

    def connect(self, serial: str | None = None) -> str:
        self.connects += 1
        if self.fail_connects > 0:
            self.fail_connects -= 1
            raise DeviceConnectionError("offline")
        return self.serial

    def close(self) -> None:
        self.closes += 1

    def is_connected(self) -> bool:
        return True

    def foreground_package(self) -> str:
        return "com.bilibili.fatego"

    def screenshot(self) -> np.ndarray:
        if self.fail_screenshots > 0:
            self.fail_screenshots -= 1
            raise ScreenshotError("adb died")
        return _frame()

    def tap(self, x: int, y: int) -> None:
        if self.fail_taps > 0:
            self.fail_taps -= 1
            raise DeviceError("tap died")
        self.taps.append((x, y))

    def swipe(self, x1: int, y1: int, x2: int, y2: int, duration_ms: int = 300) -> None:
        return None


class DeviceReconnectTests(unittest.TestCase):
    def _device(self, stub: _StubAdb, **kwargs: object) -> Device:
        dev = Device(reconnect_delay=0, **kwargs)  # type: ignore[arg-type]
        dev._adb = stub  # type: ignore[assignment]
        dev.connect()
        return dev

    def test_screenshot_auto_reconnects_on_transient_error(self) -> None:
        stub = _StubAdb()
        dev = self._device(stub, reconnect_retries=2)
        stub.fail_screenshots = 1
        image = dev.screenshot()
        self.assertEqual(image.shape[:2], (LOGIC_HEIGHT, LOGIC_WIDTH))
        self.assertEqual(stub.connects, 2)
        self.assertEqual(stub.closes, 1)

    def test_touch_auto_reconnects_on_transient_error(self) -> None:
        stub = _StubAdb()
        dev = self._device(stub, reconnect_retries=2)
        stub.fail_taps = 1
        pos = dev.touch((640, 360))
        self.assertEqual(pos, (640, 360))
        self.assertEqual(stub.connects, 2)
        self.assertEqual(stub.taps, [(640, 360)])

    def test_reconnect_raises_after_retries_exhausted(self) -> None:
        stub = _StubAdb()
        dev = self._device(stub, reconnect_retries=2)
        stub.fail_connects = 5
        with self.assertRaises(DeviceConnectionError):
            dev.reconnect()
        self.assertEqual(stub.connects, 3)  # 1 initial + 2 retries


class SceneLoopDeviceRecoveryTests(unittest.TestCase):
    def test_recovers_from_transient_screenshot_error(self) -> None:
        calls = 0
        recovers = 0

        def grab() -> np.ndarray:
            nonlocal calls
            calls += 1
            if calls == 1:
                raise ScreenshotError("transient")
            return _frame()

        def recover() -> None:
            nonlocal recovers
            recovers += 1

        loop = SceneLoop(
            grab,
            interval=0,
            recover=recover,
            device_error_limit=3,
        )
        first = loop.tick()
        self.assertEqual(first.act, "device_recover")
        self.assertIsNone(first.stop)
        self.assertEqual(recovers, 1)
        self.assertEqual(loop.device_errors, 1)

        second = loop.tick()
        self.assertIsNone(second.stop)
        self.assertEqual(loop.device_errors, 0)

    def test_stops_cleanly_at_device_error_limit(self) -> None:
        recovers = 0

        def grab() -> np.ndarray:
            raise DeviceConnectionError("gone")

        def recover() -> None:
            nonlocal recovers
            recovers += 1

        loop = SceneLoop(
            grab,
            interval=0,
            recover=recover,
            device_error_limit=3,
        )
        last = loop.run(ticks=10)
        self.assertEqual(last.stop, "device_error")
        self.assertEqual(last.act, "device_error")
        self.assertEqual(last.n, 3)
        self.assertEqual(recovers, 2)


if __name__ == "__main__":
    unittest.main()
