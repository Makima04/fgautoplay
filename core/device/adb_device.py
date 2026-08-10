"""ADB 设备封装 / Low-level ADB device wrapper.

基于 adbutils 提供连接、截图（BGR ndarray）、点击与滑动。
Wraps adbutils for connect, screenshot (OpenCV BGR), tap and swipe.
"""

from __future__ import annotations

import time
from typing import Any

import adbutils
import cv2
import numpy as np

from core.device.exceptions import DeviceConnectionError, DeviceError, ScreenshotError

try:
    from core.utils.logger import get_logger
except Exception:  # pragma: no cover - defensive fallback
    import logging

    def get_logger(name: str | None = None) -> Any:  # type: ignore[misc]
        return logging.getLogger(name or "device")


logger = get_logger("device.adb")


class AdbDevice:
    """通过 ADB 控制 Android 模拟器 / 真机。

    Control an Android emulator or device via ADB (adbutils).

    Args:
        host: 设备网络地址主机部分（默认 MuMu 常见 ``127.0.0.1``）。
        port: 设备网络 ADB 端口（默认 ``16384``）。
        serial: 完整 serial；若给定则优先于 ``host:port``。
        connect_timeout: ``adb connect`` 超时秒数。
        screenshot_retries: 截图失败时的最大重试次数。
    """

    def __init__(
        self,
        host: str = "127.0.0.1",
        port: int = 16384,
        serial: str | None = None,
        connect_timeout: float = 10,
        screenshot_retries: int = 3,
    ) -> None:
        self._host = host
        self._port = int(port)
        self._serial_override = serial
        self._connect_timeout = float(connect_timeout)
        self._screenshot_retries = max(1, int(screenshot_retries))

        self._client: adbutils.AdbClient | None = None
        self._device: adbutils.AdbDevice | None = None
        # 缓存最近一次解析到的分辨率 / Cached physical resolution
        self._resolution: tuple[int, int] | None = None

    # ------------------------------------------------------------------
    # Properties
    # ------------------------------------------------------------------

    @property
    def serial(self) -> str:
        """设备 serial（``host:port`` 或显式 serial）。"""
        if self._serial_override:
            return self._serial_override
        return f"{self._host}:{self._port}"

    # ------------------------------------------------------------------
    # Connection
    # ------------------------------------------------------------------

    def connect(self) -> None:
        """连接设备；失败时抛出 ``DeviceConnectionError``。

        Connect to the device. Raises ``DeviceConnectionError`` on failure.
        """
        serial = self.serial
        try:
            # 优先使用项目内 tools/platform-tools/adb，避免依赖系统全局安装
            # Prefer project-local platform-tools so a system adb is optional.
            try:
                from core.device.adb_bootstrap import ensure_adb

                adb_bin = ensure_adb(download_if_missing=True)
                logger.debug("using adb binary: {}", adb_bin)
            except Exception as boot_exc:  # noqa: BLE001
                # 若本机已有 adb server 在 5037，纯协议客户端仍可能成功
                logger.warning(
                    "项目 adb 准备失败，尝试直连已有 server / "
                    "project adb bootstrap failed, try existing server: {}",
                    boot_exc,
                )

            # AdbClient 指向本机 adb server（默认 127.0.0.1:5037）
            # AdbClient talks to the local adb server, not the emulator port.
            self._client = adbutils.AdbClient(host="127.0.0.1", port=5037)

            # 网络设备需先 adb connect host:port
            # Network devices need an explicit adb connect first.
            if self._needs_network_connect(serial):
                result = self._client.connect(serial, timeout=self._connect_timeout)
                result_l = (result or "").lower()
                if any(
                    key in result_l
                    for key in ("unable", "failed", "cannot", "error", "refused")
                ):
                    raise DeviceConnectionError(
                        f"ADB 连接失败 / ADB connect failed for {serial}: {result}"
                    )
                logger.info("ADB connect {}: {}", serial, (result or "").strip())

            self._device = self._client.device(serial=serial)

            # 验证设备就绪 / Verify device is online
            state = self._device.get_state()
            if state != "device":
                raise DeviceConnectionError(
                    f"设备未就绪 / Device not ready, serial={serial}, state={state}"
                )

            # 预取分辨率 / Prefetch resolution
            try:
                self._resolution = self.get_resolution()
            except Exception as exc:  # noqa: BLE001
                logger.warning("连接后获取分辨率失败 / Failed to get resolution: {}", exc)

            logger.info(
                "已连接设备 / Connected: serial={}, resolution={}",
                serial,
                self._resolution,
            )
        except DeviceConnectionError:
            self._device = None
            raise
        except Exception as exc:
            self._device = None
            logger.error("连接设备异常 / Connection error for {}: {}", serial, exc)
            raise DeviceConnectionError(
                f"无法连接设备 / Cannot connect to device {serial}: {exc}"
            ) from exc

    def disconnect(self) -> None:
        """断开与当前设备的连接（网络设备会 adb disconnect）。

        Disconnect from the current device (adb disconnect for network serials).
        """
        serial = self.serial
        try:
            if self._client is not None and self._needs_network_connect(serial):
                try:
                    self._client.disconnect(serial, raise_error=False)
                except Exception as exc:  # noqa: BLE001
                    logger.warning("adb disconnect 警告 / disconnect warning: {}", exc)
        finally:
            self._device = None
            self._client = None
            self._resolution = None
            logger.info("已断开设备 / Disconnected: {}", serial)

    def is_connected(self) -> bool:
        """是否已连接且设备状态为 ``device``。

        Whether the device handle is live and state is ``device``.
        """
        if self._device is None:
            return False
        try:
            return self._device.get_state() == "device"
        except Exception:  # noqa: BLE001
            return False

    # ------------------------------------------------------------------
    # Screenshot
    # ------------------------------------------------------------------

    def screenshot(self) -> np.ndarray:
        """截取屏幕，返回 BGR ``uint8`` ndarray（OpenCV 格式）。

        Capture the screen as a BGR uint8 image.

        Raises:
            DeviceConnectionError: 未连接。
            ScreenshotError: 重试后仍失败。
        """
        device = self._require_device()
        last_error: Exception | None = None

        for attempt in range(1, self._screenshot_retries + 1):
            try:
                image = self._capture_bgr(device)
                h, w = image.shape[:2]
                self._resolution = (w, h)
                return image
            except Exception as exc:  # noqa: BLE001
                last_error = exc
                logger.warning(
                    "截图失败 ({}/{}) / screenshot failed: {}",
                    attempt,
                    self._screenshot_retries,
                    exc,
                )
                if attempt < self._screenshot_retries:
                    time.sleep(0.15 * attempt)

        logger.error(
            "截图最终失败 / screenshot exhausted retries for {}",
            self.serial,
        )
        raise ScreenshotError(
            f"截图失败（已重试 {self._screenshot_retries} 次）/ "
            f"Screenshot failed after {self._screenshot_retries} attempts: {last_error}"
        ) from last_error

    def _capture_bgr(self, device: adbutils.AdbDevice) -> np.ndarray:
        """优先 PIL screenshot，失败则 shell screencap -p + imdecode。

        Prefer ``device.screenshot()`` (PIL); fall back to shell screencap.
        """
        # Path 1: adbutils PIL screenshot
        try:
            pil_image = device.screenshot(error_ok=False)
            rgb = np.asarray(pil_image)
            if rgb.ndim != 3 or rgb.shape[2] < 3:
                raise ScreenshotError(
                    f"意外的截图形状 / unexpected screenshot shape: {rgb.shape}"
                )
            # PIL 为 RGB，OpenCV 需要 BGR
            bgr = cv2.cvtColor(rgb[:, :, :3], cv2.COLOR_RGB2BGR)
            if bgr.dtype != np.uint8:
                bgr = bgr.astype(np.uint8)
            return bgr
        except Exception as pil_exc:  # noqa: BLE001
            logger.debug(
                "PIL screenshot 失败，回退 screencap / PIL failed, shell fallback: {}",
                pil_exc,
            )

        # Path 2: shell screencap -p → PNG bytes → cv2.imdecode
        try:
            png_bytes = device.shell("screencap -p", encoding=None)
        except Exception as shell_exc:
            raise ScreenshotError(
                f"screencap shell 失败 / screencap shell failed: {shell_exc}"
            ) from shell_exc

        if isinstance(png_bytes, str):
            # 少数环境下 encoding 被忽略，按 latin-1 还原字节
            png_bytes = png_bytes.encode("latin-1")
        if not isinstance(png_bytes, (bytes, bytearray)) or len(png_bytes) < 8:
            raise ScreenshotError(
                "screencap 返回空或非法数据 / empty or invalid screencap payload"
            )

        arr = np.frombuffer(png_bytes, dtype=np.uint8)
        image = cv2.imdecode(arr, cv2.IMREAD_COLOR)
        if image is None:
            raise ScreenshotError(
                "PNG 解码失败 / failed to decode screencap PNG"
            )
        return image

    # ------------------------------------------------------------------
    # Input
    # ------------------------------------------------------------------

    def tap(self, x: int, y: int) -> None:
        """在物理像素坐标短按。

        优先 ``input tap`` / 极短 swipe，避免 adbutils ``click`` 在部分模拟器上
        按住过长，导致 FGO 指令卡弹出「状态/宝具详情」而非选卡。
        """
        device = self._require_device()
        ix, iy = int(x), int(y)
        try:
            # 极短同点 swipe ≈ 短按（约 50ms），比 device.click 更稳
            try:
                device.shell(f"input swipe {ix} {iy} {ix} {iy} 50")
            except Exception:
                device.shell(f"input tap {ix} {iy}")
            logger.debug("tap ({}, {})", ix, iy)
        except Exception as exc:
            try:
                device.click(ix, iy)
                logger.debug("tap fallback click ({}, {})", ix, iy)
            except Exception as exc2:
                logger.error(
                    "点击失败 / tap failed at ({}, {}): {} / {}", ix, iy, exc, exc2
                )
                raise DeviceError(
                    f"点击失败 / tap failed at ({ix}, {iy}): {exc2}"
                ) from exc2

    def long_press(self, x: int, y: int, duration_ms: int = 900) -> None:
        """物理像素长按（同点 swipe 模拟）。

        Args:
            x, y: 设备像素坐标。
            duration_ms: 按住时长（毫秒）。
        """
        device = self._require_device()
        duration_s = max(0.05, float(duration_ms) / 1000.0)
        try:
            # 同点滑动 = 长按；adbutils duration 单位为秒
            device.swipe(int(x), int(y), int(x), int(y), duration_s)
            logger.debug("long_press ({}, {}) {}ms", int(x), int(y), duration_ms)
        except Exception as exc:
            # 回退 shell input swipe
            try:
                device.shell(
                    f"input swipe {int(x)} {int(y)} {int(x)} {int(y)} {int(duration_ms)}"
                )
                logger.debug(
                    "long_press shell ({}, {}) {}ms", int(x), int(y), duration_ms
                )
            except Exception as exc2:
                logger.error(
                    "长按失败 / long_press failed at ({}, {}): {} / {}",
                    x,
                    y,
                    exc,
                    exc2,
                )
                raise DeviceError(
                    f"长按失败 / long_press failed at ({x}, {y}): {exc2}"
                ) from exc2

    def swipe(
        self,
        x1: int,
        y1: int,
        x2: int,
        y2: int,
        duration_ms: int = 300,
    ) -> None:
        """在物理像素坐标滑动 / Swipe between physical pixel coordinates.

        Args:
            x1, y1: 起点。
            x2, y2: 终点。
            duration_ms: 滑动持续时间（毫秒）。
        """
        device = self._require_device()
        duration_s = max(0.0, float(duration_ms) / 1000.0)
        try:
            # adbutils.swipe 的 duration 单位为秒
            device.swipe(int(x1), int(y1), int(x2), int(y2), duration_s)
            logger.debug(
                "swipe ({},{}) -> ({},{}) {}ms",
                int(x1),
                int(y1),
                int(x2),
                int(y2),
                duration_ms,
            )
        except Exception as exc:
            logger.error(
                "滑动失败 / swipe failed ({},{})->({},{}): {}",
                x1,
                y1,
                x2,
                y2,
                exc,
            )
            raise DeviceError(
                f"滑动失败 / swipe failed ({x1},{y1})->({x2},{y2}): {exc}"
            ) from exc

    # ------------------------------------------------------------------
    # Resolution
    # ------------------------------------------------------------------

    def get_resolution(self) -> tuple[int, int]:
        """返回设备屏幕分辨率 ``(width, height)`` 像素。

        Return device screen size as ``(width, height)`` in pixels.
        """
        device = self._require_device()
        try:
            size = device.window_size()
            # WindowSize 可解包为 (width, height)
            width, height = int(size[0]), int(size[1])
            self._resolution = (width, height)
            return self._resolution
        except Exception as exc:
            if self._resolution is not None:
                logger.warning(
                    "window_size 失败，使用缓存 / using cached resolution: {}",
                    exc,
                )
                return self._resolution
            logger.error("获取分辨率失败 / get_resolution failed: {}", exc)
            raise DeviceError(
                f"获取分辨率失败 / get_resolution failed: {exc}"
            ) from exc

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------

    def _require_device(self) -> adbutils.AdbDevice:
        if self._device is None:
            raise DeviceConnectionError(
                "设备未连接，请先调用 connect() / "
                "Device not connected; call connect() first"
            )
        return self._device

    @staticmethod
    def _needs_network_connect(serial: str) -> bool:
        """判断 serial 是否像 ``host:port`` 网络设备。

        Heuristic: network serials contain ``:`` and are not ``emulator-*``.
        """
        if serial.startswith("emulator-"):
            return False
        # USB serials are typically alphanumeric without host:port form
        if ":" not in serial:
            return False
        return True
