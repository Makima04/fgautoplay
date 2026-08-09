#!/usr/bin/env python3
"""连接设备截一张图，保存到 assets/debug/ 便于校准 ROI 与模板。

用法::

    python scripts/screenshot_once.py
    python scripts/screenshot_once.py --out assets/debug/frame.png
"""

from __future__ import annotations

import argparse
import sys
from datetime import datetime
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main() -> int:
    parser = argparse.ArgumentParser(description="ADB 截图一次")
    parser.add_argument(
        "--out",
        type=str,
        default=None,
        help="输出路径（默认 assets/debug/screenshot_时间戳.png）",
    )
    args = parser.parse_args()

    import cv2

    from core.device import DeviceController
    from core.utils import load_settings, setup_logger, get_logger, get_project_root

    setup_logger("INFO")
    log = get_logger("screenshot")

    settings = load_settings(reload=True)
    controller = DeviceController.from_settings(settings)

    try:
        controller.connect()
        image = controller.screenshot()
    except Exception as exc:
        log.error("截图失败: {}", exc)
        return 1
    finally:
        try:
            controller.disconnect()
        except Exception:
            pass

    h, w = image.shape[:2]
    log.info("截图尺寸: {}x{}", w, h)

    if args.out:
        out_path = Path(args.out)
        if not out_path.is_absolute():
            out_path = get_project_root() / out_path
    else:
        stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
        out_path = get_project_root() / "assets" / "debug" / f"screenshot_{stamp}.png"

    out_path.parent.mkdir(parents=True, exist_ok=True)
    if not cv2.imwrite(str(out_path), image):
        log.error("写入失败: {}", out_path)
        return 1

    log.info("已保存: {}", out_path)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
