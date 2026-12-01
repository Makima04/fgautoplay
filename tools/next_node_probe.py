"""Diagnose the story-map next-node locator on the real-device corpus.

Usage:
    python tools/next_node_probe.py [FRAME ...] [--raw DIR]

Read-only: it prints, for every ``artifacts/raw/*.png`` frame (or the named
ones), the masked ``next_node`` template score and top-left, ``find_glow``'s
point, both node estimates, their disagreement distance, and what
``fgo.detect.nodefinder.find_next_node`` returns. Nothing is written and no
device is touched; exit code is 0 even when a frame looks wrong, because this
is a report, not a gate.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

import cv2

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from fgo.detect.glow import MAP_ROI, find_glow  # noqa: E402
from fgo.detect.nodefinder import (  # noqa: E402
    AGREE_RADIUS,
    GLOW_NODE_OFFSET,
    NODE_OFFSET,
    SCORE_MAX,
    _template,
    find_next_node,
    match_badge,
)

DEFAULT_RAW = ROOT / "artifacts" / "raw"


def _dist(a: tuple[int, int] | None, b: tuple[int, int] | None) -> float | None:
    if a is None or b is None:
        return None
    return ((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2) ** 0.5


def _inside(point: tuple[int, int] | None) -> bool:
    if point is None:
        return False
    x1, y1, x2, y2 = MAP_ROI
    return x1 <= point[0] <= x2 and y1 <= point[1] <= y2


def _fmt(point: tuple[int, int] | None) -> str:
    return "None" if point is None else f"{point[0]:>4d},{point[1]:>3d}"


def _report(path: Path) -> None:
    image = cv2.imread(str(path), cv2.IMREAD_COLOR)
    if image is None:
        print(f"{path.name:18s} UNREADABLE")
        return
    tmpl = _template()
    score, top_left = match_badge(image)
    box = None
    if top_left is not None and tmpl is not None:
        w, h = tmpl.size
        box = (top_left[0] + (w >> 1), top_left[1] + (h >> 1))
    glow = find_glow(image)
    est_t = None if box is None else (box[0] + NODE_OFFSET[0], box[1] + NODE_OFFSET[1])
    est_g = (
        None
        if glow is None
        else (glow[0] + GLOW_NODE_OFFSET[0], glow[1] + GLOW_NODE_OFFSET[1])
    )
    gap = _dist(est_t, est_g)
    node = find_next_node(image)
    agree = "n/a" if gap is None else ("yes" if gap <= AGREE_RADIUS else "NO")
    if top_left is not None and score >= SCORE_MAX:
        verdict = f"score>={SCORE_MAX} (rejected)"
    elif gap is not None and gap > AGREE_RADIUS:
        verdict = "disagree (rejected)"
    elif node is None:
        verdict = "no marker"
    elif not _inside(node):
        verdict = "outside ROI (rejected)"
    else:
        verdict = "found"
    print(
        f"{path.name:18s} score={score:6.4f} tl={_fmt(top_left)} box={_fmt(box)} "
        f"glow={_fmt(glow)} node_t={_fmt(est_t)} node_g={_fmt(est_g)} "
        f"gap={('  n/a' if gap is None else f'{gap:5.1f}')} agree={agree:>3s} "
        f"find_next_node={_fmt(node)} {verdict}"
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("frames", nargs="*", help="frame stems, e.g. 03_map 04_new_node")
    parser.add_argument("--raw", type=Path, default=DEFAULT_RAW, help="corpus directory")
    args = parser.parse_args(argv)

    if args.frames:
        paths = [args.raw / f"{stem}.png" for stem in args.frames]
    else:
        paths = sorted(args.raw.glob("*.png"))
    if not paths:
        print(f"no frames in {args.raw}", file=sys.stderr)
        return 0

    print(
        f"MAP_ROI={MAP_ROI} SCORE_MAX={SCORE_MAX} NODE_OFFSET={NODE_OFFSET} "
        f"GLOW_NODE_OFFSET={GLOW_NODE_OFFSET} AGREE_RADIUS={AGREE_RADIUS}"
    )
    for path in paths:
        _report(path)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
