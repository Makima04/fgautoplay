"""Row-level servant level and skill digits. pponnxcr is optional."""

from __future__ import annotations

import logging
import re
from typing import Any

import cv2
import numpy as np

from fgo.detect.template import assets_dir

logger = logging.getLogger("fgo.support")

_DIGIT_TEMPLATES: dict[str, np.ndarray] | None = None
_PPONNXCR: object | bool | None = None
_PPONNXCR_LANG = "ZHS"

# Whole-phrase noise: NP / login / friendship must not become skill levels.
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


def _render_digit_templates() -> dict[str, np.ndarray]:
    out: dict[str, np.ndarray] = {}
    for d in range(10):
        ch = str(d)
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
            ys, xs = np.where(canvas > 0)
            if len(xs) == 0:
                continue
            out[f"{ch}_{tag}"] = canvas[ys.min() : ys.max() + 1, xs.min() : xs.max() + 1]
    return out


def _load_disk_digit_templates() -> dict[str, np.ndarray]:
    out: dict[str, np.ndarray] = {}
    root = assets_dir("CN") / "digits"
    if not root.is_dir():
        return out
    for path in root.glob("*.png"):
        stem = path.stem.split("_")[0]
        if not (stem.isdigit() and len(stem) == 1):
            continue
        image = cv2.imread(str(path), cv2.IMREAD_GRAYSCALE)
        if image is None or image.size == 0:
            continue
        if image.mean() > 127:
            image = 255 - image
        ys, xs = np.where(image > 30)
        if len(xs) == 0:
            continue
        image = image[ys.min() : ys.max() + 1, xs.min() : xs.max() + 1]
        out[f"{stem}_disk_{path.stem}"] = image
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


def _get_pponnxcr() -> Any | None:
    """Lazy optional OCR. Missing install → None, never a hard import."""
    global _PPONNXCR
    if _PPONNXCR is False:
        return None
    if _PPONNXCR is not None:
        return _PPONNXCR
    try:
        from pponnxcr import TextSystem  # type: ignore[import-not-found]
    except Exception as exc:  # noqa: BLE001
        logger.info("pponnxcr unavailable: %s", exc)
        _PPONNXCR = False
        return None
    for lang in (_PPONNXCR_LANG, "EN", "ZHS"):
        try:
            system = TextSystem(lang)
            _PPONNXCR = system
            logger.info("pponnxcr lang=%s", lang)
            return system
        except Exception as exc:  # noqa: BLE001
            logger.debug("pponnxcr lang=%s fail: %s", lang, exc)
    _PPONNXCR = False
    return None


def _binarize_for_digits(bgr: np.ndarray) -> np.ndarray:
    if bgr is None or bgr.size == 0:
        return np.zeros((1, 1), np.uint8)
    gray = bgr if bgr.ndim == 2 else cv2.cvtColor(bgr, cv2.COLOR_BGR2GRAY)
    _, thr = cv2.threshold(gray, 0, 255, cv2.THRESH_BINARY + cv2.THRESH_OTSU)
    if thr.mean() > 127:
        thr = 255 - thr
    return thr


def read_number(
    patch: np.ndarray,
    min_digits: int = 1,
    max_digits: int = 3,
    threshold: float = 0.55,
    min_value: int = 1,
    max_value: int = 120,
) -> int | None:
    if patch is None or patch.size == 0:
        return None
    binary = _binarize_for_digits(patch)
    if binary.shape[0] < 20:
        binary = cv2.resize(binary, None, fx=2.0, fy=2.0, interpolation=cv2.INTER_CUBIC)
    hits: list[tuple[int, int, float]] = []
    bh, bw = binary.shape[:2]
    for name, tmpl in get_digit_templates().items():
        th, tw = tmpl.shape[:2]
        if th >= bh or tw >= bw:
            continue
        digit = int(name.split("_")[0])
        try:
            res = cv2.matchTemplate(binary, tmpl, cv2.TM_CCOEFF_NORMED)
        except cv2.error:
            continue
        loc = np.where(res >= threshold)
        for _y, x in zip(loc[0], loc[1]):
            hits.append((int(x), digit, float(res[_y, x])))
    if not hits:
        return None
    hits.sort(key=lambda t: t[2], reverse=True)
    kept: list[tuple[int, int, float]] = []
    for x, digit, conf in hits:
        if any(abs(x - kx) < 10 for kx, _, _ in kept):
            continue
        kept.append((x, digit, conf))
    kept.sort(key=lambda t: t[0])
    if len(kept) < min_digits:
        return None
    kept = kept[:max_digits]
    value = 0
    for _, digit, _ in kept:
        value = value * 10 + digit
    if min_value <= value <= max_value:
        return value
    if len(kept) >= 2:
        v2 = kept[0][1] * 10 + kept[1][1]
        if min_value <= v2 <= max_value:
            return v2
    if len(kept) >= 3:
        v3 = kept[0][1] * 100 + kept[1][1] * 10 + kept[2][1]
        if min_value <= v3 <= max_value:
            return v3
    return None


# Support cards print 等级120/120. A dropped last 0 is leftover-zero (12/120).
_LEVEL_CAPS = (60, 65, 70, 80, 90, 100, 110, 120)


def leftover_zero_level(current: int, cap: int | None) -> int:
    """Restore a dropped trailing 0 when current * 10/100 equals the cap.

    Grail caps also cannot pair with a low current (17/120 is always 120).
    """
    if cap is None:
        return current
    if cap in _LEVEL_CAPS and current * 10 == cap:
        return cap
    if cap in _LEVEL_CAPS and current * 100 == cap:
        return cap
    floor = {100: 90, 110: 100, 120: 110}.get(cap)
    if floor is not None and 0 < current < floor:
        return cap
    return current


def _normalize_level_ocr(text: str) -> str:
    t = (text or "").strip()
    t = t.replace("特级", "等级").replace("等绐", "等级").replace("等经", "等级")
    t = t.replace("日有", "日前").replace("日而", "日前")
    return t


def _leading_one_level(raw: str, value: int) -> int:
    """``等级020`` is 120 with the leading 1 dropped."""
    digits = re.sub(r"\D", "", raw)
    if len(digits) == 3 and digits.startswith("0") and 0 <= value <= 20:
        return 100 + value
    return value


def parse_level_text(text: str) -> int | None:
    if not text:
        return None
    t = _normalize_level_ocr(text)
    if re.search(r"(?<!\d)0{1,2}\s*级", t) or re.search(r"Lv\.?\s*0{1,2}\b", t, re.I):
        return 100
    pair = re.search(r"(?:Lv\.?\s*)?(\d{1,3})\s*/\s*(\d{1,3})", t, re.I)
    if pair:
        value = leftover_zero_level(int(pair.group(1)), int(pair.group(2)))
        value = _leading_one_level(pair.group(1), value)
        if 1 <= value <= 120:
            return value
    # Strip stray leading 0 before CJK label (e.g. "0线55" from border icon).
    cleaned = re.sub(r"^0+(?=[\u4e00-\u9fff])", "", t)
    match = re.search(r"(?:Lv\.?\s*)?(\d{1,3})\s*级?", cleaned, re.I)
    if not match:
        digits = re.sub(r"\D", "", cleaned)
        if not digits:
            return None
        value = _leading_one_level(digits, int(digits))
    else:
        value = _leading_one_level(match.group(1), int(match.group(1)))
    if value == 0:
        return None
    if value <= 120:
        return value
    return None


def _lv_from_text(text: str) -> int | None:
    t = _normalize_level_ocr(text)
    if not t:
        return None
    if any(key in t for key in ("日前", "日有", "登录", "友情", "分值", "最后")):
        return None
    match = re.search(r"(\d{1,3})\s*/\s*(\d{1,3})", t)
    if match:
        value = leftover_zero_level(int(match.group(1)), int(match.group(2)))
        value = _leading_one_level(match.group(1), value)
        if 1 <= value <= 120:
            return value
    match = re.search(r"等级\s*(\d{1,3})", t)
    if match:
        value = _leading_one_level(match.group(1), int(match.group(1)))
        if 1 <= value <= 120:
            return value
    level = parse_level_text(t)
    if level is not None and 1 <= level <= 120:
        return level
    return None


def _ocr_level_items(ocr: Any, image: np.ndarray, *, scales: tuple[float, ...]) -> int | None:
    if ocr is None or image is None or image.size == 0:
        return None
    scored: list[tuple[int, int]] = []
    variants: list[np.ndarray] = [image]
    if image.ndim == 3:
        gray = cv2.cvtColor(image, cv2.COLOR_BGR2GRAY)
        variants.append(cv2.cvtColor(gray, cv2.COLOR_GRAY2BGR))
        variants.append(cv2.cvtColor(255 - gray, cv2.COLOR_GRAY2BGR))
    for variant in variants:
        for scale in scales:
            patch = (
                variant
                if scale == 1.0
                else cv2.resize(variant, None, fx=scale, fy=scale, interpolation=cv2.INTER_CUBIC)
            )
            try:
                items = ocr.detect_and_ocr(patch) or []
            except Exception:  # noqa: BLE001
                continue
            for item in items:
                text = (getattr(item, "text", None) or "").strip()
                level = _lv_from_text(text)
                if level is None:
                    continue
                prio = 2 if ("等级" in text or "特级" in text or "/" in text) else 1
                scored.append((prio, level))
    if not scored:
        return None
    scored.sort(key=lambda item: item[0], reverse=True)
    return scored[0][1]


def _trusted_digit_level(patch: np.ndarray, *, threshold: float) -> int | None:
    """Digit TM on a face invents 12/17 from hair. Only keep real caps."""
    value = read_number(patch, min_digits=2, max_digits=3, threshold=threshold)
    if value in _LEVEL_CAPS:
        return value
    return None


def read_level_from_row(row_bgr: np.ndarray) -> int | None:
    """Level 1–120 from the left face column. Ignores login / player text."""
    if row_bgr is None or row_bgr.size == 0:
        return None
    h, w = row_bgr.shape[:2]
    ocr = _get_pponnxcr()
    # Yellow 「等级120/120」 sits on the top-left of the portrait.
    badge = row_bgr[0 : max(28, int(h * 0.24)), 0 : min(w, 170)]
    level = _ocr_level_items(ocr, badge, scales=(2.0, 4.0))
    if level is not None:
        return level
    x1, y1 = min(w, max(147, int(w * 0.22))), max(19, int(h * 0.55))
    patch = row_bgr[0:y1, 0:x1]
    level = _ocr_level_items(ocr, patch, scales=(1.0, 2.0))
    if level is not None:
        return level
    value = _trusted_digit_level(badge, threshold=0.50)
    if value is not None:
        return value
    value = _trusted_digit_level(patch, threshold=0.50)
    if value is not None:
        return value
    patch2 = row_bgr[0 : max(20, int(h * 0.4)), 0 : min(w, 133)]
    level = _ocr_level_items(ocr, patch2, scales=(1.0, 2.0))
    if level is not None:
        return level
    return _trusted_digit_level(patch2, threshold=0.48)


def _ocr_item_box(item: object) -> tuple[float, float, float, float] | None:
    box = getattr(item, "box", None)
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
    ocr: Any,
    image: np.ndarray,
    *,
    scales: tuple[float, ...] = (1.0, 2.0),
) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    if ocr is None or image is None or image.size == 0:
        return out
    for scale in scales:
        patch = (
            image
            if scale == 1.0
            else cv2.resize(image, None, fx=scale, fy=scale, interpolation=cv2.INTER_CUBIC)
        )
        try:
            items = ocr.detect_and_ocr(patch) or []
        except Exception:  # noqa: BLE001
            continue
        inv = 1.0 / scale
        for item in items:
            text = (getattr(item, "text", None) or "").strip()
            if not text:
                continue
            box = _ocr_item_box(item)
            if box is None:
                continue
            x0, y0, x1, y1 = (v * inv for v in box)
            out.append(
                {
                    "text": text,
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


def _text_is_skill_noise(text: str) -> bool:
    return any(key in str(text or "") for key in _SKILL_TEXT_NOISE)


def _expand_skill_digit_token(text: str) -> list[int]:
    """Split an OCR skill token into 1–10 values (handles 10 / 1010 glue)."""
    t = str(text or "").strip()
    t = t.replace("°", "").replace("ｏ", "0").replace("O", "0").replace("个", "").replace(" ", "")
    if not t:
        return []
    if _text_is_skill_noise(t) and not re.fullmatch(r"10+|[1-9]|10", t):
        return []
    if re.fullmatch(r"10", t):
        return [10]
    if re.fullmatch(r"[1-9]", t):
        return [int(t)]
    if re.fullmatch(r"(10)+", t):
        return [10] * min(3, len(t) // 2)
    if re.fullmatch(r"1(01)+", t):
        return [10] * min(3, (len(t) + 1) // 2)
    if re.fullmatch(r"[\dOｏ°]+", t):
        vals = [10 if m.group(0) == "10" else int(m.group(0)) for m in re.finditer(r"10|[1-9]", t)]
        return vals[:3]
    return []


def _parse_skill_level_tokens(texts: list[str]) -> list[int] | None:
    """Parse up to three skill levels. Drop 宝具/登录 phrases."""
    vals: list[int] = []
    for raw in texts:
        if not raw or _text_is_skill_noise(raw):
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
    del row_w
    anchors = [it for it in items if "持有技能" in str(it.get("text") or "")]
    if not anchors:
        return None
    anc = max(anchors, key=lambda it: float(it["cx"]))
    ax0, ay0, ax1, ay1 = anc["x0"], anc["y0"], anc["x1"], anc["y1"]
    acy = float(anc["cy"])
    label_w = max(40.0, ax1 - ax0)
    x_lo = ax0 - 0.15 * label_w
    x_hi = ax1 + 1.35 * label_w
    y_lo = acy + 0.15 * max(8.0, ay1 - ay0)
    y_hi = row_h * 0.98
    digit_items: list[tuple[float, list[int], float]] = []
    for item in items:
        text = str(item.get("text") or "")
        if _text_is_skill_noise(text):
            continue
        cx, cy = float(item["cx"]), float(item["cy"])
        if cy < y_lo or cy > y_hi or cx < x_lo or cx > x_hi:
            continue
        vals = _expand_skill_digit_token(text)
        if vals:
            digit_items.append((cx, vals, float(item["w"])))
    if not digit_items:
        return None
    digit_items.sort(key=lambda item: item[0])
    merged: list[int] = []
    for _cx, vals, _w in digit_items:
        merged.extend(vals)
        if len(merged) >= 3:
            break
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
    x_min = row_w * min_x_ratio
    digit_items: list[tuple[float, list[int]]] = []
    for item in items:
        text = str(item.get("text") or "")
        if _text_is_skill_noise(text):
            continue
        if float(item["cx"]) < x_min:
            continue
        vals = _expand_skill_digit_token(text)
        if vals:
            digit_items.append((float(item["cx"]), vals))
    if not digit_items:
        return None
    digit_items.sort(key=lambda item: item[0])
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
    if patch is None or patch.size == 0:
        return None
    value = read_number(patch, min_digits=1, max_digits=2, threshold=0.50)
    if value is None and patch.ndim == 3:
        hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
        yellow = cv2.inRange(hsv, (10, 60, 140), (40, 255, 255))
        if float(yellow.mean()) > 5:
            inv = np.full(patch.shape[:2], 255, dtype=np.uint8)
            inv[yellow > 0] = 0
            value = read_number(
                cv2.cvtColor(inv, cv2.COLOR_GRAY2BGR),
                min_digits=1,
                max_digits=2,
                threshold=0.48,
            )
    if value is None:
        return None
    if 1 <= value <= 10:
        return int(value)
    if 11 <= value <= 15:
        return 10
    return None


def _skills_template_triple(row_bgr: np.ndarray) -> list[int] | None:
    h, w = row_bgr.shape[:2]
    for y0r, y1r, x0r, x1r in (
        (0.48, 0.98, 0.62, 0.90),
        (0.50, 0.98, 0.58, 0.92),
        (0.45, 0.98, 0.60, 0.88),
    ):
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
    """Three skill levels under 「持有技能」. Drops 宝具等级 / 友情 / 登录."""
    if row_bgr is None or row_bgr.size == 0:
        return None
    h, w = row_bgr.shape[:2]
    if h < 40 or w < 80:
        return None
    ocr = _get_pponnxcr()
    if ocr is not None:
        items = _ocr_collect_items(ocr, row_bgr, scales=(1.0, 1.5))
        x_off = int(w * 0.52)
        for item in _ocr_collect_items(ocr, row_bgr[:, x_off:], scales=(1.0, 2.0)):
            item = dict(item)
            item["x0"] += x_off
            item["x1"] += x_off
            item["cx"] += x_off
            items.append(item)
        anchored = _skills_from_anchor_items(items, row_w=w, row_h=h)
        if anchored is not None and sum(1 for v in anchored if v > 0) >= 2:
            return anchored
        right_only = _skills_from_right_digit_items(items, row_w=w)
        if right_only is not None:
            return right_only
    return _skills_template_triple(row_bgr)


# ------------------------------------------------------------------
# Row-anchored OCR (1280×720 support list): name, NP level, level, skills
# ------------------------------------------------------------------

_NAME_STRIP_RE = re.compile(r"[\s·・。.\-—_`'\"“”‘’()（）\[\]【】]+")
_NP_LEVEL_RE = re.compile(r"(?:等级|特级|等绐|Lv\.?)\s*([1-5])", re.I)
_SKILL_SLOT_XS: tuple[tuple[int, int], ...] = ((828, 858), (874, 904), (920, 950))
_SUPPORT_OCR_ROI = (220, 180, 1040, 720)


def normalize_servant_name(text: str) -> str:
    return _NAME_STRIP_RE.sub("", str(text or "")).lower()


def servant_name_matches(ocr_text: str, target: str, *, min_ratio: float = 0.78) -> bool:
    """Fuzzy servant-name match tolerant to punctuation and 1-char OCR typos."""
    from difflib import SequenceMatcher

    got = normalize_servant_name(ocr_text)
    want = normalize_servant_name(target)
    if not got or not want:
        return False
    if got == want:
        return True
    if len(want) >= 2 and (
        want in got or (got in want and len(got) >= max(2, len(want) - 1))
    ):
        return True
    return SequenceMatcher(None, got, want).ratio() >= min_ratio


def parse_np_level_text(text: str) -> int | None:
    """Extract NP level 1–5 from the NP line (e.g. ``承继宿愿希望之剑等级5``)."""
    t = _normalize_level_ocr(text)
    if not t:
        return None
    m = _NP_LEVEL_RE.search(t)
    if m:
        return int(m.group(1))
    return None


def parse_skill_slot_text(text: str) -> int | None:
    """Extract leading skill level 1–10 from a single skill icon crop.

    The digit is left-aligned; trailing noise comes from the status arrow on
    the right of the icon (e.g. ``101`` → 10, ``5元`` → 5, ``6.4`` → 6).
    """
    t = (
        str(text or "")
        .strip()
        .replace("O", "0")
        .replace("o", "0")
        .replace("ｏ", "0")
        .replace("〇", "0")
    )
    t = re.sub(r"^[^0-9]+", "", t)
    if not t:
        return None
    m = re.match(r"^(10|[1-9])", t)
    if not m:
        return None
    return int(m.group(1))


def read_support_rows_ocr(image: np.ndarray) -> list[dict[str, Any]] | None:
    """Single-pass OCR over the support list text area.

    Returns ``None`` if ``pponnxcr`` is unavailable; otherwise a list of rows
    (may be empty on synthetic canvases without ``从者`` labels), each with
    ``anchor_y``, ``servant_name``, ``name_score``, ``np_text``, ``np_level``,
    ``click``.
    """
    ocr = _get_pponnxcr()
    if ocr is None or image is None or image.size == 0:
        return None
    ih, iw = image.shape[:2]
    x0, y0, x1, y1 = _SUPPORT_OCR_ROI
    x1, y1 = min(iw, x1), min(ih, y1)
    if x1 <= x0 or y1 <= y0:
        return []
    roi = image[y0:y1, x0:x1]
    try:
        raw_items = ocr.detect_and_ocr(roi) or []
    except Exception:  # noqa: BLE001
        logger.debug("support detect_and_ocr failed", exc_info=True)
        return []
    items: list[dict[str, Any]] = []
    for it in raw_items:
        text = str(getattr(it, "text", None) or "").strip()
        if not text:
            continue
        box = _ocr_item_box(it)
        if box is None:
            continue
        bx0, by0, bx1, by1 = box
        items.append(
            {
                "text": text,
                "score": float(getattr(it, "score", 0.0) or 0.0),
                "x0": bx0 + x0,
                "y0": by0 + y0,
                "x1": bx1 + x0,
                "y1": by1 + y0,
                "cx": 0.5 * (bx0 + bx1) + x0,
                "cy": 0.5 * (by0 + by1) + y0,
            }
        )
    anchors = [
        it
        for it in items
        if it["x0"] < 330 and "从者" in it["text"] and "客将" not in it["text"]
    ]
    anchors.sort(key=lambda it: it["cy"])
    rows: list[dict[str, Any]] = []
    for anc in anchors:
        ay = int(round(anc["cy"]))
        name_items = [
            it
            for it in items
            if 320 <= it["x0"] < 780 and abs(it["cy"] - ay) <= 22
        ]
        name_items.sort(key=lambda it: it["x0"])
        servant_name = "".join(it["text"] for it in name_items).strip()
        name_score = (
            sum(it["score"] for it in name_items) / len(name_items)
            if name_items
            else 0.0
        )
        np_items = [
            it
            for it in items
            if 320 <= it["x0"] < 780 and (ay + 15) <= it["cy"] <= (ay + 58)
        ]
        np_items.sort(key=lambda it: it["x0"])
        np_text = "".join(it["text"] for it in np_items).strip()
        np_level = parse_np_level_text(np_text)
        click_y = max(220, min(ih - 60, ay))
        rows.append(
            {
                "anchor_y": ay,
                "servant_name": servant_name,
                "name_score": float(name_score),
                "np_text": np_text,
                "np_level": np_level,
                "click": (480, click_y),
            }
        )
    return rows


def read_row_level_by_anchor(image: np.ndarray, anchor_y: int) -> int | None:
    """Read servant level (1–120) from the portrait top badge for a row anchor."""
    if image is None or image.size == 0:
        return None
    ih, iw = image.shape[:2]
    ly0 = max(0, anchor_y - 96)
    ly1 = max(ly0, min(ih, anchor_y - 56))
    lx0, lx1 = 75, min(iw, 215)
    if ly1 - ly0 < 12 or lx1 - lx0 < 20:
        return None
    badge = image[ly0:ly1, lx0:lx1]
    ocr = _get_pponnxcr()
    if ocr is not None:
        try:
            up = cv2.resize(badge, None, fx=2.0, fy=2.0, interpolation=cv2.INTER_CUBIC)
            raw = ocr.ocr_single_line(up)
            text = raw[0] if isinstance(raw, (tuple, list)) else raw
            lv = parse_level_text(str(text or ""))
            if lv is not None:
                return lv
        except Exception:  # noqa: BLE001
            pass
    ry0 = max(0, anchor_y - 100)
    ry1 = min(ih, anchor_y + 70)
    return read_level_from_row(image[ry0:ry1, 20 : min(iw, 240)])


def read_row_skills_by_anchor(image: np.ndarray, anchor_y: int) -> list[int] | None:
    """Read 3 skill levels (1–10, 0 if locked/empty) below 「持有技能」."""
    if image is None or image.size == 0:
        return None
    ih, iw = image.shape[:2]
    sy0 = anchor_y + 43
    sy1 = anchor_y + 69
    if sy0 < 0 or sy1 > ih:
        return None
    ocr = _get_pponnxcr()
    if ocr is None:
        return None
    skills: list[int] = []
    for sx0, sx1 in _SKILL_SLOT_XS:
        if sx1 > iw:
            skills.append(0)
            continue
        patch = image[sy0:sy1, sx0:sx1]
        try:
            up = cv2.resize(patch, None, fx=2.5, fy=2.5, interpolation=cv2.INTER_CUBIC)
            raw = ocr.ocr_single_line(up)
            text = raw[0] if isinstance(raw, (tuple, list)) else raw
            val = parse_skill_slot_text(str(text or ""))
            skills.append(int(val) if val is not None else 0)
        except Exception:  # noqa: BLE001
            skills.append(0)
    if all(v == 0 for v in skills):
        return None
    return skills
