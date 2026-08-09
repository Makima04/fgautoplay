"""状态机运行上下文 / Runtime context for the state machine.

聚合 device / vision / battle 与配置，提供截图+分析的统一入口。
Aggregates device, vision, battle and config; exposes capture_and_analyze.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any

from core.utils.logger import get_logger

logger = get_logger("state_machine.context")


@dataclass
class StateContext:
    """状态机共享上下文 / Shared FSM context.

    字段类型刻意使用 ``Any``，避免与尚未实现的 device/vision/battle 产生强依赖。
    Uses Any for external collaborators so this layer stays decoupled.
    """

    device: Any  # DeviceController — screenshot / click_logic
    vision: Any  # VisionEngine — analyze(image) -> VisionFrame
    battle: Any  # CardSelector — select_cards(cards) -> ordered cards
    settings: dict
    config: dict  # all configs (settings / card_priority / thresholds, …)
    last_frame: Any | None = None  # VisionFrame
    last_image: Any | None = None  # np.ndarray
    unknown_count: int = 0
    running: bool = True
    extra: dict = field(default_factory=dict)

    def capture_and_analyze(self) -> Any:
        """截图并通过视觉引擎分析，更新 ``last_image`` / ``last_frame``。

        Screenshot + ``vision.analyze``, update last_image / last_frame.

        Returns:
            视觉分析结果（``VisionFrame`` 或等价物）；若 vision 缺失则返回 ``None``。
            Vision analysis result, or None when vision is unavailable.

        Raises:
            RuntimeError: device 缺失或截图失败且无法恢复。
            RuntimeError if device is missing or screenshot fails irrecoverably.
        """
        if self.device is None:
            raise RuntimeError("StateContext.device 未设置 / device is not set")

        try:
            image = self.device.screenshot()
        except Exception as exc:
            logger.error("截图失败 / screenshot failed: {}", exc)
            raise

        self.last_image = image

        if self.vision is None:
            logger.warning(
                "vision 未设置，跳过分析 / vision not set, skip analyze"
            )
            self.last_frame = None
            return None

        try:
            frame = self.vision.analyze(image)
        except Exception as exc:
            logger.error("视觉分析失败 / vision.analyze failed: {}", exc)
            self.last_frame = None
            raise

        self.last_frame = frame
        return frame

    def get_setting(self, *keys: str, default: Any = None) -> Any:
        """按路径读取 settings，缺省返回 default。

        Read nested keys from ``settings`` (e.g. ``get_setting("loop", "tick_interval")``).
        """
        node: Any = self.settings
        for key in keys:
            if not isinstance(node, dict) or key not in node:
                return default
            node = node[key]
        return node

    def tick_interval(self) -> float:
        """主循环 tick 间隔（秒）/ Loop tick interval in seconds."""
        value = self.get_setting("loop", "tick_interval", default=0.5)
        try:
            return float(value)
        except (TypeError, ValueError):
            return 0.5

    def max_unknown_count(self) -> int:
        """连续 UNKNOWN 上限 / Max consecutive UNKNOWN before ERROR."""
        value = self.get_setting("loop", "max_unknown_count", default=20)
        try:
            return int(value)
        except (TypeError, ValueError):
            return 20
