"""Load quest / servant / team into sim PartyState / EnemyActor."""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from core.battle.sim.party import EnemyActor, PartyState, ServantActor, SkillSlot
from core.battle.sim.skills_data import get_skill_effects
from core.utils.config import get_project_root


def data_root() -> Path:
    return get_project_root() / "data"


def resolve_servant_path(
    collection_or_path: int | str | Path,
    *,
    servants_dir: Path | None = None,
) -> Path:
    """collectionNo / 文件名 / 绝对路径 → Path."""
    sdir = servants_dir or (data_root() / "servants")
    p = Path(str(collection_or_path))
    if p.is_file():
        return p
    try:
        cno = int(collection_or_path)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        cno = None
    if cno is not None:
        matches = sorted(sdir.glob(f"{cno}_*.json"))
        if not matches:
            # 兼容 037_xxx.json 这类零填充文件名
            matches = sorted(sdir.glob(f"{cno:03d}_*.json"))
        if matches:
            return matches[0]
        index_path = sdir / "index.json"
        if index_path.is_file():
            idx = json.loads(index_path.read_text(encoding="utf-8"))
            for s in idx.get("servants") or []:
                if int(s.get("collectionNo", -1)) == cno:
                    return sdir / str(s["file"])
    cand = sdir / str(collection_or_path)
    if cand.is_file():
        return cand
    if not str(collection_or_path).endswith(".json"):
        cand = sdir / f"{collection_or_path}.json"
        if cand.is_file():
            return cand
    raise FileNotFoundError(f"Servant not found: {collection_or_path}")


def load_servant_json(
    collection_or_path: int | str | Path,
    *,
    servants_dir: Path | None = None,
) -> dict[str, Any]:
    path = resolve_servant_path(collection_or_path, servants_dir=servants_dir)
    return json.loads(path.read_text(encoding="utf-8"))


def load_servant_data(
    collection: int | None = None,
    servant_id: int | None = None,
    *,
    servants_dir: Path | None = None,
) -> dict[str, Any]:
    if collection is not None:
        return load_servant_json(collection, servants_dir=servants_dir)
    if servant_id is not None:
        sdir = servants_dir or (data_root() / "servants")
        matches = sorted(sdir.glob(f"*_{int(servant_id)}.json"))
        if matches:
            return json.loads(matches[0].read_text(encoding="utf-8"))
        raise FileNotFoundError(f"Servant id not found: {servant_id}")
    raise ValueError("collection or servant_id required")

try:
    import yaml
except ImportError:  # pragma: no cover
    yaml = None  # type: ignore[assignment]


@dataclass
class BattleConfig:
    """Team YAML / CLI aggregate for engine + CLI."""

    quest_id: int
    phase: int = 1
    party: PartyState | None = None
    seed: int = 42
    max_turns: int = 30
    ignore_enemy_damage: bool = False
    enable_enemy_damage: bool = True
    runs: int = 1
    name: str | None = None
    team_dict: dict[str, Any] = field(default_factory=dict)
    extra: dict[str, Any] = field(default_factory=dict)


def load_quest(
    quest_id: int | str,
    phase: int = 1,
    *,
    quests_dir: Path | None = None,
) -> dict[str, Any]:
    """Load ``data/quests/{quest_id}_p{phase}.json``."""
    qdir = quests_dir or (data_root() / "quests")
    path = qdir / f"{quest_id}_p{phase}.json"
    if not path.is_file():
        index_path = qdir / "index.json"
        if index_path.is_file():
            idx = json.loads(index_path.read_text(encoding="utf-8"))
            for q in idx.get("quests") or []:
                if int(q.get("quest_id", -1)) == int(quest_id) and int(
                    q.get("phase", -1)
                ) == int(phase):
                    path = qdir / str(q["file"])
                    break
    if not path.is_file():
        raise FileNotFoundError(f"Quest not found: {quest_id} phase {phase} ({path})")
    return json.loads(path.read_text(encoding="utf-8"))


def load_quest_enemies(
    quest_id: int | str,
    phase: int = 1,
    *,
    quests_dir: Path | None = None,
) -> list[list[EnemyActor]]:
    quest = load_quest(quest_id, phase, quests_dir=quests_dir)
    waves: list[list[EnemyActor]] = []
    for si, stage in enumerate(quest.get("stages") or []):
        enemies: list[EnemyActor] = []
        for ei, e in enumerate(stage.get("enemies") or []):
            data = dict(e)
            if "id" not in data:
                data["id"] = f"w{si}_e{ei}"
            enemies.append(EnemyActor.from_quest_enemy(data, slot=ei))
        waves.append(enemies)
    return waves


def _np_gain_percent(atlas_val: float | int) -> float:
    try:
        return float(atlas_val) / 100.0
    except (TypeError, ValueError):
        return 0.0


def _star_gen_rate(atlas_val: float | int) -> float:
    try:
        return float(atlas_val) / 1000.0
    except (TypeError, ValueError):
        return 0.0


def servant_actor_from_json(
    data: dict[str, Any],
    *,
    level_config: dict[str, Any] | None = None,
    slot: int = 0,
) -> ServantActor:
    """Build ``ServantActor`` from Atlas nice servant JSON + level config."""
    # Lazy import to avoid circular package init
    from core.battle.units import ServantCombatant

    combatant = ServantCombatant.from_json(data, level_config=level_config, slot=slot)
    cfg = dict(level_config or {})

    skills: list[SkillSlot] = []
    skill_levels = list(cfg.get("skill_levels") or [10, 10, 10])
    # Priority: team YAML skill_effects → JSON skill_effects → presets → atlas functions
    for i, sk in enumerate(data.get("skills") or []):
        cds = sk.get("coolDown") or [8]
        lv = skill_levels[i] if i < len(skill_levels) else 10
        cd_idx = max(0, min(len(cds) - 1, lv - 1))
        cd_max = int(cds[cd_idx]) if cds else 7
        sid = sk.get("id")
        skill_num = int(sk.get("num", i + 1))
        effects = get_skill_effects(
            collection_no=int(data.get("collectionNo") or 0),
            skill_num=skill_num,
            skill_id=int(sid) if sid is not None else None,
            servant_json=data,
            manual_effects=(cfg.get("skill_effects") or {}).get(str(skill_num))
            or (cfg.get("skill_effects") or {}).get(skill_num)
            or (cfg.get("skill_effects") or {}).get(str(i + 1))
            or (cfg.get("skill_effects") or {}).get(i + 1),
            skill_level=lv,
            allow_atlas=True,
        )
        skills.append(
            SkillSlot(
                name=str(sk.get("name") or f"Skill{i+1}"),
                skill_index=i,
                cd_max=cd_max,
                cd_left=0,
                effects=list(effects),
                skill_id=int(sid) if sid is not None else None,
            )
        )
    if not skills:
        cno = int(data.get("collectionNo") or 0)
        for n in (1, 2, 3):
            lv = skill_levels[n - 1] if n - 1 < len(skill_levels) else 10
            effects = get_skill_effects(
                collection_no=cno,
                skill_num=n,
                servant_json=data,
                skill_level=lv,
                allow_atlas=True,
            )
            skills.append(
                SkillSlot(
                    name=f"Skill{n}",
                    skill_index=n - 1,
                    cd_max=7,
                    cd_left=0,
                    effects=list(effects),
                )
            )

    # Infer NP AoE
    np_is_aoe = True
    nps = data.get("noblePhantasms") or []
    if nps:
        np0 = nps[0]
        detail = str(np0.get("detail") or "").lower()
        tgt = str(np0.get("npTarget") or np0.get("target") or "").lower()
        if "single" in tgt or "one" in tgt or "单体" in detail:
            np_is_aoe = False
        for fn in np0.get("functions") or []:
            ft = str(fn.get("funcTargetType") or "").lower()
            if "enemyone" in ft or ft == "enemy":
                np_is_aoe = False
                break
            if "enemyall" in ft:
                np_is_aoe = True
                break
    if "np_is_aoe" in cfg:
        np_is_aoe = bool(cfg["np_is_aoe"])
    if str(cfg.get("np_target_type", "")).lower() == "st":
        np_is_aoe = False
    if str(cfg.get("np_target_type", "")).lower() == "aoe":
        np_is_aoe = True

    # NP trait super-effective (YAML override or parse from NP functions)
    np_trait_special: list[str] = []
    np_se_modifier = 1.5
    if cfg.get("np_trait_special") or cfg.get("npTraitSpecial"):
        raw_traits = cfg.get("np_trait_special") or cfg.get("npTraitSpecial") or []
        if isinstance(raw_traits, str):
            np_trait_special = [raw_traits]
        else:
            np_trait_special = [str(t) for t in raw_traits]
    if cfg.get("np_se_modifier") is not None or cfg.get("npSeModifier") is not None:
        np_se_modifier = float(cfg.get("np_se_modifier", cfg.get("npSeModifier", 1.5)))
    elif nps and not np_trait_special:
        from core.battle.sim.atlas_funcs import parse_np_trait_special

        parsed_traits, parsed_mod = parse_np_trait_special(nps[0])
        if parsed_traits:
            np_trait_special = parsed_traits
            np_se_modifier = parsed_mod

    actor = ServantActor(
        actor_id=str(data.get("id") or combatant.servant_id or combatant.collection_no),
        name=combatant.name,
        slot=slot,
        class_name=combatant.class_name,
        attribute=combatant.attribute,
        atk=combatant.atk,
        hp=combatant.hp,
        max_hp=combatant.max_hp,
        np_gauge=float(cfg.get("np_gauge", combatant.np_gauge)),
        cards=list(combatant.cards),
        hits_distribution=dict(combatant.hits_distribution),
        star_absorb=combatant.star_absorb,
        star_gen=combatant.star_gen,
        np_gain_arts=combatant.np_gain_arts,
        np_gain_quick=combatant.np_gain_quick,
        np_gain_buster=combatant.np_gain_buster,
        np_gain_extra=combatant.np_gain_extra,
        np_gain_np=combatant.np_gain_np,
        np_card=combatant.np_card,
        np_multiplier=combatant.np_multiplier,
        np_hits=list(combatant.np_hits),
        np_name=combatant.np_name,
        np_is_aoe=np_is_aoe,
        np_trait_special=list(np_trait_special),
        np_se_modifier=float(np_se_modifier),
        skills=skills,
        is_support=bool(cfg.get("is_support", False)),
        traits=[str(t) for t in (data.get("traits") or [])],
        raw=data,
    )
    # class passive buster from combatant
    if combatant.passive_card_buster:
        actor.buffs.apply(
            "card_buster", combatant.passive_card_buster, turns=None, source="classPassive"
        )
    if combatant.passive_atk_mod:
        actor.buffs.apply(
            "atk", combatant.passive_atk_mod, turns=None, source="classPassive"
        )
    return actor


def load_servant(
    collection_or_path: int | str | Path,
    *,
    level_config: dict[str, Any] | None = None,
    slot: int = 0,
    servants_dir: Path | None = None,
) -> ServantActor:
    path = resolve_servant_path(collection_or_path, servants_dir=servants_dir)
    data = json.loads(path.read_text(encoding="utf-8"))
    return servant_actor_from_json(data, level_config=level_config, slot=slot)


_CE_KEYS = frozenset(
    {
        "ce",
        "craft_essence",
        "craftEssence",
        "ce_id",
        "ceId",
        "ce_mlb",
        "ceMlb",
        "mlb",
        "ce_level",
        "ceLevel",
        "ce_limit_break",
        "limit_break",
        "limitBreak",
    }
)


def _member_from_config(
    member: dict[str, Any] | int | str | None,
    slot: int,
    servants_dir: Path | None,
) -> ServantActor | None:
    if member is None:
        return None
    if isinstance(member, (int, str)):
        return load_servant(member, slot=slot, servants_dir=servants_dir)
    if not isinstance(member, dict):
        return None
    if member.get("empty") or member.get("none"):
        return None
    coll = (
        member.get("collectionNo")
        or member.get("collection_no")
        or member.get("collection")
        or member.get("servant")
        or member.get("id")
        or member.get("path")
    )
    if coll is None:
        return None
    skip = {
        "collectionNo", "collection_no", "collection", "servant",
        "id", "path", "empty", "none", "name",
        *_CE_KEYS,
    }
    level_config = {k: v for k, v in member.items() if k not in skip}
    if "use_max_stats" in level_config and "use_max" not in level_config:
        level_config["use_max"] = level_config.pop("use_max_stats")
    if "useMaxStats" in level_config and "use_max" not in level_config:
        level_config["use_max"] = level_config.pop("useMaxStats")
    if "npLevel" in level_config and "np_level" not in level_config:
        level_config["np_level"] = level_config.pop("npLevel")
    actor = load_servant(
        coll, level_config=level_config, slot=slot, servants_dir=servants_dir
    )

    # Optional Craft Essence
    ce_ref = (
        member.get("ce")
        or member.get("craft_essence")
        or member.get("craftEssence")
        or member.get("ce_id")
        or member.get("ceId")
    )
    if ce_ref is not None:
        from core.battle.sim.equipment import apply_ce_on_enter, load_ce

        mlb_raw = None
        for k in (
            "ce_mlb",
            "ceMlb",
            "mlb",
            "limit_break",
            "limitBreak",
            "ce_limit_break",
        ):
            if k in member and member[k] is not None:
                mlb_raw = member[k]
                break
        if isinstance(mlb_raw, (int, float)) and not isinstance(mlb_raw, bool):
            # limit_break 4 → MLB; 0–3 → not MLB
            mlb = int(mlb_raw) >= 4
        else:
            mlb = bool(mlb_raw) if mlb_raw is not None else False
        ce_level = int(member.get("ce_level") or member.get("ceLevel") or 100)
        ce = load_ce(ce_ref, mlb=mlb, level=ce_level)
        apply_ce_on_enter(actor, ce)
    return actor


def load_team_from_dict(
    data: dict[str, Any],
    *,
    servants_dir: Path | None = None,
) -> PartyState:
    members = data.get("members") or data.get("party") or data.get("servants") or []
    slots: list[ServantActor | None] = []
    for i in range(6):
        if i < len(members):
            slots.append(_member_from_config(members[i], i, servants_dir))
        else:
            slots.append(None)
    party = PartyState(slots=slots)

    # Optional Mystic Code on team
    mc_ref = (
        data.get("mystic_code")
        or data.get("mysticCode")
        or data.get("mc")
        or data.get("mc_id")
        or data.get("mcId")
    )
    if mc_ref is not None:
        from core.battle.sim.equipment import attach_mystic_code, load_mc

        mc_lv = int(
            data.get("mc_skill_level")
            or data.get("mcSkillLevel")
            or data.get("mc_level")
            or 10
        )
        mc = load_mc(mc_ref, skill_level=mc_lv)
        attach_mystic_code(party, mc)
    return party


def load_team(
    path_or_data: str | Path | dict[str, Any],
    *,
    servants_dir: Path | None = None,
) -> PartyState:
    if isinstance(path_or_data, dict):
        return load_team_from_dict(path_or_data, servants_dir=servants_dir)
    p = Path(path_or_data)
    if not p.is_file():
        alt = get_project_root() / path_or_data
        if alt.is_file():
            p = alt
    suffix = p.suffix.lower()
    if suffix in (".yaml", ".yml"):
        if yaml is None:
            raise ImportError("PyYAML required")
        with p.open("r", encoding="utf-8") as f:
            data = yaml.safe_load(f) or {}
        return load_team_from_dict(data, servants_dir=servants_dir)
    data = json.loads(p.read_text(encoding="utf-8"))
    return load_team_from_dict(data, servants_dir=servants_dir)


def party_from_legacy(party: Any) -> PartyState:
    """Convert legacy ``Party`` of ServantCombatant → PartyState."""
    slots: list[ServantActor | None] = []
    for i, s in enumerate(party.slots):
        if s is None:
            slots.append(None)
            continue
        if getattr(s, "raw", None):
            slots.append(
                servant_actor_from_json(
                    s.raw,
                    level_config={
                        "atk": s.atk,
                        "hp": s.hp,
                        "np_gauge": s.np_gauge,
                        "np_multiplier": s.np_multiplier,
                    },
                    slot=i,
                )
            )
        else:
            slots.append(
                ServantActor(
                    actor_id=s.servant_id,
                    name=s.name,
                    slot=i,
                    class_name=s.class_name,
                    attribute=s.attribute,
                    atk=s.atk,
                    hp=s.hp,
                    max_hp=s.max_hp,
                    np_gauge=s.np_gauge,
                    cards=list(s.cards),
                    hits_distribution=dict(s.hits_distribution),
                    star_absorb=s.star_absorb,
                    star_gen=s.star_gen,
                    np_gain_arts=s.np_gain_arts,
                    np_gain_quick=s.np_gain_quick,
                    np_gain_buster=s.np_gain_buster,
                    np_gain_extra=s.np_gain_extra,
                    np_gain_np=s.np_gain_np,
                    np_card=s.np_card,
                    np_multiplier=s.np_multiplier,
                    np_hits=list(s.np_hits),
                    np_name=s.np_name,
                    raw=s.raw or {},
                )
            )
    return PartyState(slots=slots)


def _read_team_yaml(path: str | Path) -> tuple[Path, dict[str, Any]]:
    if yaml is None:
        raise ImportError("PyYAML required for team YAML")
    p = Path(path)
    if not p.is_file():
        for alt in (
            get_project_root() / path,
            get_project_root() / "config" / "teams" / path,
        ):
            if alt.is_file():
                p = alt
                break
    if not p.is_file():
        raise FileNotFoundError(f"Team config not found: {path}")
    with p.open("r", encoding="utf-8") as f:
        data = yaml.safe_load(f) or {}
    if not isinstance(data, dict):
        raise ValueError(f"Team YAML must be a mapping: {p}")
    return p, data


def load_team_config(
    path: str | Path,
    *,
    servants_dir: Path | None = None,
) -> BattleConfig:
    _p, data = _read_team_yaml(path)
    quest_id = data.get("quest_id") or data.get("questId")
    phase = int(data.get("phase") or data.get("quest_phase") or 1)
    if quest_id is None:
        q = data.get("quest")
        if isinstance(q, str) and "_p" in q:
            left, right = q.rsplit("_p", 1)
            quest_id = int(left)
            phase = int(right)
        elif isinstance(q, int):
            quest_id = q
        else:
            raise ValueError(f"team config missing quest_id: {_p}")

    party = load_team_from_dict(data, servants_dir=servants_dir)

    if "enable_enemy_damage" in data:
        enable = bool(data["enable_enemy_damage"])
        ignore = not enable
    elif "ignore_enemy_damage" in data or "ignoreEnemyDamage" in data:
        ignore = bool(
            data.get("ignore_enemy_damage", data.get("ignoreEnemyDamage", False))
        )
        enable = not ignore
    else:
        ignore = False
        enable = True

    known = {
        "quest_id", "questId", "quest", "phase", "quest_phase",
        "servants", "party", "members", "seed", "max_turns", "maxTurns",
        "ignore_enemy_damage", "ignoreEnemyDamage",
        "enable_enemy_damage", "enableEnemyDamage",
        "runs", "name",
        "mystic_code", "mysticCode", "mc", "mc_id", "mcId",
        "mc_skill_level", "mcSkillLevel", "mc_level",
    }
    return BattleConfig(
        quest_id=int(quest_id),
        phase=phase,
        party=party,
        seed=int(data.get("seed") or 42),
        max_turns=int(data.get("max_turns") or data.get("maxTurns") or 30),
        ignore_enemy_damage=ignore,
        enable_enemy_damage=enable,
        runs=int(data.get("runs") or 1),
        name=data.get("name"),
        team_dict={
            k: data[k]
            for k in ("servants", "party", "members")
            if k in data
        },
        extra={k: v for k, v in data.items() if k not in known},
    )


def build_config_from_cli(
    *,
    quest_id: int,
    phase: int = 1,
    servant_collections: list[int],
    seed: int = 42,
    max_turns: int = 30,
    ignore_enemy_damage: bool = False,
    enable_enemy_damage: bool | None = None,
    runs: int = 1,
    skill_levels: list[int] | None = None,
    np_level: int = 1,
    servants_dir: Path | None = None,
) -> BattleConfig:
    if not servant_collections:
        raise ValueError("Need at least one servant collection number")
    if len(servant_collections) > 3:
        raise ValueError("MVP supports 1–3 frontline servants")
    levels = skill_levels or [10, 10, 10]
    members = [
        {
            "collection": c,
            "skill_levels": levels,
            "np_level": np_level,
            "use_max_stats": True,
        }
        for c in servant_collections
    ]
    data = {"servants": members}
    party = load_team_from_dict(data, servants_dir=servants_dir)
    if enable_enemy_damage is None:
        enable = not ignore_enemy_damage
    else:
        enable = bool(enable_enemy_damage)
    return BattleConfig(
        quest_id=int(quest_id),
        phase=int(phase),
        party=party,
        seed=int(seed),
        max_turns=int(max_turns),
        ignore_enemy_damage=not enable,
        enable_enemy_damage=enable,
        runs=int(runs),
        team_dict=data,
    )


__all__ = [
    "BattleConfig",
    "build_config_from_cli",
    "data_root",
    "load_quest",
    "load_quest_enemies",
    "load_servant",
    "load_servant_data",
    "load_servant_json",
    "load_team",
    "load_team_config",
    "load_team_from_dict",
    "party_from_legacy",
    "resolve_servant_path",
    "servant_actor_from_json",
]
