"""战斗技能栏：空间锚定（从者底栏锚点 → 技能坐标）。

核心策略（避免「技能图标认人」天坑）
------------------------------------
1. **先定从者**：在底栏检测职阶金框/菱形簇，按 X 排序 → slot0/1/2
   （双同从者、同技能图标也不会混）
2. **再推技能**：``skill = default_skill_point + (anchor - ref_anchor)``
   偏移量来自 1920×1080 标定，不依赖识别「图标是啥」
3. **可用性**：先裁金框再看芯区 V / 金框占比。CN 冷却不是整格变灰，
   而是暗幕+时钟/剩余回合，均值 sat 仍高；空槽无金框。
4. **图标匹配**：仅作邻域增强（可选），失败不影响主路径

坐标系：设计分辨率 1920×1080（截图 normalize 后）。
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Any, Sequence

import cv2
import numpy as np

from core.utils.logger import get_logger

logger = get_logger("battle.skill_vision")

# 默认 9 点（与 NavigationActions.DEFAULT_SKILL_POINTS 对齐）
DEFAULT_SKILL_POINTS: list[tuple[int, int]] = [
    (111, 885),
    (243, 885),
    (376, 885),
    (587, 885),
    (720, 885),
    (852, 885),
    (1064, 885),
    (1196, 885),
    (1328, 885),
]

# 参考截图（skill_c_live）上底栏职阶金框中心 —— 与 DEFAULT_SKILL_POINTS 同套标定
# 运行时：shift = detected_anchor - REF_ANCHOR → 加到 default skill 点上
DEFAULT_REF_ANCHORS: list[tuple[int, int]] = [
    (154, 1000),  # slot0
    (626, 997),  # slot1
    (1051, 959),  # slot2
]

# 可用性：实机 00_start / t07 / skill_c_live 默认格点
# READY core_val 174–206, core_bright140 0.66–0.86, gold 0.24–0.46
# CD    core_val 87–103,  core_bright140 0.02,      gold 0.22–0.37
# EMPTY core_val ~107,    gold 0.02（无金框）
_SKILL_CORE_INSET = 8
_SKILL_CORE_READY_VAL = 140.0
_SKILL_CORE_READY_BRIGHT = 0.30  # 芯区 V>140 占比
_SKILL_GOLD_EMPTY = 0.10
_SKILL_GOLD_HSV = ((10, 75, 95), (42, 255, 255))
_ANCHOR_SNAP_PX = 80


@dataclass
class ServantAnchor:
    """底栏单个从者锚点（职阶框中心）。"""

    x: int
    y: int
    slot: int  # 0..2 按 X 排序后的槽位
    conf: float = 1.0
    method: str = "diamond"


@dataclass
class SkillLocateResult:
    """单技能定位结果。"""

    servant_slot: int
    skill_index: int  # 0..2
    x: int
    y: int
    usable: bool
    conf: float
    method: str  # anchor_offset | geometry | geometry_refined | icon_match | fixed
    reason: str = ""
    collection: int | None = None
    anchor: tuple[int, int] | None = None

    @property
    def point(self) -> tuple[int, int]:
        return (self.x, self.y)


def _ensure_bgr(image: np.ndarray) -> np.ndarray:
    if image is None or image.size == 0:
        raise ValueError("empty image")
    if image.ndim == 2:
        return cv2.cvtColor(image, cv2.COLOR_GRAY2BGR)
    if image.shape[2] == 4:
        return image[:, :, :3]
    return image


def _resize_design(image: np.ndarray, size: tuple[int, int] = (1920, 1080)) -> np.ndarray:
    h, w = image.shape[:2]
    if (w, h) == size:
        return image
    return cv2.resize(image, size, interpolation=cv2.INTER_AREA)


def _load_icon_bgr(path: Path | str) -> np.ndarray | None:
    p = Path(path)
    if not p.is_file():
        return None
    im = cv2.imread(str(p), cv2.IMREAD_UNCHANGED)
    if im is None:
        return None
    if im.ndim == 2:
        return cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
    if im.ndim == 3 and im.shape[2] == 4:
        bgr = im[:, :, :3].astype(np.float32)
        a = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
        bg = np.full_like(bgr, 40.0)
        return (bgr * a + bg * (1.0 - a)).astype(np.uint8)
    return im


@dataclass
class SkillCellFeatures:
    """单技能格视觉特征（全格 + 去金框芯区）。"""

    sat: float
    val: float
    bright: float
    core_sat: float
    core_val: float
    core_bright: float  # 芯区 V>140 占比
    gold: float
    gold_core: float


def _gold_ratio(patch: np.ndarray) -> float:
    if patch is None or patch.size == 0:
        return 0.0
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
    lo, hi = _SKILL_GOLD_HSV
    gold = cv2.inRange(hsv, lo, hi)
    return float(gold.mean()) / 255.0


def skill_cell_stats(
    image: np.ndarray,
    x: int,
    y: int,
    *,
    half: int = 28,
) -> tuple[float, float, float]:
    feat = skill_cell_features(image, x, y, half=half)
    return feat.sat, feat.val, feat.bright


def skill_cell_features(
    image: np.ndarray,
    x: int,
    y: int,
    *,
    half: int = 28,
    inset: int = _SKILL_CORE_INSET,
) -> SkillCellFeatures:
    """全格 sat/val + 去边框芯区。冷却金框/剩余数字会抬高全格均值。"""
    img = _ensure_bgr(image)
    h, w = img.shape[:2]
    x0, x1 = max(0, int(x) - half), min(w, int(x) + half)
    y0, y1 = max(0, int(y) - half), min(h, int(y) + half)
    patch = img[y0:y1, x0:x1]
    if patch.size == 0:
        return SkillCellFeatures(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
    sat = float(hsv[:, :, 1].mean())
    val = float(hsv[:, :, 2].mean())
    bright = float((hsv[:, :, 2] > 100).mean())
    ph, pw = patch.shape[:2]
    m = max(0, min(int(inset), ph // 3, pw // 3))
    core = patch[m : ph - m, m : pw - m] if m > 0 else patch
    if core.size == 0:
        core = patch
    chsv = cv2.cvtColor(core, cv2.COLOR_BGR2HSV)
    core_sat = float(chsv[:, :, 1].mean())
    core_val = float(chsv[:, :, 2].mean())
    core_bright = float((chsv[:, :, 2] > 140).mean())
    return SkillCellFeatures(
        sat=sat,
        val=val,
        bright=bright,
        core_sat=core_sat,
        core_val=core_val,
        core_bright=core_bright,
        gold=_gold_ratio(patch),
        gold_core=_gold_ratio(core),
    )


def is_skill_usable(
    image: np.ndarray,
    x: int,
    y: int,
    *,
    min_sat: float = 55.0,
    min_val: float = 90.0,
    min_bright: float = 0.25,
    half: int = 28,
) -> tuple[bool, str]:
    """冷却/空槽 → False。CN 冷却图标仍有颜色，必须看去框芯区暗幕。"""
    feat = skill_cell_features(image, x, y, half=half)
    sat, val, bright = feat.sat, feat.val, feat.bright
    tag = (
        f"sat={sat:.0f} val={val:.0f} core_val={feat.core_val:.0f} "
        f"core_bri={feat.core_bright:.2f} gold={feat.gold:.2f}"
    )
    if val < min_val or bright < min_bright:
        return False, f"empty_or_dark {tag}"
    # 空槽：无金框，芯区是压暗立绘，不是技能图标
    if feat.gold < _SKILL_GOLD_EMPTY and feat.core_val < _SKILL_CORE_READY_VAL:
        return False, f"empty {tag}"
    # 冷却：金框还在，芯区被暗幕压低（全格 sat 往往仍高）
    if feat.core_val < _SKILL_CORE_READY_VAL or feat.core_bright < _SKILL_CORE_READY_BRIGHT:
        return False, f"cooldown_dim {tag}"
    if sat < min_sat and val < 150:
        return False, f"cooldown_gray {tag}"
    return True, f"ok {tag}"


def refine_icon_center(
    image: np.ndarray,
    x: int,
    y: int,
    *,
    half: int = 42,
) -> tuple[int, int]:
    img = _ensure_bgr(image)
    h, w = img.shape[:2]
    x0, x1 = max(0, x - half), min(w, x + half)
    y0, y1 = max(0, y - half), min(h, y + half)
    patch = img[y0:y1, x0:x1]
    if patch.size == 0:
        return x, y
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV).astype(np.float32)
    sat, val = hsv[:, :, 1], hsv[:, :, 2]
    weight = sat * (val / 255.0)
    thr = max(30.0, float(np.percentile(weight, 70)))
    mask = weight >= thr
    if int(mask.sum()) < 20:
        return x, y
    ys, xs = np.where(mask)
    ww = weight[mask]
    cx = float(np.average(xs, weights=ww))
    cy = float(np.average(ys, weights=ww))
    return int(round(x0 + cx)), int(round(y0 + cy))


def detect_servant_anchors(
    image: np.ndarray,
    *,
    min_groups: int = 3,
) -> list[ServantAnchor]:
    """检测底栏从者锚点（职阶金框/菱形），按 X 从左到右。

    返回最多 3 个锚点；不足时由调用方回退默认。
    """
    img = _resize_design(_ensure_bgr(image))
    roi_y0, roi_y1 = 920, 1025
    x0, x1 = 30, 1420
    roi = img[roi_y0:roi_y1, x0:x1]
    if roi.size == 0:
        return []

    hsv = cv2.cvtColor(roi, cv2.COLOR_BGR2HSV)
    gold = cv2.inRange(hsv, (10, 75, 95), (42, 255, 255))
    n_lab, _lab, stats, _cent = cv2.connectedComponentsWithStats(gold, 8)
    pts: list[tuple[int, int, int]] = []
    for i in range(1, n_lab):
        x, y, w, h, area = (
            int(stats[i, cv2.CC_STAT_LEFT]),
            int(stats[i, cv2.CC_STAT_TOP]),
            int(stats[i, cv2.CC_STAT_WIDTH]),
            int(stats[i, cv2.CC_STAT_HEIGHT]),
            int(stats[i, cv2.CC_STAT_AREA]),
        )
        if area < 100:
            continue
        if not (16 <= w <= 80 and 16 <= h <= 80):
            continue
        ar = w / float(h + 1e-6)
        if not (0.5 <= ar <= 1.85):
            continue
        pts.append((x0 + x + w // 2, roi_y0 + y + h // 2, area))

    if not pts:
        return []

    pts.sort(key=lambda p: p[0])
    groups: list[list[tuple[int, int, int]]] = []
    for p in pts:
        if not groups or p[0] - groups[-1][-1][0] > 180:
            groups.append([p])
        else:
            groups[-1].append(p)

    # 取面积最大的 3 组，再按 X 排序。
    # 组内优先靠近 REF_ANCHOR 的斑（HP 条左侧金饰面积可能大于职阶框，
    # 选最大斑会把 slot0 锚点左移一整格，Ciel S2 采到邻格）。
    scored: list[tuple[int, int, int, float]] = []
    for g in groups:
        area = sum(p[2] for p in g)
        best = max(g, key=lambda z: z[2])
        near: tuple[int, int, int] | None = None
        near_d = 1e9
        for p in g:
            for rx, _ry in DEFAULT_REF_ANCHORS:
                d = abs(int(p[0]) - int(rx))
                if d < near_d:
                    near_d = d
                    near = p
        if near is not None and near_d <= _ANCHOR_SNAP_PX:
            best = near
        conf = min(1.0, area / 800.0)
        scored.append((area, best[0], best[1], conf))
    scored.sort(key=lambda t: -t[0])
    top = scored[:3]
    if len(top) < min_groups:
        # 仍返回已有的（可能 1–2 个），调用方决定是否用
        top = scored
    top.sort(key=lambda t: t[1])

    out: list[ServantAnchor] = []
    for i, (_area, ax, ay, conf) in enumerate(top[:3]):
        out.append(
            ServantAnchor(x=int(ax), y=int(ay), slot=i, conf=float(conf), method="diamond")
        )
    if out:
        logger.debug(
            "servant anchors: {}",
            [(a.slot, a.x, a.y, round(a.conf, 2)) for a in out],
        )
    return out


def skill_points_from_anchors(
    anchors: Sequence[ServantAnchor],
    *,
    default_skills: Sequence[tuple[int, int]] | None = None,
    ref_anchors: Sequence[tuple[int, int]] | None = None,
    apply_y_shift: bool = False,
    max_shift: int = 80,
) -> list[tuple[int, int]] | None:
    """由 3 个锚点推算 9 个技能点击坐标。

    需要恰好 3 个锚点（已按 X 排好 slot）。失败返回 None。
    """
    if len(anchors) < 3:
        return None
    skills = list(default_skills or DEFAULT_SKILL_POINTS)
    refs = list(ref_anchors or DEFAULT_REF_ANCHORS)
    if len(skills) < 9 or len(refs) < 3:
        return None

    out: list[tuple[int, int]] = []
    for s in range(3):
        ax, ay = int(anchors[s].x), int(anchors[s].y)
        rx, ry = int(refs[s][0]), int(refs[s][1])
        dx = int(np.clip(ax - rx, -max_shift, max_shift))
        dy = int(np.clip(ay - ry, -max_shift, max_shift)) if apply_y_shift else 0
        for j in range(3):
            sx, sy = skills[s * 3 + j]
            out.append((int(sx + dx), int(sy + dy)))
    return out


def _match_icon_near(
    image: np.ndarray,
    tmpl: np.ndarray,
    x: int,
    y: int,
    *,
    half: int = 56,
    scales: Sequence[float] | None = None,
) -> tuple[float, int, int]:
    img = _ensure_bgr(image)
    h, w = img.shape[:2]
    x0, x1 = max(0, x - half), min(w, x + half)
    y0, y1 = max(0, y - half), min(h, y + half)
    roi = img[y0:y1, x0:x1]
    if roi.size == 0 or tmpl is None or tmpl.size == 0:
        return 0.0, x, y
    th0, tw0 = tmpl.shape[:2]
    m = max(1, int(min(th0, tw0) * 0.06))
    t0 = tmpl[m : th0 - m, m : tw0 - m]
    if t0.size == 0:
        t0 = tmpl
    scales = list(scales) if scales is not None else list(np.linspace(0.40, 0.90, 11))
    best_v = -1.0
    best_cx, best_cy = x, y
    for sc in scales:
        nh = max(10, int(t0.shape[0] * sc))
        nw = max(10, int(t0.shape[1] * sc))
        if nh >= roi.shape[0] or nw >= roi.shape[1]:
            continue
        t = cv2.resize(t0, (nw, nh), interpolation=cv2.INTER_AREA)
        try:
            res = cv2.matchTemplate(roi, t, cv2.TM_CCOEFF_NORMED)
        except cv2.error:
            continue
        _mn, mx, _mnloc, mxloc = cv2.minMaxLoc(res)
        v = float(mx)
        if v != v:
            continue
        if v > best_v:
            best_v = v
            best_cx = int(x0 + mxloc[0] + nw // 2)
            best_cy = int(y0 + mxloc[1] + nh // 2)
    if best_v < 0:
        return 0.0, x, y
    return best_v, best_cx, best_cy


class SkillBarLocator:
    """前排 9 技能定位：锚点偏移为主，几何/图标为辅。"""

    def __init__(
        self,
        *,
        skill_points: Sequence[tuple[int, int]] | None = None,
        ref_anchors: Sequence[tuple[int, int]] | None = None,
        use_anchor: bool = True,
        icon_match_threshold: float = 0.52,
        use_icon_match: bool = False,
        refine_geometry: bool = True,
        apply_anchor_y_shift: bool = False,
        min_sat: float = 55.0,
        min_val: float = 90.0,
        design_size: tuple[int, int] = (1920, 1080),
    ) -> None:
        self.skill_points = [
            (int(p[0]), int(p[1])) for p in (skill_points or DEFAULT_SKILL_POINTS)
        ]
        while len(self.skill_points) < 9:
            self.skill_points.append(DEFAULT_SKILL_POINTS[len(self.skill_points)])
        self.ref_anchors = [
            (int(a[0]), int(a[1])) for a in (ref_anchors or DEFAULT_REF_ANCHORS)
        ]
        self.use_anchor = bool(use_anchor)
        self.icon_match_threshold = float(icon_match_threshold)
        # 默认关闭图标主匹配（战斗 UI ≠ Atlas SkillIcons）；锚点方案不依赖它
        self.use_icon_match = bool(use_icon_match)
        self.refine_geometry = bool(refine_geometry)
        self.apply_anchor_y_shift = bool(apply_anchor_y_shift)
        self.min_sat = float(min_sat)
        self.min_val = float(min_val)
        self.design_size = design_size
        self._icon_cache: dict[tuple[int, int], np.ndarray | None] = {}
        self._last_anchors: list[ServantAnchor] = []
        self._last_dynamic_points: list[tuple[int, int]] | None = None

    def default_point(self, servant_slot: int, skill_index: int) -> tuple[int, int]:
        slot = max(0, min(2, int(servant_slot)))
        si = max(0, min(2, int(skill_index)))
        return self.skill_points[slot * 3 + si]

    def refresh_layout(self, image: np.ndarray) -> list[tuple[int, int]]:
        """检测锚点并缓存动态 9 点；失败则用默认 skill_points。"""
        img = _resize_design(_ensure_bgr(image), self.design_size)
        self._last_anchors = []
        self._last_dynamic_points = None
        if self.use_anchor:
            anchors = detect_servant_anchors(img)
            self._last_anchors = anchors
            if len(anchors) >= 3:
                pts = skill_points_from_anchors(
                    anchors[:3],
                    default_skills=self.skill_points,
                    ref_anchors=self.ref_anchors,
                    apply_y_shift=self.apply_anchor_y_shift,
                )
                if pts is not None:
                    self._last_dynamic_points = pts
                    logger.info(
                        "skill layout via anchors: {}",
                        [(a.x, a.y) for a in anchors[:3]],
                    )
                    return pts
            else:
                logger.debug(
                    "servant anchors insufficient ({}); use fixed skill_points",
                    len(anchors),
                )
        return list(self.skill_points)

    def _point_for(self, servant_slot: int, skill_index: int) -> tuple[int, int, str]:
        slot = max(0, min(2, int(servant_slot)))
        si = max(0, min(2, int(skill_index)))
        idx = slot * 3 + si
        if self._last_dynamic_points is not None and idx < len(self._last_dynamic_points):
            return (*self._last_dynamic_points[idx], "anchor_offset")
        return (*self.default_point(slot, si), "fixed")

    def _icon_for(self, collection: int | None, skill_index: int) -> np.ndarray | None:
        if collection is None:
            return None
        key = (int(collection), int(skill_index))
        if key in self._icon_cache:
            return self._icon_cache[key]
        try:
            from core.data.skill_icons import resolve_servant_skill_icons

            info = resolve_servant_skill_icons(int(collection))
            path = info.path_for(int(skill_index) + 1) if info else None
            tmpl = _load_icon_bgr(path) if path else None
        except Exception as exc:  # noqa: BLE001
            logger.debug("skill icon load fail col={} s{}: {}", collection, skill_index, exc)
            tmpl = None
        self._icon_cache[key] = tmpl
        return tmpl

    def locate(
        self,
        image: np.ndarray,
        servant_slot: int,
        skill_index: int,
        *,
        collection: int | None = None,
        check_usable: bool = True,
        refresh: bool = True,
    ) -> SkillLocateResult:
        """定位 (slot, skill_index) 点击坐标。slot/skill 均为 0-based。"""
        img = _resize_design(_ensure_bgr(image), self.design_size)
        if refresh or self._last_dynamic_points is None:
            self.refresh_layout(img)

        slot = max(0, min(2, int(servant_slot)))
        si = max(0, min(2, int(skill_index)))
        fx, fy, base_method = self._point_for(slot, si)
        method = base_method
        conf = 0.0
        x, y = fx, fy

        # 可选：锚点推算点附近图标精修（默认关）
        if self.use_icon_match and collection is not None:
            tmpl = self._icon_for(collection, si)
            if tmpl is not None:
                v, mx, my = _match_icon_near(img, tmpl, fx, fy)
                conf = v
                if v >= self.icon_match_threshold:
                    x, y = mx, my
                    method = "icon_match"

        if method != "icon_match" and self.refine_geometry:
            rx, ry = refine_icon_center(img, x, y)
            if (rx, ry) != (x, y):
                x, y = rx, ry
                method = (
                    "geometry_refined"
                    if base_method == "fixed"
                    else f"{base_method}+refined"
                )

        usable = True
        reason = method
        if check_usable:
            usable, ur = is_skill_usable(
                img, x, y, min_sat=self.min_sat, min_val=self.min_val
            )
            # 精修可能漂到邻格亮图标；布局点仍是暗幕则维持不可用
            if usable and (x, y) != (fx, fy):
                u2, r2 = is_skill_usable(
                    img, fx, fy, min_sat=self.min_sat, min_val=self.min_val
                )
                if (not u2) and r2.startswith("cooldown"):
                    usable, ur = u2, r2 + "+layout"
            # geometry 漂点且无图标确认：禁止 fail-open 点亮区
            # 锚点路径（anchor_offset[+refined]）不受影响
            if (
                usable
                and float(conf) < 0.3
                and "geometry" in (method or "")
                and "icon_match" not in (method or "")
            ):
                usable = False
                ur = f"geom_lowconf;{ur}"
            reason = f"{method};{ur}"

        anc = None
        if self._last_anchors and slot < len(self._last_anchors):
            a = self._last_anchors[slot]
            anc = (a.x, a.y)

        return SkillLocateResult(
            servant_slot=slot,
            skill_index=si,
            x=int(x),
            y=int(y),
            usable=usable,
            conf=float(conf),
            method=method,
            reason=reason,
            collection=int(collection) if collection is not None else None,
            anchor=anc,
        )

    def locate_plan(
        self,
        image: np.ndarray,
        plan: Sequence[Any],
        *,
        collections: Sequence[int | None] | None = None,
        skip_unusable: bool = True,
    ) -> list[SkillLocateResult]:
        img = _resize_design(_ensure_bgr(image), self.design_size)
        self.refresh_layout(img)
        out: list[SkillLocateResult] = []
        for item in plan:
            if hasattr(item, "servant_slot"):
                slot = int(item.servant_slot)
                si = int(item.skill_index)
            elif isinstance(item, (list, tuple)) and len(item) >= 2:
                slot, si = int(item[0]), int(item[1])
            else:
                continue
            col: int | None = None
            if collections is not None and 0 <= slot < len(collections):
                c = collections[slot]
                col = int(c) if c is not None else None
            hit = self.locate(
                img, slot, si, collection=col, check_usable=True, refresh=False
            )
            if skip_unusable and not hit.usable:
                logger.info(
                    "技能跳过不可用 slot={} skill={} {}",
                    slot,
                    si,
                    hit.reason,
                )
                continue
            out.append(hit)
        return out


def collections_from_frontline(frontline: Sequence[Any] | None) -> list[int | None]:
    if not frontline:
        return [None, None, None]
    out: list[int | None] = [None, None, None]
    for s in frontline:
        try:
            slot = int(getattr(s, "slot", 0))
            col = getattr(s, "collection", None)
            if col is None:
                col = getattr(s, "collection_no", None)
            if 0 <= slot < 3 and col is not None:
                out[slot] = int(col)
        except (TypeError, ValueError):
            continue
    return out
