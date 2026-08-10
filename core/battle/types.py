"""战斗决策域类型 / Domain types for battle card decision.

纯数据结构，无 I/O。支持本地 CardInfo 与 vision 层 CommandCard 的适配。
Pure data structures with no I/O. Adapts local CardInfo and vision CommandCard.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any


@dataclass
class CardInfo:
    """指令卡评分用信息 / Card fields used by the scorer.

    Attributes:
        index: 卡槽下标（通常 0–4）/ Slot index (typically 0–4).
        color: 卡色 ``buster`` / ``arts`` / ``quick`` / ``unknown``。
        is_np: 是否宝具卡 / Whether this is a Noble Phantasm card.
        servant_id: 从者标识；Brave Chain 依赖非 None 且相同。
            Servant id; Brave Chain requires non-None and identical ids.
        crit_stars: 暴击星数量（若可检测）/ Critical star count if available.
        class_advantage: 是否职阶克制 / Class advantage flag if detectable.
        class_disadvantage: 是否职阶被克 / Class disadvantage flag.
        attribute_advantage: 是否属性克制 / Attribute advantage flag.
        attribute_disadvantage: 是否属性被克 / Attribute disadvantage flag.
    """

    index: int
    color: str  # buster / arts / quick / unknown
    is_np: bool = False
    servant_id: str | None = None
    crit_stars: int = 0
    class_advantage: bool = False
    class_disadvantage: bool = False
    attribute_advantage: bool = False
    attribute_disadvantage: bool = False


@dataclass
class ScoredCombo:
    """三卡有序组合的评分结果 / Scored ordered 3-card combination.

    Attributes:
        cards: 按出牌顺序的 3 张卡 / Three cards in play order.
        total_score: 总分 / Aggregate score.
        breakdown: 分项得分（调试用）/ Named score components for debug.
    """

    cards: list[CardInfo]
    total_score: float
    breakdown: dict[str, float] = field(default_factory=dict)


def _normalize_color(color: Any) -> str:
    """将颜色值规范为小写字符串 / Normalize color to lowercase str."""
    if color is None:
        return "unknown"
    # Enum / CardColor 等：优先用 .value / Prefer .value for enums
    if hasattr(color, "value") and not isinstance(color, (str, bytes)):
        color = color.value
    text = str(color).strip().lower()
    # 兼容 "CardColor.BUSTER" 这类完整名 / Handle fully-qualified enum names
    if "." in text:
        text = text.rsplit(".", 1)[-1]
    if text not in {"buster", "arts", "quick", "unknown"}:
        return "unknown"
    return text


def to_card_info(card: Any) -> CardInfo:
    """将任意卡对象适配为 :class:`CardInfo`。

    Adapt an arbitrary card object to :class:`CardInfo`.

    支持：
    - 已是 :class:`CardInfo`（原样返回）
    - ``core.vision.types.CommandCard``（若存在）
    - 具备同名属性的 duck-typed 对象 / 简单 dict

    Args:
        card: 输入卡对象 / Input card-like object.

    Returns:
        标准化的 :class:`CardInfo`。

    Raises:
        TypeError: 无法从输入提取必要字段。
    """
    if isinstance(card, CardInfo):
        return card

    # dict 适配 / dict adapter
    if isinstance(card, dict):
        return CardInfo(
            index=int(card.get("index", card.get("slot", 0))),
            color=_normalize_color(card.get("color", "unknown")),
            is_np=bool(card.get("is_np", card.get("is_noble_phantasm", False))),
            servant_id=card.get("servant_id"),
            crit_stars=int(card.get("crit_stars", 0) or 0),
            class_advantage=bool(card.get("class_advantage", False)),
            class_disadvantage=bool(card.get("class_disadvantage", False)),
            attribute_advantage=bool(card.get("attribute_advantage", False)),
            attribute_disadvantage=bool(card.get("attribute_disadvantage", False)),
        )

    # 属性适配：CommandCard 或 mock / attribute adapter
    try:
        index = getattr(card, "index", None)
        if index is None:
            index = getattr(card, "slot", 0)
        color = getattr(card, "color", "unknown")
        is_np = bool(
            getattr(card, "is_np", None)
            if getattr(card, "is_np", None) is not None
            else getattr(card, "is_noble_phantasm", False)
        )
        servant_id = getattr(card, "servant_id", None)
        crit_stars = int(getattr(card, "crit_stars", 0) or 0)
        class_advantage = bool(getattr(card, "class_advantage", False))
        class_disadvantage = bool(getattr(card, "class_disadvantage", False))
        attribute_advantage = bool(getattr(card, "attribute_advantage", False))
        attribute_disadvantage = bool(getattr(card, "attribute_disadvantage", False))
        return CardInfo(
            index=int(index),
            color=_normalize_color(color),
            is_np=is_np,
            servant_id=str(servant_id) if servant_id is not None else None,
            crit_stars=crit_stars,
            class_advantage=class_advantage,
            class_disadvantage=class_disadvantage,
            attribute_advantage=attribute_advantage,
            attribute_disadvantage=attribute_disadvantage,
        )
    except (TypeError, ValueError, AttributeError) as exc:
        raise TypeError(
            f"Cannot convert {type(card)!r} to CardInfo: {exc}"
        ) from exc
