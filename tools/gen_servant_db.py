#!/usr/bin/env python3
"""Generate Rust exact servant database (ATK, NP multipliers, 1-3 skill effects, buff durations,
5-card deck distribution, survival & NP regen effects, NP costs/drains, star gain, cooldowns,
CD reduction, Extra card up, enemy NP seal, end-turn sleep demerits, CN names & ascension aliases)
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
    "unBeastOlgaMarie": 14,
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
TRAIT_EXTRA = 4004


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
    self_only_np_charge = 0
    non_self_np_charge = 0
    np_cost = 0
    drains_self_np = False
    np_per_turn = 0
    np_gain_up = 0
    np_gain_party = False
    atk_up = 0
    card_up = [0, 0, 0]  # Arts, Quick, Buster
    extra_up = 0
    np_dmg_up = 0
    crit_up = 0
    star_gain = 0
    cd_reduce = 0
    cd_reduce_self = False
    np_seal_turns = 0
    end_turn_sleep = False
    card_lock = (svt_id, slot_idx) in ((418, 2), (220, 2), (265, 1))
    defense = False
    heal = False
    taunt_turns = 0
    invul_turns = 0
    guts_hp = 0
    def_up = 0
    offense_turns: list[int] = []
    utility_turns: list[int] = []

    raw_cds = skill.get("coolDown") or []
    cooldown = int(raw_cds[-1]) if raw_cds else 6
    cooldown = max(3, min(cooldown, 15))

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
            if tmode == "TargetMode::SelfOnly":
                self_only_np_charge = max(self_only_np_charge, chg)
            else:
                non_self_np_charge = max(non_self_np_charge, chg)
        elif ftype == "lossNp" and tmode == "TargetMode::SelfOnly":
            if val >= 10000:
                drains_self_np = True
                np_cost = max(np_cost, 100)
            elif val > 0:
                np_cost = max(np_cost, min(val // 100, 300))
        elif ftype == "gainStar":
            star_gain = max(star_gain, min(max(val, 0), 99))
        elif ftype == "shortenSkill" and tmode != "TargetMode::Enemy":
            red = min(max(val, 0), 5)
            if red > cd_reduce:
                cd_reduce = red
                cd_reduce_self = tmode == "TargetMode::SelfOnly"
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
                elif btype == "upDropnp" and tmode != "TargetMode::Enemy":
                    if pct > 0:
                        np_gain_up = max(np_gain_up, pct)
                        if tmode == "TargetMode::Party":
                            np_gain_party = True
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
                    if TRAIT_EXTRA in traits:
                        extra_up = max(extra_up, pct)
                    if not (traits & {TRAIT_ARTS, TRAIT_QUICK, TRAIT_BUSTER, TRAIT_EXTRA}) and pct > 0:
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
                elif btype == "donotNoble" and tmode == "TargetMode::Enemy":
                    np_seal_turns = max(np_seal_turns, eff_turn if eff_turn > 0 else 1)
                elif btype == "selfturnendFunction" and tmode in (
                    "TargetMode::SingleAlly",
                    "TargetMode::SelfOnly",
                    "TargetMode::Party",
                ):
                    bdetail = (buff.get("detail") or "") + (buff.get("name") or "")
                    if any(k in bdetail for k in ("睡眠", "无法行动", "眩晕")):
                        end_turn_sleep = True
                elif btype in ("fixCommandcard", "commandcardReplace", "donotSelectCommandcard"):
                    card_lock = True
                if is_offense_buff and eff_turn > 0:
                    offense_turns.append(eff_turn)

    if best_target == "TargetMode::SelfOnly":
        np_charge = max(self_only_np_charge, non_self_np_charge)
        self_np_charge = 0
    elif non_self_np_charge > 0:
        np_charge = non_self_np_charge
        self_np_charge = self_only_np_charge
    else:
        np_charge = 0
        self_np_charge = self_only_np_charge

    if offense_turns:
        buff_turns = min(offense_turns)
    elif utility_turns:
        buff_turns = max(utility_turns)
    else:
        buff_turns = 0
    return {
        "target": best_target,
        "np_charge": min(np_charge, 300),
        "self_np_charge": min(self_np_charge, 300),
        "np_cost": min(np_cost, 300),
        "drains_self_np": drains_self_np,
        "np_per_turn": min(np_per_turn, 100),
        "np_gain_up": min(np_gain_up, 200),
        "np_gain_party": np_gain_party,
        "atk_up": min(atk_up, 200),
        "card_up": [min(x, 200) for x in card_up],
        "extra_up": min(extra_up, 300),
        "np_dmg_up": min(np_dmg_up, 200),
        "crit_up": min(crit_up, 300),
        "star_gain": min(star_gain, 99),
        "cooldown": cooldown,
        "cd_reduce": cd_reduce,
        "cd_reduce_self": cd_reduce_self,
        "np_seal_turns": np_seal_turns,
        "end_turn_sleep": end_turn_sleep,
        "buff_turns": buff_turns,
        "card_lock": card_lock,
        "defense": defense,
        "heal": heal,
        "taunt_turns": min(taunt_turns, 10),
        "invul_turns": min(invul_turns, 10),
        "guts_hp": min(guts_hp, 20000),
        "def_up": min(def_up, 100),
    }


def parse_class_passive(svt: dict) -> dict:
    """Extract unconditional passive combat modifiers from Atlas Academy `classPassive`."""
    atk_up = 0
    card_up = [0, 0, 0]
    extra_up = 0
    np_dmg_up = 0
    crit_up = 0
    np_gain_up = 0
    np_per_turn = 0
    star_per_turn = 0
    flat_dmg = 0

    for cp in svt.get("classPassive") or []:
        for fn in cp.get("functions") or []:
            ftype = fn.get("funcType") or ""
            if ftype not in ("addState", "addStateShort"):
                continue
            tmode = fn.get("funcTargetType") or "self"
            if tmode == "enemy":
                continue
            svals = fn.get("svals") or []
            sval = svals[-1] if svals else {}
            rate = int(sval.get("Rate", 1000) or 1000)
            if rate < 500:
                continue
            val = int(sval.get("Value", 0) or 0)
            if val <= 0:
                continue
            for buff in fn.get("buffs") or []:
                if buff.get("ckOpIndv"):
                    continue
                btype = buff.get("type") or ""
                pct = val // 10
                if btype == "upAtk":
                    atk_up += pct
                elif btype == "upCommandall":
                    traits = {
                        t.get("id")
                        for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or [])
                        if isinstance(t, dict)
                    }
                    if TRAIT_ARTS in traits:
                        card_up[0] += pct
                    if TRAIT_QUICK in traits:
                        card_up[1] += pct
                    if TRAIT_BUSTER in traits:
                        card_up[2] += pct
                    if TRAIT_EXTRA in traits:
                        extra_up += pct
                elif btype == "upNpdamage":
                    np_dmg_up += pct
                elif btype == "upCriticaldamage":
                    crit_up += pct
                elif btype == "upDropnp":
                    np_gain_up += pct
                elif btype == "regainNp":
                    np_per_turn += max(1, val // 100)
                elif btype == "regainStar":
                    star_per_turn += val
                elif btype == "addDamage":
                    flat_dmg += val

    return {
        "atk_up": min(atk_up, 200),
        "card_up": [min(x, 200) for x in card_up],
        "extra_up": min(extra_up, 200),
        "np_dmg_up": min(np_dmg_up, 200),
        "crit_up": min(crit_up, 200),
        "np_gain_up": min(np_gain_up, 200),
        "np_per_turn": min(np_per_turn, 50),
        "star_per_turn": min(star_per_turn, 50),
        "flat_dmg": min(flat_dmg, 10_000),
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


def parse_alignment(svt: dict) -> int:
    """Return FGO Good/Evil axis alignment: 1=Good, 2=Neutral(Balanced), 3=Evil, 0=Other."""
    names = {t.get("name") for t in (svt.get("traits") or []) if isinstance(t, dict)}
    if "alignmentGood" in names:
        return 1
    if "alignmentEvil" in names:
        return 3
    if "alignmentBalanced" in names:
        return 2
    return 0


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
        alignment = parse_alignment(s)
        aliases = collect_aliases(s)
        name = aliases[0] if aliases else f"#{cid}"
        atk_max = int(s.get("atkMax") or 10000)
        np_type, np_color, np_mul = parse_np(s)

        raw_cards = s.get("cards") or []
        deck_cards = [CARD_COLOR_MAP.get(str(c).lower(), 0) for c in raw_cards[:5]]
        while len(deck_cards) < 5:
            deck_cards.append([0, 0, 1, 2, 2][len(deck_cards)])

        by_num_all: dict[int, list[dict]] = {1: [], 2: [], 3: []}
        for sk in s.get("skills") or []:
            num = int(sk.get("num") or 0)
            if num in (1, 2, 3):
                by_num_all[num].append(sk)
        for num in (1, 2, 3):
            by_num_all[num].sort(key=lambda x: (x.get("priority", 0), x.get("id", 0)))

        def empty_skill_dict() -> dict:
            return {
                "target": "TargetMode::SelfOnly",
                "np_charge": 0,
                "self_np_charge": 0,
                "np_cost": 0,
                "drains_self_np": False,
                "np_per_turn": 0,
                "np_gain_up": 0,
                "np_gain_party": False,
                "atk_up": 0,
                "card_up": [0, 0, 0],
                "extra_up": 0,
                "np_dmg_up": 0,
                "crit_up": 0,
                "star_gain": 0,
                "cooldown": 6,
                "cd_reduce": 0,
                "cd_reduce_self": False,
                "np_seal_turns": 0,
                "end_turn_sleep": False,
                "buff_turns": 0,
                "card_lock": False,
                "defense": False,
                "heal": False,
                "taunt_turns": 0,
                "invul_turns": 0,
                "guts_hp": 0,
                "def_up": 0,
            }

        # Detect ascension-gated dual-form skill kits (e.g. #444 U-Olga Marie:
        # Form 0 = Asc 1/2 [prio=1], Form 1 = Asc 3 [prio=2]).
        is_dual_asc = all(
            len(by_num_all[n]) >= 2
            and any("再临" in (x.get("detail") or "") for x in by_num_all[n])
            for n in (1, 2, 3)
        )
        parsed_skills = []
        parsed_alt_skills = [] if is_dual_asc else None
        for slot_idx, num in enumerate((1, 2, 3)):
            sks = by_num_all[num]
            if is_dual_asc:
                # Form 0 = lowest priority (Asc 1/2), Form 1 = highest priority (Asc 3)
                parsed_skills.append(parse_skill(sks[0], cid, slot_idx))
                parsed_alt_skills.append(parse_skill(sks[-1], cid, slot_idx))
            elif sks:
                parsed_skills.append(parse_skill(sks[-1], cid, slot_idx))
            else:
                parsed_skills.append(empty_skill_dict())

        extra_aoe = any(
            "额外攻击全体" in (p.get("detail") or "")
            for p in (s.get("classPassive") or []) + (s.get("extraPassive") or [])
        )
        passive = parse_class_passive(s)

        records.append(
            {
                "id": cid,
                "name": name,
                "aliases": aliases,
                "class_id": class_id,
                "alignment": alignment,
                "atk_max": atk_max,
                "np_type": np_type,
                "np_color": np_color,
                "np_mul": np_mul,
                "deck_cards": deck_cards,
                "extra_aoe": extra_aoe,
                "passive": passive,
                "skills": parsed_skills,
                "alt_skills": parsed_alt_skills,
            }
        )

    records.sort(key=lambda r: r["id"])
    print(f"Parsed {len(records)} playable CN servants.")

    lines = [
        "//! Auto-generated full FGO CN servant database from Atlas Academy static JSON export.",
        "//!",
        "//! Contains exact max ATK, NP type/color/Lv1 multiplier, 5-card deck distribution,",
        "//! CN name + ascension battle aliases, class ID, and structured Lv.10 1-3 skill effects",
        "//! (offense, NP charge/self-charge/cost/drain/regen, star gain, real cooldown & CD reduction,",
        "//! Extra card up, enemy NP seal, end-turn sleep demerit, survival) for all playable servants.",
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
        "    pub self_np_charge: i32,",
        "    pub np_cost: i32,",
        "    pub drains_self_np: bool,",
        "    pub np_per_turn: i32,",
        "    pub np_gain_up: i32,",
        "    pub np_gain_party: bool,",
        "    pub atk_up: i32,",
        "    pub card_up: [i32; 3],",
        "    pub extra_up: i32,",
        "    pub np_dmg_up: i32,",
        "    pub crit_up: i32,",
        "    pub star_gain: i32,",
        "    pub cooldown: u8,",
        "    pub cd_reduce: u8,",
        "    pub cd_reduce_self: bool,",
        "    pub np_seal_turns: u8,",
        "    pub end_turn_sleep: bool,",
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
        "        self_np_charge: 0,",
        "        np_cost: 0,",
        "        drains_self_np: false,",
        "        np_per_turn: 0,",
        "        np_gain_up: 0,",
        "        np_gain_party: false,",
        "        atk_up: 0,",
        "        card_up: [0, 0, 0],",
        "        extra_up: 0,",
        "        np_dmg_up: 0,",
        "        crit_up: 0,",
        "        star_gain: 0,",
        "        cooldown: 6,",
        "        cd_reduce: 0,",
        "        cd_reduce_self: false,",
        "        np_seal_turns: 0,",
        "        end_turn_sleep: false,",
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
        "            && self.self_np_charge == 0",
        "            && self.np_per_turn == 0",
        "            && self.np_gain_up == 0",
        "            && self.atk_up == 0",
        "            && self.card_up == [0, 0, 0]",
        "            && self.extra_up == 0",
        "            && self.np_dmg_up == 0",
        "            && self.crit_up == 0",
        "            && self.star_gain == 0",
        "            && self.cd_reduce == 0",
        "            && self.np_seal_turns == 0",
        "            && !self.card_lock",
        "            && !self.defense",
        "            && !self.heal",
        "            && self.taunt_turns == 0",
        "            && self.invul_turns == 0",
        "            && self.guts_hp == 0",
        "            && self.def_up == 0",
        "    }",
        "",
        "    pub fn has_np_gain_buff(&self) -> bool {",
        "        self.np_gain_up > 0",
        "    }",
        "",
        "    pub fn has_offense(&self) -> bool {",
        "        self.atk_up > 0",
        "            || self.card_up[0] > 0",
        "            || self.card_up[1] > 0",
        "            || self.card_up[2] > 0",
        "            || self.extra_up > 0",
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
        "            || self.np_seal_turns > 0",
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
        "pub const ALIGNMENT_OTHER: u8 = 0;",
        "pub const ALIGNMENT_GOOD: u8 = 1;",
        "pub const ALIGNMENT_NEUTRAL: u8 = 2;",
        "pub const ALIGNMENT_EVIL: u8 = 3;",
        "",
        "#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]",
        "pub struct PassiveEffect {",
        "    pub atk_up: i32,",
        "    pub card_up: [i32; 3],",
        "    pub extra_up: i32,",
        "    pub np_dmg_up: i32,",
        "    pub crit_up: i32,",
        "    pub np_gain_up: i32,",
        "    pub np_per_turn: i32,",
        "    pub star_per_turn: i32,",
        "    pub flat_dmg: i32,",
        "}",
        "",
        "impl PassiveEffect {",
        "    pub const EMPTY: Self = Self {",
        "        atk_up: 0,",
        "        card_up: [0, 0, 0],",
        "        extra_up: 0,",
        "        np_dmg_up: 0,",
        "        crit_up: 0,",
        "        np_gain_up: 0,",
        "        np_per_turn: 0,",
        "        star_per_turn: 0,",
        "        flat_dmg: 0,",
        "    };",
        "}",
        "",
        "#[allow(clippy::too_many_arguments)]",
        "const fn ps(",
        "    atk_up: i32,",
        "    card_up: [i32; 3],",
        "    extra_up: i32,",
        "    np_dmg_up: i32,",
        "    crit_up: i32,",
        "    np_gain_up: i32,",
        "    np_per_turn: i32,",
        "    star_per_turn: i32,",
        "    flat_dmg: i32,",
        ") -> PassiveEffect {",
        "    PassiveEffect {",
        "        atk_up,",
        "        card_up,",
        "        extra_up,",
        "        np_dmg_up,",
        "        crit_up,",
        "        np_gain_up,",
        "        np_per_turn,",
        "        star_per_turn,",
        "        flat_dmg,",
        "    }",
        "}",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct ExactServantProfile {",
        "    pub id: i32,",
        "    pub name: &'static str,",
        "    pub aliases: &'static [&'static str],",
        "    pub class_id: u8,",
        "    pub alignment: u8,",
        "    pub atk_max: i32,",
        "    pub np_type: u8,",
        "    pub np_color: u8,",
        "    pub np_mul: i32,",
        "    pub deck_cards: [u8; 5],",
        "    pub extra_aoe: bool,",
        "    pub passive: PassiveEffect,",
        "    pub skills: [SkillEffect; 3],",
        "    pub alt_skills: Option<[SkillEffect; 3]>,",
        "}",
        "",
        "#[allow(clippy::too_many_arguments)]",
        "const fn sk(",
        "    target: TargetMode,",
        "    np_charge: i32,",
        "    self_np_charge: i32,",
        "    np_cost: i32,",
        "    drains_self_np: bool,",
        "    np_per_turn: i32,",
        "    np_gain_up: i32,",
        "    np_gain_party: bool,",
        "    atk_up: i32,",
        "    card_up: [i32; 3],",
        "    extra_up: i32,",
        "    np_dmg_up: i32,",
        "    crit_up: i32,",
        "    star_gain: i32,",
        "    cooldown: u8,",
        "    cd_reduce: u8,",
        "    cd_reduce_self: bool,",
        "    np_seal_turns: u8,",
        "    end_turn_sleep: bool,",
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
        "        self_np_charge,",
        "        np_cost,",
        "        drains_self_np,",
        "        np_per_turn,",
        "        np_gain_up,",
        "        np_gain_party,",
        "        atk_up,",
        "        card_up,",
        "        extra_up,",
        "        np_dmg_up,",
        "        crit_up,",
        "        star_gain,",
        "        cooldown,",
        "        cd_reduce,",
        "        cd_reduce_self,",
        "        np_seal_turns,",
        "        end_turn_sleep,",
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

    def fmt_sk(s: dict) -> str:
        c = s["card_up"]
        return (
            f"sk({s['target']}, {s['np_charge']}, {s['self_np_charge']}, {s['np_cost']}, "
            f"{str(s['drains_self_np']).lower()}, {s['np_per_turn']}, {s['np_gain_up']}, "
            f"{str(s['np_gain_party']).lower()}, {s['atk_up']}, [{c[0]}, {c[1]}, {c[2]}], "
            f"{s['extra_up']}, {s['np_dmg_up']}, {s['crit_up']}, {s['star_gain']}, "
            f"{s['cooldown']}, {s['cd_reduce']}, {str(s['cd_reduce_self']).lower()}, "
            f"{s['np_seal_turns']}, {str(s['end_turn_sleep']).lower()}, {s['buff_turns']}, "
            f"{str(s['card_lock']).lower()}, {str(s['defense']).lower()}, {str(s['heal']).lower()}, "
            f"{s['taunt_turns']}, {s['invul_turns']}, {s['guts_hp']}, {s['def_up']})"
        )

    def fmt_ps(p: dict) -> str:
        c = p["card_up"]
        return (
            f"ps({p['atk_up']}, [{c[0]}, {c[1]}, {c[2]}], {p['extra_up']}, "
            f"{p['np_dmg_up']}, {p['crit_up']}, {p['np_gain_up']}, "
            f"{p['np_per_turn']}, {p['star_per_turn']}, {p['flat_dmg']})"
        )

    for r in records:
        sk_strs = [fmt_sk(s) for s in r["skills"]]
        if r["alt_skills"] is not None:
            alt_strs = [fmt_sk(s) for s in r["alt_skills"]]
            alt_lit = f"Some([{alt_strs[0]}, {alt_strs[1]}, {alt_strs[2]}])"
        else:
            alt_lit = "None"
        alias_lit = ", ".join(f'"{a}"' for a in r["aliases"])
        dc = r["deck_cards"]
        lines.append(
            f'    ExactServantProfile {{ id: {r["id"]}, name: "{r["name"]}", '
            f'aliases: &[{alias_lit}], '
            f'class_id: {r["class_id"]}, alignment: {r["alignment"]}, atk_max: {r["atk_max"]}, np_type: {r["np_type"]}, '
            f'np_color: {r["np_color"]}, np_mul: {r["np_mul"]}, '
            f'deck_cards: [{dc[0]}, {dc[1]}, {dc[2]}, {dc[3]}, {dc[4]}], '
            f'extra_aoe: {str(r["extra_aoe"]).lower()}, '
            f'passive: {fmt_ps(r["passive"])}, '
            f'skills: [{sk_strs[0]}, {sk_strs[1]}, {sk_strs[2]}], '
            f'alt_skills: {alt_lit} }},'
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
            "pub fn skill_effect_for_form(spec: ServantSpec, skill_idx: usize, form: u8) -> SkillEffect {",
            "    if skill_idx >= 3 {",
            "        return SkillEffect::EMPTY;",
            "    }",
            "    if let Some(profile) = find_exact_profile(spec.id) {",
            "        if form > 0 {",
            "            if let Some(alt) = profile.alt_skills {",
            "                return alt[skill_idx];",
            "            }",
            "        }",
            "        return profile.skills[skill_idx];",
            "    }",
            "    skill_effect_for(spec, skill_idx)",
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
            "pub fn parse_class_id(c: &str) -> Option<u8> {",
            "    let low = c.to_ascii_lowercase();",
            "    if c.contains(\"盾\") || low.contains(\"shielder\") { Some(0) }",
            "    else if c.contains(\"剑\") || low.contains(\"saber\") { Some(1) }",
            "    else if c.contains(\"弓\") || low.contains(\"archer\") { Some(2) }",
            "    else if c.contains(\"枪\") || low.contains(\"lancer\") { Some(3) }",
            "    else if c.contains(\"骑\") || low.contains(\"rider\") { Some(4) }",
            "    else if c.contains(\"魔术\") || c.contains(\"魔木\") || c.contains(\"术师\") || c.contains(\"术\") || low.contains(\"caster\") { Some(5) }",
            "    else if c.contains(\"暗\") || c.contains(\"杀\") || low.contains(\"assassin\") { Some(6) }",
            "    else if c.contains(\"狂\") || low.contains(\"berserker\") { Some(7) }",
            "    else if c.contains(\"裁\") || low.contains(\"ruler\") { Some(8) }",
            "    else if c.contains(\"复仇\") || low.contains(\"avenger\") { Some(9) }",
            "    else if c.contains(\"他人格\") || c.contains(\"丑\") || low.contains(\"alterego\") { Some(10) }",
            "    else if c.contains(\"月之\") || c.contains(\"之癌\") || c.contains(\"月\") || low.contains(\"mooncancer\") { Some(11) }",
            "    else if c.contains(\"降临\") || c.contains(\"外\") || low.contains(\"foreigner\") { Some(12) }",
            "    else if c.contains(\"伪\") || low.contains(\"pretender\") { Some(13) }",
            "    else if c.contains(\"兽\") || low.contains(\"beast\") { Some(14) }",
            "    else { None }",
            "}",
            "",
            "/// Standard FGO offensive class affinity multiplier (`attacker_class` hitting `enemy_class`).",
            "pub fn class_advantage_mul(attacker_class: u8, enemy_class: u8) -> f64 {",
            "    match (attacker_class, enemy_class) {",
            "        (1, 3) | (2, 1) | (3, 2) | (4, 5) | (5, 6) | (6, 4) => 2.0,",
            "        (1, 2) | (2, 3) | (3, 1) | (4, 6) | (5, 4) | (6, 5) => 0.5,",
            "        (7, 12) => 0.5,",
            "        (7, _) => 1.5,",
            "        (10, 4 | 5 | 6) => 1.5,",
            "        (10, 1 | 2 | 3) => 0.5,",
            "        (13, 1 | 2 | 3) => 1.5,",
            "        (13, 4 | 5 | 6) => 0.5,",
            "        (9, 8) | (11, 9) | (8, 11) | (12, 7 | 12) => 2.0,",
            "        (14, 1..=7) => 1.5,",
            "        (_, 8) => 0.5,",
            "        _ => 1.0,",
            "    }",
            "}",
            "",
            "/// Preferred Support class-filter tab to counter `enemy_class` (falls back to `berserker`).",
            "pub fn counter_support_tab(enemy_class: u8) -> &'static str {",
            "    match enemy_class {",
            "        1 => \"archer\",",
            "        2 => \"lancer\",",
            "        3 => \"saber\",",
            "        4 => \"assassin\",",
            "        5 => \"rider\",",
            "        6 => \"caster\",",
            "        _ => \"berserker\",",
            "    }",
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
            "        .map(|c| match c as u32 {",
            "            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),",
            "            _ => c,",
            "        })",
            "        .skip_while(|c| c.is_ascii_digit() || c.is_whitespace())",
            "        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '・' | '。' | '.' | '-' | '—' | '－'))",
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
            "        assert_eq!(lookup_servant_id_by_ocr(\"等级120 U-奥尔加玛丽\", \"兽\"), Some(444));",
            "    }",
            "",
            "    #[test]",
            "    fn exact_profiles_preserve_physics_primitives_and_survival_fields() {",
            "        let ciel = find_exact_profile(418).unwrap();",
            "        assert_eq!(ciel.skills[1].buff_turns, 3);",
            "        assert_eq!(ciel.skills[0].np_per_turn, 10);",
            "        let ibuki = find_exact_profile(355).unwrap();",
            "        assert_eq!(ibuki.skills[0].buff_turns, 3);",
            "        assert_eq!(ibuki.skills[1].buff_turns, 3);",
            "        assert_eq!(ibuki.skills[1].cd_reduce, 1);",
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
            "        let castoria = find_exact_profile(284).unwrap();",
            "        assert_eq!(castoria.skills[1].np_gain_up, 30);",
            "        assert!(castoria.skills[1].np_gain_party);",
            "        assert_eq!(castoria.skills[1].buff_turns, 3);",
            "        let olga = find_exact_profile(444).unwrap();",
            "        assert_eq!(olga.skills[0].star_gain, 50);",
            "        assert_eq!(olga.skills[0].cd_reduce, 2);",
            "        assert!(olga.skills[0].cd_reduce_self);",
            "        assert_eq!(olga.skills[0].np_seal_turns, 1);",
            "        assert_eq!(olga.skills[1].self_np_charge, 20);",
            "        assert_eq!(olga.skills[1].np_charge, 30);",
            "        assert_eq!(olga.skills[2].np_cost, 100);",
            "        assert!(olga.skills[2].drains_self_np);",
            "        assert_eq!(olga.skills[2].card_up, [0, 0, 30]);",
            "        assert_eq!(olga.skills[2].extra_up, 100);",
            "        let oberon = find_exact_profile(316).unwrap();",
            "        assert!(oberon.skills[2].end_turn_sleep);",
            "        assert_eq!(oberon.skills[2].cooldown, 8);",
            "        let koyan = find_exact_profile(314).unwrap();",
            "        assert_eq!(koyan.skills[0].cd_reduce, 2);",
            "        assert!(!koyan.skills[0].cd_reduce_self);",
            "        assert_eq!(castoria.alignment, ALIGNMENT_GOOD);",
            "        assert_eq!(ciel.alignment, ALIGNMENT_GOOD);",
            "        assert_ne!(ibuki.alignment, ALIGNMENT_GOOD);",
            "        assert_eq!(find_exact_profile(309).unwrap().alignment, ALIGNMENT_EVIL);",
            "        assert_eq!(parse_class_id(\"berserker\"), Some(7));",
            "        assert_eq!(class_advantage_mul(6, 4), 2.0);",
            "        assert_eq!(counter_support_tab(4), \"assassin\");",
            "        // Class Passive physics primitives from Atlas Academy",
            "        assert_eq!(castoria.passive.card_up[0], 12);",
            "        assert_eq!(castoria.passive.crit_up, 10);",
            "        assert_eq!(ciel.passive.crit_up, 12);",
            "        assert_eq!(olga.passive.card_up[0], 10);",
            "        assert_eq!(olga.passive.flat_dmg, 250);",
            "        let dioscuri = find_exact_profile(278).unwrap();",
            "        assert_eq!(dioscuri.passive.card_up, [0, 8, 7]);",
            "        assert_eq!(dioscuri.passive.np_per_turn, 3);",
            "        assert_eq!(dioscuri.passive.np_gain_up, 5);",
            "        assert_eq!(dioscuri.passive.flat_dmg, 225);",
            "    }",
            "}",
        ]
    )

    OUT_RS.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"Wrote {OUT_RS} ({OUT_RS.stat().st_size / 1024:.1f} KB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
