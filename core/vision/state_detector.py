"""界面状态检测 / Game UI state detection via template matching."""

from __future__ import annotations

from typing import Any

import numpy as np

from core.utils.logger import get_logger
from core.vision.matcher import DEFAULT_MATCH_THRESHOLD, TemplateMatcher
from core.vision.types import GameState, MatchResult

log = get_logger("vision.state")

# 状态检测缺省阈值（config 缺失时）
# Fallback when thresholds.states / ui entries are absent
DEFAULT_STATE_THRESHOLD: float = DEFAULT_MATCH_THRESHOLD

# 默认模板相对路径：每个状态可有多个候选（任一命中即判定）
# Default relative template paths per state (any hit counts)
_DEFAULT_STATE_TEMPLATES: dict[GameState, list[tuple[str, str]]] = {
    # (logical_template_name, relative_path_under_templates_dir)
    GameState.BATTLE_COMMAND: [
        ("states.battle_command", "states/battle_command.png"),
        ("ui.attack_button", "ui/attack_button.png"),
    ],
    GameState.RESULT: [
        ("states.result", "states/result.png"),
        ("states.battle_result", "states/battle_result.png"),
        ("ui.next_button", "ui/next_button.png"),
    ],
    GameState.HOME: [
        ("states.home", "states/home.png"),
        ("states.home_menu", "states/home_menu.png"),
        ("ui.home_menu", "ui/home_menu.png"),
        ("ui.home_ap", "ui/home_ap.png"),
        ("ui.home_reward", "ui/home_reward.png"),
        ("ui.home_notify", "ui/home_notify.png"),
        ("ui.next_quest_label", "ui/next_quest_label.png"),
        ("ui.story_e5_title", "ui/story_e5_title.png"),
        ("ui.story_e5_banner", "ui/story_e5_banner.png"),
    ],
}

# 检测优先级（高优先先判）
# Detection priority (checked first → last)
_DETECT_PRIORITY: list[GameState] = [
    GameState.BATTLE_COMMAND,
    GameState.RESULT,
    GameState.HOME,
]


class StateDetector:
    """基于模板的界面状态检测器 / Template-based UI state detector.

    检测策略（优先级从高到低）/ Detection strategy (priority order):

    1. 若命中战斗指令相关标记（攻击区 / 指令卡 UI）→ ``BATTLE_COMMAND``
       If battle command markers (attack area / card-related UI) match
    2. 若命中结算 / Next 按钮 → ``RESULT``
       If result / next button matches
    3. 若命中主页菜单标记 → ``HOME``
       If home menu markers match
    4. 否则 → ``UNKNOWN``

    模板文件可不存在：缺失时该候选视为未命中，不崩溃。
    Missing template files are treated as non-matches (no crash).
    """

    def __init__(
        self,
        matcher: TemplateMatcher,
        thresholds: dict[str, Any] | None = None,
        template_overrides: dict[str, list[tuple[str, str]]] | None = None,
    ) -> None:
        """
        Args:
            matcher: 共享模板匹配器 / Shared TemplateMatcher.
            thresholds: 完整 thresholds 配置（含 states / ui 等）。
                Full thresholds dict (states, ui, …).
            template_overrides: 可选覆盖默认状态→模板列表。
                键为 GameState.value 或 GameState；值为 ``[(name, rel_path), ...]``。
                Optional override of default state template lists.
        """
        self.matcher = matcher
        self.thresholds: dict[str, Any] = dict(thresholds) if thresholds else {}
        # state -> list of registered template names (logical names in matcher)
        self._state_templates: dict[GameState, list[str]] = {}

        # 同步 matcher 的 thresholds，便于按名查阈值
        # Keep matcher thresholds in sync for name-based lookup
        if thresholds:
            # 浅合并到 matcher（不覆盖已有精细配置时仍可用）
            merged = dict(self.matcher.thresholds)
            merged.update(self.thresholds)
            self.matcher.thresholds = merged

        overrides = template_overrides or {}
        for state, defaults in _DEFAULT_STATE_TEMPLATES.items():
            key_str = state.value
            raw = overrides.get(state) or overrides.get(key_str)  # type: ignore[arg-type]
            pairs: list[tuple[str, str]] = list(raw) if raw else list(defaults)
            names: list[str] = []
            for tname, rel in pairs:
                self.matcher.load_template(tname, rel)
                names.append(tname)
            self._state_templates[state] = names

    def register_template(
        self,
        state: GameState | str,
        template_name: str,
        relative_path: str | None = None,
    ) -> None:
        """为状态注册额外模板（可扩展）。

        Register an extra template for *state*. If *relative_path* is given,
        load it into the matcher; otherwise assume already loaded.
        """
        if isinstance(state, str):
            try:
                state = GameState(state)
            except ValueError:
                log.warning("未知状态，无法注册模板 / Unknown state: {}", state)
                return

        if relative_path is not None:
            self.matcher.load_template(template_name, relative_path)

        names = self._state_templates.setdefault(state, [])
        if template_name not in names:
            names.append(template_name)

    def detect(
        self,
        image: np.ndarray,
    ) -> tuple[GameState, float, dict[str, MatchResult]]:
        """检测当前界面状态。

        Detect current UI state from *image*.

        Returns:
            ``(state, confidence, matches)``：
            - state: 判定状态 / Decided GameState
            - confidence: 命中模板的最高置信度（UNKNOWN 时为 0）
            - matches: 所有尝试过的模板名 → MatchResult
        """
        all_matches: dict[str, MatchResult] = {}

        if image is None or image.size == 0:
            return GameState.UNKNOWN, 0.0, all_matches

        for state in _DETECT_PRIORITY:
            names = self._state_templates.get(state, [])
            if not names:
                continue
            results = self.matcher.match_multi(image, names)
            all_matches.update(results)

            # 任一候选 found 即认定该状态；取最高置信度
            # Any found candidate decides this state; use max confidence
            hits = [r for r in results.values() if r.found]
            if hits:
                best = max(hits, key=lambda r: r.confidence)
                log.debug(
                    "状态检测命中 / State hit: {} via {} conf={:.3f}",
                    state.value,
                    best.name,
                    best.confidence,
                )
                return state, best.confidence, all_matches

        return GameState.UNKNOWN, 0.0, all_matches
