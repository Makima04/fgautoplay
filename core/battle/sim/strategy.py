"""RosterAwarePlanner：基于角色画像 + 技能节奏计划的策略规划器。

- 战前/每波开始时用 RoleClassifier + SkillTimingPlanner 生成全局技能计划；
- 每回合执行计划（带防浪费/防失效修正）；
- 无主C / 计划无效 / 未提供 quest 时回退到基类 GreedyPlanner（现有行为不变）。
"""

from __future__ import annotations

from typing import Any, Sequence

from core.battle.formulas import CombatConstants
from core.battle.sim.np_cycle import NpCyclePlanner
from core.battle.sim.party import EnemyActor, PartyState
from core.battle.sim.planner import GreedyPlanner, SkillAction, TurnPlan
from core.battle.sim.quest_profile import QuestProfile
from core.battle.sim.roles import RoleClassifier, RoleProfile
from core.battle.sim.timing import SkillTimingPlan, build_skill_timing_plan


class RosterAwarePlanner(GreedyPlanner):
    """在 GreedyPlanner 之上叠加角色/节奏策略；选卡与焦点完全沿用基类。"""

    def __init__(
        self,
        quest: QuestProfile | None = None,
        const: CombatConstants | None = None,
        *,
        base: GreedyPlanner | None = None,
    ) -> None:
        self._base = base
        if base is not None:
            self.__dict__.update(base.__dict__)  # 继承基类全部配置
            self._base = base
        else:
            super().__init__(const=const)
        self.quest = quest
        self.roles: list[RoleProfile] = []
        self.plan: SkillTimingPlan | None = None
        self.replan_every_wave = True

    # ---------------------------------------------------------------- 生命周期
    def on_wave_start(
        self,
        party: PartyState,
        enemies: Sequence[EnemyActor],
        wave_index: int,
    ) -> None:
        """每波开始重建角色画像与全局技能计划。"""
        if not self.replan_every_wave:
            return
        classifier = RoleClassifier(self.quest)
        self.roles = classifier.classify(party)
        self.plan = build_skill_timing_plan(
            party, self.roles, self.quest, self._const_for(party)
        )

    def _const_for(self, _party: PartyState) -> CombatConstants:
        return self.const

    # ---------------------------------------------------------------- 技能
    def plan_skills(
        self,
        party: PartyState,
        enemies: Sequence[EnemyActor],
        turn: int | None = None,
    ) -> list[SkillAction]:
        """优先执行全局计划；计划缺失/失效回退基类贪心。"""
        if self.plan is None or not self.plan.turns:
            return self._fallback_skills(party, enemies, turn=turn)

        actions = self.plan.turns.get(turn or 0, [])
        if not actions:
            return []

        # 执行顺序：充能先（保证宝具 NP）→ 1T增伤 → 长buff；每回合最多 3 个、每从者 1 个
        charges = [a for a in actions if _charge_value(a, party) > 0]
        others = [a for a in actions if _charge_value(a, party) <= 0]
        ordered = sorted(charges, key=lambda a: -_charge_value(a, party)) + others

        picked: list[SkillAction] = []
        used_slots: set[int] = set()
        for sa in ordered:
            svt = party.get(sa.servant_slot)
            if svt is None or not svt.is_alive or not svt.can_use_skill(sa.skill_index):
                continue  # 目标死亡/封印/CD → 跳过
            if sa.servant_slot in used_slots:
                continue
            # 防浪费：纯充能技能且目标已满 NP → 跳过
            if _is_wasteful_charge(sa, party):
                continue
            picked.append(sa)
            used_slots.add(sa.servant_slot)
            if len(picked) >= 3:
                break

        # MC 技能仍交给基类（每回合最多 1 个 MC）
        mc = [a for a in self._fallback_skills(party, enemies, turn=turn) if a.kind == "mc"][:1]
        return picked + mc

    def _fallback_skills(
        self,
        party: PartyState,
        enemies: Sequence[EnemyActor],
        turn: int | None = None,
    ) -> list[SkillAction]:
        if self._base is not None:
            return self._base.plan_skills(party, enemies, turn=turn)  # type: ignore[arg-type]
        return super().plan_skills(party, enemies, turn=turn)  # type: ignore[arg-type]

    # ---------------------------------------------------------------- 选卡/焦点
    def plan_cards(self, hand, party, enemies, stars=0.0, **kw):
        if self._base is not None:
            return self._base.plan_cards(hand, party, enemies, stars=stars, **kw)
        return super().plan_cards(hand, party, enemies, stars=stars, **kw)

    def choose_focus(self, enemies):
        if self._base is not None:
            return self._base.choose_focus(enemies)
        return super().choose_focus(enemies)

    # ---------------------------------------------------------------- 信息
    def plan_summary(self) -> str:
        if self.plan is None:
            return "RosterAwarePlanner: 无计划（回退贪心）"
        np_t = f" 主C宝具≈T{self.plan.np_turn}" if self.plan.np_turn else ""
        lines = [f"RosterAwarePlanner: {len(self.roles)} 角色, 计划回合 {sorted(self.plan.turns)}{np_t}"]
        for p in self.roles:
            lines.append(f"  slot{p.slot} {p.name}: {'/'.join(p.labels)} ({', '.join(p.reasons)})")
        return "\n".join(lines)


def _charge_value(sa: SkillAction, party: PartyState) -> float:
    """技能总充能点数（百分比），无充能效果返回 0。"""
    svt = party.get(sa.servant_slot)
    if svt is None or sa.skill_index >= len(svt.skills):
        return 0.0
    total = 0.0
    for e in svt.skills[sa.skill_index].effects:
        if str(e.get("type", "")).lower() == "np_charge":
            total += max(0.0, float(e.get("value") or 0.0))
    return total


def _is_wasteful_charge(sa: SkillAction, party: PartyState) -> bool:
    """充能技能目标已 ≥100 且该技能只做充能 → 跳过（防溢出浪费）。"""
    if _charge_value(sa, party) <= 0:
        return False
    svt = party.get(sa.servant_slot)
    if svt is None or sa.skill_index >= len(svt.skills):
        return False
    effects = svt.skills[sa.skill_index].effects
    types = [str(e.get("type", "")).lower() for e in effects]
    only_charge = all(t == "np_charge" for t in types)
    if not only_charge or not types:
        return False
    target = party.get(sa.target_slot) if sa.target_slot is not None else svt
    if target is None:
        return False
    return target.np_gauge >= 100.0
