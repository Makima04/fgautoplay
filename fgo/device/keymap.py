"""Virtual keys in 1280×720 logical space.

Copied from FGO-py ``fgoConst.KEYMAP``. Coordinates are never 1080p;
Device scales them to the framebuffer. Strategy code should call
``press("A")`` / ``press("ATTACK")``, not raw pixels.
"""

from __future__ import annotations

from fgo.const import LOGIC_HEIGHT, LOGIC_WIDTH
from fgo.device.exceptions import UnknownKeyError

# FGO-py KEYMAP (logical 1280×720). Keep keys identical so Turn can port.
KEYMAP: dict[str, tuple[int, int]] = {
    "\x70": (465, 50),
    "\x71": (490, 50),
    "\x72": (515, 50),
    "\x73": (540, 50),
    "\x74": (565, 50),
    "\x75": (590, 50),
    "\x76": (615, 50),
    "\x77": (640, 50),
    "\x78": (665, 50),
    "\x79": (690, 50),
    "\x7A": (715, 50),
    "\x7B": (740, 50),
    "\x7C": (765, 50),
    "\x7D": (790, 50),
    "\x7E": (815, 50),
    "1": (185, 440),
    "2": (399, 440),
    "3": (649, 440),
    "4": (875, 440),
    "5": (1101, 440),
    "6": (431, 203),
    "7": (651, 203),
    "8": (845, 203),
    "\xBB": (876, 46),
    "\x08": (1253, 46),
    "Q": (1200, 317),
    "W": (907, 317),
    "E": (995, 317),
    "R": (1084, 317),
    "T": (140, 360),
    "Y": (340, 360),
    "U": (540, 360),
    "I": (740, 360),
    "O": (940, 360),
    "P": (1140, 360),
    "\xDC": (1213, 245),
    "A": (73, 573),
    "S": (163, 573),
    "D": (257, 573),
    "F": (388, 573),
    "G": (483, 573),
    "H": (574, 573),
    "J": (704, 573),
    "K": (801, 573),
    "L": (891, 573),
    "\xBA": (927, 131),
    "\xDE": (297, 678),
    "Z": (640, 629),
    "X": (173, 621),
    "C": (330, 320),
    "V": (1014, 500),
    "B": (528, 664),
    "N": (776, 142),
    "M": (800, 667),
    "\xBC": (45, 360),
    "\xBE": (1235, 360),
    "\xBF": (1048, 652),
    "\x1B": (40, 40),
    " ": (1231, 687),
    "\x25": (1145, 509),
    "\x26": (1185, 471),
    "\x27": (1224, 509),
    "\x28": (1185, 545),
    "\x64": (45, 142),
    "\x65": (295, 142),
    "\x66": (545, 142),
    # Enemy HP bars (not class diamonds — those open 状态详情).
    "\x67": (220, 46),
    "\x68": (420, 46),
    "\x69": (620, 46),
}

# CLI / scene-facing names. Values are KEYMAP keys.
KEY_ALIASES: dict[str, str] = {
    "ATTACK": " ",
    "SPACE": " ",
    "ESC": "\x1B",
    "ESCAPE": "\x1B",
    "BACK": "\x08",
    "CARD1": "1",
    "CARD2": "2",
    "CARD3": "3",
    "CARD4": "4",
    "CARD5": "5",
    "NP1": "6",
    "NP2": "7",
    "NP3": "8",
    "MASTER1": "W",
    "MASTER2": "E",
    "MASTER3": "R",
    "SKILL1": "A",
    "SKILL2": "S",
    "SKILL3": "D",
    "SKILL4": "F",
    "SKILL5": "G",
    "SKILL6": "H",
    "SKILL7": "J",
    "SKILL8": "K",
    "SKILL9": "L",
    "LEFT": "\x25",
    "UP": "\x26",
    "RIGHT": "\x27",
    "DOWN": "\x28",
}

# Printed by ``python -m fgo device keys``.
KEY_HELP = """
Battle
  ATTACK / SPACE     attack button
  A S D / SKILL1-3   servant 1 skills
  F G H / SKILL4-6   servant 2 skills
  J K L / SKILL7-9   servant 3 skills
  1-5 / CARD1-5      command cards
  6-8 / NP1-3        NP cards
  W E R / MASTER1-3  master skills

Other
  ESC / ESCAPE       top-left close
  BACK               top-right back
""".strip()


def resolve_key(name: str) -> str:
    """Map a KEYMAP key or alias to the KEYMAP key."""
    if name in KEYMAP:
        return name
    alias = KEY_ALIASES.get(name.upper())
    if alias is not None and alias in KEYMAP:
        return alias
    raise UnknownKeyError(f"unknown key {name!r}; try ATTACK, A, CARD1, …")


def key_pos(name: str) -> tuple[int, int]:
    """Logical (x, y) for a key or alias."""
    return KEYMAP[resolve_key(name)]


def assert_keymap_bounds() -> None:
    for key, (x, y) in KEYMAP.items():
        if not (0 <= x < LOGIC_WIDTH and 0 <= y < LOGIC_HEIGHT):
            raise ValueError(f"KEYMAP[{key!r}]={(x, y)} outside {LOGIC_WIDTH}x{LOGIC_HEIGHT}")
