#!/usr/bin/env python3
"""Sync real per-phase wave enemy counts & HP from Atlas Academy API into data/quests/main/*.json.

Usage:
    .venv/bin/python tools/sync_quest_waves.py                 # sync all chapters
    .venv/bin/python tools/sync_quest_waves.py --war 106 107   # sync specific war_ids
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAIN_DIR = ROOT / "data" / "quests" / "main"


def fetch_phase(quest_id: int, phase: int, timeout: float = 12.0) -> list[dict] | None:
    """Fetch stage list for (quest_id, phase) from Atlas Academy (JP primary, CN fallback)."""
    for region in ("JP", "CN"):
        url = f"https://api.atlasacademy.io/nice/{region}/quest/{quest_id}/{phase}"
        req = urllib.request.Request(url, headers={"User-Agent": "fgo-autoplay-sync/1.0"})
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            stages = data.get("stages")
            if isinstance(stages, list) and len(stages) > 0:
                return stages
        except (urllib.error.HTTPError, urllib.error.URLError, TimeoutError, json.JSONDecodeError):
            continue
    return None


def parse_stages(stages: list[dict]) -> tuple[list[int], list[dict]]:
    """Return (enemy_counts_per_wave, structured_waves_list)."""
    counts: list[int] = []
    waves: list[dict] = []
    for idx, st in enumerate(stages, start=1):
        enemies = st.get("enemies") or []
        hps = sorted([int(e.get("hp", 0)) for e in enemies if int(e.get("hp", 0)) > 0], reverse=True)
        cnt = len(enemies)
        counts.append(cnt)
        top3 = (hps[:3] + [0, 0, 0])[:3]
        waves.append(
            {
                "stage": int(st.get("stage", idx)),
                "enemy_count": cnt,
                "max_hp": hps[0] if hps else 0,
                "enemy_hp": top3,
                "estimated": False,
            }
        )
    return counts, waves


def sync_chapter(path: Path, workers: int = 12) -> tuple[int, int, int]:
    """Update a single chapter JSON in place. Returns (total_quests, synced_quests, single_enemy_phases)."""
    data = json.loads(path.read_text(encoding="utf-8"))
    quests = data.get("quests", [])
    tasks: list[tuple[int, int, int]] = []
    for qi, q in enumerate(quests):
        qid = int(q["quest_id"])
        for ph in q.get("phases") or [1]:
            tasks.append((qi, qid, int(ph)))

    results: dict[tuple[int, int], list[dict] | None] = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex:
        fut_map = {ex.submit(fetch_phase, qid, ph): (qi, ph) for qi, qid, ph in tasks}
        for fut in concurrent.futures.as_completed(fut_map):
            key = fut_map[fut]
            try:
                results[key] = fut.result()
            except Exception:
                results[key] = None

    synced_quests = 0
    single_phases = 0
    for qi, q in enumerate(quests):
        phase_enemy_counts: dict[str, list[int]] = {}
        best_waves: list[dict] | None = None
        best_max_hp = -1
        for ph in q.get("phases") or [1]:
            stages = results.get((qi, int(ph)))
            if not stages:
                continue
            counts, waves = parse_stages(stages)
            if not counts:
                continue
            phase_enemy_counts[str(ph)] = counts
            if all(c <= 1 for c in counts):
                single_phases += 1
            peak_hp = max((w["max_hp"] for w in waves), default=0)
            if peak_hp >= best_max_hp:
                best_max_hp = peak_hp
                best_waves = waves

        if phase_enemy_counts:
            q["phase_enemy_counts"] = phase_enemy_counts
            synced_quests += 1
        if best_waves:
            q["total_waves"] = len(best_waves)
            q["waves"] = best_waves

    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return len(quests), synced_quests, single_phases


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--war", nargs="*", type=int, help="Optional war_id list to sync")
    parser.add_argument("--workers", type=int, default=16)
    args = parser.parse_args()

    files = sorted(p for p in MAIN_DIR.glob("*.json") if p.name != "index.json")
    if args.war:
        wanted = set(args.war)
        files = [p for p in files if json.loads(p.read_text(encoding="utf-8")).get("war_id") in wanted]

    total_q = 0
    total_synced = 0
    total_single = 0
    for p in files:
        nq, ns, nsingle = sync_chapter(p, workers=args.workers)
        total_q += nq
        total_synced += ns
        total_single += nsingle
        print(f"{p.name}: synced {ns}/{nq} quests ({nsingle} single-enemy phases)", flush=True)

    print(f"TOTAL: synced {total_synced}/{total_q} quests, {total_single} single-enemy battle phases")
    return 0


if __name__ == "__main__":
    sys.exit(main())
