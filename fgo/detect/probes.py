"""Screen probes: ROI + template name + optional Screen.

Locations measured on the CN 1280×720 crops in artifacts/raw/.
``chapter_next`` / ``next_node`` are locators, not screens.
Battle command / defeat templates are optional.
"""

from __future__ import annotations

from dataclasses import dataclass

from fgo.detect.screens import Screen
from fgo.detect.template import DEFAULT_THRESHOLD, Rect


@dataclass(frozen=True)
class Probe:
    name: str
    template: str
    rect: Rect
    screen: Screen | None = None
    threshold: float = DEFAULT_THRESHOLD
    note: str = ""


# Order does not matter; classify() walks SCREEN_PRIORITY.
PROBES: tuple[Probe, ...] = (
    Probe("network", "network", (600, 480, 1100, 660), Screen.NETWORK),
    Probe("apple", "apple", (450, 0, 850, 120), Screen.AP_EMPTY),
    Probe("confirm_yes", "confirm_yes", (400, 400, 1100, 700), Screen.DIALOG),
    Probe("confirm_exit", "confirm_exit", (400, 400, 1100, 700), Screen.DIALOG),
    Probe("confirm_close", "confirm_close", (150, 400, 1100, 720), Screen.DIALOG),
    Probe("skip", "skip", (1080, 0, 1280, 90), Screen.STORY),
    Probe("attack", "attack", (1000, 520, 1280, 720), Screen.BATTLE_SKILL),
    # Command-card color strip (FGO-py getCardColor). Optional templates.
    Probe("arts", "arts", (80, 537, 131 + 257 * 4, 581), Screen.BATTLE_COMMAND, 0.2),
    Probe("quick", "quick", (80, 537, 131 + 257 * 4, 581), Screen.BATTLE_COMMAND, 0.2),
    Probe("buster", "buster", (80, 537, 131 + 257 * 4, 581), Screen.BATTLE_COMMAND, 0.2),
    Probe("defeated", "defeated", (603, 100, 690, 176), Screen.DEFEAT),
    Probe("result", "result", (400, 0, 900, 140), Screen.RESULT),
    Probe("result_drop", "result_drop", (80, 0, 500, 120), Screen.RESULT),
    Probe("support", "support", (900, 0, 1280, 100), Screen.SUPPORT),
    Probe("formation", "formation", (1000, 600, 1280, 720), Screen.FORMATION),
    Probe("quest", "quest", (500, 80, 1280, 400), Screen.QUEST_DETAIL),
    Probe("map", "map", (30, 0, 220, 90), Screen.STORY_MAP),
    Probe("home", "home", (40, 0, 220, 90), Screen.HOME),
    Probe("chapter_next", "chapter_next", (600, 80, 1280, 720), threshold=0.19),
    Probe("next_node", "next_node", (40, 70, 1260, 520), threshold=0.26),
)

PROBES_BY_NAME: dict[str, Probe] = {p.name: p for p in PROBES}

# Battle templates degrade if the download is missing; do not fail the CN pack.
OPTIONAL_TEMPLATES: frozenset[str] = frozenset(
    {"network", "arts", "quick", "buster", "defeated"}
)
REQUIRED_TEMPLATES: tuple[str, ...] = tuple(
    p.template for p in PROBES if p.template not in OPTIONAL_TEMPLATES
)

# Probes that have never matched a real-device frame in artifacts/raw/.
#
# They stay in PROBES so a future corpus frame can validate them, but nothing
# may depend on them: `network` cannot fire at all (no template), the rest can
# only ever fire by accident. No Screen may be identified by an unvalidated
# probe alone — see tests/test_template_audit.py, which fails when this
# declaration drifts from measurement.
UNVALIDATED: dict[str, str] = {
    "network": "no network.png in the CN pack: NETWORK can never fire",
    "confirm_exit": "misses its own dialog frame 06_close.png",
    "confirm_close": "fires on 12_apple.png but misses its own dialog frame 06_close.png",
    "arts": "never matched any corpus frame (threshold 0.2)",
    "quick": "never matched any corpus frame (threshold 0.2)",
    "buster": "never matched any corpus frame (threshold 0.2)",
    "defeated": "never matched any corpus frame",
}
