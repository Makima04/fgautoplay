"""动态角色分类器：从从者技能效果（EffectSpec 词汇表）推导角色画像。

不写死 collectionNo：任何从者的技能 functions 经 atlas_funcs 解析成效果列表后，
本模块按效果类型计分 → 阈值判角色标签（画像式，非互斥，同一从者可带多标签）。

结合关卡画像（QuestProfile）调整主C形态权重：
单怪波 → 偏好单体主C；全多怪波 → 偏好群体主C。
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Iterable, Sequence

from core.battle.sim.party import PartyState, ServantActor
from core.battle.sim.quest_profile import QuestProfile

# 效果类型 → 角色维度
_CARD_TYPES = {"card_buster", "card_arts", "card_quick", "card_all"}
_SURVIVAL_TYPES = {"invincible", "evade", "guts", "heal", "heal_per_turn"}
_INSTANT_TARGETS = {"self", "ally", "other_ally", "party", "all"}


@dataclass
class RoleProfile:
    """单个从者的角色画像。"""

    slot: int
    name: str
    labels: list[str] = field(default_factory=list)  # 按分数降序
    scores: dict[str, float] = field(default_factory=dict)
    reasons: list[str] = field(default_factory=list)

    np_style: str = "aoe"  # "aoe" | "single"
    np_card: str = "buster"
    atk: float = 0.0
    np_multiplier: float = 0.0
    self_charge_pct: float = 0.0
    party_charge_pct: float = 0.0
    single_charge_pct: float = 0.0

    @property
    def is_main_carry(self) -> bool:
        return "main_carry" in self.labels

    def label_summary(self) -> str:
        return f"{self.name}[{'/'.join(self.labels)}]"


class RoleClassifier:
    """按效果计分 + 阈值判角色。quest 传入后对主C分数做形态加权。"""

    def __init__(
        self,
        quest: QuestProfile | None = None,
        *,
        carry_atk_ref: float = 11_500.0,
        label_min_scores: dict[str, float] | None = None,
    ) -> None:
        self.quest = quest
        self.carry_atk_ref = carry_atk_ref
        self.label_min_scores = label_min_scores or {
            "main_carry": 0.75,
            "np_support": 0.8,
            "card_support": 0.5,
            "burst_support": 1.0,
            "crit_support": 0.8,
            "survival_support": 0.6,
        }

    # ------------------------------------------------------------------ 计分
    def _effect_scores(self, svt: ServantActor) -> dict[str, float]:
        """把一个从者所有技能效果累加为维度分数。"""
        s = {
            "charge_self": 0.0,
            "charge_party": 0.0,
            "charge_ally": 0.0,
            "card_self": 0.0,
            "card_ally": 0.0,
            "atk_ally": 0.0,
            "np_damage_self": 0.0,
            "np_damage_ally": 0.0,
            "np_damage_1t": 0.0,
            "crit": 0.0,
            "absorb": 0.0,
            "survival": 0.0,
            "stars": 0.0,
            "cd_support": 0.0,
        }
        for sk in svt.skills:
            for e in sk.effects or []:
                et = str(e.get("type", "")).lower()
                val = float(e.get("value") or 0.0)
                tgt = str(e.get("target", "self")).lower()
                turns = int(e.get("turns") or 1)
                if et == "np_charge":
                    pct = val  # 效果值已是百分比点数（30 → 30%）
                    if tgt in ("self",):
                        s["charge_self"] += pct
                    elif tgt in ("party", "all"):
                        s["charge_party"] += pct
                    elif tgt in ("ally", "other_ally"):
                        s["charge_ally"] += pct
                elif et in _CARD_TYPES:
                    if tgt in ("self",):
                        s["card_self"] += abs(val) * _turns_factor(turns)
                    elif tgt in ("party", "all", "ally", "other_ally"):
                        s["card_ally"] += abs(val) * _turns_factor(turns)
                elif et == "atk":
                    if tgt in ("party", "all", "ally", "other_ally"):
                        s["atk_ally"] += abs(val) * _turns_factor(turns)
                elif et == "np_damage":
                    if tgt in ("self",):
                        s["np_damage_self"] += abs(val) * _turns_factor(turns)
                    elif tgt in ("party", "all", "ally", "other_ally"):
                        s["np_damage_ally"] += abs(val) * _turns_factor(turns)
                    if turns == 1:
                        s["np_damage_1t"] += abs(val)
                elif et == "crit_damage":
                    s["crit"] += abs(val) * _turns_factor(turns)
                elif et == "star_absorb":
                    s["absorb"] += abs(val) * _turns_factor(turns)
                elif et in _SURVIVAL_TYPES:
                    s["survival"] += 0.6 + 0.4 * _turns_factor(turns)
                elif et in ("gain_stars", "stars_per_turn"):
                    s["stars"] += 0.5
                elif et == "skill_charge":
                    if tgt in ("ally", "other_ally", "party"):
                        s["cd_support"] += 1.0
        return s

    def _classify_one(self, svt: ServantActor, s: dict[str, float]) -> RoleProfile:
        """单从者：维度分数 → 标签 + 解释。"""
        p = RoleProfile(
            slot=svt.slot,
            name=svt.name,
            np_style="aoe" if svt.np_is_aoe else "single",
            np_card=str(svt.np_card),
            atk=svt.atk,
            np_multiplier=svt.np_multiplier,
            self_charge_pct=s["charge_self"],
            party_charge_pct=s["charge_party"],
            single_charge_pct=s["charge_ally"],
        )

        # ---- 主C：面板 + 自充 + 自身增伤 + 宝具规格，乘关卡形态权重
        carry = (
            0.8 * (svt.atk / self.carry_atk_ref)
            + 0.6 * min(s["charge_self"] / 50.0, 1.0)
            + 1.2 * min(s["card_self"] / 0.5, 1.0)
            + 0.5 * min(s["np_damage_self"] / 0.6, 1.0)
            + 0.4 * min(s["crit"] / 0.6, 1.0)
        )
        if svt.np_multiplier > 0:
            carry += 0.3
        # 无伤害宝具（np_multiplier≈0 的纯辅助宝具）不可能是主C
        if svt.np_multiplier <= 0.5:
            carry *= 0.05
        # 效果全给队友、自身无任何输出/自充信号 → 拐向
        self_oriented = (
            s["card_self"] + s["charge_self"] + s["np_damage_self"] + s["crit"]
        )
        others_oriented = (
            s["card_ally"] + s["charge_ally"] + s["charge_party"] + s["np_damage_ally"]
        )
        if self_oriented <= 0.01 and others_oriented > 0:
            carry *= 0.4
        if self.quest is not None:
            carry *= self.quest.carry_style_weight(svt.np_is_aoe)

        # ---- 拐类
        np_support = 2.0 * min(s["charge_party"] / 30.0, 1.0) + 2.0 * min(
            s["charge_ally"] / 50.0, 1.0
        )
        card_support = 2.0 * min(s["card_ally"] / 0.4, 1.0) + 1.0 * min(
            s["atk_ally"] / 0.3, 1.0
        )
        burst_support = 2.0 * min(s["np_damage_ally"] / 0.6, 1.0) + 1.0 * min(
            s["np_damage_1t"] / 0.5, 1.0
        )
        crit_support = 1.5 * min(s["crit"] / 0.5, 1.0) + 0.5 * min(
            s["absorb"] / 1.5, 1.0
        )
        survival_support = 1.0 * min(s["survival"] / 2.0, 1.0) + 0.5 * min(
            s["stars"] / 1.0, 1.0
        )

        scores = {
            "main_carry": carry,
            "np_support": np_support,
            "card_support": card_support,
            "burst_support": burst_support,
            "crit_support": crit_support,
            "survival_support": survival_support,
            "hybrid": carry,
        }
        p.scores = scores

        labels: list[str] = []
        role_keys = (
            "main_carry",
            "np_support",
            "card_support",
            "burst_support",
            "crit_support",
            "survival_support",
        )
        for label in role_keys:
            if scores[label] >= self.label_min_scores[label]:
                labels.append(label)
        # hybrid：主C差一点 + 任一拐达标，标为打手/拐混合
        if "main_carry" not in labels and 0.4 <= carry < self.label_min_scores["main_carry"]:
            if any(scores[k] >= self.label_min_scores[k] for k in labels or ["np_support"]):
                labels.append("hybrid")
        # 全未达阈值：贴最近角色 / hybrid，避免空 labels（如低星 sabers 贴近阈值）
        if not labels:
            best_label = max(role_keys, key=lambda l: scores[l])
            best_sc = scores[best_label]
            thr = self.label_min_scores[best_label]
            if best_sc >= thr * 0.9:
                labels.append(best_label)
            elif best_sc >= 0.45 or carry >= 0.4:
                labels.append("hybrid")
        p.labels = sorted(labels, key=lambda l: -scores[l])

        # ---- 解释
        r = []
        if s["charge_self"] >= 20:
            r.append(f"自充{s['charge_self']:.0f}%")
        if s["charge_party"] >= 15:
            r.append(f"群充{s['charge_party']:.0f}%")
        if s["charge_ally"] >= 25:
            r.append(f"单充{s['charge_ally']:.0f}%")
        if s["card_ally"] >= 0.2:
            r.append(f"队友色卡buff{s['card_ally']:.0%}")
        if s["card_self"] >= 0.3:
            r.append(f"自身增伤{s['card_self']:.0%}")
        if s["np_damage_self"] >= 0.3 or s["np_damage_ally"] >= 0.3:
            one_t = "1T" if s["np_damage_1t"] >= 0.3 else ""
            r.append(f"宝威{s['np_damage_self'] + s['np_damage_ally']:.0%}{one_t}")
        if s["crit"] >= 0.2:
            r.append(f"暴伤{s['crit']:.0%}")
        if s["survival"] >= 1.5:
            r.append("生存")
        if svt.np_is_aoe:
            r.append(f"{svt.np_card.upper()}群体宝具")
        else:
            r.append(f"{svt.np_card.upper()}单体宝具")
        p.reasons = r
        return p

    # ------------------------------------------------------------------ 对外
    def classify(self, party: PartyState) -> list[RoleProfile]:
        """对全队（前排+替补）逐个分类。"""
        out: list[RoleProfile] = []
        for s in party.slots:
            if s is None or not s.is_alive:
                continue
            out.append(self._classify_one(s, self._effect_scores(s)))
        return out

    def best_carries(self, profiles: Sequence[RoleProfile], k: int = 2) -> list[RoleProfile]:
        """按主C分排序（关卡形态权重已计入）。"""
        ranked = sorted(
            (p for p in profiles if "main_carry" in p.labels or "hybrid" in p.labels),
            key=lambda p: -p.scores["main_carry"],
        )
        return ranked[:k]

    def suggest_team(self, profiles: Sequence[RoleProfile], size: int = 3) -> list[RoleProfile]:
        """简单配队：1–2 主C + 补拐（优先 np/card/burst 拐，色卡属性匹配主C）。

        仅作为确定性基线；L2 层 LLM 建议将在此基础上做并必须过 sim 验证。
        """
        if not profiles:
            return []
        carries = self.best_carries(profiles, k=min(2, size))
        chosen = list(carries)
        carry_np_card = carries[0].np_card if carries else ""
        rest = [p for p in profiles if p not in chosen]
        rest.sort(
            key=lambda p: (
                p.scores["np_support"]
                + p.scores["card_support"] * (2.0 if carry_np_card and p.np_card == carry_np_card else 1.0)
                + p.scores["burst_support"]
                + 0.3 * p.scores["survival_support"]
            ),
            reverse=True,
        )
        for p in rest:
            if len(chosen) >= size:
                break
            chosen.append(p)
        return chosen


def _turns_factor(turns: int) -> float:
    """buff 时长折现：3 回合以上按 3 回合封顶计（覆盖宝具回合即可）。"""
    return min(max(turns, 1), 3) / 3.0
