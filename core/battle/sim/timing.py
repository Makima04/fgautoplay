"""技能节奏规划：从效果参数推导每个技能的施放回合（全局计划）。

规则（对任何从者通用，不写死）：
- 时长 T≥2 的增伤（色卡/攻击/暴伤/宝威）→ 提前开：目标宝具回合 − T + 1（覆盖宝具）
- 时长 T==1 的增伤 → 只在目标宝具回合开
- 充能 → 在"缺口"回合开（预测放宝具前仍 <100 才交，防溢出）
- 生存（无敌/回避/战续/回血）→ 敌方宝具回合前 1 回合
- 技能CD 充能 → 目标技能被安排的回合
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.formulas import CombatConstants
from core.battle.sim.np_cycle import estimate_arts_hand_recovery
from core.battle.sim.party import PartyState, ServantActor
from core.battle.sim.planner import SkillAction
from core.battle.sim.quest_profile import QuestProfile
from core.battle.sim.roles import RoleProfile

_CARD_TYPES = {"card_buster", "card_arts", "card_quick", "card_all"}
_DAMAGE_BUFF_TYPES = _CARD_TYPES | {"atk", "np_damage", "crit_damage"}
_SURVIVAL_TYPES = {"invincible", "evade", "guts", "heal"}


@dataclass
class SkillTimingPlan:
    """全局技能计划：{回合: [SkillAction]}。"""

    turns: dict[int, list[SkillAction]] = field(default_factory=dict)
    np_turn: int | None = None
    notes: list[str] = field(default_factory=list)


def build_skill_timing_plan(
    party: PartyState,
    profiles: Sequence[RoleProfile],
    quest: QuestProfile | None = None,
    const: CombatConstants | None = None,
    *,
    horizon: int = 6,
) -> SkillTimingPlan:
    """构建全局技能计划。无主C时返回空计划（调用方回退贪心）。

    每回合列表按优先级排序（充能优先 → 1T增伤 → 长buff），
    每回合技能数上限（3）在**执行时**由 RosterAwarePlanner 决定。
    """
    const = const or CombatConstants.from_data()
    plan = SkillTimingPlan()

    carries = [p for p in profiles if "main_carry" in p.labels or "hybrid" in p.labels]
    if not carries:
        plan.notes.append("无主C，回退贪心")
        return plan
    # 形态加权后分数最高的主C作为"目标"
    carry = max(carries, key=lambda p: p.scores["main_carry"])
    carry_svt = party.get(carry.slot)
    if carry_svt is None or not carry_svt.is_alive:
        plan.notes.append("主C不在场，回退贪心")
        return plan

    np_turn = _project_carry_np_turn(party, carry, const, horizon)
    plan.np_turn = np_turn
    if np_turn is None:
        plan.notes.append("主C无法在推演期内宝具")
        return plan

    # 敌方最早宝具回合（用于生存技）
    enemy_np_turn = 0
    if quest is not None:
        enemy_np_turn = quest.earliest_enemy_charge

    for p in profiles:
        svt = party.get(p.slot)
        if svt is None or not svt.is_alive:
            continue
        for si, sk in enumerate(svt.skills):
            decided = _decide_skill_turn(
                svt, si, sk.effects, carry, np_turn, enemy_np_turn, party
            )
            if decided is None:
                continue
            prio = _skill_priority(sk.effects)
            plan.turns.setdefault(decided, []).append(
                SkillAction(
                    servant_slot=svt.slot,
                    skill_index=si,
                    target_slot=carry.slot if _targets_ally(sk.effects) else None,
                    reason=f"{carry.name}宝具T{np_turn}",
                    kind="servant",
                )
            )
    # 每回合按优先级排序：充能(先) > 1T增伤 > 长buff
    for t in plan.turns:
        plan.turns[t].sort(
            key=lambda a: (
                -_skill_priority(_effects_of(party, a)),
                _skill_index_of(a),
            )
        )
    plan.notes.append(f"主C={carry.name} 宝具回合≈T{np_turn}")
    return plan


def _effects_of(party: PartyState, a: SkillAction) -> list[dict[str, Any]]:
    svt = party.get(a.servant_slot)
    if svt is None or a.skill_index >= len(svt.skills):
        return []
    return svt.skills[a.skill_index].effects


def _skill_index_of(a: SkillAction) -> int:
    return a.skill_index


def _skill_priority(effects: Sequence[dict[str, Any]]) -> int:
    """执行优先级：充能=3（先保证宝具），1T增伤=2，长buff=1。"""
    best = 1
    for e in effects:
        et = str(e.get("type", "")).lower()
        if et == "np_charge" and float(e.get("value") or 0) > 0:
            best = max(best, 3)
        elif et in _DAMAGE_BUFF_TYPES and int(e.get("turns") or 1) == 1:
            best = max(best, 2)
    return best


def _targets_ally(effects: Sequence[dict[str, Any]]) -> bool:
    return any(
        str(e.get("target", "self")).lower() in ("ally", "other_ally") for e in effects
    )


def _effect_summary(effects: Sequence[dict[str, Any]]) -> list[tuple[str, str, float, int]]:
    """[(kind, target, value, turns)] 的效果摘要。"""
    out: list[tuple[str, str, float, int]] = []
    for e in effects:
        et = str(e.get("type", "")).lower()
        tgt = str(e.get("target", "self")).lower()
        val = float(e.get("value") or 0.0)
        turns = int(e.get("turns") or 1)
        if et == "np_charge":
            kind = "charge"
        elif et in _DAMAGE_BUFF_TYPES:
            kind = "dmg"
        elif et in _SURVIVAL_TYPES:
            kind = "survival"
        elif et == "skill_charge":
            kind = "cd"
        else:
            continue
        out.append((kind, tgt, val, turns))
    return out


def _decide_skill_turn(
    svt: ServantActor,
    skill_index: int,
    effects: Sequence[dict[str, Any]],
    carry: RoleProfile,
    np_turn: int,
    enemy_np_turn: int,
    party: PartyState,
) -> int | None:
    """单技能 → 施放回合。多效果取最保守（最晚）的那个。"""
    summaries = _effect_summary(effects)
    if not summaries:
        return None
    decided: int | None = None

    for kind, tgt, val, turns in summaries:
        t = None
        if kind == "dmg":
            if tgt in ("party", "all", "self", "ally", "other_ally"):
                if turns >= 2:
                    t = max(1, np_turn - turns + 1)
                else:
                    t = np_turn  # 1T 增伤憋到宝具回合
        elif kind == "charge":
            target_svt = party.get(carry.slot)
            need = 100.0
            if target_svt is not None:
                need = max(0.0, 100.0 - target_svt.np_gauge - val)
            t = np_turn if need > 0 else np_turn - 1
        elif kind == "survival":
            if enemy_np_turn > 0:
                t = max(1, enemy_np_turn - 1)
            else:
                t = None  # 无宝具敌人，生存技随缘（交还贪心）
        elif kind == "cd":
            t = max(1, np_turn)  # 提前一回合给主C技能充能
        if t is not None:
            decided = max(decided or 1, t)
    if decided is None:
        return None
    # CD 约束：技能当前 CD 未好 → 最早可用回合
    ready_turn = svt.skills[skill_index].cd_left + 1 if skill_index < len(svt.skills) else 1
    return max(decided, ready_turn)


def _project_carry_np_turn(
    party: PartyState,
    carry: RoleProfile,
    const: CombatConstants,
    horizon: int,
) -> int | None:
    """粗估主C首个宝具回合：自充/群充/单充全按最早可用 + Arts 回收保底。"""
    carry_svt = party.get(carry.slot)
    if carry_svt is None:
        return None
    gauge = carry_svt.np_gauge

    # 各充能技能最早可用回合 → 贡献量
    charges: list[tuple[int, float]] = []
    for svt in party.slots:
        if svt is None or not svt.is_alive:
            continue
        for sk in svt.skills:
            for e in sk.effects or []:
                et = str(e.get("type", "")).lower()
                if et != "np_charge" or float(e.get("value") or 0) <= 0:
                    continue
                tgt = str(e.get("target", "self")).lower()
                val = float(e.get("value"))  # 百分比点数（30 → 30%）
                if tgt in ("party", "all"):
                    charges.append((sk.cd_left + 1, val))
                elif tgt in ("ally", "other_ally"):
                    charges.append((sk.cd_left + 1, val))
                elif tgt == "self" and svt.slot == carry.slot:
                    charges.append((sk.cd_left + 1, val))
    # 按可用回合分组，回合内按值从大到小（避免溢出浪费）
    charges.sort(key=lambda c: (c[0], -c[1]))

    arts_floor = estimate_arts_hand_recovery(
        carry_svt, arts_cards=1, overkill=True, const=const
    )
    for t in range(1, horizon + 1):
        for ct, val in charges:
            if ct <= t:
                if gauge < 100.0:
                    gauge = min(300.0, gauge + val)
        if gauge < 100.0:
            gauge += arts_floor  # 每回合一张 Arts 卡的回收保底
        if gauge >= 100.0:
            return t
    return None
