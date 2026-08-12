"""从者技能「是否需要 UI 选人」索引（方案 C 先验层）。

基于 Atlas ``funcTargetType``：
- ally  : ptOne / ptOther 等 → 弹出「请选择对象」（友方）
- enemy : enemy / enemyOne 等 → 敌方选人（坐标另议）
- none  : self / ptAll / enemyAll 等 → 无选人面板
- mixed : 同技能同时含友方与敌方单体（少见，截图保底处理）

索引由 ``scripts/build_skill_target_index.py`` 从 ``data/servants/*.json`` 生成。
库不全时返回 ``unknown``，由截图状态机兜底。
"""

from __future__ import annotations

import json
from functools import lru_cache
from pathlib import Path
from typing import Any, Literal

from core.utils.logger import get_logger

logger = get_logger("battle.skill_target")

UiTargetKind = Literal["none", "ally", "enemy", "mixed", "unknown"]

# 会弹出选人 UI 的 funcTargetType（小写）
ALLY_UI_TARGET_TYPES: frozenset[str] = frozenset(
    {
        "ptone",
        "ptanother",
        "ptoneother",
        "ptother",
        "ptselectone",
        "ptselectanother",
        "ptselfanother",
    }
)
ENEMY_UI_TARGET_TYPES: frozenset[str] = frozenset(
    {
        "enemy",
        "enemyone",
        "enemyanother",
        "enemyoneother",
        "enemyother",
    }
)

_DEFAULT_INDEX_PATH = (
    Path(__file__).resolve().parents[2] / "data" / "skill_target_index.json"
)


def classify_func_target_types(types: set[str] | list[str]) -> UiTargetKind:
    """由一组 funcTargetType 判定 UI 选人类型。"""
    low = {str(t).strip().lower() for t in types if t}
    has_ally = bool(low & ALLY_UI_TARGET_TYPES)
    has_enemy = bool(low & ENEMY_UI_TARGET_TYPES)
    if has_ally and has_enemy:
        return "mixed"
    if has_ally:
        return "ally"
    if has_enemy:
        return "enemy"
    return "none"


def classify_skill_functions(functions: list[dict[str, Any]] | None) -> UiTargetKind:
    types: list[str] = []
    for fn in functions or []:
        if not isinstance(fn, dict):
            continue
        t = fn.get("funcTargetType")
        if t:
            types.append(str(t))
    return classify_func_target_types(types)


def build_index_from_servants_dir(
    servants_dir: Path | str | None = None,
) -> dict[str, Any]:
    """扫描本地 servant JSON，构建可序列化索引。"""
    root = Path(servants_dir) if servants_dir else _DEFAULT_INDEX_PATH.parent / "servants"
    by_collection: dict[str, dict[str, str]] = {}
    skills: list[dict[str, Any]] = []
    for path in sorted(root.glob("*.json")):
        if path.name == "index.json":
            continue
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            logger.warning("skip servant json {}: {}", path, exc)
            continue
        cno = int(data.get("collectionNo") or 0)
        if cno <= 0:
            continue
        entry: dict[str, str] = {}
        seen: set[int] = set()
        for sk in data.get("skills") or []:
            if not isinstance(sk, dict):
                continue
            num = int(sk.get("num") or 0)
            if num < 1 or num > 3 or num in seen:
                continue
            seen.add(num)
            kind = classify_skill_functions(sk.get("functions"))
            entry[str(num)] = kind
            types = sorted(
                {
                    str(fn.get("funcTargetType") or "").lower()
                    for fn in (sk.get("functions") or [])
                    if isinstance(fn, dict) and fn.get("funcTargetType")
                }
            )
            skills.append(
                {
                    "collectionNo": cno,
                    "name": data.get("name"),
                    "skill_num": num,
                    "skill_name": sk.get("name"),
                    "ui_target": kind,
                    "funcTargetTypes": types,
                }
            )
        for n in (1, 2, 3):
            entry.setdefault(str(n), "none")
        by_collection[str(cno)] = entry
    return {
        "version": 1,
        "source": str(root),
        "rules": {
            "ally": sorted(ALLY_UI_TARGET_TYPES),
            "enemy": sorted(ENEMY_UI_TARGET_TYPES),
        },
        "by_collection": by_collection,
        "skills": skills,
    }


@lru_cache(maxsize=4)
def load_skill_target_index(
    path: str | None = None,
) -> dict[str, Any]:
    """加载索引 JSON；文件不存在时现场扫描 servants。"""
    p = Path(path) if path else _DEFAULT_INDEX_PATH
    if p.is_file():
        try:
            return json.loads(p.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            logger.warning("skill_target_index load failed {}: {}", p, exc)
    logger.info("skill_target_index missing/invalid, building from servants")
    return build_index_from_servants_dir()


def clear_skill_target_index_cache() -> None:
    load_skill_target_index.cache_clear()


def skill_ui_target(
    collection_no: int | None,
    skill_num: int,
    *,
    index: dict[str, Any] | None = None,
    servant_json: dict[str, Any] | None = None,
) -> UiTargetKind:
    """查询 collection 的 skill_num(1–3) 是否需要 UI 选人。

    优先索引；未命中时尝试 servant_json.skills；再否则 unknown。
    """
    if skill_num < 1 or skill_num > 3:
        return "unknown"
    if servant_json:
        for sk in servant_json.get("skills") or []:
            if not isinstance(sk, dict):
                continue
            if int(sk.get("num") or 0) == int(skill_num):
                return classify_skill_functions(sk.get("functions"))
    if collection_no is None or int(collection_no) <= 0:
        return "unknown"
    idx = index if index is not None else load_skill_target_index()
    by_c = (idx.get("by_collection") or {}).get(str(int(collection_no)))
    if not isinstance(by_c, dict):
        return "unknown"
    kind = by_c.get(str(int(skill_num)))
    if kind in ("none", "ally", "enemy", "mixed"):
        return kind  # type: ignore[return-value]
    return "unknown"


def effects_suggest_ally_target(effects: list[dict[str, Any]] | None) -> bool:
    """简化 effect dict 的 target 字段是否暗示友方单体。"""
    for e in effects or []:
        if not isinstance(e, dict):
            continue
        tgt = str(e.get("target") or "self").lower()
        if tgt in ("ally", "ptone", "other_ally", "ptother", "ptanother"):
            return True
    return False
