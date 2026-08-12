#!/usr/bin/env python3
"""从 Atlas Academy 批量拉取全部从者 Face 图标。

输出目录::

    assets/templates/servants/all/
      index.json                 # 总索引
      002_saber/                 # {collectionNo:03d}_{className}
        meta.json
        face_asc0.png … face_asc3.png   # Atlas 原图 128×128
        face_asc0_center.png …          # 可选 --variants
        face_costume_<id>.png           # 可选 --costumes

用法::

    # 全部从者（默认跳过已存在文件）
    python scripts/fetch_all_servant_icons.py

    # 含灵衣 + center/strip 变体，16 线程
    python scripts/fetch_all_servant_icons.py --costumes --variants --workers 16

    # 仅重新生成索引 / 只下 5★
    python scripts/fetch_all_servant_icons.py --rarity 5
    python scripts/fetch_all_servant_icons.py --index-only
"""

from __future__ import annotations

import argparse
import json
import re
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

DEFAULT_OUT = _ROOT / "assets" / "templates" / "servants" / "all"
UA = "fgo_autoplay/1.0 (servant-icon-fetcher)"


def _http_get(url: str, timeout: int = 60) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def _safe_slug(text: str, max_len: int = 40) -> str:
    s = re.sub(r"[^\w\-]+", "_", text.strip(), flags=re.UNICODE)
    s = re.sub(r"_+", "_", s).strip("_").lower()
    return (s or "unknown")[:max_len]


def load_servants(region: str = "JP") -> list[dict[str, Any]]:
    """加载 basic_svt，保留可玩从者（normal + 玛修 heroine）。"""
    url = f"https://api.atlasacademy.io/export/{region}/basic_svt.json"
    print(f"加载列表: {url}")
    data = json.loads(_http_get(url, timeout=180))
    out: list[dict[str, Any]] = []
    seen_col: set[int] = set()
    for s in data:
        typ = s.get("type")
        col = int(s.get("collectionNo") or 0)
        if typ == "normal" and col > 0:
            if col in seen_col:
                continue
            seen_col.add(col)
            out.append(s)
        elif typ == "heroine" and col == 1:
            # 玛修图鉴 No.1
            if col in seen_col:
                continue
            seen_col.add(col)
            out.append(s)
    out.sort(key=lambda x: int(x.get("collectionNo") or 0))
    print(f"从者数量: {len(out)} (region={region})")
    return out


def servant_dir_name(svt: dict[str, Any]) -> str:
    col = int(svt["collectionNo"])
    cls = _safe_slug(str(svt.get("className") or "unknown"), 20)
    return f"{col:03d}_{cls}"


def face_urls(svt: dict[str, Any], region: str) -> list[tuple[str, str]]:
    """返回 (filename_stem, url) 列表。stem 如 face_asc0 / face_costume_704330。"""
    sid = int(svt["id"])
    pairs: list[tuple[str, str]] = []
    for asc in range(4):
        # Atlas 约定: f_{svtId}{asc}.png ，svtId 常为 6 位，asc 一位
        pairs.append(
            (
                f"face_asc{asc}",
                f"https://static.atlasacademy.io/{region}/Faces/f_{sid}{asc}.png",
            )
        )
    # 主 face 字段作 asc0 回退
    face = svt.get("face") or ""
    if face and not any(p[0] == "face_asc0" for p in pairs):
        pairs.insert(0, ("face_asc0", face.replace("/JP/", f"/{region}/")))
    return pairs


def costume_urls(svt: dict[str, Any], region: str) -> list[tuple[str, str]]:
    """仅下载正式灵衣（costumeCollectionNo > 0）。

    basic_svt 的 costume 里混有再临 battleChara 变体，多数没有独立 Face 资源，
    强下会 404。正式灵衣 face 一般为 ``f_{battleCharaId}0.png``。
    """
    costumes = svt.get("costume") or {}
    pairs: list[tuple[str, str]] = []
    seen: set[int] = set()
    for key, info in costumes.items():
        if not isinstance(info, dict):
            continue
        cno = int(info.get("costumeCollectionNo") or 0)
        if cno <= 0:
            continue
        battle = int(info.get("battleCharaId") or key)
        if battle in seen:
            continue
        seen.add(battle)
        stem = f"face_costume_{battle}"
        url = f"https://static.atlasacademy.io/{region}/Faces/f_{battle}0.png"
        pairs.append((stem, url))
    return pairs


def make_variants(raw_png: bytes, out_dir: Path, stem: str) -> list[Path]:
    """从 Atlas PNG 生成 center / strip（助战匹配用）。"""
    import cv2
    import numpy as np

    arr = np.frombuffer(raw_png, np.uint8)
    im = cv2.imdecode(arr, cv2.IMREAD_UNCHANGED)
    if im is None:
        return []
    if im.ndim == 3 and im.shape[2] == 4:
        bgr = im[:, :, :3].astype(np.float32)
        a = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
        bg = np.full_like(bgr, 30.0)
        bgr = (bgr * a + bg * (1.0 - a)).astype(np.uint8)
    elif im.ndim == 2:
        bgr = cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
    else:
        bgr = im

    saved: list[Path] = []
    h, w = bgr.shape[:2]
    # center 100×100 → 150
    y0, x0 = max(0, h // 2 - 50), max(0, w // 2 - 50)
    # 对齐原先 14:114 裁法（128 图）
    if h >= 114 and w >= 114:
        c = bgr[14:114, 14:114]
    else:
        c = bgr[y0 : y0 + min(100, h), x0 : x0 + min(100, w)]
    c150 = cv2.resize(c, (150, 150), interpolation=cv2.INTER_CUBIC)
    p_center = out_dir / f"{stem}_center.png"
    cv2.imwrite(str(p_center), c150)
    saved.append(p_center)

    # strip：上半脸，720p 约 124×50 → 1080p ×1.5
    if h >= 60 and w >= 126:
        strip720 = bgr[10:60, 2:126]
    else:
        strip720 = bgr[0 : max(20, h // 2), :]
    strip = cv2.resize(
        strip720,
        (max(8, int(strip720.shape[1] * 1.5)), max(8, int(strip720.shape[0] * 1.5))),
        interpolation=cv2.INTER_CUBIC,
    )
    p_strip = out_dir / f"{stem}_strip.png"
    cv2.imwrite(str(p_strip), strip)
    saved.append(p_strip)
    return saved


def download_one(
    url: str,
    path: Path,
    *,
    skip_existing: bool,
    variants: bool,
) -> tuple[str, str]:
    """返回 (status, detail)。status: ok|skip|fail"""
    if skip_existing and path.is_file() and path.stat().st_size > 500:
        if variants:
            center = path.with_name(path.stem + "_center.png")
            if not center.is_file():
                try:
                    raw = path.read_bytes()
                    make_variants(raw, path.parent, path.stem)
                except Exception:
                    pass
        return ("skip", path.name)
    # 尝试主 region，失败再试另一服
    regions_try = [url]
    if "/JP/" in url:
        regions_try.append(url.replace("/JP/", "/CN/"))
    elif "/CN/" in url:
        regions_try.append(url.replace("/CN/", "/JP/"))

    last_err = ""
    for u in regions_try:
        try:
            raw = _http_get(u, timeout=40)
        except Exception as e:
            last_err = str(e)
            continue
        if len(raw) < 500:
            last_err = f"too small {len(raw)}"
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(raw)
        if variants:
            try:
                make_variants(raw, path.parent, path.stem)
            except Exception as e:
                last_err = f"variants: {e}"
        return ("ok", path.name)
    return ("fail", f"{path.name}: {last_err}")


def write_meta(svt: dict[str, Any], out_dir: Path, region: str) -> Path:
    meta = {
        "collectionNo": int(svt.get("collectionNo") or 0),
        "id": int(svt.get("id") or 0),
        "name": svt.get("name") or svt.get("originalName") or "",
        "originalName": svt.get("originalName") or "",
        "className": svt.get("className") or "",
        "classId": svt.get("classId"),
        "rarity": svt.get("rarity"),
        "type": svt.get("type"),
        "region": region,
        "face": svt.get("face") or "",
        "costume": svt.get("costume") or {},
    }
    path = out_dir / "meta.json"
    path.write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")
    return path


def build_index(out_root: Path) -> Path:
    entries: list[dict[str, Any]] = []
    for d in sorted(out_root.iterdir()):
        if not d.is_dir():
            continue
        meta_path = d / "meta.json"
        if not meta_path.is_file():
            continue
        try:
            meta = json.loads(meta_path.read_text(encoding="utf-8"))
        except Exception:
            continue
        faces = sorted(p.name for p in d.glob("face_*.png") if "_center" not in p.name and "_strip" not in p.name)
        entries.append(
            {
                "dir": d.name,
                "collectionNo": meta.get("collectionNo"),
                "id": meta.get("id"),
                "name": meta.get("name"),
                "className": meta.get("className"),
                "rarity": meta.get("rarity"),
                "faces": faces,
            }
        )
    index = {
        "count": len(entries),
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "servants": entries,
    }
    path = out_root / "index.json"
    path.write_text(json.dumps(index, ensure_ascii=False, indent=2), encoding="utf-8")
    # 简洁 lookup: collectionNo -> dir
    lookup = {
        str(e["collectionNo"]): e["dir"]
        for e in entries
        if e.get("collectionNo") is not None
    }
    (out_root / "lookup.json").write_text(
        json.dumps(lookup, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    return path


def main() -> int:
    parser = argparse.ArgumentParser(description="批量拉取全部从者 Atlas Face 图标")
    parser.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_OUT,
        help=f"输出目录（默认 {DEFAULT_OUT}）",
    )
    parser.add_argument("--region", default="JP", choices=("JP", "CN", "NA", "KR", "TW"))
    parser.add_argument("--workers", type=int, default=12)
    parser.add_argument("--rarity", type=int, nargs="*", help="只下指定星级，如 --rarity 4 5")
    parser.add_argument("--class", dest="class_filter", nargs="*", help="只下指定职阶")
    parser.add_argument("--costumes", action="store_true", help="额外下载灵衣 face")
    parser.add_argument(
        "--variants",
        action="store_true",
        help="生成 center/strip 变体（体积更大，助战匹配更稳）",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="覆盖已存在文件",
    )
    parser.add_argument(
        "--index-only",
        action="store_true",
        help="只根据已有目录重建 index.json",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=0,
        help="调试：最多下载 N 名从者（0=全部）",
    )
    args = parser.parse_args()
    out_root: Path = args.out
    out_root.mkdir(parents=True, exist_ok=True)

    if args.index_only:
        path = build_index(out_root)
        print(f"索引已写: {path}")
        return 0

    servants = load_servants(args.region)
    if args.rarity:
        want = set(args.rarity)
        servants = [s for s in servants if int(s.get("rarity") or 0) in want]
        print(f"按 rarity 过滤后: {len(servants)}")
    if args.class_filter:
        want_c = {c.lower() for c in args.class_filter}
        servants = [s for s in servants if str(s.get("className") or "").lower() in want_c]
        print(f"按 class 过滤后: {len(servants)}")
    if args.limit and args.limit > 0:
        servants = servants[: args.limit]
        print(f"limit={args.limit}")

    tasks: list[tuple[str, Path, bool]] = []  # url, path, variants
    for svt in servants:
        dname = servant_dir_name(svt)
        sdir = out_root / dname
        sdir.mkdir(parents=True, exist_ok=True)
        write_meta(svt, sdir, args.region)
        pairs = face_urls(svt, args.region)
        if args.costumes:
            pairs.extend(costume_urls(svt, args.region))
        for stem, url in pairs:
            tasks.append((url, sdir / f"{stem}.png", args.variants))

    print(f"下载任务: {len(tasks)} 个文件, workers={args.workers}")
    skip_existing = not args.force
    ok = skip = fail = 0
    t0 = time.time()
    fails: list[str] = []

    with ThreadPoolExecutor(max_workers=max(1, args.workers)) as ex:
        futs = {
            ex.submit(
                download_one,
                url,
                path,
                skip_existing=skip_existing,
                variants=variants,
            ): path
            for url, path, variants in tasks
        }
        done_n = 0
        total = len(futs)
        for fut in as_completed(futs):
            done_n += 1
            status, detail = fut.result()
            if status == "ok":
                ok += 1
            elif status == "skip":
                skip += 1
            else:
                fail += 1
                fails.append(detail)
            if done_n % 50 == 0 or done_n == total:
                elapsed = time.time() - t0
                print(
                    f"  进度 {done_n}/{total}  ok={ok} skip={skip} fail={fail}  "
                    f"{elapsed:.1f}s",
                    flush=True,
                )

    index_path = build_index(out_root)
    elapsed = time.time() - t0
    print(
        f"完成: ok={ok} skip={skip} fail={fail}  用时 {elapsed:.1f}s\n"
        f"目录: {out_root}\n"
        f"索引: {index_path}"
    )
    if fails:
        # 区分：再临 face 失败才算严重；灵衣 404 常见
        asc_fails = [f for f in fails if "face_asc" in f]
        cos_fails = [f for f in fails if "face_costume" in f]
        print(f"失败: face_asc={len(asc_fails)} costume={len(cos_fails)}")
        print(f"失败样例 (最多 20):")
        for line in fails[:20]:
            print(" ", line)
        # 全部再临齐全则整体视为成功（灵衣可选）
        if not asc_fails:
            print("所有从者 face_asc0–3 已齐全；灵衣失败已忽略。")
            fail = 0
    # 写 README（保留指令卡 FACE 段，避免冲掉 fetch_all_command_card_faces 的说明）
    atlas_block = f"""# 从者 Face 图标库

来源: [Atlas Academy](https://atlasacademy.io) `static.atlasacademy.io/{{region}}/Faces/`

- 生成时间: {time.strftime("%Y-%m-%d %H:%M:%S")}
- 区域: {args.region}
- 从者目录数: 见 `index.json` 的 `count`
- 命名: `{{collectionNo:03d}}_{{className}}/face_asc{{0-3}}.png`
- 查询: `lookup.json` 为 collectionNo → 目录名

重新拉取::

```bash
python scripts/fetch_all_servant_icons.py --workers 16
python scripts/fetch_all_servant_icons.py --costumes --variants
```
"""
    readme_path = out_root / "README.md"
    old = readme_path.read_text(encoding="utf-8") if readme_path.is_file() else ""
    marker = "## 指令卡 FACE"
    tail = ""
    if marker in old:
        tail = "\n\n" + marker + old.split(marker, 1)[1]
    readme_path.write_text(atlas_block + tail, encoding="utf-8")
    return 0 if fail == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
