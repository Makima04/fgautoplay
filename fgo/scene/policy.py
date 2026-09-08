"""Intended SceneLoop actions. WalkActor reports ``map_lost`` / ``support_lost``."""

from __future__ import annotations

from fgo.detect.screens import Screen

# What a later PR will do. SceneLoop only prints the name.
INTENDED: dict[Screen, str] = {
    Screen.NETWORK: "reconnect",
    Screen.AP_EMPTY: "stop",
    Screen.DIALOG: "confirm",
    Screen.STORY: "skip",
    Screen.MOVIE: "skip",
    Screen.BATTLE_SKILL: "dispatch_skill",
    Screen.BATTLE_COMMAND: "select_card",
    Screen.BATTLE_ANIM: "nudge",
    Screen.DEFEAT: "withdraw_stop",
    Screen.RESULT: "tap_through",
    Screen.FRIEND_REQUEST: "decline",
    Screen.SUPPORT: "pick_support",
    Screen.FORMATION: "start_quest",
    Screen.QUEST_DETAIL: "decide",
    Screen.STORY_MAP: "tap_next",
    Screen.HOME: "open_chapter",
    Screen.UNKNOWN: "wait",
}

STOP_SCREENS: frozenset[Screen] = frozenset({Screen.AP_EMPTY, Screen.DEFEAT})


def intended(screen: Screen) -> str:
    return INTENDED.get(screen, "wait")


def stop_reason(screen: Screen, unknown_streak: int, unknown_limit: int) -> str | None:
    if screen in STOP_SCREENS:
        return screen.value.lower()
    if screen is Screen.UNKNOWN and unknown_streak >= unknown_limit:
        return "unknown_limit"
    return None
