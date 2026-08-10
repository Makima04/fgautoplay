#!/usr/bin/env python3
"""Simulator smoke test (no device).

- Import sim package
- Deck shape (solo = 5 cards)
- Targeting lock: two enemies, same servant 3 cards; first kills A with overkill
  → remaining cards of chain follow lock retarget (not stuck on dead focus)
- Enemy damage path does not crash
- Quest 1000501 still runnable
- Exit 0
"""

from __future__ import annotations

import random
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.battle.formulas import CombatConstants
from core.battle.sim import (
    AttackCard,
    BattleEngine,
    EngineConfig,
    EnemyActor,
    FocusTarget,
    PartyState,
    ServantActor,
    resolve_attack_sequence,
)
from core.battle.sim.deck import build_deck_from_frontline
from core.battle.sim.loader import (
    build_config_from_cli,
    load_quest,
    load_servant,
    load_team_config,
)
from core.battle.simulator import BattleSimulator, SimulatorConfig


def test_targeting_lock() -> None:
    """First card overkills enemy A; cards 2–3 must lock onto B.

    Expected lock rule (documented):
    - Chain starts with focus = enemy A
    - Card 1 kills A (possibly overkill on remaining hits of card 1)
    - remaining ST cards retarget to next living (B) and stay locked
    - Cards 2 and 3 deal damage to B, not A
    """
    svt = load_servant(
        355,
        level_config={
            "use_max": True,
            "skill_levels": [10, 10, 10],
            "atk": 50_000,
        },
        slot=0,
    )
    a = EnemyActor(
        actor_id="A",
        name="DummyA",
        slot=0,
        hp=100.0,
        max_hp=100.0,
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    b = EnemyActor(
        actor_id="B",
        name="DummyB",
        slot=1,
        # High enough that cards 2–3 both land while B still lives after card 2
        hp=200_000.0,
        max_hp=200_000.0,
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    party = PartyState(slots=[svt, None, None, None, None, None])
    const = CombatConstants.from_data()
    cards = [
        AttackCard(servant_slot=0, color="buster", is_np=False, servant_id=svt.actor_id),
        AttackCard(servant_slot=0, color="buster", is_np=False, servant_id=svt.actor_id),
        AttackCard(servant_slot=0, color="buster", is_np=False, servant_id=svt.actor_id),
    ]
    focus = FocusTarget(enemy_id="A", enemy_slot=0, prefer_lowest_hp=True)
    result = resolve_attack_sequence(
        party,
        [a, b],
        cards,
        focus=focus,
        const=const,
        random_mod=1.0,
        star_mode="expected",
        rng=random.Random(1),
        crit_map={0: False},
        pre_clear_stars=True,
    )

    assert not a.is_alive, "enemy A should be dead after chain"
    assert len(result.cards) >= 3, f"need >=3 card results, got {len(result.cards)}"
    # Card 1 targets A
    assert any("DummyA" in t or t == "DummyA" for t in result.cards[0].targets) or (
        "A" in str(result.cards[0].targets)
    ), f"card1 should hit A, got {result.cards[0].targets}"
    # Cards 2+ should target B
    for i, hr in enumerate(result.cards[1:3], start=2):
        assert any("DummyB" in t or t == "DummyB" for t in hr.targets), (
            f"card{i} should follow lock onto B after A death, got {hr.targets}; "
            f"log={result.log}"
        )
        assert hr.total_damage > 0, f"card{i} should deal damage to B"
    assert b.hp < b.max_hp, "enemy B should have taken damage"
    print(
        f"OK targeting lock: A dead, B hp={b.hp:.0f}/{b.max_hp:.0f}, "
        f"targets={[c.targets for c in result.cards[:3]]}"
    )


def test_enemy_damage_path() -> None:
    """Enemy damage enabled should not crash."""
    svt = load_servant(355, level_config={"use_max": True, "skill_levels": [10, 10, 10]})
    enemy = EnemyActor(
        actor_id="e0",
        name="Charger",
        slot=0,
        hp=50_000.0,
        max_hp=50_000.0,
        atk=5000.0,
        class_name="saber",
        attribute="man",
        charge=2,
        charge_turn=3,
    )
    party = PartyState(slots=[svt, None, None, None, None, None])
    eng = BattleEngine(
        party,
        [[enemy]],
        config=EngineConfig(
            seed=7,
            max_turns=3,
            max_turns_per_wave=3,
            enable_enemy_damage=True,
            auto_skills=True,
            damage_random=1.0,
        ),
    )
    result = eng.run()
    assert result.turns >= 1
    print(f"OK enemy damage path: {result.summary()}")


def test_focus_stays_on_living_A() -> None:
    """3 cards same servant; A high HP → all hit A, B never damaged."""
    svt = load_servant(
        355,
        level_config={
            "use_max": True,
            "skill_levels": [10, 10, 10],
            "atk": 10_000,
        },
        slot=0,
    )
    a = EnemyActor(
        actor_id="A",
        name="DummyA",
        slot=0,
        hp=500_000.0,
        max_hp=500_000.0,
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    b = EnemyActor(
        actor_id="B",
        name="DummyB",
        slot=1,
        hp=50_000.0,
        max_hp=50_000.0,
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    b_hp_before = b.hp
    party = PartyState(slots=[svt, None, None, None, None, None])
    const = CombatConstants.from_data()
    cards = [
        AttackCard(servant_slot=0, color="buster", is_np=False, servant_id=svt.actor_id),
        AttackCard(servant_slot=0, color="arts", is_np=False, servant_id=svt.actor_id),
        AttackCard(servant_slot=0, color="quick", is_np=False, servant_id=svt.actor_id),
    ]
    focus = FocusTarget(enemy_id="A", enemy_slot=0, prefer_lowest_hp=False)
    result = resolve_attack_sequence(
        party,
        [a, b],
        cards,
        focus=focus,
        const=const,
        random_mod=1.0,
        star_mode="expected",
        rng=random.Random(2),
        crit_map={0: False},
        pre_clear_stars=True,
    )
    assert a.is_alive, "A should still be alive (high HP)"
    assert a.hp < a.max_hp, "A should have taken damage"
    assert b.hp == b_hp_before, f"B must not be hit, hp {b.hp} vs {b_hp_before}"
    assert len(result.cards) >= 3
    for i, hr in enumerate(result.cards[:3], start=1):
        assert any("DummyA" in t or t == "DummyA" for t in hr.targets), (
            f"card{i} should stay on A, got {hr.targets}"
        )
        assert hr.total_damage > 0, f"card{i} should deal damage to A"
    print(
        f"OK focus stays on living A: A hp={a.hp:.0f}/{a.max_hp:.0f}, "
        f"B untouched={b.hp:.0f}, targets={[c.targets for c in result.cards[:3]]}"
    )


def test_multi_bar() -> None:
    """Enemy with 2 bars of 1000; damage 1500 → bar break, still alive."""
    enemy = EnemyActor(
        actor_id="boss",
        name="MultiBar",
        slot=0,
        hp=1000.0,
        max_hp=1000.0,
        hp_bars=[1000.0, 1000.0],
        atk=100.0,
        class_name="saber",
        attribute="man",
    )
    assert enemy.bars_remaining == 2
    dealt = enemy.take_damage(1500.0)
    assert dealt == 1000.0, f"killing hit on bar1 deals current HP only, got {dealt}"
    assert enemy.is_alive, "should survive via second bar"
    assert enemy.hp == 1000.0, f"next bar full HP expected, got {enemy.hp}"
    assert enemy.max_hp == 1000.0
    assert len(enemy.hp_bars) == 1, f"one bar left, got {enemy.hp_bars}"
    assert any("break" in m for m in enemy.event_log), f"expected break log: {enemy.event_log}"
    # Finish second bar
    dealt2 = enemy.take_damage(1000.0)
    assert dealt2 == 1000.0
    assert not enemy.is_alive
    assert enemy.bars_remaining == 0
    print(
        f"OK multi-bar: first hit dealt={dealt:.0f} broke to {enemy.max_hp:.0f}, "
        f"second hit killed"
    )


def main() -> int:
    import core.battle.sim as sim_pkg

    assert hasattr(sim_pkg, "BattleEngine")
    print("OK import core.battle.sim")

    svt = load_servant(355, level_config={"use_max": True, "skill_levels": [10, 10, 10]})
    deck = build_deck_from_frontline([svt, None, None])
    assert len(deck) == 5, f"solo deck should be 5 cards, got {len(deck)}"
    print(f"OK deck solo: {len(deck)} cards colors={[c.color for c in deck]}")

    test_targeting_lock()
    test_focus_stays_on_living_A()
    test_multi_bar()
    test_enemy_damage_path()

    quest_path = _ROOT / "data" / "quests" / "1000501_p1.json"
    if not quest_path.is_file():
        print(f"SKIP battle: missing {quest_path}")
        print("OK (partial smoke)")
        return 0

    quest = load_quest(1000501, 1)
    assert quest.get("stages"), "quest has no stages"

    team_yaml = _ROOT / "config" / "teams" / "example_e5_ibuki.yaml"
    if team_yaml.is_file():
        cfg = load_team_config(team_yaml)
    else:
        cfg = build_config_from_cli(
            quest_id=1000501,
            phase=1,
            servant_collections=[355],
            seed=42,
            max_turns=30,
            ignore_enemy_damage=False,
            runs=1,
        )

    assert cfg.party is not None
    sim = BattleSimulator.from_quest_and_team(
        cfg.quest_id,
        cfg.phase,
        cfg.party,
        config=SimulatorConfig(
            max_turns=cfg.max_turns,
            ignore_enemy_damage=cfg.ignore_enemy_damage,
            enable_enemy_damage=getattr(
                cfg, "enable_enemy_damage", not cfg.ignore_enemy_damage
            ),
            seed=cfg.seed,
        ),
    )
    result = sim.run()
    print(result.summary())
    print(result.plan_summary(max_lines=20))
    assert result.turns >= 1
    assert isinstance(result.log, list) and len(result.log) > 0
    print("OK simulator smoke (quest 1000501)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
