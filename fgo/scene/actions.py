"""Safe SceneLoop actions: confirm, skip, wait. Nothing else taps."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

from fgo.detect import Detect, Screen
from fgo.scene.policy import intended

Point = tuple[int, int]
TapFn = Callable[[Point], object]

SAFE_SCREENS: frozenset[Screen] = frozenset(
    {Screen.DIALOG, Screen.STORY, Screen.MOVIE}
)

# Lower-half dialogue, left of 记录/自动.
STORY_NUDGE: Point = (640, 520)
MOVIE_CENTER: Point = (640, 360)
STORY_SWITCH_AFTER = 8
DIALOG_STUCK_AFTER = 3


@dataclass(frozen=True)
class Act:
    name: str
    pos: Point | None = None
    stop: str | None = None


class SafeActor:
    """Tap only DIALOG / STORY / MOVIE. All other screens return the intend name."""

    def __init__(self, tap: TapFn | None = None) -> None:
        self.tap = tap

    def apply(self, screen: Screen, detect: Detect, streak: int) -> Act:
        if self.tap is None or screen not in SAFE_SCREENS:
            return Act(intended(screen), None)
        if screen is Screen.DIALOG:
            return self._dialog(detect)
        if screen is Screen.STORY:
            return self._story(detect, streak)
        return self._movie(detect, streak)

    def _press(self, name: str, pos: Point) -> Act:
        assert self.tap is not None
        self.tap(pos)
        return Act(name, pos)

    def _dialog(self, detect: Detect) -> Act:
        pos = detect.find_confirm()
        if pos is None:
            return Act("confirm_miss", None)
        return self._press("confirm", pos)

    def _story(self, detect: Detect, streak: int) -> Act:
        if streak >= STORY_SWITCH_AFTER:
            return self._press("story_nudge", STORY_NUDGE)
        pos = detect.find_skip()
        if pos is None:
            return self._press("story_nudge", STORY_NUDGE)
        return self._press("skip", pos)

    def _movie(self, detect: Detect, streak: int) -> Act:
        pos = detect.find_skip()
        if pos is not None:
            return self._press("skip", pos)
        if streak >= STORY_SWITCH_AFTER:
            return self._press("movie_center", MOVIE_CENTER)
        return Act("wait", None)
