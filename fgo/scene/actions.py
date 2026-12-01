"""Safe SceneLoop actions: confirm, skip, close, wait. Nothing else taps."""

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

# UNKNOWN is otherwise a dead end: the loop only waits until unknown_limit.
# Wait out transitions first, then try one close-type button per cooldown.
UNKNOWN_CLOSE_AFTER = 6
UNKNOWN_CLOSE_COOLDOWN = 4
# Looser than the probe threshold: a same-shaped button with a different
# label scores ~0.06-0.07 against the crop (artifacts/raw/06b_dialog.png),
# while non-dialog fade-in / HOME frames score >= 0.086.
UNKNOWN_CLOSE_THRESHOLD = 0.08


@dataclass(frozen=True)
class Act:
    name: str
    pos: Point | None = None
    stop: str | None = None


class SafeActor:
    """Tap DIALOG / STORY / MOVIE, plus a close-only escape on UNKNOWN.

    Everything else returns the intend name and taps nothing.
    """

    def __init__(self, tap: TapFn | None = None) -> None:
        self.tap = tap

    def apply(self, screen: Screen, detect: Detect, streak: int) -> Act:
        if self.tap is None:
            return Act(intended(screen), None)
        if screen is Screen.UNKNOWN:
            return self._unknown(detect, streak)
        if screen not in SAFE_SCREENS:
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

    def _unknown(self, detect: Detect, streak: int) -> Act:
        """Wait out transitions, then try one close-type button per cooldown.

        Never taps 是 / 确认 (any popup could be behind UNKNOWN) and never
        taps a blind coordinate: a close template must actually match.
        """
        if streak < UNKNOWN_CLOSE_AFTER:
            return Act("wait", None)
        if (streak - UNKNOWN_CLOSE_AFTER) % UNKNOWN_CLOSE_COOLDOWN:
            return Act("wait", None)
        pos = detect.find_close(UNKNOWN_CLOSE_THRESHOLD)
        if pos is None:
            return Act("unknown_close_miss", None)
        return self._press("unknown_close", pos)
