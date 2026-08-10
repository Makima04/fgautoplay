"""贪心战斗规划器 / Greedy planner for MVP battle sim.

- 技能：CD 好且有用则放（NP 充能优先于低 NP；ATK/卡性能在出牌前）
- 指令卡：枚举 P(5,3)=60，用 ``calc_damage`` 估算 + Brave/色链加分；优先斩杀
- 宝具：NP>=100 且估算伤害高时插入（替换一张手牌位置）
"""

from __future__ import annotations

import itertools
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Sequence

from core.battle.deck import CommandCard
from core.battle.formulas import (
    CombatConstants,
    DamageInput,
    calc_damage,
)
from core.battle.skills_presets import SkillEffectDict

if TYPE_CHECKING:
    from core.battle.units import EnemyCombatant, Party, ServantCombatant


@dataclass
class SkillAction:
    """放技能：从者槽 + 技能下标 0–2 + 可选目标槽。"""

    servant_slot: int
    skill_index: int
    target_slot: int | None = None  # ally 目标；None=默认 self 或 party
    reason: str = ""


@dataclass
class CardAction:
    """一张出牌决议（普攻或宝具）。"""

    card: CommandCard
    is_np: bool = False
    # hand 中的下标；宝具可为 -1
    hand_index: int = -1


@dataclass
class TurnPlan:
    """单回合计划。"""

    skills: list[SkillAction] = field(default_factory=list)
    cards: list[CardAction] = field(default_factory=list)  # 有序 最多 3
    score: float = 0.0
    notes: list[str] = field(default_factory=list)


class GreedyPlanner:
    """简单贪心：技能启发式 + 全排列卡序评分。"""

    def __init__(
        self,
        const: CombatConstants | None = None,
        *,
        prefer_np: bool = True,
        kill_bonus: float = 50_000.0,
        brave_bonus: float = 5_000.0,
        buster_chain_bonus: float = 3_000.0,
        arts_chain_bonus: float = 2_000.0,
        quick_chain_bonus: float = 1_500.0,
    ) -> None:
        self.const = const or CombatConstants.from_data()
        self.prefer_np = prefer_np
        self.kill_bonus = kill_bonus
        self.brave_bonus = brave_bonus
        self.buster_chain_bonus = buster_chain_bonus
        self.arts_chain_bonus = arts_chain_bonus
        self.quick_chain_bonus = quick_chain_bonus

    # ------------------------------------------------------------------ skills
    def plan_skills(
        self,
        party: Party,
        enemies: Sequence[EnemyCombatant],
        *,
        turn: int = 1,
    ) -> list[SkillAction]:
        """启发式放技能（顺序：先充能类，再 ATK/卡性能）。"""
        actions: list[SkillAction] = []
        front = party.alive_frontline()
        if not front:
            return actions

        # 收集 (priority, SkillAction)
        candidates: list[tuple[float, SkillAction]] = []

        for svt in front:
            for si in range(min(3, len(svt.skills) or 3)):
                if not svt.skill_ready(si):
                    continue
                effects = svt.get_skill_effects(si)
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
                        ),
                    )
                )

        candidates.sort(key=lambda x: -x[0])
        # MVP：每从者每回合最多放 1 个技能，全局最多 3 个
        used_slots: set[int] = set()
        for pr, act in candidates:
            if act.servant_slot in used_slots:
                continue
            if len(actions) >= 3:
                break
            actions.append(act)
            used_slots.add(act.servant_slot)
        return actions

    def _score_skill_use(
        self,
        svt: ServantCombatant,
        effects: list[SkillEffectDict],
        party: Party,
    ) -> tuple[float, int | None]:
        """返回 (priority, target_slot)。priority<=0 表示不放。"""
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
                # NP 低时更想充
                need = max(0.0, 100.0 - svt.np_gauge)
                score += 20.0 + min(need, val) * 0.5
                if tgt == "party":
                    score += 10.0
            elif t in ("atk_mod", "atk", "attack"):
                has_atk = True
                score += 15.0 + val * 40.0
            elif "card_" in t or t in (
                "buster",
                "arts",
                "quick",
                "card_buster_mod",
                "card_arts_mod",
                "card_quick_mod",
            ):
                has_card = True
                score += 12.0 + val * 30.0
            elif t in ("crit_damage_mod", "crit_damage", "crit_dmg"):
                score += 8.0 + val * 20.0
            elif t in ("stars_per_turn", "star_absorb_mod", "gain_stars", "stars"):
                score += 6.0
            elif t == "skill_charge":
                score += 5.0
            else:
                score += 3.0

            if tgt == "ally":
                # 选 ATK 最高的存活队友（含自己）
                best = max(party.alive_frontline(), key=lambda s: s.atk)
                target = best.slot
            elif tgt == "self":
                target = svt.slot
            elif tgt == "party":
                target = None

        # NP 已满且仅充能技 → 降低
        if has_np_charge and not has_atk and not has_card and svt.np_gauge >= 100:
            score *= 0.2
        return score, target

    # ------------------------------------------------------------------- cards
    def plan_cards(
        self,
        hand: Sequence[CommandCard],
        party: Party,
        enemies: Sequence[EnemyCombatant],
        *,
        stars: float = 0.0,
        allow_np: bool = True,
    ) -> TurnPlan:
        """从 5 张手牌选 3 张有序组合；可把宝具替换进序列。"""
        alive_enemies = [e for e in enemies if e.is_alive]
        if not alive_enemies or not hand:
            return TurnPlan()

        # 可选 NP 卡（前线 NP>=100）
        np_options: list[CommandCard] = []
        if allow_np and self.prefer_np:
            for svt in party.alive_frontline():
                if svt.np_gauge >= 100.0:
                    np_options.append(
                        CommandCard(
                            servant_slot=svt.slot,
                            servant_id=svt.servant_id,
                            color=svt.np_card,
                            card_index_in_servant=-1,
                            is_np=True,
                        )
                    )

        best: TurnPlan = TurnPlan(score=float("-inf"))

        # 纯手牌 P(5,3)
        n = len(hand)
        indices = list(range(n))
        for pick in itertools.permutations(indices, min(3, n)):
            cards = [hand[i] for i in pick]
            plan = self._evaluate_sequence(
                cards, list(pick), party, alive_enemies, stars, np_injected=False
            )
            if plan.score > best.score:
                best = plan

        # 尝试用一张宝具替换序列中某一位置（简化：宝具 + 手牌两张）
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
                            stars,
                            np_injected=True,
                        )
                        if plan.score > best.score:
                            best = plan

        if best.score == float("-inf"):
            # 兜底：前 3 张
            cards = list(hand[:3])
            actions = [
                CardAction(card=c, is_np=c.is_np, hand_index=i)
                for i, c in enumerate(cards)
            ]
            return TurnPlan(cards=actions, score=0.0, notes=["fallback first 3"])
        return best

    def _evaluate_sequence(
        self,
        cards: Sequence[CommandCard],
        hand_indices: Sequence[int],
        party: Party,
        enemies: Sequence[EnemyCombatant],
        stars: float,
        *,
        np_injected: bool,
    ) -> TurnPlan:
        if not cards:
            return TurnPlan(score=float("-inf"))

        first_color = cards[0].color
        # 色链 / Brave
        colors = [c.color for c in cards if not c.is_np]
        slots = [c.servant_slot for c in cards]
        is_brave = len(slots) == 3 and len(set(slots)) == 1 and not any(
            c.is_np for c in cards
        )
        buster_chain = len(colors) == 3 and all(c == "buster" for c in colors)
        arts_chain = len(colors) == 3 and all(c == "arts" for c in colors)
        quick_chain = len(colors) == 3 and all(c == "quick" for c in colors)

        # 简化暴击：按星数给统一 crit 概率期望，用期望伤害
        crit_chance = min(1.0, max(0.0, stars / 50.0))  # 50 星 ≈ 100% 简化

        total_dmg = 0.0
        score = 0.0
        # 模拟斩杀用敌人 HP 拷贝
        hp_left = [e.hp for e in enemies]
        notes: list[str] = []

        for pos, card in enumerate(cards, start=1):
            svt = party.get(card.servant_slot)
            if svt is None or not svt.is_alive:
                continue
            # 目标：当前最低 HP 存活敌人
            tgt_i = self._lowest_hp_index(hp_left)
            if tgt_i is None:
                break
            enemy = enemies[tgt_i]
            is_np = card.is_np
            color = card.color
            buffs = svt.buffs.sum_mods_for_damage(color)
            # 暴击期望：非宝具
            dmg_normal = self._estimate_damage(
                svt,
                enemy,
                color=color,
                position=pos,
                first_card=first_color,
                is_np=is_np,
                is_critical=False,
                buster_chain=buster_chain,
                is_brave_extra=False,
                buffs=buffs,
            )
            if is_np:
                dmg = dmg_normal
            else:
                dmg_crit = self._estimate_damage(
                    svt,
                    enemy,
                    color=color,
                    position=pos,
                    first_card=first_color,
                    is_np=False,
                    is_critical=True,
                    buster_chain=buster_chain,
                    is_brave_extra=False,
                    buffs=buffs,
                )
                dmg = dmg_normal * (1.0 - crit_chance) + dmg_crit * crit_chance

            total_dmg += dmg
            score += dmg
            # 斩杀奖励
            if dmg >= hp_left[tgt_i] > 0:
                score += self.kill_bonus
                notes.append(f"kill@{pos}")
            hp_left[tgt_i] = max(0.0, hp_left[tgt_i] - dmg)

        # Brave → Extra 估算
        if is_brave:
            svt = party.get(cards[0].servant_slot)
            if svt and svt.is_alive:
                tgt_i = self._lowest_hp_index(hp_left)
                if tgt_i is not None:
                    enemy = enemies[tgt_i]
                    buffs = svt.buffs.sum_mods_for_damage("extra")
                    extra_dmg = self._estimate_damage(
                        svt,
                        enemy,
                        color="extra",
                        position=4,
                        first_card=first_color,
                        is_np=False,
                        is_critical=False,
                        buster_chain=False,
                        is_brave_extra=True,
                        buffs=buffs,
                    )
                    score += extra_dmg + self.brave_bonus
                    total_dmg += extra_dmg
                    if extra_dmg >= hp_left[tgt_i] > 0:
                        score += self.kill_bonus

        if buster_chain:
            score += self.buster_chain_bonus
        if arts_chain:
            score += self.arts_chain_bonus
        if quick_chain:
            score += self.quick_chain_bonus

        # 宝具略加分（清波）
        if any(c.is_np for c in cards):
            score += 1_000.0

        actions = [
            CardAction(card=c, is_np=c.is_np, hand_index=hand_indices[i])
            for i, c in enumerate(cards)
        ]
        return TurnPlan(
            cards=actions,
            score=score,
            notes=notes + [f"dmg≈{total_dmg:.0f}"],
        )

    def _lowest_hp_index(self, hp_left: list[float]) -> int | None:
        best_i = None
        best_hp = float("inf")
        for i, h in enumerate(hp_left):
            if h > 0 and h < best_hp:
                best_hp = h
                best_i = i
        return best_i

    def _estimate_damage(
        self,
        svt: ServantCombatant,
        enemy: EnemyCombatant,
        *,
        color: str,
        position: int,
        first_card: str,
        is_np: bool,
        is_critical: bool,
        buster_chain: bool,
        is_brave_extra: bool,
        buffs: dict[str, float],
    ) -> float:
        # 敌人 def_mod 来自敌方 buff：MVP 无，固定 0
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
            card_mod=buffs.get("card_mod", 0.0),
            atk_mod=buffs.get("atk_mod", 0.0),
            def_mod=buffs.get("def_mod", 0.0),
            power_mod=buffs.get("power_mod", 0.0),
            crit_damage_mod=buffs.get("crit_damage_mod", 0.0),
            np_damage_mod=buffs.get("np_damage_mod", 0.0),
            buster_chain=buster_chain,
            random_mod=1.0,
        )
        # 永久职阶技能已写入 svt.buffs，勿重复叠加 passive_* 字段
        return calc_damage(inp, self.const).damage

    def plan_turn(
        self,
        party: Party,
        hand: Sequence[CommandCard],
        enemies: Sequence[EnemyCombatant],
        *,
        stars: float = 0.0,
        turn: int = 1,
        auto_skills: bool = True,
    ) -> TurnPlan:
        skills = self.plan_skills(party, enemies, turn=turn) if auto_skills else []
        # 注意：plan_cards 不模拟技能后的 buff；simulator 会先 apply skills 再 plan
        # 若 auto_skills，调用方应先 apply 再 plan_cards，或此处仅返回 skills
        cards_plan = self.plan_cards(hand, party, enemies, stars=stars)
        return TurnPlan(
            skills=skills,
            cards=cards_plan.cards,
            score=cards_plan.score,
            notes=cards_plan.notes,
        )
