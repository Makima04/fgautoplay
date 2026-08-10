# tools/

## platform-tools（项目级 ADB）

本目录下的 `platform-tools/` **不要提交到 git**（见根目录 `.gitignore`）。

首次使用：

```bash
python scripts/setup_adb.py
```

会把 Google 官方 Android platform-tools 下载到：

```text
tools/platform-tools/adb
```

之后运行 `main.py` / `scripts/screenshot_once.py` 时会自动优先使用该 adb，**无需**把 adb 安装到系统 PATH。
