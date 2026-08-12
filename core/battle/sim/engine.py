"""Full battle engine: turn loop integrating sim combat / skills / enemy."""

from __future__ import annotations

import random
from dataclasses import dataclass, field
from typing import Any

from core.battle.formulas import CombatConstants
from core.battle.sim.combat import AttackCard, resolve_attack_sequence
from core.battle.sim.deck import CommandDeck
from core.battle.sim.enemy import resolve_enemy_turn
from core.battle.sim.party import EnemyActor, PartyState, ServantActor
from core.battle.sim.planner import CardAction, GreedyPlanner, SkillAction, TurnPlan
from core.battle.sim.skills import cast_skill
from core.battle.sim.stars import allocate_and_roll_crits
from core.battle.sim.state import BattleState
from core.battle.sim.targeting import FocusTarget, pick_default_target

@dataclass
class EngineConfig:
    """Battle engine switches (full-sim defaults)."""

    seed: int | None = 42
    max_turns: int = 100
    max_turns_per_wave: int = 40
    enable_enemy_damage: bool = True  # DEFAULT TRUE for full sim
    damage_random: float | None = 1.0  # None = roll 0.9–1.1 each hit
    auto_skills: bool = True
    use_expected_stars: bool = True
    stars_for_full_crit: float = 50.0  # planner heuristic only
    enemy_rough_damage_factor: float = 0.15  # unused when full enemy resolver used
    star_mode: str = "expected"  # or "rng"


@dataclass
class BattleResult:
    """Simulation outcome."""

    win: bool
    turns: int
    waves_cleared: int
    log: list[str] = field(default_factory=list)
    remaining_enemy_hp: list[float] = field(default_factory=list)
    remaining_party_hp: list[tuple[str, float, float]] = field(default_factory=list)
    party_hp: list[tuple[str, float, float]] = field(default_factory=list)
    enemy_hp: list[float] = field(default_factory=list)
    stars_end: float = 0.0
    max_turns_hit: bool = False
    seed: int | None = None

    def __post_init__(self) -> None:
        if not self.party_hp and self.remaining_party_hp:
            self.party_hp = list(self.remaining_party_hp)
        if not self.enemy_hp and self.remaining_enemy_hp:
            self.enemy_hp = list(self.remaining_enemy_hp)
        if not self.remaining_party_hp and self.party_hp:
            self.remaining_party_hp = list(self.party_hp)
        if not self.remaining_enemy_hp and self.enemy_hp:
            self.remaining_enemy_hp = list(self.enemy_hp)

    def summary(self) -> str:
        status = "WIN" if self.win else ("TIMEOUT" if self.max_turns_hit else "LOSE")
        seed_s = f" seed={self.seed}" if self.seed is not None else ""
        return (
            f"{status} turns={self.turns} waves={self.waves_cleared} "
            f"stars={self.stars_end:.1f}{seed_s}"
        )

    def plan_summary(self, max_lines: int = 40) -> str:
        keys = (
            "skill:",
            "cards:",
            "hand:",
            "atk pos",
            "=== wave",
            "-- turn",
            "focus",
            "enemy ",
        )
        lines = [ln for ln in self.log if any(k in ln for k in keys)]
        if len(lines) > max_lines:
            head = lines[: max_lines - 1]
            head.append(f"... ({len(lines) - max_lines + 1} more plan lines)")
            return "\n".join(head)
        return "\n".join(lines)


class BattleEngine:
    """Multi-wave battle simulation engine."""

    def __init__(
        self,
        party: PartyState | Any,
        waves: list[list[EnemyActor]] | list[list[Any]],
        config: EngineConfig | None = None,
        *,
        planner: GreedyPlanner | None = None,
        const: CombatConstants | None = None,
        quest_meta: dict[str, Any] | None = None,
    ) -> None:
        self.config = config or EngineConfig()
        self.const = const or CombatConstants.from_data()
        if planner is None:
            planner = self._make_default_planner(quest_meta)
        self.planner = planner
        self.quest_meta = quest_meta or {}

        if isinstance(party, PartyState):
            party_state = party
        elif type(party).__name__ == "Party" or hasattr(party, "slots"):
            # legacy Party or duck-type with slots
            try:
                from core.battle.sim.loader import party_from_legacy
                from core.battle.units import Party as LegacyParty

                if isinstance(party, LegacyParty):
                    party_state = party_from_legacy(party)
                elif isinstance(party, PartyState):
                    party_state = party
                else:
                    # duck-type: try party_from_legacy if servants look like combatants
                    party_state = party_from_legacy(party)
            except Exception:
                party_state = party  # type: ignore[assignment]
        else:
            party_state = party  # type: ignore[assignment]

        norm_waves: list[list[EnemyActor]] = []
        for wi, wave in enumerate(waves):
            row: list[EnemyActor] = []
            for ei, e in enumerate(wave):
                if isinstance(e, EnemyActor):
                    row.append(e)
                else:
                    # legacy EnemyCombatant
                    raw = getattr(e, "raw", None) or {
                        "name": getattr(e, "name", f"e{ei}"),
                        "hp": getattr(e, "hp", 1000),
                        "atk": getattr(e, "atk", 0),
                        "className": getattr(e, "class_name", "saber"),
                        "attribute": getattr(e, "attribute", "human"),
                        "chargeTurn": getattr(e, "charge_max", 3),
                    }
                    raw = dict(raw)
                    raw.setdefault("id", f"w{wi}_e{ei}")
                    row.append(EnemyActor.from_quest_enemy(raw, slot=ei))
            norm_waves.append(row)

        rng = random.Random(self.config.seed)
        deck = CommandDeck(
            servants=party_state.frontline_for_deck(),
            seed=self.config.seed,
            rng=rng,
        )
        self.state = BattleState(
            party=party_state,
            waves=norm_waves,
            current_wave_enemies=norm_waves[0] if norm_waves else [],
            deck=deck,
            turn=0,
            log=[],
            rng=rng,
            config=self.config,
            const=self.const,
            focus_enemy_id=None,
            wave_index=0,
        )
        party_state.on_frontline_change = self._on_frontline_change

    @staticmethod
    def _make_default_planner(quest_meta: dict[str, Any] | None) -> GreedyPlanner:
        """有完整关卡数据时启用角色策略规划器，否则回退贪心。"""
        qm = quest_meta or {}
        if not qm.get("stages"):
            return GreedyPlanner()
        from core.battle.sim.quest_profile import build_quest_profile
        from core.battle.sim.strategy import RosterAwarePlanner

        return RosterAwarePlanner(quest=build_quest_profile(qm))

    @classmethod
    def from_quest_and_team(
        cls,
        quest_id: int | str,
        phase: int,
        team: PartyState | Any | dict[str, Any] | str,
        *,
        config: EngineConfig | None = None,
        **kwargs: Any,
    ) -> BattleEngine:
        from core.battle.sim.loader import (
            load_quest,
            load_quest_enemies,
            load_team,
            load_team_from_dict,
            party_from_legacy,
        )

        if isinstance(team, PartyState):
            party: Any = team
        elif isinstance(team, dict):
            party = load_team_from_dict(team)
        elif isinstance(team, str):
            party = load_team(team)
        elif hasattr(team, "slots"):
            try:
                from core.battle.units import Party as LegacyParty

                if isinstance(team, LegacyParty):
                    party = party_from_legacy(team)
                else:
                    party = team
            except Exception:
                party = team
        else:
            party = load_team(team)  # type: ignore[arg-type]
        waves = load_quest_enemies(quest_id, phase)
        meta: dict[str, Any] = {}
        try:
            meta = load_quest(quest_id, phase)
        except FileNotFoundError:
            pass
        return cls(party, waves, config=config, quest_meta=meta, **kwargs)

    def _log(self, msg: str) -> None:
        self.state.append_log(msg)

    def _on_frontline_change(self, party: PartyState) -> None:
        self.state.deck.on_servant_death(party.frontline_for_deck())
        self._log("deck rebuilt after frontline change")

    # ------------------------------------------------------------------- skills
    def apply_skill(self, action: SkillAction) -> None:
        kind = getattr(action, "kind", "servant") or "servant"
        # Mystic Code skills: servant_slot=-1 or kind="mc"
        if kind == "mc" or action.servant_slot < 0:
            from core.battle.sim.skills import cast_mc_skill

            result = cast_mc_skill(
                self.state.party,
                action.skill_index,
                target_slot=action.target_slot,
                enemies=self.state.current_wave_enemies,
                rng=self.state.rng,
            )
            for line in result.log:
                self._log(line)
            if not result.success and result.reason:
                self._log(
                    f"skill skip: MC {result.skill_name} "
                    f"({result.reason})"
                )
            return

        svt = self.state.party.get(action.servant_slot)
        if svt is None:
            return
        result = cast_skill(
            self.state.party,
            svt,
            action.skill_index,
            target_slot=action.target_slot,
            enemies=self.state.current_wave_enemies,
            rng=self.state.rng,
        )
        for line in result.log:
            self._log(line)
        if not result.success and result.reason:
            self._log(
                f"skill skip: {result.servant_name} S{action.skill_index+1} "
                f"({result.reason})"
            )

    # ---------------------------------------------------------------- end turn
    def end_of_turn(self) -> None:
        st = self.state
        # Player buff / CD / per-turn
        for line in st.party.tick_end_player_turn():
            self._log(line)

        if self.config.enable_enemy_damage:
            et = resolve_enemy_turn(
                st.party,
                st.current_wave_enemies,
                const=self.const,
                random_mod=self.config.damage_random,
                rng=st.rng,
                fire_skills=True,
            )
            for line in et.log:
                self._log(line)
        else:
            # Still advance charge for visibility
            for enemy in st.current_wave_enemies:
                if not enemy.is_alive:
                    continue
                if enemy.advance_charge():
                    self._log(f"enemy {enemy.name} NP-bar full (damage ignored)")

        sub_logs = st.party.substitute()
        for line in sub_logs:
            self._log(line)
        if sub_logs:
            st.deck.on_servant_death(st.party.frontline_for_deck())

    def _cards_to_attack(self, actions: list[CardAction]) -> list[AttackCard]:
        out: list[AttackCard] = []
        for a in actions:
            c = a.card
            svt = self.state.party.get(c.servant_slot)
            is_np = bool(a.is_np or c.is_np)
            is_aoe = bool(svt.np_is_aoe) if (svt and is_np) else False
            out.append(
                AttackCard(
                    servant_slot=c.servant_slot,
                    color=c.color if not is_np else (svt.np_card if svt else c.color),
                    is_np=is_np,
                    is_aoe=is_aoe,
                    servant_id=c.servant_id,
                )
            )
        return out

    # -------------------------------------------------------------------- wave
    def run_wave(self, enemies: list[EnemyActor], wave_index: int) -> bool:
        st = self.state
        st.set_wave(wave_index)
        st.current_wave_enemies = enemies
        self._log(f"=== wave {wave_index + 1} enemies={len(enemies)} ===")
        for e in enemies:
            self._log(
                f"  enemy {e.name} id={e.actor_id} hp={e.hp:.0f} class={e.class_name}"
            )

        # 策略规划器每波重建计划（角色画像 + 技能节奏）
        on_wave_start = getattr(self.planner, "on_wave_start", None)
        if on_wave_start is not None:
            on_wave_start(st.party, enemies, wave_index)
            plan_summary = getattr(self.planner, "plan_summary", None)
            if wave_index == 0 and plan_summary is not None:
                for ln in plan_summary().splitlines():
                    self._log(f"  [strategy] {ln}")

        wave_turns = 0
        while (
            any(e.is_alive for e in enemies)
            and st.party.is_party_alive()
            and st.turn < self.config.max_turns
            and wave_turns < self.config.max_turns_per_wave
        ):
            st.turn += 1
            wave_turns += 1
            self._log(
                f"-- turn {st.turn} (wave {wave_index+1}) stars={st.stars:.1f} --"
            )

            # 1) skills
            if self.config.auto_skills:
                for sa in self.planner.plan_skills(st.party, enemies, turn=st.turn):
                    self.apply_skill(sa)

            # 2) deal hand (reshuffles when 3-turn cycle done or draw empty)
            hand = st.deck.deal_hand(5)
            if getattr(st.deck, "last_reshuffle_reason", None) == "cycle":
                self._log("deck reshuffle (3-turn cycle)")
            self._log(
                "hand: " + ", ".join(f"{c.color}[s{c.servant_slot}]" for c in hand)
            )

            # 3) allocate stars → crit (rolled or for planner)
            # Planner uses expected rates; combat will allocate_and_roll itself
            # unless we pass crit_map. Keep pool for combat.
            stars_before_cards = st.stars

            # 4) planner picks cards + focus
            plan: TurnPlan = self.planner.plan_cards(
                hand, st.party, enemies, stars=st.stars
            )
            focus_enemy = None
            if plan.focus_enemy_id:
                focus_enemy = st.enemy_by_id(plan.focus_enemy_id)
            if focus_enemy is None or not focus_enemy.is_alive:
                focus_enemy = self.planner.choose_focus(enemies) or pick_default_target(
                    enemies
                )
            st.focus_enemy_id = focus_enemy.actor_id if focus_enemy else None
            focus = FocusTarget(
                enemy_slot=focus_enemy.slot if focus_enemy else None,
                enemy_id=focus_enemy.actor_id if focus_enemy else None,
                prefer_lowest_hp=True,
            )
            self._log(
                "cards: "
                + ", ".join(
                    ("NP" if a.is_np or a.card.is_np else a.card.color)
                    + f"[s{a.card.servant_slot}]"
                    for a in plan.cards
                )
                + f" score={plan.score:.0f} focus={st.focus_enemy_id}"
            )

            # 5) combat chain (stars → crit rates inside resolve_attack_sequence)
            attack_cards = self._cards_to_attack(plan.cards)
            star_mode = (
                "expected" if self.config.use_expected_stars else self.config.star_mode
            )
            # Crit: if use_expected_stars, force deterministic high-rate as expected blend
            # via allocate_and_roll; for expected damage path set force via crit_map from rates
            if self.config.use_expected_stars:
                # Roll once with RNG but keep damage_random=1.0 for expected dmg
                crit_map = allocate_and_roll_crits(
                    stars_before_cards,
                    st.party.alive_frontline(),
                    rng=st.rng,
                    clear_pool=True,
                    party=st.party,
                )
            else:
                crit_map = allocate_and_roll_crits(
                    stars_before_cards,
                    st.party.alive_frontline(),
                    rng=st.rng,
                    clear_pool=True,
                    party=st.party,
                )

            seq = resolve_attack_sequence(
                st.party,
                enemies,
                attack_cards,
                focus=focus,
                const=self.const,
                random_mod=self.config.damage_random,
                star_mode=star_mode,
                rng=st.rng,
                crit_map=crit_map,
                pre_clear_stars=False,  # already cleared in allocate
            )
            for line in seq.log:
                self._log(line)
            st.focus_enemy_id = (
                focus.enemy_id if focus else st.focus_enemy_id
            )

            # 6) stars already partially regenerated during hits; no extra retain
            # (combat adds generated stars to party pool)

            # 6b) used + unused hand → discard (cycle counter advanced in deal_hand)
            st.deck.end_turn_discard(hand, [a.card for a in plan.cards])

            # 7–10) buff ticks, enemy phase, sub, deck rebuild on death
            self.end_of_turn()

        cleared = not any(e.is_alive for e in enemies)
        if cleared:
            self._log(f"wave {wave_index + 1} cleared")
        return st.party.is_party_alive()

    def run(self) -> BattleResult:
        st = self.state
        self._log(
            "battle start party="
            + ", ".join(
                f"{s.name}@{s.atk:.0f}" if s else "empty" for s in st.party.slots
            )
        )
        waves_cleared = 0
        last_enemies: list[EnemyActor] = []

        for wi, enemies in enumerate(st.waves):
            last_enemies = enemies
            if not st.party.is_party_alive():
                break
            if st.turn >= self.config.max_turns:
                break
            ok = self.run_wave(enemies, wi)
            if not any(e.is_alive for e in enemies):
                waves_cleared += 1
            if not ok:
                break

        win = waves_cleared >= len(st.waves) and st.party.is_party_alive()
        max_hit = st.turn >= self.config.max_turns and not win
        party_hp = [
            (s.name, s.hp, s.max_hp) if s else ("empty", 0.0, 0.0)
            for s in st.party.slots
        ]
        enemy_hp = [e.hp for e in last_enemies]

        result = BattleResult(
            win=win,
            turns=st.turn,
            waves_cleared=waves_cleared,
            log=list(st.log),
            remaining_enemy_hp=enemy_hp,
            remaining_party_hp=party_hp,
            party_hp=party_hp,
            enemy_hp=enemy_hp,
            stars_end=st.stars,
            max_turns_hit=max_hit,
            seed=self.config.seed,
        )
        self._log(result.summary())
        result.log = list(st.log)
        return result


__all__ = ["BattleEngine", "BattleResult", "EngineConfig"]
