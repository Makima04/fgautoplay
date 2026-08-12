"""等级 / 技能 / 编队 ATK·HP 数字识别（模板匹配，尽量不用 OCR）。"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.utils.logger import get_logger

logger = get_logger("support.digits")

# 预生成 + 可选磁盘模板（灰度，黑底白字）
_DIGIT_TEMPLATES: dict[str, np.ndarray] | None = None


def _render_digit_templates() -> dict[str, np.ndarray]:
    """用 OpenCV 字体渲染 0-9，多尺寸，供 TM 匹配。"""
    out: dict[str, np.ndarray] = {}
    for d in range(10):
        ch = str(d)
        # 大号与小号
        for scale, tag in ((1.0, "lg"), (0.7, "sm"), (0.55, "xs"), (1.3, "xl")):
            h, w = int(36 * scale) + 8, int(24 * scale) + 8
            canvas = np.zeros((max(h, 12), max(w, 10)), dtype=np.uint8)
            thickness = 2 if scale >= 0.7 else 1
            cv2.putText(
                canvas,
                ch,
                (2, canvas.shape[0] - 4),
                cv2.FONT_HERSHEY_SIMPLEX,
                scale,
                255,
                thickness,
                cv2.LINE_AA,
            )
            # 裁掉空边
            ys, xs = np.where(canvas > 0)
            if len(xs) == 0:
                continue
            crop = canvas[ys.min() : ys.max() + 1, xs.min() : xs.max() + 1]
            out[f"{ch}_{tag}"] = crop
    return out


def _load_disk_digit_templates() -> dict[str, np.ndarray]:
    """加载 assets/templates/digits/** 下的实机裁剪模板。"""
    out: dict[str, np.ndarray] = {}
    try:
        from core.utils.config import get_project_root

        root = get_project_root() / "assets" / "templates" / "digits"
    except Exception:  # noqa: BLE001
        return out
    if not root.is_dir():
        return out
    for p in root.rglob("*.png"):
        stem = p.stem.split("_")[0]
        if not (stem.isdigit() and len(stem) == 1):
            continue
        im = cv2.imread(str(p), cv2.IMREAD_GRAYSCALE)
        if im is None or im.size == 0:
            continue
        if im.mean() > 127:
            im = 255 - im
        # 去空边
        ys, xs = np.where(im > 30)
        if len(xs) == 0:
            continue
        im = im[ys.min() : ys.max() + 1, xs.min() : xs.max() + 1]
        key = f"{stem}_disk_{p.parent.name}_{p.stem}"
        out[key] = im
    return out


def get_digit_templates() -> dict[str, np.ndarray]:
    global _DIGIT_TEMPLATES
    if _DIGIT_TEMPLATES is None:
        _DIGIT_TEMPLATES = _render_digit_templates()
        _DIGIT_TEMPLATES.update(_load_disk_digit_templates())
    return _DIGIT_TEMPLATES


def reload_digit_templates() -> None:
    global _DIGIT_TEMPLATES
    _DIGIT_TEMPLATES = None
    get_digit_templates()


def _binarize_for_digits(bgr: np.ndarray) -> np.ndarray:
    """亮色数字（白/黄）→ 白字黑底。"""
    if bgr is None or bgr.size == 0:
        return np.zeros((1, 1), np.uint8)
    if bgr.ndim == 2:
        gray = bgr
    else:
        gray = cv2.cvtColor(bgr, cv2.COLOR_BGR2GRAY)
    # 高亮区域
    _, thr = cv2.threshold(gray, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)
    # 若白底黑字则反转
    if thr.mean() > 127:
        thr = 255 - thr
    return thr


def yellow_gold_mask(bgr: np.ndarray) -> np.ndarray:
    """编队卡底 ATK/HP 金黄字 mask。"""
    if bgr is None or bgr.size == 0:
        return np.zeros((1, 1), np.uint8)
    hsv = cv2.cvtColor(bgr, cv2.COLOR_BGR2HSV)
    # 金黄 / 橙黄
    m1 = cv2.inRange(hsv, (12, 50, 120), (40, 255, 255))
    m2 = cv2.inRange(hsv, (8, 40, 160), (45, 200, 255))
    m = cv2.bitwise_or(m1, m2)
    m = cv2.morphologyEx(m, cv2.MORPH_CLOSE, np.ones((2, 2), np.uint8))
    return m


def white_digit_mask(bgr: np.ndarray) -> np.ndarray:
    """技能条白/青数字 mask。"""
    if bgr is None or bgr.size == 0:
        return np.zeros((1, 1), np.uint8)
    hsv = cv2.cvtColor(bgr, cv2.COLOR_BGR2HSV)
    m_white = cv2.inRange(hsv, (0, 0, 155), (180, 90, 255))
    m_cyan = cv2.inRange(hsv, (70, 15, 130), (120, 255, 255))
    return cv2.bitwise_or(m_white, m_cyan)


def read_number(
    patch: np.ndarray,
    min_digits: int = 1,
    max_digits: int = 3,
    threshold: float = 0.55,
    min_value: int = 1,
    max_value: int = 120,
) -> int | None:
    """从补丁中读取连续数字（如等级 80/100 中的 80）。

    策略：二值化 → 多模板滑窗 → 按 x 排序拼成整数。
    失败返回 None。

    Args:
        min_value / max_value: 合法数值范围（ATK/HP 可放宽到 50000）。
    """
    if patch is None or patch.size == 0:
        return None
    binary = _binarize_for_digits(patch)
    templates = get_digit_templates()
    # 放大一点便于匹配
    if binary.shape[0] < 20:
        binary = cv2.resize(binary, None, fx=2.0, fy=2.0, interpolation=cv2.INTER_CUBIC)

    hits: list[tuple[int, int, float]] = []  # (x, digit, conf)
    bh, bw = binary.shape[:2]
    for name, tmpl in templates.items():
        th, tw = tmpl.shape[:2]
        if th >= bh or tw >= bw:
            continue
        digit = int(name.split("_")[0])
        try:
            res = cv2.matchTemplate(binary, tmpl, cv2.TM_CCOEFF_NORMED)
        except cv2.error:
            continue
        loc = np.where(res >= threshold)
        for y, x in zip(loc[0], loc[1]):
            conf = float(res[y, x])
            hits.append((int(x), digit, conf))

    if not hits:
        return None

    # NMS：相近 x 只留最高 conf
    hits.sort(key=lambda t: t[2], reverse=True)
    kept: list[tuple[int, int, float]] = []
    for x, d, c in hits:
        if any(abs(x - kx) < 10 for kx, _, _ in kept):
            continue
        kept.append((x, d, c))
    kept.sort(key=lambda t: t[0])

    if len(kept) < min_digits:
        return None
    kept = kept[:max_digits]
    value = 0
    for _, d, _ in kept:
        value = value * 10 + d
    lo, hi = int(min_value), int(max_value)
    if lo <= value <= hi:
        return value
    # 尝试前缀子集
    if len(kept) >= 2:
        v2 = kept[0][1] * 10 + kept[1][1]
        if lo <= v2 <= hi:
            return v2
    if len(kept) >= 3:
        v3 = kept[0][1] * 100 + kept[1][1] * 10 + kept[2][1]
        if lo <= v3 <= hi:
            return v3
    return None


def _match_digit_on_binary(
    binary: np.ndarray, *, threshold: float = 0.45
) -> list[tuple[int, int, float]]:
    """在二值图上滑窗匹配 0-9，返回 (x, digit, conf) 列表（已 NMS）。"""
    if binary is None or binary.size == 0:
        return []
    if binary.shape[0] < 12:
        binary = cv2.resize(binary, None, fx=2.0, fy=2.0, interpolation=cv2.INTER_CUBIC)
    templates = get_digit_templates()
    hits: list[tuple[int, int, float]] = []
    bh, bw = binary.shape[:2]
    for name, tmpl in templates.items():
        th, tw = tmpl.shape[:2]
        if th >= bh or tw >= bw:
            # 缩放模板适应
            sc = min((bh - 1) / max(1, th), (bw - 1) / max(1, tw), 1.0)
            if sc < 0.35:
                continue
            tmpl = cv2.resize(
                tmpl,
                (max(4, int(tw * sc)), max(6, int(th * sc))),
                interpolation=cv2.INTER_AREA,
            )
            th, tw = tmpl.shape[:2]
            if th >= bh or tw >= bw:
                continue
        digit = int(name.split("_")[0])
        try:
            res = cv2.matchTemplate(binary, tmpl, cv2.TM_CCOEFF_NORMED)
        except cv2.error:
            continue
        loc = np.where(res >= threshold)
        for y, x in zip(loc[0], loc[1]):
            hits.append((int(x), digit, float(res[y, x])))
    if not hits:
        return []
    hits.sort(key=lambda t: t[2], reverse=True)
    kept: list[tuple[int, int, float]] = []
    for x, d, c in hits:
        if any(abs(x - kx) < max(8, binary.shape[1] // 20) for kx, _, _ in kept):
            continue
        kept.append((x, d, c))
    kept.sort(key=lambda t: t[0])
    return kept


def read_number_from_mask(
    mask: np.ndarray,
    *,
    min_digits: int = 4,
    max_digits: int = 5,
    min_value: int = 1000,
    max_value: int = 30000,
    threshold: float = 0.40,
) -> int | None:
    """从二值 mask（白字黑底）读连续数字。"""
    if mask is None or mask.size == 0:
        return None
    # 保证白字
    m = mask.copy()
    if m.mean() > 127:
        m = 255 - m
    kept = _match_digit_on_binary(m, threshold=threshold)
    if len(kept) < min_digits:
        # 连通域等分兜底
        return _read_by_equal_split(m, min_digits, max_digits, min_value, max_value)
    kept = kept[:max_digits]
    value = 0
    for _, d, _ in kept:
        value = value * 10 + d
    if min_value <= value <= max_value:
        return value
    # 尝试去掉前导误检
    for start in range(1, max(1, len(kept) - min_digits + 1)):
        v = 0
        for _, d, _ in kept[start : start + max_digits]:
            v = v * 10 + d
        if min_value <= v <= max_value:
            return v
    return _read_by_equal_split(m, min_digits, max_digits, min_value, max_value)


def _read_by_equal_split(
    mask: np.ndarray,
    min_digits: int,
    max_digits: int,
    min_value: int,
    max_value: int,
) -> int | None:
    """墨迹 bbox 等分 + 模板相关，适配粘连金黄字。"""
    xs = np.where((mask > 0).any(axis=0))[0]
    ys = np.where((mask > 0).any(axis=1))[0]
    if len(xs) < 8 or len(ys) < 6:
        return None
    span = mask[ys.min() : ys.max() + 1, xs.min() : xs.max() + 1]
    W = span.shape[1]
    templates = get_digit_templates()
    # 按 4 与 5 位都试
    best_val, best_score = None, -1.0
    for n in range(min_digits, max_digits + 1):
        if W < n * 5:
            continue
        digits: list[int] = []
        scores: list[float] = []
        ok = True
        for i in range(n):
            a, b = int(i * W / n), int((i + 1) * W / n)
            d = span[:, a:b]
            ys2 = np.where((d > 0).any(axis=1))[0]
            xs2 = np.where((d > 0).any(axis=0))[0]
            if len(ys2) == 0 or len(xs2) == 0:
                ok = False
                break
            d = d[ys2.min() : ys2.max() + 1, xs2.min() : xs2.max() + 1]
            sc = 36.0 / max(1, d.shape[0])
            d2 = cv2.resize(
                d, (max(6, int(d.shape[1] * sc)), 36), interpolation=cv2.INTER_AREA
            )
            _, d2 = cv2.threshold(d2, 127, 255, cv2.THRESH_BINARY)
            ch_best, s_best = None, -1.0
            for name, tmpl in templates.items():
                tt = cv2.resize(tmpl, (d2.shape[1], d2.shape[0]))
                if tt.mean() > 127:
                    tt = 255 - tt
                a_ = (d2.astype(np.float32) - d2.mean()) / (d2.std() + 1e-6)
                b_ = (tt.astype(np.float32) - tt.mean()) / (tt.std() + 1e-6)
                s = float((a_ * b_).mean())
                if s > s_best:
                    s_best = s
                    ch_best = int(name.split("_")[0])
            if ch_best is None or s_best < 0.12:
                ok = False
                break
            digits.append(ch_best)
            scores.append(s_best)
        if not ok:
            continue
        val = 0
        for d in digits:
            val = val * 10 + d
        mean_s = float(np.mean(scores))
        if min_value <= val <= max_value and mean_s > best_score:
            best_score = mean_s
            best_val = val
    return best_val


def read_yellow_stat(
    bgr: np.ndarray,
    *,
    min_digits: int = 4,
    max_digits: int = 5,
    min_value: int = 1000,
    max_value: int = 30000,
) -> int | None:
    """读金黄/橙黄统计数字（编队卡 生命/攻击）。"""
    if bgr is None or bgr.size == 0:
        return None
    m = yellow_gold_mask(bgr)
    if float(m.mean()) < 3:
        # 回退亮色二值
        return read_number(
            bgr,
            min_digits=min_digits,
            max_digits=max_digits,
            threshold=0.42,
            min_value=min_value,
            max_value=max_value,
        )
    return read_number_from_mask(
        m,
        min_digits=min_digits,
        max_digits=max_digits,
        min_value=min_value,
        max_value=max_value,
        threshold=0.38,
    )


def _ocr_yellow_strip_tesseract(bgr: np.ndarray) -> int | None:
    """金黄字条带 → 反色放大 → tesseract 数字（含逗号千分位）。"""
    import re
    import subprocess

    if bgr is None or bgr.size == 0:
        return None
    hsv = cv2.cvtColor(bgr, cv2.COLOR_BGR2HSV)
    m = cv2.inRange(hsv, (8, 40, 165), (40, 255, 255))
    m = cv2.morphologyEx(m, cv2.MORPH_CLOSE, np.ones((2, 3), np.uint8))
    # 去逗号/噪点：保留足够大的连通域
    n, lab, st, _ = cv2.connectedComponentsWithStats(m)
    clean = np.zeros_like(m)
    for i in range(1, n):
        x, y, w, h, a = st[i]
        if a >= 18 and h >= 9:
            clean[lab == i] = 255
    if float(clean.mean()) < 1.0:
        return None
    inv = np.full_like(clean, 255)
    inv[clean > 0] = 0
    inv = cv2.resize(inv, None, fx=4.0, fy=4.0, interpolation=cv2.INTER_CUBIC)
    inv = cv2.copyMakeBorder(inv, 16, 16, 16, 16, cv2.BORDER_CONSTANT, value=255)

    try:
        # 写到进程 cwd 下临时文件（部分环境 tesseract 读不了 /tmp）
        path = str(Path.cwd() / f".fgo_ocr_tmp_{os.getpid()}.png")
        cv2.imwrite(path, inv)
        candidates: list[int] = []
        for psm in (7, 8, 13):
            try:
                r = subprocess.run(
                    [
                        "tesseract",
                        path,
                        "stdout",
                        "--psm",
                        str(psm),
                        "-l",
                        "eng",
                        "-c",
                        "tessedit_char_whitelist=0123456789",
                    ],
                    capture_output=True,
                    timeout=8,
                )
            except (subprocess.TimeoutExpired, FileNotFoundError):
                continue
            digits = re.sub(r"\D", "", r.stdout.decode("utf-8", errors="ignore"))
            if len(digits) >= 4:
                v = int(digits[:5])
                if 1000 <= v <= 30000:
                    candidates.append(v)
            elif 1 <= len(digits) <= 3:
                v = int(digits)
                if 1 <= v <= 120:
                    candidates.append(v)
        try:
            Path(path).unlink(missing_ok=True)
        except Exception:  # noqa: BLE001
            pass
        if not candidates:
            return None
        counts: dict[int, int] = {}
        for c in candidates:
            counts[c] = counts.get(c, 0) + 1
        return max(counts.items(), key=lambda kv: (kv[1], kv[0]))[0]
    except Exception as exc:  # noqa: BLE001
        logger.debug("yellow tesseract fail: {}", exc)
        return None


# ---------------------------------------------------------------------------
# 多后端编队数值 OCR
# 参考开源：
#   - FGO-py (hgjazhgj): pponnxcr (=PaddleOCR ONNX) 固定 ROI + ocrInt
#   - FGA: OpenCV 模板匹配 + Tesseract
#   - 本项目：整栏 detect_and_ocr 按 box.x 分槽（优先）→ 单卡 pponnxcr
#             → 金黄 mask + 模板/tesseract 兜底
# ---------------------------------------------------------------------------

_PPONNXCR = None  # lazy TextSystem | False if unavailable
_PPONNXCR_LANG = "ZHS"


def _get_pponnxcr():
    """懒加载 pponnxcr.TextSystem（与 FGO-py 相同依赖）。"""
    global _PPONNXCR
    if _PPONNXCR is False:
        return None
    if _PPONNXCR is not None:
        return _PPONNXCR
    try:
        from pponnxcr import TextSystem

        # 国服优先 ZHS；失败再 EN
        for lang in (_PPONNXCR_LANG, "EN", "ZHS"):
            try:
                sys = TextSystem(lang)
                _PPONNXCR = sys
                logger.info("pponnxcr 已加载 lang={}", lang)
                return sys
            except Exception as exc:  # noqa: BLE001
                logger.debug("pponnxcr lang {} fail: {}", lang, exc)
        _PPONNXCR = False
        return None
    except Exception as exc:  # noqa: BLE001
        logger.info("pponnxcr 不可用（pip install pponnxcr）: {}", exc)
        _PPONNXCR = False
        return None


def parse_stat_number(text: str) -> int | None:
    """从 OCR 文本抽整数：'17,250' / '17250' / '9.306' → int。

    拒绝消耗值形态（16+12 / 16±12）与过短碎片。
    """
    import re

    if not text:
        return None
    t = text.strip()
    # 消耗值「16+12」「16±12」「16+0」
    if re.search(r"\d\s*[+±\-]\s*\d", t):
        return None
    # 必须像属性数字：带千分位或纯 4–5 位
    m = re.search(r"(\d{1,3}[,，]\d{3}|\d{4,5})", t)
    if m:
        digits = re.sub(r"\D", "", m.group(1))
        try:
            return int(digits)
        except ValueError:
            return None
    # 宽松：整段去非数字（仅当 4–5 位且无运算符）
    if any(ch in t for ch in "+±-*×xX/"):
        return None
    digits = re.sub(r"\D", "", t)
    if len(digits) < 4 or len(digits) > 5:
        return None
    try:
        return int(digits)
    except ValueError:
        return None


def parse_level_text(text: str) -> int | None:
    """解析 '100级' / '60级' / '120' / 'Lv.100'。

    常见 OCR 漏首位：「00级」「0级」→ 100（要求 0 前不是数字，避免「60级」误伤）。
    """
    import re

    if not text:
        return None
    t = text.strip()
    # 「00级」「0级」「Lv.00」「Lv00」→ 100；不匹配「60级」/「Lv.60」
    if re.search(r"(?<!\d)0{1,2}\s*级", t) or re.search(
        r"Lv\.?\s*0{1,2}\b", t, re.I
    ):
        return 100

    m = re.search(r"(?:Lv\.?\s*)?(\d{1,3})\s*级?", t, re.I)
    if not m:
        digits = re.sub(r"\D", "", t)
        if not digits:
            return None
        v = int(digits)
    else:
        v = int(m.group(1))
    if v == 0:
        return None
    if v <= 120:
        return v
    return None


def _box_cx(box) -> float:
    """BoxedResult.box 四点 → 中心 x。"""
    arr = np.asarray(box, dtype=np.float32)
    return float(arr[:, 0].mean())


def _box_cy(box) -> float:
    arr = np.asarray(box, dtype=np.float32)
    return float(arr[:, 1].mean())


def _parse_pponnxcr_items(
    items,
) -> tuple[list[tuple[float, float, int]], list[tuple[float, float, int]], list[tuple[float, float, int]]]:
    """把 detect_and_ocr 结果分成 level/hp/atk 列表 (cx, cy, value)。

    策略：
      - 文本含「级」→ level
      - 紧跟「生命」右侧的大数字 → hp
      - 紧跟「攻击」右侧的大数字 → atk
      - 拒绝「消耗值」行与 16+12 形态
      - 无标签时：按 y 聚类两行大数字
    """
    import re

    levels: list[tuple[float, float, int]] = []
    hps: list[tuple[float, float, int]] = []
    atks: list[tuple[float, float, int]] = []
    labels: list[tuple[float, float, str]] = []  # 生命/攻击 标签
    big_nums: list[tuple[float, float, int, str]] = []  # + 原文便于调试
    cost_ys: list[float] = []

    for it in items:
        text = (getattr(it, "text", None) or "").strip()
        box = getattr(it, "box", None)
        if not text or box is None:
            continue
        cx, cy = _box_cx(box), _box_cy(box)
        if "生命" in text or text.upper() in ("HP",):
            labels.append((cx, cy, "hp"))
            continue
        if "攻击" in text or text.upper() in ("ATK",):
            labels.append((cx, cy, "atk"))
            continue
        if "消耗" in text or "耗值" in text or "赶值" in text:
            cost_ys.append(cy)
            continue
        # 消耗值数字行
        if re.search(r"\d\s*[+±]\s*\d", text):
            cost_ys.append(cy)
            continue

        # 等级
        if "级" in text or re.search(r"Lv\.?\s*\d", text, re.I):
            lv = parse_level_text(text)
            if lv is not None:
                levels.append((cx, cy, lv))
            continue

        num = parse_stat_number(text)
        if num is None:
            continue
        if 1000 <= num <= 30000:
            big_nums.append((cx, cy, num, text))

    cost_y_med = float(np.median(cost_ys)) if cost_ys else None

    # 把 big_nums 按标签 y/x 归到 hp/atk
    for cx, cy, val, _txt in big_nums:
        # 丢掉贴着消耗值行的数字
        if cost_y_med is not None and abs(cy - cost_y_med) < 12:
            continue
        best_lab = None
        best_d = 1e9
        for lx, ly, kind in labels:
            # 数字应在标签右侧、同行
            if cx < lx - 15:
                continue
            dy = abs(cy - ly)
            if dy > 30:
                continue
            d = dy * 4.0 + abs((cx - lx) - 100) * 0.02
            if d < best_d:
                best_d = d
                best_lab = kind
        if best_lab == "hp":
            hps.append((cx, cy, val))
        elif best_lab == "atk":
            atks.append((cx, cy, val))
        else:
            # 无邻近标签：用 y 相对等级/标签推断
            hp_labs = [ly for _, ly, k in labels if k == "hp"]
            atk_labs = [ly for _, ly, k in labels if k == "atk"]
            if hp_labs and abs(cy - float(np.median(hp_labs))) <= 22:
                hps.append((cx, cy, val))
            elif atk_labs and abs(cy - float(np.median(atk_labs))) <= 22:
                atks.append((cx, cy, val))
            elif levels:
                lv_y = float(np.median([y for _, y, _ in levels]))
                if cy < lv_y + 40:
                    continue
                if cy < lv_y + 90:
                    hps.append((cx, cy, val))
                else:
                    atks.append((cx, cy, val))

    # 若只有 big_nums 没分出来：按 y 聚类两行
    if not hps and not atks and big_nums:
        ys = sorted(y for _, y, _, _ in big_nums)
        if len(ys) >= 2:
            mid = float(np.median(ys))
            for cx, cy, val, _ in big_nums:
                if cy <= mid:
                    hps.append((cx, cy, val))
                else:
                    atks.append((cx, cy, val))
        else:
            for cx, cy, val, _ in big_nums:
                hps.append((cx, cy, val))

    return levels, hps, atks


def read_formation_stats_band(
    image: np.ndarray,
    slot_xs: list[int] | tuple[int, ...],
    *,
    card_y0: int = 190,
    card_h: int = 720,
    card_w: int = 285,
    band_top_ratio: float = 0.78,
) -> dict[int, tuple[int | None, int | None, int | None]]:
    """整屏编队底栏一次 OCR，按检测框 x 分到各槽。

    Returns:
        slot_index -> (atk, hp, level)
    """
    out: dict[int, tuple[int | None, int | None, int | None]] = {
        i: (None, None, None) for i in range(len(slot_xs))
    }
    if image is None or image.size == 0 or not slot_xs:
        return out

    ih, iw = image.shape[:2]
    y0 = max(0, int(card_y0 + card_h * band_top_ratio))
    y1 = min(ih, int(card_y0 + card_h))
    x0 = max(0, int(min(slot_xs) - 10))
    x1 = min(iw, int(max(slot_xs) + card_w + 20))
    if y1 - y0 < 40 or x1 - x0 < 80:
        return out

    band = image[y0:y1, x0:x1]
    ocr = _get_pponnxcr()
    if ocr is None:
        return out

    try:
        items = ocr.detect_and_ocr(band)
    except Exception as exc:  # noqa: BLE001
        logger.warning("pponnxcr band OCR fail: {}", exc)
        return out

    levels, hps, atks = _parse_pponnxcr_items(items)
    # 1) 等级用槽区间归属（级字更靠左、更稳）
    # 2) HP/ATK 挂到「最近的已识别等级」的槽上（避免 5 人队末槽数字偏右错分到下一空位）
    pad = max(24, int(card_w * 0.1))
    expect_lv_x = [float(sx + card_w * 0.45 - x0) for sx in slot_xs]

    def _assign_to_slots(
        entries: list[tuple[float, float, int]],
        *,
        prefer_x_frac: float = 0.45,
    ) -> dict[int, int]:
        expect = [float(sx + card_w * prefer_x_frac - x0) for sx in slot_xs]
        best: dict[int, tuple[float, int]] = {}
        for cx, _cy, val in entries:
            abs_x = cx + float(x0)
            cands: list[tuple[float, int]] = []
            for i, sx in enumerate(slot_xs):
                if float(sx) - pad <= abs_x <= float(sx + card_w) + pad * 2:
                    cands.append((abs(cx - expect[i]), i))
            if not cands:
                i = min(range(len(slot_xs)), key=lambda j: abs(cx - expect[j]))
                if abs(cx - expect[i]) > card_w:
                    continue
                cands = [(abs(cx - expect[i]), i)]
            dist, bi = min(cands, key=lambda t: t[0])
            prev = best.get(bi)
            if prev is None or dist < prev[0]:
                best[bi] = (dist, val)
        return {i: v for i, (_d, v) in best.items()}

    lv_map = _assign_to_slots(levels, prefer_x_frac=0.45)

    # 等级锚点：slot -> cx
    lv_anchors: dict[int, float] = {}
    for cx, _cy, val in levels:
        # 复用 lv_map 的归属
        tmp = _assign_to_slots([(cx, _cy, val)], prefer_x_frac=0.45)
        for si in tmp:
            lv_anchors[si] = cx

    def _assign_near_levels(
        entries: list[tuple[float, float, int]],
    ) -> dict[int, int]:
        if not lv_anchors:
            return _assign_to_slots(entries, prefer_x_frac=0.62)
        best: dict[int, tuple[float, int]] = {}
        for cx, _cy, val in entries:
            # 最近等级锚点
            si = min(lv_anchors.keys(), key=lambda k: abs(cx - lv_anchors[k]))
            dist = abs(cx - lv_anchors[si])
            # 数字与等级不应跨过整张卡
            if dist > card_w * 0.9:
                # 回退槽区间
                fallback = _assign_to_slots([(cx, _cy, val)], prefer_x_frac=0.62)
                if not fallback:
                    continue
                si = next(iter(fallback))
                dist = 0.0
            prev = best.get(si)
            if prev is None or dist < prev[0]:
                best[si] = (dist, val)
        return {i: v for i, (_d, v) in best.items()}

    hp_map = _assign_near_levels(hps)
    atk_map = _assign_near_levels(atks)

    for i in range(len(slot_xs)):
        lv = lv_map.get(i)
        hp = hp_map.get(i)
        atk = atk_map.get(i)
        # 合法性
        if lv is not None and not (1 <= lv <= 120):
            lv = None
        if hp is not None and not (1000 <= hp <= 30000):
            hp = None
        if atk is not None and not (1000 <= atk <= 30000):
            atk = None
        out[i] = (atk, hp, lv)
        if atk or hp or lv:
            logger.debug(
                "band槽{} atk={} hp={} lv={}", i + 1, atk, hp, lv
            )
    return out


def read_formation_card_stats_pponnxcr(
    card_bgr: np.ndarray,
) -> tuple[int | None, int | None, int | None]:
    """单卡底部 pponnxcr detect_and_ocr → (atk, hp, level)。"""
    if card_bgr is None or card_bgr.size == 0:
        return None, None, None
    ocr = _get_pponnxcr()
    if ocr is None:
        return None, None, None
    h, w = card_bgr.shape[:2]
    # 多 ROI：避免裁太狠漏字 / 裁太松吃到技能轮播
    for y0r in (0.72, 0.76, 0.78, 0.82):
        region = card_bgr[int(h * y0r) : h, 0:w]
        if region.shape[0] < 40:
            continue
        try:
            items = ocr.detect_and_ocr(region)
        except Exception:  # noqa: BLE001
            continue
        levels, hps, atks = _parse_pponnxcr_items(items)
        lv = levels[0][2] if levels else None
        hp = hps[0][2] if hps else None
        atk = atks[0][2] if atks else None
        # 仅一行大数时可能被全丢进 hps：用文本顺序再解析
        if (hp is None or atk is None) and items:
            texts = [getattr(it, "text", "") or "" for it in items]
            joined = " ".join(texts)
            import re

            # 生命 ... 攻击 ...
            m = re.search(
                r"生命\s*([\d,，.]+).*?攻击\s*([\d,，.]+)", joined
            )
            if m:
                hp = hp or parse_stat_number(m.group(1))
                atk = atk or parse_stat_number(m.group(2))
            else:
                # 按出现顺序取两个 4–5 位数字
                nums = []
                for t in texts:
                    n = parse_stat_number(t)
                    if n is not None and 1000 <= n <= 30000:
                        nums.append(n)
                if len(nums) >= 2:
                    hp = hp or nums[0]
                    atk = atk or nums[1]
                elif len(nums) == 1:
                    hp = hp or nums[0]
            if lv is None:
                for t in texts:
                    lv = parse_level_text(t)
                    if lv is not None:
                        break
        if atk is not None or hp is not None or lv is not None:
            if lv is not None and not (1 <= lv <= 120):
                lv = None
            if hp is not None and not (1000 <= hp <= 30000):
                hp = None
            if atk is not None and not (1000 <= atk <= 30000):
                atk = None
            return atk, hp, lv
    return None, None, None


def _read_formation_card_stats_template(
    card_bgr: np.ndarray,
) -> tuple[int | None, int | None, int | None]:
    """兜底：金黄 mask + 行比例 + tesseract/模板。"""
    if card_bgr is None or card_bgr.size == 0:
        return None, None, None
    h, w = card_bgr.shape[:2]
    # 底部约 22%（比旧 16% 略松，避免裁掉等级）
    y0 = int(h * 0.78)
    region = card_bgr[y0:h, int(w * 0.04) : int(w * 0.98)]
    if region.size == 0 or region.shape[0] < 36:
        return None, None, None

    rh, rw = region.shape[:2]

    def _read_row(y0r: float, y1r: float, x0r: float = 0.28) -> int | None:
        strip = region[int(rh * y0r) : int(rh * y1r), int(rw * x0r) :]
        if strip.size == 0:
            return None
        # 先 tesseract 黄字
        v = _ocr_yellow_strip_tesseract(strip)
        if v is not None:
            return v
        # 再模板
        return read_yellow_stat(
            strip, min_digits=1, max_digits=5, min_value=1, max_value=30000
        )

    # 用黄字水平投影找 2–3 条数字带，减少硬编码 y
    hsv = cv2.cvtColor(region, cv2.COLOR_BGR2HSV)
    m = cv2.inRange(hsv, (12, 50, 150), (40, 255, 255))
    row_sum = m.mean(axis=1)
    thr = max(6.0, float(row_sum.max()) * 0.22) if row_sum.size else 6.0
    peaks: list[tuple[int, int]] = []
    in_peak = False
    s0 = 0
    for i, v in enumerate(row_sum):
        if v >= thr and not in_peak:
            in_peak = True
            s0 = i
        elif v < thr and in_peak:
            in_peak = False
            if i - s0 >= 6:
                peaks.append((s0, i))
    if in_peak and len(row_sum) - s0 >= 6:
        peaks.append((s0, len(row_sum)))

    level = hp = atk = None
    if len(peaks) >= 3:
        strips = []
        for a, b in peaks[:4]:
            strip = region[max(0, a - 2) : min(rh, b + 2), int(rw * 0.22) :]
            strips.append(_ocr_yellow_strip_tesseract(strip) or read_yellow_stat(strip))
        # 首条小数字→级，后两条大数字→hp/atk
        for v in strips:
            if v is None:
                continue
            if level is None and 1 <= v <= 120:
                level = v
            elif hp is None and 1000 <= v <= 30000:
                hp = v
            elif atk is None and 1000 <= v <= 30000:
                atk = v
    else:
        level = _read_row(0.0, 0.28, x0r=0.05)
        if level is not None and not (1 <= level <= 120):
            level = None
        hp = _read_row(0.28, 0.55, x0r=0.22)
        if hp is not None and hp < 1000:
            hp = None
        atk = _read_row(0.50, 0.82, x0r=0.22)
        if atk is not None and atk < 1000:
            atk = None
        if hp is None or atk is None:
            for dy in (-0.04, 0.04, -0.08, 0.08):
                if hp is None:
                    v = _read_row(0.28 + dy, 0.55 + dy, x0r=0.22)
                    if v is not None and 1000 <= v <= 30000:
                        hp = v
                if atk is None:
                    v = _read_row(0.50 + dy, 0.82 + dy, x0r=0.22)
                    if v is not None and 1000 <= v <= 30000:
                        atk = v

    return atk, hp, level


def read_formation_card_stats(
    card_bgr: np.ndarray,
) -> tuple[int | None, int | None, int | None]:
    """从编队单卡读 (atk, hp, level)，含礼装加成。

    级联：
      1) pponnxcr（FGO-py 同款 PaddleOCR ONNX）
      2) 金黄投影 + tesseract / 模板匹配
    """
    if card_bgr is None or card_bgr.size == 0:
        return None, None, None

    atk, hp, lv = read_formation_card_stats_pponnxcr(card_bgr)
    if atk is not None and hp is not None:
        return atk, hp, lv

    atk2, hp2, lv2 = _read_formation_card_stats_template(card_bgr)
    return (
        atk if atk is not None else atk2,
        hp if hp is not None else hp2,
        lv if lv is not None else lv2,
    )


def read_level_from_row(row_bgr: np.ndarray) -> int | None:
    """从助战行左侧头像区读等级（「等级xx」/「120/120」角标，支持 1–120）。

    避免把右侧「111日前 / 等级151 玩家等级」当成从者等级。
    """
    import re

    if row_bgr is None or row_bgr.size == 0:
        return None
    h, w = row_bgr.shape[:2]
    # 角标约在头像左上/左列，不要扫到行右半登录信息
    x0, y0 = 0, 0
    x1, y1 = min(w, max(220, int(w * 0.22))), max(28, int(h * 0.55))
    patch = row_bgr[y0:y1, x0:x1]
    ocr = _get_pponnxcr()

    def _lv_from_text(t: str) -> int | None:
        t = (t or "").strip()
        if not t:
            return None
        # 明确拒绝登录/玩家信息
        if any(k in t for k in ("日前", "登录", "友情", "分值", "最后")):
            return None
        # 「120/120」优先
        m = re.search(r"(\d{1,3})\s*/\s*\d{1,3}", t)
        if m:
            v = int(m.group(1))
            if 1 <= v <= 120:
                return v
        # 「等级120」「等级 64」
        m2 = re.search(r"等级\s*(\d{1,3})", t)
        if m2:
            v = int(m2.group(1))
            if 1 <= v <= 120:
                return v
        lv = parse_level_text(t)
        if lv is not None and 1 <= lv <= 120:
            return lv
        return None

    if ocr is not None and patch.size:
        try:
            items = ocr.detect_and_ocr(patch) or []
            # 优先带「等级」或 a/b 形式的文本
            scored: list[tuple[int, int]] = []
            for it in items:
                t = (getattr(it, "text", None) or "").strip()
                lv = _lv_from_text(t)
                if lv is None:
                    continue
                prio = 2 if ("等级" in t or "/" in t) else 1
                scored.append((prio, lv))
            if scored:
                scored.sort(key=lambda x: x[0], reverse=True)
                return scored[0][1]
        except Exception:  # noqa: BLE001
            pass
    val = read_number(patch, min_digits=1, max_digits=3, threshold=0.50)
    if val is not None and 1 <= val <= 120:
        return val
    # 头像列再缩紧试一次
    patch2 = row_bgr[0 : max(30, int(h * 0.4)), 0 : min(w, 200)]
    if ocr is not None and patch2.size:
        try:
            for it in ocr.detect_and_ocr(patch2) or []:
                lv = _lv_from_text((getattr(it, "text", None) or "").strip())
                if lv is not None:
                    return lv
        except Exception:  # noqa: BLE001
            pass
    val2 = read_number(patch2, min_digits=1, max_digits=3, threshold=0.48)
    if val2 is not None and 1 <= val2 <= 120:
        return val2
    return None


def _ocr_item_box(it) -> tuple[float, float, float, float] | None:
    """pponnxcr item → (x0, y0, x1, y1) 轴对齐框。"""
    box = getattr(it, "box", None)
    if box is None:
        return None
    try:
        arr = np.asarray(box, dtype=np.float64).reshape(-1, 2)
        if arr.shape[0] < 2:
            return None
        xs, ys = arr[:, 0], arr[:, 1]
        return float(xs.min()), float(ys.min()), float(xs.max()), float(ys.max())
    except Exception:  # noqa: BLE001
        return None


def _ocr_collect_items(
    ocr,
    image: np.ndarray,
    *,
    scales: tuple[float, ...] = (1.0, 2.0),
) -> list[dict[str, Any]]:
    """对 image 多尺度 OCR，返回带绝对坐标的条目列表。"""
    out: list[dict[str, Any]] = []
    if ocr is None or image is None or image.size == 0:
        return out
    for scale in scales:
        if scale == 1.0:
            patch = image
        else:
            patch = cv2.resize(
                image, None, fx=scale, fy=scale, interpolation=cv2.INTER_CUBIC
            )
        try:
            items = ocr.detect_and_ocr(patch) or []
        except Exception:  # noqa: BLE001
            continue
        inv = 1.0 / scale
        for it in items:
            t = (getattr(it, "text", None) or "").strip()
            if not t:
                continue
            bb = _ocr_item_box(it)
            if bb is None:
                continue
            x0, y0, x1, y1 = (v * inv for v in bb)
            out.append(
                {
                    "text": t,
                    "x0": x0,
                    "y0": y0,
                    "x1": x1,
                    "y1": y1,
                    "cx": 0.5 * (x0 + x1),
                    "cy": 0.5 * (y0 + y1),
                    "w": max(1.0, x1 - x0),
                    "h": max(1.0, y1 - y0),
                }
            )
    return out


# 整句含这些时，其中的数字不是技能等级（宝具等级5 / 友情点 / 登录…）
_SKILL_TEXT_NOISE = (
    "等级",
    "宝具",
    "友情",
    "登录",
    "日前",
    "分值",
    "从者",
    "客将",
    "助战",
    "编队",
    "持有技能",
    "最后",
)


def _text_is_skill_noise(text: str) -> bool:
    t = str(text or "")
    return any(k in t for k in _SKILL_TEXT_NOISE)


def _expand_skill_digit_token(text: str) -> list[int]:
    """把 OCR 技能数字串拆成 1–10 列表（支持 10 / 101 / 1010 粘连）。"""
    import re

    t = str(text or "").strip()
    t = (
        t.replace("°", "")
        .replace("ｏ", "0")
        .replace("O", "0")
        .replace("个", "")
        .replace(" ", "")
    )
    if not t:
        return []
    # 纯噪声句不拆数字（宝具「…等级5」等）
    if _text_is_skill_noise(t) and not re.fullmatch(r"10+|[1-9]|10", t):
        return []
    if re.fullmatch(r"10", t):
        return [10]
    if re.fullmatch(r"[1-9]", t):
        return [int(t)]
    # 满技粘连（助战列表常见）：
    #   "10" "1010" "101010" → 重复的 "10"
    #   "101" "10101" → OCR 把两个/三个 10 糊成 101…
    if re.fullmatch(r"(10)+", t):
        return [10] * min(3, len(t) // 2)
    if re.fullmatch(r"1(01)+", t):
        # 101 → 2 个 10；10101 → 3 个 10
        n = min(3, (len(t) + 1) // 2)
        return [10] * n
    # 仅当整串几乎是数字时才扫 10|[1-9]，避免长句
    if re.fullmatch(r"[\dOｏ°]+", t):
        vals: list[int] = []
        for m in re.finditer(r"10|[1-9]", t):
            chunk = m.group(0)
            vals.append(10 if chunk == "10" else int(chunk))
        return vals[:3]
    return []


def _parse_skill_level_tokens(texts: list[str]) -> list[int] | None:
    """从 OCR 文本片段解析最多 3 个技能等级 (1–10)。

    旧入口：无坐标时的兜底。含「等级/宝具…」的句子直接丢弃，避免宝具等级5污染。
    """
    vals: list[int] = []
    for raw in texts:
        if not raw or _text_is_skill_noise(raw):
            # 纯数字例外
            import re

            if not re.fullmatch(r"\s*10+\s*|\s*[1-9]\s*", str(raw or "")):
                continue
        vals.extend(_expand_skill_digit_token(raw))
        if len(vals) >= 3:
            break
    if not vals:
        return None
    while len(vals) < 3:
        vals.append(0)
    vals = [v if 1 <= v <= 10 else 0 for v in vals[:3]]
    if all(v == 0 for v in vals):
        return None
    return vals


def _skills_from_anchor_items(
    items: list[dict[str, Any]],
    *,
    row_w: int,
    row_h: int,
) -> list[int] | None:
    """用「持有技能」标签锚点，只收其下方/右侧技能数字。"""
    if not items:
        return None
    anchors = [it for it in items if "持有技能" in str(it.get("text") or "")]
    if not anchors:
        return None
    # 取最靠右的「持有技能」（真标签在行右）
    anc = max(anchors, key=lambda it: float(it["cx"]))
    ax0, ay0, ax1, ay1 = anc["x0"], anc["y0"], anc["x1"], anc["y1"]
    acy = float(anc["cy"])
    # 技能角标在标签下方；三图标横向大致覆盖标签宽度并向右略延
    label_w = max(40.0, ax1 - ax0)
    x_lo = ax0 - 0.15 * label_w
    x_hi = ax1 + 1.35 * label_w
    y_lo = acy + 0.15 * max(8.0, ay1 - ay0)  # 标签中线以下
    y_hi = row_h * 0.98

    digit_items: list[tuple[float, list[int], float]] = []  # cx, vals, width
    for it in items:
        t = str(it.get("text") or "")
        if _text_is_skill_noise(t):
            continue
        cx, cy = float(it["cx"]), float(it["cy"])
        if cy < y_lo or cy > y_hi:
            continue
        if cx < x_lo or cx > x_hi:
            continue
        vals = _expand_skill_digit_token(t)
        if not vals:
            continue
        # 过宽框（如 101 盖两格）按宽度估计个数，但 expand 已处理
        digit_items.append((cx, vals, float(it["w"])))

    if not digit_items:
        return None
    digit_items.sort(key=lambda x: x[0])
    merged: list[int] = []
    for _cx, vals, _w in digit_items:
        merged.extend(vals)
        if len(merged) >= 3:
            break
    if not merged:
        return None
    while len(merged) < 3:
        merged.append(0)
    merged = [v if 1 <= v <= 10 else 0 for v in merged[:3]]
    if sum(1 for v in merged if v > 0) < 1:
        return None
    return merged


def _skills_from_right_digit_items(
    items: list[dict[str, Any]],
    *,
    row_w: int,
    min_x_ratio: float = 0.58,
) -> list[int] | None:
    """无「持有技能」锚时：只取行右半、非噪声的纯数字 token，按 x 排序。"""
    x_min = row_w * min_x_ratio
    digit_items: list[tuple[float, list[int]]] = []
    for it in items:
        t = str(it.get("text") or "")
        if _text_is_skill_noise(t):
            continue
        if float(it["cx"]) < x_min:
            continue
        vals = _expand_skill_digit_token(t)
        if not vals:
            continue
        digit_items.append((float(it["cx"]), vals))
    if not digit_items:
        return None
    digit_items.sort(key=lambda x: x[0])
    merged: list[int] = []
    for _cx, vals in digit_items:
        merged.extend(vals)
        if len(merged) >= 3:
            break
    while len(merged) < 3:
        merged.append(0)
    merged = [v if 1 <= v <= 10 else 0 for v in merged[:3]]
    if sum(1 for v in merged if v > 0) < 2:
        return None
    return merged


def _read_skill_slot_number(patch: np.ndarray) -> int | None:
    """单技能角标小图读 1–10。"""
    if patch is None or patch.size == 0:
        return None
    val = read_number(patch, min_digits=1, max_digits=2, threshold=0.50)
    if val is None:
        hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
        yellow = cv2.inRange(hsv, (10, 60, 140), (40, 255, 255))
        if float(yellow.mean()) > 5:
            inv = np.full(patch.shape[:2], 255, dtype=np.uint8)
            inv[yellow > 0] = 0
            inv_bgr = cv2.cvtColor(inv, cv2.COLOR_GRAY2BGR)
            val = read_number(inv_bgr, min_digits=1, max_digits=2, threshold=0.48)
    if val is None:
        return None
    if 1 <= val <= 10:
        return int(val)
    if 11 <= val <= 15:
        return 10
    return None


def _skills_template_triple(row_bgr: np.ndarray) -> list[int] | None:
    """右侧技能带三等分模板匹配兜底。"""
    h, w = row_bgr.shape[:2]
    roi_specs = [
        (0.48, 0.98, 0.62, 0.90),
        (0.50, 0.98, 0.58, 0.92),
        (0.45, 0.98, 0.60, 0.88),
    ]
    for y0r, y1r, x0r, x1r in roi_specs:
        y0, y1 = int(h * y0r), int(h * y1r)
        x0, x1 = int(w * x0r), int(w * x1r)
        if y1 <= y0 or x1 <= x0:
            continue
        band = row_bgr[y0:y1, x0:x1]
        bw = band.shape[1]
        skills: list[int] = []
        for i in range(3):
            sx0 = int(i * bw / 3)
            sx1 = int((i + 1) * bw / 3)
            val = _read_skill_slot_number(band[:, sx0:sx1])
            skills.append(int(val) if val is not None else 0)
        if sum(1 for s in skills if s > 0) >= 2:
            return skills
    return None


def read_skills_from_row(row_bgr: np.ndarray) -> list[int] | None:
    """从助战行「持有技能」图标下读三个技能等级。

    策略（避免宝具「等级5」/ 友情点 等污染）::

      1. 整行 pponnxcr 带坐标 → 定位「持有技能」→ 只收其下方数字框
      2. 无锚点时：仅行右半纯数字 token，按 x 排序
      3. 右侧三等分模板匹配兜底

    绝不把含「等级/宝具/登录…」长句里的数字当技能。
    """
    if row_bgr is None or row_bgr.size == 0:
        return None
    h, w = row_bgr.shape[:2]
    if h < 40 or w < 80:
        return None

    ocr = _get_pponnxcr()
    if ocr is not None:
        # 全行 + 右侧条（坐标统一到 row 空间）
        items = _ocr_collect_items(ocr, row_bgr, scales=(1.0, 1.5))
        # 右侧局部再扫一遍，box 加 x 偏移
        x_off = int(w * 0.52)
        right = row_bgr[:, x_off:]
        for it in _ocr_collect_items(ocr, right, scales=(1.0, 2.0)):
            it = dict(it)
            it["x0"] += x_off
            it["x1"] += x_off
            it["cx"] += x_off
            items.append(it)

        anchored = _skills_from_anchor_items(items, row_w=w, row_h=h)
        if anchored is not None and sum(1 for v in anchored if v > 0) >= 2:
            logger.debug("skills via 持有技能 anchor: {}", anchored)
            return anchored

        right_only = _skills_from_right_digit_items(items, row_w=w)
        if right_only is not None:
            logger.debug("skills via right-digit filter: {}", right_only)
            return right_only

    # 模板三等分
    tm = _skills_template_triple(row_bgr)
    if tm is not None:
        logger.debug("skills via template triple: {}", tm)
        return tm
    return None


def load_optional_digit_dir(path: Path | str) -> None:
    """可选：从 assets/templates/digits/0.png ... 覆盖渲染模板。"""
    global _DIGIT_TEMPLATES
    root = Path(path)
    if not root.is_dir():
        return
    loaded: dict[str, np.ndarray] = {}
    for d in range(10):
        p = root / f"{d}.png"
        if not p.is_file():
            continue
        im = cv2.imread(str(p), cv2.IMREAD_GRAYSCALE)
        if im is None:
            continue
        loaded[f"{d}_file"] = im
    if loaded:
        base = get_digit_templates()
        base.update(loaded)
        _DIGIT_TEMPLATES = base
        logger.info("已加载自定义数字模板 {} 个", len(loaded))
