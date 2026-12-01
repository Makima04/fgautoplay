"""BattleActor: BattlePolicy decides; this class taps skill / card / result keys."""

from __future__ import annotations

import logging
import time

from fgo.battle.policy import BattlePolicy, HeuristicPolicy, SkillAction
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
MAX_BATTLE_TURNS = 20
TURN_LIMIT = "turn_limit"

_SETUP = frozenset({Screen.QUEST_DETAIL, Screen.SUPPORT, Screen.FORMATION})
# Same fight: keep policy state across skill → command (and anim / defeat).
_IN_FIGHT = frozenset(
    {Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND, Screen.BATTLE_ANIM, Screen.DEFEAT}
)
# Transient overlays / black animation frames inside a fight must not wipe policy state.
_FIGHT_OVERLAY = frozenset({Screen.DIALOG, Screen.NETWORK, Screen.UNKNOWN})


class BattleActor(WalkActor):
    """WalkActor plus RESULT / BATTLE_SKILL / BATTLE_COMMAND."""

    def __init__(
        self,
        tap: TapFn | None = None,
        swipe: SwipeFn | None = None,
        support: SupportPicker | SupportConfig | None = None,
        policy: BattlePolicy | None = None,
        skill_gap: float = SKILL_GAP,
        max_turns: int | None = MAX_BATTLE_TURNS,
    ) -> None:
        super().__init__(tap, swipe, support)
        self.policy: BattlePolicy = policy if policy is not None else HeuristicPolicy()
        self.battle_turn = 0
        self.skill_gap = float(skill_gap)
        self.max_turns = max_turns
        self._skills_done = False
        self._turn_opened = False
        self._seen_setup = False

    def apply(self, screen: Screen, detect: Detect, streak: int) -> Act:
        if self.party_ids:
            detect.set_party(self.party_ids)
        if screen in _SETUP:
            self._seen_setup = True
        if screen in (Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND):
            if not self.policy.allows_mid_fight() and not self._seen_setup:
                return Act("farm_not_at_start", None, stop="farm_not_at_start")
        if screen in (Screen.RESULT, Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND):
            self._remember(screen)
            if screen is Screen.BATTLE_SKILL and not self._turn_opened:
                if (
                    self.max_turns is not None
                    and self.max_turns > 0
                    and self.battle_turn >= self.max_turns
                ):
                    logger.warning("battle turn limit reached (%s)", self.max_turns)
                    return Act(TURN_LIMIT, None, stop=TURN_LIMIT)
                self.battle_turn += 1
                self.policy.begin_turn(detect, self.battle_turn)
                reason = self.policy.take_stop()
                if reason:
                    return Act(reason, None, stop=reason)
                self._turn_opened = True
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
        if screen in _FIGHT_OVERLAY:
            return
        if screen in (Screen.RESULT, Screen.HOME):
            self.policy.reset()
            self.battle_turn = 0
            self._skills_done = False
            self._turn_opened = False
            self._seen_setup = False
            return
        if screen not in _IN_FIGHT:
            self.policy.reset()
            self.battle_turn = 0
            self._skills_done = False
            self._turn_opened = False
        elif screen is Screen.BATTLE_COMMAND:
            self._skills_done = False
            self._turn_opened = False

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
        actions = self.policy.skill_actions(detect)
        reason = self.policy.take_stop()
        if reason:
            return Act(reason, None, stop=reason)
        logger.info("skills %s", actions)
        gap = self.skill_gap
        for action in actions:
            self._dispatch_action(action, gap)
        if actions and gap > 0:
            time.sleep(gap)
        self._skills_done = True
        name = "dispatch_skill" if actions else "attack"
        return self._press(name, key_pos("ATTACK"))

    def _dispatch_action(self, action: SkillAction, gap: float) -> None:
        if action.kind != "servant":
            return
        self._poke(SKILL_KEYS[action.servant][action.skill])
        if gap > 0:
            time.sleep(gap)
        if action.target > 0:
            self._poke(ALLY_KEYS[action.target - 1])
            if gap > 0:
                time.sleep(gap)

    def _command(self, detect: Detect) -> Act:
        """Tap the enemy slot policy chose, then the three cards it returned.

        Policy sees Detect's raw sentinels: an UNKNOWN (-1) card colour or HP is
        passed through untouched (never coerced to 0/False here), so policy alone
        decides what "unknown" means. ``target`` outside 0-5 — including the
        UNKNOWN sentinel — means "no enemy chosen": no enemy tap is issued.
        """
        keys = self.policy.select_cards(detect)
        target = getattr(self.policy, "target", None)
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
