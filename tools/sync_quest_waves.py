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


CLASS_NAME_TO_ID: dict[str, int] = {
    "shielder": 0,
    "saber": 1,
    "archer": 2,
    "lancer": 3,
    "rider": 4,
    "caster": 5,
    "grandcaster": 5,
    "assassin": 6,
    "berserker": 7,
    "ruler": 8,
    "avenger": 9,
    "alterego": 10,
    "mooncancer": 11,
    "foreigner": 12,
    "pretender": 13,
    "beast": 14,
    "unbeast": 15,
    "beasti": 20,
    "beastilost": 20,
    "beast1": 20,
    "beastii": 21,
    "beast2": 21,
    "beastiii": 22,
    "beastiiir": 22,
    "beastiiil": 22,
    "beast3": 22,
    "beastiv": 23,
    "beast4": 23,
}


def map_class_name(raw: str | None) -> int | None:
    if not raw:
        return None
    norm = "".join(ch for ch in raw.lower() if ch.isalnum())
    if norm in CLASS_NAME_TO_ID:
        return CLASS_NAME_TO_ID[norm]
    if norm.startswith("beastiii"):
        return 22
    if norm.startswith("beastii"):
        return 21
    if norm.startswith("beasti"):
        return 20
    if norm.startswith("beastiv"):
        return 23
    if "beast" in norm:
        return 14
    return None


ATTR_NAME_TO_ID: dict[str, int] = {
    "sky": 1,
    "attributesky": 1,
    "earth": 2,
    "attributeearth": 2,
    "human": 3,
    "man": 3,
    "attributehuman": 3,
    "star": 4,
    "attributestar": 4,
    "beast": 5,
    "attributebeast": 5,
}

TRAIT_NAME_TO_BIT: dict[str, int] = {
    "divine": 1 << 0,
    "humanoid": 1 << 1,
    "dragon": 1 << 2,
    "riding": 1 << 3,
    "demonic": 1 << 4,
    "gendermale": 1 << 5,
    "male": 1 << 5,
    "genderfemale": 1 << 6,
    "female": 1 << 6,
    "king": 1 << 7,
    "threattohumanity": 1 << 8,
    "servant": 1 << 9,
    "undead": 1 << 10,
    "wildbeast": 1 << 11,
    "roman": 1 << 12,
    "arthur": 1 << 13,
    "fae": 1 << 14,
    "fairy": 1 << 14,
    "mechanical": 1 << 15,
    "attributesky": 1 << 16,
    "attributeearth": 1 << 17,
    "attributehuman": 1 << 18,
    "alignmentlawful": 1 << 19,
    "alignmentchaotic": 1 << 20,
    "alignmentevil": 1 << 21,
    "giant": 1 << 22,
    "supergiant": 1 << 22,
    "weaktoenuma": 1 << 23,
    "weaktoenumaelish": 1 << 23,
}


def extract_attr_and_traits(enemy: dict) -> tuple[int, int]:
    svt = enemy.get("svt") if isinstance(enemy.get("svt"), dict) else {}
    attr = 0
    raw_attr = svt.get("attribute") or enemy.get("attribute")
    if isinstance(raw_attr, str):
        attr = ATTR_NAME_TO_ID.get("".join(ch for ch in raw_attr.lower() if ch.isalnum()), 0)

    mask = 0
    for src in (enemy.get("traits") or [], svt.get("traits") or []):
        for t in src:
            tname = t.get("name") if isinstance(t, dict) else (t if isinstance(t, str) else "")
            if not tname:
                continue
            norm = "".join(ch for ch in tname.lower() if ch.isalnum())
            if attr == 0 and norm in ATTR_NAME_TO_ID:
                attr = ATTR_NAME_TO_ID[norm]
            bit = TRAIT_NAME_TO_BIT.get(norm)
            if bit:
                mask |= bit
    if attr == 1:
        mask |= 1 << 16
    elif attr == 2:
        mask |= 1 << 17
    elif attr == 3:
        mask |= 1 << 18
    return attr, mask


def extract_enemy_skill_flags(enemy_bars: list[dict]) -> dict[str, bool]:
    can_invul = False
    can_evade = False
    can_charge_np = False
    can_clear_buffs = False
    for en in enemy_bars:
        sks = en.get("skills") if isinstance(en.get("skills"), dict) else {}
        skill_objs = [sks.get(f"skill{i}") for i in (1, 2, 3)]
        skill_objs.extend(en.get("classPassive") or [])
        for sk in skill_objs:
            if not isinstance(sk, dict):
                continue
            for fn in sk.get("functions") or []:
                ftype = str(fn.get("funcType") or "")
                ftarget = str(fn.get("funcTargetType") or "")
                if ftype == "hastenNpturn":
                    can_charge_np = True
                if ftype == "subState" and "enemy" in ftarget.lower():
                    can_clear_buffs = True
                for b in fn.get("buffs") or []:
                    btype = str(b.get("type") or "")
                    if btype in ("invincible", "specialInvincible"):
                        can_invul = True
                    elif btype == "avoidance":
                        can_evade = True
    return {
        "can_invul": can_invul,
        "can_evade": can_evade,
        "can_charge_np": can_charge_np,
        "can_clear_buffs": can_clear_buffs,
    }


def parse_stages(stages: list[dict]) -> tuple[list[int], list[dict], int | None]:
    """Return (enemy_counts_per_wave, structured_waves_list, dominant_enemy_class_id).

    Properly collapses Atlas Academy `enemyScript.shift` break-bar chains into single
    enemies with exact `bar_hps`, `atk`, `charge_turn`, `class_id`, `attribute`, `traits`,
    and objective enemy skill capability flags.
    """
    counts: list[int] = []
    waves: list[dict] = []
    class_hp_weights: dict[int, int] = {}
    for idx, st in enumerate(stages, start=1):
        raw_enemies = st.get("enemies") or []
        by_npc_id: dict[int, dict] = {}
        shifted_ids: set[int] = set()
        for e in raw_enemies:
            nid = e.get("npcId")
            if isinstance(nid, int) and nid not in by_npc_id:
                by_npc_id[nid] = e
            script = e.get("enemyScript") if isinstance(e.get("enemyScript"), dict) else {}
            shift = script.get("shift")
            if isinstance(shift, list):
                for sid in shift:
                    if isinstance(sid, int):
                        shifted_ids.add(sid)

        # Only the main `enemy` deck spawns on the field (first `enemyFieldPosCount` by deckId,
        # the rest are in-wave reinforcements). `call`/`change`/`transform`/`skillShift`/`aiNpc`
        # decks are scripted summons and must not be counted as regular wave enemies.
        root_enemies = [
            e
            for e in raw_enemies
            if not (isinstance(e.get("npcId"), int) and e.get("npcId") in shifted_ids)
            and str(e.get("deck") or "enemy") in ("enemy", "shift")
        ]
        root_enemies.sort(key=lambda e: int(e.get("deckId") or 0))

        structured_enemies: list[dict] = []
        for e in root_enemies:
            hp1 = int(e.get("hp", 0))
            if hp1 <= 0:
                continue
            script = e.get("enemyScript") if isinstance(e.get("enemyScript"), dict) else {}
            shift = script.get("shift") if isinstance(script.get("shift"), list) else []
            bar_objs = [e]
            bar_hps = [hp1]
            for sid in shift:
                if isinstance(sid, int) and sid in by_npc_id:
                    b_obj = by_npc_id[sid]
                    b_hp = int(b_obj.get("hp", 0))
                    if b_hp > 0:
                        bar_objs.append(b_obj)
                        bar_hps.append(b_hp)

            svt = e.get("svt") if isinstance(e.get("svt"), dict) else {}
            cname = svt.get("className") or e.get("className")
            cid = map_class_name(cname) or 0
            total_hp = sum(bar_hps)
            if cid > 0:
                class_hp_weights[cid] = class_hp_weights.get(cid, 0) + total_hp

            attr, traits = extract_attr_and_traits(e)
            charge_turn = e.get("chargeTurn") or svt.get("chargeTurn") or 4
            atk = int(e.get("atk") or 0)
            flags = extract_enemy_skill_flags(bar_objs)

            entry = {
                "name": str(e.get("name") or svt.get("name") or ""),
                "class_id": cid,
                "attribute": attr,
                "traits": traits,
                "bar_hps": bar_hps,
                "atk": atk,
                "charge_turn": int(charge_turn),
            }
            for fk, fv in flags.items():
                if fv:
                    entry[fk] = True
            structured_enemies.append(entry)

        hps = sorted([en["bar_hps"][0] for en in structured_enemies], reverse=True)
        cnt = len(structured_enemies)
        counts.append(cnt)
        top3 = (hps[:3] + [0, 0, 0])[:3]
        waves.append(
            {
                "stage": int(st.get("stage", st.get("wave", idx))),
                "field_pos_count": int(st.get("enemyFieldPosCount") or 3),
                "enemy_count": cnt,
                "max_hp": hps[0] if hps else 0,
                "enemy_hp": top3,
                "enemies": structured_enemies,
                "estimated": False,
            }
        )
    dominant_class = (
        max(class_hp_weights.items(), key=lambda kv: kv[1])[0]
        if class_hp_weights
        else None
    )
    return counts, waves, dominant_class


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
        phase_waves: dict[str, list[dict]] = {}
        best_waves: list[dict] | None = None
        best_class: int | None = None
        best_max_hp = -1
        for ph in q.get("phases") or [1]:
            stages = results.get((qi, int(ph)))
            if not stages:
                continue
            counts, waves, dom_cls = parse_stages(stages)
            if not counts:
                continue
            phase_enemy_counts[str(ph)] = counts
            phase_waves[str(ph)] = waves
            if all(c <= 1 for c in counts):
                single_phases += 1
            peak_hp = max(
                (sum(en["bar_hps"]) for w in waves for en in w.get("enemies", [])),
                default=0,
            )
            if peak_hp >= best_max_hp:
                best_max_hp = peak_hp
                best_waves = waves
                if dom_cls is not None:
                    best_class = dom_cls

        if phase_enemy_counts:
            q["phase_enemy_counts"] = phase_enemy_counts
            q["phase_waves"] = phase_waves
            synced_quests += 1
        if best_waves:
            q["total_waves"] = len(best_waves)
            q["waves"] = best_waves
        if best_class is not None:
            q["enemy_class"] = best_class

    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return len(quests), synced_quests, single_phases


EXTERNAL_DIR = ROOT / "data" / "quests" / "external"
CHALDEA_TEAMS = ROOT / "tools" / ".cache" / "chaldea_teams" / "teams.jsonl"


def fetch_phase_hash(quest_id: int, phase: int, enemy_hash: str | None, timeout: float = 20.0) -> dict | None:
    """Fetch a quest phase pinned to a specific enemy version (`?hash=`), JP first then CN."""
    q = f"?hash={enemy_hash}" if enemy_hash else ""
    for region in ("JP", "CN"):
        url = f"https://api.atlasacademy.io/nice/{region}/quest/{quest_id}/{phase}{q}"
        req = urllib.request.Request(url, headers={"User-Agent": "fgo-autoplay-sync/1.0"})
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            if isinstance(data.get("stages"), list) and data["stages"]:
                data["_region"] = region
                return data
        except (urllib.error.HTTPError, urllib.error.URLError, TimeoutError, json.JSONDecodeError):
            continue
    return None


def sync_chaldea_quests(workers: int) -> int:
    """Fetch enemy waves for every distinct (questId, phase, enemyHash) referenced by cached
    Chaldea teams into `data/quests/external/chaldea_quests.json` (resumable)."""
    keys: set[tuple[int, int, str]] = set()
    for line in CHALDEA_TEAMS.read_text(encoding="utf-8").splitlines():
        if line.strip():
            r = json.loads(line)
            keys.add((int(r["quest_id"]), int(r["phase"]), str(r.get("enemy_hash") or "")))
    EXTERNAL_DIR.mkdir(parents=True, exist_ok=True)
    out_path = EXTERNAL_DIR / "chaldea_quests.json"
    out: dict[str, dict] = json.loads(out_path.read_text(encoding="utf-8")) if out_path.exists() else {}
    todo = [k for k in sorted(keys) if f"{k[0]}/{k[1]}/{k[2]}" not in out]
    print(f"{len(keys)} distinct quest phases, {len(todo)} to fetch", flush=True)
    done = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex:
        fut_map = {ex.submit(fetch_phase_hash, q, p, h or None): (q, p, h) for q, p, h in todo}
        for fut in concurrent.futures.as_completed(fut_map):
            q, p, h = fut_map[fut]
            data = fut.result()
            done += 1
            if not data:
                continue
            _, waves, dom = parse_stages(data["stages"])
            out[f"{q}/{p}/{h}"] = {
                "quest_id": q,
                "phase": p,
                "enemy_hash": h,
                "name": data.get("name", ""),
                "region": data.get("_region"),
                "hash_matched": (not h) or data.get("enemyHash") == h,
                "enemy_class": dom,
                "waves": waves,
            }
            if done % 100 == 0:
                out_path.write_text(json.dumps(out, ensure_ascii=False) + "\n", encoding="utf-8")
                print(f"  {done}/{len(todo)}", flush=True)
    out_path.write_text(json.dumps(out, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"DONE: {len(out)} quest phases -> {out_path.relative_to(ROOT)}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--war", nargs="*", type=int, help="Optional war_id list to sync")
    parser.add_argument("--workers", type=int, default=16)
    parser.add_argument(
        "--chaldea",
        action="store_true",
        help="sync enemy waves for quests referenced by tools/.cache/chaldea_teams/teams.jsonl",
    )
    args = parser.parse_args()
    if args.chaldea:
        return sync_chaldea_quests(min(args.workers, 8))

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
