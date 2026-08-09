# FGO Autoplay — 自动化核心框架

## 项目定位

本项目是面向 **Fate/Grand Order（FGO）** 的 **技术学习与研究用** 自动化核心框架，用于探索：

- Android 模拟器 / 真机的 ADB 控制
- 基于 OpenCV 的 UI 视觉识别
- 有限状态机驱动的流程编排
- 可配置的指令卡评分与选卡策略

**重要提醒：**

- 使用自动化工具通常 **违反游戏用户协议（ToS）**，可能导致账号封禁或其他处罚。
- 本仓库仅供本地学习、算法与工程实践参考，**请勿用于线上正式账号或商业用途**。
- 使用本项目产生的一切后果由使用者自行承担。

---

## 四个核心能力

| 能力 | 模块 | 说明 |
|------|------|------|
| **设备控制** | `core/device` | ADB 连接、截图、点击；逻辑分辨率到设备分辨率映射 |
| **视觉识别** | `core/vision` | 模板匹配、状态/UI/指令卡/从者 ROI 检测 |
| **状态机** | `core/state_machine` | 界面状态识别与主循环流转（主页、战斗、结算等） |
| **战斗决策** | `core/battle` | 指令卡评分、链加成、可配置优先级选卡 |

业务坐标统一基于 **逻辑分辨率 1920×1080**；设备层负责映射到实际截图尺寸。

---

## 目录结构

```
fgo_autoplay/
├── config/
│   ├── settings.yaml        # 设备、分辨率、ROI、循环与日志
│   ├── card_priority.yaml   # 指令卡评分权重与选卡策略
│   ├── thresholds.yaml      # 各模板匹配阈值
│   └── teams/               # 队伍配置（预留）
├── assets/
│   ├── templates/
│   │   ├── ui/              # UI 按钮等模板图
│   │   ├── states/          # 界面状态模板图
│   │   ├── cards/           # 指令卡颜色/宝具指示模板
│   │   └── servants/        # 从者头像模板
│   └── debug/               # 匹配可视化调试输出
├── core/
│   ├── device/              # ADB 与输入输出
│   ├── vision/              # 视觉识别
│   ├── state_machine/       # 状态机
│   ├── battle/              # 战斗与选卡
│   └── utils/               # 配置、日志等工具
├── scripts/                 # 辅助脚本（校准、录模板等）
├── main.py                  # 入口
├── requirements.txt
└── README.md
```

---

## 安装与运行

### 环境要求

- Python 3.10+
- ADB 可用（模拟器或真机已开启 USB 调试 / 网络 ADB）
- 推荐模拟器分辨率与逻辑分辨率一致或成比例（如 1920×1080）

### 安装依赖

```bash
cd /Users/makima/program/fgo_autoplay
python -m venv .venv
source .venv/bin/activate   # Windows: .venv\Scripts\activate
pip install -r requirements.txt
```

### 配置设备

编辑 `config/settings.yaml`：

- MuMu 等常见端口示例：`adb_host: "127.0.0.1"`，`adb_port: 16384`
- 雷电等：`adb_port: 5555`
- 或直接设置 `adb_serial`（优先于 host:port）

确保 `adb connect <host>:<port>` 可连上设备。

### 运行

```bash
# 仅验证配置与模块可加载（不连模拟器）
python main.py --dry-run

# 连接设备并运行状态机
python main.py

# 限制 tick 次数（调试）
python main.py --max-ticks 50 --log-level DEBUG
```

辅助脚本：

```bash
# 指令卡评分纯逻辑冒烟测试（无需模拟器）
python scripts/test_card_scoring.py

# 截一张图到 assets/debug（需 ADB）
python scripts/screenshot_once.py

# 对本地图或设备画面做一次状态/卡牌分析
python scripts/analyze_frame.py --image assets/debug/xxx.png
python scripts/analyze_frame.py --device
```

**使用前请准备模板图**：将截取的 UI 片段放入 `assets/templates/` 对应子目录（如 `states/`、`ui/`、`cards/`），并按实际分辨率校准 `config/settings.yaml` 中的 `card_rois` 与阈值。

---

## 配置说明

### `config/settings.yaml`

- **device**：ADB 地址、超时、截图重试
- **logic_resolution**：业务坐标基准（默认 1920×1080）
- **click**：点击随机偏移与点击后等待
- **card_rois / card_click_points**：五张指令卡检测区域与点击点（需按模拟器校准）
- **vision**：匹配方法、调试开关与 debug 目录
- **loop**：状态机 tick 间隔、连续 UNKNOWN 上限
- **logging**：日志级别与可选文件路径

### `config/card_priority.yaml`

- 颜色基础分（Buster / Arts / Quick）
- 宝具卡加成、从者优先级倍数
- Brave Chain / 色链 / 首卡加成
- 暴击星、职阶克制等可选加分
- 选卡数量与是否严格三张

业务代码应读取配置，**禁止写死魔法数字**。

### `config/thresholds.yaml`

各状态、UI、卡牌、从者模板的匹配阈值（0~1）。阈值越高越严格；可按模板质量与分辨率微调。

### 模板资源

将对应截取的模板 PNG 放入：

- `assets/templates/states/`
- `assets/templates/ui/`
- `assets/templates/cards/`
- `assets/templates/servants/`

调试可视化默认输出到 `assets/debug/`（`vision.debug: true` 时）。

---

## 开发阶段规划摘要

| 阶段 | 内容 |
|------|------|
| **P0 脚手架** | 目录、配置、依赖、入口（当前） |
| **P1 设备层** | ADB 连接、截图、点击、坐标映射 |
| **P2 视觉层** | 模板匹配、ROI 裁剪、状态/卡牌识别 |
| **P3 状态机** | 状态枚举、检测、主循环与错误处理 |
| **P4 战斗层** | 卡牌评分、选卡组合、技能钩子 |
| **P5 整合** | `main.py` 接线、配置热读、日志与 debug 完善 |
| **P6 校准** | ROI/阈值脚本、模板采集工具（`scripts/`） |

---

## 不包含的功能边界

本框架 **不包含** 或 **不计划内置** 以下能力：

- 协议破解、内存修改、网络抓包注入
- 云端多开调度、商业代肝
- 完整礼装 / 御主技能的复杂脚本 DSL（可后续扩展）
- 自动更新游戏客户端或绕过安全检测
- GUI 配置面板（优先 CLI + YAML）
- 跨游戏通用 bot 平台

核心目标是 **可维护、可配置、可调试** 的本地研究框架，而非黑盒“一键通关”产品。

---

## 许可证与免责

学习研究用途。作者不对账号安全、协议合规或任何损失负责。请遵守当地法律与游戏服务条款。
