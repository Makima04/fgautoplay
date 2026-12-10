#!/usr/bin/env python3
"""Download standardized FGO combat Buff/Debuff icon PNGs from Atlas Academy CDN.

Writes to `data/ui_icons/buffs/*.png` for alpha-masked NCC matching in `fgo-detect`.
"""

from __future__ import annotations

import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "data" / "ui_icons" / "buffs"

BUFF_ICONS: dict[str, str] = {
    "invincible": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_311.png",
    "evade": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_305.png",
    "solemn_def": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_368.png",
    "pierce_invul": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_329.png",
    "sure_hit": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_309.png",
    "guts": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_304.png",
    "def_up": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_301.png",
    "def_down": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_504.png",
    "atk_up": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_300.png",
    "np_seal": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_512.png",
    "stun": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_502.png",
    "np_dmg_up": "https://static.atlasacademy.io/CN/BuffIcons/bufficon_310.png",
}


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for name, url in BUFF_ICONS.items():
        dst = OUT_DIR / f"{name}.png"
        if dst.exists() and dst.stat().st_size > 200:
            print(f"cached {dst.relative_to(ROOT)} ({dst.stat().st_size} bytes)")
            continue
        req = urllib.request.Request(url, headers={"User-Agent": "fgo-autoplay/1.0"})
        for attempt in range(4):
            try:
                with urllib.request.urlopen(req, timeout=15) as r:
                    dst.write_bytes(r.read())
                print(f"saved {dst.relative_to(ROOT)} ({dst.stat().st_size} bytes)")
                break
            except Exception as exc:
                if attempt == 3:
                    raise
                print(f"retry {name} ({attempt + 1}): {exc}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
