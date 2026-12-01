"""Structural card-command-strip detection + banner colour classification.

Two template-free, pure functions:

``has_card_strip(image)``
    Is this frame the FGO command-card screen? Uses only geometry: the five
    command cards form a left-aligned grid with a horizontal pitch of exactly
    257 px (FGO-py's ``card_color`` / ``charasealed`` / ``cardsealed`` /
    ``critical`` ROIs all step by 257). The cards are tall rectangles, so each
    card's vertical border is an edge that persists over most of the card
    band. The detector looks for a phase at which >= ``MIN_CARDS`` consecutive
    slots of that grid each carry such a persistent vertical edge.

    The ``arts`` / ``quick`` / ``buster`` templates are deliberately NOT used:
    they score 0.3189 / 0.3407 / 0.3679 against their own 0.2 threshold on
    every frame in ``artifacts/raw``, i.e. they can never fire.

``card_color(image, slot)``
    Which colour is the banner of card ``slot``? 0 = Arts (blue), 1 = Quick
    (green), 2 = Buster (red), -1 = unknown. Classifies by HSV statistics of
    the saturated ("glyph") pixels inside FGO-py's ``card_color_rect``; the
    three reference hues come from the measured hue of the existing banner
    templates (Arts H~99, Quick H~43, Buster H~7, all at S>=180).

Both functions are pure: no I/O, no module state, no network. Degenerate
input (None, empty, 2-D, non-1280x720, non-BGR) returns the negative verdict
instead of raising.

Unverified on real pixels: ``artifacts/raw`` contains no BATTLE_COMMAND
frame, so the *positive* branch of ``has_card_strip`` has only been exercised
against synthetic geometry models. See ``artifacts/reports/battle_command.md``
and ``tools/import_battle_frame.py``.
"""

from __future__ import annotations

import cv2
import numpy as np

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH

# --- card grid geometry (FGO-py, 1280x720 logical canvas) -------------------

CARD_PITCH = 257
CARD_SLOTS = 5

#: FGO-py ``card_color`` ROI per slot: x1 = 80 + 257*i, y 537..581 (51x44).
CARD_BANNER_X0 = 80
CARD_BANNER_Y1 = 537
CARD_BANNER_Y2 = 581
CARD_BANNER_W = 51

#: Vertical band spanned by the cards. Contains FGO-py's ``critical``
#: (y 350..405), ``charasealed`` (y 479..533) and ``card_color`` (y 537..581)
#: ROIs, and stays clear of the bottom skill/attack bar.
GRID_BAND_Y1 = 330
GRID_BAND_Y2 = 610

#: Column edge = |gray(x+1) - gray(x-1)| above this many gray levels.
EDGE_STEP = 20

#: Fraction of the band rows that must carry the edge for it to count as a
#: card border rather than incidental art texture.
EDGE_PERSIST = 0.5

#: How many consecutive grid slots must carry such an edge. FGO draws the
#: cards left-aligned, so a 3-card turn is slots 0..2. See the report: on the
#: 14-frame corpus the best frame reaches 1, so 3 is a 3x margin.
MIN_CARDS = 3

# --- banner colour statistics ----------------------------------------------

#: Glyph pixels of the real banner templates sit at S >= 180 (median 249..255);
#: card art and the battle background sit at S ~= 57..143. This cut is what
#: separates "the banner's colour glyph" from "the picture behind the card".
GLYPH_S_MIN = 180
GLYPH_V_MIN = 40
GLYPH_MIN_PIX = 24

#: OpenCV hue windows (H in 0..179). 0 = Arts/blue, 1 = Quick/green,
#: 2 = Buster/red. Windows are wide enough to hold both the real FGO glyph
#: hues (99 / 43 / 7) and the saturated primary colours (120 / 60 / 0).
COLOR_HUE_WINDOWS: dict[int, tuple[tuple[int, int], ...]] = {
    0: ((88, 140),),  # blue  / Arts
    1: ((30, 85),),  # green / Quick
    2: ((0, 22), (165, 179)),  # red   / Buster
}

#: Ambiguity rule: the winning colour must own >= 60% of the glyph pixels and
#: must be >= 1.5x the runner-up. Otherwise the banner colour is unknown.
COLOR_SHARE_MIN = 0.60
COLOR_SHARE_RATIO = 1.5


def _frame_ok(image: object) -> bool:
    """True only for a 1280x720 BGR(-or-more) array. Everything else is rejected."""
    if not isinstance(image, np.ndarray):
        return False
    if image.ndim != 3 or image.shape[2] < 3:
        return False
    return image.shape[0] == LOGIC_HEIGHT and image.shape[1] == LOGIC_WIDTH


def _bgr_u8(image: np.ndarray) -> np.ndarray:
    patch = np.ascontiguousarray(image[:, :, :3])
    if patch.dtype == np.uint8:
        return patch
    return np.clip(patch, 0, 255).astype(np.uint8)


def _gray_f32(image: np.ndarray) -> np.ndarray:
    return cv2.cvtColor(_bgr_u8(image), cv2.COLOR_BGR2GRAY).astype(np.float32)


def card_color_rect(slot: int) -> tuple[int, int, int, int]:
    """FGO-py banner ROI of ``slot`` as ``(x1, y1, x2, y2)``."""
    x1 = CARD_BANNER_X0 + CARD_PITCH * slot
    return (x1, CARD_BANNER_Y1, x1 + CARD_BANNER_W, CARD_BANNER_Y2)


def _column_persistence(gray: np.ndarray) -> np.ndarray | None:
    """Per-column fraction of band rows carrying a vertical edge.

    A card border is a near-vertical line, so its column stays above
    ``EDGE_STEP`` for most of the band; card art and backgrounds do not. A
    3-tap max tolerates +/-1 px pitch rounding.
    """
    band = gray[GRID_BAND_Y1:GRID_BAND_Y2]
    if band.shape[0] < 8 or band.shape[1] < CARD_PITCH * (CARD_SLOTS - 1) + 2:
        return None
    gx = np.abs(band[:, 2:] - band[:, :-2])
    persist = (gx > EDGE_STEP).mean(axis=0)
    left = np.concatenate((persist[:1], persist[:-1]))
    right = np.concatenate((persist[1:], persist[-1:]))
    return np.maximum(persist, np.maximum(left, right))


def _grid_scan(gray: np.ndarray) -> tuple[int, int, list[float]] | None:
    """Best ``(run, phase, slot_persistence)`` over every grid phase."""
    persist = _column_persistence(gray)
    if persist is None:
        return None
    best_run = 0
    best_phase = 0
    best_slots: list[float] = []
    span = CARD_PITCH * (CARD_SLOTS - 1)
    for phase in range(CARD_PITCH):
        if phase + span >= persist.shape[0]:
            break
        slots = [float(persist[phase + CARD_PITCH * i]) for i in range(CARD_SLOTS)]
        run = 0
        while run < CARD_SLOTS and slots[run] >= EDGE_PERSIST:
            run += 1
        if run > best_run:
            best_run, best_phase, best_slots = run, phase, slots
    return best_run, best_phase, best_slots


def card_strip_evidence(image: object) -> dict[str, object]:
    """Diagnostic dump of the grid measurement. Not part of the public API.

    Keys: ``ok`` (frame shape accepted), ``cards`` (aligned slots found),
    ``phase`` (x of slot 0), ``slots`` (per-slot vertical-edge persistence),
    ``min_slot`` (weakest aligned slot) and ``horizontal`` (best long
    horizontal edge fraction -- the card top/bottom edge, reported only).
    """
    if not _frame_ok(image):
        return {"ok": False, "cards": 0, "phase": None, "slots": [], "min_slot": 0.0}
    gray = _gray_f32(image)  # type: ignore[arg-type]
    scan = _grid_scan(gray)
    if scan is None:
        return {"ok": False, "cards": 0, "phase": None, "slots": [], "min_slot": 0.0}
    run, phase, slots = scan
    band = gray[GRID_BAND_Y1:GRID_BAND_Y2, 44 : LOGIC_WIDTH - 44]
    gy = np.abs(band[2:, :] - band[:-2, :])
    horizontal = float((gy > EDGE_STEP).mean(axis=1).max()) if gy.size else 0.0
    return {
        "ok": True,
        "cards": run,
        "phase": phase,
        "slots": [round(v, 3) for v in slots],
        "min_slot": round(min(slots[:run]), 3) if run else 0.0,
        "horizontal": round(horizontal, 3),
    }


def has_card_strip(image: object) -> bool:
    """True when ``image`` shows the command-card grid.

    Structural only: >= ``MIN_CARDS`` consecutive left-aligned slots of a
    257-px-pitch grid each carry a vertical edge present over >= 50% of the
    card band. No ``arts`` / ``quick`` / ``buster`` template is consulted.
    """
    if not _frame_ok(image):
        return False
    gray = _gray_f32(image)  # type: ignore[arg-type]
    scan = _grid_scan(gray)
    if scan is None:
        return False
    run, _phase, _slots = scan
    return run >= MIN_CARDS


def _banner_hue_stats(image: np.ndarray, slot: int) -> tuple[np.ndarray, np.ndarray]:
    x1, y1, x2, y2 = card_color_rect(slot)
    patch = _bgr_u8(image)[y1:y2, x1:x2]
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
    return hsv[:, :, 0], (hsv[:, :, 1] >= GLYPH_S_MIN) & (hsv[:, :, 2] >= GLYPH_V_MIN)


def card_color(image: object, slot: int) -> int:
    """Banner colour of ``slot``: 0 Arts, 1 Quick, 2 Buster, -1 unknown.

    Only the saturated glyph pixels (S >= 180) inside FGO-py's
    ``card_color_rect(slot)`` vote. The winner must hold >= 60% of those
    pixels and beat the runner-up by >= 1.5x; anything else -- no glyph
    pixels (grey/dark patch), an off-window hue (purple, orange), or a
    split vote -- is ``-1`` rather than a guess.
    """
    if not _frame_ok(image):
        return -1
    if isinstance(slot, bool) or not isinstance(slot, (int, np.integer)):
        return -1
    if not 0 <= int(slot) < CARD_SLOTS:
        return -1
    hues, mask = _banner_hue_stats(image, int(slot))  # type: ignore[arg-type]
    total = int(mask.sum())
    if total < GLYPH_MIN_PIX:
        return -1
    glyph_hues = hues[mask].astype(np.int32)
    shares: list[tuple[int, float]] = []
    for index, windows in COLOR_HUE_WINDOWS.items():
        count = 0
        for low, high in windows:
            count += int(((glyph_hues >= low) & (glyph_hues <= high)).sum())
        shares.append((index, count / total))
    shares.sort(key=lambda item: -item[1])
    best_index, best_share = shares[0]
    runner_up = shares[1][1]
    if best_share < COLOR_SHARE_MIN:
        return -1
    if runner_up > 0.0 and best_share < COLOR_SHARE_RATIO * runner_up:
        return -1
    return int(best_index)
