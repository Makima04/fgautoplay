"""BattleActor: Turn decides; this class taps skill / card / result keys."""

from __future__ import annotations

import logging
import time

from fgo.battle import Turn
from fgo.detect import Detect, Screen
from fgo.device.keymap import key_pos
from fgo.scene.actions import Act, Point, TapFn
from fgo.scene.policy import intended
from fgo.scene.walk import SwipeFn, WalkActor
from fgo.support.config import SupportConfig
from fgo.support.selector import SupportPicker

logger = logging.getLogger("fgo.battle")

# FGO-py servant skill keys. Ally skill targets are keys 1–3 (field order).
SKILL_KEYS = (("A", "S", "D"), ("F", "G", "H"), ("J", "K", "L"))
ALLY_KEYS = "123"
ENEMY_KEYS = "\x67\x68\x69\x64\x65\x66"
RESULT_FALLBACK: Point = (640, 400)
SKILL_GAP = 0.45
ATTACK_RETRY_AFTER = 3

# Same fight: keep Turn across skill → command (and anim / defeat).
_IN_FIGHT = frozenset(
    {Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND, Screen.BATTLE_ANIM, Screen.DEFEAT}
)


class BattleActor(WalkActor):
    """WalkActor plus RESULT / BATTLE_SKILL / BATTLE_COMMAND."""

    def __init__(
        self,
        tap: TapFn | None = None,
        swipe: SwipeFn | None = None,
        support: SupportPicker | SupportConfig | None = None,
        turn: Turn | None = None,
        skill_gap: float = SKILL_GAP,
    ) -> None:
        super().__init__(tap, swipe, support)
        self.turn = turn if turn is not None else Turn()
        self.battle_turn = 0
        self.skill_gap = float(skill_gap)
        self._skills_done = False

    def apply(self, screen: Screen, detect: Detect, streak: int) -> Act:
        if self.party_ids:
            detect.set_party(self.party_ids)
        if screen in (Screen.RESULT, Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND):
            self._remember(screen)
            if self.tap is None:
                return Act(intended(screen), None)
            if screen is Screen.RESULT:
                return self._result(detect)
            if screen is Screen.BATTLE_SKILL:
                return self._skill(detect, streak)
            return self._command(detect)
        return super().apply(screen, detect, streak)

    def _remember(self, screen: Screen) -> None:
        super()._remember(screen)
        if screen not in _IN_FIGHT:
            self.turn = Turn()
            self.battle_turn = 0
            self._skills_done = False
        elif screen is Screen.BATTLE_COMMAND:
            self._skills_done = False

    def _result(self, detect: Detect) -> Act:
        for name in ("result", "result_drop"):
            hit = detect.hit(name)
            if hit.found and hit.center is not None:
                return self._press("tap_through", hit.center)
        return self._press("tap_through", RESULT_FALLBACK)

    def _skill(self, detect: Detect, streak: int = 1) -> Act:
        if self._skills_done:
            if streak >= ATTACK_RETRY_AFTER:
                return self._press("attack", key_pos("ATTACK"))
            return Act("wait", None)
        self.battle_turn += 1
        self.turn.begin_turn(detect, self.battle_turn)
        actions = self.turn.skill_actions(detect)
        logger.info("skills %s", actions)
        gap = self.skill_gap
        for servant, skill, target in actions:
            self._poke(SKILL_KEYS[servant][skill])
            if gap > 0:
                time.sleep(gap)
            if target > 0:
                self._poke(ALLY_KEYS[target - 1])
                if gap > 0:
                    time.sleep(gap)
        if actions and gap > 0:
            time.sleep(gap)
        self._skills_done = True
        name = "dispatch_skill" if actions else "attack"
        return self._press(name, key_pos("ATTACK"))

    def _command(self, detect: Detect) -> Act:
        keys = self.turn.select_cards(detect)
        target = getattr(self.turn, "target", None)
        if isinstance(target, int) and 0 <= target < len(ENEMY_KEYS):
            self._poke(ENEMY_KEYS[target])
        last: Point | None = None
        for char in keys[:3]:
            last = self._poke(char)
        return Act("select_card", last)

    def _poke(self, name: str) -> Point:
        pos = key_pos(name)
        assert self.tap is not None
        self.tap(pos)
        return pos
