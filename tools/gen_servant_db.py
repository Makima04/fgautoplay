#!/usr/bin/env python3
"""Generate Rust exact servant database (`rust/crates/fgo-battle/src/skill_effects.rs`)
from Atlas Academy static CN JSON export (`tools/.cache/nice_servant_cn.json`).

Single source of truth for all 447+ playable CN servants:
- Exact ATK, class ID (incl. Beast / UnBeast), alignment, attribute, traits bitmask
- Exact Lv.1..5 NP damage multipliers, OC1..5 / Lv.1..5 super-effective curves, hit
  distributions, per-card/NP base NP gain rates, card hit counts, and dual-form NPs
- Full structured Lv.10 + Lv.1 skill effects, real cooldowns (incl. 0-2T), NP dmg boost
  (`buffRate`), trait/universal powermods (`upDamage`), enemy DEF/card-resist debuffs,
  OC up (`upChagetd`), on-card NP charge, delayed triggers, end-turn sacrifice/retreat,
  transform forms, multi-target party+self buff splits, class passives, and CN OCR aliases.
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
    "unBeastOlgaMarie": 15,
}

ATTR_MAP: dict[str, int] = {
    "sky": 1,
    "earth": 2,
    "human": 3,
    "man": 3,
    "star": 4,
    "beast": 5,
}

# Bits 0..23 match `tools/sync_quest_waves.py` (`chaldea_quests.json` & `data/quests/main/*.json`).
# Bits 24..30 extend trait matching for powermods / dynamic enemy class & mortal-human checks.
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
    "weaktoenumaelish": 1 << 23,
    # Extended bits (24..30)
    "alignmentgood": 1 << 24,
    "alignmentbalanced": 1 << 25,
    "alignmentneutral": 1 << 25,
    "human": 1 << 26,
    "shadow": 1 << 29,
    "livinghuman": 1 << 30,
    "summermodeservant": 1 << 31,
    "buffnegativeeffect": 1 << 32,
    "buffguts": 1 << 33,
    "genderunknown": 1 << 34,
    "ryozanpaku": 1 << 35,
    "attributestar": 1 << 36,
    # Composite Atlas traits mapped to their constituent bits
    "skyorearthexceptpseudoanddemiservant": (1 << 16) | (1 << 17),
    "divineordemonorundead": (1 << 0) | (1 << 4) | (1 << 10),
    "knightsoftheround": 1 << 14,  # Fae / Round Table (Morgan NP shares both)
    "greekmythologymales": 1 << 5,
}

SEVEN_CLASS_TRAITS = {
    "classsaber", "classarcher", "classlancer",
    "classrider", "classcaster", "classassassin", "classberserker",
}
EXTRA_CLASS_TRAITS = {
    "classshielder", "classruler", "classavenger", "classmooncancer",
    "classalterego", "classforeigner", "classpretender", "classbeast",
    "classunbeastolgamairie", "classunbeastolgamari", "classunbeastolgamarie",
}

TRAIT_ANY = (1 << 64) - 1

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


def norm_key(s: str) -> str:
    return "".join(ch for ch in s.lower() if ch.isalnum())


def traits_to_mask(trait_objs: list[dict] | None) -> int:
    if not trait_objs:
        return 0
    names = [norm_key(t.get("name") or "") for t in trait_objs if isinstance(t, dict)]
    name_set = set(names)
    mask = 0
    # Detect 7-standard-class or Extra-class groups (e.g. U-Olga S3)
    if len(name_set & SEVEN_CLASS_TRAITS) >= 5:
        mask |= 1 << 27
    if len(name_set & EXTRA_CLASS_TRAITS) >= 4:
        mask |= 1 << 28
    for n in names:
        bit = TRAIT_NAME_TO_BIT.get(n)
        if bit:
            mask |= bit
    return mask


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


def add_powermod(slots: list[tuple[int, int]], mask: int, pct: int) -> None:
    if mask == 0 or pct <= 0:
        return
    for i, (m, p) in enumerate(slots):
        if m == mask:
            slots[i] = (m, min(p + pct, 500))
            return
    if len(slots) < 2:
        slots.append((mask, min(pct, 500)))
    elif pct > slots[1][1]:
        slots[1] = (mask, min(pct, 500))


def is_skip_buff(buff: dict) -> bool:
    script = buff.get("script") or {}
    # Skip HP-threshold-low buffs (e.g. Aesc S2 below 99%/75%/50%/25% HP) so full-HP ATK isn't inflated.
    if "HP_LOWER" in script:
        return True
    return False


def star_colors(buff: dict) -> list[int]:
    checks = {t["id"] for t in buff.get("ckSelfIndv", [])}
    if not checks:
        return [0, 1, 2, 3]
    return [i for i, t in enumerate((TRAIT_ARTS, TRAIT_QUICK, TRAIT_BUSTER, TRAIT_EXTRA)) if t in checks]


def parse_skill(skill: dict, svt_id: int, slot_idx: int) -> dict:
    best_target = "TargetMode::SelfOnly"
    self_only_np_charge = 0
    self_only_np_charge_lv1 = 0
    non_self_np_charge = 0
    non_self_np_charge_lv1 = 0
    np_per_enemy = 0
    np_per_stack = 0
    np_multiply = False
    np_cost = 0
    drains_self_np = False
    np_per_turn = 0
    party_np_per_turn = 0
    np_drain_allies_per_turn = 0
    np_gain_up = 0
    np_gain_party = False

    # Bucket offense buffs by actual function target mode so mixed SingleAlly+Party / Party+Self skills keep both!
    atk_by_t = {"self": 0, "party": 0, "other": 0, "one": 0}
    card_by_t = {k: [0, 0, 0] for k in ("self", "party", "other", "one")}
    np_dmg_by_t = {"self": 0, "party": 0, "other": 0, "one": 0}
    extra_up = 0
    crit_up = 0
    np_dmg_boost = 0
    powermods: list[tuple[int, int]] = []
    powermod_self = False
    enemy_def_down = 0
    enemy_card_res_down = [0, 0, 0]
    oc_up = 0
    on_card_np_charge = [0, 0, 0]
    on_attack_np_charge = [0, 0, 0]
    on_attack_stack_turns = 0
    delayed_np = 0
    delayed_card_lock = False
    delayed_atk = 0
    delayed_np_dmg = 0
    delayed_card_up = [0, 0, 0]
    end_turn_sacrifice = False
    end_turn_retreat = False
    transforms_form = False
    pierce_invul_turns = 0
    sure_hit_turns = 0

    star_gain = 0
    star_per_turn = 0
    star_gen_up = 0
    star_mods = []
    star_gain_levels = []
    enemy_stun_turns = 0
    applies_enemy_debuff = False
    cond_trait_mask = 0
    cond_np_charge = 0
    cond_atk_up = 0
    cond_card_up = [0, 0, 0]
    cond_np_gain_up = 0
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
    atk_turns = 0
    card_turns = 0
    np_dmg_turns = 0
    crit_up_turns = 0
    powermod_turns = 0

    raw_cds = skill.get("coolDown") or []
    cooldown = int(raw_cds[-1]) if raw_cds else 6
    cooldown_lv1 = int(raw_cds[0]) if raw_cds else (cooldown + 2)
    cooldown = max(0, min(cooldown, 15))
    cooldown_lv1 = max(cooldown, min(cooldown_lv1, 17))

    for fn in skill.get("functions") or []:
        # Skip enemy-AI-only copies of servant skills.
        if fn.get("funcTargetTeam") == "enemy":
            continue
        ftype = fn.get("funcType") or ""
        tmode = map_target(fn.get("funcTargetType") or "self")
        if tmode in ("TargetMode::SingleAlly", "TargetMode::Party"):
            if target_priority(tmode) > target_priority(best_target):
                best_target = tmode
        elif best_target == "TargetMode::SelfOnly" and tmode == "TargetMode::OtherAllies" and ftype in ("gainNp", "addState", "addStateShort"):
            best_target = tmode

        svals = fn.get("svals") or []
        sval_last = svals[-1] if svals else {}
        sval_first = svals[0] if svals else {}
        rate = int(sval_last.get("Rate", 1000) or 1000)
        if 0 < rate < 500:
            continue
        val = int(sval_last.get("Value", 0) or 0)
        val_lv1 = int(sval_first.get("Value", val) or 0)
        raw_turn = sval_last.get("Turn")
        if raw_turn == -1:
            eff_turn = 5
        elif isinstance(raw_turn, int) and raw_turn > 0:
            eff_turn = min(raw_turn, 10)
        else:
            eff_turn = 0

        # Skip trait-restricted ally/self buffs unless unconditional (except buffGuts which is common on Tezcatlipoca, handled below)
        fvals = fn.get("functvals") or []
        fval_mask = traits_to_mask(fvals) if fvals else 0
        has_fval = bool(fvals)

        if ftype == "transformServant":
            transforms_form = True
        elif ftype == "gainNp":
            chg = val // 100
            chg_lv1 = val_lv1 // 100
            if has_fval:
                if fval_mask != 0 and tmode != "TargetMode::Enemy" and chg > 0:
                    cond_trait_mask |= fval_mask
                    cond_np_charge += chg
                continue
            if tmode == "TargetMode::SelfOnly":
                self_only_np_charge += chg
                self_only_np_charge_lv1 += chg_lv1
            elif tmode != "TargetMode::Enemy":
                non_self_np_charge += chg
                non_self_np_charge_lv1 += chg_lv1
        elif ftype == "gainMultiplyNp" and tmode == "TargetMode::SelfOnly":
            if val >= 500:
                np_multiply = True
        elif ftype in ("gainNpBuffIndividualSum", "gainNpTargetSum", "gainNpIndividualSum"):
            if tmode != "TargetMode::Enemy":
                chg = val // 100
                if chg > 0:
                    if ftype == "gainNpBuffIndividualSum" and tmode == "TargetMode::Party":
                        np_per_stack = max(np_per_stack, min(chg, 50))
                    else:
                        np_per_enemy = max(np_per_enemy, min(chg, 100))
        elif ftype == "lossNp" and tmode == "TargetMode::SelfOnly":
            if val >= 10000:
                drains_self_np = True
                np_cost = max(np_cost, 100)
            elif val > 0:
                np_cost = max(np_cost, min(val // 100, 300))
        elif ftype == "gainStar":
            if not has_fval and val > star_gain:
                star_gain = min(val, 99)
                star_gain_levels = [min(99, max(0, int(v.get("Value") or 0))) for v in svals]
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
            tkey = {
                "TargetMode::SelfOnly": "self",
                "TargetMode::Party": "party",
                "TargetMode::OtherAllies": "other",
                "TargetMode::SingleAlly": "one",
            }.get(tmode)

            for buff in fn.get("buffs") or []:
                if is_skip_buff(buff):
                    continue
                btype = buff.get("type") or ""
                pct = val // 10
                is_offense_buff = False

                if btype == "buffRate":
                    # Oberon S3: NP damage boost (+100% -> doubles np_dmg_up)
                    if pct > 0:
                        np_dmg_boost = max(np_dmg_boost, min(pct, 200))
                        is_offense_buff = True
                elif btype in ("upDamage", "upDamageIndividualityActiveonly") and tmode != "TargetMode::Enemy":
                    if pct > 0:
                        op_indv = buff.get("ckOpIndv") or buff.get("tvals") or []
                        mask = traits_to_mask(op_indv) if op_indv else TRAIT_ANY
                        if mask != 0:
                            add_powermod(powermods, mask, pct)
                            if tmode == "TargetMode::SelfOnly":
                                powermod_self = True
                            if eff_turn > 0:
                                powermod_turns = max(powermod_turns, eff_turn)
                            is_offense_buff = True
                elif btype == "upAtk" and tkey is not None:
                    if pct > 0:
                        if has_fval:
                            if fval_mask != 0:
                                cond_trait_mask |= fval_mask
                                cond_atk_up += pct
                                if eff_turn > 0:
                                    atk_turns = max(atk_turns, eff_turn)
                                is_offense_buff = True
                        else:
                            atk_by_t[tkey] += pct
                            if eff_turn > 0:
                                atk_turns = max(atk_turns, eff_turn)
                            is_offense_buff = True
                elif btype == "downDefence" and tmode == "TargetMode::Enemy":
                    if pct > 0:
                        enemy_def_down += pct
                        applies_enemy_debuff = True
                        is_offense_buff = True
                elif btype == "downDefencecommandall" and tmode == "TargetMode::Enemy":
                    if pct > 0:
                        traits = {
                            t.get("id")
                            for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or [])
                            if isinstance(t, dict)
                        }
                        hit = False
                        if TRAIT_ARTS in traits:
                            enemy_card_res_down[0] += pct
                            hit = True
                        if TRAIT_QUICK in traits:
                            enemy_card_res_down[1] += pct
                            hit = True
                        if TRAIT_BUSTER in traits:
                            enemy_card_res_down[2] += pct
                            hit = True
                        if not hit:
                            for c in range(3):
                                enemy_card_res_down[c] += pct
                        applies_enemy_debuff = True
                        is_offense_buff = True
                elif btype == "donotAct" and tmode == "TargetMode::Enemy":
                    enemy_stun_turns = max(enemy_stun_turns, eff_turn if eff_turn > 0 else 1)
                    applies_enemy_debuff = True
                elif btype in ("reduceHp", "downCriticalrate", "downCriticalpoint", "downGainHp", "donotSkill", "downTolerance") and tmode == "TargetMode::Enemy":
                    applies_enemy_debuff = True
                elif btype == "regainStar" and tmode != "TargetMode::Enemy":
                    if val > 0:
                        star_per_turn = max(star_per_turn, min(val, 50))
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                elif btype in ("upCriticalpoint", "upStarweight", "downStarweight") and tkey is not None:
                    if has_fval or buff.get("ckOpIndv") or not eff_turn:
                        continue
                    mask = sum(1 << i for i in star_colors(buff))
                    if mask:
                        sign = -1 if btype == "downStarweight" else 1
                        levels = [sign * int(v.get("Value") or 0) for v in svals]
                        star_mods.append((tmode, mask, btype != "upCriticalpoint", levels, eff_turn))
                    if btype != "upCriticalpoint":
                        continue
                    if pct > 0:
                        star_gen_up = max(star_gen_up, min(pct, 200))
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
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
                        if has_fval:
                            if fval_mask != 0:
                                cond_trait_mask |= fval_mask
                                cond_np_gain_up = max(cond_np_gain_up, pct)
                                if eff_turn > 0:
                                    utility_turns.append(eff_turn)
                        else:
                            np_gain_up = max(np_gain_up, pct)
                            if tmode == "TargetMode::Party":
                                np_gain_party = True
                            if eff_turn > 0:
                                utility_turns.append(eff_turn)
                elif btype in ("upCommandall", "upCommandatk") and tkey is not None:
                    if pct > 0:
                        traits = {
                            t.get("id")
                            for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or [])
                            if isinstance(t, dict)
                        }
                        if has_fval:
                            if fval_mask != 0:
                                cond_trait_mask |= fval_mask
                                if TRAIT_ARTS in traits:
                                    cond_card_up[0] += pct
                                if TRAIT_QUICK in traits:
                                    cond_card_up[1] += pct
                                if TRAIT_BUSTER in traits:
                                    cond_card_up[2] += pct
                                if eff_turn > 0:
                                    card_turns = max(card_turns, eff_turn)
                                is_offense_buff = True
                        else:
                            if TRAIT_ARTS in traits:
                                card_by_t[tkey][0] += pct
                            if TRAIT_QUICK in traits:
                                card_by_t[tkey][1] += pct
                            if TRAIT_BUSTER in traits:
                                card_by_t[tkey][2] += pct
                            if TRAIT_EXTRA in traits:
                                extra_up = max(extra_up, pct)
                            if not (traits & {TRAIT_ARTS, TRAIT_QUICK, TRAIT_BUSTER, TRAIT_EXTRA}):
                                for c in range(3):
                                    card_by_t[tkey][c] += pct
                            if eff_turn > 0:
                                card_turns = max(card_turns, eff_turn)
                            is_offense_buff = True
                elif btype == "upNpdamage" and tkey is not None:
                    if not has_fval and pct > 0:
                        np_dmg_by_t[tkey] += pct
                        if eff_turn > 0:
                            np_dmg_turns = max(np_dmg_turns, eff_turn)
                        is_offense_buff = True
                elif btype == "upCriticaldamage" and tmode != "TargetMode::Enemy":
                    if not has_fval and pct > 0:
                        crit_up += pct
                        if eff_turn > 0:
                            crit_up_turns = max(crit_up_turns, eff_turn)
                        is_offense_buff = True
                elif btype == "upChagetd" and tmode != "TargetMode::Enemy":
                    if val > 0:
                        oc_up = max(oc_up, min(val, 2))
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                elif btype == "pierceInvincible" and tmode != "TargetMode::Enemy":
                    pierce_invul_turns = max(pierce_invul_turns, eff_turn if eff_turn > 0 else 1)
                elif btype == "breakAvoidance" and tmode != "TargetMode::Enemy":
                    sure_hit_turns = max(sure_hit_turns, eff_turn if eff_turn > 0 else 1)
                elif btype in ("avoidance", "invincible", "specialInvincible") and tmode != "TargetMode::Enemy":
                    invul_turns = max(invul_turns, eff_turn if eff_turn > 0 else 1)
                    defense = True
                    if eff_turn > 0:
                        utility_turns.append(eff_turn)
                elif btype == "guts" and tmode != "TargetMode::Enemy":
                    guts_hp = max(guts_hp, val if val > 0 else 1000)
                    defense = True
                    if eff_turn > 0:
                        utility_turns.append(eff_turn)
                elif btype == "donotNoble" and tmode == "TargetMode::Enemy":
                    np_seal_turns = max(np_seal_turns, eff_turn if eff_turn > 0 else 1)
                elif btype == "commandattackAfterFunctionMainOnly" and tmode != "TargetMode::Enemy":
                    bdetail = (buff.get("detail") or "") + (buff.get("name") or "")
                    if "宝具值增加" in bdetail:
                        tvals = {t.get("id") for t in (buff.get("tvals") or []) if isinstance(t, dict)}
                        if TRAIT_ARTS in tvals:
                            on_card_np_charge[0] = max(on_card_np_charge[0], 10)
                        if TRAIT_QUICK in tvals:
                            on_card_np_charge[1] = max(on_card_np_charge[1], 10)
                        if TRAIT_BUSTER in tvals:
                            on_card_np_charge[2] = max(on_card_np_charge[2], 10)
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                elif btype in ("attackAfterFunction", "attackAfterFunctionMainOnly") and tmode != "TargetMode::Enemy":
                    bdetail = (buff.get("detail") or "") + (buff.get("name") or "")
                    if "宝具值" in bdetail and any(k in bdetail for k in ("增加", "提升", "获得")):
                        tvals = {t.get("id") for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or []) if isinstance(t, dict)}
                        hit_c = False
                        if TRAIT_ARTS in tvals:
                            on_attack_np_charge[0] = max(on_attack_np_charge[0], 10)
                            hit_c = True
                        if TRAIT_QUICK in tvals:
                            on_attack_np_charge[1] = max(on_attack_np_charge[1], 10)
                            hit_c = True
                        if TRAIT_BUSTER in tvals:
                            on_attack_np_charge[2] = max(on_attack_np_charge[2], 10)
                            hit_c = True
                        if not hit_c:
                            for c in range(3):
                                on_attack_np_charge[c] = max(on_attack_np_charge[c], 10)
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                    elif "付与〔" in bdetail and "状态" in bdetail and tmode == "TargetMode::Party":
                        on_attack_stack_turns = max(on_attack_stack_turns, eff_turn if eff_turn > 0 else 5)
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                elif btype == "delayFunction" and tmode == "TargetMode::SelfOnly":
                    bdetail = buff.get("detail") or ""
                    if "1回合后" in bdetail and "除自身以外" in bdetail and (
                        "无法选择指令卡" in bdetail or "无法抽取指令卡" in bdetail
                    ):
                        delayed_card_lock = True
                    if "即死" in bdetail and "回合结束" in bdetail:
                        end_turn_sacrifice = True
                    elif "撤退" in bdetail and "回合结束" in bdetail:
                        end_turn_retreat = True
                    elif "1回合后" in bdetail and "宝具值" in bdetail and "毅力" in bdetail:
                        delayed_np = max(delayed_np, 80)
                    elif ("1回合后" in bdetail or "经过1回合" in bdetail) and "攻击力提升" in bdetail:
                        delayed_atk = max(delayed_atk, 50)
                    elif ("1回合后" in bdetail or "经过1回合" in bdetail) and "宝具威力提升" in bdetail:
                        delayed_np_dmg = max(delayed_np_dmg, 30)
                    elif ("回合经过后" in bdetail or "1回合后" in bdetail) and "指令卡性能提升" in bdetail:
                        if "技指令卡" in bdetail:
                            delayed_card_up[0] = max(delayed_card_up[0], 50)
                        if "迅指令卡" in bdetail:
                            delayed_card_up[1] = max(delayed_card_up[1], 50)
                        if "力指令卡" in bdetail:
                            delayed_card_up[2] = max(delayed_card_up[2], 50)
                elif btype == "selfturnendFunction" and tmode in (
                    "TargetMode::SingleAlly",
                    "TargetMode::SelfOnly",
                    "TargetMode::Party",
                ):
                    bdetail = (buff.get("detail") or "") + (buff.get("name") or "")
                    if any(k in bdetail for k in ("睡眠", "无法行动", "眩晕")):
                        end_turn_sleep = True
                    elif "吸收" in bdetail and "己方全体" in bdetail and "宝具值" in bdetail:
                        np_drain_allies_per_turn = max(np_drain_allies_per_turn, 10)
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                    elif "己方全体的宝具值增加" in bdetail:
                        party_np_per_turn = max(party_np_per_turn, 10)
                        if eff_turn > 0:
                            utility_turns.append(eff_turn)
                elif btype in ("fixCommandcard", "commandcardReplace", "donotSelectCommandcard"):
                    card_lock = True
                if is_offense_buff and eff_turn > 0:
                    offense_turns.append(eff_turn)

    # Resolve primary target bucket + independent party/self sub-buckets so no mixed-target buff is lost.
    primary_key = {
        "TargetMode::SingleAlly": "one",
        "TargetMode::Party": "party",
        "TargetMode::OtherAllies": "other",
        "TargetMode::SelfOnly": "self",
        "TargetMode::Enemy": "party",
    }[best_target]

    atk_up = atk_by_t[primary_key]
    card_up = list(card_by_t[primary_key])
    np_dmg_up = np_dmg_by_t[primary_key]

    party_atk_up = 0 if primary_key == "party" else atk_by_t["party"]
    party_card_up = [0, 0, 0] if primary_key == "party" else list(card_by_t["party"])
    party_np_dmg_up = 0 if primary_key == "party" else np_dmg_by_t["party"]

    self_atk_up = 0 if primary_key == "self" else atk_by_t["self"]
    self_card_up = [0, 0, 0] if primary_key == "self" else list(card_by_t["self"])
    self_np_dmg_up = 0 if primary_key == "self" else np_dmg_by_t["self"]

    if best_target == "TargetMode::SelfOnly":
        np_charge = self_only_np_charge + non_self_np_charge
        np_charge_lv1 = self_only_np_charge_lv1 + non_self_np_charge_lv1
        self_np_charge = 0
        self_np_charge_lv1 = 0
    elif non_self_np_charge > 0:
        np_charge = non_self_np_charge
        np_charge_lv1 = non_self_np_charge_lv1
        self_np_charge = self_only_np_charge
        self_np_charge_lv1 = self_only_np_charge_lv1
    else:
        np_charge = 0
        np_charge_lv1 = 0
        self_np_charge = self_only_np_charge
        self_np_charge_lv1 = self_only_np_charge_lv1

    if offense_turns:
        buff_turns = max(offense_turns)
    elif utility_turns:
        buff_turns = max(utility_turns)
    else:
        buff_turns = 0

    while len(powermods) < 2:
        powermods.append((0, 0))

    return {
        "target": best_target,
        "np_charge": min(np_charge, 300),
        "np_charge_lv1": min(np_charge_lv1, 300),
        "self_np_charge": min(self_np_charge, 300),
        "self_np_charge_lv1": min(self_np_charge_lv1, 300),
        "np_per_enemy": min(np_per_enemy, 100),
        "np_per_stack": min(np_per_stack, 50),
        "np_multiply": np_multiply,
        "np_cost": min(np_cost, 300),
        "drains_self_np": drains_self_np,
        "np_per_turn": min(np_per_turn, 100),
        "party_np_per_turn": min(party_np_per_turn, 100),
        "np_drain_allies_per_turn": min(np_drain_allies_per_turn, 50),
        "np_gain_up": min(np_gain_up, 200),
        "np_gain_party": np_gain_party,
        "atk_up": min(atk_up, 200),
        "card_up": [min(x, 200) for x in card_up],
        "extra_up": min(extra_up, 300),
        "np_dmg_up": min(np_dmg_up, 200),
        "np_dmg_boost": min(np_dmg_boost, 200),
        "crit_up": min(crit_up, 300),
        "powermods": powermods[:2],
        "powermod_self": powermod_self,
        "enemy_def_down": min(enemy_def_down, 100),
        "enemy_card_res_down": [min(x, 100) for x in enemy_card_res_down],
        "oc_up": min(oc_up, 2),
        "party_atk_up": min(party_atk_up, 200),
        "party_card_up": [min(x, 200) for x in party_card_up],
        "party_np_dmg_up": min(party_np_dmg_up, 200),
        "self_atk_up": min(self_atk_up, 200),
        "self_card_up": [min(x, 200) for x in self_card_up],
        "self_np_dmg_up": min(self_np_dmg_up, 200),
        "on_card_np_charge": on_card_np_charge,
        "on_attack_np_charge": on_attack_np_charge,
        "on_attack_stack_turns": min(on_attack_stack_turns, 10),
        "delayed_np": min(delayed_np, 100),
        "delayed_atk": min(delayed_atk, 100),
        "delayed_np_dmg": min(delayed_np_dmg, 100),
        "delayed_card_up": [min(x, 100) for x in delayed_card_up],
        "end_turn_sacrifice": end_turn_sacrifice,
        "end_turn_retreat": end_turn_retreat,
        "transforms_form": transforms_form,
        "pierce_invul_turns": min(pierce_invul_turns, 5),
        "sure_hit_turns": min(sure_hit_turns, 5),
        "star_gain": min(star_gain, 99),
        "star_per_turn": min(star_per_turn, 50),
        "star_gen_up": min(star_gen_up, 200),
        "star_mods": star_mods,
        "star_gain_levels": star_gain_levels,
        "enemy_stun_turns": min(enemy_stun_turns, 3),
        "applies_enemy_debuff": applies_enemy_debuff,
        "cond_trait_mask": cond_trait_mask,
        "cond_np_charge": min(cond_np_charge, 100),
        "cond_atk_up": min(cond_atk_up, 100),
        "cond_card_up": [min(x, 100) for x in cond_card_up],
        "cond_np_gain_up": min(cond_np_gain_up, 100),
        "cooldown": cooldown,
        "cooldown_lv1": cooldown_lv1,
        "cd_reduce": cd_reduce,
        "cd_reduce_self": cd_reduce_self,
        "np_seal_turns": np_seal_turns,
        "end_turn_sleep": end_turn_sleep,
        "buff_turns": buff_turns,
        "atk_turns": atk_turns,
        "card_turns": card_turns,
        "np_dmg_turns": np_dmg_turns,
        "crit_up_turns": crit_up_turns,
        "powermod_turns": powermod_turns,
        "card_lock": card_lock,
        "delayed_card_lock": delayed_card_lock,
        "defense": defense,
        "heal": heal,
        "taunt_turns": min(taunt_turns, 10),
        "invul_turns": min(invul_turns, 10),
        "guts_hp": min(guts_hp, 20000),
        "def_up": min(def_up, 100),
    }


def parse_class_passive(svt: dict) -> dict:
    """Extract unconditional passive combat modifiers from Atlas Academy `classPassive`."""
    star_gen = [0] * 4
    atk_up = 0
    card_up = [0, 0, 0]
    extra_up = 0
    np_dmg_up = 0
    crit_up = 0
    np_gain_up = 0
    np_per_turn = 0
    np_per_turn_x100 = 0
    start_np = 0
    star_per_turn = 0
    flat_dmg = 0

    for cp in svt.get("classPassive") or []:
        for fn in cp.get("functions") or []:
            ftype = fn.get("funcType") or ""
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
            if ftype == "gainNp":
                start_np += val // 100
                continue
            if ftype not in ("addState", "addStateShort"):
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
                    np_per_turn_x100 += val
                elif btype == "upCriticalpoint" and not fn.get("functvals"):
                    for color in star_colors(buff):
                        star_gen[color] += val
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
        "np_per_turn_x100": min(np_per_turn_x100, 5000),
        "star_gen": star_gen,
        "start_np": min(start_np, 100),
        "star_per_turn": min(star_per_turn, 50),
        "flat_dmg": min(flat_dmg, 10_000),
    }


def np_command_buff(fn: dict, buff: dict, before_damage: bool) -> dict | None:
    """Keep unconditional command buffs independent by recipient, timing and rank."""
    target = fn.get("funcTargetType")
    if target not in ("self", "ptAll", "ptOther") or fn.get("functvals") or buff.get("ckOpIndv"):
        return None
    checks = {t["id"] for t in buff.get("ckSelfIndv", []) + buff.get("tvals", []) if t["name"] != "canBeInBattle"}
    if buff["type"] == "upCriticaldamage" and not checks:
        kind = "Critical"
    elif buff["type"] == "upCommandall" and checks and checks <= {TRAIT_ARTS, TRAIT_QUICK, TRAIT_BUSTER}:
        colors = [t in checks for t in (TRAIT_ARTS, TRAIT_QUICK, TRAIT_BUSTER)]
        kind = f"Cards({str(colors).lower()})"
    else:
        return None
    base = fn.get("svals") or []
    if not base or not 0 < (turns := base[0].get("Turn", 0)) <= 255:
        return None
    values = []
    for key in ("svals", "svals2", "svals3", "svals4", "svals5"):
        row = fn.get(key) or base
        if any(v.get("Count") != -1 or v.get("Rate") < 1000 or v.get("Turn") != turns
               or v.get("Value", 0) <= 0 for v in row):
            return None
        values.append([row[min(i, len(row) - 1)]["Value"] for i in range(5)])
    return dict(target=map_target(target), kind=kind, pre=before_damage, turns=turns, values=values)


def parse_single_np(np_obj: dict) -> dict:
    np_color = CARD_COLOR_MAP.get(str(np_obj.get("card") or "1").lower(), 0)
    np_type = 2
    np_muls = [0, 0, 0, 0, 0]
    np_trait_mask = 0
    np_trait_muls = [0, 0, 0, 0, 0]
    np_trait_scales_with_lv = False
    np_hits = [int(h) for h in (np_obj.get("npDistribution") or []) if isinstance(h, (int, float)) and h > 0]
    if not np_hits:
        np_hits = [100]
    np_gain_obj = np_obj.get("npGain") or {}
    np_gain_np = int((np_gain_obj.get("np") or [0])[0] or 0)

    atk_up = 0
    atk_up_party = False
    atk_up_pre = False
    atk_up_oc_step = 0
    np_dmg_up = 0
    np_dmg_up_pre = False
    np_dmg_up_oc_step = 0
    card_up = [0, 0, 0]
    command_buffs = []
    card_up_pre = False
    card_up_oc_step = [0, 0, 0]
    powermods: list[tuple[int, int]] = []
    powermod_pre = False
    powermod_oc_step = 0
    enemy_def_down = 0
    enemy_def_down_pre = False
    enemy_card_res_down = [0, 0, 0]
    enemy_card_res_down_pre = False
    np_gain_up = 0
    np_gain_up_pre = False
    np_gain_up_party = False
    buff_turns = 0
    self_np_charge = 0
    party_np_charge = 0
    other_ally_np_charge = 0
    party_np_per_turn = 0
    star_per_turn = 0
    star_per_turn_oc_step = 0
    party_hp_per_turn = 0
    regen_turns = 0
    star_gain = 0
    solemn_defense = False
    party_invul_turns = 0
    pierce_def = False
    pierce_invul = False
    sure_hit = False
    oc_up = 0
    oc_up_party = False
    cd_reduce = 0
    cd_reduce_party = False
    self_sacrifice = False
    ally_sacrifice = False
    retreat_to_back = False
    transforms_form = False
    applies_enemy_debuff_pre = False
    applies_enemy_debuff = False
    cond_trait_mask = 0
    cond_party_np_charge = 0
    cond_party_np_oc_step = 0
    cond_party_np_other_only = False

    seen_damage = False
    for fn in np_obj.get("functions") or []:
        if fn.get("funcTargetTeam") == "enemy":
            continue
        ftype = fn.get("funcType") or ""
        tmode = map_target(fn.get("funcTargetType") or "self")
        svals = fn.get("svals") or []
        svals2 = fn.get("svals2") or []
        svals3 = fn.get("svals3") or []
        svals4 = fn.get("svals4") or []
        svals5 = fn.get("svals5") or []
        fvals = fn.get("functvals") or []
        has_narrow_fval = bool(fvals)

        if ftype.startswith("damageNp"):
            t = fn.get("funcTargetType") or ""
            first_val = int(svals[0].get("Value", 0) or 0) if svals else 0
            if seen_damage and first_val == 0:
                # Secondary OC-only extra damage function (e.g. Arash OC2..5 +200%/OC) — don't overwrite base np_muls!
                continue
            seen_damage = True
            np_type = 1 if "All" in t or "Full" in t else 0
            if ftype == "damageNpPierce":
                pierce_def = True
            for i in range(5):
                idx = min(i, len(svals) - 1) if svals else -1
                if idx >= 0:
                    v = int(svals[idx].get("Value", 0) or 0) // 10
                    if v > 0:
                        np_muls[i] = v
            if ftype in ("damageNpIndividual", "damageNpStateIndividualFix"):
                target_tid = int(svals[0].get("Target", 0) or 0) if svals else 0
                if fvals:
                    np_trait_mask = traits_to_mask(fvals)
                if np_trait_mask == 0 and target_tid > 0:
                    np_trait_mask = ATLAS_TID_TO_BIT.get(target_tid, 0)
                if np_trait_mask == 0 and ftype == "damageNpStateIndividualFix":
                    np_trait_mask = 1 << 32  # TRAIT_DEBUFFED (Charm / Burn / Curse / Poison state SE)
                oc_corrs = []
                for sv in (svals, svals2, svals3, svals4, svals5):
                    oc_corrs.append(int(sv[0].get("Correction", 0) or 0) // 10 if sv else 0)
                lv_corrs = [int(svals[min(i, len(svals) - 1)].get("Correction", 0) or 0) // 10 for i in range(5)] if svals else [0] * 5
                if len(set(lv_corrs)) > 1 and lv_corrs[0] > 100:
                    np_trait_muls = lv_corrs
                    np_trait_scales_with_lv = True
                elif oc_corrs[0] > 100:
                    np_trait_muls = [c if c > 0 else oc_corrs[0] for c in oc_corrs]
                    np_trait_scales_with_lv = False
            elif ftype == "damageNpIndividualSum":
                s0 = svals[0] if svals else {}
                target_side = int(s0.get("Target", 0) or 0)
                param_max = int(s0.get("ParamAddMaxCount", 0) or 0)
                oc_v2 = [int(sv[0].get("Value2", 0) or 0) // 10 if sv else 0 for sv in (svals, svals2, svals3, svals4, svals5)]
                lv_v2 = [int(svals[min(i, len(svals) - 1)].get("Value2", 0) or 0) // 10 for i in range(5)] if svals else [0] * 5
                if target_side == 1 and (param_max == 0 or oc_v2[0] > 100):
                    tlist = s0.get("TargetList") or []
                    mask = 0
                    for tid in tlist:
                        if isinstance(tid, int):
                            mask |= ATLAS_TID_TO_BIT.get(tid, 0)
                    if mask != 0:
                        np_trait_mask = mask
                        if len(set(lv_v2)) > 1 and lv_v2[0] > 100:
                            np_trait_muls = lv_v2
                            np_trait_scales_with_lv = True
                        elif oc_v2[0] > 100:
                            np_trait_muls = [c if c > 0 else oc_v2[0] for c in oc_v2]
                            np_trait_scales_with_lv = False
            continue

        val1 = int(svals[0].get("Value", 0) or 0) if svals else 0
        val5 = int(svals5[0].get("Value", val1) or val1) if svals5 else val1
        raw_turn = svals[0].get("Turn") if svals else None
        eff_turn = 5 if raw_turn == -1 else (min(raw_turn, 10) if isinstance(raw_turn, int) and raw_turn > 0 else 0)

        if ftype == "transformServant":
            transforms_form = True
        elif ftype == "forceInstantDeath":
            raw_t = fn.get("funcTargetType") or ""
            if raw_t == "self":
                self_sacrifice = True
            elif "Another" in raw_t or "Other" in raw_t:
                ally_sacrifice = True
        elif ftype == "moveToLastSubmember":
            retreat_to_back = True
        elif ftype == "shortenSkill" and tmode != "TargetMode::Enemy":
            red = min(max(val1, 0), 5)
            if red > cd_reduce:
                cd_reduce = red
                cd_reduce_party = tmode in ("TargetMode::Party", "TargetMode::OtherAllies")
        elif ftype == "gainNp":
            chg1 = val1 // 100
            chg5 = val5 // 100
            oc_step = (chg5 - chg1) // 4 if chg5 > chg1 else 0
            if has_narrow_fval:
                fmask = traits_to_mask(fvals)
                if fmask != 0 and tmode in ("TargetMode::Party", "TargetMode::OtherAllies") and chg1 > 0:
                    cond_trait_mask |= fmask
                    cond_party_np_charge += chg1
                    cond_party_np_oc_step = max(cond_party_np_oc_step, oc_step)
                    cond_party_np_other_only = tmode == "TargetMode::OtherAllies"
            else:
                if tmode == "TargetMode::SelfOnly":
                    self_np_charge += chg1
                elif tmode == "TargetMode::Party":
                    party_np_charge += chg1
                elif tmode == "TargetMode::OtherAllies":
                    other_ally_np_charge += chg1
        elif ftype == "gainStar":
            star_gain = max(star_gain, min(max(val1, 0), 99))
        elif ftype in ("addState", "addStateShort"):
            for buff in fn.get("buffs") or []:
                if is_skip_buff(buff):
                    continue
                btype = buff.get("type") or ""
                pct1 = val1 // 10
                pct5 = val5 // 10
                oc_step = (pct5 - pct1) // 4 if pct5 > pct1 else 0

                command = np_command_buff(fn, buff, not seen_damage)
                if command:
                    command_buffs.append(command)
                    continue
                if btype == "specialInvincible" and tmode == "TargetMode::Party":
                    solemn_defense = True
                elif btype in ("invincible", "avoidance") and tmode == "TargetMode::Party":
                    party_invul_turns = max(party_invul_turns, eff_turn if eff_turn > 0 else 1)
                elif btype == "pierceInvincible" and tmode != "TargetMode::Enemy":
                    pierce_invul = True
                elif btype == "pierceDefence" and tmode != "TargetMode::Enemy":
                    pierce_def = True
                elif btype == "breakAvoidance" and tmode != "TargetMode::Enemy":
                    sure_hit = True
                elif btype == "upChagetd" and tmode != "TargetMode::Enemy":
                    if val1 > 0:
                        oc_up = max(oc_up, min(val1, 2))
                        oc_up_party = tmode in ("TargetMode::Party", "TargetMode::OtherAllies")
                elif btype == "upAtk" and tmode != "TargetMode::Enemy" and not has_narrow_fval:
                    if pct1 > 0:
                        atk_up += pct1
                        atk_up_oc_step = max(atk_up_oc_step, oc_step)
                        if tmode == "TargetMode::Party":
                            atk_up_party = True
                        if not seen_damage:
                            atk_up_pre = True
                        buff_turns = max(buff_turns, eff_turn or 1)
                elif btype == "upNpdamage" and tmode != "TargetMode::Enemy" and not has_narrow_fval:
                    if pct1 > 0:
                        np_dmg_up += pct1
                        np_dmg_up_oc_step = max(np_dmg_up_oc_step, oc_step)
                        if not seen_damage:
                            np_dmg_up_pre = True
                        buff_turns = max(buff_turns, eff_turn or 1)
                elif btype == "upDamage" and tmode != "TargetMode::Enemy":
                    if pct1 > 0:
                        op_indv = buff.get("ckOpIndv") or []
                        mask = traits_to_mask(op_indv) if op_indv else TRAIT_ANY
                        if mask != 0:
                            add_powermod(powermods, mask, pct1)
                            powermod_oc_step = max(powermod_oc_step, oc_step)
                            if not seen_damage:
                                powermod_pre = True
                            buff_turns = max(buff_turns, eff_turn or 1)
                elif btype in ("upCommandall", "upCommandatk") and tmode != "TargetMode::Enemy" and not has_narrow_fval:
                    if pct1 > 0:
                        traits = {
                            t.get("id")
                            for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or [])
                            if isinstance(t, dict)
                        }
                        if TRAIT_ARTS in traits:
                            card_up[0] += pct1
                            card_up_oc_step[0] = max(card_up_oc_step[0], oc_step)
                        if TRAIT_QUICK in traits:
                            card_up[1] += pct1
                            card_up_oc_step[1] = max(card_up_oc_step[1], oc_step)
                        if TRAIT_BUSTER in traits:
                            card_up[2] += pct1
                            card_up_oc_step[2] = max(card_up_oc_step[2], oc_step)
                        if not seen_damage:
                            card_up_pre = True
                        buff_turns = max(buff_turns, eff_turn or 1)
                elif btype == "upDropnp" and tmode != "TargetMode::Enemy":
                    if pct1 > 0:
                        np_gain_up = max(np_gain_up, pct1)
                        if not seen_damage:
                            np_gain_up_pre = True
                        if tmode in ("TargetMode::Party", "TargetMode::OtherAllies"):
                            np_gain_up_party = True
                        buff_turns = max(buff_turns, eff_turn or 1)
                elif btype == "downDefence" and tmode == "TargetMode::Enemy":
                    if pct1 > 0:
                        enemy_def_down += pct1
                        if not seen_damage:
                            enemy_def_down_pre = True
                            applies_enemy_debuff_pre = True
                        applies_enemy_debuff = True
                        buff_turns = max(buff_turns, eff_turn or 1)
                elif btype == "downDefencecommandall" and tmode == "TargetMode::Enemy":
                    if pct1 > 0:
                        traits = {
                            t.get("id")
                            for t in (buff.get("tvals") or []) + (buff.get("ckSelfIndv") or [])
                            if isinstance(t, dict)
                        }
                        hit = False
                        if TRAIT_ARTS in traits:
                            enemy_card_res_down[0] += pct1
                            hit = True
                        if TRAIT_QUICK in traits:
                            enemy_card_res_down[1] += pct1
                            hit = True
                        if TRAIT_BUSTER in traits:
                            enemy_card_res_down[2] += pct1
                            hit = True
                        if not hit:
                            for c in range(3):
                                enemy_card_res_down[c] += pct1
                        if not seen_damage:
                            enemy_card_res_down_pre = True
                            applies_enemy_debuff_pre = True
                        applies_enemy_debuff = True
                        buff_turns = max(buff_turns, eff_turn or 1)
                elif btype in ("reduceHp", "downCriticalrate", "downCriticalpoint", "donotAct", "donotSkill", "donotNoble", "downTolerance", "downGainHp") and tmode == "TargetMode::Enemy":
                    if not seen_damage:
                        applies_enemy_debuff_pre = True
                    applies_enemy_debuff = True
                elif btype == "regainNp" and tmode == "TargetMode::Party":
                    party_np_per_turn = max(party_np_per_turn, max(5, val1 // 100))
                    regen_turns = max(regen_turns, eff_turn or 3)
                elif btype == "regainHp" and tmode == "TargetMode::Party":
                    party_hp_per_turn = max(party_hp_per_turn, min(val1, 5000))
                    regen_turns = max(regen_turns, eff_turn or 3)
                elif btype == "regainStar" and tmode != "TargetMode::Enemy":
                    st1 = min(val1, 50)
                    st5 = min(val5, 50)
                    star_per_turn = max(star_per_turn, st1)
                    if st5 > st1:
                        star_per_turn_oc_step = max(star_per_turn_oc_step, (st5 - st1) // 4)
                    regen_turns = max(regen_turns, eff_turn or 3)

    while len(powermods) < 2:
        powermods.append((0, 0))

    return {
        "id": int(np_obj.get("id") or 0),
        "np_type": np_type,
        "np_color": np_color,
        "np_mul": np_muls[0],
        "np_muls": np_muls,
        "np_trait_mask": np_trait_mask,
        "np_trait_mul": np_trait_muls[0],
        "np_trait_muls": np_trait_muls,
        "np_trait_scales_with_lv": np_trait_scales_with_lv,
        "np_hits": np_hits,
        "np_gain_np": np_gain_np,
        "np_effect": {
            "command_buffs": command_buffs,
            "atk_up": min(atk_up, 200),
            "atk_up_party": atk_up_party,
            "atk_up_pre": atk_up_pre,
            "atk_up_oc_step": min(atk_up_oc_step, 50),
            "np_dmg_up": min(np_dmg_up, 200),
            "np_dmg_up_pre": np_dmg_up_pre,
            "np_dmg_up_oc_step": min(np_dmg_up_oc_step, 50),
            "card_up": [min(x, 200) for x in card_up],
            "card_up_pre": card_up_pre,
            "card_up_oc_step": [min(x, 50) for x in card_up_oc_step],
            "powermods": powermods[:2],
            "powermod_pre": powermod_pre,
            "powermod_oc_step": min(powermod_oc_step, 50),
            "enemy_def_down": min(enemy_def_down, 100),
            "enemy_def_down_pre": enemy_def_down_pre,
            "enemy_card_res_down": [min(x, 100) for x in enemy_card_res_down],
            "enemy_card_res_down_pre": enemy_card_res_down_pre,
            "np_gain_up": min(np_gain_up, 100),
            "np_gain_up_pre": np_gain_up_pre,
            "np_gain_up_party": np_gain_up_party,
            "buff_turns": min(buff_turns, 10),
            "self_np_charge": min(self_np_charge, 100),
            "party_np_charge": min(party_np_charge, 100),
            "other_ally_np_charge": min(other_ally_np_charge, 100),
            "party_np_per_turn": min(party_np_per_turn, 50),
            "star_per_turn": min(star_per_turn, 50),
            "star_per_turn_oc_step": min(star_per_turn_oc_step, 20),
            "party_hp_per_turn": min(party_hp_per_turn, 5000),
            "regen_turns": min(regen_turns, 10),
            "star_gain": min(star_gain, 99),
            "solemn_defense": solemn_defense,
            "party_invul_turns": min(party_invul_turns, 5),
            "pierce_def": pierce_def,
            "pierce_invul": pierce_invul,
            "sure_hit": sure_hit,
            "oc_up": min(oc_up, 2),
            "oc_up_party": oc_up_party,
            "cd_reduce": min(cd_reduce, 3),
            "cd_reduce_party": cd_reduce_party,
            "self_sacrifice": self_sacrifice,
            "ally_sacrifice": ally_sacrifice,
            "retreat_to_back": retreat_to_back,
            "transforms_form": transforms_form,
            "applies_enemy_debuff_pre": applies_enemy_debuff_pre,
            "applies_enemy_debuff": applies_enemy_debuff,
            "cond_trait_mask": cond_trait_mask,
            "cond_party_np_charge": min(cond_party_np_charge, 100),
            "cond_party_np_oc_step": min(cond_party_np_oc_step, 30),
            "cond_party_np_other_only": cond_party_np_other_only,
        },
    }


# Populated dynamically from `nice_servant_cn.json` trait tables so `damageNpIndividual` numeric Target IDs map accurately!
ATLAS_TID_TO_BIT: dict[int, int] = {}


def build_atlas_tid_map(servants: list[dict]) -> None:
    for s in servants:
        for t in s.get("traits") or []:
            if isinstance(t, dict) and t.get("id") and t.get("name"):
                bit = TRAIT_NAME_TO_BIT.get(norm_key(t["name"]))
                if bit:
                    ATLAS_TID_TO_BIT[int(t["id"])] = bit
        for src in (s.get("skills") or []) + (s.get("noblePhantasms") or []):
            for fn in src.get("functions") or []:
                for t in fn.get("functvals") or []:
                    if isinstance(t, dict) and t.get("id") and t.get("name"):
                        bit = TRAIT_NAME_TO_BIT.get(norm_key(t["name"]))
                        if bit:
                            ATLAS_TID_TO_BIT[int(t["id"])] = bit
                for b in fn.get("buffs") or []:
                    for t in (b.get("tvals") or []) + (b.get("ckOpIndv") or []):
                        if isinstance(t, dict) and t.get("id") and t.get("name"):
                            bit = TRAIT_NAME_TO_BIT.get(norm_key(t["name"]))
                            if bit:
                                ATLAS_TID_TO_BIT[int(t["id"])] = bit


def parse_nps_for_servant(svt: dict) -> tuple[dict, dict | None]:
    nps = svt.get("noblePhantasms") or []
    if not nps:
        empty = parse_single_np({})
        return empty, None
    active = [n for n in nps if int(n.get("priority") or 0) >= 100]
    pool = active if active else nps
    pool.sort(key=lambda x: (int(x.get("priority") or 0), int(x.get("id") or 0)))

    # Group by (card, is_aoe) to detect true dual-form NPs (e.g. Melusine ST Arts vs AoE Buster, Ptolemy ST Buster vs AoE Arts)
    groups: list[tuple[tuple[int, int], list[dict]]] = []
    for n in pool:
        col = CARD_COLOR_MAP.get(str(n.get("card") or "1").lower(), 0)
        nt = 2
        for fn in n.get("functions") or []:
            if (fn.get("funcType") or "").startswith("damageNp"):
                t = fn.get("funcTargetType") or ""
                nt = 1 if "All" in t or "Full" in t else 0
                break
        key = (col, nt)
        matched = False
        for gk, gitems in groups:
            if gk == key:
                gitems.append(n)
                matched = True
                break
        if not matched:
            groups.append((key, [n]))

    if len(groups) >= 2 and active:
        form0 = parse_single_np(groups[0][1][-1])
        form1 = parse_single_np(groups[1][1][-1])
        return form0, form1
    return parse_single_np(pool[-1]), None


def rs_escape(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", " ").strip()


def parse_alignment(svt: dict) -> int:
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


def is_form_split_skill(sks: list[dict]) -> bool:
    if len(sks) < 2:
        return False
    has_asc_detail = any("再临" in (x.get("detail") or "") for x in sks)
    has_tf = any(
        fn.get("funcType") == "transformServant"
        for x in sks
        for fn in (x.get("functions") or [])
    )
    return has_asc_detail or has_tf


def empty_support_reason(functions):
    player = [f for f in functions or [] if f.get("funcTargetTeam") != "enemy"]
    if not player:
        return "MissingData"
    if all(f.get("funcType") in ("none", "displayBuffstring") and not f.get("buffs")
           for f in player):
        return "NoEffect"
    return "Unsupported"


def main() -> int:
    servants = fetch_servants()
    build_atlas_tid_map(servants)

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
        attribute = ATTR_MAP.get(norm_key(s.get("attribute") or ""), 0)
        traits = traits_to_mask(s.get("traits") or [])
        if attribute == 1:
            traits |= 1 << 16
        elif attribute == 2:
            traits |= 1 << 17
        elif attribute == 3:
            traits |= 1 << 18
        elif attribute == 4:
            traits |= 1 << 36
        aliases = collect_aliases(s)
        name = aliases[0] if aliases else f"#{cid}"
        atk_max = int(s.get("atkMax") or 10000)

        np0, np1 = parse_nps_for_servant(s)

        # Card hit counts: Atlas keys '1'=Arts, '2'=Buster, '3'=Quick, '4'=Extra -> [A, Q, B, EX]
        hd = s.get("hitsDistribution") or {}
        card_hits = [
            max(1, len(hd.get("1") or [1])),
            max(1, len(hd.get("3") or [1])),
            max(1, len(hd.get("2") or [1])),
            max(1, len(hd.get("4") or [1])),
        ]
        # Per-card base NP gain rate in 0.01% units: [arts, quick, buster, extra, np]
        latest_np = (s.get("noblePhantasms") or [{}])[-1]
        npg = latest_np.get("npGain") or {}
        np_gain_atk = [
            int((npg.get("arts") or [0])[0] or 0),
            int((npg.get("quick") or [0])[0] or 0),
            int((npg.get("buster") or [0])[0] or 0),
            int((npg.get("extra") or [0])[0] or 0),
            np0["np_gain_np"],
        ]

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

        any_split = any(is_form_split_skill(by_num_all[n]) for n in (1, 2, 3)) or (np1 is not None)
        parsed_skills = []
        parsed_alt_skills = [] if any_split else None
        for slot_idx, num in enumerate((1, 2, 3)):
            sks = by_num_all[num]
            if any_split and is_form_split_skill(sks):
                parsed_skills.append(parse_skill(sks[0], cid, slot_idx))
                parsed_alt_skills.append(parse_skill(sks[-1], cid, slot_idx))
            elif sks:
                eff = parse_skill(sks[-1], cid, slot_idx)
                parsed_skills.append(eff)
                if parsed_alt_skills is not None:
                    parsed_alt_skills.append(eff)
            else:
                eff = parse_skill({}, cid, slot_idx)
                parsed_skills.append(eff)
                if parsed_alt_skills is not None:
                    parsed_alt_skills.append(eff)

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
                "attribute": attribute,
                "traits": traits,
                "atk_max": atk_max,
                "np_sources": {n["id"]: n.get("functions") for n in s.get("noblePhantasms") or []},
                "np0": np0,
                "np1": np1,
                "card_hits": card_hits,
                "hit_weights": [hd.get(k) or [100] for k in ("1", "3", "2", "4")],
                "star_gen": int(s["starGen"]),
                "star_absorb": int(s["starAbsorb"]),
                "np_gain_atk": np_gain_atk,
                "deck_cards": deck_cards,
                "extra_aoe": extra_aoe,
                "passive": passive,
                "skills": parsed_skills,
                "alt_skills": parsed_alt_skills,
            }
        )

    records.sort(key=lambda r: r["id"])
    print(f"Parsed {len(records)} playable CN servants (mapped {len(ATLAS_TID_TO_BIT)} trait IDs).")

    def fmt_pm(pms: list[tuple[int, int]]) -> str:
        parts = []
        for m, p in pms[:2]:
            mlit = "TRAIT_ANY" if m == TRAIT_ANY else str(m)
            parts.append(f"PowerMod {{ trait_mask: {mlit}, pct: {p} }}")
        return f"[{parts[0]}, {parts[1]}]"

    def fmt_np_ef(e: dict) -> str:
        if (
            not e["command_buffs"] and e["atk_up"] == 0 and e["np_dmg_up"] == 0 and e["card_up"] == [0, 0, 0]
            and e["powermods"] == [(0, 0), (0, 0)] and e["enemy_def_down"] == 0
            and e["enemy_card_res_down"] == [0, 0, 0] and e["np_gain_up"] == 0
            and e["self_np_charge"] == 0 and e["party_np_charge"] == 0 and e["other_ally_np_charge"] == 0
            and e["party_np_per_turn"] == 0 and e["star_per_turn"] == 0
            and e["party_hp_per_turn"] == 0 and e["star_gain"] == 0
            and not e["solemn_defense"] and e["party_invul_turns"] == 0
            and not e["pierce_def"] and not e["pierce_invul"] and not e["sure_hit"]
            and e["oc_up"] == 0 and e["cd_reduce"] == 0
            and not e["self_sacrifice"] and not e["ally_sacrifice"]
            and not e["retreat_to_back"] and not e["transforms_form"]
            and not e["applies_enemy_debuff_pre"] and not e["applies_enemy_debuff"]
            and e["cond_party_np_charge"] == 0
        ):
            return "NpEffect::EMPTY"
        c = e["card_up"]
        co = e["card_up_oc_step"]
        er = e["enemy_card_res_down"]
        base = (
            f"np_ef({e['atk_up']}, {str(e['atk_up_party']).lower()}, {str(e['atk_up_pre']).lower()}, {e['atk_up_oc_step']}, "
            f"{e['np_dmg_up']}, {str(e['np_dmg_up_pre']).lower()}, {e['np_dmg_up_oc_step']}, [{c[0]}, {c[1]}, {c[2]}], {str(e['card_up_pre']).lower()}, [{co[0]}, {co[1]}, {co[2]}], "
            f"{fmt_pm(e['powermods'])}, {str(e['powermod_pre']).lower()}, {e['powermod_oc_step']}, "
            f"{e['enemy_def_down']}, {str(e['enemy_def_down_pre']).lower()}, "
            f"[{er[0]}, {er[1]}, {er[2]}], {str(e['enemy_card_res_down_pre']).lower()}, "
            f"{e['np_gain_up']}, {str(e['np_gain_up_pre']).lower()}, {str(e['np_gain_up_party']).lower()}, {e['buff_turns']}, "
            f"{e['self_np_charge']}, {e['party_np_charge']}, {e['other_ally_np_charge']}, {e['party_np_per_turn']}, "
            f"{e['star_per_turn']}, {e['star_per_turn_oc_step']}, {e['party_hp_per_turn']}, "
            f"{e['regen_turns']}, {e['star_gain']}, {str(e['solemn_defense']).lower()}, "
            f"{e['party_invul_turns']}, {str(e['pierce_def']).lower()}, {str(e['pierce_invul']).lower()}, "
            f"{str(e['sure_hit']).lower()}, {e['oc_up']}, {str(e['oc_up_party']).lower()}, "
            f"{e['cd_reduce']}, {str(e['cd_reduce_party']).lower()}, "
            f"{str(e['self_sacrifice']).lower()}, {str(e['ally_sacrifice']).lower()}, "
            f"{str(e['retreat_to_back']).lower()}, {str(e['transforms_form']).lower()}, "
            f"{str(e['applies_enemy_debuff_pre']).lower()}, {str(e['applies_enemy_debuff']).lower()}, "
            f"{e['cond_trait_mask']}, {e['cond_party_np_charge']}, {e['cond_party_np_oc_step']}, {str(e['cond_party_np_other_only']).lower()})"
        )

        if not e["command_buffs"]:
            return base
        buffs = ", ".join(
            f"NpCommandBuff {{ target: {b['target']}, kind: NpCommandKind::{b['kind']}, "
            f"pre: {str(b['pre']).lower()}, turns: {b['turns']}, values: {b['values']} }}"
            for b in e["command_buffs"]
        )
        return f"NpEffect {{ command_buffs: &[{buffs}], ..{base} }}"

    def fmt_np_form(n: dict) -> str:
        hits_lit = ", ".join(str(h) for h in n["np_hits"])
        m = n["np_muls"]
        tm = n["np_trait_muls"]
        return (
            f"NpForm {{ np_type: {n['np_type']}, np_color: {n['np_color']}, "
            f"np_muls: [{m[0]}, {m[1]}, {m[2]}, {m[3]}, {m[4]}], "
            f"np_trait_mask: {n['np_trait_mask']}, "
            f"np_trait_muls: [{tm[0]}, {tm[1]}, {tm[2]}, {tm[3]}, {tm[4]}], "
            f"np_trait_scales_with_lv: {str(n['np_trait_scales_with_lv']).lower()}, "
            f"np_hits: &[{hits_lit}], np_gain_np: {n['np_gain_np']}, "
            f"np_effect: {fmt_np_ef(n['np_effect'])} }}"
        )

    def fmt_sk(s: dict) -> str:
        c = s["card_up"]
        er = s["enemy_card_res_down"]
        pc = s["party_card_up"]
        sc = s["self_card_up"]
        ocn = s["on_card_np_charge"]
        oan = s["on_attack_np_charge"]
        dc = s["delayed_card_up"]
        expr = (
            f"sk({s['target']}, {s['np_charge']}, {s['np_charge_lv1']}, "
            f"{s['self_np_charge']}, {s['self_np_charge_lv1']}, {s['np_per_enemy']}, "
            f"{s['np_per_stack']}, {str(s['np_multiply']).lower()}, "
            f"{s['np_cost']}, {str(s['drains_self_np']).lower()}, {s['np_per_turn']}, "
            f"{s['party_np_per_turn']}, {s['np_drain_allies_per_turn']}, "
            f"{s['np_gain_up']}, {str(s['np_gain_party']).lower()}, "
            f"{s['atk_up']}, [{c[0]}, {c[1]}, {c[2]}], {s['extra_up']}, "
            f"{s['np_dmg_up']}, {s['np_dmg_boost']}, {s['crit_up']}, "
            f"{fmt_pm(s['powermods'])}, {str(s['powermod_self']).lower()}, "
            f"{s['enemy_def_down']}, [{er[0]}, {er[1]}, {er[2]}], {s['oc_up']}, "
            f"{s['party_atk_up']}, [{pc[0]}, {pc[1]}, {pc[2]}], {s['party_np_dmg_up']}, "
            f"{s['self_atk_up']}, [{sc[0]}, {sc[1]}, {sc[2]}], {s['self_np_dmg_up']}, "
            f"[{ocn[0]}, {ocn[1]}, {ocn[2]}], [{oan[0]}, {oan[1]}, {oan[2]}], {s['on_attack_stack_turns']}, "
            f"{s['delayed_np']}, {s['delayed_atk']}, {s['delayed_np_dmg']}, [{dc[0]}, {dc[1]}, {dc[2]}], "
            f"{str(s['end_turn_sacrifice']).lower()}, {str(s['end_turn_retreat']).lower()}, "
            f"{str(s['transforms_form']).lower()}, {s['pierce_invul_turns']}, {s['sure_hit_turns']}, "
            f"{s['star_gain']}, {s['star_per_turn']}, {s['star_gen_up']}, "
            f"{s['enemy_stun_turns']}, {str(s['applies_enemy_debuff']).lower()}, "
            f"{s['cond_trait_mask']}, {s['cond_np_charge']}, {s['cond_atk_up']}, "
            f"[{s['cond_card_up'][0]}, {s['cond_card_up'][1]}, {s['cond_card_up'][2]}], "
            f"{s['cond_np_gain_up']}, "
            f"{s['cooldown']}, {s['cooldown_lv1']}, "
            f"{s['cd_reduce']}, {str(s['cd_reduce_self']).lower()}, "
            f"{s['np_seal_turns']}, {str(s['end_turn_sleep']).lower()}, {s['buff_turns']}, "
            f"{s['atk_turns']}, {s['card_turns']}, {s['np_dmg_turns']}, {s['crit_up_turns']}, {s['powermod_turns']}, "
            f"{str(s['card_lock']).lower()}, {str(s['defense']).lower()}, {str(s['heal']).lower()}, "
            f"{s['taunt_turns']}, {s['invul_turns']}, {s['guts_hp']}, {s['def_up']})"
        )

        overrides = []
        if s["delayed_card_lock"]:
            overrides.append("delayed_card_lock: true")
        if s["star_mods"]:
            modifiers = [
                f"StarModifier {{ target: {target}, colors: {colors}, weight: {str(weight).lower()}, "
                f"values: &{levels}, turns: {turns} }}"
                for target, colors, weight, levels, turns in s["star_mods"]
            ]
            overrides.append("star_mods: &[" + ", ".join(modifiers) + "]")
        if len(set(s["star_gain_levels"])) > 1:
            overrides.append(f"star_gain_levels: &{s['star_gain_levels']}")
        return "SkillEffect { " + ", ".join(overrides) + ", .." + expr + " }" if overrides else expr

    def fmt_ps(p: dict) -> str:
        c = p["card_up"]
        return (
            f"ps({p['atk_up']}, [{c[0]}, {c[1]}, {c[2]}], {p['extra_up']}, "
            f"{p['np_dmg_up']}, {p['crit_up']}, {p['np_gain_up']}, "
            f"{p['np_per_turn']}, {p['np_per_turn_x100']}, {p['start_np']}, {p['star_per_turn']}, {p['flat_dmg']})"
        )

    header = r'''//! Auto-generated full FGO CN servant database from Atlas Academy static JSON export.
//!
//! Single source of truth for all playable CN servants: exact ATK, NP Lv.1..5 multipliers,
//! OC/Lv super-effective curves, per-hit distributions, NP gain rates, card hit counts,
//! dual-form skills & NPs, powermods, NP dmg boost (`buffRate`), enemy debuffs, delayed
//! triggers, sacrifice/retreat, passives, class/attribute affinity, and CN OCR aliases.
//! Regenerate via: `python3 tools/gen_servant_db.py`

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServantSpec {
    pub id: i32,
    pub class_id: u8,
    pub np_type: u8,           // 0=targeted, 1=area, 2=support
    pub np_color: u8,          // 0=Arts, 1=Quick, 2=Buster
    pub skills: [(u8, u8); 3], // legacy fallback slot metadata; exact effects come from `EXACT_PROFILES`
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetMode {
    Party,
    SingleAlly,
    OtherAllies,
    SelfOnly,
    Enemy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PowerMod {
    /// Trait bitmask matched against enemy traits (`TRAIT_ANY` = universal).
    pub trait_mask: u64,
    /// Powermod percentage (e.g. `50` = +50%).
    pub pct: i32,
}

impl PowerMod {
    pub const ZERO: Self = Self { trait_mask: 0, pct: 0 };
}

#[derive(Debug, Clone, Copy)]
pub struct StarModifier {
    pub target: TargetMode,
    /// Bits 0..3 correspond to Arts, Quick, Buster and Extra.
    pub colors: u8,
    /// Weight modifiers scale absorption. Drop modifiers add to each hit.
    pub weight: bool,
    pub values: &'static [i32], // per mille, indexed by skill level
    pub turns: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct SkillEffect {
    pub star_mods: &'static [StarModifier],
    pub star_gain_levels: &'static [i32],
    pub target: TargetMode,
    pub np_charge: i32,
    pub np_charge_lv1: i32,
    pub self_np_charge: i32,
    pub self_np_charge_lv1: i32,
    pub np_per_enemy: i32,
    pub np_per_stack: i32,
    pub np_multiply: bool,
    pub np_cost: i32,
    pub drains_self_np: bool,
    pub np_per_turn: i32,
    pub party_np_per_turn: i32,
    pub np_drain_allies_per_turn: i32,
    pub np_gain_up: i32,
    pub np_gain_party: bool,
    pub atk_up: i32,
    pub card_up: [i32; 3],
    pub extra_up: i32,
    pub np_dmg_up: i32,
    pub np_dmg_boost: i32,
    pub crit_up: i32,
    pub powermods: [PowerMod; 2],
    pub powermod_self: bool,
    pub enemy_def_down: i32,
    pub enemy_card_res_down: [i32; 3],
    pub oc_up: u8,
    pub party_atk_up: i32,
    pub party_card_up: [i32; 3],
    pub party_np_dmg_up: i32,
    pub self_atk_up: i32,
    pub self_card_up: [i32; 3],
    pub self_np_dmg_up: i32,
    pub on_card_np_charge: [i32; 3],
    pub on_attack_np_charge: [i32; 3],
    pub on_attack_stack_turns: u8,
    pub delayed_np: i32,
    pub delayed_atk: i32,
    pub delayed_np_dmg: i32,
    pub delayed_card_up: [i32; 3],
    pub end_turn_sacrifice: bool,
    pub end_turn_retreat: bool,
    pub transforms_form: bool,
    pub pierce_invul_turns: u8,
    pub sure_hit_turns: u8,
    pub star_gain: i32,
    pub star_per_turn: i32,
    pub star_gen_up: i32,
    pub enemy_stun_turns: u8,
    pub applies_enemy_debuff: bool,
    pub cond_trait_mask: u64,
    pub cond_np_charge: i32,
    pub cond_atk_up: i32,
    pub cond_card_up: [i32; 3],
    pub cond_np_gain_up: i32,
    pub cooldown: u8,
    pub cooldown_lv1: u8,
    pub cd_reduce: u8,
    pub cd_reduce_self: bool,
    pub np_seal_turns: u8,
    pub end_turn_sleep: bool,
    pub buff_turns: u8,
    pub atk_turns: u8,
    pub card_turns: u8,
    pub np_dmg_turns: u8,
    pub crit_up_turns: u8,
    pub powermod_turns: u8,
    pub card_lock: bool,
    pub delayed_card_lock: bool,
    pub defense: bool,
    pub heal: bool,
    pub taunt_turns: u8,
    pub invul_turns: u8,
    pub guts_hp: i32,
    pub def_up: i32,
}

impl SkillEffect {
    pub const EMPTY: Self = Self {
        star_mods: &[],
        star_gain_levels: &[],
        target: TargetMode::SelfOnly,
        np_charge: 0,
        np_charge_lv1: 0,
        self_np_charge: 0,
        self_np_charge_lv1: 0,
        np_per_enemy: 0,
        np_per_stack: 0,
        np_multiply: false,
        np_cost: 0,
        drains_self_np: false,
        np_per_turn: 0,
        party_np_per_turn: 0,
        np_drain_allies_per_turn: 0,
        np_gain_up: 0,
        np_gain_party: false,
        atk_up: 0,
        card_up: [0, 0, 0],
        extra_up: 0,
        np_dmg_up: 0,
        np_dmg_boost: 0,
        crit_up: 0,
        powermods: [PowerMod::ZERO; 2],
        powermod_self: false,
        enemy_def_down: 0,
        enemy_card_res_down: [0, 0, 0],
        oc_up: 0,
        party_atk_up: 0,
        party_card_up: [0, 0, 0],
        party_np_dmg_up: 0,
        self_atk_up: 0,
        self_card_up: [0, 0, 0],
        self_np_dmg_up: 0,
        on_card_np_charge: [0, 0, 0],
        on_attack_np_charge: [0, 0, 0],
        on_attack_stack_turns: 0,
        delayed_np: 0,
        delayed_atk: 0,
        delayed_np_dmg: 0,
        delayed_card_up: [0, 0, 0],
        end_turn_sacrifice: false,
        end_turn_retreat: false,
        transforms_form: false,
        pierce_invul_turns: 0,
        sure_hit_turns: 0,
        star_gain: 0,
        star_per_turn: 0,
        star_gen_up: 0,
        enemy_stun_turns: 0,
        applies_enemy_debuff: false,
        cond_trait_mask: 0,
        cond_np_charge: 0,
        cond_atk_up: 0,
        cond_card_up: [0, 0, 0],
        cond_np_gain_up: 0,
        cooldown: 6,
        cooldown_lv1: 8,
        cd_reduce: 0,
        cd_reduce_self: false,
        np_seal_turns: 0,
        end_turn_sleep: false,
        buff_turns: 0,
        atk_turns: 0,
        card_turns: 0,
        np_dmg_turns: 0,
        crit_up_turns: 0,
        powermod_turns: 0,
        card_lock: false,
        delayed_card_lock: false,
        defense: false,
        heal: false,
        taunt_turns: 0,
        invul_turns: 0,
        guts_hp: 0,
        def_up: 0,
    };

    pub fn cooldown_at_lv(&self, lv: Option<u32>) -> u8 {
        match lv {
            None => self.cooldown,
            Some(l) if l >= 10 => self.cooldown,
            Some(l) if l >= 6 => self.cooldown_lv1.saturating_sub(1).max(self.cooldown),
            Some(_) => self.cooldown_lv1,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.np_charge == 0
            && self.self_np_charge == 0
            && self.np_per_enemy == 0
            && self.np_per_stack == 0
            && !self.np_multiply
            && self.np_per_turn == 0
            && self.party_np_per_turn == 0
            && self.np_drain_allies_per_turn == 0
            && self.np_gain_up == 0
            && self.atk_up == 0
            && self.card_up == [0, 0, 0]
            && self.extra_up == 0
            && self.np_dmg_up == 0
            && self.np_dmg_boost == 0
            && self.crit_up == 0
            && self.powermods[0].pct == 0
            && self.powermods[1].pct == 0
            && self.enemy_def_down == 0
            && self.enemy_card_res_down == [0, 0, 0]
            && self.oc_up == 0
            && self.party_atk_up == 0
            && self.party_card_up == [0, 0, 0]
            && self.party_np_dmg_up == 0
            && self.self_atk_up == 0
            && self.self_card_up == [0, 0, 0]
            && self.self_np_dmg_up == 0
            && self.on_card_np_charge == [0, 0, 0]
            && self.on_attack_np_charge == [0, 0, 0]
            && self.on_attack_stack_turns == 0
            && self.delayed_np == 0
            && self.delayed_atk == 0
            && self.delayed_np_dmg == 0
            && self.delayed_card_up == [0, 0, 0]
            && !self.end_turn_sacrifice
            && !self.end_turn_retreat
            && !self.transforms_form
            && self.pierce_invul_turns == 0
            && self.sure_hit_turns == 0
            && self.star_gain == 0
            && self.star_per_turn == 0
            && self.star_mods.is_empty()
            && self.star_gen_up == 0
            && self.enemy_stun_turns == 0
            && !self.applies_enemy_debuff
            && self.cond_np_charge == 0
            && self.cond_atk_up == 0
            && self.cond_card_up == [0, 0, 0]
            && self.cond_np_gain_up == 0
            && self.cd_reduce == 0
            && self.np_seal_turns == 0
            && !self.card_lock
            && !self.delayed_card_lock
            && !self.defense
            && !self.heal
            && self.taunt_turns == 0
            && self.invul_turns == 0
            && self.guts_hp == 0
            && self.def_up == 0
    }

    pub fn has_np_gain_buff(&self) -> bool {
        self.np_gain_up > 0
    }

    pub fn has_offense(&self) -> bool {
        self.atk_up > 0
            || self.card_up[0] > 0
            || self.card_up[1] > 0
            || self.card_up[2] > 0
            || self.extra_up > 0
            || self.np_dmg_up > 0
            || self.np_dmg_boost > 0
            || self.crit_up > 0
            || self.powermods[0].pct > 0
            || self.enemy_def_down > 0
            || self.enemy_card_res_down != [0, 0, 0]
            || self.party_atk_up > 0
            || self.party_card_up != [0, 0, 0]
            || self.party_np_dmg_up > 0
            || self.self_atk_up > 0
            || self.self_card_up != [0, 0, 0]
            || self.self_np_dmg_up > 0
    }

    pub fn has_survival(&self) -> bool {
        self.defense
            || self.heal
            || self.taunt_turns > 0
            || self.invul_turns > 0
            || self.guts_hp > 0
            || self.def_up > 0
            || self.np_seal_turns > 0
    }

    pub fn offense_value(&self, dps_np_color: usize) -> i32 {
        let color_bonus = if dps_np_color < 3 {
            self.card_up[dps_np_color]
                + self.party_card_up[dps_np_color]
                + self.enemy_card_res_down[dps_np_color]
        } else {
            self.card_up[0].max(self.card_up[1]).max(self.card_up[2])
        };
        self.atk_up
            + self.party_atk_up
            + self.enemy_def_down
            + color_bonus
            + self.np_dmg_up
            + self.party_np_dmg_up
            + self.np_dmg_boost
            + (self.crit_up / 2)
    }
}

pub const ALIGNMENT_OTHER: u8 = 0;
pub const ALIGNMENT_GOOD: u8 = 1;
pub const ALIGNMENT_NEUTRAL: u8 = 2;
pub const ALIGNMENT_EVIL: u8 = 3;

pub const CLASS_SHIELDER: u8 = 0;
pub const CLASS_SABER: u8 = 1;
pub const CLASS_ARCHER: u8 = 2;
pub const CLASS_LANCER: u8 = 3;
pub const CLASS_RIDER: u8 = 4;
pub const CLASS_CASTER: u8 = 5;
pub const CLASS_ASSASSIN: u8 = 6;
pub const CLASS_BERSERKER: u8 = 7;
pub const CLASS_RULER: u8 = 8;
pub const CLASS_AVENGER: u8 = 9;
pub const CLASS_ALTEREGO: u8 = 10;
pub const CLASS_MOONCANCER: u8 = 11;
pub const CLASS_FOREIGNER: u8 = 12;
pub const CLASS_PRETENDER: u8 = 13;
pub const CLASS_BEAST: u8 = 14;
pub const CLASS_UNBEAST: u8 = 15;
pub const CLASS_BEAST_I: u8 = 20;
pub const CLASS_BEAST_II: u8 = 21;
pub const CLASS_BEAST_III: u8 = 22;
pub const CLASS_BEAST_IV: u8 = 23;

pub const ATTR_UNKNOWN: u8 = 0;
pub const ATTR_SKY: u8 = 1;
pub const ATTR_EARTH: u8 = 2;
pub const ATTR_MAN: u8 = 3;
pub const ATTR_STAR: u8 = 4;
pub const ATTR_BEAST: u8 = 5;

/// Standard FGO attribute affinity multiplier (`attacker` hitting `defender`).
/// Sky > Earth > Man > Sky (1.1x / 0.9x), Star <-> Beast (1.1x mutual), else 1.0x.
pub fn attribute_advantage_mul(attacker: u8, defender: u8) -> f64 {
    match (attacker, defender) {
        (ATTR_SKY, ATTR_EARTH) | (ATTR_EARTH, ATTR_MAN) | (ATTR_MAN, ATTR_SKY) => 1.1,
        (ATTR_EARTH, ATTR_SKY) | (ATTR_MAN, ATTR_EARTH) | (ATTR_SKY, ATTR_MAN) => 0.9,
        (ATTR_STAR, ATTR_BEAST) | (ATTR_BEAST, ATTR_STAR) => 1.1,
        _ => 1.0,
    }
}

pub const TRAIT_DIVINE: u64 = 1 << 0;
pub const TRAIT_HUMANOID: u64 = 1 << 1;
pub const TRAIT_DRAGON: u64 = 1 << 2;
pub const TRAIT_RIDING: u64 = 1 << 3;
pub const TRAIT_DEMONIC: u64 = 1 << 4;
pub const TRAIT_MALE: u64 = 1 << 5;
pub const TRAIT_FEMALE: u64 = 1 << 6;
pub const TRAIT_KING: u64 = 1 << 7;
pub const TRAIT_THREAT_TO_HUMANITY: u64 = 1 << 8;
pub const TRAIT_SERVANT: u64 = 1 << 9;
pub const TRAIT_UNDEAD: u64 = 1 << 10;
pub const TRAIT_WILD_BEAST: u64 = 1 << 11;
pub const TRAIT_ROMAN: u64 = 1 << 12;
pub const TRAIT_ARTHUR: u64 = 1 << 13;
pub const TRAIT_FAE: u64 = 1 << 14;
pub const TRAIT_MECHANICAL: u64 = 1 << 15;
pub const TRAIT_ATTR_SKY: u64 = 1 << 16;
pub const TRAIT_ATTR_EARTH: u64 = 1 << 17;
pub const TRAIT_ATTR_MAN: u64 = 1 << 18;
pub const TRAIT_ALIGN_LAWFUL: u64 = 1 << 19;
pub const TRAIT_ALIGN_CHAOTIC: u64 = 1 << 20;
pub const TRAIT_ALIGN_EVIL: u64 = 1 << 21;
pub const TRAIT_GIANT: u64 = 1 << 22;
pub const TRAIT_WEAK_TO_ENUMA: u64 = 1 << 23;
pub const TRAIT_ALIGN_GOOD: u64 = 1 << 24;
pub const TRAIT_ALIGN_NEUTRAL: u64 = 1 << 25;
pub const TRAIT_HUMAN_MORTAL: u64 = 1 << 26;
pub const TRAIT_CLASS_SEVEN: u64 = 1 << 27;
pub const TRAIT_CLASS_EXTRA: u64 = 1 << 28;
pub const TRAIT_SHADOW: u64 = 1 << 29;
pub const TRAIT_LIVING_HUMAN: u64 = 1 << 30;
pub const TRAIT_SUMMER: u64 = 1 << 31;
pub const TRAIT_DEBUFFED: u64 = 1 << 32;
pub const TRAIT_GUTS_ACTIVE: u64 = 1 << 33;
pub const TRAIT_GENDER_UNKNOWN: u64 = 1 << 34;
pub const TRAIT_RYOZANPAKU: u64 = 1 << 35;
pub const TRAIT_ATTR_STAR: u64 = 1 << 36;
pub const TRAIT_ANY: u64 = u64::MAX;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PassiveEffect {
    pub atk_up: i32,
    pub card_up: [i32; 3],
    pub extra_up: i32,
    pub np_dmg_up: i32,
    pub crit_up: i32,
    pub np_gain_up: i32,
    pub np_per_turn: i32,
    /// Exact per-turn passive NP regen in hundredths of 1% (e.g. `380` = 3.80%/turn for Avengers).
    pub np_per_turn_x100: i32,
    /// Battle-start passive NP charge (e.g. Lady Avalon +20%).
    pub start_np: i32,
    pub star_per_turn: i32,
    pub flat_dmg: i32,
}

impl PassiveEffect {
    pub const EMPTY: Self = Self {
        atk_up: 0,
        card_up: [0, 0, 0],
        extra_up: 0,
        np_dmg_up: 0,
        crit_up: 0,
        np_gain_up: 0,
        np_per_turn: 0,
        np_per_turn_x100: 0,
        start_np: 0,
        star_per_turn: 0,
        flat_dmg: 0,
    };
}

#[allow(clippy::too_many_arguments)]
const fn ps(
    atk_up: i32,
    card_up: [i32; 3],
    extra_up: i32,
    np_dmg_up: i32,
    crit_up: i32,
    np_gain_up: i32,
    np_per_turn: i32,
    np_per_turn_x100: i32,
    start_np: i32,
    star_per_turn: i32,
    flat_dmg: i32,
) -> PassiveEffect {
    PassiveEffect {
        atk_up,
        card_up,
        extra_up,
        np_dmg_up,
        crit_up,
        np_gain_up,
        np_per_turn,
        np_per_turn_x100,
        start_np,
        star_per_turn,
        flat_dmg,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpCommandKind {
    Cards([bool; 3]),
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NpCommandBuff {
    pub target: TargetMode,
    pub kind: NpCommandKind,
    pub pre: bool,
    pub turns: u8,
    /// Atlas per mille, indexed by OC first and NP level second.
    pub values: [[i32; 5]; 5],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NpEffect {
    pub command_buffs: &'static [NpCommandBuff],
    pub atk_up: i32,
    pub atk_up_party: bool,
    pub atk_up_pre: bool,
    pub atk_up_oc_step: i32,
    pub np_dmg_up: i32,
    pub np_dmg_up_pre: bool,
    pub np_dmg_up_oc_step: i32,
    pub card_up: [i32; 3],
    pub card_up_pre: bool,
    pub card_up_oc_step: [i32; 3],
    pub powermods: [PowerMod; 2],
    pub powermod_pre: bool,
    pub powermod_oc_step: i32,
    pub enemy_def_down: i32,
    pub enemy_def_down_pre: bool,
    pub enemy_card_res_down: [i32; 3],
    pub enemy_card_res_down_pre: bool,
    pub np_gain_up: i32,
    pub np_gain_up_pre: bool,
    pub np_gain_up_party: bool,
    pub buff_turns: u8,
    pub self_np_charge: i32,
    pub party_np_charge: i32,
    pub other_ally_np_charge: i32,
    pub party_np_per_turn: i32,
    pub star_per_turn: i32,
    pub star_per_turn_oc_step: i32,
    pub party_hp_per_turn: i32,
    pub regen_turns: u8,
    pub star_gain: i32,
    pub solemn_defense: bool,
    pub party_invul_turns: u8,
    pub pierce_def: bool,
    pub pierce_invul: bool,
    pub sure_hit: bool,
    pub oc_up: u8,
    pub oc_up_party: bool,
    pub cd_reduce: u8,
    pub cd_reduce_party: bool,
    pub self_sacrifice: bool,
    pub ally_sacrifice: bool,
    pub retreat_to_back: bool,
    pub transforms_form: bool,
    pub applies_enemy_debuff_pre: bool,
    pub applies_enemy_debuff: bool,
    pub cond_trait_mask: u64,
    pub cond_party_np_charge: i32,
    pub cond_party_np_oc_step: i32,
    pub cond_party_np_other_only: bool,
}

impl NpEffect {
    pub const EMPTY: Self = Self {
        command_buffs: &[],
        atk_up: 0,
        atk_up_party: false,
        atk_up_pre: false,
        atk_up_oc_step: 0,
        np_dmg_up: 0,
        np_dmg_up_pre: false,
        np_dmg_up_oc_step: 0,
        card_up: [0, 0, 0],
        card_up_pre: false,
        card_up_oc_step: [0, 0, 0],
        powermods: [PowerMod::ZERO; 2],
        powermod_pre: false,
        powermod_oc_step: 0,
        enemy_def_down: 0,
        enemy_def_down_pre: false,
        enemy_card_res_down: [0, 0, 0],
        enemy_card_res_down_pre: false,
        np_gain_up: 0,
        np_gain_up_pre: false,
        np_gain_up_party: false,
        buff_turns: 0,
        self_np_charge: 0,
        party_np_charge: 0,
        other_ally_np_charge: 0,
        party_np_per_turn: 0,
        star_per_turn: 0,
        star_per_turn_oc_step: 0,
        party_hp_per_turn: 0,
        regen_turns: 0,
        star_gain: 0,
        solemn_defense: false,
        party_invul_turns: 0,
        pierce_def: false,
        pierce_invul: false,
        sure_hit: false,
        oc_up: 0,
        oc_up_party: false,
        cd_reduce: 0,
        cd_reduce_party: false,
        self_sacrifice: false,
        ally_sacrifice: false,
        retreat_to_back: false,
        transforms_form: false,
        applies_enemy_debuff_pre: false,
        applies_enemy_debuff: false,
        cond_trait_mask: 0,
        cond_party_np_charge: 0,
        cond_party_np_oc_step: 0,
        cond_party_np_other_only: false,
    };
}

#[allow(clippy::too_many_arguments)]
const fn np_ef(
    atk_up: i32,
    atk_up_party: bool,
    atk_up_pre: bool,
    atk_up_oc_step: i32,
    np_dmg_up: i32,
    np_dmg_up_pre: bool,
    np_dmg_up_oc_step: i32,
    card_up: [i32; 3],
    card_up_pre: bool,
    card_up_oc_step: [i32; 3],
    powermods: [PowerMod; 2],
    powermod_pre: bool,
    powermod_oc_step: i32,
    enemy_def_down: i32,
    enemy_def_down_pre: bool,
    enemy_card_res_down: [i32; 3],
    enemy_card_res_down_pre: bool,
    np_gain_up: i32,
    np_gain_up_pre: bool,
    np_gain_up_party: bool,
    buff_turns: u8,
    self_np_charge: i32,
    party_np_charge: i32,
    other_ally_np_charge: i32,
    party_np_per_turn: i32,
    star_per_turn: i32,
    star_per_turn_oc_step: i32,
    party_hp_per_turn: i32,
    regen_turns: u8,
    star_gain: i32,
    solemn_defense: bool,
    party_invul_turns: u8,
    pierce_def: bool,
    pierce_invul: bool,
    sure_hit: bool,
    oc_up: u8,
    oc_up_party: bool,
    cd_reduce: u8,
    cd_reduce_party: bool,
    self_sacrifice: bool,
    ally_sacrifice: bool,
    retreat_to_back: bool,
    transforms_form: bool,
    applies_enemy_debuff_pre: bool,
    applies_enemy_debuff: bool,
    cond_trait_mask: u64,
    cond_party_np_charge: i32,
    cond_party_np_oc_step: i32,
    cond_party_np_other_only: bool,
) -> NpEffect {
    NpEffect {
        command_buffs: &[],
        atk_up,
        atk_up_party,
        atk_up_pre,
        atk_up_oc_step,
        np_dmg_up,
        np_dmg_up_pre,
        np_dmg_up_oc_step,
        card_up,
        card_up_pre,
        card_up_oc_step,
        powermods,
        powermod_pre,
        powermod_oc_step,
        enemy_def_down,
        enemy_def_down_pre,
        enemy_card_res_down,
        enemy_card_res_down_pre,
        np_gain_up,
        np_gain_up_pre,
        np_gain_up_party,
        buff_turns,
        self_np_charge,
        party_np_charge,
        other_ally_np_charge,
        party_np_per_turn,
        star_per_turn,
        star_per_turn_oc_step,
        party_hp_per_turn,
        regen_turns,
        star_gain,
        solemn_defense,
        party_invul_turns,
        pierce_def,
        pierce_invul,
        sure_hit,
        oc_up,
        oc_up_party,
        cd_reduce,
        cd_reduce_party,
        self_sacrifice,
        ally_sacrifice,
        retreat_to_back,
        transforms_form,
        applies_enemy_debuff_pre,
        applies_enemy_debuff,
        cond_trait_mask,
        cond_party_np_charge,
        cond_party_np_oc_step,
        cond_party_np_other_only,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NpForm {
    pub np_type: u8,
    pub np_color: u8,
    pub np_muls: [u16; 5],
    pub np_trait_mask: u64,
    pub np_trait_muls: [u16; 5],
    pub np_trait_scales_with_lv: bool,
    pub np_hits: &'static [u8],
    pub np_gain_np: u16,
    pub np_effect: NpEffect,
}

#[derive(Debug, Clone, Copy)]
pub struct ExactServantProfile {
    pub id: i32,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub class_id: u8,
    pub alignment: u8,
    pub attribute: u8,
    pub traits: u64,
    pub np_trait_mask: u64,
    pub np_trait_mul: i32,
    pub np_trait_muls: [u16; 5],
    pub np_trait_scales_with_lv: bool,
    pub atk_max: i32,
    pub np_type: u8,
    pub np_color: u8,
    pub np_mul: i32,
    pub np_muls: [u16; 5],
    pub np_hits: &'static [u8],
    /// `[arts, quick, buster, extra, np]` base NP gain rates in 0.01% units.
    pub np_gain_atk: [u16; 5],
    /// `[arts, quick, buster, extra]` hit counts.
    pub card_hits: [u8; 4],
    pub hit_weights: [&'static [u8]; 4],
    pub star_absorb: i32,
    pub star_gen: i32,
    pub passive_star_gen: [i32; 4],
    pub deck_cards: [u8; 5],
    pub extra_aoe: bool,
    pub passive: PassiveEffect,
    pub np_effect: NpEffect,
    pub alt_np: Option<NpForm>,
    pub form0_np_id: u32,
    pub form1_np_id: u32,
    pub skills: [SkillEffect; 3],
    pub alt_skills: Option<[SkillEffect; 3]>,
}

impl ExactServantProfile {
    pub fn active_np(&self, form: u8) -> NpForm {
        if form > 0 {
            if let Some(alt) = self.alt_np {
                return alt;
            }
        }
        NpForm {
            np_type: self.np_type,
            np_color: self.np_color,
            np_muls: self.np_muls,
            np_trait_mask: self.np_trait_mask,
            np_trait_muls: self.np_trait_muls,
            np_trait_scales_with_lv: self.np_trait_scales_with_lv,
            np_hits: self.np_hits,
            np_gain_np: self.np_gain_atk[4],
            np_effect: self.np_effect,
        }
    }
}

#[allow(clippy::too_many_arguments)]
const fn sk(
    target: TargetMode,
    np_charge: i32,
    np_charge_lv1: i32,
    self_np_charge: i32,
    self_np_charge_lv1: i32,
    np_per_enemy: i32,
    np_per_stack: i32,
    np_multiply: bool,
    np_cost: i32,
    drains_self_np: bool,
    np_per_turn: i32,
    party_np_per_turn: i32,
    np_drain_allies_per_turn: i32,
    np_gain_up: i32,
    np_gain_party: bool,
    atk_up: i32,
    card_up: [i32; 3],
    extra_up: i32,
    np_dmg_up: i32,
    np_dmg_boost: i32,
    crit_up: i32,
    powermods: [PowerMod; 2],
    powermod_self: bool,
    enemy_def_down: i32,
    enemy_card_res_down: [i32; 3],
    oc_up: u8,
    party_atk_up: i32,
    party_card_up: [i32; 3],
    party_np_dmg_up: i32,
    self_atk_up: i32,
    self_card_up: [i32; 3],
    self_np_dmg_up: i32,
    on_card_np_charge: [i32; 3],
    on_attack_np_charge: [i32; 3],
    on_attack_stack_turns: u8,
    delayed_np: i32,
    delayed_atk: i32,
    delayed_np_dmg: i32,
    delayed_card_up: [i32; 3],
    end_turn_sacrifice: bool,
    end_turn_retreat: bool,
    transforms_form: bool,
    pierce_invul_turns: u8,
    sure_hit_turns: u8,
    star_gain: i32,
    star_per_turn: i32,
    star_gen_up: i32,
    enemy_stun_turns: u8,
    applies_enemy_debuff: bool,
    cond_trait_mask: u64,
    cond_np_charge: i32,
    cond_atk_up: i32,
    cond_card_up: [i32; 3],
    cond_np_gain_up: i32,
    cooldown: u8,
    cooldown_lv1: u8,
    cd_reduce: u8,
    cd_reduce_self: bool,
    np_seal_turns: u8,
    end_turn_sleep: bool,
    buff_turns: u8,
    atk_turns: u8,
    card_turns: u8,
    np_dmg_turns: u8,
    crit_up_turns: u8,
    powermod_turns: u8,
    card_lock: bool,
    defense: bool,
    heal: bool,
    taunt_turns: u8,
    invul_turns: u8,
    guts_hp: i32,
    def_up: i32,
) -> SkillEffect {
    SkillEffect {
        star_mods: &[],
        star_gain_levels: &[],
        target,
        np_charge,
        np_charge_lv1,
        self_np_charge,
        self_np_charge_lv1,
        np_per_enemy,
        np_per_stack,
        np_multiply,
        np_cost,
        drains_self_np,
        np_per_turn,
        party_np_per_turn,
        np_drain_allies_per_turn,
        np_gain_up,
        np_gain_party,
        atk_up,
        card_up,
        extra_up,
        np_dmg_up,
        np_dmg_boost,
        crit_up,
        powermods,
        powermod_self,
        enemy_def_down,
        enemy_card_res_down,
        oc_up,
        party_atk_up,
        party_card_up,
        party_np_dmg_up,
        self_atk_up,
        self_card_up,
        self_np_dmg_up,
        on_card_np_charge,
        on_attack_np_charge,
        on_attack_stack_turns,
        delayed_np,
        delayed_atk,
        delayed_np_dmg,
        delayed_card_up,
        end_turn_sacrifice,
        end_turn_retreat,
        transforms_form,
        pierce_invul_turns,
        sure_hit_turns,
        star_gain,
        star_per_turn,
        star_gen_up,
        enemy_stun_turns,
        applies_enemy_debuff,
        cond_trait_mask,
        cond_np_charge,
        cond_atk_up,
        cond_card_up,
        cond_np_gain_up,
        cooldown,
        cooldown_lv1,
        cd_reduce,
        cd_reduce_self,
        np_seal_turns,
        end_turn_sleep,
        buff_turns,
        atk_turns,
        card_turns,
        np_dmg_turns,
        crit_up_turns,
        powermod_turns,
        card_lock,
        delayed_card_lock: false,
        defense,
        heal,
        taunt_turns,
        invul_turns,
        guts_hp,
        def_up,
    }
}
'''

    lines = [
        header,
        f"// Sorted by `id` ({len(records)} playable CN servants) for O(log N) binary search.",
        "pub const EXACT_PROFILES: &[ExactServantProfile] = &[",
    ]

    for r in records:
        n0 = r["np0"]
        n1 = r["np1"]
        sk_strs = [fmt_sk(s) for s in r["skills"]]
        if r["alt_skills"] is not None:
            alt_strs = [fmt_sk(s) for s in r["alt_skills"]]
            alt_lit = f"Some([{alt_strs[0]}, {alt_strs[1]}, {alt_strs[2]}])"
        else:
            alt_lit = "None"
        alt_np_lit = f"Some({fmt_np_form(n1)})" if n1 is not None else "None"
        f1_id = n1["id"] if n1 is not None else 0
        alias_lit = ", ".join(f'"{a}"' for a in r["aliases"])
        dc = r["deck_cards"]
        m = n0["np_muls"]
        tm = n0["np_trait_muls"]
        hits_lit = ", ".join(str(h) for h in n0["np_hits"])
        ga = r["np_gain_atk"]
        ch = r["card_hits"]
        weights = ", ".join(f"&{w}" for w in r["hit_weights"])
        lines.append(
            f'    ExactServantProfile {{ id: {r["id"]}, name: "{r["name"]}", '
            f'aliases: &[{alias_lit}], '
            f'class_id: {r["class_id"]}, alignment: {r["alignment"]}, attribute: {r["attribute"]}, '
            f'traits: {r["traits"]}, np_trait_mask: {n0["np_trait_mask"]}, '
            f'np_trait_mul: {n0["np_trait_mul"]}, '
            f'np_trait_muls: [{tm[0]}, {tm[1]}, {tm[2]}, {tm[3]}, {tm[4]}], '
            f'np_trait_scales_with_lv: {str(n0["np_trait_scales_with_lv"]).lower()}, '
            f'atk_max: {r["atk_max"]}, np_type: {n0["np_type"]}, '
            f'np_color: {n0["np_color"]}, np_mul: {n0["np_mul"]}, '
            f'np_muls: [{m[0]}, {m[1]}, {m[2]}, {m[3]}, {m[4]}], '
            f'np_hits: &[{hits_lit}], '
            f'np_gain_atk: [{ga[0]}, {ga[1]}, {ga[2]}, {ga[3]}, {ga[4]}], '
            f'card_hits: [{ch[0]}, {ch[1]}, {ch[2]}, {ch[3]}], '
            f'hit_weights: [{weights}], star_absorb: {r["star_absorb"]}, star_gen: {r["star_gen"]}, '
            f'passive_star_gen: {r["passive"]["star_gen"]}, '
            f'deck_cards: [{dc[0]}, {dc[1]}, {dc[2]}, {dc[3]}, {dc[4]}], '
            f'extra_aoe: {str(r["extra_aoe"]).lower()}, '
            f'passive: {fmt_ps(r["passive"])}, '
            f'np_effect: {fmt_np_ef(n0["np_effect"])}, '
            f'alt_np: {alt_np_lit}, form0_np_id: {n0["id"]}, form1_np_id: {f1_id}, '
            f'skills: [{sk_strs[0]}, {sk_strs[1]}, {sk_strs[2]}], '
            f'alt_skills: {alt_lit} }},'
        )

    lines.extend([
        "];", "",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub enum EmptySupportReason { MissingData, NoEffect, Unsupported }", "",
        "/// (servant collection number, form, Atlas NP ID, reason)",
        "pub const EMPTY_SUPPORT_NPS: &[(i32, u8, u32, EmptySupportReason)] = &[",
    ])
    for r in records:
        for form, n in enumerate((r["np0"], r["np1"])):
            if n and n["np_type"] == 2 and fmt_np_ef(n["np_effect"]) == "NpEffect::EMPTY":
                reason = empty_support_reason(r["np_sources"].get(n["id"]))
                lines.append(f"    ({r['id']}, {form}, {n['id']}, EmptySupportReason::{reason}),")
    footer = r'''];

pub fn find_exact_profile(id: i32) -> Option<&'static ExactServantProfile> {
    EXACT_PROFILES
        .binary_search_by_key(&id, |p| p.id)
        .ok()
        .map(|i| &EXACT_PROFILES[i])
}

pub fn skill_effect_for_form(spec: ServantSpec, skill_idx: usize, form: u8) -> SkillEffect {
    if skill_idx >= 3 {
        return SkillEffect::EMPTY;
    }
    if let Some(profile) = find_exact_profile(spec.id) {
        if form > 0 {
            if let Some(alt) = profile.alt_skills {
                return alt[skill_idx];
            }
        }
        return profile.skills[skill_idx];
    }
    skill_effect_for(spec, skill_idx)
}

pub fn skill_effect_for(spec: ServantSpec, skill_idx: usize) -> SkillEffect {
    if skill_idx >= 3 {
        return SkillEffect::EMPTY;
    }
    if let Some(profile) = find_exact_profile(spec.id) {
        return profile.skills[skill_idx];
    }
    let (skill_type, mode) = spec.skills[skill_idx];
    if skill_type == 0 {
        return SkillEffect::EMPTY;
    }
    let target = match mode {
        0 => TargetMode::Party,
        1 => TargetMode::SingleAlly,
        2 => TargetMode::OtherAllies,
        3 | 4 => TargetMode::Enemy,
        _ => TargetMode::SelfOnly,
    };
    let mut e = SkillEffect { target, ..SkillEffect::EMPTY };
    match skill_type {
        1 => { e.atk_up = 20; e.card_up = [20, 20, 20]; e.buff_turns = 3; }
        2 => { e.np_charge = if mode == 0 { 20 } else { 30 }; }
        3 => { e.np_dmg_up = 30; e.buff_turns = 1; }
        4 => { e.card_up = [25, 25, 25]; e.buff_turns = 3; }
        5 => { e.atk_up = 20; e.crit_up = 30; e.buff_turns = 3; }
        6 => { e.crit_up = 30; e.buff_turns = 3; }
        7 => { e.heal = true; }
        8 | 9 => { e.defense = true; e.invul_turns = 1; }
        _ => {}
    }
    e
}

pub fn parse_class_id(c: &str) -> Option<u8> {
    let low = c.to_ascii_lowercase();
    if c.contains("盾") || low.contains("shielder") { Some(CLASS_SHIELDER) }
    else if c.contains("剑") || low.contains("saber") { Some(CLASS_SABER) }
    else if c.contains("弓") || low.contains("archer") { Some(CLASS_ARCHER) }
    else if c.contains("枪") || low.contains("lancer") { Some(CLASS_LANCER) }
    else if c.contains("骑") || low.contains("rider") { Some(CLASS_RIDER) }
    else if c.contains("魔术") || c.contains("魔木") || c.contains("术师") || c.contains("术") || low.contains("caster") { Some(CLASS_CASTER) }
    else if c.contains("暗") || c.contains("杀") || low.contains("assassin") { Some(CLASS_ASSASSIN) }
    else if c.contains("狂") || low.contains("berserker") { Some(CLASS_BERSERKER) }
    else if c.contains("裁") || low.contains("ruler") { Some(CLASS_RULER) }
    else if c.contains("复仇") || low.contains("avenger") { Some(CLASS_AVENGER) }
    else if c.contains("他人格") || c.contains("丑") || low.contains("alterego") { Some(CLASS_ALTEREGO) }
    else if c.contains("月之") || c.contains("之癌") || c.contains("月") || low.contains("mooncancer") { Some(CLASS_MOONCANCER) }
    else if c.contains("降临") || c.contains("外") || low.contains("foreigner") { Some(CLASS_FOREIGNER) }
    else if c.contains("伪") || low.contains("pretender") { Some(CLASS_PRETENDER) }
    else if low.contains("unbeast") || low.contains("un-beast") || low.contains("u-beast") { Some(CLASS_UNBEAST) }
    else if low.contains("beastiv") || low.contains("beast_iv") || low.contains("beast iv") || low.contains("beast4") { Some(CLASS_BEAST_IV) }
    else if low.contains("beastiii") || low.contains("beast_iii") || low.contains("beast iii") || low.contains("beast3") { Some(CLASS_BEAST_III) }
    else if low.contains("beastii") || low.contains("beast_ii") || low.contains("beast ii") || low.contains("beast2") { Some(CLASS_BEAST_II) }
    else if low.contains("beasti") || low.contains("beast_i") || low.contains("beast i") || low.contains("beast1") || low.contains("beasti_lost") { Some(CLASS_BEAST_I) }
    else if c.contains("兽") || low.contains("beast") { Some(CLASS_BEAST) }
    else { None }
}

/// Complete FGO directional class affinity multiplier (`attacker_class` hitting `defender_class`).
///
/// Covers all standard 7 classes, Extra classes, playable `Beast (14)` (Draco / Space Eresh),
/// playable `UnBeast (15)` (U-Olga Marie `#444`), and enemy boss classes `Beast I..IV (20..=23)`.
pub fn class_advantage_mul(attacker_class: u8, defender_class: u8) -> f64 {
    if attacker_class == CLASS_SHIELDER || defender_class == CLASS_SHIELDER {
        return 1.0;
    }
    match attacker_class {
        CLASS_SABER => match defender_class {
            CLASS_LANCER | CLASS_BERSERKER => 2.0,
            CLASS_ARCHER | CLASS_RULER | CLASS_BEAST | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_ARCHER => match defender_class {
            CLASS_SABER | CLASS_BERSERKER => 2.0,
            CLASS_LANCER | CLASS_RULER | CLASS_BEAST | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_LANCER => match defender_class {
            CLASS_ARCHER | CLASS_BERSERKER => 2.0,
            CLASS_SABER | CLASS_RULER | CLASS_BEAST | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_RIDER => match defender_class {
            CLASS_CASTER | CLASS_BERSERKER | CLASS_BEAST_I => 2.0,
            CLASS_ASSASSIN | CLASS_RULER | CLASS_BEAST | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_CASTER => match defender_class {
            CLASS_ASSASSIN | CLASS_BERSERKER | CLASS_BEAST_I => 2.0,
            CLASS_RIDER | CLASS_RULER | CLASS_BEAST | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_ASSASSIN => match defender_class {
            CLASS_RIDER | CLASS_BERSERKER | CLASS_BEAST_I => 2.0,
            CLASS_CASTER | CLASS_RULER | CLASS_BEAST | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_BERSERKER => match defender_class {
            CLASS_FOREIGNER => 0.5,
            _ => 1.5,
        },
        CLASS_RULER => match defender_class {
            CLASS_BERSERKER | CLASS_MOONCANCER | CLASS_BEAST | CLASS_UNBEAST => 2.0,
            CLASS_AVENGER => 0.5,
            _ => 1.0,
        },
        CLASS_AVENGER => match defender_class {
            CLASS_BERSERKER | CLASS_RULER | CLASS_BEAST => 2.0,
            CLASS_MOONCANCER | CLASS_UNBEAST => 0.5,
            _ => 1.0,
        },
        CLASS_ALTEREGO => match defender_class {
            CLASS_RIDER | CLASS_CASTER | CLASS_ASSASSIN => 1.5,
            CLASS_BERSERKER | CLASS_FOREIGNER | CLASS_BEAST | CLASS_UNBEAST => 2.0,
            CLASS_BEAST_III => 1.2,
            CLASS_SABER | CLASS_ARCHER | CLASS_LANCER | CLASS_PRETENDER => 0.5,
            _ => 1.0,
        },
        CLASS_MOONCANCER => match defender_class {
            CLASS_BERSERKER | CLASS_AVENGER | CLASS_BEAST => 2.0,
            CLASS_BEAST_III => 1.2,
            CLASS_RULER => 0.5,
            _ => 1.0,
        },
        CLASS_FOREIGNER => match defender_class {
            CLASS_BERSERKER | CLASS_FOREIGNER | CLASS_PRETENDER | CLASS_BEAST => 2.0,
            CLASS_BEAST_III => 1.2,
            CLASS_ALTEREGO => 0.5,
            _ => 1.0,
        },
        CLASS_PRETENDER => match defender_class {
            CLASS_SABER | CLASS_ARCHER | CLASS_LANCER => 1.5,
            CLASS_BERSERKER | CLASS_ALTEREGO | CLASS_BEAST => 2.0,
            CLASS_RIDER | CLASS_CASTER | CLASS_ASSASSIN | CLASS_FOREIGNER => 0.5,
            _ => 1.0,
        },
        CLASS_BEAST => match defender_class {
            CLASS_SABER..=CLASS_ASSASSIN => 1.5,
            CLASS_BERSERKER => 2.0,
            CLASS_UNBEAST => 1.5,
            CLASS_RULER..=CLASS_PRETENDER => 0.5,
            _ => 1.0,
        },
        CLASS_UNBEAST => match defender_class {
            CLASS_BERSERKER | CLASS_AVENGER | CLASS_ALTEREGO => 2.0,
            CLASS_RULER | CLASS_BEAST | CLASS_BEAST_I..=CLASS_BEAST_IV => 0.5,
            _ => 1.0,
        },
        CLASS_BEAST_I => match defender_class {
            CLASS_SABER | CLASS_ARCHER | CLASS_LANCER | CLASS_BERSERKER => 2.0,
            CLASS_UNBEAST => 1.5,
            CLASS_AVENGER => 0.5,
            _ => 1.0,
        },
        CLASS_BEAST_II | CLASS_BEAST_III | CLASS_BEAST_IV => match defender_class {
            CLASS_BERSERKER => 2.0,
            CLASS_UNBEAST => 1.5,
            _ => 1.0,
        },
        _ => 1.0,
    }
}

/// Defensive damage multiplier taken by `defender_class` when attacked by `enemy_class`.
pub fn defensive_class_mul(defender_class: u8, enemy_class: u8) -> f64 {
    class_advantage_mul(enemy_class, defender_class)
}

/// Preferred Support class-filter tab to counter `enemy_class` (falls back to `berserker`).
pub fn counter_support_tab(enemy_class: u8) -> &'static str {
    match enemy_class {
        CLASS_SABER => "archer",
        CLASS_ARCHER => "lancer",
        CLASS_LANCER => "saber",
        CLASS_RIDER => "assassin",
        CLASS_CASTER => "rider",
        CLASS_ASSASSIN => "caster",
        CLASS_RULER => "extra",
        CLASS_BEAST_I => "rider",
        CLASS_BEAST_III => "extra",
        _ => "berserker",
    }
}

fn strip_level_prefix(s: &str) -> &str {
    for marker in ["等级", "Lv.", "LV.", "级", "級"] {
        if let Some(pos) = s.find(marker) {
            if s[..pos].chars().count() <= 4 {
                return &s[pos + marker.len()..];
            }
        }
    }
    s
}

fn normalize_name(s: &str) -> String {
    strip_level_prefix(s)
        .chars()
        .map(|c| match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .skip_while(|c| c.is_ascii_digit() || c.is_whitespace())
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '·' | '・'
                        | '。'
                        | '.'
                        | '-'
                        | '—'
                        | '－'
                        | '/'
                        | '／'
                        | ':'
                        | '：'
                        | '['
                        | ']'
                        | '〔'
                        | '〕'
                        | '【'
                        | '】'
                        | '('
                        | ')'
                        | '（'
                        | '）'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn within_one_char_edit(a: &str, b: &str) -> bool {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len() < 3 || bc.len() < 3 || ac.len().abs_diff(bc.len()) > 1 {
        return false;
    }
    if ac.len() == bc.len() {
        return ac.iter().zip(&bc).filter(|(x, y)| x != y).count() <= 1;
    }
    let (short, long) = if ac.len() < bc.len() {
        (&ac, &bc)
    } else {
        (&bc, &ac)
    };
    let (mut i, mut j, mut edits) = (0usize, 0usize, 0usize);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            j += 1;
        }
    }
    true
}

pub fn lookup_servant_id_by_ocr(name_text: &str, class_text: &str) -> Option<i32> {
    // Preserve the historical ranking for single-result search callers outside battle.
    ocr_servant_candidates(name_text, parse_class_id(class_text)).first().copied()
}

/// All equally good OCR matches. A profile with multiple matching aliases counts once.
pub fn ocr_servant_candidates(name_text: &str, want_class: Option<u8>) -> Vec<i32> {
    let query = normalize_name(name_text);
    let len = query.chars().count();
    let mut ids = Vec::new();
    if len < 2 {
        return ids;
    }
    let mut best = (true, usize::MAX);
    for p in EXACT_PROFILES {
        if want_class.is_some_and(|cid| {
            p.class_id != cid && !(cid == CLASS_BEAST && p.class_id == CLASS_UNBEAST)
        }) {
            continue;
        }
        for &alias in p.aliases {
            let name = normalize_name(alias);
            if name.is_empty() {
                continue;
            }
            let fuzzy = !name.contains(&query) && !query.contains(&name);
            if fuzzy && (!best.0 || len < 3 || !within_one_char_edit(&query, &name)) {
                continue;
            }
            let rank = (fuzzy, name.chars().count().abs_diff(len));
            if rank < best {
                ids.clear();
                best = rank;
            }
            if rank == best && ids.last() != Some(&p.id) {
                ids.push(p.id);
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_live_party_from_bottom_bar_ocr() {
        assert_eq!(lookup_servant_id_by_ocr("等级100星之希耶尔", "月之癌"), Some(418));
        assert_eq!(lookup_servant_id_by_ocr("我级100星之希耶尔", "月之腐"), Some(418));
        assert_eq!(lookup_servant_id_by_ocr("所多玛之兽/／德拉科", ""), Some(377));
        assert_eq!(lookup_servant_id_by_ocr("所多玛之单／德拉科", ""), Some(377));
        assert_eq!(lookup_servant_id_by_ocr("Archetype: Earth", ""), Some(351));
        assert_eq!(lookup_servant_id_by_ocr("等级60 阿尔托莉雅", "魔术师"), Some(284));
        assert_eq!(lookup_servant_id_by_ocr("浮級60 阿尔托莉雅", "魔木师"), Some(284));
        assert_eq!(lookup_servant_id_by_ocr("等级120 伊吹童子", "狂战士"), Some(355));
        assert_eq!(lookup_servant_id_by_ocr("等级90 阿尔托莉雅", "剑士"), Some(2));
        assert_eq!(lookup_servant_id_by_ocr("等级120 U-奥尔加玛丽", "兽"), Some(444));
        assert_eq!(lookup_servant_id_by_ocr("阿周那 ［Alter］", "berserker"), Some(247));
        assert_eq!(lookup_servant_id_by_ocr("阿周那 ［Alter］", ""), Some(247));
        assert_eq!(lookup_servant_id_by_ocr("库·丘林 ［Alter］", "berserker"), Some(98));
        assert_eq!(lookup_servant_id_by_ocr("伊吹童于", "berserker"), Some(355));
        assert_eq!(lookup_servant_id_by_ocr("梅芙", "caster"), None);
    }

    #[test]
    fn exact_profiles_preserve_physics_primitives_and_survival_fields() {
        let ciel = find_exact_profile(418).unwrap();
        assert_eq!(ciel.skills[1].buff_turns, 3);
        assert_eq!(ciel.skills[0].np_per_turn, 10);
        let ibuki = find_exact_profile(355).unwrap();
        assert_eq!(ibuki.skills[0].buff_turns, 3);
        assert_eq!(ibuki.skills[1].buff_turns, 3);
        assert_eq!(ibuki.skills[1].cd_reduce, 1);
        let artoria = find_exact_profile(2).unwrap();
        assert_eq!(artoria.skills[0].buff_turns, 3);
        assert_eq!(artoria.skills[1].buff_turns, 1);
        let georgios = find_exact_profile(24).unwrap();
        assert_eq!(georgios.skills[0].taunt_turns, 3);
        assert!(georgios.skills[0].def_up >= 30);
        assert!(georgios.skills[2].guts_hp >= 1000);
        let herc = find_exact_profile(47).unwrap();
        assert_eq!(herc.skills[1].invul_turns, 1);
        assert!(herc.skills[2].guts_hp >= 1000);
        assert_eq!(herc.deck_cards, [1, 0, 2, 2, 2]);
        let castoria = find_exact_profile(284).unwrap();
        assert_eq!(castoria.skills[1].np_gain_up, 30);
        assert!(castoria.skills[1].np_gain_party);
        assert_eq!(castoria.skills[1].buff_turns, 3);
        let olga = find_exact_profile(444).unwrap();
        assert_eq!(olga.skills[0].star_gain, 50);
        assert_eq!(olga.skills[0].cd_reduce, 2);
        assert!(olga.skills[0].cd_reduce_self);
        assert_eq!(olga.skills[0].np_seal_turns, 1);
        assert_eq!(olga.skills[1].self_np_charge, 300);
        assert_eq!(olga.skills[1].np_charge, 0);
        let olga_asc3 = olga.alt_skills.expect("U-Olga Marie must expose Form 1 (Asc 3) alt_skills");
        assert_eq!(olga_asc3[1].self_np_charge, 20);
        assert_eq!(olga_asc3[1].np_charge, 30);
        assert_eq!(olga.skills[2].np_cost, 100);
        assert!(olga.skills[2].drains_self_np);
        assert_eq!(olga.skills[2].card_up, [0, 0, 30]);
        assert_eq!(olga.skills[2].self_card_up, [0, 0, 20]);
        assert_eq!(olga.skills[2].extra_up, 100);
        assert_eq!(olga.skills[2].card_turns, 3);
        assert_eq!(olga.skills[2].powermod_turns, 1);
        assert_eq!(olga.np_trait_mask, TRAIT_ATTR_MAN | TRAIT_ATTR_STAR);
        assert_eq!(olga.np_trait_muls, [150, 162, 175, 187, 200]);
        assert!(!olga.np_trait_scales_with_lv);
        assert_eq!(olga.np_effect.atk_up, 10);
        assert!(olga.np_effect.atk_up_party);
        assert!(!olga.np_effect.atk_up_pre);
        let merlin = find_exact_profile(150).unwrap();
        assert_eq!(merlin.skills[2].card_turns, 3);
        assert_eq!(merlin.skills[2].crit_up_turns, 1);
        let oberon = find_exact_profile(316).unwrap();
        assert!(oberon.skills[2].end_turn_sleep);
        assert_eq!(oberon.skills[2].np_dmg_boost, 100);
        assert_eq!(oberon.skills[2].cooldown, 8);
        let koyan = find_exact_profile(314).unwrap();
        assert_eq!(koyan.skills[0].cd_reduce, 2);
        assert!(!koyan.skills[0].cd_reduce_self);
        assert_eq!(koyan.skills[1].on_card_np_charge, [0, 0, 10]);
        assert!(koyan.skills[1].powermods[0].pct == 50);
        let melusine = find_exact_profile(312).unwrap();
        assert!(melusine.skills[2].transforms_form);
        assert_eq!(melusine.skills[2].np_charge, 100);
        assert_eq!(melusine.np_type, 0);
        assert_eq!(melusine.alt_np.unwrap().np_type, 1);
        assert_eq!(melusine.alt_np.unwrap().np_color, 2);
        let tiamat = find_exact_profile(376).unwrap();
        assert_eq!(tiamat.skills[2].cooldown, 2);
        assert_eq!(castoria.alignment, ALIGNMENT_GOOD);
        assert_eq!(ciel.alignment, ALIGNMENT_GOOD);
        assert_ne!(ibuki.alignment, ALIGNMENT_GOOD);
        assert_eq!(find_exact_profile(309).unwrap().alignment, ALIGNMENT_EVIL);
        assert_eq!(parse_class_id("berserker"), Some(7));
        assert_eq!(class_advantage_mul(6, 4), 2.0);
        assert_eq!(counter_support_tab(4), "assassin");
        assert_eq!(castoria.passive.card_up[0], 12);
        assert_eq!(castoria.passive.crit_up, 10);
        assert_eq!(ciel.passive.crit_up, 12);
        assert_eq!(olga.passive.card_up[0], 10);
        assert_eq!(olga.passive.flat_dmg, 250);
        let dioscuri = find_exact_profile(278).unwrap();
        assert_eq!(dioscuri.passive.card_up, [0, 8, 7]);
        assert_eq!(dioscuri.passive.np_per_turn, 3);
        assert_eq!(dioscuri.passive.np_gain_up, 5);
        assert_eq!(dioscuri.passive.flat_dmg, 225);
    }

    #[test]
    fn class_affinity_covers_unbeast_and_beast_bosses() {
        assert_eq!(find_exact_profile(444).unwrap().class_id, CLASS_UNBEAST);
        assert_eq!(parse_class_id("Beast I"), Some(CLASS_BEAST_I));
        assert_eq!(parse_class_id("UnBeast"), Some(CLASS_UNBEAST));
        assert_eq!(class_advantage_mul(CLASS_UNBEAST, CLASS_BEAST_I), 0.5);
        assert_eq!(defensive_class_mul(CLASS_UNBEAST, CLASS_BEAST_I), 1.5);
        assert_eq!(class_advantage_mul(CLASS_UNBEAST, CLASS_RIDER), 1.0);
        assert_eq!(defensive_class_mul(CLASS_UNBEAST, CLASS_RIDER), 0.5);
        assert_eq!(class_advantage_mul(CLASS_UNBEAST, CLASS_BERSERKER), 2.0);
        assert_eq!(defensive_class_mul(CLASS_UNBEAST, CLASS_BERSERKER), 1.5);
        for cls in [CLASS_RIDER, CLASS_CASTER, CLASS_ASSASSIN] {
            assert_eq!(class_advantage_mul(cls, CLASS_BEAST_I), 2.0);
            assert_eq!(defensive_class_mul(cls, CLASS_BEAST_I), 1.0);
        }
        for cls in [CLASS_SABER, CLASS_ARCHER, CLASS_LANCER] {
            assert_eq!(class_advantage_mul(cls, CLASS_BEAST_I), 1.0);
            assert_eq!(defensive_class_mul(cls, CLASS_BEAST_I), 2.0);
        }
        assert_eq!(class_advantage_mul(CLASS_AVENGER, CLASS_BEAST_I), 1.0);
        assert_eq!(defensive_class_mul(CLASS_AVENGER, CLASS_BEAST_I), 0.5);
        assert_eq!(class_advantage_mul(CLASS_BERSERKER, CLASS_BEAST_I), 1.5);
        assert_eq!(defensive_class_mul(CLASS_BERSERKER, CLASS_BEAST_I), 2.0);
        assert_eq!(counter_support_tab(CLASS_BEAST_I), "rider");
    }
}
'''

    lines.append(footer)
    OUT_RS.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"Wrote {OUT_RS} ({OUT_RS.stat().st_size / 1024:.1f} KB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
