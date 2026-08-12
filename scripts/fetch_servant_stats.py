#!/usr/bin/env python3
"""拉取从者数值（ATK/HP、卡组、NP、技能名与效果摘要）。

用法::

    python scripts/fetch_servant_stats.py --collection 355
    python scripts/fetch_servant_stats.py --id 704300
    python scripts/fetch_servant_stats.py --all --rarity 5   # 较慢，全量 5★
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.parse
import urllib.request
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

OUT = _ROOT / "data" / "servants"
UA = "fgo_autoplay/1.0"


def http_json(url: str, timeout: int = 90) -> object:
    """GET JSON；大文件失败时用 curl 回退（避免 IncompleteRead）。"""
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except Exception as e:
        # 回退 curl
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


# Atlas command-card type id → color name
_CARD_ID_TO_COLOR = {
    "1": "arts",
    "2": "buster",
    "3": "quick",
    "4": "extra",
    1: "arts",
    2: "buster",
    3: "quick",
    4: "extra",
    "arts": "arts",
    "buster": "buster",
    "quick": "quick",
    "extra": "extra",
}


def _normalize_card_color(raw) -> str:
    if raw is None:
        return "unknown"
    if raw in _CARD_ID_TO_COLOR:
        return _CARD_ID_TO_COLOR[raw]
    key = str(raw).strip().lower()
    return _CARD_ID_TO_COLOR.get(key, key if key in ("arts", "buster", "quick", "extra") else "unknown")


def _normalize_cards(cards) -> list[str]:
    return [_normalize_card_color(c) for c in (cards or [])]


def _normalize_hits_distribution(hd) -> dict:
    """Keep raw keys and add buster/arts/quick/extra aliases."""
    if not isinstance(hd, dict):
        return {}
    out = dict(hd)
    alias_num_to_name = {"1": "arts", "2": "buster", "3": "quick", "4": "extra"}
    for num, name in alias_num_to_name.items():
        if num in out and name not in out:
            out[name] = out[num]
        if name in out and num not in out:
            out[num] = out[name]
    return out


def _sval_sample(svals, level: int = 10) -> dict | None:
    """Pick svals entry for skill level (1-based); default level 10."""
    if not isinstance(svals, list) or not svals:
        return None
    idx = max(0, min(len(svals) - 1, int(level) - 1))
    raw = svals[idx]
    if not isinstance(raw, dict):
        return None
    # Keep only common numeric fields to limit file size
    keys = (
        "Rate",
        "Value",
        "Value2",
        "Turn",
        "Count",
        "Correction",
        "Target",
        "UseRate",
        "ShowState",
    )
    return {k: raw[k] for k in keys if k in raw}


def _summarize_functions(functions, *, skill_level: int = 10, limit: int = 8) -> list[dict]:
    """Compact function list: funcType + buff types + sval at skill level(s).

    存全部 1..10 级 sval（sval_lv1..sval_lv10），支持练度不足用户的
    技能等级缩放解析；单技能缺失多级时以已有级别为准。
    """
    out: list[dict] = []
    for fn in (functions or [])[:limit]:
        if not isinstance(fn, dict):
            continue
        buffs_raw = fn.get("buffs") or []
        buffs = []
        for b in buffs_raw[:3]:
            if not isinstance(b, dict):
                continue
            buffs.append(
                {
                    "type": b.get("type"),
                    "name": b.get("name"),
                    # short detail only
                    "detail": ((b.get("detail") or "")[:120] or None),
                }
            )
            if buffs[-1]["detail"] is None:
                buffs[-1].pop("detail", None)
        entry = {
            "funcType": fn.get("funcType"),
            "funcTargetType": fn.get("funcTargetType"),
        }
        if buffs:
            entry["buffs"] = buffs
        # 存全部 1..10 级 sval，供练度不足用户按技能等级精确解析
        for lv in range(1, 11):
            sample = _sval_sample(fn.get("svals"), level=lv)
            if sample:
                entry[f"sval_lv{lv}"] = sample
        out.append(entry)
    return out


def _extract_np_growth(np: dict) -> list | None:
    """NP damage multipliers by NP level (1..5).

    Prefer ``npGrowth`` when present; otherwise read ``damageNp*`` function
    ``svals[*].Value`` (Atlas permille, e.g. 4500 → 450%).
    """
    growth = np.get("npGrowth")
    if isinstance(growth, list) and growth:
        return growth
    for fn in np.get("functions") or []:
        ftype = str(fn.get("funcType") or "")
        if not ftype.startswith("damageNp"):
            continue
        svals = fn.get("svals") or []
        if not svals:
            continue
        vals = []
        for sv in svals[:5]:
            if isinstance(sv, dict) and sv.get("Value") is not None:
                vals.append(sv.get("Value"))
            else:
                vals.append(None)
        if any(v is not None for v in vals):
            return vals
    return None


def _extract_traits(svt: dict) -> list[str]:
    """Normalize Atlas ``traits`` / individuality to a list of name strings."""
    out: list[str] = []
    raw = svt.get("traits")
    if raw is None:
        raw = svt.get("individuality")
    if not isinstance(raw, list):
        return out
    for t in raw:
        if isinstance(t, dict):
            name = t.get("name") or t.get("id")
            if name is not None:
                out.append(str(name))
        elif t is not None:
            out.append(str(t))
    return out


def _infer_np_attack_type(np: dict) -> str | None:
    """attackType from field or effectFlags (attackEnemyAll / attackEnemyOne / support)."""
    at = np.get("attackType")
    if at:
        return str(at)
    flags = np.get("effectFlags") or []
    flag_set = {str(f).lower() for f in flags}
    if "attackenemyall" in flag_set or "attack_enemy_all" in flag_set:
        return "aoe"
    if "attackenemyone" in flag_set or "attack_enemy_one" in flag_set:
        return "st"
    if "support" in flag_set:
        return "support"
    # Fallback: damage function target
    for fn in np.get("functions") or []:
        ft = str(fn.get("funcType") or "")
        if not ft.startswith("damageNp") and not ft.startswith("damage"):
            continue
        tgt = str(fn.get("funcTargetType") or "").lower()
        if "all" in tgt:
            return "aoe"
        if "one" in tgt or tgt == "enemy":
            return "st"
    return None


def _summarize_class_passive(passives) -> list[dict]:
    """classPassive with compact functions → permanent self effects when present."""
    out: list[dict] = []
    for p in passives or []:
        if not isinstance(p, dict):
            continue
        entry: dict = {
            "name": p.get("name"),
            "detail": (p.get("detail") or "")[:200],
        }
        funcs = _summarize_functions(p.get("functions"), skill_level=10, limit=6)
        if funcs:
            entry["functions"] = funcs
            # Permanent effects: Turn often -1; keep Value + buff type for loader
            permanent: list[dict] = []
            for fn in funcs:
                buffs = fn.get("buffs") or []
                sval = fn.get("sval_lv10") or {}
                for b in buffs:
                    permanent.append(
                        {
                            "funcType": fn.get("funcType"),
                            "buffType": b.get("type"),
                            "buffName": b.get("name"),
                            "value": sval.get("Value"),
                            "target": fn.get("funcTargetType") or "self",
                        }
                    )
            if permanent:
                entry["permanentEffects"] = permanent
        out.append(entry)
    return out


def summarize_servant(svt: dict) -> dict:
    """精简 nice servant → 本地战斗用字段。"""
    cards = svt.get("cards") or []
    cards_normalized = _normalize_cards(cards)

    hd_raw = svt.get("hitsDistribution") or {}
    # Prefer structured hits; fall back to sparse named keys
    if not isinstance(hd_raw, dict) or not hd_raw:
        hits = {
            "buster": svt.get("busterHits") or (svt.get("hitsBase") or {}).get("buster"),
            "arts": svt.get("artsHits") or (svt.get("hitsBase") or {}).get("arts"),
            "quick": svt.get("quickHits") or (svt.get("hitsBase") or {}).get("quick"),
            "extra": svt.get("extraHits") or (svt.get("hitsBase") or {}).get("extra"),
        }
        hd = {k: v for k, v in hits.items() if v is not None}
    else:
        hd = _normalize_hits_distribution(hd_raw)

    skills = []
    for sk in svt.get("skills") or []:
        entry = {
            "id": sk.get("id"),
            "num": sk.get("num"),
            "name": sk.get("name"),
            "detail": (sk.get("detail") or "")[:300],
            # Always include coolDown (list per skill level 1..10)
            "coolDown": sk.get("coolDown") or [],
        }
        # Always include compact functions (funcType, buff types, sval_lv10 Value/Turn/Count)
        funcs = _summarize_functions(sk.get("functions"), skill_level=10)
        entry["functions"] = funcs
        skills.append(entry)

    nps = []
    for np in svt.get("noblePhantasms") or []:
        np_growth = _extract_np_growth(np)
        effect_flags = np.get("effectFlags")
        attack_type = _infer_np_attack_type(np)
        entry = {
            "id": np.get("id"),
            "name": np.get("name"),
            "card": np.get("card"),
            "cardNormalized": _normalize_card_color(np.get("card")),
            "rank": np.get("rank"),
            "detail": (np.get("detail") or "")[:400],
            "npGain": np.get("npGain"),
            "hitsDistribution": np.get("hitsDistribution") or np.get("npDistribution"),
            "npDistribution": np.get("npDistribution"),
        }
        # npGrowth: multipliers by NP level (permille when from damageNp svals)
        if np_growth is not None:
            entry["npGrowth"] = np_growth
        if effect_flags is not None:
            entry["effectFlags"] = effect_flags
        if attack_type is not None:
            entry["attackType"] = attack_type
        # Compact damage / state function samples for OC / SE (keep small)
        dmg_funcs = []
        for fn in np.get("functions") or []:
            ftype = str(fn.get("funcType") or "")
            if not ftype.startswith("damageNp") and ftype not in (
                "subState",
                "addState",
                "addStateShort",
                "gainNp",
                "chargeNp",
            ):
                continue
            sample = {
                "funcType": ftype,
                "funcTargetType": fn.get("funcTargetType"),
            }
            buffs_raw = fn.get("buffs") or []
            if buffs_raw:
                sample["buffs"] = [
                    {"type": b.get("type"), "name": b.get("name")}
                    for b in buffs_raw[:3]
                    if isinstance(b, dict)
                ]
            # NP1 / NP5 samples
            svals = fn.get("svals") or []
            if svals:
                sample["sval_np1"] = _sval_sample(svals, 1)
                sample["sval_np5"] = _sval_sample(svals, 5)
            # OC2 sample if present (svals2[0])
            s2 = fn.get("svals2")
            if isinstance(s2, list) and s2 and isinstance(s2[0], dict):
                sample["sval_oc2_np1"] = _sval_sample(s2, 1)
            dmg_funcs.append(sample)
            if len(dmg_funcs) >= 6:
                break
        if dmg_funcs:
            entry["functions"] = dmg_funcs
        nps.append(entry)

    traits = _extract_traits(svt)

    return {
        "id": svt.get("id"),
        "collectionNo": svt.get("collectionNo"),
        "name": svt.get("name"),
        "className": svt.get("className"),
        "rarity": svt.get("rarity"),
        "attribute": svt.get("attribute"),
        "atkBase": svt.get("atkBase"),
        "atkMax": svt.get("atkMax"),
        "hpBase": svt.get("hpBase"),
        "hpMax": svt.get("hpMax"),
        "cards": cards,
        "cardsNormalized": cards_normalized,
        "hitsDistribution": hd,
        "starAbsorb": svt.get("starAbsorb"),
        "starGen": svt.get("starGen"),
        "instantDeathChance": svt.get("instantDeathChance"),
        # npGain 可能在顶层或 noblePhantasms[0].npGain
        "npGain": svt.get("npGain")
        or ((svt.get("noblePhantasms") or [{}])[0].get("npGain") if svt.get("noblePhantasms") else None),
        "cardDetails": svt.get("cardDetails"),
        "traits": traits,
        "skills": skills,
        "noblePhantasms": nps,
        "classPassive": _summarize_class_passive(svt.get("classPassive")),
    }


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--region", default="JP")
    p.add_argument("--collection", type=int)
    p.add_argument("--id", type=int, dest="svt_id")
    p.add_argument("--all", action="store_true")
    p.add_argument("--rarity", type=int, nargs="*")
    p.add_argument("--lang", default="en", choices=("en", "jp"))
    p.add_argument("--limit", type=int, default=0)
    args = p.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    region = args.region.upper()

    servants: list[dict] = []
    if args.svt_id:
        url = f"https://api.atlasacademy.io/nice/{region}/servant/{args.svt_id}?lang={args.lang}"
        servants = [http_json(url)]  # type: ignore
    elif args.collection:
        # search 接口偶发 403：先用 basic_svt 解析 collectionNo → id
        basic = http_json(
            f"https://api.atlasacademy.io/export/{region}/basic_svt.json", timeout=180
        )
        sid = None
        if isinstance(basic, list):
            for s in basic:
                if (
                    int(s.get("collectionNo") or 0) == args.collection
                    and s.get("type") in ("normal", "heroine")
                ):
                    sid = int(s["id"])
                    break
        if not sid:
            print(f"collectionNo={args.collection} 未找到")
            return 1
        url = f"https://api.atlasacademy.io/nice/{region}/servant/{sid}?lang={args.lang}"
        servants = [http_json(url)]  # type: ignore
    elif args.all:
        url = f"https://api.atlasacademy.io/export/{region}/nice_servant_lore.json"
        print("下载全量 nice_servant_lore（较大）...")
        # 用 basic + 按需 nice 太慢；用 export nice_servant
        url = f"https://api.atlasacademy.io/export/{region}/nice_servant.json"
        data = http_json(url, timeout=300)
        servants = data if isinstance(data, list) else []
        if args.rarity:
            want = set(args.rarity)
            servants = [s for s in servants if int(s.get("rarity") or 0) in want]
        if args.limit:
            servants = servants[: args.limit]
    else:
        p.error("需要 --collection / --id / --all")

    # Merge into existing index when fetching a subset (not --all)
    by_file: dict[str, dict] = {}
    index_path = OUT / "index.json"
    if index_path.is_file() and not args.all:
        try:
            prev = json.loads(index_path.read_text(encoding="utf-8"))
            for s in prev.get("servants") or []:
                key = str(s.get("file") or "")
                if key:
                    by_file[key] = s
        except (json.JSONDecodeError, OSError):
            pass

    batch_index: list[dict] = []
    for svt in servants:
        if not isinstance(svt, dict):
            continue
        summary = summarize_servant(svt)
        col = summary.get("collectionNo") or 0
        sid = summary.get("id") or 0
        name = f"{int(col):03d}_{sid}.json" if col else f"id_{sid}.json"
        path = OUT / name
        path.write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
        entry = {
            "file": name,
            "collectionNo": col,
            "id": sid,
            "name": summary.get("name"),
            "className": summary.get("className"),
            "rarity": summary.get("rarity"),
            "atkMax": summary.get("atkMax"),
            "hpMax": summary.get("hpMax"),
        }
        batch_index.append(entry)
        by_file[name] = entry
        print(
            f"OK {name} {summary.get('name')} "
            f"ATK {summary.get('atkBase')}-{summary.get('atkMax')} "
            f"class={summary.get('className')}"
        )

    if args.all:
        index = batch_index
    else:
        index = sorted(
            by_file.values(),
            key=lambda s: (int(s.get("collectionNo") or 0), int(s.get("id") or 0)),
        )

    (OUT / "index.json").write_text(
        json.dumps({"count": len(index), "servants": index}, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    print(f"本批 {len(batch_index)} 名，索引共 {len(index)} 名 -> {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
