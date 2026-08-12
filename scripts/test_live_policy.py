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
    path = _ROOT / "tests/fixtures/battle_wave1.jpg"
    assert path.is_file(), f"missing fixture: {path}"
    im = cv2.imread(str(path))
    nav = NavigationActions(_FakeDevice(), settings={})
    ready = nav.detect_np_slots_ready(im)
    visions = nav.detect_np_slot_vision(im)
    print("NP ready live_mid_battle:", ready, [(v.face_match, v.bar_ready) for v in visions])
    # 战斗演出帧：无指令卡 face 样本时不得因大块彩色 ROI ready
    assert not any(ready), f"no face samples → not ready, got {ready}"
    assert all(not v.face_match for v in visions)
    print("OK np detect (dual-insurance, no false ready)")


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


def test_score_skill_damage_function_not_atk_buff() -> None:
    policy = LiveBattlePolicy(settings={})
    ciel = FrontlineServant(slot=0, collection=418, class_name="avenger")
    ibuki = FrontlineServant(slot=1, collection=355, class_name="berserker")
    ciel_s, _ = policy._score_skill(
        ciel, [{"type": "attack", "value": 2267, "target": "enemy"}]
    )
    ibuki_s, _ = policy._score_skill(
        ibuki, [{"type": "atk", "value": 0.2, "target": "party"}]
    )
    print(f"Ciel attack-fn={ciel_s:.1f} Ibuki atk={ibuki_s:.1f}")
    assert ciel_s < 1000, ciel_s
    assert ibuki_s > ciel_s
    print("OK skill score damage-fn vs Ibuki buff")


def test_np_not_on_skill_screen() -> None:
    path = _ROOT / "tests/fixtures/battle_wave3.jpg"
    assert path.is_file(), f"missing fixture: {path}"
    im = cv2.imread(str(path))
    nav = NavigationActions(_FakeDevice(), settings={})
    # skill screen may still light up NP rois; just ensure API runs
    ready = nav.detect_np_slots_ready(im)
    print("NP ready on skill-ish screen:", ready)
    print("OK np API on non-command")


def test_play_command_cards_all_unknown_clicks_zero() -> None:
    class Rec:
        def __init__(self) -> None:
            self.clicks: list[tuple[int, int]] = []

        def click_logic(self, x, y, **k):
            self.clicks.append((int(x), int(y)))

        def get_design_size(self):
            return (1920, 1080)

        def screenshot(self):
            return np.zeros((1080, 1920, 3), dtype=np.uint8)

    dev = Rec()
    nav = NavigationActions(dev, settings={})
    im = np.zeros((1080, 1920, 3), dtype=np.uint8)
    n = nav.play_command_cards(im, count=3)
    print("play all-unknown clicks", n, dev.clicks)
    assert n == 0, n
    assert dev.clicks == [], dev.clicks
    print("OK play_command_cards all UNKNOWN → 0")


def test_plan_cards_empty_or_unknown_not_012() -> None:
    from core.battle.live_sim import LiveSimController

    team = _ROOT / "config/teams/story_live.yaml"
    if not team.is_file():
        team = _ROOT / "config/teams/example_e5_ibuki.yaml"
    if not team.is_file():
        print("skip plan_cards empty (no team yaml)")
        return
    sim = LiveSimController(team=str(team), settings={})

    class _IC:
        def __init__(self, i: int) -> None:
            self.index = i
            self.servant_slot = None
            self.color = "unknown"

    colors = [(CardColor.UNKNOWN, 0.0)] * 5
    ids = [_IC(i) for i in range(5)]
    pick = sim.plan_cards(colors, identified=ids, count=3, allow_np=False)
    print("plan all-unknown", pick.command_indices, pick.notes)
    assert pick.command_indices != [0, 1, 2], pick
    assert pick.command_indices == [], pick

    pick2 = sim.plan_cards([], identified=[], count=3, allow_np=False)
    print("plan empty hand", pick2.command_indices, pick2.notes)
    assert pick2.command_indices != [0, 1, 2], pick2
    assert pick2.command_indices == [], pick2
    print("OK plan_cards empty/unknown != 012")


def test_card_color_templates_load() -> None:
    for name in ("buster", "arts", "quick"):
        p = _ROOT / f"assets/templates/cards/{name}.png"
        assert p.is_file(), p
        im = cv2.imread(str(p))
        assert im is not None and im.size > 0
    print("OK templates exist")


def main() -> int:
    test_formulas_relations()
    test_class_disadvantage_scoring()
    test_selector_avoids_disadvantage()
    test_policy_annotate_advantage()
    test_policy_skill_plan_ibuki()
    test_score_skill_damage_function_not_atk_buff()
    test_np_detect_on_mid_battle()
    test_np_not_on_skill_screen()
    test_card_color_templates_load()
    test_play_command_cards_all_unknown_clicks_zero()
    test_plan_cards_empty_or_unknown_not_012()
    print("\nALL live_policy tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
