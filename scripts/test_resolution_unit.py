#!/usr/bin/env python3
"""离线单元测试：多分辨率归一化 + 坐标往返（无需 ADB）。"""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main() -> int:
    import numpy as np

    from core.utils.resolution import ResolutionMapper, normalize_to_logic
    from core.vision.engine import VisionEngine

    design = (1920, 1080)
    devices = [(1280, 720), (1920, 1080), (2560, 1440), (1600, 900)]

    print("=== normalize_to_logic ===")
    for dw, dh in devices:
        raw = np.zeros((dh, dw, 3), dtype=np.uint8)
        # 标记右下附近一点，便于检查映射
        raw[dh // 2, dw // 2] = (0, 255, 0)
        norm = normalize_to_logic(raw, design, "stretch")
        assert norm.shape[:2] == (design[1], design[0]), (
            f"{dw}x{dh} -> {norm.shape}"
        )
        print(f"  {dw}x{dh} -> {norm.shape[1]}x{norm.shape[0]} OK")

    print("=== design <-> device round-trip (stretch 16:9) ===")
    samples = [(0, 0), (960, 540), (1700, 905), (1919, 1079), (682, 270)]
    for dw, dh in devices:
        m = ResolutionMapper.create(design, (dw, dh), "stretch")
        for x, y in samples:
            px, py = m.to_device(x, y)
            bx, by = m.to_logic(px, py)
            # 往返允许 1~2px 量化误差
            assert abs(bx - x) <= 2 and abs(by - y) <= 2, (
                f"{dw}x{dh} ({x},{y}) -> ({px},{py}) -> ({bx},{by})"
            )
        print(f"  {dw}x{dh} round-trip OK")

    print("=== VisionEngine normalize flag parsing ===")
    assert VisionEngine._resolve_normalize_flag({}, None) is True
    assert VisionEngine._resolve_normalize_flag(
        {"logic_resolution": {"normalize_screenshot": "false"}}, None
    ) is False
    assert VisionEngine._resolve_normalize_flag(
        {"logic_resolution": {"normalize_screenshot": "auto"}}, None
    ) is True
    assert VisionEngine._resolve_normalize_flag(
        {"logic_resolution": {"normalize_screenshot": True}}, False
    ) is False
    print("  flag parsing OK")

    print("\nOK multi-resolution unit path")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
