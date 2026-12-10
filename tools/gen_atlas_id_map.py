#!/usr/bin/env python3
"""Generate `data/atlas/id_map_cn.json`: Atlas internal ids -> our collectionNo-keyed DBs.

External battle scripts (Chaldea Laplace teams) reference servants/CEs by Atlas internal ids
(`svtId=100100`, `ceId=9400340`) while our Rust DBs (`skill_effects.rs`, `ce_data.rs`) are keyed
by `collectionNo`. We also need per-level ATK growth curves to reproduce a team's exact ATK
(`lv`, `atkFou`, `ceLv`) in `BattleSimEnv`.

Usage: python3 tools/gen_atlas_id_map.py
"""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CACHE = ROOT / "tools" / ".cache"
OUT = ROOT / "data" / "atlas" / "id_map_cn.json"


def main() -> None:
    svts = json.loads((CACHE / "nice_servant_cn.json").read_text(encoding="utf-8"))
    ces = json.loads((CACHE / "nice_equip_cn.json").read_text(encoding="utf-8"))
    out = {"servants": {}, "ces": {}}
    for s in svts:
        if not s.get("collectionNo"):
            continue
        out["servants"][str(s["id"])] = {
            "no": s["collectionNo"],
            "lv_max": s.get("lvMax", 90),
            "atk_growth": s.get("atkGrowth") or [],
        }
    for e in ces:
        if not e.get("collectionNo"):
            continue
        out["ces"][str(e["id"])] = {
            "no": e["collectionNo"],
            "lv_max": e.get("lvMax", 1),
            "atk_growth": e.get("atkGrowth") or [],
        }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(out, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
    print(f"wrote {OUT.relative_to(ROOT)}: {len(out['servants'])} servants, {len(out['ces'])} CEs "
          f"({OUT.stat().st_size // 1024} KiB)")


if __name__ == "__main__":
    main()
