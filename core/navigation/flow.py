"""主线流程控制器：在状态机 handler 中驱动进本与战斗。

两层状态：
  - **界面层** :class:`~core.vision.screen_classifier.ScreenState`（瞬时、可观测）
  - **流程层** ``self.phase`` / FlowPhase（有记忆的业务进度）

规则：界面驱动转移；流程只允许合法边；禁止仅凭 phase 点固定位。
"""

from __future__ import annotations

import time
from enum import Enum
from typing import Any

import numpy as np

from core.navigation.actions import NavigationActions
from core.utils.logger import get_logger
from core.vision.screen_classifier import (
    ScreenClassifier,
    ScreenObservation,
    ScreenState,
)

logger = get_logger("nav.flow")


class BattlePhase(str, Enum):
    """Observable progress within one live battle session."""

    WAITING = "waiting"
    SKILL = "skill"
    ATTACK_PENDING = "attack_pending"
    COMMAND = "command"
    COMMAND_COMMITTED = "command_committed"
    ANIMATION = "animation"
    RESULT = "result"


def infer_e5_quest_id(section: int) -> int | None:
    """E5 主线第 N 节 → quest_id ``1000500 + N``（1–22）。"""
    try:
        n = int(section)
    except (TypeError, ValueError):
        return None
    if 1 <= n <= 22:
        return 1000500 + n
    return None


def lookup_quest_id_by_name(name: str) -> int | None:
    """Optional: ``data/quests/index.json`` English name → quest_id."""
    key = str(name or "").strip().lower()
    if not key:
        return None
    try:
        import json

        from core.utils.config import get_project_root

        idx = get_project_root() / "data" / "quests" / "index.json"
        if not idx.is_file():
            return None
        data = json.loads(idx.read_text(encoding="utf-8"))
        for q in data.get("quests") or []:
            qn = str(q.get("name") or "").strip().lower()
            if qn and qn == key:
                return int(q["quest_id"])
    except Exception:  # noqa: BLE001
        return None
    return None


class StoryFlowController:
    """有状态的主线推进逻辑（挂在 StateContext.extra['story']）。"""

    def __init__(
        self,
        nav: NavigationActions,
        settings: dict | None = None,
        *,
        classifier: ScreenClassifier | None = None,
    ) -> None:
        self.nav = nav
        self.settings = settings or {}
        nav_cfg = self.settings.get("navigation") or {}
        self.enabled = bool(
            self.settings.get("auto_start_battle", False)
            or nav_cfg.get("enabled", True)
        )
        self.max_map_drags = int(nav_cfg.get("max_map_drags", 4))
        self.max_list_scrolls = int(
            nav_cfg.get("max_list_scrolls", getattr(self.nav, "max_list_scrolls", 8))
        )
        self.home_scroll_attempts = 0
        self.map_drag_attempts = 0
        self.setup_clicks = 0
        self.battle_turns = 0
        self.result_clicks = 0
        self.last_action = ""
        self.last_screen: ScreenObservation | None = None
        # FlowPhase: boot|home|map|setup|battle|result|done
        self.phase = "boot"
        self.stuck = 0
        self.popup_dismiss_attempts = 0
        self.battle_unknown_attempts = 0
        self.max_battle_unknown_attempts = int(
            nav_cfg.get("max_battle_unknown_attempts", 24)
        )
        self.support_done = False
        self.support_attempts = 0
        self.max_support_attempts = int(nav_cfg.get("max_support_attempts", 5))
        self.party_read_done = False
        self.support_verify_fails = 0
        self.max_support_verify_fails = int(nav_cfg.get("max_support_verify_fails", 3))
        self.skills_used_this_wave = False
        self.battle_phase = BattlePhase.WAITING
        self._committed_at: float = 0.0
        self._committed_timeout = float(nav_cfg.get("command_committed_timeout", 12.0))
        self._committed_played = 0
        self._extra_attack_taps = 0
        self._leftover_card_used = False
        self._dialog_wait_since = 0.0
        self._dialog_wait_timeout = float(
            nav_cfg.get("dialog_battle_wait_timeout", 10.0)
        )
        self._support_selector = None  # lazy SupportSelector
        self._classifier = classifier
        # 编队确认：默认读身份+卡面数值（不长按详情，避免拖慢主线）
        self.read_party_on_confirm = bool(nav_cfg.get("read_party_on_confirm", True))
        self.party_team_out = str(
            nav_cfg.get("party_team_out") or "config/teams/story_live.yaml"
        )
        self.verify_support_on_formation = bool(
            nav_cfg.get("verify_support_on_formation", True)
        )
        self.use_battle_skills = bool(nav_cfg.get("use_battle_skills", True))
        self.prefer_np_cards = bool(nav_cfg.get("prefer_np_cards", True))
        self.skill_mode = str(nav_cfg.get("skill_mode", "auto")).lower()
        self._live_policy = None  # lazy LiveBattlePolicy
        # 出卡/攻击后短时抑制 status_x，避免 FX 暗层误关
        self._suppress_status_x_until: float = 0.0
        # 刚进战斗时优先技能阶段（除非手牌已确认）
        self._battle_entry_ticks: int = 0
        self.max_battle_dialog_attempts = int(
            nav_cfg.get("max_battle_dialog_attempts", 8)
        )
        # E5 第 N 节（地图 OCR / settings），用于导出 team YAML 的 quest_id
        self._story_section: int | None = None
        self._story_quest_name: str | None = None
        battle_cfg = self.settings.get("battle") or {}
        sec = nav_cfg.get("story_section") or battle_cfg.get("story_section")
        if sec is not None:
            try:
                self._story_section = int(sec)
            except (TypeError, ValueError):
                self._story_section = None
        qn = nav_cfg.get("quest_name") or battle_cfg.get("quest_name")
        if qn:
            self._story_quest_name = str(qn)

    def _begin_battle(self) -> None:
        """Start a new battle session and reset battle-local progress."""
        self.phase = "battle"
        self.battle_phase = BattlePhase.WAITING
        self.battle_turns = 0
        self.battle_unknown_attempts = 0
        self.skills_used_this_wave = False
        self._battle_entry_ticks = 0
        self._suppress_status_x_until = 0.0
        self._committed_at = 0.0
        self._committed_played = 0
        self._extra_attack_taps = 0
        self._leftover_card_used = False
        self._reset_dialog_wait()
        try:
            self.get_live_policy().reset_battle()
        except Exception as exc:  # noqa: BLE001
            logger.debug("battle reset skipped: {}", exc)

    def _commit_battle_turn(self, policy: Any) -> None:
        """Advance the logical turn only after three cards were submitted."""
        self.battle_turns += 1
        self.battle_phase = BattlePhase.COMMAND_COMMITTED
        self._committed_at = time.time()
        self._committed_played = 3
        self._extra_attack_taps = 0
        self._leftover_card_used = False
        self._reset_dialog_wait()
        self.skills_used_this_wave = False
        policy.on_battle_turn(self.battle_turns)
        self._note_battle_action()

    def get_live_policy(self):
        """实机战斗策略（宝具 / 克制 / 技能效果）。"""
        if self._live_policy is None:
            from core.battle.live_policy import LiveBattlePolicy
            from core.utils.config import load_card_priority

            try:
                prio = load_card_priority()
            except Exception:  # noqa: BLE001
                prio = {}
            self._live_policy = LiveBattlePolicy(
                settings=self.settings, priority_config=prio
            )
        return self._live_policy

    def reset_soft(self) -> None:
        self.stuck = 0

    def mark(self, action: str) -> None:
        self.last_action = action
        logger.info("story action: {}", action)

    # ------------------------------------------------------------------
    # 界面层：统一 ScreenClassifier（单一入口）
    # ------------------------------------------------------------------

    def get_classifier(self) -> ScreenClassifier:
        if self._classifier is None:
            matcher = getattr(self.nav, "matcher", None)
            self._classifier = ScreenClassifier(matcher=matcher)
        return self._classifier

    def classify_screen(self, image: np.ndarray) -> ScreenObservation:
        """单一入口：当前画面是什么。"""
        obs = self.get_classifier().classify(image)
        self.last_screen = obs
        return obs

    def is_home(self, image: np.ndarray) -> bool:
        return self.classify_screen(image).state == ScreenState.HOME

    def is_battle_command(self, image: np.ndarray) -> bool:
        st = self.classify_screen(image).state
        return st in (ScreenState.BATTLE_COMMAND, ScreenState.BATTLE_SKILL)

    def is_result(self, image: np.ndarray) -> bool:
        return self.classify_screen(image).state == ScreenState.RESULT

    def looks_like_map(self, image: np.ndarray) -> bool:
        return self.classify_screen(image).state == ScreenState.STORY_MAP

    def dismiss_popup(self, image: np.ndarray) -> bool:
        """关闭公告/奖励弹窗（点右上角 X 或关闭类模板）。"""
        if self.nav.click_template(
            image,
            ["ui.close_button", "ui.confirm_button"],
            threshold=0.85,
        ):
            self.popup_dismiss_attempts += 1
            self.mark("dismiss_popup_template")
            time.sleep(0.6)
            return True
        # 启发式：右上角关闭（次数上限）
        if self.popup_dismiss_attempts < 2:
            self.nav.click_xy(1800, 80)
            self.popup_dismiss_attempts += 1
            self.mark("dismiss_popup_xy")
            time.sleep(0.5)
            return True
        return False

    def act_dismiss_dialog(self, image: np.ndarray, *, party: bool = False) -> str:
        """模态弹窗 / 战斗内状态详情：优先关 X，编队改名才点取消。

        战斗中常见「宝具详细 / 状态数值」大面板（暗底 + 右上 X），
        **禁止** 乱点 (760,720) 取消位（会打不开/点到别的）。
        黑屏/波次过场禁止点 X。
        """
        prev_phase = self.phase
        in_battle = prev_phase == "battle" or (
            self.last_screen is not None
            and self.last_screen.state
            in (ScreenState.BATTLE_COMMAND, ScreenState.BATTLE_SKILL)
        )

        # 黑屏只等
        if in_battle and self._looks_like_black_transition(image):
            self.mark("dialog_black_wait")
            time.sleep(0.8)
            self.phase = "battle"
            return "dialog_black_wait"

        # 冷却技能确认框：点取消，不要干等也不要点灰「决定」
        if in_battle:
            try:
                from core.navigation.skill_ui import detect_skill_confirm_on_cooldown

                if detect_skill_confirm_on_cooldown(image):
                    cancel = getattr(self.nav, "_skill_cancel_point", None)
                    cx, cy = cancel() if callable(cancel) else (640, 635)
                    self.nav.click_xy(cx, cy, random_offset=2)
                    self._reset_dialog_wait()
                    self.mark("dialog_skill_cd_cancel")
                    time.sleep(0.45)
                    self.phase = "battle"
                    return "dialog_skill_cd_cancel"
            except Exception as exc:  # noqa: BLE001
                logger.debug("skill cd confirm dismiss skip: {}", exc)

        # Extra / 全指令 overlay is still the command UI. Never wait, never
        # tap 返回 ~(1800,1028) or status-X (1740,120).
        if in_battle and self._looks_like_extra_attack(image):
            self.phase = "battle"
            return self._act_extra_attack(image)

        # 1) 战斗内「状态数值/宝具详细」面板：右上白 X 约 (1740,120)
        #    仅在有面板证据时点击，避免过场/弱 dialog 误点
        n = self.popup_dismiss_attempts
        status_x_pts = [
            (1740, 120),  # 状态/宝具详情 X（实测有效）
            (1760, 100),
            (1700, 140),
            (1800, 80),
        ]
        suppress_x = time.time() < float(self._suppress_status_x_until or 0.0)
        panel_ok = (not in_battle) or self._looks_like_status_panel(image)
        if (
            panel_ok
            and not suppress_x
            and (in_battle or not party)
            and (not in_battle or n < self.max_battle_dialog_attempts)
        ):
            x, y = status_x_pts[n % len(status_x_pts)]
            self.nav.click_xy(x, y, random_offset=2)
            self.popup_dismiss_attempts += 1
            self._reset_dialog_wait()
            self.mark(f"dialog_status_x_{x}_{y}")
            time.sleep(0.5)
            if in_battle:
                self.phase = "battle"
            return "dialog_status_x"

        if in_battle and panel_ok and n >= self.max_battle_dialog_attempts:
            self.phase = "error"
            self.mark("battle_dialog_recovery_failed")
            return "battle_dialog_recovery_failed"

        if in_battle and (not panel_ok or suppress_x):
            # 战斗中弱 dialog / 出卡后 FX 暗层 → 等待（有超时，禁止干等 Extra）
            now = time.time()
            if self._dialog_wait_since <= 0.0:
                self._dialog_wait_since = now
            waited = now - float(self._dialog_wait_since)
            extra = self._looks_like_extra_attack(image)
            command_overlay = extra or self._looks_like_command_hand(image)
            if waited >= self._dialog_wait_timeout:
                if extra or command_overlay:
                    logger.warning(
                        "dialog_battle_wait 超时 {:.1f}s Extra/指令叠层 → extra tap",
                        waited,
                    )
                    self._reset_dialog_wait()
                    self.phase = "battle"
                    return self._act_extra_attack(image)
                already = int(getattr(self, "_committed_played", 0) or 0)
                if already >= 3 or self.battle_phase == BattlePhase.COMMAND_COMMITTED:
                    logger.warning(
                        "dialog_battle_wait 超时 {:.1f}s → committed hold",
                        waited,
                    )
                    self._reset_dialog_wait()
                    self.mark("battle_cards_committed_hold")
                    time.sleep(0.5)
                    self.phase = "battle"
                    return "cards_committed_wait"
            self.mark(
                "dialog_battle_wait" if not suppress_x else "dialog_status_x_suppress"
            )
            time.sleep(0.7)
            self.phase = "battle"
            return "dialog_battle_wait"

        # 2) 强模板关闭（仅高置信，避免误点）
        if self.nav.click_template(
            image,
            ["ui.close_button"],
            threshold=0.82,
        ):
            self.popup_dismiss_attempts += 1
            self.mark("dialog_close_x")
            time.sleep(0.5)
            return "dialog_close_x"

        # 3) 仅编队改名：左下「取消」
        if party and self.popup_dismiss_attempts < 3:
            self.phase = "setup"
            self.nav.click_xy(760, 720, random_offset=2)
            self.popup_dismiss_attempts += 1
            self.mark("dialog_cancel_xy")
            time.sleep(0.6)
            return "dialog_cancel"

        if self.nav.click_template(
            image,
            ["ui.cancel_button", "ui.confirm_button"],
            threshold=0.75,
        ):
            self.mark("dialog_template_btn")
            time.sleep(0.5)
            return "dialog_btn"

        self.stuck += 1
        self.mark("dialog_stuck")
        if in_battle:
            self.phase = "battle"
        return "stuck"

    def _design_size(self) -> tuple[int, int]:
        getter = getattr(self.nav, "design_size", None)
        if callable(getter):
            return getter()
        return (1920, 1080)

    def _find_skip_confirm_yes(
        self, image: np.ndarray
    ) -> tuple[int, int] | None:
        """在「是否跳过该段剧情」框中找右侧「是」钮。

        返回 **设计坐标**（1920×1080），供 ``click_xy`` 使用。
        ROI/面积阈值随截图相对设计分辨率缩放，避免 2560 原图误检。
        """
        try:
            import cv2
            import numpy as np

            from core.utils.coords import scale_xy

            ih, iw = image.shape[:2]
            design = self._design_size()
            # 设计空间中央确认框（含 否|是 双钮，y≈800–900）
            dx0, dy0 = 350, 550
            dx1, dy1 = 1570, 980
            x0, y0 = scale_xy(dx0, dy0, design, (iw, ih))
            x1, y1 = scale_xy(dx1, dy1, design, (iw, ih))
            panel = image[y0:y1, x0:x1]
            if panel.size == 0:
                return None
            # 确认框应有明显暗底；普通剧情立绘区往往不够暗/不是中央模态
            dark = float((panel.mean(axis=2) < 90).mean())
            if dark < 0.45:
                return None
            hsv = cv2.cvtColor(panel, cv2.COLOR_BGR2HSV)
            mask = cv2.inRange(hsv, (0, 0, 150), (180, 60, 255))
            k = max(3, int(round(5 * iw / design[0])))
            mask = cv2.morphologyEx(
                mask, cv2.MORPH_OPEN, np.ones((k, k), np.uint8)
            )
            cnts, _ = cv2.findContours(
                mask, cv2.RETR_EXTERNAL, cv2.CHAIN_APPROX_SIMPLE
            )
            area_min = int(2500 * (iw / design[0]) * (ih / design[1]))
            h_min = max(20, int(28 * ih / design[1]))
            w_min = max(80, int(100 * iw / design[0]))
            cands: list[tuple[int, int, int]] = []
            for c in cnts:
                x, y, w, h = cv2.boundingRect(c)
                if w * h < area_min or h < h_min or w < w_min:
                    continue
                # 按钮大致宽高比
                if w < h * 1.5:
                    continue
                cands.append((x0 + x + w // 2, y0 + y + h // 2, w * h))
            # 需要至少两个银钮（否 + 是），取最右为「是」
            if len(cands) < 2:
                return None
            cands.sort(key=lambda t: t[0])
            # 两钮水平间距合理
            left, right = cands[0], cands[-1]
            gap = right[0] - left[0]
            min_gap = int(120 * iw / design[0])
            max_gap = int(500 * iw / design[0])
            if gap < min_gap or gap > max_gap:
                return None
            # 截图像素 → 设计坐标
            return scale_xy(right[0], right[1], (iw, ih), design)
        except Exception:  # noqa: BLE001
            return None

    def act_story(self, image: np.ndarray) -> str:
        """剧情对话：跳过 → 确认「是」→ 或点台词推进。

        FGO 点「跳过」后出「是否跳过该段剧情？ / 否 | 是」，需点右侧「是」。
        实测银钮中心约设计坐标 (1240, 840)。
        """
        # 1) 已在确认框 → 点「是」（返回设计坐标）
        yes = self._find_skip_confirm_yes(image)
        if yes is not None:
            self.nav.click_xy(yes[0], yes[1], random_offset=2)
            self.mark(f"story_skip_yes_{yes[0]}_{yes[1]}")
            time.sleep(0.7)
            return "story_skip_yes"

        if self.nav.click_template(
            image,
            ["ui.skip_button", "ui.story_skip", "ui.dialog_skip"],
            threshold=0.70,
        ):
            self.mark("story_skip_template")
            time.sleep(0.55)
        else:
            # 右上「跳过」（设计坐标）
            self.nav.click_xy(1750, 55, random_offset=3)
            self.mark("story_skip_xy")
            time.sleep(0.55)

        # 2) 跟确认
        img2 = self.nav.screenshot()
        yes2 = self._find_skip_confirm_yes(img2)
        if yes2 is not None:
            self.nav.click_xy(yes2[0], yes2[1], random_offset=2)
            self.mark(f"story_skip_yes_follow_{yes2[0]}_{yes2[1]}")
            time.sleep(0.6)
            return "story_skip_yes"
        # 固定回退（设计坐标）
        self.nav.click_xy(1240, 840, random_offset=2)
        self.mark("story_skip_yes_fixed")
        time.sleep(0.6)
        return "story_skip_yes_fixed"

    def act_unknown_safe(self, image: np.ndarray) -> str:
        """UNKNOWN：只允许安全动作（关弹窗 / 跳过 / 等），禁止固定点轮询。"""
        if self.nav.click_template(
            image,
            ["ui.close_button", "ui.cancel_button", "ui.skip_button"],
            threshold=0.80,
        ):
            self.mark("unknown_close")
            time.sleep(0.5)
            return "unknown_close"
        # 连续 UNKNOWN 时尝试一次跳过（剧情未识别时）
        if self.stuck >= 2 and self.stuck < 5:
            self.nav.click_xy(1750, 55, random_offset=3)
            self.stuck += 1
            self.mark("unknown_try_skip")
            time.sleep(0.4)
            return "unknown_try_skip"
        if self.stuck >= 5 and self.stuck < 8:
            # 点台词区推进
            self.nav.click_xy(960, 900, random_offset=8)
            self.stuck += 1
            self.mark("unknown_try_dialog_tap")
            time.sleep(0.4)
            return "unknown_try_dialog_tap"
        self.stuck += 1
        self.mark("unknown_wait")
        time.sleep(0.4)
        return "unknown_wait"

    @staticmethod
    def _ensure_design_frame(image: np.ndarray) -> np.ndarray:
        import cv2

        if image is None or image.size == 0:
            return image
        if image.shape[1] != 1920 or image.shape[0] != 1080:
            return cv2.resize(image, (1920, 1080), interpolation=cv2.INTER_AREA)
        return image

    @staticmethod
    def _frame_mean_brightness(image: np.ndarray) -> float:
        if image is None or image.size == 0:
            return 0.0
        if image.ndim == 3:
            return float(image.mean())
        return float(image.astype(np.float32).mean())

    def _looks_like_black_transition(self, image: np.ndarray) -> bool:
        """波次切换 / 黑屏演出：几乎全黑或极暗，禁止任何点击。"""
        if image is None or image.size == 0:
            return True
        import cv2

        img = self._ensure_design_frame(image)
        mean = self._frame_mean_brightness(img)
        if mean < 28.0:
            return True
        # 中央大块暗 + 底部无指令卡色带
        center = img[200:880, 200:1720]
        dark_ratio = float((center.mean(axis=2) < 40).mean()) if center.size else 1.0
        hand = img[640:980, 80:1840]
        hand_mean = float(hand.mean()) if hand.size else 0.0
        if dark_ratio >= 0.88 and hand_mean < 45.0:
            return True
        # 整体很暗且无 attack 按钮高置信（由调用方再判）
        if mean < 42.0 and dark_ratio >= 0.75 and hand_mean < 55.0:
            return True
        return False

    def _looks_like_command_hand(self, image: np.ndarray) -> bool:
        """指令卡区是否真像展开手牌（避免黑屏/技能页误出卡）。"""
        if image is None or image.size == 0:
            return False
        img = self._ensure_design_frame(image)
        hand = img[640:980, 80:1840]
        if hand.size == 0:
            return False
        mean = float(hand.mean())
        if mean < 55.0:
            return False
        # 手牌区应有一定饱和色（B/A/Q）
        import cv2

        hsv = cv2.cvtColor(hand, cv2.COLOR_BGR2HSV)
        sat = float(hsv[:, :, 1].mean())
        return sat >= 35.0

    def _reset_dialog_wait(self) -> None:
        self._dialog_wait_since = 0.0

    def _looks_like_extra_attack(self, image: np.ndarray) -> bool:
        """全指令 Extra Attack：中场大立绘 +「全指令」白/金字，或「宝具连携」。

        Also matches the darker 力击 Extra (t24): glyph still present, mid
        darker than classic NP-portrait Extra, 返回 cyan still at bottom-right.
        Skill bar / fresh command hands stay False.
        """
        if image is None or getattr(image, "size", 0) == 0:
            return False
        img = self._ensure_design_frame(image)
        import cv2

        mid = img[240:520, 480:1450]
        if mid.size == 0:
            return False
        hsv = cv2.cvtColor(mid, cv2.COLOR_BGR2HSV)
        mid_white = float(
            cv2.inRange(hsv, (0, 0, 200), (180, 50, 255)).mean()
        ) / 255.0
        mid_std = float(mid.std())
        mid_dark = float((mid.mean(axis=2) < 90).mean())
        glyph = img[320:460, 280:780]
        glyph_white = 0.0
        if glyph.size:
            ghsv = cv2.cvtColor(glyph, cv2.COLOR_BGR2HSV)
            glyph_white = float(
                cv2.inRange(ghsv, (0, 0, 200), (180, 70, 255)).mean()
            ) / 255.0
        # 「获得宝具连携加成」金标题（偏上中）
        banner = img[60:200, 420:1520]
        banner_gold = 0.0
        if banner.size:
            bhsv = cv2.cvtColor(banner, cv2.COLOR_BGR2HSV)
            banner_gold = float(
                cv2.inRange(bhsv, (8, 50, 140), (40, 255, 255)).mean()
            ) / 255.0
        # 返回 cyan at bottom-right (command chrome; never click this)
        back = img[980:1070, 1680:1900]
        back_cyan = 0.0
        if back.size:
            khsv = cv2.cvtColor(back, cv2.COLOR_BGR2HSV)
            back_cyan = float(
                cv2.inRange(khsv, (85, 60, 80), (120, 255, 255)).mean()
            ) / 255.0
        # 白/金字都算；技能栏/普通手牌 glyph 白字很低
        text_ok = glyph_white >= 0.03 or mid_white >= 0.09
        # 宝具连携：金标题 +「全指令」白字 + 中场立绘（不用 mid_gold，技能栏金 UI 会误触）
        link_ok = (
            banner_gold >= 0.06
            and mid_std >= 58.0
            and glyph_white >= 0.025
        )
        classic = mid_white >= 0.09 and mid_std >= 68.0 and glyph_white >= 0.03
        # 力击 Extra: darker mid than 全指令+NP portraits; glyph + 返回 still there
        force_ok = (
            glyph_white >= 0.04
            and mid_std >= 52.0
            and mid_dark >= 0.55
            and mid_white >= 0.03
            and back_cyan >= 0.20
        )
        return classic or (text_ok and mid_std >= 55.0) or link_ok or force_ok

    def _battle_over_no_attack(self, image: np.ndarray, policy: Any) -> bool:
        """enemy_vision 无红条且攻击钮不在 → 结算/加载，禁止点技能。"""
        atk = None
        try:
            atk = self.nav.find_template(image, "ui.attack_button", threshold=0.62)
        except Exception:  # noqa: BLE001
            atk = None
        atk_on = atk is not None and bool(getattr(atk, "found", False))
        if atk_on:
            return False
        obs_e = getattr(policy, "_last_enemy_obs", None)
        try:
            if obs_e is None and hasattr(policy, "observe_enemies"):
                obs_e = policy.observe_enemies(image)
        except Exception:  # noqa: BLE001
            obs_e = getattr(policy, "_last_enemy_obs", None)
        if obs_e is None:
            return False
        try:
            alive = int(getattr(obs_e, "alive_count"))
        except (TypeError, ValueError):
            return False
        notes = list(getattr(obs_e, "notes", []) or [])
        placeholder = any("alive0_fallback" in str(n) for n in notes)
        return alive == 0 or placeholder

    def _card_region_means(self, image: np.ndarray) -> list[float] | None:
        """Mean brightness of the five face-card ROIs, or None if unusable."""
        img = self._ensure_design_frame(image)
        rois = (
            (120, 620, 280, 320),
            (440, 620, 280, 320),
            (760, 620, 280, 320),
            (1080, 620, 280, 320),
            (1400, 620, 280, 320),
        )
        means: list[float] = []
        for x, y, w, h in rois:
            card = img[y : y + h, x : x + w]
            if card.size == 0:
                return None
            means.append(float(card.mean()))
        return means

    def _count_action_stamps(self, image: np.ndarray) -> int | None:
        """Count dimmed (selected) face cards on an Extra overlay.

        Selected cards with 行动 stamps are darker than unused ones. Returns
        None when the split is unclear — caller must not leftover-click then.
        """
        means = self._card_region_means(image)
        if not means:
            return None
        med = float(np.median(np.asarray(means, dtype=np.float64)))
        selected = [i for i, m in enumerate(means) if m < med - 12.0]
        if not selected or len(selected) >= 5:
            return None
        unsel = [m for i, m in enumerate(means) if i not in selected]
        if not unsel:
            return None
        if min(unsel) - max(means[i] for i in selected) < 8.0:
            return None
        return len(selected)

    def _leftover_card_xy(self, image: np.ndarray) -> tuple[int, int] | None:
        """One unselected face-card click after a planned 3-tap with <3 stamps.

        Never used on skill-phase (Attack button back) or a fresh uncommitted
        hand. Stamp count is conservative; None → skip leftover.
        """
        if self._leftover_card_used:
            return None
        if int(getattr(self, "_committed_played", 0) or 0) < 3:
            return None
        try:
            atk = self.nav.find_template(image, "ui.attack_button", threshold=0.62)
        except Exception:  # noqa: BLE001
            atk = None
        if atk is not None and bool(getattr(atk, "found", False)):
            return None
        stamps = self._count_action_stamps(image)
        if stamps is None or stamps >= 3 or stamps < 1:
            return None
        means = self._card_region_means(image)
        if not means:
            return None
        med = float(np.median(np.asarray(means, dtype=np.float64)))
        unsel = [i for i, m in enumerate(means) if m >= med - 12.0]
        if not unsel:
            return None
        idx = max(unsel, key=lambda i: means[i])
        clicks = list(getattr(self.nav, "card_clicks", None) or [])
        if idx < len(clicks):
            x, y = clicks[idx]
            return int(x), int(y)
        # design-res fallback, same y as DEFAULT_CARD_CLICKS
        xs = (270, 620, 970, 1320, 1670)
        return xs[idx], 800

    def _act_extra_attack(self, image: np.ndarray) -> str:
        """全指令停住时点中场立绘；已出卡且缺行动则补一张未选指令卡。"""
        self._reset_dialog_wait()
        already = int(getattr(self, "_committed_played", 0) or 0)
        # Turn-done: once 3 actions are believed in, stay committed (do not
        # re-plan Extra as a new hand). Extra overlay is still command UI.
        if already >= 3:
            self.battle_phase = BattlePhase.COMMAND_COMMITTED
        else:
            self.battle_phase = BattlePhase.ANIMATION

        leftover = self._leftover_card_xy(image)
        if leftover is not None:
            x, y = leftover
            # never 返回 ~(1800,1028) or status-X
            if y >= 980 or x >= 1750:
                leftover = None
            else:
                self._leftover_card_used = True
                self._extra_attack_taps += 1
                self.nav.click_xy(x, y, random_offset=0)
                self.mark("battle_extra_leftover_card")
                time.sleep(0.55)
                return "extra_attack"

        self._extra_attack_taps += 1
        if self._extra_attack_taps <= 3:
            self.nav.click_xy(1080, 400, random_offset=0)
            self.mark(f"battle_extra_attack_{self._extra_attack_taps}")
        else:
            clicks = getattr(self.nav, "card_clicks", None) or []
            if len(clicks) > 2:
                x, y = clicks[2]
                self.nav.click_xy(x, y, random_offset=0)
            else:
                self.nav.click_xy(970, 800, random_offset=0)
            self.mark("battle_extra_attack_fallback_card")
        time.sleep(0.55)
        return "extra_attack"

    def _command_hand_is_degenerate(
        self,
        image: np.ndarray,
        colors: list | None = None,
    ) -> bool:
        """True when card arts look cloned (transition frame) — skip clicks."""
        try:
            from core.battle.card_vision import (
                CommandCardVision,
                is_degenerate_pairwise,
                pairwise_art_matrix,
            )

            cv = CommandCardVision()
            n = 5
            arts = [cv.crop_card_art(image, i) for i in range(n)]
            if sum(1 for a in arts if a is not None) < 3:
                return True
            sim = pairwise_art_matrix(arts)
            color_names = None
            if colors:
                color_names = []
                for item in colors[:n]:
                    if isinstance(item, tuple):
                        c0 = item[0]
                        color_names.append(
                            c0.value if hasattr(c0, "value") else str(c0)
                        )
                    else:
                        color_names.append(
                            item.value if hasattr(item, "value") else str(item)
                        )
            return is_degenerate_pairwise(sim, colors=color_names)
        except Exception as exc:  # noqa: BLE001
            logger.debug("degenerate hand check: {}", exc)
            return False

    def _looks_like_status_panel(self, image: np.ndarray) -> bool:
        """宝具/状态详情大面板：暗底但不至于全黑，右上有亮区（白 X）。

        战斗中技能/宝具 FX 也会偏暗，故提高 dark 与 corner 门槛，
        并要求右上存在高亮像素簇（像关闭钮）。
        """
        if image is None or image.size == 0:
            return False
        img = self._ensure_design_frame(image)
        mean = self._frame_mean_brightness(img)
        if mean < 25.0 or mean > 110.0:
            return False
        import cv2

        mid = img[120:900, 200:1700]
        dark = float((mid.mean(axis=2) < 65).mean()) if mid.size else 0.0
        corner = img[40:160, 1650:1900]
        if corner.size == 0:
            return False
        corner_bright = float((corner.mean(axis=2) > 170).mean())
        # 右上高亮连通区域（近似 X 按钮）
        gray = cv2.cvtColor(corner, cv2.COLOR_BGR2GRAY)
        _, bw = cv2.threshold(gray, 175, 255, cv2.THRESH_BINARY)
        bright_px = int(np.count_nonzero(bw))
        # 真面板：中部大暗 + 右上明显亮块；FX 往往全暗或无稳定亮点
        if dark >= 0.62 and corner_bright >= 0.035 and bright_px >= 80:
            return True
        if dark >= 0.70 and corner_bright >= 0.05 and bright_px >= 40:
            return True
        return False

    def _note_battle_action(self, *, suppress_status_x_s: float = 2.8) -> None:
        """Mark recent cards/NP/attack so status_x is suppressed briefly.

        Default ≥2.5s：出卡/技能后 FX 暗层勿当状态面板乱点 X。
        """
        self._suppress_status_x_until = time.time() + float(suppress_status_x_s)

    @staticmethod
    def _looks_like_story_skip_frame(image: np.ndarray) -> bool:
        """Recognize skip-only story frames that miss the usual nameplate signal."""
        if image is None or image.size == 0:
            return False
        import cv2

        if image.shape[1] != 1920 or image.shape[0] != 1080:
            image = cv2.resize(image, (1920, 1080), interpolation=cv2.INTER_AREA)
        # 极暗黑屏不是剧情
        if float(image.mean()) < 35.0:
            return False
        bottom = image[760:1020, 60:1700]
        skip = image[20:110, 1580:1900]
        bottom_dark = float((bottom.mean(axis=2) < 100).mean()) if bottom.size else 0.0
        skip_white = 0.0
        if skip.size:
            hsv = cv2.cvtColor(skip, cv2.COLOR_BGR2HSV)
            skip_white = float(
                cv2.inRange(hsv, (0, 0, 170), (180, 60, 255)).mean()
            ) / 255.0
        return bottom_dark >= 0.85 and skip_white >= 0.08

    def recover_battle_unknown(self, image: np.ndarray) -> str:
        """UNKNOWN 战斗帧恢复：过场只等，确认 UI 后再点；禁止盲放宝具。"""
        if self.battle_phase == BattlePhase.COMMAND_COMMITTED:
            self.battle_phase = BattlePhase.ANIMATION
            self.mark("battle_command_committed")
            time.sleep(0.7)
            return "battle_command_committed"

        # 黑屏/波次切换：只等待，不计入失败次数（避免长过场耗尽预算）
        if self._looks_like_black_transition(image):
            self.battle_phase = BattlePhase.ANIMATION
            self.mark("battle_unknown_black_wait")
            time.sleep(0.9)
            return "battle_unknown_black_wait"

        self.battle_unknown_attempts += 1

        if self._looks_like_story_skip_frame(image):
            self.mark("battle_unknown_story")
            return self.act_story(image)

        # 状态面板：只在有面板证据时关 X（出卡/技能后 ≥2.5s 内抑制；动画暗层优先 wait）
        if time.time() < float(self._suppress_status_x_until or 0.0):
            self.mark("battle_unknown_status_x_suppress")
            time.sleep(0.6)
            return "battle_unknown_status_x_suppress"
        if (
            self._looks_like_status_panel(image)
            and self.popup_dismiss_attempts < 4
        ):
            return self.act_dismiss_dialog(image, party=False)

        # UNKNOWN 恢复默认禁止出卡：动画/过场/假手牌只 sleep 等待，交下一 tick 再分类。
        # 真出卡仅由正式 BATTLE_COMMAND handler 负责，避免演出帧误点指令卡。
        colors = self.nav.classify_card_colors_hsv(image)
        known = sum(
            1
            for color, conf in colors
            if color.value != "unknown" and conf > 0.55
        )
        if known >= 4 and self._command_hand_is_degenerate(image, colors):
            self.mark("battle_unknown_degenerate_wait")
            time.sleep(0.5)
            return "battle_unknown_degenerate_wait"
        if known >= 4 and self._looks_like_command_hand(image):
            # 看似手牌但分类仍是 UNKNOWN → 多半过场/过渡，等待 reclassify
            self.mark("battle_unknown_hand_wait")
            time.sleep(0.55)
            return "battle_unknown_hand_wait"

        # 攻击钮：提高阈值，避免演出误点
        if self.nav.click_template(image, ["ui.attack_button"], threshold=0.78):
            self.mark("battle_unknown_attack")
            time.sleep(0.8)
            return "battle_unknown_attack"

        if self.battle_unknown_attempts <= self.max_battle_unknown_attempts:
            self.mark("battle_unknown_bounded_wait")
            time.sleep(0.7)
            return "battle_unknown_bounded_wait"

        # 耗尽后仍只等待，不再乱点；由外层 max_unknown 兜底
        self.mark("battle_unknown_soft_wait")
        time.sleep(1.0)
        return "battle_unknown_soft_wait"

    # ------------------------------------------------------------------
    # 各阶段动作
    # ------------------------------------------------------------------

    def act_home(self, image: np.ndarray) -> str:
        """主页：小图识别目标副本 → 点匹配坐标；未命中则滑动列表。"""
        self.phase = "home"

        # 先确认目标是否已在列表可见
        hit = self.nav.find_target_story(image)
        if hit is not None and hit.found:
            ok = self.nav.open_next_story(image, allow_fixed_fallback=False)
            if ok:
                self.home_scroll_attempts = 0
                self.mark(f"home_open_story:{hit.name}:{hit.confidence:.2f}")
                time.sleep(1.2)
                return "opened_story"

        # 「下一个」黄标（当前推荐主线，通常就是目标）
        ok = self.nav.open_next_story(image, allow_fixed_fallback=False)
        if ok:
            self.home_scroll_attempts = 0
            self.mark("home_open_via_next_or_target")
            time.sleep(1.2)
            return "opened_story"

        # 未识别到：滑动列表再找（不盲点固定坐标）
        # 列表从上到下：第一～第五特异点 → … → 冬木；底部常见冬木时需先 down 回到上方
        if self.home_scroll_attempts < self.max_list_scrolls:
            n = self.home_scroll_attempts
            if n < 5:
                direction = "down"  # 内容下移，露出上方的第五特异点
            elif n < 8:
                direction = "up"
            else:
                direction = "down" if n % 2 == 0 else "up"
            self.nav.scroll_quest_list(direction)
            self.home_scroll_attempts += 1
            self.mark(f"home_scroll_{self.home_scroll_attempts}_{direction}")
            time.sleep(0.7)
            return "scrolled"

        self.stuck += 1
        self.mark("home_stuck_no_target_template")
        return "stuck"

    def act_map(self, image: np.ndarray) -> str:
        """地图：先全屏识别点击，未命中才小幅轻拖（≤120px），禁止大甩死循环。"""
        self.phase = "map"

        # 校验目标地图；不对则回管理室（只点一次）
        if not self.nav.is_target_story_map(image):
            office = self.nav.find_template(image, "ui.map_office", threshold=0.7)
            if office is not None and office.found:
                self.nav.click_match_center(office, image=image)
                self.mark("map_wrong_chapter_back_office")
                time.sleep(1.0)
                self.phase = "home"
                self.map_drag_attempts = 0
                return "wrong_map_back"
            self.mark("map_unknown_no_e5_title")

        # 关键原则：当前截图上找得到就点，绝不先拖
        ok = self.nav.map_click_next_node(image)
        if ok:
            self.map_drag_attempts = 0
            self.mark("map_click_next")
            sec = self._try_read_story_section(image)
            if sec is not None:
                self._story_section = sec
                logger.info(
                    "story section from map: 第{}节 → quest {}",
                    sec,
                    infer_e5_quest_id(sec),
                )
            time.sleep(1.2)
            return "map_next_clicked"

        # 仅当完全看不到「下一个」时，才小幅轻拖（硬上限 max_map_drags）
        max_drags = min(self.max_map_drags, 4)  # 最多 4 次，防死循环
        if self.map_drag_attempts < max_drags:
            # 小步：约 100px，四方向各一次
            pattern = [
                (100, 60),    # 轻向 SE，略露 NW
                (-100, 0),    # 西
                (0, -80),     # 北
                (80, -60),    # 东北
            ]
            dx, dy = pattern[self.map_drag_attempts % len(pattern)]
            self.nav.map_drag(dx, dy)
            self.map_drag_attempts += 1
            self.mark(f"map_nudge_{self.map_drag_attempts}_{dx}_{dy}")
            time.sleep(0.5)
            return "map_nudged"

        self.stuck += 1
        self.mark("map_stuck_no_next_stop")  # 停止，不再拖
        return "stuck"

    def _get_support_selector(self):
        """懒加载助战选择器（config/support.yaml）。"""
        if self._support_selector is not None:
            return self._support_selector
        try:
            from core.support.selector import SupportSelector
            from core.utils.config import get_project_root, load_yaml

            path = get_project_root() / "config" / "support.yaml"
            cfg = load_yaml(path) if path.is_file() else {}
            self._support_selector = SupportSelector(
                nav=self.nav,
                support_cfg=cfg,
                settings=self.settings,
            )
        except Exception as exc:  # noqa: BLE001
            logger.warning("SupportSelector 初始化失败: {}", exc)
            self._support_selector = False  # type: ignore[assignment]
        return self._support_selector

    def _load_support_pick_cache(self) -> dict:
        try:
            import yaml
            from core.utils.config import get_project_root

            cache_path = (
                get_project_root() / "config" / "teams" / "last_support_pick.yaml"
            )
            if cache_path.is_file():
                return yaml.safe_load(cache_path.read_text(encoding="utf-8")) or {}
        except Exception as exc:  # noqa: BLE001
            logger.debug("助战缓存读取失败: {}", exc)
        return {}

    def _expected_support_collection(self) -> int | None:
        """目标助战 collection：缓存优先，其次 support.yaml。"""
        cache = self._load_support_pick_cache()
        col = cache.get("collection")
        if col is not None:
            try:
                return int(col)
            except (TypeError, ValueError):
                pass
        try:
            import yaml
            from core.utils.config import get_project_root

            path = get_project_root() / "config" / "support.yaml"
            if path.is_file():
                cfg = yaml.safe_load(path.read_text(encoding="utf-8")) or {}
                if cfg.get("collection") is not None:
                    return int(cfg["collection"])
        except Exception as exc:  # noqa: BLE001
            logger.debug("support.yaml collection 读取失败: {}", exc)
        return None

    def _click_formation_back(self, image: np.ndarray | None = None) -> bool:
        """编队确认页点「返回」回助战列表。"""
        if image is not None and self.nav.click_template(
            image,
            ["ui.back_button", "ui.return_button", "ui.close_button"],
            threshold=0.72,
        ):
            return True
        # 设计分辨率左上角「返回」
        self.nav.click_xy(90, 48, random_offset=2)
        return True

    def _resolve_export_quest(self) -> tuple[int | None, int]:
        """quest_id for exported team YAML: settings → 第N节 → name lookup."""
        nav = self.settings.get("navigation") or {}
        battle = self.settings.get("battle") or {}
        qid: int | None = None
        for src in (nav.get("quest_id"), battle.get("quest_id")):
            if src is None:
                continue
            if isinstance(src, str) and "_p" in src:
                try:
                    qid = int(src.split("_p")[0])
                    break
                except ValueError:
                    continue
            try:
                qid = int(src)
                break
            except (TypeError, ValueError):
                continue
        if qid is None and self._story_section is not None:
            qid = infer_e5_quest_id(self._story_section)
        if qid is None:
            name = self._story_quest_name or nav.get("quest_name") or battle.get("quest_name")
            if name:
                qid = lookup_quest_id_by_name(str(name))
        phase = 1
        ph = nav.get("phase") or battle.get("phase") or nav.get("quest_phase")
        if ph is not None:
            try:
                phase = int(ph)
            except (TypeError, ValueError):
                phase = 1
        return qid, phase

    def _try_read_story_section(self, image: np.ndarray) -> int | None:
        """Cheap digit read of 第N节 near the next-quest / section template."""
        if image is None or getattr(image, "size", 0) == 0:
            return None
        try:
            from core.support.digits import read_number
        except Exception:  # noqa: BLE001
            return None

        ih, iw = image.shape[:2]

        def _read_roi(x: int, y: int, w: int, h: int) -> int | None:
            x0 = max(0, x)
            y0 = max(0, y)
            patch = image[y0 : min(ih, y0 + h), x0 : min(iw, x0 + w)]
            if patch.size == 0:
                return None
            v = read_number(
                patch,
                min_digits=1,
                max_digits=2,
                threshold=0.30,
                min_value=1,
                max_value=22,
            )
            if v is None:
                return None
            n = int(v)
            return n if 1 <= n <= 22 else None

        try:
            hit = self.nav.find_template(image, "ui.quest_section", threshold=0.62)
            if hit is not None and hit.found:
                x, y = hit.location
                w, h = hit.size
                sec = _read_roi(x, y, w + 90, max(h, 36) + 8)
                if sec is not None:
                    return sec
            hit2 = self.nav.find_template(image, "ui.next_quest_label", threshold=0.62)
            if hit2 is not None and hit2.found:
                x, y = hit2.location
                w, h = hit2.size
                sec = _read_roi(x, y + h, max(w, 160), 48)
                if sec is not None:
                    return sec
        except Exception as exc:  # noqa: BLE001
            logger.debug("story section OCR skip: {}", exc)
        return None

    def _try_read_party_on_confirm(self, image: np.ndarray) -> bool:
        """队伍确认页：读身份 + 卡面 ATK/HP/等级，写出 team YAML（不长按详情）。

        返回 True 表示本 tick 已处理（含校验失败返回助战）。
        """
        if self.party_read_done or not self.read_party_on_confirm:
            return False
        try:
            from core.party.formation_reader import (
                FormationReader,
                is_formation_confirm_screen,
            )
            from core.utils.config import get_project_root
        except Exception as exc:  # noqa: BLE001
            logger.warning("编队模块不可用: {}", exc)
            self.party_read_done = True
            return False

        if not is_formation_confirm_screen(image):
            return False

        try:
            reader = FormationReader()
            slots = reader.identify_all(image)
            reader.apply_atk_hp_from_image(slots, image)

            cache = self._load_support_pick_cache()
            expected_col = self._expected_support_collection()
            skills = cache.get("skills")
            cache_level = cache.get("level")

            # 助战角标 / collection 对齐
            support_slots = [s for s in slots if s.is_support and not s.is_empty]
            matched_support = None
            if expected_col is not None:
                for sl in slots:
                    if sl.is_empty or sl.collection_no is None:
                        continue
                    if int(sl.collection_no) == int(expected_col):
                        matched_support = sl
                        break

            # 校验：目标 collection 必须出现在编队（防助战脸假阳性）
            if (
                self.verify_support_on_formation
                and expected_col is not None
                and matched_support is None
                and self.support_verify_fails < self.max_support_verify_fails
            ):
                found = [
                    s.collection_no
                    for s in slots
                    if not s.is_empty and s.collection_no is not None
                ]
                self.support_verify_fails += 1
                logger.warning(
                    "助战校验失败: 期望 #{} 不在编队 {} (fail {}/{})",
                    expected_col,
                    found,
                    self.support_verify_fails,
                    self.max_support_verify_fails,
                )
                self.mark(f"support_verify_fail:{expected_col}")
                self._click_formation_back(image)
                self.support_done = False
                self.party_read_done = False
                time.sleep(1.0)
                return True

            # 注入：优先角标位；否则匹配 collection；再否则唯一高 ATK 位
            target_sl = matched_support
            if target_sl is None and support_slots:
                target_sl = support_slots[0]
            if target_sl is not None:
                target_sl.is_support = True
                if skills:
                    target_sl.skill_levels = [int(x) for x in list(skills)[:3]]
                    while len(target_sl.skill_levels) < 3:
                        target_sl.skill_levels.append(0)
                if cache_level is not None and target_sl.level is None:
                    try:
                        target_sl.level = int(cache_level)
                    except (TypeError, ValueError):
                        pass
            elif expected_col is not None:
                # 校验关闭或已耗尽重试：仍尝试按 collection 标 is_support
                for sl in slots:
                    if sl.collection_no is not None and int(sl.collection_no) == int(
                        expected_col
                    ):
                        sl.is_support = True
                        if skills:
                            sl.skill_levels = [int(x) for x in list(skills)[:3]]
                            while len(sl.skill_levels) < 3:
                                sl.skill_levels.append(0)
                        break

            from core.party.formation_reader import FormationReadResult

            result = FormationReadResult(success=True, slots=slots, frames_used=1)
            qid, phase = self._resolve_export_quest()
            data = result.to_team_yaml_dict(quest_id=qid, phase=phase)
            out = get_project_root() / self.party_team_out
            out.parent.mkdir(parents=True, exist_ok=True)
            import yaml

            header = (
                "# story 主线编队确认自动导出\n"
                "# ATK/HP/等级: 卡面；技能: 助战列表缓存（未长按详情）\n"
            )
            out.write_text(
                header + yaml.safe_dump(data, allow_unicode=True, sort_keys=False),
                encoding="utf-8",
            )
            n_occ = sum(1 for s in slots if not s.is_empty and s.collection_no)
            self.party_read_done = True
            self.mark(f"party_read:{n_occ}slots->{out.name}")
            logger.info("编队确认已导出 {} 人 -> {}", n_occ, out)
            try:
                self.get_live_policy().reload_team(out)
                self.get_live_policy().reset_battle()
            except Exception as exc:  # noqa: BLE001
                logger.debug("live_policy reload after party: {}", exc)
            return True
        except Exception as exc:  # noqa: BLE001
            logger.warning("编队确认读数失败: {}", exc)
            self.party_read_done = True  # 避免死循环
            return False

    def act_support(self, image: np.ndarray) -> str:
        """助战列表：职阶筛选 + 从者识别（仅 ScreenState.SUPPORT）。"""
        self.phase = "setup"
        self.setup_clicks += 1
        selector = self._get_support_selector()
        if not (
            selector
            and getattr(selector, "enabled", False)
        ):
            self.mark("support_selector_disabled")
            return "support_disabled"

        if self.support_attempts >= self.max_support_attempts:
            self.nav.click_named("support_first")
            self.mark("support_fallback_first")
            time.sleep(1.0)
            return "support_fallback"

        self.support_attempts += 1
        result = selector.select(image, ensure_class=True)
        if result.success:
            self.mark(
                f"support_pick:{result.servant_id}:lv{result.level}:c{result.confidence:.2f}"
            )
            try:
                import yaml
                from core.utils.config import get_project_root

                col = None
                cfg = getattr(selector, "cfg", {}) or {}
                if cfg.get("collection") is not None:
                    col = int(cfg["collection"])
                elif str(result.servant_id).isdigit():
                    col = int(result.servant_id)
                cache = {
                    "success": True,
                    "servant_id": result.servant_id,
                    "collection": col,
                    "level": result.level,
                    "skills": list(result.skills) if result.skills else None,
                    "confidence": float(result.confidence),
                }
                out_c = (
                    get_project_root()
                    / "config"
                    / "teams"
                    / "last_support_pick.yaml"
                )
                out_c.parent.mkdir(parents=True, exist_ok=True)
                out_c.write_text(
                    "# story 选助战列表采样\n"
                    + yaml.safe_dump(cache, allow_unicode=True, sort_keys=False),
                    encoding="utf-8",
                )
            except Exception as exc:  # noqa: BLE001
                logger.debug("助战缓存写出失败: {}", exc)
            time.sleep(1.2)
            img2 = self.nav.screenshot()
            still = self.classify_screen(img2).state == ScreenState.SUPPORT
            if not still:
                self.support_done = True
                self.mark("support_left_list")
                return "support_selected"
            self.mark("support_clicked_still_list")
            return "support_retry"
        self.mark(f"support_miss:{result.reason}")
        return "support_miss"

    def act_formation(self, image: np.ndarray) -> str:
        """编队确认：读编队 → 点开始任务（仅 ScreenState.FORMATION）。"""
        self.phase = "setup"
        self.setup_clicks += 1

        handled = self._try_read_party_on_confirm(image)
        if handled and not self.party_read_done:
            # 助战二次校验失败已点返回，本 tick 不再点开始任务
            return self.last_action or "support_verify_fail"
        if handled and self.party_read_done:
            time.sleep(0.2)
            if self.nav.click_template(
                image,
                ["ui.party_start", "ui.quest_start", "ui.confirm_button"],
                threshold=0.65,
            ):
                self.mark("party_start_after_read")
                time.sleep(0.8)
                return "party_start"
            self.nav.click_named("party_start")
            self.mark("party_start_fixed_after_read")
            time.sleep(0.8)
            return "party_start_fixed"

        if self.nav.click_template(
            image,
            ["ui.party_start", "ui.quest_start", "ui.confirm_button"],
            threshold=0.65,
        ):
            self.mark("party_start_template")
            time.sleep(0.8)
            return "party_start"

        self.nav.click_named("party_start")
        self.mark("party_start_fixed")
        time.sleep(0.8)
        return "party_start_fixed"

    def act_setup(self, image: np.ndarray) -> str:
        """兼容入口：再分类后分流（新代码应直接 tick）。"""
        obs = self.classify_screen(image)
        if obs.state == ScreenState.PARTY_DIALOG:
            return self.act_dismiss_dialog(image, party=True)
        if obs.state == ScreenState.DIALOG:
            return self.act_dismiss_dialog(image, party=False)
        if obs.state == ScreenState.SUPPORT:
            return self.act_support(image)
        if obs.state == ScreenState.FORMATION:
            return self.act_formation(image)
        # 剧情/确认类：仅模板，禁止固定点轮询
        self.phase = "setup"
        self.setup_clicks += 1
        if self.nav.click_template(
            image,
            [
                "ui.quest_start",
                "ui.party_start",
                "ui.confirm_button",
                "ui.next_button",
                "ui.support_confirm",
            ],
            threshold=0.70,
        ):
            self.mark("setup_template_click")
            time.sleep(0.8)
            return "setup_click"
        self.stuck += 1
        self.mark("setup_no_template")
        return "setup_wait"

    def act_battle(self, image: np.ndarray) -> str:
        """战斗：仅在 BATTLE_* 时调用；入口再校验防误入。"""
        obs = self.classify_screen(image)
        if obs.state == ScreenState.FORMATION:
            return self.act_formation(image)
        if obs.state == ScreenState.SUPPORT:
            return self.act_support(image)
        if obs.state not in (
            ScreenState.BATTLE_COMMAND,
            ScreenState.BATTLE_SKILL,
        ):
            logger.warning("act_battle 拒绝非战斗界面: {}", obs)
            if obs.state == ScreenState.HOME:
                return self.act_home(image)
            if obs.state == ScreenState.STORY_MAP:
                return self.act_map(image)
            if obs.state in (ScreenState.PARTY_DIALOG, ScreenState.DIALOG):
                # Extra overlay must fire even if classifier says dialog.
                if self._looks_like_extra_attack(image):
                    if self.phase != "battle":
                        self._begin_battle()
                    else:
                        self.phase = "battle"
                    self.battle_unknown_attempts = 0
                    return self._act_extra_attack(image)
                return self.act_dismiss_dialog(
                    image, party=obs.state == ScreenState.PARTY_DIALOG
                )
            if obs.state == ScreenState.RESULT:
                return self.act_result(image)
            return self.act_unknown_safe(image)

        entering_battle = self.phase != "battle"
        if entering_battle:
            self._begin_battle()
        else:
            self.phase = "battle"
        self.battle_unknown_attempts = 0
        self._battle_entry_ticks += 1
        policy = self.get_live_policy()
        # 仅确认波次**增加**时清 skills_used（OCR 闪烁不重置）
        wave_number = policy.detect_wave_number(image)
        if wave_number is not None and policy.on_wave_seen(wave_number):
            self.skills_used_this_wave = False
            self.mark(f"battle_wave_{wave_number}")

        # Policy plans the pending turn, while battle_turns counts only turns
        # whose three cards have actually been submitted.
        next_turn = self.battle_turns + 1
        policy.on_battle_turn(next_turn)

        # ---- BATTLE_COMMAND：真手牌才出卡；攻击钮仍在则当技能阶段 ----
        if obs.state == ScreenState.BATTLE_COMMAND:
            extra_now = self._looks_like_extra_attack(image)
            if extra_now:
                return self._act_extra_attack(image)

            if self.battle_phase == BattlePhase.COMMAND_COMMITTED:
                elapsed = time.time() - float(self._committed_at or 0.0)
                if elapsed < self._committed_timeout:
                    self.mark("battle_cards_committed_wait")
                    time.sleep(0.5)
                    return "cards_committed_wait"
                # 超时：Extra / 已出 3 张禁止再点宝具或指令卡
                already = int(getattr(self, "_committed_played", 0) or 0)
                if extra_now or already >= 3:
                    logger.warning(
                        "committed_wait 超时 {:.1f}s，已出{}张/extra={} → 等待",
                        elapsed,
                        already,
                        extra_now,
                    )
                    self.mark("battle_cards_committed_hold")
                    time.sleep(0.5)
                    return "cards_committed_wait"
                logger.warning(
                    "committed_wait 超时 {:.1f}s，新鲜手牌重试出卡", elapsed
                )
                self.battle_phase = BattlePhase.COMMAND
                self.mark("battle_cards_committed_timeout")

            if self.battle_phase == BattlePhase.ANIMATION:
                self.battle_phase = BattlePhase.COMMAND

            self.battle_phase = BattlePhase.COMMAND
            # 先看攻击钮：技能阶段常被分成 command，且假手牌 hand_ok=True
            atk = self.nav.find_template(
                image, "ui.attack_button", threshold=0.62
            )
            if atk is not None and atk.found:
                self.mark("battle_command_prefer_skill")
            else:
                colors = self.nav.classify_card_colors_hsv(image)
                known = sum(
                    1 for c, conf in colors if c.value != "unknown" and conf > 0.4
                )
                hand_ok = self._looks_like_command_hand(image)
                degenerate = self._command_hand_is_degenerate(image, colors)

                if hand_ok and not degenerate and known >= 2:
                    n = self.nav.play_command_cards(
                        image,
                        count=3,
                        prefer_np=self.prefer_np_cards,
                        policy=policy,
                    )
                    self.mark(f"battle_cards_{n}")
                    if n == 3:
                        self._commit_battle_turn(policy)
                    time.sleep(1.5)
                    return "cards" if n == 3 else "cards_partial"

                if hand_ok and not degenerate and known >= 1:
                    n = self.nav.play_command_cards(
                        image,
                        count=3,
                        prefer_np=self.prefer_np_cards,
                        policy=policy,
                    )
                    if n > 0:
                        self.mark(f"battle_cards_weakhsv_{n}")
                        if n == 3:
                            self._commit_battle_turn(policy)
                        time.sleep(1.5)
                        return "cards" if n == 3 else "cards_partial"

                # 假手牌 / 过场：短等（攻击钮未出现才走到这里）
                self.mark(
                    "battle_cards_degenerate_wait"
                    if degenerate
                    else "battle_cards_no_hand_wait"
                )
                time.sleep(0.45)
                return "cards_wait"

        # ---- BATTLE_SKILL（或 command 降级）：技能再攻击 ----
        if self.battle_phase in (
            BattlePhase.COMMAND_COMMITTED,
            BattlePhase.ANIMATION,
            BattlePhase.WAITING,
            BattlePhase.COMMAND,
        ):
            self.battle_phase = BattlePhase.SKILL

        # 结算/加载被误判成技能栏：无存活敌人且无攻击钮 → 禁止点技能
        if self._battle_over_no_attack(image, policy):
            self.mark("battle_over_wait")
            time.sleep(0.45)
            return "battle_over_wait"

        if self.use_battle_skills and not self.skills_used_this_wave:
            try:
                policy.capture_frontline_faces(image, skill_phase=True)
            except Exception:  # noqa: BLE001
                pass
            try:
                policy.observe_enemies(image)
            except Exception:  # noqa: BLE001
                pass
            # 技能阶段读底栏宝具% → LiveSim，保证进指令卡前 can_use_np
            try:
                if hasattr(policy, "sync_np_from_skill_phase"):
                    policy.sync_np_from_skill_phase(image, nav=self.nav)
            except Exception as exc:  # noqa: BLE001
                logger.debug("skill-phase NP sync skip: {}", exc)
            plan = None
            if self.skill_mode not in ("all",):
                plan = policy.plan_skills(turn=next_turn)
                if not plan and self.skill_mode == "auto" and not policy.frontline:
                    plan = None
                    logger.info("技能 auto 无前排数据，回退全开")
            fl_cols = None
            try:
                from core.battle.skill_vision import collections_from_frontline

                fl_cols = collections_from_frontline(
                    getattr(policy, "frontline", None)
                )
            except Exception:  # noqa: BLE001
                fl_cols = None
            n_sk = self.nav.use_frontline_skills(
                image,
                force=True,
                plan=plan,
                frontline_collections=fl_cols,
            )
            self.mark(f"battle_skills_{n_sk}")
            if n_sk > 0:
                self.skills_used_this_wave = True
                used = getattr(self.nav, "last_used_skill_items", None)
                mark_src = used if used else plan
                if mark_src:
                    policy.mark_skills_used(mark_src)
                time.sleep(1.1)
                image = self.nav.screenshot()
                # 技能后 NP 可能变化，再同步一次
                try:
                    if hasattr(policy, "sync_np_from_skill_phase"):
                        policy.sync_np_from_skill_phase(image, nav=self.nav)
                except Exception:  # noqa: BLE001
                    pass
                self._note_battle_action(suppress_status_x_s=2.8)
                return "skills"
            else:
                logger.warning("技能点击数为 0，下 tick 重试")
        elif self.use_battle_skills and self.skills_used_this_wave:
            self.mark("battle_skills_already_used")

        self.nav.click_attack(image)
        self.mark("battle_attack")
        self.battle_phase = BattlePhase.ATTACK_PENDING
        self._note_battle_action(suppress_status_x_s=2.8)
        time.sleep(0.6)
        return "attack_pending"

    def act_result(self, image: np.ndarray) -> str:
        self.phase = "result"
        self.battle_phase = BattlePhase.RESULT
        self.result_clicks += 1
        self.skills_used_this_wave = False
        if self.nav.click_template(
            image,
            ["ui.next_button", "ui.close_button", "ui.confirm_button"],
            threshold=0.65,
        ):
            self.mark("result_template")
            time.sleep(0.8)
            return "result_click"
        keys = ["result_next", "result_center", "dialog_next"]
        key = keys[self.result_clicks % len(keys)]
        self.nav.click_named(key)
        self.mark(f"result_fixed_{key}")
        time.sleep(0.8)
        return "result_fixed"

    def tick(self, image: np.ndarray, vision_state: str | None = None) -> str:
        """单步推进：先 ScreenClassifier，再按界面分支动作。

        ``vision_state`` 仅作日志兼容，**不再**单独决定点击目标。
        """
        if not self.enabled:
            return "disabled"

        obs = self.classify_screen(image)
        st = obs.state
        action = "none"

        # 每 tick 结构化日志
        logger.info(
            "tick screen={} conf={:.2f} phase={} evidence={} vs={}",
            st.value,
            obs.confidence,
            self.phase,
            obs.evidence[:5],
            (vision_state or "")[:32],
        )

        if st == ScreenState.HOME:
            # 战斗中弱 HOME 匹配勿跳回主页（演出/UI 碎片）
            if self.phase == "battle" and obs.confidence < 0.95:
                self.mark("battle_ignore_weak_home")
                time.sleep(0.5)
                action = "battle_wait"
            else:
                action = self.act_home(image)
        elif st == ScreenState.STORY_MAP:
            action = self.act_map(image)
        elif st == ScreenState.SUPPORT:
            # 战斗中禁止弱 SUPPORT 误入助战选择（演出/UI 碎片）
            if self.phase == "battle" and obs.confidence < 0.90:
                self.mark("battle_ignore_weak_support")
                time.sleep(0.5)
                action = "battle_wait"
            else:
                action = self.act_support(image)
        elif st == ScreenState.FORMATION:
            if self.phase == "battle" and obs.confidence < 0.95:
                # 战场误判编队：等待/继续战斗逻辑
                self.mark("battle_ignore_weak_formation")
                time.sleep(0.5)
                action = "battle_wait"
            else:
                action = self.act_formation(image)
        elif st == ScreenState.PARTY_DIALOG:
            action = self.act_dismiss_dialog(image, party=True)
        elif st == ScreenState.STORY:
            action = self.act_story(image)
        elif st == ScreenState.DIALOG:
            # 战斗中暗层多为状态面板/技能演出，按关闭 X 处理，不点编队取消
            action = self.act_dismiss_dialog(image, party=False)
        elif st in (ScreenState.BATTLE_COMMAND, ScreenState.BATTLE_SKILL):
            # 成功进入战斗后清弹窗计数 / 弱 dialog 等待计时
            self.popup_dismiss_attempts = 0
            self.battle_unknown_attempts = 0
            if st == ScreenState.BATTLE_SKILL:
                self._reset_dialog_wait()
            action = self.act_battle(image)
        elif st == ScreenState.RESULT:
            self.popup_dismiss_attempts = 0
            self.battle_unknown_attempts = 0
            action = self.act_result(image)
        elif st == ScreenState.LOADING:
            self.mark("loading_wait")
            time.sleep(0.5)
            action = "loading_wait"
        else:
            # UNKNOWN：战斗阶段可能是状态/宝具详情面板（暗底未达 DIALOG 阈值）
            if self.phase == "battle":
                action = self.recover_battle_unknown(image)
            else:
                action = self.act_unknown_safe(image)

        logger.info(
            "tick action={} screen={} conf={:.2f}",
            action,
            st.value,
            obs.confidence,
        )
        return action
