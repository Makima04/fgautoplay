# 项目结构（整理后）

```
fgo_autoplay/
├── main.py                 # 状态机入口
├── config/                 # YAML 配置
│   ├── settings.yaml       # 设备 / 分辨率 / ROI
│   ├── support.yaml        # 助战策略
│   ├── card_priority.yaml  # 选卡启发式权重
│   └── thresholds.yaml
├── core/
│   ├── device/             # ADB 控制
│   ├── vision/             # 模板匹配
│   ├── state_machine/      # 流程
│   ├── navigation/         # 主线导航动作
│   ├── support/            # 助战选择
│   ├── battle/             # 选卡 + formulas 数值 + 离线 simulator
│   ├── data/               # Atlas 数据客户端
│   └── utils/
├── data/                   # 拉取的游戏数据（可重建）
│   ├── constants/          # NiceConstant / 职阶相性
│   ├── quests/             # 关卡敌人摘要
│   └── servants/           # 从者面板与技能摘要
├── assets/
│   ├── templates/          # UI / 状态 / 从者模板
│   │   ├── servants/all/   # 全从者 Face（脚本拉取，gitignore 子目录）
│   │   └── third_party/    # FGO-py / FGA / Atlas 参考图
│   ├── screenshots/        # 校准用截图样例
│   └── debug/              # 运行时调试图（不入库）
├── scripts/                # CLI 工具
│   ├── setup_adb.py
│   ├── fetch_all_servant_icons.py
│   ├── fetch_combat_constants.py
│   ├── fetch_quest_enemies.py
│   ├── fetch_servant_stats.py
│   ├── fetch_servant_icons.py
│   ├── run_story.py / select_support_once.py / ...
├── docs/
│   ├── formulas/combat.md  # 伤害 / 暴击 / NP / 星
│   ├── simulator/          # 离线战斗模拟 MVP（README / mechanics / opensource）
│   └── architecture/
└── tools/platform-tools/   # 项目级 adb
```

## 数据流（战斗决策愿景）

```
关卡敌人(data/quests) + 从者面板(data/servants) + 公式(core/battle/formulas)
        ↓
   估伤 / 击杀判定 / 暴击与 NP 规划
        ↓
   与 scorer 启发式选卡 结合（后续）
```

当前主路径仍以 **视觉 + 状态机 + 启发式选卡** 为主；数值层已具备离线计算与数据拉取能力。
