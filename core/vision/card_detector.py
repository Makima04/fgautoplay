"""指令卡检测 / Command card color & NP detection in ROIs."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import numpy as np

from core.utils.geometry import Point, Rect, scale_rect
from core.utils.logger import get_logger
from core.vision.matcher import DEFAULT_MATCH_THRESHOLD, TemplateMatcher
from core.vision.types import CardColor, CommandCard

log = get_logger("vision.card")

# 指令卡颜色匹配缺省阈值 / Fallback color match threshold
DEFAULT_CARD_COLOR_THRESHOLD: float = 0.70
# 宝具指示缺省阈值 / Fallback NP indicator threshold
DEFAULT_NP_THRESHOLD: float = 0.75
# 从者匹配缺省阈值 / Fallback servant match threshold
DEFAULT_SERVANT_THRESHOLD: float = 0.65

# 标准颜色模板：logical name -> relative path
_COLOR_TEMPLATE_MAP: dict[str, str] = {
    "cards.buster": "cards/buster.png",
    "cards.arts": "cards/arts.png",
    "cards.quick": "cards/quick.png",
}

_COLOR_NAME_TO_ENUM: dict[str, CardColor] = {
    "cards.buster": CardColor.BUSTER,
    "cards.arts": CardColor.ARTS,
    "cards.quick": CardColor.QUICK,
    "buster": CardColor.BUSTER,
    "arts": CardColor.ARTS,
    "quick": CardColor.QUICK,
}

_NP_TEMPLATE_NAME = "cards.np_indicator"
_NP_TEMPLATE_PATH = "cards/np_indicator.png"

# 期望指令卡数量 / Expected number of command cards
NUM_COMMAND_CARDS: int = 5


class CardDetector:
    """五张指令卡 ROI 检测器 / Detector for 5 command-card ROIs.

    在逻辑分辨率 ROI 内做颜色（Buster/Arts/Quick）与可选宝具/从者匹配。
    Matches card color (and optional NP / servant) inside logic-space ROIs,
    scaling ROIs and click points when image size differs from logic size.
    模板缺失时颜色为 UNKNOWN，仍返回 5 张卡结构。
    Missing templates → color UNKNOWN; still returns 5 cards with ROIs.
    """

    def __init__(
        self,
        matcher: TemplateMatcher,
        card_rois: list[list[int]],
        card_click_points: list[list[int]] | None,
        thresholds_cards: dict[str, Any],
        logic_size: tuple[int, int] = (1920, 1080),
    ) -> None:
        """
        Args:
            matcher: 共享 TemplateMatcher。
            card_rois: 5 个逻辑坐标 ROI ``[x, y, w, h]``。
            card_click_points: 可选 5 个逻辑点击中心 ``[x, y]``；缺省用 ROI 中心。
            thresholds_cards: ``thresholds["cards"]`` 段（及可选 servants）。
                也可传入完整 thresholds，会读取其中 cards / servants。
            logic_size: 逻辑分辨率 ``(w, h)``。
        """
        self.matcher = matcher
        self.logic_size = (int(logic_size[0]), int(logic_size[1]))

        # 解析 ROI
        self._rois_logic: list[Rect] = []
        for i, raw in enumerate(card_rois or []):
            if len(raw) < 4:
                log.warning("card_rois[{}] 长度不足 4，跳过 / ROI too short: {}", i, raw)
                continue
            self._rois_logic.append(
                Rect(int(raw[0]), int(raw[1]), int(raw[2]), int(raw[3]))
            )
        while len(self._rois_logic) < NUM_COMMAND_CARDS:
            # 占位空 ROI，避免崩溃 / Placeholder empty ROI
            self._rois_logic.append(Rect(0, 0, 1, 1))
        self._rois_logic = self._rois_logic[:NUM_COMMAND_CARDS]

        # 点击点
        self._clicks_logic: list[Point] = []
        if card_click_points:
            for i, raw in enumerate(card_click_points):
                if len(raw) < 2:
                    self._clicks_logic.append(self._rois_logic[i].center())
                else:
                    self._clicks_logic.append(Point(int(raw[0]), int(raw[1])))
        while len(self._clicks_logic) < NUM_COMMAND_CARDS:
            idx = len(self._clicks_logic)
            self._clicks_logic.append(self._rois_logic[idx].center())
        self._clicks_logic = self._clicks_logic[:NUM_COMMAND_CARDS]

        # 阈值：允许传入 cards 子 dict 或完整 thresholds
        self._thr_cards: dict[str, Any] = {}
        self._thr_servants: dict[str, Any] = {}
        if thresholds_cards:
            if "cards" in thresholds_cards and isinstance(
                thresholds_cards["cards"], dict
            ):
                self._thr_cards = dict(thresholds_cards["cards"])
                if "servants" in thresholds_cards and isinstance(
                    thresholds_cards["servants"], dict
                ):
                    self._thr_servants = dict(thresholds_cards["servants"])
            else:
                self._thr_cards = dict(thresholds_cards)

        # 同步到 matcher 的嵌套结构，便于 _lookup_threshold
        merged = dict(self.matcher.thresholds)
        merged.setdefault("cards", {})
        if isinstance(merged["cards"], dict):
            merged["cards"] = {**merged["cards"], **self._thr_cards}
        if self._thr_servants:
            merged.setdefault("servants", {})
            if isinstance(merged["servants"], dict):
                merged["servants"] = {**merged["servants"], **self._thr_servants}
        self.matcher.thresholds = merged

        self._color_names: list[str] = list(_COLOR_TEMPLATE_MAP.keys())
        self._servant_names: list[str] = []
        self._np_name: str = _NP_TEMPLATE_NAME

        self.load_color_templates()

    # ------------------------------------------------------------------
    # 模板加载 / Template loading
    # ------------------------------------------------------------------

    def load_color_templates(self) -> None:
        """加载标准 Buster/Arts/Quick 与 NP 指示模板。

        Load standard color templates and NP indicator (paths may be missing).
        """
        self.matcher.load_templates_from_map(_COLOR_TEMPLATE_MAP)
        self.matcher.load_template(self._np_name, _NP_TEMPLATE_PATH)
        self._color_names = list(_COLOR_TEMPLATE_MAP.keys())

    def load_servant_templates(
        self,
        mapping: dict[str, str] | None = None,
        servants_dir: Path | str | None = None,
    ) -> None:
        """加载从者模板。

        Load servant templates either from explicit ``name -> rel_path`` map,
        or by scanning ``servants_dir`` (relative names ``servants/<file>``).
        """
        if mapping:
            self.matcher.load_templates_from_map(mapping)
            self._servant_names = list(mapping.keys())
            return

        if servants_dir is None:
            servants_dir = self.matcher.templates_dir / "servants"
        else:
            servants_dir = Path(servants_dir)

        if not servants_dir.is_dir():
            log.debug(
                "从者模板目录不存在 / Servants dir missing: {}",
                servants_dir,
            )
            self._servant_names = []
            return

        names: list[str] = []
        for path in sorted(servants_dir.iterdir()):
            if path.suffix.lower() not in {".png", ".jpg", ".jpeg", ".bmp", ".webp"}:
                continue
            # logical name: servants/<stem>
            rel = f"servants/{path.name}"
            name = f"servants.{path.stem}"
            self.matcher.load_template(name, rel)
            names.append(name)
        self._servant_names = names
        log.debug("已注册从者模板 / Registered servant templates: {}", len(names))

    def _color_threshold(self, leaf: str) -> float:
        if leaf in self._thr_cards and isinstance(
            self._thr_cards[leaf], (int, float)
        ):
            return float(self._thr_cards[leaf])
        return DEFAULT_CARD_COLOR_THRESHOLD

    def _np_threshold(self) -> float:
        if "np_indicator" in self._thr_cards and isinstance(
            self._thr_cards["np_indicator"], (int, float)
        ):
            return float(self._thr_cards["np_indicator"])
        return DEFAULT_NP_THRESHOLD

    def _servant_threshold(self, name: str) -> float:
        leaf = name.rsplit(".", 1)[-1]
        if leaf in self._thr_servants and isinstance(
            self._thr_servants[leaf], (int, float)
        ):
            return float(self._thr_servants[leaf])
        if "default" in self._thr_servants and isinstance(
            self._thr_servants["default"], (int, float)
        ):
            return float(self._thr_servants["default"])
        return DEFAULT_SERVANT_THRESHOLD

    # ------------------------------------------------------------------
    # 检测 / Detection
    # ------------------------------------------------------------------

    def detect(self, image: np.ndarray) -> list[CommandCard]:
        """检测五张指令卡。

        Detect five command cards. Always returns length-5 list.
        Scales ROIs/click points when image size != logic_size.
        """
        cards: list[CommandCard] = []
        if image is None or image.size == 0:
            for i in range(NUM_COMMAND_CARDS):
                cards.append(
                    CommandCard(
                        index=i,
                        color=CardColor.UNKNOWN,
                        color_confidence=0.0,
                    )
                )
            return cards

        ih, iw = image.shape[:2]
        image_size = (iw, ih)
        need_scale = image_size != self.logic_size

        for i in range(NUM_COMMAND_CARDS):
            roi_logic = self._rois_logic[i]
            click_logic = self._clicks_logic[i]

            # ROI 需映射到截图像素坐标做匹配；点击点保持逻辑坐标，
            # 供 DeviceController.click_logic 二次映射（避免双重缩放）。
            if need_scale:
                roi_img = scale_rect(roi_logic, self.logic_size, image_size)
            else:
                roi_img = roi_logic

            roi_tuple = (roi_img.x, roi_img.y, roi_img.w, roi_img.h)
            click_tuple = (click_logic.x, click_logic.y)

            color = CardColor.UNKNOWN
            color_conf = 0.0

            # 颜色：ROI 内对 buster/arts/quick 匹配；优先取过阈值的最高分
            # Match colors in ROI; prefer highest-confidence result that passes threshold
            best_found = None
            best_any = None
            for cname in self._color_names:
                leaf = cname.rsplit(".", 1)[-1]
                thr = self._color_threshold(leaf)
                r = self.matcher.match(
                    image, cname, roi=roi_tuple, threshold=thr
                )
                if best_any is None or r.confidence > best_any.confidence:
                    best_any = r
                if r.found and (
                    best_found is None or r.confidence > best_found.confidence
                ):
                    best_found = r

            if best_found is not None:
                color = _COLOR_NAME_TO_ENUM.get(
                    best_found.name, CardColor.UNKNOWN
                )
                color_conf = best_found.confidence
            elif best_any is not None:
                color = CardColor.UNKNOWN
                color_conf = best_any.confidence

            # 宝具指示 / NP indicator
            is_np = False
            np_r = self.matcher.match(
                image,
                self._np_name,
                roi=roi_tuple,
                threshold=self._np_threshold(),
            )
            if np_r.found:
                is_np = True

            # 从者（可选）/ Optional servant match
            servant_id: str | None = None
            servant_conf = 0.0
            if self._servant_names:
                for sname in self._servant_names:
                    thr = self._servant_threshold(sname)
                    sr = self.matcher.match(
                        image, sname, roi=roi_tuple, threshold=thr
                    )
                    if sr.found and sr.confidence > servant_conf:
                        servant_conf = sr.confidence
                        # servants.foo -> foo
                        servant_id = sname.rsplit(".", 1)[-1]

            cards.append(
                CommandCard(
                    index=i,
                    color=color,
                    color_confidence=color_conf,
                    is_np=is_np,
                    servant_id=servant_id,
                    servant_confidence=servant_conf,
                    crit_stars=0,
                    roi=roi_tuple,
                    click_point=click_tuple,
                )
            )

        return cards
