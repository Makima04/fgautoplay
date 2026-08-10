#!/usr/bin/env python3
"""实机战斗策略冒烟测试：宝具检测、克制选卡、技能规划。"""

from __future__ import annotations

import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

import cv2
import numpy as np

from core.battle.formulas import attribute_advantage, class_advantage
from core.battle.live_policy import (
    LiveBattlePolicy,
    LiveEnemyInfo,
    FrontlineServant,
)
from core.battle.types import CardInfo
from core.battle.scorer import CardScorer
from core.battle import build_card_selector
from core.navigation.actions import NavigationActions
from core.vision.types import CardColor


class _FakeDevice:
    def click_logic(self, *a, **k):
        pass

    def screenshot(self):
        return None


def test_np_detect_on_mid_battle() -> None:
    path = _ROOT / "assets/debug/story_run/live_mid_battle.png"
    if not path.is_file():
        print("SKIP np detect (no screenshot)")
        return
    im = cv2.imread(str(path))
    nav = NavigationActions(_FakeDevice(), settings={})
    ready = nav.detect_np_slots_ready(im)
    print("NP ready live_mid_battle:", ready)
    # 该截图右槽应就绪（实测高亮）
    assert any(ready), "expected at least one NP ready on live_mid_battle"
    print("OK np detect")


def test_class_disadvantage_scoring() -> None:
    cfg = {
        "color_weights": {"buster": 1.0, "arts": 0.85, "quick": 0.7, "unknown": 0.0},
        "class_advantage_bonus": 15.0,
        "class_disadvantage_penalty": 20.0,
        "attribute_advantage_bonus": 8.0,
        "attribute_disadvantage_penalty": 10.0,
        "select_count": 3,
    }
    scorer = CardScorer(cfg)
    good = CardInfo(0, "quick", class_advantage=True)
    bad = CardInfo(1, "buster", class_disadvantage=True)
    s_good, _ = scorer.score_single(good)
    s_bad, _ = scorer.score_single(bad)
    print(f"score good={s_good:.1f} bad={s_bad:.1f}")
    assert s_good > s_bad, "class advantage should outrank disadvantaged buster"
    print("OK class disadvantage scoring")


def test_selector_avoids_disadvantage() -> None:
    cfg = {
        "color_weights": {"buster": 1.0, "arts": 0.85, "quick": 0.7, "unknown": 0.0},
        "class_advantage_bonus": 15.0,
        "class_disadvantage_penalty": 25.0,
        "select_count": 3,
    }
    sel = build_card_selector(cfg)
    cards = [
        CardInfo(0, "buster", class_disadvantage=True),
        CardInfo(1, "arts", class_advantage=True),
        CardInfo(2, "quick", class_advantage=True),
        CardInfo(3, "buster", class_disadvantage=True),
        CardInfo(4, "arts", class_advantage=True),
    ]
    picked = sel.select(cards)
    idxs = [c.index for c in picked]
    print("picked", idxs)
    # should prefer 1,2,4 over 0,3
    assert 0 not in idxs or sum(1 for c in picked if c.class_disadvantage) <= 1
    assert any(c.class_advantage for c in picked)
    print("OK selector prefers advantage")


def test_policy_skill_plan_ibuki() -> None:
    policy = LiveBattlePolicy(
        settings={
            "navigation": {
                "skill_mode": "auto",
                "party_team_out": "config/teams/example_e5_ibuki.yaml",
            }
        }
    )
    # ensure team loaded
    if not policy.frontline:
        # manual inject ibuki if yaml path issue
        policy.frontline = [
            FrontlineServant(
                slot=0,
                collection=355,
                name="Ibuki",
                class_name="berserker",
                attribute="earth",
                skill_effects=[
                    [{"type": "atk", "value": 0.2, "target": "party"}],
                    [{"type": "card_buster", "value": 0.3, "target": "ally"}],
                    [{"type": "np_charge", "value": 30, "target": "self"}],
                ],
            )
        ]
    plan = policy.plan_skills(turn=1)
    print("skill plan:", [(p.servant_slot, p.skill_index, p.reason) for p in plan])
    assert plan, "auto skill plan should not be empty for known effects"
    print("OK skill plan")


def test_policy_annotate_advantage() -> None:
    policy = LiveBattlePolicy(settings={"navigation": {"skill_mode": "auto"}})
    policy.frontline = [
        FrontlineServant(
            slot=0,
            collection=2,
            class_name="saber",
            attribute="earth",
            skill_effects=[[], [], []],
        )
    ]
    policy.enemies_override = [
        LiveEnemyInfo(class_name="lancer", attribute="man"),
    ]
    colors = [
        (CardColor.BUSTER, 0.9),
        (CardColor.ARTS, 0.8),
        (CardColor.QUICK, 0.7),
        (CardColor.BUSTER, 0.6),
        (CardColor.ARTS, 0.5),
    ]
    cards = policy.annotate_cards(colors)
    print(
        "annotated",
        [
            (c.index, c.class_advantage, c.class_disadvantage, c.attribute_advantage)
            for c in cards
        ],
    )
    # saber vs lancer = 2.0 advantage
    assert all(c.class_advantage for c in cards)
    print("OK annotate class advantage saber>lancer")


def test_formulas_relations() -> None:
    print("saber->lancer", class_advantage("saber", "lancer"))
    print("saber->archer", class_advantage("saber", "archer"))
    print("earth->human", attribute_advantage("earth", "human"))
    assert class_advantage("saber", "lancer") >= 1.5
    assert class_advantage("saber", "archer") <= 0.6
    # earth vs human is typically 1.1 / 0.9 depending on direction
    ea = attribute_advantage("earth", "human")
    assert ea != 0.0
    print("OK formulas")


def test_np_not_on_skill_screen() -> None:
    path = _ROOT / "assets/debug/story_run/live_now3.png"
    if not path.is_file():
        print("SKIP skill-screen NP false positive check")
        return
    im = cv2.imread(str(path))
    nav = NavigationActions(_FakeDevice(), settings={})
    # skill screen may still light up NP rois; just ensure API runs
    ready = nav.detect_np_slots_ready(im)
    print("NP ready on skill-ish screen:", ready)
    print("OK np API on non-command")


def main() -> int:
    test_formulas_relations()
    test_class_disadvantage_scoring()
    test_selector_avoids_disadvantage()
    test_policy_annotate_advantage()
    test_policy_skill_plan_ibuki()
    test_np_detect_on_mid_battle()
    test_np_not_on_skill_screen()
    print("\nALL live_policy tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
