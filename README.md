# fgo_autoplay

当前版本：**v0.1.1**

`redesign` 是本仓库的当前分支：Device / Detect / SceneLoop 三层已落地，主线走路 + FGO-py 战斗内核可跑，单测在 `tests/`。

旧实现在 `main`（`1ada7bc`），只作对照保留。

## 方案

- [主线自动 + FGO-py 战斗内核](docs/design/story-and-battle.md)
- [纯 Rust + egui 原生桌面架构（含 scrcpy 高速流与助战闭环校验）](docs/design/rust-egui-architecture.md)

## Rust 原生桌面端（推荐）

在 `rust/` 目录下构建和运行：

```bash
cd rust
cargo test
cargo run --release -p fgo-gui
```

- **高速视频流（可选）**：勾选 scrcpy 高速流需本机安装 `brew install scrcpy ffmpeg`；兼容 scrcpy v2/v3/v5+（使用 `repeat-previous-frame-after:long=100000` 强制静态画面出帧），启动失败会自动输出服务端 `stderr` 并回退至 ADB 模式。
- **助战职阶选择**：点击配置职阶后会检测菱形下缘的青蓝色高亮边框，若过渡动画吞掉点击会自动补点（最多 3 次），避免停留在游戏默认高亮的职阶。

## Device

逻辑坐标固定 **1280×720**。模拟器保持 16:9（例如 1920×1080），不要改 `wm size`。

```bash
source .venv/bin/activate
pip install -r requirements.txt

python -m fgo device list
python -m fgo device info
python -m fgo device screenshot
python -m fgo device keys
python -m fgo device press ATTACK
```

多开时加 `--serial 127.0.0.1:16384`。验收：截图是 1280×720；`press ATTACK` 点到攻击钮。

## Detect

国服 CN 模板在 `fgo/assets/cn/`。对一张 1280×720 图跑 20 个探针（含 `chapter_next` / `next_node` 两个定位器），按界面表优先级给出 `screen`。

```bash
python -m fgo detect
python -m fgo detect artifacts/raw/03_map.png
```

验收：地图图应报 `STORY_MAP`，技能阶段报 `BATTLE_SKILL`。断线模板故意空着，`NETWORK` 恒为未命中。

### 模板可信度

`tools/audit_templates.py` 把每个探针跑过 `artifacts/raw/` 的 14 张真机帧，输出最佳正样本、最差负样本和边距：

```bash
python tools/audit_templates.py --md artifacts/reports/audit.md
```

`fgo/detect/probes.py` 的 `UNVALIDATED` 列出**从未在真机帧上命中过**的探针（`network` 无模板；`arts` / `quick` / `buster` / `defeated` 从未命中；`confirm_exit` / `confirm_close` 在自己的弹窗帧上失配）。它们留在探针表里等真机帧，但没有任何界面单独依赖它们；`tests/test_template_audit.py` 会在声明与实测不符时失败。

## SceneLoop

每 0.45s 截一帧。会点 **跳过**、确认窗的 **是**、主线「下一个」和关卡条；助战按配置职阶 + 脸 + 等级/技能筛选，编队先 SIFT 认出 6 槽队列再点 **开始任务**（不改编队）；战斗放技能后点 **ATTACK**、指令卡只在该队列里认立绘并点 3 张、结算连点；地图找不到节点时拖图，四次仍没有则 `map_lost` 停。助战刷完仍没有则按配置兜底：`support.json` 的 `fallback` 默认 `first`（点第一行），设 `stop` 才报 `support_lost` 停。不点苹果，不断线重连。认不出的界面（`UNKNOWN`）先等 4 帧，之后每 4 帧只试一次**关闭类**按钮，绝不点「是」；20 帧还认不出就截图停机。`--dry` / `--replay` 完全不点、不滑。

```bash
python -m fgo scene
python -m fgo scene --dry --ticks 20
python -m fgo scene --replay artifacts/raw
```

