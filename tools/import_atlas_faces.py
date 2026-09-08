#!/usr/bin/env python3
"""Download Atlas Academy Face icons into fgo/assets/cn/servants/<id>/.

Old main used these 128×128 faces for formation SIFT. We store them as
``face_atlas_ascN.png`` so the portrait bank picks them up as ``face*.png``.

Prefer ``--ids`` for the current party. A full 425-id dump makes formation
SIFT slow until class-diamond prefilter is as good as old main.
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / "fgo" / "assets" / "cn" / "servants"
sys.path.insert(0, str(ROOT))
from fgo.data.servants import SERVANT_DATA  # noqa: E402

UA = "fgo-autoplay-atlas-faces"
BASIC_URLS = (
    "https://api.atlasacademy.io/export/CN/basic_svt.json",
    "https://api.atlasacademy.io/export/JP/basic_svt.json",
)
FACE_MIRRORS = (
    "https://static.atlasacademy.io/CN/Faces/f_{sid}{asc}.png",
    "https://static.atlasacademy.io/JP/Faces/f_{sid}{asc}.png",
)


def _get(url: str, timeout: int = 60) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def _get_png(url: str) -> bytes:
    data = _get(url, timeout=30)
    if len(data) < 32 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"not a png ({len(data)} bytes) {url}")
    return data


def _folders() -> dict[int, Path]:
    found: dict[int, Path] = {}
    if not DEST.is_dir():
        return found
    for folder in DEST.iterdir():
        if not folder.is_dir():
            continue
        meta = folder / "meta.json"
        if not meta.is_file():
            continue
        try:
            raw = json.loads(meta.read_text(encoding="utf-8"))
            sid = int(raw["id"])
        except (OSError, json.JSONDecodeError, KeyError, TypeError, ValueError):
            continue
        prev = found.get(sid)
        if prev is None or (not folder.name.isdigit() and prev.name.isdigit()):
            found[sid] = folder
    return found


def _atlas_ids() -> dict[int, int]:
    last: Exception | None = None
    for url in BASIC_URLS:
        try:
            data = json.loads(_get(url, timeout=180))
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as exc:
            last = exc
            continue
        out: dict[int, int] = {}
        for row in data:
            if not isinstance(row, dict):
                continue
            typ = row.get("type")
            if typ not in {"normal", "heroine"}:
                continue
            col = int(row.get("collectionNo") or 0)
            sid = int(row.get("id") or 0)
            if col > 0 and sid > 0 and col not in out:
                out[col] = sid
        if out:
            return out
    assert last is not None
    raise last


def _fetch_face(atlas_id: int, asc: int) -> bytes:
    last: Exception | None = None
    for tmpl in FACE_MIRRORS:
        url = tmpl.format(sid=atlas_id, asc=asc)
        try:
            return _get_png(url)
        except (urllib.error.URLError, TimeoutError, ValueError) as exc:
            last = exc
    assert last is not None
    raise last


def _one(col: int, atlas_id: int, folder: Path, ascs: range) -> tuple[int, str]:
    folder.mkdir(parents=True, exist_ok=True)
    wrote = 0
    for asc in ascs:
        dest = folder / f"face_atlas_asc{asc}.png"
        if dest.is_file() and dest.stat().st_size > 32:
            continue
        dest.write_bytes(_fetch_face(atlas_id, asc))
        wrote += 1
    return col, f"ok wrote={wrote}"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ids", help="comma-separated collection ids (default: all SERVANT_DATA)")
    parser.add_argument("--ascs", type=int, default=4, help="ascension faces 0..N-1 (default 4)")
    parser.add_argument("--workers", type=int, default=16)
    args = parser.parse_args(argv)

    if args.ids:
        want = [int(x) for x in args.ids.split(",") if x.strip()]
    else:
        want = sorted(SERVANT_DATA)
    folders = _folders()
    atlas = _atlas_ids()
    jobs: list[tuple[int, int, Path]] = []
    skipped: list[int] = []
    for col in want:
        atlas_id = atlas.get(col)
        if atlas_id is None:
            skipped.append(col)
            continue
        folder = folders.get(col, DEST / str(col))
        jobs.append((col, atlas_id, folder))

    ok = 0
    failed: list[tuple[int, str]] = []
    ascs = range(max(1, args.ascs))
    with ThreadPoolExecutor(max_workers=max(1, args.workers)) as pool:
        futs = {pool.submit(_one, col, aid, folder, ascs): col for col, aid, folder in jobs}
        for fut in as_completed(futs):
            col = futs[fut]
            try:
                _, msg = fut.result()
                ok += 1
                print(f"{col} {msg}")
            except Exception as exc:  # noqa: BLE001
                failed.append((col, str(exc)))
                print(f"{col} fail {exc}")
    print(f"done ok={ok} fail={len(failed)} skip={skipped[:12]}")
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
