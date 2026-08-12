"""编队界面读取：SIFT 匹配 servants/all 识别从者 + 多帧技能等级。

编队卡面技能数字会在「技能 / 附加技能 / 空」间轮播，单帧 OCR 常漏读，
需要连续截图合并。从者识别用 ``assets/templates/servants/all/{cno}_{class}/face_*.png``。
"""

from __future__ import annotations

import json
import os
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

import cv2
import numpy as np

from core.support.digits import (
    read_formation_card_stats,
    read_formation_stats_band,
    read_number,
    white_digit_mask,
)
from core.utils.config import get_project_root
from core.utils.logger import get_logger

logger = get_logger("party.formation")

# 逻辑分辨率 1920×1080 下 6 槽卡面（编队确认）
# 左缘由金框竖边实测（间距 ~290–300，旧 270 会把第 5 槽错分到第 6）
DEFAULT_SLOT_XS = (80, 360, 650, 940, 1260, 1550)
# 底部须含「等级/生命/攻击/消耗」金黄字（含礼装加成）
# w≈300：末位数字更完整；槽间距 ~290–300，允许微重叠，整栏 OCR 按 x 分槽
DEFAULT_CARD = {"y0": 190, "h": 720, "w": 298}
DEFAULT_FACE = {"y_off": 40, "h": 200, "x_off": 30, "w": 180}
# 技能轮播条相对卡高比例扫描，减少绝对像素硬编码
DEFAULT_SKILL_BAND = {"y_off": 415, "h": 40, "x_off": 15, "w": 220}
DEFAULT_LEVEL_BAND = {"y_off": 560, "h": 40, "x_off": 10, "w": 140}

# SIFT
COARSE_SIZE = 96
FINE_MIN_GOOD = 5
FINE_MIN_INLIERS = 4
COARSE_MIN_GOOD = 4
# 索引磁盘缓存版本（改指纹算法时 bump）
_SIFT_CACHE_VERSION = 2


@dataclass
class FormationSlot:
    """单个编队槽位识别结果。"""

    index: int  # 0–5
    collection_no: int | None = None
    name: str = ""
    class_name: str = ""
    confidence: float = 0.0
    template: str = ""
    skill_levels: list[int | None] = field(default_factory=lambda: [None, None, None])
    level: int | None = None
    atk: int | None = None
    hp: int | None = None
    is_support: bool = False
    is_empty: bool = False  # 空编队位（「选择」灰板）
    top_candidates: list[tuple[int, str, float]] = field(default_factory=list)

    def skills_or_default(self, default: int = 1) -> list[int]:
        out: list[int] = []
        for s in self.skill_levels:
            if s is None or s <= 0:
                out.append(0)
            else:
                out.append(int(min(10, s)))
        while len(out) < 3:
            out.append(0)
        return out[:3]

    @property
    def occupied(self) -> bool:
        """是否有从者（非空槽）。"""
        return not self.is_empty


@dataclass
class FormationReadResult:
    """整队识别结果。"""

    success: bool
    slots: list[FormationSlot] = field(default_factory=list)
    frames_used: int = 1
    reason: str = ""

    def to_team_yaml_dict(
        self,
        *,
        quest_id: int | None = None,
        phase: int = 1,
        mystic_code: int | None = 20,
    ) -> dict[str, Any]:
        data: dict[str, Any] = {
            "name": "formation_live",
            "seed": 42,
            "max_turns": 40,
            "ignore_enemy_damage": False,
            "enable_enemy_damage": True,
            "runs": 1,
            "servants": [],
        }
        if quest_id is not None:
            data["quest_id"] = quest_id
            data["phase"] = phase
        if mystic_code is not None:
            data["mystic_code"] = mystic_code
            data["mc_skill_level"] = 10
        for sl in self.slots:
            if sl.is_empty or sl.collection_no is None:
                data["servants"].append({"empty": True})
                continue
            entry: dict[str, Any] = {
                "collection": sl.collection_no,
                "skill_levels": sl.skills_or_default(),
                "np_level": 1,
                "use_max_stats": sl.atk is None or sl.hp is None,
            }
            if sl.level is not None:
                entry["level"] = sl.level
            if sl.atk is not None:
                entry["atk"] = sl.atk
                entry["use_max_stats"] = False
            if sl.hp is not None:
                entry["hp"] = sl.hp
                entry["use_max_stats"] = False
            if sl.is_support:
                entry["is_support"] = True
            data["servants"].append(entry)
        return data


def is_formation_confirm_screen(image: np.ndarray) -> bool:
    """是否在「队伍确认 / Formation」编队确认页（逻辑 1920×1080）。

    启发式（与助战列表、从者详情区分）::
      - 右下「开始任务」蓝/青按钮区饱和色块
      - 六槽卡面顶部金框
      - 排除详情页「能力」橙 tab
      - 排除助战列表「列表更新」模板
    """
    if image is None or image.size == 0:
        return False
    h, w = image.shape[:2]
    if h < 600 or w < 1000:
        return False

    # 详情：能力橙 tab
    tab = image[120:200, 860:1150]
    if tab.size:
        hsv_tab = cv2.cvtColor(tab, cv2.COLOR_BGR2HSV)
        orange = cv2.inRange(hsv_tab, (8, 60, 100), (35, 255, 255))
        if float(orange.mean()) / 255.0 > 0.04:
            return False

    # 助战列表：列表更新模板（有则几乎满分）
    if _support_refresh_match(image) >= 0.62:
        return False

    # 右下「开始任务」青/蓝按钮
    btn = image[980:1065, 1550:1880]
    if btn.size == 0:
        return False
    hsv_btn = cv2.cvtColor(btn, cv2.COLOR_BGR2HSV)
    cyan = cv2.inRange(hsv_btn, (90, 100, 120), (115, 255, 255))
    blue = cv2.inRange(hsv_btn, (85, 80, 80), (130, 255, 255))
    cyan_r = float(cyan.mean()) / 255.0
    blue_r = float(blue.mean()) / 255.0
    if cyan_r < 0.08 and blue_r < 0.12:
        return False

    # 六槽卡面顶部金框（助战列表几乎没有）
    cards_top = image[200:280, 90:1720]
    if cards_top.size == 0:
        return False
    hsv_c = cv2.cvtColor(cards_top, cv2.COLOR_BGR2HSV)
    gold = cv2.inRange(hsv_c, (15, 80, 120), (40, 255, 255))
    gold_r = float(gold.mean()) / 255.0
    if gold_r < 0.06:
        return False

    # 底部操作条高饱和（御主装备等图标）；弱信号仅作辅助
    bar = image[1005:1065, 40:900]
    bar_sat = 0.0
    if bar.size:
        bar_sat = float(cv2.cvtColor(bar, cv2.COLOR_BGR2HSV)[:, :, 1].mean())
    # 有强金框 + 开始任务即可；bar_sat 过低时仍信前面特征
    return gold_r >= 0.06 and (cyan_r >= 0.08 or blue_r >= 0.15 or bar_sat >= 130)


def is_support_list_screen(image: np.ndarray) -> bool:
    """是否在助战选择列表（轻量检测，不依赖 SupportSelector）。"""
    if image is None or image.size == 0:
        return False
    # 编队确认优先
    if is_formation_confirm_screen(image):
        return False
    if _support_refresh_match(image) >= 0.62:
        return True
    # 职阶栏多菱形图标：y≈110–180 结构丰富且无编队金框
    band = image[105:175, 30:700]
    if band.size == 0:
        return False
    gray = cv2.cvtColor(band, cv2.COLOR_BGR2GRAY)
    if float(np.std(gray)) < 40:
        return False
    cards_top = image[200:280, 90:1720]
    if cards_top.size:
        hsv_c = cv2.cvtColor(cards_top, cv2.COLOR_BGR2HSV)
        gold = cv2.inRange(hsv_c, (15, 80, 120), (40, 255, 255))
        if float(gold.mean()) / 255.0 > 0.04:
            return False  # 更像编队
    return float(np.std(gray)) > 50


def classify_party_ui_screen(image: np.ndarray) -> str:
    """编队相关 UI 粗分类: formation | support | detail | unknown。"""
    if image is None or image.size == 0:
        return "unknown"
    # 详情优先（橙 tab）
    tab = image[120:200, 860:1150]
    if tab.size:
        hsv_tab = cv2.cvtColor(tab, cv2.COLOR_BGR2HSV)
        orange = cv2.inRange(hsv_tab, (8, 60, 100), (35, 255, 255))
        if float(orange.mean()) / 255.0 > 0.04:
            # 再确认左立绘区，避免误判
            left = image[150:750, 40:700]
            if left.size:
                sat = float(cv2.cvtColor(left, cv2.COLOR_BGR2HSV)[:, :, 1].mean())
                if sat > 40:
                    return "detail"
    if is_formation_confirm_screen(image):
        return "formation"
    if is_support_list_screen(image):
        return "support"
    return "unknown"


def _support_refresh_match(image: np.ndarray) -> float:
    """ui.support_list_refresh 模板相关度，失败返回 0。"""
    try:
        root = get_project_root() / "assets" / "templates" / "ui"
        tmpl_path = root / "support_list_refresh.png"
        if not tmpl_path.is_file():
            return 0.0
        tmpl = cv2.imread(str(tmpl_path), cv2.IMREAD_COLOR)
        if tmpl is None:
            return 0.0
        th, tw = tmpl.shape[:2]
        region = image[80:220, 1100:1700]
        if region.shape[0] < th or region.shape[1] < tw:
            return 0.0
        res = cv2.matchTemplate(region, tmpl, cv2.TM_CCOEFF_NORMED)
        return float(res.max())
    except Exception:  # noqa: BLE001
        return 0.0


class FormationReader:
    """编队从者 SIFT 识别 + 多帧技能读取。"""

    def __init__(
        self,
        assets_root: Path | str | None = None,
        *,
        face_index_limit: int | None = None,
        include_costumes: bool = True,
    ) -> None:
        root = Path(assets_root) if assets_root else get_project_root() / "assets"
        self.assets_root = root
        self.all_dir = root / "templates" / "servants" / "all"
        self.include_costumes = include_costumes
        self.face_index_limit = face_index_limit

        self.slot_xs = list(DEFAULT_SLOT_XS)
        self.card = dict(DEFAULT_CARD)
        self.face_roi = dict(DEFAULT_FACE)
        self.skill_band = dict(DEFAULT_SKILL_BAND)
        self.level_band = dict(DEFAULT_LEVEL_BAND)
        self._slots_calibrated = False

        self._sift = cv2.SIFT_create(
            nfeatures=400, contrastThreshold=0.025, edgeThreshold=12
        )
        self._flann = cv2.FlannBasedMatcher(
            dict(algorithm=1, trees=5), dict(checks=32)
        )
        # coarse: (cno, name, class, fname, des) — kp 不存，粗筛只用描述子
        self._coarse: list[tuple[int, str, str, str, np.ndarray]] = []
        # fine gray templates: (cno, name, class, fname, gray)
        self._fine: list[tuple[int, str, str, str, np.ndarray]] = []
        # 会话内 fine 多尺度 SIFT 缓存: (fine_idx, scale_milli) -> (kp, des)
        self._fine_sift_cache: dict[tuple[int, int], tuple[Any, np.ndarray]] = {}
        # 职阶图标模板（编队卡左上角菱形粗筛）
        self._class_icons: dict[str, np.ndarray] = {}
        self._loaded = False

    @staticmethod
    def is_formation_confirm_screen(image: np.ndarray) -> bool:
        """实例入口，见模块级 :func:`is_formation_confirm_screen`。"""
        return is_formation_confirm_screen(image)

    # ------------------------------------------------------------------
    # index
    # ------------------------------------------------------------------

    def _cache_dir(self) -> Path:
        return self.assets_root / "cache"

    def _index_fingerprint(self) -> str:
        """模板目录指纹（目录名 + face 文件名列表），用于磁盘缓存失效。"""
        import hashlib

        if not self.all_dir.is_dir():
            return "empty"
        parts: list[str] = [f"v{_SIFT_CACHE_VERSION}", f"cos={int(self.include_costumes)}"]
        for d in sorted(self.all_dir.iterdir()):
            if not d.is_dir():
                continue
            faces = sorted(p.name for p in d.glob("face_*.png"))
            if faces:
                parts.append(f"{d.name}:{','.join(faces)}")
        return hashlib.sha1("\n".join(parts).encode("utf-8")).hexdigest()[:20]

    def _try_load_coarse_cache(self, fp: str) -> bool:
        """加载粗筛描述子缓存；成功则 _coarse 已填，fine 仍需读图。"""
        import pickle

        path = self._cache_dir() / f"formation_sift_coarse_{fp}.pkl"
        if not path.is_file():
            return False
        try:
            raw = pickle.loads(path.read_bytes())
            if not isinstance(raw, dict) or raw.get("version") != _SIFT_CACHE_VERSION:
                return False
            entries = raw.get("coarse") or []
            if not entries:
                return False
            self._coarse = []
            for item in entries:
                cno, name, cls, fname, des = item
                if des is None:
                    continue
                self._coarse.append(
                    (int(cno), str(name), str(cls), str(fname), np.asarray(des))
                )
            logger.info(
                "编队 SIFT 粗筛缓存命中: {} 模板 file={}",
                len(self._coarse),
                path.name,
            )
            return len(self._coarse) > 0
        except Exception as exc:  # noqa: BLE001
            logger.debug("粗筛缓存读取失败: {}", exc)
            return False

    def _save_coarse_cache(self, fp: str) -> None:
        import pickle

        try:
            cdir = self._cache_dir()
            cdir.mkdir(parents=True, exist_ok=True)
            # 清理旧版本缓存，避免膨胀
            for old in cdir.glob("formation_sift_coarse_*.pkl"):
                try:
                    old.unlink()
                except OSError:
                    pass
            payload = {
                "version": _SIFT_CACHE_VERSION,
                "coarse": [
                    (cno, name, cls, fname, des)
                    for cno, name, cls, fname, des in self._coarse
                ],
            }
            path = cdir / f"formation_sift_coarse_{fp}.pkl"
            path.write_bytes(pickle.dumps(payload, protocol=pickle.HIGHEST_PROTOCOL))
            logger.info("编队 SIFT 粗筛缓存已写: {} ({} 模板)", path.name, len(self._coarse))
        except Exception as exc:  # noqa: BLE001
            logger.debug("粗筛缓存写入失败: {}", exc)

    def _load_fine_grays(self) -> int:
        """加载 fine 灰度图（始终从磁盘，体积大不适合整库 pickle）。"""
        n_svt = 0
        self._fine = []
        if not self.all_dir.is_dir():
            return 0
        for d in sorted(self.all_dir.iterdir()):
            if not d.is_dir():
                continue
            parts = d.name.split("_", 1)
            try:
                cno = int(parts[0])
            except ValueError:
                continue
            cls = parts[1] if len(parts) > 1 else ""
            meta: dict[str, Any] = {}
            mp = d / "meta.json"
            if mp.is_file():
                try:
                    meta = json.loads(mp.read_text(encoding="utf-8"))
                except json.JSONDecodeError:
                    meta = {}
            name = str(meta.get("name") or d.name)
            patterns = ["face_asc*.png"]
            if self.include_costumes:
                patterns.append("face_costume_*.png")
            faces: list[Path] = []
            for pat in patterns:
                faces.extend(sorted(d.glob(pat)))
            if not faces:
                continue
            n_svt += 1
            if self.face_index_limit and n_svt > self.face_index_limit:
                break
            for p in faces:
                bgr = self._load_bgr(p)
                if bgr is None:
                    continue
                gray = cv2.cvtColor(bgr, cv2.COLOR_BGR2GRAY)
                self._fine.append((cno, name, cls, p.name, gray))
        return n_svt

    def ensure_index(self) -> None:
        if self._loaded:
            return
        if not self.all_dir.is_dir():
            logger.warning("从者模板目录不存在: {}", self.all_dir)
            self._loaded = True
            return
        t0 = time.time()
        fp = self._index_fingerprint()
        cache_hit = self._try_load_coarse_cache(fp)
        n_svt = self._load_fine_grays()

        if not cache_hit:
            self._coarse = []
            for cno, name, cls, fname, gray in self._fine:
                coarse_g = cv2.resize(
                    gray, (COARSE_SIZE, COARSE_SIZE), interpolation=cv2.INTER_AREA
                )
                kp, des = self._sift.detectAndCompute(coarse_g, None)
                if des is None or len(kp) < 5:
                    continue
                self._coarse.append((cno, name, cls, fname, des))
            self._save_coarse_cache(fp)

        self._load_class_icons()
        self._fine_sift_cache.clear()
        self._loaded = True
        logger.info(
            "编队从者索引: {} 粗筛 / {} fine / ~{} 从者 {:.1f}s cache={} dir={}",
            len(self._coarse),
            len(self._fine),
            n_svt,
            time.time() - t0,
            "hit" if cache_hit else "built",
            self.all_dir,
        )

    def _load_class_icons(self) -> None:
        """加载 ui/class_*.png 供编队卡职阶粗筛。"""
        self._class_icons = {}
        ui = self.assets_root / "templates" / "ui"
        for cls in (
            "saber",
            "archer",
            "lancer",
            "rider",
            "caster",
            "assassin",
            "berserker",
            "extra",
        ):
            path = ui / f"class_{cls}.png"
            if not path.is_file():
                continue
            im = self._load_bgr(path)
            if im is None:
                continue
            g = cv2.cvtColor(im, cv2.COLOR_BGR2GRAY)
            h, w = g.shape[:2]
            m = max(1, int(min(h, w) * 0.08))
            g = g[m : h - m, m : w - m]
            if min(g.shape[:2]) < 16:
                continue
            self._class_icons[cls] = g
        if self._class_icons:
            logger.debug("编队职阶图标: {}", list(self._class_icons.keys()))

    def _detect_card_class(self, card: np.ndarray) -> str | None:
        """卡面左上角职阶菱形 → 职阶名；置信不足返回 None（不筛）。"""
        if not self._class_icons or card is None or card.size == 0:
            return None
        h, w = card.shape[:2]
        roi = card[0 : max(20, int(h * 0.16)), 0 : max(20, int(w * 0.38))]
        if roi.size == 0:
            return None
        gray = cv2.cvtColor(roi, cv2.COLOR_BGR2GRAY)
        best_cls: str | None = None
        best_v = 0.0
        second = 0.0
        for cls, tmpl in self._class_icons.items():
            th, tw = tmpl.shape[:2]
            if th >= gray.shape[0] or tw >= gray.shape[1]:
                # 缩小模板
                sc = min(gray.shape[0] / (th + 1), gray.shape[1] / (tw + 1), 1.0) * 0.9
                if sc < 0.25:
                    continue
                t = cv2.resize(
                    tmpl,
                    (max(12, int(tw * sc)), max(12, int(th * sc))),
                    interpolation=cv2.INTER_AREA,
                )
            else:
                t = tmpl
            if t.shape[0] >= gray.shape[0] or t.shape[1] >= gray.shape[1]:
                continue
            try:
                res = cv2.matchTemplate(gray, t, cv2.TM_CCOEFF_NORMED)
                _mn, mx, _mnloc, _mxloc = cv2.minMaxLoc(res)
            except cv2.error:
                continue
            v = float(mx)
            if v > best_v:
                second = best_v
                best_v = v
                best_cls = cls
            elif v > second:
                second = v
        # 需明显领先，避免把立绘颜色当职阶
        if best_cls is None or best_v < 0.55:
            return None
        if best_v - second < 0.08 and best_v < 0.72:
            return None
        return best_cls

    def _get_fine_sift(
        self, fine_idx: int, scale: float
    ) -> tuple[Any, np.ndarray] | None:
        """带缓存的 fine 模板多尺度 SIFT。"""
        key = (fine_idx, int(round(scale * 100)))
        hit = self._fine_sift_cache.get(key)
        if hit is not None:
            return hit
        if fine_idx < 0 or fine_idx >= len(self._fine):
            return None
        _cno, _name, _cls, _fname, gray = self._fine[fine_idx]
        th0, tw0 = gray.shape[:2]
        tw = max(32, int(tw0 * scale))
        th = max(32, int(th0 * scale))
        t = cv2.resize(gray, (tw, th), interpolation=cv2.INTER_AREA)
        kp, des = self._sift.detectAndCompute(t, None)
        if des is None or len(kp) < 4:
            return None
        self._fine_sift_cache[key] = (kp, des)
        return kp, des

    @staticmethod
    def _load_bgr(path: Path) -> np.ndarray | None:
        im = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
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

    # ------------------------------------------------------------------
    # geometry
    # ------------------------------------------------------------------

    def _card_rect(self, slot: int) -> tuple[int, int, int, int]:
        x = self.slot_xs[slot]
        y = self.card["y0"]
        return x, y, self.card["w"], self.card["h"]

    def _crop_card(self, image: np.ndarray, slot: int) -> np.ndarray:
        x, y, w, h = self._card_rect(slot)
        ih, iw = image.shape[:2]
        x0, y0 = max(0, x), max(0, y)
        x1, y1 = min(iw, x + w), min(ih, y + h)
        return image[y0:y1, x0:x1]

    def _crop_face(self, card: np.ndarray) -> np.ndarray:
        r = self.face_roi
        y0 = r["y_off"]
        x0 = r["x_off"]
        return card[y0 : y0 + r["h"], x0 : x0 + r["w"]]

    def _crop_skill_band(self, card: np.ndarray) -> np.ndarray:
        r = self.skill_band
        return card[
            r["y_off"] : r["y_off"] + r["h"],
            r["x_off"] : r["x_off"] + r["w"],
        ]

    def _crop_level_band(self, card: np.ndarray) -> np.ndarray:
        r = self.level_band
        return card[
            r["y_off"] : r["y_off"] + r["h"],
            r["x_off"] : r["x_off"] + r["w"],
        ]

    # ------------------------------------------------------------------
    # SIFT identity
    # ------------------------------------------------------------------

    def _face_roi_variants(self, card: np.ndarray) -> list[np.ndarray]:
        """多脸区裁切：立绘脸位置随再临/礼装叠层变化。"""
        h, w = card.shape[:2]
        variants: list[np.ndarray] = []
        specs = [
            (0.06, 0.42, 0.10, 0.85),  # 上半脸
            (0.08, 0.48, 0.12, 0.88),  # 默认略大
            (0.04, 0.38, 0.15, 0.82),  # 更靠上
            (0.10, 0.55, 0.08, 0.90),  # 含肩
        ]
        for y0r, y1r, x0r, x1r in specs:
            y0, y1 = int(h * y0r), int(h * y1r)
            x0, x1 = int(w * x0r), int(w * x1r)
            if y1 - y0 < 40 or x1 - x0 < 40:
                continue
            variants.append(card[y0:y1, x0:x1])
        # 兼容配置 ROI
        face = self._crop_face(card)
        if face.size:
            variants.append(face)
        return variants

    def _match_face_gray(
        self,
        face_g: np.ndarray,
        *,
        class_hint: str | None = None,
    ) -> FormationSlot:
        """对单张脸灰度图做两阶段 SIFT，返回部分填好的 FormationSlot。

        class_hint: 职阶粗筛（如 caster）；无命中时回退全库。
        """
        out = FormationSlot(index=-1)
        face_g = cv2.equalizeHist(face_g)
        kp_s, des_s = self._sift.detectAndCompute(face_g, None)
        if des_s is None or len(kp_s) < 5:
            return out

        def _coarse_pass(restrict_cls: str | None) -> dict[int, tuple[float, str, str, str, int]]:
            scores: dict[int, tuple[float, str, str, str, int]] = {}
            for cno, name, cls, fname, des_t in self._coarse:
                if restrict_cls and cls and cls.lower() != restrict_cls.lower():
                    # class 目录名可能是 saber/caster；部分为 extra 等
                    if restrict_cls.lower() not in cls.lower() and cls.lower() not in restrict_cls.lower():
                        continue
                try:
                    pairs = self._flann.knnMatch(des_t, des_s, k=2)
                except cv2.error:
                    continue
                good = 0
                for pair in pairs:
                    if len(pair) != 2:
                        continue
                    m, n = pair
                    if m.distance < 0.75 * n.distance:
                        good += 1
                if good < COARSE_MIN_GOOD:
                    continue
                prev = scores.get(cno)
                if prev is None or good > prev[0]:
                    scores[cno] = (float(good), name, cls, fname, good)
            return scores

        coarse_scores = _coarse_pass(class_hint)
        # 职阶预筛过严时回退全库
        if class_hint and len(coarse_scores) < 3:
            coarse_scores = _coarse_pass(None)

        if not coarse_scores:
            return out

        ranked_c_keys = sorted(
            coarse_scores.keys(), key=lambda c: coarse_scores[c][0], reverse=True
        )
        top_score = coarse_scores[ranked_c_keys[0]][0]
        # 粗筛够强 → 少精筛候选 / 少尺度
        strong = top_score >= 12
        top_n = 12 if strong else 24
        top_cnos = set(ranked_c_keys[:top_n])
        scales = (1.1, 1.5, 1.9) if strong else (0.9, 1.1, 1.3, 1.5, 1.8, 2.1)

        # fine 索引：按 cno 过滤
        fine_by_cno: dict[int, tuple[float, str, str, str, int, int, float]] = {}
        for fi, (cno, name, cls, fname, gray) in enumerate(self._fine):
            if cno not in top_cnos:
                continue
            best_local: tuple[float, int, int, float, float] | None = None
            th0, tw0 = gray.shape[:2]
            for sc in scales:
                tw = max(32, int(tw0 * sc))
                th = max(32, int(th0 * sc))
                if th >= face_g.shape[0] or tw >= face_g.shape[1]:
                    continue
                cached = self._get_fine_sift(fi, sc)
                if cached is None:
                    continue
                kp_t, des_t = cached
                try:
                    pairs = self._flann.knnMatch(des_t, des_s, k=2)
                except cv2.error:
                    continue
                good_m: list[Any] = []
                for pair in pairs:
                    if len(pair) != 2:
                        continue
                    m, n = pair
                    if m.distance < 0.72 * n.distance:
                        good_m.append(m)
                if len(good_m) < FINE_MIN_GOOD:
                    continue
                src = np.float32(
                    [kp_t[m.queryIdx].pt for m in good_m]
                ).reshape(-1, 1, 2)
                dst = np.float32(
                    [kp_s[m.trainIdx].pt for m in good_m]
                ).reshape(-1, 1, 2)
                _H, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
                if mask is None:
                    continue
                inl = int(mask.ravel().sum())
                if inl < FINE_MIN_INLIERS:
                    continue
                conf = inl / max(len(good_m), 1)
                score = inl * 10.0 + len(good_m) + conf * 5.0
                if best_local is None or score > best_local[0]:
                    best_local = (score, inl, len(good_m), conf, sc)
            if best_local is None:
                continue
            score, inl, n_good, conf, _sc = best_local
            prev = fine_by_cno.get(cno)
            if prev is None or score > prev[0]:
                fine_by_cno[cno] = (score, name, cls, fname, inl, n_good, conf)

        ranked = sorted(fine_by_cno.items(), key=lambda kv: kv[1][0], reverse=True)
        if not ranked:
            ranked_c = sorted(
                coarse_scores.items(), key=lambda kv: kv[1][0], reverse=True
            )
            if ranked_c:
                cno, (sc, name, cls, fname, g) = ranked_c[0]
                out.collection_no = cno
                out.name = name
                out.class_name = cls
                out.confidence = min(1.0, g / 25.0)
                out.template = f"{fname}|coarse|g{g}"
                out.top_candidates = [
                    (c, coarse_scores[c][1], coarse_scores[c][0])
                    for c, _ in ranked_c[:5]
                ]
            return out

        best_cno, best = ranked[0]
        # 次优接近时压低 conf，避免假第一
        margin = 1.0
        if len(ranked) > 1:
            margin = best[0] / max(ranked[1][1][0], 1.0)
        out.collection_no = best_cno
        out.name = best[1]
        out.class_name = best[2]
        out.template = f"{best[3]}|sift|i{best[4]}|g{best[5]}"
        raw_conf = float(min(1.0, best[6] * 0.5 + best[4] / 40.0))
        if margin < 1.15 and best[4] < 12:
            raw_conf *= 0.55
        out.confidence = raw_conf
        out.top_candidates = [
            (c, fine_by_cno[c][1], fine_by_cno[c][0]) for c, _ in ranked[:5]
        ]
        # 用 confidence 不够比较 ROI，额外挂 _score
        setattr(out, "_score", best[0])
        return out

    def identify_slot(self, image: np.ndarray, slot: int) -> FormationSlot:
        """识别单槽从者（多脸区 ROI + 两阶段 SIFT）。空槽直接返回。"""
        self.ensure_index()
        out = FormationSlot(index=slot)
        card = self._crop_card(image, slot)
        if card.size == 0:
            out.is_empty = True
            return out
        if self._is_empty_card(card):
            out.is_empty = True
            logger.info("编队槽{} 空位，跳过身份识别", slot + 1)
            return out
        out.is_support = self._detect_support_badge(card)
        class_hint = self._detect_card_class(card)

        # 默认脸区优先；置信不足再扫多 ROI（控时）
        faces = self._face_roi_variants(card)
        best: FormationSlot | None = None
        best_score = -1.0
        for i, face in enumerate(faces):
            if face.size == 0:
                continue
            g = cv2.cvtColor(face, cv2.COLOR_BGR2GRAY)
            cand = self._match_face_gray(g, class_hint=class_hint)
            sc = float(getattr(cand, "_score", cand.confidence * 100.0))
            if cand.collection_no is None:
                continue
            if sc > best_score:
                best_score = sc
                best = cand
            # 首个 ROI 已很强则跳过其余
            if i == 0 and best is not None and best.confidence >= 0.70 and sc >= 150:
                break
            # 已试 2 个且够用
            if i >= 1 and best is not None and best.confidence >= 0.55 and sc >= 120:
                break

        if best is None:
            return out
        out.collection_no = best.collection_no
        out.name = best.name
        out.class_name = best.class_name or (class_hint or "")
        out.confidence = best.confidence
        out.template = best.template
        out.top_candidates = best.top_candidates
        return out

    @staticmethod
    def _detect_support_badge(card: np.ndarray) -> bool:
        """检测编队卡「+助战」角标（国服为亮色文字，非整块红底）。

        使用 ``assets/templates/ui/support_badge_plus.png`` 多尺度模板匹配。
        阈值偏严，避免把立绘高光/礼装边误判为助战。
        """
        if card is None or card.size == 0:
            return False
        h, w = card.shape[:2]
        if h < 40 or w < 40:
            return False

        y0, y1 = int(h * 0.05), max(int(h * 0.05) + 8, int(h * 0.26))
        x0 = int(w * 0.18)
        search = card[y0:y1, x0:w]
        if search.size == 0:
            return False

        hsv = cv2.cvtColor(search, cv2.COLOR_BGR2HSV)
        gray = cv2.cvtColor(search, cv2.COLOR_BGR2GRAY)
        light = cv2.inRange(hsv, (0, 0, 165), (180, 110, 255))
        light2 = ((gray > 165) & (hsv[:, :, 1] < 120)).astype(np.uint8) * 255
        light_m = cv2.bitwise_or(light, light2)

        root = get_project_root() / "assets" / "templates" / "ui"
        tmpl_path = root / "support_badge_plus.png"
        if not tmpl_path.is_file():
            # 无模板时：仅极强亮色条带（宁缺毋滥）
            band = light_m[
                0 : max(8, light_m.shape[0] // 2), int(light_m.shape[1] * 0.25) :
            ]
            return bool(band.size) and float(band.mean()) / 255.0 > 0.28

        tmpl = cv2.imread(str(tmpl_path), cv2.IMREAD_GRAYSCALE)
        if tmpl is None or tmpl.size == 0:
            return False
        # 二值化模板
        _, tmpl_bin = cv2.threshold(tmpl, 40, 255, cv2.THRESH_BINARY)

        best = 0.0
        for sc in (0.55, 0.7, 0.85, 1.0, 1.15, 1.3):
            th = max(10, int(tmpl_bin.shape[0] * sc))
            tw = max(16, int(tmpl_bin.shape[1] * sc))
            if th >= light_m.shape[0] or tw >= light_m.shape[1]:
                continue
            t = cv2.resize(tmpl_bin, (tw, th), interpolation=cv2.INTER_AREA)
            try:
                res = cv2.matchTemplate(light_m, t, cv2.TM_CCOEFF_NORMED)
            except cv2.error:
                continue
            best = max(best, float(res.max()))
            if best >= 0.75:
                return True
        return best >= 0.75

    def identify_all(self, image: np.ndarray) -> list[FormationSlot]:
        slots: list[FormationSlot] = []
        for i in range(6):
            sl = self.identify_slot(image, i)
            if sl.is_empty:
                logger.info("编队槽{} -> 空位", i + 1)
            else:
                logger.info(
                    "编队槽{} -> #{} {} conf={:.3f} support={} tmpl={}",
                    i + 1,
                    sl.collection_no,
                    sl.name,
                    sl.confidence,
                    sl.is_support,
                    sl.template,
                )
            slots.append(sl)
        n_empty = sum(1 for s in slots if s.is_empty)
        n_occ = 6 - n_empty
        logger.info("编队占用 {}/6（空槽 {}）", n_occ, n_empty)
        return slots

    def occupied_slot_indices(self, slots: list[FormationSlot]) -> list[int]:
        """返回非空槽下标列表（满编 6 人则 0..5）。"""
        return [s.index for s in slots if not s.is_empty]

    # ------------------------------------------------------------------
    # skills / level (multi-frame merge)
    # ------------------------------------------------------------------

    def read_skills_from_card(self, card: np.ndarray) -> list[int | None]:
        """从单帧卡面技能条读 3 个数字；轮播空档/`-` 返回 None。

        优先识别 ``10/5/2`` 斜杠串（tesseract 白字）；失败再三等分模板。
        """
        if card is None or card.size == 0:
            return [None, None, None]
        h, w = card.shape[:2]
        # 技能轮播约在卡高 45%–70%（脸下、礼装上）
        slash = self._read_skills_slash_ocr(card)
        if slash is not None:
            return slash

        y_lo, y_hi = int(h * 0.42), int(h * 0.72)
        region = card[y_lo:y_hi, int(w * 0.05) : int(w * 0.95)]
        if region.size == 0:
            return [None, None, None]

        mask = white_digit_mask(region)
        row_d = (mask > 0).mean(axis=1)
        bands: list[np.ndarray] = []
        if row_d.max() >= 0.02:
            thr = max(0.03, float(row_d.max()) * 0.3)
            in_b, st = False, 0
            for i, d in enumerate(row_d):
                if d >= thr and not in_b:
                    in_b, st = True, i
                elif d < thr and in_b:
                    in_b = False
                    if i - st >= 10:
                        bands.append(region[st:i, :])
            if in_b and len(row_d) - st >= 10:
                bands.append(region[st:, :])
        if not bands:
            base = self.skill_band
            for y_delta in (0, -28, 28, -50, 50):
                y0 = base["y_off"] + y_delta
                if y0 < 0 or y0 + base["h"] > h:
                    continue
                bands.append(
                    card[
                        y0 : y0 + base["h"],
                        base["x_off"] : min(w, base["x_off"] + base["w"]),
                    ]
                )

        def _read_band(band: np.ndarray) -> list[int | None]:
            if band.size == 0:
                return [None, None, None]
            m = white_digit_mask(band)
            if float(m.mean()) / 255.0 < 0.02:
                return [None, None, None]
            enhanced = band.copy()
            enhanced[m == 0] = (enhanced[m == 0] * 0.25).astype(np.uint8)
            enhanced = cv2.resize(
                enhanced, None, fx=2.0, fy=2.0, interpolation=cv2.INTER_CUBIC
            )
            bw = enhanced.shape[1]
            skills: list[int | None] = []
            for i in range(3):
                sx0 = int(i * bw / 3)
                sx1 = int((i + 1) * bw / 3)
                skills.append(self._read_skill_digit(enhanced[:, sx0:sx1]))
            return skills

        best: list[int | None] = [None, None, None]
        best_score = -1
        for band in bands:
            sk = _read_band(band)
            n = sum(1 for v in sk if v is not None)
            score = n
            if any(v is not None and v >= 2 for v in sk):
                score += 2
            if any(v == 10 for v in sk if v is not None):
                score += 1
            if score > best_score:
                best_score = score
                best = sk
        return best

    def _read_skills_slash_ocr(self, card: np.ndarray) -> list[int | None] | None:
        """识别卡面 ``10/5/2`` 或 ``10/5/2 +3`` 形式（主技能轮播帧）。"""
        import re
        import subprocess

        h, w = card.shape[:2]
        for yf in (0.48, 0.52, 0.55, 0.58, 0.60, 0.62):
            y = int(h * yf)
            strip = card[y : min(h, y + 40), int(w * 0.06) : int(w * 0.94)]
            if strip.size == 0:
                continue
            hsv = cv2.cvtColor(strip, cv2.COLOR_BGR2HSV)
            m = cv2.inRange(hsv, (0, 0, 155), (180, 90, 255))
            if float(m.mean()) / 255.0 < 0.04:
                continue
            inv = np.full_like(m, 255)
            inv[m > 0] = 0
            inv = cv2.resize(inv, None, fx=3.0, fy=3.0, interpolation=cv2.INTER_CUBIC)
            inv = cv2.copyMakeBorder(inv, 12, 12, 12, 12, cv2.BORDER_CONSTANT, value=255)
            path = str(Path.cwd() / f".fgo_ocr_tmp_sk_{os.getpid()}.png")
            try:
                cv2.imwrite(path, inv)
                r = subprocess.run(
                    [
                        "tesseract",
                        path,
                        "stdout",
                        "--psm",
                        "7",
                        "-l",
                        "eng",
                        "-c",
                        "tessedit_char_whitelist=0123456789/",
                    ],
                    capture_output=True,
                    timeout=6,
                )
                text = r.stdout.decode("utf-8", errors="ignore").strip()
            except (subprocess.TimeoutExpired, FileNotFoundError, OSError):
                text = ""
            finally:
                try:
                    Path(path).unlink(missing_ok=True)
                except Exception:  # noqa: BLE001
                    pass
            m_sk = re.search(r"(10|[1-9])\s*/\s*(10|[1-9])\s*/\s*(10|[1-9])", text)
            if not m_sk:
                continue
            skills = [int(m_sk.group(i)) for i in (1, 2, 3)]
            if all(1 <= s <= 10 for s in skills):
                logger.debug("卡面斜杠技能 yf={:.2f} text={!r} -> {}", yf, text, skills)
                return skills
        return None

    @staticmethod
    def _read_skill_digit(patch: np.ndarray) -> int | None:
        """读单个技能等级 1–10；拒绝 11+ 的粘连误读。"""
        if patch is None or patch.size == 0:
            return None
        # 先试两位数（仅 10）
        v2 = read_number(patch, min_digits=1, max_digits=2, threshold=0.40)
        if v2 == 10:
            return 10
        # 单位数
        v1 = read_number(patch, min_digits=1, max_digits=1, threshold=0.42)
        if v1 is not None and 1 <= v1 <= 9:
            return int(v1)
        if v2 is not None and 1 <= v2 <= 9:
            return int(v2)
        # 72/27 类噪声：取各位中合理的 1–9
        if v2 is not None and v2 > 10:
            for d in (v2 % 10, v2 // 10):
                if 1 <= d <= 9:
                    # 更信单位数重读
                    return int(d) if d != 0 else None
        return None

    def read_level_from_card(self, card: np.ndarray) -> int | None:
        band = self._crop_level_band(card)
        val = read_number(band, min_digits=1, max_digits=3, threshold=0.42)
        if val is not None and 1 <= val <= 120:
            return int(val)
        # 自适应底部统计（等级在生命/攻击上方）
        _atk, _hp, lv = read_formation_card_stats(card)
        return lv

    def calibrate_slot_xs(self, image: np.ndarray) -> list[int]:
        """从编队截图估计 6 槽左缘，减少硬编码偏移。

        在卡顶金框带做竖直边缘投影，取 6 个强峰；失败则保留默认。
        """
        if image is None or image.size == 0:
            return list(self.slot_xs)
        y0 = int(self.card["y0"])
        # 卡顶横幅区（职阶/序号条）金框竖边最明显
        band = image[y0 + 10 : y0 + 90, 40:1750]
        if band.size == 0:
            return list(self.slot_xs)
        gray = cv2.cvtColor(band, cv2.COLOR_BGR2GRAY)
        sx = cv2.Sobel(gray, cv2.CV_32F, 1, 0, ksize=3)
        proj = np.abs(sx).mean(axis=0)
        proj = np.convolve(proj, np.ones(5) / 5.0, mode="same")
        thr = float(proj.mean() + 0.8 * proj.std())
        peaks: list[tuple[int, float]] = []
        for i in range(8, len(proj) - 8):
            if proj[i] < thr:
                continue
            if proj[i] >= proj[i - 4 : i + 5].max():
                peaks.append((i + 40, float(proj[i])))  # +40 还原 x 偏移
        # 非极大抑制：峰间距 ≥ 200
        peaks.sort(key=lambda t: -t[1])
        kept: list[int] = []
        for x, _s in peaks:
            if any(abs(x - kx) < 200 for kx in kept):
                continue
            kept.append(x)
            if len(kept) >= 8:
                break
        kept.sort()
        # 取最左 6 个合理峰
        kept = [x for x in kept if 40 <= x <= 1650][:6]
        if len(kept) < 5:
            logger.debug("槽位自校准峰不足 {}，沿用默认", len(kept))
            return list(self.slot_xs)
        # 不足 6 则按中位间距外推
        if len(kept) == 5:
            gaps = [kept[i + 1] - kept[i] for i in range(4)]
            step = int(np.median(gaps))
            kept.append(kept[-1] + step)
        self.slot_xs = kept[:6]
        self._slots_calibrated = True
        logger.info("编队槽位自校准 xs={}", self.slot_xs)
        return list(self.slot_xs)

    def read_atk_hp_level_from_card(
        self, card: np.ndarray
    ) -> tuple[int | None, int | None, int | None]:
        """编队卡面读 ATK/HP/等级（含礼装加成），不用详情页。"""
        return read_formation_card_stats(card)

    def apply_atk_hp_from_image(
        self, slots: list[FormationSlot], image: np.ndarray
    ) -> None:
        """从编队截图写入各槽 ATK/HP/等级。

        优先整栏 pponnxcr（按检测框 x 分槽，与 FGO-py 同源引擎）；
        缺口再单卡裁切级联识别。空槽跳过，避免吞邻卡残字。
        """
        band: dict[int, tuple[int | None, int | None, int | None]] = {}
        try:
            band = read_formation_stats_band(
                image,
                self.slot_xs,
                card_y0=int(self.card["y0"]),
                card_h=int(self.card["h"]),
                card_w=int(self.card["w"]),
            )
        except Exception as exc:  # noqa: BLE001
            logger.warning("整栏编队数值 OCR 失败: {}", exc)

        # 默认槽位若几乎读不到，再尝试金框自校准一次
        filled = sum(
            1
            for v in band.values()
            if v[0] is not None or v[1] is not None
        )
        if filled < 2 and not self._slots_calibrated:
            try:
                old = list(self.slot_xs)
                self.calibrate_slot_xs(image)
                band2 = read_formation_stats_band(
                    image,
                    self.slot_xs,
                    card_y0=int(self.card["y0"]),
                    card_h=int(self.card["h"]),
                    card_w=int(self.card["w"]),
                )
                filled2 = sum(
                    1
                    for v in band2.values()
                    if v[0] is not None or v[1] is not None
                )
                if filled2 > filled:
                    band = band2
                else:
                    self.slot_xs = old
                    self._slots_calibrated = False
            except Exception as exc:  # noqa: BLE001
                logger.debug("槽位校准失败: {}", exc)

        for sl in slots:
            card = self._crop_card(image, sl.index)
            # 已标记或现检空位：清空数值，不 OCR
            if sl.is_empty or card.size == 0 or self._is_empty_card(card):
                sl.is_empty = True
                sl.atk = None
                sl.hp = None
                sl.level = None
                sl.collection_no = None
                logger.info("编队槽{} 空位，跳过 ATK/HP", sl.index + 1)
                continue
            atk = hp = lv = None
            if sl.index in band:
                atk, hp, lv = band[sl.index]
            # 缺口：单卡补读（pponnxcr → 模板/tesseract）
            if atk is None or hp is None or lv is None:
                if card.size:
                    a2, h2, l2 = self.read_atk_hp_level_from_card(card)
                    atk = atk if atk is not None else a2
                    hp = hp if hp is not None else h2
                    lv = lv if lv is not None else l2
            if atk is not None:
                sl.atk = atk
            if hp is not None:
                sl.hp = hp
            if lv is not None:
                sl.level = lv
            logger.info(
                "编队槽{} 卡面数值 atk={} hp={} lv={}",
                sl.index + 1,
                sl.atk,
                sl.hp,
                sl.level,
            )

    @staticmethod
    def _is_empty_card(card: np.ndarray) -> bool:
        """判断编队卡是否为空位（右侧灰「选择」板）。

        有从者时：顶部星级金黄、底部生命/攻击金黄字、立绘高饱和。
        空位时：立绘接近灰（饱和≈0）、纹理弱、无星级、底部几乎无属性金黄。
        满编 6 人时全部非空；1–5 人时尾部空槽需过滤，避免吞邻卡残字。
        """
        if card is None or card.size == 0:
            return True
        h, w = card.shape[:2]
        if h < 80 or w < 60:
            return True

        def _gold_ratio(roi: np.ndarray) -> float:
            if roi is None or roi.size == 0:
                return 0.0
            hsv = cv2.cvtColor(roi, cv2.COLOR_BGR2HSV)
            m = cv2.inRange(hsv, (12, 50, 140), (40, 255, 255))
            return float(m.mean()) / 255.0

        # 1) 底部属性行（生命/攻击）— 有从者时金黄字密集
        bot = card[int(h * 0.78) : int(h * 0.96), int(w * 0.08) : int(w * 0.95)]
        gold_bot = _gold_ratio(bot)
        if gold_bot >= 0.08:
            return False  # 明确有属性数字

        # 2) 顶部星级条
        top = card[0 : max(12, int(h * 0.14)), int(w * 0.18) : int(w * 0.92)]
        gold_top = _gold_ratio(top)
        if gold_top >= 0.06:
            return False  # 有星级

        # 3) 立绘区饱和度 / 纹理
        face = card[int(h * 0.12) : int(h * 0.55), int(w * 0.12) : int(w * 0.88)]
        if face.size == 0:
            return True
        hsv = cv2.cvtColor(face, cv2.COLOR_BGR2HSV)
        sat = float(hsv[:, :, 1].mean())
        gray = cv2.cvtColor(face, cv2.COLOR_BGR2GRAY)
        std = float(gray.std())

        # 空位：灰板（饱和极低）+ 纹理少 + 无星级/属性金黄
        if sat < 25.0 and std < 35.0 and gold_bot < 0.06 and gold_top < 0.04:
            return True
        # 中等不确定：再收紧 — 几乎无彩色且底部无金字
        if sat < 18.0 and gold_bot < 0.05:
            return True
        return False

    @staticmethod
    def _merge_skill_votes(
        frames: list[list[int | None]],
    ) -> list[int | None]:
        """多帧技能合并：每位取众数（忽略 None）；无有效则 None。"""
        merged: list[int | None] = []
        for i in range(3):
            votes = [f[i] for f in frames if f[i] is not None and 1 <= int(f[i]) <= 10]
            if not votes:
                merged.append(None)
                continue
            # 众数
            counts: dict[int, int] = {}
            for v in votes:
                counts[int(v)] = counts.get(int(v), 0) + 1
            best = max(counts.items(), key=lambda kv: (kv[1], kv[0]))
            merged.append(best[0])
        return merged

    def apply_stats_from_image(
        self, slots: list[FormationSlot], image: np.ndarray
    ) -> None:
        """单帧写入技能/等级（覆盖到 slot，供多帧外层合并）。空槽跳过。"""
        for sl in slots:
            if sl.is_empty:
                continue
            card = self._crop_card(image, sl.index)
            if card.size == 0 or self._is_empty_card(card):
                sl.is_empty = True
                continue
            skills = self.read_skills_from_card(card)
            sl.skill_levels = skills
            lv = self.read_level_from_card(card)
            if lv is not None:
                sl.level = lv

    def read_skills_multiframe(
        self,
        screenshot_fn: Callable[[], np.ndarray],
        slots: list[int] | range | None = None,
        *,
        frames: int = 6,
        interval_sec: float = 0.40,
        first_image: np.ndarray | None = None,
    ) -> dict[int, list[int | None]]:
        """对指定槽位做多帧技能条采样合并（不重识别身份）。

        用于编队页助战位：技能在卡面轮播，无需长按详情。空槽返回全 None。
        """
        slot_ids = list(slots) if slots is not None else list(range(6))
        # 用首帧过滤空槽
        probe = first_image
        if probe is None:
            try:
                probe = screenshot_fn()
            except Exception:  # noqa: BLE001
                probe = None
        empty_ids: set[int] = set()
        if probe is not None:
            for i in slot_ids:
                card = self._crop_card(probe, i)
                if card.size == 0 or self._is_empty_card(card):
                    empty_ids.add(i)

        active = [i for i in slot_ids if i not in empty_ids]
        votes: dict[int, list[list[int | None]]] = {i: [] for i in active}
        imgs: list[np.ndarray] = []
        if first_image is not None:
            imgs.append(first_image)
        elif probe is not None:
            imgs.append(probe)
        while len(imgs) < max(1, frames):
            if imgs:
                time.sleep(interval_sec)
            try:
                imgs.append(screenshot_fn())
            except Exception as exc:  # noqa: BLE001
                logger.warning("read_skills_multiframe 截图失败: {}", exc)
                break
        out: dict[int, list[int | None]] = {
            i: [None, None, None] for i in slot_ids
        }
        if not imgs or not active:
            return out
        for fr in imgs:
            for i in active:
                card = self._crop_card(fr, i)
                votes[i].append(self.read_skills_from_card(card))
        for i in active:
            out[i] = self._merge_skill_votes(votes[i])
        return out

    def read_party(
        self,
        image: np.ndarray | None = None,
        *,
        screenshot_fn: Callable[[], np.ndarray] | None = None,
        skill_frames: int = 0,
        skill_interval_sec: float = 0.35,
        existing_stats: dict[int, dict[str, Any]] | None = None,
    ) -> FormationReadResult:
        """识别编队身份 + 卡面 ATK/HP/等级。

        **不在此读技能**：
        - 自机技能：长按详情（``PartyDetailFlow``）
        - 助战技能：选助战列表行内采样（``SupportSelector`` / ``read_skills_from_row``）

        Parameters
        ----------
        image:
            截图；若为 None 且提供 ``screenshot_fn`` 则拍一帧。
        screenshot_fn:
            实机截图回调（仅在 image 为 None 时用）。
        skill_frames:
            已废弃，忽略。保留参数仅为兼容旧脚本。
        existing_stats:
            可选：slot_index -> {atk, hp, skill_levels, level} 覆盖
            （``skill_levels`` 通常来自助战选择缓存）。
        """
        del skill_frames, skill_interval_sec  # 不再编队多帧采技能
        self.ensure_index()
        if image is None:
            if screenshot_fn is None:
                return FormationReadResult(success=False, reason="no_image")
            image = screenshot_fn()

        slots = self.identify_all(image)
        # 首帧即读 ATK/HP（含礼装，卡面底部稳定）；空槽已过滤
        self.apply_atk_hp_from_image(slots, image)

        for i, sl in enumerate(slots):
            # 技能默认空；由详情/助战选择注入
            if sl.skill_levels is None or all(s is None for s in sl.skill_levels):
                sl.skill_levels = [None, None, None]
            if existing_stats and i in existing_stats:
                ex = existing_stats[i]
                if "atk" in ex:
                    sl.atk = int(ex["atk"])
                if "hp" in ex:
                    sl.hp = int(ex["hp"])
                if "skill_levels" in ex:
                    sl.skill_levels = list(ex["skill_levels"])
                if "level" in ex:
                    sl.level = int(ex["level"])
            logger.info(
                "编队槽{} 技能={} atk={} hp={} 等级={} #{}",
                i + 1,
                sl.skill_levels,
                sl.atk,
                sl.hp,
                sl.level,
                sl.collection_no,
            )

        ok = sum(1 for s in slots if s.collection_no is not None) >= 1
        return FormationReadResult(
            success=ok,
            slots=slots,
            frames_used=1,
            reason="ok" if ok else "no_servants",
        )
