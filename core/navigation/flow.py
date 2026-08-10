"""主线流程控制器：在状态机 handler 中驱动进本与战斗。

两层状态：
  - **界面层** :class:`~core.vision.screen_classifier.ScreenState`（瞬时、可观测）
  - **流程层** ``self.phase`` / FlowPhase（有记忆的业务进度）

规则：界面驱动转移；流程只允许合法边；禁止仅凭 phase 点固定位。
"""

from __future__ import annotations

import time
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


class StoryFlowController:
    """有状态的主线推进逻辑（挂在 StateContext.extra['story']）。"""

    def __init__(self, nav: NavigationActions, settings: dict | None = None) -> None:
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
            nav_cfg.get("max_battle_unknown_attempts", 8)
        )
        self.support_done = False
        self.support_attempts = 0
        self.max_support_attempts = int(nav_cfg.get("max_support_attempts", 5))
        self.party_read_done = False
        self.skills_used_this_wave = False
        self._support_selector = None  # lazy SupportSelector
        self._classifier: ScreenClassifier | None = None
        # 编队确认：默认读身份+卡面数值（不长按详情，避免拖慢主线）
        self.read_party_on_confirm = bool(nav_cfg.get("read_party_on_confirm", True))
        self.party_team_out = str(
            nav_cfg.get("party_team_out") or "config/teams/story_live.yaml"
        )
        self.use_battle_skills = bool(nav_cfg.get("use_battle_skills", True))
        self.prefer_np_cards = bool(nav_cfg.get("prefer_np_cards", True))
        self.skill_mode = str(nav_cfg.get("skill_mode", "auto")).lower()
        self._live_policy = None  # lazy LiveBattlePolicy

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
        """
        prev_phase = self.phase
        in_battle = prev_phase == "battle" or (
            self.last_screen is not None
            and self.last_screen.state
            in (ScreenState.BATTLE_COMMAND, ScreenState.BATTLE_SKILL)
        )

        # 1) 战斗内「状态数值/宝具详细」面板：右上白 X 约 (1740,120)
        #    勿先信弱 close_button 模板（常误点面板内部装饰， conf~0.65）
        n = self.popup_dismiss_attempts
        status_x_pts = [
            (1740, 120),  # 状态/宝具详情 X（实测有效）
            (1760, 100),
            (1700, 140),
            (1800, 80),
        ]
        if (in_battle or not party) and n < len(status_x_pts):
            x, y = status_x_pts[n]
            self.nav.click_xy(x, y, random_offset=2)
            self.popup_dismiss_attempts += 1
            self.mark(f"dialog_status_x_{x}_{y}")
            time.sleep(0.5)
            if in_battle:
                self.phase = "battle"
            return "dialog_status_x"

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
    def _looks_like_story_skip_frame(image: np.ndarray) -> bool:
        """Recognize skip-only story frames that miss the usual nameplate signal."""
        if image is None or image.size == 0:
            return False
        import cv2

        if image.shape[1] != 1920 or image.shape[0] != 1080:
            image = cv2.resize(image, (1920, 1080), interpolation=cv2.INTER_AREA)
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
        """Apply bounded, evidence-based recovery for an UNKNOWN battle frame."""
        self.battle_unknown_attempts += 1

        if self._looks_like_story_skip_frame(image):
            self.mark("battle_unknown_story")
            return self.act_story(image)

        colors = self.nav.classify_card_colors_hsv(image)
        known = sum(
            1 for color, conf in colors
            if color.value != "unknown" and conf > 0.4
        )
        if known >= 4:
            n = self.nav.play_command_cards(
                image,
                count=3,
                prefer_np=self.prefer_np_cards,
                policy=self.get_live_policy(),
            )
            self.skills_used_this_wave = False
            self.mark(f"battle_unknown_cards_{n}")
            time.sleep(1.5)
            return "battle_unknown_cards"

        if self.nav.click_template(image, ["ui.attack_button"], threshold=0.65):
            self.mark("battle_unknown_attack")
            time.sleep(0.8)
            return "battle_unknown_attack"

        if self.popup_dismiss_attempts < 4:
            return self.act_dismiss_dialog(image, party=False)

        if self.battle_unknown_attempts < self.max_battle_unknown_attempts:
            self.mark("battle_unknown_bounded_wait")
            time.sleep(0.6)
            return "battle_unknown_bounded_wait"

        self.mark("battle_unknown_failed")
        raise RuntimeError(
            "battle UNKNOWN recovery exhausted "
            f"({self.battle_unknown_attempts}/{self.max_battle_unknown_attempts})"
        )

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

    def _try_read_party_on_confirm(self, image: np.ndarray) -> bool:
        """队伍确认页：读身份 + 卡面 ATK/HP/等级，写出 team YAML（不长按详情）。"""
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
            # 助战技能缓存注入（若有）
            try:
                import yaml
                from pathlib import Path

                cache_path = get_project_root() / "config" / "teams" / "last_support_pick.yaml"
                cache: dict = {}
                if cache_path.is_file():
                    cache = yaml.safe_load(cache_path.read_text(encoding="utf-8")) or {}
                col = cache.get("collection")
                skills = cache.get("skills")
                if col is not None and skills:
                    for sl in slots:
                        if sl.is_support and sl.collection_no == int(col):
                            sl.skill_levels = [int(x) for x in list(skills)[:3]]
                            while len(sl.skill_levels) < 3:
                                sl.skill_levels.append(0)
            except Exception as exc:  # noqa: BLE001
                logger.debug("助战缓存注入跳过: {}", exc)

            from core.party.formation_reader import FormationReadResult

            result = FormationReadResult(success=True, slots=slots, frames_used=1)
            data = result.to_team_yaml_dict()
            out = get_project_root() / self.party_team_out
            out.parent.mkdir(parents=True, exist_ok=True)
            import yaml

            header = (
                "# story 主线编队确认自动导出\n"
                "# ATK/HP/等级: 卡面；技能: 默认/助战缓存（未长按详情）\n"
            )
            out.write_text(
                header + yaml.safe_dump(data, allow_unicode=True, sort_keys=False),
                encoding="utf-8",
            )
            n_occ = sum(1 for s in slots if not s.is_empty and s.collection_no)
            self.party_read_done = True
            self.mark(f"party_read:{n_occ}slots->{out.name}")
            logger.info("编队确认已导出 {} 人 -> {}", n_occ, out)
            # 刷新实机策略前排/技能效果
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

        if self._try_read_party_on_confirm(image):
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
            # 避免递归 tick；按已分类结果分发
            if obs.state == ScreenState.HOME:
                return self.act_home(image)
            if obs.state == ScreenState.STORY_MAP:
                return self.act_map(image)
            if obs.state in (ScreenState.PARTY_DIALOG, ScreenState.DIALOG):
                return self.act_dismiss_dialog(
                    image, party=obs.state == ScreenState.PARTY_DIALOG
                )
            if obs.state == ScreenState.RESULT:
                return self.act_result(image)
            return self.act_unknown_safe(image)

        self.phase = "battle"
        self.battle_unknown_attempts = 0
        self.battle_turns += 1
        policy = self.get_live_policy()
        wave_number = policy.detect_wave_number(image)
        if wave_number is not None and policy.on_wave_seen(wave_number):
            self.skills_used_this_wave = False
            self.mark(f"battle_wave_{wave_number}")
        policy.on_battle_turn(self.battle_turns)

        # 指令卡已展开 → 只出卡（不放技能）
        # 注意：技能阶段技能图标 HSV 会假冒卡色，禁止用 cards 把 SKILL 当 COMMAND
        if obs.state == ScreenState.BATTLE_COMMAND:
            colors = self.nav.classify_card_colors_hsv(image)
            known = sum(
                1 for c, conf in colors if c.value != "unknown" and conf > 0.4
            )
            if known >= 2:
                n = self.nav.play_command_cards(
                    image,
                    count=3,
                    prefer_np=self.prefer_np_cards,
                    policy=policy,
                )
                self.mark(f"battle_cards_{n}")
                self.skills_used_this_wave = False
                time.sleep(1.5)
                return "cards"
            n = self.nav.play_command_cards(
                image,
                count=3,
                prefer_np=self.prefer_np_cards,
                policy=policy,
            )
            if n > 0:
                self.mark(f"battle_cards_weakhsv_{n}")
                self.skills_used_this_wave = False
                time.sleep(1.5)
                return "cards"

        # 技能阶段（BATTLE_SKILL）：按效果启发式/脚本放技能，再点攻击
        # force=True：技能图标 HSV 会假冒指令卡，禁止 early-return 0
        if (
            obs.state == ScreenState.BATTLE_SKILL
            and self.use_battle_skills
            and not self.skills_used_this_wave
        ):
            plan = None
            if self.skill_mode not in ("all",):
                plan = policy.plan_skills(turn=self.battle_turns)
                # 无队伍数据时 auto 会得到空计划 → 回退全开
                if not plan and self.skill_mode == "auto" and not policy.frontline:
                    plan = None
                    logger.info("技能 auto 无前排数据，回退全开")
            n_sk = self.nav.use_frontline_skills(image, force=True, plan=plan)
            self.mark(f"battle_skills_{n_sk}")
            if n_sk > 0:
                self.skills_used_this_wave = True
                if plan:
                    policy.mark_skills_used(plan)
                time.sleep(0.9)
                image = self.nav.screenshot()
            else:
                logger.warning("技能点击数为 0，下 tick 重试")
        elif (
            obs.state == ScreenState.BATTLE_SKILL
            and self.use_battle_skills
            and self.skills_used_this_wave
        ):
            self.mark("battle_skills_already_used")

        self.nav.click_attack(image)
        self.mark("battle_attack")
        time.sleep(1.0)
        img2 = self.nav.screenshot()
        # 攻击后应进入指令卡；若仍在技能界面则只点攻击
        try:
            obs2 = self.classify_screen(img2)
            if obs2.state == ScreenState.BATTLE_SKILL:
                self.mark("battle_attack_still_skill")
                time.sleep(0.5)
                return "attack_pending"
        except Exception:  # noqa: BLE001
            pass
        n = self.nav.play_command_cards(
            img2,
            count=3,
            prefer_np=self.prefer_np_cards,
            policy=policy,
        )
        self.mark(f"battle_attack_then_cards_{n}")
        self.skills_used_this_wave = False  # 下回合技能阶段可再放
        time.sleep(1.5)
        return "attack_cards"

    def act_result(self, image: np.ndarray) -> str:
        self.phase = "result"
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
            # 成功进入战斗后清弹窗计数
            self.popup_dismiss_attempts = 0
            self.battle_unknown_attempts = 0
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
