"""视觉引擎门面 / Vision engine facade (state + cards pipeline)."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import cv2
import numpy as np

from core.utils.config import get_project_root
from core.utils.logger import get_logger
from core.vision.card_detector import CardDetector
from core.vision.matcher import DEFAULT_MATCH_THRESHOLD, TemplateMatcher
from core.vision.screen_classifier import ScreenClassifier, ScreenState
from core.vision.types import CommandCard, GameState, VisionFrame

log = get_logger("vision.engine")

# OpenCV matchTemplate 方法名 → 常量
# Map settings string to cv2 method constant
_MATCH_METHOD_MAP: dict[str, int] = {
    "TM_CCOEFF_NORMED": cv2.TM_CCOEFF_NORMED,
    "TM_CCORR_NORMED": cv2.TM_CCORR_NORMED,
    "TM_SQDIFF_NORMED": cv2.TM_SQDIFF_NORMED,
    "TM_CCOEFF": cv2.TM_CCOEFF,
    "TM_CCORR": cv2.TM_CCORR,
    "TM_SQDIFF": cv2.TM_SQDIFF,
}

DEFAULT_LOGIC_SIZE: tuple[int, int] = (1920, 1080)


def _resolve_match_method(settings: dict[str, Any]) -> int:
    vision = settings.get("vision") or {}
    name = vision.get("match_method", "TM_CCOEFF_NORMED")
    if isinstance(name, int):
        return name
    return _MATCH_METHOD_MAP.get(str(name), cv2.TM_CCOEFF_NORMED)


def _resolve_logic_size(settings: dict[str, Any]) -> tuple[int, int]:
    lr = settings.get("logic_resolution") or {}
    w = int(lr.get("width", DEFAULT_LOGIC_SIZE[0]))
    h = int(lr.get("height", DEFAULT_LOGIC_SIZE[1]))
    return (w, h)


def _resolve_assets_root(
    assets_root: Path | str | None,
    settings: dict[str, Any] | None = None,
) -> Path:
    if assets_root is not None:
        return Path(assets_root)
    # 默认：项目根 / assets
    return get_project_root() / "assets"


class VisionEngine:
    """视觉识别门面：状态 + 指令卡完整流水线。

    Facade over TemplateMatcher, StateDetector, and CardDetector.
    """

    def __init__(
        self,
        settings: dict[str, Any],
        thresholds: dict[str, Any],
        assets_root: Path | str | None = None,
    ) -> None:
        """
        Args:
            settings: ``config/settings.yaml`` 内容。
            thresholds: ``config/thresholds.yaml`` 内容。
            assets_root: 资源根目录（含 templates/）；默认项目 ``assets/``。
        """
        self.settings = settings or {}
        self.thresholds = thresholds or {}
        self.assets_root = _resolve_assets_root(assets_root, self.settings)
        self.templates_dir = self.assets_root / "templates"
        self.logic_size = _resolve_logic_size(self.settings)

        vision_cfg = self.settings.get("vision") or {}
        self._debug = bool(vision_cfg.get("debug", False))
        debug_dir = vision_cfg.get("debug_dir", "assets/debug")
        self.debug_dir = Path(debug_dir)
        if not self.debug_dir.is_absolute():
            self.debug_dir = get_project_root() / self.debug_dir

        method = _resolve_match_method(self.settings)
        self.matcher = TemplateMatcher(
            templates_dir=self.templates_dir,
            thresholds=self.thresholds,
            method=method,
            design_size=self.logic_size,
        )
        # 自动加载 templates/ 下所有图片为 name=dir.stem
        self._autoload_templates()

        self.screen_classifier = ScreenClassifier(
            matcher=self.matcher,
            templates_dir=self.templates_dir,
            logic_size=self.logic_size,
        )

        card_rois = self.settings.get("card_rois") or []
        card_clicks = self.settings.get("card_click_points")
        # CardDetector 接受完整 thresholds 或 cards 段
        self.card_detector = CardDetector(
            matcher=self.matcher,
            card_rois=card_rois,
            card_click_points=card_clicks,
            thresholds_cards=self.thresholds,
            logic_size=self.logic_size,
        )
        # 尝试加载 servants/ 下已有模板（目录可为空）
        self.card_detector.load_servant_templates()

        log.info(
            "VisionEngine 初始化完成 / ready (templates={}, loaded={}, logic={}x{}, debug={})",
            self.templates_dir,
            len(self.matcher.list_templates()),
            self.logic_size[0],
            self.logic_size[1],
            self._debug,
        )

    def _autoload_templates(self) -> None:
        """扫描 templates 子目录，注册 ``subdir.stem`` → ``subdir/file``。"""
        if not self.templates_dir.is_dir():
            return
        exts = {".png", ".jpg", ".jpeg", ".bmp", ".webp"}
        count = 0
        for path in sorted(self.templates_dir.rglob("*")):
            if not path.is_file() or path.suffix.lower() not in exts:
                continue
            rel = path.relative_to(self.templates_dir).as_posix()
            # servants/foo.png -> servants.foo ; ui/x.png -> ui.x
            parts = Path(rel).with_suffix("").parts
            name = ".".join(parts)
            self.matcher.load_template(name, rel)
            count += 1
        log.info("自动加载模板 / autoloaded {} templates", count)

    # ------------------------------------------------------------------
    # 工厂 / Factory
    # ------------------------------------------------------------------

    @classmethod
    def from_config(
        cls,
        settings: dict[str, Any] | None = None,
        thresholds: dict[str, Any] | None = None,
        assets_root: Path | str | None = None,
    ) -> VisionEngine:
        """从配置字典构建引擎；缺省时从磁盘加载 settings + thresholds。

        Build engine from config dicts. If omitted, load via
        ``load_settings`` / ``load_thresholds``.
        """
        if settings is None or thresholds is None:
            from core.utils.config import load_settings, load_thresholds

            if settings is None:
                settings = load_settings()
            if thresholds is None:
                thresholds = load_thresholds()
        return cls(
            settings=settings,
            thresholds=thresholds,
            assets_root=assets_root,
        )

    # ------------------------------------------------------------------
    # 公开 API / Public API
    # ------------------------------------------------------------------

    def set_debug(self, enabled: bool) -> None:
        """开关调试输出 / Enable or disable debug match image dumps."""
        self._debug = bool(enabled)

    def detect_state(self, image: np.ndarray) -> GameState:
        """仅检测界面状态 / Detect UI state only."""
        observation = self.screen_classifier.classify(image)
        return self._game_state_from_screen(observation.state)

    @staticmethod
    def _game_state_from_screen(state: ScreenState) -> GameState:
        """Project detailed screen observations onto the coarse public state."""
        if state in (ScreenState.BATTLE_COMMAND, ScreenState.BATTLE_SKILL):
            return GameState.BATTLE_COMMAND
        if state == ScreenState.RESULT:
            return GameState.RESULT
        if state == ScreenState.HOME:
            return GameState.HOME
        return GameState.UNKNOWN

    def detect_cards(self, image: np.ndarray) -> list[CommandCard]:
        """仅检测指令卡 / Detect command cards only."""
        return self.card_detector.detect(image)

    def normalize_image(self, image: np.ndarray) -> np.ndarray:
        """将任意尺寸截图归一化到逻辑分辨率（与设备层同一 scale_mode）。

        Normalize any frame to ``logic_size`` using configured scale_mode.
        """
        from core.utils.resolution import normalize_to_logic

        mode = "stretch"
        lr = self.settings.get("logic_resolution") or {}
        if isinstance(lr, dict):
            mode = str(lr.get("scale_mode", "stretch"))
        return normalize_to_logic(image, self.logic_size, mode)

    @staticmethod
    def _resolve_normalize_flag(
        settings: dict[str, Any], override: bool | None
    ) -> bool:
        """解析是否把输入图归一化到 design。

        默认 true；配置字符串 false/0/no/off 关闭；其余（含 auto）开启。
        """
        if override is not None:
            return bool(override)
        lr = settings.get("logic_resolution") or {}
        if not isinstance(lr, dict) or "normalize_screenshot" not in lr:
            return True
        v = lr.get("normalize_screenshot")
        if isinstance(v, str):
            return v.strip().lower() not in ("false", "0", "no", "off")
        return bool(v)

    def analyze(self, image: np.ndarray, *, normalize: bool | None = None) -> VisionFrame:
        """完整流水线：状态检测；若为战斗指令卡界面则同时检卡。

        Full pipeline: state detection; if BATTLE_COMMAND, also detect cards.
        默认保证输入为设计分辨率（与 DeviceController.screenshot 主路径一致）。
        已是 design 尺寸时跳过 resize。模板缺失时安全返回 UNKNOWN。
        """
        if image is None or getattr(image, "size", 0) == 0:
            return VisionFrame(
                state=GameState.UNKNOWN,
                state_confidence=0.0,
                cards=[],
                matches={},
                image_size=(0, 0),
            )

        do_norm = self._resolve_normalize_flag(self.settings, normalize)
        if do_norm:
            ih0, iw0 = image.shape[:2]
            if (int(iw0), int(ih0)) != self.logic_size:
                image = self.normalize_image(image)

        ih, iw = image.shape[:2]
        image_size = (iw, ih)

        observation = self.screen_classifier.classify(image)
        state = self._game_state_from_screen(observation.state)
        conf = observation.confidence
        matches: dict[str, Any] = {}
        cards: list[CommandCard] = []

        if observation.state == ScreenState.BATTLE_COMMAND:
            cards = self.card_detector.detect(image)

        if self._debug and matches:
            # 可选：把状态匹配可视化落到 debug 目录
            try:
                self.debug_dir.mkdir(parents=True, exist_ok=True)
                for name, result in matches.items():
                    if result.found:
                        safe = name.replace(".", "_").replace("/", "_")
                        out = self.debug_dir / f"state_{safe}.png"
                        self.matcher.save_debug_match(image, result, out)
            except OSError as exc:
                log.warning("调试图保存失败 / Failed to save debug image: {}", exc)

        return VisionFrame(
            state=state,
            state_confidence=conf,
            cards=cards,
            matches=matches,
            image_size=image_size,
        )


# 重新导出常量供测试 / Re-export fallback constant for tests
__all__ = [
    "VisionEngine",
    "DEFAULT_LOGIC_SIZE",
    "DEFAULT_MATCH_THRESHOLD",
]
