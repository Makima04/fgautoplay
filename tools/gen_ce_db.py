#!/usr/bin/env python3
"""Generate pure-Rust CN Craft Essence passive physics table from Atlas Academy JSON.

Reads:  tools/.cache/nice_equip_cn.json
Writes: rust/crates/fgo-battle/src/ce_data.rs
"""

from __future__ import annotations

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "tools" / ".cache" / "nice_equip_cn.json"
OUT = ROOT / "rust" / "crates" / "fgo-battle" / "src" / "ce_data.rs"

TRAIT_NAME_TO_BIT: dict[str, int] = {
    "divine": 1 << 0,
    "humanoid": 1 << 1,
    "dragon": 1 << 2,
    "riding": 1 << 3,
    "demonic": 1 << 4,
    "demon": 1 << 4,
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
    "alignmentgood": 1 << 24,
    "alignmentbalanced": 1 << 25,
    "human": 1 << 26,
    "shadow": 1 << 29,
    "livinghuman": 1 << 30,
    "summermodeservant": 1 << 31,
    "buffnegativeeffect": 1 << 32,
}


def norm_key(s: str) -> str:
    return "".join(ch for ch in s.lower() if ch.isalnum())


def parse_ce_skill(sk: dict, event_bonus: bool = False) -> dict:
    eff = {
        "start_np": 0,
        "np_dmg_up": 0,
        "card_up": [0, 0, 0],
        "crit_up": 0,
        "atk_up": 0,
        "np_gain_up": 0,
        "star_per_turn": 0,
        "np_per_turn": 0,
        "pierce_invul": False,
        "sure_hit": False,
        "guts_hp": 0,
        "taunt_turns": 0,
        "powermod_trait": 0,
        "powermod_pct": 0,
        "oc_up": 0,
        "on_death_party_np": 0,
        "event_bonus": event_bonus,
    }
    sk_detail = sk.get("detail") or ""
    for fn in sk.get("functions") or []:
        ftype = fn.get("funcType") or ""
        ftarget = str(fn.get("funcTargetType") or "").lower()
        # Skip enemy-targeted / event-drop / quest-only functions
        if ftype in ("eventDropUp", "eventPointUp", "qpDropUp", "friendPointUp", "expUp"):
            continue
        if "enemy" in ftarget and ftype not in ("gainNp",):
            continue
        svals = fn.get("svals") or []
        val = int(svals[0].get("Value", 0)) if svals and isinstance(svals[0], dict) and svals[0].get("Value") is not None else 0
        turn = int(svals[0].get("Turn", 0)) if svals and isinstance(svals[0], dict) and svals[0].get("Turn") is not None else 0

        if ftype == "gainNp" and val > 0:
            eff["start_np"] = max(eff["start_np"], val // 100)
            continue

        for b in fn.get("buffs") or []:
            bt = b.get("type") or ""
            # Skip conditional/trait-gated self-buffs except card-color tags
            ck_self = {t.get("name") for t in (b.get("ckSelfIndv") or []) if isinstance(t, dict)}
            ck_op = {t.get("name") for t in (b.get("ckOpIndv") or []) if isinstance(t, dict)}
            if bt == "upNpdamage" and not ck_op:
                eff["np_dmg_up"] += val // 10
            elif bt == "upCommandall" and not ck_op:
                if "cardArts" in ck_self:
                    eff["card_up"][0] += val // 10
                if "cardQuick" in ck_self:
                    eff["card_up"][1] += val // 10
                if "cardBuster" in ck_self:
                    eff["card_up"][2] += val // 10
            elif bt == "upCriticaldamage" and not ck_op:
                eff["crit_up"] += val // 10
            elif bt == "upAtk" and not ck_op:
                eff["atk_up"] += val // 10
            elif bt == "upDropnp" and not ck_op:
                eff["np_gain_up"] += val // 10
            elif bt == "regainStar":
                eff["star_per_turn"] += val
            elif bt == "regainNp":
                eff["np_per_turn"] += val // 100
            elif bt == "pierceInvincible":
                eff["pierce_invul"] = True
            elif bt == "breakAvoidance":
                eff["sure_hit"] = True
            elif bt in ("guts", "gutsRatio"):
                eff["guts_hp"] = max(eff["guts_hp"], val if bt == "guts" and val > 0 else 1000)
            elif bt == "upHate":
                eff["taunt_turns"] = max(eff["taunt_turns"], turn if turn > 0 else 1)
            elif bt == "upChagetd" and val > 0:
                eff["oc_up"] = max(eff["oc_up"], min(val, 2))
            elif bt == "deadFunction":
                bdetail = b.get("detail") or ""
                if "宝具值" in bdetail or "NP" in bdetail:
                    m = re.search(r"(?:战败退场时|死亡时).*?宝具值(?:增加|充能)(\d+)%", sk_detail)
                    if not m:
                        m = re.search(r"(?:战败退场时|死亡时).*?增加(\d+)%宝具值", sk_detail)
                    if m:
                        eff["on_death_party_np"] = max(eff["on_death_party_np"], int(m.group(1)))
            elif bt == "upDamage" and val > 0:
                mask = 0
                for t in (b.get("ckOpIndv") or []):
                    if isinstance(t, dict) and t.get("name"):
                        bit = TRAIT_NAME_TO_BIT.get(norm_key(t["name"]))
                        if bit:
                            mask |= bit
                if mask != 0:
                    eff["powermod_trait"] |= mask
                    eff["powermod_pct"] = max(eff["powermod_pct"], val // 10)
    return eff


def is_empty(eff: dict) -> bool:
    return (
        eff["start_np"] == 0
        and eff["np_dmg_up"] == 0
        and eff["card_up"] == [0, 0, 0]
        and eff["crit_up"] == 0
        and eff["atk_up"] == 0
        and eff["np_gain_up"] == 0
        and eff["star_per_turn"] == 0
        and eff["np_per_turn"] == 0
        and not eff["pierce_invul"]
        and not eff["sure_hit"]
        and eff["guts_hp"] == 0
        and eff["taunt_turns"] == 0
        and eff["powermod_pct"] == 0
        and eff["oc_up"] == 0
        and eff["on_death_party_np"] == 0
        and not eff["event_bonus"]
    )


def fmt_eff(e: dict) -> str:
    return (
        f"CePassiveEffect {{ "
        f"np_dmg_up: {e['np_dmg_up']}, "
        f"card_up: [{e['card_up'][0]}, {e['card_up'][1]}, {e['card_up'][2]}], "
        f"crit_up: {e['crit_up']}, "
        f"atk_up: {e['atk_up']}, "
        f"start_np: {e['start_np']}, "
        f"np_gain_up: {e['np_gain_up']}, "
        f"star_per_turn: {e['star_per_turn']}, "
        f"np_per_turn: {e['np_per_turn']}, "
        f"pierce_invul: {'true' if e['pierce_invul'] else 'false'}, "
        f"sure_hit: {'true' if e['sure_hit'] else 'false'}, "
        f"guts_hp: {e['guts_hp']}, "
        f"taunt_turns: {e['taunt_turns']}, "
        f"powermod_trait: {e['powermod_trait']}, "
        f"powermod_pct: {e['powermod_pct']}, "
        f"oc_up: {e['oc_up']}, "
        f"on_death_party_np: {e['on_death_party_np']}, "
        f"event_bonus: {'true' if e['event_bonus'] else 'false'} }}"
    )


def main() -> int:
    ces = json.loads(SRC.read_text(encoding="utf-8"))
    entries: list[tuple[int, str, dict, dict]] = []
    seen_names: set[str] = set()
    for ce in ces:
        name = (ce.get("name") or "").strip()
        if not name or name in seen_names:
            continue
        col = int(ce.get("collectionNo") or 0)
        skills = ce.get("skills") or []
        has_event_dmg = any(
            "活动限定" in (s.get("detail") or "")
            and any(
                b.get("type") == "upDamage"
                for fn in (s.get("functions") or [])
                for b in (fn.get("buffs") or [])
            )
            for s in skills
        )
        normal_skills = [s for s in skills if "活动限定" not in (s.get("detail") or "")]
        base_sk = next((s for s in normal_skills if int(s.get("condLimitCount") or 0) == 0), None)
        mlb_sk = next((s for s in normal_skills if int(s.get("condLimitCount") or 0) >= 4), None)
        if base_sk is None and mlb_sk is None and not has_event_dmg:
            continue
        base_eff = parse_ce_skill(base_sk, has_event_dmg) if base_sk else (parse_ce_skill(mlb_sk, has_event_dmg) if mlb_sk else parse_ce_skill({}, has_event_dmg))
        mlb_eff = parse_ce_skill(mlb_sk, has_event_dmg) if mlb_sk else base_eff
        if is_empty(base_eff) and is_empty(mlb_eff):
            continue
        seen_names.add(name)
        entries.append((col, name, base_eff, mlb_eff))

    entries.sort(key=lambda x: x[0])

    lines = [
        "//! Auto-generated full FGO CN Craft Essence passive database from Atlas Academy JSON.",
        "//!",
        f"//! Generated from `tools/.cache/nice_equip_cn.json` ({len(entries)} combat-active CEs).",
        "//! Regenerate via: `python3 tools/gen_ce_db.py`",
        "",
        "use crate::policy::CePassiveEffect;",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct CeProfile {",
        "    pub collection_no: u32,",
        "    pub name: &'static str,",
        "    pub base: CePassiveEffect,",
        "    pub mlb: CePassiveEffect,",
        "}",
        "",
        "pub static CE_PROFILES: &[CeProfile] = &[",
    ]
    for col, name, base_eff, mlb_eff in entries:
        esc = name.replace("\\", "\\\\").replace('"', '\\"')
        lines.append(
            f'    CeProfile {{ collection_no: {col}, name: "{esc}", base: {fmt_eff(base_eff)}, mlb: {fmt_eff(mlb_eff)} }},'
        )
    lines.extend(
        [
            "];",
            "",
            "fn norm_ce_key(s: &str) -> String {",
            "    s.chars()",
            "        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '・' | '「' | '」' | '『' | '』' | '！' | '!' | '-' | '_' | '：' | ':'))",
            "        .flat_map(|c| c.to_lowercase())",
            "        .collect()",
            "}",
            "",
            "/// Resolve a Craft Essence's combat passives from the full Atlas CN database by CN/EN name or common alias.",
            "pub fn lookup_ce_passive(name: &str, mlb: bool) -> Option<CePassiveEffect> {",
            "    let raw = name.trim();",
            "    if raw.is_empty() {",
            "        return None;",
            "    }",
            "    let lower = raw.to_ascii_lowercase();",
            "    let canonical: &str = if lower.contains(\"黑杯\") || lower.contains(\"black grail\") {",
            '        "黑之圣杯"',
            "    } else if lower.contains(\"天杯\") || lower.contains(\"heaven's feel\") || lower.contains(\"heaven\") {",
            '        "天之杯"',
            "    } else if lower.contains(\"宝石翁\") || lower.contains(\"kaleidoscope\") {",
            '        "万华镜"',
            "    } else if lower.contains(\"相扑\") || lower.contains(\"sumo\") {",
            '        "黄金相扑～岩场～"',
            "    } else if lower.contains(\"醉贞\") || lower.contains(\"圣夜的晚餐\") {",
            '        "圣夜晚餐"',
            "    } else if lower.contains(\"海洋飞行员\") || lower.contains(\"海上飞行\") {",
            '        "海上飞行者"',
            "    } else if lower.contains(\"笑脸印记\") {",
            '        "笑脸上的印记"',
            "    } else if lower.contains(\"2030\") {",
            '        "2030年的碎片"',
            "    } else if lower.contains(\"formal craft\") {",
            '        "元素转换"',
            "    } else if lower.contains(\"雪之城\") {",
            '        "雪之城"',
            "    } else if lower.contains(\"看板娘\") {",
            '        "唠唠叨叨看板娘"',
            "    } else if lower.contains(\"零毁\") {",
            '        "限制/零毁"',
            "    } else {",
            "        raw",
            "    };",
            "",
            "    let q = norm_ce_key(canonical);",
            "    if q.is_empty() {",
            "        return None;",
            "    }",
            "    // 1. Exact normalized name match.",
            "    if let Some(p) = CE_PROFILES.iter().find(|p| norm_ce_key(p.name) == q) {",
            "        return Some(if mlb { p.mlb } else { p.base });",
            "    }",
            "    // 2. Substring match (prefer shortest canonical name to avoid unrelated bond/event variants).",
            "    CE_PROFILES",
            "        .iter()",
            "        .filter(|p| {",
            "            let k = norm_ce_key(p.name);",
            "            k.contains(&q) || (k.chars().count() >= 3 && q.contains(&k))",
            "        })",
            "        .min_by_key(|p| p.name.len())",
            "        .map(|p| if mlb { p.mlb } else { p.base })",
            "}",
            "",
        ]
    )
    OUT.write_text("\n".join(lines), encoding="utf-8")
    print(f"Generated {OUT} with {len(entries)} combat-active CN Craft Essences")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
