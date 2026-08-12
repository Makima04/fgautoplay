# 模板资源

模板标定分辨率 **1920×1080**（与 `logic_resolution` / design 一致）。
请用 **1920×1080 截图**（`screenshot()` 默认已归一化，或 `crop_template` 非 raw）裁剪后放入本目录。
模拟器实际是 1280 / 2560 等时，运行时会把截图压到 design 再匹配，无需为每种分辨率维护多套模板。

## 目录

| 路径 | 用途 |
|------|------|
| `ui/home_*.png` | 主页特征 |
| `ui/story_e5_*.png` | 目标副本（合众为一） |
| `ui/next_quest_label.png` | 主页「下一个」 |
| `ui/map_*.png` | 地图标题 / 下一个 / 节点 / 管理室 |
| `ui/quest_*.png` | 任务详情卡 |
| `states/home.png` | 主页状态 |
| `states/story_map.png` | 地图状态 |
| `cards/` | B/A/Q 徽标（CN「力击 / 技击 / 迅击」，自 1920 指令卡截图裁） |
| `servants/` | 从者头像（可选） |

缺失模板时框架不崩溃。参考全屏图见 `../screenshots/README.md`。

校准：

1. `python scripts/screenshot_once.py` → 临时图在 `assets/debug/`
2. 确认场景后拷到 `screenshots/<分类>/`
3. 裁剪小图到 `templates/ui/` 等
4. `config/thresholds.yaml` 调阈值
