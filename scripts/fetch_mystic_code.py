#!/usr/bin/env python3
"""Fetch Mystic Code data from Atlas Academy nice API.

Usage::

    python scripts/fetch_mystic_code.py --id 20
    python scripts/fetch_mystic_code.py --name "Chaldea Combat Uniform"

Saves compact JSON under ``data/mystic_codes/{id}_{slug}.json``.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import urllib.request
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

OUT = _ROOT / "data" / "mystic_codes"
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
    # Drop common "mystic_code" / "mystic code" prefix noise
    s = re.sub(r"^mystic_?code_?", "", s).strip("_")
    return s or "mc"


def _sval_sample(svals, level: int = 10) -> dict | None:
    if not isinstance(svals, list) or not svals:
        return None
    idx = max(0, min(len(svals) - 1, int(level) - 1))
    raw = svals[idx]
    if not isinstance(raw, dict):
        return None
    keys = ("Rate", "Value", "Value2", "Turn", "Count", "Correction", "Target")
    return {k: raw[k] for k in keys if k in raw}


def _summarize_functions(functions, *, skill_level: int = 10, limit: int = 8) -> list[dict]:
    out: list[dict] = []
    for fn in (functions or [])[:limit]:
        if not isinstance(fn, dict):
            continue
        buffs = []
        for b in (fn.get("buffs") or [])[:3]:
            if not isinstance(b, dict):
                continue
            entry_b: dict = {"type": b.get("type"), "name": b.get("name")}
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
            entry["sval_lv10"] = sample
        out.append(entry)
    return out


def _clean_effects(effects: list[dict]) -> list[dict]:
    cleaned: list[dict] = []
    for e in effects:
        d = dict(e)
        ch = d.get("chance")
        if ch is not None:
            try:
                c = float(ch)
                if c > 1.0:
                    c = min(1.0, c / 1000.0 if c > 10 else c)
                d["chance"] = max(0.0, min(1.0, c))
            except (TypeError, ValueError):
                d["chance"] = 1.0
        if d.get("times") is not None:
            try:
                if int(d["times"]) < 0:
                    d.pop("times", None)
            except (TypeError, ValueError):
                d.pop("times", None)
        cleaned.append(d)
    return cleaned


def summarize_mc(mc: dict, *, skill_level: int = 10) -> dict:
    skills_out = []
    for i, sk in enumerate(mc.get("skills") or []):
        if not isinstance(sk, dict):
            continue
        effects: list[dict] = []
        try:
            from core.battle.sim.atlas_funcs import effects_from_skill_dict

            effects = _clean_effects(
                effects_from_skill_dict(sk, skill_level=skill_level)
            )
        except Exception:
            effects = []
        funcs = _summarize_functions(sk.get("functions"), skill_level=skill_level)
        entry = {
            "id": sk.get("id"),
            "num": sk.get("num", i),
            "name": sk.get("name"),
            "detail": (sk.get("detail") or "")[:300],
            "coolDown": sk.get("coolDown"),
            "effects": effects,
        }
        if funcs:
            entry["functions"] = funcs
        skills_out.append(entry)

    return {
        "id": mc.get("id"),
        "name": mc.get("name"),
        "shortName": mc.get("shortName"),
        "detail": (mc.get("detail") or "")[:400],
        "maxLv": mc.get("maxLv"),
        "skills": skills_out,
    }


def main() -> int:
    p = argparse.ArgumentParser(description="Fetch Atlas nice Mystic Code")
    p.add_argument("--region", default="JP")
    p.add_argument("--id", type=int, dest="mc_id", help="MC id (e.g. 20)")
    p.add_argument("--name", type=str, help="substring match against export list")
    p.add_argument("--lang", default="en", choices=("en", "jp"))
    p.add_argument("--skill-level", type=int, default=10)
    args = p.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    region = args.region.upper()

    mc: dict | None = None
    if args.mc_id:
        url = (
            f"https://api.atlasacademy.io/nice/{region}/MC/"
            f"{args.mc_id}?lang={args.lang}"
        )
        mc = http_json(url)  # type: ignore[assignment]
    elif args.name:
        export_url = f"https://api.atlasacademy.io/export/{region}/nice_mystic_code.json"
        print("loading nice_mystic_code export...")
        data = http_json(export_url, timeout=120)
        key = args.name.strip().lower()
        pick = None
        if isinstance(data, list):
            for x in data:
                name = str(x.get("name") or "").lower()
                short = str(x.get("shortName") or "").lower()
                if key in name or key in short:
                    pick = x
                    # prefer English-ish if lang=en and we re-fetch
                    break
        if pick is None:
            print(f"No MC matching name={args.name!r}")
            return 1
        mid = int(pick["id"])
        # Re-fetch with lang for English names when possible
        url = f"https://api.atlasacademy.io/nice/{region}/MC/{mid}?lang={args.lang}"
        try:
            mc = http_json(url)  # type: ignore[assignment]
        except Exception:
            mc = pick
    else:
        p.error("Need --id or --name")

    if not isinstance(mc, dict):
        print("Invalid MC payload")
        return 1

    summary = summarize_mc(mc, skill_level=args.skill_level)
    mid = int(summary.get("id") or 0)
    slug = _slugify(str(summary.get("shortName") or summary.get("name") or "mc"))
    path = OUT / f"{mid}_{slug}.json"
    path.write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"Wrote {path}")
    print(f"  {summary.get('name')} id={mid} skills={len(summary.get('skills') or [])}")
    for sk in summary.get("skills") or []:
        print(f"    - {sk.get('name')}: effects={len(sk.get('effects') or [])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
