#!/usr/bin/env python3
"""ScreenClassifier 回归：用仓库内固定截图校验界面分类。

用法::

    .venv/bin/python scripts/test_screen_classifier.py
    .venv/bin/python scripts/test_screen_classifier.py --all   # 打印全部夹具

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

# 高置信标注（相对 debug-dir 的文件名 → 期望 ScreenState.value）。
EXPECTED: dict[str, str] = {
    "screen_home.jpg": ScreenState.HOME.value,
    "screen_map.jpg": ScreenState.STORY_MAP.value,
    "screen_support.jpg": ScreenState.SUPPORT.value,
    "screen_formation.jpg": ScreenState.FORMATION.value,
    "screen_dialog.jpg": ScreenState.DIALOG.value,
}

# 战斗夹具（相对仓库根）。缺文件则跳过，不失败。
# want 可用 "a|b" 表示任一即可。t08 是通关任务完成+加载中，不得当 battle_skill。
LIVE_BATTLE: dict[str, str] = {
    "artifacts/live_test/battle_live_20260813_075221/shots/t01.png": ScreenState.BATTLE_COMMAND.value,
    "artifacts/live_test/battle_live_20260813_075221/shots/t03.png": ScreenState.BATTLE_COMMAND.value,
    "artifacts/live_test/card_sim_test/04_pre_cards.png": ScreenState.BATTLE_COMMAND.value,
    "artifacts/live_test/battle_diag_20260813_0002/shots/t10.png": ScreenState.BATTLE_COMMAND.value,
    "artifacts/live_test/two_quest_run/shots/02_card_loop.png": ScreenState.BATTLE_COMMAND.value,
    "artifacts/live_test/battle_live_20260813_075221/00_start.png": ScreenState.BATTLE_SKILL.value,
    "artifacts/live_test/skill_c_live/00_start.png": ScreenState.BATTLE_SKILL.value,
    "artifacts/live_test/battle_diag_20260813_0002/shots/t07.png": ScreenState.BATTLE_SKILL.value,
    "artifacts/live_test/battle_live_20260813_080749/shots/t08.png": "result|loading",
    # Extra / 全指令 overlay is still the command screen (not dialog).
    "artifacts/live_test/battle_live_20260813_084845/shots/t24.png": ScreenState.BATTLE_COMMAND.value,
    "artifacts/live_test/battle_live_20260813_080749/00_start.png": ScreenState.BATTLE_COMMAND.value,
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
        default=ROOT / "tests" / "fixtures",
        help="fixture directory (option name retained for compatibility)",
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

    print("=== live battle fixtures ===")
    for rel, want in LIVE_BATTLE.items():
        path = ROOT / rel
        if not path.is_file():
            print(f"  SKIP  {rel}")
            continue
        img = cv2.imread(str(path))
        if img is None:
            print(f"  MISS  {rel}  (imread failed)")
            failed += 1
            continue
        obs = clf.classify(img)
        allowed = {p.strip() for p in want.split("|") if p.strip()}
        ok = obs.state.value in allowed
        flag = "OK  " if ok else "FAIL"
        if ok:
            passed += 1
        else:
            failed += 1
        print(
            f"  {flag} {Path(rel).name}: got={obs.state.value} want={want} "
            f"conf={obs.confidence:.2f} circle="
            f"{next((e for e in obs.evidence if e.startswith('attack_circle')), '-')}"
        )

    if args.all:
        print("\n=== all fixtures ===")
        for path in sorted(debug.glob("*")):
            if path.suffix.lower() not in {".jpg", ".jpeg", ".png"}:
                continue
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
