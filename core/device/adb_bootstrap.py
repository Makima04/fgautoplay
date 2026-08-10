"""项目级 ADB：优先使用仓库内 platform-tools，无需系统全局安装。

Project-local ADB bootstrap. Prefer ``tools/platform-tools/adb`` so users
do not need a system-wide Android SDK install.

Resolution order:
1. Env ``ADBUTILS_ADB_PATH`` / ``ADB`` if already set to an existing file
2. Project ``tools/platform-tools/adb`` (or ``adb.exe`` on Windows)
3. ``PATH`` 中的 ``adb``
4. Optional download of Google platform-tools into the project
"""

from __future__ import annotations

import os
import platform
import shutil
import stat
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path
from typing import Optional

# Google official platform-tools (latest)
_PLATFORM_TOOLS_URLS = {
    "darwin": "https://dl.google.com/android/repository/platform-tools-latest-darwin.zip",
    "linux": "https://dl.google.com/android/repository/platform-tools-latest-linux.zip",
    "windows": "https://dl.google.com/android/repository/platform-tools-latest-windows.zip",
}

_PROJECT_ROOT = Path(__file__).resolve().parents[2]
_DEFAULT_TOOLS_DIR = _PROJECT_ROOT / "tools" / "platform-tools"


def project_root() -> Path:
    return _PROJECT_ROOT


def project_adb_dir() -> Path:
    return _DEFAULT_TOOLS_DIR


def project_adb_binary() -> Path:
    name = "adb.exe" if os.name == "nt" else "adb"
    return _DEFAULT_TOOLS_DIR / name


def _is_executable_file(path: Path) -> bool:
    return path.is_file() and os.access(path, os.X_OK)


def find_adb(prefer_download: bool = False) -> Optional[Path]:
    """查找可用的 adb 可执行文件路径；找不到返回 None。

    Look up an adb binary. Does not download unless ``prefer_download`` is True
    (then only used by callers that already decided to ensure).
    """
    del prefer_download  # reserved for symmetry with ensure_adb

    for env_key in ("ADBUTILS_ADB_PATH", "ADB"):
        raw = os.environ.get(env_key)
        if raw:
            p = Path(raw).expanduser()
            if p.is_file():
                return p

    local = project_adb_binary()
    if local.is_file():
        return local

    which = shutil.which("adb")
    if which:
        return Path(which)

    return None


def apply_adb_env(adb: Path) -> Path:
    """把找到的 adb 注入环境，供 adbutils 与子进程使用。

    Set ``ADBUTILS_ADB_PATH`` / ``ADB`` and prepend adb's directory to ``PATH``.
    """
    adb = adb.resolve()
    os.environ["ADBUTILS_ADB_PATH"] = str(adb)
    os.environ["ADB"] = str(adb)
    bin_dir = str(adb.parent)
    path = os.environ.get("PATH", "")
    parts = path.split(os.pathsep) if path else []
    if bin_dir not in parts:
        os.environ["PATH"] = bin_dir + (os.pathsep + path if path else "")
    return adb


def _platform_key() -> str:
    system = platform.system().lower()
    if system == "darwin":
        return "darwin"
    if system.startswith("linux"):
        return "linux"
    if system.startswith("win"):
        return "windows"
    raise RuntimeError(f"不支持的操作系统 / unsupported OS: {system}")


def download_platform_tools(
    dest_dir: Path | None = None,
    *,
    force: bool = False,
) -> Path:
    """下载 Google platform-tools 到项目 ``tools/platform-tools``。

    Download and extract platform-tools. Returns path to the ``adb`` binary.
    """
    dest_dir = dest_dir or _DEFAULT_TOOLS_DIR
    adb = dest_dir / ("adb.exe" if os.name == "nt" else "adb")
    if adb.is_file() and not force:
        _ensure_executable(adb)
        return adb

    key = _platform_key()
    url = _PLATFORM_TOOLS_URLS[key]
    dest_dir.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="ptools_") as tmp:
        tmp_path = Path(tmp)
        zip_path = tmp_path / "platform-tools.zip"
        print(f"[adb] 下载 platform-tools: {url}", file=sys.stderr)
        urllib.request.urlretrieve(url, zip_path)

        extract_root = tmp_path / "extract"
        extract_root.mkdir()
        with zipfile.ZipFile(zip_path, "r") as zf:
            zf.extractall(extract_root)

        # zip 内顶层目录名为 platform-tools
        extracted = extract_root / "platform-tools"
        if not extracted.is_dir():
            # 兼容异常包结构
            candidates = [p for p in extract_root.iterdir() if p.is_dir()]
            if not candidates:
                raise RuntimeError("platform-tools zip 内容异常 / unexpected zip layout")
            extracted = candidates[0]

        if dest_dir.exists():
            shutil.rmtree(dest_dir)
        shutil.move(str(extracted), str(dest_dir))

    if not adb.is_file():
        raise RuntimeError(f"下载后未找到 adb: {adb}")
    _ensure_executable(adb)
    print(f"[adb] 已安装到 {adb}", file=sys.stderr)
    return adb


def _ensure_executable(path: Path) -> None:
    if os.name == "nt":
        return
    mode = path.stat().st_mode
    path.chmod(mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def ensure_adb(*, download_if_missing: bool = True) -> Path:
    """确保可用的项目/系统 adb，并写入环境变量。

    Ensure an adb binary is available and exported for adbutils.
    """
    found = find_adb()
    if found is not None:
        return apply_adb_env(found)

    if not download_if_missing:
        raise FileNotFoundError(
            "未找到 adb。请运行: python scripts/setup_adb.py\n"
            "No adb found. Run: python scripts/setup_adb.py"
        )

    adb = download_platform_tools()
    return apply_adb_env(adb)
