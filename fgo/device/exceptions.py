"""Device-layer exceptions."""

from __future__ import annotations


class DeviceError(Exception):
    """Base exception for the device layer."""


class DeviceConnectionError(DeviceError):
    """ADB connect failed or device is not ready."""


class ScreenshotError(DeviceError):
    """Screenshot capture or decode failed."""


class UnknownKeyError(DeviceError):
    """KEYMAP / alias lookup failed."""
