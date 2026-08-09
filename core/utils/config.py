"""配置加载工具 / Configuration loader.

从项目根目录下的 ``config/`` 读取 YAML 配置文件。
Load YAML configs from the project's ``config/`` directory.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import yaml

# ---------------------------------------------------------------------------
# 异常 / Exceptions
# ---------------------------------------------------------------------------


class ConfigError(Exception):
    """配置加载失败时抛出 / Raised when config load or parse fails."""


# ---------------------------------------------------------------------------
# 内部缓存 / Internal cache
# ---------------------------------------------------------------------------

_cache: dict[str, dict[str, Any]] = {}


# ---------------------------------------------------------------------------
# 路径解析 / Path resolution
# ---------------------------------------------------------------------------


def get_project_root() -> Path:
    """解析项目根目录（``core/`` 的父目录）。

    Resolve project root as the parent of the ``core/`` package directory.

    Returns:
        项目根目录的绝对路径 / Absolute path to the project root.
    """
    # core/utils/config.py -> core/utils -> core -> project root
    return Path(__file__).resolve().parent.parent.parent


def _config_dir() -> Path:
    """返回 ``config/`` 目录路径 / Return path to ``config/`` directory."""
    return get_project_root() / "config"


# ---------------------------------------------------------------------------
# YAML 加载 / YAML loading
# ---------------------------------------------------------------------------


def load_yaml(path: Path | str) -> dict[str, Any]:
    """加载单个 YAML 文件并返回字典。

    Load a single YAML file and return a dict.

    Args:
        path: YAML 文件路径 / Path to the YAML file.

    Returns:
        解析后的字典；空文件返回 ``{}``。
        Parsed dict; empty file yields ``{}``.

    Raises:
        ConfigError: 文件不存在或 YAML 解析失败。
    """
    file_path = Path(path)
    if not file_path.is_file():
        raise ConfigError(f"配置文件不存在 / Config file not found: {file_path}")

    try:
        with file_path.open("r", encoding="utf-8") as f:
            data = yaml.safe_load(f)
    except yaml.YAMLError as exc:
        raise ConfigError(
            f"YAML 解析失败 / YAML parse error in {file_path}: {exc}"
        ) from exc
    except OSError as exc:
        raise ConfigError(
            f"无法读取配置文件 / Failed to read config file {file_path}: {exc}"
        ) from exc

    if data is None:
        return {}
    if not isinstance(data, dict):
        raise ConfigError(
            f"配置根节点必须是映射 / Config root must be a mapping, "
            f"got {type(data).__name__}: {file_path}"
        )
    return data


def _load_named(
    name: str,
    filename: str,
    *,
    reload: bool = False,
) -> dict[str, Any]:
    """按缓存键加载 ``config/<filename>``。

    Load ``config/<filename>`` with optional in-memory cache.
    """
    if not reload and name in _cache:
        return _cache[name]

    path = _config_dir() / filename
    data = load_yaml(path)
    _cache[name] = data
    return data


# ---------------------------------------------------------------------------
# 公开 API / Public API
# ---------------------------------------------------------------------------


def load_settings(*, reload: bool = False) -> dict[str, Any]:
    """加载 ``config/settings.yaml``。

    Load ``config/settings.yaml``.

    Args:
        reload: 为 True 时强制重新读取文件，忽略缓存。
            If True, re-read from disk and refresh cache.

    Returns:
        设置字典 / Settings dict.

    Raises:
        ConfigError: 文件缺失或解析错误。
    """
    return _load_named("settings", "settings.yaml", reload=reload)


def load_card_priority(*, reload: bool = False) -> dict[str, Any]:
    """加载 ``config/card_priority.yaml``。

    Load ``config/card_priority.yaml``.

    Args:
        reload: 为 True 时强制重新读取文件，忽略缓存。
            If True, re-read from disk and refresh cache.

    Returns:
        卡牌优先级字典 / Card priority dict.

    Raises:
        ConfigError: 文件缺失或解析错误。
    """
    return _load_named("card_priority", "card_priority.yaml", reload=reload)


def load_thresholds(*, reload: bool = False) -> dict[str, Any]:
    """加载 ``config/thresholds.yaml``。

    Load ``config/thresholds.yaml``.

    Args:
        reload: 为 True 时强制重新读取文件，忽略缓存。
            If True, re-read from disk and refresh cache.

    Returns:
        阈值字典 / Thresholds dict.

    Raises:
        ConfigError: 文件缺失或解析错误。
    """
    return _load_named("thresholds", "thresholds.yaml", reload=reload)


def load_all_config(*, reload: bool = False) -> dict[str, dict[str, Any]]:
    """一次性加载全部配置。

    Load all known config files in one call.

    Args:
        reload: 为 True 时强制重新读取所有文件。
            If True, re-read all files from disk.

    Returns:
        含 ``settings``、``card_priority``、``thresholds`` 三个键的字典。
        Dict with keys: settings, card_priority, thresholds.

    Raises:
        ConfigError: 任一文件缺失或解析错误。
    """
    return {
        "settings": load_settings(reload=reload),
        "card_priority": load_card_priority(reload=reload),
        "thresholds": load_thresholds(reload=reload),
    }


def clear_config_cache() -> None:
    """清空配置缓存 / Clear the in-memory config cache."""
    _cache.clear()
