#!/usr/bin/env python3
"""Pull community-uploaded Chaldea Laplace battle teams via the PUBLIC read-only endpoint.

Endpoint (no auth, same one the open-source Chaldea app uses for "teams by quest"):
    GET https://api.chaldea.center/api/v1/teams/?questId=<id>&phase=<p>&limit=200&offset=<n>
    GET https://api.chaldea.center/api/v1/teams/?ver=2&limit=200&offset=<n>       (full dump)

Politeness: <= 1 request / second, local cache, resumable. Never calls auth-only endpoints
(`/teams/ranking`, `/teams/voted`) and never uploads anything.

Output: `tools/.cache/chaldea_teams/teams.jsonl` — one raw record per line:
    {"id", "ver", "quest_id", "phase", "enemy_hash", "up", "down", "data"}
where `data` is the original `G` + base64url(gzip(BattleShareData json)) payload.

Usage:
    python3 tools/sync_chaldea_teams.py --all                 # full resumable dump
    python3 tools/sync_chaldea_teams.py --quest 94099812 --phase 1
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CACHE_DIR = ROOT / "tools" / ".cache" / "chaldea_teams"
OUT = CACHE_DIR / "teams.jsonl"
STATE = CACHE_DIR / "state.json"
API = "https://api.chaldea.center/api/v1/teams/"
UA = "fgo-autoplay-research/1.0 (+offline simulator benchmark; read-only)"
KEEP = ("id", "ver", "quest_id", "phase", "enemy_hash", "up", "down", "data")


def get(query: str, timeout: float = 30.0, retries: int = 4) -> dict:
    url = f"{API}?{query}"
    for attempt in range(retries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as exc:
            wait = 2.0 * (attempt + 1)
            print(f"  retry {attempt + 1}/{retries} after {exc!r} (sleep {wait}s)", flush=True)
            time.sleep(wait)
    raise RuntimeError(f"failed: {url}")


def load_existing_ids() -> set[int]:
    ids: set[int] = set()
    if OUT.exists():
        for line in OUT.read_text(encoding="utf-8").splitlines():
            if line.strip():
                ids.add(int(json.loads(line)["id"]))
    return ids


def append(records: list[dict], seen: set[int]) -> int:
    n = 0
    with OUT.open("a", encoding="utf-8") as fh:
        for r in records:
            rid = int(r["id"])
            if rid in seen or not isinstance(r.get("data"), str):
                continue
            seen.add(rid)
            fh.write(json.dumps({k: r.get(k) for k in KEEP}, ensure_ascii=False) + "\n")
            n += 1
    return n


def pull(base_query: str, state_key: str, page: int, delay: float) -> None:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    state = json.loads(STATE.read_text()) if STATE.exists() else {}
    offset = int(state.get(state_key, 0))
    seen = load_existing_ids()
    total = None
    while True:
        d = get(f"{base_query}&limit={page}&offset={offset}")
        total = d.get("total", total)
        rows = d.get("data") or []
        added = append(rows, seen)
        offset += len(rows)
        state[state_key] = offset
        STATE.write_text(json.dumps(state))
        print(f"offset {offset}/{total}: +{added} (cache {len(seen)})", flush=True)
        if not rows or (total is not None and offset >= total):
            break
        time.sleep(delay)
    print(f"DONE {state_key}: cached {len(seen)} unique teams -> {OUT.relative_to(ROOT)}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--all", action="store_true", help="full resumable dump (ver=2)")
    ap.add_argument("--quest", type=int)
    ap.add_argument("--phase", type=int)
    ap.add_argument("--page", type=int, default=200)
    ap.add_argument("--delay", type=float, default=1.0)
    args = ap.parse_args()
    if args.all:
        pull("ver=2&sort=id", "all_v2", args.page, args.delay)
    elif args.quest:
        q = f"questId={args.quest}" + (f"&phase={args.phase}" if args.phase else "")
        pull(q, f"quest_{args.quest}_{args.phase or 0}", args.page, args.delay)
    else:
        ap.error("pass --all or --quest")
    return 0


if __name__ == "__main__":
    sys.exit(main())
