"""Audit every probe against the real-device corpus in artifacts/raw/.

Usage:
    python tools/audit_templates.py [--json out.json] [--md out.md] [--raw DIR]

A probe is *validated* when at least one corpus frame scores below its own
threshold (a true positive exists in real pixels). Otherwise the probe can
only ever fire by accident, and the Screen it guards is unverified.

Exit code is 0 even when problems are found: this is a report, not a gate.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import cv2

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from fgo.detect.detect import Detect  # noqa: E402
from fgo.detect.probes import OPTIONAL_TEMPLATES, PROBES  # noqa: E402
from fgo.detect.screens import Screen  # noqa: E402

DEFAULT_RAW = ROOT / "artifacts" / "raw"


def frames(raw: Path) -> list[Path]:
    return sorted(p for p in raw.glob("*.png") if p.is_file())


def scan(raw: Path) -> dict[str, object]:
    rows: list[dict[str, object]] = []
    scores: dict[str, dict[str, float]] = {}
    for path in frames(raw):
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        if image is None:
            continue
        detect = Detect(image=image)
        screen, hits = detect.inspect(full=True)
        row: dict[str, object] = {"frame": path.name, "screen": screen.value, "hits": {}}
        for name, hit in hits.items():
            row["hits"][name] = {  # type: ignore[index]
                "score": None if hit.missing else round(hit.score, 4),
                "found": hit.found,
                "threshold": hit.threshold,
                "center": hit.center,
                "missing": hit.missing,
            }
            if hit.missing:
                continue
            scores.setdefault(name, {})[path.name] = float(hit.score)
        rows.append(row)
    return {"raw": str(raw), "frames": rows, "scores": scores}


def summarize(data: dict[str, object]) -> list[dict[str, object]]:
    scores: dict[str, dict[str, float]] = data["scores"]  # type: ignore[assignment]
    winning = {f["frame"]: f["screen"] for f in data["frames"]}  # type: ignore[index]
    out: list[dict[str, object]] = []
    for probe in PROBES:
        per_frame = scores.get(probe.name)
        if not per_frame:
            out.append(
                {
                    "probe": probe.name,
                    "template": probe.template,
                    "screen": probe.screen.value if probe.screen else "",
                    "threshold": probe.threshold,
                    "best": None,
                    "frame": "",
                    "margin": None,
                    "fp": None,
                    "fp_frame": "",
                    "fp_margin": None,
                    "validated": False,
                    "optional": probe.template in OPTIONAL_TEMPLATES,
                    "note": "no template" if probe.template not in _bank_names() else "no frame",
                }
            )
            continue
        # Positive: the best score on a frame whose winner is this probe's screen.
        positive = {
            f: s
            for f, s in per_frame.items()
            if probe.screen is not None and winning.get(f) == probe.screen.value
        }
        if probe.screen is None:  # locator: every frame is a candidate
            positive = dict(per_frame)
        # Negative: frames that classified as some other screen.
        negative = {
            f: s
            for f, s in per_frame.items()
            if probe.screen is not None and winning.get(f) != probe.screen.value
        }
        best_frame = min(positive, key=positive.get) if positive else ""
        best = positive[best_frame] if positive else None
        fp_frame = min(negative, key=negative.get) if negative else ""
        fp = negative[fp_frame] if negative else None
        margin = None if best is None else probe.threshold - best
        out.append(
            {
                "probe": probe.name,
                "template": probe.template,
                "screen": probe.screen.value if probe.screen else "",
                "threshold": probe.threshold,
                "best": None if best is None else round(best, 4),
                "frame": best_frame,
                "margin": None if margin is None else round(margin, 4),
                "fp": None if fp is None else round(fp, 4),
                "fp_frame": fp_frame,
                "fp_margin": None if fp is None else round(fp - probe.threshold, 4),
                "validated": bool(margin is not None and margin > 0),
                "optional": probe.template in OPTIONAL_TEMPLATES,
                "note": "",
            }
        )
    return out


def _bank_names() -> set[str]:
    from fgo.detect.template import assets_dir

    return {p.stem for p in assets_dir("CN").glob("*.png")}


def markdown(data: dict[str, object]) -> str:
    rows = summarize(data)
    lines = [
        "| probe | screen | thr | best | frame | +margin | worst-neg | frame | -margin | ok |",
        "|---|---|---|---|---|---|---|---|---|---|",
    ]
    for row in sorted(
        rows,
        key=lambda r: (r["margin"] is None, r["margin"], r["fp_margin"] is None, r["fp_margin"]),
    ):
        best = "-" if row["best"] is None else f"{row['best']:.4f}"
        margin = "-" if row["margin"] is None else f"{row['margin']:+.4f}"
        fp = "-" if row["fp"] is None else f"{row['fp']:.4f}"
        fp_margin = "-" if row["fp_margin"] is None else f"{row['fp_margin']:+.4f}"
        lines.append(
            f"| `{row['probe']}` | {row['screen']} | {row['threshold']} | {best} "
            f"| {row['frame']} | {margin} | {fp} | {row['fp_frame']} | {fp_margin} "
            f"| {'yes' if row['validated'] else 'NO'} |"
        )
    lines.append("")
    lines.append("## locators per frame (screen is None: every frame is a candidate)")
    lines.append("")
    locators = [p for p in PROBES if p.screen is None]
    if locators:
        lines.append("| frame | " + " | ".join(f"`{p.name}`" for p in locators) + " |")
        lines.append("|---" * (len(locators) + 1) + "|")
        scores: dict[str, dict[str, float]] = data["scores"]  # type: ignore[assignment]
        for frame in data["frames"]:  # type: ignore[index]
            name = frame["frame"]  # type: ignore[index]
            cells = []
            for probe in locators:
                value = scores.get(probe.name, {}).get(name)
                if value is None:
                    cells.append("-")
                    continue
                flag = "" if value < probe.threshold else " **MISS**"
                cells.append(f"{value:.4f}{flag}")
            lines.append(f"| `{name}` | " + " | ".join(cells) + " |")
    lines.append("")
    lines.append("## screens per frame")
    lines.append("")
    for frame in data["frames"]:  # type: ignore[index]
        lines.append(f"- `{frame['frame']}` → **{frame['screen']}**")
    return "\n".join(lines) + "\n"


def compare(before: Path, after: Path) -> str:
    """Diff two audit JSON snapshots: per-probe best score + per-frame screen."""
    old = json.loads(before.read_text("utf-8"))
    new = json.loads(after.read_text("utf-8"))
    old_rows = {r["probe"]: r for r in summarize(old)}
    new_rows = {r["probe"]: r for r in summarize(new)}
    lines = ["| probe | before best | after best | before thr | after thr | note |", "|---|---|---|---|---|---|"]
    for name in old_rows:
        a, b = old_rows[name], new_rows.get(name, {})
        a_best = "-" if a["best"] is None else f"{a['best']:.4f}"
        b_best = "-" if b.get("best") is None else f"{b['best']:.4f}"
        flag = ""
        if a["best"] is not None and b.get("best") is not None and b["best"] > a["best"] + 1e-9:
            flag = "worse"
        elif a["best"] is None and b.get("best") is not None:
            flag = "**now matches**"
        elif a["best"] is not None and b.get("best") is None:
            flag = "**now misses**"
        lines.append(
            f"| `{name}` | {a_best} | {b_best} | {a['threshold']} | {b.get('threshold')} | {flag} |"
        )
    lines.append("")
    lines.append("| frame | before | after |")
    lines.append("|---|---|---|")
    old_screens = {f["frame"]: f["screen"] for f in old["frames"]}
    new_screens = {f["frame"]: f["screen"] for f in new["frames"]}
    for frame in old_screens:
        a, b = old_screens[frame], new_screens.get(frame, "-")
        mark = "" if a == b else " **CHANGED**"
        lines.append(f"| `{frame}` | {a} | {b}{mark} |")
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--raw", type=Path, default=DEFAULT_RAW)
    parser.add_argument("--json", type=Path)
    parser.add_argument("--md", type=Path)
    parser.add_argument("--compare", nargs=2, type=Path, metavar=("BEFORE", "AFTER"))
    args = parser.parse_args()

    if args.compare:
        print(compare(*args.compare))
        return 0

    data = scan(args.raw)
    text = markdown(data)
    print(text)
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(data, indent=2, ensure_ascii=False), "utf-8")
    if args.md:
        args.md.parent.mkdir(parents=True, exist_ok=True)
        args.md.write_text(text, "utf-8")
    unknown = [f["frame"] for f in data["frames"] if f["screen"] == Screen.UNKNOWN.value]  # type: ignore[index]
    if unknown:
        print(f"UNKNOWN frames: {', '.join(unknown)}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
