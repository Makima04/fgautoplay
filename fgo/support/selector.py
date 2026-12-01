"""Class filter + face template match, stats filter, one support action per tick."""

from __future__ import annotations

import logging
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import cv2
import numpy as np

from fgo.detect.detect import Detect
from fgo.detect.template import assets_dir, find, load_template
from fgo.support.config import SupportConfig, load_support_config
from fgo.support.digits import (
    _get_pponnxcr,
    read_level_from_row,
    read_row_level_by_anchor,
    read_row_skills_by_anchor,
    read_skills_from_row,
    read_support_rows_ocr,
    servant_name_matches,
)

logger = logging.getLogger("fgo.support")

Point = tuple[int, int]
TapFn = Callable[[Point], object]
SwipeFn = Callable[[Point, Point], object]


def _act(name: str, pos: Point | None = None, stop: str | None = None):
    from fgo.scene.actions import Act

    return Act(name, pos, stop=stop)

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

CLASS_SIFT_MIN_GOOD = 6
CLASS_SIFT_MIN_INLIERS = 5
CLASS_ORB_MIN_GOOD = 8
FACE_SIFT_MIN_GOOD = 5
FACE_SIFT_MIN_INLIERS = 4
FACE_ORB_MIN_GOOD = 6

# 1920×1080 → 1280×720
ROW_X0, ROW_X1 = 20, 1067
LEVEL_X0, LEVEL_X1 = 27, 160
LEVEL_EXTRA_H = 27
BOTTOM_GUARD = 80
BOTTOM_LIFT = 120
LEFT_GUARD = 53
LEFT_NUDGE = 120
FACE_NMS_DY = 53
ROW_PAD_TOP = 13
ROW_PAD_BOTTOM = 107
CLASS_BAR_SNAP = 23
CLASS_ORB_SCALES = (0.30, 0.35, 0.42, 0.50, 0.58, 0.65)
CLASS_UI_SCALE = 2 / 3
REFRESH_ROI = (640, 0, 1280, 180)
SUPPORT_LOST = "support_lost"


@dataclass
class SupportPickResult:
    success: bool
    servant_id: str = ""
    confidence: float = 0.0
    level: int | None = None
    skills: list[int] | None = None
    np_level: int | None = None
    click: Point | None = None
    reason: str = ""
    scrolls: int = 0
    refreshes: int = 0


@dataclass
class FaceHit:
    conf: float
    location: Point
    size: tuple[int, int]
    template: str
    row_y0: int
    row_y1: int
    np_level: int | None = None


class SupportPicker:
    """Tick-sized support picker. Callers pass tap/swipe; no Device handle."""

    def __init__(
        self,
        config: SupportConfig | None = None,
        *,
        class_clicked: bool = False,
        assets: Path | None = None,
    ) -> None:
        self.cfg = config if config is not None else load_support_config()
        self.assets = Path(assets) if assets is not None else assets_dir("CN")
        self._skip_class = class_clicked
        self._face_templates: list[tuple[str, np.ndarray]] = []
        self._class_templates: dict[str, np.ndarray] = {}
        self._refresh_path = self.assets / "support_list_refresh.png"
        self._load_face_templates()
        self._load_class_templates()
        self.reset()

    def reset(self) -> None:
        self._class_clicked = self._skip_class
        self._phase = "search" if self._class_clicked else "need_class"
        self._class_tries = 0
        self._scrolls = 0
        self._refreshes = 0
        self._refresh_misses = 0
        self._prev_sig: float | None = None
        self._stagnant = 0
        self.last: SupportPickResult | None = None

    # ------------------------------------------------------------------
    # templates
    # ------------------------------------------------------------------

    def _append_face_bgr(self, name: str, image: np.ndarray, *, is_live: bool = False) -> bool:
        if image is None or image.size == 0:
            return False
        if image.ndim == 3 and image.shape[2] == 4:
            bgr = image[:, :, :3].astype(np.float32)
            alpha = (image[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
            image = (bgr * alpha + np.full_like(bgr, 35.0) * (1.0 - alpha)).astype(np.uint8)
        elif image.ndim == 2:
            image = cv2.cvtColor(image, cv2.COLOR_GRAY2BGR)
        h, w = image.shape[:2]
        is_strip = "_strip" in name or (h < 90 and w > h * 1.4)
        # Square wiki / live faces do not match the list. Keep the eye band only.
        if not is_strip and min(h, w) >= 80:
            image = image[int(h * 0.28) : int(h * 0.72), int(w * 0.10) : int(w * 0.90)]
            if image.size == 0:
                return False
            h, w = image.shape[:2]
            is_strip = True
        if is_live:
            if max(h, w) > 200:
                scale = 180.0 / max(h, w)
                image = cv2.resize(
                    image, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
                )
        elif is_strip:
            if w > 200:
                scale = 160.0 / w
                image = cv2.resize(
                    image, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
                )
        elif max(h, w) > 140:
            scale = 120.0 / max(h, w)
            image = cv2.resize(
                image, (int(w * scale), int(h * scale)), interpolation=cv2.INTER_AREA
            )
        if min(image.shape[:2]) < 20:
            return False
        margin = 1 if (is_strip or is_live) else max(2, int(min(image.shape[:2]) * 0.06))
        image = image[margin : image.shape[0] - margin, margin : image.shape[1] - margin]
        if image.size == 0:
            return False
        self._face_templates.append((name, image))
        return True

    def _load_face_templates(self) -> None:
        base = self.assets / "servants" / self.cfg.servant_id
        if not base.is_dir():
            logger.warning("servant dir missing: %s", base)
            return

        def _rank(path: Path) -> tuple[int, str]:
            name = path.name.lower()
            if "card" in name or "portrait" in name or "fgopy" in name:
                return (99, name)
            if "support_live" in name or "face_support" in name:
                return (-1, name)
            if "_strip" in name:
                return (0, name)
            if "_center" in name:
                return (1, name)
            if name.startswith("face"):
                return (2, name)
            return (50, name)

        ordered: list[Path] = []
        seen: set[str] = set()
        for path in sorted(base.glob("face*.png"), key=_rank):
            if _rank(path)[0] >= 90 or path.name in seen:
                continue
            seen.add(path.name)
            ordered.append(path)
        loaded = 0
        for path in ordered[:8]:
            image = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
            if image is None:
                continue
            is_live = "support_live" in path.name.lower() or "face_support" in path.name.lower()
            if self._append_face_bgr(path.stem, image, is_live=is_live):
                loaded += 1
        logger.info("faces servant=%s count=%s", self.cfg.servant_id, loaded)

    def _load_class_templates(self) -> None:
        self._class_templates.clear()
        class_dir = self.assets / "class"
        loaded = 0
        for cls in CLASS_IDS:
            path = class_dir / f"{cls}.png"
            if not path.is_file():
                continue
            image = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
            if image is None:
                continue
            if image.ndim == 3 and image.shape[2] == 4:
                bgr = image[:, :, :3].astype(np.float32)
                alpha = (image[:, :, 3].astype(np.float32) / 255.0)[:, :, None]
                bg = np.full_like(bgr, [50.0, 40.0, 30.0])
                image = (bgr * alpha + bg * (1.0 - alpha)).astype(np.uint8)
            elif image.ndim == 2:
                image = cv2.cvtColor(image, cv2.COLOR_GRAY2BGR)
            h, w = image.shape[:2]
            image = cv2.resize(
                image,
                (max(24, int(w * CLASS_UI_SCALE)), max(24, int(h * CLASS_UI_SCALE))),
                interpolation=cv2.INTER_AREA,
            )
            h, w = image.shape[:2]
            margin = max(2, int(min(h, w) * 0.06))
            image = image[margin : h - margin, margin : w - margin]
            if min(image.shape[:2]) < 24:
                continue
            self._class_templates[cls] = image
            loaded += 1
        logger.info("class templates count=%s ids=%s", loaded, list(self._class_templates))

    # ------------------------------------------------------------------
    # class match
    # ------------------------------------------------------------------

    def _crop_xyxy(
        self, image: np.ndarray, roi: tuple[int, int, int, int]
    ) -> tuple[np.ndarray, int, int] | None:
        x1, y1, x2, y2 = roi
        ih, iw = image.shape[:2]
        x1 = max(0, min(int(x1), iw))
        y1 = max(0, min(int(y1), ih))
        x2 = max(x1, min(int(x2), iw))
        y2 = max(y1, min(int(y2), ih))
        region = image[y1:y2, x1:x2]
        if region.size == 0:
            return None
        return region, x1, y1

    def _class_bar_gray(self, image: np.ndarray) -> tuple[np.ndarray, int, int] | None:
        rx, ry, rw, rh = self.cfg.class_bar_roi
        cropped = self._crop_xyxy(image, (rx, ry, rx + rw, ry + rh))
        if cropped is None:
            return None
        region, x0, y0 = cropped
        return cv2.cvtColor(region, cv2.COLOR_BGR2GRAY), x0, y0

    def _face_column_gray(self, image: np.ndarray) -> tuple[np.ndarray, int, int] | None:
        cropped = self._crop_xyxy(image, self.cfg.face_column_roi)
        if cropped is None:
            return None
        region, x0, y0 = cropped
        return cv2.cvtColor(region, cv2.COLOR_BGR2GRAY), x0, y0

    def _get_class_tmpl_gray(self, cls: str) -> np.ndarray | None:
        tmpl = self._class_templates.get(cls)
        if tmpl is None:
            return None
        return cv2.GaussianBlur(cv2.cvtColor(tmpl, cv2.COLOR_BGR2GRAY), (3, 3), 0)

    def _match_class_sift(
        self, bar_g: np.ndarray, tmpl_g: np.ndarray, off_x: int, off_y: int
    ) -> dict[str, Any] | None:
        if not hasattr(cv2, "SIFT_create"):
            return None
        sift = cv2.SIFT_create(nfeatures=500, contrastThreshold=0.02, edgeThreshold=20)
        kp_t, des_t = sift.detectAndCompute(tmpl_g, None)
        kp_b, des_b = sift.detectAndCompute(bar_g, None)
        if des_t is None or des_b is None or len(kp_t) < 4 or len(kp_b) < 4:
            return None
        flann = cv2.FlannBasedMatcher(dict(algorithm=1, trees=5), dict(checks=64))
        try:
            pairs = flann.knnMatch(des_t, des_b, k=2)
        except cv2.error:
            pairs = cv2.BFMatcher(cv2.NORM_L2).knnMatch(des_t, des_b, k=2)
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
        _h, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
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
        pts = dst.reshape(-1, 2)[mask.ravel().astype(bool)]
        cx = float(np.median(pts[:, 0])) + off_x
        cy = float(np.median(pts[:, 1])) + off_y
        bar_cy = off_y + bar_g.shape[0] // 2
        if abs(cy - bar_cy) > CLASS_BAR_SNAP:
            cy = float(bar_cy)
        conf = inliers / max(len(good), 1)
        size = (56, 56)
        th, tw = tmpl_g.shape[:2]
        if _h is not None:
            try:
                corners = np.float32([[0, 0], [tw, 0], [tw, th], [0, th]]).reshape(-1, 1, 2)
                proj = cv2.perspectiveTransform(corners, _h)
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
        for scale in CLASS_ORB_SCALES:
            tw = max(24, int(tmpl_g.shape[1] * scale))
            th = max(24, int(tmpl_g.shape[0] * scale))
            if th >= bar_g.shape[0] or tw >= bar_g.shape[1]:
                continue
            scaled = cv2.resize(tmpl_g, (tw, th), interpolation=cv2.INTER_AREA)
            kp_t, des_t = orb.detectAndCompute(scaled, None)
            if des_t is None or len(kp_t) < 4:
                continue
            try:
                pairs = cv2.BFMatcher(cv2.NORM_HAMMING, crossCheck=False).knnMatch(des_t, des_b, k=2)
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
            if abs(cy - bar_cy) > CLASS_BAR_SNAP:
                cy = float(bar_cy)
            cand = {
                "method": "orb",
                "ok": True,
                "cx": int(round(cx)),
                "cy": int(round(cy)),
                "conf": min(1.0, len(good) / 40.0),
                "n_good": len(good),
                "inliers": len(good),
                "size": (tw, th),
                "scale": scale,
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
        cls = cls.lower()
        tmpl_g = self._get_class_tmpl_gray(cls)
        if tmpl_g is None:
            return None
        bar = self._class_bar_gray(image)
        if bar is None:
            return None
        bar_g, off_x, off_y = bar
        thr = float(self.cfg.class_threshold if threshold is None else threshold)
        method = self.cfg.class_match_method
        results: list[dict[str, Any]] = []
        if method in ("auto", "sift"):
            found = self._match_class_sift(bar_g, tmpl_g, off_x, off_y)
            if found is not None:
                results.append(found)
        if method in ("auto", "orb"):
            if method == "orb" or not any(item.get("ok") for item in results):
                found = self._match_class_orb(bar_g, tmpl_g, off_x, off_y)
                if found is not None:
                    results.append(found)
        ok = [item for item in results if item.get("ok")]
        if not ok:
            return None
        best = max(ok, key=lambda item: (int(item.get("inliers") or 0), float(item.get("conf") or 0)))
        conf = float(best["conf"])
        if conf < thr and int(best.get("inliers") or 0) < CLASS_SIFT_MIN_INLIERS + 2:
            if int(best.get("inliers") or 0) < CLASS_SIFT_MIN_INLIERS:
                return None
        return (
            int(best["cx"]),
            int(best["cy"]),
            conf,
            tuple(best.get("size") or (56, 56)),
            str(best.get("method") or "feat"),
        )

    def _resolve_class_click(self, image: np.ndarray, cls: str) -> tuple[int, int, str, float]:
        cls = cls.lower()
        if cls not in CLASS_IDS:
            raise ValueError(f"unknown class {cls}")
        hit = self._match_class_icon(image, cls)
        if hit is None:
            hit = self._match_class_icon(
                image, cls, threshold=max(0.30, self.cfg.class_threshold - 0.15)
            )
        if hit is None:
            raise ValueError(f"class match failed: {cls}")
        cx, cy, conf, size, method = hit
        for other in CLASS_IDS:
            if other == cls or other not in self._class_templates:
                continue
            other_hit = self._match_class_icon(image, other, threshold=0.30)
            if other_hit is None:
                continue
            ocx, _ocy, oconf, _osize, omethod = other_hit
            if abs(ocx - cx) < 35 and oconf > conf + 0.05:
                raise ValueError(
                    f"class collision {cls} {method} {conf:.3f}@({cx},{cy}) "
                    f"vs {other} {omethod} {oconf:.3f}@({ocx},{_ocy})"
                )
        logger.info(
            "class %s method=%s conf=%.3f size=%s center=(%s,%s)",
            cls,
            method,
            conf,
            size,
            cx,
            cy,
        )
        return cx, cy, f"{method}:class_{cls}", conf

    # ------------------------------------------------------------------
    # face match
    # ------------------------------------------------------------------

    def _match_face_sift(
        self,
        scene_g: np.ndarray,
        tmpl_g: np.ndarray,
        off_x: int,
        off_y: int,
        tname: str,
        ih: int,
    ) -> FaceHit | None:
        if not hasattr(cv2, "SIFT_create"):
            return None
        sift = cv2.SIFT_create(nfeatures=600, contrastThreshold=0.02, edgeThreshold=15)
        kp_t, des_t = sift.detectAndCompute(tmpl_g, None)
        kp_s, des_s = sift.detectAndCompute(scene_g, None)
        if des_t is None or des_s is None or len(kp_t) < 4 or len(kp_s) < 4:
            return None
        flann = cv2.FlannBasedMatcher(dict(algorithm=1, trees=5), dict(checks=64))
        try:
            pairs = flann.knnMatch(des_t, des_s, k=2)
        except cv2.error:
            pairs = cv2.BFMatcher(cv2.NORM_L2).knnMatch(des_t, des_s, k=2)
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
        homography, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
        if mask is None:
            return None
        inliers = int(mask.ravel().sum())
        if inliers < FACE_SIFT_MIN_INLIERS:
            return None
        pts = dst.reshape(-1, 2)[mask.ravel().astype(bool)]
        cx = float(np.median(pts[:, 0]))
        cy = float(np.median(pts[:, 1]))
        conf = float(inliers / max(len(good), 1))
        if "support_live" in tname or "fga" in tname or "_strip" in tname:
            conf = min(1.0, conf + 0.05)
        if conf < self.cfg.face_threshold and inliers < max(FACE_SIFT_MIN_INLIERS + 4, 8):
            return None
        if conf < self.cfg.face_threshold:
            conf = max(conf, self.cfg.face_threshold)
        th0, tw0 = tmpl_g.shape[:2]
        tw, th = tw0, th0
        if homography is not None:
            try:
                corners = np.float32([[0, 0], [tw0, 0], [tw0, th0], [0, th0]]).reshape(-1, 1, 2)
                proj = cv2.perspectiveTransform(corners, homography)
                pw = float(proj[:, 0, 0].max() - proj[:, 0, 0].min())
                ph = float(proj[:, 0, 1].max() - proj[:, 0, 1].min())
                if 24 < pw < 280 and 24 < ph < 280:
                    tw, th = int(pw), int(ph)
            except cv2.error:
                pass
        hit = self._face_hit(off_x, off_y, cx, cy, tw, th, tname, f"sift|g{len(good)}|i{inliers}", ih)
        hit.conf = conf
        return hit

    def _match_face_orb(
        self,
        scene_g: np.ndarray,
        tmpl_g: np.ndarray,
        off_x: int,
        off_y: int,
        tname: str,
        ih: int,
    ) -> FaceHit | None:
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
        best: FaceHit | None = None
        best_score = 0
        th0, tw0 = tmpl_g.shape[:2]
        for scale in (0.40, 0.55, 0.70, 0.85, 1.0, 1.2, 1.4, 1.7, 2.0):
            tw = max(20, int(tw0 * scale))
            th = max(20, int(th0 * scale))
            if th >= scene_g.shape[0] or tw >= scene_g.shape[1]:
                continue
            scaled = cv2.resize(tmpl_g, (tw, th), interpolation=cv2.INTER_AREA)
            kp_t, des_t = orb.detectAndCompute(scaled, None)
            if des_t is None or len(kp_t) < 4:
                continue
            try:
                pairs = cv2.BFMatcher(cv2.NORM_HAMMING, crossCheck=False).knnMatch(des_t, des_s, k=2)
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
            homography, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
            if mask is None:
                continue
            inliers = int(mask.ravel().sum())
            if inliers < FACE_ORB_MIN_GOOD:
                continue
            pts = dst.reshape(-1, 2)[mask.ravel().astype(bool)]
            if float(np.std(pts[:, 1])) > 60 or float(np.std(pts[:, 0])) > 53:
                continue
            cx = float(np.median(pts[:, 0]))
            cy = float(np.median(pts[:, 1]))
            conf = float(inliers / max(len(good), 1))
            conf = min(1.0, conf * min(1.0, inliers / 12.0) + min(0.25, inliers / 40.0))
            if "support_live" in tname or "fga" in tname or "_strip" in tname:
                conf = min(1.0, conf + 0.05)
            if conf < self.cfg.face_threshold and inliers < FACE_ORB_MIN_GOOD + 6:
                continue
            if conf < self.cfg.face_threshold:
                conf = max(conf, self.cfg.face_threshold)
            box_w, box_h = tw, th
            if homography is not None:
                try:
                    corners = np.float32([[0, 0], [tw, 0], [tw, th], [0, th]]).reshape(-1, 1, 2)
                    proj = cv2.perspectiveTransform(corners, homography)
                    pw = float(proj[:, 0, 0].max() - proj[:, 0, 0].min())
                    ph = float(proj[:, 0, 1].max() - proj[:, 0, 1].min())
                    if 24 < pw < 280 and 24 < ph < 280:
                        box_w, box_h = int(pw), int(ph)
                except cv2.error:
                    pass
            hit = self._face_hit(
                off_x,
                off_y,
                cx,
                cy,
                box_w,
                box_h,
                tname,
                f"orb|g{len(good)}|i{inliers}|sc{scale:.2f}",
                ih,
            )
            hit.conf = conf
            if inliers > best_score or (inliers == best_score and best is not None and conf > best.conf):
                best_score = inliers
                best = hit
        return best

    def _match_faces_tm(
        self,
        scene_g: np.ndarray,
        off_x: int,
        off_y: int,
        ih: int,
    ) -> list[FaceHit]:
        hits: list[FaceHit] = []
        for tname, tmpl_bgr in self._face_templates:
            tmpl_gray = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
            th0, tw0 = tmpl_gray.shape[:2]
            for scale in self.cfg.face_scales:
                tw, th = max(16, int(tw0 * scale)), max(16, int(th0 * scale))
                if th >= scene_g.shape[0] or tw >= scene_g.shape[1]:
                    continue
                tmpl = cv2.resize(tmpl_gray, (tw, th), interpolation=cv2.INTER_AREA)
                try:
                    res = cv2.matchTemplate(scene_g, tmpl, cv2.TM_CCOEFF_NORMED)
                except cv2.error:
                    continue
                _min_v, max_v, _min_l, max_l = cv2.minMaxLoc(res)
                conf = float(max_v)
                if conf != conf or conf < self.cfg.face_threshold:
                    continue
                hits.append(
                    FaceHit(
                        conf=conf,
                        location=(off_x + int(max_l[0]), off_y + int(max_l[1])),
                        size=(tw, th),
                        template=f"{tname}|tm|{conf:.2f}",
                        row_y0=max(self.cfg.list_roi[1], off_y + int(max_l[1]) - ROW_PAD_TOP),
                        row_y1=min(ih, off_y + int(max_l[1]) + th + ROW_PAD_BOTTOM),
                    )
                )
        return hits

    def _face_hit(
        self,
        off_x: int,
        off_y: int,
        cx: float,
        cy: float,
        tw: int,
        th: int,
        tname: str,
        how: str,
        ih: int,
    ) -> FaceHit:
        abs_x = max(0, off_x + int(round(cx - tw / 2)))
        abs_y = max(0, off_y + int(round(cy - th / 2)))
        return FaceHit(
            conf=0.0,
            location=(abs_x, abs_y),
            size=(tw, th),
            template=f"{tname}|{how}",
            row_y0=max(self.cfg.list_roi[1], abs_y - ROW_PAD_TOP),
            row_y1=min(ih, abs_y + th + ROW_PAD_BOTTOM),
        )

    def _match_faces_in_image(self, image: np.ndarray) -> list[FaceHit]:
        if not self._face_templates:
            return []
        col = self._face_column_gray(image)
        if col is None:
            return []
        scene_g, off_x, off_y = col
        ih = image.shape[0]
        method = self.cfg.face_match_method
        hits: list[FaceHit] = []
        templates = self._face_templates[:8]
        if method in ("tm", "auto"):
            hits.extend(self._match_faces_tm(scene_g, off_x, off_y, ih))
        elif method == "sift":
            for tname, tmpl_bgr in templates:
                tmpl_g = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
                hit = self._match_face_sift(scene_g, tmpl_g, off_x, off_y, tname, ih)
                if hit is not None:
                    hits.append(hit)
        elif method == "orb":
            for tname, tmpl_bgr in templates:
                tmpl_g = cv2.cvtColor(tmpl_bgr, cv2.COLOR_BGR2GRAY)
                hit = self._match_face_orb(scene_g, tmpl_g, off_x, off_y, tname, ih)
                if hit is not None:
                    hits.append(hit)
        return self._nms_face_hits(hits)

    @staticmethod
    def _nms_face_hits(hits: list[FaceHit]) -> list[FaceHit]:
        hits = sorted(hits, key=lambda hit: hit.conf, reverse=True)
        kept: list[FaceHit] = []
        for hit in hits:
            if any(abs(hit.location[1] - other.location[1]) < FACE_NMS_DY for other in kept):
                continue
            kept.append(hit)
        return kept

    def _target_names(self) -> tuple[str, ...]:
        if self.cfg.servant_names:
            return self.cfg.servant_names
        name = str(self.cfg.servant_name or "").strip()
        return (name,) if name else ()

    def _use_ocr(self) -> bool:
        return (
            self.cfg.match_mode == "ocr"
            and bool(self._target_names())
            and _get_pponnxcr() is not None
        )

    def _stats_ok(
        self,
        level: int | None,
        skills: list[int] | None,
        np_level: int | None = None,
    ) -> tuple[bool, str]:
        if self.cfg.min_level > 0:
            if level is None:
                if self.cfg.require_stats:
                    return False, "level_unread"
            elif level < self.cfg.min_level:
                return False, f"level_{level}<{self.cfg.min_level}"
        if self.cfg.min_np_level > 0:
            if np_level is None:
                if self.cfg.require_stats:
                    return False, "np_unread"
            elif np_level < self.cfg.min_np_level:
                return False, f"np_{np_level}<{self.cfg.min_np_level}"
        if self.cfg.skill_min:
            if skills is None:
                if self.cfg.require_stats:
                    return False, "skills_unread"
            else:
                for i, need in enumerate(self.cfg.skill_min):
                    got = skills[i] if i < len(skills) else 0
                    if need > 0 and got < need:
                        return False, f"skill{i + 1}_{got}<{need}"
        return True, "ok"

    def _find_best_candidate_ocr(
        self, image: np.ndarray
    ) -> tuple[bool, FaceHit | None, int | None, list[int] | None, str]:
        """Try OCR row matching. First bool is True when OCR saw support rows."""
        rows = read_support_rows_ocr(image)
        if not rows:
            return False, None, None, None, "no_ocr_rows"
        targets = self._target_names()
        best: FaceHit | None = None
        best_rank = len(targets) + 1
        best_level: int | None = None
        best_skills: list[int] | None = None
        best_reason = "no_name_match"
        ih = int(image.shape[0])
        for row in rows:
            got_name = str(row.get("servant_name") or "")
            matched_idx: int | None = None
            for idx, want in enumerate(targets):
                if servant_name_matches(got_name, want):
                    matched_idx = idx
                    break
            if matched_idx is None:
                continue
            ay = int(row["anchor_y"])
            np_level = row.get("np_level")
            level = read_row_level_by_anchor(image, ay)
            skills = read_row_skills_by_anchor(image, ay)
            ok, reason = self._stats_ok(level, skills, np_level)
            logger.info(
                "ocr candidate %r conf=%.3f lv=%s np=%s sk=%s -> %s",
                got_name,
                float(row.get("name_score") or 0.0),
                level,
                np_level,
                skills,
                reason,
            )
            if not ok:
                if best_reason == "no_name_match":
                    best_reason = reason
                continue
            cx, cy = row["click"]
            conf = float(row.get("name_score") or 0.9)
            hit = FaceHit(
                conf=conf,
                location=(max(0, cx - 40), max(0, cy - 20)),
                size=(80, 40),
                template=f"ocr|{got_name}|{conf:.2f}",
                row_y0=max(self.cfg.list_roi[1], ay - 96),
                row_y1=min(ih, ay + 75),
                np_level=np_level,
            )
            if best is None or matched_idx < best_rank or (
                matched_idx == best_rank and hit.conf > best.conf
            ):
                best = hit
                best_rank = matched_idx
                best_level = level
                best_skills = skills
                best_reason = reason
        if best is None:
            return True, None, None, None, best_reason
        return True, best, best_level, best_skills, best_reason

    def find_best_candidate(
        self, image: np.ndarray
    ) -> tuple[FaceHit | None, int | None, list[int] | None, str]:
        if self._use_ocr():
            saw_rows, hit, level, skills, reason = self._find_best_candidate_ocr(image)
            if saw_rows:
                return hit, level, skills, reason
        hits = self._match_faces_in_image(image)
        if not hits:
            return None, None, None, "no_face"
        best: FaceHit | None = None
        best_level: int | None = None
        best_skills: list[int] | None = None
        best_reason = "no_pass"
        for hit in hits:
            row = image[hit.row_y0 : hit.row_y1, ROW_X0:ROW_X1]
            y0 = hit.location[1]
            level = read_level_from_row(
                image[y0 : y0 + hit.size[1] + LEVEL_EXTRA_H, LEVEL_X0:LEVEL_X1]
            )
            # Face-sized ROI often misses the last 0 of 120; the row has 等级120/120.
            row_level = read_level_from_row(row)
            if row_level is not None and (
                level is None
                or (self.cfg.min_level > 0 and level < self.cfg.min_level <= row_level)
                or row_level > (level or 0)
            ):
                level = row_level
            skills = read_skills_from_row(row)
            ok, reason = self._stats_ok(level, skills)
            logger.info(
                "candidate %s conf=%.3f lv=%s sk=%s -> %s",
                hit.template,
                hit.conf,
                level,
                skills,
                reason,
            )
            if not ok:
                if best_reason == "no_pass":
                    best_reason = reason
                continue
            if best is None or hit.conf > best.conf:
                best = hit
                best_level = level
                best_skills = skills
                best_reason = reason
        if best is None:
            return None, None, None, best_reason
        return best, best_level, best_skills, best_reason

    def click_for(self, hit: FaceHit, ih: int) -> Point:
        cx = hit.location[0] + hit.size[0] // 2
        cy = hit.location[1] + hit.size[1] // 2
        if cy > ih - BOTTOM_GUARD:
            cy = max(hit.location[1] + 27, ih - BOTTOM_LIFT)
        if cx < LEFT_GUARD:
            cx = min(LEFT_NUDGE, hit.location[0] + max(27, hit.size[0] // 2))
        return cx, cy

    def _list_signature(self, image: np.ndarray) -> float:
        cropped = self._crop_xyxy(image, self.cfg.face_column_roi)
        if cropped is None:
            x1, y1, x2, y2 = self.cfg.list_roi
            cropped = self._crop_xyxy(image, (x1, y1, min(x2, x1 + 267), y2))
        if cropped is None:
            return 0.0
        region, _x, _y = cropped
        small = cv2.resize(cv2.cvtColor(region, cv2.COLOR_BGR2GRAY), (64, 64))
        return float(small.mean() + small.std() * 0.1)

    def _find_refresh(self, image: np.ndarray) -> Point | None:
        if not self._refresh_path.is_file():
            return None
        tmpl = load_template(self._refresh_path)
        h, w = tmpl.bgr.shape[:2]
        if w > 160 or h > 80:
            nw, nh = max(8, int(w * CLASS_UI_SCALE)), max(8, int(h * CLASS_UI_SCALE))
            tmpl = type(tmpl)(tmpl.name, cv2.resize(tmpl.bgr, (nw, nh), interpolation=cv2.INTER_AREA), None)
        return find(image, tmpl, REFRESH_ROI)

    # ------------------------------------------------------------------
    # tick
    # ------------------------------------------------------------------

    def step(self, detect: Detect, tap: TapFn, swipe: SwipeFn | None = None):
        image = detect.im
        if not self.cfg.enabled:
            return self._fallback_or_lost(tap, "disabled")
        if not self._face_templates and not self._use_ocr():
            return self._fallback_or_lost(tap, "no_template")
        if self._phase == "need_class":
            return self._step_class(image, tap)
        if self._phase == "picked":
            return _act("wait")
        return self._step_search(image, tap, swipe)

    def _step_class(self, image: np.ndarray, tap: TapFn):
        try:
            cx, cy, _how, _conf = self._resolve_class_click(image, self.cfg.class_filter)
        except ValueError as exc:
            logger.info("class_miss: %s", exc)
            self._class_tries += 1
            if self._class_tries >= 2:
                self._phase = "search"
            return _act("class_miss")
        tap((cx, cy))
        self._class_clicked = True
        self._phase = "search"
        settle = min(0.8, float(self.cfg.scroll_settle_sec))
        if settle > 0:
            time.sleep(settle)
        return _act("select_class", (cx, cy))

    def _step_search(self, image: np.ndarray, tap: TapFn, swipe: SwipeFn | None):
        hit, level, skills, reason = self.find_best_candidate(image)
        if hit is not None:
            pos = self.click_for(hit, int(image.shape[0]))
            tap(pos)
            self.last = SupportPickResult(
                success=True,
                servant_id=self.cfg.servant_id,
                confidence=hit.conf,
                level=level,
                skills=skills,
                np_level=hit.np_level,
                click=pos,
                reason=reason,
                scrolls=self._scrolls,
                refreshes=self._refreshes,
            )
            logger.info(
                "pick %s conf=%.3f lv=%s np=%s sk=%s @%s",
                self.cfg.servant_name,
                hit.conf,
                level,
                hit.np_level,
                skills,
                pos,
            )
            self._phase = "picked"
            return _act("pick_friend", pos)
        if not self._face_templates and swipe is None and reason == "no_face":
            return self._fallback_or_lost(tap, "no_template")
        sig = self._list_signature(image)
        if self._prev_sig is not None and abs(sig - self._prev_sig) < 1.5:
            self._stagnant += 1
        else:
            self._stagnant = 0
        self._prev_sig = sig
        if self._stagnant >= 2:
            return self._refresh_or_lost(image, tap)
        if self._scrolls < self.cfg.max_scrolls_per_refresh:
            if swipe is None:
                return _act("wait")
            self._scroll_list(swipe)
            self._scrolls += 1
            return _act("scroll_support")
        return self._refresh_or_lost(image, tap)

    def _scroll_list(self, swipe: SwipeFn) -> None:
        """Slow swipe, then wait for the list to stop before the next frame."""
        begin, end = self.cfg.scroll_start, self.cfg.scroll_end
        duration = int(self.cfg.scroll_duration_ms)
        try:
            swipe(begin, end, duration)  # type: ignore[misc]
        except TypeError:
            swipe(begin, end)
        settle = float(self.cfg.scroll_settle_sec)
        if settle > 0:
            time.sleep(settle)

    def _refresh_or_lost(self, image: np.ndarray, tap: TapFn):
        if self._refreshes >= self.cfg.max_list_refresh:
            return self._fallback_or_lost(tap, "refresh_limit")
        pos = self._find_refresh(image)
        if pos is None:
            self._refresh_misses += 1
            if self._refresh_misses >= 2:
                return self._fallback_or_lost(tap, "refresh_miss")
            return _act("refresh_miss")
        tap(pos)
        self._refreshes += 1
        self._refresh_misses = 0
        self._scrolls = 0
        self._stagnant = 0
        self._prev_sig = None
        self._class_clicked = False
        self._class_tries = 0
        self._phase = "need_class"
        return _act("refresh_list", pos)

    def _pick_first(self, tap: TapFn, reason: str):
        pos = self.cfg.first_click
        tap(pos)
        self.last = SupportPickResult(
            success=True,
            servant_id=self.cfg.servant_id,
            click=pos,
            reason=reason,
            scrolls=self._scrolls,
            refreshes=self._refreshes,
        )
        logger.info("pick_first reason=%s @%s", reason, pos)
        self._phase = "picked"
        return _act("pick_first", pos)

    def _fallback_or_lost(self, tap: TapFn, reason: str):
        if self.cfg.fallback == "first":
            return self._pick_first(tap, reason)
        return _act(SUPPORT_LOST, None, SUPPORT_LOST)
