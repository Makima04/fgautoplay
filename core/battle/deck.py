"""指令卡牌组引擎 / Command card deck engine.

规则（MVP）：
- 前线 3 人各 5 张指令卡 → 合计 15 张
- 开局（或重建）洗牌一次；每回合从剩余牌中发 5 张
- 剩余为空时，按当前前线重建 15 张并重新洗牌
- 从者退场时重建牌组
"""

from __future__ import annotations

import random
from dataclasses import dataclass
from typing import TYPE_CHECKING, Iterable, Sequence

from core.battle.formulas import CardColor

if TYPE_CHECKING:
    from core.battle.units import ServantCombatant

# Atlas CardType → 卡色 / Atlas card type id → color name
# 1=Arts, 2=Buster, 3=Quick, 4=Extra
CARD_COLOR_FROM_ATLAS: dict[str | int, CardColor] = {
    1: "arts",
    2: "buster",
    3: "quick",
    4: "extra",
    "1": "arts",
    "2": "buster",
    "3": "quick",
    "4": "extra",
    "arts": "arts",
    "buster": "buster",
    "quick": "quick",
    "extra": "extra",
    "a": "arts",
    "b": "buster",
    "q": "quick",
}


def parse_card_type(raw: str | int | None) -> CardColor:
    """Atlas 卡类型 → ``arts`` / ``buster`` / ``quick`` / ``extra`` / ``unknown``。"""
    if raw is None:
        return "unknown"
    key: str | int = raw if isinstance(raw, int) else str(raw).strip().lower()
    return CARD_COLOR_FROM_ATLAS.get(key, "unknown")


@dataclass(frozen=True)
class CommandCard:
    """单张指令卡 / One command card in the deck or hand.

    Attributes:
        servant_slot: 队伍槽位 0–5（前线通常 0–2）
        servant_id: 从者 id（collectionNo 或内部 id 字符串）
        color: 卡色
        card_index_in_servant: 该从者 5 张卡中的下标 0–4
        is_np: 是否宝具卡（宝具不进牌库，仅用于出牌决议）
    """

    servant_slot: int
    servant_id: str
    color: CardColor
    card_index_in_servant: int = 0
    is_np: bool = False

    def key(self) -> tuple[int, int, bool]:
        return (self.servant_slot, self.card_index_in_servant, self.is_np)


def build_deck_from_frontline(
    servants: Sequence[ServantCombatant | None],
) -> list[CommandCard]:
    """从前线从者构建最多 15 张指令卡列表（不含宝具）。

    每个存活从者贡献 ``servant.cards`` 中的 5 张（不足则按已有卡补齐）。
    """
    deck: list[CommandCard] = []
    for slot, svt in enumerate(servants):
        if svt is None or not getattr(svt, "is_alive", True):
            continue
        colors = list(getattr(svt, "cards", []) or [])
        if not colors:
            # 默认 QQABB 兜底
            colors = ["quick", "quick", "arts", "buster", "buster"]
        # 补齐 / 截断到 5
        while len(colors) < 5:
            colors.append(colors[-1] if colors else "buster")
        colors = colors[:5]
        sid = str(getattr(svt, "servant_id", getattr(svt, "collection_no", slot)))
        for i, c in enumerate(colors):
            color: CardColor
            if isinstance(c, str) and c in ("arts", "buster", "quick", "extra", "unknown"):
                color = c  # type: ignore[assignment]
            else:
                color = parse_card_type(c)
            deck.append(
                CommandCard(
                    servant_slot=slot,
                    servant_id=sid,
                    color=color,
                    card_index_in_servant=i,
                    is_np=False,
                )
            )
    return deck


class CommandDeck:
    """15 张指令卡牌组：洗牌 / 发手牌 / 空时重洗 / 退场重建。"""

    def __init__(
        self,
        servants: Sequence[ServantCombatant | None] | None = None,
        seed: int | None = None,
        cards: Iterable[CommandCard] | None = None,
    ) -> None:
        self.seed = seed
        self._rng = random.Random(seed)
        self._servants: list[ServantCombatant | None] = list(servants or [])
        if cards is not None:
            self._full: list[CommandCard] = list(cards)
        else:
            self._full = build_deck_from_frontline(self._servants)
        self._remaining: list[CommandCard] = list(self._full)
        self.shuffle()

    @property
    def remaining(self) -> list[CommandCard]:
        """当前未发出的牌（副本）。"""
        return list(self._remaining)

    @property
    def remaining_count(self) -> int:
        return len(self._remaining)

    @property
    def full_size(self) -> int:
        return len(self._full)

    def shuffle(self) -> None:
        """洗当前剩余牌堆。"""
        self._rng.shuffle(self._remaining)

    def deal_hand(self, n: int = 5) -> list[CommandCard]:
        """从剩余牌发 ``n`` 张；不足则先 reshuffle 再发。"""
        if len(self._remaining) < n:
            self.reshuffle_when_empty()
        if len(self._remaining) < n:
            # 前线不足 3 人时可能少于 15，尽量发
            hand = self._remaining[:n]
            self._remaining = self._remaining[len(hand) :]
            return list(hand)
        hand = self._remaining[:n]
        self._remaining = self._remaining[n:]
        return list(hand)

    def reshuffle_when_empty(self) -> None:
        """剩余为空（或不足）时，按当前前线重建完整牌组并洗牌。"""
        if self._servants:
            self._full = build_deck_from_frontline(self._servants)
        self._remaining = list(self._full)
        self.shuffle()

    def on_servant_death(
        self,
        servants: Sequence[ServantCombatant | None] | None = None,
    ) -> None:
        """从者退场后重建牌组（丢弃旧剩余，按新前线洗牌）。"""
        if servants is not None:
            self._servants = list(servants)
        self._full = build_deck_from_frontline(self._servants)
        self._remaining = list(self._full)
        self.shuffle()

    def update_frontline(self, servants: Sequence[ServantCombatant | None]) -> None:
        """仅更新前线引用，不立刻重建（下次 reshuffle / death 时生效）。"""
        self._servants = list(servants)
