"""Device layer: ADB screenshot / tap / swipe, 1280×720, KEYMAP."""

from fgo.device.adb import detect_package, list_serials
from fgo.device.device import Device, connect
from fgo.device.exceptions import (
    DeviceConnectionError,
    DeviceError,
    ScreenshotError,
    UnknownKeyError,
)
from fgo.device.keymap import KEY_ALIASES, KEY_HELP, KEYMAP, key_pos, resolve_key
from fgo.device.viewport import Viewport, load_logic_image

__all__ = [
    "Device",
    "DeviceConnectionError",
    "DeviceError",
    "KEYMAP",
    "KEY_ALIASES",
    "KEY_HELP",
    "ScreenshotError",
    "UnknownKeyError",
    "Viewport",
    "connect",
    "detect_package",
    "key_pos",
    "list_serials",
    "load_logic_image",
    "resolve_key",
]
