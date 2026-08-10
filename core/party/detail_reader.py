"""从者详情页（能力）读取：**仅技能等级**。

ATK/HP 含礼装加成，应在编队卡面读取（见 formation_reader / digits.read_formation_card_stats），
不要从详情页读。

技能：标题行「技能N … 等级M」；优先 pponnxcr，Tesseract 兜底。
过滤描述里的「[等级N]」。
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.utils.config import get_project_root
from core.utils.logger import get_logger

logger = get_logger("party.detail")

# 详情页 ROI（逻辑 1920×1080）— 右侧能力面板
SKILL_PANEL = (760, 180, 1100, 820)

# 技能标题「…等级10」；(?!\d) 避免「等级 60」→6；排除描述「[等级5]」
_LEVEL_RE = re.compile(r"(?<![\[【])等\s*级\s*(10|[1-9])(?!\d)(?![\]】])")
# 从者/礼装总等级「等级 60/60」「等级15/100」— 绝非技能等级
_SERVANT_OR_CE_LEVEL_RE = re.compile(r"等\s*级\s*\d+\s*/\s*\d+")
# 「技能 1 … 等级10」
_SKILL_NUM_LEVEL_RE = re.compile(
    r"技\s*能\s*([123])\s*.{0,48}?等\s*级\s*(10|[1-9])(?!\d)",
    re.DOTALL,
)
_HELD_SKILLS_MARKERS = ("持有技能", "持有技")
_CLASS_SKILLS_MARKERS = ("职阶技能", "职阶技")
_CE_SECTION_MARKERS = ("概念礼装", "礼装")


@dataclass
class ServantDetail:
    """详情页解析结果（仅技能）。atk/hp/level 固定为 None，由编队卡面填写。"""

    skill_levels: list[int | None] = field(default_factory=lambda: [None, None, None])
    skill_names: list[str] = field(default_factory=list)
    atk: int | None = None  # 兼容字段，始终 None
    hp: int | None = None
    level: int | None = None
    conf: float = 0.0
    raw: dict[str, Any] = field(default_factory=dict)

    def skills_filled(self, default: int = 0) -> list[int]:
        out: list[int] = []
        for s in self.skill_levels:
            if s is None or s <= 0:
                out.append(default)
            else:
                out.append(int(min(10, s)))
        while len(out) < 3:
            out.append(default)
        return out[:3]

    @property
    def ok(self) -> bool:
        return sum(1 for s in self.skill_levels if s is not None and 1 <= s <= 10) >= 1


def _tessdata_dir() -> str | None:
    root = get_project_root() / "assets" / "tessdata"
    if (root / "chi_sim.traineddata").is_file():
        return str(root.resolve())
    # homebrew
    for p in (
        Path("/opt/homebrew/share/tessdata"),
        Path("/usr/local/share/tessdata"),
    ):
        if (p / "chi_sim.traineddata").is_file() or (p / "eng.traineddata").is_file():
            return str(p)
    return None


def _ocr_text(image: np.ndarray, *, psm: int = 7, whitelist: str | None = None) -> str:
    try:
        import pytesseract
    except ImportError:
        return ""
    td = _tessdata_dir()
    cfg = f"--psm {psm}"
    if td:
        cfg = f"--tessdata-dir {td} " + cfg
    if whitelist:
        cfg += f" -c tessedit_char_whitelist={whitelist}"
    lang = "chi_sim+eng" if td and Path(td, "chi_sim.traineddata").is_file() else "eng"
    try:
        if image.ndim == 2:
            pass
        elif image.shape[2] == 3:
            pass
        return pytesseract.image_to_string(image, lang=lang, config=cfg) or ""
    except Exception as exc:  # noqa: BLE001
        logger.debug("OCR fail: {}", exc)
        return ""


def _prep_for_ocr(bgr: np.ndarray, scale: float = 2.0) -> list[np.ndarray]:
    """多种预处理供 OCR。"""
    out: list[np.ndarray] = []
    if bgr is None or bgr.size == 0:
        return out
    up = cv2.resize(bgr, None, fx=scale, fy=scale, interpolation=cv2.INTER_CUBIC)
    out.append(up)
    g = cv2.cvtColor(up, cv2.COLOR_BGR2GRAY)
    out.append(g)
    g2 = cv2.equalizeHist(g)
    out.append(g2)
    _, th = cv2.threshold(g, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)
    out.append(th)
    _, th2 = cv2.threshold(g, 0, 255, cv2.THRESH_BINARY_INV + cv2.THRESH_OTSU)
    out.append(th2)
    return out


class DetailReader:
    """解析从者详情「能力」页 — 仅技能等级。"""

    def __init__(self) -> None:
        self.skill_panel = SKILL_PANEL

    def is_detail_screen(self, image: np.ndarray) -> bool:
        """详情页：能力橙 tab + 左侧大立绘。"""
        if image is None or image.size == 0:
            return False
        h, w = image.shape[:2]
        if h < 600 or w < 1000:
            return False
        tab = image[120:200, 860:1150]
        hsv_tab = cv2.cvtColor(tab, cv2.COLOR_BGR2HSV)
        orange = cv2.inRange(hsv_tab, (8, 60, 100), (35, 255, 255))
        has_ability_tab = float(orange.mean()) / 255.0 > 0.04
        left = image[150:750, 40:700]
        hsv = cv2.cvtColor(left, cv2.COLOR_BGR2HSV)
        sat = float(hsv[:, :, 1].mean())
        # 底部属性区亮度（有金框卡底时偏亮）
        bot = image[980:1050, 80:350]
        bot_bright = float(cv2.cvtColor(bot, cv2.COLOR_BGR2GRAY).mean())
        return has_ability_tab and sat > 40 and bot_bright > 40

    def is_ability_tab(self, image: np.ndarray) -> bool:
        tab = image[125:195, 860:1120]
        if tab.size == 0:
            return True
        hsv = cv2.cvtColor(tab, cv2.COLOR_BGR2HSV)
        orange = cv2.inRange(hsv, (8, 80, 120), (30, 255, 255))
        return float(orange.mean()) / 255.0 > 0.06

    def parse(self, image: np.ndarray) -> ServantDetail:
        """只解析技能等级；atk/hp/level 保持 None（由编队卡面填写）。"""
        detail = ServantDetail()
        if image is None or image.size == 0:
            return detail

        skills = self._read_skills_ocr(image)
        detail.skill_levels = skills
        # 明确不在详情读 ATK/HP（礼装加成只在编队卡显示正确）
        detail.atk = None
        detail.hp = None
        detail.level = None

        n_ok = sum(1 for s in skills if s is not None)
        detail.conf = n_ok / 3.0
        detail.raw = {"skills": skills}
        logger.info("详情技能 skills={} conf={:.2f}", skills, detail.conf)
        return detail

    @staticmethod
    def merge_skill_levels(
        *candidates: list[int | None] | None,
    ) -> list[int | None]:
        """多帧合并：只填空槽，不覆盖已有值（避免总览假阳盖掉持有技能真值）。"""
        out: list[int | None] = [None, None, None]
        for cand in candidates:
            if not cand:
                continue
            for i in range(3):
                if out[i] is not None:
                    continue
                if i < len(cand) and cand[i] is not None:
                    v = int(cand[i])  # type: ignore[arg-type]
                    if 1 <= v <= 10:
                        out[i] = v
        return out

    def skill_title_hits(self, image: np.ndarray) -> list[tuple[int, int, str]]:
        """返回 (panel_y, level, text) 技能标题命中（仅持有技能段）。"""
        return self._collect_skill_title_hits(image)

    def has_held_skills_section(self, image: np.ndarray) -> bool:
        """当前帧是否露出「持有技能」标题。"""
        rows = self._ocr_panel_rows(image)
        if not rows:
            return False
        return self._section_y_bounds(rows)[0] is not None

    def looks_overscrolled(self, image: np.ndarray) -> bool:
        """技能区是否滑过头（职阶技能在上、持有技能已滚没）。"""
        rows = self._ocr_panel_rows(image)
        if not rows:
            return False
        full = "".join(t.replace(" ", "") for _, t in rows)
        y_held, y_class = self._section_y_bounds(rows)
        if y_class is not None and y_held is None:
            return True
        if "职阶技能" in full or "职阶技" in full:
            # 有职阶、无技能1/2 标题 → 过头
            has_s12 = any(
                re.search(r"技\s*能\s*[12]", t) for _, t in rows
            )
            if not has_s12 and y_held is None:
                return True
        return False

    def _read_skills_ocr(self, image: np.ndarray) -> list[int | None]:
        """只解析「持有技能」段内的技能1–3 等级。"""
        by_num = self._read_skills_pponnxcr(image)
        if by_num is not None and any(s is not None for s in by_num):
            return by_num

        # tesseract 兜底（同样要求持有技能上下文）
        hits = self._collect_skill_title_hits(image)
        if not hits:
            return [None, None, None]
        hits.sort(key=lambda t: t[0])
        clusters: list[list[tuple[int, int, str]]] = []
        for item in hits:
            if not clusters or item[0] - clusters[-1][-1][0] > 70:
                clusters.append([item])
            else:
                clusters[-1].append(item)
        levels_y: list[int | None] = [None, None, None]
        for idx, cl in enumerate(clusters[:3]):
            counts: dict[int, int] = {}
            for _, lv, _tx in cl:
                counts[lv] = counts.get(lv, 0) + 1
            levels_y[idx] = max(counts.items(), key=lambda kv: kv[1])[0]
        return levels_y

    def _crop_skill_panel(self, image: np.ndarray) -> np.ndarray | None:
        px, py, pw, ph = self.skill_panel
        ih, iw = image.shape[:2]
        panel = image[
            max(0, py) : min(ih, py + ph),
            max(0, px) : min(iw, px + pw),
        ]
        if panel.size == 0:
            return None
        return panel

    def _ocr_panel_rows(self, image: np.ndarray) -> list[tuple[float, str]]:
        """pponnxcr 面板行 (cy, text)；失败返回 []。"""
        try:
            from core.support.digits import _get_pponnxcr
        except Exception:  # noqa: BLE001
            return []
        ocr = _get_pponnxcr()
        if ocr is None:
            return []
        panel = self._crop_skill_panel(image)
        if panel is None:
            return []
        try:
            items = ocr.detect_and_ocr(panel)
        except Exception as exc:  # noqa: BLE001
            logger.debug("详情 pponnxcr fail: {}", exc)
            return []
        if not items:
            return []

        rows: list[tuple[float, str]] = []
        for it in items:
            text = ""
            cy = 0.0
            box = None
            try:
                if isinstance(it, (list, tuple)) and len(it) >= 2:
                    box, text = it[0], str(it[1])
                elif hasattr(it, "text"):
                    text = str(getattr(it, "text", "") or "")
                    box = getattr(it, "box", None)
                    if box is None:
                        box = getattr(it, "points", None)
                else:
                    continue
                if box is not None:
                    try:
                        ys = [float(p[1]) for p in box]
                        if ys:
                            cy = sum(ys) / len(ys)
                    except Exception:  # noqa: BLE001
                        cy = 0.0
            except Exception:  # noqa: BLE001
                continue
            t = (text or "").strip()
            if t:
                rows.append((cy, t))
        rows.sort(key=lambda r: r[0])
        return rows

    @staticmethod
    def _section_y_bounds(
        rows: list[tuple[float, str]],
    ) -> tuple[float | None, float | None]:
        """返回 (持有技能 y, 职阶技能 y)。"""
        y_held: float | None = None
        y_class: float | None = None
        for cy, t in rows:
            compact = t.replace(" ", "").replace("\n", "")
            if y_held is None and any(m in compact for m in _HELD_SKILLS_MARKERS):
                y_held = cy
            if y_class is None and any(m in compact for m in _CLASS_SKILLS_MARKERS):
                y_class = cy
        return y_held, y_class

    @staticmethod
    def _is_skill_level_text(text: str) -> bool:
        """是否可作为技能标题上的等级（排除 60/60、礼装 15/100）。"""
        if not text:
            return False
        if _SERVANT_OR_CE_LEVEL_RE.search(text):
            return False
        # 单独「等级」无数字、或牵绊等
        compact = text.replace(" ", "")
        if "牵绊" in compact or "絆" in compact:
            return False
        if "消耗" in compact:
            return False
        return _LEVEL_RE.search(text) is not None

    def _read_skills_pponnxcr(self, image: np.ndarray) -> list[int | None] | None:
        """pponnxcr：仅在「持有技能」…「职阶技能」之间解析技能1–3。"""
        rows = self._ocr_panel_rows(image)
        if not rows:
            return None

        y_held, y_class = self._section_y_bounds(rows)
        if y_held is None:
            # 未露出持有技能 → 不读（避免总览等级60 / 礼装「技能1」）
            logger.debug("详情无「持有技能」段，跳过技能 OCR")
            return [None, None, None]

        y_lo = y_held - 5
        y_hi = y_class if y_class is not None else 1e9
        # 持有技能段内的行
        section = [(cy, t) for cy, t in rows if y_lo <= cy < y_hi]
        if not section:
            return [None, None, None]

        full = " ".join(t for _, t in section)
        by_idx: list[int | None] = [None, None, None]
        skill_anchors: list[tuple[float, int]] = []
        title_lvs: list[tuple[float, int]] = []

        for cy, t in section:
            compact = t.replace(" ", "")
            # 跳过段标题本身
            if any(m in compact for m in _HELD_SKILLS_MARKERS):
                continue
            if any(m in compact for m in _CE_SECTION_MARKERS):
                continue

            m_sk = re.search(r"技\s*能\s*([123])", t)
            if m_sk and not self._is_skill_level_text(t):
                # 纯「技能 1」锚点（名称在旁 box）
                skill_anchors.append((cy, int(m_sk.group(1)) - 1))
                continue

            if self._looks_like_desc(t):
                continue
            if not self._is_skill_level_text(t):
                continue
            m = _LEVEL_RE.search(t)
            if not m:
                continue
            lv = int(m.group(1))
            if not (1 <= lv <= 10):
                continue
            title_lvs.append((cy, lv))
            if m_sk:
                by_idx[int(m_sk.group(1)) - 1] = lv
            else:
                m_both = re.search(r"技\s*能\s*([123])", t)
                if m_both:
                    by_idx[int(m_both.group(1)) - 1] = lv

        for m in _SKILL_NUM_LEVEL_RE.finditer(full):
            si = int(m.group(1)) - 1
            lv = int(m.group(2))
            if 0 <= si < 3 and 1 <= lv <= 10 and by_idx[si] is None:
                by_idx[si] = lv

        # 锚点「技能N」就近匹配同段标题等级
        for ay, si in skill_anchors:
            if by_idx[si] is not None:
                continue
            best: tuple[float, int] | None = None
            for ty, lv in title_lvs:
                d = abs(ty - ay)
                if d > 90:
                    continue
                if best is None or d < best[0]:
                    best = (d, lv)
            if best is not None:
                by_idx[si] = best[1]

        n = sum(1 for s in by_idx if s is not None)
        if n >= 1:
            return by_idx

        # 段内仅有「…等级M」无技能序号时：按 y 序填（最多 3）
        if title_lvs:
            title_lvs.sort(key=lambda x: x[0])
            y_levels: list[int | None] = []
            prev_y = -999.0
            for cy, lv in title_lvs:
                if cy - prev_y < 50:
                    continue
                y_levels.append(lv)
                prev_y = cy
                if len(y_levels) >= 3:
                    break
            while len(y_levels) < 3:
                y_levels.append(None)
            return y_levels

        return [None, None, None]

    def _collect_skill_title_hits(
        self, image: np.ndarray
    ) -> list[tuple[int, int, str]]:
        """Tesseract 条带兜底；若 pponnx 能见持有技能则限制 y 下界。"""
        panel = self._crop_skill_panel(image)
        if panel is None:
            return []

        y_min = 0
        rows = self._ocr_panel_rows(image)
        if rows:
            y_held, y_class = self._section_y_bounds(rows)
            if y_held is None:
                return []  # 无持有技能段不扫
            y_min = int(max(0, y_held - 10))
            y_max = int(y_class) if y_class is not None else panel.shape[0]
        else:
            y_max = panel.shape[0]

        hits: list[tuple[int, int, str]] = []
        h, w = panel.shape[:2]
        win = 70
        step = 40
        for y in range(y_min, max(y_min + 1, min(y_max, h) - win), step):
            strip = panel[y : y + win, 0 : min(w, int(w * 0.95))]
            if float(cv2.cvtColor(strip, cv2.COLOR_BGR2GRAY).mean()) < 30:
                continue
            text = self._ocr_skill_strip(strip)
            if not text or "等级" not in text:
                continue
            if self._looks_like_desc(text):
                continue
            if not self._is_skill_level_text(text):
                continue
            m = _LEVEL_RE.search(text)
            if not m:
                continue
            lv = int(m.group(1))
            if 1 <= lv <= 10:
                hits.append((y, lv, text.replace("\n", " ")[:50]))
        return hits

    @staticmethod
    def _looks_like_desc(text: str) -> bool:
        t = text.replace(" ", "")
        if "[" in text or "【" in text:
            return True
        desc_marks = ("回合", "付与", "提升", "降低", "概率", "状态", "自身", "敌方")
        if len(t) > 28 and any(k in t for k in desc_marks):
            return True
        return False

    def _levels_from_text(self, text: str) -> list[int]:
        out: list[int] = []
        for line in text.splitlines():
            if self._looks_like_desc(line):
                continue
            if not self._is_skill_level_text(line):
                continue
            m = _LEVEL_RE.search(line)
            if m:
                out.append(int(m.group(1)))
        return out

    def _ocr_skill_strip(self, strip: np.ndarray) -> str:
        texts: list[str] = []
        up = cv2.resize(strip, None, fx=2.0, fy=2.0, interpolation=cv2.INTER_CUBIC)
        gray = cv2.cvtColor(up, cv2.COLOR_BGR2GRAY)
        for img in (up, gray):
            t = _ocr_text(img, psm=7)
            if t.strip():
                texts.append(t.strip())
        with_lv = [t for t in texts if "等级" in t and not self._looks_like_desc(t)]
        if with_lv:
            return max(with_lv, key=len)
        with_lv2 = [t for t in texts if "等级" in t]
        if with_lv2:
            return max(with_lv2, key=len)
        return max(texts, key=len) if texts else ""

    def find_skill_levels_by_scan(self, image: np.ndarray) -> list[int | None]:
        return self._read_skills_ocr(image)
