"""日志工具 / Logging helpers based on loguru.

提供统一的 loguru 初始化与获取接口，支持控制台与可选文件输出。
Provides a unified loguru setup API with console and optional file sinks.
"""

from __future__ import annotations

import sys
from typing import Any

from loguru import logger

# 默认日志格式：时间 | 级别 | 模块 | 消息
# Default format: time | level | module | message
_DEFAULT_FORMAT = (
    "<green>{time:YYYY-MM-DD HH:mm:ss.SSS}</green> | "
    "<level>{level: <8}</level> | "
    "<cyan>{extra[name]}</cyan> | "
    "<level>{message}</level>"
)

# 是否已经完成全局初始化，避免重复添加 sink
# Whether global setup has been applied (avoid duplicate sinks)
_configured: bool = False


def setup_logger(
    level: str = "INFO",
    log_file: str | None = None,
) -> None:
    """初始化全局 loguru 日志配置。

    Configure the global loguru logger (console + optional file).

    可重复调用：每次会移除已有 sink 并重新配置，便于运行时改级别。
    Safe to call multiple times: existing sinks are removed and re-added.

    Args:
        level: 日志级别，如 ``DEBUG`` / ``INFO`` / ``WARNING`` / ``ERROR``。
            Log level string (DEBUG, INFO, WARNING, ERROR, …).
        log_file: 可选日志文件路径；为 None 时仅输出到控制台。
            Optional file path; None means console only.
    """
    global _configured

    # 移除 loguru 默认 handler，避免重复输出
    # Remove default handlers to avoid duplicate lines
    logger.remove()

    # 控制台输出 / Console sink
    logger.add(
        sys.stderr,
        level=level.upper(),
        format=_DEFAULT_FORMAT,
        enqueue=True,
        colorize=True,
    )

    # 可选文件输出（按天轮转、保留 7 天）
    # Optional file sink with daily rotation, 7-day retention
    if log_file:
        logger.add(
            log_file,
            level=level.upper(),
            format=_DEFAULT_FORMAT,
            enqueue=True,
            encoding="utf-8",
            rotation="00:00",
            retention="7 days",
        )

    # 默认 extra 字段，避免未 bind 时 format 报错
    # Default extra so format works before any bind()
    logger.configure(extra={"name": "root"})
    _configured = True


def get_logger(name: str | None = None) -> Any:
    """获取 loguru logger 实例。

    Return a loguru logger, optionally bound with a module/name tag.

    若尚未调用 :func:`setup_logger`，会以默认 INFO 级别自动初始化。
    If :func:`setup_logger` has not been called, auto-init at INFO.

    Args:
        name: 模块或组件名，会写入日志的 ``name`` 字段。
            Module or component name written into the ``name`` field.
            为 None 时返回全局 logger（name=root）。
            None returns the global logger (name=root).

    Returns:
        loguru logger（已 bind name 时返回 bound logger）。
        A loguru logger (bound when name is given).
    """
    if not _configured:
        setup_logger()

    if name:
        return logger.bind(name=name)
    return logger
