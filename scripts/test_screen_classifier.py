#!/usr/bin/env python3
"""ScreenClassifier 回归：用 assets/debug 截图校验界面分类。

用法::

    .venv/bin/python scripts/test_screen_classifier.py
    .venv/bin/python scripts/test_screen_classifier.py --all   # 打印全部 story_run

退出码 0 = 全部期望标签通过；1 = 有失败。
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import cv2

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.vision.screen_classifier import ScreenClassifier, ScreenState  # noqa: E402

# 高置信标注（文件名 → 期望 ScreenState.value）
# 来源：实机 story 跑偏时的 debug 截图 + p0 编队页
EXPECTED: dict[str, str] = {
    # 主页（文件名含 map 但模板显示 home）
    "story_run/map_now.png": ScreenState.HOME.value,
    "story_run/map_after.png": ScreenState.HOME.value,
    "story_run/now4.png": ScreenState.HOME.value,
    # 合众为一地图
    "story_run/now.png": ScreenState.STORY_MAP.value,
    "story_run/now2.png": ScreenState.STORY_MAP.value,
    "story_run/s1_backbtn.png": ScreenState.STORY_MAP.value,
    "story_run/s2_taps.png": ScreenState.STORY_MAP.value,
    "state_states_home.png": ScreenState.STORY_MAP.value,  # 误命名，实为地图
    # 助战
    "story_run/s0.png": ScreenState.SUPPORT.value,
    # 编队确认
    "story_run/screen_now.png": ScreenState.FORMATION.value,
    "p0_formation/annotated.png": ScreenState.FORMATION.value,
    "p0_party_details/00_start.png": ScreenState.FORMATION.value,
    "live_now.png": ScreenState.FORMATION.value,
    # 改名/中央弹窗（story 死循环时的截图簇）
    # party_dialog 与 dialog 均可（动作都是关弹窗；金框残影时升 party）
    "story_run/still_dialog.png": ScreenState.DIALOG.value,
    "story_run/before_dismiss.png": ScreenState.DIALOG.value,
    "story_run/screen_stuck.png": ScreenState.DIALOG.value,
}


def main() -> int:
    ap = argparse.ArgumentParser(description="ScreenClassifier regression")
    ap.add_argument(
        "--all",
        action="store_true",
        help="also print classification for every story_run PNG",
    )
    ap.add_argument(
        "--debug-dir",
        type=Path,
        default=ROOT / "assets" / "debug",
    )
    args = ap.parse_args()
    debug: Path = args.debug_dir

    clf = ScreenClassifier()
    failed = 0
    passed = 0

    print("=== expected labels ===")
    for rel, want in sorted(EXPECTED.items()):
        path = debug / rel
        if not path.is_file():
            print(f"  MISS  {rel}  (file not found)")
            failed += 1
            continue
        img = cv2.imread(str(path))
        if img is None:
            print(f"  MISS  {rel}  (imread failed)")
            failed += 1
            continue
        obs = clf.classify(img)
        ok = obs.state.value == want
        flag = "OK  " if ok else "FAIL"
        if ok:
            passed += 1
        else:
            failed += 1
        print(
            f"  {flag} {rel}: got={obs.state.value} want={want} "
            f"conf={obs.confidence:.2f} ev={obs.evidence[:3]}"
        )

    if args.all:
        print("\n=== all story_run ===")
        for path in sorted((debug / "story_run").glob("*.png")):
            img = cv2.imread(str(path))
            if img is None:
                continue
            obs = clf.classify(img)
            print(
                f"  {path.name:28s} {obs.state.value:16s} "
                f"conf={obs.confidence:.2f}"
            )

    print(f"\npassed={passed} failed={failed}")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
