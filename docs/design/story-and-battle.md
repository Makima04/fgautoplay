# 主线自动 + FGO-py 战斗内核

> 状态：已实现（Device / Detect / SceneLoop + 主线走路 + FGO-py 战斗内核），模板可信度按真机帧持续收敛。  
> 分支：`redesign`  
> 对照：`main`（`1ada7bc`）旧实现；[hgjazhgj/FGO-py](https://github.com/hgjazhgj/FGO-py)；[Fate-Grand-Automata/FGA](https://github.com/Fate-Grand-Automata/FGA)

## 1. 定位

战斗内核整段采用 FGO-py 的零配置启发式；外壳换成主线推进循环。

FGO-py 能打过绝大部分非高难（含主线战斗），但不会自己在地图上走。旧仓库已经证明：主线难在「界面分类 + 找下一节」，不在伤害模拟。

| 层 | 采用谁 | 做什么 | 明确不做什么 |
|---|---|---|---|
| Device | FGO-py | ADB 截图/点击，统一 **1280×720**，虚拟按键表 | 不抓包；P0 不改设备分辨率 |
| Detect | FGO-py | 模板 + alpha mask + 少量 OCR | 不把 Atlas 全量仿真当主路径 |
| SceneLoop | FGA 界面表 + 旧项目分类器 | 每帧分类界面，命中就执行 | 禁止各处私自 `is_xxx` 分叉点击 |
| StoryNav | 旧项目 + 改进 | 找「下一节」、跳剧情、过弹窗 | **不要**抄 FGO-py `reishift` 死坐标表（那是 Free 本） |
| Battle | FGO-py `Turn` | 识从者 / 技能语义 / 选卡打分 | 主线不做 3T DSL |
| Data | FGO-py `servantData` + Mooncell | 技能类型表 | 主线 MVP 不读编队详情、不跑离线 simulator |

一句话：FGO-py 负责「这一回合怎么打」，本项目负责「下一帧该点哪」。

## 2. 关键决策

| 决策 | 选择 | 理由 |
|---|---|---|
| 分辨率 | 逻辑坐标固定 1280×720 | FGO-py 全套 ROI/模板按此校准；模拟器锁 16:9 |
| 输入抽象 | 虚拟按键表（`KEYMAP`） | 策略层不碰像素；`'A'`=技能1，`' '`=ATTACK |
| 主循环 | 界面优先级表，不是巨型 if-else | FGA 已验证：弹窗/动画/断线都是另一种界面 |
| 状态分层 | `Screen`（无记忆）+ `Phase`（有记忆） | 旧项目已写对；UNKNOWN 只安全等待 |
| 找下一节 | Glow / NEW 视觉检测 | 主线节点不能维护死坐标 |
| 编队 | 游戏内组好，程序不改编队 | 锁人关与 FGO-py 一致 |
| 战败 | 撤退并停 | 主线不循环送；刷本以后可另配 |
| 模拟器 | 主线路径砍掉 | 旧 `LiveBattlePolicy` + Atlas sim 过重，不挡走路 |

## 3. 运行时结构

```
StoryRunner
  └─ SceneLoop.tick()          # 截一帧 → 分类 → 执行
        ├─ Device              # ADB，1280×720
        ├─ Detect              # 模板 / OCR
        ├─ ScreenClassifier    # 瞬时界面，无记忆
        ├─ StoryNavigator      # 有记忆：章节 / 卡关 / 刷新次数
        └─ BattlePolicy        # FGO-py Turn，只在 BATTLE_* 进入
```

### 3.1 两层状态

| 层 | 名字 | 有没有记忆 | 例子 |
|---|---|---|---|
| 界面 | `Screen` | 无 | `HOME` / `STORY_MAP` / `STORY` / `SUPPORT` / `FORMATION` / `BATTLE_SKILL` / `BATTLE_COMMAND` / `RESULT` / `AP_EMPTY` / `NETWORK` |
| 流程 | `Phase` | 有 | `boot` → `chapter_list` → `map` → `story` → `setup` → `battle` → `result` → `next_node` |

规则：

- 只允许界面驱动动作。
- `Phase` 只约束合法边（例如不在 `HOME` 时点地图节点）。
- `UNKNOWN` 只安全等待或点关闭，不准猜着点。
- 禁止仅凭 `Phase` 点固定位。

## 4. 界面表

主循环每 0.4–0.5s 截一帧，**按优先级第一个命中的执行，其余不看**。

| 优先级 | Screen | 判定 | 动作 | 卡住 |
|---|---|---|---|---|
| 0 | `NETWORK` | 断线模板 | 点重连 | Guardian 线程也可兜底 |
| 1 | `AP_EMPTY` | 苹果窗 | 按配置吃苹果 / 停 | 没苹果 → 停 |
| 2 | `DIALOG` | 关闭、确认、公告、从者上限；实测只有 `confirm_yes` 可靠 | 点关闭 / 确认 | 连点 3 次仍在 → `stuck++` |
| 3 | `STORY` | Skip 钮 / 对话框底栏 | 优先 Skip，否则点屏幕下半 | 8 tick 不变 → 换点位 |
| 4 | `MOVIE` | 黑屏 + 跳过 | 点 Skip | 超时点中央 |
| 5 | `BATTLE_SKILL` | ATTACK 钮 | `Turn.dispatchSkill` → 点 ATTACK | 识别失败则只平 A |
| 6 | `BATTLE_COMMAND` | 5 张指令卡（结构判定卡牌栅格；`arts`/`quick`/`buster` 模板从未在真机命中） | `Turn.selectCard` | 识别失败随机 3 张 |
| 7 | `BATTLE_ANIM` | 面间黑屏 / 死亡演出 | 点安全区加速 | — |
| 8 | `DEFEAT` | 战败 | 撤退；计一次失败 | 连败 N 次停（主线默认 1） |
| 9 | `RESULT` | 掉落 / 羁绊 / 御主经验 | 连点通过 | — |
| 10 | `FRIEND_REQUEST` | 申请窗 | 点拒绝 | — |
| 11 | `SUPPORT` | 助战列表 | 模板选助战；没有就第一个 | 锁助战则直接下一步 |
| 12 | `FORMATION` | 「开始任务」 | **不改编队**，直接开始 | 锁人关也一样 |
| 13 | `QUEST_DETAIL` | 关卡详情 | 点决定 | — |
| 14 | `STORY_MAP` | 章节地图 + NEXT 标记（`next_node` 模板只覆盖单一光晕相位，改走 glow/形状定位） | 点发光 / NEW 节点 | 找不到就小幅拖图再找 |
| 15 | `HOME` | 主界面 / 章节列表 | 点当前主线章节 | 不在视野内就滑列表 |
| 16 | `UNKNOWN` | 都不像 | 先等 4 帧；之后每 4 帧试一次**关闭类**按钮（`confirm_close`/`confirm_exit`，阈值放宽到 0.10） | 找不到按钮就只等；连续 20 次 → 截图停机 |

刷本以后挂同一张表，只改 `HOME` 的动作（点 Free 而不是主线横幅）。

**实测边界**（`tools/audit_templates.py` 跑 `artifacts/raw/` 的 14 张真机帧）：

- `fgo/detect/probes.py` 的 `UNVALIDATED` 列出**从未命中真机**的探针（`network` 无模板；`arts` / `quick` / `buster` / `defeated` 从未命中；`confirm_exit` / `confirm_close` 在自己的弹窗帧上失配）。
- `fgo/detect/screens.py` 的 `UNIMPLEMENTED` 列出**没有探针能产生**的界面：`NETWORK` / `MOVIE` / `BATTLE_ANIM` / `FRIEND_REQUEST`。
- `tests/test_template_audit.py` 把这两个声明与实测绑定：声明与测量不符、或某个界面仅靠未验证探针判定，测试即失败。

也就是说，界面表里**能真正触发的**是：`AP_EMPTY` / `DIALOG` / `STORY` / `BATTLE_SKILL` / `BATTLE_COMMAND`（结构判定）/ `DEFEAT`（未验证）/ `RESULT` / `SUPPORT` / `FORMATION` / `QUEST_DETAIL` / `STORY_MAP` / `HOME` / `UNKNOWN`。

## 5. 主线导航

FGO-py 的 `goto()` / `reishift` 是「我知道 quest 坐标，按表走」。主线节点样式随章变化，**不能走死坐标**。

| 步骤 | 做法 |
|---|---|
| 进章节 | 主界面点故事 / 当前主线横幅；列表里模板匹配章节名 |
| 找下一节 | 地图上找 **NEW / 发光圈 / 感叹号**，点它 |
| 拖图 | 找不到就按未探索方向拖 1～4 次再找 |
| 纯剧情节点 | 点开后没有编队/战斗，走 `STORY` |
| 战斗节点 | 详情 → 助战（可缺）→ 编队（不改）→ 战斗 |
| 打完 | `RESULT` → 可能再播剧情 → 回到地图 |
| 章节清完 | 地图无 NEW → 回列表找下一章，或停下来让用户确认 |

### 5.1 地图适配器

| 适配器 | 适用 | P0 |
|---|---|---|
| `GlowNodeMap` | 大部分特异点 / 主线 | 做 |
| `ListChapter` | 早期列表关 | 做 |
| `PanoramaMap` | 大地图（部分 LB） | 不做；Glow 失败才考虑地标 |
| `SpecialMap` | 密克特兰电梯、试炼召唤 | P3 以后 |

P0 只做 `GlowNodeMap + ListChapter`。LB7 / Ordeal Call 不进第一期。

### 5.2 Glow 检测（草案）

双通道，任一命中即可：

1. **模板**：`NEW` 角标、感叹号、关卡旗。
2. **HSV**：节点周围高亮环（高饱和、偏金/白）。

失败策略：拖图重试 → 仍失败则截图停机，不乱点地图中央。

## 6. 战斗（FGO-py `Turn`）

主线关普遍不是 3T：锁人、练度乱、半路接手都常见。用启发式，不用作业 DSL。

| 模块 | 行为 | 数据 |
|---|---|---|
| 识从者 | 职阶图标 + 立绘模板 → `servantId` | `servantImg` / 职阶图 |
| 技能语义 | `(类型, 目标模式)` | `servantData` |
| 放技能 | 充能看 NP；治疗看 HP；回避看敌 NP 条；其余能放就放 | Detect OCR + 模板 |
| 宝具 | 辅助优先；群体看残敌人数；单体看最高血 | 敌 HP OCR |
| 选卡 | 5P3 打分：色链 / Brave / 首卡 / 暴击 / 克制 / 封印 | FGO-py `selectCard` |
| 换人 / 御主 | P0 不用；P1 只在灭队或锁技能时考虑 | — |
| 锁人 / 无助战 | 场上是谁就打谁 | 界面表自然处理 |

### 6.1 技能类型（摘自 FGO-py）

| 类型 | 含义 | 决策 |
|---|---|---|
| 1 | 无脑自 buff | 能放就放 |
| 2 | 充能 | NP&lt;100 才放；可全体 / 单体 / 自己 |
| 3 | 宝具威力 | 有人 NP≥100 才放 |
| 4 / 5 / 6 | 攻 / 防 / 打星一类 | 直接放 |
| 7 | 治疗 | HP&lt;6600 才放 |
| 8 | 回避 / 无敌 | 敌人 NP 条满才放 |
| 9 | 紧急回避 | 敌 NP 满 **或** 自己 HP&lt;3300 |

### 6.2 主线战斗停止

| 条件 | 行为 |
|---|---|
| 战败 | 撤退并停（默认不重开） |
| 回合 &gt; 阈值（如 20） | 停，截图，当高难 |
| 识别从者全失败 | 退化为「能放的技能全放 + 颜色选卡」 |
| 特殊机制（无敌、多血条、强制目标） | P0 不处理，当高难停 |

### 6.3 和旧 `LiveBattlePolicy` 的关系

| 旧实现 | 本方案 |
|---|---|
| 全开技能 | FGO-py 技能类型决策 |
| 宝具光优先 + 启发式选卡 | FGO-py 排列打分 |
| 离线 Atlas simulator | 降级为可选实验，不挡主线 |
| 编队详情 OCR 出 YAML | 主线不需要 |

## 7. 模块拆分

```
fgo_autoplay/
├── docs/design/              # 本文件
├── device/                   # 截图、点击、滑动、1280 归一
├── detect/                   # isXxx / getXxx，ROI + 模板
├── scene/                    # 界面优先级表
├── story/                    # Phase、找下一节、拖图、章节进度
├── battle/                   # Turn + Battle（FGO-py 移植）
├── support/                  # 助战 PNG 模板
├── data/                     # 从者技能类型、职阶、材料图
└── assets/                   # 分服模板 cn/jp/...
```

| 模块 | 直接参考 |
|---|---|
| `device/` | FGO-py `fgoAndroid` + `KEYMAP` |
| `detect/` | FGO-py `fgoDetect` |
| `scene/` | FGA `AutoBattle.loop` |
| `scene/walk.py` | 旧 `StoryFlowController` |
| `battle/` | FGO-py `fgoKernel.Turn` |
| `support/` | FGO-py `friendImg` |
| `data/` | Mooncell / FGO-py metadata |

对外入口一个：`python -m fgo scene`。停在主界面或地图都能接着跑（半路接管）。

## 8. 分期

| 期 | 目标 | 验收 | 不做 |
|---|---|---|---|
| **P0 骨架** | Device + Detect 十二个界面 + SceneLoop | 卡在任意界面能识别，UNKNOWN 不乱点 | 战斗智能、拖图 |
| **P1 主线走路** | HOME → 章节 → 地图找 NEXT → Skip 剧情 → 详情 | 一节纯剧情能自动点完回到地图 | 战斗 |
| **P2 接上战斗** | 助战 / 编队 / FGO-py Turn / 结算 | 当前章连续过 3 个战斗节点 | 高难、换人 |
| **P3 稳** | 断线、苹果、战败停、卡死截图 | 挂 30 分钟不瞎点 | LB 特殊地图 |
| **P4 广** | 多章 Glow、列表章、简单 LB | 特异点 1～7 能推进 | 密克特兰 / 试炼召唤 |
| **P5 可选** | 每周任务、友情池、刷本复用同一 SceneLoop | 主线 / 刷本切 Policy | 完整战斗模拟器 |

P0–P2 的完成标准：从当前地图挂到下一节结算。

## 9. P0 最小 Detect 清单

先做这 12 个，SceneLoop 就能转：

1. 主界面
2. 章节列表 / 主线横幅
3. 故事地图
4. NEW / 发光节点
5. 剧情 Skip
6. 通用关闭 / 确认
7. 关卡详情
8. 助战
9. 编队「开始任务」
10. 战斗 ATTACK
11. 结算掉落
12. 断线 / 苹果

战斗智能第二期再挂。主线自动的成败首先看 3、4、5。

## 10. 对照

| 能力 | FGO-py | 旧 `main` | 本方案 |
|---|---|---|---|
| 智能战斗 | 有，零配置 | 雏形（全开技 + 启发式） | **用 FGO-py** |
| 半路接管战斗 | 有 | 有 | 有 |
| 主线找下一节 | 无 | 有（E5 模板 + 拖图） | 旧思路做成通用 Glow |
| 跳剧情 | 无 | 有 Skip | 放进界面表 |
| 地图死坐标 | Free 本 `reishift` | 少量固定点回退 | 只作 Glow 失败回退 |
| 编队 OCR / 模拟器 | 无 | 很重 | **主线砍掉** |
| 界面单一入口 | 一堆 `isXxx` | `ScreenClassifier` | 分类器 + Detect 探针 |
| 锁人关 | 「游戏里组好队」 | 不改队 | 同样不改队 |

旧仓库该留：**两层状态、界面优先级、地图找 NEXT、剧情 Skip。**  
该换：**战斗决策整段换成 FGO-py `Turn`，删掉主线路径上的编队详情 / 模拟器依赖。**

## 11. 风险

| 风险 | 原因 | 对策 |
|---|---|---|
| 地图找不到下一节 | 发光样式随章变 | Glow HSV + NEW 模板；失败拖图；再失败停 |
| 剧情点进选项支 | 少数关有选项 | P0 点默认第一项并打日志 |
| 锁人 / 弱队过不去 | 启发式不是高难 AI | 战败即停 |
| 模板随版本失效 | UI 微调 | 模板按服分目录；失败自动存图 |
| 和谐卡识别不到 | 立绘对不上 | 职阶还能认就继续；否则退化为平 A |
| 特殊地图 | 电梯、多层、试炼召唤 | P4 前排除，未知地图停 |

## 12. 安全边界

只截屏 + 模拟点击，不改包、不抓包、不改内存。与 FGO-py / FGA 相同。

使用本程序导致的账号风险由使用者自行承担。

## 13. 实现顺序（PR 粒度）

每个 PR 应可独立审查、可跑通对应验收。

| PR | 标题 | 内容 | 依赖 |
|---|---|---|---|
| 1 | Device + 1280 归一 | ADB 截图 / 点击 / 滑动 / KEYMAP | — |
| 2 | Detect 十二探针 | 模板目录、ROI、`isXxx` | 1 |
| 3 | SceneLoop 空转 | 界面表只分类 + 打日志，不点危险位 | 2 |
| 4 | 安全动作 | 关闭弹窗、Skip 剧情、UNKNOWN 等待 | 3 |
| 5 | 主线走路 | HOME → 地图 Glow → 详情 | 4 |
| 6 | 助战 + 编队开始 | 不改编队 | 5 |
| 7 | FGO-py Turn | 技能语义 + 选卡打分 | 2 |
| 8 | 接上战斗与结算 | Battle 挂进 SceneLoop；战败停 | 6, 7 |
| 9 | 稳 | 断线、苹果、卡死截图、stuck 阈值 | 8 |

## 14. 未决问题

实现前不必全部定死，但落地时要选：

1. **P0 目标服**：默认国服 CN，模板目录先只放一套。
2. **入口形态**：先 CLI（`python -m fgo scene`），不做 GUI。
3. **助战**：无模板时点列表第一个；有模板再筛。
4. **苹果**：P0 不吃，AP 空即停。

---

相关：

- 旧架构备忘：`main` 分支 `docs/architecture/overview.md`、`docs/NEXT_STEPS.md`
- FGO-py 内核：`FGO-py/fgoKernel.py`（`Turn` / `Battle` / `Main`）、`fgoDetect.py`、`fgoReishift.py`
- FGA 界面表：`scripts/.../entrypoints/AutoBattle.kt`
- 主线启发式 + 刷本 3T 网页编辑器（后期附加）：[`battle-policy-and-farm-editor.md`](battle-policy-and-farm-editor.md)
