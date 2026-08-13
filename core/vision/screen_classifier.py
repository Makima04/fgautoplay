"""统一界面状态分类器 / Unified screen state classifier.

两层架构中的 **界面层**：瞬时、可观测，不携带业务进度记忆。
流程层（FlowPhase）只消费本模块输出，禁止各处各自 ``is_xxx`` 分叉。

Priority (exclusive — first strong hit wins)::

    1. PARTY_DIALOG / DIALOG   modal dark panel + buttons
    2. SUPPORT                 列表更新 high conf
    3. FORMATION               开始任务 cyan + 六槽金框
    4. STORY_MAP               map_e5_title / office / next
    5. BATTLE_COMMAND / SKILL  attack / command cards (excl. 2–4)
    6. RESULT                  result / next
    7. HOME                    home markers (excl. map/formation)
    8. UNKNOWN                 safe actions only
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
from pathlib import Path
from typing import Any, Callable

import cv2
import numpy as np

from core.utils.config import get_project_root
from core.utils.logger import get_logger

log = get_logger("vision.screen")


class ScreenState(str, Enum):
    """当前画面是什么（瞬时、可观测）。"""

    HOME = "home"
    STORY_MAP = "story_map"
    SUPPORT = "support"
    FORMATION = "formation"
    PARTY_DIALOG = "party_dialog"
    BATTLE_SKILL = "battle_skill"
    BATTLE_COMMAND = "battle_command"
    RESULT = "result"
    STORY = "story"  # 剧情对话 / 可跳过
    DIALOG = "dialog"
    LOADING = "loading"
    UNKNOWN = "unknown"


@dataclass
class ScreenObservation:
    """单次界面观测结果。"""

    state: ScreenState
    confidence: float
    evidence: list[str] = field(default_factory=list)
    candidates: list[tuple[ScreenState, float]] = field(default_factory=list)

    def __str__(self) -> str:
        ev = ",".join(self.evidence[:6]) if self.evidence else "-"
        return f"screen={self.state.value} conf={self.confidence:.2f} evidence=[{ev}]"


# ---------------------------------------------------------------------------
# Low-level feature probes (pure image; no device)
# ---------------------------------------------------------------------------


def _safe_mean_bgr_dark_ratio(patch: np.ndarray, thr: float = 90.0) -> float:
    if patch is None or patch.size == 0:
        return 0.0
    gray = patch.mean(axis=2) if patch.ndim == 3 else patch.astype(np.float32)
    return float((gray < thr).mean())


def _hsv_ratio(
    image: np.ndarray,
    y0: int,
    y1: int,
    x0: int,
    x1: int,
    low: tuple[int, int, int],
    high: tuple[int, int, int],
) -> float:
    h, w = image.shape[:2]
    y0, y1 = max(0, y0), min(h, y1)
    x0, x1 = max(0, x0), min(w, x1)
    patch = image[y0:y1, x0:x1]
    if patch.size == 0:
        return 0.0
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
    mask = cv2.inRange(hsv, np.array(low), np.array(high))
    return float(mask.mean()) / 255.0


def _match_template_score(
    image: np.ndarray,
    tmpl_path: Path,
    roi: tuple[int, int, int, int] | None = None,
) -> float:
    """Return max TM_CCOEFF_NORMED score in full image or ROI; 0 on failure."""
    if image is None or image.size == 0 or not tmpl_path.is_file():
        return 0.0
    try:
        tmpl = cv2.imread(str(tmpl_path), cv2.IMREAD_COLOR)
        if tmpl is None:
            return 0.0
        th, tw = tmpl.shape[:2]
        if roi is not None:
            x, y, rw, rh = roi
            region = image[y : y + rh, x : x + rw]
        else:
            region = image
        if region.shape[0] < th or region.shape[1] < tw:
            return 0.0
        res = cv2.matchTemplate(region, tmpl, cv2.TM_CCOEFF_NORMED)
        return float(res.max())
    except Exception:  # noqa: BLE001
        return 0.0


def _matcher_score(
    matcher: Any,
    image: np.ndarray,
    name: str,
    threshold: float = 0.0,
) -> float:
    """Score via TemplateMatcher if available; else 0."""
    if matcher is None:
        return 0.0
    try:
        r = matcher.match(image, name, threshold=threshold if threshold > 0 else 0.01)
        if r is None:
            return 0.0
        return float(getattr(r, "confidence", 0.0) or 0.0)
    except Exception:  # noqa: BLE001
        return 0.0


# Card ROIs (logic 1920×1080) for battle HSV probe
_CARD_ROIS = [
    (120, 620, 280, 320),
    (440, 620, 280, 320),
    (760, 620, 280, 320),
    (1080, 620, 280, 320),
    (1400, 620, 280, 320),
]


def _attack_circle_score(image: np.ndarray) -> float:
    """右下大「攻击」圆钮青色占比（技能阶段高，指令卡阶段通常低）。

    Skill-phase has a large cyan Attack button; command phase has 返回 / 技击 only.
    """
    if image is None or getattr(image, "size", 0) == 0:
        return 0.0
    ih, iw = image.shape[:2]
    # design 1920×1080 ROI；非 design 时按比例
    sx, sy = iw / 1920.0, ih / 1080.0
    x = int(1550 * sx)
    y = int(780 * sy)
    w = int(320 * sx)
    h = int(280 * sy)
    x1, y1 = min(iw, x + w), min(ih, y + h)
    x0, y0 = max(0, x), max(0, y)
    if x1 <= x0 or y1 <= y0:
        return 0.0
    patch = image[y0:y1, x0:x1]
    if patch.size == 0:
        return 0.0
    hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
    cyan = cv2.inRange(hsv, (85, 60, 80), (120, 255, 255))
    return float(cyan.mean()) / 255.0


def _count_known_card_colors(image: np.ndarray) -> int:
    """Count command-card ROIs with a clear B/A/Q hue (conf > 0.4)."""
    known = 0
    for x, y, w, h in _CARD_ROIS:
        x0 = max(0, x + w // 4)
        y0 = max(0, y + h // 5)
        x1 = min(image.shape[1], x + 3 * w // 4)
        y1 = min(image.shape[0], y + h // 2)
        patch = image[y0:y1, x0:x1]
        if patch.size == 0:
            continue
        hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
        # Buster ~ red/orange, Arts ~ blue, Quick ~ green
        buster = cv2.inRange(hsv, (0, 80, 80), (18, 255, 255))
        buster2 = cv2.inRange(hsv, (160, 80, 80), (180, 255, 255))
        arts = cv2.inRange(hsv, (90, 60, 60), (130, 255, 255))
        quick = cv2.inRange(hsv, (35, 60, 60), (85, 255, 255))
        scores = [
            float(buster.mean() + buster2.mean()) / 255.0,
            float(arts.mean()) / 255.0,
            float(quick.mean()) / 255.0,
        ]
        if max(scores) > 0.12:
            known += 1
    return known


@dataclass
class _FeatureBag:
    """Raw scores collected once per classify() call."""

    evidence: list[str] = field(default_factory=list)
    scores: dict[str, float] = field(default_factory=dict)

    def add(self, key: str, value: float, fmt: str | None = None) -> float:
        self.scores[key] = float(value)
        if fmt is None:
            self.evidence.append(f"{key}={value:.2f}")
        else:
            self.evidence.append(fmt.format(key=key, value=value))
        return float(value)


class ScreenClassifier:
    """单一入口：``classify(image) -> ScreenObservation``。

    Parameters
    ----------
    matcher:
        Optional :class:`TemplateMatcher` (preferred when wired from VisionEngine).
    templates_dir:
        Fallback for direct ``cv2.matchTemplate`` when matcher misses a name.
    """

    # Thresholds (tunable; keep conservative to avoid false positives)
    TH_SUPPORT_REFRESH = 0.62
    TH_MAP = 0.72
    TH_HOME = 0.70
    TH_HOME_STRONG = 0.88  # near-perfect home templates → hard exclude others
    TH_ATTACK = 0.70
    TH_RESULT = 0.70
    TH_CLOSE = 0.90  # close_button weakly matches ~0.65 everywhere; only trust ≥0.90
    TH_FORMATION_CYAN = 0.08
    TH_FORMATION_BLUE = 0.12
    TH_FORMATION_GOLD = 0.06
    TH_DIALOG_DARK = 0.50  # maps/support often dark; need high + buttons
    TH_DIALOG_DARK_STRICT = 0.62

    def __init__(
        self,
        matcher: Any | None = None,
        templates_dir: Path | str | None = None,
        *,
        logic_size: tuple[int, int] = (1920, 1080),
    ) -> None:
        self.matcher = matcher
        root = get_project_root()
        self.templates_dir = Path(templates_dir) if templates_dir else root / "assets" / "templates"
        self.logic_size = logic_size
        self._tmpl_cache: dict[str, Path] = {}

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------

    def classify(self, image: np.ndarray | None) -> ScreenObservation:
        """Classify current screen. Empty/None → UNKNOWN."""
        if image is None or getattr(image, "size", 0) == 0:
            return ScreenObservation(ScreenState.UNKNOWN, 0.0, ["empty_image"], [])

        h, w = image.shape[:2]
        if h < 400 or w < 700:
            return ScreenObservation(
                ScreenState.UNKNOWN, 0.0, [f"too_small={w}x{h}"], []
            )

        # Resize non-logic screenshots to 1920×1080 for fixed ROIs
        img = image
        if (w, h) != self.logic_size:
            img = cv2.resize(image, self.logic_size, interpolation=cv2.INTER_AREA)

        bag = _FeatureBag()
        candidates: list[tuple[ScreenState, float]] = []

        # --- gather features ---
        self._probe_dialog(img, bag)
        self._probe_story(img, bag)
        self._probe_support(img, bag)
        self._probe_formation(img, bag)
        self._probe_map(img, bag)
        self._probe_battle(img, bag)
        self._probe_result(img, bag)
        self._probe_home(img, bag)
        self._probe_loading(img, bag)

        # --- priority exclusive decide ---
        decision = self._decide(bag, candidates)
        log.debug("{}", decision)
        return decision

    def classify_value(self, image: np.ndarray | None) -> str:
        """Convenience: return ``state.value`` only."""
        return self.classify(image).state.value

    # ------------------------------------------------------------------
    # Probes
    # ------------------------------------------------------------------

    def _score(self, image: np.ndarray, logical_name: str, rel_path: str) -> float:
        """Best of matcher + direct file match."""
        s = _matcher_score(self.matcher, image, logical_name)
        if s > 0.05:
            return s
        path = self.templates_dir / rel_path
        # support_list_refresh historically matched in a ROI
        if "support_list_refresh" in rel_path:
            return _match_template_score(image, path, roi=(1100, 80, 600, 140))
        return _match_template_score(image, path)

    def _probe_dialog(self, image: np.ndarray, bag: _FeatureBag) -> None:
        panel = image[280:780, 400:1520]
        dark = _safe_mean_bgr_dark_ratio(panel, 90.0)
        bag.add("dialog_dark", dark)

        # Dual-button band near bottom of modal.
        # This ROI is the Extra / 行动 card band on command screens — NOT 返回
        # (返回 sits at bottom-right ~[980:1070, 1680:1900]).
        btn_band = image[620:780, 500:1420]
        cyan_r = 0.0
        gray_btn = 0.0
        if btn_band.size:
            hsv = cv2.cvtColor(btn_band, cv2.COLOR_BGR2HSV)
            cyan = cv2.inRange(hsv, (85, 60, 80), (120, 255, 255))
            cyan_r = float(cyan.mean()) / 255.0
            # gray/white cancel-ish
            gray = cv2.inRange(hsv, (0, 0, 100), (180, 50, 220))
            gray_btn = float(gray.mean()) / 255.0
        bag.add("dialog_btn_cyan", cyan_r)
        bag.add("dialog_btn_gray", gray_btn)

        close_s = self._score(image, "ui.close_button", "ui/close_button.png")
        bag.add("close_button", close_s)

        # Formation rename dialog: dark + dual buttons while formation chrome weak
        # (gold cards dimmed under overlay)
        gold_dim = _hsv_ratio(
            image, 200, 280, 90, 1720, (15, 40, 60), (40, 255, 255)
        )
        bag.add("gold_under_dialog", gold_dim)

    def _probe_story(self, image: np.ndarray, bag: _FeatureBag) -> None:
        """剧情对话：底部姓名条 + 台词条，右上「跳过」。"""
        # 底部对话条（深色半透明）
        bot = image[760:1020, 60:1700]
        bot_dark = _safe_mean_bgr_dark_ratio(bot, 100.0) if bot.size else 0.0
        bag.add("story_bot_dark", bot_dark)
        # 左下姓名牌蓝/青条
        name = image[720:820, 40:400]
        name_blue = 0.0
        if name.size:
            hsv = cv2.cvtColor(name, cv2.COLOR_BGR2HSV)
            name_blue = float(
                cv2.inRange(hsv, (85, 40, 60), (130, 255, 255)).mean()
            ) / 255.0
        bag.add("story_name_blue", name_blue)
        # 右上跳过按钮（白底圆角）
        skip = image[20:110, 1580:1900]
        skip_white = 0.0
        if skip.size:
            hsv = cv2.cvtColor(skip, cv2.COLOR_BGR2HSV)
            white = cv2.inRange(hsv, (0, 0, 170), (180, 60, 255))
            skip_white = float(white.mean()) / 255.0
        bag.add("story_skip_white", skip_white)
        # 中部不应是编队六槽金框（剧情中部是立绘）
        mid = image[200:650, 200:1700]
        mid_std = 0.0
        if mid.size:
            mid_std = float(np.std(cv2.cvtColor(mid, cv2.COLOR_BGR2GRAY)))
        bag.add("story_mid_std", mid_std)

    def _probe_support(self, image: np.ndarray, bag: _FeatureBag) -> None:
        ref = self._score(
            image, "ui.support_list_refresh", "ui/support_list_refresh.png"
        )
        bag.add("support_refresh", ref)

        # Class bar texture (left top)
        band = image[105:175, 30:700]
        std = 0.0
        if band.size:
            gray = cv2.cvtColor(band, cv2.COLOR_BGR2GRAY)
            std = float(np.std(gray))
        bag.add("class_bar_std", std)

    def _probe_formation(self, image: np.ndarray, bag: _FeatureBag) -> None:
        # Detail orange tab → not formation
        orange = _hsv_ratio(image, 120, 200, 860, 1150, (8, 60, 100), (35, 255, 255))
        bag.add("detail_orange_tab", orange)

        cyan = _hsv_ratio(image, 980, 1065, 1550, 1880, (90, 100, 120), (115, 255, 255))
        blue = _hsv_ratio(image, 980, 1065, 1550, 1880, (85, 80, 80), (130, 255, 255))
        gold = _hsv_ratio(image, 200, 280, 90, 1720, (15, 80, 120), (40, 255, 255))
        bag.add("formation_cyan", cyan)
        bag.add("formation_blue", blue)
        bag.add("formation_gold", gold)

    def _probe_map(self, image: np.ndarray, bag: _FeatureBag) -> None:
        pairs = [
            ("map_e5_title", "ui.map_e5_title", "ui/map_e5_title.png"),
            ("map_office", "ui.map_office", "ui/map_office.png"),
            ("map_next_label", "ui.map_next_label", "ui/map_next_label.png"),
            ("story_map", "states.story_map", "states/story_map.png"),
        ]
        best = 0.0
        for key, logical, rel in pairs:
            s = self._score(image, logical, rel)
            bag.add(key, s)
            best = max(best, s)
        bag.add("map_best", best)

    def _probe_battle(self, image: np.ndarray, bag: _FeatureBag) -> None:
        atk = self._score(image, "ui.attack_button", "ui/attack_button.png")
        if atk < 0.05:
            atk = self._score(image, "states.battle_command", "states/battle_command.png")
        bag.add("attack_button", atk)
        bag.add("attack_circle", _attack_circle_score(image))
        known = float(_count_known_card_colors(image))
        bag.add("card_colors", known)
        # 返回 chrome at bottom-right (command overlay). Separate from dialog_btn_cyan.
        bag.add(
            "command_back_cyan",
            _hsv_ratio(image, 980, 1070, 1680, 1900, (85, 60, 80), (120, 255, 255)),
        )

    def _probe_result(self, image: np.ndarray, bag: _FeatureBag) -> None:
        best = 0.0
        for key, logical, rel in (
            ("result", "states.result", "states/result.png"),
            ("battle_result", "states.battle_result", "states/battle_result.png"),
            ("next_button", "ui.next_button", "ui/next_button.png"),
        ):
            s = self._score(image, logical, rel)
            bag.add(key, s)
            best = max(best, s)
        bag.add("result_best", best)
        # 无 states.result 模板时：通关任务横幅（绿标题 +「完成」白字）
        bag.add(
            "mission_title_green",
            _hsv_ratio(image, 10, 70, 560, 1100, (35, 50, 80), (90, 255, 255)),
        )
        bag.add(
            "mission_title_white",
            _hsv_ratio(image, 10, 70, 560, 1100, (0, 0, 190), (180, 45, 255)),
        )
        bag.add(
            "mission_complete_white",
            _hsv_ratio(image, 40, 130, 1180, 1480, (0, 0, 190), (180, 45, 255)),
        )

    def _probe_home(self, image: np.ndarray, bag: _FeatureBag) -> None:
        best = 0.0
        for key, logical, rel in (
            ("home_reward", "ui.home_reward", "ui/home_reward.png"),
            ("home_notify", "ui.home_notify", "ui/home_notify.png"),
            ("home_ap", "ui.home_ap", "ui/home_ap.png"),
            ("home_menu", "ui.home_menu", "ui/home_menu.png"),
            ("states_home", "states.home", "states/home.png"),
        ):
            s = self._score(image, logical, rel)
            bag.add(key, s)
            best = max(best, s)
        bag.add("home_best", best)

    def _probe_loading(self, image: np.ndarray, bag: _FeatureBag) -> None:
        # Near-uniform dark or bright full-screen with low edge variance
        small = cv2.resize(image, (160, 90), interpolation=cv2.INTER_AREA)
        gray = cv2.cvtColor(small, cv2.COLOR_BGR2GRAY)
        std = float(np.std(gray))
        mean = float(np.mean(gray))
        bag.add("global_std", std)
        bag.add("global_mean", mean)
        # 右下「加载中」白字 + 狐狸剪影（结算过渡）
        bag.add(
            "loading_fox_white",
            _hsv_ratio(image, 920, 1080, 1720, 1920, (0, 0, 190), (180, 45, 255)),
        )

    # ------------------------------------------------------------------
    # Decision
    # ------------------------------------------------------------------

    def _decide(
        self,
        bag: _FeatureBag,
        candidates: list[tuple[ScreenState, float]],
    ) -> ScreenObservation:
        s = bag.scores
        ev_all = list(bag.evidence)

        def cand(state: ScreenState, conf: float) -> None:
            if conf > 0.05:
                candidates.append((state, conf))

        dialog_dark = s.get("dialog_dark", 0.0)
        dialog_btn_cyan = s.get("dialog_btn_cyan", 0.0)
        dialog_btn_gray = s.get("dialog_btn_gray", 0.0)
        dialog_btn = max(dialog_btn_cyan, dialog_btn_gray)
        close_s = s.get("close_button", 0.0)
        support_ref = s.get("support_refresh", 0.0)
        class_std = s.get("class_bar_std", 0.0)
        orange = s.get("detail_orange_tab", 0.0)
        f_cyan = s.get("formation_cyan", 0.0)
        f_blue = s.get("formation_blue", 0.0)
        f_gold = s.get("formation_gold", 0.0)
        map_best = s.get("map_best", 0.0)
        map_title = s.get("map_e5_title", 0.0)
        map_office = s.get("map_office", 0.0)
        atk = s.get("attack_button", 0.0)
        cards = s.get("card_colors", 0.0)
        result_best = s.get("result_best", 0.0)
        home_best = s.get("home_best", 0.0)
        g_std = s.get("global_std", 99.0)
        g_mean = s.get("global_mean", 128.0)
        atk_circle = s.get("attack_circle", 0.0)
        title_green = s.get("mission_title_green", 0.0)
        title_white = s.get("mission_title_white", 0.0)
        complete_white = s.get("mission_complete_white", 0.0)
        fox_white = s.get("loading_fox_white", 0.0)
        # 通关任务完成横幅 / 右下加载狐：无 result 模板时的结算/过渡
        mission_ok = (title_green >= 0.40 and title_white >= 0.16) or (
            complete_white >= 0.28
        )
        result_like = bool(mission_ok and atk_circle < 0.18 and atk < self.TH_ATTACK)
        loading_feat = bool(fox_white >= 0.15 and atk_circle < 0.16 and atk < 0.55)

        # --- strong anchors (hard exclusions) ---
        # True chapter map: e5 title / story_map template high
        map_strong = map_title >= 0.85 or s.get("story_map", 0.0) >= 0.85
        map_ok = map_best >= self.TH_MAP and (
            map_title >= 0.72
            or s.get("map_next_label", 0.0) >= 0.72
            or s.get("story_map", 0.0) >= 0.72
            or (map_office >= 0.85 and map_title >= 0.55)
        )
        # Home templates can fire weakly on map chrome; require map not strong
        home_strong = home_best >= self.TH_HOME_STRONG and not map_strong
        home_ok = (
            home_best >= self.TH_HOME
            and not map_ok
            and map_office < 0.85
        )

        # Formation（编队确认：中部六槽金框 + 右下开始任务，中心不该全暗）
        # 战斗场景中心常暗、底部有指令卡 HSV → 绝不是编队
        is_detail = orange > 0.04
        formation_ok = (
            not is_detail
            and f_gold >= self.TH_FORMATION_GOLD
            and (f_cyan >= self.TH_FORMATION_CYAN or f_blue >= self.TH_FORMATION_BLUE)
            and support_ref < self.TH_SUPPORT_REFRESH
            and not map_strong
            and not home_strong
            # 战场中心常暗（>0.45）；编队页中心较亮（~0.25–0.35）
            and dialog_dark < 0.42
        )
        formation_conf = 0.0
        if formation_ok:
            formation_conf = min(
                0.98,
                0.45 + f_gold * 2.0 + max(f_cyan, f_blue) * 1.5,
            )
        cand(ScreenState.FORMATION, formation_conf)

        # Support: 只信「列表更新」高置信；弱职阶栏启发在战斗 UI 上易误触，弃用
        support_conf = 0.0
        if support_ref >= self.TH_SUPPORT_REFRESH and not formation_ok and not map_strong:
            support_conf = min(0.99, support_ref)
        cand(ScreenState.SUPPORT, support_conf)

        # Dialog / party dialog — must not steal map or home
        # Battle skill animations / NP detail are also dark; require dual buttons
        # or a strong close-X, not "any cyan band".
        dialog_conf = 0.0
        party_dialog_conf = 0.0
        # Extra / 全指令 is still the command UI. A visible hand must not be
        # promoted via mid-panel dark + card-band cyan. 返回 (command_back_cyan)
        # is chrome evidence only — do not use it alone (real dialogs can hit that ROI).
        command_hand_visible = cards >= 3.0
        dualish = dialog_btn_cyan > 0.04 and dialog_btn_gray > 0.06
        if command_hand_visible:
            # dialog_btn_cyan ROI is Extra/行动, not modal dual-buttons
            dualish = False
        dialog_blocked = map_strong or map_ok or home_strong or support_conf >= 0.80
        if not dialog_blocked:
            # Dual-button modal: high dark + both cyan-ish and gray-ish bands
            # Single close X on dark panel (status / NP detail in battle)
            strong_close = (
                (close_s >= 0.78 and dialog_dark >= 0.50)
                or (close_s >= 0.55 and dialog_dark >= 0.68)
            )
            if dialog_dark >= self.TH_DIALOG_DARK_STRICT and dualish:
                dialog_conf = min(0.95, 0.45 + dialog_dark * 0.4 + dialog_btn * 0.5)
            elif (
                dialog_dark >= self.TH_DIALOG_DARK
                and dualish
                and support_ref < 0.50
                and not formation_ok
            ):
                dialog_conf = min(0.88, 0.35 + dialog_dark * 0.4 + dialog_btn)
            elif strong_close and not map_ok and not home_strong and cards < 3:
                dialog_conf = min(0.90, 0.50 + close_s * 0.35 + dialog_dark * 0.1)
            # High dark alone is NOT enough (battle cutscenes / dim battlefield)
            # Exception: very dark + moderate gray button band (cancel-ish)
            elif (
                dialog_dark >= 0.68
                and dialog_btn_gray > 0.10
                and dialog_btn_cyan < 0.15
                and cards < 2
                and atk < 0.55
                and not formation_ok
            ):
                # 状态详情面板：暗底 + 灰白控件，无指令卡
                dialog_conf = min(0.86, 0.40 + dialog_dark * 0.35 + dialog_btn_gray)
            elif (
                dialog_dark >= 0.70
                and close_s >= 0.50
                and cards < 2
                and not formation_ok
                and not home_strong
                and map_best < 0.60
            ):
                # 战斗「状态数值/宝具详细」大面板：暗遮罩 + 中等 close 匹配
                dialog_conf = min(0.88, 0.38 + dialog_dark * 0.35 + close_s * 0.3)

            # Rename / party dialog: dark overlay over formation residual gold
            if (
                dialog_conf >= 0.5
                and s.get("gold_under_dialog", 0.0) > 0.04
                and (f_gold > 0.03 or f_cyan > 0.05)
                and cards < 2
            ):
                party_dialog_conf = min(0.96, dialog_conf + 0.08)
        cand(ScreenState.PARTY_DIALOG, party_dialog_conf)
        cand(
            ScreenState.DIALOG,
            dialog_conf if party_dialog_conf < 0.5 else 0.0,
        )

        # Map
        map_conf = min(0.98, map_best) if map_ok else 0.0
        if map_strong:
            map_conf = max(map_conf, min(0.98, max(map_title, s.get("story_map", 0.0))))
        cand(ScreenState.STORY_MAP, map_conf)

        # Battle — NEVER from HSV cards alone on home/map/support/formation
        battle_cmd_conf = 0.0
        battle_skill_conf = 0.0
        battle_blocked = (
            formation_ok
            or support_conf >= 0.55
            or map_ok
            or map_strong
            or home_strong
            or home_ok
            or (dialog_conf >= 0.55 and not command_hand_visible)
            or result_like
            or loading_feat
        )
        if not battle_blocked:
            # 技能阶段：右下大「攻击」圆（attack_circle / 模板）。
            # 技能图标 HSV 会假冒 cards≥3，故有攻击圆时禁止判 COMMAND。
            attack_zone = (
                max(f_cyan, f_blue) >= 0.10
                and home_best < 0.70
                and map_best < 0.65
                and support_ref < 0.55
            )
            # 大攻击圆：技能阶段 ~0.42 + 模板 ≥0.86。指令卡阶段模板 ~0.28。
            # 右侧技击卡会把 circle 抬到 0.23–0.25，旧门槛 <0.20 会把真手牌打成 unknown。
            # skill_like 先判（模板或 circle≥0.28）；cards≥3 不再用 circle 一票否决。
            skill_like = atk >= self.TH_ATTACK or atk_circle >= 0.28
            if skill_like:
                battle_skill_conf = max(
                    float(atk) if atk >= self.TH_ATTACK else 0.0,
                    0.85 if atk_circle >= 0.28 else 0.0,
                )
                if battle_skill_conf < 0.70:
                    battle_skill_conf = 0.82
                battle_cmd_conf = 0.0
            elif cards >= 3 and home_best < 0.70 and map_best < 0.65:
                # 无大攻击钮 + 底部卡色 → 指令卡已展开（含右侧重 Arts）
                battle_cmd_conf = min(0.92, 0.55 + cards * 0.07)
                battle_skill_conf = 0.0
            elif (
                cards >= 2
                and home_best < 0.65
                and map_best < 0.60
                and atk_circle < 0.15
            ):
                battle_cmd_conf = 0.55 + min(0.25, max(0.0, cards - 2) * 0.08)
            elif attack_zone and cards < 2 and atk_circle >= 0.18:
                battle_skill_conf = 0.78
                battle_cmd_conf = 0.0
        cand(ScreenState.BATTLE_COMMAND, battle_cmd_conf)
        cand(ScreenState.BATTLE_SKILL, battle_skill_conf)

        # Result
        result_conf = 0.0
        if result_best >= self.TH_RESULT and not (formation_ok or map_ok or home_strong):
            result_conf = result_best
        if result_like:
            result_conf = max(result_conf, 0.86)
        cand(ScreenState.RESULT, result_conf)

        # Home
        home_conf = 0.0
        if home_ok and not formation_ok and support_conf < 0.55:
            home_conf = min(0.97, home_best)
            if home_strong:
                home_conf = max(home_conf, 0.92)
        cand(ScreenState.HOME, home_conf)

        # Story dialogue（跳过 + 底部台词条 + 姓名牌）
        # 主页/地图也会有蓝条与底部 UI，必须严格：姓名牌强 + 台词区很暗 + 非主页
        story_bot = s.get("story_bot_dark", 0.0)
        story_name = s.get("story_name_blue", 0.0)
        story_skip = s.get("story_skip_white", 0.0)
        story_conf = 0.0
        if (
            story_bot >= 0.70
            and story_name >= 0.50
            and story_skip >= 0.08
            and home_best < 0.75
            and not home_strong
            and not formation_ok
            and support_conf < 0.80
            and not map_strong
            and not map_ok
            and dialog_conf < 0.55  # 模态弹窗优先
        ):
            story_conf = min(
                0.95,
                0.35 + story_bot * 0.35 + story_name * 0.5 + story_skip * 0.4,
            )
        cand(ScreenState.STORY, story_conf)

        # Loading
        loading_conf = 0.0
        if g_std < 12.0 and (g_mean < 40 or g_mean > 220):
            loading_conf = 0.7
        if loading_feat and not result_like:
            loading_conf = max(loading_conf, 0.80)
        elif loading_feat and result_like:
            loading_conf = max(loading_conf, 0.55)
        cand(ScreenState.LOADING, loading_conf)

        # Priority (exclusive). Map before dialog when both weak-signal;
        # party/support/formation still first when strong.
        ordered: list[tuple[ScreenState, float, float]] = [
            (ScreenState.PARTY_DIALOG, party_dialog_conf, 0.55),
            (ScreenState.SUPPORT, support_conf, 0.55),
            (ScreenState.FORMATION, formation_conf, 0.50),
            (ScreenState.STORY_MAP, map_conf, 0.72),
            (ScreenState.STORY, story_conf, 0.55),
            (ScreenState.DIALOG, dialog_conf, 0.55),
            # 结算/加载优先于战斗（通关横幅会被草地 HSV 假冒成 command）
            (ScreenState.RESULT, result_conf, 0.72),
            (ScreenState.LOADING, loading_conf, 0.70),
            # 技能阶段优先于指令卡（避免误点开状态面板）
            (ScreenState.BATTLE_SKILL, battle_skill_conf, 0.70),
            (ScreenState.BATTLE_COMMAND, battle_cmd_conf, 0.60),
            (ScreenState.HOME, home_conf, 0.70),
        ]

        candidates_sorted = sorted(candidates, key=lambda x: -x[1])

        for state, conf, min_acc in ordered:
            if conf >= min_acc:
                keys = (
                    "dialog",
                    "support",
                    "formation",
                    "map",
                    "attack",
                    "card",
                    "home",
                    "result",
                    "close",
                    "global",
                    "gold",
                    "cyan",
                    "blue",
                    "story",
                )
                related = [e for e in ev_all if any(k in e for k in keys)][:8]
                return ScreenObservation(
                    state=state,
                    confidence=float(conf),
                    evidence=related or ev_all[:6],
                    candidates=candidates_sorted,
                )

        return ScreenObservation(
            state=ScreenState.UNKNOWN,
            confidence=0.0,
            evidence=ev_all[:8] or ["no_strong_hit"],
            candidates=candidates_sorted,
        )


# Module-level singleton helper (optional)
_default_classifier: ScreenClassifier | None = None


def get_screen_classifier(
    matcher: Any | None = None,
    templates_dir: Path | str | None = None,
) -> ScreenClassifier:
    """Return a process-wide classifier (recreated if matcher provided)."""
    global _default_classifier
    if matcher is not None or templates_dir is not None:
        return ScreenClassifier(matcher=matcher, templates_dir=templates_dir)
    if _default_classifier is None:
        _default_classifier = ScreenClassifier()
    return _default_classifier


def classify_screen(
    image: np.ndarray | None,
    matcher: Any | None = None,
) -> ScreenObservation:
    """One-shot classify using default or given matcher."""
    if matcher is not None:
        return ScreenClassifier(matcher=matcher).classify(image)
    return get_screen_classifier().classify(image)
