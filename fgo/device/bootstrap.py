"""Find or install a local adb binary. System-wide SDK is optional."""

from __future__ import annotations

import os
import platform
import shutil
import stat
import tempfile
import urllib.request
import zipfile
from pathlib import Path

_PLATFORM_TOOLS_URLS = {
    "darwin": "https://dl.google.com/android/repository/platform-tools-latest-darwin.zip",
    "linux": "https://dl.google.com/android/repository/platform-tools-latest-linux.zip",
    "windows": "https://dl.google.com/android/repository/platform-tools-latest-windows.zip",
}

_REPO_ROOT = Path(__file__).resolve().parents[2]
_TOOLS_DIR = _REPO_ROOT / "tools" / "platform-tools"


def project_adb_binary() -> Path:
    name = "adb.exe" if os.name == "nt" else "adb"
    return _TOOLS_DIR / name


def find_adb() -> Path | None:
    for env_key in ("ADBUTILS_ADB_PATH", "ADB"):
        raw = os.environ.get(env_key)
        if raw:
            path = Path(raw).expanduser()
            if path.is_file():
                return path
    local = project_adb_binary()
    if local.is_file():
        return local
    which = shutil.which("adb")
    return Path(which) if which else None


def apply_adb_env(adb: Path) -> Path:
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
    raise RuntimeError(f"unsupported OS: {system}")


def _ensure_executable(path: Path) -> None:
    if os.name == "nt":
        return
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def download_platform_tools(*, force: bool = False) -> Path:
    adb = project_adb_binary()
    if adb.is_file() and not force:
        _ensure_executable(adb)
        return adb

    url = _PLATFORM_TOOLS_URLS[_platform_key()]
    _TOOLS_DIR.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ptools_") as tmp:
        tmp_path = Path(tmp)
        zip_path = tmp_path / "platform-tools.zip"
        urllib.request.urlretrieve(url, zip_path)
        extract_root = tmp_path / "extract"
        extract_root.mkdir()
        with zipfile.ZipFile(zip_path, "r") as zf:
            zf.extractall(extract_root)
        extracted = extract_root / "platform-tools"
        if not extracted.is_dir():
            dirs = [p for p in extract_root.iterdir() if p.is_dir()]
            if not dirs:
                raise RuntimeError("platform-tools zip has no directory")
            extracted = dirs[0]
        if _TOOLS_DIR.exists():
            shutil.rmtree(_TOOLS_DIR)
        shutil.move(str(extracted), str(_TOOLS_DIR))

    if not adb.is_file():
        raise RuntimeError(f"adb missing after download: {adb}")
    _ensure_executable(adb)
    return adb


def ensure_adb(*, download_if_missing: bool = True) -> Path:
    found = find_adb()
    if found is not None:
        return apply_adb_env(found)
    if not download_if_missing:
        raise FileNotFoundError(
            "adb not found. Install Android platform-tools or rerun with download."
        )
    return apply_adb_env(download_platform_tools())
