"""OpenCV 模板匹配封装 / OpenCV template matching wrapper."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.utils.logger import get_logger
from core.vision.types import MatchResult

log = get_logger("vision.matcher")

# 缺省匹配阈值（仅当 config 未给出时使用）
# Fallback match confidence when thresholds config omits a name
DEFAULT_MATCH_THRESHOLD: float = 0.80


def _not_found(name: str) -> MatchResult:
    """构造未命中结果 / Build a not-found MatchResult."""
    return MatchResult(
        name=name,
        confidence=0.0,
        location=(0, 0),
        size=(0, 0),
        found=False,
    )


def _to_gray(image: np.ndarray) -> np.ndarray:
    """转为灰度图以增强匹配鲁棒性 / Convert BGR/BGRA/gray to single-channel gray."""
    if image is None or image.size == 0:
        return image
    if image.ndim == 2:
        return image
    if image.ndim == 3 and image.shape[2] == 4:
        return cv2.cvtColor(image, cv2.COLOR_BGRA2GRAY)
    if image.ndim == 3 and image.shape[2] == 3:
        return cv2.cvtColor(image, cv2.COLOR_BGR2GRAY)
    # 未知通道布局：取第一通道 / Unknown layout — use first channel
    return image[:, :, 0] if image.ndim == 3 else image


def _crop_roi(
    image: np.ndarray,
    roi: tuple[int, int, int, int] | None,
) -> tuple[np.ndarray, int, int]:
    """按 ROI 裁剪图像，返回 (crop, offset_x, offset_y)。

    Crop *image* by ROI ``(x, y, w, h)``; return crop and top-left offset.
    """
    if roi is None:
        return image, 0, 0
    x, y, w, h = roi
    ih, iw = image.shape[:2]
    x0 = max(0, int(x))
    y0 = max(0, int(y))
    x1 = min(iw, x0 + max(0, int(w)))
    y1 = min(ih, y0 + max(0, int(h)))
    if x1 <= x0 or y1 <= y0:
        log.warning(
            "ROI 无效或越界 / Invalid or out-of-bounds ROI {} on image {}x{}",
            roi,
            iw,
            ih,
        )
        return image[0:0, 0:0], x0, y0
    return image[y0:y1, x0:x1], x0, y0


def _lookup_threshold(
    thresholds: dict[str, Any] | None,
    name: str,
    default: float = DEFAULT_MATCH_THRESHOLD,
) -> float:
    """从扁平或嵌套 thresholds 中查找模板阈值。

    Resolve threshold for *name* from a flat or nested thresholds dict.
    Supports ``name`` as ``"cards.buster"`` or bare ``"buster"`` with nested keys.
    """
    if not thresholds:
        return default

    # 直接扁平键 / Flat key
    if name in thresholds:
        val = thresholds[name]
        if isinstance(val, (int, float)):
            return float(val)

    # 点分路径 / Dotted path e.g. "cards.buster"
    if "." in name:
        node: Any = thresholds
        for part in name.split("."):
            if not isinstance(node, dict) or part not in node:
                break
            node = node[part]
        else:
            if isinstance(node, (int, float)):
                return float(node)

    # 在一级嵌套 dict 的 value 中按叶子名查找
    # Search leaf name inside one-level nested dicts
    leaf = name.rsplit(".", 1)[-1]
    for key, val in thresholds.items():
        if isinstance(val, dict) and leaf in val:
            leaf_val = val[leaf]
            if isinstance(leaf_val, (int, float)):
                return float(leaf_val)
        if key == leaf and isinstance(val, (int, float)):
            return float(val)

    return default


class TemplateMatcher:
    """基于 OpenCV 的模板匹配器 / OpenCV-based template matcher.

    模板以名称注册，路径相对于 ``templates_dir``。
    Templates are registered by name; paths are relative to ``templates_dir``.
    缺失模板不会导致崩溃：匹配时返回 ``found=False``。
    Missing templates do not crash — match returns ``found=False``.

    **约定：** 模板按 ``design_size``（默认 1920×1080）裁切；主路径截图
    也已归一化到 design，匹配时 scale≈1。若传入非 design 尺寸图（原图调试），
    会按 ``image_size / design_size`` 缩放模板作为兼容回退。
    """

    def __init__(
        self,
        templates_dir: Path | str,
        thresholds: dict[str, Any] | None = None,
        method: int = cv2.TM_CCOEFF_NORMED,
        design_size: tuple[int, int] = (1920, 1080),
    ) -> None:
        self.templates_dir = Path(templates_dir)
        self.thresholds: dict[str, Any] = dict(thresholds) if thresholds else {}
        self.method = method
        self.design_size: tuple[int, int] = (
            int(design_size[0]),
            int(design_size[1]),
        )
        # name -> BGR/gray ndarray (as loaded)
        self._templates: dict[str, np.ndarray] = {}
        # name -> relative path (for diagnostics)
        self._paths: dict[str, str] = {}
        # names known missing (avoid spam on every match)
        self._missing: set[str] = set()

    # ------------------------------------------------------------------
    # 加载 / Loading
    # ------------------------------------------------------------------

    def load_template(self, name: str, relative_path: str) -> None:
        """从 templates_dir 加载单张模板。

        Load one template image from ``templates_dir / relative_path``.

        文件不存在时记录警告并标记缺失，不抛异常。
        Missing file: log warning, mark missing, do not raise.
        """
        path = self.templates_dir / relative_path
        self._paths[name] = relative_path
        if not path.is_file():
            log.warning(
                "模板文件不存在 / Template file missing: {} ({})",
                name,
                path,
            )
            self._missing.add(name)
            self._templates.pop(name, None)
            return

        # IMREAD_UNCHANGED 保留 alpha；后续匹配统一转灰度
        # Keep alpha if present; matching converts to gray
        img = cv2.imread(str(path), cv2.IMREAD_UNCHANGED)
        if img is None:
            log.warning(
                "模板读取失败 / Failed to read template image: {} ({})",
                name,
                path,
            )
            self._missing.add(name)
            self._templates.pop(name, None)
            return

        self._templates[name] = img
        self._missing.discard(name)
        log.debug("已加载模板 / Loaded template: {} <- {}", name, path)

    def load_templates_from_map(self, mapping: dict[str, str]) -> None:
        """批量加载：name -> relative_path。

        Batch-load templates from ``name -> relative_path`` mapping.
        """
        for name, rel in mapping.items():
            self.load_template(name, rel)

    def has_template(self, name: str) -> bool:
        """模板是否已成功加载 / Whether template *name* is loaded."""
        return name in self._templates

    def list_templates(self) -> list[str]:
        """已加载模板名列表 / Names of successfully loaded templates."""
        return list(self._templates.keys())

    # ------------------------------------------------------------------
    # 匹配 / Matching
    # ------------------------------------------------------------------

    def match(
        self,
        image: np.ndarray,
        template_name: str,
        roi: tuple[int, int, int, int] | None = None,
        threshold: float | None = None,
    ) -> MatchResult:
        """在图像（可选 ROI）内匹配指定模板。

        Match *template_name* inside *image* (optionally cropped by *roi*).

        Args:
            image: BGR/gray 截图 / Screenshot array.
            template_name: 已注册模板名 / Registered template name.
            roi: 可选 ``(x, y, w, h)`` 搜索区域（图像坐标）。
            threshold: 覆盖默认阈值；None 时从 thresholds 配置解析。
                Override; None resolves from config thresholds.

        Returns:
            MatchResult；模板缺失或尺寸不合法时 ``found=False``。
        """
        if image is None or image.size == 0:
            return _not_found(template_name)

        if template_name not in self._templates:
            if template_name not in self._missing:
                log.warning(
                    "模板未加载 / Template not loaded: {}",
                    template_name,
                )
                self._missing.add(template_name)
            return _not_found(template_name)

        thr = (
            float(threshold)
            if threshold is not None
            else _lookup_threshold(self.thresholds, template_name)
        )

        # 主路径：image 已是 design 尺寸，ROI 也是设计/同图像素坐标。
        # 回退：非 design 原图时按比例缩放模板（模板假定按 design 裁切）。
        crop, off_x, off_y = _crop_roi(image, roi)
        if crop is None or crop.size == 0:
            return _not_found(template_name)

        tmpl = self._templates[template_name]
        gray_img = _to_gray(crop)
        gray_tmpl = _to_gray(tmpl)

        full_h, full_w = image.shape[:2]
        dw, dh = self.design_size
        scale = 1.0
        if dw > 0 and dh > 0 and full_w > 0 and full_h > 0:
            if (full_w, full_h) != (dw, dh):
                scale_x = float(full_w) / float(dw)
                scale_y = float(full_h) / float(dh)
                scale = (
                    (scale_x + scale_y) * 0.5
                    if abs(scale_x - scale_y) > 0.02
                    else scale_x
                )

        th0, tw0 = gray_tmpl.shape[:2]
        if abs(scale - 1.0) > 0.02 and th0 >= 1 and tw0 >= 1:
            nw = max(1, int(round(tw0 * scale)))
            nh = max(1, int(round(th0 * scale)))
            interp = cv2.INTER_AREA if scale < 1.0 else cv2.INTER_CUBIC
            gray_tmpl = cv2.resize(gray_tmpl, (nw, nh), interpolation=interp)

        th, tw = gray_tmpl.shape[:2]
        ih, iw = gray_img.shape[:2]
        if th > ih or tw > iw or th < 1 or tw < 1:
            log.debug(
                "模板大于搜索区域或尺寸非法 / Template larger than search region "
                "or invalid size: {} tmpl={}x{} region={}x{} scale={:.3f}",
                template_name,
                tw,
                th,
                iw,
                ih,
                scale,
            )
            return _not_found(template_name)

        try:
            result = cv2.matchTemplate(gray_img, gray_tmpl, self.method)
        except cv2.error as exc:
            log.warning(
                "matchTemplate 失败 / matchTemplate failed for {}: {}",
                template_name,
                exc,
            )
            return _not_found(template_name)

        min_val, max_val, min_loc, max_loc = cv2.minMaxLoc(result)

        # SQDIFF*：越小越好；归一化时用 1-min 作为 confidence
        # SQDIFF*: lower is better; for NORMED use 1-min as confidence
        if self.method in (cv2.TM_SQDIFF, cv2.TM_SQDIFF_NORMED):
            loc = min_loc
            if self.method == cv2.TM_SQDIFF_NORMED:
                confidence = 1.0 - float(min_val)
            else:
                # 非归一化 SQDIFF 无统一 0~1 刻度，返回 -min 仅供排序
                # Non-normalized SQDIFF has no 0~1 scale; -min for ranking only
                confidence = float(-min_val)
        else:
            confidence = float(max_val)
            loc = max_loc

        # 均匀区域等情况下 CCOEFF_NORMED 可能产生 NaN
        # Uniform regions can yield NaN with CCOEFF_NORMED
        if confidence != confidence:  # NaN check without numpy
            confidence = 0.0

        abs_x = int(loc[0] + off_x)
        abs_y = int(loc[1] + off_y)
        found = confidence >= thr

        return MatchResult(
            name=template_name,
            confidence=confidence,
            location=(abs_x, abs_y),
            size=(int(tw), int(th)),
            found=found,
        )

    def match_multi(
        self,
        image: np.ndarray,
        template_names: list[str],
        roi: tuple[int, int, int, int] | None = None,
    ) -> dict[str, MatchResult]:
        """对多个模板名逐一匹配 / Match each name; return name -> MatchResult."""
        return {
            name: self.match(image, name, roi=roi) for name in template_names
        }

    def best_match(
        self,
        image: np.ndarray,
        template_names: list[str],
        roi: tuple[int, int, int, int] | None = None,
    ) -> MatchResult:
        """在多个模板中返回置信度最高的结果（不论是否过阈值）。

        Return the highest-confidence match among *template_names*.
        ``found`` still reflects that candidate's own threshold.
        """
        if not template_names:
            return _not_found("")

        best: MatchResult | None = None
        for name in template_names:
            r = self.match(image, name, roi=roi)
            if best is None or r.confidence > best.confidence:
                best = r
        assert best is not None
        return best

    # ------------------------------------------------------------------
    # 调试 / Debug
    # ------------------------------------------------------------------

    def save_debug_match(
        self,
        image: np.ndarray,
        result: MatchResult,
        out_path: Path | str,
    ) -> None:
        """在图上绘制匹配矩形并保存 / Draw match rect and save image."""
        if image is None or image.size == 0:
            return
        out = Path(out_path)
        out.parent.mkdir(parents=True, exist_ok=True)

        canvas = image.copy()
        if canvas.ndim == 2:
            canvas = cv2.cvtColor(canvas, cv2.COLOR_GRAY2BGR)

        x, y = result.location
        w, h = result.size
        color = (0, 255, 0) if result.found else (0, 0, 255)
        if w > 0 and h > 0:
            cv2.rectangle(canvas, (x, y), (x + w, y + h), color, 2)
        label = f"{result.name}:{result.confidence:.3f}"
        cv2.putText(
            canvas,
            label,
            (x, max(0, y - 8)),
            cv2.FONT_HERSHEY_SIMPLEX,
            0.5,
            color,
            1,
            cv2.LINE_AA,
        )
        cv2.imwrite(str(out), canvas)
        log.debug("调试匹配图已保存 / Debug match image saved: {}", out)
