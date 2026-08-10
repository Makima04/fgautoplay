"""助战选择器：职阶筛选 → 慢滑列表 → 头像识别 → 等级/技能过滤 → 列表更新。"""

from __future__ import annotations

import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.support.digits import read_level_from_row, read_skills_from_row
from core.utils.config import get_project_root
from core.utils.logger import get_logger
from core.vision.types import MatchResult

logger = get_logger("support.selector")

# 职阶 id → 模板文件名（assets/templates/ui/class_<id>.png，实机完整菱形）
CLASS_IDS: tuple[str, ...] = (
    "all",
    "saber",
    "archer",
    "lancer",
    "rider",
    "caster",
    "assassin",
    "berserker",
    "extra",
    "mix",
    "join",
)

# 兼容旧引用：导航/状态检测用的注册名
CLASS_TEMPLATE = {c: f"ui.class_{c}" for c in CLASS_IDS}

# 特征匹配参数（SIFT/ORB 实测远优于 matchTemplate：可区分杀/狂）
CLASS_SIFT_MIN_GOOD = 6
CLASS_SIFT_MIN_INLIERS = 5
CLASS_ORB_MIN_GOOD = 8

# 从者脸：职阶已在 class_filter 点选，列表内只需认「是不是这只从者」
# 不再要求剑/狂脸级区分；SIFT/ORB 即可（Atlas 小头 + 列表大立绘尺度差也能扛）
FACE_SIFT_MIN_GOOD = 5
FACE_SIFT_MIN_INLIERS = 4
FACE_ORB_MIN_GOOD = 6


@dataclass
class SupportPickResult:
    """一次助战点选结果。"""

    success: bool
    servant_id: str = ""
    confidence: float = 0.0
    level: int | None = None
    skills: list[int] | None = None
    click: tuple[int, int] | None = None
    reason: str = ""
    scrolls: int = 0
    refreshes: int = 0


@dataclass
class _FaceHit:
    conf: float
    location: tuple[int, int]
    size: tuple[int, int]
    template: str
    row_y0: int
    row_y1: int


class SupportSelector:
    """助战界面选择指定职阶 + 从者（等级/技能可配置）。"""

    def __init__(
        self,
        nav: Any,
        support_cfg: dict[str, Any] | None = None,
        settings: dict[str, Any] | None = None,
        assets_root: Path | str | None = None,
    ) -> None:
        self.nav = nav
        self.settings = settings or {}
        self.cfg = dict(support_cfg or {})
        root = Path(assets_root) if assets_root else get_project_root() / "assets"
        self.assets_root = root
        self.templates_dir = root / "templates"

        self.enabled = bool(self.cfg.get("enabled", True))
        self.class_filter = str(self.cfg.get("class_filter", "berserker")).lower()
        self.servant_id = str(self.cfg.get("servant_id", "ibuki_douji_berserker"))
        self.servant_name = str(self.cfg.get("servant_name", self.servant_id))
        # collection No.：用于 servants/all/{cno}_* 补充 SIFT 脸模板
        raw_col = self.cfg.get("collection")
        try:
            self.collection_no: int | None = int(raw_col) if raw_col is not None else None
        except (TypeError, ValueError):
            self.collection_no = None
        self.use_all_faces = bool(self.cfg.get("use_all_faces", True))
        self.face_threshold = float(self.cfg.get("face_threshold", 0.55))
        # class_threshold：SIFT 用 inlier 比；ORB 用 good/40 归一化；TM 兜底用 0–1
        self.class_threshold = float(self.cfg.get("class_threshold", 0.45))
        self.face_scales = [float(s) for s in (self.cfg.get("face_scales") or [0.8, 1.0, 1.2])]
        # 职阶栏：sift | orb | auto（先 SIFT 再 ORB）
        self.class_match_method = str(self.cfg.get("class_match_method", "auto")).lower()
        # 从者脸：sift | orb | auto | tm
        # auto = SIFT → ORB → TM；职阶已筛好，默认特征优先
        self.face_match_method = str(self.cfg.get("face_match_method", "auto")).lower()
        self.min_level = int(self.cfg.get("min_level", 0) or 0)
        raw_skills = self.cfg.get("skill_min")
        if raw_skills is None:
            self.skill_min: list[int] | None = None
        else:
            self.skill_min = [int(x) for x in raw_skills] if raw_skills else None
        self.require_stats = bool(self.cfg.get("require_stats", False))

        roi = self.cfg.get("list_roi") or [30, 190, 1700, 850]
        self.list_roi = (int(roi[0]), int(roi[1]), int(roi[2]), int(roi[3]))
        froi = self.cfg.get("face_column_roi") or [40, 190, 220, 850]
        self.face_column_roi = (int(froi[0]), int(froi[1]), int(froi[2]), int(froi[3]))
        # 职阶栏加宽到含「合」，避免右侧被 ROI 裁掉
        croi = self.cfg.get("class_bar_roi") or [20, 100, 1000, 100]
        self.class_bar_roi = (int(croi[0]), int(croi[1]), int(croi[2]), int(croi[3]))

        scroll = self.cfg.get("scroll") or {}
        self.scroll_start = tuple(scroll.get("start") or [700, 820])
        self.scroll_end = tuple(scroll.get("end") or [700, 420])
        self.scroll_duration_ms = int(scroll.get("duration_ms", 950))
        self.scroll_settle_sec = float(scroll.get("settle_sec", 1.15))
        self.max_scrolls_per_refresh = int(scroll.get("max_scrolls_per_refresh", 8))
        self.max_list_refresh = int(self.cfg.get("max_list_refresh", 3))
        self.refresh_settle_sec = float(self.cfg.get("refresh_settle_sec", 1.5))
        self.after_select_sec = float(self.cfg.get("after_select_sec", 1.0))

        self._face_templates: list[tuple[str, np.ndarray]] = []
        self._class_templates: dict[str, np.ndarray] = {}
        self._load_face_templates()
        self._load_class_templates()
        self._class_clicked = False
        self.scrolls_done = 0
        self.refreshes_done = 0

    # ------------------------------------------------------------------
    # 模板加载
    # ------------------------------------------------------------------

    def _append_face_bgr(self, name: str, im: np.ndarray, *, is_live: bool = False) -> bool:
        """规范化并追加一张脸模板。"""
        if im is None or im.size == 0:
            return False
        if im.ndim == 3 and im.shape[2] == 4:
            bgr = im[:, :, :3].astype(np.float32)
            a = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
            bg = np.full_like(bgr, 35.0)
            im = (bgr * a + bg * (1.0 - a)).astype(np.uint8)
        elif im.ndim == 2:
            im = cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
        h, w = im.shape[:2]
        is_strip = "_strip" in name or (h < 90 and w > h * 1.4)
        if is_live:
            if max(h, w) > 200:
                scale = 180.0 / max(h, w)
                im = cv2.resize(
                    im, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
                )
        elif is_strip:
            if w > 220:
                sc = 200.0 / w
                im = cv2.resize(
                    im, (int(w * sc), int(h * sc)), interpolation=cv2.INTER_AREA
                )
        elif max(h, w) > 140:
            scale = 120.0 / max(h, w)
            im = cv2.resize(
                im, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
            )
        if min(im.shape[:2]) < 20:
            return False
        m = 1 if (is_strip or is_live) else max(2, int(min(im.shape[:2]) * 0.06))
        im = im[m : im.shape[0] - m, m : im.shape[1] - m]
        if im.size == 0:
            return False
        self._face_templates.append((name, im))
        return True

    def _load_all_collection_faces(self) -> int:
        """从 servants/all/{collection}_*/face_*.png 补充 SIFT 模板（泳装伊吹等）。"""
        if not self.use_all_faces or self.collection_no is None:
            return 0
        all_dir = self.templates_dir / "servants" / "all"
        if not all_dir.is_dir():
            return 0
        prefix = f"{int(self.collection_no)}_"
        loaded = 0
        for d in sorted(all_dir.iterdir()):
            if not d.is_dir() or not d.name.startswith(prefix):
                continue
            # 职阶过滤：class_filter 为 berserker 时优先同职阶目录
            cls_part = d.name[len(prefix) :].lower()
            if self.class_filter not in ("all", "mix", "extra", "join"):
                if self.class_filter not in cls_part and cls_part not in self.class_filter:
                    # 仍加载，但排后（同职阶目录先）
                    pass
            for p in sorted(d.glob("face_asc*.png"))[:4]:
                im = cv2.imread(str(p), cv2.IMREAD_UNCHANGED)
                if im is None:
                    continue
                tag = f"all_{d.name}_{p.stem}"
                if self._append_face_bgr(tag, im, is_live=False):
                    loaded += 1
            for p in sorted(d.glob("face_costume_*.png"))[:2]:
                im = cv2.imread(str(p), cv2.IMREAD_UNCHANGED)
                if im is None:
                    continue
                if self._append_face_bgr(f"all_{d.name}_{p.stem}", im):
                    loaded += 1
        if loaded:
            logger.info(
                "助战 all/ 补充脸模板 collection={} count={}",
                self.collection_no,
                loaded,
            )
        return loaded

    def _load_face_templates(self) -> None:
        """加载 servants/<id>/ 下 Atlas / FGA 风格 face、wiki status 裁脸。

        优先级（参考 FGA Support Image：局部条带比整张 128² 更稳）：
        1) face_*_strip / face_ber_*  2) face_*_center / face_*_150
        3) 其余 face*  4) status_* 上半脸
        5) servants/all/{collection}_* 补充（use_all_faces）
        跳过 card/portrait 全身图，避免误匹配。
        """
        base = self.templates_dir / "servants" / self.servant_id
        if not base.is_dir():
            logger.warning("从者模板目录不存在: {}", base)
            # 仍尝试 all/ 补充
            self._load_all_collection_faces()
            return

        def _rank(p: Path) -> tuple[int, str]:
            n = p.name.lower()
            if "card" in n or "portrait" in n or "fgopy" in n:
                return (99, n)
            # 实机助战列表裁切优先（Atlas 小头在列表立绘上 CCOEFF 仅 ~0.5）
            if "support_live" in n or "face_support" in n:
                return (-1, n)
            if "_strip" in n or n.startswith("face_ber_"):
                return (0, n)
            if "_center" in n or n.endswith("_150.png"):
                return (1, n)
            if n.startswith("face"):
                return (2, n)
            if n.startswith("status_"):
                return (3, n)
            return (50, n)

        preferred: list[Path] = []
        for p in sorted(base.glob("face*.png"), key=_rank):
            if _rank(p)[0] < 90:
                preferred.append(p)
        for p in sorted(base.glob("status_*.png")):
            preferred.append(p)
        match_dir = base / "match"
        if match_dir.is_dir():
            for p in sorted(match_dir.glob("face_*_dark_s110.png")):
                preferred.append(p)
            for p in sorted(match_dir.glob("status_*_face_s110.png")):
                preferred.append(p)

        # 去重保序
        seen: set[str] = set()
        ordered: list[Path] = []
        for p in preferred:
            if p.name in seen:
                continue
            seen.add(p.name)
            ordered.append(p)

        loaded = 0
        for p in ordered[:24]:
            im = cv2.imread(str(p), cv2.IMREAD_UNCHANGED)
            if im is None:
                continue
            if im.ndim == 3 and im.shape[2] == 4:
                bgr = im[:, :, :3].astype(np.float32)
                a = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
                bg = np.full_like(bgr, 35.0)
                im = (bgr * a + bg * (1.0 - a)).astype(np.uint8)
            elif im.ndim == 2:
                im = cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
            h, w = im.shape[:2]
            # status 全身图：取上半脸区
            if "status_" in p.name and h >= 180:
                im = im[int(h * 0.05) : int(h * 0.55), int(w * 0.12) : int(w * 0.88)]
                h, w = im.shape[:2]
            is_live = "support_live" in p.name.lower() or "face_support" in p.name.lower()
            is_strip = "_strip" in p.name or (h < 90 and w > h * 1.4)
            # 实机列表立绘：保留较大尺寸（助战行左侧大图 ~150–200）
            if is_live:
                if max(h, w) > 200:
                    scale = 180.0 / max(h, w)
                    im = cv2.resize(
                        im, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
                    )
            elif is_strip:
                if w > 220:
                    sc = 200.0 / w
                    im = cv2.resize(
                        im, (int(w * sc), int(h * sc)), interpolation=cv2.INTER_AREA
                    )
            elif max(h, w) > 140:
                scale = 120.0 / max(h, w)
                im = cv2.resize(
                    im, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
                )
            if min(im.shape[:2]) < 20:
                continue
            # strip/live 少裁；正方脸去薄边框
            if is_strip or is_live:
                m = 1
            else:
                m = max(2, int(min(im.shape[:2]) * 0.06))
            im = im[m : im.shape[0] - m, m : im.shape[1] - m]
            if im.size == 0:
                continue
            self._face_templates.append((p.stem, im))
            loaded += 1
        extra = self._load_all_collection_faces()
        logger.info(
            "助战从者模板已加载 servant={} count={} (+all {}) dir={}",
            self.servant_id,
            loaded,
            extra,
            base,
        )

    def reload_faces(self) -> None:
        self._face_templates.clear()
        self._load_face_templates()

    def _load_class_templates(self) -> None:
        """加载 ui/class_*.png 完整菱形，供多尺度匹配。"""
        self._class_templates.clear()
        ui_dir = self.templates_dir / "ui"
        loaded = 0
        for cls in CLASS_IDS:
            path = ui_dir / f"class_{cls}.png"
            if not path.is_file():
                continue
            im = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
            if im is None:
                continue
            if im.ndim == 3 and im.shape[2] == 4:
                bgr = im[:, :, :3].astype(np.float32)
                a = (im[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
                bg = np.full_like(bgr, [50.0, 40.0, 30.0])
                im = (bgr * a + bg * (1.0 - a)).astype(np.uint8)
            elif im.ndim == 2:
                im = cv2.cvtColor(im, cv2.COLOR_GRAY2BGR)
            # 去薄边，突出菱形本体
            h, w = im.shape[:2]
            m = max(2, int(min(h, w) * 0.06))
            im = im[m : h - m, m : w - m]
            if min(im.shape[:2]) < 24:
                continue
            self._class_templates[cls] = im
            loaded += 1
        logger.info(
            "职阶模板已加载 count={} ids={}",
            loaded,
            list(self._class_templates.keys()),
        )

    def reload_class_templates(self) -> None:
        self._load_class_templates()

    # ------------------------------------------------------------------
    # 界面判断
    # ------------------------------------------------------------------

    def is_support_screen(self, image: np.ndarray) -> bool:
        """是否在助战选择界面。"""
        # 编队确认绝不是助战（误点脸会把卡面当助战脸）
        try:
            from core.party.formation_reader import is_formation_confirm_screen

            if is_formation_confirm_screen(image):
                return False
        except Exception:  # noqa: BLE001
            pass
        r = self.nav.find_template(
            image, "ui.support_list_refresh", threshold=0.65
        )
        if r is not None and r.found:
            return True
        # 职阶栏：需刷新按钮区或职阶栏高置信，避免编队页误判
        for cls in ("all", "saber", "berserker", "caster"):
            hit = self._match_class_icon(image, cls, threshold=0.55)
            if hit is not None:
                # 编队顶栏也可能有职阶倾向图标；要求左侧列表纹理弱于编队卡
                band = image[200:400, 40:320]
                if band.size:
                    sat = float(cv2.cvtColor(band, cv2.COLOR_BGR2HSV)[:, :, 1].mean())
                    # 助战列表左列立绘饱和较高；编队是整卡网格
                    cards = image[220:500, 100:1700]
                    if cards.size:
                        hsv = cv2.cvtColor(cards, cv2.COLOR_BGR2HSV)
                        gold = cv2.inRange(hsv, (15, 80, 120), (40, 255, 255))
                        if float(gold.mean()) / 255.0 > 0.04:
                            return False
                return True
        return False

    # ------------------------------------------------------------------
    # 职阶筛选（SIFT/ORB 特征匹配，不用固定点）
    # ------------------------------------------------------------------

    def _class_bar_gray(self, image: np.ndarray) -> tuple[np.ndarray, int, int] | None:
        """裁职阶栏并转灰度，返回 (gray, offset_x, offset_y)。"""
        rx, ry, rw, rh = self.class_bar_roi
        ih, iw = image.shape[:2]
        x0 = max(0, rx)
        y0 = max(0, ry)
        x1 = min(iw, rx + rw)
        y1 = min(ih, ry + rh)
        region = image[y0:y1, x0:x1]
        if region.size == 0:
            return None
        return cv2.cvtColor(region, cv2.COLOR_BGR2GRAY), x0, y0

    def _get_class_tmpl_gray(self, cls: str) -> np.ndarray | None:
        tmpl_bgr = self._class_templates.get(cls)
        if tmpl_bgr is None:
            if not self._class_templates:
                self._load_class_templates()
            tmpl_bgr = self._class_templates.get(cls)
        if tmpl_bgr is None:
            logger.warning("职阶模板缺失: class_{}.png", cls)
            return None
        g = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
        return cv2.GaussianBlur(g, (3, 3), 0)

    def _match_class_sift(
        self, bar_g: np.ndarray, tmpl_g: np.ndarray, off_x: int, off_y: int
    ) -> dict[str, Any] | None:
        """SIFT + Lowe ratio + RANSAC 单应；返回中心（模板与栏分辨率可不同）。"""
        if not hasattr(cv2, "SIFT_create"):
            return None
        sift = cv2.SIFT_create(
            nfeatures=500, contrastThreshold=0.02, edgeThreshold=20
        )
        kp_t, des_t = sift.detectAndCompute(tmpl_g, None)
        kp_b, des_b = sift.detectAndCompute(bar_g, None)
        if (
            des_t is None
            or des_b is None
            or len(kp_t) < 4
            or len(kp_b) < 4
        ):
            return None
        # FLANN KDTree for SIFT float descriptors
        flann = cv2.FlannBasedMatcher(
            dict(algorithm=1, trees=5), dict(checks=64)
        )
        try:
            pairs = flann.knnMatch(des_t, des_b, k=2)
        except cv2.error:
            bf = cv2.BFMatcher(cv2.NORM_L2)
            pairs = bf.knnMatch(des_t, des_b, k=2)
        good: list[Any] = []
        for pair in pairs:
            if len(pair) != 2:
                continue
            m, n = pair
            if m.distance < 0.75 * n.distance:
                good.append(m)
        if len(good) < CLASS_SIFT_MIN_GOOD:
            return {
                "method": "sift",
                "ok": False,
                "n_good": len(good),
                "inliers": 0,
                "conf": 0.0,
            }
        src = np.float32([kp_t[m.queryIdx].pt for m in good]).reshape(-1, 1, 2)
        dst = np.float32([kp_b[m.trainIdx].pt for m in good]).reshape(-1, 1, 2)
        H, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
        if mask is None:
            return None
        inliers = int(mask.ravel().sum())
        if inliers < CLASS_SIFT_MIN_INLIERS:
            return {
                "method": "sift",
                "ok": False,
                "n_good": len(good),
                "inliers": inliers,
                "conf": inliers / max(len(good), 1),
            }
        # 内点中位数更稳（跨分辨率时单应 y 易漂）
        inl = mask.ravel().astype(bool)
        pts = dst.reshape(-1, 2)[inl]
        cx = float(np.median(pts[:, 0])) + off_x
        cy = float(np.median(pts[:, 1])) + off_y
        # 栏内垂直中心兜底，避免点到菱形外
        bar_cy = off_y + bar_g.shape[0] // 2
        if abs(cy - bar_cy) > 35:
            cy = float(bar_cy)
        conf = inliers / max(len(good), 1)
        # 估计显示尺寸
        th, tw = tmpl_g.shape[:2]
        corners = np.float32([[0, 0], [tw, 0], [tw, th], [0, th]]).reshape(-1, 1, 2)
        size = (56, 56)
        if H is not None:
            try:
                proj = cv2.perspectiveTransform(corners, H)
                pw = float(proj[:, 0, 0].max() - proj[:, 0, 0].min())
                ph = float(proj[:, 0, 1].max() - proj[:, 0, 1].min())
                if 20 < pw < 120 and 20 < ph < 120:
                    size = (int(pw), int(ph))
            except cv2.error:
                pass
        return {
            "method": "sift",
            "ok": True,
            "cx": int(round(cx)),
            "cy": int(round(cy)),
            "conf": float(conf),
            "n_good": len(good),
            "inliers": inliers,
            "size": size,
        }

    def _match_class_orb(
        self, bar_g: np.ndarray, tmpl_g: np.ndarray, off_x: int, off_y: int
    ) -> dict[str, Any] | None:
        """ORB 多尺度 + Hamming + Lowe ratio；取 good match 中位数。"""
        if not hasattr(cv2, "ORB_create"):
            return None
        orb = cv2.ORB_create(
            nfeatures=600,
            scaleFactor=1.2,
            nlevels=8,
            edgeThreshold=7,
            patchSize=15,
        )
        kp_b, des_b = orb.detectAndCompute(bar_g, None)
        if des_b is None or len(kp_b) < 4:
            return None
        best: dict[str, Any] | None = None
        for sc in (0.45, 0.50, 0.55, 0.60, 0.65):
            tw = max(24, int(tmpl_g.shape[1] * sc))
            th = max(24, int(tmpl_g.shape[0] * sc))
            if th >= bar_g.shape[0] or tw >= bar_g.shape[1]:
                continue
            t = cv2.resize(tmpl_g, (tw, th), interpolation=cv2.INTER_AREA)
            kp_t, des_t = orb.detectAndCompute(t, None)
            if des_t is None or len(kp_t) < 4:
                continue
            bf = cv2.BFMatcher(cv2.NORM_HAMMING, crossCheck=False)
            try:
                pairs = bf.knnMatch(des_t, des_b, k=2)
            except cv2.error:
                continue
            good = []
            for pair in pairs:
                if len(pair) != 2:
                    continue
                m, n = pair
                if m.distance < 0.80 * n.distance:
                    good.append(m)
            if len(good) < CLASS_ORB_MIN_GOOD:
                continue
            pts = np.array([kp_b[m.trainIdx].pt for m in good], dtype=np.float32)
            cx = float(np.median(pts[:, 0])) + off_x
            cy = float(np.median(pts[:, 1])) + off_y
            bar_cy = off_y + bar_g.shape[0] // 2
            if abs(cy - bar_cy) > 35:
                cy = float(bar_cy)
            conf = min(1.0, len(good) / 40.0)
            cand = {
                "method": "orb",
                "ok": True,
                "cx": int(round(cx)),
                "cy": int(round(cy)),
                "conf": conf,
                "n_good": len(good),
                "inliers": len(good),
                "size": (tw, th),
                "scale": sc,
            }
            if best is None or cand["n_good"] > best["n_good"]:
                best = cand
        return best

    def _match_class_icon(
        self,
        image: np.ndarray,
        cls: str,
        *,
        threshold: float | None = None,
    ) -> tuple[int, int, float, tuple[int, int], str] | None:
        """特征匹配职阶图标。

        Returns:
            (cx, cy, conf, size, method) 或 None
        """
        cls = cls.lower()
        tmpl_g = self._get_class_tmpl_gray(cls)
        if tmpl_g is None:
            return None
        bar = self._class_bar_gray(image)
        if bar is None:
            return None
        bar_g, off_x, off_y = bar
        thr = float(threshold if threshold is not None else self.class_threshold)

        method = self.class_match_method
        results: list[dict[str, Any]] = []

        if method in ("auto", "sift"):
            r = self._match_class_sift(bar_g, tmpl_g, off_x, off_y)
            if r is not None:
                results.append(r)
        if method in ("auto", "orb"):
            # auto：SIFT 已成功则不必跑 ORB
            if method == "orb" or not any(r.get("ok") for r in results):
                r = self._match_class_orb(bar_g, tmpl_g, off_x, off_y)
                if r is not None:
                    results.append(r)

        ok = [r for r in results if r.get("ok")]
        if not ok:
            # 记录失败细节
            for r in results:
                logger.debug(
                    "职阶 {} {} fail good={} inl={} conf={:.2f}",
                    cls,
                    r.get("method"),
                    r.get("n_good"),
                    r.get("inliers"),
                    float(r.get("conf") or 0),
                )
            return None

        # 选 inliers/good 最多者，其次 conf
        best = max(
            ok,
            key=lambda r: (int(r.get("inliers") or 0), float(r.get("conf") or 0)),
        )
        conf = float(best["conf"])
        if conf < thr and best.get("inliers", 0) < CLASS_SIFT_MIN_INLIERS + 2:
            # 特征点够多时允许略低于 conf 阈值
            if best.get("inliers", 0) < CLASS_SIFT_MIN_INLIERS:
                return None
        cx, cy = int(best["cx"]), int(best["cy"])
        size = tuple(best.get("size") or (56, 56))
        how = str(best.get("method") or "feat")
        return cx, cy, conf, size, how  # type: ignore[return-value]

    def _resolve_class_click(
        self, image: np.ndarray, cls: str
    ) -> tuple[int, int, str, float]:
        """SIFT/ORB 图像匹配解析职阶坐标；失败抛 ValueError（无固定点）。"""
        cls = cls.lower()
        if cls not in CLASS_IDS:
            raise ValueError(f"未知职阶 {cls}")

        hit = self._match_class_icon(image, cls)
        if hit is None:
            hit = self._match_class_icon(
                image, cls, threshold=max(0.30, self.class_threshold - 0.15)
            )
        if hit is None:
            raise ValueError(f"职阶特征匹配失败: {cls} (SIFT/ORB)")

        cx, cy, conf, size, method = hit

        # 防串匹配：与其它职阶比 x 距离；若另一职阶落点几乎重合且更强则拒绝
        for other in CLASS_IDS:
            if other == cls or other not in self._class_templates:
                continue
            oh = self._match_class_icon(image, other, threshold=0.30)
            if oh is None:
                continue
            ocx, ocy, oconf, _, omethod = oh
            if abs(ocx - cx) < 35 and oconf > conf + 0.05:
                raise ValueError(
                    f"职阶串匹配: 目标 {cls} {method} conf={conf:.3f}@({cx},{cy}) "
                    f"更像 {other} {omethod} conf={oconf:.3f}@({ocx},{ocy})"
                )

        how = f"{method}:class_{cls}/inl"
        logger.info(
            "职阶匹配 {} method={} conf={:.3f} size={} center=({},{})",
            cls,
            method,
            conf,
            size,
            cx,
            cy,
        )
        self._save_debug_class_match(image, cls, cx, cy, conf, size, method)
        return cx, cy, how, conf

    def _save_debug_class_match(
        self,
        image: np.ndarray,
        cls: str,
        cx: int,
        cy: int,
        conf: float,
        size: tuple[int, int],
        method: str = "",
    ) -> None:
        try:
            debug = get_project_root() / "assets" / "debug"
            debug.mkdir(parents=True, exist_ok=True)
            vis = image.copy()
            tw, th = int(size[0]), int(size[1])
            x0, y0 = cx - tw // 2, cy - th // 2
            cv2.rectangle(vis, (x0, y0), (x0 + tw, y0 + th), (0, 255, 0), 2)
            cv2.circle(vis, (cx, cy), 6, (0, 0, 255), -1)
            cv2.putText(
                vis,
                f"{cls} {method} {conf:.2f}",
                (max(0, x0), max(20, y0 - 6)),
                cv2.FONT_HERSHEY_SIMPLEX,
                0.5,
                (0, 255, 255),
                2,
            )
            crop = vis[80:240, 0 : min(1100, vis.shape[1])]
            cv2.imwrite(str(debug / f"class_match_{cls}.png"), crop)
        except Exception as exc:  # noqa: BLE001
            logger.debug("class match debug save failed: {}", exc)

    def select_class(self, image: np.ndarray | None = None, class_name: str | None = None) -> bool:
        """SIFT/ORB 匹配职阶图标中心并点击（不用固定点）。"""
        cls = (class_name or self.class_filter).lower()
        if image is None:
            image = self.nav.screenshot()
        try:
            cx, cy, how, conf = self._resolve_class_click(image, cls)
        except ValueError as exc:
            logger.warning("职阶选择失败: {}", exc)
            return False
        self.nav.click_xy(cx, cy, random_offset=0)
        logger.info("职阶筛选 {} via {} conf={:.3f} @({},{})", cls, how, conf, cx, cy)
        time.sleep(0.85)
        self._class_clicked = True
        return True

    # ------------------------------------------------------------------
    # 列表滚动 / 刷新
    # ------------------------------------------------------------------

    def scroll_list_slow(self) -> None:
        """慢速上滑列表（露出下方助战），等稳定。

        助战列表技能直接从行内读（read_skills_from_row），不长按详情。
        """
        x1, y1 = int(self.scroll_start[0]), int(self.scroll_start[1])
        x2, y2 = int(self.scroll_end[0]), int(self.scroll_end[1])
        self.nav.swipe_logic(x1, y1, x2, y2, duration_ms=self.scroll_duration_ms)
        self.scrolls_done += 1
        logger.info(
            "助战列表慢滑 #{} duration={}ms settle={:.2f}s",
            self.scrolls_done,
            self.scroll_duration_ms,
            self.scroll_settle_sec,
        )
        time.sleep(self.scroll_settle_sec)

    def click_list_refresh(self, image: np.ndarray | None = None) -> bool:
        """点击「列表更新」，并在确认弹窗点「是」。"""
        if image is None:
            image = self.nav.screenshot()
        # 模板
        clicked = self.nav.click_template(
            image,
            ["ui.support_list_refresh", "ui.list_refresh"],
            threshold=0.62,
        )
        if not clicked:
            # 固定点：列表更新按钮中心（从实机校准）
            self.nav.click_xy(1350, 150, random_offset=0)
            clicked = True
            logger.info("列表更新(固定点)")
        else:
            logger.info("列表更新(模板)")
        self.refreshes_done += 1
        time.sleep(0.6)
        # 确认弹窗：「将更新助战选择…是否确认执行？」→ 点「是」
        self._confirm_list_refresh_dialog()
        time.sleep(self.refresh_settle_sec)
        return True

    def _confirm_list_refresh_dialog(self) -> None:
        """列表更新确认框点「是」（右侧按钮）。"""
        img = self.nav.screenshot()
        # 优先模板
        if self.nav.click_template(
            img,
            ["ui.confirm_yes", "ui.confirm_button", "ui.yes_button"],
            threshold=0.62,
        ):
            logger.info("列表更新确认：模板点「是」")
            time.sleep(0.5)
            return
        # 固定：弹窗右侧「是」中心（1920×1080 实机校准）
        for x, y in ((1256, 831), (1180, 830), (1250, 820)):
            self.nav.click_xy(x, y, random_offset=0)
            logger.info("列表更新确认：固定点「是」@({},{})", x, y)
            time.sleep(0.5)
            img2 = self.nav.screenshot()
            still = self.nav.find_template(img2, "ui.confirm_yes", threshold=0.72)
            no = self.nav.find_template(img2, "ui.confirm_no", threshold=0.72)
            if (still is None or not still.found) and (no is None or not no.found):
                break

    # ------------------------------------------------------------------
    # 从者识别（默认 SIFT/ORB；职阶已筛选，不做剑/狂脸级区分）
    # ------------------------------------------------------------------

    def _face_column_gray(self, image: np.ndarray) -> tuple[np.ndarray, int, int] | None:
        """裁头像列 ROI 灰度，返回 (gray, offset_x, offset_y)。"""
        rx, ry, rw, rh = self.face_column_roi
        ih, iw = image.shape[:2]
        x0 = max(0, rx)
        y0 = max(0, ry)
        x1 = min(iw, rx + rw)
        y1 = min(ih, ry + rh)
        region = image[y0:y1, x0:x1]
        if region.size == 0:
            return None
        return cv2.cvtColor(region, cv2.COLOR_BGR2GRAY), x0, y0

    def _match_face_sift(
        self,
        scene_g: np.ndarray,
        tmpl_g: np.ndarray,
        off_x: int,
        off_y: int,
        tname: str,
        ih: int,
    ) -> _FaceHit | None:
        """SIFT + Lowe ratio + RANSAC；职阶已筛，仅认从者外观。"""
        if not hasattr(cv2, "SIFT_create"):
            return None
        sift = cv2.SIFT_create(
            nfeatures=600, contrastThreshold=0.02, edgeThreshold=15
        )
        kp_t, des_t = sift.detectAndCompute(tmpl_g, None)
        kp_s, des_s = sift.detectAndCompute(scene_g, None)
        if (
            des_t is None
            or des_s is None
            or len(kp_t) < 4
            or len(kp_s) < 4
        ):
            return None
        flann = cv2.FlannBasedMatcher(
            dict(algorithm=1, trees=5), dict(checks=64)
        )
        try:
            pairs = flann.knnMatch(des_t, des_s, k=2)
        except cv2.error:
            bf = cv2.BFMatcher(cv2.NORM_L2)
            pairs = bf.knnMatch(des_t, des_s, k=2)
        good: list[Any] = []
        for pair in pairs:
            if len(pair) != 2:
                continue
            m, n = pair
            if m.distance < 0.75 * n.distance:
                good.append(m)
        if len(good) < FACE_SIFT_MIN_GOOD:
            return None
        src = np.float32([kp_t[m.queryIdx].pt for m in good]).reshape(-1, 1, 2)
        dst = np.float32([kp_s[m.trainIdx].pt for m in good]).reshape(-1, 1, 2)
        H, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
        if mask is None:
            return None
        inliers = int(mask.ravel().sum())
        if inliers < FACE_SIFT_MIN_INLIERS:
            return None
        inl = mask.ravel().astype(bool)
        pts = dst.reshape(-1, 2)[inl]
        cx = float(np.median(pts[:, 0]))
        cy = float(np.median(pts[:, 1]))
        conf = float(inliers / max(len(good), 1))
        # 略抬 live/strip 模板（实机裁条特征更贴列表）
        if "support_live" in tname or "fga" in tname or "_strip" in tname:
            conf = min(1.0, conf + 0.05)
        # 内点够多时允许 conf 略低于阈值（inlier 比受 good 膨胀影响）
        if conf < self.face_threshold:
            if inliers < max(FACE_SIFT_MIN_INLIERS + 4, 8):
                return None
            conf = max(conf, self.face_threshold)
        th0, tw0 = tmpl_g.shape[:2]
        tw, th = tw0, th0
        if H is not None:
            try:
                corners = np.float32(
                    [[0, 0], [tw0, 0], [tw0, th0], [0, th0]]
                ).reshape(-1, 1, 2)
                proj = cv2.perspectiveTransform(corners, H)
                pw = float(proj[:, 0, 0].max() - proj[:, 0, 0].min())
                ph = float(proj[:, 0, 1].max() - proj[:, 0, 1].min())
                if 24 < pw < 280 and 24 < ph < 280:
                    tw, th = int(pw), int(ph)
            except cv2.error:
                pass
        abs_x = off_x + int(round(cx - tw / 2))
        abs_y = off_y + int(round(cy - th / 2))
        abs_x = max(0, abs_x)
        abs_y = max(0, abs_y)
        row_y0 = max(self.list_roi[1], abs_y - 20)
        row_y1 = min(ih, abs_y + th + 160)
        return _FaceHit(
            conf=conf,
            location=(abs_x, abs_y),
            size=(tw, th),
            template=f"{tname}|sift|g{len(good)}|i{inliers}",
            row_y0=row_y0,
            row_y1=row_y1,
        )

    def _match_face_orb(
        self,
        scene_g: np.ndarray,
        tmpl_g: np.ndarray,
        off_x: int,
        off_y: int,
        tname: str,
        ih: int,
    ) -> _FaceHit | None:
        """ORB 多尺度 + Hamming + Lowe ratio + RANSAC（压假匹配）。"""
        if not hasattr(cv2, "ORB_create"):
            return None
        orb = cv2.ORB_create(
            nfeatures=700,
            scaleFactor=1.2,
            nlevels=8,
            edgeThreshold=7,
            patchSize=15,
        )
        kp_s, des_s = orb.detectAndCompute(scene_g, None)
        if des_s is None or len(kp_s) < 4:
            return None
        best: _FaceHit | None = None
        best_score = 0  # inliers
        th0, tw0 = tmpl_g.shape[:2]
        # 列表立绘尺度跨度大：Atlas 128 → 列表 ~150–220
        for sc in (0.40, 0.55, 0.70, 0.85, 1.0, 1.2, 1.4, 1.7, 2.0):
            tw = max(20, int(tw0 * sc))
            th = max(20, int(th0 * sc))
            if th >= scene_g.shape[0] or tw >= scene_g.shape[1]:
                continue
            t = cv2.resize(tmpl_g, (tw, th), interpolation=cv2.INTER_AREA)
            kp_t, des_t = orb.detectAndCompute(t, None)
            if des_t is None or len(kp_t) < 4:
                continue
            bf = cv2.BFMatcher(cv2.NORM_HAMMING, crossCheck=False)
            try:
                pairs = bf.knnMatch(des_t, des_s, k=2)
            except cv2.error:
                continue
            good: list[Any] = []
            for pair in pairs:
                if len(pair) != 2:
                    continue
                m, n = pair
                if m.distance < 0.75 * n.distance:
                    good.append(m)
            if len(good) < FACE_ORB_MIN_GOOD:
                continue
            src = np.float32([kp_t[m.queryIdx].pt for m in good]).reshape(-1, 1, 2)
            dst = np.float32([kp_s[m.trainIdx].pt for m in good]).reshape(-1, 1, 2)
            H, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
            if mask is None:
                continue
            inliers = int(mask.ravel().sum())
            if inliers < FACE_ORB_MIN_GOOD:
                continue
            inl = mask.ravel().astype(bool)
            pts = dst.reshape(-1, 2)[inl]
            # 点云过于发散 → 假匹配（整列噪声）
            if float(np.std(pts[:, 1])) > 90 or float(np.std(pts[:, 0])) > 80:
                continue
            cx = float(np.median(pts[:, 0]))
            cy = float(np.median(pts[:, 1]))
            conf = float(inliers / max(len(good), 1))
            conf = min(1.0, conf * min(1.0, inliers / 12.0) + min(0.25, inliers / 40.0))
            if "support_live" in tname or "fga" in tname or "_strip" in tname:
                conf = min(1.0, conf + 0.05)
            if conf < self.face_threshold and inliers < FACE_ORB_MIN_GOOD + 6:
                continue
            if conf < self.face_threshold:
                conf = max(conf, self.face_threshold)
            # 用单应估计框
            box_w, box_h = tw, th
            if H is not None:
                try:
                    corners = np.float32(
                        [[0, 0], [tw, 0], [tw, th], [0, th]]
                    ).reshape(-1, 1, 2)
                    proj = cv2.perspectiveTransform(corners, H)
                    pw = float(proj[:, 0, 0].max() - proj[:, 0, 0].min())
                    ph = float(proj[:, 0, 1].max() - proj[:, 0, 1].min())
                    if 24 < pw < 280 and 24 < ph < 280:
                        box_w, box_h = int(pw), int(ph)
                except cv2.error:
                    pass
            abs_x = off_x + int(round(cx - box_w / 2))
            abs_y = off_y + int(round(cy - box_h / 2))
            abs_x = max(0, abs_x)
            abs_y = max(0, abs_y)
            row_y0 = max(self.list_roi[1], abs_y - 20)
            row_y1 = min(ih, abs_y + box_h + 160)
            hit = _FaceHit(
                conf=conf,
                location=(abs_x, abs_y),
                size=(box_w, box_h),
                template=f"{tname}|orb|g{len(good)}|i{inliers}|sc{sc:.2f}",
                row_y0=row_y0,
                row_y1=row_y1,
            )
            if inliers > best_score or (
                inliers == best_score and best is not None and conf > best.conf
            ):
                best_score = inliers
                best = hit
        return best

    def _match_faces_tm(
        self,
        scene_g: np.ndarray,
        off_x: int,
        off_y: int,
        ih: int,
    ) -> list[_FaceHit]:
        """TM_CCOEFF 回退（FGA 风格；职阶已筛，不做蓝发加权）。"""
        hits: list[_FaceHit] = []
        for tname, tmpl_bgr in self._face_templates:
            tmpl_gray = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
            th0, tw0 = tmpl_gray.shape[:2]
            for sc in self.face_scales:
                tw, th = max(16, int(tw0 * sc)), max(16, int(th0 * sc))
                if th >= scene_g.shape[0] or tw >= scene_g.shape[1]:
                    continue
                tmpl = cv2.resize(tmpl_gray, (tw, th), interpolation=cv2.INTER_AREA)
                try:
                    res = cv2.matchTemplate(scene_g, tmpl, cv2.TM_CCOEFF_NORMED)
                except cv2.error:
                    continue
                _min_v, max_v, _min_l, max_l = cv2.minMaxLoc(res)
                conf = float(max_v)
                if conf != conf or conf < self.face_threshold:
                    continue
                xb, yb = int(max_l[0]), int(max_l[1])
                abs_x = off_x + xb
                abs_y = off_y + yb
                row_y0 = max(self.list_roi[1], abs_y - 20)
                row_y1 = min(ih, abs_y + th + 160)
                hits.append(
                    _FaceHit(
                        conf=conf,
                        location=(abs_x, abs_y),
                        size=(tw, th),
                        template=f"{tname}|tm|{conf:.2f}",
                        row_y0=row_y0,
                        row_y1=row_y1,
                    )
                )
        return hits

    def _match_faces_in_image(self, image: np.ndarray) -> list[_FaceHit]:
        """在头像列 ROI 内匹配从者脸。

        默认 SIFT/ORB（``face_match_method: auto``）：
        职阶已由 class_filter 点选，列表里只需识别目标从者，
        不必再做剑阶/狂阶脸级区分。
        """
        if not self._face_templates:
            return []
        col = self._face_column_gray(image)
        if col is None:
            return []
        scene_g, off_x, off_y = col
        ih = image.shape[0]
        method = self.face_match_method
        hits: list[_FaceHit] = []

        # 优先实机/strip 模板再 Atlas（加载顺序已排好，最多扫前 12 张加速）
        templates = self._face_templates[:12]

        if method in ("auto", "sift"):
            for tname, tmpl_bgr in templates:
                tmpl_g = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
                hit = self._match_face_sift(
                    scene_g, tmpl_g, off_x, off_y, tname, ih
                )
                if hit is not None:
                    hits.append(hit)
            if hits and method == "sift":
                return self._nms_face_hits(hits)
            if hits and method == "auto":
                # auto：SIFT 已有命中则不必再跑 ORB/TM
                logger.debug(
                    "脸 SIFT 命中 {} 个 best={:.3f}",
                    len(hits),
                    max(h.conf for h in hits),
                )
                return self._nms_face_hits(hits)

        if method in ("auto", "orb"):
            for tname, tmpl_bgr in templates:
                tmpl_g = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
                hit = self._match_face_orb(
                    scene_g, tmpl_g, off_x, off_y, tname, ih
                )
                if hit is not None:
                    hits.append(hit)
            if hits and method in ("orb", "auto"):
                if method == "auto":
                    logger.debug(
                        "脸 ORB 命中 {} 个 best={:.3f}",
                        len(hits),
                        max(h.conf for h in hits),
                    )
                return self._nms_face_hits(hits)

        if method in ("auto", "tm"):
            hits.extend(self._match_faces_tm(scene_g, off_x, off_y, ih))

        return self._nms_face_hits(hits)

    @staticmethod
    def _nms_face_hits(hits: list[_FaceHit]) -> list[_FaceHit]:
        """按 y 邻近去重，保留 conf 最高。"""
        hits = sorted(hits, key=lambda h: h.conf, reverse=True)
        kept: list[_FaceHit] = []
        for h in hits:
            if any(abs(h.location[1] - k.location[1]) < 80 for k in kept):
                continue
            kept.append(h)
        return kept

    def _stats_ok(self, level: int | None, skills: list[int] | None) -> tuple[bool, str]:
        if self.min_level > 0:
            if level is None:
                if self.require_stats:
                    return False, "level_unread"
            elif level < self.min_level:
                return False, f"level_{level}<{self.min_level}"
        if self.skill_min:
            if skills is None:
                if self.require_stats:
                    return False, "skills_unread"
            else:
                for i, need in enumerate(self.skill_min):
                    got = skills[i] if i < len(skills) else 0
                    if need > 0 and got < need:
                        return False, f"skill{i+1}_{got}<{need}"
        return True, "ok"

    def find_best_candidate(self, image: np.ndarray) -> tuple[_FaceHit | None, int | None, list[int] | None, str]:
        """当前画面找最佳符合要求的从者。"""
        hits = self._match_faces_in_image(image)
        if not hits:
            return None, None, None, "no_face"

        best: _FaceHit | None = None
        best_level: int | None = None
        best_skills: list[int] | None = None
        best_reason = "no_pass"

        for hit in hits:
            # 整行用于读等级技能（助战列表技能直接从行内读，不长按详情）
            row = image[hit.row_y0 : hit.row_y1, 30:1600]
            level = read_level_from_row(
                image[hit.location[1] : hit.location[1] + hit.size[1] + 40, 40:240]
            )
            if level is None:
                level = read_level_from_row(row)
            skills = read_skills_from_row(row)
            ok, reason = self._stats_ok(level, skills)
            logger.info(
                "候选 {} conf={:.3f} lv={} sk={} -> {}",
                hit.template,
                hit.conf,
                level,
                skills,
                reason,
            )
            if not ok:
                continue
            if best is None or hit.conf > best.conf:
                best = hit
                best_level = level
                best_skills = skills
                best_reason = reason

        if best is None:
            # 仅当置信度足够高时才允许「仅脸」放宽属性
            strong = self.face_threshold + 0.12
            if not self.require_stats and hits and hits[0].conf >= strong:
                h = hits[0]
                row = image[h.row_y0 : h.row_y1, 30:1600]
                return h, read_level_from_row(row), read_skills_from_row(row), "face_only"
            return None, None, None, best_reason
        return best, best_level, best_skills, best_reason

    # ------------------------------------------------------------------
    # 主流程
    # ------------------------------------------------------------------

    def select(
        self,
        image: np.ndarray | None = None,
        *,
        ensure_class: bool = True,
    ) -> SupportPickResult:
        """执行完整助战选择：职阶 → 搜索/滑动 → 刷新 → 点击。"""
        if not self.enabled:
            return SupportPickResult(success=False, reason="disabled")

        if not self._face_templates:
            self._load_face_templates()
        if not self._face_templates:
            return SupportPickResult(
                success=False,
                servant_id=self.servant_id,
                reason="no_face_templates",
            )

        if image is None:
            image = self.nav.screenshot()

        if ensure_class and not self._class_clicked:
            self.select_class(image)
            image = self.nav.screenshot()

        total_scrolls = 0
        for refresh_i in range(self.max_list_refresh + 1):
            # 每个刷新周期内慢滑搜索
            stagnant = 0
            prev_sig: float | None = None
            for scroll_i in range(self.max_scrolls_per_refresh + 1):
                image = self.nav.screenshot() if scroll_i > 0 or refresh_i > 0 else image
                hit, level, skills, reason = self.find_best_candidate(image)
                if hit is not None:
                    cx = hit.location[0] + hit.size[0] // 2
                    cy = hit.location[1] + hit.size[1] // 2
                    # 行太靠底时上移，避免点到底部 UI
                    ih = int(image.shape[0])
                    if cy > ih - 120:
                        cy = max(hit.location[1] + 40, ih - 180)
                    # 脸区偏左时略右移进立绘中心
                    if cx < 80:
                        cx = min(180, hit.location[0] + max(40, hit.size[0] // 2))
                    self.nav.click_xy(cx, cy, random_offset=2)
                    logger.info(
                        "选中助战 {} conf={:.3f} lv={} sk={} @({},{})",
                        self.servant_name,
                        hit.conf,
                        level,
                        skills,
                        cx,
                        cy,
                    )
                    # debug
                    self._save_debug_pick(image, hit, cx, cy)
                    time.sleep(self.after_select_sec)
                    # 仍在列表则再点一次脸中心（动画/未命中）
                    try:
                        img_chk = self.nav.screenshot()
                        if self.is_support_screen(img_chk):
                            self.nav.click_xy(cx, cy, random_offset=1)
                            time.sleep(0.8)
                    except Exception:  # noqa: BLE001
                        pass
                    return SupportPickResult(
                        success=True,
                        servant_id=self.servant_id,
                        confidence=hit.conf,
                        level=level,
                        skills=skills,
                        click=(cx, cy),
                        reason=reason,
                        scrolls=total_scrolls,
                        refreshes=refresh_i,
                    )

                # 未找到：检测列表是否还能滑
                if scroll_i >= self.max_scrolls_per_refresh:
                    break
                # 列表指纹：滑不动则提前结束本轮
                sig = self._list_signature(image)
                if prev_sig is not None and abs(sig - prev_sig) < 1.5:
                    stagnant += 1
                else:
                    stagnant = 0
                prev_sig = sig
                if stagnant >= 2:
                    logger.info("列表已到底（指纹不变），停止滑动")
                    break

                self.scroll_list_slow()
                total_scrolls += 1

            # 本轮刷完 → 列表更新
            if refresh_i < self.max_list_refresh:
                logger.info("本轮未找到 {}，点击列表更新 ({}/{})", self.servant_name, refresh_i + 1, self.max_list_refresh)
                self.click_list_refresh()
                # 刷新后重新点职阶（列表更新可能重置筛选）
                img2 = self.nav.screenshot()
                self.select_class(img2)
                self._class_clicked = True
                image = self.nav.screenshot()

        return SupportPickResult(
            success=False,
            servant_id=self.servant_id,
            reason="not_found_after_scroll_refresh",
            scrolls=total_scrolls,
            refreshes=self.refreshes_done,
        )

    def _list_signature(self, image: np.ndarray) -> float:
        """列表区域简单指纹，用于判断是否滑到底。"""
        rx, ry, rw, rh = self.list_roi
        crop = image[ry : ry + rh, rx : rx + min(rw, 400)]
        if crop.size == 0:
            return 0.0
        small = cv2.resize(cv2.cvtColor(crop, cv2.COLOR_BGR2GRAY), (64, 64))
        return float(small.mean() + small.std() * 0.1)

    def _save_debug_pick(self, image: np.ndarray, hit: _FaceHit, cx: int, cy: int) -> None:
        try:
            debug_dir = get_project_root() / "assets" / "debug"
            debug_dir.mkdir(parents=True, exist_ok=True)
            vis = image.copy()
            x, y = hit.location
            w, h = hit.size
            cv2.rectangle(vis, (x, y), (x + w, y + h), (0, 255, 0), 2)
            cv2.circle(vis, (cx, cy), 10, (0, 0, 255), 2)
            cv2.putText(
                vis,
                f"{hit.template}:{hit.conf:.2f}",
                (x, max(20, y - 8)),
                cv2.FONT_HERSHEY_SIMPLEX,
                0.5,
                (0, 255, 0),
                1,
            )
            cv2.imwrite(str(debug_dir / "support_pick.png"), vis)
        except Exception as exc:  # noqa: BLE001
            logger.debug("debug pick save failed: {}", exc)
