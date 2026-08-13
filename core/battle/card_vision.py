"""指令卡视觉：选卡阶段 **face/strip** 聚类 + 助战角标。

主路径不是 Atlas 小头像，也不是技能阶段站场半身像：
1. 裁每张指令卡的 command-card FACE 与眼部 strip
2. face/strip 两两相似度 → 完全链接聚类
3. 「+助战」角标簇进 is_support 槽；其余簇对**本场指令卡 face 样本**
4. 低置信 → ``servant_slot=None``（禁止 ``card_art_weak`` 塞槽）

不写死 collection；归属正确后由 sim 动态搜索。
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Sequence

import cv2
import numpy as np

from core.utils.config import get_project_root
from core.utils.logger import get_logger

logger = get_logger("battle.card_vision")

# 逻辑 1920×1080 指令卡 ROI（实机选卡帧标定：等距 5 卡）
# 注意：点击坐标仍用 NavigationActions.card_clicks；此处专供立绘裁切
DEFAULT_CARD_ROIS: list[tuple[int, int, int, int]] = [
    (150, 620, 240, 300),
    (500, 620, 240, 300),
    (850, 620, 240, 300),
    (1200, 620, 240, 300),
    (1550, 620, 240, 300),
]

# 技能阶段站场**立绘**（半身角色画，非 Atlas 小头像）— 仅弱先验，不用于主归属
DEFAULT_SKILL_PORTRAIT_ROIS: list[tuple[int, int, int, int]] = [
    (50, 500, 380, 400),
    (500, 500, 380, 400),
    (950, 500, 380, 400),
]

# 1920 指令卡 FACE / strip / B·A·Q 徽标（FGO-py 1280 盒 ×1.5）
DEFAULT_CARD_FACE_ROIS: list[tuple[int, int, int, int]] = [
    (114 + 386 * i, 646, 162, 100) for i in range(5)
]
DEFAULT_CARD_STRIP_ROIS: list[tuple[int, int, int, int]] = [
    (170 + 386 * i, 690, 46, 18) for i in range(5)
]
DEFAULT_CARD_ICON_ROIS: list[tuple[int, int, int, int]] = [
    (120 + 386 * i, 806, 76, 66) for i in range(5)
]

SUPPORT_BADGE_PATH = "assets/templates/battle/support_badge.png"
# 角标 TM：硬阈值高置信；软阈值需配合黄金字占比，避免金框/色带假阳
SUPPORT_TM_THRESHOLD = 0.65
SUPPORT_TM_SOFT = 0.58
# 低于此 conf 一律不当助战（曾用 0.30 导致全手牌假阳）
SUPPORT_CONF_MIN = 0.40
# face/strip 完全链接聚类阈值
SAME_SERVANT_SIM = 0.52
# 结构 TM 最低要求（抑制纯色相近误并）
SAME_SERVANT_TM_MIN = 0.28
# 簇 → 槽：低于此 CCOEFF 视为 unknown（禁止弱匹配塞槽）
FACE_ASSIGN_MIN = 0.45
# 退化解：过场/假手牌时卡间 face 几乎相同
DEGENERATE_PAIRWISE_MEAN = 0.85
# 写入 face/strip 样本的最低 conf
CARD_ART_SAMPLE_MIN_CONF = 0.40
CARD_FACE_SAMPLE_MIN_CONF = 0.40

# 前排常用三人：指令卡 FACE/strip（实机裁切），不是 Atlas 菜单头。
# card_face_* / card_strip_* 当作本场样本（FACE_ASSIGN_MIN）。
# 其余（助战列表头等）仍走 prior_faces，须 ≥0.70。
# 这不是唯一来源：任意 collection 还会扫 dedicated + all/ 的 card_face*。
_OPTIONAL_FACE_PRIORS: dict[int, tuple[str, ...]] = {
    418: (
        "assets/templates/servants/ciel_418_moonCancer/card_face_04_c0.png",
        "assets/templates/servants/ciel_418_moonCancer/card_strip_04_c0.png",
        "assets/templates/servants/ciel_418_moonCancer/card_face_t10_c1.png",
        "assets/templates/servants/ciel_418_moonCancer/card_strip_t10_c1.png",
        "assets/templates/servants/ciel_418_moonCancer/card_face_loop_c2.png",
        "assets/templates/servants/ciel_418_moonCancer/card_strip_loop_c2.png",
    ),
    284: (
        "assets/templates/servants/castoria_284_caster/card_face_loop_c0.png",
        "assets/templates/servants/castoria_284_caster/card_strip_loop_c0.png",
        "assets/templates/servants/castoria_284_caster/card_face_loop_c4.png",
        "assets/templates/servants/castoria_284_caster/card_strip_loop_c4.png",
    ),
    355: (
        "assets/templates/servants/ibuki_douji_berserker/card_face_t10_c0.png",
        "assets/templates/servants/ibuki_douji_berserker/card_strip_t10_c0.png",
        "assets/templates/servants/ibuki_douji_berserker/card_face_04_c1.png",
        "assets/templates/servants/ibuki_douji_berserker/card_strip_04_c1.png",
        "assets/templates/servants/ibuki_douji_berserker/card_face_loop_c3.png",
        "assets/templates/servants/ibuki_douji_berserker/card_strip_loop_c3.png",
        "assets/templates/servants/ibuki_douji_berserker/face_fga_style_strip.png",
    ),
}

# live + fgopy 合计，先 live 后 fgopy；不要一次塞几十片
_FACE_SAMPLE_CAP = 8
_STRIP_SAMPLE_CAP = 8

# 实机 dedicated 目录（目录名不一定含 collectionNo）
_DEDICATED_SERVANT_DIRS: dict[int, tuple[str, ...]] = {
    418: ("ciel_418_moonCancer",),
    284: ("castoria_284_caster",),
    355: ("ibuki_douji_berserker",),
}

_lookup_cache: dict[str, str] | None = None


def _servant_lookup() -> dict[str, str]:
    global _lookup_cache
    if _lookup_cache is not None:
        return _lookup_cache
    path = get_project_root() / "assets" / "templates" / "servants" / "all" / "lookup.json"
    data: dict[str, str] = {}
    if path.is_file():
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(raw, dict):
                data = {str(k): str(v) for k, v in raw.items()}
        except Exception:
            data = {}
    _lookup_cache = data
    return data


def _dir_matches_collection(name: str, collection: int) -> bool:
    """``002_saber`` / ``ciel_418_moonCancer``；不会把 2 误匹配到 284。"""
    return re.search(rf"(?:^|_)0*{int(collection)}(?:_|$)", name) is not None


def _dedicated_template_dirs(root: Path, collection: int) -> list[Path]:
    servants = root / "assets" / "templates" / "servants"
    out: list[Path] = []
    seen: set[Path] = set()

    def _add(d: Path) -> None:
        try:
            key = d.resolve()
        except OSError:
            key = d
        if key in seen or not d.is_dir():
            return
        seen.add(key)
        out.append(d)

    for rel in _OPTIONAL_FACE_PRIORS.get(int(collection), ()):
        _add((root / rel).parent)
    for name in _DEDICATED_SERVANT_DIRS.get(int(collection), ()):
        _add(servants / name)
    if servants.is_dir():
        for d in servants.iterdir():
            if not d.is_dir() or d.name == "all":
                continue
            if _dir_matches_collection(d.name, collection):
                _add(d)
    return out


def _all_template_dirs(root: Path, collection: int) -> list[Path]:
    all_root = root / "assets" / "templates" / "servants" / "all"
    out: list[Path] = []
    seen: set[Path] = set()

    def _add(d: Path) -> None:
        try:
            key = d.resolve()
        except OSError:
            key = d
        if key in seen or not d.is_dir():
            return
        seen.add(key)
        out.append(d)

    name = _servant_lookup().get(str(int(collection)))
    if name:
        _add(all_root / name)
    if not out:
        for d in sorted(all_root.glob(f"{int(collection):03d}_*")):
            _add(d)
    return out


def _read_template_bgr(path: Path) -> np.ndarray | None:
    if not path.is_file():
        return None
    im = cv2.imread(str(path), cv2.IMREAD_COLOR)
    if im is None or not im.size:
        return None
    return im


@dataclass
class FrontlineRef:
    slot: int
    collection: int | None = None
    name: str = ""
    class_name: str = ""
    is_support: bool = False
    # 技能阶段站场立绘（大图）— 仅弱先验，主路径不用
    portrait_bgr: np.ndarray | None = None
    # 旧字段：大立绘样本（兼容）；主路径改用 face/strip
    card_art_samples: list[np.ndarray] = field(default_factory=list)
    # 本场从指令卡缓存的 FACE / strip
    face_samples: list[np.ndarray] = field(default_factory=list)
    strip_samples: list[np.ndarray] = field(default_factory=list)
    # 可选离线先验（如伊吹 fga-style strip），不得当唯一依据
    prior_faces: list[np.ndarray] = field(default_factory=list)


@dataclass
class IdentifiedCard:
    index: int
    color: str = "unknown"
    color_conf: float = 0.0
    servant_slot: int | None = None
    collection: int | None = None
    is_support: bool = False
    art_conf: float = 0.0  # 立绘匹配置信度
    support_conf: float = 0.0
    cluster_id: int = -1
    reason: str = ""
    art_crop: np.ndarray | None = field(default=None, repr=False)

    # 兼容旧字段名
    @property
    def face_conf(self) -> float:
        return self.art_conf

    @property
    def face_crop(self) -> np.ndarray | None:
        return self.art_crop


def _to_gray(im: np.ndarray) -> np.ndarray:
    if im.ndim == 2:
        return im
    return cv2.cvtColor(im, cv2.COLOR_BGR2GRAY)


def _crop(image: np.ndarray, roi: tuple[int, int, int, int]) -> np.ndarray | None:
    if image is None or image.size == 0:
        return None
    x, y, w, h = [int(v) for v in roi]
    ih, iw = image.shape[:2]
    x0, y0 = max(0, x), max(0, y)
    x1, y1 = min(iw, x + w), min(ih, y + h)
    if x1 <= x0 or y1 <= y0:
        return None
    return image[y0:y1, x0:x1].copy()


def _multi_scale_tm(
    scene: np.ndarray,
    tmpl: np.ndarray,
    scales: Sequence[float] | None = None,
) -> float:
    if scene is None or tmpl is None or scene.size == 0 or tmpl.size == 0:
        return -1.0
    g = _to_gray(scene)
    t0 = _to_gray(tmpl)
    best = -1.0
    scale_list = list(scales) if scales is not None else list(np.linspace(0.35, 1.35, 14))
    for sc in scale_list:
        tw = max(10, int(t0.shape[1] * sc))
        th = max(10, int(t0.shape[0] * sc))
        if th >= g.shape[0] or tw >= g.shape[1]:
            continue
        t = cv2.resize(t0, (tw, th), interpolation=cv2.INTER_AREA)
        try:
            res = cv2.matchTemplate(g, t, cv2.TM_CCOEFF_NORMED)
            best = max(best, float(res.max()))
        except cv2.error:
            continue
    return best


def _hist_score(a: np.ndarray, b: np.ndarray) -> float:
    if a is None or b is None or a.size == 0 or b.size == 0:
        return -1.0
    ha = cv2.cvtColor(a, cv2.COLOR_BGR2HSV) if a.ndim == 3 else a
    hb = cv2.cvtColor(b, cv2.COLOR_BGR2HSV) if b.ndim == 3 else b
    if ha.ndim == 2:
        h1 = cv2.calcHist([ha], [0], None, [32], [0, 256])
        h2 = cv2.calcHist([hb], [0], None, [32], [0, 256])
    else:
        h1 = cv2.calcHist([ha], [0, 1], None, [18, 20], [0, 180, 0, 256])
        h2 = cv2.calcHist([hb], [0, 1], None, [18, 20], [0, 180, 0, 256])
    cv2.normalize(h1, h1)
    cv2.normalize(h2, h2)
    return float(cv2.compareHist(h1, h2, cv2.HISTCMP_CORREL))


def _ncc_sim(a: np.ndarray | None, b: np.ndarray | None) -> float:
    """同尺度附近的 TM_CCOEFF_NORMED（0~1，失败为 -1）。"""
    if a is None or b is None or a.size == 0 or b.size == 0:
        return -1.0
    ga, gb = _to_gray(a), _to_gray(b)
    if ga.size == 0 or gb.size == 0:
        return -1.0
    # 让较小的当模板
    if ga.shape[0] * ga.shape[1] < gb.shape[0] * gb.shape[1]:
        tmpl, scene = ga, gb
    else:
        tmpl, scene = gb, ga
    th, tw = tmpl.shape[:2]
    sh, sw = scene.shape[:2]
    if th < 4 or tw < 4:
        return -1.0
    if th > sh or tw > sw:
        sc = min(sh / max(1, th), sw / max(1, tw))
        if sc <= 0:
            return -1.0
        nw, nh = max(4, int(tw * sc)), max(4, int(th * sc))
        tmpl = cv2.resize(tmpl, (nw, nh), interpolation=cv2.INTER_AREA)
        th, tw = tmpl.shape[:2]
        if th > sh or tw > sw:
            return -1.0
    # 同尺寸时垫一圈，避免 matchTemplate 退化为单点且对 1px 错位过敏
    if th == sh and tw == sw:
        scene = cv2.copyMakeBorder(scene, 2, 2, 2, 2, cv2.BORDER_REPLICATE)
    try:
        res = cv2.matchTemplate(scene, tmpl, cv2.TM_CCOEFF_NORMED)
        val = float(res.max())
    except cv2.error:
        return -1.0
    if val != val:  # NaN
        return -1.0
    return val


def face_strip_similarity(
    face_a: np.ndarray | None,
    face_b: np.ndarray | None,
    strip_a: np.ndarray | None = None,
    strip_b: np.ndarray | None = None,
) -> float:
    """指令卡 face + strip 综合相似度（越高越像同一从者）。"""
    fs = _ncc_sim(face_a, face_b)
    ss = _ncc_sim(strip_a, strip_b)
    if fs < 0 and ss < 0:
        return -1.0
    if ss < 0:
        return max(0.0, fs)
    if fs < 0:
        return max(0.0, ss)
    return 0.55 * max(0.0, fs) + 0.45 * max(0.0, ss)


def pairwise_face_strip_matrix(
    faces: Sequence[np.ndarray | None],
    strips: Sequence[np.ndarray | None] | None = None,
) -> np.ndarray:
    """n×n face/strip 相似度矩阵。"""
    n = len(faces)
    strips = list(strips) if strips is not None else [None] * n
    while len(strips) < n:
        strips.append(None)
    sim = np.zeros((n, n), dtype=np.float32)
    for i in range(n):
        sim[i, i] = 1.0
        for j in range(i + 1, n):
            s = face_strip_similarity(faces[i], faces[j], strips[i], strips[j])
            sim[i, j] = sim[j, i] = float(max(0.0, s))
    return sim


def art_similarity(a: np.ndarray, b: np.ndarray) -> float:
    """两张指令卡立绘 / 站场立绘之间的综合相似度 [约 -0.2, 1]。

    以结构 TM 为主、色相为辅；避免「都是蓝发」被 hist 误并。
    """
    if a is None or b is None or a.size == 0 or b.size == 0:
        return -1.0

    def _norm(im: np.ndarray) -> np.ndarray:
        h, w = im.shape[:2]
        sc = 140.0 / max(h, w)
        if sc != 1.0:
            im = cv2.resize(
                im,
                (max(48, int(w * sc)), max(48, int(h * sc))),
                interpolation=cv2.INTER_AREA if sc < 1 else cv2.INTER_LINEAR,
            )
        return im

    aa, bb = _norm(a), _norm(b)
    tm_ab = _multi_scale_tm(aa, bb, scales=np.linspace(0.5, 1.1, 9))
    tm_ba = _multi_scale_tm(bb, aa, scales=np.linspace(0.5, 1.1, 9))
    tm = max(tm_ab, tm_ba)
    hs = _hist_score(aa, bb)
    # 结构不够像时压低总分（防纯颜色误并）
    if tm < SAME_SERVANT_TM_MIN:
        return 0.25 * max(0.0, tm) + 0.15 * max(0.0, hs)
    return 0.70 * max(0.0, tm) + 0.30 * max(0.0, hs)


def pairwise_art_matrix(arts: Sequence[np.ndarray | None]) -> np.ndarray:
    """Build n×n art-similarity matrix for card art crops."""
    n = len(arts)
    sim = np.zeros((n, n), dtype=np.float32)
    for i in range(n):
        sim[i, i] = 1.0
        for j in range(i + 1, n):
            if arts[i] is not None and arts[j] is not None:
                sim[i, j] = sim[j, i] = art_similarity(arts[i], arts[j])
    return sim


def is_degenerate_pairwise(
    sim: np.ndarray,
    *,
    mean_thr: float = DEGENERATE_PAIRWISE_MEAN,
    colors: Sequence[str] | None = None,
) -> bool:
    """True when hand arts look cloned (transition/FX) — do not click or sample.

    Degenerate if mean off-diagonal similarity > thr, or all same color with
    very high pairwise and low diversity.
    """
    n = int(sim.shape[0]) if sim is not None and sim.size else 0
    if n < 2:
        return False
    offs: list[float] = []
    for i in range(n):
        for j in range(i + 1, n):
            offs.append(float(sim[i, j]))
    if not offs:
        return False
    mean_off = float(np.mean(offs))
    if mean_off >= mean_thr:
        return True
    # 全同色 + 高相似：过场假手牌常见（全 arts 且 pairwise ~0.9）
    if colors is not None and len(colors) >= n:
        cols = [str(c).lower() for c in list(colors)[:n]]
        known = [c for c in cols if c and c != "unknown"]
        if known and len(set(known)) == 1 and mean_off >= 0.80:
            return True
    # 极低方差（几乎全 1.0）
    if float(np.std(offs)) < 0.03 and mean_off >= 0.78:
        return True
    return False


def _cluster_by_complete_link(
    sim: np.ndarray,
    *,
    thr: float,
    force_same: Sequence[Sequence[int]] | None = None,
) -> list[int]:
    """完全链接聚类：簇合并条件 = 簇间**最小**两两相似度 ≥ thr。

    force_same: 预先必须同簇的下标组（如所有助战卡）。
    """
    n = sim.shape[0]
    parent = list(range(n))

    def find(x: int) -> int:
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    def union(a: int, b: int) -> None:
        ra, rb = find(a), find(b)
        if ra != rb:
            parent[rb] = ra

    if force_same:
        for group in force_same:
            g = [i for i in group if 0 <= i < n]
            for i in g[1:]:
                union(g[0], i)

    # 按相似度从高到低尝试合并
    pairs: list[tuple[float, int, int]] = []
    for i in range(n):
        for j in range(i + 1, n):
            pairs.append((float(sim[i, j]), i, j))
    pairs.sort(reverse=True)

    def min_link(ci: int, cj: int) -> float:
        members_i = [k for k in range(n) if find(k) == ci]
        members_j = [k for k in range(n) if find(k) == cj]
        return min(float(sim[a, b]) for a in members_i for b in members_j)

    for s, i, j in pairs:
        if s < thr:
            break
        ri, rj = find(i), find(j)
        if ri == rj:
            continue
        if min_link(ri, rj) >= thr:
            union(i, j)

    # 压缩编号
    roots = {}
    out = [-1] * n
    cid = 0
    for i in range(n):
        r = find(i)
        if r not in roots:
            roots[r] = cid
            cid += 1
        out[i] = roots[r]
    return out


class CommandCardVision:
    """选卡阶段指令卡立绘识别 + 助战区分。"""

    def __init__(
        self,
        *,
        card_rois: list[tuple[int, int, int, int]] | None = None,
        skill_portrait_rois: list[tuple[int, int, int, int]] | None = None,
        support_badge_path: str | Path | None = None,
        capture_dir: str | Path | None = None,
    ) -> None:
        self.card_rois = list(card_rois or DEFAULT_CARD_ROIS)
        self.skill_portrait_rois = list(skill_portrait_rois or DEFAULT_SKILL_PORTRAIT_ROIS)
        bp = Path(support_badge_path or (get_project_root() / SUPPORT_BADGE_PATH))
        self._support_tmpl: np.ndarray | None = None
        if bp.is_file():
            self._support_tmpl = cv2.imread(str(bp), cv2.IMREAD_COLOR)
        self.capture_dir = Path(capture_dir) if capture_dir else None
        self.refs: list[FrontlineRef] = []

    # ------------------------------------------------------------------ meta
    def set_frontline_meta(self, members: Sequence[dict[str, Any] | Any]) -> None:
        self.refs = []
        for i, m in enumerate(list(members)[:3]):
            if m is None:
                continue
            if isinstance(m, dict):
                coll = m.get("collection") or m.get("collectionNo") or m.get("collection_no")
                coll_i = int(coll) if coll is not None else None
                is_sup = bool(
                    m.get("is_support") or m.get("support") or m.get("isSupport") or m.get("friend")
                )
                name = str(m.get("name") or "")
                cls = str(m.get("className") or m.get("class") or m.get("class_name") or "")
                slot = i
            else:
                coll_i = getattr(m, "collection", None) or getattr(m, "collection_no", None)
                is_sup = bool(getattr(m, "is_support", False))
                name = str(getattr(m, "name", "") or "")
                cls = str(getattr(m, "class_name", "") or "")
                slot = int(getattr(m, "slot", i))
            ref = FrontlineRef(
                slot=slot,
                collection=int(coll_i) if coll_i is not None else None,
                name=name,
                class_name=cls,
                is_support=is_sup,
            )
            self._load_optional_priors(ref)
            self.refs.append(ref)
        logger.debug(
            "card_vision refs={}",
            [(r.slot, r.collection, r.is_support, len(r.prior_faces)) for r in self.refs],
        )

    def _load_optional_priors(self, ref: FrontlineRef) -> None:
        """加载 collection 模板：card_face/strip 进本场样本，其余进弱先验。

        顺序：实机 live 裁切 → dedicated 目录 → all/ 的 FGO-py 切片。
        禁止把 Atlas ``face_asc*`` / 堆叠 ``card_fgopy`` 放进 face_samples。
        """
        if ref.collection is None:
            return
        col = int(ref.collection)
        root = get_project_root()
        seen: set[Path] = set()
        faces_left = _FACE_SAMPLE_CAP
        strips_left = _STRIP_SAMPLE_CAP

        def _consume(path: Path, *, allow_prior: bool) -> None:
            nonlocal faces_left, strips_left
            try:
                key = path.resolve()
            except OSError:
                key = path
            if key in seen:
                return
            name = path.name.lower()
            # Atlas 菜单头 / 堆叠原图永远不当指令卡 FACE
            if name.startswith("face_asc") or name.startswith("card_fgopy"):
                return
            if name.startswith("card_face"):
                if faces_left <= 0:
                    return
                im = _read_template_bgr(path)
                if im is None:
                    return
                seen.add(key)
                ref.face_samples.append(im)
                faces_left -= 1
                return
            if name.startswith("card_strip"):
                if strips_left <= 0:
                    return
                im = _read_template_bgr(path)
                if im is None:
                    return
                seen.add(key)
                ref.strip_samples.append(im)
                strips_left -= 1
                return
            if not allow_prior:
                return
            # face_fga_style_strip 等弱先验；Atlas/status 仍排除
            if name.startswith(("face_ber", "status", "face_support", "face_costume")):
                return
            im = _read_template_bgr(path)
            if im is None:
                return
            seen.add(key)
            ref.prior_faces.append(im)

        for rel in _OPTIONAL_FACE_PRIORS.get(col, ()):
            _consume(root / rel, allow_prior=True)

        for d in _dedicated_template_dirs(root, col):
            for p in sorted(d.glob("card_face*.png")):
                _consume(p, allow_prior=False)
            for p in sorted(d.glob("card_strip*.png")):
                _consume(p, allow_prior=False)
            for p in sorted(d.glob("face_fga*.png")):
                _consume(p, allow_prior=True)

        for d in _all_template_dirs(root, col):
            for p in sorted(d.glob("card_face*.png")):
                _consume(p, allow_prior=False)
            for p in sorted(d.glob("card_strip*.png")):
                _consume(p, allow_prior=False)

    def capture_frontline_refs(self, image: np.ndarray, *, skill_phase: bool = True) -> int:
        """技能阶段抓取站场**立绘**（不是小头像），作后续指令卡立绘对照。"""
        if image is None or image.size == 0:
            return 0
        n = 0
        for i, roi in enumerate(self.skill_portrait_rois[:3]):
            crop = _crop(image, roi)
            if crop is None:
                continue
            while len(self.refs) <= i:
                self.refs.append(FrontlineRef(slot=len(self.refs)))
            self.refs[i].portrait_bgr = crop
            self.refs[i].slot = i
            n += 1
            if self.capture_dir:
                self.capture_dir.mkdir(parents=True, exist_ok=True)
                cv2.imwrite(str(self.capture_dir / f"slot{i}_portrait.png"), crop)
        logger.info("captured skill-phase portraits: {}", n)
        return n

    # ------------------------------------------------------------------ crops
    def crop_card_art(self, image: np.ndarray, card_index: int) -> np.ndarray | None:
        """旧：裁指令卡大立绘区。主路径请用 :meth:`crop_card_face`。"""
        if card_index < 0 or card_index >= len(self.card_rois):
            return None
        x, y, w, h = self.card_rois[card_index]
        # 上 12%–62% 高、左右内收，避开色字与底框
        roi = (
            x + int(w * 0.10),
            y + int(h * 0.10),
            max(40, int(w * 0.80)),
            max(40, int(h * 0.52)),
        )
        return _crop(image, roi)

    def crop_card_face(self, image: np.ndarray, card_index: int) -> np.ndarray | None:
        """裁指令卡 FACE（1920: ``(114+386*i, 646, 162, 100)``），不是大立绘。"""
        if card_index < 0 or card_index >= 5:
            return None
        return _crop(image, DEFAULT_CARD_FACE_ROIS[card_index])

    def crop_card_strip(self, image: np.ndarray, card_index: int) -> np.ndarray | None:
        """裁指令卡眼部/发际 strip（1920: ``(170+386*i, 690, 46, 18)``）。"""
        if card_index < 0 or card_index >= 5:
            return None
        return _crop(image, DEFAULT_CARD_STRIP_ROIS[card_index])

    def crop_card_icon(self, image: np.ndarray, card_index: int) -> np.ndarray | None:
        """裁 B/A/Q 徽标盒（1920: ``(120+386*i, 806, 76, 66)``）。"""
        if card_index < 0 or card_index >= 5:
            return None
        return _crop(image, DEFAULT_CARD_ICON_ROIS[card_index])

    def detect_support(self, image: np.ndarray, card_index: int) -> tuple[bool, float]:
        """Detect the small 「+助战」 badge on a command card (high recall).

        Multi-ROI + multi-scale TM + yellow/gold mask. Reject conf < SUPPORT_CONF_MIN.
        """
        if card_index < 0 or card_index >= len(self.card_rois):
            return False, 0.0
        x, y, w, h = self.card_rois[card_index]
        # 角标多在卡面上半中右；多 ROI 提高召回
        zones: list[np.ndarray] = []
        for zr in (
            (x + int(w * 0.25), y, int(w * 0.75), int(h * 0.32)),
            (x + int(w * 0.35), y, int(w * 0.65), int(h * 0.28)),
            (x + int(w * 0.20), y + int(h * 0.02), int(w * 0.70), int(h * 0.38)),
        ):
            z = _crop(image, zr)
            if z is not None and z.size:
                zones.append(z)
        if not zones:
            return False, 0.0

        conf = 0.0
        y_ratio = 0.0
        scales = np.linspace(0.45, 1.55, 23)
        for zone in zones:
            if self._support_tmpl is not None:
                conf = max(
                    conf,
                    _multi_scale_tm(zone, self._support_tmpl, scales=scales),
                )
            hsv = cv2.cvtColor(zone, cv2.COLOR_BGR2HSV)
            # 金色「+助战」字：黄+浅金
            yellow = cv2.inRange(hsv, (12, 90, 150), (42, 255, 255))
            gold = cv2.inRange(hsv, (8, 60, 140), (35, 255, 255))
            mask = cv2.bitwise_or(yellow, gold)
            y_ratio = max(y_ratio, float(mask.mean()) / 255.0)

        conf_f = float(conf)
        # 必须以模板匹配为主；纯黄金占比过高会把普通金框卡全标成助战
        if conf_f < SUPPORT_CONF_MIN:
            return False, conf_f
        if conf_f >= SUPPORT_TM_THRESHOLD and y_ratio >= 0.01:
            return True, conf_f
        # 软通过：模板尚可 + 角标区确有金黄字
        if conf_f >= SUPPORT_TM_SOFT and y_ratio >= 0.04:
            return True, conf_f
        return False, conf_f

    def iter_face_samples(self) -> list[tuple[int, np.ndarray]]:
        """本场已缓存的 (slot, face) 样本。"""
        out: list[tuple[int, np.ndarray]] = []
        for r in self.refs:
            for face in r.face_samples:
                if face is not None and face.size:
                    out.append((int(r.slot), face))
        return out

    def _best_ref_score(
        self,
        face: np.ndarray | None,
        strip: np.ndarray | None,
        ref: FrontlineRef,
    ) -> float:
        """该卡 face/strip 对某一前排槽样本的最佳分。站场立绘不用作主分。

        离线先验不得单独过 FACE_ASSIGN_MIN（除非 ≥0.70），避免蓝发互串。
        """
        live = -1.0
        for samp in ref.face_samples:
            live = max(live, _ncc_sim(face, samp))
        for samp in ref.strip_samples:
            live = max(live, _ncc_sim(strip, samp))
        if live >= FACE_ASSIGN_MIN:
            return float(live)
        prior = -1.0
        for samp in ref.prior_faces:
            prior = max(prior, _ncc_sim(face, samp), _ncc_sim(strip, samp))
        if prior >= 0.70:
            return float(prior)
        return float(max(0.0, live))

    # ------------------------------------------------------------------ core
    def identify_hand(
        self,
        image: np.ndarray,
        colors: Sequence[tuple[Any, float] | Any] | None = None,
        *,
        save_crops: bool = True,
    ) -> list[IdentifiedCard]:
        """选卡阶段：face/strip 聚类 + 助战 → 前排槽。

        低置信 ``servant_slot=None``（reason=``unknown_low_conf``）。
        退化解（过场假手牌）返回空列表，调用方应 skip 出卡 / 不采样。
        """
        results: list[IdentifiedCard] = []
        if image is None or image.size == 0:
            return results

        n = 5
        faces: list[np.ndarray | None] = []
        strips: list[np.ndarray | None] = []
        supports: list[tuple[bool, float]] = []
        color_names: list[str] = []
        color_confs: list[float] = []
        for i in range(n):
            face = self.crop_card_face(image, i)
            strip = self.crop_card_strip(image, i)
            faces.append(face)
            strips.append(strip)
            supports.append(self.detect_support(image, i))
            col_name = "unknown"
            cconf = 0.0
            if colors and i < len(colors):
                item = colors[i]
                if isinstance(item, tuple):
                    c0 = item[0]
                    col_name = c0.value if hasattr(c0, "value") else str(c0)
                    cconf = float(item[1]) if len(item) > 1 else 0.0
                else:
                    col_name = item.value if hasattr(item, "value") else str(item)
            color_names.append(str(col_name).lower())
            color_confs.append(cconf)
            if save_crops and self.capture_dir:
                self.capture_dir.mkdir(parents=True, exist_ok=True)
                if face is not None:
                    cv2.imwrite(str(self.capture_dir / f"card{i}_face.png"), face)
                if strip is not None:
                    cv2.imwrite(str(self.capture_dir / f"card{i}_strip.png"), strip)

        sim = pairwise_face_strip_matrix(faces, strips)
        logger.info(
            "card-face/strip pairwise: {}",
            [[round(float(sim[i, j]), 2) for j in range(n)] for i in range(n)],
        )
        if is_degenerate_pairwise(sim, colors=color_names):
            logger.warning(
                "identify_hand: degenerate pairwise (mean off-diag high) — skip hand"
            )
            return []

        support_cards = [i for i in range(n) if supports[i][0]]
        force_same = [support_cards] if len(support_cards) >= 2 else None
        labels = _cluster_by_complete_link(
            sim, thr=SAME_SERVANT_SIM, force_same=force_same
        )

        support_slots = [r.slot for r in self.refs if r.is_support]
        support_slot = support_slots[0] if support_slots else None
        assign_slots = sorted({r.slot for r in self.refs})
        if support_slot is not None and support_slot not in assign_slots:
            assign_slots.append(int(support_slot))

        from collections import defaultdict

        clusters: dict[int, list[int]] = defaultdict(list)
        for i, cid in enumerate(labels):
            clusters[int(cid)].append(i)

        assigned: dict[int, tuple[int | None, float, str, int]] = {}
        slot_load: dict[int, int] = {s: 0 for s in assign_slots}
        # 手牌 5 抽 4 张同从者合法；旧上限 3 会把高置信整簇标 unknown
        max_per_slot = 5

        # 带角标的簇优先 → is_support 槽（不是弱立绘匹配）
        ordered_cids = sorted(
            clusters.keys(),
            key=lambda c: (
                0 if any(i in support_cards for i in clusters[c]) else 1,
                -len(clusters[c]),
                c,
            ),
        )
        for cid in ordered_cids:
            members = list(clusters[cid])
            has_badge = any(i in support_cards for i in members)
            if (
                has_badge
                and support_slot is not None
                and slot_load.get(support_slot, 0) + len(members) <= max_per_slot
            ):
                conf = max(float(supports[i][1]) for i in members)
                reason = f"support_badge→slot{support_slot}"
                for i in members:
                    assigned[i] = (int(support_slot), max(conf, 0.70), reason, cid)
                slot_load[support_slot] = slot_load.get(support_slot, 0) + len(members)
                continue

            best_slot: int | None = None
            best_sc = -1.0
            for slot in assign_slots:
                ref = next((r for r in self.refs if r.slot == slot), None)
                if ref is None:
                    continue
                sc = -1.0
                for i in members:
                    sc = max(sc, self._best_ref_score(faces[i], strips[i], ref))
                if sc > best_sc:
                    best_sc, best_slot = sc, slot

            # art_conf≥0.90 禁止整簇 unknown；余数仍标同一槽
            cap_ok = (
                best_slot is not None
                and slot_load.get(best_slot, 0) + len(members) <= max_per_slot
            )
            high_conf = best_sc >= 0.90
            if (
                best_slot is not None
                and best_sc >= FACE_ASSIGN_MIN
                and (cap_ok or high_conf)
            ):
                reason = f"face_cluster→slot{best_slot}"
                for i in members:
                    assigned[i] = (int(best_slot), float(best_sc), reason, cid)
                slot_load[best_slot] = slot_load.get(best_slot, 0) + len(members)
            else:
                reason = "unknown_low_conf"
                for i in members:
                    assigned[i] = (None, float(max(0.0, best_sc)), reason, cid)

        logger.info(
            "assign: {}",
            {
                i: (assigned[i][0], round(assigned[i][1], 2), assigned[i][2])
                for i in sorted(assigned)
            },
        )

        for i in range(n):
            col = color_names[i] if i < len(color_names) else "unknown"
            cconf = color_confs[i] if i < len(color_confs) else 0.0
            is_sup, sconf = supports[i]
            slot, art_conf, reason, clu = assigned.get(
                i, (None, 0.0, "unknown_low_conf", -1)
            )
            if slot is not None and support_slot is not None and int(slot) == int(support_slot):
                is_sup = True
            elif i in support_cards:
                is_sup = True
            coll = None
            if slot is not None:
                for r in self.refs:
                    if r.slot != slot:
                        continue
                    coll = r.collection
                    store = (
                        float(art_conf) >= CARD_FACE_SAMPLE_MIN_CONF
                        or reason.startswith("support_badge")
                    )
                    if store and faces[i] is not None:
                        r.face_samples.append(faces[i])
                        if len(r.face_samples) > 6:
                            r.face_samples = r.face_samples[-6:]
                    if store and strips[i] is not None:
                        r.strip_samples.append(strips[i])
                        if len(r.strip_samples) > 6:
                            r.strip_samples = r.strip_samples[-6:]
                    break
            if is_sup and "+support" not in reason:
                reason += "+support"
            if slot is None:
                if "unknown_low_conf" not in reason:
                    reason = f"unknown_low_conf+{reason}"
            elif art_conf >= FACE_ASSIGN_MIN:
                reason += f"+sim{art_conf:.2f}"
            else:
                reason += f"+low{art_conf:.2f}"

            results.append(
                IdentifiedCard(
                    index=i,
                    color=str(col).lower(),
                    color_conf=cconf,
                    servant_slot=int(slot) if slot is not None else None,
                    collection=coll,
                    is_support=is_sup,
                    art_conf=float(art_conf),
                    support_conf=float(sconf),
                    cluster_id=int(clu),
                    reason=reason,
                    art_crop=faces[i],
                )
            )

        logger.info(
            "identify_hand (face/strip): {}",
            [
                (r.index, r.color, r.servant_slot, r.is_support, f"{r.art_conf:.2f}", r.reason)
                for r in results
            ],
        )
        return results


def load_atlas_faces(collection: int) -> list:  # noqa: ARG001
    """已废弃：选卡阶段使用指令卡立绘，不再加载 Atlas 小头像。"""
    return []


__all__ = [
    "CommandCardVision",
    "IdentifiedCard",
    "FrontlineRef",
    "art_similarity",
    "face_strip_similarity",
    "is_degenerate_pairwise",
    "pairwise_art_matrix",
    "pairwise_face_strip_matrix",
    "DEFAULT_CARD_ROIS",
    "DEFAULT_CARD_FACE_ROIS",
    "DEFAULT_CARD_STRIP_ROIS",
    "DEFAULT_CARD_ICON_ROIS",
    "FACE_ASSIGN_MIN",
    "load_atlas_faces",
]
