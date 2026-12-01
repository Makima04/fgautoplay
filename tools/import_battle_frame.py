#!/usr/bin/env python3
"""Import one real BATTLE_COMMAND screenshot and re-crop what it proves.

Usage:
    python tools/import_battle_frame.py --frame path.png [--name 13_command] [--dry-run]

What it does, in order:

1. Normalises the frame to the 1280x720 logical canvas (refuses a wildly
   non-16:9 source instead of silently distorting it).
2. Gates on ``fgo.detect.cardstrip.has_card_strip``. A frame that does not show
   the 257-px card grid is REFUSED and nothing is written.
3. Copies the frame into ``artifacts/raw/<name>.png``. Existing raw frames are
   never overwritten: an identical file is a no-op, a different one is refused.
4. Re-crops the banner templates that this single frame can prove, into
   ``fgo/assets/<region>/``: one 51x44 crop per *card colour actually present*
   (FGO-py's ``card_color_rect``). Colours absent from the frame are reported as
   not derivable. ``charasealed`` / ``cardsealed*`` / ``critical*`` are overlay
   or digit states and are never derived here.
5. Prints each new template's score on its own frame (expect 0.0000) and its
   best score on every other corpus frame (the false-positive margin).

Exit codes: 0 wrote/verified, 2 refused (not a command screen / would
overwrite), 1 usage or I/O error.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import sys
from pathlib import Path

import cv2
import numpy as np

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH  # noqa: E402
from fgo.detect.cardstrip import (  # noqa: E402
    EDGE_PERSIST,
    GLYPH_S_MIN,
    GLYPH_V_MIN,
    MIN_CARDS,
    card_color,
    card_color_rect,
    card_strip_evidence,
    has_card_strip,
)
from fgo.detect.template import Template, assets_dir, loc  # noqa: E402

try:  # single source of truth when battle.py is importable
    from fgo.detect.battle import CARD_COLORS as CARD_COLOURS
except Exception:  # noqa: BLE001 - battle.py is owned by another agent
    CARD_COLOURS = ("arts", "quick", "buster")

DEFAULT_RAW = ROOT / "artifacts" / "raw"
#: Probe ROI the colour templates are matched against (fgo/detect/probes.py).
STRIP_RECT = (80, 537, 131 + 257 * 4, 581)
SELECT_THRESHOLD = 0.2

REFUSE_EXIT = 2
ERROR_EXIT = 1


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _display(path: Path) -> str:
    """Repo-relative when possible, absolute otherwise (temp --raw dirs)."""
    try:
        return str(path.relative_to(ROOT))
    except ValueError:
        return str(path)


def _file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _load_frame(path: Path, force_resize: bool) -> tuple[np.ndarray | None, list[str]]:
    notes: list[str] = []
    image = cv2.imread(str(path), cv2.IMREAD_COLOR)
    if image is None:
        return None, [f"cannot read {path} (missing, or not a PNG/JPEG OpenCV can decode)"]
    if image.shape == (LOGIC_HEIGHT, LOGIC_WIDTH, 3):
        return image, notes
    height, width = image.shape[:2]
    src_ratio = width / height
    dst_ratio = LOGIC_WIDTH / LOGIC_HEIGHT
    if abs(src_ratio - dst_ratio) / dst_ratio > 0.02 and not force_resize:
        return None, [
            f"{path.name} is {width}x{height} (aspect {src_ratio:.3f}), not 16:9 "
            f"({dst_ratio:.3f}). The ROIs assume the 1280x720 logical canvas; crop or "
            "resize the screenshot yourself, or pass --force-resize to squash it anyway."
        ]
    notes.append(
        f"normalised {width}x{height} -> {LOGIC_WIDTH}x{LOGIC_HEIGHT} (INTER_AREA) "
        "so the 1280x720 ROIs apply"
    )
    return cv2.resize(image, (LOGIC_WIDTH, LOGIC_HEIGHT), interpolation=cv2.INTER_AREA), notes


def _glyph_pixels(image: np.ndarray, slot: int) -> int:
    x1, y1, x2, y2 = card_color_rect(slot)
    hsv = cv2.cvtColor(image[y1:y2, x1:x2], cv2.COLOR_BGR2HSV)
    return int(((hsv[:, :, 1] >= GLYPH_S_MIN) & (hsv[:, :, 2] >= GLYPH_V_MIN)).sum())


def _score(image: np.ndarray, bgr: np.ndarray, rect: tuple[int, int, int, int]) -> float:
    tmpl = Template("candidate", np.ascontiguousarray(bgr), None)
    score, _ = loc(image, tmpl, rect)
    return float(score) if np.isfinite(score) else 1.0


def _derive(image: np.ndarray) -> tuple[dict[str, dict[str, object]], list[int]]:
    """One crop per colour present; among duplicates keep the richest glyph."""
    per_slot = [card_color(image, slot) for slot in range(5)]
    chosen: dict[int, int] = {}
    for slot, colour in enumerate(per_slot):
        if colour < 0:
            continue
        if colour not in chosen or _glyph_pixels(image, slot) > _glyph_pixels(image, chosen[colour]):
            chosen[colour] = slot
    derived: dict[str, dict[str, object]] = {}
    for colour, slot in sorted(chosen.items()):
        x1, y1, x2, y2 = card_color_rect(slot)
        derived[CARD_COLOURS[colour]] = {
            "slot": slot,
            "rect": (x1, y1, x2, y2),
            "crop": np.ascontiguousarray(image[y1:y2, x1:x2]),
            "glyph_px": _glyph_pixels(image, slot),
        }
    return derived, per_slot


def _other_frames(raw: Path, destination: Path) -> list[tuple[str, np.ndarray]]:
    out: list[tuple[str, np.ndarray]] = []
    if not raw.is_dir():
        return out
    for path in sorted(raw.glob("*.png")):
        if path == destination:
            continue
        image = cv2.imread(str(path), cv2.IMREAD_COLOR)
        if image is not None:
            out.append((path.name, image))
    return out


def _report_template(
    name: str,
    crop: np.ndarray,
    source: np.ndarray,
    rect: tuple[int, int, int, int],
    others: list[tuple[str, np.ndarray]],
    old: np.ndarray | None,
) -> dict[str, object]:
    own_slot = _score(source, crop, rect)
    own_frame = _score(source, crop, STRIP_RECT)
    old_own = _score(source, old, STRIP_RECT) if old is not None else None
    rows: list[dict[str, object]] = []
    worst_frame, worst_score = "", -1.0
    for frame_name, image in others:
        score = _score(image, crop, STRIP_RECT)
        rows.append({"frame": frame_name, "score": round(score, 4)})
        if score > worst_score:
            worst_frame, worst_score = frame_name, score
    print(f"\n  {name}.png  {crop.shape[1]}x{crop.shape[0]}")
    if old is not None and old_own is not None:
        print(
            f"    template in the pack now {old.shape[1]}x{old.shape[0]}: "
            f"best score on this frame {old_own:.4f}"
        )
    print(f"    score on its own slot   : {own_slot:.4f}   (expect 0.0000)")
    print(f"    score on its own frame  : {own_frame:.4f}   (expect 0.0000)")
    if rows:
        verdict = "OK" if worst_score >= SELECT_THRESHOLD else "COLLISION"
        print(
            f"    worst of {len(rows)} other corpus frames: {worst_score:.4f} on "
            f"{worst_frame} -> {verdict} (threshold {SELECT_THRESHOLD})"
        )
        for row in rows:
            score = float(row["score"])
            flag = "" if score >= SELECT_THRESHOLD else "   <-- would also fire here"
            print(f"      {row['frame']:<16s} {score:.4f}{flag}")
    else:
        print("    no other corpus frames to compare against")
    return {
        "name": name,
        "size": [int(crop.shape[1]), int(crop.shape[0])],
        "own_slot_score": round(own_slot, 4),
        "own_frame_score": round(own_frame, 4),
        "old_template_score": None if old_own is None else round(old_own, 4),
        "worst_other": round(worst_score, 4),
        "worst_other_frame": worst_frame,
        "others": rows,
    }


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="import_battle_frame.py",
        description=(
            "Import one real BATTLE_COMMAND screenshot: gate on the structural card "
            "grid, copy it into artifacts/raw/, and re-crop the banner templates "
            "this frame proves."
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "example:\n"
            "  python tools/import_battle_frame.py --frame ~/shot.png --name 13_command --dry-run\n"
        ),
    )
    parser.add_argument("--frame", required=True, type=Path, help="screenshot of the card-picking screen")
    parser.add_argument("--name", default="13_command", help="stem to store under artifacts/raw/")
    parser.add_argument("--dry-run", action="store_true", help="analyse and print only; write nothing")
    parser.add_argument("--raw", type=Path, default=DEFAULT_RAW, help="corpus directory")
    parser.add_argument("--region", default="cn", help="template pack to re-crop into (default cn)")
    parser.add_argument(
        "--assets",
        type=Path,
        default=None,
        help="template directory (default fgo/assets/<region>)",
    )
    parser.add_argument("--force-resize", action="store_true", help="resize a non-16:9 frame anyway")
    parser.add_argument("--json", type=Path, default=None, help="also write the report as JSON")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)

    stem = args.name.strip()
    if stem.endswith(".png"):
        stem = stem[:-4]
    if not stem or "/" in stem or "\\" in stem or stem in {".", ".."}:
        print(f"ERROR: --name {args.name!r} must be a bare file stem", file=sys.stderr)
        return ERROR_EXIT
    if not args.frame.is_file():
        print(f"ERROR: --frame {args.frame} does not exist", file=sys.stderr)
        return ERROR_EXIT

    image, notes = _load_frame(args.frame, args.force_resize)
    if image is None:
        for note in notes:
            print(f"ERROR: {note}", file=sys.stderr)
        return ERROR_EXIT
    for note in notes:
        print(f"note: {note}")

    evidence = card_strip_evidence(image)
    print(
        f"\nframe {args.frame}  ->  {LOGIC_WIDTH}x{LOGIC_HEIGHT}\n"
        f"  card grid: {evidence['cards']} aligned 257-px slot(s) at phase {evidence['phase']} "
        f"(need >= {MIN_CARDS}, edge persistence >= {EDGE_PERSIST})\n"
        f"  per-slot persistence: {evidence['slots']}\n"
        f"  longest horizontal edge fraction: {evidence['horizontal']}"
    )
    if not has_card_strip(image):
        print(
            "\nREFUSED: this is not the FGO command-card screen, so importing it would bake\n"
            "  a non-command frame into the corpus. Only "
            f"{evidence['cards']} of the 5 pitch-257 card\n"
            f"  slots carry a persistent vertical border (need {MIN_CARDS}). Take the\n"
            "  screenshot while the five command cards are on screen, before tapping any\n"
            "  card, and re-run. Nothing was written.",
            file=sys.stderr,
        )
        return REFUSE_EXIT

    destination = args.raw / f"{stem}.png"

    # Payload: the original bytes when the frame is already a logical canvas,
    # otherwise the re-encoded 1280x720 frame. This is what idempotency compares.
    same_size = cv2.imread(str(args.frame), cv2.IMREAD_COLOR)
    copy_bytes = (
        same_size is not None and same_size.shape == (LOGIC_HEIGHT, LOGIC_WIDTH, 3)
    )
    if copy_bytes:
        payload = args.frame.read_bytes()
    else:
        payload = cv2.imencode(".png", image)[1].tobytes()
    payload_sha = _sha256(payload)

    if destination.is_file():
        if _file_sha256(destination) == payload_sha:
            print(f"\n  {_display(destination)} already present with identical bytes (no-op)")
        else:
            print(
                f"\nREFUSED: {destination} already exists with different content. Raw frames\n"
                "  are never overwritten; pass a different --name.",
                file=sys.stderr,
            )
            return REFUSE_EXIT

    derived, per_slot = _derive(image)
    missing = [name for name in CARD_COLOURS if name not in derived]
    print(f"\n  card colours on this frame: {per_slot}")
    print(
        "  derivable banner templates: "
        + (", ".join(sorted(derived)) if derived else "none (no slot classified a colour)")
    )
    if missing:
        print(
            "  NOT derivable from this frame: "
            + ", ".join(missing)
            + " (no card of that colour on screen; import another frame)"
        )
    print(
        "  never derived here: charasealed / cardsealed* (overlay states, absent unless a\n"
        "    servant is sealed) and critical* (needs the per-card percentage value)."
    )

    others = _other_frames(args.raw, destination)
    assets = args.assets if args.assets is not None else assets_dir(args.region.upper())
    scores: list[dict[str, object]] = []
    for name, info in sorted(derived.items()):
        old_path = assets / f"{name}.png"
        old = cv2.imread(str(old_path), cv2.IMREAD_COLOR) if old_path.is_file() else None
        scores.append(
            _report_template(
                name,
                info["crop"],  # type: ignore[arg-type]
                image,
                info["rect"],  # type: ignore[arg-type]
                others,
                old,
            )
        )

    report: dict[str, object] = {
        "frame": str(args.frame),
        "name": stem,
        "dry_run": bool(args.dry_run),
        "evidence": evidence,
        "destination": str(destination),
        "colours_per_slot": per_slot,
        "derived": sorted(derived),
        "not_derivable": missing,
        "others_compared": [name for name, _ in others],
        "templates": scores,
    }

    if args.dry_run:
        print("\n--dry-run: nothing written. Re-run without --dry-run to apply.")
    else:
        if not destination.is_file():
            args.raw.mkdir(parents=True, exist_ok=True)
            if copy_bytes:
                shutil.copy2(args.frame, destination)
            else:
                cv2.imwrite(str(destination), image)
            print(f"\n  wrote {_display(destination)}")
        written: list[str] = []
        for name, info in sorted(derived.items()):
            target = assets / f"{name}.png"
            crop = info["crop"]
            encoded = cv2.imencode(".png", crop)[1].tobytes()  # type: ignore[arg-type]
            if target.is_file() and _file_sha256(target) == _sha256(encoded):
                print(f"  {target.name} already identical (no-op)")
                continue
            assets.mkdir(parents=True, exist_ok=True)
            if not cv2.imwrite(str(target), crop):  # type: ignore[arg-type]
                print(f"ERROR: could not write {target}", file=sys.stderr)
                return ERROR_EXIT
            written.append(_display(target))
        if written:
            print("  wrote " + ", ".join(written))
        elif not derived:
            print("  no templates written")
        print(
            "\n  next: python tools/audit_templates.py   (re-audit every probe)\n"
            "        .venv/bin/python -m unittest tests.test_cardstrip"
        )

    if args.json is not None:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(report, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"\n  json report -> {args.json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
