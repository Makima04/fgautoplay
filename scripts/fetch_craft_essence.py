#!/usr/bin/env python3
"""Fetch Craft Essence (equip) data from Atlas Academy nice API.

Usage::

    python scripts/fetch_craft_essence.py --id 9400340
    python scripts/fetch_craft_essence.py --search kaleidoscope
    python scripts/fetch_craft_essence.py --collection 34

Saves compact JSON under ``data/ce/{collectionNo}_{slug}.json``.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import urllib.parse
import urllib.request
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

OUT = _ROOT / "data" / "ce"
UA = "fgo_autoplay/1.0"


def http_json(url: str, timeout: int = 90) -> object:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except Exception as e:
        import subprocess
        import tempfile

        with tempfile.NamedTemporaryFile(suffix=".json", delete=False) as tmp:
            path = tmp.name
        try:
            subprocess.check_call(
                ["curl", "-fsSL", "--retry", "3", "-o", path, url],
                timeout=timeout,
            )
            return json.loads(Path(path).read_text(encoding="utf-8"))
        except Exception:
            raise e
        finally:
            Path(path).unlink(missing_ok=True)


def _slugify(name: str) -> str:
    s = re.sub(r"[^a-zA-Z0-9]+", "_", (name or "").strip().lower()).strip("_")
    return s or "ce"


def _sval_sample(svals, level: int = 1) -> dict | None:
    if not isinstance(svals, list) or not svals:
        return None
    idx = max(0, min(len(svals) - 1, int(level) - 1))
    raw = svals[idx]
    if not isinstance(raw, dict):
        return None
    keys = ("Rate", "Value", "Value2", "Turn", "Count", "Correction", "Target")
    return {k: raw[k] for k in keys if k in raw}


def _summarize_functions(functions, *, skill_level: int = 1, limit: int = 8) -> list[dict]:
    out: list[dict] = []
    for fn in (functions or [])[:limit]:
        if not isinstance(fn, dict):
            continue
        buffs_raw = fn.get("buffs") or []
        buffs = []
        for b in buffs_raw[:3]:
            if not isinstance(b, dict):
                continue
            entry_b = {"type": b.get("type"), "name": b.get("name")}
            detail = (b.get("detail") or "")[:120]
            if detail:
                entry_b["detail"] = detail
            buffs.append(entry_b)
        entry: dict = {
            "funcType": fn.get("funcType"),
            "funcTargetType": fn.get("funcTargetType"),
        }
        if buffs:
            entry["buffs"] = buffs
        sample = _sval_sample(fn.get("svals"), level=skill_level)
        if sample:
            entry["sval_lv1"] = sample
            entry["sval_lv10"] = sample  # CE skills often single-level
        out.append(entry)
    return out


def _effects_for_skill(sk: dict) -> list[dict]:
    try:
        from core.battle.sim.atlas_funcs import effects_from_skill_dict

        return effects_from_skill_dict(sk, skill_level=1)
    except Exception:
        return []


def _starting_np(effects: list[dict]) -> float:
    total = 0.0
    for e in effects:
        if str(e.get("type") or "").lower() in ("np_charge", "np", "charge"):
            total += float(e.get("value") or 0)
    return total


def summarize_ce(equip: dict) -> dict:
    """Compact nice equip → local CE JSON."""
    skills_raw = equip.get("skills") or []
    # priority 1 = base, higher / condLimitCount>=4 = MLB
    base_skill = None
    mlb_skill = None
    for sk in skills_raw:
        if not isinstance(sk, dict):
            continue
        prio = int(sk.get("priority") or 1)
        cond = int(sk.get("condLimitCount") or 0)
        if cond >= 4 or prio >= 2:
            mlb_skill = sk
        if prio <= 1 and cond == 0:
            base_skill = sk
        elif base_skill is None:
            base_skill = sk
    if base_skill is None and skills_raw:
        base_skill = skills_raw[0]
    if mlb_skill is None and len(skills_raw) > 1:
        mlb_skill = skills_raw[-1]
    if mlb_skill is None:
        mlb_skill = base_skill

    effects = _effects_for_skill(base_skill or {})
    effects_mlb = _effects_for_skill(mlb_skill or {})

    skill_summary = []
    for sk in skills_raw:
        if not isinstance(sk, dict):
            continue
        entry = {
            "id": sk.get("id"),
            "name": sk.get("name"),
            "priority": sk.get("priority"),
            "condLimitCount": sk.get("condLimitCount"),
            "detail": (sk.get("detail") or "")[:300],
        }
        funcs = _summarize_functions(sk.get("functions"), skill_level=1)
        if funcs:
            entry["functions"] = funcs
        skill_summary.append(entry)

    return {
        "id": equip.get("id"),
        "collectionNo": equip.get("collectionNo"),
        "name": equip.get("name"),
        "rarity": equip.get("rarity"),
        "cost": equip.get("cost"),
        "lvMax": equip.get("lvMax"),
        "atkBase": equip.get("atkBase"),
        "atkMax": equip.get("atkMax"),
        "hpBase": equip.get("hpBase"),
        "hpMax": equip.get("hpMax"),
        "starting_np": _starting_np(effects),
        "starting_np_mlb": _starting_np(effects_mlb),
        "effects": effects,
        "effects_mlb": effects_mlb,
        "skills": skill_summary,
    }


def main() -> int:
    p = argparse.ArgumentParser(description="Fetch Atlas nice CE (equip)")
    p.add_argument("--region", default="JP")
    p.add_argument("--id", type=int, dest="ce_id", help="Atlas equip id")
    p.add_argument("--collection", type=int, help="collectionNo")
    p.add_argument("--search", type=str, help="name search")
    p.add_argument("--lang", default="en", choices=("en", "jp"))
    p.add_argument(
        "--out-name",
        type=str,
        default=None,
        help="optional filename override (without path)",
    )
    args = p.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    region = args.region.upper()

    equip: dict | None = None
    if args.ce_id:
        url = (
            f"https://api.atlasacademy.io/nice/{region}/equip/"
            f"{args.ce_id}?lang={args.lang}"
        )
        equip = http_json(url)  # type: ignore[assignment]
    elif args.search:
        q = urllib.parse.quote(args.search)
        url = (
            f"https://api.atlasacademy.io/nice/{region}/equip/search"
            f"?name={q}&lang={args.lang}"
        )
        found = http_json(url)
        if not isinstance(found, list) or not found:
            print(f"No CE found for search={args.search!r}")
            return 1
        # Prefer exact-ish name match, else first
        pick = found[0]
        key = args.search.strip().lower()
        for x in found:
            if str(x.get("name") or "").lower() == key:
                pick = x
                break
        eid = int(pick["id"])
        url = (
            f"https://api.atlasacademy.io/nice/{region}/equip/{eid}?lang={args.lang}"
        )
        equip = http_json(url)  # type: ignore[assignment]
    elif args.collection is not None:
        # search export basic or nice search by collectionNo via basic list
        url = (
            f"https://api.atlasacademy.io/export/{region}/basic_equip.json"
        )
        print("loading basic_equip index...")
        basic = http_json(url, timeout=180)
        eid = None
        if isinstance(basic, list):
            for e in basic:
                if int(e.get("collectionNo") or -1) == args.collection:
                    eid = int(e["id"])
                    break
        if not eid:
            print(f"collectionNo={args.collection} not found")
            return 1
        url = (
            f"https://api.atlasacademy.io/nice/{region}/equip/{eid}?lang={args.lang}"
        )
        equip = http_json(url)  # type: ignore[assignment]
    else:
        p.error("Need --id / --search / --collection")

    if not isinstance(equip, dict):
        print("Invalid CE payload")
        return 1

    summary = summarize_ce(equip)
    col = int(summary.get("collectionNo") or 0)
    slug = _slugify(str(summary.get("name") or "ce"))
    if args.out_name:
        fname = args.out_name if args.out_name.endswith(".json") else f"{args.out_name}.json"
    else:
        fname = f"{col}_{slug}.json" if col else f"id_{summary.get('id')}.json"
    path = OUT / fname
    path.write_text(json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"Wrote {path}")
    print(
        f"  {summary.get('name')} id={summary.get('id')} col={col} "
        f"atkMax={summary.get('atkMax')} NP={summary.get('starting_np')}/"
        f"{summary.get('starting_np_mlb')} MLB"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
