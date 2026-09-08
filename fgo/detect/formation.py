"""Formation confirm: 6 slots → collection ids.

Geometry is from ``artifacts/raw/09_formation.png``. Identity uses SIFT on
Atlas / live ``face*.png`` like old main's formation reader — command-card
and field portrait tiles do not match the status-card art.
"""

from __future__ import annotations

import logging

import cv2
import numpy as np

from fgo.detect.portraits import ServantPortraits, load_bank, score_template
from fgo.detect.template import Rect, Template

logger = logging.getLogger("fgo.detect")

SLOT_COUNT = 6
# 1280×720, gold frames on artifacts/raw/09_formation.png.
SLOT_XS: tuple[int, ...] = (50, 244, 438, 632, 826, 1020)
CARD_Y = 124
CARD_W = 190
CARD_H = 472
EMPTY_SAT = 40.0
GOLD_BOT_MIN = 0.08
CLASS_ROI = (0, 0, 72, 76)
CLASS_THRESHOLD = 0.25
SIFT_MIN_GOOD = 5
SIFT_MIN_INLIERS = 8
# SQDIFF prefilter so a full Atlas bank does not SIFT 425 ids.
COARSE_KEEP = 8
COARSE_MAX = 0.35

_sift = None
_desc: dict[str, tuple[object, np.ndarray] | None] = {}


def card_rect(slot: int) -> Rect:
    x = SLOT_XS[slot]
    return (x, CARD_Y, x + CARD_W, CARD_Y + CARD_H)


def crop_card(image: np.ndarray, slot: int) -> np.ndarray:
    x1, y1, x2, y2 = card_rect(slot)
    return image[y1:y2, x1:x2]


def is_empty_card(card: np.ndarray) -> bool:
    """Grey 「选择」 plate: no gold stat line and a desaturated face."""
    if card is None or card.size == 0:
        return True
    h, w = card.shape[:2]
    if h < 80 or w < 60:
        return True
    bot = card[int(h * 0.78) : int(h * 0.96), int(w * 0.08) : int(w * 0.95)]
    if bot.size:
        hsv = cv2.cvtColor(bot, cv2.COLOR_BGR2HSV)
        gold = float(cv2.inRange(hsv, (12, 50, 140), (40, 255, 255)).mean()) / 255.0
        if gold >= GOLD_BOT_MIN:
            return False
    face = card[int(h * 0.12) : int(h * 0.55), int(w * 0.12) : int(w * 0.88)]
    if face.size == 0:
        return True
    sat = float(cv2.cvtColor(face, cv2.COLOR_BGR2HSV)[:, :, 1].mean())
    return sat < EMPTY_SAT


def _card_class(card: np.ndarray, region: str) -> int | None:
    if card is None or card.size == 0:
        return None
    bank = load_bank(region)
    if not bank.class_icons:
        return None
    x1, y1, x2, y2 = CLASS_ROI
    h, w = card.shape[:2]
    rect: Rect = (0, 0, min(w, x2), min(h, y2))
    best_cls: int | None = None
    best = 1.0
    for class_id, icons in bank.class_icons.items():
        for tmpl in icons:
            score = score_template(card, tmpl, rect)
            if score < best:
                best = score
                best_cls = class_id
    if best_cls is not None and best < CLASS_THRESHOLD:
        return best_cls
    return None


def _menu_faces(entry: ServantPortraits) -> tuple[Template, ...]:
    """Atlas / support faces only. Field ``portrait_fgopy`` tiles do not match cards."""
    return tuple(
        tmpl
        for tmpl in entry.faces
        if "portrait" not in tmpl.name.lower() and "fgopy" not in tmpl.name.lower()
    )


def clear_sift_cache() -> None:
    _desc.clear()


def _engine():
    global _sift
    if _sift is None:
        _sift = cv2.SIFT_create(nfeatures=240, contrastThreshold=0.04, edgeThreshold=12)
    return _sift


def _template_desc(tmpl: Template, key: str) -> tuple[object, np.ndarray] | None:
    if key in _desc:
        return _desc[key]
    gray = cv2.cvtColor(tmpl.bgr, cv2.COLOR_BGR2GRAY)
    kp, des = _engine().detectAndCompute(gray, None)
    if des is None or len(kp) < 4:
        _desc[key] = None
        return None
    _desc[key] = (kp, des)
    return kp, des


def _sift_inliers(query: np.ndarray, tmpl: Template, key: str) -> tuple[int, int]:
    """Return (inliers, good_matches)."""
    if query.size == 0 or min(query.shape[:2]) < 16:
        return 0, 0
    gray = query if query.ndim == 2 else cv2.cvtColor(query, cv2.COLOR_BGR2GRAY)
    kp1, d1 = _engine().detectAndCompute(gray, None)
    packed = _template_desc(tmpl, key)
    if d1 is None or packed is None or len(kp1) < 4:
        return 0, 0
    kp2, d2 = packed
    raw = cv2.BFMatcher(cv2.NORM_L2).knnMatch(d1, d2, k=2)
    good: list[cv2.DMatch] = []
    for pair in raw:
        if len(pair) < 2:
            continue
        a, b = pair
        if a.distance < 0.75 * b.distance:
            good.append(a)
    if len(good) < SIFT_MIN_GOOD:
        return 0, len(good)
    src = np.float32([kp1[m.queryIdx].pt for m in good]).reshape(-1, 1, 2)
    dst = np.float32([kp2[m.trainIdx].pt for m in good]).reshape(-1, 1, 2)
    _h, mask = cv2.findHomography(src, dst, cv2.RANSAC, 5.0)
    inliers = int(mask.sum()) if mask is not None else 0
    return inliers, len(good)


def _coarse_shortlist(
    card: np.ndarray, entries: list[ServantPortraits]
) -> list[ServantPortraits]:
    """Keep the closest Atlas faces before the SIFT pass."""
    if len(entries) <= COARSE_KEEP:
        return entries
    h, w = card.shape[:2]
    rect: Rect = (
        int(w * 0.12),
        int(h * 0.18),
        int(w * 0.88),
        int(h * 0.62),
    )
    ranked: list[tuple[float, ServantPortraits]] = []
    for entry in entries:
        best = 1.0
        for tmpl in _menu_faces(entry):
            score = score_template(card, tmpl, rect)
            if score < best:
                best = score
        if best < COARSE_MAX:
            ranked.append((best, entry))
    ranked.sort(key=lambda item: item[0])
    picked = [entry for _score, entry in ranked[:COARSE_KEEP]]
    return picked or entries[:COARSE_KEEP]


def _face_variants(card: np.ndarray) -> list[np.ndarray]:
    h, w = card.shape[:2]
    return [
        card[int(h * 0.08) : int(h * 0.55), int(w * 0.10) : int(w * 0.90)],
        card[int(h * 0.18) : int(h * 0.62), int(w * 0.12) : int(w * 0.88)],
        card[int(h * 0.22) : int(h * 0.58), int(w * 0.18) : int(w * 0.82)],
    ]


def identify_slot(image: np.ndarray, slot: int, region: str = "CN") -> int:
    """Collection id in formation slot ``slot`` (0..5). Empty / miss → 0."""
    if slot < 0 or slot >= SLOT_COUNT:
        return 0
    try:
        card = crop_card(image, slot)
        if is_empty_card(card):
            return 0
        bank = load_bank(region)
        entries = [e for e in bank.servants.values() if _menu_faces(e)]
        if not entries:
            return 0
        class_id = _card_class(card, region)
        if class_id is not None:
            filtered = [e for e in entries if e.class_id == class_id]
            if filtered:
                entries = filtered
        entries = _coarse_shortlist(card, entries)
        best_id = 0
        best_inl = 0
        best_good = 0
        for entry in entries:
            for tmpl in _menu_faces(entry):
                for face in _face_variants(card):
                    inl, good = _sift_inliers(
                        face, tmpl, f"{entry.servant_id}:{tmpl.name}"
                    )
                    if inl < SIFT_MIN_INLIERS:
                        continue
                    if inl > best_inl or (inl == best_inl and good > best_good):
                        best_inl = inl
                        best_good = good
                        best_id = entry.servant_id
        return best_id
    except Exception:  # noqa: BLE001
        logger.debug("identify_slot failed slot=%s", slot, exc_info=True)
        return 0


def identify_party(image: np.ndarray, region: str = "CN") -> list[int]:
    """Six collection ids, front to back. Empty slots are 0."""
    ids = [identify_slot(image, i, region) for i in range(SLOT_COUNT)]
    logger.info("formation party %s", ids)
    return ids


def occupied_ids(party: list[int] | tuple[int, ...] | None) -> list[int]:
    seen: set[int] = set()
    out: list[int] = []
    for raw in party or ():
        sid = int(raw)
        if sid and sid not in seen:
            seen.add(sid)
            out.append(sid)
    return out
