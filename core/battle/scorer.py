"""指令卡评分器 / Command card scorer.

纯计算逻辑：单卡分 + 组合加成（Brave / 色链 / 首卡）。
Pure calculation: single-card score + combo bonuses (Brave / color chain / first card).
"""

from __future__ import annotations

from typing import Any

from core.battle.types import CardInfo, ScoredCombo

# ---------------------------------------------------------------------------
# 默认权重（与 config/card_priority.yaml 对齐；缺键时回退）
# Defaults aligned with card_priority.yaml; used when config keys are missing
# ---------------------------------------------------------------------------

DEFAULT_COLOR_WEIGHTS: dict[str, float] = {
    "buster": 1.0,
    "arts": 0.85,
    "quick": 0.7,
    "unknown": 0.0,
}

DEFAULT_NP_CARD_BONUS: float = 50.0

DEFAULT_SERVANT_PRIORITY: dict[str, float] = {
    "default": 1.0,
}

DEFAULT_CHAIN_BONUSES: dict[str, Any] = {
    "brave_chain": 30.0,
    "color_chain": 20.0,
    "first_card": {
        "buster": 10.0,
        "arts": 8.0,
        "quick": 5.0,
        "unknown": 0.0,
    },
}

DEFAULT_CRIT_STAR_WEIGHT: float = 0.5
DEFAULT_CLASS_ADVANTAGE_BONUS: float = 15.0
DEFAULT_CLASS_DISADVANTAGE_PENALTY: float = 20.0
DEFAULT_ATTRIBUTE_ADVANTAGE_BONUS: float = 8.0
DEFAULT_ATTRIBUTE_DISADVANTAGE_PENALTY: float = 10.0
DEFAULT_SELECT_COUNT: int = 3


class CardScorer:
    """按 ``priority_config`` 对指令卡与三卡组合打分。

    Scores command cards and ordered 3-card combos from a priority config dict
    matching ``config/card_priority.yaml``.
    """

    def __init__(self, priority_config: dict[str, Any] | None = None) -> None:
        """初始化评分器 / Initialize scorer from config dict.

        Args:
            priority_config: 与 ``card_priority.yaml`` 同形的配置字典。
                Config dict shaped like ``card_priority.yaml``. ``None`` uses defaults.
        """
        cfg = dict(priority_config or {})

        self.color_weights: dict[str, float] = {
            **DEFAULT_COLOR_WEIGHTS,
            **{
                str(k).lower(): float(v)
                for k, v in (cfg.get("color_weights") or {}).items()
            },
        }

        self.np_card_bonus: float = float(
            cfg.get("np_card_bonus", DEFAULT_NP_CARD_BONUS)
        )

        servant_raw = cfg.get("servant_priority") or {}
        self.servant_priority: dict[str, float] = {
            **DEFAULT_SERVANT_PRIORITY,
            **{str(k): float(v) for k, v in servant_raw.items()},
        }

        chain_raw = cfg.get("chain_bonuses") or {}
        first_card_raw = chain_raw.get("first_card") or {}
        default_first = DEFAULT_CHAIN_BONUSES["first_card"]
        self.chain_bonuses: dict[str, Any] = {
            "brave_chain": float(
                chain_raw.get("brave_chain", DEFAULT_CHAIN_BONUSES["brave_chain"])
            ),
            "color_chain": float(
                chain_raw.get("color_chain", DEFAULT_CHAIN_BONUSES["color_chain"])
            ),
            "first_card": {
                **default_first,
                **{
                    str(k).lower(): float(v)
                    for k, v in first_card_raw.items()
                },
            },
        }

        self.crit_star_weight: float = float(
            cfg.get("crit_star_weight", DEFAULT_CRIT_STAR_WEIGHT)
        )
        self.class_advantage_bonus: float = float(
            cfg.get("class_advantage_bonus", DEFAULT_CLASS_ADVANTAGE_BONUS)
        )
        self.class_disadvantage_penalty: float = float(
            cfg.get(
                "class_disadvantage_penalty", DEFAULT_CLASS_DISADVANTAGE_PENALTY
            )
        )
        self.attribute_advantage_bonus: float = float(
            cfg.get(
                "attribute_advantage_bonus", DEFAULT_ATTRIBUTE_ADVANTAGE_BONUS
            )
        )
        self.attribute_disadvantage_penalty: float = float(
            cfg.get(
                "attribute_disadvantage_penalty",
                DEFAULT_ATTRIBUTE_DISADVANTAGE_PENALTY,
            )
        )
        self.select_count: int = int(cfg.get("select_count", DEFAULT_SELECT_COUNT))

    def _servant_multiplier(self, servant_id: str | None) -> float:
        """从者优先级倍数；未列出则用 default。

        Servant priority multiplier; falls back to ``default``.
        """
        default = float(self.servant_priority.get("default", 1.0))
        if servant_id is None:
            return default
        return float(self.servant_priority.get(str(servant_id), default))

    def score_single(self, card: CardInfo) -> tuple[float, dict[str, float]]:
        """计算单卡得分。

        Single-card score:
        ``color_weight * servant_priority + np_bonus + crit_stars * weight
        + class/attribute advantage − disadvantages``.

        Args:
            card: 标准化卡信息 / Normalized card info.

        Returns:
            ``(total, breakdown)`` 分项字典键带卡下标前缀，便于 combo 合并。
            Breakdown keys are prefixed with card index for combo merge.
        """
        color = (card.color or "unknown").lower()
        color_w = float(self.color_weights.get(color, self.color_weights.get("unknown", 0.0)))
        servant_mult = self._servant_multiplier(card.servant_id)

        color_part = color_w * servant_mult
        np_part = self.np_card_bonus if card.is_np else 0.0
        crit_part = float(card.crit_stars) * self.crit_star_weight
        class_part = self.class_advantage_bonus if card.class_advantage else 0.0
        if getattr(card, "class_disadvantage", False):
            class_part -= self.class_disadvantage_penalty
        attr_part = 0.0
        if getattr(card, "attribute_advantage", False):
            attr_part += self.attribute_advantage_bonus
        if getattr(card, "attribute_disadvantage", False):
            attr_part -= self.attribute_disadvantage_penalty

        total = color_part + np_part + crit_part + class_part + attr_part
        prefix = f"card{card.index}"
        breakdown: dict[str, float] = {
            f"{prefix}_color_x_servant": color_part,
            f"{prefix}_np": np_part,
            f"{prefix}_crit": crit_part,
            f"{prefix}_class": class_part,
            f"{prefix}_attr": attr_part,
            f"{prefix}_total": total,
        }
        return total, breakdown

    def score_combo(self, cards: list[CardInfo]) -> ScoredCombo:
        """对有序三卡组合打分（顺序影响首卡加成）。

        Score an ordered card combo. Order matters for first-card bonus.

        组成：
        - 各卡单卡分之和
        - Brave Chain：三张 ``servant_id`` 相同且非 None
        - 色链：三张同色且颜色不为 ``unknown``
        - 首卡颜色加成：``chain_bonuses.first_card[first.color]``

        Args:
            cards: 恰好 3 张、按出牌顺序排列的卡 / Exactly 3 cards in play order.

        Returns:
            :class:`ScoredCombo` 含总分与分项。

        Raises:
            ValueError: 卡数量不是 3。
        """
        if len(cards) != 3:
            raise ValueError(f"score_combo requires exactly 3 cards, got {len(cards)}")

        breakdown: dict[str, float] = {}
        single_sum = 0.0
        for card in cards:
            part, part_bd = self.score_single(card)
            single_sum += part
            breakdown.update(part_bd)
        breakdown["single_sum"] = single_sum

        # Brave Chain：同一从者三张（servant_id 均非 None 且相等）
        ids = [c.servant_id for c in cards]
        brave = 0.0
        if (
            ids[0] is not None
            and ids[0] == ids[1] == ids[2]
        ):
            brave = float(self.chain_bonuses["brave_chain"])
        breakdown["brave_chain"] = brave

        # 色链：同色且非 unknown
        colors = [(c.color or "unknown").lower() for c in cards]
        color_chain = 0.0
        if colors[0] != "unknown" and colors[0] == colors[1] == colors[2]:
            color_chain = float(self.chain_bonuses["color_chain"])
        breakdown["color_chain"] = color_chain

        # 首卡加成
        first_color = colors[0]
        first_map: dict[str, float] = self.chain_bonuses["first_card"]
        first_bonus = float(first_map.get(first_color, first_map.get("unknown", 0.0)))
        breakdown["first_card"] = first_bonus

        total = single_sum + brave + color_chain + first_bonus
        breakdown["total"] = total

        return ScoredCombo(cards=list(cards), total_score=total, breakdown=breakdown)
