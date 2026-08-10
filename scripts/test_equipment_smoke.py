#!/usr/bin/env python3
"""Smoke tests for Craft Essence + Mystic Code equipment support."""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.battle.sim.equipment import apply_ce_on_enter, load_ce, load_mc, attach_mystic_code
from core.battle.sim.loader import load_servant, load_team, load_team_config
from core.battle.sim.party import PartyState
from core.battle.sim.planner import SkillAction
from core.battle.sim.skills import cast_mc_skill
from core.battle.sim.engine import BattleEngine, EngineConfig


def test_ce_starting_np_and_atk() -> None:
    ce_path = _ROOT / "data" / "ce" / "40_kaleidoscope.json"
    if not ce_path.is_file():
        # fallback Atlas collection file
        alts = list((_ROOT / "data" / "ce").glob("*kaleidoscope*.json"))
        assert alts, "missing Kaleidoscope CE data"
        ce_path = alts[0]

    base = load_servant(355, level_config={"use_max": True, "skill_levels": [10, 10, 10]})
    base_atk = base.atk
    base_np = base.np_gauge

    ce = load_ce(ce_path, mlb=True, level=100)
    logs = apply_ce_on_enter(base, ce)
    assert base.ce is not None
    assert base.ce_atk == ce.atk
    assert base.atk == base_atk + ce.atk, f"atk {base.atk} != {base_atk}+{ce.atk}"
    assert ce.atk >= 1900, f"expected ~2000 atk, got {ce.atk}"
    assert base.np_gauge >= 100.0 - 1e-6, f"MLB Kaleido should start at 100 NP, got {base.np_gauge}"
    assert base.np_gauge > base_np
    print(
        f"OK CE MLB: atk {base_atk:.0f}+{ce.atk:.0f}={base.atk:.0f}, "
        f"np={base.np_gauge:.0f} logs={len(logs)}"
    )

    base2 = load_servant(355, level_config={"use_max": True, "skill_levels": [10, 10, 10]})
    ce2 = load_ce(ce_path, mlb=False, level=100)
    apply_ce_on_enter(base2, ce2)
    assert abs(base2.np_gauge - 80.0) < 1e-6 or base2.np_gauge >= 80.0
    print(f"OK CE non-MLB starting NP={base2.np_gauge:.0f}")


def test_mc_skill_cast() -> None:
    mc_path = _ROOT / "data" / "mystic_codes" / "20_chaldea_combat_uniform.json"
    if not mc_path.is_file():
        alts = list((_ROOT / "data" / "mystic_codes").glob("20_*.json"))
        assert alts, "missing MC 20 data"
        mc_path = alts[0]

    svt = load_servant(355, level_config={"use_max": True, "skill_levels": [10, 10, 10]})
    party = PartyState(slots=[svt, None, None, None, None, None])
    mc = load_mc(mc_path, skill_level=10)
    attach_mystic_code(party, mc)
    assert party.mystic_code is not None
    assert len(party.mc_skills) >= 1

    atk_before = svt.buffs.damage_mods("buster").atk_mod
    result = cast_mc_skill(party, 0)  # Buff All Allies
    assert result.success, f"MC cast failed: {result.reason} {result.log}"
    atk_after = svt.buffs.damage_mods("buster").atk_mod
    assert atk_after > atk_before, f"expected ATK buff, {atk_before} -> {atk_after}"
    assert not party.mc_skills[0].ready(), "MC skill should be on CD"
    print(
        f"OK MC cast: {result.skill_name} atk_mod {atk_before:.2f}->{atk_after:.2f} "
        f"cd={party.mc_skills[0].cd_left}"
    )

    # end-turn ticks MC cd
    party.tick_end_player_turn()
    assert party.mc_skills[0].cd_left == party.mc_skills[0].cd_max - 1
    print(f"OK MC CD tick: cd_left={party.mc_skills[0].cd_left}")


def test_team_yaml_ce_mc() -> None:
    team = _ROOT / "config" / "teams" / "example_e5_ibuki_ce.yaml"
    if not team.is_file():
        print("SKIP team yaml (missing example_e5_ibuki_ce.yaml)")
        return
    party = load_team(team)
    svt = party.get(0)
    assert svt is not None
    assert svt.ce is not None, "expected CE equipped"
    assert svt.np_gauge >= 100.0 - 1e-6
    assert party.mystic_code is not None
    assert len(party.mc_skills) == 3
    print(
        f"OK team yaml: CE={svt.ce.name} np={svt.np_gauge:.0f} "
        f"MC={party.mystic_code.name} atk={svt.atk:.0f}"
    )


def test_engine_mc_action_no_crash() -> None:
    svt = load_servant(355, level_config={"use_max": True, "skill_levels": [10, 10, 10]})
    party = PartyState(slots=[svt, None, None, None, None, None])
    ce = load_ce(40, mlb=True)
    apply_ce_on_enter(svt, ce)
    mc = load_mc(20)
    attach_mystic_code(party, mc)

    from core.battle.sim.party import EnemyActor

    enemy = EnemyActor(
        actor_id="e0",
        name="Dummy",
        slot=0,
        hp=50_000,
        max_hp=50_000,
        atk=1000,
        class_name="saber",
        attribute="man",
    )
    eng = BattleEngine(
        party,
        [[enemy]],
        config=EngineConfig(
            seed=1,
            max_turns=2,
            max_turns_per_wave=2,
            enable_enemy_damage=False,
            auto_skills=False,
            damage_random=1.0,
        ),
    )
    # manual MC skill
    eng.apply_skill(SkillAction(servant_slot=-1, skill_index=0, kind="mc"))
    result = eng.run()
    assert result.turns >= 1
    print(f"OK engine MC action: {result.summary()}")


def test_quest_still_clears() -> None:
    """Baseline team without CE should still run quest 1000501."""
    team = _ROOT / "config" / "teams" / "example_e5_ibuki.yaml"
    quest = _ROOT / "data" / "quests" / "1000501_p1.json"
    if not team.is_file() or not quest.is_file():
        print("SKIP quest clear check (missing data)")
        return
    cfg = load_team_config(team)
    eng = BattleEngine.from_quest_and_team(
        cfg.quest_id,
        cfg.phase,
        cfg.party,
        config=EngineConfig(
            seed=cfg.seed,
            max_turns=cfg.max_turns,
            enable_enemy_damage=cfg.enable_enemy_damage,
            auto_skills=True,
            damage_random=1.0,
        ),
    )
    result = eng.run()
    print(f"OK baseline quest: {result.summary()} win={result.win}")
    assert result.turns >= 1


def main() -> int:
    test_ce_starting_np_and_atk()
    test_mc_skill_cast()
    test_team_yaml_ce_mc()
    test_engine_mc_action_no_crash()
    test_quest_still_clears()
    print("OK equipment smoke")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
