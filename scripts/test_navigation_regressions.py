#!/usr/bin/env python3
"""Offline regressions for support filtering and live navigation recovery."""

from __future__ import annotations

import sys
from pathlib import Path
from unittest.mock import patch

import cv2

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core.battle.live_policy import (  # noqa: E402
    FrontlineServant,
    LiveBattlePolicy,
    LiveEnemyInfo,
    SkillPlanItem,
)
from core.navigation.actions import NavigationActions
from core.navigation.flow import StoryFlowController  # noqa: E402
from core.support.selector import SupportSelector, _FaceHit  # noqa: E402
from core.vision.types import CardColor  # noqa: E402

FIXTURES = ROOT / "tests" / "fixtures"


class _FakeNav:
    def __init__(self) -> None:
        self.clicks: list[tuple[str, object]] = []
        self.colors = [(CardColor.UNKNOWN, 0.0)] * 5

    def classify_card_colors_hsv(self, image):
        return self.colors

    def play_command_cards(self, image, **kwargs):
        self.clicks.append(("cards", kwargs))
        return 3

    def click_template(self, image, names, threshold=0.0):
        self.clicks.append(("template", (tuple(names), threshold)))
        return False

    def click_xy(self, x, y, **kwargs):
        self.clicks.append(("xy", (x, y)))
        return True

    def click_named(self, name, **kwargs):
        self.clicks.append(("named", name))
        return True

    def screenshot(self):
        return cv2.imread(str(FIXTURES / "story_skip_unknown.jpg"))


def _servant(slot: int, collection: int, cls: str, attr: str) -> FrontlineServant:
    return FrontlineServant(
        slot=slot,
        collection=collection,
        name=str(collection),
        class_name=cls,
        attribute=attr,
        skill_effects=[[], [], []],
    )


def test_support_known_failure_is_not_relaxed() -> None:
    selector = object.__new__(SupportSelector)
    selector.face_threshold = 0.55
    selector.min_level = 80
    selector.skill_min = [10, 10, 10]
    selector.require_stats = False
    hit = _FaceHit(0.95, (50, 100), (100, 100), "face", 80, 240)
    selector._match_faces_in_image = lambda image: [hit]
    image = cv2.imread(str(FIXTURES / "battle_wave1.jpg"))
    with (
        patch("core.support.selector.read_level_from_row", return_value=77),
        patch("core.support.selector.read_skills_from_row", return_value=[10, 10, 10]),
    ):
        found, level, skills, reason = selector.find_best_candidate(image)
    assert found is None
    assert level is None and skills is None
    assert reason == "level_77<80"


def test_mixed_frontline_unknown_cards_stay_neutral() -> None:
    policy = LiveBattlePolicy(settings={})
    policy.frontline = [
        _servant(0, 1, "saber", "earth"),
        _servant(1, 2, "archer", "sky"),
    ]
    policy.enemies_override = [LiveEnemyInfo(class_name="lancer", attribute="human")]
    colors = [(CardColor.BUSTER, 0.9)] * 5

    unknown = policy.annotate_cards(colors)
    assert not any(card.class_advantage for card in unknown)
    assert not any(card.class_disadvantage for card in unknown)
    assert not any(card.attribute_advantage for card in unknown)

    known = policy.annotate_cards(colors[:1], servant_ids=["1"])
    assert known[0].class_advantage
    assert known[0].attribute_advantage


def test_wave_indicator_synchronizes_policy() -> None:
    policy = LiveBattlePolicy(settings={})
    policy.quest_waves = [[], [], []]
    wave1 = cv2.imread(str(FIXTURES / "battle_wave1.jpg"))
    wave3 = cv2.imread(str(FIXTURES / "battle_wave3.jpg"))
    assert policy.detect_wave_number(wave1) == 1
    assert policy.detect_wave_number(wave3) == 3
    assert not policy.on_wave_seen(1)
    assert policy.on_wave_seen(3)
    assert policy.wave_index == 2

    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    flow._live_policy = policy
    with patch("core.navigation.flow.time.sleep"):
        flow.act_result(wave3)
    assert policy.wave_index == 2, "result ticks must not advance the battle wave"


def test_unknown_battle_recovers_cards_and_story() -> None:
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    flow.phase = "battle"
    flow._live_policy = LiveBattlePolicy(settings={})

    card_frame = cv2.imread(str(FIXTURES / "battle_cards_unknown.jpg"))
    nav.colors = [(CardColor.ARTS, 0.9)] * 5
    with patch("core.navigation.flow.time.sleep"):
        action = flow.recover_battle_unknown(card_frame)
    assert action == "battle_unknown_cards"
    assert any(kind == "cards" for kind, _ in nav.clicks)

    story = cv2.imread(str(FIXTURES / "story_skip_unknown.jpg"))
    assert flow._looks_like_story_skip_frame(story)
    with patch.object(flow, "act_story", return_value="story_skip") as act_story:
        assert flow.recover_battle_unknown(story) == "story_skip"
    act_story.assert_called_once_with(story)


def test_unknown_battle_recovery_is_bounded() -> None:
    nav = _FakeNav()
    flow = StoryFlowController(
        nav,
        settings={
            "navigation": {
                "enabled": True,
                "max_battle_unknown_attempts": 1,
            }
        },
    )
    flow.phase = "battle"
    flow.popup_dismiss_attempts = 4
    image = cv2.imread(str(FIXTURES / "battle_wave1.jpg"))
    with patch("core.navigation.flow.time.sleep"):
        try:
            flow.recover_battle_unknown(image)
        except RuntimeError as exc:
            assert "recovery exhausted" in str(exc)
        else:
            raise AssertionError("battle UNKNOWN recovery must fail at its configured limit")


def test_skill_points_match_live_layout_and_skip_self_target() -> None:
    """技能中心不能落到人物立绘；自身技能不能追加目标点击。"""

    class _Device:
        def __init__(self) -> None:
            self.clicks: list[tuple[float, float]] = []

        def click_logic(self, x, y, **kwargs):
            self.clicks.append((x, y))

        def get_design_size(self):
            return (1920, 1080)

    device = _Device()
    nav = NavigationActions(device, settings={"navigation": {}})
    with patch("core.navigation.actions.time.sleep"):
        clicked = nav.use_frontline_skills(
            cv2.imread(str(FIXTURES / "battle_wave1.jpg")),
            force=True,
            plan=[SkillPlanItem(2, 0, target_slot=None, reason="self")],
        )
    assert clicked == 1
    assert device.clicks == [(1064, 869)]

    policy = LiveBattlePolicy(settings={"navigation": {"skill_mode": "auto"}})
    policy.frontline = [
        FrontlineServant(
            slot=0,
            collection=1,
            class_name="saber",
            attribute="earth",
            skill_effects=[[{"type": "atk", "value": 0.2, "target": "self"}], [], []],
        )
    ]
    plan = policy.plan_skills(turn=1)
    assert plan and plan[0].target_slot is None


def main() -> int:
    test_support_known_failure_is_not_relaxed()
    test_mixed_frontline_unknown_cards_stay_neutral()
    test_wave_indicator_synchronizes_policy()
    test_unknown_battle_recovers_cards_and_story()
    test_unknown_battle_recovery_is_bounded()
    test_skill_points_match_live_layout_and_skip_self_target()
    print("ALL navigation regression tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
