"""导航动作：模板点击、固定点、滑动、HSV 指令卡颜色。"""

from __future__ import annotations

import time
from typing import Any

import cv2
import numpy as np

from core.utils.coords import DEFAULT_DESIGN_SIZE, scale_roi, scale_xy
from core.utils.logger import get_logger
from core.vision.types import CardColor, MatchResult

logger = get_logger("nav.actions")


# 逻辑 1920×1080 下常见点击点（FGO 横屏近似）
DEFAULT_CLICKS: dict[str, tuple[int, int]] = {
    "story_banner": (1380, 320),  # 合众为一条目中心（仅最后回退）
    "next_quest_label": (1150, 190),
    "attack": (1700, 905),  # 攻击圆钮；模板 ui.attack_button 优先
    "master_skill": (1780, 480),
    "support_first": (500, 400),
    "party_start": (1700, 1000),
    "quest_start": (1400, 950),
    "result_center": (960, 980),
    "result_next": (1400, 980),
    "dialog_skip": (1800, 60),
    "dialog_next": (960, 980),
    "map_center": (960, 540),
    "menu": (1760, 1000),
}

# 主页右侧副本列表 ROI（逻辑坐标 x,y,w,h）
DEFAULT_QUEST_LIST_ROI: tuple[int, int, int, int] = (950, 100, 950, 900)

# 目标副本识别模板（小截图，按优先级）
DEFAULT_TARGET_STORY_TEMPLATES: list[str] = [
    "ui.story_e5_title",  # 「合众为一」最独特
    "ui.story_e5_subtitle",  # 「北美神话大战」
    "ui.story_e5_banner",  # 整条紫色条目
    "ui.story_e5_crest",  # 左侧紫徽
]

# 指令卡 ROI 默认（与 settings 对齐时可覆盖）
DEFAULT_CARD_ROIS = [
    (120, 620, 280, 320),
    (440, 620, 280, 320),
    (760, 620, 280, 320),
    (1080, 620, 280, 320),
    (1400, 620, 280, 320),
]
# 点卡面中下部（色带），勿点立绘上半（易弹出状态/宝具详情）
# 第 5 张勿偏右到「技击/返回」区
DEFAULT_CARD_CLICKS = [
    (280, 850),
    (560, 850),
    (840, 850),
    (1120, 850),
    (1400, 850),
]

# 指令卡界面上方宝具槽（逻辑 1920×1080）
DEFAULT_NP_CLICKS = [
    (682, 270),
    (960, 270),
    (1238, 270),
]
DEFAULT_NP_ROIS = [
    (580, 160, 200, 220),
    (860, 160, 200, 220),
    (1140, 160, 200, 220),
]


class NavigationActions:
    """封装 device + vision.matcher 的导航操作。"""

    def __init__(
        self,
        device: Any,
        matcher: Any | None = None,
        settings: dict | None = None,
    ) -> None:
        self.device = device
        self.matcher = matcher
        self.settings = settings or {}
        nav = self.settings.get("navigation") or {}
        self.clicks: dict[str, tuple[int, int]] = dict(DEFAULT_CLICKS)
        for k, v in (nav.get("clicks") or {}).items():
            if isinstance(v, (list, tuple)) and len(v) >= 2:
                self.clicks[str(k)] = (int(v[0]), int(v[1]))
        self.card_rois = list(self.settings.get("card_rois") or DEFAULT_CARD_ROIS)
        self.card_clicks = list(
            self.settings.get("card_click_points") or DEFAULT_CARD_CLICKS
        )
        self.np_clicks = list(DEFAULT_NP_CLICKS)
        self.np_rois = list(DEFAULT_NP_ROIS)
        for src in (nav.get("np_clicks"), (self.settings.get("battle") or {}).get("np_clicks")):
            if isinstance(src, list) and src:
                self.np_clicks = [(int(p[0]), int(p[1])) for p in src if len(p) >= 2]
                break
        for src in (nav.get("np_rois"), (self.settings.get("battle") or {}).get("np_rois")):
            if isinstance(src, list) and src:
                self.np_rois = [
                    (int(r[0]), int(r[1]), int(r[2]), int(r[3]))
                    for r in src
                    if len(r) >= 4
                ]
                break
        self.match_threshold = float(nav.get("match_threshold", 0.72))
        roi = nav.get("quest_list_roi") or list(DEFAULT_QUEST_LIST_ROI)
        self.quest_list_roi: tuple[int, int, int, int] = (
            int(roi[0]),
            int(roi[1]),
            int(roi[2]),
            int(roi[3]),
        )
        targets = nav.get("target_story_templates") or DEFAULT_TARGET_STORY_TEMPLATES
        self.target_story_templates: list[str] = [str(t) for t in targets]
        self.story_match_threshold = float(nav.get("story_match_threshold", 0.78))
        self.max_list_scrolls = int(nav.get("max_list_scrolls", 8))

    # ------------------------------------------------------------------
    # 基础输入
    # ------------------------------------------------------------------

    def click_named(self, name: str, random_offset: int | None = 4) -> bool:
        pt = self.clicks.get(name)
        if pt is None:
            logger.warning("未知点击名 / unknown click name: {}", name)
            return False
        # clicks 表为设计坐标
        self.device.click_logic(pt[0], pt[1], random_offset=random_offset)
        logger.info("click_named {} design=({}, {})", name, pt[0], pt[1])
        return True

    def click_xy(self, x: int | float, y: int | float, random_offset: int = 4) -> None:
        """点击 **设计坐标**（配置/硬编码点）。"""
        self.device.click_logic(x, y, random_offset=random_offset)

    def click_image_xy(
        self,
        x: int | float,
        y: int | float,
        image: np.ndarray,
        random_offset: int = 0,
    ) -> None:
        """点击 **截图像素坐标**（模板匹配结果中心）。

        主路径截图已是 design 尺寸时，图坐标即设计坐标。
        若传入原图，先 image→design 再经 ``click_logic`` → device，避免双重缩放。
        """
        h, w = image.shape[:2]
        design = self.design_size()
        if (int(w), int(h)) == design:
            self.device.click_logic(x, y, random_offset=random_offset)
            return
        dx, dy = scale_xy(float(x), float(y), (int(w), int(h)), design)
        self.device.click_logic(dx, dy, random_offset=random_offset)

    def swipe_logic(
        self,
        x1: int,
        y1: int,
        x2: int,
        y2: int,
        duration_ms: int = 400,
    ) -> None:
        swipe = getattr(self.device, "swipe_logic", None)
        if callable(swipe):
            swipe(x1, y1, x2, y2, duration_ms=duration_ms)
        else:
            # 退化为设备层
            dx1, dy1 = self.device.logic_to_device(x1, y1)
            dx2, dy2 = self.device.logic_to_device(x2, y2)
            self.device.device.swipe(dx1, dy1, dx2, dy2, duration_ms=duration_ms)

    def screenshot(self) -> np.ndarray:
        return self.device.screenshot()

    def design_size(self) -> tuple[int, int]:
        getter = getattr(self.device, "get_design_size", None)
        if callable(getter):
            return getter()
        getter2 = getattr(self.device, "get_logic_size", None)
        if callable(getter2):
            return getter2()
        return DEFAULT_DESIGN_SIZE

    def _image_size(self, image: np.ndarray) -> tuple[int, int]:
        h, w = image.shape[:2]
        return int(w), int(h)

    def design_to_image_xy(
        self, x: float, y: float, image: np.ndarray
    ) -> tuple[int, int]:
        """设计坐标 → 截图像素（与点击同一比例）。"""
        mapper = getattr(self.device, "design_to_image", None)
        if callable(mapper):
            return mapper(x, y, image)
        return scale_xy(x, y, self.design_size(), self._image_size(image))

    def design_roi_on_image(
        self, roi: tuple | list, image: np.ndarray
    ) -> tuple[int, int, int, int]:
        mapper = getattr(self.device, "design_roi_to_image", None)
        if callable(mapper):
            return mapper(roi, image)
        return scale_roi(roi, self.design_size(), self._image_size(image))

    # ------------------------------------------------------------------
    # 模板匹配点击
    # ------------------------------------------------------------------

    def find_template(
        self,
        image: np.ndarray,
        name: str,
        threshold: float | None = None,
        roi: tuple[int, int, int, int] | None = None,
        *,
        roi_is_design: bool = True,
    ) -> MatchResult | None:
        if self.matcher is None:
            return None
        thr = self.match_threshold if threshold is None else threshold
        use_roi = roi
        if roi is not None and roi_is_design:
            use_roi = self.design_roi_on_image(roi, image)
        try:
            r = self.matcher.match(image, name, roi=use_roi, threshold=thr)
        except Exception as exc:  # noqa: BLE001
            logger.debug("match {} failed: {}", name, exc)
            return None
        # 始终返回 MatchResult（含 found=False）；调用方必须检查 .found
        return r

    def click_template(
        self,
        image: np.ndarray | None,
        names: str | list[str],
        threshold: float | None = None,
        offset: tuple[int, int] = (0, 0),
    ) -> bool:
        """在图中找模板并点击中心；成功返回 True。"""
        if image is None:
            image = self.screenshot()
        if isinstance(names, str):
            names = [names]
        thr = self.match_threshold if threshold is None else threshold
        best: MatchResult | None = None
        for name in names:
            r = self.find_template(image, name, threshold=thr)
            if r is None or not r.found:
                # 即使未过阈值，保留最高分用于调试
                if r is not None and (best is None or r.confidence > best.confidence):
                    best = r
                continue
            cx = r.location[0] + r.size[0] // 2 + offset[0]
            cy = r.location[1] + r.size[1] // 2 + offset[1]
            # 匹配坐标是截图像素，必须走 image→design→device
            self.click_image_xy(cx, cy, image, random_offset=0)
            logger.info(
                "click_template {} conf={:.3f} image=({}, {}) img={}x{}",
                name,
                r.confidence,
                cx,
                cy,
                image.shape[1],
                image.shape[0],
            )
            return True
        if best is not None:
            logger.debug(
                "模板未达阈值 / no template hit, best {} conf={:.3f}",
                best.name,
                best.confidence,
            )
        return False

    def any_template(
        self,
        image: np.ndarray,
        names: list[str],
        threshold: float | None = None,
    ) -> MatchResult | None:
        thr = self.match_threshold if threshold is None else threshold
        best: MatchResult | None = None
        for name in names:
            r = self.find_template(image, name, threshold=thr)
            if r is None:
                continue
            if best is None or r.confidence > best.confidence:
                best = r
            if r.found:
                return r
        return best if best and best.found else None

    # ------------------------------------------------------------------
    # 主页 / 列表
    # ------------------------------------------------------------------

    def scroll_quest_list(self, direction: str = "up") -> None:
        """右侧副本列表滑动。direction=up 内容向上（手指上滑，看更下面条目）。"""
        rx, ry, rw, rh = self.quest_list_roi
        x = rx + rw // 2
        y_top = ry + rh // 4
        y_bot = ry + 3 * rh // 4
        if direction == "up":
            self.swipe_logic(x, y_bot, x, y_top, duration_ms=350)
        else:
            self.swipe_logic(x, y_top, x, y_bot, duration_ms=350)
        logger.info("scroll_quest_list {}", direction)

    def find_target_story(
        self,
        image: np.ndarray | None = None,
        threshold: float | None = None,
    ) -> MatchResult | None:
        """在右侧列表 ROI 内用小模板识别目标副本，返回最佳命中。

        流程：模板匹配 → 得到坐标；未命中返回 None（调用方负责滑动）。
        """
        if image is None:
            image = self.screenshot()
        thr = self.story_match_threshold if threshold is None else threshold
        roi = self.quest_list_roi
        best: MatchResult | None = None
        for name in self.target_story_templates:
            r = self.find_template(image, name, threshold=thr, roi=roi)
            if r is None:
                continue
            if best is None or r.confidence > best.confidence:
                best = r
            if r.found:
                logger.info(
                    "目标副本命中 / target story hit {} conf={:.3f} loc={} size={}",
                    name,
                    r.confidence,
                    r.location,
                    r.size,
                )
                return r
        if best is not None:
            logger.debug(
                "目标副本未达阈值 / target story below thr, best {} conf={:.3f}",
                best.name,
                best.confidence,
            )
        return None

    def click_match_center(
        self,
        match: MatchResult,
        offset: tuple[int, int] = (0, 0),
        image: np.ndarray | None = None,
    ) -> tuple[int, int]:
        """根据匹配结果点击中心，返回截图像素坐标。

        ``offset`` 与匹配坐标同一像素空间（主路径即 design）。
        传入 ``image`` 时走 ``click_image_xy``；否则假定 design 坐标。
        """
        cx = match.location[0] + match.size[0] // 2 + offset[0]
        cy = match.location[1] + match.size[1] // 2 + offset[1]
        if image is not None:
            self.click_image_xy(cx, cy, image, random_offset=0)
        else:
            self.click_xy(cx, cy)
        logger.info(
            "click_match {} conf={:.3f} -> image=({}, {})",
            match.name,
            match.confidence,
            cx,
            cy,
        )
        return cx, cy

    def open_next_story(
        self,
        image: np.ndarray | None = None,
        *,
        allow_scroll: bool = False,
        allow_fixed_fallback: bool = False,
    ) -> bool:
        """主页进入目标主线：小图识别坐标 → 点击；找不到则可选滑动。

        优先匹配 ``target_story_templates``（合众为一等），再退到「下一个」标签
        （标签中心偏下点到紫色条目）。默认不盲点固定坐标，避免点错特异点。
        """
        if image is None:
            image = self.screenshot()

        # 1) 目标副本小图（合众为一 / 北美神话 / banner / crest）
        hit = self.find_target_story(image)
        if hit is not None and hit.found:
            # title/subtitle 偏文字中心即可；crest 偏右一点进条目标题区
            offset = (0, 0)
            if "crest" in hit.name:
                offset = (200, 0)
            elif "title" in hit.name or "subtitle" in hit.name:
                offset = (0, 0)
            self.click_match_center(hit, offset=offset, image=image)
            return True

        # 2) 「下一个」黄标：点其下方进入当前推荐主线
        next_lbl = self.find_template(
            image,
            "ui.next_quest_label",
            threshold=self.story_match_threshold,
            roi=self.quest_list_roi,
        )
        if next_lbl is not None and next_lbl.found:
            # 标签在条目上方，向下偏移点进紫色 banner（offset 缩放到截图像素）
            dw, dh = self.design_size()
            iw, ih = self._image_size(image)
            off_x = int(round(40 * iw / dw))
            off_y = int(round(80 * ih / dh))
            self.click_match_center(next_lbl, offset=(off_x, off_y), image=image)
            return True

        # 3) 可选：滑动后由 flow 再截图重试（本方法内不滑动，除非 allow_scroll）
        if allow_scroll:
            self.scroll_quest_list("up")
            return False

        if allow_fixed_fallback:
            logger.warning("模板均未命中，固定点回退 story_banner（可能不准）")
            return self.click_named("story_banner")

        logger.info("目标副本未找到，需滑动列表 / target story not found, need scroll")
        return False

    def map_drag(self, dx: int, dy: int) -> None:
        """地图小幅拖动（逻辑坐标）。dx/dy 建议 ≤120，避免大甩视野。"""
        # 硬限制：单次拖动不超过 150px，防止飞出目标区
        dx = int(max(-150, min(150, dx)))
        dy = int(max(-150, min(150, dy)))
        cx, cy = self.clicks["map_center"]
        self.swipe_logic(cx, cy, cx + dx, cy + dy, duration_ms=280)
        logger.info("map_drag ({}, {})", dx, dy)

    def is_target_story_map(self, image: np.ndarray | None = None) -> bool:
        """是否在合众为一地图（右上标题小图）。"""
        if image is None:
            image = self.screenshot()
        r = self.find_template(
            image, "ui.map_e5_title", threshold=max(0.72, self.story_match_threshold - 0.05)
        )
        return r is not None and r.found

    def find_map_next(
        self,
        image: np.ndarray | None = None,
        threshold: float | None = None,
    ) -> MatchResult | None:
        """在当前截图上找地图「下一个」小图（全图，不拖地图）。

        优先序：map_next_label > map_next_label_text > map_next_node。
        """
        if image is None:
            image = self.screenshot()
        thr = 0.70 if threshold is None else threshold
        # 全图匹配；节点常在进图后已在视野内，禁止先拖后找
        for name in (
            "ui.map_next_label",
            "ui.map_next_label_text",
            "ui.map_next_node",
        ):
            r = self.find_template(image, name, threshold=thr)
            if r is not None and r.found:
                logger.info(
                    "地图下一个命中 {} conf={:.3f} @{}",
                    name,
                    r.confidence,
                    r.location,
                )
                return r
        return None

    def map_click_next_node(self, image: np.ndarray | None = None) -> bool:
        """当前截图识别并点击：任务详情卡 或 地图「下一个」节点。

        **不拖地图**。未命中返回 False，由 flow 决定是否小幅轻拖后重截图。
        """
        if image is None:
            image = self.screenshot()
        thr = 0.70
        # 任务详情只在右半屏，避免与左侧「下一个」混淆
        right_roi = (960, 80, 900, 520)

        # 设计坐标 offset → 截图像素（避免 2560 下偏短）
        dw, dh = self.design_size()
        iw, ih = self._image_size(image)

        def _off(dx: int, dy: int) -> tuple[int, int]:
            return (
                int(round(dx * iw / dw)),
                int(round(dy * ih / dh)),
            )

        # 0) 已打开任务详情 → 点主线任务卡
        for name, offset in (
            ("ui.quest_main_title", (0, 40)),
            ("ui.quest_main_quest", (0, 20)),
            ("ui.quest_main_banner", (0, 0)),
            ("ui.quest_section", (80, 0)),
            ("ui.quest_ap0", (40, 0)),
        ):
            r = self.find_template(image, name, threshold=thr, roi=right_roi)
            if r is not None and r.found:
                self.click_match_center(
                    r, offset=_off(*offset), image=image
                )
                logger.info("click quest detail panel {}", name)
                return True

        # 1) 当前画面上的「下一个」→ 点标签下方岛屿（进图后通常已可见，不拖图）
        hit = self.find_map_next(image, threshold=thr)
        if hit is not None and hit.found:
            if "node" in hit.name:
                offset = _off(0, 0)  # 节点本体中心
            else:
                # 标签中心再向下 ~140 设计像素点到岛屿/节点
                offset = _off(0, 140)
            self.click_match_center(hit, offset=offset, image=image)
            return True

        logger.info("当前画面无「下一个」/任务卡，不拖图，交由上层小幅搜索")
        return False

    # ------------------------------------------------------------------
    # 战斗：攻击 + HSV 选卡
    # ------------------------------------------------------------------

    def click_attack(self, image: np.ndarray | None = None) -> bool:
        """点右下「攻击」。优先模板匹配，失败再固定设计坐标。"""
        if image is None:
            image = self.screenshot()
        # 模板 conf 在 2560 上实测约 0.73；阈值略放宽
        if self.click_template(
            image, ["ui.attack_button"], threshold=0.60
        ):
            return True
        # 固定点回退（已按实机标定）
        return self.click_named("attack", random_offset=2)

    def classify_card_colors_hsv(
        self, image: np.ndarray
    ) -> list[tuple[CardColor, float]]:
        """用 ROI 主色调估计 B/A/Q（ROI 为设计坐标，自动缩放到截图）。"""
        results: list[tuple[CardColor, float]] = []
        for i, roi in enumerate(self.card_rois[:5]):
            x, y, w, h = self.design_roi_on_image(roi, image)
            # 取 ROI 中心偏上区域（图标更稳定）
            x0 = max(0, x + w // 4)
            y0 = max(0, y + h // 5)
            x1 = min(image.shape[1], x + 3 * w // 4)
            y1 = min(image.shape[0], y + h // 2)
            patch = image[y0:y1, x0:x1]
            if patch.size == 0:
                results.append((CardColor.UNKNOWN, 0.0))
                continue
            hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
            h_ch = hsv[:, :, 0]
            s_ch = hsv[:, :, 1]
            v_ch = hsv[:, :, 2]
            # 过滤低饱和
            mask = (s_ch > 50) & (v_ch > 40)
            if int(mask.sum()) < 20:
                results.append((CardColor.UNKNOWN, 0.2))
                continue
            hues = h_ch[mask]
            # OpenCV H: 0-180
            # red buster ~0-10 & 160-180, blue arts ~100-130, green quick ~35-85
            red = int(((hues < 12) | (hues > 160)).sum())
            blue = int(((hues >= 95) & (hues <= 135)).sum())
            green = int(((hues >= 30) & (hues <= 90)).sum())
            total = max(1, red + blue + green)
            scores = {
                CardColor.BUSTER: red / total,
                CardColor.ARTS: blue / total,
                CardColor.QUICK: green / total,
            }
            color = max(scores, key=scores.get)  # type: ignore[arg-type]
            conf = float(scores[color])
            if conf < 0.35:
                results.append((CardColor.UNKNOWN, conf))
            else:
                results.append((color, conf))
            logger.debug(
                "card[{}] HSV {} conf={:.2f} (R{} B{} G{})",
                i,
                color.value,
                conf,
                red,
                blue,
                green,
            )
        return results

    def pick_cards_by_priority(
        self,
        colors: list[tuple[CardColor, float]],
        count: int = 3,
        *,
        np_ready: list[bool] | None = None,
        prefer_np: bool = True,
    ) -> list[int]:
        """按 Buster > Arts > Quick 选 count 张，返回 index。

        prefer_np=True 时优先点宝具就绪的指令卡（金光检测）。
        """
        order = {CardColor.BUSTER: 0, CardColor.ARTS: 1, CardColor.QUICK: 2}
        indexed = list(enumerate(colors))
        np_flags = np_ready or [False] * len(colors)

        def _key(it: tuple[int, tuple[CardColor, float]]) -> tuple:
            i, (col, conf) = it
            is_np = 0 if (prefer_np and i < len(np_flags) and np_flags[i]) else 1
            return (
                is_np,
                order.get(col, 9),
                -conf,
                i,
            )

        indexed.sort(key=_key)
        picks = [i for i, _ in indexed[:count]]
        return picks

    def detect_np_ready_cards(self, image: np.ndarray) -> list[bool]:
        """已弃用语义：旧逻辑把指令卡金光当宝具。请用 :meth:`detect_np_slots_ready`。"""
        return self.detect_np_slots_ready(image)

    def detect_np_slots_ready(self, image: np.ndarray) -> list[bool]:
        """检测指令卡界面上方 3 个宝具槽是否就绪（满 NP 立绘高亮）。

        仅在下方指令卡颜色可辨时启用，避免技能阶段战场背景误触发。
        """
        flags: list[bool] = []
        if image is None or getattr(image, "size", 0) == 0:
            return [False, False, False]
        # 守卫：未展开指令卡则不当作宝具就绪
        try:
            colors = self.classify_card_colors_hsv(image)
            known = sum(
                1 for c, conf in colors if c.value != "unknown" and conf > 0.45
            )
            # 技能阶段 HSV 也会“认出”色，再要求卡区方差/亮度：指令卡 ROI 平均 V 较高
            card_v = []
            hsv_full = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
            for roi in self.card_rois[:5]:
                x, y, w, h = self.design_roi_on_image(roi, image)
                patch = hsv_full[y : y + h, x : x + w]
                if patch.size:
                    card_v.append(float(patch[:, :, 2].mean()))
            mean_card_v = float(np.mean(card_v)) if card_v else 0.0
            max_card_v = float(np.max(card_v)) if card_v else 0.0
            # 指令卡展开时至少部分卡面偏亮；技能阶段底部偏暗
            if known < 2 or (mean_card_v < 40 and max_card_v < 55):
                logger.debug(
                    "NP skip: not command-like known={} cardVmean={:.0f} max={:.0f}",
                    known,
                    mean_card_v,
                    max_card_v,
                )
                return [False, False, False]
        except Exception as exc:  # noqa: BLE001
            logger.debug("NP command guard: {}", exc)

        # card ROI 亮度已在守卫中用设计坐标缩放计算
        hsv = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
        nav = (self.settings.get("navigation") or {}) if self.settings else {}
        thr = float(nav.get("np_ready_color_ratio", 0.32))
        v_min = float(nav.get("np_ready_v_min", 95.0))
        stats: list[tuple[float, float]] = []
        for i, roi in enumerate(self.np_rois[:3]):
            x, y, w, h = self.design_roi_on_image(roi, image)
            x0, y0 = max(0, x), max(0, y)
            x1 = min(image.shape[1], x + w)
            y1 = min(image.shape[0], y + h)
            patch = hsv[y0:y1, x0:x1]
            if patch.size == 0:
                stats.append((0.0, 0.0))
                continue
            mask = (patch[:, :, 1] > 70) & (patch[:, :, 2] > v_min)
            ratio = float(mask.mean())
            v_mean = float(patch[:, :, 2].mean())
            stats.append((ratio, v_mean))
        # 相对亮度：满 NP 立绘通常显著亮于空槽；三槽都亮多半是战场背景误检
        v_vals = [v for _, v in stats] or [0.0]
        v_floor = min(v_vals)
        for i, (ratio, v_mean) in enumerate(stats):
            ready = ratio >= thr and v_mean >= v_min and (v_mean >= v_floor + 35)
            # 三槽同时极亮时抬高阈值
            if sum(1 for r, v in stats if r >= thr and v >= v_min) >= 3:
                ready = ratio >= max(thr, 0.55) and v_mean >= max(v_min, 150)
            flags.append(ready)
            logger.debug(
                "NP slot{} ready={} ratio={:.2f} V={:.0f} floor={:.0f}",
                i,
                ready,
                ratio,
                v_mean,
                v_floor,
            )
        while len(flags) < 3:
            flags.append(False)
        return flags[:3]

    def click_ready_nps(
        self,
        image: np.ndarray | None = None,
        max_nps: int = 3,
    ) -> int:
        """点击就绪宝具槽，返回点击数（每宝具占用一次出卡位）。"""
        if image is None:
            image = self.screenshot()
        ready = self.detect_np_slots_ready(image)
        clicked = 0
        for i, is_ready in enumerate(ready):
            if not is_ready or clicked >= max_nps:
                continue
            if i >= len(self.np_clicks):
                continue
            x, y = self.np_clicks[i]
            self.click_xy(x, y)
            clicked += 1
            logger.info("放宝具 slot={} @({},{})", i, x, y)
            time.sleep(0.35)
        return clicked

    # 前排 3 从者 × 3 技能（逻辑 1920×1080，技能阶段底部技能格）
    # 校准自战斗待命界面：技能图标在生命条上方一排，勿与指令卡 ROI 混淆
    DEFAULT_SKILL_POINTS: list[tuple[int, int]] = [
        # 2560x1440 实机截图归一化到 1920x1080 后的技能图标中心。
        # 三位从者的技能间距不是固定 110px，不能按槽位线性外推。
        # servant 0（左）
        (111, 869),
        (243, 869),
        (376, 869),
        # servant 1（中）
        (587, 869),
        (720, 869),
        (852, 869),
        # servant 2（右）
        (1064, 869),
        (1196, 869),
        (1328, 869),
    ]

    def use_frontline_skills(
        self,
        image: np.ndarray | None = None,
        max_skills: int = 9,
        *,
        force: bool = False,
        plan: list | None = None,
    ) -> int:
        """点击前排技能。

        Args:
            force: True 时跳过「指令卡色」守卫（技能阶段技能图标 HSV 易假阳性）。
            plan: 可选 ``SkillPlanItem`` 或 ``(servant_slot, skill_index[, target_slot])``
                列表；提供时只点计划内技能（含效果启发式/脚本）。
        返回点击次数。指令卡已展开时（force=False）不点技能。
        """
        if image is None:
            image = self.screenshot()
        # 若已能看出指令卡色，说明在出卡界面，不点技能
        # 注意：技能阶段底部技能图标也会触发 HSV，必须 force=True
        if not force:
            colors = self.classify_card_colors_hsv(image)
            known = sum(
                1 for c, conf in colors if c.value != "unknown" and conf > 0.4
            )
            if known >= 2:
                logger.info(
                    "跳过技能：检测到疑似指令卡 known={}（非 force）", known
                )
                return 0

        pts = list(self.DEFAULT_SKILL_POINTS)
        nav_cfg = (self.settings.get("navigation") or {}) if self.settings else {}
        custom = nav_cfg.get("skill_points")
        if isinstance(custom, list) and custom:
            pts = [(int(p[0]), int(p[1])) for p in custom if len(p) >= 2]

        # 目标选择：前排三从者中心（比纯屏幕中央更稳）
        target_pts = [
            (260, 720),
            (640, 720),
            (1020, 720),
            (960, 480),  # 敌方中央兜底
        ]

        # 有计划：只点指定技能
        if plan is not None:
            clicked = 0
            delay = float(nav_cfg.get("skill_click_delay", 0.45))
            target_delay = float(nav_cfg.get("skill_target_delay", 0.35))
            for item in plan:
                if clicked >= max_skills:
                    break
                if hasattr(item, "servant_slot"):
                    slot = int(item.servant_slot)
                    si = int(item.skill_index)
                    tgt = getattr(item, "target_slot", None)
                    reason = getattr(item, "reason", "")
                elif isinstance(item, (list, tuple)) and len(item) >= 2:
                    slot, si = int(item[0]), int(item[1])
                    tgt = int(item[2]) if len(item) >= 3 else None
                    reason = "tuple"
                else:
                    continue
                idx = slot * 3 + si
                if idx < 0 or idx >= len(pts):
                    continue
                x, y = pts[idx]
                self.click_xy(x, y)
                clicked += 1
                logger.info(
                    "技能 plan slot={} skill={} reason={} @({},{})",
                    slot,
                    si,
                    reason,
                    x,
                    y,
                )
                time.sleep(delay)
                # 目标选择：单体友方
                if tgt is not None and 0 <= int(tgt) < 3:
                    tx, ty = target_pts[int(tgt)]
                    self.click_xy(tx, ty, random_offset=4)
                    time.sleep(target_delay)
            logger.info("计划技能点击 {} 次 force={}", clicked, force)
            return clicked
        click_delay = float(nav_cfg.get("skill_click_delay", 0.45))
        target_delay = float(nav_cfg.get("skill_target_delay", 0.35))

        clicked = 0
        for i, (x, y) in enumerate(pts[: max(0, max_skills)]):
            self.click_xy(x, y, random_offset=3)
            clicked += 1
            time.sleep(click_delay)
            # 目标型技能：依次点前排 / 敌方中心（多余点击在无面板时通常无害）
            tx, ty = target_pts[i % len(target_pts)]
            self.click_xy(tx, ty, random_offset=4)
            time.sleep(target_delay)
        logger.info("前排技能点击 {} 次 force={}", clicked, force)
        return clicked

    def play_command_cards(
        self,
        image: np.ndarray | None = None,
        count: int = 3,
        *,
        prefer_np: bool = True,
        policy: Any | None = None,
    ) -> int:
        """出卡：优先上方宝具槽，再选下方指令卡（可带职阶/属性克制评分）。

        Args:
            prefer_np: 是否点击就绪宝具。
            policy: 可选 ``LiveBattlePolicy``，用于克制评分选卡。
        返回点击总数（宝具 + 指令卡）。
        """
        if image is None:
            image = self.screenshot()

        total_clicked = 0
        remaining = max(0, int(count))

        # 1) 真实宝具槽（上方 3 格）
        if prefer_np and remaining > 0:
            n_np = self.click_ready_nps(image, max_nps=remaining)
            total_clicked += n_np
            remaining -= n_np
            if n_np:
                logger.info("本回合宝具 {} 张，剩余指令卡位 {}", n_np, remaining)

        if remaining <= 0:
            return total_clicked

        # 2) 指令卡
        colors = self.classify_card_colors_hsv(image)
        if policy is not None and hasattr(policy, "select_card_indices"):
            try:
                picks = policy.select_card_indices(
                    colors,
                    image=image,
                    card_rois=self.card_rois,
                    count=remaining,
                )
            except Exception as exc:  # noqa: BLE001
                logger.warning("policy select failed: {}", exc)
                picks = self.pick_cards_by_priority(
                    colors, count=remaining, prefer_np=False
                )
        else:
            picks = self.pick_cards_by_priority(
                colors, count=remaining, prefer_np=False
            )

        # 若全 UNKNOWN，点前 remaining 张
        if all(c[0] == CardColor.UNKNOWN for c in colors):
            picks = list(range(min(remaining, 5)))
            logger.warning("卡色全 UNKNOWN，点前 {} 张", remaining)

        for idx in picks[:remaining]:
            if idx >= len(self.card_clicks):
                continue
            x, y = self.card_clicks[idx]
            # 短按、无抖动：长按/偏上会开从者状态面板
            self.click_xy(x, y, random_offset=0)
            total_clicked += 1
            color, conf = colors[idx] if idx < len(colors) else (CardColor.UNKNOWN, 0)
            logger.info(
                "出卡 index={} color={} conf={:.2f} @({},{})",
                idx,
                color.value if hasattr(color, "value") else color,
                conf,
                x,
                y,
            )
            time.sleep(0.18)
        return total_clicked

    def progress_click(self, image: np.ndarray | None = None) -> bool:
        """通用推进：尝试点 next/确定/关闭/开始 等。"""
        if image is None:
            image = self.screenshot()
        names = [
            "ui.next_button",
            "ui.confirm_button",
            "ui.quest_start",
            "ui.party_start",
            "ui.close_button",
            "ui.next_quest_label",
        ]
        if self.click_template(image, names, threshold=0.68):
            return True
        # 固定点轮换（由调用方记次数）
        for key in ("result_next", "result_center", "quest_start", "party_start"):
            # 只点一个
            self.click_named(key)
            return True
        return False
