#!/usr/bin/env python3
"""验证：多分辨率统一路径（截图→design，点击 design→device）。

用法::

    python scripts/test_resolution_clicks.py
    python scripts/test_resolution_clicks.py --tap   # 额外点屏幕中心（可见反馈）

会：
1. 连接 ADB，读取真实分辨率
2. 默认截图应为 design 尺寸；raw 为设备原图
3. 在 **原图** 上绘制设计点映射后的十字，保存
4. 可选：点击设计中心 (960,540)
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--tap", action="store_true", help="实际点击几个测试点")
    parser.add_argument("--out", type=str, default="assets/debug/resolution_align.png")
    args = parser.parse_args(argv)

    import cv2

    from core.device.controller import DeviceController
    from core.utils.config import load_all_config, get_project_root

    cfg = load_all_config(reload=True)["settings"]
    dc = DeviceController.from_settings(cfg)
    dc.connect()

    design = dc.get_design_size()
    device = dc.get_device_size()
    raw = dc.screenshot_raw()
    default = dc.screenshot()  # 主路径：应归一化到 design

    print("=== resolution probe ===")
    print(f"design:  {design[0]}x{design[1]}")
    print(f"device:  {device[0]}x{device[1]}")
    print(f"scale:   {dc.scale_x:.4f} x {dc.scale_y:.4f}")
    print(f"raw screenshot:     {raw.shape[1]}x{raw.shape[0]}")
    print(f"default screenshot: {default.shape[1]}x{default.shape[0]}")
    print(f"normalized: raw!=default or same-as-design: {raw.shape != default.shape or device == design}")

    assert device == (raw.shape[1], raw.shape[0]), (
        f"device size {device} != raw screenshot {raw.shape[1]}x{raw.shape[0]}"
    )
    # 主路径：默认截图 = 设计分辨率（跨 1280/1920/2560 统一画布）
    assert (default.shape[1], default.shape[0]) == design, (
        f"默认截图应为 design {design}，实际 "
        f"{default.shape[1]}x{default.shape[0]}"
    )

    # 校验映射往返
    samples = [
        (0, 0),
        (960, 540),
        (1700, 920),
        (110, 820),
        (1919, 1079),
        (682, 270),
        (1238, 270),
    ]
    print("\n=== design -> device mapping ===")
    vis = raw.copy()
    for dx, dy in samples:
        px, py = dc.design_to_device(dx, dy)
        back = dc.device_to_logic(px, py)
        print(f"  design=({dx:4d},{dy:4d}) -> device=({px:4d},{py:4d}) -> back={back}")
        # draw cross on raw screenshot at device pixel
        color = (0, 255, 0)
        cv2.drawMarker(vis, (px, py), color, markerType=cv2.MARKER_CROSS, markerSize=40, thickness=2)
        cv2.putText(
            vis,
            f"{dx},{dy}",
            (px + 8, py - 8),
            cv2.FONT_HERSHEY_SIMPLEX,
            0.6,
            color,
            2,
        )

    out = Path(args.out)
    if not out.is_absolute():
        out = get_project_root() / out
    out.parent.mkdir(parents=True, exist_ok=True)
    cv2.imwrite(str(out), vis)
    print(f"\nsaved annotated screenshot: {out}")

    if args.tap:
        print("\n=== live taps (center, attack-ish) ===")
        # 中心
        dc.click_logic(960, 540, random_offset=0)
        # 攻击按钮设计点（若在战斗外可能点空，只验证落点日志）
        dc.click_logic(1700, 920, random_offset=0)
        print("taps done — check emulator for cursor/feedback")

    dc.disconnect()
    print("\nOK resolution path looks consistent")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
