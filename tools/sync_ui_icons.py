#!/usr/bin/env python3
"""Download official FGO CN/JP game UI icons from Atlas Academy CDN into `data/ui_icons/`:
- `data/ui_icons/classes/<key>.png`   : official gold class emblems (9 filter tabs + Extra subclasses)
- `data/ui_icons/materials/<id>.png`  : all enhancement material transparent PNG icons (146+ items)
- `data/ui_icons/servants/<id>.png`   : all playable CN servant 128x128 face icons (447 servants)

Uses `tools/.cache/nice_servant_cn.json` (fetched automatically if absent), skips already cached
valid PNG files, and retries transient TLS/network blips automatically.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CACHE_JSON = ROOT / "tools" / ".cache" / "nice_servant_cn.json"
URL_CN_SERVANTS = "https://api.atlasacademy.io/export/CN/nice_servant.json"
OUT_ROOT = ROOT / "data" / "ui_icons"
LOCAL_SERVANTS_DIR = ROOT / "assets" / "cn" / "servants"
UA = "fgo_autoplay/1.0 (atlas-ui-icons)"

# Official Atlas Academy Gold ClassIcon IDs (mirrors atlasacademy/apps ClassIcon.tsx)
CLASS_ICON_IDS: dict[str, int] = {
    "all": 1001,
    "saber": 1,
    "archer": 2,
    "lancer": 3,
    "rider": 4,
    "caster": 5,
    "assassin": 6,
    "berserker": 7,
    "extra": 1002,
    "shielder": 8,
    "ruler": 9,
    "alterEgo": 10,
    "avenger": 11,
    "moonCancer": 23,
    "foreigner": 25,
    "pretender": 28,
    "beast": 33,
    "beastEresh": 33,
    "unBeastOlgaMarie": 40,
}


def is_valid_png(path: Path) -> bool:
    if not path.is_file() or path.stat().st_size < 64:
        return False
    try:
        with path.open("rb") as f:
            return f.read(8) == b"\x89PNG\r\n\x1a\n"
    except OSError:
        return False


def download_png(urls: list[str], dest: Path, retries: int = 4) -> tuple[bool, str]:
    if is_valid_png(dest):
        return True, "cached"
    dest.parent.mkdir(parents=True, exist_ok=True)
    last_err = "no urls"
    for attempt in range(retries):
        for url in urls:
            try:
                req = urllib.request.Request(url, headers={"User-Agent": UA})
                with urllib.request.urlopen(req, timeout=20) as resp:
                    data = resp.read()
                if len(data) < 64 or data[:8] != b"\x89PNG\r\n\x1a\n":
                    last_err = f"invalid png ({len(data)}B) {url}"
                    continue
                tmp = dest.with_suffix(".tmp")
                tmp.write_bytes(data)
                tmp.replace(dest)
                return True, "downloaded"
            except (urllib.error.URLError, TimeoutError, OSError) as exc:
                last_err = f"{exc} ({url})"
        time.sleep(0.4 * (attempt + 1))
    return False, last_err


def load_servants_json() -> list[dict]:
    if CACHE_JSON.is_file() and CACHE_JSON.stat().st_size > 1_000_000:
        return json.loads(CACHE_JSON.read_text(encoding="utf-8"))
    CACHE_JSON.parent.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(URL_CN_SERVANTS, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=60) as resp:
        raw = resp.read()
    CACHE_JSON.write_bytes(raw)
    return json.loads(raw.decode("utf-8"))


def collect_tasks(servants: list[dict], categories: set[str]) -> list[tuple[str, list[str], Path]]:
    tasks: list[tuple[str, list[str], Path]] = []

    # 1. Official Gold Class Icons
    if "classes" in categories:
        cls_dir = OUT_ROOT / "classes"
        for key, cid in CLASS_ICON_IDS.items():
            urls = [
                f"https://static.atlasacademy.io/JP/ClassIcons/class3_{cid}.png",
                f"https://static.atlasacademy.io/CN/ClassIcons/class3_{cid}.png",
            ]
            tasks.append((f"class:{key}", urls, cls_dir / f"{key}.png"))

    # 2. Official Enhancement Material Icons
    if "materials" in categories:
        mat_dir = OUT_ROOT / "materials"
        seen_items: dict[int, str] = {}
        for s in servants:
            if s.get("type") not in ("normal", "heroine"):
                continue
            for field in ("ascensionMaterials", "skillMaterials"):
                for stage in (s.get(field) or {}).values():
                    for ent in stage.get("items") or []:
                        it = ent.get("item") or {}
                        iid = int(it.get("id") or 0)
                        icon = str(it.get("icon") or "").strip()
                        if iid > 0 and icon and iid not in seen_items:
                            seen_items[iid] = icon
        for iid, icon_url in sorted(seen_items.items()):
            fallback_jp = f"https://static.atlasacademy.io/JP/Items/{iid}.png"
            urls = [icon_url] if icon_url == fallback_jp else [icon_url, fallback_jp]
            tasks.append((f"mat:{iid}", urls, mat_dir / f"{iid}.png"))

    # 3. Official Servant 128x128 Face Icons
    if "servants" in categories:
        svt_dir = OUT_ROOT / "servants"
        seen_cids: set[int] = set()
        for s in servants:
            if s.get("type") not in ("normal", "heroine"):
                continue
            cid = int(s.get("collectionNo") or 0)
            sid = int(s.get("id") or 0)
            if cid <= 0 or cid in seen_cids:
                continue
            seen_cids.add(cid)
            dest = svt_dir / f"{cid}.png"

            # Reuse already downloaded local Atlas face if present
            local_face = LOCAL_SERVANTS_DIR / str(cid) / "face_atlas_asc0.png"
            if not is_valid_png(dest) and is_valid_png(local_face):
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(local_face, dest)

            asc_faces = (s.get("extraAssets") or {}).get("faces", {}).get("ascension") or {}
            urls: list[str] = []
            for k in ("1", "2", "3", "4"):
                u = asc_faces.get(k)
                if isinstance(u, str) and u.startswith("http"):
                    urls.append(u)
                    break
            if sid > 0:
                cn_u = f"https://static.atlasacademy.io/CN/Faces/f_{sid}0.png"
                jp_u = f"https://static.atlasacademy.io/JP/Faces/f_{sid}0.png"
                if cn_u not in urls:
                    urls.append(cn_u)
                if jp_u not in urls:
                    urls.append(jp_u)
            tasks.append((f"svt:{cid}", urls, dest))

    return tasks


def main() -> int:
    parser = argparse.ArgumentParser(description="Sync official FGO UI icons from Atlas Academy")
    parser.add_argument(
        "--only",
        choices=["classes", "materials", "servants"],
        action="append",
        help="Restrict sync to specific categories (default: all three)",
    )
    parser.add_argument("--workers", type=int, default=8, help="Concurrent download threads")
    args = parser.parse_args()
    cats = set(args.only) if args.only else {"classes", "materials", "servants"}

    servants = load_servants_json()
    tasks = collect_tasks(servants, cats)
    print(f"Syncing {len(tasks)} official FGO icons ({', '.join(sorted(cats))}) -> {OUT_ROOT}")

    cached = 0
    downloaded = 0
    failed: list[tuple[str, str]] = []

    with ThreadPoolExecutor(max_workers=max(1, args.workers)) as pool:
        futs = {pool.submit(download_png, urls, dest): tag for tag, urls, dest in tasks}
        for idx, fut in enumerate(as_completed(futs), 1):
            tag = futs[fut]
            ok, msg = fut.result()
            if ok:
                if msg == "cached":
                    cached += 1
                else:
                    downloaded += 1
            else:
                failed.append((tag, msg))
            if idx % 100 == 0 or idx == len(tasks):
                print(
                    f"  [{idx}/{len(tasks)}] downloaded={downloaded} cached={cached} failed={len(failed)}",
                    flush=True,
                )

    if failed:
        print("Failed items:", file=sys.stderr)
        for tag, msg in failed[:20]:
            print(f"  - {tag}: {msg}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
