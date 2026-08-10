"""core.utils — 通用工具包 / Shared utilities for FGO automation.

导出配置、日志与几何相关的公开 API。
Re-exports public APIs for config, logging, and geometry.
"""

from core.utils.config import (
    ConfigError,
    clear_config_cache,
    get_project_root,
    load_all_config,
    load_card_priority,
    load_settings,
    load_thresholds,
    load_yaml,
)
from core.utils.geometry import (
    Point,
    Rect,
    add_random_offset,
    clamp_point,
    scale_point,
    scale_rect,
)
from core.utils.logger import get_logger, setup_logger
from core.utils.resolution import ResolutionMapper, normalize_to_logic

__all__ = [
    # config
    "ConfigError",
    "clear_config_cache",
    "get_project_root",
    "load_all_config",
    "load_card_priority",
    "load_settings",
    "load_thresholds",
    "load_yaml",
    # logger
    "get_logger",
    "setup_logger",
    # geometry
    "Point",
    "Rect",
    "add_random_offset",
    "clamp_point",
    "scale_point",
    "scale_rect",
    # resolution matching
    "ResolutionMapper",
    "normalize_to_logic",
]
