"""数据加载：关卡 / 从者 / 队伍配置 / Load quest, servant, team for battle sim."""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from core.battle.units import EnemyCombatant, Party, ServantCombatant
from core.utils.config import get_project_root

try:
    import yaml
except ImportError:  # pragma: no cover
    yaml = None  # type: ignore[assignment]


@dataclass
class BattleConfig:
    """队伍 YAML / CLI 汇总的模拟配置（供 ``BattleSimulator`` + CLI 使用）。"""

    quest_id: int
    phase: int = 1
    party: Party | None = None
    seed: int = 42
    max_turns: int = 30
    ignore_enemy_damage: bool = True
    runs: int = 1
    name: str | None = None
    # raw team members dict for re-seeding multi-run
    team_dict: dict[str, Any] = field(default_factory=dict)
    extra: dict[str, Any] = field(default_factory=dict)


def data_root() -> Path:
    return get_project_root() / "data"


def _read_json(path: Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


def load_quest(
    quest_id: int | str,
    phase: int = 1,
    *,
    quests_dir: Path | None = None,
) -> dict[str, Any]:
    """加载 ``data/quests/{quest_id}_p{phase}.json``。"""
    qdir = quests_dir or (data_root() / "quests")
    path = qdir / f"{quest_id}_p{phase}.json"
    if not path.is_file():
        # 尝试 index 查找
        index_path = qdir / "index.json"
        if index_path.is_file():
            idx = _read_json(index_path)
            for q in idx.get("quests") or []:
                if int(q.get("quest_id", -1)) == int(quest_id) and int(
                    q.get("phase", -1)
                ) == int(phase):
                    path = qdir / str(q["file"])
                    break
    if not path.is_file():
        raise FileNotFoundError(f"Quest not found: {quest_id} phase {phase} ({path})")
    return _read_json(path)


def load_quest_enemies(
    quest_id: int | str,
    phase: int = 1,
    *,
    quests_dir: Path | None = None,
) -> list[list[EnemyCombatant]]:
    """返回每 wave 的敌人列表。"""
    quest = load_quest(quest_id, phase, quests_dir=quests_dir)
    waves: list[list[EnemyCombatant]] = []
    for stage in quest.get("stages") or []:
        enemies = [
            EnemyCombatant.from_quest_enemy(e) for e in (stage.get("enemies") or [])
        ]
        waves.append(enemies)
    return waves


def resolve_servant_path(
    collection_or_path: int | str | Path,
    *,
    servants_dir: Path | None = None,
) -> Path:
    """collectionNo / 文件名 / 绝对路径 → Path。"""
    sdir = servants_dir or (data_root() / "servants")
    p = Path(str(collection_or_path))
    if p.is_file():
        return p
    # 纯数字 collectionNo
    try:
        cno = int(collection_or_path)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        cno = None
    if cno is not None:
        matches = sorted(sdir.glob(f"{cno}_*.json"))
        if matches:
            return matches[0]
        # index
        index_path = sdir / "index.json"
        if index_path.is_file():
            idx = _read_json(index_path)
            for s in idx.get("servants") or []:
                if int(s.get("collectionNo", -1)) == cno:
                    return sdir / str(s["file"])
    # 相对 data/servants
    cand = sdir / str(collection_or_path)
    if cand.is_file():
        return cand
    if not str(collection_or_path).endswith(".json"):
        cand = sdir / f"{collection_or_path}.json"
        if cand.is_file():
            return cand
    raise FileNotFoundError(f"Servant not found: {collection_or_path}")


def load_servant(
    collection_or_path: int | str | Path,
    *,
    level_config: dict[str, Any] | None = None,
    slot: int = 0,
    servants_dir: Path | None = None,
) -> ServantCombatant:
    """加载从者 JSON 并构建 ``ServantCombatant``。"""
    path = resolve_servant_path(collection_or_path, servants_dir=servants_dir)
    data = _read_json(path)
    return ServantCombatant.from_json(data, level_config=level_config, slot=slot)


def load_servant_json(
    collection_or_path: int | str | Path,
    *,
    servants_dir: Path | None = None,
) -> dict[str, Any]:
    path = resolve_servant_path(collection_or_path, servants_dir=servants_dir)
    return _read_json(path)


def _member_from_config(
    member: dict[str, Any] | int | str,
    slot: int,
    servants_dir: Path | None,
) -> ServantCombatant | None:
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
        "collectionNo",
        "collection_no",
        "collection",
        "servant",
        "id",
        "path",
        "empty",
        "none",
        "name",
    }
    level_config = {k: v for k, v in member.items() if k not in skip}
    # aliases → units.ServantCombatant.from_json level_config
    if "use_max_stats" in level_config and "use_max" not in level_config:
        level_config["use_max"] = level_config.pop("use_max_stats")
    if "useMaxStats" in level_config and "use_max" not in level_config:
        level_config["use_max"] = level_config.pop("useMaxStats")
    if "npLevel" in level_config and "np_level" not in level_config:
        level_config["np_level"] = level_config.pop("npLevel")
    return load_servant(
        coll, level_config=level_config, slot=slot, servants_dir=servants_dir
    )


def load_team_from_dict(
    data: dict[str, Any],
    *,
    servants_dir: Path | None = None,
) -> Party:
    """从 dict 构建队伍。

    支持形态::

        {
          "members": [
            {"collectionNo": 355, "np_gauge": 50, "atk": 12961},
            ...
          ]
        }

    或 ``party`` / ``servants`` 键；长度最多 6。
    """
    members = data.get("members") or data.get("party") or data.get("servants") or []
    slots: list[ServantCombatant | None] = []
    for i in range(6):
        if i < len(members):
            slots.append(_member_from_config(members[i], i, servants_dir))
        else:
            slots.append(None)
    return Party(slots=slots)


def load_team_from_json(
    path: str | Path,
    *,
    servants_dir: Path | None = None,
) -> Party:
    p = Path(path)
    if not p.is_file():
        # 相对 config/teams
        alt = get_project_root() / "config" / "teams" / path
        if alt.is_file():
            p = alt
    data = _read_json(p)
    return load_team_from_dict(data, servants_dir=servants_dir)


def load_team_from_yaml(
    path: str | Path,
    *,
    servants_dir: Path | None = None,
) -> Party:
    if yaml is None:
        raise ImportError("PyYAML required for load_team_from_yaml")
    p = Path(path)
    if not p.is_file():
        alt = get_project_root() / "config" / "teams" / path
        if alt.is_file():
            p = alt
    with p.open("r", encoding="utf-8") as f:
        data = yaml.safe_load(f) or {}
    if not isinstance(data, dict):
        raise ValueError(f"Team YAML must be a mapping: {p}")
    return load_team_from_dict(data, servants_dir=servants_dir)


def load_team(
    path_or_data: str | Path | dict[str, Any],
    *,
    servants_dir: Path | None = None,
) -> Party:
    """自动按扩展名选择 JSON / YAML，或直接吃 dict。"""
    if isinstance(path_or_data, dict):
        return load_team_from_dict(path_or_data, servants_dir=servants_dir)
    p = Path(path_or_data)
    if not p.is_file():
        alt = get_project_root() / path_or_data
        if alt.is_file():
            p = alt
    suffix = p.suffix.lower()
    if suffix in (".yaml", ".yml"):
        return load_team_from_yaml(p, servants_dir=servants_dir)
    return load_team_from_json(p, servants_dir=servants_dir)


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
    """Load team YAML into :class:`BattleConfig` (quest + party + sim flags).

    Expected keys (all optional except quest + servants)::

        quest_id / quest: 1000501
        phase: 1
        seed / max_turns / ignore_enemy_damage / runs
        servants / party / members: [{collection: 355, skill_levels: [10,10,10], ...}]
    """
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
    known = {
        "quest_id",
        "questId",
        "quest",
        "phase",
        "quest_phase",
        "servants",
        "party",
        "members",
        "seed",
        "max_turns",
        "maxTurns",
        "ignore_enemy_damage",
        "ignoreEnemyDamage",
        "runs",
        "name",
    }
    return BattleConfig(
        quest_id=int(quest_id),
        phase=phase,
        party=party,
        seed=int(data.get("seed") or 42),
        max_turns=int(data.get("max_turns") or data.get("maxTurns") or 30),
        ignore_enemy_damage=bool(
            data.get("ignore_enemy_damage", data.get("ignoreEnemyDamage", True))
        ),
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
    ignore_enemy_damage: bool = True,
    runs: int = 1,
    skill_levels: list[int] | None = None,
    np_level: int = 1,
    servants_dir: Path | None = None,
) -> BattleConfig:
    """Build :class:`BattleConfig` from CLI collection numbers (1–3 frontline)."""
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
    return BattleConfig(
        quest_id=int(quest_id),
        phase=int(phase),
        party=party,
        seed=int(seed),
        max_turns=int(max_turns),
        ignore_enemy_damage=bool(ignore_enemy_damage),
        runs=int(runs),
        team_dict=data,
    )


# Back-compat alias used by older docs / smoke tests
def load_servant_data(
    collection: int | None = None,
    servant_id: int | None = None,
    *,
    servants_dir: Path | None = None,
) -> dict[str, Any]:
    """Load servant JSON by collectionNo (preferred) or Atlas id."""
    if collection is not None:
        return load_servant_json(collection, servants_dir=servants_dir)
    if servant_id is not None:
        sdir = servants_dir or (data_root() / "servants")
        matches = sorted(sdir.glob(f"*_{int(servant_id)}.json"))
        if matches:
            return _read_json(matches[0])
        raise FileNotFoundError(f"Servant id not found: {servant_id}")
    raise ValueError("collection or servant_id required")
