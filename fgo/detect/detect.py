"""Detect: isXxx / findXxx on a 1280×720 BGR frame."""

from __future__ import annotations

import logging
from collections.abc import Callable

import numpy as np

from fgo.const import LOGIC_SIZE
from fgo.detect import battle as battle_vision
from fgo.detect.probes import PROBES, PROBES_BY_NAME, UNVALIDATED
from fgo.detect.screens import SCREEN_PRIORITY, Screen
from fgo.detect.template import Hit, Template, load_templates, match

try:  # structural command-screen detector; absent until a real frame exists
    from fgo.detect import cardstrip
except ImportError:  # pragma: no cover - module is optional
    cardstrip = None  # type: ignore[assignment]

try:  # glow/shape next-node locator; falls back to the probe template
    from fgo.detect import nodefinder
except ImportError:  # pragma: no cover - module is optional
    nodefinder = None  # type: ignore[assignment]

logger = logging.getLogger("fgo.detect")

ScreenshotFn = Callable[[], np.ndarray]

# Close-only affordances. Never 是 / 确认: an UNKNOWN frame can be any popup,
# and tapping 「是」 on an unseen dialog can spend quartz or leave the quest.
CLOSE_PROBES: tuple[str, ...] = ("confirm_close", "confirm_exit")

_PROBES_BY_SCREEN: dict[Screen, tuple] = {}
for _probe in PROBES:
    if _probe.screen is not None:
        _PROBES_BY_SCREEN[_probe.screen] = _PROBES_BY_SCREEN.get(_probe.screen, ()) + (_probe,)


class Detect:
    """One frame of probes. Missing templates (e.g. network) score as miss."""

    screenshot: ScreenshotFn | None = None
    _banks: dict[str, dict[str, Template]] = {}

    def __init__(
        self,
        image: np.ndarray | None = None,
        region: str = "CN",
        screenshot: ScreenshotFn | None = None,
    ) -> None:
        grab = screenshot if screenshot is not None else type(self).screenshot
        if image is None:
            if grab is None:
                raise ValueError("Detect needs an image or Detect.screenshot")
            image = grab()
        self.im = image
        self.region = region.upper()
        self._bank = self._load_bank(self.region)
        self.party_ids: list[int] = []

    @classmethod
    def _load_bank(cls, region: str) -> dict[str, Template]:
        cached = cls._banks.get(region)
        if cached is not None:
            return cached
        bank = load_templates(region)
        cls._banks[region] = bank
        logger.info("templates region=%s count=%s", region, len(bank))
        return bank

    @classmethod
    def clear_cache(cls) -> None:
        cls._banks.clear()
        from fgo.detect.portraits import clear_cache as clear_portraits

        clear_portraits()

    def inject(self, image: np.ndarray) -> Detect:
        self.im = image
        return self

    def hit(self, name: str) -> Hit:
        probe = PROBES_BY_NAME[name]
        tmpl = self._bank.get(probe.template)
        if tmpl is None:
            return Hit(probe.name, 1.0, probe.threshold, None, None, missing=True)
        found = match(self.im, tmpl, probe.rect, probe.threshold)
        return Hit(probe.name, found.score, found.threshold, found.top_left, found.center)

    def hits(self) -> dict[str, Hit]:
        return {p.name: self.hit(p.name) for p in PROBES}

    def _ok(self, name: str) -> bool:
        return self.hit(name).found

    def _center(self, name: str) -> tuple[int, int] | None:
        hit = self.hit(name)
        return hit.center if hit.found else None

    def is_network(self) -> bool:
        return self._ok("network")

    def is_ap_empty(self) -> bool:
        return self._ok("apple")

    def is_dialog(self) -> bool:
        return self._ok("confirm_yes")

    def is_story(self) -> bool:
        return self._ok("skip")

    def is_movie(self) -> bool:
        return False

    def is_battle_skill(self) -> bool:
        return self._ok("attack")

    def is_battle_command(self) -> bool:
        if self.is_battle_skill():
            return False
        if cardstrip is not None and cardstrip.has_card_strip(self.im):
            return True
        return self._ok("arts") or self._ok("quick") or self._ok("buster")

    def is_battle_anim(self) -> bool:
        return False

    def is_defeat(self) -> bool:
        return self._ok("defeated")

    def is_turn_begin(self) -> bool:
        return self.is_battle_skill()

    def get_stage(self) -> int:
        return battle_vision.get_stage(self.im)

    def get_stage_total(self) -> int:
        return battle_vision.get_stage_total(self.im)

    def set_party(self, ids: list[int] | tuple[int, ...] | None) -> Detect:
        """Remember the formation queue so field / card search stay inside it."""
        from fgo.detect.formation import occupied_ids

        self.party_ids = occupied_ids(ids)
        return self

    def identify_party(self) -> list[int]:
        from fgo.detect.formation import identify_party, occupied_ids

        ids = identify_party(self.im, self.region)
        occupied = occupied_ids(ids)
        if occupied:
            self.party_ids = occupied
        return ids

    def get_field_servant(self, pos: int) -> int:
        return battle_vision.get_field_servant(
            self.im, self._bank, pos, hint=self.party_ids or None
        )

    def is_servant_dead(self, pos: int) -> bool:
        return battle_vision.is_servant_dead(self.im, self._bank, pos)

    def is_skill_ready(self, servant: int, skill: int) -> bool:
        return battle_vision.is_skill_ready(self.im, self._bank, servant, skill)

    def get_field_servant_np(self, pos: int) -> int:
        return battle_vision.get_field_servant_np(self.im, pos)

    def get_field_servant_hp(self, pos: int) -> int:
        return battle_vision.get_field_servant_hp(self.im, pos)

    def get_enemy_hp(self, pos: int) -> int:
        return battle_vision.get_enemy_hp(self.im, pos)

    def get_enemy_np(self, pos: int) -> tuple[int, int]:
        return battle_vision.get_enemy_np(self.im, self._bank, pos)

    def is_hougu_ready(self) -> list[bool]:
        return battle_vision.is_hougu_ready(self.im, self._bank)

    def get_card_color(self) -> list[int]:
        return battle_vision.get_card_color(self.im, self._bank)

    def card_color_names(self) -> list[str]:
        return battle_vision.card_color_names(self.get_card_color())

    def is_card_sealed(self) -> list[bool]:
        return battle_vision.is_card_sealed(self.im, self._bank)

    def get_card_resist(self) -> list[int]:
        return battle_vision.get_card_resist(self.im, self._bank)

    def get_card_critical_rate(self) -> list[int]:
        return battle_vision.get_card_critical_rate(self.im, self._bank)

    def get_card_servant(self, hint: list[int]) -> list[int]:
        from fgo.detect.formation import occupied_ids

        merged = occupied_ids(list(hint or []) + list(self.party_ids))
        return battle_vision.get_card_servant(self.im, self._bank, merged)

    def is_servant_friend(self, pos: int) -> bool:
        return battle_vision.is_servant_friend(self.im, self._bank, pos)

    def is_result(self) -> bool:
        return self._ok("result") or self._ok("result_drop")

    def is_friend_request(self) -> bool:
        return False

    def is_support(self) -> bool:
        return self._ok("support")

    def is_formation(self) -> bool:
        return self._ok("formation")

    def is_quest_detail(self) -> bool:
        return self._ok("quest")

    def is_story_map(self) -> bool:
        return self._ok("map")

    def is_home(self) -> bool:
        return self._ok("home")

    def is_chapter_list(self) -> bool:
        return self._ok("chapter_next")

    def find_skip(self) -> tuple[int, int] | None:
        return self._center("skip")

    def find_confirm(self) -> tuple[int, int] | None:
        return (
            self._center("confirm_yes")
            or self._center("confirm_exit")
            or self._center("confirm_close")
        )

    def find_close(self, threshold: float | None = None) -> tuple[int, int] | None:
        """Center of the best close-type button, or None.

        ``threshold=None`` keeps each probe's own threshold. A looser
        ``threshold`` (used by SceneLoop on UNKNOWN) lets a button whose
        label differs still match: the crop is the whole button, so the
        text dominates SQDIFF. Lowest score wins, so a loose limit can
        never shadow a better match.
        """
        best: tuple[float, tuple[int, int]] | None = None
        for name in CLOSE_PROBES:
            hit = self.hit(name)
            if hit.center is None:
                continue
            limit = hit.threshold if threshold is None else threshold
            if hit.score >= limit:
                continue
            if best is None or hit.score < best[0]:
                best = (hit.score, hit.center)
        return None if best is None else best[1]

    def find_attack(self) -> tuple[int, int] | None:
        return self._center("attack")

    def find_start(self) -> tuple[int, int] | None:
        return self._center("formation")

    def find_chapter_next(self) -> tuple[int, int] | None:
        return self._center("chapter_next")

    def find_next_node(self) -> tuple[int, int] | None:
        """Tap point of the story-map next node, or None.

        Prefers ``fgo.detect.nodefinder`` (glow/shape, robust to the highlight
        animation phase) and falls back to the ``next_node`` template, which is
        a single-phase crop that only matches 03_map.png by a 0.0099 margin.
        """
        if nodefinder is not None:
            pos = nodefinder.find_next_node(self.im)
            if pos is not None:
                return pos
        return self._center("next_node")

    def find_quest(self) -> tuple[int, int] | None:
        return self._center("quest")

    def inspect(self, *, full: bool = False) -> tuple[Screen, dict[str, Hit]]:
        """Classify the frame by ``SCREEN_PRIORITY``. No side effects.

        By default (``full=False``), evaluates probes lazily in priority order
        and short-circuits on the first hit, skipping lower-priority probes and
        locators. Pass ``full=True`` to evaluate every probe (used by
        ``report()`` and template audits).
        """
        if full:
            hits = self.hits()
            for screen in SCREEN_PRIORITY:
                if any(hits[p.name].found for p in _PROBES_BY_SCREEN.get(screen, ())):
                    return screen, hits
            return Screen.UNKNOWN, hits

        hits: dict[str, Hit] = {}
        for screen in SCREEN_PRIORITY:
            for probe in _PROBES_BY_SCREEN.get(screen, ()):
                hit = self.hit(probe.name)
                hits[probe.name] = hit
                if hit.found:
                    return screen, hits
        return Screen.UNKNOWN, hits

    def classify(self) -> Screen:
        return self.inspect()[0]

    def report(self) -> dict[str, object]:
        screen, hits = self.inspect(full=True)
        return {
            "screen": screen.value,
            "logic": LOGIC_SIZE,
            "region": self.region,
            "hits": {
                name: {
                    "found": hit.found,
                    "score": round(hit.score, 4),
                    "threshold": hit.threshold,
                    "center": hit.center,
                    "missing": hit.missing,
                    "unvalidated": name in UNVALIDATED,
                    "note": UNVALIDATED.get(name, ""),
                }
                for name, hit in hits.items()
            },
        }


def setup(device: object, region: str | None = None) -> None:
    """Bind ``Detect.screenshot`` like FGO-py. ``region`` defaults to device.region."""
    Detect.screenshot = device.screenshot  # type: ignore[attr-defined]
    if region is None:
        region = getattr(device, "region", "CN")
    Detect._load_bank(str(region).upper())
