"""Support-pick settings. Defaults match old main (伊吹童子 / berserker)."""

from __future__ import annotations

import json
from dataclasses import dataclass, fields, replace
from pathlib import Path

from fgo.detect.template import assets_dir

# 1920×1080 → 1280×720
_SCALE = 2 / 3


def _s(value: float) -> int:
    return int(round(value * _SCALE))


@dataclass(frozen=True)
class SupportConfig:
    """Logical canvas is always 1280×720.

    ``class_bar_roi`` is ``(x, y, w, h)`` — same convention as old
    ``_class_bar_gray``. ``list_roi`` and ``face_column_roi`` are
    ``(x1, y1, x2, y2)``.
    """

    enabled: bool = True
    class_filter: str = "berserker"
    servant_id: str = "ibuki_douji_berserker"
    servant_name: str = "伊吹童子"
    # Optional ordered list of acceptable servant names for OCR matching.
    # When empty, falls back to ``(servant_name,)``.
    servant_names: tuple[str, ...] = ()
    # ``ocr`` = OCR servant name first (falls back to face TM if OCR unavailable);
    # ``face`` = face template matching only.
    match_mode: str = "ocr"
    face_threshold: float = 0.72
    # Faces: template match. ``sift`` / ``orb`` stay as debug switches.
    face_match_method: str = "tm"
    class_match_method: str = "auto"
    class_threshold: float = 0.45
    face_scales: tuple[float, ...] = (0.85, 1.0, 1.15)
    min_level: int = 80
    min_np_level: int = 0
    skill_min: tuple[int, ...] | None = (6, 6, 6)
    require_stats: bool = False
    # ``first`` = tap the top row after giving up (story). ``stop`` = support_lost.
    fallback: str = "first"
    first_click: tuple[int, int] = (_s(180), _s(360))
    list_roi: tuple[int, int, int, int] = (_s(30), _s(190), _s(1700), _s(850))
    face_column_roi: tuple[int, int, int, int] = (_s(20), _s(190), _s(320), _s(880))
    class_bar_roi: tuple[int, int, int, int] = (_s(20), _s(100), _s(1000), _s(100))
    scroll_start: tuple[int, int] = (_s(700), _s(820))
    scroll_end: tuple[int, int] = (_s(700), _s(420))
    scroll_duration_ms: int = 950
    scroll_settle_sec: float = 1.15
    max_scrolls_per_refresh: int = 8
    max_list_refresh: int = 3


def _coerce(name: str, value: object) -> object:
    if name in {
        "list_roi",
        "face_column_roi",
        "class_bar_roi",
        "face_scales",
        "scroll_start",
        "scroll_end",
        "first_click",
    }:
        return tuple(value)  # type: ignore[arg-type]
    if name == "servant_names":
        if value is None:
            return ()
        if isinstance(value, str):
            return (value,) if value.strip() else ()
        return tuple(str(x).strip() for x in value if str(x).strip())  # type: ignore[union-attr]
    if name == "match_mode":
        text = str(value).strip().lower()
        return text if text in {"ocr", "face"} else "ocr"
    if name == "fallback":
        text = str(value).strip().lower()
        return text if text in {"first", "stop"} else "first"
    if name == "skill_min":
        if value is None or value == [] or value == ():
            return None
        return tuple(int(x) for x in value)  # type: ignore[arg-type]
    if name in {
        "min_level",
        "min_np_level",
        "max_scrolls_per_refresh",
        "max_list_refresh",
        "scroll_duration_ms",
    }:
        return int(value)  # type: ignore[arg-type]
    if name in {"face_threshold", "class_threshold", "scroll_settle_sec"}:
        return float(value)  # type: ignore[arg-type]
    if name in {"enabled", "require_stats"}:
        return bool(value)
    return value


def load_support_config(path: Path | None = None, region: str = "CN") -> SupportConfig:
    """Load optional JSON; prefers ``config/support.json`` over asset defaults."""
    cfg = SupportConfig()
    if path is not None:
        src = path
    else:
        user_cfg = Path("config/support.json")
        src = user_cfg if user_cfg.is_file() else assets_dir(region) / "support.json"
    if not src.is_file():
        return cfg
    raw = json.loads(src.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        return cfg
    known = {item.name for item in fields(SupportConfig)}
    updates = {key: _coerce(key, raw[key]) for key in raw if key in known}
    return replace(cfg, **updates)
