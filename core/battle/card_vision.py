"""指令卡视觉：选卡阶段**立绘**匹配 + 助战角标。

核心不是 Atlas 小头像，而是：
1. 在指令卡展开时，裁每张卡的**大立绘区**（卡面中间角色画）
2. 立绘 ↔ 立绘 相似度聚类（同一从者多张 B/A/Q 立绘仍更接近）
3. 「+助战」角标区分同从者自机/助战
4. 簇 → 前排槽：助战簇进 is_support 槽；自机簇按与技能阶段站场立绘的相似度分配

不写死 313；归属正确后由 sim 动态搜索。
"""

from __future__ import annotations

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

# 技能阶段站场**立绘**（半身角色画，非 Atlas 小头像）— 左中右
DEFAULT_SKILL_PORTRAIT_ROIS: list[tuple[int, int, int, int]] = [
    (50, 500, 380, 400),
    (500, 500, 380, 400),
    (950, 500, 380, 400),
]

SUPPORT_BADGE_PATH = "assets/templates/battle/support_badge.png"
# 角标 TM：硬阈值高置信；软阈值需配合黄金字占比，避免金框/色带假阳
SUPPORT_TM_THRESHOLD = 0.65
SUPPORT_TM_SOFT = 0.58
# 低于此 conf 一律不当助战（曾用 0.30 导致全手牌假阳）
SUPPORT_CONF_MIN = 0.40
# 两张指令卡立绘：完全链接聚类阈值（单链接会把蓝发角色串起来）
SAME_SERVANT_SIM = 0.52
# 结构 TM 最低要求（抑制纯色相近误并）
SAME_SERVANT_TM_MIN = 0.28
# 退化解：过场/假手牌时卡间立绘几乎相同
DEGENERATE_PAIRWISE_MEAN = 0.85
# 写入 card_art_samples 的最低立绘 conf
CARD_ART_SAMPLE_MIN_CONF = 0.40


@dataclass
class FrontlineRef:
    slot: int
    collection: int | None = None
    name: str = ""
    class_name: str = ""
    is_support: bool = False
    # 技能阶段站场立绘（大图）
    portrait_bgr: np.ndarray | None = None
    # 本场从指令卡缓存的立绘样本
    card_art_samples: list[np.ndarray] = field(default_factory=list)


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
            self.refs.append(
                FrontlineRef(
                    slot=slot,
                    collection=int(coll_i) if coll_i is not None else None,
                    name=name,
                    class_name=cls,
                    is_support=is_sup,
                )
            )
        logger.debug(
            "card_vision refs={}",
            [(r.slot, r.collection, r.is_support) for r in self.refs],
        )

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
        """裁指令卡**立绘区**：去掉底色带与顶栏，保留角色画。"""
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

    # 兼容旧名
    def crop_card_face(self, image: np.ndarray, card_index: int) -> np.ndarray | None:
        return self.crop_card_art(image, card_index)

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

    # ------------------------------------------------------------------ core
    def identify_hand(
        self,
        image: np.ndarray,
        colors: Sequence[tuple[Any, float] | Any] | None = None,
        *,
        save_crops: bool = True,
    ) -> list[IdentifiedCard]:
        """选卡阶段：立绘聚类 + 助战 → 前排槽。

        退化解（过场假手牌）返回空列表，调用方应 skip 出卡 / 不采样。
        """
        results: list[IdentifiedCard] = []
        if image is None or image.size == 0:
            return results

        n = min(5, len(self.card_rois))
        arts: list[np.ndarray | None] = []
        supports: list[tuple[bool, float]] = []
        color_names: list[str] = []
        for i in range(n):
            art = self.crop_card_art(image, i)
            arts.append(art)
            supports.append(self.detect_support(image, i))
            col_name = "unknown"
            if colors and i < len(colors):
                item = colors[i]
                if isinstance(item, tuple):
                    c0 = item[0]
                    col_name = c0.value if hasattr(c0, "value") else str(c0)
                else:
                    col_name = item.value if hasattr(item, "value") else str(item)
            color_names.append(str(col_name).lower())
            if save_crops and self.capture_dir and art is not None:
                self.capture_dir.mkdir(parents=True, exist_ok=True)
                cv2.imwrite(str(self.capture_dir / f"card{i}_art.png"), art)

        sim = pairwise_art_matrix(arts)
        logger.info(
            "card-art pairwise: {}",
            [[round(float(sim[i, j]), 2) for j in range(n)] for i in range(n)],
        )
        if is_degenerate_pairwise(sim, colors=color_names):
            logger.warning(
                "identify_hand: degenerate pairwise (mean off-diag high) — skip hand"
            )
            return []

        # --- 归属主路径 ---
        # 原则：前排 3 槽一视同仁，指令卡立绘 × 站场立绘，谁像挂谁。
        # 「+助战」角标只做增强（强制/抬权到 is_support 槽），不是唯一入口。
        # 旧逻辑把 support 槽排除在立绘匹配外 → 伊吹卡被强行塞给 Ciel/Castoria。

        support_slots = [r.slot for r in self.refs if r.is_support]
        own_slots = [r.slot for r in self.refs if not r.is_support]
        all_slots = sorted({r.slot for r in self.refs}) or [0, 1, 2]
        if not own_slots:
            own_slots = list(all_slots)
        if not support_slots:
            # 未标注 is_support：用角标卡的立绘去认「哪一槽是助战」
            sup_arts = [arts[i] for i in range(n) if supports[i][0] and arts[i] is not None]
            if sup_arts and self.refs:
                best_slot, best_sc = self.refs[0].slot, -1.0
                for r in self.refs:
                    if r.portrait_bgr is None:
                        continue
                    sc = max(art_similarity(sa, r.portrait_bgr) for sa in sup_arts)
                    if sc > best_sc:
                        best_sc, best_slot = sc, r.slot
                support_slots = [best_slot]
                for r in self.refs:
                    r.is_support = r.slot == best_slot
                own_slots = [r.slot for r in self.refs if not r.is_support] or own_slots

        support_slot = support_slots[0] if support_slots else None
        # 三槽全开（含助战）；无 refs 时退回 0/1/2
        assign_slots = list(all_slots)
        if support_slot is not None and support_slot not in assign_slots:
            assign_slots.append(int(support_slot))
        if not assign_slots:
            assign_slots = [0, 1, 2]

        assigned: dict[int, tuple[int, float, str, int]] = {}
        # card_i -> (slot, conf, reason, cluster_id)

        support_cards = [i for i in range(n) if supports[i][0]]
        # 全部 5 张都参与立绘打分；角标卡在打分后强制/纠偏到 support 槽
        score_mat: dict[int, dict[int, float]] = {i: {} for i in range(n)}
        for gi in range(n):
            for slot in assign_slots:
                ref = next((r for r in self.refs if r.slot == slot), None)
                sc = 0.0
                if arts[gi] is not None and ref is not None:
                    if ref.portrait_bgr is not None:
                        sc = max(sc, art_similarity(arts[gi], ref.portrait_bgr))
                    for sample in ref.card_art_samples[:4]:
                        sc = max(sc, art_similarity(arts[gi], sample))
                # 角标命中：给 support 槽加分，保证助战卡进助战槽
                if gi in support_cards and support_slot is not None and slot == support_slot:
                    sc = max(sc, 0.55) + 0.35
                score_mat[gi][slot] = float(sc)

        max_per_slot = 3
        slot_load: dict[int, int] = {s: 0 for s in assign_slots}

        def _margin(gi: int) -> float:
            vals = sorted(score_mat[gi].values(), reverse=True)
            if not vals:
                return 0.0
            if len(vals) == 1:
                return vals[0]
            return vals[0] - vals[1]

        # 角标卡先分配到 support（或立绘最优且像 support 的槽）
        for gi in sorted(support_cards, key=_margin, reverse=True):
            if support_slot is not None and slot_load.get(support_slot, 0) < max_per_slot:
                chosen = int(support_slot)
            else:
                ranked = sorted(
                    assign_slots,
                    key=lambda s: (score_mat[gi].get(s, 0.0), -slot_load.get(s, 0)),
                    reverse=True,
                )
                chosen = ranked[0]
                for cand in ranked:
                    if slot_load.get(cand, 0) < max_per_slot:
                        chosen = cand
                        break
            conf = float(score_mat[gi].get(chosen, 0.0))
            reason = (
                f"card_art+support_badge→slot{chosen}"
                if gi in support_cards
                else f"card_art→slot{chosen}"
            )
            slot_load[chosen] = slot_load.get(chosen, 0) + 1
            assigned[gi] = (int(chosen), conf, reason, 0)

        # 其余卡：三槽平等按立绘得分贪心
        rest = [i for i in range(n) if i not in assigned]
        for gi in sorted(rest, key=_margin, reverse=True):
            ranked = sorted(
                assign_slots,
                key=lambda s: (
                    score_mat[gi].get(s, 0.0),
                    -slot_load.get(s, 0),
                ),
                reverse=True,
            )
            chosen = ranked[0]
            for cand in ranked:
                if slot_load.get(cand, 0) < max_per_slot:
                    chosen = cand
                    break
            conf = float(score_mat[gi].get(chosen, 0.0))
            peers = [
                j
                for j, (sl, _, _, _) in assigned.items()
                if sl == chosen and j != gi and arts[j] is not None
            ]
            if peers and arts[gi] is not None:
                conf = max(conf, float(np.mean([sim[gi, j] for j in peers])))
            reason = f"card_art→slot{chosen}"
            # 弱匹配：仍在三槽里选「立绘分最高且未满」的，禁止默认塞 slot0/自机
            if conf < 0.25 and assign_slots:
                best_open = sorted(
                    assign_slots,
                    key=lambda s: (
                        score_mat[gi].get(s, 0.0),
                        -slot_load.get(s, 0),
                    ),
                    reverse=True,
                )
                for cand in best_open:
                    if slot_load.get(cand, 0) < max_per_slot:
                        chosen = cand
                        conf = float(score_mat[gi].get(chosen, 0.0))
                        reason = f"card_art_weak→slot{chosen}"
                        break
            if support_slot is not None and int(chosen) == int(support_slot):
                reason = f"card_art→support_slot{chosen}"
            slot_load[chosen] = slot_load.get(chosen, 0) + 1
            assigned[gi] = (int(chosen), conf, reason, 10 + int(chosen))

        logger.info(
            "assign: {}",
            {i: (assigned[i][0], round(assigned[i][1], 2), assigned[i][2]) for i in sorted(assigned)},
        )

        # --- 写回 ---
        for i in range(n):
            col, cconf = color_names[i] if i < len(color_names) else "unknown", 0.0
            if colors and i < len(colors):
                item = colors[i]
                if isinstance(item, tuple):
                    c0, cconf = item[0], float(item[1])
                    col = c0.value if hasattr(c0, "value") else str(c0)
                else:
                    col = item.value if hasattr(item, "value") else str(item)
            is_sup, sconf = supports[i]
            slot, art_conf, reason, clu = assigned.get(i, (0, 0.0, "fallback", -1))
            # 分到 support 槽也标 is_support（角标漏检的立绘召回）
            if support_slot is not None and int(slot) == int(support_slot):
                is_sup = True
            coll = None
            for r in self.refs:
                if r.slot == slot:
                    coll = r.collection
                    # 仅高 conf 样本入库，避免污染归属
                    if (
                        arts[i] is not None
                        and float(art_conf) >= CARD_ART_SAMPLE_MIN_CONF
                        and not is_degenerate_pairwise(sim, colors=color_names)
                    ):
                        r.card_art_samples.append(arts[i])
                        if len(r.card_art_samples) > 6:
                            r.card_art_samples = r.card_art_samples[-6:]
                    break
            if is_sup and "+support" not in reason:
                reason += "+support"
            if art_conf >= SAME_SERVANT_SIM:
                reason += f"+sim{art_conf:.2f}"
            else:
                reason += f"+weak{art_conf:.2f}"

            results.append(
                IdentifiedCard(
                    index=i,
                    color=str(col).lower(),
                    color_conf=cconf,
                    servant_slot=int(slot),
                    collection=coll,
                    is_support=is_sup,
                    art_conf=float(art_conf),
                    support_conf=float(sconf),
                    cluster_id=int(clu),
                    reason=reason,
                    art_crop=arts[i],
                )
            )

        logger.info(
            "identify_hand (指令卡立绘): {}",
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
    "is_degenerate_pairwise",
    "pairwise_art_matrix",
    "DEFAULT_CARD_ROIS",
    "load_atlas_faces",
]
