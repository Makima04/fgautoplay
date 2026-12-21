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


GRAND_DIR = ROOT / "data" / "quests" / "grand"
NICE_WAR_CN_CACHE = ROOT / "tools" / ".cache" / "nice_war_cn.json"


def _summarize_functions(funcs: list[dict] | None) -> list[dict]:
    out: list[dict] = []
    for fn in funcs or []:
        if not isinstance(fn, dict):
            continue
        buffs = []
        for b in fn.get("buffs") or []:
            if not isinstance(b, dict):
                continue
            buffs.append(
                {
                    "id": b.get("id"),
                    "type": b.get("type"),
                    "name": b.get("name", ""),
                    "detail": b.get("detail", ""),
                }
            )
        svals = fn.get("svals") or []
        val0 = svals[0] if svals and isinstance(svals[0], dict) else {}
        compact_val = {
            k: val0[k]
            for k in ("Value", "Value2", "Rate", "Turn", "Count", "Correction", "Target")
            if k in val0
        }
        entry: dict = {
            "func_type": fn.get("funcType", ""),
            "target": fn.get("funcTargetType", ""),
            "popup": fn.get("funcPopupText", ""),
        }
        if compact_val:
            entry["val"] = compact_val
        if buffs:
            entry["buffs"] = buffs
        out.append(entry)
    return out


def _summarize_skill(sk: dict | None, slot: int | None = None) -> dict | None:
    if not isinstance(sk, dict):
        return None
    d: dict = {
        "id": sk.get("id"),
        "name": sk.get("name", ""),
        "detail": sk.get("detail", ""),
    }
    if slot is not None:
        d["slot"] = slot
    funcs = _summarize_functions(sk.get("functions"))
    if funcs:
        d["functions"] = funcs
    return d


def _extract_enemy_buffs_and_kit(bar_objs: list[dict]) -> dict:
    """Extract passives, active skills, NP, trait names, and per-bar passives for a Boss/enemy."""
    e0 = bar_objs[0]
    svt = e0.get("svt") if isinstance(e0.get("svt"), dict) else {}

    trait_names: list[str] = []
    seen_traits: set[str] = set()
    for src in (e0.get("traits") or [], svt.get("traits") or []):
        for t in src:
            tname = t.get("name") if isinstance(t, dict) else (t if isinstance(t, str) else "")
            if tname and tname not in seen_traits:
                seen_traits.add(tname)
                trait_names.append(tname)

    def collect_passives(en: dict) -> list[dict]:
        res: list[dict] = []
        seen_ids: set[int] = set()
        for key in ("classPassive", "extraPassive"):
            for sk in en.get(key) or []:
                s = _summarize_skill(sk)
                if s and (s["id"] not in seen_ids):
                    if isinstance(s["id"], int):
                        seen_ids.add(s["id"])
                    res.append(s)
        script = en.get("enemyScript") if isinstance(en.get("enemyScript"), dict) else {}
        for sk in script.get("passive") or []:
            s = _summarize_skill(sk)
            if s and (s["id"] not in seen_ids):
                if isinstance(s["id"], int):
                    seen_ids.add(s["id"])
                res.append(s)
        return res

    passives = collect_passives(e0)
    bar_passives: list[dict] = []
    if len(bar_objs) > 1:
        for bi, b_obj in enumerate(bar_objs, start=1):
            bp = collect_passives(b_obj)
            if bp:
                bar_passives.append({"bar": bi, "hp": int(b_obj.get("hp", 0)), "passives": bp})

    skills: list[dict] = []
    sks = e0.get("skills") if isinstance(e0.get("skills"), dict) else {}
    for slot in (1, 2, 3):
        s = _summarize_skill(sks.get(f"skill{slot}"), slot=slot)
        if s:
            skills.append(s)

    np_obj = e0.get("noblePhantasm") if isinstance(e0.get("noblePhantasm"), dict) else None
    if not np_obj and isinstance(svt.get("noblePhantasms"), list) and svt["noblePhantasms"]:
        np_obj = svt["noblePhantasms"][0]
    noble_phantasm = None
    if isinstance(np_obj, dict):
        noble_phantasm = {
            "id": np_obj.get("id"),
            "name": np_obj.get("name", ""),
            "card": np_obj.get("card", ""),
            "detail": np_obj.get("detail", ""),
            "functions": _summarize_functions(np_obj.get("functions")),
        }

    ai_skills: list[dict] = []
    seen_ai: set[int] = set()
    for b_obj in bar_objs:
        ai = b_obj.get("ai")
        acts = ai.get("acts") if isinstance(ai, dict) else []
        for act in acts or []:
            if not isinstance(act, dict):
                continue
            sk = act.get("skill")
            if isinstance(sk, dict):
                s = _summarize_skill(sk)
                if s and s["id"] not in seen_ai:
                    if isinstance(s["id"], int):
                        seen_ai.add(s["id"])
                    if act.get("cond"):
                        s["ai_cond"] = act.get("cond")
                    ai_skills.append(s)

    out: dict = {}
    if trait_names:
        out["trait_names"] = trait_names
    if passives:
        out["passives"] = passives
    if bar_passives:
        out["bar_passives"] = bar_passives
    if skills:
        out["skills"] = skills
    if ai_skills:
        out["ai_skills"] = ai_skills
    if noble_phantasm:
        out["noble_phantasm"] = noble_phantasm
        # Generic physics translation from Atlas Academy NP functions.
        np_funcs = noble_phantasm.get("functions") or []
        dmg_idx: int | None = None
        for idx, fn in enumerate(np_funcs):
            ft = str(fn.get("func_type") or "")
            if ft.startswith("damageNp"):
                dmg_idx = idx
                if str(fn.get("target") or "") in ("enemyAll", "ptAll"):
                    out["np_is_aoe"] = True
                break
        if dmg_idx is not None:
            for fn in np_funcs[:dmg_idx]:
                if str(fn.get("func_type") or "") == "subState":
                    out["np_pre_buff_clear"] = True
                    break
    return out


def parse_grand_stages(stages: list[dict]) -> tuple[list[int], list[dict], int | None]:
    """Parse Grand Duel stages with full Boss passives, skills, NP, AI triggers, and stage effects."""
    counts, waves, dominant_class = parse_stages(stages)
    for st, wave in zip(stages, waves):
        stage_effects: list[dict] = []
        for eff in st.get("effects") or []:
            s = _summarize_skill(eff)
            if s:
                stage_effects.append(s)
        for fai in st.get("fieldAis") or []:
            if not isinstance(fai, dict):
                continue
            for act in fai.get("acts") or []:
                if isinstance(act, dict) and isinstance(act.get("skill"), dict):
                    s = _summarize_skill(act["skill"])
                    if s:
                        stage_effects.append(s)
        if stage_effects:
            wave["stage_effects"] = stage_effects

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
        root_enemies = [
            e
            for e in raw_enemies
            if not (isinstance(e.get("npcId"), int) and e.get("npcId") in shifted_ids)
            and str(e.get("deck") or "enemy") in ("enemy", "shift")
            and int(e.get("hp", 0)) > 0
        ]
        root_enemies.sort(key=lambda e: int(e.get("deckId") or 0))

        for e, en_out in zip(root_enemies, wave.get("enemies") or []):
            script = e.get("enemyScript") if isinstance(e.get("enemyScript"), dict) else {}
            shift = script.get("shift") if isinstance(script.get("shift"), list) else []
            bar_objs = [e]
            for sid in shift:
                if isinstance(sid, int) and sid in by_npc_id and int(by_npc_id[sid].get("hp", 0)) > 0:
                    bar_objs.append(by_npc_id[sid])
            en_out.update(_extract_enemy_buffs_and_kit(bar_objs))

    return counts, waves, dominant_class


def fetch_grand_phase(quest_id: int, phase: int, timeout: float = 15.0) -> dict | None:
    """Fetch full quest phase JSON for Grand Duel (JP primary since CN often lacks enemy dumps)."""
    for region in ("JP", "CN"):
        url = f"https://api.atlasacademy.io/nice/{region}/quest/{quest_id}/{phase}"
        req = urllib.request.Request(url, headers={"User-Agent": "fgo-autoplay-sync/1.0"})
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                data = json.loads(resp.read().decode("utf-8"))
            stages = data.get("stages")
            if isinstance(stages, list) and any(st.get("enemies") for st in stages):
                data["_region"] = region
                return data
        except (urllib.error.HTTPError, urllib.error.URLError, TimeoutError, json.JSONDecodeError):
            continue
    return None


def load_cn_wars(refresh: bool = False) -> list[dict]:
    if refresh or not NICE_WAR_CN_CACHE.exists():
        url = "https://api.atlasacademy.io/export/CN/nice_war.json"
        req = urllib.request.Request(url, headers={"User-Agent": "fgo-autoplay-sync/1.0"})
        try:
            with urllib.request.urlopen(req, timeout=30.0) as resp:
                raw = resp.read()
            wars = json.loads(raw.decode("utf-8"))
            NICE_WAR_CN_CACHE.parent.mkdir(parents=True, exist_ok=True)
            NICE_WAR_CN_CACHE.write_bytes(raw)
            print(f"Refreshed {NICE_WAR_CN_CACHE.relative_to(ROOT)} ({len(wars)} wars)", flush=True)
            return wars
        except Exception as exc:
            print(f"Warn: failed to refresh nice_war.json ({exc}); using cache", flush=True)
    return json.loads(NICE_WAR_CN_CACHE.read_text(encoding="utf-8"))


def sync_grand_duels(workers: int, wanted_wars: set[int] | None = None, refresh_wars: bool = True) -> int:
    """Sync all Grand Duel (`冠位戴冠战`) quests, bosses, HP bars, skills, and buffs into data/quests/grand/."""
    wars = load_cn_wars(refresh=refresh_wars)
    grand_wars = []
    for w in wars:
        txt = f"{w.get('name', '')} {w.get('longName', '')}"
        if "戴冠" not in txt:
            continue
        wid = int(w["id"])
        if wanted_wars and wid not in wanted_wars:
            continue
        all_qs = [q for sp in w.get("spots") or [] for q in sp.get("quests") or []]
        if all_qs:
            grand_wars.append((w, all_qs))

    GRAND_DIR.mkdir(parents=True, exist_ok=True)
    index_entries: list[dict] = []
    total_quests = 0
    total_synced = 0

    for w, raw_quests in grand_wars:
        wid = int(w["id"])
        long_name = str(w.get("longName") or w.get("name") or f"war_{wid}").replace("\n", " ").strip()
        slug = "".join(ch if (ch.isalnum() or "\u4e00" <= ch <= "\u9fff") else "_" for ch in long_name).strip("_")
        tasks: list[tuple[int, int, int]] = []
        for qi, q in enumerate(raw_quests):
            qid = int(q["id"])
            for ph in q.get("phases") or [1]:
                tasks.append((qi, qid, int(ph)))

        results: dict[tuple[int, int], dict | None] = {}
        with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex:
            fut_map = {ex.submit(fetch_grand_phase, qid, ph): (qi, ph) for qi, qid, ph in tasks}
            for fut in concurrent.futures.as_completed(fut_map):
                key = fut_map[fut]
                try:
                    results[key] = fut.result()
                except Exception:
                    results[key] = None

        out_quests: list[dict] = []
        boss_names: list[str] = []
        seen_bosses: set[str] = set()
        synced_here = 0

        for qi, q in enumerate(raw_quests):
            qid = int(q["id"])
            phases = [int(p) for p in (q.get("phases") or [1])]
            phase_waves: dict[str, list[dict]] = {}
            best_waves: list[dict] | None = None
            best_class: int | None = None
            best_max_hp = -1
            region_used = None

            for ph in phases:
                pdata = results.get((qi, ph))
                if not pdata:
                    continue
                region_used = region_used or pdata.get("_region")
                counts, waves, dom_cls = parse_grand_stages(pdata["stages"])
                if not counts:
                    continue
                phase_waves[str(ph)] = waves
                peak_hp = max(
                    (sum(en["bar_hps"]) for wv in waves for en in wv.get("enemies", [])),
                    default=0,
                )
                if peak_hp >= best_max_hp:
                    best_max_hp = peak_hp
                    best_waves = waves
                    if dom_cls is not None:
                        best_class = dom_cls
                for wv in waves:
                    for en in wv.get("enemies", []):
                        nm = en.get("name", "")
                        if nm and nm not in seen_bosses and sum(en.get("bar_hps") or []) >= 100_000:
                            seen_bosses.add(nm)
                            boss_names.append(nm)

            entry = {
                "quest_id": qid,
                "name": str(q.get("name") or ""),
                "type": str(q.get("type") or ""),
                "recommend_lv": str(q.get("recommendLv") or ""),
                "ap": int(q.get("consume") or 0),
                "phases": phases,
                "region": region_used,
            }
            if best_class is not None:
                entry["enemy_class"] = best_class
            if best_waves:
                entry["total_waves"] = len(best_waves)
                entry["waves"] = best_waves
                synced_here += 1
            if len(phase_waves) > 1:
                entry["phase_waves"] = phase_waves
            out_quests.append(entry)

        out_path = GRAND_DIR / f"{wid}_{slug}.json"
        # Preserve curated enemy physics fields across re-syncs (e.g. start_np_max, break_triggers).
        curated_keys = (
            "start_np_max",
            "np_is_aoe",
            "np_pre_buff_clear",
            "t1_pre_attack_buff_clear",
            "break_triggers",
        )
        if out_path.exists():
            try:
                prev = json.loads(out_path.read_text(encoding="utf-8"))
                curated_map: dict[tuple[int, int, str], dict] = {}
                for pq in prev.get("quests") or []:
                    pqid = int(pq.get("quest_id") or 0)
                    for pwv in pq.get("waves") or []:
                        pst = int(pwv.get("stage") or 0)
                        for pen in pwv.get("enemies") or []:
                            saved = {k: pen[k] for k in curated_keys if k in pen}
                            if saved:
                                curated_map[(pqid, pst, str(pen.get("name") or ""))] = saved
                if curated_map:
                    for nq in out_quests:
                        nqid = int(nq.get("quest_id") or 0)
                        for nwv in nq.get("waves") or []:
                            nst = int(nwv.get("stage") or 0)
                            for nen in nwv.get("enemies") or []:
                                saved = curated_map.get((nqid, nst, str(nen.get("name") or "")))
                                if saved:
                                    for k, v in saved.items():
                                        nen.setdefault(k, v)
            except Exception:
                pass
        payload = {
            "war_id": wid,
            "name": str(w.get("name") or "").replace("\n", " "),
            "long_name": long_name,
            "quest_count": len(out_quests),
            "synced_count": synced_here,
            "boss_names": boss_names,
            "quests": out_quests,
        }
        out_path.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        index_entries.append(
            {
                "war_id": wid,
                "long_name": long_name,
                "file": out_path.name,
                "quest_count": len(out_quests),
                "synced_count": synced_here,
                "boss_names": boss_names,
            }
        )
        total_quests += len(out_quests)
        total_synced += synced_here
        print(
            f"{out_path.name}: synced {synced_here}/{len(out_quests)} quests | bosses={boss_names[:4]}",
            flush=True,
        )

    index_path = GRAND_DIR / "index.json"
    index_path.write_text(
        json.dumps({"wars": index_entries, "total_quests": total_quests, "total_synced": total_synced}, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    print(f"GRAND TOTAL: synced {total_synced}/{total_quests} quests across {len(index_entries)} wars -> {index_path.relative_to(ROOT)}")
    return 0


DAILY_DIR = ROOT / "data" / "quests" / "daily"


def sync_daily_quests(workers: int, refresh_wars: bool = False) -> int:
    """Sync permanent modern Chaldea Gate daily quests (QP / Ember / Training Grounds)
    from war_id=1002 into `data/quests/daily/1002_每日任务.json`."""
    wars = load_cn_wars(refresh=refresh_wars)
    daily_war = next((w for w in wars if int(w.get("id") or 0) == 1002), None)
    if not daily_war:
        print("Error: war_id=1002 (每日任务) not found in nice_war_cn.json", file=sys.stderr)
        return 1

    raw_quests = [
        q
        for sp in daily_war.get("spots") or []
        for q in sp.get("quests") or []
        if int(q.get("id") or 0) >= 94060000
        and not str(q.get("name") or "").startswith("【")
        and int(q.get("closedAt") or 0) >= 2000000000
    ]

    tasks: list[tuple[int, int, int]] = []
    for qi, q in enumerate(raw_quests):
        qid = int(q["id"])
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

    out_quests: list[dict] = []
    synced_here = 0
    for qi, q in enumerate(raw_quests):
        qid = int(q["id"])
        phases = [int(p) for p in (q.get("phases") or [1])]
        best_waves: list[dict] | None = None
        best_class: int | None = None
        best_max_hp = -1
        for ph in phases:
            stages = results.get((qi, ph))
            if not stages:
                continue
            counts, waves, dom_cls = parse_stages(stages)
            if not counts:
                continue
            peak_hp = max(
                (sum(en["bar_hps"]) for wv in waves for en in wv.get("enemies", [])),
                default=0,
            )
            if peak_hp >= best_max_hp:
                best_max_hp = peak_hp
                best_waves = waves
                if dom_cls is not None:
                    best_class = dom_cls

        entry: dict = {
            "quest_id": qid,
            "name": str(q.get("name") or ""),
            "type": str(q.get("type") or ""),
            "recommend_lv": str(q.get("recommendLv") or ""),
            "ap": int(q.get("consume") or 0),
            "phases": phases,
        }
        if best_class is not None:
            entry["enemy_class"] = best_class
        if best_waves:
            entry["total_waves"] = len(best_waves)
            entry["waves"] = best_waves
            synced_here += 1
        out_quests.append(entry)

    DAILY_DIR.mkdir(parents=True, exist_ok=True)
    out_path = DAILY_DIR / "1002_每日任务.json"
    payload = {
        "war_id": 1002,
        "name": "每日任务",
        "long_name": "每日任务",
        "quest_count": len(out_quests),
        "synced_count": synced_here,
        "quests": out_quests,
    }
    out_path.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    index_path = DAILY_DIR / "index.json"
    index_path.write_text(
        json.dumps(
            {
                "wars": [
                    {
                        "war_id": 1002,
                        "long_name": "每日任务",
                        "file": out_path.name,
                        "quest_count": len(out_quests),
                        "synced_count": synced_here,
                    }
                ],
                "total_quests": len(out_quests),
                "total_synced": synced_here,
            },
            ensure_ascii=False,
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    print(f"DAILY TOTAL: synced {synced_here}/{len(out_quests)} quests -> {out_path.relative_to(ROOT)}")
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
    parser.add_argument(
        "--grand",
        action="store_true",
        help="sync Grand Duel (冠位戴冠战) quests, bosses, and buffs into data/quests/grand/",
    )
    parser.add_argument(
        "--daily",
        action="store_true",
        help="sync permanent Chaldea Gate daily quests (QP / Ember / Training) into data/quests/daily/",
    )
    parser.add_argument(
        "--no-refresh-wars",
        action="store_true",
        help="skip refreshing tools/.cache/nice_war_cn.json when running --grand/--daily",
    )
    args = parser.parse_args()
    if args.chaldea:
        return sync_chaldea_quests(min(args.workers, 8))
    if args.grand:
        wanted = set(args.war) if args.war else None
        return sync_grand_duels(min(args.workers, 12), wanted_wars=wanted, refresh_wars=not args.no_refresh_wars)
    if args.daily:
        return sync_daily_quests(min(args.workers, 12), refresh_wars=not args.no_refresh_wars)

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
