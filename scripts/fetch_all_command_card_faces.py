#!/usr/bin/env python3
"""批量拉取 FGO-py 指令卡 FACE 堆叠图并切片入库。

FGO-py ``card.png`` 是 720p 指令卡脸竖向堆叠（每片高 47px），**不是**
Atlas 128×128 菜单头，也不是站场立绘。图片资产按 FGO-py 说明并非 AGPL
（茹西教王的理想鄉 / Mooncell）。本脚本不复制其 Python 源码。

输出（每个从者目录）::

    assets/templates/servants/all/{dir}/
      card_fgopy.png              # 原堆叠图
      card_face_fgopy_{i}.png     # BGR 切片（透明合成深色底）
      card_strip_fgopy_{i}.png    # 可选：上半眼/发际横条

用法::

    # 冒烟
    python scripts/fetch_all_command_card_faces.py --collection 355 284 418 1

    # 全量
    python scripts/fetch_all_command_card_faces.py --workers 12
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Any

import cv2
import numpy as np

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

try:
    from scripts.fetch_all_servant_icons import load_servants, servant_dir_name
except ImportError:  # 直接 python scripts/xxx.py 时 scripts 不是包
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from fetch_all_servant_icons import load_servants, servant_dir_name

DEFAULT_OUT = _ROOT / "assets" / "templates" / "servants" / "all"
UA = "fgo_autoplay/1.0 (servant-icon-fetcher)"
FGOPY_CARD_URL = (
    "https://raw.githubusercontent.com/hgjazhgj/FGO-py/master/"
    "FGO-py/fgoImage/servant/{collectionNo}/card.png"
)
SLICE_PX = 47
STRIP_TOP_RATIO = 0.35
DARK_BG = 30
MIN_FILE_BYTES = 500


def _http_get(url: str, timeout: int = 40, retries: int = 2) -> bytes:
    """GET with User-Agent. Retry network / 5xx failures ``retries`` times (not 404)."""
    last: BaseException | None = None
    attempts = max(1, int(retries) + 1)
    for i in range(attempts):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                return resp.read()
        except urllib.error.HTTPError as e:
            if int(getattr(e, "code", 0) or 0) == 404:
                raise
            last = e
        except Exception as e:  # noqa: BLE001 — 网络层统一重试
            last = e
        if i + 1 < attempts:
            time.sleep(0.4 * (i + 1))
    assert last is not None
    raise last


def composite_to_bgr(im: np.ndarray, bg: int = DARK_BG) -> np.ndarray:
    """BGRA/gray → BGR，透明像素合成深色底（禁止把 alpha 当绿边）。"""
    if im is None or im.size == 0:
        return im
    if im.ndim == 3 and im.shape[2] == 4:
        bgr = im[:, :, :3].astype(np.float32)
        alpha = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
        background = np.full_like(bgr, float(bg))
        return (bgr * alpha + background * (1.0 - alpha)).astype(np.uint8)
    if im.ndim == 2:
        return cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
    if im.ndim == 3 and im.shape[2] >= 3:
        return im[:, :, :3].copy()
    return im


def _split_axis(h: int, w: int, slice_px: int) -> str:
    """Decide vertical vs horizontal split. Typical card.png is a tall stack."""
    if slice_px <= 0:
        return "vertical"
    h_exact = h >= slice_px and h % slice_px == 0
    w_exact = w >= slice_px and w % slice_px == 0
    if h_exact and (not w_exact or h >= w):
        return "vertical"
    if w_exact and (not h_exact or w > h):
        return "horizontal"
    return "vertical" if h >= w else "horizontal"


def split_card_stack(image: np.ndarray, slice_px: int = SLICE_PX) -> list[np.ndarray]:
    """将 FGO-py ``card.png`` 堆叠图切成 BGR 指令卡脸。

    355 实测 ``(188, 98, 4)``：竖向、每片高 47。按整片切，余数丢弃。
    """
    if image is None or getattr(image, "size", 0) == 0:
        return []
    bgr = composite_to_bgr(image)
    if bgr is None or bgr.size == 0:
        return []
    h, w = bgr.shape[:2]
    if slice_px <= 0:
        return [bgr]
    if h < slice_px and w < slice_px:
        return [bgr] if h >= 8 and w >= 8 else []
    axis = _split_axis(h, w, slice_px)
    out: list[np.ndarray] = []
    if axis == "vertical":
        n = h // slice_px
        for i in range(n):
            out.append(bgr[i * slice_px : (i + 1) * slice_px, :].copy())
    else:
        n = w // slice_px
        for i in range(n):
            out.append(bgr[:, i * slice_px : (i + 1) * slice_px].copy())
    return out


def crop_face_strip(face: np.ndarray, top_ratio: float = STRIP_TOP_RATIO) -> np.ndarray:
    """从上半 30–40% 裁眼/发际横条。"""
    if face is None or face.size == 0:
        return face
    h, w = face.shape[:2]
    ratio = min(0.50, max(0.25, float(top_ratio)))
    y1 = max(4, int(round(h * ratio)))
    x0 = max(0, int(w * 0.08))
    x1 = max(x0 + 4, int(w * 0.92))
    return face[0:y1, x0:x1].copy()


def decode_card_png(raw: bytes) -> np.ndarray | None:
    arr = np.frombuffer(raw, np.uint8)
    return cv2.imdecode(arr, cv2.IMREAD_UNCHANGED)


def write_slices(
    raw: bytes,
    out_dir: Path,
    *,
    with_strips: bool = True,
    slice_px: int = SLICE_PX,
) -> list[Path]:
    """保存 ``card_fgopy.png`` + ``card_face_fgopy_{i}.png``（及可选 strip）。"""
    out_dir.mkdir(parents=True, exist_ok=True)
    stack_path = out_dir / "card_fgopy.png"
    stack_path.write_bytes(raw)
    im = decode_card_png(raw)
    if im is None:
        raise ValueError("decode failed")
    faces = split_card_stack(im, slice_px=slice_px)
    saved: list[Path] = [stack_path]
    # 清掉旧切片，避免从者更新后面片残留
    for old in out_dir.glob("card_face_fgopy_*.png"):
        old.unlink(missing_ok=True)
    for old in out_dir.glob("card_strip_fgopy_*.png"):
        old.unlink(missing_ok=True)
    for i, face in enumerate(faces):
        fp = out_dir / f"card_face_fgopy_{i}.png"
        cv2.imwrite(str(fp), face)
        saved.append(fp)
        if with_strips:
            strip = crop_face_strip(face)
            if strip is not None and strip.size:
                sp = out_dir / f"card_strip_fgopy_{i}.png"
                cv2.imwrite(str(sp), strip)
                saved.append(sp)
    return saved


def count_slices(out_dir: Path) -> int:
    return len(list(out_dir.glob("card_face_fgopy_*.png")))


def _lookup_dir(out_root: Path, collection: int) -> str | None:
    lookup_path = out_root / "lookup.json"
    if not lookup_path.is_file():
        return None
    try:
        lookup = json.loads(lookup_path.read_text(encoding="utf-8"))
    except Exception:
        return None
    name = lookup.get(str(collection))
    return str(name) if name else None


def resolve_servant_dir(svt: dict[str, Any], out_root: Path) -> Path:
    col = int(svt["collectionNo"])
    name = _lookup_dir(out_root, col) or servant_dir_name(svt)
    return out_root / name


def fetch_one(
    collection: int,
    out_dir: Path,
    *,
    skip_existing: bool,
    with_strips: bool,
    retries: int = 2,
) -> dict[str, Any]:
    """下载并切片一名从者。status: ok|skip|missing|fail"""
    stack_path = out_dir / "card_fgopy.png"
    if (
        skip_existing
        and stack_path.is_file()
        and stack_path.stat().st_size >= MIN_FILE_BYTES
        and count_slices(out_dir) > 0
    ):
        return {
            "collection": collection,
            "dir": out_dir.name,
            "status": "skip",
            "slices": count_slices(out_dir),
        }

    # 本地已有堆叠但缺切片：只重切，不重复下载
    if (
        skip_existing
        and stack_path.is_file()
        and stack_path.stat().st_size >= MIN_FILE_BYTES
        and count_slices(out_dir) == 0
    ):
        try:
            write_slices(stack_path.read_bytes(), out_dir, with_strips=with_strips)
            return {
                "collection": collection,
                "dir": out_dir.name,
                "status": "ok",
                "slices": count_slices(out_dir),
                "detail": "resliced",
            }
        except Exception as e:  # noqa: BLE001
            return {
                "collection": collection,
                "dir": out_dir.name,
                "status": "fail",
                "slices": 0,
                "detail": f"reslice: {e}",
            }

    url = FGOPY_CARD_URL.format(collectionNo=collection)
    try:
        raw = _http_get(url, timeout=40, retries=retries)
    except urllib.error.HTTPError as e:
        if int(getattr(e, "code", 0) or 0) == 404:
            return {
                "collection": collection,
                "dir": out_dir.name,
                "status": "missing",
                "slices": 0,
                "detail": "404",
            }
        return {
            "collection": collection,
            "dir": out_dir.name,
            "status": "fail",
            "slices": 0,
            "detail": str(e),
        }
    except Exception as e:  # noqa: BLE001
        return {
            "collection": collection,
            "dir": out_dir.name,
            "status": "fail",
            "slices": 0,
            "detail": str(e),
        }

    if len(raw) < MIN_FILE_BYTES:
        return {
            "collection": collection,
            "dir": out_dir.name,
            "status": "fail",
            "slices": 0,
            "detail": f"too small {len(raw)}",
        }
    try:
        write_slices(raw, out_dir, with_strips=with_strips)
    except Exception as e:  # noqa: BLE001
        return {
            "collection": collection,
            "dir": out_dir.name,
            "status": "fail",
            "slices": 0,
            "detail": f"slice: {e}",
        }
    return {
        "collection": collection,
        "dir": out_dir.name,
        "status": "ok",
        "slices": count_slices(out_dir),
        "bytes": len(raw),
    }


def _scan_existing(out_root: Path) -> dict[str, dict[str, Any]]:
    servants: dict[str, dict[str, Any]] = {}
    if not out_root.is_dir():
        return servants
    for d in sorted(out_root.iterdir()):
        if not d.is_dir():
            continue
        n = count_slices(d)
        stack = d / "card_fgopy.png"
        if n <= 0 and not stack.is_file():
            continue
        col = None
        meta_path = d / "meta.json"
        if meta_path.is_file():
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
                col = meta.get("collectionNo")
            except Exception:
                col = None
        if col is None:
            stem = d.name.split("_", 1)[0]
            if stem.isdigit():
                col = int(stem)
        if col is None:
            continue
        servants[str(int(col))] = {
            "dir": d.name,
            "slices": n,
            "status": "ok" if n > 0 else "missing",
        }
    return servants


def write_manifest(
    out_root: Path,
    results: list[dict[str, Any]],
    *,
    merge: bool,
) -> Path:
    path = out_root / "card_faces.json"
    servants: dict[str, dict[str, Any]] = {}
    missing: list[int] = []
    failed: list[dict[str, Any]] = []
    if merge and path.is_file():
        try:
            old = json.loads(path.read_text(encoding="utf-8"))
            servants.update(old.get("servants") or {})
            missing = [int(x) for x in (old.get("missing") or [])]
            failed = list(old.get("failed") or [])
        except Exception:
            servants = {}
            missing = []
            failed = []

    missing_set = set(missing)
    failed_by_col = {
        int(x.get("collection")): x for x in failed if x.get("collection") is not None
    }

    for r in results:
        col = int(r["collection"])
        key = str(col)
        status = r.get("status") or "fail"
        entry = {
            "dir": r.get("dir") or "",
            "slices": int(r.get("slices") or 0),
            "status": "ok" if status in ("ok", "skip") else status,
        }
        if r.get("detail"):
            entry["detail"] = r["detail"]
        servants[key] = entry
        if status == "missing":
            missing_set.add(col)
            failed_by_col.pop(col, None)
        elif status == "fail":
            failed_by_col[col] = {"collection": col, "detail": r.get("detail") or ""}
            missing_set.discard(col)
        else:
            missing_set.discard(col)
            failed_by_col.pop(col, None)

    ok_n = sum(1 for v in servants.values() if v.get("status") == "ok" and int(v.get("slices") or 0) > 0)
    missing_list = sorted(missing_set)
    failed_list = [failed_by_col[k] for k in sorted(failed_by_col)]
    payload = {
        "count": len(servants),
        "ok": ok_n,
        "missing": missing_list,
        "failed": failed_list,
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "slice_px": SLICE_PX,
        "source": FGOPY_CARD_URL,
        "servants": {k: servants[k] for k in sorted(servants, key=lambda x: int(x))},
    }
    path.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    return path


def update_all_readme(out_root: Path) -> None:
    """在 Atlas README 上追加指令卡 FACE 说明，不丢掉原 Atlas 段。"""
    path = out_root / "README.md"
    extra = f"""
## 指令卡 FACE（FGO-py card.png 切片）

来源: [FGO-py](https://github.com/hgjazhgj/FGO-py) `fgoImage/servant/{{collectionNo}}/card.png`

- 图片资产按上游说明**不是** AGPL（茹西教王的理想鄉 / Mooncell 素材）。
- **不要**把本目录的 `face_asc*.png`（Atlas 128×128 菜单头）当指令卡 FACE。
- 堆叠图: `card_fgopy.png`（720p，通常竖向每片高 {SLICE_PX}px）
- 切片: `card_face_fgopy_{{i}}.png`（BGR，透明合成深色底）
- 眼/发际: `card_strip_fgopy_{{i}}.png`（上半约 35%）
- 清单: `card_faces.json`（ok / missing / 每人切片数）

重新拉取::

```bash
python scripts/fetch_all_command_card_faces.py --collection 355 284 418 1
python scripts/fetch_all_command_card_faces.py --workers 12
```
"""
    existing = path.read_text(encoding="utf-8") if path.is_file() else ""
    marker = "## 指令卡 FACE"
    if marker in existing:
        head = existing.split(marker, 1)[0].rstrip()
        path.write_text(head + "\n" + extra, encoding="utf-8")
        return
    if not existing.strip():
        existing = """# 从者 Face 图标库

来源: [Atlas Academy](https://atlasacademy.io) `static.atlasacademy.io/{region}/Faces/`

- 命名: `{collectionNo:03d}_{className}/face_asc{0-3}.png`
- 查询: `lookup.json` 为 collectionNo → 目录名

重新拉取 Atlas 菜单头::

```bash
python scripts/fetch_all_servant_icons.py --workers 16
```
"""
    path.write_text(existing.rstrip() + "\n" + extra, encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description="批量拉取 FGO-py 指令卡 FACE 并切片")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help=f"输出目录（默认 {DEFAULT_OUT}）")
    parser.add_argument("--region", default="JP", choices=("JP", "CN", "NA", "KR", "TW"))
    parser.add_argument("--workers", type=int, default=12)
    parser.add_argument(
        "--collection",
        type=int,
        nargs="*",
        help="只处理指定 collectionNo，如 --collection 355 284 418 1",
    )
    parser.add_argument("--force", action="store_true", help="覆盖已存在的 card_fgopy / 切片")
    parser.add_argument("--no-strips", action="store_true", help="不生成 card_strip_fgopy_*")
    parser.add_argument(
        "--index-only",
        action="store_true",
        help="只扫描已有切片重建 card_faces.json",
    )
    parser.add_argument("--limit", type=int, default=0, help="调试：最多 N 名（0=全部）")
    args = parser.parse_args()
    out_root: Path = args.out
    out_root.mkdir(parents=True, exist_ok=True)

    if args.index_only:
        scanned = _scan_existing(out_root)
        results = [
            {
                "collection": int(k),
                "dir": v.get("dir"),
                "status": v.get("status"),
                "slices": v.get("slices"),
            }
            for k, v in scanned.items()
        ]
        path = write_manifest(out_root, results, merge=False)
        update_all_readme(out_root)
        print(f"索引已写: {path}  ok={sum(1 for r in results if r['status']=='ok')}")
        return 0

    servants = load_servants(args.region)
    if args.collection:
        want = {int(c) for c in args.collection}
        servants = [s for s in servants if int(s.get("collectionNo") or 0) in want]
        extra = want - {int(s.get("collectionNo") or 0) for s in servants}
        for col in sorted(extra):
            servants.append({"collectionNo": col, "className": "unknown", "id": 0})
        print(f"按 collection 过滤后: {len(servants)} {sorted(want)}")
    if args.limit and args.limit > 0:
        servants = servants[: args.limit]
        print(f"limit={args.limit}")

    tasks: list[tuple[int, Path]] = []
    for svt in servants:
        col = int(svt["collectionNo"])
        sdir = resolve_servant_dir(svt, out_root)
        sdir.mkdir(parents=True, exist_ok=True)
        tasks.append((col, sdir))

    print(f"下载任务: {len(tasks)} 名从者, workers={args.workers}")
    skip_existing = not args.force
    with_strips = not args.no_strips
    t0 = time.time()
    results: list[dict[str, Any]] = []
    ok = skip = missing = fail = 0

    with ThreadPoolExecutor(max_workers=max(1, args.workers)) as ex:
        futs = {
            ex.submit(
                fetch_one,
                col,
                sdir,
                skip_existing=skip_existing,
                with_strips=with_strips,
                retries=2,
            ): col
            for col, sdir in tasks
        }
        done_n = 0
        total = len(futs)
        for fut in as_completed(futs):
            done_n += 1
            try:
                rec = fut.result()
            except Exception as e:  # noqa: BLE001
                rec = {
                    "collection": futs[fut],
                    "dir": "",
                    "status": "fail",
                    "slices": 0,
                    "detail": str(e),
                }
            results.append(rec)
            st = rec.get("status")
            if st == "ok":
                ok += 1
            elif st == "skip":
                skip += 1
            elif st == "missing":
                missing += 1
            else:
                fail += 1
            if done_n % 25 == 0 or done_n == total:
                elapsed = time.time() - t0
                print(
                    f"  进度 {done_n}/{total}  ok={ok} skip={skip} "
                    f"missing={missing} fail={fail}  {elapsed:.1f}s",
                    flush=True,
                )

    manifest = write_manifest(out_root, results, merge=bool(args.collection))
    update_all_readme(out_root)
    elapsed = time.time() - t0
    print(
        f"完成: ok={ok} skip={skip} missing={missing} fail={fail}  用时 {elapsed:.1f}s\n"
        f"目录: {out_root}\n"
        f"清单: {manifest}"
    )
    missing_cols = sorted(int(r["collection"]) for r in results if r.get("status") == "missing")
    if missing_cols:
        preview = missing_cols[:30]
        more = "" if len(missing_cols) <= 30 else f" ... +{len(missing_cols) - 30}"
        print(f"404 missing ({len(missing_cols)}): {preview}{more}")
    if fail:
        print("失败样例:")
        for r in results:
            if r.get("status") == "fail":
                print(f"  {r.get('collection')}: {r.get('detail')}")
    return 0 if fail == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
