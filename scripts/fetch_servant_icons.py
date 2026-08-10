#!/usr/bin/env python3
"""从 fgo.wiki / Atlas Academy 拉取从者头像与 status 图标。

用法::

    python scripts/fetch_servant_icons.py --name 伊吹童子(Berserker) --id ibuki_douji_berserker
    python scripts/fetch_servant_icons.py --collection 355 --id ibuki_douji_berserker
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import urllib.parse
import urllib.request
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def _http_get(url: str, timeout: int = 60) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": "fgo_autoplay/1.0"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def fetch_wiki_status(page_name: str, out_dir: Path) -> list[Path]:
    """从 Mooncell 从者页下载 status_1/2/3（再临阶段头像，常有 3 张）。"""
    url = "https://fgo.wiki/w/" + urllib.parse.quote(page_name)
    html = _http_get(url).decode("utf-8", "replace")
    final: dict[str, str] = {}
    for m in re.finditer(
        r"https://media\.fgo\.wiki/(?:thumb/)?(?:[0-9a-f]/[0-9a-f]{2}/)?([^/\"'\s]+_status_([123])\.png)",
        html,
    ):
        full = m.group(0).split("?")[0]
        n = m.group(2)
        if "/thumb/" in full and "px-" in full:
            mm = re.search(r"/thumb/(.+?\.png)/\d+px-", full)
            if mm:
                full = "https://media.fgo.wiki/" + mm.group(1)
        if n not in final or "/thumb/" not in full:
            final[n] = full

    out_dir.mkdir(parents=True, exist_ok=True)
    saved: list[Path] = []
    for n, u in sorted(final.items()):
        data = _http_get(u)
        path = out_dir / f"status_{n}.png"
        path.write_bytes(data)
        print(f"wiki status_{n}: {len(data)} bytes <- {urllib.parse.unquote(u)}")
        saved.append(path)
    if not saved:
        print("wiki: 未找到 status 图标，请检查页面名")
    return saved


def fetch_atlas_faces(collection_no: int, out_dir: Path, prefix: str = "face") -> list[Path]:
    """Atlas Academy 游戏内 Face 图标，并生成 FGA 风格 strip / center 变体。

    - 原图 128×128（含透明）
    - ``*_center``：去边框中心 100² → 150²（深色底合成）
    - ``*_strip``：上半脸横条（参考 FGA Support ~125×50 @720p，再 ×1.5 → 1080p）
    - ``face_ber_ascN``：兼容旧命名的 center 副本
    """
    try:
        import cv2
        import numpy as np
    except ImportError as e:
        raise SystemExit("需要 opencv-python 与 numpy") from e

    api = "https://api.atlasacademy.io/export/JP/basic_svt.json"
    data = json.loads(_http_get(api, timeout=120))
    hits = [
        s
        for s in data
        if s.get("collectionNo") == collection_no and s.get("type") == "normal"
    ]
    if not hits:
        hits = [s for s in data if s.get("collectionNo") == collection_no]
    if not hits:
        print(f"atlas: collectionNo={collection_no} 未找到")
        return []
    hits.sort(key=lambda s: (-int(s.get("rarity") or 0), int(s.get("id") or 0)))
    svt = hits[0]
    sid = svt["id"]
    print(f"atlas svt id={sid} name={svt.get('name')} class={svt.get('className')}")
    out_dir.mkdir(parents=True, exist_ok=True)
    saved: list[Path] = []

    def _to_bgr(im: "np.ndarray") -> "np.ndarray":
        if im.ndim == 3 and im.shape[2] == 4:
            bgr = im[:, :, :3].astype(np.float32)
            a = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
            bg = np.full_like(bgr, 30.0)
            return (bgr * a + bg * (1.0 - a)).astype(np.uint8)
        if im.ndim == 2:
            return cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
        return im

    for asc in range(4):
        raw = None
        region_used = None
        for region in ("JP", "CN"):
            u = f"https://static.atlasacademy.io/{region}/Faces/f_{sid}{asc}.png"
            try:
                raw = _http_get(u, timeout=30)
            except Exception:
                continue
            if len(raw) < 1000:
                continue
            region_used = region
            break
        if not raw:
            continue
        arr = np.frombuffer(raw, np.uint8)
        im = cv2.imdecode(arr, cv2.IMREAD_UNCHANGED)
        if im is None:
            continue
        raw_path = out_dir / f"{prefix}_asc{asc}_atlas.png"
        raw_path.write_bytes(raw)
        bgr = _to_bgr(im)
        # center
        c = bgr[14:114, 14:114]
        c150 = cv2.resize(c, (150, 150), interpolation=cv2.INTER_CUBIC)
        center_path = out_dir / f"{prefix}_asc{asc}_center.png"
        cv2.imwrite(str(center_path), c150)
        # FGA-style strip @720 then ×1.5
        strip720 = bgr[10:60, 2:126]
        strip1080 = cv2.resize(
            strip720, (int(124 * 1.5), int(50 * 1.5)), interpolation=cv2.INTER_CUBIC
        )
        strip_path = out_dir / f"{prefix}_asc{asc}_strip.png"
        cv2.imwrite(str(strip_path), strip1080)
        # 兼容命名
        ber = out_dir / f"face_ber_asc{asc}.png"
        cv2.imwrite(str(ber), c150)
        print(
            f"atlas asc{asc} ({region_used}): center={center_path.name} strip={strip_path.name}"
        )
        saved.extend([raw_path, center_path, strip_path, ber])
    return saved


def fetch_fgopy_servant(collection_no: int, out_dir: Path) -> list[Path]:
    """可选：从 FGO-py 仓库拉 card/portrait（战斗卡面，助战次选）。"""
    base = (
        "https://raw.githubusercontent.com/hgjazhgj/FGO-py/master/"
        f"FGO-py/fgoImage/servant/{collection_no}"
    )
    out_dir.mkdir(parents=True, exist_ok=True)
    saved: list[Path] = []
    for name in ("card.png", "portrait.png"):
        try:
            raw = _http_get(f"{base}/{name}", timeout=30)
        except Exception as e:
            print(f"fgo-py {name}: skip ({e})")
            continue
        if len(raw) < 500:
            continue
        path = out_dir / f"{name.replace('.png', '_fgopy.png')}"
        path.write_bytes(raw)
        print(f"fgo-py {path.name}: {len(raw)} bytes")
        saved.append(path)
    return saved


def main() -> int:
    parser = argparse.ArgumentParser(
        description="拉取从者图标（Atlas / Mooncell / 可选 FGO-py）"
    )
    parser.add_argument("--name", type=str, default="伊吹童子(Berserker)", help="fgo.wiki 页面名")
    parser.add_argument("--id", type=str, default="ibuki_douji_berserker", help="本地目录名")
    parser.add_argument("--collection", type=int, default=355, help="图鉴编号 collectionNo")
    parser.add_argument("--wiki-only", action="store_true")
    parser.add_argument("--atlas-only", action="store_true")
    parser.add_argument(
        "--with-fgopy",
        action="store_true",
        help="额外下载 FGO-py 的 card/portrait（非开源同 License，仅作参考）",
    )
    args = parser.parse_args()

    out = _ROOT / "assets" / "templates" / "servants" / args.id
    out.mkdir(parents=True, exist_ok=True)

    if not args.atlas_only:
        fetch_wiki_status(args.name, out)
    if not args.wiki_only:
        fetch_atlas_faces(args.collection, out, prefix="face")
    if args.with_fgopy:
        fetch_fgopy_servant(args.collection, out)

    print(f"输出目录: {out}")
    print("说明: 开源参考见 assets/templates/third_party/SOURCES.md")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
