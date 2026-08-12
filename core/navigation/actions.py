"""导航动作：模板点击、固定点、滑动、HSV 指令卡颜色。"""

from __future__ import annotations

import time
from typing import Any, Sequence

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

# 指令卡 ROI 默认（与 settings / card_vision 等距 5 卡对齐）
DEFAULT_CARD_ROIS = [
    (150, 620, 240, 300),
    (500, 620, 240, 300),
    (850, 620, 240, 300),
    (1200, 620, 240, 300),
    (1550, 620, 240, 300),
]
# 点 ROI 中心偏下（色带）；偏左旧坐标会导致邻卡误点、三选不满
DEFAULT_CARD_CLICKS = [
    (270, 800),
    (620, 800),
    (970, 800),
    (1320, 800),
    (1670, 800),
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
        """点右下「攻击」。优先高置信模板中心；失败再固定点（与模板中心对齐）。"""
        if image is None:
            image = self.screenshot()
        # 模板 conf 高时优先（实机攻击钮中心约 1740,910，固定 1700,905 易偏）
        hit = self.find_template(image, "ui.attack_button", threshold=0.55)
        if hit is not None and hit.found and hit.confidence >= 0.55:
            cx = hit.location[0] + hit.size[0] // 2
            cy = hit.location[1] + hit.size[1] // 2
            self.click_image_xy(cx, cy, image, random_offset=0)
            # 对齐固定点，供后续模板失败时使用
            design = self.design_size()
            ih, iw = int(image.shape[0]), int(image.shape[1])
            if (iw, ih) == design:
                dx, dy = int(cx), int(cy)
            else:
                dx, dy = scale_xy(float(cx), float(cy), (iw, ih), design)
            self.clicks["attack"] = (dx, dy)
            logger.info(
                "click_attack template conf={:.3f} design=({}, {})",
                hit.confidence,
                dx,
                dy,
            )
            return True
        # 固定点回退
        return self.click_named("attack", random_offset=2)

    def classify_card_colors_hsv(
        self, image: np.ndarray
    ) -> list[tuple[CardColor, float]]:
        """用 ROI 主色调估计 B/A/Q（ROI 为设计坐标，自动缩放到截图）。

        合并采样：
        - 左右竖条色边（Quick 绿边可能只在一侧）
        - 下方力击/迅击/魔术字带
        避免只采立绘中心导致蓝发/红衣误判。
        """
        results: list[tuple[CardColor, float]] = []
        for i, roi in enumerate(self.card_rois[:5]):
            x, y, w, h = self.design_roi_on_image(roi, image)
            ih, iw = int(image.shape[0]), int(image.shape[1])
            bands = [
                # left color bar
                (x + int(w * 0.04), y + int(h * 0.22), x + int(w * 0.22), y + int(h * 0.78)),
                # right color bar
                (x + int(w * 0.78), y + int(h * 0.22), x + int(w * 0.96), y + int(h * 0.78)),
                # bottom name/color band
                (x + int(w * 0.12), y + int(h * 0.70), x + int(w * 0.88), y + int(h * 0.96)),
            ]
            red = blue = green = 0
            # 任一侧边出现强绿色 → 直接判 Quick（立绘常压过底边）
            strong_quick = 0.0
            strong_arts = 0.0
            strong_buster = 0.0
            for bi, (x0, y0, x1, y1) in enumerate(bands):
                x0c, y0c = max(0, x0), max(0, y0)
                x1c, y1c = min(iw, x1), min(ih, y1)
                if x1c <= x0c or y1c <= y0c:
                    continue
                patch = image[y0c:y1c, x0c:x1c]
                if patch.size == 0:
                    continue
                hsv = cv2.cvtColor(patch, cv2.COLOR_BGR2HSV)
                h_ch = hsv[:, :, 0]
                s_ch = hsv[:, :, 1]
                v_ch = hsv[:, :, 2]
                mask = (s_ch > 55) & (v_ch > 45) & (v_ch < 250)
                if int(mask.sum()) < 8:
                    continue
                hues = h_ch[mask]
                # OpenCV H: 0-180
                # Buster 红+橙 (力击字/边框常偏橙 ~10-25)
                r = int(((hues < 22) | (hues > 160)).sum())
                b = int(((hues >= 95) & (hues <= 135)).sum())
                # Quick 绿：收紧下限避免吞掉橙色
                g = int(((hues >= 40) & (hues <= 90)).sum())
                red += r
                blue += b
                green += g
                t = max(1, r + b + g)
                # 左右边（bi 0/1）权重大
                wgt = 1.35 if bi < 2 else 1.0
                strong_quick = max(strong_quick, wgt * g / t)
                strong_arts = max(strong_arts, wgt * b / t)
                strong_buster = max(strong_buster, wgt * r / t)
            total = max(1, red + blue + green)
            if red + blue + green < 20:
                results.append((CardColor.UNKNOWN, 0.15))
                logger.debug("card[{}] HSV unknown (too few chroma pixels)", i)
                continue
            scores = {
                CardColor.BUSTER: red / total,
                CardColor.ARTS: blue / total,
                CardColor.QUICK: green / total,
            }
            # 侧边强绿 → Quick（不受另一侧立绘红否决）
            # 否则用三色合计；侧边强红/蓝仅作轻微加成
            if strong_quick >= 0.52:
                color, conf = CardColor.QUICK, min(0.99, float(strong_quick))
            else:
                # 侧边证据微加成后取合计最大
                adj = {
                    CardColor.BUSTER: scores[CardColor.BUSTER] + 0.08 * max(0.0, strong_buster - 0.45),
                    CardColor.ARTS: scores[CardColor.ARTS] + 0.08 * max(0.0, strong_arts - 0.45),
                    CardColor.QUICK: scores[CardColor.QUICK] + 0.12 * max(0.0, strong_quick - 0.35),
                }
                color = max(adj, key=adj.get)  # type: ignore[arg-type]
                conf = float(max(scores[color], adj[color] * 0.9))
                conf = min(0.99, conf)
            if conf < 0.32:
                results.append((CardColor.UNKNOWN, conf))
            else:
                results.append((color, conf))
            logger.debug(
                "card[{}] HSV {} conf={:.2f} (R{} B{} G{} edgeQ={:.2f})",
                i,
                color.value,
                conf,
                red,
                blue,
                green,
                strong_quick,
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

        判定以**绝对阈值**为主（ratio/V/S 达标即 ready）；相对亮度仅作
        弱槽辅助，**不得**在三槽都满时因相对差过小全部否决。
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
            hsv_full = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
            # 技能阶段「攻击」圆钮仍在右下：高亮 → 绝非指令卡界面
            ax, ay, aw, ah = self.design_roi_on_image((1580, 840, 280, 180), image)
            atk_patch = image[
                max(0, ay) : min(image.shape[0], ay + ah),
                max(0, ax) : min(image.shape[1], ax + aw),
            ]
            atk_bright = 0.0
            if atk_patch.size:
                atk_bright = float((atk_patch.mean(axis=2) > 150).mean())
            if atk_bright >= 0.12:
                logger.debug(
                    "NP skip: attack button visible bright={:.2f} (skill phase)",
                    atk_bright,
                )
                return [False, False, False]
            # 指令卡色带：下半 ROI 高饱和；技能阶段立绘区 S/V 形态不同
            card_v: list[float] = []
            band_s: list[float] = []
            for roi in self.card_rois[:5]:
                x, y, w, h = self.design_roi_on_image(roi, image)
                patch = hsv_full[y : y + h, x : x + w]
                if patch.size:
                    card_v.append(float(patch[:, :, 2].mean()))
                y_band = y + int(h * 0.55)
                band = hsv_full[y_band : y + h, x : x + w]
                if band.size:
                    band_s.append(float(band[:, :, 1].mean()))
            mean_card_v = float(np.mean(card_v)) if card_v else 0.0
            max_card_v = float(np.max(card_v)) if card_v else 0.0
            mean_band_s = float(np.mean(band_s)) if band_s else 0.0
            # 指令卡展开：能认色 + 色带够饱和；技能阶段底部偏暗则直接否
            if known < 2 or (mean_card_v < 40 and max_card_v < 55) or mean_band_s < 70:
                logger.debug(
                    "NP skip: not command-like known={} cardVmean={:.0f} "
                    "max={:.0f} bandS={:.0f}",
                    known,
                    mean_card_v,
                    max_card_v,
                    mean_band_s,
                )
                return [False, False, False]
        except Exception as exc:  # noqa: BLE001
            logger.debug("NP command guard: {}", exc)

        # card ROI 亮度已在守卫中用设计坐标缩放计算
        hsv = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
        nav = (self.settings.get("navigation") or {}) if self.settings else {}
        thr = float(nav.get("np_ready_color_ratio", 0.40))
        v_min = float(nav.get("np_ready_v_min", 110.0))
        stats: list[tuple[float, float, float]] = []
        for i, roi in enumerate(self.np_rois[:3]):
            x, y, w, h = self.design_roi_on_image(roi, image)
            x0, y0 = max(0, x), max(0, y)
            x1 = min(image.shape[1], x + w)
            y1 = min(image.shape[0], y + h)
            patch = hsv[y0:y1, x0:x1]
            if patch.size == 0:
                stats.append((0.0, 0.0, 0.0))
                continue
            mask = (patch[:, :, 1] > 85) & (patch[:, :, 2] > v_min)
            ratio = float(mask.mean())
            v_mean = float(patch[:, :, 2].mean())
            s_mean = float(patch[:, :, 1].mean())
            stats.append((ratio, v_mean, s_mean))
        v_vals = [v for _, v, _ in stats] or [0.0]
        v_floor = min(v_vals)
        ratios_dbg: list[float] = []
        for i, (ratio, v_mean, s_mean) in enumerate(stats):
            ratios_dbg.append(ratio)
            absolute_ok = (
                ratio >= thr and v_mean >= v_min and s_mean >= 40.0
            )
            # 相对差：仅辅助弱绝对信号；三槽都满时绝对达标即可
            relative_ok = v_mean >= (v_floor + 25.0)
            if absolute_ok:
                # 强绝对信号直接 ready；边缘信号再看是否相对偏亮
                strong = ratio >= thr + 0.08 or v_mean >= v_min + 25.0
                ready = True if strong else relative_ok
            else:
                ready = False
            flags.append(ready)
            logger.debug(
                "NP slot{} ready={} ratio={:.2f} V={:.0f} S={:.0f} floor={:.0f}",
                i,
                ready,
                ratio,
                v_mean,
                s_mean,
                v_floor,
            )
        while len(flags) < 3:
            flags.append(False)
        flags = flags[:3]
        # 实机可查：每帧 DEBUG；ready 有变化时 INFO（含 ratios）
        prev = getattr(self, "_last_np_ready_flags", None)
        msg = "np_ready=[{}] ratios=[{}]".format(
            ",".join("T" if f else "F" for f in flags),
            ",".join(f"{r:.2f}" for r in ratios_dbg),
        )
        if prev is None or list(prev) != list(flags):
            logger.info(msg)
        else:
            logger.debug(msg)
        self._last_np_ready_flags = list(flags)
        return flags

    # 技能阶段底栏「宝具 xx%」文字 ROI（1920×1080，实机 2026-08 标定）
    DEFAULT_SKILL_NP_PCT_ROIS: list[tuple[int, int, int, int]] = [
        (314, 985, 120, 32),
        (807, 985, 110, 32),
        (1250, 988, 100, 30),
    ]
    # 技能阶段宝具条（金色填充）ROI — OCR 失败时的 fill 兜底
    DEFAULT_SKILL_NP_BAR_ROIS: list[tuple[int, int, int, int]] = [
        (224, 1016, 200, 10),
        (650, 1016, 200, 10),
        (1120, 1016, 200, 10),
    ]

    @staticmethod
    def _parse_np_percent_text(text: str) -> float | None:
        """从 OCR 文本解析 NP 百分比（0–300）。"""
        import re

        if not text:
            return None
        raw = re.sub(r"[^0-9]", "", str(text))
        if not raw:
            return None
        try:
            n = int(raw)
        except ValueError:
            return None
        if 0 <= n <= 300:
            return float(n)
        # 常见粘连：1662→166，1002→100，1262→126
        if 1000 <= n <= 3009:
            return float(n // 10)
        if n > 300 and n // 10 <= 300:
            return float(n // 10)
        return None

    def detect_skill_phase_np_gauges(
        self, image: np.ndarray | None = None
    ) -> list[float]:
        """技能阶段读取前排 3 槽 NP 百分比（OCR 优先，金色条 fill 兜底）。

        Returns:
            长度 3 的 gauge 列表（0–300）；读不到为 0.0（不表示确定为 0，
            调用方应用 ready 掩码区分）。
        """
        gauges, _ready = self.detect_skill_phase_np(image)
        return gauges

    def detect_skill_phase_np(
        self, image: np.ndarray | None = None
    ) -> tuple[list[float], list[bool]]:
        """技能阶段 NP：返回 (gauges[3], ready_ge_100[3])。

        - OCR 解析「宝具 xx%」
        - 金色条列填充率 ≥ 阈值 → 视为 ≥100
        """
        if image is None:
            image = self.screenshot()
        if image is None or getattr(image, "size", 0) == 0:
            return [0.0, 0.0, 0.0], [False, False, False]

        nav = self._skill_nav_cfg()
        pct_rois = list(self.DEFAULT_SKILL_NP_PCT_ROIS)
        bar_rois = list(self.DEFAULT_SKILL_NP_BAR_ROIS)
        custom_pct = nav.get("skill_phase_np_pct_rois")
        custom_bar = nav.get("skill_phase_np_bar_rois")
        if isinstance(custom_pct, list) and custom_pct:
            pct_rois = [
                (int(r[0]), int(r[1]), int(r[2]), int(r[3]))
                for r in custom_pct
                if len(r) >= 4
            ]
        if isinstance(custom_bar, list) and custom_bar:
            bar_rois = [
                (int(r[0]), int(r[1]), int(r[2]), int(r[3]))
                for r in custom_bar
                if len(r) >= 4
            ]
        fill_thr = float(nav.get("skill_phase_np_bar_fill_thr", 0.72))

        gauges: list[float] = [0.0, 0.0, 0.0]
        ready: list[bool] = [False, False, False]
        hsv = cv2.cvtColor(image, cv2.COLOR_BGR2HSV)
        gold = cv2.inRange(hsv, (12, 90, 130), (40, 255, 255))

        ocr_fn = None
        try:
            import pytesseract  # type: ignore

            ocr_fn = pytesseract.image_to_string
        except Exception:  # noqa: BLE001
            ocr_fn = None

        # 每槽主 ROI + 小幅平移，抗分辨率/布局抖动
        pct_offsets = ((0, 0), (8, 0), (-8, 0), (0, 3), (12, 2))

        for i in range(3):
            gauge: float | None = None
            candidates: list[float] = []
            if i < len(pct_rois) and ocr_fn is not None:
                base = pct_rois[i]
                for dx, dy in pct_offsets:
                    roi = (base[0] + dx, base[1] + dy, base[2], base[3])
                    x, y, w, h = self.design_roi_on_image(roi, image)
                    x0, y0 = max(0, x), max(0, y)
                    x1 = min(image.shape[1], x + w)
                    y1 = min(image.shape[0], y + h)
                    patch = image[y0:y1, x0:x1]
                    if not patch.size:
                        continue
                    gray = cv2.cvtColor(patch, cv2.COLOR_BGR2GRAY)
                    up = cv2.resize(
                        gray, None, fx=3.0, fy=3.0, interpolation=cv2.INTER_CUBIC
                    )
                    for img in (up, 255 - up):
                        try:
                            txt = ocr_fn(
                                img,
                                config=(
                                    "--psm 7 -c "
                                    "tessedit_char_whitelist=0123456789%"
                                ),
                            )
                        except Exception:  # noqa: BLE001
                            continue
                        parsed = self._parse_np_percent_text(txt)
                        if parsed is not None:
                            candidates.append(parsed)
                if candidates:
                    # 优先 ≥100 的读数（满 NP 场景）；否则取众数/最大合理值
                    full = [c for c in candidates if c >= 100.0]
                    if full:
                        # 取出现最多的；并列取较大
                        best = max(set(full), key=lambda v: (full.count(v), v))
                        gauge = best
                    else:
                        gauge = max(candidates)

            fill = 0.0
            if i < len(bar_rois):
                x, y, w, h = self.design_roi_on_image(bar_rois[i], image)
                x0, y0 = max(0, x), max(0, y)
                x1 = min(image.shape[1], x + w)
                y1 = min(image.shape[0], y + h)
                band = gold[y0:y1, x0:x1]
                if band.size:
                    fill = float((band.max(axis=0) > 0).mean()) if band.ndim == 2 else 0.0

            if gauge is None and fill >= fill_thr:
                gauge = 100.0
            if gauge is None:
                gauge = 0.0
            # fill 高但 OCR 偏低/失败：抬到至少 100
            if fill >= fill_thr and gauge < 100.0:
                gauge = max(gauge, 100.0)

            gauges[i] = float(min(300.0, max(0.0, gauge)))
            ready[i] = gauges[i] >= 100.0 - 1e-6

        logger.info(
            "skill_phase NP gauges={} ready=[{}] fill_thr={:.2f}",
            [round(g) for g in gauges],
            ",".join("T" if r else "F" for r in ready),
            fill_thr,
        )
        return gauges, ready

    def click_np_slots(
        self,
        slots: Sequence[int],
        *,
        image: np.ndarray | None = None,
        max_nps: int = 3,
        source: str = "plan",
    ) -> int:
        """按槽位列表强制点击宝具（不依赖 HSV 就绪检测）。

        sim / policy 计划优先时使用；每槽占用一次出卡位。
        """
        _ = image  # 保留签名对称；点击走设计坐标
        clicked = 0
        seen: set[int] = set()
        for raw in slots:
            if clicked >= max_nps:
                break
            try:
                i = int(raw)
            except (TypeError, ValueError):
                continue
            if i in seen or i < 0 or i >= len(self.np_clicks):
                continue
            seen.add(i)
            x, y = self.np_clicks[i]
            self.click_xy(x, y)
            clicked += 1
            logger.info("出宝具 slot={} source={} @({},{})", i, source, x, y)
            time.sleep(0.35)
        return clicked

    def click_ready_nps(
        self,
        image: np.ndarray | None = None,
        max_nps: int = 3,
        *,
        force_slots: Sequence[int] | None = None,
    ) -> int:
        """点击就绪宝具槽，返回点击数（每宝具占用一次出卡位）。

        ``force_slots``：sim 计划强制点击的槽（无视 HSV 假阴性），优先执行；
        其余槽仍按视觉就绪补点（在 max_nps 配额内）。
        """
        if image is None:
            image = self.screenshot()
        clicked = 0
        used: set[int] = set()
        if force_slots:
            n_force = self.click_np_slots(
                force_slots, image=image, max_nps=max_nps, source="sim_plan"
            )
            clicked += n_force
            for raw in force_slots:
                try:
                    used.add(int(raw))
                except (TypeError, ValueError):
                    pass
            if clicked >= max_nps:
                return clicked

        ready = self.detect_np_slots_ready(image)
        for i, is_ready in enumerate(ready):
            if not is_ready or clicked >= max_nps or i in used:
                continue
            if i >= len(self.np_clicks):
                continue
            x, y = self.np_clicks[i]
            self.click_xy(x, y)
            clicked += 1
            used.add(i)
            logger.info("出宝具 slot={} source=vision @({},{})", i, x, y)
            time.sleep(0.35)
        return clicked

    # 前排 3 从者 × 3 技能（逻辑 1920×1080，技能阶段底部技能格）
    # 校准自战斗待命界面：技能图标在生命条上方一排，勿与指令卡 ROI 混淆
    DEFAULT_SKILL_POINTS: list[tuple[int, int]] = [
        # 2560x1440 实机截图归一化到 1920x1080 后的技能图标中心。
        # 三位从者的技能间距不是固定 110px，不能按槽位线性外推。
        # Y=885 略低于旧 869，减少点到站场立绘误开状态面板。
        # servant 0（左）
        (111, 885),
        (243, 885),
        (376, 885),
        # servant 1（中）
        (587, 885),
        (720, 885),
        (852, 885),
        # servant 2（右）
        (1064, 885),
        (1196, 885),
        (1328, 885),
    ]

    # 技能使用确认「决定」按钮中心（游戏开启技能确认时必点）
    DEFAULT_SKILL_CONFIRM: tuple[int, int] = (1275, 635)

    # 「请选择对象」弹窗内前排三立绘中心（非底部血条/头像区）
    # 实测：旧 (260/640/1020, 720) 落在对话框下方纯黑遮罩上
    DEFAULT_SKILL_TARGET_POINTS: list[tuple[int, int]] = [
        (500, 560),
        (960, 580),
        (1440, 580),
        (960, 480),  # 敌方中央兜底（无计划盲点时用）
    ]

    def _skill_nav_cfg(self) -> dict:
        return (self.settings.get("navigation") or {}) if self.settings else {}

    def _skill_points(self) -> list[tuple[int, int]]:
        pts = list(self.DEFAULT_SKILL_POINTS)
        custom = self._skill_nav_cfg().get("skill_points")
        if isinstance(custom, list) and custom:
            pts = [(int(p[0]), int(p[1])) for p in custom if len(p) >= 2]
        return pts

    def _skill_target_points(self) -> list[tuple[int, int]]:
        nav_cfg = self._skill_nav_cfg()
        custom = nav_cfg.get("skill_target_points")
        if isinstance(custom, list) and custom:
            return [(int(p[0]), int(p[1])) for p in custom if len(p) >= 2]
        return list(self.DEFAULT_SKILL_TARGET_POINTS)

    def _skill_confirm_point(self) -> tuple[int, int]:
        nav_cfg = self._skill_nav_cfg()
        custom = nav_cfg.get("skill_confirm_point")
        if isinstance(custom, (list, tuple)) and len(custom) >= 2:
            return (int(custom[0]), int(custom[1]))
        return self.DEFAULT_SKILL_CONFIRM

    def _click_ally_target(
        self,
        target_slot: int,
        *,
        target_pts: list[tuple[int, int]] | None = None,
        skill_offset: int = 0,
        reason: str = "",
    ) -> None:
        pts = target_pts if target_pts is not None else self._skill_target_points()
        slot = max(0, min(2, int(target_slot)))
        if slot >= len(pts):
            return
        tx, ty = pts[slot]
        self.click_xy(tx, ty, random_offset=skill_offset)
        logger.info(
            "技能对象 slot={} @({},{}) {}",
            slot,
            tx,
            ty,
            reason,
        )

    def _confirm_skill_and_select_target(
        self,
        target_slot: int | None,
        *,
        target_pts: list[tuple[int, int]] | None = None,
        expect_ally_target: bool = False,
    ) -> None:
        """技能图标后状态机：截图确认「决定」→ 截图确认选人 UI 再点立绘。

        门闩（防盲点战场立绘开状态详情）：
        1. 「决定」优先截图检出确认框再点；配置 skill_confirm 时短等重试，
           **禁止**无确认框连点后立刻盲点立绘。
        2. 点立绘前 **必须** ``detect_ally_target_select(shot)==True``；
           计划 target / ui_fallback 同样受此约束。
        3. 技能未弹出确认/选人（CD/空点/自身技能）→ 记录原因并 return。
        """
        from core.navigation.skill_ui import (
            detect_ally_target_select,
            detect_skill_confirm,
        )

        nav_cfg = self._skill_nav_cfg()
        confirm_enabled = bool(nav_cfg.get("skill_confirm", True))
        confirm_delay = float(nav_cfg.get("skill_confirm_delay", 0.45))
        target_delay = float(nav_cfg.get("skill_target_delay", 0.40))
        post_delay = float(nav_cfg.get("skill_post_delay", 1.2))
        skill_offset = int(nav_cfg.get("skill_random_offset", 0))
        ui_fallback = bool(nav_cfg.get("skill_ui_target_fallback", True))
        default_tgt = int(nav_cfg.get("skill_default_ally_slot", 0))
        default_tgt = max(0, min(2, default_tgt))
        max_target_retries = int(nav_cfg.get("skill_target_max_retries", 3))
        # 单技能选人阶段硬上限（秒），避免死等
        target_deadline = float(nav_cfg.get("skill_target_deadline_sec", 4.0))
        confirm_wait = float(nav_cfg.get("skill_confirm_wait_sec", 0.9))
        confirm_poll = float(nav_cfg.get("skill_confirm_poll_sec", 0.12))
        # 非预期选人时仅短探，避免每技能多等 4s
        target_probe = float(nav_cfg.get("skill_target_probe_sec", 0.55))

        pts = target_pts if target_pts is not None else self._skill_target_points()
        plan_slot: int | None = None
        if target_slot is not None and 0 <= int(target_slot) < 3:
            plan_slot = int(target_slot)

        saw_confirm = False
        saw_target_ui = False

        # --- 1) 「决定」：截图确认后再点（禁止盲点） ---
        if confirm_enabled:
            t_end = time.time() + max(0.05, confirm_wait)
            while time.time() < t_end:
                try:
                    shot = self.screenshot()
                except Exception as exc:  # noqa: BLE001
                    logger.debug("skill confirm shot failed: {}", exc)
                    break
                if detect_ally_target_select(shot):
                    saw_target_ui = True
                    logger.info("技能 UI：直接进入选人（无确认框）")
                    break
                if detect_skill_confirm(shot):
                    cx, cy = self._skill_confirm_point()
                    self.click_xy(cx, cy, random_offset=skill_offset)
                    logger.info("技能确认 决定(截图确认) @({},{})", cx, cy)
                    saw_confirm = True
                    time.sleep(confirm_delay)
                    try:
                        shot2 = self.screenshot()
                        if detect_skill_confirm(shot2):
                            self.click_xy(cx, cy, random_offset=skill_offset)
                            logger.info(
                                "技能确认 决定(二次,截图仍在) @({},{})", cx, cy
                            )
                            time.sleep(confirm_delay)
                        if detect_ally_target_select(shot2):
                            saw_target_ui = True
                    except Exception as exc:  # noqa: BLE001
                        logger.debug("skill confirm reshot failed: {}", exc)
                    break
                time.sleep(confirm_poll)
            if not saw_confirm and not saw_target_ui:
                logger.info(
                    "技能确认：未检出确认框/选人 UI（可能灰技能/无需确认），"
                    "不盲点决定"
                )

        # --- 2) 选人：仅当 detect_ally_target_select 才点立绘 ---
        expect_target = plan_slot is not None or expect_ally_target
        if not expect_target and not ui_fallback:
            if post_delay > 0:
                time.sleep(post_delay)
            return

        wait_budget = target_deadline if expect_target else min(target_probe, target_deadline)
        t0 = time.time()
        retries = 0
        clicked_portrait = False

        while retries < max_target_retries and (time.time() - t0) < wait_budget:
            try:
                shot = self.screenshot()
            except Exception as exc:  # noqa: BLE001
                logger.debug("skill target shot failed: {}", exc)
                break
            if not detect_ally_target_select(shot):
                # 尚无选人 UI：短等后继续；超时则绝不盲点立绘
                if (time.time() - t0) + 0.05 < wait_budget:
                    time.sleep(min(0.12, confirm_poll + 0.05))
                    continue
                break

            saw_target_ui = True
            # 优先计划槽 → 默认槽 → 0/1/2
            order: list[int] = []
            if plan_slot is not None:
                order.append(plan_slot)
            if expect_ally_target and default_tgt not in order:
                order.append(default_tgt)
            if ui_fallback:
                if default_tgt not in order:
                    order.append(default_tgt)
                for s in (0, 1, 2):
                    if s not in order:
                        order.append(s)
            if not order:
                logger.info("技能选人：有选人 UI 但无可用目标槽，停止")
                break
            pick = order[min(retries, len(order) - 1)]
            reason = "plan" if plan_slot is not None and pick == plan_slot and retries == 0 else (
                "index_default" if expect_ally_target and pick == default_tgt and retries == 0 else f"ui_fallback#{retries}"
            )
            self._click_ally_target(
                pick,
                target_pts=pts,
                skill_offset=skill_offset,
                reason=reason,
            )
            clicked_portrait = True
            time.sleep(target_delay)
            retries += 1
            # 点后复查：已离开选人则结束
            try:
                after = self.screenshot()
                if not detect_ally_target_select(after):
                    break
            except Exception:  # noqa: BLE001
                break

        if expect_target and not clicked_portrait:
            logger.info(
                "技能选人：期望目标但未检出选人 UI，跳过立绘 "
                "(plan_slot={} expect_ally={} saw_confirm={})",
                plan_slot,
                expect_ally_target,
                saw_confirm,
            )
        elif clicked_portrait:
            logger.info(
                "技能选人完成 clicks={} elapsed={:.2f}s",
                retries,
                time.time() - t0,
            )
        elif saw_target_ui and not clicked_portrait:
            logger.info("技能选人：检出 UI 但未点击（配置限制）")

        if post_delay > 0:
            time.sleep(post_delay)

    def _skill_bar_locator(self):
        """懒创建 SkillBarLocator（槽位几何 + 可选图标 + 可用性）。"""
        if getattr(self, "_skill_locator", None) is not None:
            return self._skill_locator
        from core.battle.skill_vision import SkillBarLocator

        nav = self._skill_nav_cfg()
        self._skill_locator = SkillBarLocator(
            skill_points=self._skill_points(),
            use_anchor=bool(nav.get("skill_anchor_locate", True)),
            icon_match_threshold=float(nav.get("skill_icon_match_threshold", 0.52)),
            # 默认关：战斗 UI ≠ Atlas 图标；主路径是锚点偏移
            use_icon_match=bool(nav.get("skill_icon_match", False)),
            refine_geometry=bool(nav.get("skill_geometry_refine", True)),
            apply_anchor_y_shift=bool(nav.get("skill_anchor_y_shift", False)),
            min_sat=float(nav.get("skill_usable_min_sat", 55)),
            min_val=float(nav.get("skill_usable_min_val", 90)),
        )
        return self._skill_locator

    def use_frontline_skills(
        self,
        image: np.ndarray | None = None,
        max_skills: int = 9,
        *,
        force: bool = False,
        plan: list | None = None,
        frontline_collections: list | None = None,
        skip_unusable: bool | None = None,
    ) -> int:
        """点击前排技能。

        Args:
            force: True 时跳过「指令卡色」守卫（技能阶段技能图标 HSV 易假阳性）。
            plan: 可选 ``SkillPlanItem`` 或 ``(servant_slot, skill_index[, target_slot])``
                列表；提供时只点计划内技能（含效果启发式/脚本）。
            frontline_collections: 前排 0..2 的 collectionNo，用于槽内图标匹配
                （同图标跨从者时靠 **slot ROI** 区分，不靠图标唯一性）。
            skip_unusable: 跳过视觉判为冷却/空槽的技能；默认读配置。
        返回点击次数。指令卡已展开时（force=False）不点技能。

        每个技能流程：定位(槽位+精修/图标) → 可用性 → 点击 → 决定确认 → 选人。
        技能点击默认关闭随机抖动（``skill_random_offset``，默认 0）。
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

        nav_cfg = self._skill_nav_cfg()
        pts = self._skill_points()
        target_pts = self._skill_target_points()
        skill_offset = int(nav_cfg.get("skill_random_offset", 0))
        click_delay = float(nav_cfg.get("skill_click_delay", 0.45))
        use_vision = bool(nav_cfg.get("skill_vision_locate", True))
        if skip_unusable is None:
            skip_unusable = bool(nav_cfg.get("skill_skip_unusable", True))

        cols: list | None = frontline_collections
        locator = self._skill_bar_locator() if use_vision else None
        # 整轮技能只检测一次底栏锚点
        if locator is not None:
            try:
                locator.refresh_layout(image)
            except Exception as exc:  # noqa: BLE001
                logger.debug("skill layout refresh failed: {}", exc)

        def _resolve_xy(slot: int, si: int) -> tuple[int, int, str, bool, float]:
            """返回 (x, y, method, usable, conf)。"""
            idx = slot * 3 + si
            fx, fy = pts[idx] if 0 <= idx < len(pts) else (0, 0)
            if locator is None:
                return fx, fy, "fixed", True, 0.0
            col = None
            if cols is not None and 0 <= slot < len(cols) and cols[slot] is not None:
                try:
                    col = int(cols[slot])
                except (TypeError, ValueError):
                    col = None
            hit = locator.locate(
                image, slot, si, collection=col, check_usable=True, refresh=False
            )
            return hit.x, hit.y, hit.method, hit.usable, hit.conf

        # 有计划：只点指定技能
        if plan is not None:
            clicked = 0
            for item in plan:
                if clicked >= max_skills:
                    break
                if hasattr(item, "servant_slot"):
                    slot = int(item.servant_slot)
                    si = int(item.skill_index)
                    tgt = getattr(item, "target_slot", None)
                    reason = getattr(item, "reason", "")
                    expect_ally = bool(getattr(item, "expect_ally_target", False))
                elif isinstance(item, (list, tuple)) and len(item) >= 2:
                    slot, si = int(item[0]), int(item[1])
                    tgt = int(item[2]) if len(item) >= 3 else None
                    reason = "tuple"
                    expect_ally = False
                else:
                    continue
                idx = slot * 3 + si
                if idx < 0 or idx >= len(pts):
                    continue
                x, y, method, usable, conf = _resolve_xy(slot, si)
                if skip_unusable and not usable:
                    logger.info(
                        "技能 plan 跳过(不可用) slot={} skill={} reason={} method={}",
                        slot,
                        si,
                        reason,
                        method,
                    )
                    continue
                self.click_xy(x, y, random_offset=skill_offset)
                clicked += 1
                logger.info(
                    "技能 plan slot={} skill={} reason={} target={} expect_ally={} "
                    "@({},{}) via={} conf={:.2f} usable={}",
                    slot,
                    si,
                    reason,
                    tgt,
                    expect_ally,
                    x,
                    y,
                    method,
                    conf,
                    usable,
                )
                time.sleep(click_delay)
                self._confirm_skill_and_select_target(
                    tgt,
                    target_pts=target_pts,
                    expect_ally_target=expect_ally,
                )
            logger.info("计划技能点击 {} 次 force={}", clicked, force)
            return clicked

        # 无计划：盲点前排技能（旧 all 模式）；确认 + 截图选人保底
        clicked = 0
        for i, (fx, fy) in enumerate(pts[: max(0, max_skills)]):
            slot, si = divmod(i, 3)
            x, y, method, usable, conf = _resolve_xy(slot, si)
            if skip_unusable and not usable:
                logger.info(
                    "技能 blind 跳过(不可用) index={} slot={} skill={} via={}",
                    i,
                    slot,
                    si,
                    method,
                )
                continue
            self.click_xy(x, y, random_offset=skill_offset)
            clicked += 1
            logger.info(
                "技能 blind index={} @({},{}) via={} conf={:.2f}",
                i,
                x,
                y,
                method,
                conf,
            )
            time.sleep(click_delay)
            self._confirm_skill_and_select_target(
                None, target_pts=target_pts, expect_ally_target=False
            )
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
        """出卡：优先执行 sim/policy 的宝具计划，再点下方指令卡。

        Args:
            prefer_np: 是否允许点击宝具（vision 就绪补点或 sim 计划强制）。
            policy: 可选 ``LiveBattlePolicy``；有 ``plan_attack`` 时完整保留 np_slots。
        返回点击总数（宝具 + 指令卡）。
        """
        if image is None:
            image = self.screenshot()

        total_clicked = 0
        remaining = max(0, min(3, int(count)))
        clicked_cmd: set[int] = set()

        colors = self.classify_card_colors_hsv(image)
        np_ready = None
        try:
            np_ready = self.detect_np_slots_ready(image)
        except Exception:  # noqa: BLE001
            np_ready = None

        # 完整出卡计划（sim np_slots + command_indices）；避免只拿指令卡丢宝具
        plan_np: list[int] = []
        plan_cmd: list[int] | None = None
        if policy is not None and hasattr(policy, "plan_attack"):
            try:
                attack = policy.plan_attack(
                    colors,
                    image=image,
                    card_rois=self.card_rois,
                    count=remaining,
                    np_ready=np_ready,
                    allow_np=prefer_np,
                )
                if attack is not None:
                    plan_np = [int(s) for s in (getattr(attack, "np_slots", None) or [])]
                    plan_cmd = list(getattr(attack, "command_indices", None) or [])
                    logger.info(
                        "play plan np={} cmd={} score={}",
                        plan_np,
                        plan_cmd,
                        getattr(attack, "score", 0.0),
                    )
            except Exception as exc:  # noqa: BLE001
                logger.warning("policy plan_attack failed: {}", exc)
                plan_np, plan_cmd = [], None

        # 1) 宝具：sim 计划强制点槽；prefer_np 时 vision 就绪可补点
        if remaining > 0 and (prefer_np or plan_np):
            force = plan_np if plan_np else None
            if force:
                # sim 要求出宝具：即使 HSV 假阴性也要点对应槽
                n_np = self.click_ready_nps(
                    image, max_nps=remaining, force_slots=force
                )
            elif prefer_np:
                n_np = self.click_ready_nps(image, max_nps=remaining)
            else:
                n_np = 0
            total_clicked += n_np
            remaining -= n_np
            if n_np:
                logger.info("本回合宝具 {} 张，剩余指令卡位 {}", n_np, remaining)

        if remaining <= 0:
            return total_clicked

        # 2) 指令卡：优先 plan 的 command_indices
        picks: list[int]
        if plan_cmd is not None:
            picks = list(plan_cmd)
        elif policy is not None and hasattr(policy, "select_card_indices"):
            try:
                picks = policy.select_card_indices(
                    colors,
                    image=image,
                    card_rois=self.card_rois,
                    count=remaining,
                    np_ready=np_ready,
                )
            except TypeError:
                # 旧签名无 np_ready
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

        # 去重 + 合法下标，避免重复/越界无效点
        clean: list[int] = []
        for idx in picks:
            try:
                i = int(idx)
            except (TypeError, ValueError):
                continue
            if i in clicked_cmd or i < 0 or i >= len(self.card_clicks):
                logger.warning("跳过无效/重复选牌 index={}", idx)
                continue
            clean.append(i)
            clicked_cmd.add(i)
            if len(clean) >= remaining:
                break

        if len(clean) < remaining:
            for i in range(min(5, len(self.card_clicks))):
                if i in clicked_cmd:
                    continue
                clean.append(i)
                clicked_cmd.add(i)
                if len(clean) >= remaining:
                    break
            if len(clean) > remaining:
                clean = clean[:remaining]
            logger.info("选牌不足，补齐为 {}", clean)

        for idx in clean:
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
            time.sleep(0.22)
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
