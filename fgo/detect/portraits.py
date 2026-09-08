"""Local servant portrait bank: card crops, field faces, friend crown.

Scans ``fgo/assets/<region>/servants/<slug>/`` plus ``class/*.png`` and
``friend_mark.png``. Cached per process. Matching is SQDIFF (lower wins).
"""

from __future__ import annotations

import json
import logging
from dataclasses import dataclass, field

import cv2
import numpy as np

from fgo.detect.template import (
    Rect,
    Template,
    assets_dir,
    crop,
    load_template,
    loc,
    match,
)

logger = logging.getLogger("fgo.detect")

# FGO-py getCardServant / getFieldServant / isServantFriend.
CARD_SERVANT_ROI = (76, 431, 108, 67)  # x0, y0, w, h; step 257
FIELD_CLASS_ROI = (13, 618, 104, 84)  # step 318
FIELD_PORTRAIT_ROI = (120, 421, 87, 69)  # step 318
FRIEND_MARK_ROI = (187, 394, 38, 18)  # step 318

PORTRAIT_THRESHOLD = 0.2
# FGO-py isServantFriend uses _compare default 0.05. 0.2 false-positives on 10_attack.
FRIEND_THRESHOLD = 0.05
CLASS_THRESHOLD = 0.2
PORTRAIT_SCALES = (0.85, 1.0, 1.15)

# FGO-py stacked dumps: card.png tiles are 47px tall, portrait.png 63px.
CARD_TILE_H = 47
PORTRAIT_TILE_H = 63

# FGO-py servantData[id][0]. Ibuki 355 = Berserker = 7.
CLASS_NAME_TO_ID: dict[str, int] = {
    "shielder": 0,
    "saber": 1,
    "archer": 2,
    "lancer": 3,
    "rider": 4,
    "caster": 5,
    "assassin": 6,
    "berserker": 7,
    "ruler": 8,
    "avenger": 9,
    "alterego": 10,
    "alter_ego": 10,
    "mooncancer": 11,
    "moon_cancer": 11,
    "foreigner": 12,
    "pretender": 13,
    "beast": 14,
}

FRIEND_MARK_NAMES = ("friend_mark", "support_friend")


@dataclass(frozen=True)
class ServantPortraits:
    servant_id: int
    class_id: int
    slug: str
    name: str
    cards: tuple[Template, ...] = ()
    faces: tuple[Template, ...] = ()


@dataclass
class PortraitBank:
    region: str
    servants: dict[int, ServantPortraits] = field(default_factory=dict)
    by_slug: dict[str, ServantPortraits] = field(default_factory=dict)
    class_icons: dict[int, tuple[Template, ...]] = field(default_factory=dict)
    friend_mark: Template | None = None


_BANKS: dict[str, PortraitBank] = {}


def card_servant_rect(i: int) -> Rect:
    return (76 + 257 * i, 431, 184 + 257 * i, 498)


def field_class_rect(pos: int) -> Rect:
    return (13 + 318 * pos, 618, 117 + 318 * pos, 702)


def field_portrait_rect(pos: int) -> Rect:
    return (120 + 318 * pos, 421, 207 + 318 * pos, 490)


def friend_mark_rect(pos: int) -> Rect:
    return (187 + 318 * pos, 394, 225 + 318 * pos, 412)


def clear_cache() -> None:
    _BANKS.clear()
    from fgo.detect.formation import clear_sift_cache

    clear_sift_cache()


def load_bank(region: str = "CN") -> PortraitBank:
    key = region.upper()
    cached = _BANKS.get(key)
    if cached is not None:
        return cached
    bank = _scan(key)
    _BANKS[key] = bank
    logger.info(
        "portraits region=%s servants=%s classes=%s friend=%s",
        key,
        len(bank.servants),
        len(bank.class_icons),
        bank.friend_mark is not None,
    )
    return bank


def _scan(region: str) -> PortraitBank:
    bank = PortraitBank(region=region)
    root = assets_dir(region)
    try:
        bank.friend_mark = _load_friend_mark(root)
        bank.class_icons = _load_class_icons(root / "class")
        servants_root = root / "servants"
        if servants_root.is_dir():
            for folder in sorted(p for p in servants_root.iterdir() if p.is_dir()):
                entry = _load_servant(folder)
                if entry is None:
                    continue
                prev = bank.servants.get(entry.servant_id)
                if prev is not None:
                    entry = _merge_servant(prev, entry)
                bank.servants[entry.servant_id] = entry
                bank.by_slug[entry.slug] = entry
    except Exception:  # noqa: BLE001
        logger.debug("portrait scan failed region=%s", region, exc_info=True)
    return bank


def _read_png(path) -> Template | None:
    try:
        if not path.is_file():
            return None
        return load_template(path)
    except Exception:  # noqa: BLE001
        logger.debug("skip template %s", path, exc_info=True)
        return None


def _load_friend_mark(root) -> Template | None:
    for name in FRIEND_MARK_NAMES:
        tmpl = _read_png(root / f"{name}.png")
        if tmpl is not None:
            return tmpl
    return None


def _load_class_icons(class_dir) -> dict[int, tuple[Template, ...]]:
    icons: dict[int, list[Template]] = {}
    if not class_dir.is_dir():
        return {}
    for path in sorted(class_dir.glob("*.png")):
        class_id = CLASS_NAME_TO_ID.get(path.stem.lower())
        if class_id is None:
            continue
        tmpl = _read_png(path)
        if tmpl is None:
            continue
        icons.setdefault(class_id, []).append(tmpl)
    return {cid: tuple(tmpls) for cid, tmpls in icons.items()}


def _load_servant(folder) -> ServantPortraits | None:
    meta_path = folder / "meta.json"
    if not meta_path.is_file():
        return None
    try:
        raw = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        logger.debug("bad meta.json %s", meta_path, exc_info=True)
        return None
    if not isinstance(raw, dict):
        return None
    try:
        servant_id = int(raw["id"])
    except (KeyError, TypeError, ValueError):
        return None
    if servant_id <= 0:
        return None
    class_id = _as_int(raw.get("class"), default=0)
    slug = str(raw.get("slug") or folder.name)
    name = str(raw.get("name") or slug)
    cards = _load_named(folder, ("card", "portrait"), tile_hint=True)
    faces = _load_faces(folder)
    # Field matcher also uses portrait tiles (FGO-py getFieldServant).
    field = faces + tuple(t for t in cards if t.name.startswith("portrait"))
    if not cards and not field:
        return ServantPortraits(servant_id, class_id, slug, name)
    return ServantPortraits(servant_id, class_id, slug, name, cards, field)


def _merge_servant(left: ServantPortraits, right: ServantPortraits) -> ServantPortraits:
    """Keep the named slug/name when one folder is just an id."""
    named = right if (right.slug and not right.slug.isdigit()) else left
    other = left if named is right else right
    slug = named.slug if not named.slug.isdigit() else other.slug
    name = named.name if named.name != named.slug else other.name
    class_id = named.class_id or other.class_id
    return ServantPortraits(
        named.servant_id,
        class_id,
        slug,
        name,
        left.cards + right.cards,
        left.faces + right.faces,
    )


def _as_int(value: object, default: int = 0) -> int:
    try:
        return int(value)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        return default


def _load_named(folder, prefixes: tuple[str, ...], *, tile_hint: bool) -> tuple[Template, ...]:
    found: list[Template] = []
    seen: set[str] = set()
    for prefix in prefixes:
        for path in sorted(folder.glob(f"{prefix}*.png")):
            if path.name in seen:
                continue
            seen.add(path.name)
            tmpl = _read_png(path)
            if tmpl is None:
                continue
            tile_h = 0
            if tile_hint:
                if prefix == "card":
                    tile_h = CARD_TILE_H
                elif prefix == "portrait":
                    tile_h = PORTRAIT_TILE_H
            found.extend(_maybe_split(tmpl, tile_h))
    return tuple(found)


def _face_rank(stem: str) -> int:
    name = stem.lower()
    if "card" in name or "portrait" in name or "fgopy" in name:
        return 99
    if "support_live" in name or "face_support" in name:
        return -1
    if "_strip" in name:
        return 0
    if "_center" in name:
        return 1
    if name.startswith("face"):
        return 2
    return 50


def _load_faces(folder) -> tuple[Template, ...]:
    paths = [p for p in folder.glob("face*.png") if _face_rank(p.stem) < 90]
    paths.sort(key=lambda p: (_face_rank(p.stem), p.name))
    found: list[Template] = []
    for path in paths:
        tmpl = _read_png(path)
        if tmpl is not None:
            found.append(tmpl)
    return tuple(found)


def _maybe_split(tmpl: Template, tile_h: int) -> list[Template]:
    h = tmpl.bgr.shape[0]
    if tile_h <= 0 or h < tile_h * 2 or h % tile_h != 0:
        return [tmpl]
    tiles: list[Template] = []
    for i, y in enumerate(range(0, h, tile_h)):
        bgr = tmpl.bgr[y : y + tile_h]
        mask = tmpl.mask[y : y + tile_h] if tmpl.mask is not None else None
        tiles.append(Template(f"{tmpl.name}_{i}", bgr, mask))
    return tiles or [tmpl]


def _resize_template(tmpl: Template, width: int, height: int) -> Template:
    if tmpl.size == (width, height):
        return tmpl
    interp = cv2.INTER_AREA if (width < tmpl.size[0] or height < tmpl.size[1]) else cv2.INTER_LINEAR
    bgr = cv2.resize(tmpl.bgr, (width, height), interpolation=interp)
    mask = None
    if tmpl.mask is not None:
        mask = cv2.resize(tmpl.mask, (width, height), interpolation=cv2.INTER_NEAREST)
    return Template(tmpl.name, bgr, mask)


def score_template(
    image: np.ndarray,
    tmpl: Template,
    rect: Rect,
    scales: tuple[float, ...] = PORTRAIT_SCALES,
) -> float:
    """Best SQDIFF of ``tmpl`` inside ``rect``. 1.0 on miss / error."""
    try:
        region = crop(image, rect)
        if region.size == 0:
            return 1.0
        rh, rw = region.shape[:2]
        th, tw = tmpl.bgr.shape[:2]
        if th < 1 or tw < 1:
            return 1.0
        candidates = list(scales)
        if th > rh or tw > rw:
            fit = min(rh / th, rw / tw)
            if fit > 0:
                candidates.append(fit)
        best = 1.0
        seen: set[tuple[int, int]] = set()
        for scale in candidates:
            nh = max(1, int(round(th * scale)))
            nw = max(1, int(round(tw * scale)))
            if (nh, nw) in seen or nh > rh or nw > rw or nh < 4 or nw < 4:
                continue
            seen.add((nh, nw))
            scaled = _resize_template(tmpl, nw, nh)
            score, _ = loc(image, scaled, rect)
            if np.isfinite(score) and float(score) < best:
                best = float(score)
        return best
    except Exception:  # noqa: BLE001
        return 1.0


def _best_id(
    image: np.ndarray,
    entries: list[ServantPortraits],
    attr: str,
    rect: Rect,
    threshold: float = PORTRAIT_THRESHOLD,
) -> int:
    best_id = 0
    best_score = 1.0
    for entry in entries:
        for tmpl in getattr(entry, attr):
            score = score_template(image, tmpl, rect)
            if score < best_score:
                best_score = score
                best_id = entry.servant_id
                if best_score < 0.03:
                    return best_id
    if best_score < threshold:
        return best_id
    return 0


def _wanted_entries(bank: PortraitBank, hint: list[int] | None) -> list[ServantPortraits]:
    wanted = [int(x) for x in (hint or ()) if int(x)]
    if wanted:
        return [bank.servants[i] for i in wanted if i in bank.servants]
    return list(bank.servants.values())


def identify_cards(image: np.ndarray, hint: list[int] | None, region: str = "CN") -> list[int]:
    """Collection ids for the five command cards. Miss → 0.

    ``hint`` is the party / field queue. Empty hint scans the whole bank.
    """
    try:
        bank = load_bank(region)
        entries = _wanted_entries(bank, hint)
        if not entries:
            return [0, 0, 0, 0, 0]
        out: list[int] = []
        for i in range(5):
            out.append(_best_id(image, entries, "cards", card_servant_rect(i)))
        return out
    except Exception:  # noqa: BLE001
        logger.debug("identify_cards failed", exc_info=True)
        return [0, 0, 0, 0, 0]


def match_field_class(image: np.ndarray, pos: int, region: str = "CN") -> int | None:
    if pos < 0 or pos > 2:
        return None
    try:
        bank = load_bank(region)
        if not bank.class_icons:
            return None
        rect = field_class_rect(pos)
        best_cls: int | None = None
        best_score = 1.0
        for class_id, icons in bank.class_icons.items():
            for tmpl in icons:
                score = score_template(image, tmpl, rect)
                if score < best_score:
                    best_score = score
                    best_cls = class_id
        if best_cls is not None and best_score < CLASS_THRESHOLD:
            return best_cls
    except Exception:  # noqa: BLE001
        logger.debug("match_field_class failed pos=%s", pos, exc_info=True)
    return None


def identify_field(
    image: np.ndarray,
    pos: int,
    region: str = "CN",
    hint: list[int] | None = None,
) -> int:
    """Collection id of field slot ``pos`` (0..2). Miss → 0.

    ``hint`` restricts the search to the known party queue.
    """
    if pos < 0 or pos > 2:
        return 0
    try:
        bank = load_bank(region)
        entries = _wanted_entries(bank, hint)
        if not entries:
            return 0
        class_id = match_field_class(image, pos, region)
        if class_id is not None:
            filtered = [e for e in entries if e.class_id == class_id]
            if filtered:
                entries = filtered
        return _best_id(image, entries, "faces", field_portrait_rect(pos))
    except Exception:  # noqa: BLE001
        logger.debug("identify_field failed pos=%s", pos, exc_info=True)
        return 0


def is_friend(image: np.ndarray, pos: int, screen_bank: dict[str, Template] | None = None, region: str = "CN") -> bool:
    """True if the FGO-py friend crown is in field slot ``pos``."""
    if pos < 0 or pos > 2:
        return False
    try:
        tmpl: Template | None = None
        if screen_bank:
            for name in FRIEND_MARK_NAMES:
                tmpl = screen_bank.get(name)
                if tmpl is not None:
                    break
        if tmpl is None:
            tmpl = load_bank(region).friend_mark
        if tmpl is None:
            return False
        hit = match(image, tmpl, friend_mark_rect(pos), FRIEND_THRESHOLD)
        return bool(hit.found)
    except Exception:  # noqa: BLE001
        logger.debug("is_friend failed pos=%s", pos, exc_info=True)
        return False
