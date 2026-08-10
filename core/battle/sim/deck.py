"""Command card deck for the sim package (closer to FGO client rules).

Rules implemented:
- Frontline always contributes cards for up to **3 slots**.
  Alive count 1–2 → deck size ``5 × alive``; full front of 3 → 15 cards.
- Battle start: build full deck from frontline, **shuffle once**.
- Each player command turn: deal **5** from the draw pile.
- Used + unused hand leave play into discard (conceptual).
- After **3 deal cycles** from the current shoe, or when the draw pile
  cannot fill the next hand: rebuild full deck from current frontline
  and reshuffle (``deals_since_shuffle`` reset to 0).
- Servant death / substitute: **immediate** rebuild + reshuffle.
- ``command_shuffle()`` for skills / CEs that force a reshuffle.
"""

from __future__ import annotations

import random
from typing import TYPE_CHECKING, Iterable, Sequence

from core.battle.deck import (
    CARD_COLOR_FROM_ATLAS,
    CommandCard,
    parse_card_type,
)
from core.battle.formulas import CardColor

if TYPE_CHECKING:
    from core.battle.sim.party import ServantActor

__all__ = [
    "CARD_COLOR_FROM_ATLAS",
    "CommandCard",
    "CommandDeck",
    "build_deck_from_frontline",
    "parse_card_type",
]

# Max command turns before a full shoe must be reshuffled (standard FGO).
DEALS_PER_SHOE = 3
HAND_SIZE = 5


def build_deck_from_frontline(
    servants: Sequence[ServantActor | None],
) -> list[CommandCard]:
    """Build up to 15 command cards from alive frontline (no NP cards).

    Only living servants in the frontline contribute: ``5 × alive`` cards.
    Empty / dead slots are skipped (no filler blanks).
    """
    deck: list[CommandCard] = []
    for slot, svt in enumerate(servants):
        if svt is None or not getattr(svt, "is_alive", True):
            continue
        colors = list(getattr(svt, "cards", []) or [])
        if not colors:
            colors = ["quick", "quick", "arts", "buster", "buster"]
        while len(colors) < 5:
            colors.append(colors[-1] if colors else "buster")
        colors = colors[:5]
        sid = str(
            getattr(svt, "actor_id", None)
            or getattr(svt, "servant_id", None)
            or slot
        )
        for i, c in enumerate(colors):
            color: CardColor
            if isinstance(c, str) and c in ("arts", "buster", "quick", "extra", "unknown"):
                color = c  # type: ignore[assignment]
            else:
                color = parse_card_type(c)
            deck.append(
                CommandCard(
                    servant_slot=getattr(svt, "slot", slot),
                    servant_id=sid,
                    color=color,
                    card_index_in_servant=i,
                    is_np=False,
                )
            )
    return deck


class CommandDeck:
    """FGO-style command deck: 15-card shoe, 5-card hands, 3-turn cycle.

    Lifecycle per shoe:
      1. Build full deck from current frontline and shuffle → draw pile.
      2. Each command turn: deal 5; after play, all 5 go to discard.
      3. After 3 deals from this shoe (or when remaining cannot fill a hand),
         rebuild + reshuffle from current frontline.

    Attributes / counters:
      - ``deals_since_shuffle``: deals taken from the current shoe (0..3).
      - ``last_reshuffle_reason``: ``\"init\"`` | ``\"cycle\"`` | ``\"empty\"`` |
        ``\"death\"`` | ``\"command\"`` | ``None`` after a non-reshuffle deal.
    """

    def __init__(
        self,
        servants: Sequence[ServantActor | None] | None = None,
        seed: int | None = None,
        cards: Iterable[CommandCard] | None = None,
        rng: random.Random | None = None,
    ) -> None:
        self.seed = seed
        self._rng = rng if rng is not None else random.Random(seed)
        self._servants: list[ServantActor | None] = list(servants or [])
        if cards is not None:
            self._full: list[CommandCard] = list(cards)
        else:
            self._full = build_deck_from_frontline(self._servants)
        self._remaining: list[CommandCard] = []
        self._discard: list[CommandCard] = []
        self._deals_since_shuffle: int = 0
        self._last_reshuffle_reason: str | None = None
        # Battle start: build full deck, shuffle once.
        self.command_shuffle(reason="init")

    @property
    def rng(self) -> random.Random:
        return self._rng

    @property
    def remaining(self) -> list[CommandCard]:
        return list(self._remaining)

    @property
    def discard(self) -> list[CommandCard]:
        return list(self._discard)

    @property
    def remaining_count(self) -> int:
        return len(self._remaining)

    @property
    def full_size(self) -> int:
        return len(self._full)

    @property
    def deals_since_shuffle(self) -> int:
        """Number of hands dealt from the current shoe (0..DEALS_PER_SHOE)."""
        return self._deals_since_shuffle

    @property
    def last_reshuffle_reason(self) -> str | None:
        """Why the most recent reshuffle happened, or None if last deal did not reshuffle."""
        return self._last_reshuffle_reason

    def command_shuffle(self, reason: str = "command") -> None:
        """Rebuild full deck from current frontline and shuffle (skill / CE / force).

        Resets ``deals_since_shuffle`` to 0 and clears discard.
        """
        if self._servants:
            self._full = build_deck_from_frontline(self._servants)
        self._remaining = list(self._full)
        self._discard.clear()
        self._rng.shuffle(self._remaining)
        self._deals_since_shuffle = 0
        self._last_reshuffle_reason = reason

    def shuffle(self) -> None:
        """Shuffle the current remaining draw pile in place (no rebuild)."""
        self._rng.shuffle(self._remaining)

    def _needs_reshuffle_before_deal(self, n: int) -> bool:
        """True when the shoe is exhausted by cycle count or cannot fill ``n`` cards."""
        if self._deals_since_shuffle >= DEALS_PER_SHOE:
            return True
        if len(self._remaining) < n:
            return True
        return False

    def _reshuffle_reason_for_deal(self, n: int) -> str:
        # Prefer the 3-turn cycle reason when the counter is at the cap
        # (standard full-front case: remaining is also 0 after 3 deals).
        if self._deals_since_shuffle >= DEALS_PER_SHOE:
            return "cycle"
        return "empty"

    def deal_hand(self, n: int = HAND_SIZE) -> list[CommandCard]:
        """Deal ``n`` cards (default 5) for a player command turn.

        Reshuffles first if ``deals_since_shuffle >= 3`` or remaining < ``n``.
        Increments ``deals_since_shuffle`` after a successful deal.
        """
        self._last_reshuffle_reason = None
        if self._needs_reshuffle_before_deal(n):
            reason = self._reshuffle_reason_for_deal(n)
            self.command_shuffle(reason=reason)

        if len(self._remaining) < n:
            # Still short after rebuild (e.g. empty party) — return what we have.
            hand = list(self._remaining)
            self._remaining = []
        else:
            hand = self._remaining[:n]
            self._remaining = self._remaining[n:]

        self._deals_since_shuffle += 1
        return list(hand)

    def discard_cards(self, cards: Sequence[CommandCard]) -> None:
        self._discard.extend(cards)

    def end_turn_discard(
        self, hand: Sequence[CommandCard], used: Sequence[CommandCard]
    ) -> None:
        """After a command turn: used + unused hand leave play into discard.

        Cards were already removed from the draw pile at deal time. Both the
        selected chain and the two unplayed cards are recorded in discard so
        the shoe's seen set is complete. ``used`` is accepted for API clarity
        (callers may pass the selected cards); the full ``hand`` is discarded.
        """
        # Full hand leaves play (FGO: all 5 are "seen" this turn).
        self._discard.extend(hand)
        # ``used`` intentionally unused: hand already covers selected cards.
        _ = used

    def reshuffle_when_empty(self) -> None:
        """Compatibility helper: force rebuild when the draw pile is empty."""
        self.command_shuffle(reason="empty")

    def on_servant_death(
        self,
        servants: Sequence[ServantActor | None] | None = None,
    ) -> None:
        """Immediate rebuild + reshuffle after death / substitute frontline change."""
        if servants is not None:
            self._servants = list(servants)
        self.command_shuffle(reason="death")

    def update_frontline(self, servants: Sequence[ServantActor | None]) -> None:
        """Update frontline reference without reshuffling (death path reshuffles)."""
        self._servants = list(servants)
