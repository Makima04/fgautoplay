#!/usr/bin/env python3
"""从截图精确裁模板，避免「截歪」。

默认截 **设计分辨率 1920×1080** 图再裁（与运行时匹配画布一致）。
需要原图像素时加 ``--raw``（一般不推荐入库，除非自行缩到 design）。

用法::

    # 设计画布上按逻辑坐标裁
    python scripts/crop_template.py --roi 120,140,46,46 --name ui.class_berserker

    # 从已有图裁（坐标相对该图）
    python scripts/crop_template.py --image assets/debug/support_live_now.png \\
        --roi 652,162,46,46 --center --name ui.class_berserker

    # 职阶栏一键校准（1920 逻辑图）
    python scripts/crop_template.py --calibrate-class-bar --image assets/debug/xxx.png
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

# 职阶栏：逻辑 1920×1080 校准网格（完整菱形，勿用过小 size）
CLASS_GRID = {
    "start_x": 115,
    "step": 85,
    "cy": 162,
    "size": 72,
    "labels": [
        "all",
        "saber",
        "archer",
        "lancer",
        "rider",
        "caster",
        "assassin",
        "berserker",
        "extra",
        "mix",
        "join",
    ],
}


def main() -> int:
    parser = argparse.ArgumentParser(description="精确裁模板")
    parser.add_argument("--image", type=str, default=None, help="已有截图路径")
    parser.add_argument("--raw", action="store_true", help="设备原始分辨率截图再裁")
    parser.add_argument(
        "--roi",
        type=str,
        default=None,
        help="x,y,w,h 或 --center 时为 cx,cy,w,h",
    )
    parser.add_argument("--center", action="store_true", help="roi 前两维是中心点")
    parser.add_argument("--name", type=str, default="crop", help="输出名，如 ui.foo → templates/ui/foo.png")
    parser.add_argument("--calibrate-class-bar", action="store_true")
    parser.add_argument("--out-dir", type=str, default=None)
    args = parser.parse_args()

    import cv2

    from core.utils import get_project_root, setup_logger, get_logger

    setup_logger("INFO")
    log = get_logger("crop_template")
    root = get_project_root()

    if args.image:
        img = cv2.imread(str(Path(args.image) if Path(args.image).is_absolute() else root / args.image))
        if img is None:
            log.error("无法读取 {}", args.image)
            return 1
        log.info("loaded {} shape={}", args.image, img.shape)
    else:
        from core.device import DeviceController
        from core.utils import load_settings

        settings = load_settings(reload=True)
        ctl = DeviceController.from_settings(settings)
        ctl.connect()
        try:
            img = ctl.screenshot_raw() if args.raw else ctl.screenshot()
            log.info(
                "截图 shape={} raw={} mapper={}",
                img.shape,
                args.raw,
                ctl.get_mapper().describe(),
            )
        finally:
            ctl.disconnect()

    h, w = img.shape[:2]
    out_base = Path(args.out_dir) if args.out_dir else root / "assets" / "templates"

    if args.calibrate_class_bar:
        # 仅当图已是 1920 逻辑尺寸；否则按比例缩放坐标
        sx = w / 1920.0
        sy = h / 1080.0
        g = CLASS_GRID
        size = max(24, int(round(g["size"] * min(sx, sy))))
        labels = g["labels"]
        debug = root / "assets" / "debug"
        debug.mkdir(exist_ok=True)
        vis = img.copy()
        for i, lab in enumerate(labels):
            cx = int(round((g["start_x"] + i * g["step"]) * sx))
            cy = int(round(g["cy"] * sy))
            x0, y0 = cx - size // 2, cy - size // 2
            crop = img[y0 : y0 + size, x0 : x0 + size]
            if crop.size == 0:
                log.warning("empty crop {}", lab)
                continue
            rel = f"ui/class_{lab}.png"
            path = out_base / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            cv2.imwrite(str(path), crop)
            cv2.rectangle(vis, (x0, y0), (x0 + size, y0 + size), (0, 255, 0), 1)
            cv2.putText(
                vis,
                lab[:3],
                (x0, max(12, y0 - 4)),
                cv2.FONT_HERSHEY_SIMPLEX,
                0.4,
                (0, 255, 0),
                1,
            )
            log.info("saved {} click=({},{}) size={}", path, cx, cy, size)
        cv2.imwrite(str(debug / "class_calibrate_vis.png"), vis)
        log.info("可视化: assets/debug/class_calibrate_vis.png")
        return 0

    if not args.roi:
        log.error("需要 --roi x,y,w,h 或 --calibrate-class-bar")
        return 1

    parts = [int(p.strip()) for p in args.roi.split(",")]
    if len(parts) != 4:
        log.error("roi 格式: x,y,w,h")
        return 1
    a, b, rw, rh = parts
    if args.center:
        x0, y0 = a - rw // 2, b - rh // 2
    else:
        x0, y0 = a, b
    x0 = max(0, min(w - 1, x0))
    y0 = max(0, min(h - 1, y0))
    x1 = min(w, x0 + rw)
    y1 = min(h, y0 + rh)
    crop = img[y0:y1, x0:x1]
    if crop.size == 0:
        log.error("裁剪为空")
        return 1

    # name: ui.foo → templates/ui/foo.png
    if "." in args.name:
        sub, stem = args.name.split(".", 1)
        path = out_base / sub / f"{stem}.png"
    else:
        path = out_base / "ui" / f"{args.name}.png"
    path.parent.mkdir(parents=True, exist_ok=True)
    cv2.imwrite(str(path), crop)
    log.info("saved {} shape={} from roi=({},{} {}x{})", path, crop.shape, x0, y0, x1 - x0, y1 - y0)

    # debug overlay
    debug = root / "assets" / "debug"
    debug.mkdir(exist_ok=True)
    vis = img.copy()
    cv2.rectangle(vis, (x0, y0), (x1, y1), (0, 255, 0), 2)
    cv2.imwrite(str(debug / "crop_last_vis.png"), vis)
    cv2.imwrite(str(debug / "crop_last.png"), crop)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
