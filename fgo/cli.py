"""CLI. P0: ``python -m fgo device|detect|scene``."""

from __future__ import annotations

import argparse
import json
import logging
import sys
from datetime import datetime
from pathlib import Path

import cv2
import numpy as np

from fgo.const import LOGIC_SIZE
from fgo.detect import Detect
from fgo.device import Device, KEY_HELP, connect, key_pos, list_serials, resolve_key
from fgo.device.viewport import load_logic_image
from fgo.scene import MAX_BATTLE_TURNS, TICK_INTERVAL, UNKNOWN_LIMIT, SceneLoop


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m fgo")
    sub = parser.add_subparsers(dest="cmd", required=True)

    serial = argparse.ArgumentParser(add_help=False)
    serial.add_argument("--serial", help="ADB serial, e.g. 127.0.0.1:5555")
    device = sub.add_parser("device", parents=[serial], help="ADB smoke tests (1280×720)")
    device_sub = device.add_subparsers(dest="action", required=True)

    device_sub.add_parser("list", parents=[serial], help="list adb devices")
    device_sub.add_parser("keys", parents=[serial], help="print KEYMAP aliases")
    device_sub.add_parser("info", parents=[serial], help="connect and print scale / package")

    shot = device_sub.add_parser("screenshot", parents=[serial], help="save a 1280×720 PNG")
    shot.add_argument(
        "path",
        nargs="?",
        help="output path (default artifacts/screenshot_<time>.png)",
    )

    press = device_sub.add_parser("press", parents=[serial], help="press a virtual key")
    press.add_argument("key", help="ATTACK, A, CARD1, …")
    press.add_argument("--wait", type=float, default=0, help="sleep ms after tap")

    tap = device_sub.add_parser("tap", parents=[serial], help="tap a logical 1280×720 point")
    tap.add_argument("x", type=float)
    tap.add_argument("y", type=float)
    tap.add_argument("--wait", type=float, default=0)

    detect = sub.add_parser("detect", parents=[serial], help="classify a 1280×720 frame")
    detect.add_argument("path", nargs="?", help="PNG; omit to screenshot the device")
    detect.add_argument("--region", default=None, help="template pack (default: device region, else CN)")

    scene = sub.add_parser(
        "scene",
        parents=[serial],
        help="SceneLoop: skip / 下一个 / support / 开始任务 / 技能+选卡 / 结算连点; no apples",
    )
    scene.add_argument(
        "--replay",
        metavar="PATH",
        help="PNG file or directory; skip ADB",
    )
    scene.add_argument("--interval", type=float, default=TICK_INTERVAL)
    scene.add_argument("--ticks", type=int, help="stop after N ticks")
    scene.add_argument("--seconds", type=float, help="stop after this many seconds")
    scene.add_argument("--unknown-limit", type=int, default=UNKNOWN_LIMIT)
    scene.add_argument(
        "--max-turns",
        type=int,
        default=MAX_BATTLE_TURNS,
        help="stop battle when turn exceeds N (0 disables)",
    )
    scene.add_argument("--region", default=None, help="template pack (default: device region, else CN)")
    scene.add_argument("--dry", action="store_true", help="classify only, never tap or swipe")

    args = parser.parse_args(argv)
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s: %(message)s")

    if args.cmd == "device":
        return _device_cmd(args)
    if args.cmd == "detect":
        return _detect_cmd(args)
    if args.cmd == "scene":
        return _scene_cmd(args)
    parser.error(f"unknown command {args.cmd}")
    return 2


def _device_cmd(args: argparse.Namespace) -> int:
    if args.action == "list":
        serials = list_serials()
        if not serials:
            print("no devices")
            return 1
        for serial in serials:
            print(serial)
        return 0

    if args.action == "keys":
        print(KEY_HELP)
        return 0

    device = connect(args.serial)
    try:
        if args.action == "info":
            print(json.dumps(device.info(), indent=2))
            return 0
        if args.action == "screenshot":
            return _save_screenshot(device, args.path)
        if args.action == "press":
            raw = resolve_key(args.key)
            logic = key_pos(raw)
            device_pos = device.press(raw, wait=args.wait)
            print(f"press {args.key!r} -> logic={logic} device={device_pos}")
            return 0
        if args.action == "tap":
            device_pos = device.touch((args.x, args.y), wait=args.wait)
            print(f"tap logic=({args.x:g}, {args.y:g}) device={device_pos}")
            return 0
    finally:
        device.close()
    return 2


def _save_screenshot(device: Device, path: str | None) -> int:
    image = device.screenshot()
    h, w = image.shape[:2]
    if (w, h) != LOGIC_SIZE:
        print(f"error: expected {LOGIC_SIZE[0]}x{LOGIC_SIZE[1]}, got {w}x{h}", file=sys.stderr)
        return 1
    out = Path(path) if path else Path("artifacts") / (
        "screenshot_" + datetime.now().strftime("%Y%m%d_%H%M%S") + ".png"
    )
    out.parent.mkdir(parents=True, exist_ok=True)
    if not cv2.imwrite(str(out), image):
        print(f"error: failed to write {out}", file=sys.stderr)
        return 1
    print(f"wrote {out} ({w}x{h})")
    return 0


def _detect_cmd(args: argparse.Namespace) -> int:
    if args.path:
        try:
            image = load_logic_image(Path(args.path))
        except FileNotFoundError:
            print(f"error: cannot read {args.path}", file=sys.stderr)
            return 1
        detect = Detect(image, region=args.region or "CN")
        print(json.dumps(detect.report(), indent=2))
        return 0

    device = connect(args.serial)
    try:
        detect = Detect(device.screenshot(), region=args.region or device.region)
        print(json.dumps(detect.report(), indent=2))
        return 0
    finally:
        device.close()


def _scene_cmd(args: argparse.Namespace) -> int:
    if args.replay:
        return _scene_replay(args)
    device = connect(args.serial)
    try:
        tap = None if args.dry else device.touch
        swipe = None if args.dry else (
            lambda a, b, d=300: device.swipe(a, b, duration_ms=d)
        )
        loop = SceneLoop(
            device.screenshot,
            region=args.region or device.region,
            interval=args.interval,
            unknown_limit=args.unknown_limit,
            max_turns=args.max_turns,
            dump=_dump_unknown,
            tap=tap,
            swipe=swipe,
            recover=device.reconnect,
        )
        last = loop.run(ticks=args.ticks, seconds=args.seconds)
        print(f"stop screen={last.screen.value} ticks={last.n} reason={last.stop}")
        return 0
    finally:
        device.close()


def _scene_replay(args: argparse.Namespace) -> int:
    root = Path(args.replay)
    if root.is_file():
        paths = [root]
    elif root.is_dir():
        paths = sorted(p for p in root.glob("*.png") if p.is_file())
    else:
        print(f"error: {root} is not a file or directory", file=sys.stderr)
        return 1
    if not paths:
        print(f"error: no PNG in {root}", file=sys.stderr)
        return 1
    frames = []
    for path in paths:
        try:
            frames.append(load_logic_image(path))
        except FileNotFoundError:
            print(f"error: cannot read {path}", file=sys.stderr)
            return 1
    index = 0

    def grab() -> np.ndarray:
        nonlocal index
        image = frames[min(index, len(frames) - 1)]
        index += 1
        return image

    interval = 0.0 if args.interval == TICK_INTERVAL else args.interval
    ticks = args.ticks if args.ticks is not None else len(frames)
    loop = SceneLoop(
        grab,
        region=args.region or "CN",
        interval=interval,
        unknown_limit=args.unknown_limit,
        honor_stop=False,
    )
    last = loop.run(ticks=ticks, seconds=args.seconds)
    print(f"stop screen={last.screen.value} ticks={last.n} reason={last.stop}")
    return 0


def _dump_unknown(image: np.ndarray, reason: str) -> None:
    out = Path("artifacts") / (
        f"{reason}_" + datetime.now().strftime("%Y%m%d_%H%M%S") + ".png"
    )
    out.parent.mkdir(parents=True, exist_ok=True)
    if cv2.imwrite(str(out), image):
        logging.getLogger("fgo.scene").info("wrote %s", out)
