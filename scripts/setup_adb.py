#!/usr/bin/env python3
"""下载项目级 Android platform-tools（adb），无需系统全局安装。

Usage::

    python scripts/setup_adb.py
    python scripts/setup_adb.py --force   # 重新下载
    python scripts/setup_adb.py --check   # 仅检查路径
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[1]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="安装/检查项目级 adb (platform-tools)")
    parser.add_argument("--force", action="store_true", help="强制重新下载")
    parser.add_argument("--check", action="store_true", help="只检查，不下载")
    args = parser.parse_args(argv)

    from core.device.adb_bootstrap import (
        ensure_adb,
        find_adb,
        project_adb_binary,
        download_platform_tools,
        apply_adb_env,
    )

    if args.check:
        found = find_adb()
        if found is None:
            print(f"未找到 adb。期望路径: {project_adb_binary()}")
            return 1
        print(f"adb: {found}")
        return 0

    if args.force:
        adb = download_platform_tools(force=True)
        apply_adb_env(adb)
    else:
        adb = ensure_adb(download_if_missing=True)

    print(f"ADB_PATH={adb}")
    try:
        out = subprocess.check_output([str(adb), "version"], text=True, timeout=15)
        print(out.strip())
    except Exception as exc:  # noqa: BLE001
        print(f"warning: adb version 失败: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
