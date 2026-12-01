#!/usr/bin/env python3
"""Generate Rust exact servant database (ATK, NP multipliers, 1-3 skill effects, buff durations,
5-card deck distribution, survival & NP regen effects, CN names & ascension aliases)
from Atlas Academy static CN JSON export
(`https://api.atlasacademy.io/export/CN/nice_servant.json`).
"""

from __future__ import annotations

import json
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CACHE_PATH = ROOT / "tools" / ".cache" / "nice_servant_cn.json"
OUT_RS = ROOT / "rust" / "crates" / "fgo-battle" / "src" / "skill_effects.rs"
URL_CN = "https://api.atlasacademy.io/export/CN/nice_servant.json"

CLASS_MAP: dict[str, int] = {
    "shielder": 0,
    "saber": 1,
    "archer": 2,
    "lancer": 3,
    "rider": 4,
    "caster": 5,
    "assassin": 6,
    "berserker": 7,
    "ruler": 8,
    "avenger": 9,
    "alterEgo": 10,
    "moonCancer": 11,
    "foreigner": 12,
    "pretender": 13,
    "beast": 14,
    "beastEresh": 14,
}

# Atlas Academy CN uses numeric string codes ("1"=Arts, "2"=Buster, "3"=Quick) or names.
CARD_COLOR_MAP: dict[str, int] = {
    "1": 0,
    "arts": 0,
    "3": 1,
    "quick": 1,
    "2": 2,
    "buster": 2,
}

TRAIT_ARTS = 4001
TRAIT_BUSTER = 4002
TRAIT_QUICK = 4003


def fetch_servants() -> list[dict]:
    if CACHE_PATH.is_file() and CACHE_PATH.stat().st_size > 1_000_000:
        print(f"Using cached {CACHE_PATH}")
        return json.loads(CACHE_PATH.read_text(encoding="utf-8"))
    CACHE_PATH.parent.mkdir(parents=True, exist_ok=True)
    print(f"Downloading {URL_CN} ...")
    req = urllib.request.Request(URL_CN, headers={"User-Agent": "fgo_autoplay/1.0"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        raw = resp.read()
    CACHE_PATH.write_bytes(raw)
    print(f"Saved {len(raw) / 1024 / 1024:.1f} MB -> {CACHE_PATH}")
    return json.loads(raw.decode("utf-8"))


def map_target(t: str) -> str:
    if t in ("ptAll", "ptFull", "ptAllIndiv"):
        return "TargetMode::Party"
    if t in ("ptOne", "ptOneOther", "ptOneHpLowestValue", "ptOneHpLowestRate"):
        return "TargetMode::SingleAlly"
    if t in ("ptOther", "ptOtherFull"):
        return "TargetMode::OtherAllies"
    if t in ("enemy", "enemyAll", "enemyFull", "enemyRandom", "enemyOther"):
        return "TargetMode::Enemy"
    return "TargetMode::SelfOnly"


def target_priority(mode: str) -> int:
    return {
        "TargetMode::SingleAlly": 5,
        "TargetMode::Party": 4,
        "TargetMode::OtherAllies": 2,
        "TargetMode::Enemy": 1,
        "TargetMode::SelfOnly": 3,
    }.get(mode, 0)


def parse_skill(skill: dict, svt_id: int, slot_idx: int) -> dict:
    best_target = "TargetMode::SelfOnly"
    np_charge = 0
    np_per_turn = 0
    atk_up = 0
    card_up = [0, 0, 0]  # Arts, Quick, Buster
    np_dmg_up = 0
    crit_up = 0
    card_lock = (svt_id, slot_idx) in ((418, 2), (220, 2), (265, 1))
    defense = False
    heal = False
    taunt_turns = 0
    invul_turns = 0
    guts_hp = 0
    def_up = 0
    offense_turns: list[int] = []
    utility_turns: list[int] = []

    for fn in skill.get("functions") or []:
        ftype = fn.get("funcType") or ""
        tmode = map_target(fn.get("funcTargetType") or "self")
        # SingleAlly / Party take precedence, but don't let a side-effect debuff on ptOther
        # override a self-charge/self-buff skill (like Ciel S3!).
        if tmode in ("TargetMode::SingleAlly", "TargetMode::Party"):
            if target_priority(tmode) > target_priority(best_target):
                best_target = tmode
        elif best_target == "TargetMode::SelfOnly" and ftype == "gainNp" and tmode == "TargetMode::OtherAllies":
            best_target = tmode

        svals = fn.get("svals") or []
        val = int(svals[-1].get("Value", 0) or 0) if svals else 0
        raw_turn = svals[-1].get("Turn") if svals else None
        if raw_turn == -1:
            eff_turn = 5
        elif isinstance(raw_turn, int) and raw_turn > 0:
            eff_turn = min(raw_turn, 10)
        else:
            eff_turn = 0

        if ftype == "gainNp":
            chg = val // 100
            if chg > np_charge:
                np_charge = chg
        elif ftype == "gainHp":
            heal = True
        elif ftype == "cardReset":
            card_lock = True
        elif ftype in ("addState", "addStateShort"):
            for buff in fn.get("buffs") or []:
                btype = buff.get("type") or ""
                pct = val // 10
                is_offense_buff = False
                if btype == "upAtk":
                    atk_up = max(atk_up, pct)
                    is_offense_buff = pct > 0
                elif btype == "downDefence" and tmode == "TargetMode::Enemy":
                    atk_up = max(atk_up, pct)
                    is_offense_buff = pct > 0
                elif btype == "upDefence" and tmode != "TargetMode::Enemy":
                    if pct > 0:
                        def_up = max(def_up, pct)
                        if pct >= 20:
                            defense = True
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                elif btype == "upHate":
                    taunt_turns = max(taunt_turns, eff_turn if eff_turn > 0 else 1)
                    defense = True
                    if eff_turn > 0:
                        utility_turns.append(eff_turn)
                elif btype == "regainNp":
                    regen = max(5, val // 100)
                    np_per_turn = max(np_per_turn, regen)
                    if eff_turn > 0:
                        utility_turns.append(eff_turn)
                elif btype in ("upCommandall", "upCommandatk"):
                    traits = {
                        t.get("id")
                        for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or [])
                        if isinstance(t, dict)
                    }
                    if TRAIT_ARTS in traits:
                        card_up[0] = max(card_up[0], pct)
                    if TRAIT_QUICK in traits:
                        card_up[1] = max(card_up[1], pct)
                    if TRAIT_BUSTER in traits:
                        card_up[2] = max(card_up[2], pct)
                    if not (traits & {TRAIT_ARTS, TRAIT_QUICK, TRAIT_BUSTER}) and pct > 0:
                        for c in range(3):
                            card_up[c] = max(card_up[c], pct)
                    is_offense_buff = pct > 0
                elif btype == "upNpdamage":
                    np_dmg_up = max(np_dmg_up, pct)
                    is_offense_buff = pct > 0
                elif btype == "upCriticaldamage":
                    crit_up = max(crit_up, pct)
                    is_offense_buff = pct > 0
                elif btype in ("avoidance", "invincible", "specialInvincible"):
                    invul_turns = max(invul_turns, eff_turn if eff_turn > 0 else 1)
                    defense = True
                    if eff_turn > 0:
                        utility_turns.append(eff_turn)
                elif btype == "guts":
                    guts_hp = max(guts_hp, val if val > 0 else 1000)
                    defense = True
                    if eff_turn > 0:
                        utility_turns.append(eff_turn)
                elif btype in ("fixCommandcard", "commandcardReplace", "donotSelectCommandcard"):
                    card_lock = True
                if is_offense_buff and eff_turn > 0:
                    offense_turns.append(eff_turn)

    if offense_turns:
        buff_turns = min(offense_turns)
    elif utility_turns:
        buff_turns = max(utility_turns)
    else:
        buff_turns = 0
    return {
        "target": best_target,
        "np_charge": min(np_charge, 300),
        "np_per_turn": min(np_per_turn, 100),
        "atk_up": min(atk_up, 200),
        "card_up": [min(x, 200) for x in card_up],
        "np_dmg_up": min(np_dmg_up, 200),
        "crit_up": min(crit_up, 300),
        "buff_turns": buff_turns,
        "card_lock": card_lock,
        "defense": defense,
        "heal": heal,
        "taunt_turns": min(taunt_turns, 10),
        "invul_turns": min(invul_turns, 10),
        "guts_hp": min(guts_hp, 20000),
        "def_up": min(def_up, 100),
    }


def parse_np(svt: dict) -> tuple[int, int, int]:
    nps = svt.get("noblePhantasms") or []
    if not nps:
        return (2, 0, 0)
    np_obj = sorted(nps, key=lambda x: (x.get("priority", 0), x.get("id", 0)))[-1]
    np_color = CARD_COLOR_MAP.get(str(np_obj.get("card") or "1").lower(), 0)
    np_type = 2
    np_mul = 0
    for fn in np_obj.get("functions") or []:
        ftype = fn.get("funcType") or ""
        if ftype.startswith("damageNp"):
            t = fn.get("funcTargetType") or ""
            np_type = 1 if "All" in t or "Full" in t else 0
            svals = fn.get("svals") or []
            if svals:
                np_mul = int(svals[0].get("Value", 0)) // 10
            break
    return (np_type, np_color, np_mul)


def rs_escape(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", " ").strip()


def collect_aliases(svt: dict) -> list[str]:
    names: list[str] = []

    def add(v: object) -> None:
        if isinstance(v, str):
            s = rs_escape(v)
            if s and s not in names:
                names.append(s)

    add(svt.get("name"))
    add(svt.get("battleName"))
    asc = svt.get("ascensionAdd") or {}
    for key in ("overWriteServantName", "overWriteServantBattleName"):
        sub = asc.get(key) or {}
        for bucket in ("ascension", "costume"):
            mapping = sub.get(bucket) or {}
            if isinstance(mapping, dict):
                for val in mapping.values():
                    add(val)
    return names


def main() -> int:
    servants = fetch_servants()
    records = []
    seen_ids: set[int] = set()

    for s in servants:
        cid = int(s.get("collectionNo") or 0)
        if cid <= 0 or cid in seen_ids:
            continue
        if s.get("type") not in ("normal", "heroine"):
            continue
        seen_ids.add(cid)

        class_id = CLASS_MAP.get(s.get("className") or "", 0)
        aliases = collect_aliases(s)
        name = aliases[0] if aliases else f"#{cid}"
        atk_max = int(s.get("atkMax") or 10000)
        np_type, np_color, np_mul = parse_np(s)

        raw_cards = s.get("cards") or []
        deck_cards = [CARD_COLOR_MAP.get(str(c).lower(), 0) for c in raw_cards[:5]]
        while len(deck_cards) < 5:
            deck_cards.append([0, 0, 1, 2, 2][len(deck_cards)])

        by_num: dict[int, dict] = {}
        for sk in s.get("skills") or []:
            num = int(sk.get("num") or 0)
            if num not in (1, 2, 3):
                continue
            prev = by_num.get(num)
            if prev is None or (sk.get("priority", 0), sk.get("id", 0)) > (
                prev.get("priority", 0),
                prev.get("id", 0),
            ):
                by_num[num] = sk

        parsed_skills = []
        for slot_idx, num in enumerate((1, 2, 3)):
            if num in by_num:
                parsed_skills.append(parse_skill(by_num[num], cid, slot_idx))
            else:
                parsed_skills.append(
                    {
                        "target": "TargetMode::SelfOnly",
                        "np_charge": 0,
                        "np_per_turn": 0,
                        "atk_up": 0,
                        "card_up": [0, 0, 0],
                        "np_dmg_up": 0,
                        "crit_up": 0,
                        "buff_turns": 0,
                        "card_lock": False,
                        "defense": False,
                        "heal": False,
                        "taunt_turns": 0,
                        "invul_turns": 0,
                        "guts_hp": 0,
                        "def_up": 0,
                    }
                )

        records.append(
            {
                "id": cid,
                "name": name,
                "aliases": aliases,
                "class_id": class_id,
                "atk_max": atk_max,
                "np_type": np_type,
                "np_color": np_color,
                "np_mul": np_mul,
                "deck_cards": deck_cards,
                "skills": parsed_skills,
            }
        )

    records.sort(key=lambda r: r["id"])
    print(f"Parsed {len(records)} playable CN servants.")

    lines = [
        "//! Auto-generated full FGO CN servant database from Atlas Academy static JSON export.",
        "//!",
        "//! Contains exact max ATK, NP type/color/Lv1 multiplier, 5-card deck distribution,",
        "//! CN name + ascension battle aliases, class ID, and structured Lv.10 1-3 skill effects",
        "//! (offense, NP charge/regen, buff durations, taunt, invul/evade, guts, def up) for all playable servants.",
        "//! Regenerate via: `python3 tools/gen_servant_db.py`",
        "",
        "use crate::servants_data::ServantSpec;",
        "",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub enum TargetMode {",
        "    Party,",
        "    SingleAlly,",
        "    OtherAllies,",
        "    SelfOnly,",
        "    Enemy,",
        "}",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct SkillEffect {",
        "    pub target: TargetMode,",
        "    pub np_charge: i32,",
        "    pub np_per_turn: i32,",
        "    pub atk_up: i32,",
        "    pub card_up: [i32; 3],",
        "    pub np_dmg_up: i32,",
        "    pub crit_up: i32,",
        "    pub buff_turns: u8,",
        "    pub card_lock: bool,",
        "    pub defense: bool,",
        "    pub heal: bool,",
        "    pub taunt_turns: u8,",
        "    pub invul_turns: u8,",
        "    pub guts_hp: i32,",
        "    pub def_up: i32,",
        "}",
        "",
        "impl SkillEffect {",
        "    pub const EMPTY: Self = Self {",
        "        target: TargetMode::SelfOnly,",
        "        np_charge: 0,",
        "        np_per_turn: 0,",
        "        atk_up: 0,",
        "        card_up: [0, 0, 0],",
        "        np_dmg_up: 0,",
        "        crit_up: 0,",
        "        buff_turns: 0,",
        "        card_lock: false,",
        "        defense: false,",
        "        heal: false,",
        "        taunt_turns: 0,",
        "        invul_turns: 0,",
        "        guts_hp: 0,",
        "        def_up: 0,",
        "    };",
        "",
        "    pub fn is_empty(&self) -> bool {",
        "        self.np_charge == 0",
        "            && self.np_per_turn == 0",
        "            && self.atk_up == 0",
        "            && self.card_up == [0, 0, 0]",
        "            && self.np_dmg_up == 0",
        "            && self.crit_up == 0",
        "            && !self.card_lock",
        "            && !self.defense",
        "            && !self.heal",
        "            && self.taunt_turns == 0",
        "            && self.invul_turns == 0",
        "            && self.guts_hp == 0",
        "            && self.def_up == 0",
        "    }",
        "",
        "    pub fn has_offense(&self) -> bool {",
        "        self.atk_up > 0",
        "            || self.card_up[0] > 0",
        "            || self.card_up[1] > 0",
        "            || self.card_up[2] > 0",
        "            || self.np_dmg_up > 0",
        "            || self.crit_up > 0",
        "    }",
        "",
        "    pub fn has_survival(&self) -> bool {",
        "        self.defense",
        "            || self.heal",
        "            || self.taunt_turns > 0",
        "            || self.invul_turns > 0",
        "            || self.guts_hp > 0",
        "            || self.def_up > 0",
        "    }",
        "",
        "    pub fn offense_value(&self, dps_np_color: usize) -> i32 {",
        "        let color_bonus = if dps_np_color < 3 {",
        "            self.card_up[dps_np_color]",
        "        } else {",
        "            self.card_up[0].max(self.card_up[1]).max(self.card_up[2])",
        "        };",
        "        self.atk_up + color_bonus + self.np_dmg_up + (self.crit_up / 2)",
        "    }",
        "}",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct ExactServantProfile {",
        "    pub id: i32,",
        "    pub name: &'static str,",
        "    pub aliases: &'static [&'static str],",
        "    pub class_id: u8,",
        "    pub atk_max: i32,",
        "    pub np_type: u8,",
        "    pub np_color: u8,",
        "    pub np_mul: i32,",
        "    pub deck_cards: [u8; 5],",
        "    pub skills: [SkillEffect; 3],",
        "}",
        "",
        "#[allow(clippy::too_many_arguments)]",
        "const fn sk(",
        "    target: TargetMode,",
        "    np_charge: i32,",
        "    np_per_turn: i32,",
        "    atk_up: i32,",
        "    card_up: [i32; 3],",
        "    np_dmg_up: i32,",
        "    crit_up: i32,",
        "    buff_turns: u8,",
        "    card_lock: bool,",
        "    defense: bool,",
        "    heal: bool,",
        "    taunt_turns: u8,",
        "    invul_turns: u8,",
        "    guts_hp: i32,",
        "    def_up: i32,",
        ") -> SkillEffect {",
        "    SkillEffect {",
        "        target,",
        "        np_charge,",
        "        np_per_turn,",
        "        atk_up,",
        "        card_up,",
        "        np_dmg_up,",
        "        crit_up,",
        "        buff_turns,",
        "        card_lock,",
        "        defense,",
        "        heal,",
        "        taunt_turns,",
        "        invul_turns,",
        "        guts_hp,",
        "        def_up,",
        "    }",
        "}",
        "",
        f"// Sorted by `id` ({len(records)} playable CN servants) for O(log N) binary search.",
        "pub const EXACT_PROFILES: &[ExactServantProfile] = &[",
    ]

    for r in records:
        sk_strs = []
        for s in r["skills"]:
            c = s["card_up"]
            sk_strs.append(
                f"sk({s['target']}, {s['np_charge']}, {s['np_per_turn']}, {s['atk_up']}, [{c[0]}, {c[1]}, {c[2]}], "
                f"{s['np_dmg_up']}, {s['crit_up']}, {s['buff_turns']}, {str(s['card_lock']).lower()}, "
                f"{str(s['defense']).lower()}, {str(s['heal']).lower()}, "
                f"{s['taunt_turns']}, {s['invul_turns']}, {s['guts_hp']}, {s['def_up']})"
            )
        alias_lit = ", ".join(f'"{a}"' for a in r["aliases"])
        dc = r["deck_cards"]
        lines.append(
            f'    ExactServantProfile {{ id: {r["id"]}, name: "{r["name"]}", '
            f'aliases: &[{alias_lit}], '
            f'class_id: {r["class_id"]}, atk_max: {r["atk_max"]}, np_type: {r["np_type"]}, '
            f'np_color: {r["np_color"]}, np_mul: {r["np_mul"]}, '
            f'deck_cards: [{dc[0]}, {dc[1]}, {dc[2]}, {dc[3]}, {dc[4]}], '
            f'skills: [{sk_strs[0]}, {sk_strs[1]}, {sk_strs[2]}] }},'
        )

    lines.extend(
        [
            "];",
            "",
            "pub fn find_exact_profile(id: i32) -> Option<&'static ExactServantProfile> {",
            "    EXACT_PROFILES",
            "        .binary_search_by_key(&id, |p| p.id)",
            "        .ok()",
            "        .map(|i| &EXACT_PROFILES[i])",
            "}",
            "",
            "pub fn skill_effect_for(spec: ServantSpec, skill_idx: usize) -> SkillEffect {",
            "    if skill_idx >= 3 {",
            "        return SkillEffect::EMPTY;",
            "    }",
            "    if let Some(profile) = find_exact_profile(spec.id) {",
            "        return profile.skills[skill_idx];",
            "    }",
            "    let (skill_type, mode) = spec.skills[skill_idx];",
            "    if skill_type == 0 {",
            "        return SkillEffect::EMPTY;",
            "    }",
            "    let target = match mode {",
            "        0 => TargetMode::Party,",
            "        1 => TargetMode::SingleAlly,",
            "        2 => TargetMode::OtherAllies,",
            "        3 | 4 => TargetMode::Enemy,",
            "        _ => TargetMode::SelfOnly,",
            "    };",
            "    let mut e = SkillEffect { target, ..SkillEffect::EMPTY };",
            "    match skill_type {",
            "        1 => { e.atk_up = 20; e.card_up = [20, 20, 20]; e.buff_turns = 3; }",
            "        2 => { e.np_charge = if mode == 0 { 20 } else { 30 }; }",
            "        3 => { e.np_dmg_up = 30; e.buff_turns = 1; }",
            "        4 => { e.card_up = [25, 25, 25]; e.buff_turns = 3; }",
            "        5 => { e.atk_up = 20; e.crit_up = 30; e.buff_turns = 3; }",
            "        6 => { e.crit_up = 30; e.buff_turns = 3; }",
            "        7 => { e.heal = true; }",
            "        8 | 9 => { e.defense = true; e.invul_turns = 1; }",
            "        _ => {}",
            "    }",
            "    e",
            "}",
            "",
            "fn parse_class_id(c: &str) -> Option<u8> {",
            "    if c.contains(\"盾\") { Some(0) }",
            "    else if c.contains(\"剑\") { Some(1) }",
            "    else if c.contains(\"弓\") { Some(2) }",
            "    else if c.contains(\"枪\") { Some(3) }",
            "    else if c.contains(\"骑\") { Some(4) }",
            "    else if c.contains(\"魔术\") || c.contains(\"魔木\") || c.contains(\"术师\") || c.contains(\"术\") { Some(5) }",
            "    else if c.contains(\"暗\") || c.contains(\"杀\") { Some(6) }",
            "    else if c.contains(\"狂\") { Some(7) }",
            "    else if c.contains(\"裁\") { Some(8) }",
            "    else if c.contains(\"复仇\") { Some(9) }",
            "    else if c.contains(\"他人格\") || c.contains(\"丑\") { Some(10) }",
            "    else if c.contains(\"月之\") || c.contains(\"之癌\") || c.contains(\"月\") { Some(11) }",
            "    else if c.contains(\"降临\") || c.contains(\"外\") { Some(12) }",
            "    else if c.contains(\"伪\") { Some(13) }",
            "    else if c.contains(\"兽\") { Some(14) }",
            "    else { None }",
            "}",
            "",
            "fn strip_level_prefix(s: &str) -> &str {",
            "    // Strip leading `\"等级100 \"` or OCR-corrupted `\"我级100\"` / `\"浮級60 \"` prefixes.",
            "    for marker in [\"等级\", \"Lv.\", \"LV.\", \"级\", \"級\"] {",
            "        if let Some(pos) = s.find(marker) {",
            "            if s[..pos].chars().count() <= 4 {",
            "                return &s[pos + marker.len()..];",
            "            }",
            "        }",
            "    }",
            "    s",
            "}",
            "",
            "fn normalize_name(s: &str) -> String {",
            "    strip_level_prefix(s)",
            "        .chars()",
            "        .skip_while(|c| c.is_ascii_digit() || c.is_whitespace())",
            "        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '・' | '。' | '.'))",
            "        .flat_map(|c| c.to_lowercase())",
            "        .collect()",
            "}",
            "",
            "/// Identify ANY of the 440+ CN servants from bottom-bar Vision OCR `(name, class)`.",
            "/// Matches against canonical names plus all Ascension / Costume battle names.",
            "pub fn lookup_servant_id_by_ocr(name_text: &str, class_text: &str) -> Option<i32> {",
            "    let query = normalize_name(name_text);",
            "    if query.chars().count() < 2 {",
            "        return None;",
            "    }",
            "    let want_class = parse_class_id(class_text);",
            "    let mut best: Option<(i32, usize)> = None;",
            "    for p in EXACT_PROFILES {",
            "        if want_class.is_some_and(|cid| p.class_id != cid) {",
            "            continue;",
            "        }",
            "        for &alias in p.aliases {",
            "            let pname = normalize_name(alias);",
            "            if pname.is_empty() {",
            "                continue;",
            "            }",
            "            if pname == query {",
            "                return Some(p.id);",
            "            }",
            "            if pname.starts_with(&query) || pname.contains(&query) || query.contains(&pname) {",
            "                let score = pname.chars().count().abs_diff(query.chars().count());",
            "                if best.is_none_or(|(_, s)| score < s) {",
            "                    best = Some((p.id, score));",
            "                }",
            "            }",
            "        }",
            "    }",
            "    best.map(|(id, _)| id)",
            "}",
            "",
            "#[cfg(test)]",
            "mod tests {",
            "    use super::*;",
            "",
            "    #[test]",
            "    fn resolves_live_party_from_bottom_bar_ocr() {",
            "        assert_eq!(lookup_servant_id_by_ocr(\"等级100星之希耶尔\", \"月之癌\"), Some(418));",
            "        assert_eq!(lookup_servant_id_by_ocr(\"我级100星之希耶尔\", \"月之腐\"), Some(418));",
            "        assert_eq!(lookup_servant_id_by_ocr(\"等级60 阿尔托莉雅\", \"魔术师\"), Some(284));",
            "        assert_eq!(lookup_servant_id_by_ocr(\"浮級60 阿尔托莉雅\", \"魔木师\"), Some(284));",
            "        assert_eq!(lookup_servant_id_by_ocr(\"等级120 伊吹童子\", \"狂战士\"), Some(355));",
            "        assert_eq!(lookup_servant_id_by_ocr(\"等级90 阿尔托莉雅\", \"剑士\"), Some(2));",
            "    }",
            "",
            "    #[test]",
            "    fn exact_profiles_preserve_buff_durations_and_survival_fields() {",
            "        let ciel = find_exact_profile(418).unwrap();",
            "        assert_eq!(ciel.skills[1].buff_turns, 3);",
            "        assert_eq!(ciel.skills[0].np_per_turn, 10);",
            "        let ibuki = find_exact_profile(355).unwrap();",
            "        assert_eq!(ibuki.skills[0].buff_turns, 3);",
            "        assert_eq!(ibuki.skills[1].buff_turns, 3);",
            "        let artoria = find_exact_profile(2).unwrap();",
            "        assert_eq!(artoria.skills[0].buff_turns, 3);",
            "        assert_eq!(artoria.skills[1].buff_turns, 1);",
            "        let georgios = find_exact_profile(24).unwrap();",
            "        assert_eq!(georgios.skills[0].taunt_turns, 3);",
            "        assert!(georgios.skills[0].def_up >= 30);",
            "        assert!(georgios.skills[2].guts_hp >= 1000);",
            "        let herc = find_exact_profile(47).unwrap();",
            "        assert_eq!(herc.skills[1].invul_turns, 1);",
            "        assert!(herc.skills[2].guts_hp >= 1000);",
            "        assert_eq!(herc.deck_cards, [1, 0, 2, 2, 2]);",
            "    }",
            "}",
        ]
    )

    OUT_RS.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"Wrote {OUT_RS} ({OUT_RS.stat().st_size / 1024:.1f} KB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
