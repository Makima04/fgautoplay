#!/usr/bin/env python3
"""指令卡评分模块冒烟测试 / Smoke test for battle card scoring.

用法 / Usage:
    python scripts/test_card_scoring.py
"""

from __future__ import annotations

import sys
from pathlib import Path

# 保证可从项目根导入 core / Ensure project root is on sys.path
_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from core.battle import CardInfo, CardScorer, CardSelector, build_card_selector


def sample_config() -> dict:
    """与 card_priority.yaml 同形的示例配置 / Sample config shaped like YAML."""
    return {
        "color_weights": {
            "buster": 1.0,
            "arts": 0.85,
            "quick": 0.7,
            "unknown": 0.0,
        },
        "np_card_bonus": 50.0,
        "servant_priority": {
            "default": 1.0,
            "s1": 1.2,
            "s2": 1.0,
        },
        "chain_bonuses": {
            "brave_chain": 30.0,
            "color_chain": 20.0,
            "first_card": {
                "buster": 10.0,
                "arts": 8.0,
                "quick": 5.0,
                "unknown": 0.0,
            },
        },
        "crit_star_weight": 0.5,
        "class_advantage_bonus": 15.0,
        "select_count": 3,
    }


def make_five_cards() -> list[CardInfo]:
    """构造 5 张 mock 卡：2 Buster 同从者 + 1 Arts + 2 Quick。

    Five mock cards: 2 buster same servant, 1 arts, 2 quick.
    """
    return [
        CardInfo(index=0, color="buster", servant_id="s1", crit_stars=2),
        CardInfo(index=1, color="buster", servant_id="s1", crit_stars=0),
        CardInfo(index=2, color="arts", servant_id="s2", crit_stars=1),
        CardInfo(index=3, color="quick", servant_id="s2", crit_stars=0),
        CardInfo(index=4, color="quick", servant_id="s3", crit_stars=3),
    ]


def test_basic_selection() -> None:
    """打印最优选择与分项，并做基础断言。"""
    cfg = sample_config()
    scorer = CardScorer(cfg)
    selector = CardSelector(scorer, select_count=3)
    cards = make_five_cards()

    selected, scored = selector.select_with_score(cards)

    print("=== Basic selection ===")
    print(selector.explain(cards))
    print()
    print(f"Selected originals: {[c.index for c in selected]}")
    print(f"Total score: {scored.total_score:.2f}")
    print(f"Breakdown: {scored.breakdown}")

    assert len(selected) == 3
    assert scored.total_score > 0
    # factory 路径 / factory path
    sel2 = build_card_selector(cfg)
    assert isinstance(sel2, CardSelector)
    assert len(sel2.select(cards)) == 3
    assert hasattr(sel2, "select_cards")
    print("basic selection OK")


def test_brave_chain_preferred() -> None:
    """当 Brave 权重足够高时，优先三张同从者。

    With high brave_chain weight, prefer three cards from the same servant.
    """
    # 三张 s1（不同色）+ 两张高色权异从者，Brave 很大时应选 s1 三张
    # Three s1 (mixed colors) + two high-color other servants
    cards = [
        CardInfo(index=0, color="quick", servant_id="hero"),
        CardInfo(index=1, color="arts", servant_id="hero"),
        CardInfo(index=2, color="buster", servant_id="hero"),
        CardInfo(index=3, color="buster", servant_id="other", crit_stars=10),
        CardInfo(index=4, color="buster", servant_id="other2", crit_stars=10),
    ]

    # 低 Brave：可能更偏高色/暴击卡
    low_brave_cfg = sample_config()
    low_brave_cfg["chain_bonuses"]["brave_chain"] = 0.0
    low_brave_cfg["chain_bonuses"]["color_chain"] = 0.0
    low_selector = build_card_selector(low_brave_cfg)
    low_sel, low_scored = low_selector.select_with_score(cards)

    # 高 Brave：应拿满 hero 三张
    high_brave_cfg = sample_config()
    high_brave_cfg["chain_bonuses"]["brave_chain"] = 1000.0
    high_brave_cfg["chain_bonuses"]["color_chain"] = 0.0
    high_selector = build_card_selector(high_brave_cfg)
    high_sel, high_scored = high_selector.select_with_score(cards)

    print("=== Brave chain preference ===")
    print("Low brave selection:", [c.index for c in low_sel], "score=", low_scored.total_score)
    print(low_selector.explain(cards))
    print()
    print("High brave selection:", [c.index for c in high_sel], "score=", high_scored.total_score)
    print(high_selector.explain(cards))

    high_ids = {c.servant_id for c in high_sel}
    assert high_ids == {"hero"}, f"expected all hero, got {high_ids}"
    assert high_scored.breakdown.get("brave_chain", 0) == 1000.0
    assert high_scored.total_score > low_scored.total_score
    print("brave chain preferred OK")


def test_color_chain_and_first_card() -> None:
    """色链与首卡加成计入总分。"""
    cfg = sample_config()
    scorer = CardScorer(cfg)
    three_buster = [
        CardInfo(index=0, color="buster", servant_id="a"),
        CardInfo(index=1, color="buster", servant_id="b"),
        CardInfo(index=2, color="buster", servant_id="c"),
    ]
    scored = scorer.score_combo(three_buster)
    assert scored.breakdown["color_chain"] == 20.0
    assert scored.breakdown["first_card"] == 10.0  # buster first
    assert scored.breakdown["brave_chain"] == 0.0
    print("=== Color chain + first card ===")
    print(scored)
    print("color chain / first card OK")


def test_to_card_info_duck() -> None:
    """duck-typed 对象与 dict 可适配。"""
    from core.battle.types import to_card_info

    class FakeCard:
        def __init__(self) -> None:
            self.index = 2
            self.color = "Arts"
            self.is_np = True
            self.servant_id = "x"
            self.crit_stars = 5
            self.class_advantage = True

    info = to_card_info(FakeCard())
    assert info.color == "arts"
    assert info.is_np is True
    assert info.crit_stars == 5

    info2 = to_card_info({"index": 1, "color": "QUICK", "servant_id": "y"})
    assert info2.color == "quick"
    assert info2.servant_id == "y"
    print("to_card_info duck typing OK")


def main() -> None:
    test_to_card_info_duck()
    test_basic_selection()
    test_brave_chain_preferred()
    test_color_chain_and_first_card()
    print()
    print("All card scoring tests passed.")


if __name__ == "__main__":
    main()
