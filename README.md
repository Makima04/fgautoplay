# FGA (`fgo_autoplay`)

面向 **macOS + BlueStacks Air** 的国服 FGO 纯 Rust 原生自动化桌面工作台（`GPUI` + VideoToolbox 零拷贝 Metal Surface），内置 Scrcpy 高速画面流、macOS Vision 单遍 OCR 界面识别、物理优先前瞻战斗引擎、手打录制复盘与从者自动养成。

## 目录结构

```text
fgo_autoplay/
├── rust/                  # Rust Workspace 主工程（核心代码）
│   └── crates/
│       ├── fgo-device/    # ADB 与 Scrcpy (1080p VideoToolbox -> 1280×720 逻辑坐标)
│       ├── fgo-detect/    # 纯图形/像素检测（ATTACK、5 指令卡色条、Break 血条、敌方充能、Buff 图标）
│       ├── fgo-battle/    # 447 名国服从者技能库、离线物理模拟器 (sim_env)、前瞻搜索 (lookahead)
│       ├── fgo-scene/     # 显式 FSM、Vision OCR 界面分类、主线/迦勒底之门清本、自动养成、手打录制复盘
│       ├── fgo-dispatch/  # 本机网页兑换、PostgreSQL 订单队列、账号绑定与双实例调度
│       └── fgo-gpui/      # 原生桌面端（GPUI 零拷贝 Metal · 愚人节四格漫画风）
├── assets/cn/             # 国服视觉模板（指令卡、职阶、礼装、从者头像等）
├── data/                  # 离线数据与官方图标（quests、atlas、enhance_materials_cn.json、ui_icons/）
├── config/                # 本地账号运行配置（ui_settings / support / roster / story_progress / auto_raise 等）
├── tools/                 # macOS .app 打包脚本与 Atlas Academy 数据同步脚本
├── docs/                  # 架构设计文档 (docs/design/) 与变更 Spec 归档 (docs/specs/)
├── artifacts/             # 回归测试真机帧 (raw/)、手打录制样本 (recordings/) 与报告 (reports/)
├── logs/                  # 运行时日志 (latest.log) 与未知界面快照 (last_unknown.png)
└── dist/                  # 打包产物 (FGA.app)
```

## 快速开始

已配置实机账号和专用数据库时，在项目根目录运行 `./tools/run_dispatch_live.sh`，打开[实机管理后台](http://127.0.0.1:8732/admin)。启动后会自动领取排队订单并消耗自然 AP。订单结束后按 Ctrl+C 停止，兑换码与订单会保留。

网页周回委托可在项目根目录运行 `./tools/run_dispatch_demo.sh --pool`，使用两个模拟执行器验证不同账号并行、同账号排队。打开 [管理后台](http://127.0.0.1:8731/admin)，用终端打印的管理密钥登录，可按账号一次生成 1–100 张兑换码并查看订单。去掉 `--pool` 可演示单实例。演示依赖本机 PostgreSQL 工具，使用临时数据库，不操作游戏。详见[兑换、实机配置与异常恢复](rust/crates/fgo-dispatch/README.md)。

### 环境要求
- macOS 13+（依赖 Apple Vision 框架进行本地中文 OCR）
- Rust Toolchain（`rustup` / `cargo`）
- BlueStacks Air（16:9 分辨率如 1920×1080，默认 ADB 端口 `127.0.0.1:5555`，逻辑坐标统一映射为 `1280×720`）
- 可选高速视频流：`brew install scrcpy ffmpeg`

### 构建、测试与运行

```bash
cd rust

# 运行全量单测与真机帧回归测试
cargo test --workspace

# 启动桌面端
cargo run --release -p fgo-gpui
```

### 打包为 macOS 应用（`dist/FGA.app`）

```bash
./tools/build_macos_app.sh
```

生成的 `dist/FGA.app` 内置启动器会自动定位项目根目录，可直接双击或拖入 `/Applications` 运行。

## 数据同步工具（`tools/`）

仅在国服实装新从者、新主线/强化本或新礼装时按需运行（依赖 Python 3，缓存保存在 `tools/.cache/`）：

- `tools/gen_servant_db.py`：同步国服从者与技能数据
- `tools/gen_ce_db.py` / `tools/gen_mystic_code_db.py` / `tools/gen_enhance_db.py`：同步礼装、魔术礼装与强化素材表
- `tools/sync_quest_waves.py` / `tools/sync_ui_icons.py` / `tools/sync_buff_icons.py`：同步关卡配置与官方图标

## 文档导航

- [文档总览](docs/README.md)
- [AI 协作与工程规范](AGENTS.md)
- [Rust + egui 桌面架构](docs/design/rust-egui-architecture.md)
- [GUI 设计规范（Riyo Manga Edition）](docs/design/gui-design-system.md)
- [物理优先与自学习战斗策略](docs/design/self-learning-battle-policy.md)
