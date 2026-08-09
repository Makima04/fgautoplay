#!/usr/bin/env python3
"""FGO 自动化核心框架入口。

串联：配置加载 → 设备连接 → 视觉引擎 → 选卡评分 → 状态机主循环。

用法::

    python main.py              # 连接设备并运行状态机
    python main.py --dry-run    # 仅加载配置与模块，不连设备
    python main.py --max-ticks 100
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

# 保证以脚本方式运行时可导入 core
_ROOT = Path(__file__).resolve().parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="FGO 自动化核心框架（设备 + 视觉 + 状态机 + 选卡评分）",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="仅加载配置并构建模块，不连接模拟器、不进入主循环",
    )
    parser.add_argument(
        "--max-ticks",
        type=int,
        default=None,
        help="状态机最大 tick 次数（默认不限制，直到 ERROR 或中断）",
    )
    parser.add_argument(
        "--log-level",
        type=str,
        default=None,
        help="覆盖 settings.yaml 中的日志级别（DEBUG/INFO/WARNING）",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)

    from core.battle import build_card_selector
    from core.device import DeviceController
    from core.state_machine import StateContext, StateMachine
    from core.utils import load_all_config, setup_logger, get_logger
    from core.vision import VisionEngine

    try:
        configs = load_all_config(reload=True)
    except Exception as exc:
        print(f"[FATAL] 配置加载失败: {exc}", file=sys.stderr)
        return 1

    settings = configs["settings"]
    log_cfg = settings.get("logging") or {}
    level = args.log_level or log_cfg.get("level", "INFO")
    log_file = log_cfg.get("file")
    setup_logger(level=str(level), log_file=log_file)
    log = get_logger("main")

    log.info("FGO 核心框架启动 / starting (dry_run={})", args.dry_run)

    # --- 构建各层 ---
    device = DeviceController.from_settings(settings)
    vision = VisionEngine.from_config(
        settings=settings,
        thresholds=configs["thresholds"],
    )
    battle = build_card_selector(configs["card_priority"])

    if args.dry_run:
        log.info(
            "dry-run 完成：配置与模块已构建 "
            "(logic={}x{}, select_count={}, templates={})",
            *device.get_logic_size(),
            battle.scorer.select_count
            if hasattr(battle, "scorer")
            else 3,
            vision.templates_dir,
        )
        log.info(
            "提示：放入 assets/templates 下的模板图，校准 config 中 ROI 后运行 "
            "`python main.py` 连接模拟器。"
        )
        return 0

    ctx = StateContext(
        device=device,
        vision=vision,
        battle=battle,
        settings=settings,
        config=configs,
    )
    machine = StateMachine(ctx)

    try:
        machine.run(max_ticks=args.max_ticks)
    except KeyboardInterrupt:
        log.warning("用户中断 / interrupted by user")
        ctx.running = False
    except Exception as exc:
        log.exception("主循环异常退出 / main loop failed: {}", exc)
        return 1
    finally:
        try:
            device.disconnect()
        except Exception as exc:  # noqa: BLE001
            log.debug("disconnect: {}", exc)

    log.info(
        "结束 / finished (state={}, unknown_count={})",
        machine.current_state.value,
        ctx.unknown_count,
    )
    return 0 if machine.current_state.value != "error" else 2


if __name__ == "__main__":
    raise SystemExit(main())
