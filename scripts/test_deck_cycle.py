#!/usr/bin/env python3
"""Command deck cycle tests (FGO-style 15 / deal-5 / 3-turn reshuffle).

- 3 identical servants → deck size 15
- Deal 5 three times without death → after 3 deals remaining empty;
  4th deal triggers reshuffle (cycle)
- Seed deterministic: same seed → same first hand
"""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.battle.sim.deck import CommandDeck, build_deck_from_frontline
from core.battle.sim.party import ServantActor


def _make_svt(slot: int, name: str = "Dummy") -> ServantActor:
    return ServantActor(
        actor_id=f"s{slot}",
        name=f"{name}{slot}",
        slot=slot,
        class_name="saber",
        attribute="man",
        atk=10_000.0,
        hp=10_000.0,
        max_hp=10_000.0,
        cards=["quick", "quick", "arts", "buster", "buster"],
    )


def test_three_servants_deck_size_15() -> None:
    front = [_make_svt(0), _make_svt(1), _make_svt(2)]
    built = build_deck_from_frontline(front)
    assert len(built) == 15, f"expected 15 cards, got {len(built)}"
    deck = CommandDeck(servants=front, seed=1)
    assert deck.full_size == 15, f"full_size expected 15, got {deck.full_size}"
    assert deck.remaining_count == 15
    assert deck.deals_since_shuffle == 0
    print(f"OK 3 servants → deck size {deck.full_size}")


def test_three_deal_cycle_then_reshuffle() -> None:
    front = [_make_svt(0), _make_svt(1), _make_svt(2)]
    deck = CommandDeck(servants=front, seed=99)

    h1 = deck.deal_hand(5)
    assert len(h1) == 5
    assert deck.remaining_count == 10
    assert deck.deals_since_shuffle == 1
    assert deck.last_reshuffle_reason is None
    deck.end_turn_discard(h1, h1[:3])

    h2 = deck.deal_hand(5)
    assert len(h2) == 5
    assert deck.remaining_count == 5
    assert deck.deals_since_shuffle == 2
    deck.end_turn_discard(h2, h2[:3])

    h3 = deck.deal_hand(5)
    assert len(h3) == 5
    assert deck.remaining_count == 0, (
        f"after 3 deals remaining should be empty, got {deck.remaining_count}"
    )
    assert deck.deals_since_shuffle == 3
    deck.end_turn_discard(h3, h3[:3])

    # 4th deal: 3-turn cycle → rebuild + reshuffle
    h4 = deck.deal_hand(5)
    assert len(h4) == 5
    assert deck.last_reshuffle_reason == "cycle", (
        f"expected cycle reshuffle, got {deck.last_reshuffle_reason!r}"
    )
    assert deck.deals_since_shuffle == 1, (
        f"after reshuffle+deal, deals_since_shuffle should be 1, "
        f"got {deck.deals_since_shuffle}"
    )
    # Full shoe rebuilt: dealt 5 → 10 left
    assert deck.remaining_count == 10, (
        f"after cycle reshuffle+deal remaining should be 10, got {deck.remaining_count}"
    )
    print(
        "OK 3-deal cycle: remaining empty after 3, "
        f"4th deal reason={deck.last_reshuffle_reason!r} remaining={deck.remaining_count}"
    )


def test_seed_deterministic_first_hand() -> None:
    front = [_make_svt(0), _make_svt(1), _make_svt(2)]
    seed = 42

    d1 = CommandDeck(servants=front, seed=seed)
    h1 = d1.deal_hand(5)
    key1 = [(c.servant_slot, c.color, c.card_index_in_servant) for c in h1]

    d2 = CommandDeck(servants=front, seed=seed)
    h2 = d2.deal_hand(5)
    key2 = [(c.servant_slot, c.color, c.card_index_in_servant) for c in h2]

    assert key1 == key2, f"same seed must yield same first hand:\n  {key1}\n  {key2}"

    # Different seed should usually differ (not a hard guarantee on tiny decks,
    # but with 15! orderings it should for reasonable seeds).
    d3 = CommandDeck(servants=front, seed=seed + 1)
    h3 = d3.deal_hand(5)
    key3 = [(c.servant_slot, c.color, c.card_index_in_servant) for c in h3]
    # Soft check: if identical, still OK as long as same-seed matches; only warn.
    if key3 == key1:
        print("WARN different seed produced same first hand (rare but possible)")
    print(f"OK seed deterministic first hand: {key1}")


def test_solo_deck_size_5() -> None:
    front = [_make_svt(0), None, None]
    built = build_deck_from_frontline(front)
    assert len(built) == 5
    deck = CommandDeck(servants=front, seed=3)
    assert deck.full_size == 5
    h = deck.deal_hand(5)
    assert len(h) == 5
    assert deck.remaining_count == 0
    # Next deal: empty → reshuffle (not cycle yet; only 1 deal done)
    h2 = deck.deal_hand(5)
    assert deck.last_reshuffle_reason == "empty"
    assert len(h2) == 5
    print(f"OK solo deck size 5, 2nd deal reason={deck.last_reshuffle_reason!r}")


def test_death_immediate_reshuffle() -> None:
    front = [_make_svt(0), _make_svt(1), _make_svt(2)]
    deck = CommandDeck(servants=front, seed=5)
    deck.deal_hand(5)
    assert deck.deals_since_shuffle == 1
    assert deck.remaining_count == 10

    # Kill middle servant
    front[1].hp = 0
    deck.on_servant_death(front)
    assert deck.last_reshuffle_reason == "death"
    assert deck.deals_since_shuffle == 0
    assert deck.full_size == 10, f"2 alive → 10 cards, got {deck.full_size}"
    assert deck.remaining_count == 10
    print(f"OK death reshuffle: full_size={deck.full_size} deals={deck.deals_since_shuffle}")


def test_command_shuffle_api() -> None:
    front = [_make_svt(0), _make_svt(1), _make_svt(2)]
    deck = CommandDeck(servants=front, seed=8)
    deck.deal_hand(5)
    deck.deal_hand(5)
    assert deck.deals_since_shuffle == 2
    deck.command_shuffle()
    assert deck.deals_since_shuffle == 0
    assert deck.last_reshuffle_reason == "command"
    assert deck.remaining_count == 15
    print("OK command_shuffle() resets shoe")


def main() -> int:
    test_three_servants_deck_size_15()
    test_three_deal_cycle_then_reshuffle()
    test_seed_deterministic_first_hand()
    test_solo_deck_size_5()
    test_death_immediate_reshuffle()
    test_command_shuffle_api()
    print("OK all deck cycle tests")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
