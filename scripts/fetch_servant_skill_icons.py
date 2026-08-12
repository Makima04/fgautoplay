#!/usr/bin/env python3
"""从 Atlas Academy 拉取并按从者分配技能图标。

输出结构::

    assets/templates/skills/
      atlas/skill_XXXXX.png          # 全局去重
      by_servant/{col:03d}_{class}/
        meta.json
        skill_1.png .. skill_3.png   # 当前生效（强化后）技能图标
      index.json

来源：
  - ``export/{region}/nice_servant.json``（含 skills[].icon）
  - 图标文件：``static.atlasacademy.io/{region}/SkillIcons/``

用法::

    # 当前 data/servants 索引里的从者
    python scripts/fetch_servant_skill_icons.py --from-data

    # 指定图鉴号
    python scripts/fetch_servant_skill_icons.py --collection 355 418 284

    # 全量（较慢，约 400+ 从者）
    python scripts/fetch_servant_skill_icons.py --all

    # 仅重建 index
    python scripts/fetch_servant_skill_icons.py --index-only
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Any

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.data.skill_icons import (  # noqa: E402
    atlas_icon_dir,
    by_servant_dir,
    servant_skill_dir_name,
    skills_root,
)

UA = "Mozilla/5.0 (compatible; fgo_autoplay/1.0; +skill-icon-fetcher)"
DEFAULT_CACHE = _ROOT / "assets" / "cache" / "nice_servant_JP.json"


def _http_get(url: str, timeout: int = 120) -> bytes:
    """GET bytes；403 时用 curl 回退。"""
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.read()
    except Exception:
        import subprocess
        import tempfile

        with tempfile.NamedTemporaryFile(delete=False) as tmp:
            path = tmp.name
        try:
            subprocess.check_call(
                [
                    "curl",
                    "-fsSL",
                    "-A",
                    UA,
                    "--retry",
                    "3",
                    "--max-time",
                    str(timeout),
                    "-o",
                    path,
                    url,
                ],
                timeout=timeout + 30,
            )
            return Path(path).read_bytes()
        finally:
            Path(path).unlink(missing_ok=True)


def _safe_class(text: str) -> str:
    s = re.sub(r"[^\w\-]+", "_", (text or "unknown").strip(), flags=re.UNICODE)
    s = re.sub(r"_+", "_", s).strip("_")
    return s or "unknown"


def load_nice_servants(
    region: str = "JP",
    *,
    cache_path: Path | None = None,
    refresh: bool = False,
) -> list[dict[str, Any]]:
    """加载 nice_servant 列表（带本地缓存，约 60MB+）。"""
    cache = cache_path or (_ROOT / "assets" / "cache" / f"nice_servant_{region}.json")
    if cache.is_file() and not refresh and cache.stat().st_size > 1_000_000:
        print(f"使用缓存: {cache} ({cache.stat().st_size // 1024} KB)")
        return json.loads(cache.read_text(encoding="utf-8"))

    url = f"https://api.atlasacademy.io/export/{region}/nice_servant.json"
    print(f"下载 nice_servant: {url}")
    raw = _http_get(url, timeout=300)
    cache.parent.mkdir(parents=True, exist_ok=True)
    cache.write_bytes(raw)
    print(f"缓存写入: {cache} ({len(raw) // 1024} KB)")
    return json.loads(raw.decode("utf-8"))


def pick_active_skills(svt: dict[str, Any]) -> dict[int, dict[str, Any]]:
    """每个 skill num(1..3) 取 id 最大的条目（强化后技能）。"""
    best: dict[int, dict[str, Any]] = {}
    for sk in svt.get("skills") or []:
        try:
            n = int(sk.get("num") or 0)
        except (TypeError, ValueError):
            continue
        if n not in (1, 2, 3):
            continue
        prev = best.get(n)
        sid = int(sk.get("id") or 0)
        if prev is None or sid >= int(prev.get("id") or 0):
            best[n] = sk
    return best


def atlas_basename(icon_url: str) -> str | None:
    if not icon_url:
        return None
    name = icon_url.rstrip("/").split("/")[-1]
    if not name.endswith(".png"):
        return None
    return name


def download_atlas_icon(
    basename: str,
    dest_dir: Path,
    *,
    region: str = "JP",
    skip_existing: bool = True,
) -> tuple[str, Path | None]:
    """下载全局 atlas 图标。返回 (status, path)。"""
    dest_dir.mkdir(parents=True, exist_ok=True)
    path = dest_dir / basename
    if skip_existing and path.is_file() and path.stat().st_size > 500:
        return "skip", path
    # 优先 JP，再试 CN
    last_err: Exception | None = None
    for reg in (region, "JP", "CN"):
        url = f"https://static.atlasacademy.io/{reg}/SkillIcons/{basename}"
        try:
            raw = _http_get(url, timeout=45)
        except Exception as exc:  # noqa: BLE001
            last_err = exc
            continue
        if len(raw) < 500:
            continue
        path.write_bytes(raw)
        return "ok", path
    print(f"  fail icon {basename}: {last_err}")
    return "fail", None


def assign_servant(
    svt: dict[str, Any],
    *,
    root: Path,
    region: str,
    skip_existing: bool,
    force: bool,
) -> dict[str, Any] | None:
    """为单个从者下载并分配 skill_1..3。"""
    col = int(svt.get("collectionNo") or 0)
    if col <= 0:
        return None
    cls = _safe_class(str(svt.get("className") or "unknown"))
    dirname = servant_skill_dir_name(col, cls)
    out_dir = by_servant_dir(root) / dirname
    out_dir.mkdir(parents=True, exist_ok=True)

    active = pick_active_skills(svt)
    if not active:
        print(f"  #{col} 无主动技能，跳过")
        return None

    atlas_dir = atlas_icon_dir(root)
    skills_meta: dict[str, Any] = {}
    ok_n = 0
    for n in (1, 2, 3):
        sk = active.get(n) or {}
        icon_url = str(sk.get("icon") or "")
        base = atlas_basename(icon_url)
        slot_path = out_dir / f"skill_{n}.png"
        entry: dict[str, Any] = {
            "skillId": sk.get("id"),
            "name": sk.get("name") or sk.get("originalName"),
            "icon": icon_url or None,
            "atlas": base,
            "file": f"skill_{n}.png",
        }
        if not base:
            print(f"  #{col} skill{n}: 无 icon URL")
            skills_meta[str(n)] = entry
            continue

        if skip_existing and not force and slot_path.is_file() and slot_path.stat().st_size > 500:
            skills_meta[str(n)] = entry
            ok_n += 1
            continue

        status, atlas_path = download_atlas_icon(
            base, atlas_dir, region=region, skip_existing=skip_existing and not force
        )
        if atlas_path is None or not atlas_path.is_file():
            skills_meta[str(n)] = entry
            continue
        # 拷贝到从者目录（独立文件，避免符号链接跨平台问题）
        shutil.copy2(atlas_path, slot_path)
        skills_meta[str(n)] = entry
        ok_n += 1
        if status == "ok":
            print(f"  #{col} skill{n}: {base}")

    meta = {
        "collectionNo": col,
        "id": svt.get("id"),
        "name": svt.get("name") or svt.get("originalName"),
        "className": svt.get("className"),
        "rarity": svt.get("rarity"),
        "region": region,
        "skills": skills_meta,
        "ok": ok_n,
    }
    (out_dir / "meta.json").write_text(
        json.dumps(meta, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    return {
        "collectionNo": col,
        "id": svt.get("id"),
        "name": meta["name"],
        "className": svt.get("className"),
        "dir": f"by_servant/{dirname}",
        "ok": ok_n,
        "skills": {
            str(n): {
                "atlas": skills_meta.get(str(n), {}).get("atlas"),
                "skillId": skills_meta.get(str(n), {}).get("skillId"),
                "name": skills_meta.get(str(n), {}).get("name"),
            }
            for n in (1, 2, 3)
        },
    }


def rebuild_index(root: Path) -> dict[str, Any]:
    """扫描 by_servant 重建 index.json。"""
    base = by_servant_dir(root)
    servants: list[dict[str, Any]] = []
    if base.is_dir():
        for d in sorted(base.iterdir()):
            if not d.is_dir():
                continue
            meta_path = d / "meta.json"
            if not meta_path.is_file():
                continue
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                continue
            servants.append(
                {
                    "collectionNo": meta.get("collectionNo"),
                    "id": meta.get("id"),
                    "name": meta.get("name"),
                    "className": meta.get("className"),
                    "dir": f"by_servant/{d.name}",
                    "ok": meta.get("ok"),
                    "skills": {
                        k: {
                            "atlas": (v or {}).get("atlas"),
                            "skillId": (v or {}).get("skillId"),
                            "name": (v or {}).get("name"),
                        }
                        for k, v in (meta.get("skills") or {}).items()
                    },
                }
            )
    servants.sort(key=lambda x: int(x.get("collectionNo") or 0))
    idx = {
        "count": len(servants),
        "root": "assets/templates/skills",
        "servants": servants,
    }
    out = root / "index.json"
    out.write_text(json.dumps(idx, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"index -> {out} ({len(servants)} servants)")
    return idx


def collections_from_data_index() -> list[int]:
    path = _ROOT / "data" / "servants" / "index.json"
    if not path.is_file():
        return []
    data = json.loads(path.read_text(encoding="utf-8"))
    cols: list[int] = []
    for s in data.get("servants") or []:
        try:
            cols.append(int(s["collectionNo"]))
        except (KeyError, TypeError, ValueError):
            continue
    return sorted(set(cols))


def collections_from_team_yaml(path: Path) -> list[int]:
    try:
        import yaml
    except ImportError:
        return []
    if not path.is_file():
        return []
    data = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
    cols: list[int] = []
    for m in data.get("servants") or []:
        if not isinstance(m, dict) or m.get("empty"):
            continue
        c = m.get("collection")
        if c is not None:
            cols.append(int(c))
    return sorted(set(cols))


def main() -> int:
    p = argparse.ArgumentParser(description="拉取并分配从者技能图标")
    p.add_argument("--collection", type=int, nargs="*", help="图鉴号列表")
    p.add_argument(
        "--from-data",
        action="store_true",
        help="使用 data/servants/index.json 中的从者",
    )
    p.add_argument(
        "--from-team",
        type=str,
        default=None,
        help="从队伍 YAML 读 collection（如 config/teams/story_live.yaml）",
    )
    p.add_argument("--all", action="store_true", help="全量 nice_servant")
    p.add_argument("--region", default="JP", help="Atlas 区域 JP/CN/NA…")
    p.add_argument("--refresh-cache", action="store_true", help="强制重下 nice_servant")
    p.add_argument("--force", action="store_true", help="覆盖已有 skill_N.png")
    p.add_argument(
        "--no-skip",
        action="store_true",
        help="不跳过已存在 atlas 图标（仍受 --force 控制拷贝）",
    )
    p.add_argument("--index-only", action="store_true", help="仅重建 index.json")
    p.add_argument("--workers", type=int, default=8, help="图标下载并发")
    args = p.parse_args()

    root = skills_root()
    root.mkdir(parents=True, exist_ok=True)
    atlas_icon_dir(root).mkdir(parents=True, exist_ok=True)
    by_servant_dir(root).mkdir(parents=True, exist_ok=True)

    if args.index_only:
        rebuild_index(root)
        return 0

    region = str(args.region).upper()
    nice = load_nice_servants(region, refresh=args.refresh_cache)
    by_col: dict[int, dict[str, Any]] = {}
    for svt in nice:
        try:
            col = int(svt.get("collectionNo") or 0)
        except (TypeError, ValueError):
            continue
        if col <= 0:
            continue
        # 同 collection 保留 rarity 高 / id 大
        prev = by_col.get(col)
        if prev is None:
            by_col[col] = svt
            continue
        pr = int(prev.get("rarity") or 0)
        cr = int(svt.get("rarity") or 0)
        if cr > pr or (
            cr == pr and int(svt.get("id") or 0) > int(prev.get("id") or 0)
        ):
            by_col[col] = svt

    targets: list[int] = []
    if args.all:
        targets = sorted(by_col.keys())
    else:
        if args.collection:
            targets.extend(int(c) for c in args.collection)
        if args.from_data:
            targets.extend(collections_from_data_index())
        if args.from_team:
            targets.extend(collections_from_team_yaml(_ROOT / args.from_team))
        # 默认：data index + story_live
        if not targets:
            targets.extend(collections_from_data_index())
            targets.extend(
                collections_from_team_yaml(_ROOT / "config" / "teams" / "story_live.yaml")
            )
            # 保底常用
            targets.extend([355, 418, 284, 247, 37, 385])
        targets = sorted(set(targets))

    print(f"目标从者: {len(targets)}  region={region}")
    skip_existing = not args.no_skip
    assigned = 0
    failed = 0

    # 串行按从者分配；图标下载内部已有 skip
    for col in targets:
        svt = by_col.get(col)
        if svt is None:
            print(f"#{col}: nice_servant 中未找到")
            failed += 1
            continue
        print(f"分配 #{col} {svt.get('name')} ({svt.get('className')})")
        try:
            info = assign_servant(
                svt,
                root=root,
                region=region,
                skip_existing=skip_existing,
                force=args.force,
            )
        except Exception as exc:  # noqa: BLE001
            print(f"  ERROR: {exc}")
            failed += 1
            continue
        if info and int(info.get("ok") or 0) >= 1:
            assigned += 1
        else:
            failed += 1

    rebuild_index(root)
    print(f"完成: assigned={assigned} failed_or_empty={failed}")
    print(f"根目录: {root}")
    return 0 if failed == 0 or assigned > 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
