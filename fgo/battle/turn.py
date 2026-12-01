"""FGO-py Turn.dispatchSkill / Turn.selectCard as a tap-free decision kernel."""

from __future__ import annotations

import logging
from itertools import permutations
from typing import Protocol

import numpy as np

from fgo.data import SERVANT_DATA

logger = logging.getLogger("fgo.battle")

# Mirrors fgo.detect.battle.UNKNOWN. Declared locally so this kernel stays
# cv2-free: every vision getter may return -1 for "could not read".
UNKNOWN = -1

# (id,) + servantData fallback. [5]=(npType, npColor); [6][j]=(skillType, targetMode).
_FALLBACK = (0, 0, 0, 0, (0, 0), ((0, 0), (0, 0), (0, 0)))
DEFAULT_SERVANT = (0,) + _FALLBACK

# FGO-py evaluate() colorChain table, keyed by the *set* of distinct card colours:
# (0,) all Arts → 0, (2,) all Buster → 2, (0,1,2) all three → 3. The int key `1`
# is FGO-py's own quirk (a tuple key can never equal it), so an all-Quick set
# (1,) falls through to UNKNOWN: Quick never gets a chain bonus. Kept for parity.
# A set containing UNKNOWN (-1) is never looked up at all: see _color_chain().
_COLOR_CHAIN = {(0,): 0, 1: 1, (2,): 2, (0, 1, 2): 3}

# getCardResist raw 0/1/2 → multiplier.
_RESIST = (1.0, 1.7, 0.6)
_COLOR_ATK = (1.0, 0.8, 1.1)
_POS_ATK = (1.0, 1.2, 1.4)


class BattleVision(Protocol):
    """What Turn reads. Real Detect will grow these methods.

    Sentinel contract: every numeric getter may return ``UNKNOWN`` (-1) for
    "could not read this frame". ``get_card_color`` returns one entry per card
    slot and may contain UNKNOWN per slot. UNKNOWN never means 0 HP (dead), a
    real 0 stays 0, and UNKNOWN never means a card colour.
    """

    def get_stage(self) -> int: ...
    def get_stage_total(self) -> int: ...
    def get_field_servant(self, pos: int) -> int: ...
    def is_servant_dead(self, pos: int) -> bool: ...
    def is_skill_ready(self, servant: int, skill: int) -> bool: ...
    def get_field_servant_np(self, pos: int) -> int: ...
    def get_field_servant_hp(self, pos: int) -> int: ...
    def get_enemy_hp(self, pos: int) -> int: ...
    def get_enemy_np(self, pos: int) -> tuple[int, int]: ...
    def is_hougu_ready(self) -> list[bool]: ...
    def get_card_color(self) -> list[int]: ...
    def is_card_sealed(self) -> list[bool]: ...
    def get_card_resist(self) -> list[int]: ...
    def get_card_critical_rate(self) -> list[int]: ...
    def get_card_servant(self, hint: list[int]) -> list[int]: ...


def servant_record(servant_id: int) -> tuple:
    return (servant_id,) + SERVANT_DATA.get(servant_id, _FALLBACK)


def _pad(seq: list, length: int, fill):
    out = list(seq)[:length]
    while len(out) < length:
        out.append(fill)
    return out


def _known(value: int | None) -> int:
    """Vision value as int. ``None`` (ocr_int(default=None)) becomes UNKNOWN."""
    return UNKNOWN if value is None else int(value)


def _living(enemy: list[int]) -> list[int]:
    """Known HP of living enemies. UNKNOWN (-1) is dropped, never read as 0."""
    return [hp for hp in enemy if hp > 0]


def _last_living(enemy: list[int], default: int) -> int:
    """Highest index with known HP > 0, else ``default`` (never an UNKNOWN slot)."""
    for i in range(len(enemy) - 1, -1, -1):
        if enemy[i] > 0:
            return i
    return default


def _np_needs_charge(np_value: int) -> bool:
    """True only for a *known* gauge below 100. UNKNOWN fabricates no need."""
    return 0 <= np_value < 100


def _color_chain(color: list[int], card: list[int]) -> int:
    """FGO-py colorChain id for one card set, or UNKNOWN when undecidable.

    ``_COLOR_CHAIN`` is keyed by the set of distinct colours. Any UNKNOWN colour
    in the set makes the chain undecidable, so it returns UNKNOWN (-1) instead
    of substituting Buster: the colour-chain, first-card and Arts/Quick NP
    bonuses are all skipped for that set.
    """
    picked = [color[i] for i in card]
    if any(c == UNKNOWN for c in picked):
        return UNKNOWN
    return _COLOR_CHAIN.get(tuple(set(picked)), UNKNOWN)


def _resist_mul(raw: int) -> float:
    if 0 <= raw < len(_RESIST):
        return _RESIST[raw]
    return _RESIST[0]


def _color_atk(raw: int) -> float:
    """Card-colour attack multiplier. UNKNOWN → 1.0 (neutral, no bonus)."""
    if 0 <= raw < len(_COLOR_ATK):
        return _COLOR_ATK[raw]
    return 1.0


def _enemy_np_full(bar: tuple[int, int]) -> bool:
    cur, mx = bar
    return bool(mx) and cur == mx


class Turn:
    """Stateful per battle. Never taps; only returns decisions."""

    def __init__(self) -> None:
        self.stage = 0
        self.stage_turn = 0
        self.stage_total = 1
        self.servant = [DEFAULT_SERVANT, DEFAULT_SERVANT, DEFAULT_SERVANT]
        self.enemy = [0, 0, 0, 0, 0, 0]
        self.target = 0
        self.countdown = [[[0, 0, 0], [0, 0, 0], [0, 0, 0]], [0, 0, 0]]
        self._countdown_pending = True

    def begin_turn(self, vision: BattleVision, turn: int) -> None:
        """Refresh stage / field servants / enemy HP. Call once per BATTLE_SKILL tick."""
        stage = int(vision.get_stage())
        self.stage_turn = 1 + self.stage_turn * (self.stage == stage)
        self.stage = stage
        if turn == 1:
            self.stage_total = int(vision.get_stage_total())
            self.servant = [servant_record(vision.get_field_servant(i)) for i in range(3)]
        else:
            for i in range(3):
                if vision.is_servant_dead(i):
                    self.servant[i] = servant_record(vision.get_field_servant(i))
                    self.countdown[0][i] = [0, 0, 0]
        self.enemy = [_known(vision.get_enemy_hp(i)) for i in range(6)]
        self._tick_countdown()
        self._countdown_pending = False
        logger.info(
            "turn %s stage %s/%s stage_turn %s servants %s",
            turn,
            self.stage,
            self.stage_total,
            self.stage_turn,
            [row[0] for row in self.servant],
        )

    def skill_actions(self, vision: BattleVision) -> list[tuple[int, int, int]]:
        """Skills to cast this skill phase: (servant_pos 0-2, skill 0-2, target 0-3)."""
        if self._countdown_pending:
            self._tick_countdown()
            self._countdown_pending = False
        actions: list[tuple[int, int, int]] = []
        used: set[tuple[int, int]] = set()
        while True:
            pending = [
                (i, j)
                for i in range(3)
                for j in range(3)
                if (i, j) not in used
                and not self.countdown[0][i][j]
                and self.servant[i][0]
                and self.servant[i][6][j][0]
                and vision.is_skill_ready(i, j)
            ]
            if not pending:
                break
            for pos, skill in pending:
                if (pos, skill) in used:
                    continue
                target = self._dispatch_one(vision, pos, skill)
                if target is None:
                    self.countdown[0][pos][skill] = 1
                    used.add((pos, skill))
                    continue
                actions.append((pos, skill, target))
                used.add((pos, skill))
        return actions

    def select_cards(self, vision: BattleVision) -> str:
        """KEYMAP digits, always 5 chars (3 play + 2 leftovers). NP keys 6-8, cards 1-5."""
        # Pad with UNKNOWN, not Arts: a missing slot must not invent a colour.
        color = _pad([_known(c) for c in vision.get_card_color()], 5, UNKNOWN)
        color.extend(int(row[5][1]) for row in self.servant)
        sealed = _pad(list(vision.is_card_sealed()), 5, False)
        ready = _pad(list(vision.is_hougu_ready()), 3, False)
        needs_np = [_np_needs_charge(_known(vision.get_field_servant_np(i))) for i in range(3)]
        resist = [_resist_mul(v) for v in _pad(list(vision.get_card_resist()), 8, 0)]
        critical = [v / 10 for v in _pad(list(vision.get_card_critical_rate()), 5, 0)]
        group = self._card_groups(vision)
        enemy = list(self.enemy)

        by_type = [
            [
                j
                for j in range(3)
                if ready[j] and self.servant[j][0] and self.servant[j][5][0] == nptype
            ]
            for nptype in range(3)
        ]
        hougu_targeted, hougu_area, hougu_support = by_type
        last_stage = self.stage == self.stage_total
        # Unknown HP is neither living evidence nor a number to sum: it drops out
        # of both, so it can never earn an area NP it has no data for.
        living = _living(enemy)
        # Area only on last stage, or 2+ living enemies with total HP > 12000.
        if not (last_stage or (len(living) > 1 and sum(living) > 12000)):
            hougu_area = []
        # Targeted only on last stage, or max HP > 23000 + 8000 * area NPs.
        if not (last_stage or max(enemy) > 23000 + 8000 * len(hougu_area)):
            hougu_targeted = []
        hougu = [i + 5 for i in hougu_support + hougu_area + hougu_targeted]

        # UNKNOWN HP is never "dead": only a known 0 re-targets.
        if self.stage_turn == 1 or hougu_targeted or enemy[self.target] == 0:
            self.target = int(np.argmax(enemy))
        enemy = [max(0, hp - 18000 * len(hougu_area)) if hp > 0 else hp for hp in enemy]
        if enemy[self.target] == 0:
            self.target = _last_living(enemy, default=self.target)
        for _ in hougu_targeted:
            if enemy[self.target] > 0:
                enemy[self.target] = max(0, enemy[self.target] - 48000)
            if enemy[self.target] == 0:
                self.target = _last_living(enemy, default=self.target)

        def evaluate(card: list[int]) -> float:
            return self._score_card(
                card,
                color=color,
                sealed=sealed,
                resist=resist,
                critical=critical,
                group=group,
                needs_np=needs_np,
                enemy=enemy,
                target=self.target,
            )

        n_cmd = max(0, 3 - len(hougu))
        chosen = list(max(permutations(range(5), n_cmd), key=lambda x: evaluate(hougu + list(x))))
        leftover = [i for i in range(5) if i not in set(chosen)]
        order = hougu + chosen + leftover
        return "".join("12345678"[i] for i in order[:5])

    def _score_card(
        self,
        card: list[int],
        *,
        color: list[int],
        sealed: list[bool],
        resist: list[float],
        critical: list[float],
        group: list[int],
        needs_np: list[bool],
        enemy: list[int],
        target: int,
    ) -> float:
        """FGO-py evaluate() for one card set. Pure; UNKNOWN adds no bonus.

        UNKNOWN colour → ``color_chain`` UNKNOWN → no chain bonus, no first-card
        bonus, no Arts-NP/Quick bonus, lower brave bonus. UNKNOWN HP → no
        living-enemy count and no low-HP term.
        """
        chain_error = any(sealed[i] for i in card if i < 5)
        if chain_error:
            color_chain = UNKNOWN
        else:
            color_chain = _color_chain(color, card)
        if color_chain == 3:
            first_bonus = 7
        elif color[0] == UNKNOWN:
            # Unknown first colour: no first-card bonus may be fabricated.
            first_bonus = 0
        else:
            first_bonus = 1 << color[0]
        score = 0.0
        for i, j in enumerate(card):
            if j >= 5:
                continue
            base = (
                0.3 * bool(first_bonus & 4)
                + 0.1 * bool(first_bonus & 1)
                + _POS_ATK[i] * _color_atk(color[j])
            )
            crit = 1 + min(1.0, critical[j] + 0.2 * bool(first_bonus & 2))
            score += (base * crit + float(color_chain == 2)) * resist[j] * (not sealed[j])
        cmd_groups = [group[i] for i in card if i < 5]
        score += (
            4
            * (len(_living(enemy)) > 1)
            * (0 < enemy[target] < 20000)
            * sum(bool(d) for d in np.diff(cmd_groups))
        )
        same_brave = (not chain_error) and len({group[i] for i in card}) == 1
        brave = 1.8 if color_chain == UNKNOWN else 3
        score += brave * same_brave * resist[card[0]]
        arts_np = {group[i] for i in card if i < 5 and needs_np[group[i]]}
        score += 2.3 * (color_chain == 0) * len(arts_np)
        score += 3 * (color_chain == 1)
        return score

    def _tick_countdown(self) -> None:
        self.countdown[0] = [[max(0, v - 1) for v in row] for row in self.countdown[0]]
        self.countdown[1] = [max(0, v - 1) for v in self.countdown[1]]

    def _card_groups(self, vision: BattleVision) -> list[int]:
        hint = [row[0] for row in self.servant if row[0]]
        owners = _pad(list(vision.get_card_servant(hint)), 5, 0)
        groups: list[int] = []
        for sid in owners:
            pos = next((j for j, row in enumerate(self.servant) if row[0] == sid), 0)
            groups.append(pos)
        groups.extend([0, 1, 2])
        return groups

    def _dispatch_one(self, vision: BattleVision, pos: int, skill: int) -> int | None:
        skill_type, target_mode = self.servant[pos][6][skill]
        if skill_type == 1:
            return pos + 1
        if skill_type == 2:
            return self._charge_target(vision, pos, target_mode)
        if skill_type == 3:
            return self._np_damage_target(vision, pos, target_mode)
        if skill_type in (4, 5, 6):
            return 0
        if skill_type == 7:
            return self._heal_target(vision, pos, target_mode)
        if skill_type == 8:
            if any(_enemy_np_full(vision.get_enemy_np(i)) for i in range(6)):
                return pos + 1
            return None
        if skill_type == 9:
            # Emergency evade: enemy NP full or self HP < 3300.
            if any(_enemy_np_full(vision.get_enemy_np(i)) for i in range(6)):
                return pos + 1
            # UNKNOWN HP is not low HP: never fabricate the emergency condition.
            if 0 <= _known(vision.get_field_servant_hp(pos)) < 3300:
                return pos + 1
            return None
        return None

    def _charge_target(self, vision: BattleVision, pos: int, mode: int) -> int | None:
        nps = [
            _known(vision.get_field_servant_np(i)) if self.servant[i][0] else 100 for i in range(3)
        ]
        if mode == 0:
            # UNKNOWN gauge is not evidence of a missing 100.
            return 0 if any(_np_needs_charge(n) for n in nps) else None
        if mode == 1:
            # argmin over known gauges only: an UNKNOWN slot must not win.
            candidates = [(n, i) for i, n in enumerate(nps) if n >= 0]
            if not candidates:
                return None
            lowest, target = min(candidates)
            return target + 1 if _np_needs_charge(lowest) else None
        if mode == 2:
            nps[pos] = 100
            return 0 if any(_np_needs_charge(n) for n in nps) else None
        if mode in (3, 4):
            return 0 if self.stage_turn > 1 else None
        if mode == 5:
            return pos + 1 if _np_needs_charge(nps[pos]) else None
        return 0

    def _np_damage_target(self, vision: BattleVision, pos: int, mode: int) -> int | None:
        # UNKNOWN (-1) fails every `>= 100` test, so it can never claim NP is ready.
        nps = [
            _known(vision.get_field_servant_np(i)) if self.servant[i][0] else 0 for i in range(3)
        ]
        if mode in (0, 3, 4):
            return 0 if any(n >= 100 for n in nps) else None
        if mode == 1:
            target = int(np.argmax(nps))
            return target + 1 if nps[target] >= 100 else None
        if mode == 2:
            nps[pos] = 0
            return 0 if any(n >= 100 for n in nps) else None
        if mode == 5:
            return pos + 1 if nps[pos] >= 100 else None
        return 0

    def _heal_target(self, vision: BattleVision, pos: int, mode: int) -> int | None:
        # Heal if HP < 6600 (FGO-py threshold). UNKNOWN HP is not low HP: it maps
        # to the "healthy" sentinel so it never fabricates a heal target.
        hps = [
            _known(vision.get_field_servant_hp(i)) if self.servant[i][0] else 999999
            for i in range(3)
        ]
        hps = [999999 if h < 0 else h for h in hps]
        if mode == 0:
            return 0 if any(h < 6600 for h in hps) else None
        if mode == 1:
            target = int(np.argmin(hps))
            return target + 1 if hps[target] < 6600 else None
        if mode == 2:
            hps[pos] = 999999
            return 0 if any(h < 6600 for h in hps) else None
        if mode in (3, 4):
            return 0
        if mode == 5:
            return pos + 1 if hps[pos] < 6600 else None
        return 0


def skill_actions(vision: BattleVision, turn_state: Turn) -> list[tuple[int, int, int]]:
    return turn_state.skill_actions(vision)


def select_cards(vision: BattleVision, turn_state: Turn) -> str:
    return turn_state.select_cards(vision)
