#!/usr/bin/env python3
"""识别并进入第五特异点「合众为一」：小图匹配 → 坐标点击；未命中则滑动。

用法::

    .venv/bin/python scripts/enter_e5_once.py
    .venv/bin/python scripts/enter_e5_once.py --max-scrolls 12 --dry-run
"""

from __future__ import annotations

import argparse
import sys
import time
from pathlib import Path

import cv2

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="精确识别并进入合众为一")
    parser.add_argument("--max-scrolls", type=int, default=12)
    parser.add_argument("--dry-run", action="store_true", help="只识别不点击")
    parser.add_argument("--threshold", type=float, default=None)
    parser.add_argument("--save", type=str, default="assets/debug/enter_e5_last.png")
    args = parser.parse_args(argv)

    from core.device.controller import DeviceController
    from core.navigation.actions import NavigationActions
    from core.utils.config import load_settings, load_thresholds
    from core.vision.engine import VisionEngine

    settings = load_settings()
    thresholds = load_thresholds()
    device = DeviceController.from_settings(settings)
    device.connect()
    vision = VisionEngine.from_config(settings, thresholds)
    nav = NavigationActions(device, matcher=vision.matcher, settings=settings)

    thr = args.threshold
    save_path = _ROOT / args.save
    save_path.parent.mkdir(parents=True, exist_ok=True)

    try:
        for step in range(args.max_scrolls + 1):
            img = nav.screenshot()
            cv2.imwrite(str(save_path), img)
            hit = nav.find_target_story(img, threshold=thr)
            next_lbl = nav.find_template(
                img,
                "ui.next_quest_label",
                threshold=nav.story_match_threshold if thr is None else thr,
                roi=nav.quest_list_roi,
            )
            print(
                f"[step {step}] "
                f"target={None if hit is None or not hit.found else f'{hit.name}:{hit.confidence:.3f}@{hit.location}'} "
                f"next={None if next_lbl is None or not next_lbl.found else f'{next_lbl.confidence:.3f}@{next_lbl.location}'}"
            )

            if hit is not None and hit.found:
                if args.dry_run:
                    print("DRY-RUN: would click target match center")
                    return 0
                cx, cy = nav.click_match_center(hit)
                print(f"CLICKED target at ({cx}, {cy})")
                time.sleep(1.5)
                after = nav.screenshot()
                after_path = save_path.with_name("enter_e5_after.png")
                cv2.imwrite(str(after_path), after)
                # 进入后不应仍是主页菜单高置信（允许短暂动画）
                menu = nav.find_template(after, "ui.home_menu", threshold=0.8)
                e5 = nav.find_target_story(after)
                print(
                    f"after: home_menu={None if menu is None else f'{menu.found}:{menu.confidence:.3f}'} "
                    f"e5_still={None if e5 is None else f'{e5.found}:{e5.confidence:.3f}'}"
                )
                if menu is not None and menu.found and (e5 is None or not e5.found):
                    print("WARN: 仍像主页且目标消失，可能点偏或弹窗")
                    return 2
                print("OK: 已点击目标副本")
                return 0

            if next_lbl is not None and next_lbl.found:
                # 有「下一个」但目标模板未命中：仍点「下一个」下方（推荐主线）
                if args.dry_run:
                    print("DRY-RUN: would click next_quest_label offset")
                    return 0
                cx, cy = nav.click_match_center(next_lbl, offset=(40, 80))
                print(f"CLICKED next_label at ({cx}, {cy})")
                time.sleep(1.5)
                return 0

            if step >= args.max_scrolls:
                break

            # 先 down 回到列表上方（第五特异点），再 up 扫
            direction = "down" if step < 6 else "up"
            print(f"  scroll {direction}")
            nav.scroll_quest_list(direction)
            time.sleep(0.65)

        print("FAIL: 未找到目标副本模板")
        return 1
    finally:
        device.disconnect()


if __name__ == "__main__":
    raise SystemExit(main())
