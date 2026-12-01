"""Battle-screen vision. ROIs/thresholds from FGO-py; missing templates degrade."""

from __future__ import annotations

import logging
import re
from typing import Any

import cv2
import numpy as np

from fgo.detect import portraits as portrait_bank
from fgo.detect.template import (
    DEFAULT_THRESHOLD,
    Hit,
    Rect,
    Template,
    crop,
    loc,
    match,
)

logger = logging.getLogger("fgo.detect")

# FGO-py _select default. Card color / resist use this.
SELECT_THRESHOLD = 0.2
STILL_THRESHOLD = 0.2
CHARASEALED_THRESHOLD = 0.3
CARDSEALED_THRESHOLD = 0.14
HOUGU_SEAL_THRESHOLD = 0.52
HOUGU_BAR_MEAN = 55.0
CRITICAL_THRESHOLD = 0.06
CHARGE_THRESHOLD = 0.1

# Every getter that cannot read a value returns UNKNOWN, never a plausible
# number: 0 HP means "dead" and 2 means "Buster" downstream, so a silent
# sentinel of 0/2 fabricates a decision. UNKNOWN is the only "I don't know".
UNKNOWN: int = -1

# 0 Arts 蓝, 1 Quick 绿, 2 Buster 红. Miss → UNKNOWN (-1), never Buster.
CARD_COLORS = ("arts", "quick", "buster")
CARD_COLOR_NAMES = CARD_COLORS
CARD_COLOR_INDEX = {"arts": 0, "quick": 1, "buster": 2}
# card_color_name() for any index outside CARD_COLOR_NAMES, including -1.
UNKNOWN_CARD_COLOR_NAME = "unknown"
CARD_SEALS = ("cardsealedarts", "cardsealedquick", "cardsealedbuster")
HOUGU_SEALS = ("hougusealed", "charasealed")
# FGO-py order: CRITICAL1..9 then CRITICAL0 → values 1..10
CRITICAL_NAMES = tuple(f"critical{i}" for i in (1, 2, 3, 4, 5, 6, 7, 8, 9, 0))

_FW_DIGITS = str.maketrans("０１２３４５６７８９ＯｏOo", "01234567890001")
_NON_DIGIT = re.compile(r"\D+")

# Optional colour-statistics module (fgo/detect/cardstrip.py). Resolved lazily:
# it does not exist in every checkout, it must never be required (tests mock it),
# and a module-level import would cycle if cardstrip ever imports this module.
# ``cardstrip`` holds _UNPROBED until the first lookup, then the module or None.
_UNPROBED = object()
cardstrip: Any = _UNPROBED


def _cardstrip_module() -> Any | None:
    """Return the cardstrip module when importable, else None (cached).

    Tests patch ``battle.cardstrip`` directly: any value other than _UNPROBED is
    used as-is, so ``None`` forces the template fallback and a fake module
    exercises the colour-statistics path without cardstrip being installed.
    """
    global cardstrip
    if cardstrip is _UNPROBED:
        try:
            from fgo.detect import cardstrip as module
        except ImportError:
            logger.debug("fgo.detect.cardstrip unavailable; template colour fallback only")
            module = None
        cardstrip = module
    return cardstrip


def match_named(
    image: np.ndarray,
    bank: dict[str, Template],
    name: str,
    rect: Rect,
    threshold: float = DEFAULT_THRESHOLD,
) -> Hit:
    tmpl = bank.get(name)
    if tmpl is None:
        return Hit(name, 1.0, threshold, None, None, missing=True)
    found = match(image, tmpl, rect, threshold)
    score = found.score if np.isfinite(found.score) else 1.0
    return Hit(found.name, score, found.threshold, found.top_left, found.center)


def _finite_score(image: np.ndarray, tmpl: Template, rect: Rect) -> float:
    score, _ = loc(image, tmpl, rect)
    return float(score) if np.isfinite(score) else 1.0


def select_named(
    image: np.ndarray,
    bank: dict[str, Template],
    names: tuple[str, ...],
    rect: Rect,
    threshold: float = SELECT_THRESHOLD,
) -> int | None:
    """Index of the best template under ``threshold``, or None if all miss / absent."""
    scores: list[float] = []
    present = False
    for name in names:
        tmpl = bank.get(name)
        if tmpl is None:
            scores.append(1.0)
            continue
        present = True
        scores.append(_finite_score(image, tmpl, rect))
    if not present:
        return None
    best = int(np.argmin(scores))
    if scores[best] < threshold:
        return best
    return None


def count_named(
    image: np.ndarray,
    bank: dict[str, Template],
    name: str,
    rect: Rect,
    threshold: float = CHARGE_THRESHOLD,
) -> int:
    tmpl = bank.get(name)
    if tmpl is None:
        return 0
    region = crop(image, rect)
    th, tw = tmpl.bgr.shape[:2]
    if region.shape[0] < th or region.shape[1] < tw:
        return 0
    kwargs = {}
    if tmpl.mask is not None:
        kwargs["mask"] = tmpl.mask
    try:
        scores = cv2.matchTemplate(region, tmpl.bgr, cv2.TM_SQDIFF_NORMED, **kwargs)
    except cv2.error:
        return 0
    scores = np.nan_to_num(np.asarray(scores, dtype=np.float64), nan=1.0)
    return int(cv2.connectedComponents((scores < threshold).astype(np.uint8))[0] - 1)


def _ocr_engine():
    try:
        from fgo.support.digits import _get_pponnxcr

        return _get_pponnxcr()
    except Exception:  # noqa: BLE001
        return None


def _parse_digits(text: str) -> int | None:
    if not text:
        return None
    digits = _NON_DIGIT.sub("", text.translate(_FW_DIGITS))
    if not digits:
        return None
    try:
        return int(digits)
    except ValueError:
        return None


def ocr_int(
    image: np.ndarray,
    rect: Rect,
    default: int | None = 0,
    min_value: int = 0,
    max_value: int = 9_999_999,
    max_digits: int = 7,
) -> int | None:
    """Integer from a tiny ROI. OCR / digit-template failure → ``default``.

    ``default`` is the caller's own "cannot read" value: pass ``UNKNOWN`` when
    0 is meaningful (enemy HP), or ``None`` to get ``None`` back and force the
    caller to handle the failure explicitly. Callers that pass a number keep
    the old behaviour exactly.
    """
    try:
        patch = crop(image, rect)
        if patch.size == 0:
            return default
        engine = _ocr_engine()
        if engine is not None:
            try:
                raw = engine.ocr_single_line(patch)
                text = raw[0] if isinstance(raw, (tuple, list)) else raw
                value = _parse_digits(str(text or ""))
                if value is not None and min_value <= value <= max_value:
                    return value
            except Exception:  # noqa: BLE001
                pass
        from fgo.support.digits import read_number

        value = read_number(
            patch,
            min_digits=1,
            max_digits=max_digits,
            threshold=0.45,
            min_value=min_value if min_value > 0 else 0,
            max_value=max_value,
        )
        if value is not None and min_value <= value <= max_value:
            return int(value)
    except Exception:  # noqa: BLE001
        logger.debug("ocr_int failed rect=%s", rect, exc_info=True)
    return default


def card_color_rect(i: int) -> Rect:
    return (80 + 257 * i, 537, 131 + 257 * i, 581)


def card_servant_rect(i: int) -> Rect:
    return portrait_bank.card_servant_rect(i)


def field_class_rect(pos: int) -> Rect:
    return portrait_bank.field_class_rect(pos)


def field_portrait_rect(pos: int) -> Rect:
    return portrait_bank.field_portrait_rect(pos)


def friend_mark_rect(pos: int) -> Rect:
    return portrait_bank.friend_mark_rect(pos)


def card_color_name(idx: int) -> str:
    """Name for a colour index. Anything outside 0/1/2 (including UNKNOWN) is
    ``"unknown"``: never round an unreadable card up to Buster."""
    if 0 <= idx < len(CARD_COLOR_NAMES):
        return CARD_COLOR_NAMES[idx]
    return UNKNOWN_CARD_COLOR_NAME


def card_color_names(colors: list[int] | None = None) -> list[str]:
    if colors is None:
        return list(CARD_COLOR_NAMES)
    return [card_color_name(c) for c in colors]


def still_rect(servant: int, skill: int) -> Rect:
    return (
        35 + 318 * servant + 88 * skill,
        598,
        55 + 318 * servant + 88 * skill,
        618,
    )


def get_stage(image: np.ndarray) -> int:
    # default=1 is deliberate: a missing stage number is never used as a death
    # signal, and Turn divides/indexes by it, so 1 is the safe floor.
    return ocr_int(image, (884, 14, 902, 37), default=1, min_value=1, max_value=9, max_digits=1)


def get_stage_total(image: np.ndarray) -> int:
    # Same fail-safe as get_stage: 1, never UNKNOWN.
    return ocr_int(image, (912, 13, 932, 38), default=1, min_value=1, max_value=9, max_digits=1)


def get_field_servant(
    image: np.ndarray,
    _bank: dict[str, Template],
    pos: int,
    hint: list[int] | None = None,
) -> int:
    return portrait_bank.identify_field(image, pos, hint=hint)


def is_servant_dead(_image: np.ndarray, _bank: dict[str, Template], _pos: int) -> bool:
    return False


def is_skill_ready(image: np.ndarray, bank: dict[str, Template], servant: int, skill: int) -> bool:
    """True when the skill button has no 「still」 (unusable) overlay.

    Fail-safe: a missing ``still`` template means the overlay cannot be checked,
    so the skill is reported ready and Turn may try to cast it. Tapping an
    unusable skill is a no-op in game; skipping a usable one loses the turn.
    """
    hit = match_named(image, bank, "still", still_rect(servant, skill), STILL_THRESHOLD)
    return True if hit.missing else not hit.found


def get_field_servant_np(image: np.ndarray, pos: int) -> int:
    """Servant NP gauge 0–300, or UNKNOWN. A real 0 stays 0."""
    return ocr_int(
        image,
        (220 + 317 * pos, 655, 271 + 317 * pos, 680),
        default=UNKNOWN,
        min_value=0,
        max_value=300,
        max_digits=3,
    )


def get_field_servant_hp(image: np.ndarray, pos: int) -> int:
    """Servant HP, or UNKNOWN. A real 0 stays 0 (servant defeated)."""
    return ocr_int(
        image,
        (200 + 317 * pos, 620, 293 + 317 * pos, 644),
        default=UNKNOWN,
        min_value=0,
        max_value=9_999_999,
        max_digits=7,
    )


def get_enemy_hp(image: np.ndarray, pos: int) -> int:
    """Enemy HP, or UNKNOWN when the read fails. A real 0 stays 0 (dead).

    ``pos`` outside 0–2 addresses a slot that does not exist on screen: that is
    not a read failure, so it keeps the structural 0 that Turn's 6-slot enemy
    array uses for "no enemy here".
    """
    if pos < 0 or pos > 2:
        return 0
    return ocr_int(
        image,
        (100 + 250 * pos, 40, 222 + 250 * pos, 65),
        default=UNKNOWN,
        min_value=0,
        max_value=9_999_999,
        max_digits=7,
    )


def get_enemy_np(image: np.ndarray, bank: dict[str, Template], pos: int) -> tuple[int, int]:
    if pos < 0 or pos > 2:
        return (0, 0)
    if not any(name in bank for name in ("charge0", "charge1", "charge2")):
        return (0, 0)
    rect = (160 + 250 * pos, 67, 250 + 250 * pos, 88)
    charged2 = count_named(image, bank, "charge2", rect)
    if charged2:
        return (charged2, charged2)
    empty = count_named(image, bank, "charge0", rect)
    filled = count_named(image, bank, "charge1", rect)
    return (filled, empty + filled)


def is_hougu_ready(image: np.ndarray, bank: dict[str, Template]) -> list[bool]:
    ready: list[bool] = []
    for i in range(3):
        seal_rect = (313 + 231 * i, 172, 515 + 231 * i, 258)
        sealed = any(
            match_named(image, bank, name, seal_rect, HOUGU_SEAL_THRESHOLD).found
            for name in HOUGU_SEALS
        )
        bar = crop(image, (144 + 319 * i, 679, 156 + 319 * i, 684))
        bright = bool(bar.size) and float(bar.mean()) > HOUGU_BAR_MEAN
        ready.append(bool(bright and not sealed))
    return ready


def _template_card_color(image: np.ndarray, bank: dict[str, Template], i: int) -> int:
    """Legacy per-slot template match. UNKNOWN when nothing scores under threshold."""
    idx = select_named(image, bank, CARD_COLORS, card_color_rect(i), SELECT_THRESHOLD)
    return UNKNOWN if idx is None else idx


def get_card_color(image: np.ndarray, bank: dict[str, Template]) -> list[int]:
    """Colour index per card slot (0 arts / 1 quick / 2 buster), UNKNOWN per slot.

    The ``arts``/``quick``/``buster`` templates never score under threshold on a
    real frame (best 0.32–0.84 on 10_attack.png), so this used to report every
    card as Buster — fabricated input for the colour-chain / first-card / NP
    bonuses. The colour-statistics module ``fgo.detect.cardstrip`` is preferred
    when importable; the template path is only a fallback for slots cardstrip
    cannot judge, and a slot nobody can judge stays UNKNOWN.
    """
    strip = _cardstrip_module()
    if strip is not None:
        try:
            if not strip.has_card_strip(image):
                return [UNKNOWN] * 5
        except Exception:  # noqa: BLE001
            logger.debug("cardstrip.has_card_strip failed", exc_info=True)
            return [UNKNOWN] * 5
    colors: list[int] = []
    for i in range(5):
        value = UNKNOWN
        if strip is not None:
            try:
                value = int(strip.card_color(image, i))
            except Exception:  # noqa: BLE001
                logger.debug("cardstrip.card_color failed slot=%s", i, exc_info=True)
                value = UNKNOWN
        if value == UNKNOWN:
            value = _template_card_color(image, bank, i)
        colors.append(value)
    return colors


def is_card_sealed(image: np.ndarray, bank: dict[str, Template]) -> list[bool]:
    sealed: list[bool] = []
    for i in range(5):
        hit = match_named(
            image,
            bank,
            "charasealed",
            (76 + 257 * i, 479, 225 + 257 * i, 533),
            CHARASEALED_THRESHOLD,
        )
        if hit.found:
            sealed.append(True)
            continue
        mark = any(
            match_named(
                image,
                bank,
                name,
                (44 + 257 * i, 492, 68 + 257 * i, 528),
                CARDSEALED_THRESHOLD,
            ).found
            for name in CARD_SEALS
        )
        sealed.append(mark)
    return sealed


def get_card_resist(image: np.ndarray, bank: dict[str, Template]) -> list[int]:
    resist: list[int] = []
    for i in range(8):
        if i < 5:
            rect: Rect = (180 + 257 * i, 318, 226 + 257 * i, 417)
        else:
            rect = (-695 + 232 * i, 54, -649 + 232 * i, 117)
        idx = select_named(image, bank, ("weak", "resist"), rect, SELECT_THRESHOLD)
        resist.append({0: 1, 1: 2}.get(idx, 0) if idx is not None else 0)
    return resist


def get_card_critical_rate(image: np.ndarray, bank: dict[str, Template]) -> list[int]:
    rates: list[int] = []
    for i in range(5):
        rect = (76 + 257 * i, 350, 113 + 257 * i, 405)
        idx = select_named(image, bank, CRITICAL_NAMES, rect, CRITICAL_THRESHOLD)
        rates.append(0 if idx is None else idx + 1)
    return rates


def get_card_servant(image: np.ndarray, _bank: dict[str, Template], hint: list[int]) -> list[int]:
    return portrait_bank.identify_cards(image, hint)


def is_servant_friend(image: np.ndarray, bank: dict[str, Template], pos: int) -> bool:
    return portrait_bank.is_friend(image, pos, bank)
