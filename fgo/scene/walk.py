"""Walk HOME → MAP → QUEST → SUPPORT → FORMATION. SafeActor still handles skip / 是."""

from __future__ import annotations

from collections.abc import Callable

from fgo.const import LOGIC_HEIGHT
from fgo.detect import Detect, Screen
from fgo.scene.actions import SAFE_SCREENS, Act, Point, SafeActor, TapFn
from fgo.scene.policy import intended
from fgo.support.config import SupportConfig
from fgo.support.selector import SupportPicker

try:
    from fgo.detect.glow import find_glow
except ImportError:
    find_glow = None

SwipeFn = Callable[[Point, Point], object]

# Chapter list, right half: finger up scrolls the list down.
CHAPTER_SWIPE: tuple[Point, Point] = ((960, 520), (960, 220))
MAX_HOME_SWIPES = 4

# Stay in the map (below 管理室 / 菜单). Cycle: reveal right, up, down, left.
MAP_CENTER: Point = (640, 360)
MAP_PANS: tuple[tuple[Point, Point], ...] = (
    (MAP_CENTER, (360, 360)),
    (MAP_CENTER, (640, 560)),
    (MAP_CENTER, (640, 160)),
    (MAP_CENTER, (920, 360)),
)
MAX_MAP_PANS = 4
MAP_LOST = "map_lost"
SUPPORT_LOST = "support_lost"
# 「下一个」floats above the node / chapter banner; tap the body below.
MAP_TAP_DY = 50
CHAPTER_TAP_DY = 70
# Quest overlay: tap the card body, not the Main Quest header.
QUEST_TAP_DY = 55
# After opening a node / chapter, wait so the overlay can appear.
TAP_COOLDOWN = 3


class WalkActor(SafeActor):
    """Safe taps plus chapter / next-node / quest / support / 开始任务."""

    def __init__(
        self,
        tap: TapFn | None = None,
        swipe: SwipeFn | None = None,
        support: SupportPicker | SupportConfig | None = None,
    ) -> None:
        super().__init__(tap)
        self.swipe = swipe
        self._home_swipes = 0
        self._map_pans = 0
        self._home_cool = 0
        self._map_cool = 0
        self._form_cool = 0
        if isinstance(support, SupportPicker):
            self._support = support
        else:
            self._support = SupportPicker(support)
        self.party_ids: list[int] = []

    def apply(self, screen: Screen, detect: Detect, streak: int) -> Act:
        self._remember(screen)
        if screen is Screen.FORMATION:
            self._read_party(detect)
        elif self.party_ids:
            detect.set_party(self.party_ids)
        if screen in SAFE_SCREENS or screen is Screen.UNKNOWN:
            return super().apply(screen, detect, streak)
        if self.tap is None:
            return Act(intended(screen), None)
        if screen is Screen.HOME:
            return self._home(detect)
        if screen is Screen.STORY_MAP:
            return self._map(detect)
        if screen is Screen.QUEST_DETAIL:
            return self._quest(detect)
        if screen is Screen.SUPPORT:
            return self._support.step(detect, self.tap, self.swipe)
        if screen is Screen.FORMATION:
            return self._start(detect)
        return Act(intended(screen), None)

    def _remember(self, screen: Screen) -> None:
        if screen is not Screen.HOME:
            self._home_swipes = 0
            self._home_cool = 0
        if screen is not Screen.STORY_MAP:
            self._map_pans = 0
            self._map_cool = 0
        if screen is not Screen.FORMATION:
            self._form_cool = 0
        if screen not in (Screen.SUPPORT, Screen.DIALOG, Screen.UNKNOWN):
            self._support.reset()

    def _flick(self, name: str, begin: Point, end: Point) -> Act:
        assert self.swipe is not None
        self.swipe(begin, end)
        return Act(name, None)

    def _home(self, detect: Detect) -> Act:
        pos = detect.find_chapter_next()
        if pos is not None:
            if self._home_cool > 0:
                self._home_cool -= 1
                return Act("wait", None)
            self._home_cool = TAP_COOLDOWN
            return self._press("open_chapter", _nudge_chapter_tap(pos))
        if self.swipe is None or self._home_swipes >= MAX_HOME_SWIPES:
            return Act("wait", None)
        self._home_swipes += 1
        return self._flick("scroll_chapter", *CHAPTER_SWIPE)

    def _map(self, detect: Detect) -> Act:
        pos = detect.find_next_node()
        if pos is None:
            pos = _glow(detect)
        if pos is not None:
            if self._map_cool > 0:
                self._map_cool -= 1
                return Act("wait", None)
            self._map_cool = TAP_COOLDOWN
            return self._press("tap_next", _nudge_map_tap(pos))
        if self._map_pans >= MAX_MAP_PANS:
            return Act(MAP_LOST, None, stop=MAP_LOST)
        if self.swipe is None:
            return Act("wait", None)
        begin, end = MAP_PANS[self._map_pans]
        self._map_pans += 1
        return self._flick("pan_map", begin, end)

    def _quest(self, detect: Detect) -> Act:
        pos = detect.find_quest()
        if pos is None:
            return Act("decide_miss", None)
        return self._press("decide", _nudge_quest_tap(pos))

    def _read_party(self, detect: Detect) -> None:
        ids = detect.identify_party()
        if any(ids):
            self.party_ids = ids
            detect.set_party(ids)

    def _start(self, detect: Detect) -> Act:
        if self._form_cool > 0:
            self._form_cool -= 1
            return Act("wait", None)
        pos = detect.find_start()
        if pos is None:
            return Act("start_miss", None)
        self._form_cool = TAP_COOLDOWN
        return self._press("start_quest", pos)


def _nudge_map_tap(pos: Point) -> Point:
    # Low badges already sit on the node; extra dy opens 御主任务.
    if pos[1] >= 520:
        return pos
    return (pos[0], min(LOGIC_HEIGHT - 1, pos[1] + MAP_TAP_DY))


def _nudge_chapter_tap(pos: Point) -> Point:
    return (pos[0], min(LOGIC_HEIGHT - 1, pos[1] + CHAPTER_TAP_DY))


def _nudge_quest_tap(pos: Point) -> Point:
    return (pos[0], min(LOGIC_HEIGHT - 1, pos[1] + QUEST_TAP_DY))


def _glow(detect: Detect) -> Point | None:
    if find_glow is None:
        return None
    found = find_glow(detect.im)
    if not found:
        return None
    return (int(found[0]), int(found[1]))
