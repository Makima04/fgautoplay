#!/usr/bin/env python3
"""Download FGO-py servant card/portrait stacks into assets/cn/servants/<id>/."""

from __future__ import annotations

import json
import sys
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEST = ROOT / "assets" / "cn" / "servants"
CACHE_JSON = ROOT / "tools" / ".cache" / "nice_servant_cn.json"


def _load_servant_classes() -> dict[int, int]:
    raw = json.loads(CACHE_JSON.read_text(encoding="utf-8"))
    out: dict[int, int] = {}
    for row in raw:
        if row.get("type") not in ("normal", "heroine"):
            continue
        col = int(row.get("collectionNo") or 0)
        cid = int(row.get("classId") or 0)
        if col > 0 and col not in out:
            out[col] = cid
    return out

MIRRORS = (
    "https://raw.githubusercontent.com/hgjazhgj/FGO-py/master/FGO-py/fgoImage/servant/{sid}/{name}",
    "https://cdn.jsdelivr.net/gh/hgjazhgj/FGO-py@master/FGO-py/fgoImage/servant/{sid}/{name}",
)
FILES = (("card.png", "card_fgopy.png"), ("portrait.png", "portrait_fgopy.png"))
# Named ibuki folder already owns 355 extras; skip a numeric twin.
SKIP_IDS = {355}


def _get(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": "fgo-autoplay-import"})
    with urllib.request.urlopen(req, timeout=30) as resp:
        data = resp.read()
    if len(data) < 32 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"not a png ({len(data)} bytes) {url}")
    return data


def _fetch(sid: int, remote: str) -> bytes:
    last: Exception | None = None
    for mirror in MIRRORS:
        url = mirror.format(sid=sid, name=remote)
        try:
            return _get(url)
        except (urllib.error.URLError, TimeoutError, ValueError) as exc:
            last = exc
    assert last is not None
    raise last


def _one(sid: int, class_id: int) -> tuple[int, str]:
    folder = DEST / str(sid)
    folder.mkdir(parents=True, exist_ok=True)
    meta = folder / "meta.json"
    if not meta.is_file():
        meta.write_text(
            json.dumps(
                {"id": sid, "class": class_id, "slug": str(sid), "name": str(sid)},
                ensure_ascii=False,
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
    wrote = 0
    for remote, local in FILES:
        dest = folder / local
        if dest.is_file() and dest.stat().st_size > 32:
            continue
        dest.write_bytes(_fetch(sid, remote))
        wrote += 1
    return sid, f"ok wrote={wrote}"


def main() -> int:
    DEST.mkdir(parents=True, exist_ok=True)
    svt_classes = _load_servant_classes()
    ids = [sid for sid in sorted(svt_classes) if sid not in SKIP_IDS]
    ok = 0
    failed: list[tuple[int, str]] = []
    with ThreadPoolExecutor(max_workers=16) as pool:
        futs = {pool.submit(_one, sid, svt_classes[sid]): sid for sid in ids}
        for fut in as_completed(futs):
            sid = futs[fut]
            try:
                _, msg = fut.result()
                ok += 1
                print(f"{sid}: {msg}", flush=True)
            except Exception as exc:  # noqa: BLE001
                failed.append((sid, str(exc)))
                print(f"{sid}: FAIL {exc}", flush=True)
    print(f"done ok={ok} fail={len(failed)} skip={sorted(SKIP_IDS)}")
    return 0 if not failed else 1


if __name__ == "__main__":
    raise SystemExit(main())
