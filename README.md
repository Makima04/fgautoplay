# fgo_autoplay

`redesign` is an empty branch for a rewrite.

Previous implementation remains on `main` (`1ada7bc`). This branch starts from a clean tree.

## 方案

当前只落了设计和 Device / Detect / SceneLoop（安全动作 + 主线走路 + 战斗）层：

- [主线自动 + FGO-py 战斗内核](docs/design/story-and-battle.md)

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

国服 CN 模板在 `fgo/assets/cn/`。对一张 1280×720 图跑十二探针，按界面表优先级给出 `screen`。

```bash
python -m fgo detect
python -m fgo detect artifacts/raw/03_map.png
```

验收：地图图应报 `STORY_MAP`，技能阶段报 `BATTLE_SKILL`。断线模板故意空着，`NETWORK` 恒为未命中。

## SceneLoop

每 0.45s 截一帧。会点 **跳过**、确认窗的 **是**、主线「下一个」和关卡条；助战按配置职阶 + 脸 + 等级/技能筛选，编队先 SIFT 认出 6 槽队列再点 **开始任务**（不改编队）；战斗放技能后点 **ATTACK**、指令卡只在该队列里认立绘并点 3 张、结算连点；地图找不到节点时拖图，四次仍没有则 `map_lost` 停。助战刷完仍没有则按配置兜底：`support.json` 的 `fallback` 默认 `first`（点第一行），设 `stop` 才报 `support_lost` 停。不点苹果，不断线重连。认不出的界面（`UNKNOWN`）先等 4 帧，之后每 4 帧只试一次**关闭类**按钮，绝不点「是」；20 帧还认不出就截图停机。`--dry` / `--replay` 完全不点、不滑。

```bash
python -m fgo scene
python -m fgo scene --dry --ticks 20
python -m fgo scene --replay artifacts/raw
```

