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
    parser.add_argument(
        "--raw",
        action="store_true",
        help="保存设备原始分辨率（默认按配置归一化到逻辑分辨率）",
    )
    parser.add_argument(
        "--logic",
        action="store_true",
        help="强制保存逻辑分辨率截图（1920×1080 等）",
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
        if args.raw:
            image = controller.screenshot_raw()
        elif args.logic:
            image = controller.screenshot_logic()
        else:
            image = controller.screenshot()
        mapper = controller.get_mapper()
        log.info("分辨率匹配: {}", mapper.describe())
        # 校验点击映射（逻辑中心 → 设备）
        cx, cy = controller.logic_to_device(
            controller.get_logic_size()[0] // 2,
            controller.get_logic_size()[1] // 2,
        )
        log.info(
            "逻辑中心 → 设备像素: ({}, {}) / device size {}",
            cx,
            cy,
            controller.get_device_size(),
        )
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
