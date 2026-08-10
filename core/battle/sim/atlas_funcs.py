"""Partial Atlas NiceFunc → EffectSpec dict parser.

Maps compact skill ``functions`` entries (as stored by ``fetch_servant_stats``)
into the sim's effect dicts used by ``skills`` / ``effects``.

**Value scaling (svals.Value)** for rate-style mods (ATK, DEF, card, NP dmg, …):

Atlas Nice svals usually use **milli** units where ``1000 = 100%``
(``200`` → +20%, ``20`` → +2% Madness E, ``2000`` → +200%).

Heuristics used here:

- If ``0 <= |value| <= 5`` → already a fraction (``0.2`` = +20%).
- If ``|value| > 500`` → milli → ``v / 1000`` (``2000`` → ``2.0``).
- If ``10 <= |value| <= 500`` → milli → ``v / 1000`` (Atlas standard for
  ATK/DEF/card/crit in this range). Hand-written percent points (``20`` = 20%)
  should be authored as fractions (``0.2``) in team YAML / presets instead.

NP charge (``gainNp`` / ``chargeNp``):

- ``|value| >= 100`` → milli NP (``3000`` → 30 NP%, ``5000`` → 50).
- ``|value| > 5`` (and ``< 100``) → percent points (``30`` → 30 NP%).
- else → as-is.

Instant star gain: absolute count (``10`` → 10 stars).

``svals.Turn`` / ``Count`` → effect ``turns`` / ``times``; ``Count == -1``
means unlimited times (stored as ``None``).
"""

from __future__ import annotations

from typing import Any

# ---------------------------------------------------------------------------
# Target
# ---------------------------------------------------------------------------

_TARGET_MAP: dict[str, str] = {
    "self": "self",
    "ptone": "ally",
    "ptall": "party",
    "ptanother": "other_ally",
    "ptother": "other_ally",
    "ptselfanotherfirst": "ally",
    "ptselfanotherlast": "ally",
    "ptoneother": "ally",
    "ptfull": "party",
    "enemy": "enemy",
    "enemyone": "enemy",
    "enemyall": "all_enemies",
    "enemyanother": "enemy",
    "enemyoneanother": "enemy",
    "enemyrandom": "enemy",
    "enemyotherfull": "all_enemies",
    "ptself": "self",
    "commandtype": "self",
    "fieldother": "all",
}


def map_func_target(raw: Any) -> str:
    key = str(raw or "self").strip().lower().replace("_", "")
    return _TARGET_MAP.get(key, "self")


# ---------------------------------------------------------------------------
# Buff / func type → effect type
# ---------------------------------------------------------------------------

# Atlas buff.type / short name → our effect type (normalize_effect_type keys)
_BUFF_TYPE_MAP: dict[str, str] = {
    # ATK / DEF
    "upatk": "atk",
    "downatk": "atk",  # negative value
    "updefence": "def",
    "updefense": "def",
    "downdefence": "def",
    "downdefense": "def",
    # Command cards — upCommandall is often color-specific via buff *name*
    "upcommandall": "card_all",
    "downcommandall": "card_all",
    "upcommandbuster": "card_buster",
    "downcommandbuster": "card_buster",
    "upcommandarts": "card_arts",
    "downcommandarts": "card_arts",
    "upcommandquick": "card_quick",
    "downcommandquick": "card_quick",
    "upbuster": "card_buster",
    "uparts": "card_arts",
    "upquick": "card_quick",
    # NP / crit
    "upnpdamage": "np_damage",
    "downnpdamage": "np_damage",
    "upcriticaldamage": "crit_damage",
    "downcriticaldamage": "crit_damage",
    "updropnp": "np_gain",
    "downdropnp": "np_gain",
    "upcriticalstar": "star_gen",
    "downcriticalstar": "star_gen",
    "upcriticalpoint": "star_gen",
    "downcriticalpoint": "star_gen",
    "upstarweight": "star_absorb",
    "downstarweight": "star_absorb",
    # Power / special
    "updamage": "power",
    "downdamage": "power",
    "updamageindividuality": "power",
    "updamageindividualityactiveonly": "power",
    "selfdamage": "power",
    # Flat
    "adddamage": "damage_plus",
    "subdamage": "damage_plus",
    "subselfdamage": "damage_plus",  # damage cut — treated as negative plus if signed
    # Hit layer
    "invincible": "invincible",
    "avoidance": "evade",
    "evade": "evade",
    "surehit": "sure_hit",
    "pierceinvincible": "ignore_invincible",
    "ignoredefence": "def_pierce",
    "ignoredefense": "def_pierce",
    "guts": "guts",
    "gutsratio": "guts",
    # Per-turn
    "regeneratehp": "heal_per_turn",
    "regeneratenp": "np_per_turn",
    "regeneratestar": "stars_per_turn",
    "regainstar": "stars_per_turn",
    "regainnp": "np_per_turn",
    "regainhp": "heal_per_turn",
    # Seals / stun
    "donact": "stun",
    "dontact": "stun",
    "stun": "stun",
    "npseal": "np_seal",
    "skillseal": "skill_seal",
    # Success
    "upchancestate": "buff_success",
    "uptolerance": "debuff_success",
}

# Instant funcType → effect type
_FUNC_INSTANT_MAP: dict[str, str] = {
    "gainnp": "np_charge",
    "chargenp": "np_charge",
    "lossnp": "np_charge",  # negative
    "gainstar": "gain_stars",
    "gainstarbounceeach": "gain_stars",
    "losestar": "gain_stars",
    "gainhp": "heal",
    "losshp": "damage_fixed",
    "losshpsafe": "damage_fixed",
    "hpreduce": "damage_fixed",
    "shortenskill": "skill_charge",
    "chargeskill": "skill_charge",
    "hasten skill": "skill_charge",
}


def _norm_key(raw: Any) -> str:
    return str(raw or "").strip().lower().replace("-", "").replace("_", "").replace(" ", "")


def normalize_mod_value(value: float) -> float:
    """Map Atlas sval Value → formula fraction for rate mods.

    See module docstring for the scaling rules.

    User-facing summary:
    - ``|v| <= 5``: fraction as-is
    - ``|v| > 500``: milli → ``/1000``
    - ``10 <= |v| <= 500``: milli → ``/1000`` (Atlas ATK/DEF/card values)
    """
    v = float(value)
    av = abs(v)
    if av <= 5.0:
        # Already a fraction (or zero)
        return v
    if av > 500.0:
        # Large milli: 2000 → 2.0, 50000 star-weight → 50.0
        return v / 1000.0
    # 10..500: Atlas milli (200 → 0.20, 20 → 0.02, 500 → 0.50)
    if av >= 10.0:
        return v / 1000.0
    # 5 < |v| < 10: rare; treat as percent points
    return v / 100.0


def normalize_np_charge_value(value: float) -> float:
    """Map gainNp/chargeNp Value → NP percent points (0–300 style).

    - ``|v| >= 100``: milli (``3000`` → 30, ``5000`` → 50)
    - ``|v| > 5``: already percent points (``30`` → 30)
    - else: as-is
    """
    v = float(value)
    av = abs(v)
    if av >= 100.0:
        # milli: 3000 → 30
        return v / 100.0
    # if v > 5: treat as percent points (30 → 30 NP%)
    return v


def normalize_star_value(value: float) -> float:
    """Star counts are absolute; large milli rare — keep as-is if small."""
    v = float(value)
    # Unlikely milli for stars; if huge, scale down
    if abs(v) >= 1000:
        return v / 1000.0
    return v


def _sval_from_fn(fn: dict[str, Any], skill_level: int = 10) -> dict[str, Any]:
    """Pick sval sample: prefer pre-summarized sval_lv10, else svals list."""
    for key in (
        f"sval_lv{skill_level}",
        "sval_lv10",
        "sval",
        "sval_np5",
        "sval_np1",
    ):
        sample = fn.get(key)
        if isinstance(sample, dict) and sample:
            return sample
    svals = fn.get("svals")
    if isinstance(svals, list) and svals:
        idx = max(0, min(len(svals) - 1, int(skill_level) - 1))
        raw = svals[idx]
        if isinstance(raw, dict):
            return raw
    return {}


def _sign_for_buff(buff_type_key: str) -> float:
    """Down* buffs apply as negative value."""
    k = _norm_key(buff_type_key)
    if k.startswith("down") or k.startswith("loss") or k.startswith("sub"):
        return -1.0
    return 1.0


def _card_type_from_name(name: str) -> str | None:
    """Disambiguate upCommandall using buff display name (Arts/Buster/Quick Up)."""
    n = (name or "").lower()
    # Order matters: check specific colors before generic
    if "buster" in n:
        return "card_buster"
    if "arts" in n:
        return "card_arts"
    if "quick" in n:
        return "card_quick"
    return None


def _effect_type_from_buff(buff: dict[str, Any]) -> str | None:
    # Prefer explicit type, but for upCommandall use name to pick B/A/Q
    raw_type = buff.get("type") or buff.get("t")
    raw_name = buff.get("name") or ""
    type_key = _norm_key(raw_type)

    if type_key in ("upcommandall", "downcommandall", "commandall"):
        from_name = _card_type_from_name(str(raw_name))
        if from_name:
            return from_name
        # true all-color command buff
        return "card_all"

    for field in ("type", "name", "t"):
        raw = buff.get(field)
        if raw is None:
            continue
        key = _norm_key(raw)
        if key in _BUFF_TYPE_MAP:
            mapped = _BUFF_TYPE_MAP[key]
            if mapped == "card_all":
                from_name = _card_type_from_name(str(raw_name or raw))
                if from_name:
                    return from_name
            return mapped
        # substring soft match
        for cand, et in _BUFF_TYPE_MAP.items():
            if cand in key or key in cand:
                if et == "card_all":
                    from_name = _card_type_from_name(str(raw_name or raw))
                    if from_name:
                        return from_name
                return et
        # name text heuristics
        name = str(raw).lower()
        if "attack" in name and "up" in name:
            return "atk"
        if "defence" in name or "defense" in name:
            return "def"
        if "buster" in name:
            return "card_buster"
        if "arts" in name:
            return "card_arts"
        if "quick" in name:
            return "card_quick"
        if "np damage" in name or "noble" in name:
            return "np_damage"
        if "critical damage" in name or ("crit" in name and "damage" in name):
            return "crit_damage"
        if "np gain" in name or "np generation" in name:
            return "np_gain"
        if "star generation" in name or "crit star" in name or "c. star drop" in name:
            return "star_gen"
        if "star absorb" in name or "star gather" in name or "c. star gather" in name:
            return "star_absorb"
        if "each turn" in name and "star" in name:
            return "stars_per_turn"
        if "each turn" in name and "np" in name:
            return "np_per_turn"
    return None


def _card_all_expand(
    value: float, turns: int | None, times: int | None, target: str, source: str
) -> list[dict[str, Any]]:
    """upCommandAll → B/A/Q card mods."""
    out = []
    for t in ("card_buster", "card_arts", "card_quick"):
        eff: dict[str, Any] = {
            "type": t,
            "value": value,
            "target": target,
            "source": source,
        }
        if turns is not None:
            eff["turns"] = turns
        if times is not None:
            eff["times"] = times
        out.append(eff)
    return out


def _normalize_turns_times(
    turns: Any, times: Any
) -> tuple[int | None, int | None]:
    """Parse Turn/Count; Atlas uses -1 for 'not times-limited' / permanent."""
    turns_i: int | None
    times_i: int | None
    try:
        turns_i = int(turns) if turns is not None else None
    except (TypeError, ValueError):
        turns_i = None
    try:
        times_i = int(times) if times is not None else None
    except (TypeError, ValueError):
        times_i = None
    # -1 = unlimited / N/A in Atlas
    if turns_i is not None and turns_i < 0:
        turns_i = None  # permanent
    if times_i is not None and times_i < 0:
        times_i = None
    return turns_i, times_i


def parse_function(
    fn: dict[str, Any],
    *,
    skill_level: int = 10,
    source: str = "",
) -> list[dict[str, Any]]:
    """Parse one compact Atlas function into zero or more effect dicts."""
    if not isinstance(fn, dict):
        return []

    func_type = str(fn.get("funcType") or fn.get("func_type") or "")
    ft_key = _norm_key(func_type)
    target = map_func_target(fn.get("funcTargetType") or fn.get("target"))
    sval = _sval_from_fn(fn, skill_level=skill_level)
    raw_val = sval.get("Value", sval.get("value", 0))
    try:
        value = float(raw_val or 0)
    except (TypeError, ValueError):
        value = 0.0

    turns = sval.get("Turn", sval.get("turn", sval.get("turns")))
    times = sval.get("Count", sval.get("count", sval.get("times")))
    turns_i, times_i = _normalize_turns_times(turns, times)

    rate = sval.get("Rate", sval.get("rate"))
    chance = 1.0
    if rate is not None:
        try:
            r = float(rate)
            if r > 1.0:
                chance = r / 1000.0 if r > 10 else r / 100.0
            else:
                chance = r
        except (TypeError, ValueError):
            chance = 1.0

    src = source or func_type or "atlas"

    # Instant funcs (gainNp / chargeNp / gainStar / shortenSkill / …)
    if ft_key in _FUNC_INSTANT_MAP or any(
        ft_key.startswith(p)
        for p in ("gainnp", "chargenp", "lossnp", "gainstar", "gainhp", "shorten")
    ):
        et = _FUNC_INSTANT_MAP.get(ft_key)
        if et is None:
            if "np" in ft_key and "hasten" not in ft_key:
                et = "np_charge"
            elif "star" in ft_key:
                et = "gain_stars"
            elif "hp" in ft_key and "gain" in ft_key:
                et = "heal"
            elif "skill" in ft_key:
                et = "skill_charge"
        # Skip NP-turn hasten (not modeled as np_charge)
        if "hasten" in ft_key and "np" in ft_key:
            return []
        if et:
            if et == "np_charge":
                v = normalize_np_charge_value(value)
                if "loss" in ft_key:
                    v = -abs(v)
            elif et == "gain_stars":
                v = normalize_star_value(value)
                if "loss" in ft_key:
                    v = -abs(v)
            elif et == "skill_charge":
                v = value if abs(value) < 20 else abs(value)
                v = max(1.0, abs(v))  # usually 1 turn charge
            elif et == "heal":
                v = value if abs(value) < 10000 else value
            else:
                v = value
            eff: dict[str, Any] = {
                "type": et,
                "value": v,
                "target": target,
                "chance": chance,
                "source": src,
            }
            if turns_i is not None:
                eff["turns"] = turns_i
            if times_i is not None:
                eff["times"] = times_i
            return [eff]

    # addState / subState / else with buffs
    buffs = fn.get("buffs") or []
    if not buffs and ft_key in ("addstate", "addstateshort"):
        # buff type might be inline
        inline = fn.get("buffType") or fn.get("buff_type")
        if inline:
            buffs = [{"type": inline}]

    effects: list[dict[str, Any]] = []
    if buffs:
        for b in buffs:
            if not isinstance(b, dict):
                continue
            et = _effect_type_from_buff(b)
            if et is None:
                continue
            sign = _sign_for_buff(str(b.get("type") or b.get("name") or ""))
            # Flag-style buffs (invuln etc.) often Value=0
            if et in {
                "invincible",
                "evade",
                "sure_hit",
                "ignore_invincible",
                "def_pierce",
                "stun",
                "np_seal",
                "skill_seal",
            }:
                v = 1.0
            elif et == "guts":
                # Value often absolute HP or ratio milli
                if abs(value) > 5:
                    v = value / 1000.0 if abs(value) <= 1000 else value
                else:
                    v = value if value > 0 else 1.0
            elif et == "stars_per_turn":
                # Absolute star count per turn (Value 10 → 10)
                v = normalize_star_value(value)
            elif et == "np_per_turn":
                v = normalize_np_charge_value(value)
            else:
                v = sign * normalize_mod_value(value)

            if et == "card_all":
                effects.extend(
                    _card_all_expand(v, turns_i, times_i, target, src)
                )
                continue

            eff = {
                "type": et,
                "value": v,
                "target": target,
                "chance": chance,
                "source": src,
            }
            if turns_i is not None:
                eff["turns"] = turns_i
            if times_i is not None:
                eff["times"] = times_i
            # Trait filter from buff vals if present
            trait = b.get("ckSelfIndv") or b.get("ckOpIndv") or b.get("trait")
            if trait:
                if isinstance(trait, list):
                    eff["trait_filter"] = [str(t) for t in trait]
                else:
                    eff["trait_filter"] = [str(trait)]
            effects.append(eff)
        return effects

    # Heuristic on funcType alone (no buffs array) — upAtk / upDefence / …
    if "upatk" in ft_key or (ft_key.endswith("atk") and "np" not in ft_key):
        return [
            {
                "type": "atk",
                "value": normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "updefence" in ft_key or "updefense" in ft_key:
        return [
            {
                "type": "def",
                "value": normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "downdefence" in ft_key or "downdefense" in ft_key:
        return [
            {
                "type": "def",
                "value": -normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "upnpdamage" in ft_key:
        return [
            {
                "type": "np_damage",
                "value": normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "upcriticaldamage" in ft_key:
        return [
            {
                "type": "crit_damage",
                "value": normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "updropnp" in ft_key:
        return [
            {
                "type": "np_gain",
                "value": normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "upstarweight" in ft_key:
        return [
            {
                "type": "star_absorb",
                "value": normalize_mod_value(value),
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    if "upcommand" in ft_key:
        et_cmd = "card_all"
        if "buster" in ft_key:
            et_cmd = "card_buster"
        elif "arts" in ft_key:
            et_cmd = "card_arts"
        elif "quick" in ft_key:
            et_cmd = "card_quick"
        v = normalize_mod_value(value)
        if et_cmd == "card_all":
            return _card_all_expand(v, turns_i, times_i, target, src)
        return [
            {
                "type": et_cmd,
                "value": v,
                "turns": turns_i,
                "target": target,
                "chance": chance,
                "source": src,
            }
        ]
    return []


def parse_skill_functions(
    functions: list[Any] | None,
    *,
    skill_level: int = 10,
    source: str = "",
) -> list[dict[str, Any]]:
    """Parse a skill's ``functions`` list into effect dicts."""
    out: list[dict[str, Any]] = []
    for fn in functions or []:
        if not isinstance(fn, dict):
            continue
        # Skip pure damage functions on skills (rare)
        ft = _norm_key(fn.get("funcType") or "")
        if ft.startswith("damagenp") or (
            ft.startswith("damage") and "np" in ft
        ):
            continue
        out.extend(parse_function(fn, skill_level=skill_level, source=source))
    # Drop empty / zero-noop mod entries that have type but no value and not flags
    cleaned: list[dict[str, Any]] = []
    flag_types = {
        "invincible",
        "evade",
        "sure_hit",
        "ignore_invincible",
        "def_pierce",
        "stun",
        "np_seal",
        "skill_seal",
        "skill_charge",
        "np_charge",
        "gain_stars",
        "heal",
        "guts",
    }
    for e in out:
        if e.get("type") in flag_types:
            cleaned.append(e)
        elif float(e.get("value") or 0) != 0.0:
            cleaned.append(e)
    return cleaned


def effects_from_skill_dict(
    skill: dict[str, Any],
    *,
    skill_level: int = 10,
) -> list[dict[str, Any]]:
    """If skill has ``functions``, parse them; else empty."""
    fns = skill.get("functions")
    if not fns:
        return []
    name = str(skill.get("name") or skill.get("id") or "skill")
    return parse_skill_functions(fns, skill_level=skill_level, source=name)


# NP trait SE helpers (damageNpIndividual*)
def parse_np_trait_special(np_data: dict[str, Any]) -> tuple[list[str], float]:
    """Extract trait list + SE modifier from NP functions if present.

    Returns (traits, modifier). Empty traits if not super-effective NP.
    """
    traits: list[str] = []
    mod = 1.5
    for fn in np_data.get("functions") or []:
        if not isinstance(fn, dict):
            continue
        ft = str(fn.get("funcType") or "")
        ft_l = ft.lower()
        if "individual" not in ft_l and "andcheck" not in ft_l:
            # damageNpIndividual / damageNpIndividualSum / damageNpAndCheckIndividuality
            if not (ft_l.startswith("damagenp") and "indiv" in ft_l):
                continue
        # Correction often holds SE multiplier in milli (1500 = 1.5)
        for key in ("sval_np5", "sval_np1", "sval_lv10", "sval"):
            sv = fn.get(key)
            if isinstance(sv, dict) and sv.get("Correction") is not None:
                try:
                    c = float(sv["Correction"])
                    mod = c / 1000.0 if c > 10 else c
                except (TypeError, ValueError):
                    pass
                break
        svals = fn.get("svals")
        if isinstance(svals, list) and svals and isinstance(svals[0], dict):
            c = svals[0].get("Correction")
            if c is not None:
                try:
                    c = float(c)
                    mod = c / 1000.0 if c > 10 else c
                except (TypeError, ValueError):
                    pass
        # Traits may be under buffs or func popup text — best-effort
        for tkey in ("traits", "trait", "individuality"):
            raw = fn.get(tkey)
            if isinstance(raw, list):
                traits.extend(str(x) for x in raw)
            elif raw is not None:
                traits.append(str(raw))
        # Target field on damageNpIndividual often holds trait id
        for key in ("sval_np1", "sval_np5", "sval_lv10"):
            sv = fn.get(key)
            if isinstance(sv, dict) and sv.get("Target") is not None:
                traits.append(str(sv["Target"]))
                break
    # dedupe
    seen: set[str] = set()
    uniq: list[str] = []
    for t in traits:
        k = t.lower()
        if k not in seen:
            seen.add(k)
            uniq.append(t)
    return uniq, mod


__all__ = [
    "effects_from_skill_dict",
    "map_func_target",
    "normalize_mod_value",
    "normalize_np_charge_value",
    "normalize_star_value",
    "parse_function",
    "parse_np_trait_special",
    "parse_skill_functions",
]
