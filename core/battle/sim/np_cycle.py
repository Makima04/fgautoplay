"""NP 循环动态预测：逐 hit 估回收 → 推宝具回合序列。

复用 formulas.calc_np_gain_hit（与 combat.py 结算同口径），
用真实 npGain / hitsDistribution / 卡片分布预测每个从者的 NP 节奏。
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Sequence

from core.battle.formulas import CombatConstants, NpGainInput, calc_np_gain_hit
from core.battle.sim.party import PartyState, ServantActor


@dataclass
class NpPlan:
    """一个从者的 NP 节奏计划。"""

    slot: int
    name: str
    np_turns: list[int] = field(default_factory=list)  # 预测可放宝具的回合
    notes: list[str] = field(default_factory=list)


def estimate_card_recovery(
    svt: ServantActor,
    *,
    card: str = "arts",
    position: int = 3,
    first_card: str = "arts",
    card_mod: float = 0.0,
    np_gain_mod: float = 0.0,
    overkill: bool = False,
    const: CombatConstants | None = None,
) -> float:
    """单张指令卡的 NP 回收（与 combat.py 一致：每 hit 全量计 + 合并）。"""
    hits = svt.hits_for(card)
    if not hits:
        return 0.0
    const = const or CombatConstants.from_data()
    total = 0.0
    for _ in hits:
        total += calc_np_gain_hit(
            NpGainInput(
                np_gain_rate=svt.np_gain_rate_for(card, is_np=False),
                card=card,  # type: ignore[arg-type]
                card_position=position,
                first_card=first_card,  # type: ignore[arg-type]
                enemy_server_mod=1.0,
                card_mod=card_mod,
                np_gain_mod=np_gain_mod,
                is_critical=False,
                is_overkill=overkill,
            ),
            const,
        )
    return total


def estimate_arts_hand_recovery(
    svt: ServantActor,
    *,
    arts_cards: int = 1,
    overkill: bool = True,
    const: CombatConstants | None = None,
) -> float:
    """一回合给主C若干 Arts 卡（第 3 位）时的期望回收（含首卡加成近似）。"""
    total = 0.0
    for i in range(min(arts_cards, 3)):
        total += estimate_card_recovery(
            svt,
            card="arts",
            position=3,
            first_card="arts",
            overkill=overkill,
            const=const,
        )
    return total


class NpCyclePlanner:
    """给定回合序列与可用充能，预测宝具回合。"""

    def __init__(self, const: CombatConstants | None = None) -> None:
        self.const = const or CombatConstants.from_data()

    def plan(
        self,
        party: PartyState,
        *,
        target_turns: Sequence[int],
        arts_cards_per_turn: dict[int, int] | None = None,
        projected_charges: dict[tuple[int, int], float] | None = None,
    ) -> list[NpPlan]:
        """逐回合推演每个前排从者的 NP 曲线。

        - target_turns: 推演的目标回合（1-based 全局回合）
        - projected_charges: {(slot, turn): 该回合来自技能的充能点数}
        - arts_cards_per_turn: {turn: 主C该回合吃到的 Arts 卡数}

        返回每个从者的 NpPlan（含可放宝具的回合）。
        """
        plans: list[NpPlan] = []
        charges = projected_charges or {}
        arts = arts_cards_per_turn or {}
        for svt in party.alive_frontline():
            gauge = svt.np_gauge
            np_turns: list[int] = []
            notes: list[str] = []
            for t in target_turns:
                add = charges.get((svt.slot, t), 0.0)
                gauge += add
                if add > 0:
                    notes.append(f"T{t}技能充能{add:.0f}")
                if arts.get(t, 0) > 0 and not _is_np_turn(gauge):
                    rec = estimate_arts_hand_recovery(
                        svt, arts_cards=arts.get(t, 0), overkill=True, const=self.const
                    )
                    gauge += rec
                    notes.append(f"T{t}Arts回收{rec:.0f}")
                if gauge >= 100.0:
                    np_turns.append(t)
                    gauge -= 100.0  # 放宝具
            plans.append(
                NpPlan(slot=svt.slot, name=svt.name, np_turns=np_turns, notes=notes)
            )
        return plans

    def first_np_turn(self, plans: Sequence[NpPlan], prefer_slot: int | None = None) -> int | None:
        """最早可放宝具的回合（可选偏好主C）。"""
        best: int | None = None
        for p in plans:
            if prefer_slot is not None and p.slot != prefer_slot:
                continue
            if p.np_turns and (best is None or p.np_turns[0] < best):
                best = p.np_turns[0]
        return best


def _is_np_turn(gauge: float) -> bool:
    return gauge >= 100.0
