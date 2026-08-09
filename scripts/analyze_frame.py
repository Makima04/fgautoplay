#!/usr/bin/env python3
"""对本地截图或当前设备画面做一次视觉分析（状态 + 指令卡）。

用法::

    python scripts/analyze_frame.py --image assets/debug/screenshot.png
    python scripts/analyze_frame.py --device
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main() -> int:
    parser = argparse.ArgumentParser(description="单帧视觉分析")
    src = parser.add_mutually_exclusive_group(required=True)
    src.add_argument("--image", type=str, help="本地图片路径")
    src.add_argument("--device", action="store_true", help="从 ADB 设备截图")
    args = parser.parse_args()

    import cv2

    from core.utils import (
        get_project_root,
        load_settings,
        load_thresholds,
        setup_logger,
        get_logger,
    )
    from core.vision import VisionEngine

    setup_logger("INFO")
    log = get_logger("analyze_frame")

    settings = load_settings(reload=True)
    thresholds = load_thresholds(reload=True)
    engine = VisionEngine.from_config(settings=settings, thresholds=thresholds)

    if args.device:
        from core.device import DeviceController

        controller = DeviceController.from_settings(settings)
        try:
            controller.connect()
            image = controller.screenshot()
        except Exception as exc:
            log.error("设备截图失败: {}", exc)
            return 1
        finally:
            try:
                controller.disconnect()
            except Exception:
                pass
    else:
        path = Path(args.image)
        if not path.is_absolute():
            path = get_project_root() / path
        image = cv2.imread(str(path))
        if image is None:
            log.error("无法读取图片: {}", path)
            return 1

    frame = engine.analyze(image)
    h, w = image.shape[:2]
    log.info("image={}x{} state={} conf={:.3f}", w, h, frame.state.value, frame.state_confidence)
    if frame.cards:
        for card in frame.cards:
            log.info(
                "  card[{}] color={} conf={:.3f} np={} servant={} click={}",
                card.index,
                card.color.value if hasattr(card.color, "value") else card.color,
                card.color_confidence,
                card.is_np,
                card.servant_id,
                card.click_point,
            )
    else:
        log.info("  (无指令卡结果；非 BATTLE_COMMAND 时不跑检卡)")

    for name, match in (frame.matches or {}).items():
        log.info(
            "  match {} found={} conf={:.3f} loc={}",
            name,
            match.found,
            match.confidence,
            match.location,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
