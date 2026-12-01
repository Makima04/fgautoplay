"""Screen names and SceneLoop priority. Detect only classifies; it does not tap."""

from __future__ import annotations

from enum import Enum


class Screen(Enum):
    NETWORK = "NETWORK"
    AP_EMPTY = "AP_EMPTY"
    DIALOG = "DIALOG"
    STORY = "STORY"
    MOVIE = "MOVIE"
    BATTLE_SKILL = "BATTLE_SKILL"
    BATTLE_COMMAND = "BATTLE_COMMAND"
    BATTLE_ANIM = "BATTLE_ANIM"
    DEFEAT = "DEFEAT"
    RESULT = "RESULT"
    FRIEND_REQUEST = "FRIEND_REQUEST"
    SUPPORT = "SUPPORT"
    FORMATION = "FORMATION"
    QUEST_DETAIL = "QUEST_DETAIL"
    STORY_MAP = "STORY_MAP"
    HOME = "HOME"
    UNKNOWN = "UNKNOWN"


# First hit wins. Keep in lockstep with docs/design/story-and-battle.md §4.
SCREEN_PRIORITY: tuple[Screen, ...] = (
    Screen.NETWORK,
    Screen.AP_EMPTY,
    Screen.DIALOG,
    Screen.STORY,
    Screen.MOVIE,
    Screen.BATTLE_SKILL,
    Screen.BATTLE_COMMAND,
    Screen.BATTLE_ANIM,
    Screen.DEFEAT,
    Screen.RESULT,
    Screen.FRIEND_REQUEST,
    Screen.SUPPORT,
    Screen.FORMATION,
    Screen.QUEST_DETAIL,
    Screen.STORY_MAP,
    Screen.HOME,
)

# Screens the priority table names but that no probe can currently produce.
# They stay in the enum and in the order above so the design table and the code
# stay in lockstep; `tests/test_template_audit.py` fails if one of them ever
# becomes reachable without this set being updated.
UNIMPLEMENTED: frozenset[Screen] = frozenset(
    {
        Screen.NETWORK,  # no network.png template
        Screen.MOVIE,  # no black-screen + skip probe
        Screen.BATTLE_ANIM,  # no inter-scene black frame probe
        Screen.FRIEND_REQUEST,  # no request-window probe
    }
)
