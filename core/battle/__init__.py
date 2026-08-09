"""战斗层：指令卡评分、组合选择与回合决策。

Battle layer: command card scoring, combo selection, turn decision hooks.
"""

from __future__ import annotations

from typing import Any

from core.battle.scorer import CardScorer
from core.battle.selector import CardSelector
from core.battle.types import CardInfo, ScoredCombo, to_card_info

__all__ = [
    "CardInfo",
    "ScoredCombo",
    "CardScorer",
    "CardSelector",
    "to_card_info",
    "build_card_selector",
]


def build_card_selector(priority_config: dict[str, Any] | None = None) -> CardSelector:
    """从优先级配置构建 :class:`CardSelector`。

    Factory: build a :class:`CardSelector` from a ``card_priority``-shaped dict.

    Args:
        priority_config: ``config/card_priority.yaml`` 同形配置；``None`` 用默认权重。
            Config matching ``card_priority.yaml``; ``None`` uses scorer defaults.

    Returns:
        配置好的 :class:`CardSelector`（``select_count`` 取自配置，默认 3）。
    """
    scorer = CardScorer(priority_config)
    return CardSelector(scorer=scorer, select_count=scorer.select_count)
