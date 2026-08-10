"""Craft Essence (CE) and Mystic Code (MC) for the full battle sim."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from core.battle.sim.party import PartyState, ServantActor, SkillSlot
from core.utils.config import get_project_root


def _data_root() -> Path:
    return get_project_root() / "data"


def ce_dir_default() -> Path:
    return _data_root() / "ce"


def mc_dir_default() -> Path:
    return _data_root() / "mystic_codes"


def _slugify(name: str) -> str:
    s = re.sub(r"[^a-zA-Z0-9]+", "_", (name or "").strip().lower()).strip("_")
    return s or "unknown"


@dataclass
class CraftEssence:
    """Equipped Craft Essence combat summary."""

    ce_id: int
    name: str
    atk: float = 0.0
    hp: float = 0.0
    mlb: bool = False
    effects: list[dict[str, Any]] = field(default_factory=list)
    starting_np: float = 0.0
    collection_no: int | None = None
    raw: dict[str, Any] = field(default_factory=dict, repr=False)


@dataclass
class MysticCode:
    """Mystic Code with up to 3 active skills."""

    mc_id: int
    name: str
    skills: list[dict[str, Any]] = field(default_factory=list)
    # each: {name, cd, effects}
    raw: dict[str, Any] = field(default_factory=dict, repr=False)


def _starting_np_from_effects(effects: list[dict[str, Any]]) -> float:
    total = 0.0
    for e in effects or []:
        t = str(e.get("type") or "").lower()
        if t in ("np_charge", "np", "charge", "addnp"):
            total += float(e.get("value") or 0)
    return total


def _mark_irremovable(effects: list[dict[str, Any]], *, source: str) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for e in effects or []:
        d = dict(e)
        d.setdefault("irremovable", True)
        d.setdefault("source", source)
        # Permanent CE passives (except instant np_charge which is applied separately)
        t = str(d.get("type") or "").lower()
        if t not in ("np_charge", "np", "charge", "heal", "gain_stars", "skill_charge"):
            d.setdefault("turns", None)
        out.append(d)
    return out


def craft_essence_from_json(
    data: dict[str, Any],
    *,
    mlb: bool = False,
    level: int = 100,
) -> CraftEssence:
    """Build CraftEssence from compact CE JSON (fetched or hand-authored)."""
    name = str(data.get("name") or "Craft Essence")
    ce_id = int(data.get("id") or data.get("ce_id") or 0)
    col = data.get("collectionNo") or data.get("collection_no")
    col_i = int(col) if col is not None else None

    atk_max = float(data.get("atkMax") or data.get("atk_max") or data.get("atk") or 0)
    hp_max = float(data.get("hpMax") or data.get("hp_max") or data.get("hp") or 0)
    atk_base = float(data.get("atkBase") or data.get("atk_base") or 0)
    hp_base = float(data.get("hpBase") or data.get("hp_base") or 0)
    lv_max = int(data.get("lvMax") or data.get("lv_max") or 100)

    # Level scaling: full max stats at lvMax / level>=lvMax; else linear base→max
    if level >= lv_max or bool(data.get("use_max", True)):
        atk, hp = atk_max, hp_max
    elif lv_max <= 1:
        atk, hp = atk_max, hp_max
    else:
        t = max(0.0, min(1.0, (float(level) - 1.0) / float(lv_max - 1)))
        atk = atk_base + (atk_max - atk_base) * t
        hp = hp_base + (hp_max - hp_base) * t

    # Prefer pre-parsed effects_mlb / effects
    if mlb:
        effects_raw = (
            data.get("effects_mlb")
            or data.get("effectsMlb")
            or data.get("effects")
            or []
        )
    else:
        effects_raw = data.get("effects") or data.get("effects_base") or []

    effects = _mark_irremovable(
        [dict(e) for e in effects_raw if isinstance(e, dict)],
        source=f"CE:{name}",
    )

    # starting_np field or derive from np_charge effects
    if "starting_np" in data or "startingNp" in data:
        base_np = float(data.get("starting_np", data.get("startingNp")) or 0)
        if mlb and ("starting_np_mlb" in data or "startingNpMlb" in data):
            starting_np = float(
                data.get("starting_np_mlb", data.get("startingNpMlb")) or base_np
            )
        elif mlb and data.get("effects_mlb"):
            starting_np = _starting_np_from_effects(list(data.get("effects_mlb") or []))
            if starting_np <= 0:
                starting_np = base_np
        else:
            starting_np = base_np
    else:
        starting_np = _starting_np_from_effects(effects)

    # MLB override for starting NP when only base effects listed but field present
    if mlb and data.get("starting_np_mlb") is not None:
        starting_np = float(data["starting_np_mlb"])
    elif mlb and data.get("startingNpMlb") is not None:
        starting_np = float(data["startingNpMlb"])

    return CraftEssence(
        ce_id=ce_id,
        name=name,
        atk=float(atk),
        hp=float(hp),
        mlb=bool(mlb),
        effects=effects,
        starting_np=float(starting_np),
        collection_no=col_i,
        raw=data,
    )


def mystic_code_from_json(
    data: dict[str, Any],
    *,
    skill_level: int = 10,
) -> MysticCode:
    """Build MysticCode from compact MC JSON."""
    mc_id = int(data.get("id") or data.get("mc_id") or 0)
    name = str(data.get("name") or "Mystic Code")
    skills_out: list[dict[str, Any]] = []
    for i, sk in enumerate(data.get("skills") or []):
        if not isinstance(sk, dict):
            continue
        cds = sk.get("coolDown") or sk.get("cd") or sk.get("cd_max")
        if isinstance(cds, list) and cds:
            idx = max(0, min(len(cds) - 1, int(skill_level) - 1))
            cd = int(cds[idx])
        elif cds is not None and not isinstance(cds, list):
            cd = int(cds)
        else:
            cd = int(sk.get("cd_max") or 10)

        effects = sk.get("effects")
        if not effects and sk.get("functions"):
            from core.battle.sim.atlas_funcs import effects_from_skill_dict

            effects = effects_from_skill_dict(sk, skill_level=skill_level)
        effects = [dict(e) for e in (effects or []) if isinstance(e, dict)]
        # Clamp chance quirks from Atlas Rate
        for e in effects:
            ch = e.get("chance")
            if ch is not None:
                try:
                    c = float(ch)
                    if c > 1.0:
                        c = c / 1000.0 if c > 10 else min(1.0, c)
                    e["chance"] = max(0.0, min(1.0, c))
                except (TypeError, ValueError):
                    e["chance"] = 1.0
            # Count -1 → unlimited times
            if e.get("times") is not None and int(e["times"]) < 0:
                e.pop("times", None)

        skills_out.append(
            {
                "name": str(sk.get("name") or f"MC Skill {i+1}"),
                "cd": cd,
                "cd_max": cd,
                "effects": effects,
                "skill_index": i,
            }
        )
    return MysticCode(mc_id=mc_id, name=name, skills=skills_out, raw=data)


def resolve_ce_path(
    path_or_id: int | str | Path,
    *,
    ce_dir: Path | None = None,
) -> Path:
    """collectionNo / name / file / path → Path under data/ce/."""
    cdir = ce_dir or ce_dir_default()
    key_str = str(path_or_id)

    if isinstance(path_or_id, Path) or ("/" in key_str or key_str.endswith(".json")):
        p = Path(key_str)
        if p.is_file():
            return p
        alt = get_project_root() / key_str
        if alt.is_file():
            return alt

    if (cdir / key_str).is_file():
        return cdir / key_str
    if not key_str.endswith(".json"):
        cand = cdir / f"{key_str}.json"
        if cand.is_file():
            return cand

    try:
        num = int(path_or_id)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        num = None

    if num is not None:
        matches = sorted(cdir.glob(f"{num}_*.json"))
        if matches:
            return matches[0]
        # match by id / collectionNo inside files
        for f in sorted(cdir.glob("*.json")):
            try:
                data = json.loads(f.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError):
                continue
            if int(data.get("id") or 0) == num:
                return f
            if int(data.get("collectionNo") or data.get("collection_no") or -1) == num:
                return f

    # name / slug search
    key = _slugify(key_str)
    key_raw = key_str.strip().lower()
    for f in sorted(cdir.glob("*.json")):
        if key and key in _slugify(f.stem):
            return f
        try:
            data = json.loads(f.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        name = str(data.get("name") or "").lower()
        if key_raw and key_raw in name:
            return f
        if key and key in _slugify(name):
            return f

    raise FileNotFoundError(f"Craft Essence not found: {path_or_id}")


def resolve_mc_path(
    path_or_id: int | str | Path,
    *,
    mc_dir: Path | None = None,
) -> Path:
    """MC id / name / file / path → Path under data/mystic_codes/."""
    mdir = mc_dir or mc_dir_default()
    key_str = str(path_or_id)

    if isinstance(path_or_id, Path) or ("/" in key_str or key_str.endswith(".json")):
        p = Path(key_str)
        if p.is_file():
            return p
        alt = get_project_root() / key_str
        if alt.is_file():
            return alt

    if (mdir / key_str).is_file():
        return mdir / key_str
    if not key_str.endswith(".json"):
        cand = mdir / f"{key_str}.json"
        if cand.is_file():
            return cand

    try:
        num = int(path_or_id)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        num = None

    if num is not None:
        matches = sorted(mdir.glob(f"{num}_*.json"))
        if matches:
            return matches[0]
        for f in sorted(mdir.glob("*.json")):
            try:
                data = json.loads(f.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError):
                continue
            if int(data.get("id") or 0) == num:
                return f

    key = _slugify(key_str)
    key_raw = key_str.strip().lower()
    for f in sorted(mdir.glob("*.json")):
        if key and key in _slugify(f.stem):
            return f
        try:
            data = json.loads(f.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        name = str(data.get("name") or "").lower()
        if key_raw and key_raw in name:
            return f
        if key and key in _slugify(name):
            return f

    raise FileNotFoundError(f"Mystic Code not found: {path_or_id}")


def load_ce(
    path_or_id: int | str | Path,
    *,
    mlb: bool = False,
    level: int = 100,
    ce_dir: Path | None = None,
) -> CraftEssence:
    path = resolve_ce_path(path_or_id, ce_dir=ce_dir)
    data = json.loads(path.read_text(encoding="utf-8"))
    return craft_essence_from_json(data, mlb=mlb, level=level)


def load_mc(
    path_or_id: int | str | Path,
    *,
    skill_level: int = 10,
    mc_dir: Path | None = None,
) -> MysticCode:
    path = resolve_mc_path(path_or_id, mc_dir=mc_dir)
    data = json.loads(path.read_text(encoding="utf-8"))
    return mystic_code_from_json(data, skill_level=skill_level)


def apply_ce_on_enter(servant: ServantActor, ce: CraftEssence | None) -> list[str]:
    """Add CE ATK/HP, apply passive effects (irremovable), starting NP.

    CE ATK is added into ``servant.atk`` (and recorded on ``servant.ce_atk``).
    """
    logs: list[str] = []
    if ce is None:
        return logs

    servant.ce = ce  # type: ignore[attr-defined]
    servant.ce_atk = float(ce.atk)
    servant.atk = float(servant.atk) + float(ce.atk)
    if ce.hp:
        servant.max_hp = float(servant.max_hp) + float(ce.hp)
        servant.hp = float(servant.hp) + float(ce.hp)
    logs.append(
        f"CE equip {ce.name} (mlb={ce.mlb}) +atk={ce.atk:.0f} +hp={ce.hp:.0f}"
    )

    # Passive buffs only (skip instant np_charge — applied as starting NP).
    # Equip-time: apply onto this servant (self / party CE both land on holder).
    from core.battle.sim.buffs import parse_buff_type

    for e in ce.effects:
        t = str(e.get("type") or "").lower()
        if t in ("np_charge", "np", "charge", "addnp", "heal", "gain_stars", "skill_charge"):
            continue
        try:
            bt = parse_buff_type(t)
        except ValueError:
            logs.append(f"CE skip unknown passive type={t}")
            continue
        val = float(e.get("value") or 0)
        turns = e.get("turns")
        times = e.get("times")
        if times is not None and int(times) < 0:
            times = None
        servant.buffs.apply(
            bt,
            val,
            turns=int(turns) if turns is not None else None,
            times=int(times) if times is not None else None,
            irremovable=True,
            source=str(e.get("source") or f"CE:{ce.name}"),
        )
        logs.append(f"CE passive {bt.value}={val} on {servant.name}")

    if ce.starting_np:
        gained = servant.charge_np(ce.starting_np)
        logs.append(
            f"CE starting NP {ce.name} +{ce.starting_np:.0f}% "
            f"(actual +{gained:.0f} → {servant.np_gauge:.0f})"
        )
    return logs


def apply_mc_passives(party: PartyState, mc: MysticCode | None) -> list[str]:
    """Apply MC field passives if present (most MCs have none)."""
    logs: list[str] = []
    if mc is None:
        return logs
    raw = mc.raw or {}
    passives = raw.get("passives") or raw.get("extraSkills") or []
    if not passives:
        return logs
    from core.battle.sim.atlas_funcs import effects_from_skill_dict
    from core.battle.sim.effects import BattleEffectState, apply_effects

    front = party.alive_frontline()
    if not front:
        return logs
    caster = front[0]
    state = BattleEffectState(party=party)
    for sk in passives:
        if not isinstance(sk, dict):
            continue
        effects = sk.get("effects") or effects_from_skill_dict(sk)
        for e in effects:
            d = dict(e)
            d["irremovable"] = True
            d.setdefault("source", f"MC:{mc.name}")
            apply_effects(state, caster, [d])
    logs.extend(state.log)
    return logs


def attach_mystic_code(
    party: PartyState,
    mc: MysticCode | None,
) -> list[str]:
    """Attach MC to party: set mystic_code + SkillSlot list for CD tracking."""
    logs: list[str] = []
    party.mystic_code = mc
    party.mc_skills = []
    if mc is None:
        return logs
    for i, sk in enumerate(mc.skills):
        party.mc_skills.append(
            SkillSlot(
                name=str(sk.get("name") or f"MC{i+1}"),
                skill_index=i,
                cd_max=int(sk.get("cd") or sk.get("cd_max") or 10),
                cd_left=0,
                effects=list(sk.get("effects") or []),
            )
        )
    logs.append(f"MC equip {mc.name} skills={len(party.mc_skills)}")
    logs.extend(apply_mc_passives(party, mc))
    return logs


def tick_mc_cds(party: PartyState) -> None:
    for sk in getattr(party, "mc_skills", None) or []:
        sk.tick()


__all__ = [
    "CraftEssence",
    "MysticCode",
    "apply_ce_on_enter",
    "apply_mc_passives",
    "attach_mystic_code",
    "ce_dir_default",
    "craft_essence_from_json",
    "load_ce",
    "load_mc",
    "mc_dir_default",
    "mystic_code_from_json",
    "resolve_ce_path",
    "resolve_mc_path",
    "tick_mc_cds",
]
