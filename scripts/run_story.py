#!/usr/bin/env python3
"""运行主线推进：主页「下一个」→ 地图 → 出击 → 战斗 → 结算。

用法::

    python scripts/run_story.py
    python scripts/run_story.py --max-ticks 200
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="FGO 主线自动推进")
    parser.add_argument("--max-ticks", type=int, default=200)
    parser.add_argument("--log-level", type=str, default="INFO")
    args = parser.parse_args(argv)

    # 复用 main 入口逻辑
    from main import main as app_main

    return app_main(
        [
            "--max-ticks",
            str(args.max_ticks),
            "--log-level",
            args.log_level,
        ]
    )


if __name__ == "__main__":
    raise SystemExit(main())
