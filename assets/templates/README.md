# 模板资源说明

逻辑分辨率默认 **1920×1080**。请从同分辨率（或等比）截图中裁剪模板。

## 建议文件名

| 路径 | 用途 |
|------|------|
| `states/battle_command.png` | 指令卡选择界面特征 |
| `states/result.png` 或 `states/battle_result.png` | 结算界面 |
| `states/home.png` 或 `states/home_menu.png` | 主界面 |
| `ui/attack_button.png` | Attack 按钮（可作战斗态备用） |
| `ui/next_button.png` | 结算下一步 |
| `ui/home_menu.png` | 主界面备用 |
| `cards/buster.png` | Buster 卡色特征 |
| `cards/arts.png` | Arts 卡色特征 |
| `cards/quick.png` | Quick 卡色特征 |
| `cards/np_indicator.png` | 宝具卡指示 |
| `servants/<id>.png` | 从者头像（归属判断，可选） |

缺失模板时框架不会崩溃，状态会落在 `UNKNOWN`，指令卡颜色为 `unknown`。

校准步骤建议：

1. `python scripts/screenshot_once.py` 截图
2. 用图像工具裁剪关键 UI 放入上表路径
3. 按实际画面调整 `config/settings.yaml` 的 `card_rois` / `card_click_points`
4. `python scripts/analyze_frame.py --image ...` 验证匹配置信度
5. 用 `config/thresholds.yaml` 微调阈值
