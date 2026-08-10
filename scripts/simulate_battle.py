#!/usr/bin/env python3
"""离线战斗模拟 CLI。

用法::

    python scripts/simulate_battle.py --team config/teams/example_e5_ibuki.yaml
    python scripts/simulate_battle.py --quest 1000501 --phase 1 --servants 355 --seed 42
    python scripts/simulate_battle.py --quest 1000501 --phase 1 --servants 355 --runs 20
    python scripts/simulate_battle.py --team ... --no-enemy-damage
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.battle.sim.loader import (
    BattleConfig,
    build_config_from_cli,
    load_quest,
    load_team_config,
    load_team_from_dict,
)
from core.battle.simulator import BattleSimulator, SimulatorConfig


def _parse_servants(raw: str | None) -> list[int]:
    if not raw:
        return []
    parts = [p.strip() for p in raw.replace(",", " ").split() if p.strip()]
    return [int(p) for p in parts]


def _run_once(cfg: BattleConfig, seed: int) -> object:
    sim_cfg = SimulatorConfig(
        max_turns=int(cfg.max_turns),
        ignore_enemy_damage=bool(cfg.ignore_enemy_damage),
        enable_enemy_damage=bool(getattr(cfg, "enable_enemy_damage", not cfg.ignore_enemy_damage)),
        seed=seed,
    )
    # Rebuild party for multi-seed isolation (HP/NP/buffs mutate during run)
    if cfg.team_dict:
        party = load_team_from_dict(cfg.team_dict)
    else:
        party = cfg.party
    if party is None:
        raise RuntimeError("BattleConfig has no party / team_dict")
    sim = BattleSimulator.from_quest_and_team(
        cfg.quest_id,
        cfg.phase,
        party,
        config=sim_cfg,
    )
    return sim.run()


def main() -> int:
    p = argparse.ArgumentParser(
        description=(
            "Offline FGO battle simulator (full sim). "
            "Enemy damage is ON by default; use --no-enemy-damage to ignore."
        )
    )
    p.add_argument("--team", type=str, help="Path to team YAML (config/teams/*.yaml)")
    p.add_argument("--quest", type=int, help="Quest id (e.g. 1000501)")
    p.add_argument("--phase", type=int, default=1, help="Quest phase (default 1)")
    p.add_argument(
        "--servants",
        type=str,
        help="Collection numbers, e.g. '355' or '355,2,3' (1–3 frontline)",
    )
    p.add_argument("--seed", type=int, default=None, help="RNG seed (default from team or 42)")
    p.add_argument("--runs", type=int, default=None, help="Number of runs (multi-seed)")
    p.add_argument("--max-turns", type=int, default=None, help="Turn cap")
    dmg = p.add_mutually_exclusive_group()
    dmg.add_argument(
        "--enemy-damage",
        action="store_true",
        default=None,
        help="Force enable enemy damage (default already ON)",
    )
    dmg.add_argument(
        "--no-enemy-damage",
        "--ignore-enemy-damage",
        action="store_true",
        dest="no_enemy_damage",
        help="Disable enemy damage (ignore enemy phase damage)",
    )
    p.add_argument(
        "--np-level",
        type=int,
        default=1,
        help="NP level for CLI servants (default 1)",
    )
    p.add_argument(
        "--plan-lines",
        type=int,
        default=40,
        help="Max skill+card plan lines to print",
    )
    p.add_argument("-q", "--quiet", action="store_true", help="Less verbose multi-run output")
    args = p.parse_args()

    if args.team:
        cfg = load_team_config(args.team)
        if args.seed is not None:
            cfg.seed = args.seed
        if args.runs is not None:
            cfg.runs = args.runs
        if args.max_turns is not None:
            cfg.max_turns = args.max_turns
        # --phase on CLI overrides team YAML (argparse default is 1; only apply if flag present)
        if "--phase" in sys.argv:
            cfg.phase = int(args.phase)
        if args.no_enemy_damage:
            cfg.ignore_enemy_damage = True
            cfg.enable_enemy_damage = False
        elif args.enemy_damage:
            cfg.ignore_enemy_damage = False
            cfg.enable_enemy_damage = True
    elif args.quest is not None:
        cols = _parse_servants(args.servants)
        if not cols:
            p.error("--servants required when using --quest (e.g. --servants 355)")
        enable = True
        if args.no_enemy_damage:
            enable = False
        elif args.enemy_damage:
            enable = True
        cfg = build_config_from_cli(
            quest_id=args.quest,
            phase=args.phase,
            servant_collections=cols,
            seed=args.seed if args.seed is not None else 42,
            max_turns=args.max_turns if args.max_turns is not None else 30,
            ignore_enemy_damage=not enable,
            enable_enemy_damage=enable,
            runs=args.runs if args.runs is not None else 1,
            np_level=args.np_level,
        )
    else:
        p.error("Provide --team YAML or --quest + --servants")

    try:
        quest = load_quest(cfg.quest_id, cfg.phase)
    except FileNotFoundError as e:
        print(f"ERROR: {e}", file=sys.stderr)
        print(
            "Fetch with: python scripts/fetch_quest_enemies.py "
            f"--quest {cfg.quest_id} --phase {cfg.phase}",
            file=sys.stderr,
        )
        return 1

    runs = max(1, int(cfg.runs))
    party = cfg.party
    party_desc = "empty"
    if party is not None:
        party_desc = ", ".join(
            f"{s.name} ATK={s.atk:.0f} NP×{s.np_multiplier:.2f}"
            for s in party.slots
            if s is not None
        )

    enable = bool(getattr(cfg, "enable_enemy_damage", not cfg.ignore_enemy_damage))
    print("=== Battle Simulator ===")
    print(f"quest: {cfg.quest_id} phase {cfg.phase} ({quest.get('name') or ''})")
    print(f"party: {party_desc}")
    print(
        f"seed={cfg.seed} runs={runs} max_turns={cfg.max_turns} "
        f"enable_enemy_damage={enable} (ignore={cfg.ignore_enemy_damage})"
    )
    print()

    if runs == 1:
        result = _run_once(cfg, int(cfg.seed))
        print(result.summary())
        print()
        print("--- skill + card plan ---")
        print(result.plan_summary(max_lines=args.plan_lines))
        return 0 if result.win else 2

    results = [_run_once(cfg, int(cfg.seed) + i) for i in range(runs)]
    wins = sum(1 for r in results if r.win)
    turns = [r.turns for r in results]
    print(f"wins: {wins}/{len(results)} ({100.0 * wins / len(results):.1f}%)")
    print(
        f"turns: min={min(turns)} avg={sum(turns)/len(turns):.2f} max={max(turns)}"
    )
    if not args.quiet:
        print()
        print("--- per-run ---")
        for r in results:
            print(f"  {r.summary()}")
        print()
        print("--- plan (first run) ---")
        print(results[0].plan_summary(max_lines=args.plan_lines))
    return 0 if wins == len(results) else (0 if wins > 0 else 2)


if __name__ == "__main__":
    raise SystemExit(main())
