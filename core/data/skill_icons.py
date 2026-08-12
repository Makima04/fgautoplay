"""从者技能图标本地分配与解析。

目录约定（由 ``scripts/fetch_servant_skill_icons.py`` 生成）::

    assets/templates/skills/
      atlas/                     # 全局去重的 Atlas SkillIcons
        skill_00300.png
      by_servant/
        355_berserker/
          meta.json              # skill_1..3 映射
          skill_1.png            # 拷贝自 atlas/（便于单槽加载）
          skill_2.png
          skill_3.png
      index.json                 # collectionNo -> 目录 / 图标摘要

查找优先 ``by_servant`` 下 skill_N.png，其次 atlas 全局文件。
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from core.utils.config import get_project_root
from core.utils.logger import get_logger

logger = get_logger("data.skill_icons")

DEFAULT_SKILLS_ROOT = "assets/templates/skills"


@dataclass
class ServantSkillIcons:
    """某从者三技能图标本地路径。"""

    collection_no: int
    class_name: str = ""
    name: str = ""
    svt_id: int | None = None
    dir: Path | None = None
    # skill_num 1..3 -> path
    paths: dict[int, Path] = field(default_factory=dict)
    # skill_num -> atlas basename e.g. skill_00300.png
    atlas_names: dict[int, str] = field(default_factory=dict)
    # skill_num -> skill id / name
    skill_ids: dict[int, int] = field(default_factory=dict)
    skill_names: dict[int, str] = field(default_factory=dict)

    def path_for(self, skill_num: int) -> Path | None:
        """skill_num 为 1..3 或 0..2。"""
        n = int(skill_num)
        if n < 1:
            n = n + 1  # 0-based -> 1-based
        p = self.paths.get(n)
        if p is not None and p.is_file():
            return p
        return None

    def as_list(self) -> list[Path | None]:
        return [self.path_for(i) for i in (1, 2, 3)]

    @property
    def complete(self) -> bool:
        return all(self.path_for(i) is not None for i in (1, 2, 3))


def skills_root(assets_root: Path | str | None = None) -> Path:
    if assets_root is not None:
        return Path(assets_root) / "templates" / "skills"
    return get_project_root() / DEFAULT_SKILLS_ROOT


def atlas_icon_dir(root: Path | None = None) -> Path:
    return (root or skills_root()) / "atlas"


def by_servant_dir(root: Path | None = None) -> Path:
    return (root or skills_root()) / "by_servant"


def servant_skill_dir_name(collection_no: int, class_name: str = "") -> str:
    cls = (class_name or "unknown").strip().replace(" ", "")
    cls = "".join(c if c.isalnum() or c in "-_" else "_" for c in cls) or "unknown"
    return f"{int(collection_no):03d}_{cls}"


def load_index(root: Path | None = None) -> dict[str, Any]:
    path = (root or skills_root()) / "index.json"
    if not path.is_file():
        return {"count": 0, "servants": []}
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError:
        return {"count": 0, "servants": []}


def resolve_servant_skill_icons(
    collection_no: int,
    *,
    class_name: str | None = None,
    root: Path | None = None,
) -> ServantSkillIcons | None:
    """按图鉴号解析三技能图标路径；未拉取返回 None。"""
    root = root or skills_root()
    col = int(collection_no)
    out = ServantSkillIcons(collection_no=col)

    # 1) index 精确路径
    idx = load_index(root)
    entry: dict[str, Any] | None = None
    for s in idx.get("servants") or []:
        if int(s.get("collectionNo") or 0) == col:
            entry = s
            break

    cand_dirs: list[Path] = []
    if entry and entry.get("dir"):
        cand_dirs.append(root / str(entry["dir"]))
    if class_name:
        cand_dirs.append(by_servant_dir(root) / servant_skill_dir_name(col, class_name))
    # 模糊：by_servant/{col:03d}_*
    base = by_servant_dir(root)
    if base.is_dir():
        prefix = f"{col:03d}_"
        for d in sorted(base.iterdir()):
            if d.is_dir() and d.name.startswith(prefix):
                cand_dirs.append(d)

    seen: set[Path] = set()
    for d in cand_dirs:
        d = d.resolve() if d.exists() else d
        if d in seen or not d.is_dir():
            continue
        seen.add(d)
        meta_path = d / "meta.json"
        meta: dict[str, Any] = {}
        if meta_path.is_file():
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                meta = {}
        out.dir = d
        out.name = str(meta.get("name") or entry.get("name") if entry else "")
        out.class_name = str(meta.get("className") or class_name or "")
        if meta.get("id") is not None:
            out.svt_id = int(meta["id"])
        skills_meta = meta.get("skills") or {}
        for n in (1, 2, 3):
            key = str(n)
            sm = skills_meta.get(key) or skills_meta.get(n) or {}
            rel = sm.get("file") or f"skill_{n}.png"
            p = d / rel
            if p.is_file():
                out.paths[n] = p
            if sm.get("atlas"):
                out.atlas_names[n] = str(sm["atlas"])
            if sm.get("skillId") is not None:
                out.skill_ids[n] = int(sm["skillId"])
            if sm.get("name"):
                out.skill_names[n] = str(sm["name"])
            # 无 meta 时仍找 skill_N.png
            if n not in out.paths:
                p2 = d / f"skill_{n}.png"
                if p2.is_file():
                    out.paths[n] = p2
        if out.paths:
            return out

    # 2) 仅 atlas 全局（无 per-servant 目录时不够）
    return None if not out.paths else out


def list_assigned_collections(root: Path | None = None) -> list[int]:
    idx = load_index(root)
    out: list[int] = []
    for s in idx.get("servants") or []:
        try:
            out.append(int(s["collectionNo"]))
        except (KeyError, TypeError, ValueError):
            continue
    return sorted(set(out))
