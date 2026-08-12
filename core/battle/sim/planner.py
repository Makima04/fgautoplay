"""Greedy turn planner with focus-fixed combo evaluation."""

from __future__ import annotations

import copy
import itertools
from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.formulas import CombatConstants, DamageInput, calc_damage
from core.battle.sim.deck import CommandCard
from core.battle.sim.party import EnemyActor, PartyState, ServantActor
from core.battle.sim.stars import crit_rate_for_servant, distribute_stars
from core.battle.sim.targeting import (
    FocusTarget,
    TargetLock,
    ensure_focus,
    pick_default_target,
    resolve_aoe_targets,
    resolve_st_target,
)


def _svt_collection(svt: Any) -> int | None:
    c = getattr(svt, "collection", None)
    if c is not None:
        try:
            return int(c)
        except (TypeError, ValueError):
            pass
    raw = getattr(svt, "raw", None)
    if isinstance(raw, dict):
        for k in ("collectionNo", "collection_no", "collection"):
            if raw.get(k) is not None:
                try:
                    return int(raw[k])
                except (TypeError, ValueError):
                    continue
    return None


def _axis_skill_mult(svt: Any) -> float:
    """Ibuki / 助战 Berserker 的有用 buff·NP·色卡略抬权。"""
    col = _svt_collection(svt)
    cls = str(getattr(svt, "class_name", "") or "").lower()
    if col == 355 or (bool(getattr(svt, "is_support", False)) and cls == "berserker"):
        return 1.4
    return 1.0


@dataclass
class SkillAction:
    servant_slot: int  # -1 when kind == "mc"
    skill_index: int
    target_slot: int | None = None
    reason: str = ""
    kind: str = "servant"  # "servant" | "mc"


@dataclass
class CardAction:
    card: CommandCard
    is_np: bool = False
    hand_index: int = -1


@dataclass
class TurnPlan:
    skills: list[SkillAction] = field(default_factory=list)
    cards: list[CardAction] = field(default_factory=list)
    score: float = 0.0
    notes: list[str] = field(default_factory=list)
    focus_enemy_id: str | None = None


class GreedyPlanner:
    """Skill heuristics + P(5,3) card scoring with fixed focus per combo."""

    def __init__(
        self,
        const: CombatConstants | None = None,
        *,
        prefer_np: bool = True,
        kill_bonus: float = 50_000.0,
        splash_bonus: float = 5_000.0,
        brave_bonus: float = 5_000.0,
        buster_chain_bonus: float = 3_000.0,
        arts_chain_bonus: float = 2_000.0,
        quick_chain_bonus: float = 1_500.0,
        stars_for_full_crit: float = 50.0,
        # 多怪：换从者 / 覆盖启发（占位高 HP 时 kill_bonus 失效仍偏好 202/212）
        multi_switch_bonus: float = 6_000.0,
        overkill_penalty: float = 8_000.0,
        mono_brave_dampen: float = 0.65,
    ) -> None:
        self.const = const or CombatConstants.from_data()
        self.prefer_np = prefer_np
        self.kill_bonus = kill_bonus
        self.splash_bonus = splash_bonus
        self.brave_bonus = brave_bonus
        self.buster_chain_bonus = buster_chain_bonus
        self.arts_chain_bonus = arts_chain_bonus
        self.quick_chain_bonus = quick_chain_bonus
        self.stars_for_full_crit = stars_for_full_crit
        self.multi_switch_bonus = multi_switch_bonus
        self.overkill_penalty = overkill_penalty
        self.mono_brave_dampen = mono_brave_dampen

    def plan_skills(
        self,
        party: PartyState,
        enemies: Sequence[EnemyActor],
        *,
        turn: int = 1,
    ) -> list[SkillAction]:
        """Priority: NP charge if low → ATK buffs → card performance.

        Also considers Mystic Code skills (``kind="mc"``, ``servant_slot=-1``),
        especially NP-charge MCs when frontline gauges are low.
        """
        _ = enemies, turn
        actions: list[SkillAction] = []
        front = party.alive_frontline()
        if not front:
            return actions

        candidates: list[tuple[float, SkillAction]] = []
        for svt in front:
            n_skills = max(len(svt.skills), 3)
            for si in range(min(3, n_skills)):
                if not svt.can_use_skill(si):
                    continue
                effects: list[dict] = []
                if si < len(svt.skills) and svt.skills[si].effects:
                    effects = list(svt.skills[si].effects)
                if not effects:
                    continue
                pr, target = self._score_skill_use(svt, effects, party)
                if pr <= 0:
                    continue
                candidates.append(
                    (
                        pr,
                        SkillAction(
                            servant_slot=svt.slot,
                            skill_index=si,
                            target_slot=target,
                            reason=f"score={pr:.1f}",
                            kind="servant",
                        ),
                    )
                )

        # Mystic Code skills (simple heuristic: NP charge / ATK party buffs)
        mc_skills = getattr(party, "mc_skills", None) or []
        for si, slot in enumerate(mc_skills):
            if not slot.ready():
                continue
            effects = list(slot.effects or [])
            if not effects:
                continue
            # Score against the lowest-NP / highest-ATK frontline as proxy caster
            proxy = min(front, key=lambda s: s.np_gauge)
            pr, target = self._score_skill_use(proxy, effects, party)
            # Prefer MC NP-charge / party ATK slightly when useful
            has_np = any(
                str(e.get("type", "")).lower() in ("np_charge", "np", "charge")
                for e in effects
            )
            if has_np:
                need = any(s.np_gauge < 100 for s in front)
                if not need:
                    pr *= 0.15
                else:
                    pr += 8.0
            if pr <= 0:
                continue
            candidates.append(
                (
                    pr,
                    SkillAction(
                        servant_slot=-1,
                        skill_index=si,
                        target_slot=target,
                        reason=f"mc score={pr:.1f}",
                        kind="mc",
                    ),
                )
            )

        candidates.sort(key=lambda x: -x[0])
        used_slots: set[int] = set()
        used_mc = False
        for _pr, act in candidates:
            if act.kind == "mc":
                if used_mc:
                    continue
                if len(actions) >= 3:
                    break
                actions.append(act)
                used_mc = True
                continue
            if act.servant_slot in used_slots:
                continue
            if len(actions) >= 3:
                break
            actions.append(act)
            used_slots.add(act.servant_slot)
        return actions

    def _score_skill_use(
        self,
        svt: ServantActor,
        effects: list[dict],
        party: PartyState,
    ) -> tuple[float, int | None]:
        score = 0.0
        target: int | None = svt.slot
        has_np_charge = False
        has_atk = False
        has_card = False

        for e in effects:
            t = str(e.get("type", "")).lower()
            val = float(e.get("value", 0))
            tgt = str(e.get("target", "self")).lower()
            if t in ("np_charge", "np", "charge"):
                has_np_charge = True
                need = max(0.0, 100.0 - svt.np_gauge)
                score += 25.0 + min(need, val) * 0.6
                if tgt == "party":
                    score += 10.0
            elif t in ("atk_mod", "upatk", "atk") or (
                t in ("attack", "attackafterfunction", "damagefunction")
                and abs(val) <= 3.0
            ):
                av = abs(val)
                if t in ("atk_mod", "upatk", "atk") and av > 300.0:
                    score += 8.0
                else:
                    has_atk = True
                    mod = av if av <= 3.0 else av / 100.0
                    score += 18.0 + mod * 45.0
            elif t in ("attack", "attackafterfunction", "damagefunction"):
                # 大数值是伤害函数，不是 ATK buff
                score += 8.0
            elif "card" in t or t in ("buster", "arts", "quick"):
                has_card = True
                score += 14.0 + val * 35.0
            elif t in ("crit_damage", "crit_damage_mod", "crit_dmg"):
                score += 8.0 + val * 20.0
            elif t in ("stars_per_turn", "star_absorb", "star_absorb_mod", "gain_stars", "stars"):
                score += 6.0
            elif t == "skill_charge":
                score += 5.0
            else:
                score += 3.0

            if tgt == "ally":
                best = max(party.alive_frontline(), key=lambda s: s.atk)
                target = best.slot
            elif tgt == "self":
                target = svt.slot
            elif tgt == "party":
                target = None

        if has_np_charge and not has_atk and not has_card and svt.np_gauge >= 100:
            score *= 0.2
        if has_atk or has_card or has_np_charge:
            score *= _axis_skill_mult(svt)
        return score, target

    def choose_focus(
        self,
        enemies: Sequence[EnemyActor],
        *,
        prefer_kill: bool = True,
    ) -> EnemyActor | None:
        alive = [e for e in enemies if e.is_alive]
        if not alive:
            return None
        if prefer_kill:
            return min(alive, key=lambda e: (e.hp, e.slot))
        return pick_default_target(alive)

    def plan_cards(
        self,
        hand: Sequence[CommandCard],
        party: PartyState,
        enemies: Sequence[EnemyActor],
        *,
        stars: float = 0.0,
        allow_np: bool = True,
        focus_enemy_id: str | None = None,
    ) -> TurnPlan:
        alive_enemies = [e for e in enemies if e.is_alive]
        if not alive_enemies or not hand:
            return TurnPlan()

        if focus_enemy_id:
            fixed = next(
                (e for e in alive_enemies if e.actor_id == focus_enemy_id), None
            )
            focus_candidates = [
                fixed if fixed else (self.choose_focus(alive_enemies) or alive_enemies[0])
            ]
        else:
            a = min(alive_enemies, key=lambda e: e.hp)
            b = max(alive_enemies, key=lambda e: e.atk)
            focus_candidates = []
            for e in (a, b):
                if e not in focus_candidates:
                    focus_candidates.append(e)

        dist = distribute_stars(stars, party.alive_frontline())
        crit_rates: dict[int, float] = {}
        for s in party.alive_frontline():
            share = dist.get(s.slot, 0.0)
            crit_rates[s.slot] = crit_rate_for_servant(
                share, s.effective_star_absorb()
            )

        np_options: list[CommandCard] = []
        if allow_np and self.prefer_np:
            for svt in party.alive_frontline():
                if svt.can_use_np():
                    np_options.append(
                        CommandCard(
                            servant_slot=svt.slot,
                            servant_id=svt.actor_id,
                            color=svt.np_card,
                            card_index_in_servant=-1,
                            is_np=True,
                        )
                    )

        best: TurnPlan = TurnPlan(score=float("-inf"))
        n = len(hand)
        indices = list(range(n))

        for focus in focus_candidates:
            for pick in itertools.permutations(indices, min(3, n)):
                cards = [hand[i] for i in pick]
                plan = self._evaluate_sequence(
                    cards, list(pick), party, alive_enemies, crit_rates, focus=focus
                )
                if plan.score > best.score:
                    best = plan

            if np_options and n >= 2:
                for np_card in np_options:
                    for two in itertools.permutations(indices, 2):
                        for np_pos in range(3):
                            ordered: list[CommandCard] = []
                            hand_idx: list[int] = []
                            hi = 0
                            for pos in range(3):
                                if pos == np_pos:
                                    ordered.append(np_card)
                                    hand_idx.append(-1)
                                else:
                                    if hi >= 2:
                                        break
                                    ordered.append(hand[two[hi]])
                                    hand_idx.append(two[hi])
                                    hi += 1
                            if len(ordered) < 3:
                                continue
                            plan = self._evaluate_sequence(
                                ordered,
                                hand_idx,
                                party,
                                alive_enemies,
                                crit_rates,
                                focus=focus,
                            )
                            if plan.score > best.score:
                                best = plan

        if best.score == float("-inf"):
            cards = list(hand[:3])
            actions = [
                CardAction(card=c, is_np=c.is_np, hand_index=i)
                for i, c in enumerate(cards)
            ]
            foc = self.choose_focus(alive_enemies)
            return TurnPlan(
                cards=actions,
                score=0.0,
                notes=["fallback first 3"],
                focus_enemy_id=foc.actor_id if foc else None,
            )
        return best

    def _evaluate_sequence(
        self,
        cards: Sequence[CommandCard],
        hand_indices: Sequence[int],
        party: PartyState,
        enemies: Sequence[EnemyActor],
        crit_rates: dict[int, float],
        *,
        focus: EnemyActor,
    ) -> TurnPlan:
        """Score a 3-card sequence under the same ST targeting as combat.

        与 ``combat.resolve_attack_sequence`` 共用 ``resolve_st_target``：
        同从者连卡共锁一只怪，斩杀后 **不换目标**（overkill）；换从者才在
        存活敌人中重选。AoE 宝具清 ST 锁并对全体存活结算。
        """
        if not cards:
            return TurnPlan(score=float("-inf"))

        first_color = cards[0].color
        colors = [c.color for c in cards if not c.is_np]
        slots = [c.servant_slot for c in cards]
        n_alive_start = sum(1 for e in enemies if e.is_alive)
        n_unique_servants = len(set(slots))
        hp_placeholder = any(
            bool(getattr(e, "hp_is_placeholder", False)) for e in enemies if e.is_alive
        )
        is_brave = (
            len(slots) == 3
            and len(set(slots)) == 1
            and not any(c.is_np for c in cards)
        )
        buster_chain = len(colors) == 3 and all(c == "buster" for c in colors)
        arts_chain = len(colors) == 3 and all(c == "arts" for c in colors)
        quick_chain = len(colors) == 3 and all(c == "quick" for c in colors)

        # Shadow copies so HP mutations during scoring never touch caller state.
        sim_enemies: list[EnemyActor] = [copy.copy(e) for e in enemies]
        for e in sim_enemies:
            e.hp = float(e.hp)
            e.hp_bars = list(getattr(e, "hp_bars", None) or [])
            e.hp_is_placeholder = bool(getattr(e, "hp_is_placeholder", False))

        focus_ft = FocusTarget(
            enemy_slot=focus.slot,
            enemy_id=focus.actor_id,
            prefer_lowest_hp=True,
        )
        focus_ft = ensure_focus(sim_enemies, focus_ft)
        lock = TargetLock()

        total_dmg = 0.0
        score = 0.0
        notes: list[str] = []
        overkill_hits = 0

        for pos, card in enumerate(cards, start=1):
            svt = party.get(card.servant_slot)
            if svt is None or not svt.is_alive:
                continue
            is_np = card.is_np
            color = card.color
            is_aoe = is_np and svt.np_is_aoe
            crit_chance = 0.0 if is_np else float(crit_rates.get(svt.slot, 0.0))

            if is_aoe:
                aoe_targets = list(resolve_aoe_targets(sim_enemies))
                for e in aoe_targets:
                    dmg = self._est_dmg(
                        svt,
                        e,
                        color=color,
                        position=pos,
                        first_card=first_color,
                        is_np=True,
                        is_critical=False,
                        buster_chain=False,
                        is_brave_extra=False,
                    )
                    total_dmg += dmg
                    score += dmg
                    if dmg >= e.hp > 0:
                        if not getattr(e, "hp_is_placeholder", False):
                            score += self.kill_bonus
                        notes.append(f"aoe_kill@{pos}:{e.actor_id}")
                    e.hp = max(0.0, e.hp - dmg)
                # 群攻：多目标覆盖大分（占位高 HP 时 kill 难触发，靠 splash 抬分）
                n_splash = max(1, len(aoe_targets))
                score += self.splash_bonus * n_splash
                if n_alive_start >= 2:
                    score += self.splash_bonus * (n_alive_start - 1)
                    notes.append(f"aoe_multi:{n_alive_start}")
                if not any(e.is_alive for e in sim_enemies):
                    score += self.splash_bonus * 2
                    notes.append("aoe_clear")
                # Match combat: AoE clears ST lock; rebind focus if needed.
                lock = TargetLock()
                focus_ft = ensure_focus(sim_enemies, focus_ft)
                continue

            target, lock = resolve_st_target(
                sim_enemies, focus_ft, card.servant_slot, lock
            )
            if target is None:
                break

            dmg_n = self._est_dmg(
                svt,
                target,
                color=color,
                position=pos,
                first_card=first_color,
                is_np=is_np,
                is_critical=False,
                buster_chain=buster_chain,
                is_brave_extra=False,
            )
            if is_np:
                dmg = dmg_n
            else:
                dmg_c = self._est_dmg(
                    svt,
                    target,
                    color=color,
                    position=pos,
                    first_card=first_color,
                    is_np=False,
                    is_critical=True,
                    buster_chain=buster_chain,
                    is_brave_extra=False,
                )
                dmg = dmg_n * (1.0 - crit_chance) + dmg_c * crit_chance

            notes.append(f"tgt@{pos}:{target.actor_id}")
            if target.hp > 0 and dmg >= target.hp:
                total_dmg += dmg
                score += dmg
                if not getattr(target, "hp_is_placeholder", False):
                    score += self.kill_bonus
                notes.append(f"kill@{pos}:{target.actor_id}")
                target.hp = 0.0
                # 同从者后续卡仍锁此尸体 overkill；换从者时 ensure_focus 选下一存活
                focus_ft = ensure_focus(sim_enemies, focus_ft)
            elif target.hp > 0:
                total_dmg += dmg
                score += dmg
                target.hp = max(0.0, target.hp - dmg)
            else:
                # already dead — overkill：多怪场不计伤害分（避免 122/222 靠空挥分压过 212）
                overkill_hits += 1
                notes.append(f"overkill@{pos}:{target.actor_id}")
                if n_alive_start < 2:
                    # 单怪 overkill 仍计部分伤害（无换目标价值）
                    total_dmg += dmg
                    score += dmg * 0.25

        if is_brave:
            svt = party.get(cards[0].servant_slot)
            if svt and svt.is_alive and any(e.is_alive for e in sim_enemies):
                extra_tgt, lock = resolve_st_target(
                    sim_enemies, focus_ft, cards[0].servant_slot, lock
                )
                if extra_tgt is not None:
                    extra_dmg = self._est_dmg(
                        svt,
                        extra_tgt,
                        color="extra",
                        position=4,
                        first_card=first_color,
                        is_np=False,
                        is_critical=False,
                        buster_chain=False,
                        is_brave_extra=True,
                    )
                    score += extra_dmg + self.brave_bonus
                    total_dmg += extra_dmg
                    notes.append(f"extra_tgt:{extra_tgt.actor_id}")
                    if extra_tgt.hp > 0 and extra_dmg >= extra_tgt.hp:
                        if not getattr(extra_tgt, "hp_is_placeholder", False):
                            score += self.kill_bonus
                        notes.append(f"kill@extra:{extra_tgt.actor_id}")
                        extra_tgt.hp = 0.0
                    elif extra_tgt.hp > 0:
                        extra_tgt.hp = max(0.0, extra_tgt.hp - extra_dmg)
                    else:
                        overkill_hits += 1
            if party.alive_frontline():
                main = max(party.alive_frontline(), key=lambda s: s.atk)
                if cards[0].servant_slot == main.slot:
                    score += self.brave_bonus * 0.5

        if buster_chain:
            score += self.buster_chain_bonus
        if arts_chain:
            score += self.arts_chain_bonus
        if quick_chain:
            score += self.quick_chain_bonus
        if any(c.is_np for c in cards):
            score += 1_500.0
            if not any(e.is_alive for e in sim_enemies):
                score += 10_000.0

        # ---- 多怪：偏好换从者（202/212），惩罚同从者 overkill / 空 brave ----
        n_alive_end = sum(1 for e in sim_enemies if e.is_alive)
        kills = max(0, n_alive_start - n_alive_end)
        if n_alive_start >= 2:
            if n_unique_servants >= 2:
                # 每多 1 个不同从者 +switch（212 两从者、202 两从者同权；三从者更高）
                switch_gain = self.multi_switch_bonus * (n_unique_servants - 1)
                score += switch_gain
                notes.append(f"switch_bonus:{n_unique_servants}")
            if overkill_hits > 0:
                pen = self.overkill_penalty * overkill_hits
                score -= pen
                notes.append(f"overkill_pen:{overkill_hits}")
            if is_brave and kills <= 1:
                # 多怪场 brave 只杀 0～1 只时降权，避免 222 永远压过 212
                damp = self.brave_bonus * self.mono_brave_dampen
                score -= damp
                notes.append("brave_dampen_multi")
            if n_unique_servants == 1 and not any(c.is_np for c in cards):
                # 纯同从者三连在多怪时轻度扣分（仍保留 ST 锁语义）
                score -= self.multi_switch_bonus * 0.35
                notes.append("mono_multi_pen")
            # 占位 HP：斩杀不可信，按覆盖从者数给分，保证 202/212 > 222
            if hp_placeholder:
                score += 25_000.0 * max(0, n_unique_servants - 1)
                if n_unique_servants == 1:
                    score -= 25_000.0
                notes.append(f"placeholder_cover:{n_unique_servants}")
                if n_unique_servants >= 2:
                    score += self.multi_switch_bonus * 0.5
                    notes.append("placeholder_switch")

        actions = [
            CardAction(card=c, is_np=c.is_np, hand_index=hand_indices[i])
            for i, c in enumerate(cards)
        ]
        return TurnPlan(
            cards=actions,
            score=score,
            notes=notes + [f"dmg≈{total_dmg:.0f}", f"focus={focus.actor_id}", f"kills={kills}"],
            focus_enemy_id=focus.actor_id,
        )

    def _est_dmg(
        self,
        svt: ServantActor,
        enemy: EnemyActor,
        *,
        color: str,
        position: int,
        first_card: str,
        is_np: bool,
        is_critical: bool,
        buster_chain: bool,
        is_brave_extra: bool,
    ) -> float:
        mods = svt.buffs.damage_mods(color)
        inp = DamageInput(
            servant_atk=svt.atk,
            np_multiplier=svt.np_multiplier if is_np else 1.0,
            card=color,  # type: ignore[arg-type]
            card_position=min(3, max(1, position)),
            first_card=first_card,  # type: ignore[arg-type]
            attacker_class=svt.class_name,
            defender_class=enemy.class_name,
            attacker_attribute=svt.attribute,
            defender_attribute=enemy.attribute,
            is_critical=is_critical,
            is_np=is_np,
            is_brave_extra=is_brave_extra,
            card_mod=mods.card_mod,
            atk_mod=mods.atk_mod,
            def_mod=mods.def_mod,
            power_mod=mods.power_mod,
            crit_damage_mod=mods.crit_damage_mod,
            np_damage_mod=mods.np_damage_mod,
            buster_chain=buster_chain,
            random_mod=1.0,
        )
        return calc_damage(inp, self.const).damage

    def plan_turn(
        self,
        party: PartyState,
        hand: Sequence[CommandCard],
        enemies: Sequence[EnemyActor],
        *,
        stars: float = 0.0,
        turn: int = 1,
        auto_skills: bool = True,
    ) -> TurnPlan:
        skills = self.plan_skills(party, enemies, turn=turn) if auto_skills else []
        cards_plan = self.plan_cards(hand, party, enemies, stars=stars)
        return TurnPlan(
            skills=skills,
            cards=cards_plan.cards,
            score=cards_plan.score,
            notes=cards_plan.notes,
            focus_enemy_id=cards_plan.focus_enemy_id,
        )


__all__ = ["CardAction", "GreedyPlanner", "SkillAction", "TurnPlan"]
