#!/usr/bin/env python3
"""Offline regressions for support filtering and live navigation recovery."""

from __future__ import annotations

import sys
from pathlib import Path
from unittest.mock import Mock, patch

import cv2
import numpy as np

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
from core.navigation.flow import BattlePhase, StoryFlowController  # noqa: E402
from core.state_machine.context import StateContext  # noqa: E402
from core.state_machine.handlers import BattleCommandHandler, UnknownHandler  # noqa: E402
from core.state_machine.states import State  # noqa: E402
from core.support.selector import SupportSelector, _FaceHit  # noqa: E402
from core.vision.screen_classifier import ScreenState  # noqa: E402
from core.vision.types import CardColor, GameState, VisionFrame  # noqa: E402

FIXTURES = ROOT / "tests" / "fixtures"


class _FakeNav:
    def __init__(self) -> None:
        self.clicks: list[tuple[str, object]] = []
        self.colors = [(CardColor.UNKNOWN, 0.0)] * 5
        self.card_clicks = [
            (270, 800),
            (620, 800),
            (970, 800),
            (1320, 800),
            (1670, 800),
        ]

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

    def find_template(self, image, name, threshold=0.0):
        return None

    def click_attack(self, image=None):
        self.clicks.append(("attack", None))
        return True

    def use_frontline_skills(self, image, **kwargs):
        self.clicks.append(("skills", kwargs))
        return 1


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
    """UNKNOWN 恢复：看似手牌也只 wait reclassify，禁止出卡（防演出误点）。"""
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    flow.phase = "battle"
    flow._live_policy = LiveBattlePolicy(settings={})

    card_frame = cv2.imread(str(FIXTURES / "battle_cards_unknown.jpg"))
    nav.colors = [(CardColor.ARTS, 0.9)] * 5
    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(flow, "_looks_like_black_transition", return_value=False),
        patch.object(flow, "_looks_like_command_hand", return_value=True),
        patch.object(flow, "_looks_like_status_panel", return_value=False),
        patch.object(flow, "_command_hand_is_degenerate", return_value=False),
    ):
        action = flow.recover_battle_unknown(card_frame)
    assert action == "battle_unknown_hand_wait", action
    # 不得在 UNKNOWN 恢复路径出卡；真出卡交给 BATTLE_COMMAND handler
    assert not any(kind == "cards" for kind, _ in nav.clicks)

    story = cv2.imread(str(FIXTURES / "story_skip_unknown.jpg"))
    assert flow._looks_like_story_skip_frame(story)
    with (
        patch.object(flow, "act_story", return_value="story_skip") as act_story,
        patch.object(flow, "_looks_like_black_transition", return_value=False),
    ):
        assert flow.recover_battle_unknown(story) == "story_skip"
    act_story.assert_called_once_with(story)


def test_unknown_battle_black_screen_only_waits() -> None:
    """波次间黑屏只等待，不点卡/宝具/状态 X。"""
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    flow.phase = "battle"
    black = np.zeros((1080, 1920, 3), dtype=np.uint8)
    with patch("core.navigation.flow.time.sleep"):
        action = flow.recover_battle_unknown(black)
    assert action == "battle_unknown_black_wait"
    assert nav.clicks == []
    assert flow.battle_unknown_attempts == 0  # 黑屏不计失败次数


def test_unknown_battle_recovery_is_bounded() -> None:
    """耗尽恢复预算后 soft wait，不再抛错乱点。"""
    nav = _FakeNav()
    flow = StoryFlowController(
        nav,
        settings={
            "navigation": {
                "enabled": True,
                "max_battle_unknown_attempts": 2,
            }
        },
    )
    flow.phase = "battle"
    flow.popup_dismiss_attempts = 4
    image = cv2.imread(str(FIXTURES / "battle_wave1.jpg"))
    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(flow, "_looks_like_black_transition", return_value=False),
        patch.object(flow, "_looks_like_story_skip_frame", return_value=False),
        patch.object(flow, "_looks_like_status_panel", return_value=False),
        patch.object(flow, "_looks_like_command_hand", return_value=False),
    ):
        nav.click_template = lambda *a, **k: False  # type: ignore[method-assign]
        # attempt 1–2：bounded wait
        a1 = flow.recover_battle_unknown(image)
        assert a1 == "battle_unknown_bounded_wait", a1
        a2 = flow.recover_battle_unknown(image)
        assert a2 == "battle_unknown_bounded_wait", a2
        # 超过预算：soft wait（不抛、不乱点）
        a3 = flow.recover_battle_unknown(image)
        assert a3 == "battle_unknown_soft_wait", a3
    assert not any(kind == "cards" for kind, _ in nav.clicks)


def _battle_observation(state):
    from core.vision.screen_classifier import ScreenObservation

    return ScreenObservation(state=state, confidence=0.99)


def test_wave_ocr_out_of_range_defaults_to_one() -> None:
    """Opening OCR 7 with no confirmed wave → default 1; 1→3 still needs 3 votes."""
    policy = LiveBattlePolicy(settings={})
    policy.quest_waves = [[], [], []]
    dummy = np.zeros((1080, 1920, 3), dtype=np.uint8)
    assert policy._wave_confirmed is None
    with patch("core.support.digits.read_number", return_value=7):
        assert policy.detect_wave_number(dummy) == 1
    policy._wave_confirmed = 1
    policy._wave_raw_hist.clear()
    with patch("core.support.digits.read_number", return_value=3):
        assert policy.detect_wave_number(dummy) == 1, "1→3 with 1 vote must stay 1"


def test_act_battle_attack_button_prefers_skills() -> None:
    """BATTLE_COMMAND + fake hand + attack button visible → skills, no cards."""
    from core.vision.screen_classifier import ScreenState
    from core.vision.types import MatchResult

    nav = _FakeNav()
    nav.colors = [(CardColor.ARTS, 0.9)] * 5

    def _atk_btn(image, name, threshold=0.0):
        if name == "ui.attack_button":
            return MatchResult(
                name=name,
                confidence=0.80,
                location=(1700, 880),
                size=(120, 90),
                found=True,
            )
        return None

    nav.find_template = _atk_btn  # type: ignore[method-assign]
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    policy = Mock()
    policy.detect_wave_number.return_value = 1
    policy.on_wave_seen.return_value = False
    policy.plan_skills.return_value = []
    policy.frontline = []
    flow._live_policy = policy
    image = np.zeros((1080, 1920, 3), dtype=np.uint8)

    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(
            flow, "classify_screen", return_value=_battle_observation(ScreenState.BATTLE_COMMAND)
        ),
        patch.object(flow, "_looks_like_command_hand", return_value=True),
        patch.object(flow, "_command_hand_is_degenerate", return_value=False),
    ):
        action = flow.act_battle(image)
    assert action == "skills", action
    assert not any(kind == "cards" for kind, _ in nav.clicks)
    assert any(kind == "skills" for kind, _ in nav.clicks)
    assert flow.last_action.startswith("battle_skills_")


def test_battle_sequence_commits_turn_once() -> None:
    """Skill -> attack -> cards is multi-tick and advances exactly one turn."""
    from core.vision.screen_classifier import ScreenState

    nav = _FakeNav()
    nav.colors = [(CardColor.ARTS, 0.9)] * 5
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    policy = Mock()
    policy.detect_wave_number.return_value = 1
    policy.on_wave_seen.return_value = False
    policy.plan_skills.return_value = []
    policy.frontline = []
    flow._live_policy = policy
    skill = cv2.imread(str(FIXTURES / "battle_wave3.jpg"))
    hand = cv2.imread(str(FIXTURES / "battle_wave1.jpg"))

    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(flow, "classify_screen", return_value=_battle_observation(ScreenState.BATTLE_SKILL)),
        patch.object(flow, "_looks_like_command_hand", return_value=True),
        patch.object(flow, "_command_hand_is_degenerate", return_value=False),
    ):
        assert flow.act_battle(skill) == "skills"
        assert flow.battle_turns == 0
        assert [kind for kind, _ in nav.clicks] == ["skills"]

        assert flow.act_battle(skill) == "attack_pending"
        assert flow.battle_turns == 0
        assert [kind for kind, _ in nav.clicks] == ["skills", "attack"]

    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(flow, "classify_screen", return_value=_battle_observation(ScreenState.BATTLE_COMMAND)),
        patch.object(flow, "_looks_like_command_hand", return_value=True),
        patch.object(flow, "_command_hand_is_degenerate", return_value=False),
    ):
        assert flow.act_battle(hand) == "cards"
        assert flow.battle_turns == 1
        assert flow.battle_phase == BattlePhase.COMMAND_COMMITTED
        assert [kind for kind, _ in nav.clicks] == ["skills", "attack", "cards"]

        # Same stale command frame must not submit another turn.
        assert flow.act_battle(hand) == "cards_committed_wait"
        assert flow.battle_turns == 1
        assert [kind for kind, _ in nav.clicks] == ["skills", "attack", "cards"]


def test_extra_attack_breaks_committed_wait() -> None:
    """全指令画面不能空等 committed_wait，要点中场立绘。"""
    extra = ROOT / "artifacts/live_test/battle_live_20260813_080040/shots/t08.png"
    extra_open = ROOT / "artifacts/live_test/battle_live_20260813_080749/00_start.png"
    extra_link = ROOT / "artifacts/live_test/battle_live_20260813_080749/shots/t04.png"
    extra_t05 = ROOT / "artifacts/live_test/battle_live_20260813_080749/shots/t05.png"
    fresh = ROOT / "artifacts/live_test/battle_live_20260813_080040/00_start.png"
    skill = ROOT / "artifacts/live_test/battle_live_20260813_075221/00_start.png"
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    policy = Mock()
    policy.detect_wave_number.return_value = 2
    policy.on_wave_seen.return_value = False
    policy.plan_skills.return_value = []
    policy.frontline = []
    flow._live_policy = policy
    flow.phase = "battle"
    flow.battle_phase = BattlePhase.COMMAND_COMMITTED
    flow._committed_at = 0.0

    if extra.is_file():
        im = cv2.imread(str(extra))
        assert flow._looks_like_extra_attack(im) is True
        with (
            patch("core.navigation.flow.time.sleep"),
            patch.object(
                flow,
                "classify_screen",
                return_value=_battle_observation(ScreenState.BATTLE_COMMAND),
            ),
        ):
            assert flow.act_battle(im) == "extra_attack"
        assert flow.battle_phase == BattlePhase.ANIMATION
        assert any(kind == "xy" and xy == (1080, 400) for kind, xy in nav.clicks), nav.clicks
    else:
        print("skip extra-attack fixture")

    for path, want in (
        (extra_open, True),
        (extra_link, True),
        (extra_t05, True),
        (fresh, False),
        (skill, False),
    ):
        if not path.is_file():
            print(f"skip extra-attack {path.name}")
            continue
        got = flow._looks_like_extra_attack(cv2.imread(str(path)))
        assert got is want, (path.name, got, want)
    pre = ROOT / "artifacts/live_test/card_sim_test/04_pre_cards.png"
    if pre.is_file():
        assert flow._looks_like_extra_attack(cv2.imread(str(pre))) is False
    t24 = ROOT / "artifacts/live_test/battle_live_20260813_084845/shots/t24.png"
    if t24.is_file():
        assert flow._looks_like_extra_attack(cv2.imread(str(t24))) is True
    else:
        print("skip extra-attack t24 fixture")


def test_t24_extra_dialog_does_not_wait() -> None:
    """力击 Extra classified as dialog must Extra-tap, not dialog_battle_wait."""
    t24 = ROOT / "artifacts/live_test/battle_live_20260813_084845/shots/t24.png"
    if not t24.is_file():
        print("skip t24 extra-dialog")
        return
    im = cv2.imread(str(t24))
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    flow.phase = "battle"
    assert flow._looks_like_extra_attack(im) is True
    with patch("core.navigation.flow.time.sleep"):
        action = flow.act_dismiss_dialog(im)
    assert action == "extra_attack", action
    assert action != "dialog_battle_wait"
    assert any(kind == "xy" and xy == (1080, 400) for kind, xy in nav.clicks), nav.clicks
    assert not any(
        kind == "xy" and xy[0] >= 1700 and xy[1] <= 160 for kind, xy in nav.clicks
    ), nav.clicks
    assert not any(
        kind == "xy" and xy[0] >= 1750 and xy[1] >= 980 for kind, xy in nav.clicks
    ), nav.clicks

    nav.clicks.clear()
    policy = Mock()
    policy.detect_wave_number.return_value = 2
    policy.on_wave_seen.return_value = False
    policy.plan_skills.return_value = []
    policy.frontline = []
    flow._live_policy = policy
    flow.phase = "battle"
    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(
            flow,
            "classify_screen",
            return_value=_battle_observation(ScreenState.DIALOG),
        ),
    ):
        # Do not mock Extra false — detector must still fire.
        action = flow.act_battle(im)
    assert action == "extra_attack", action
    assert any(kind == "xy" and xy == (1080, 400) for kind, xy in nav.clicks), nav.clicks


def test_dialog_wait_timeout_leaves_extra_overlay() -> None:
    """After ~10s of in-battle weak-dialog wait, Extra/command overlay Extra-taps."""
    t01 = ROOT / "artifacts/live_test/battle_live_20260813_075221/shots/t01.png"
    if not t01.is_file():
        print("skip dialog wait timeout (missing t01)")
        return
    im = cv2.imread(str(t01))
    nav = _FakeNav()
    flow = StoryFlowController(
        nav,
        settings={"navigation": {"enabled": True, "dialog_battle_wait_timeout": 10}},
    )
    flow.phase = "battle"
    assert flow._looks_like_extra_attack(im) is False
    assert flow._looks_like_status_panel(im) is False
    assert flow._looks_like_command_hand(im) is True

    t0 = 1_000_000.0
    with (
        patch("core.navigation.flow.time.sleep"),
        patch("core.navigation.flow.time.time", return_value=t0),
    ):
        action = flow.act_dismiss_dialog(im)
    assert action == "dialog_battle_wait", action
    assert flow._dialog_wait_since == t0

    with (
        patch("core.navigation.flow.time.sleep"),
        patch("core.navigation.flow.time.time", return_value=t0 + 11.0),
    ):
        action = flow.act_dismiss_dialog(im)
    assert action == "extra_attack", action
    assert any(kind == "xy" and xy == (1080, 400) for kind, xy in nav.clicks), nav.clicks
    assert flow._dialog_wait_since == 0.0


def test_committed_timeout_retries_cards() -> None:
    """超时重试只对新鲜手牌、非 Extra 成立；已出 3 张只 wait。"""
    nav = _FakeNav()
    nav.colors = [(CardColor.ARTS, 0.9)] * 5
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    policy = Mock()
    policy.detect_wave_number.return_value = 1
    policy.on_wave_seen.return_value = False
    policy.plan_skills.return_value = []
    policy.frontline = []
    flow._live_policy = policy
    flow.phase = "battle"
    flow.battle_phase = BattlePhase.COMMAND_COMMITTED
    flow._committed_at = 0.0
    flow._committed_timeout = 4.0
    flow._committed_played = 3
    hand = np.zeros((1080, 1920, 3), dtype=np.uint8)
    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(
            flow,
            "classify_screen",
            return_value=_battle_observation(ScreenState.BATTLE_COMMAND),
        ),
        patch.object(flow, "_looks_like_command_hand", return_value=True),
        patch.object(flow, "_command_hand_is_degenerate", return_value=False),
        patch.object(flow, "_looks_like_extra_attack", return_value=False),
    ):
        action = flow.act_battle(hand)
    assert action == "cards_committed_wait", action
    assert not any(kind == "cards" for kind, _ in nav.clicks), nav.clicks

    nav.clicks.clear()
    flow.battle_phase = BattlePhase.COMMAND_COMMITTED
    flow._committed_at = 0.0
    flow._committed_played = 0
    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(
            flow,
            "classify_screen",
            return_value=_battle_observation(ScreenState.BATTLE_COMMAND),
        ),
        patch.object(flow, "_looks_like_command_hand", return_value=True),
        patch.object(flow, "_command_hand_is_degenerate", return_value=False),
        patch.object(flow, "_looks_like_extra_attack", return_value=False),
    ):
        action = flow.act_battle(hand)
    assert action == "cards", action
    assert any(kind == "cards" for kind, _ in nav.clicks), nav.clicks


def test_battle_dialog_recovery_is_bounded() -> None:
    """A persistent battle panel terminates explicitly instead of deadlocking."""
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    flow.phase = "battle"
    image = cv2.imread(str(FIXTURES / "screen_dialog.jpg"))

    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(flow, "_looks_like_black_transition", return_value=False),
        patch.object(flow, "_looks_like_status_panel", return_value=True),
    ):
        actions = [flow.act_dismiss_dialog(image) for _ in range(9)]

    assert actions[:8] == ["dialog_status_x"] * 8
    assert actions[-1] == "battle_dialog_recovery_failed"
    assert flow.phase == "error"
    assert len([item for item in nav.clicks if item[0] == "xy"]) == 8


def test_top_fsm_keeps_detailed_battle_frames_in_battle() -> None:
    """Detailed battle observations must not bounce through global UNKNOWN."""

    class _Device:
        def screenshot(self):
            return np.zeros((1080, 1920, 3), dtype=np.uint8)

    class _Vision:
        def analyze(self, image):
            return VisionFrame(GameState.UNKNOWN, 0.0)

    story = Mock()
    story.phase = "battle"
    story.classify_screen.return_value = _battle_observation(ScreenState.DIALOG)
    story.tick.return_value = "dialog_battle_wait"
    ctx = StateContext(
        device=_Device(),
        vision=_Vision(),
        battle=None,
        settings={"loop": {"max_unknown_count": 2}},
        config={},
        extra={"story": story},
    )

    with patch("core.state_machine.handlers.time.sleep"):
        assert UnknownHandler().update(ctx) == State.BATTLE_COMMAND
    assert ctx.unknown_count == 0

    with patch.object(story, "act_battle", return_value="attack_pending"):
        story.classify_screen.return_value = _battle_observation(
            ScreenState.BATTLE_SKILL
        )
        assert BattleCommandHandler().update(ctx) is None
    assert ctx.unknown_count == 0


def test_skill_points_match_live_layout_and_skip_self_target() -> None:
    """技能中心不能落到人物立绘；无选人 UI 时不点立绘（含 plan 带 target）。"""

    class _Device:
        def __init__(self) -> None:
            self.clicks: list[tuple[float, float]] = []
            self._frame = cv2.imread(str(FIXTURES / "battle_wave1.jpg"))

        def click_logic(self, x, y, **kwargs):
            self.clicks.append((float(x), float(y)))

        def get_design_size(self):
            return (1920, 1080)

        def screenshot(self):
            return self._frame

    device = _Device()
    # 关闭截图保底与技能视觉精修；无确认/选人 UI 时不得盲点
    nav = NavigationActions(
        device,
        settings={
            "navigation": {
                "skill_ui_target_fallback": False,
                "skill_vision_locate": False,
                "skill_confirm_wait_sec": 0.05,
                "skill_target_probe_sec": 0.05,
                "skill_target_deadline_sec": 0.05,
                "skill_post_delay": 0,
                "skill_confirm_delay": 0,
                "skill_target_delay": 0,
                "skill_click_delay": 0,
            }
        },
    )
    with patch("core.navigation.actions.time.sleep"):
        clicked = nav.use_frontline_skills(
            device._frame,
            force=True,
            plan=[SkillPlanItem(2, 0, target_slot=None, reason="self")],
        )
    assert clicked == 1
    # 仅图标；无确认框则不点决定；自身技能不点立绘
    assert device.clicks == [(1064.0, 885.0)]
    assert (500.0, 560.0) not in device.clicks
    assert (960.0, 580.0) not in device.clicks
    assert (1440.0, 580.0) not in device.clicks

    device.clicks.clear()
    with patch("core.navigation.actions.time.sleep"):
        clicked = nav.use_frontline_skills(
            device._frame,
            force=True,
            plan=[SkillPlanItem(2, 1, target_slot=1, reason="ally")],
        )
    assert clicked == 1
    # 有 target_slot 但截图无选人 UI → 禁止盲点立绘
    assert device.clicks == [(1196.0, 885.0)]
    assert (960.0, 580.0) not in device.clicks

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


def test_skill_ui_detect_target_vs_confirm_vs_idle() -> None:
    """实机截图：选人 / 确认 / 技能待命 三态可分。"""
    from core.navigation.skill_ui import (
        detect_ally_target_select,
        detect_skill_confirm,
    )

    art = Path(__file__).resolve().parents[1] / "artifacts" / "live_test" / "20260810_2343"
    target = art / "s3_skill2_target_select.png"
    confirm = art / "s3_skill2_confirm_dialog.png"
    idle = art / "codefix_self_after.png"
    if not target.is_file():
        print("skip skill_ui live artifacts (missing)")
        return
    t_img = cv2.imread(str(target))
    c_img = cv2.imread(str(confirm))
    i_img = cv2.imread(str(idle))
    assert detect_ally_target_select(t_img) is True
    assert detect_skill_confirm(t_img) is False
    assert detect_ally_target_select(c_img) is False
    assert detect_skill_confirm(c_img) is True
    assert detect_ally_target_select(i_img) is False
    assert detect_skill_confirm(i_img) is False


def test_skill_cd_confirm_clicks_cancel_not_decide() -> None:
    """灰决定确认框：点取消，不点决定，技能不记用过。"""
    from core.navigation.skill_ui import (
        detect_skill_confirm,
        detect_skill_confirm_on_cooldown,
    )

    art = Path(__file__).resolve().parents[1] / "artifacts" / "live_test"
    t04 = art / "battle_live_20260813_012604" / "shots" / "t04.png"
    idle = art / "skill_c_live" / "00_start.png"
    bright = art / "20260810_2343" / "s3_skill2_confirm_dialog.png"
    if not t04.is_file():
        print("skip skill_cd_confirm (missing t04)")
        return
    t_img = cv2.imread(str(t04))
    assert detect_skill_confirm(t_img) is False
    assert detect_skill_confirm_on_cooldown(t_img) is True
    if bright.is_file():
        b_img = cv2.imread(str(bright))
        assert detect_skill_confirm(b_img) is True
        assert detect_skill_confirm_on_cooldown(b_img) is False

    idle_img = cv2.imread(str(idle)) if idle.is_file() else np.zeros((1080, 1920, 3), np.uint8)

    class _Device:
        def __init__(self) -> None:
            self.clicks: list[tuple[float, float]] = []
            self._n = 0

        def click_logic(self, x, y, **kwargs):
            self.clicks.append((float(x), float(y)))

        def get_design_size(self):
            return (1920, 1080)

        def screenshot(self):
            self._n += 1
            return t_img if self._n <= 2 else idle_img

    device = _Device()
    nav = NavigationActions(
        device,
        settings={
            "navigation": {
                "skill_confirm": True,
                "skill_vision_locate": True,
                "skill_skip_unusable": True,
                "skill_post_delay": 0,
                "skill_confirm_delay": 0,
                "skill_target_delay": 0,
                "skill_click_delay": 0,
                "skill_confirm_wait_sec": 0.05,
                "skill_target_probe_sec": 0.02,
                "skill_target_deadline_sec": 0.05,
            }
        },
    )
    with patch("core.navigation.actions.time.sleep"):
        # 直接走确认框保险：灰决定必须点取消
        st = nav._confirm_skill_and_select_target(None, expect_ally_target=False)
    assert st == "cooldown", st
    assert (640.0, 635.0) in device.clicks, device.clicks
    assert (1275.0, 635.0) not in device.clicks, device.clicks

    # flow 的 dialog_battle_wait 路径也应点取消
    nav2 = _FakeNav()
    flow = StoryFlowController(nav2, settings={"navigation": {"enabled": True}})
    flow.phase = "battle"
    with patch("core.navigation.flow.time.sleep"):
        action = flow.act_dismiss_dialog(t_img)
    assert action == "dialog_skill_cd_cancel", action
    assert ("xy", (640, 635)) in nav2.clicks, nav2.clicks


def test_skill_target_index_castoria_s2_is_ally() -> None:
    from core.battle.skill_target_index import skill_ui_target

    # 284 Altria Caster S2 湖之加护 = ptOne
    assert skill_ui_target(284, 2) == "ally"
    assert skill_ui_target(284, 1) == "none"
    assert skill_ui_target(99999, 1) == "unknown"


def test_skill_ui_fallback_clicks_portrait_when_panel_open() -> None:
    """有选人 UI 时才点立绘；target_slot=None 走 ui_fallback。"""
    art = Path(__file__).resolve().parents[1] / "artifacts" / "live_test" / "20260810_2343"
    panel = art / "s3_skill2_target_select.png"
    idle = art / "codefix_self_after.png"
    if not panel.is_file() or not idle.is_file():
        print("skip skill_ui_fallback (missing artifacts)")
        return

    panel_img = cv2.imread(str(panel))
    idle_img = cv2.imread(str(idle))

    class _Device:
        def __init__(self) -> None:
            self.clicks: list[tuple[float, float]] = []
            self._cleared = False

        def click_logic(self, x, y, **kwargs):
            self.clicks.append((float(x), float(y)))
            # 点到友方立绘区后视为选人结束
            if abs(float(x) - 960) < 80 and abs(float(y) - 580) < 80:
                self._cleared = True

        def get_design_size(self):
            return (1920, 1080)

        def screenshot(self):
            return idle_img if self._cleared else panel_img

    device = _Device()
    nav = NavigationActions(
        device,
        settings={
            "navigation": {
                "skill_confirm": True,
                "skill_ui_target_fallback": True,
                "skill_vision_locate": False,
                "skill_post_delay": 0,
                "skill_confirm_delay": 0,
                "skill_target_delay": 0,
                "skill_click_delay": 0,
                "skill_confirm_wait_sec": 0.05,
                "skill_default_ally_slot": 1,
            }
        },
    )
    with patch("core.navigation.actions.time.sleep"):
        nav.use_frontline_skills(
            idle_img,
            force=True,
            plan=[SkillPlanItem(1, 1, target_slot=None, reason="missed_target")],
        )
    # icon + 选人 UI 保底中位立绘（无确认框则不点决定）
    assert (720.0, 885.0) in device.clicks  # s1 skill2 icon
    assert (960.0, 580.0) in device.clicks


def test_skill_target_no_ui_never_clicks_portrait() -> None:
    """无选人 UI：即使 plan 带 target_slot 也不得点 skill_target 立绘。"""

    class _Device:
        def __init__(self) -> None:
            self.clicks: list[tuple[float, float]] = []
            self._frame = np.zeros((1080, 1920, 3), dtype=np.uint8)

        def click_logic(self, x, y, **kwargs):
            self.clicks.append((float(x), float(y)))

        def get_design_size(self):
            return (1920, 1080)

        def screenshot(self):
            return self._frame

    device = _Device()
    nav = NavigationActions(
        device,
        settings={
            "navigation": {
                "skill_vision_locate": False,
                "skill_ui_target_fallback": True,
                "skill_confirm": True,
                "skill_post_delay": 0,
                "skill_confirm_delay": 0,
                "skill_target_delay": 0,
                "skill_click_delay": 0,
                "skill_confirm_wait_sec": 0.02,
                "skill_target_deadline_sec": 0.05,
                "skill_target_probe_sec": 0.02,
            }
        },
    )
    with patch("core.navigation.actions.time.sleep"):
        nav.use_frontline_skills(
            device._frame,
            force=True,
            plan=[SkillPlanItem(0, 0, target_slot=1, reason="forced_target")],
        )
    # 仅技能图标
    assert (111.0, 885.0) in device.clicks
    portrait_pts = {(500.0, 560.0), (960.0, 580.0), (1440.0, 580.0)}
    assert portrait_pts.isdisjoint(set(device.clicks)), device.clicks
    # 无确认框也不点决定
    assert (1275.0, 635.0) not in device.clicks


def test_skill_target_with_ui_clicks_plan_slot() -> None:
    """有选人 UI：点 plan target_slot 对应立绘。"""
    art = Path(__file__).resolve().parents[1] / "artifacts" / "live_test" / "20260810_2343"
    panel = art / "s3_skill2_target_select.png"
    if not panel.is_file():
        # 合成近似选人 UI（满足 detect_ally_target_select）
        panel_img = np.zeros((1080, 1920, 3), dtype=np.uint8)
        for x, y in ((500, 560), (960, 580), (1440, 580)):
            cv2.circle(panel_img, (x, y), 40, (180, 180, 180), -1)
        # bottom dark + skill row dark + title dark already zeros
    else:
        panel_img = cv2.imread(str(panel))

    idle = np.zeros((1080, 1920, 3), dtype=np.uint8)

    class _Device:
        def __init__(self) -> None:
            self.clicks: list[tuple[float, float]] = []
            self._cleared = False

        def click_logic(self, x, y, **kwargs):
            self.clicks.append((float(x), float(y)))
            if abs(float(x) - 500) < 80 and abs(float(y) - 560) < 80:
                self._cleared = True

        def get_design_size(self):
            return (1920, 1080)

        def screenshot(self):
            return idle if self._cleared else panel_img

    device = _Device()
    nav = NavigationActions(
        device,
        settings={
            "navigation": {
                "skill_vision_locate": False,
                "skill_ui_target_fallback": True,
                "skill_confirm": False,  # 直接进选人
                "skill_post_delay": 0,
                "skill_target_delay": 0,
                "skill_click_delay": 0,
                "skill_target_deadline_sec": 1.0,
            }
        },
    )
    with patch("core.navigation.actions.time.sleep"):
        nav.use_frontline_skills(
            idle,
            force=True,
            plan=[SkillPlanItem(0, 1, target_slot=0, reason="ally")],
        )
    assert (243.0, 885.0) in device.clicks  # s0 skill2
    assert (500.0, 560.0) in device.clicks  # plan slot 0 portrait


def test_np_detect_all_slots_bright_not_all_false() -> None:
    """无 face 样本时大块彩色 ROI 不得 ready；注入假 face + bar 后才 ready。"""

    class _D:
        def click_logic(self, *a, **k):
            pass

        def screenshot(self):
            return None

        def get_design_size(self):
            return (1920, 1080)

    im = np.zeros((1080, 1920, 3), dtype=np.uint8)
    card_rois = [
        (150, 620, 240, 300),
        (500, 620, 240, 300),
        (850, 620, 240, 300),
        (1200, 620, 240, 300),
        (1550, 620, 240, 300),
    ]
    colors_bgr = [(40, 40, 200), (200, 80, 40), (40, 180, 40), (40, 40, 200), (200, 80, 40)]
    for roi, col in zip(card_rois, colors_bgr):
        x, y, w, h = roi
        im[y : y + h, x : x + w] = col

    np_face_rois = [(470 + 346 * i, 258, 302, 129) for i in range(3)]
    face_bgr = (40, 90, 200)
    for roi in np_face_rois:
        x, y, w, h = roi
        im[y : y + h, x : x + w] = face_bgr

    nav = NavigationActions(_D(), settings={"card_rois": card_rois})
    nav.card_rois = list(card_rois)
    ready = nav.detect_np_slots_ready(im)
    visions = nav.detect_np_slot_vision(im)
    print("synthetic bright without face samples:", ready, [v.bar_ready for v in visions])
    assert not any(ready), f"no face samples → not ready, got {ready}"

    fake_face = np.full((80, 120, 3), face_bgr, dtype=np.uint8)
    for i in range(3):
        x, y, w, h = 216 + 478 * i, 1018, 18, 8
        im[y : y + h, x : x + w] = (20, 180, 220)
    nav.set_np_vision_context(
        face_samples=[fake_face],
        skill_ready=[True, True, True],
        skill_gauges=[100.0, 100.0, 100.0],
    )
    ready2 = nav.detect_np_slots_ready(im)
    visions2 = nav.detect_np_slot_vision(im)
    print(
        "synthetic after fake face:",
        ready2,
        [(v.face_match, round(v.face_conf, 2), v.bar_ready, v.click_xy) for v in visions2],
    )
    assert any(v.face_match for v in visions2), visions2
    assert any(ready2), f"injected face + skill-ready should be ready, got {ready2}"
    assert all(isinstance(v.click_xy, tuple) and len(v.click_xy) == 2 for v in visions2)


def test_sync_np_skill_phase_enables_plan_np() -> None:
    """skill-phase sync / sync_np_ready 后 plan_cards 可含 np。"""
    from core.battle.live_sim import LiveSimController
    from core.vision.types import CardColor

    # 三前排队伍（story_live）；缺则回退单卡 example
    team = ROOT / "config/teams/story_live.yaml"
    if not team.is_file():
        team = ROOT / "config/teams/example_e5_ibuki.yaml"
    if not team.is_file():
        print("skip sync_np plan (no team yaml)")
        return
    sim = LiveSimController(team=str(team), settings={"navigation": {"use_sim_planner": True}})
    before = sim.np_gauge_snapshot()
    sim.sync_np_from_skill_phase(gauges=[166.0, 100.0, 126.0], ready=[True, True, True])
    after = sim.np_gauge_snapshot()
    # 至少同步到存活前排
    n_front = sum(1 for i in range(3) if sim.party.get(i) is not None)
    assert sum(1 for g in after if g >= 100.0) >= min(1, n_front), (before, after, n_front)
    for i in range(3):
        if sim.party.get(i) is not None:
            assert after[i] >= 100.0, (i, after)

    colors = [
        (CardColor.BUSTER, 0.9),
        (CardColor.ARTS, 0.8),
        (CardColor.QUICK, 0.7),
        (CardColor.BUSTER, 0.6),
        (CardColor.ARTS, 0.5),
    ]
    pick = sim.plan_cards(colors, np_ready=[False, False, False], count=3, allow_np=True)
    print("plan after skill-phase sync:", pick.np_slots, pick.command_indices, pick.notes)
    # vision 全 false 时仍应按 sim gauge 放宝具（force path notes）
    assert pick.np_slots, f"expected NP in plan after gauge sync, got {pick}"

    # sync_np_ready 路径
    sim2 = LiveSimController(team=str(team), settings={})
    sim2.sync_np_ready([True, False, True])
    snap = sim2.np_gauge_snapshot()
    if sim2.party.get(0) is not None:
        assert snap[0] >= 100.0
    if sim2.party.get(2) is not None:
        assert snap[2] >= 100.0


def test_skill_phase_np_075221_castoria_not_27() -> None:
    """075221 技能栏：Castoria 不得是 27，伊吹 ≥90 且 ready。"""
    path = ROOT / "artifacts/live_test/battle_live_20260813_075221/00_start.png"
    if not path.is_file():
        print("skip skill_phase NP 075221 (missing fixture)")
        return

    class _D:
        def click_logic(self, *a, **k):
            pass

        def screenshot(self):
            return None

        def get_design_size(self):
            return (1920, 1080)

    im = cv2.imread(str(path))
    assert im is not None
    nav = NavigationActions(_D(), settings={})
    gauges, ready = nav.detect_skill_phase_np(im)
    print("075221 NP", [round(g) for g in gauges], ready)
    assert not (20.0 <= gauges[1] <= 29.0), gauges
    assert gauges[1] >= 55.0, gauges
    assert gauges[2] >= 90.0, gauges
    assert ready[2] is True, (gauges, ready)

    t02 = ROOT / "artifacts/live_test/battle_live_20260813_080040/shots/t02.png"
    if t02.is_file():
        g2, r2 = nav.detect_skill_phase_np(cv2.imread(str(t02)))
        print("t02 NP", [round(g) for g in g2], r2)
        assert not (1.0 <= g2[1] <= 9.0), g2
        assert not (1.0 <= g2[2] <= 9.0), g2


def test_act_battle_no_skills_when_no_enemies() -> None:
    """alive=0 且无攻击钮：禁止点技能。"""
    nav = _FakeNav()
    flow = StoryFlowController(nav, settings={"navigation": {"enabled": True}})
    policy = Mock()
    policy.detect_wave_number.return_value = 3
    policy.on_wave_seen.return_value = False
    policy.plan_skills.return_value = []
    policy.frontline = []

    class _Obs:
        alive_count = 0
        notes: list[str] = []

    policy.observe_enemies.return_value = _Obs()
    policy._last_enemy_obs = _Obs()
    flow._live_policy = policy
    flow.phase = "battle"
    image = np.zeros((1080, 1920, 3), dtype=np.uint8)
    with (
        patch("core.navigation.flow.time.sleep"),
        patch.object(
            flow,
            "classify_screen",
            return_value=_battle_observation(ScreenState.BATTLE_SKILL),
        ),
    ):
        action = flow.act_battle(image)
    assert action == "battle_over_wait", action
    assert not any(kind == "skills" for kind, _ in nav.clicks), nav.clicks


def test_policy_fills_target_from_skill_index() -> None:
    """Castoria S2 在索引中为 ally，auto/all 计划应带 target_slot。"""
    policy = LiveBattlePolicy(settings={"navigation": {"skill_mode": "all"}})
    policy.frontline = [
        FrontlineServant(
            slot=0,
            collection=284,
            class_name="caster",
            attribute="star",
            skill_effects=[[], [], []],
        )
    ]
    plan = policy.plan_skills(turn=1)
    # S2 (index 1) 湖之加护
    s2 = [p for p in plan if p.skill_index == 1]
    assert s2 and s2[0].target_slot == 0 and s2[0].expect_ally_target is True
    s1 = [p for p in plan if p.skill_index == 0]
    assert s1 and s1[0].target_slot is None and s1[0].expect_ally_target is False


def main() -> int:
    test_support_known_failure_is_not_relaxed()
    test_mixed_frontline_unknown_cards_stay_neutral()
    test_wave_indicator_synchronizes_policy()
    test_wave_ocr_out_of_range_defaults_to_one()
    test_act_battle_attack_button_prefers_skills()
    test_unknown_battle_recovers_cards_and_story()
    test_unknown_battle_recovery_is_bounded()
    test_battle_sequence_commits_turn_once()
    test_extra_attack_breaks_committed_wait()
    test_t24_extra_dialog_does_not_wait()
    test_dialog_wait_timeout_leaves_extra_overlay()
    test_committed_timeout_retries_cards()
    test_battle_dialog_recovery_is_bounded()
    test_top_fsm_keeps_detailed_battle_frames_in_battle()
    test_skill_points_match_live_layout_and_skip_self_target()
    test_skill_ui_detect_target_vs_confirm_vs_idle()
    test_skill_cd_confirm_clicks_cancel_not_decide()
    test_skill_target_index_castoria_s2_is_ally()
    test_skill_ui_fallback_clicks_portrait_when_panel_open()
    test_skill_target_no_ui_never_clicks_portrait()
    test_skill_target_with_ui_clicks_plan_slot()
    test_np_detect_all_slots_bright_not_all_false()
    test_sync_np_skill_phase_enables_plan_np()
    test_skill_phase_np_075221_castoria_not_27()
    test_act_battle_no_skills_when_no_enemies()
    test_policy_fills_target_from_skill_index()
    print("ALL navigation regression tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
