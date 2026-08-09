"""指令卡选择器 / Command card selector.

枚举 C(n,k) 的有序排列（顺序影响首卡分），选总分最高的组合。
Enumerate ordered permutations of size k from n; pick max total score.
"""

from __future__ import annotations

from itertools import permutations
from typing import Any, TypeVar

from loguru import logger

from core.battle.scorer import CardScorer
from core.battle.types import CardInfo, ScoredCombo, to_card_info

T = TypeVar("T")

# 直接 bind，避免经 core.utils 包初始化拉入 yaml 等依赖
# Bind directly to avoid pulling yaml via core.utils package __init__
log = logger.bind(name="battle.selector")


class CardSelector:
    """基于 :class:`CardScorer` 枚举并选出最优有序卡组。

    Enumerates ordered selections and returns the best combo by total score.
    """

    def __init__(self, scorer: CardScorer, select_count: int = 3) -> None:
        """初始化选择器。

        Args:
            scorer: 卡牌评分器 / Card scorer instance.
            select_count: 选出的卡数，默认 3 / Number of cards to pick (default 3).
        """
        if select_count < 1:
            raise ValueError(f"select_count must be >= 1, got {select_count}")
        self.scorer = scorer
        self.select_count = select_count

    def select(self, cards: list[T]) -> list[T]:
        """选出最优有序卡组，返回与输入同类型的原对象列表。

        Pick the best ordered combo; returns original card objects in play order.

        Args:
            cards: 当前场上指令卡（通常 5 张）/ Available command cards (typically 5).

        Returns:
            长度为 ``select_count`` 的有序列表 / Ordered list of length ``select_count``.
        """
        selected, _ = self.select_with_score(cards)
        return selected

    # 状态机 duck typing 别名 / Alias for state-machine duck typing
    select_cards = select

    def select_with_score(self, cards: list[T]) -> tuple[list[T], ScoredCombo]:
        """选出最优组合并返回评分详情。

        Select best ordered combo and return it with the score breakdown.

        Algorithm:
            1. 归一化为 :class:`CardInfo`，保留原对象引用
            2. 枚举所有大小为 ``select_count`` 的有序排列（顺序影响首卡）
            3. 对每个排列打分
            4. 取 ``total_score`` 最大者
            5. 按胜出顺序返回原对象

        Args:
            cards: 输入卡列表 / Input card list.

        Returns:
            ``(original_cards_in_order, ScoredCombo)``

        Raises:
            ValueError: 卡数不足 ``select_count``，或评分为空。
        """
        if not cards:
            raise ValueError("cards list is empty")
        if len(cards) < self.select_count:
            raise ValueError(
                f"need at least {self.select_count} cards, got {len(cards)}"
            )

        # 1. 归一化并保留原引用 / normalize + keep original refs
        pairs: list[tuple[CardInfo, T]] = [
            (to_card_info(c), c) for c in cards
        ]
        n = len(pairs)
        indices = range(n)

        best_combo: ScoredCombo | None = None
        best_order: list[T] | None = None

        # 2–3. 有序排列枚举（P(n, k)）/ ordered permutations
        for ordered_idx in permutations(indices, self.select_count):
            infos = [pairs[i][0] for i in ordered_idx]
            # score_combo 当前要求恰好 3 张；若 select_count 非 3 则走通用求和路径
            # score_combo expects 3; for non-3 select_count use generic path
            if self.select_count == 3:
                scored = self.scorer.score_combo(infos)
            else:
                scored = self._score_variable_combo(infos)

            if best_combo is None or scored.total_score > best_combo.total_score:
                best_combo = scored
                best_order = [pairs[i][1] for i in ordered_idx]

        if best_combo is None or best_order is None:
            raise ValueError("no valid combo found")

        log.debug(
            "best combo score={:.2f} order={} breakdown={}",
            best_combo.total_score,
            [c.index for c in best_combo.cards],
            best_combo.breakdown,
        )
        return best_order, best_combo

    def _score_variable_combo(self, cards: list[CardInfo]) -> ScoredCombo:
        """非 3 卡时的回退评分（仅单卡分之和，无链加成）。

        Fallback scoring when select_count != 3: sum of single scores only.
        """
        breakdown: dict[str, float] = {}
        total = 0.0
        for card in cards:
            part, part_bd = self.scorer.score_single(card)
            total += part
            breakdown.update(part_bd)
        breakdown["single_sum"] = total
        breakdown["total"] = total
        return ScoredCombo(cards=list(cards), total_score=total, breakdown=breakdown)

    def explain(self, cards: list[Any]) -> str:
        """返回最优组合的人类可读评分说明（日志用）。

        Human-readable breakdown of the best combo for logging.

        Args:
            cards: 输入卡列表 / Input cards.

        Returns:
            多行说明字符串 / Multi-line explanation string.
        """
        selected, scored = self.select_with_score(cards)
        lines: list[str] = [
            f"Best combo total_score={scored.total_score:.2f}",
            "Play order:",
        ]
        for i, info in enumerate(scored.cards, start=1):
            lines.append(
                f"  {i}. slot={info.index} color={info.color} "
                f"np={info.is_np} servant={info.servant_id!r} "
                f"crit={info.crit_stars} class_adv={info.class_advantage}"
            )
        lines.append("Breakdown:")
        # 优先展示关键分项 / Prefer key combo components first
        priority_keys = (
            "single_sum",
            "brave_chain",
            "color_chain",
            "first_card",
            "total",
        )
        shown: set[str] = set()
        for key in priority_keys:
            if key in scored.breakdown:
                lines.append(f"  {key}: {scored.breakdown[key]:.2f}")
                shown.add(key)
        for key, value in sorted(scored.breakdown.items()):
            if key in shown:
                continue
            lines.append(f"  {key}: {value:.2f}")

        # 若 selected 与 scored.cards 索引对应，补充类型提示
        _ = selected  # 原对象列表已用于选择；explain 以 CardInfo 为准
        return "\n".join(lines)
