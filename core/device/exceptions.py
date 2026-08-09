"""设备层异常定义 / Device-layer exceptions."""

from __future__ import annotations


class DeviceError(Exception):
    """设备层基础异常 / Base exception for the device layer."""


class DeviceConnectionError(DeviceError):
    """ADB 连接失败 / Raised when ADB connection fails.

    命名为 ``DeviceConnectionError`` 以避免遮蔽内置 ``ConnectionError``。
    Named to avoid shadowing the builtin ``ConnectionError``.
    """


class ScreenshotError(DeviceError):
    """截图失败 / Raised when screenshot capture or decode fails."""
