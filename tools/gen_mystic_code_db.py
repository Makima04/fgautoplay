#!/usr/bin/env python3
"""Generate Rust exact CN Mystic Code database (all 26 Mystic Codes, 3 skills each, Lv.1..=10)
from Atlas Academy static CN JSON export (`tools/.cache/nice_mystic_code_cn.json`).
"""

from __future__ import annotations

import json
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CACHE_PATH = ROOT / "tools" / ".cache" / "nice_mystic_code_cn.json"
OUT_RS = ROOT / "rust" / "crates" / "fgo-battle" / "src" / "mystic_codes.rs"
URL_CN = "https://api.atlasacademy.io/export/CN/nice_mystic_code.json"

ALIASES: dict[int, list[str]] = {
    1: ["魔术礼装·迦勒底", "迦勒底", "初始服", "初始礼装"],
    20: ["魔术礼装·迦勒底战斗服", "迦勒底战斗服", "战斗服", "换人服"],
    30: ["魔术礼装·魔术协会制服", "魔术协会制服", "魔术协会", "协会服", "洗牌服"],
    40: ["魔术礼装·阿特拉斯院制服", "阿特拉斯院制服", "阿特拉斯院", "CD服"],
    50: ["金色庆典"],
    60: ["王室品牌"],
    70: ["明亮夏日"],
    80: ["月之海的记忆"],
    90: ["月之背面的记忆"],
    100: ["2004年的碎片", "2004年的断片", "2004"],
    110: ["魔术礼装·极地用迦勒底制服", "极地用迦勒底制服", "极地服"],
    120: ["热带夏日"],
    130: ["华美的新年"],
    150: ["迦勒底船长"],
    160: ["第五真说要素环境用迦勒底制服", "第五真说"],
    170: ["迦勒底探险者"],
    190: ["万圣节王室成员"],
    210: ["决战用迦勒底制服", "决战服"],
    240: ["总耶高中校服"],
    260: ["新春装束"],
    330: ["夏日街头"],
    340: ["白色圣诞节"],
    360: ["三咲高中校服"],
    410: ["冬日便装"],
    430: ["浅葱的队服"],
    440: ["普通迦勒底制服"],
}


def fetch_mystic_codes() -> list[dict]:
    if CACHE_PATH.is_file() and CACHE_PATH.stat().st_size > 10_000:
        print(f"Using cached {CACHE_PATH}")
        return json.loads(CACHE_PATH.read_text(encoding="utf-8"))
    CACHE_PATH.parent.mkdir(parents=True, exist_ok=True)
    req = urllib.request.Request(URL_CN, headers={"User-Agent": "fgo_autoplay/1.0"})
    with urllib.request.urlopen(req, timeout=30) as resp:
        raw = resp.read()
    CACHE_PATH.write_bytes(raw)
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


def parse_skill(sk: dict) -> dict:
    best_target = "TargetMode::SelfOnly"
    cds = [int(x) for x in (sk.get("coolDown") or [15] * 10)[:10]]
    while len(cds) < 10:
        cds.append(cds[-1] if cds else 15)

    np_charge = [0] * 10
    atk_up = [0] * 10
    arts_up = [0] * 10
    quick_up = [0] * 10
    buster_up = [0] * 10
    np_dmg_up = [0] * 10
    crit_up = [0] * 10
    np_gain_up = [0] * 10
    heal_hp = [0] * 10
    guts_hp = [0] * 10
    stars = [0] * 10
    buff_turns = 0
    invul_turns = 0
    cd_reduce = 0
    enemy_stun = False
    enemy_np_drain = 0
    cleanse = False
    is_card_shuffle = False
    is_order_change = False

    for fn in sk.get("functions") or []:
        ftype = fn.get("funcType") or ""
        t_raw = fn.get("funcTargetType") or "self"
        svals = fn.get("svals") or []
        vals = [int((svals[i] if i < len(svals) else svals[-1]).get("Value", 0) or 0) for i in range(10)] if svals else [0] * 10
        turns_last = int((svals[-1] if svals else {}).get("Turn", 0) or 0)

        # Skip dummy ptAll Value=0 gainStar helper nodes.
        if ftype == "gainStar" and t_raw == "ptAll" and all(v == 0 for v in vals):
            continue

        tmode = map_target(t_raw)
        if target_priority(tmode) > target_priority(best_target) or best_target == "TargetMode::SelfOnly":
            if tmode != "TargetMode::SelfOnly":
                best_target = tmode

        if ftype == "replaceMember":
            is_order_change = True
        elif ftype == "cardReset":
            is_card_shuffle = True
        elif ftype == "subState":
            cleanse = True
        elif ftype == "shortenSkill":
            cd_reduce = max(cd_reduce, vals[-1])
        elif ftype == "delayNpturn":
            enemy_np_drain = max(enemy_np_drain, vals[-1])
        elif ftype == "gainNp":
            for i in range(10):
                np_charge[i] += vals[i] // 100
        elif ftype == "gainHp":
            for i in range(10):
                heal_hp[i] += vals[i]
        elif ftype == "gainStar":
            for i in range(10):
                stars[i] += vals[i]
        elif ftype in ("addState", "addStateShort"):
            bnames = [b.get("name", "") for b in (fn.get("buffs") or [])]
            for b in bnames:
                if b == "攻击力提升":
                    for i in range(10):
                        atk_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "技提升":
                    for i in range(10):
                        arts_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "迅提升":
                    for i in range(10):
                        quick_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "力提升":
                    for i in range(10):
                        buster_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "宝具威力提升":
                    for i in range(10):
                        np_dmg_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "暴击威力提升":
                    for i in range(10):
                        crit_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "宝具值获取提升":
                    for i in range(10):
                        np_gain_up[i] += vals[i] // 10
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b in ("回避", "无敌"):
                    # Count=1 evade over 3 turns provides 1 turn of reliable protection in sim.
                    invul_turns = max(invul_turns, 1 if turns_last <= 0 else min(turns_last, 2))
                elif b == "毅力":
                    for i in range(10):
                        guts_hp[i] += vals[i]
                    buff_turns = max(buff_turns, max(1, turns_last))
                elif b == "晕眩":
                    enemy_stun = True
                elif b == "每回合回复生命值":
                    for i in range(10):
                        heal_hp[i] += vals[i] * max(1, turns_last)
                    buff_turns = max(buff_turns, max(1, turns_last))

    return {
        "name": sk.get("name") or "",
        "target": best_target,
        "cooldowns": cds,
        "np_charge": np_charge,
        "atk_up": atk_up,
        "arts_up": arts_up,
        "quick_up": quick_up,
        "buster_up": buster_up,
        "np_dmg_up": np_dmg_up,
        "crit_up": crit_up,
        "np_gain_up": np_gain_up,
        "heal_hp": heal_hp,
        "guts_hp": guts_hp,
        "stars": stars,
        "buff_turns": buff_turns,
        "invul_turns": invul_turns,
        "cd_reduce": cd_reduce,
        "enemy_stun": enemy_stun,
        "enemy_np_drain": enemy_np_drain,
        "cleanse": cleanse,
        "is_card_shuffle": is_card_shuffle,
        "is_order_change": is_order_change,
    }


def fmt_arr(arr: list[int]) -> str:
    return "[" + ", ".join(str(x) for x in arr) + "]"


def esc(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"')


def generate() -> None:
    raw = fetch_mystic_codes()
    lines: list[str] = [
        "//! Auto-generated full FGO CN Mystic Code (魔术礼装) database from Atlas Academy JSON.",
        "//!",
        "//! Contains all 26 CN Mystic Codes with exact Lv.1..=10 skill values, cooldowns, targets,",
        "//! and CN OCR name/alias matching.",
        "//! Regenerate via: `python3 tools/gen_mystic_code_db.py`",
        "",
        "use crate::skill_effects::TargetMode;",
        "",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct MasterSkillEffect {",
        "    pub target: TargetMode,",
        "    pub cooldown: u8,",
        "    pub np_charge: i32,",
        "    pub atk_up: i32,",
        "    pub card_up: [i32; 3],",
        "    pub np_dmg_up: i32,",
        "    pub crit_up: i32,",
        "    pub np_gain_up: i32,",
        "    pub buff_turns: u8,",
        "    pub heal_hp: i32,",
        "    pub invul_turns: u8,",
        "    pub guts_hp: i32,",
        "    pub stars: i32,",
        "    pub cd_reduce: u8,",
        "    pub enemy_stun: bool,",
        "    pub enemy_np_drain: i32,",
        "    pub cleanse: bool,",
        "    pub is_card_shuffle: bool,",
        "    pub is_order_change: bool,",
        "}",
        "",
        "impl MasterSkillEffect {",
        "    pub fn has_offense(self) -> bool {",
        "        self.atk_up > 0",
        "            || self.card_up != [0, 0, 0]",
        "            || self.np_dmg_up > 0",
        "            || self.crit_up > 0",
        "            || self.np_gain_up > 0",
        "            || self.stars > 0",
        "    }",
        "",
        "    pub fn offense_value(self, card_color: usize) -> i32 {",
        "        let c = card_color.min(2);",
        "        self.atk_up + self.card_up[c] + self.np_dmg_up + self.np_gain_up / 2 + self.crit_up / 4 + self.stars",
        "    }",
        "",
        "    pub fn has_survival(self) -> bool {",
        "        self.heal_hp > 0",
        "            || self.invul_turns > 0",
        "            || self.guts_hp > 0",
        "            || self.enemy_stun",
        "            || self.enemy_np_drain > 0",
        "    }",
        "}",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct MasterSkillSpec {",
        "    pub name: &'static str,",
        "    pub target: TargetMode,",
        "    pub cooldowns: [u8; 10],",
        "    pub np_charge: [i32; 10],",
        "    pub atk_up: [i32; 10],",
        "    pub arts_up: [i32; 10],",
        "    pub quick_up: [i32; 10],",
        "    pub buster_up: [i32; 10],",
        "    pub np_dmg_up: [i32; 10],",
        "    pub crit_up: [i32; 10],",
        "    pub np_gain_up: [i32; 10],",
        "    pub heal_hp: [i32; 10],",
        "    pub guts_hp: [i32; 10],",
        "    pub stars: [i32; 10],",
        "    pub buff_turns: u8,",
        "    pub invul_turns: u8,",
        "    pub cd_reduce: u8,",
        "    pub enemy_stun: bool,",
        "    pub enemy_np_drain: i32,",
        "    pub cleanse: bool,",
        "    pub is_card_shuffle: bool,",
        "    pub is_order_change: bool,",
        "}",
        "",
        "impl MasterSkillSpec {",
        "    pub fn at_level(&self, level: u8) -> MasterSkillEffect {",
        "        let idx = (level.clamp(1, 10) - 1) as usize;",
        "        MasterSkillEffect {",
        "            target: self.target,",
        "            cooldown: self.cooldowns[idx],",
        "            np_charge: self.np_charge[idx],",
        "            atk_up: self.atk_up[idx],",
        "            card_up: [self.arts_up[idx], self.quick_up[idx], self.buster_up[idx]],",
        "            np_dmg_up: self.np_dmg_up[idx],",
        "            crit_up: self.crit_up[idx],",
        "            np_gain_up: self.np_gain_up[idx],",
        "            buff_turns: self.buff_turns,",
        "            heal_hp: self.heal_hp[idx],",
        "            invul_turns: self.invul_turns,",
        "            guts_hp: self.guts_hp[idx],",
        "            stars: self.stars[idx],",
        "            cd_reduce: self.cd_reduce,",
        "            enemy_stun: self.enemy_stun,",
        "            enemy_np_drain: self.enemy_np_drain,",
        "            cleanse: self.cleanse,",
        "            is_card_shuffle: self.is_card_shuffle,",
        "            is_order_change: self.is_order_change,",
        "        }",
        "    }",
        "}",
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct MysticCodeDef {",
        "    pub id: u32,",
        "    pub name: &'static str,",
        "    pub aliases: &'static [&'static str],",
        "    pub skills: [MasterSkillSpec; 3],",
        "}",
        "",
        "pub const MYSTIC_CODES: &[MysticCodeDef] = &[",
    ]

    for mc in sorted(raw, key=lambda m: int(m["id"])):
        mc_id = int(mc["id"])
        mc_name = mc.get("name") or ""
        aliases = list(dict.fromkeys([mc_name, *ALIASES.get(mc_id, [])]))
        skills = [parse_skill(s) for s in (mc.get("skills") or [])[:3]]
        alias_str = ", ".join(f'"{esc(a)}"' for a in aliases)
        lines.append("    MysticCodeDef {")
        lines.append(f'        id: {mc_id},')
        lines.append(f'        name: "{esc(mc_name)}",')
        lines.append(f'        aliases: &[{alias_str}],')
        lines.append("        skills: [")
        for s in skills:
            lines.append("            MasterSkillSpec {")
            lines.append(f'                name: "{esc(s["name"])}",')
            lines.append(f'                target: {s["target"]},')
            lines.append(f'                cooldowns: {fmt_arr(s["cooldowns"])},')
            lines.append(f'                np_charge: {fmt_arr(s["np_charge"])},')
            lines.append(f'                atk_up: {fmt_arr(s["atk_up"])},')
            lines.append(f'                arts_up: {fmt_arr(s["arts_up"])},')
            lines.append(f'                quick_up: {fmt_arr(s["quick_up"])},')
            lines.append(f'                buster_up: {fmt_arr(s["buster_up"])},')
            lines.append(f'                np_dmg_up: {fmt_arr(s["np_dmg_up"])},')
            lines.append(f'                crit_up: {fmt_arr(s["crit_up"])},')
            lines.append(f'                np_gain_up: {fmt_arr(s["np_gain_up"])},')
            lines.append(f'                heal_hp: {fmt_arr(s["heal_hp"])},')
            lines.append(f'                guts_hp: {fmt_arr(s["guts_hp"])},')
            lines.append(f'                stars: {fmt_arr(s["stars"])},')
            lines.append(f'                buff_turns: {s["buff_turns"]},')
            lines.append(f'                invul_turns: {s["invul_turns"]},')
            lines.append(f'                cd_reduce: {s["cd_reduce"]},')
            lines.append(f'                enemy_stun: {str(s["enemy_stun"]).lower()},')
            lines.append(f'                enemy_np_drain: {s["enemy_np_drain"]},')
            lines.append(f'                cleanse: {str(s["cleanse"]).lower()},')
            lines.append(f'                is_card_shuffle: {str(s["is_card_shuffle"]).lower()},')
            lines.append(f'                is_order_change: {str(s["is_order_change"]).lower()},')
            lines.append("            },")
        lines.append("        ],")
        lines.append("    },")

    lines.extend([
        "];",
        "",
        "pub fn all_mystic_codes() -> &'static [MysticCodeDef] {",
        "    MYSTIC_CODES",
        "}",
        "",
        "pub fn find_mystic_code(id: u32) -> Option<&'static MysticCodeDef> {",
        "    MYSTIC_CODES.iter().find(|mc| mc.id == id)",
        "}",
        "",
        "pub fn master_skill_effect(mc_id: u32, level: u8, skill: usize) -> Option<MasterSkillEffect> {",
        "    let mc = find_mystic_code(mc_id)?;",
        "    mc.skills.get(skill).map(|s| s.at_level(level))",
        "}",
        "",
        "fn norm_mc_name(s: &str) -> String {",
        "    s.chars()",
        "        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '・' | '.' | '-' | '_' | '：' | ':'))",
        "        .flat_map(|c| c.to_lowercase())",
        "        .collect()",
        "}",
        "",
        "pub fn find_mystic_code_by_name(ocr_text: &str) -> Option<&'static MysticCodeDef> {",
        "    let norm = norm_mc_name(ocr_text);",
        "    if norm.chars().count() < 2 {",
        "        return None;",
        "    }",
        "    let stripped = norm.strip_prefix(\"魔术礼装\").unwrap_or(&norm);",
        "    // 1. Exact normalized match against official name or alias.",
        "    for mc in MYSTIC_CODES {",
        "        for &alias in mc.aliases {",
        "            let a_norm = norm_mc_name(alias);",
        "            let a_stripped = a_norm.strip_prefix(\"魔术礼装\").unwrap_or(&a_norm);",
        "            if norm == a_norm || stripped == a_stripped {",
        "                return Some(mc);",
        "            }",
        "        }",
        "    }",
        "    // 2. Longest containment match (handles OCR prefixes/suffixes or truncated prefix).",
        "    let mut best: Option<(&'static MysticCodeDef, usize)> = None;",
        "    for mc in MYSTIC_CODES {",
        "        for &alias in mc.aliases {",
        "            let a_norm = norm_mc_name(alias);",
        "            let a_stripped = a_norm.strip_prefix(\"魔术礼装\").unwrap_or(&a_norm);",
        "            if a_stripped.chars().count() < 2 {",
        "                continue;",
        "            }",
        "            if stripped.contains(a_stripped) || a_stripped.contains(stripped) {",
        "                let score = a_stripped.chars().count();",
        "                if best.is_none_or(|(_, bs)| score > bs) {",
        "                    best = Some((mc, score));",
        "                }",
        "            }",
        "        }",
        "    }",
        "    best.map(|(mc, _)| mc)",
        "}",
        "",
        "pub fn find_mystic_code_by_skills(skill_names: &[String; 3]) -> Option<&'static MysticCodeDef> {",
        "    let norms: Vec<String> = skill_names.iter().map(|s| norm_mc_name(s)).collect();",
        "    if norms.iter().all(|s| s.is_empty()) {",
        "        return None;",
        "    }",
        "    let mut best: Option<(&'static MysticCodeDef, usize)> = None;",
        "    for mc in MYSTIC_CODES {",
        "        let mut hits = 0usize;",
        "        for i in 0..3 {",
        "            let sn = norm_mc_name(mc.skills[i].name);",
        "            if !norms[i].is_empty() && !sn.is_empty() && (norms[i].contains(&sn) || sn.contains(&norms[i])) {",
        "                hits += 1;",
        "            }",
        "        }",
        "        if hits >= 2 && best.is_none_or(|(_, bh)| hits > bh) {",
        "            best = Some((mc, hits));",
        "        }",
        "    }",
        "    best.map(|(mc, _)| mc)",
        "}",
        "",
        "#[cfg(test)]",
        "mod tests {",
        "    use super::*;",
        "",
        "    #[test]",
        "    fn mystic_code_db_covers_core_cn_uniforms_with_exact_scaling() {",
        "        assert_eq!(all_mystic_codes().len(), 26);",
        "",
        "        // 1: 魔术礼装·迦勒底 (Lv1/Lv10 S2 ATK +30%/+50%, S1 Heal 1000/3000)",
        "        let s1_lv1 = master_skill_effect(1, 1, 0).unwrap();",
        "        let s1_lv10 = master_skill_effect(1, 10, 0).unwrap();",
        "        assert_eq!(s1_lv1.heal_hp, 1000);",
        "        assert_eq!(s1_lv10.heal_hp, 3000);",
        "        let s2_lv1 = master_skill_effect(1, 1, 1).unwrap();",
        "        let s2_lv10 = master_skill_effect(1, 10, 1).unwrap();",
        "        assert_eq!(s2_lv1.atk_up, 30);",
        "        assert_eq!(s2_lv10.atk_up, 50);",
        "        assert_eq!(s2_lv10.cooldown, 13);",
        "",
        "        // 30: 魔术协会制服 (S2 灵子转让 fixed 20% NP, S3 洗牌)",
        "        let ma_s2 = master_skill_effect(30, 3, 1).unwrap();",
        "        assert_eq!(ma_s2.np_charge, 20);",
        "        assert_eq!(ma_s2.target, TargetMode::SingleAlly);",
        "        assert!(master_skill_effect(30, 3, 2).unwrap().is_card_shuffle);",
        "",
        "        // 40: 阿特拉斯院制服 (S3 梅杰德之眼 -2 CD)",
        "        let atlas_s3 = master_skill_effect(40, 1, 2).unwrap();",
        "        assert_eq!(atlas_s3.cd_reduce, 2);",
        "        assert_eq!(atlas_s3.target, TargetMode::SingleAlly);",
        "",
        "        // 100: 2004年的碎片 (Lv10 S1 NP dmg +50%, S3 NP gain +50%)",
        "        assert_eq!(master_skill_effect(100, 10, 0).unwrap().np_dmg_up, 50);",
        "        assert_eq!(master_skill_effect(100, 10, 2).unwrap().np_gain_up, 50);",
        "",
        "        // 210: 决战用迦勒底制服 (Lv10 S1 Party ATK +20% / NP dmg +20%, S3 Order Change)",
        "        let dec_s1 = master_skill_effect(210, 10, 0).unwrap();",
        "        assert_eq!(dec_s1.target, TargetMode::Party);",
        "        assert_eq!(dec_s1.atk_up, 20);",
        "        assert_eq!(dec_s1.np_dmg_up, 20);",
        "        assert!(master_skill_effect(210, 10, 2).unwrap().is_order_change);",
        "",
        "        // 410: 冬日便装 (S1 Party Arts+Quick, S2 Evade+Stars, S3 Party Heal+10% NP)",
        "        let win_s1 = master_skill_effect(410, 1, 0).unwrap();",
        "        assert_eq!(win_s1.card_up, [10, 10, 0]);",
        "        let win_s3 = master_skill_effect(410, 1, 2).unwrap();",
        "        assert_eq!(win_s3.target, TargetMode::Party);",
        "        assert_eq!(win_s3.np_charge, 10);",
        "        assert_eq!(win_s3.heal_hp, 1000);",
        "    }",
        "",
        "    #[test]",
        "    fn ocr_name_and_skill_matching_handles_variants() {",
        "        assert_eq!(find_mystic_code_by_name(\"魔术礼装·魔术协会制服\").unwrap().id, 30);",
        "        assert_eq!(find_mystic_code_by_name(\"魔术礼装 魔术协会制服\").unwrap().id, 30);",
        "        assert_eq!(find_mystic_code_by_name(\"金色庆典\").unwrap().id, 50);",
        "        assert_eq!(find_mystic_code_by_name(\"冬日便装\").unwrap().id, 410);",
        "        assert_eq!(find_mystic_code_by_name(\"2004年的断片\").unwrap().id, 100);",
        "        let skills = [\"全体回复\".into(), \"灵子转让\".into(), \"洗牌\".into()];",
        "        assert_eq!(find_mystic_code_by_skills(&skills).unwrap().id, 30);",
        "    }",
        "}",
        "",
    ])

    OUT_RS.write_text("\n".join(lines), encoding="utf-8")
    print(f"Generated {OUT_RS} ({len(raw)} mystic codes)")


if __name__ == "__main__":
    generate()
