#!/usr/bin/env python3
"""Generate CN Servant enhancement material database (`data/enhance_materials_cn.json`)
from Atlas Academy static CN JSON export (`tools/.cache/nice_servant_cn.json`).

Exports for each playable servant:
- `id` (collectionNo), `name`, `rarity`, `natural_max_level` (no grails)
- `ascensions`: 4 ascension stages (0->1 .. 3->4) with QP and item requirements
- `skills`: 8 skill upgrade stages (Lv.1->2 .. Lv.8->9; never Lv.9->10 to prevent Lore consumption)
- Per-item `pure_prism_buyable` flag and `unit_pure_prisms` cost (bronze=1, silver=2, gold=3).
"""

from __future__ import annotations

import json
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CACHE_PATH = ROOT / "tools" / ".cache" / "nice_servant_cn.json"
SHOP_CACHE_PATH = ROOT / "tools" / ".cache" / "nice_shop_cn.json"
OUT_JSON = ROOT / "data" / "enhance_materials_cn.json"
URL_CN = "https://api.atlasacademy.io/export/CN/nice_servant.json"
URL_SHOP_CN = "https://api.atlasacademy.io/export/CN/nice_shop.json"
PURE_PRISM_ITEM_ID = 46


def fetch_json_cached(url: str, cache_path: Path, min_size: int) -> list[dict]:
    if cache_path.is_file() and cache_path.stat().st_size >= min_size:
        return json.loads(cache_path.read_text(encoding="utf-8"))
    cache_path.parent.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(url, headers={"User-Agent": "fgo_autoplay/1.0"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        raw = resp.read()
    cache_path.write_bytes(raw)
    return json.loads(raw.decode("utf-8"))


def fetch_servants() -> list[dict]:
    return fetch_json_cached(URL_CN, CACHE_PATH, 1_000_000)


def fetch_pure_prism_prices() -> dict[int, int]:
    """Build exact `{item_id: unit_pure_prisms}` map from official CN `nice_shop.json`."""
    shops = fetch_json_cached(URL_SHOP_CN, SHOP_CACHE_PATH, 100_000)
    prices: dict[int, int] = {}
    for sh in shops:
        cost = sh.get("cost") or {}
        cost_item = cost.get("item") or {}
        if int(cost_item.get("id") or 0) != PURE_PRISM_ITEM_ID:
            continue
        amount = int(cost.get("amount") or 0)
        if amount <= 0:
            continue
        for tid in sh.get("targetIds") or []:
            item_id = int(tid or 0)
            if item_id > 0:
                prices[item_id] = amount
    return prices


def pure_prism_meta(item: dict, shop_prices: dict[int, int]) -> tuple[bool, int]:
    """Return `(pure_prism_buyable, unit_pure_prisms)` using official CN Pure Prism shop data.

    In FGO CN `纯净棱镜兑换` (`nice_shop.json`, `cost.item.id == 46`, 97 items total):
    - 6001..=6207: class skill gems (辉石=1, 魔石=2, 秘石=3) -> buyable
    - 6501..=6998: standard ascension/skill materials (bronze=1, silver=2, gold=3) -> buyable
    - 7001..=7107: class pieces/monuments (银棋=1, 金像=2) -> buyable
    - 6999 (传承结晶) and 94xxxxxx event-exclusive welfare ascension mats -> NOT buyable
    """
    item_id = int(item.get("id") or 0)
    if item_id in shop_prices:
        return (True, shop_prices[item_id])
    return (False, 0)


def parse_stage(stage: dict | None, shop_prices: dict[int, int]) -> dict:
    if not isinstance(stage, dict):
        return {"qp": 0, "items": []}
    qp = int(stage.get("qp") or 0)
    parsed_items = []
    for entry in stage.get("items") or []:
        it = entry.get("item") or {}
        item_id = int(it.get("id") or 0)
        name = str(it.get("name") or "").strip()
        amount = int(entry.get("amount") or 0)
        if item_id <= 0 or amount <= 0 or not name:
            continue
        buyable, unit_prisms = pure_prism_meta(it, shop_prices)
        parsed_items.append(
            {
                "id": item_id,
                "name": name,
                "amount": amount,
                "pure_prism_buyable": buyable,
                "unit_pure_prisms": unit_prisms,
            }
        )
    return {"qp": qp, "items": parsed_items}


CLASS_CN_FILTER_MAP = {
    "saber": "剑士",
    "archer": "弓兵",
    "lancer": "枪兵",
    "rider": "骑兵",
    "caster": "魔术师",
    "assassin": "暗匿者",
    "berserker": "狂战士",
    "shielder": "盾兵",
    "ruler": "裁定者",
    "avenger": "复仇者",
    "moonCancer": "月之癌",
    "alterEgo": "他人格",
    "foreigner": "降临者",
    "pretender": "身披角色者",
    "beast": "兽",
    "beastEresh": "兽",
    "unBeastOlgaMarie": "兽",
}


def main() -> int:
    servants = fetch_servants()
    shop_prices = fetch_pure_prism_prices()
    print(f"Loaded {len(shop_prices)} Pure Prism shop entries from CN nice_shop.json")
    records = []
    seen: set[int] = set()

    for s in servants:
        cid = int(s.get("collectionNo") or 0)
        if cid <= 0 or cid in seen:
            continue
        if s.get("type") not in ("normal", "heroine"):
            continue
        seen.add(cid)

        rarity = int(s.get("rarity") or 1)
        lv_max = int(s.get("lvMax") or {1: 60, 2: 65, 3: 70, 4: 80, 5: 90}.get(rarity, 80))
        class_name = str(s.get("className") or "").strip()
        class_cn = CLASS_CN_FILTER_MAP.get(class_name, "")
        asc_raw = s.get("ascensionMaterials") or {}
        skill_raw = s.get("skillMaterials") or {}

        # 4 ascension stages: "0" (Asc 0->1), "1" (1->2), "2" (2->3), "3" (3->4)
        ascensions = [parse_stage(asc_raw.get(str(i)), shop_prices) for i in range(4)]
        # 8 skill stages: "1" (Lv.1->2) .. "8" (Lv.8->9). Stage "9" (Lv.9->10, Lore) excluded.
        skills = [parse_stage(skill_raw.get(str(i)), shop_prices) for i in range(1, 9)]

        records.append(
            {
                "id": cid,
                "name": str(s.get("name") or f"#{cid}").strip(),
                "class_name": class_name,
                "class_cn": class_cn,
                "rarity": rarity,
                "natural_max_level": lv_max,
                "ascensions": ascensions,
                "skills": skills,
            }
        )

    records.sort(key=lambda r: r["id"])
    OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
    OUT_JSON.write_text(
        json.dumps({"servants": records}, ensure_ascii=False, separators=(",", ":")),
        encoding="utf-8",
    )
    print(f"Wrote {len(records)} servants -> {OUT_JSON} ({OUT_JSON.stat().st_size / 1024:.1f} KB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
