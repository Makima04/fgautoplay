# 一套 Runner、两套战斗哲学：主线启发式 + 刷本 3T 模板

| 字段 | 值 |
|---|---|
| 作者 | redesign 方案 |
| 日期 | 2026-08-16 |
| 状态 | Draft |
| 分支 | `redesign` |
| 产品优先级 | 主线通关 = P0；3T 刷本编辑器 = 后期附加 |
| 延伸 | [`docs/design/story-and-battle.md`](docs/design/story-and-battle.md)（不改写该文件；§6.1 / §6.2 勘误见本文 References） |

---

## Overview

本仓库已经有一条能走路、能打的主线热路径：`SceneLoop` 按界面优先级表分类，`BattleActor` 在 `BATTLE_SKILL` / `BATTLE_COMMAND` 里调用 `fgo/battle/turn.py` 的 FGO-py `Turn`（`begin_turn` → `skill_actions` → `select_cards`），策略层只说 KEYMAP，Detect 负责识卡 / NP / 技能就绪。主线关不是 3T，锁人、练度乱、半路接手都常见，必须继续「看场决策」，绝不能变成网页里点出来的指令表。

刷本 3T 是另一种产品：用户事先知道波次、技能顺序和宝具拍点，需要一份**可手改的结构化模板**，以及一个**不进 ADB 热循环的本地网页**来编辑它。两套决策哲学不能再像旧 `main` 的 `LiveBattlePolicy.skill_mode ∈ {off, all, script, auto}` + 可选 Atlas `use_sim_planner` 那样混在同一个默认开关里。本文给出的整合是：**一个 SceneLoop、一张界面表、两个显式入口、两套 BattlePolicy**。主线入口硬编码启发式 `Turn`；刷本入口显式加载一份已点名的模板。网页不存在、没开、没有脚本时，主线行为不变。

F0 刷本默认**打一场就停**（`stop=farm_done`），不偷偷周回。模板源文件是 **JSON**（stdlib，对齐现有 `SupportConfig`），不是 YAML，也不是 FGA 字符串汤。

---

## Background & Motivation

### 当前状态（`redesign`，以源码为准）

| 层 | 现状 | 关键符号 |
|---|---|---|
| Device | 逻辑 1280×720，`KEYMAP` 与 FGO-py 对齐 | `fgo/device/keymap.py` |
| Detect | 模板探针 + 战斗视觉（阶段 / HP / NP / 卡色 / 技能就绪） | `fgo/detect/detect.py`、`fgo/detect/battle.py` |
| SceneLoop | 0.45s 截一帧，按 `SCREEN_PRIORITY` 第一个命中执行 | `fgo/scene/loop.py` |
| 走路 | HOME 点主线「下一个」、地图 Glow、助战、编队不改人 | `fgo/scene/walk.py` |
| 战斗胶水 | `BattleActor` **直接持有** `Turn()` | `fgo/scene/battle.py` |
| 决策内核 | 已独立移植 `Turn.begin_turn` / `skill_actions` / `select_cards` | `fgo/battle/turn.py` |
| CLI | `python -m fgo device\|detect\|scene`，无 farm、无 policy 开关 | `fgo/cli.py` |

`SceneLoop.__init__` 在传入 `tap`/`swipe` 且未注入 `actor` 时无条件构造 `BattleActor(tap, swipe)`，而 `BattleActor` 默认 `turn if turn is not None else Turn()`。主线已经能半路接手战斗，这是 P0 正确行为。

`BattleActor.apply` 在 `tap is None` 时对 `BATTLE_SKILL` 直接 `return Act(intended, None)`（`fgo/scene/battle.py` 55–56 行），`stop_reason()` 在 `actor.apply` **之前**处理 `AP_EMPTY`/`DEFEAT`（`fgo/scene/loop.py` 97–106）。`python -m fgo scene --replay` 走 `honor_stop=False`（`fgo/cli.py` `_scene_replay`）。这些约束决定了停机通道必须进 Protocol，且检查必须发生在 `tap is None` 短接之前。

设计文档 `docs/design/story-and-battle.md` 已拍板：

- 主线不做 3T DSL；Battle = FGO-py `Turn`。
- 不把 Atlas 全量仿真拉回主线热路径。
- 刷本以后挂同一张界面表，只改 `HOME` 的动作。
- P5 才是「主线 / 刷本切 Policy」。

### 痛点

1. **旧 `main` 把四种战斗哲学揉进一个 `skill_mode`。** `core/battle/live_policy.py` 的 `plan_skills` 按 `off / all / script / auto` 分支，`auto` 还可以再进 Atlas `use_sim_planner`。默认 `auto`，编队 YAML 还能覆盖 `skill_mode`。结果是：主线走路时可能在读一份碰巧选中的 `skill_script`，或在 1920×1080 上跑效果 JSON / 仿真。这套混用是我们明确不再重复的默认形态。
2. **3T 刷本确实需要手改脚本。** FGA / FGO-Lua 证明 AutoSkill 对周回有效，也明确「空脚本 = 不放技能只平 A，不是给主线用的」。用户要求的是「额外加一个网页编辑指令」，不是把主线改成作业播放器。
3. **现在没有 Policy 缝。** `Turn` 已经是无点击的决策核，但 `BattleActor` 把它写死了。不先抽出接口，网页和脚本一上来就会污染 `scene` / `Turn`。
4. **许可隔离。** FGO-py 是 AGPL，本分支已独立移植 Turn 算法，必须继续隔离。FGA AutoSkill 的*想法*是 MIT 概念，只借鉴语义，不抄解析器、不把 FGA 字符串汤当源文件。

### 用户原话对应的产品边界

> 「面向 3t 手动编辑模板功能可以额外加一个网页，然后网页可以编辑指令，但主线通关可不是如此。」

主线：程序看场。刷本：人写模板，程序照念。网页是 sidecar，不是第二套战斗内核。

---

## Goals & Non-Goals

### Goals

- 一套 runner（`SceneLoop` + 同一张 `SCREEN_PRIORITY`）同时服务主线和刷本。
- 两套 `BattlePolicy`：启发式 `Turn`（主线，现在）与 `ScriptTurn`（刷本，以后）。SceneLoop / 界面表不知道自己在跑哪一套。
- 刷本绑定**只发生在刷本入口**。主线入口永不读「当前选中的模板」。
- 本地网页（localhost）手改结构化模板，落盘，供刷本入口加载。
- 主线在 `fgo/farm/` 不存在、编辑器没开、磁盘上零模板时，行为与现在完全一致。
- 策略层继续只说 KEYMAP；逻辑分辨率继续 1280×720；只截屏 + 点击。

### Non-Goals

- 不把 3T DSL 做成主线的「高级模式」。
- 不把 Atlas 战斗仿真接回主线热路径（已在 `story-and-battle.md` 否决）。
- 不在主线默认路径上恢复 `skill_mode=all`、效果 JSON 打分、编队详情 OCR YAML。
- 不抄 FGO-py / FGA 源码；不引入 AGPL 文件。
- 不做云同步、账号、远程编辑器。
- 编辑器 v1 不做：实机画面镜像、从者特殊 option 码、素材停刷 UI、在网页里调用 `Turn`。
- P0 主线仍不放御主技 / 换人（与上游 `Turn` 里 master/swap 被注释掉一致）。御主 / 换人只作为刷本模板的一等动作。
- 不做抓包、改内存、改包。
- F0 不默认周回。多场循环、吃苹果、战败重开是 F2，且必须改 `STOP_SCREENS`，不是只换 Actor 动作。

---

## Key Decisions

| # | 决策 | 选择 | 理由 |
|---|---|---|---|
| K1 | 决策缝 | `BattlePolicy`：`begin_turn` / `skill_actions` → `list[SkillAction]` / `select_cards` → `str` / `reset` / `target` / **`take_stop() -> str \| None`** / **`allows_mid_fight() -> bool`** | 现有 `Turn` 已是决策核形状。失败路径（desync / 耗尽 / 半路）必须走 Protocol，禁止 `isinstance(ScriptTurn)`，否则 `fgo.scene` 会 import `fgo.farm`。 |
| K2 | 谁实现 | 主线 = `HeuristicPolicy`（薄封装现有 `Turn`）。刷本 = `ScriptTurn`（消费已加载模板）。`Turn` 不读模板，`ScriptTurn` 不读 `SERVANT_DATA` | 两种哲学物理隔离；网页更不能 `import Turn`。 |
| K3 | 何时用脚本 | **仅** `python -m fgo farm --template <name>`。`python -m fgo scene` 硬编码 `HeuristicPolicy`。`python -m fgo story` 是 **未实现的 scene 别名**（现 `fgo/cli.py` 只有 `device\|detect\|scene`） | 绑定显式。没有「全局选中模板」。 |
| K4 | 模板源文件 | **`fgo.farm/v1` JSON**（stdlib `json`）。网页另提供 FGA 风格文本**视图**。不引入 PyYAML | 仓库 `requirements.txt` 无 YAML 库；同类配置已是 JSON（`fgo/support/config.py`）。K8 用 stdlib 否决 React，源文件必须同一原则。 |
| K5 | 脚本耗尽（一场之内） | 本场剩余回合：**只选卡、不放技能**（含不放启发式技能）。`on_exhausted: stop` 则该 `BATTLE_SKILL` **点技能之前**停 | 与 FGA「空脚本 = 不平技能」一致。禁止倒灌 `Turn.skill_actions`。 |
| K6 | 波/回合同步 | **正常进波（`stage == prev+1`，含第 1 波提前斩杀）不是 desync**，光标落到 `W{n}T1`，上一波剩余行丢弃。回跳或 `stage >= prev+2` 才是 desync。**禁止**用 `get_stage_total()` 做 desync（与 `get_stage()` 一样失败默认 1，会把 W1→W2 打成 `stage>total`）。`on_desync: stop` = 当回合立刻停、忽略 `max_desync`；缺省 `cards_only` + `max_desync=2` | 3T 第一波 1 回合清完是常态。`default=1` 的分母 OCR 不可信。 |
| K7 | 半路接手 | 主线：`allows_mid_fight()=True`。刷本：`False`。未见本场 `QUEST_DETAIL\|SUPPORT\|FORMATION`，或首帧 `get_stage()!=1` → `stop=farm_not_at_start`，**点技能之前** | 3T 光标以 W1T1 为原点。 |
| K8 | 网页 | `python -m fgo farm-editor`，stdlib `http.server` + 静态 HTML/JS，绑定 `127.0.0.1` | 不为编辑器加 npm / React。 |
| K9 | 落盘位置 | 用户模板：`config/farm/<slug>.json`（gitignore）。示例：`fgo/data/farm/example.json`（**不在 slug 查找链里**） | 与包内 `SERVANT_DATA` 分开；`--template example` 不会悄悄捡到仓库示例。 |
| K10 | 共享层 | Detect 继续识卡 / NP / 技能就绪 / 阶段。5P3 **打分段**抽成 `pick_command_order`（约 `turn.py` 186–223），`np_slots` / `target` / `enemy_hp` 由调用方传入 | 146–185 是启发式宝具门槛与换目标，不得进共享函数。 |
| K11 | 明确删除 | 主线路径上不出现 `skill_mode`、`use_sim_planner`、编队详情 YAML、1920 坐标、效果 JSON 门槛 | 旧 `main` 的教训只允许作为刷本编辑器的可选灵感。 |
| K12 | 模块依赖 | `fgo.scene` / `fgo.battle.turn` / `fgo.cli` 的 scene 分支**禁止** import `fgo.farm`。组装：`class FarmWalkActor(BattleActor)` 放在 `fgo/farm/nav.py` | CLI 注入这一个对象。`BattleActor` 不加 `nav="farm"` 字符串。 |
| K13 | F0 生命周期 | **一场战斗。** 结算序列 = `{RESULT, DIALOG, FRIEND_REQUEST}`；**必须点**好友申请。离开该集合（`UNKNOWN` 黑帧不算离开）后 `fights_done += 1`，`>= loops`（默认 1）则 `stop=farm_done`，先于 SUPPORT 选人。误入 `HOME` **一律** `farm_home_skip`（`--loops>1` 只在回到 `QUEST_DETAIL\|SUPPORT\|FORMATION` 时继续）。`_seen_setup` 每场独立 | 现 `WalkActor` 对 `FRIEND_REQUEST` 只回 `"decline"` 不点，会卡死结算。 |

---

## Proposed Design

### 1. 运行时：一个环，两套捆

```
                    ┌─ python -m fgo scene ─────────┐
                    │  （story = 未实现别名）         │
                    │  HeuristicPolicy(Turn)         │
                    │  BattleActor + WalkActor._home │
                    │  永不 open() 任何 farm json    │
                    └──────────────┬────────────────┘
                                   │
 python -m fgo farm --template X   │    python -m fgo farm-editor
 ScriptTurn(load(X))               │    127.0.0.1 静态页
 FarmWalkActor(BattleActor)        │    读写 config/farm/*.json
 未给 --template → exit 2          │    不持有 Device，不调用 Turn
                    └──────────────┬────────────────┘
                                   ▼
                            SceneLoop.tick()
                     截图 → Detect.inspect() → actor.apply()
                     SCREEN_PRIORITY 一张表，两边共用
```

```mermaid
flowchart TB
    subgraph entries [入口层 — 唯一绑定点]
        story["python -m fgo scene"]
        farm["python -m fgo farm --template NAME"]
        editor["python -m fgo farm-editor"]
    end

    subgraph disk [磁盘]
        templates["config/farm/*.json"]
        example["fgo/data/farm/example.json"]
    end

    subgraph runner [同一套 runner]
        loop["SceneLoop"]
        detect["Detect / SCREEN_PRIORITY"]
        storyActor["BattleActor + HeuristicPolicy"]
        farmActor["FarmWalkActor + ScriptTurn"]
    end

    subgraph policies [BattlePolicy]
        heur["HeuristicPolicy → Turn"]
        script["ScriptTurn"]
        cards["pick_command_order"]
    end

    story --> storyActor
    farm --> farmActor
    editor --> templates
    farm --> templates
    example -.-> editor

    heur --> storyActor
    script --> farmActor
    storyActor --> loop
    farmActor --> loop
    loop --> detect
    heur --> cards
    script --> cards
    detect --> heur
    detect --> script
```

要点：

- `SceneLoop` 继续只认 `actor.apply(screen, detect, streak)`，见 `fgo/scene/loop.py`。不读模板名，不读 `skill_mode`。
- 刷本 CLI **只注入一个** `FarmWalkActor`（继承 `BattleActor`，覆盖 `_home` / `_map` / 结算计数）。禁止 `BattleActor(..., nav="farm")`。
- 编辑器进程与 runner 进程分离。保存即写文件；runner 在**开打前**读一次，不热重载。

### 2. Policy 接口

现有 `Turn` 已经是无 I/O 决策核（`fgo/battle/turn.py`）：

```114:146:fgo/battle/turn.py
    def skill_actions(self, vision: BattleVision) -> list[tuple[int, int, int]]:
        """Skills to cast this skill phase: (servant_pos 0-2, skill 0-2, target 0-3)."""
        ...
    def select_cards(self, vision: BattleVision) -> str:
        """KEYMAP digits, always 5 chars (3 play + 2 leftovers). NP keys 6-8, cards 1-5."""
```

抽出后的接口（新文件 `fgo/battle/policy.py`，**PR 1 一次定死**）：

```python
from typing import Literal, Protocol
from dataclasses import dataclass

from fgo.battle.turn import BattleVision

Kind = Literal["servant", "master", "order_change", "enemy"]

@dataclass(frozen=True)
class SkillAction:
    kind: Kind = "servant"
    servant: int = 0          # 场上 0–2
    skill: int = 0            # 0–2
    target: int = 0           # 0 = 不点人；1–3 = 友方 KEYMAP 1–3
    swap: tuple[int, int] | None = None   # 换人：两个槽 0–5
    enemy: int | None = None              # 敌槽 0–5，技能阶段点 HP 条

class BattlePolicy(Protocol):
    def reset(self) -> None: ...
    def begin_turn(self, vision: BattleVision, turn: int) -> None: ...
    def skill_actions(self, vision: BattleVision) -> list[SkillAction]: ...
    def select_cards(self, vision: BattleVision) -> str: ...
    def take_stop(self) -> str | None: ...
    def allows_mid_fight(self) -> bool: ...
    @property
    def target(self) -> int: ...          # 指令卡阶段要点的敌槽；无则 <0
```

`take_stop()` 由 Actor 拉 **两次**：`begin_turn` 之后一次（光标 desync / 耗尽 / 半路），`skill_actions` 之后再一次（`strict` 下「技能没亮」记入 desync 后当回合能停）。返回值就是 `Act.stop` 字符串。Heuristic 恒 `None`。

`allows_mid_fight()`：Heuristic=`True`，Script=`False`。Actor **禁止** `isinstance(policy, ScriptTurn)`。

#### 2.1 `HeuristicPolicy` 与 `from_turn`

```python
class HeuristicPolicy:
    def __init__(self, turn: Turn | None = None) -> None:
        self._turn = turn if turn is not None else Turn()

    @classmethod
    def from_turn(cls, turn: object) -> "HeuristicPolicy":
        """挂上已有 Turn 或测试假对象。假对象需提供
        begin_turn / skill_actions→list[tuple] / select_cards / target。"""
        inst = cls()
        inst._turn = turn  # type: ignore[assignment]
        return inst

    def reset(self) -> None:
        self._turn = Turn()

    def begin_turn(self, vision: BattleVision, turn: int) -> None:
        self._turn.begin_turn(vision, turn)

    def skill_actions(self, vision: BattleVision) -> list[SkillAction]:
        return [
            SkillAction("servant", i, j, t)
            for i, j, t in self._turn.skill_actions(vision)
        ]

    def select_cards(self, vision: BattleVision) -> str:
        return self._turn.select_cards(vision)

    def take_stop(self) -> str | None:
        return None

    def allows_mid_fight(self) -> bool:
        return True

    @property
    def target(self) -> int:
        return int(getattr(self._turn, "target", -1))
```

- `Turn` 本体继续返回三元组；三元组**只存在于** `Turn` 与适配器内部。
- `BattleActor` 热路径只认 `SkillAction`，字段名是 `self.policy`，**删除 `self.turn`**。
- `tests/test_scene_battle.py` 的 `FakeTurn` / `SkillTurn` / `AimedTurn` 经 `HeuristicPolicy.from_turn(...)` 注入；断言改为 `actor.policy`；删掉 `actor.turn is turn`。

#### 2.2 `BattleActor` 停机与点击顺序

`begin_turn` / `battle_turn += 1` **只允许出现在 `apply` 一处**。现码 `_skill`（`fgo/scene/battle.py` 80–86 行）里的 `+= 1` + `begin_turn` **必须删掉**。否则有 tap 的第一帧会把 ScriptTurn 的 `stage_turn` +2（作业跳行），`--dry` 则因 `_skills_done` 仍为 False 而每 tick 推进一步光标。

完整契约（不要 `...`）：

```python
_SETUP = frozenset({Screen.QUEST_DETAIL, Screen.SUPPORT, Screen.FORMATION})
_IN_FIGHT = frozenset({
    Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND, Screen.BATTLE_ANIM, Screen.DEFEAT,
})
_FIGHT_OVERLAY = frozenset({Screen.DIALOG, Screen.NETWORK, Screen.UNKNOWN})

def apply(self, screen, detect, streak):
    if screen in _SETUP:
        self._seen_setup = True
    if screen in (Screen.BATTLE_SKILL, Screen.BATTLE_COMMAND):
        if not self.policy.allows_mid_fight() and not self._seen_setup:
            return Act("farm_not_at_start", None, stop="farm_not_at_start")
    # 开回合：仅此一次。守卫是 _turn_opened，不是 _skills_done
    if screen is Screen.BATTLE_SKILL and not self._turn_opened:
        self.battle_turn += 1
        self.policy.begin_turn(detect, self.battle_turn)
        reason = self.policy.take_stop()
        if reason:
            return Act(reason, None, stop=reason)
        self._turn_opened = True          # dry / 连续 BATTLE_SKILL 都不再 begin_turn
    if self.tap is None:
        return Act(intended(screen), None)
    if screen is Screen.RESULT:
        return self._result(detect)
    if screen is Screen.BATTLE_SKILL:
        return self._skill(detect, streak)
    if screen is Screen.BATTLE_COMMAND:
        return self._command(detect)
    return super().apply(screen, detect, streak)

def _skill(self, detect, streak):
    assert self._turn_opened, "begin_turn only in apply"
    if self._skills_done:
        if streak >= ATTACK_RETRY_AFTER:
            return self._press("attack", key_pos("ATTACK"))
        return Act("wait", None)
    actions = self.policy.skill_actions(detect)
    reason = self.policy.take_stop()      # strict：没亮技能记 desync 后当回合停
    if reason:
        return Act(reason, None, stop=reason)
    # 按 SkillAction.kind 点 KEYMAP（§2.4）；禁止再 +=1 / begin_turn
    ...
    self._skills_done = True
    name = "dispatch_skill" if actions else "attack"
    return self._press(name, key_pos("ATTACK"))
```

`_remember` 在 `BATTLE_COMMAND`、离开战斗、`RESULT`/`HOME` 时同时清 `_skills_done` 与 `_turn_opened`（见 §2.3）。`test_two_skill_ticks_same_turn` 仍应断言 `begin_turn` 只被调用一次。

停机时机（K5/K6/K7）：

| stop | 何时 | 是否点技能 / ATTACK |
|---|---|---|
| `farm_not_at_start` | 本场未见 `_SETUP`，或 Script 首帧 `get_stage()!=1` | **否**。该 `BATTLE_SKILL` 直接 `Act(..., stop=)` |
| `farm_desync` | `on_desync=stop` 的当回合，或 `cards_only` 下 `desync_streak >= max_desync` 的那次 `BATTLE_SKILL` 开头 | **否** |
| `farm_script_exhausted` | `on_exhausted=stop` 且 `lookup` 越界的那次 `BATTLE_SKILL` 开头 | **否** |
| `farm_done` | 结算序列结束（见 K13 / §7） | 结算连点已经发生；不再进下一场 |
| `farm_home_skip` / `farm_wrong_nav` | F0 误入 HOME / STORY_MAP | 不点章节 / 发光节点 |

`on_exhausted: cards_only`（缺省）与 `on_desync: cards_only` 且未触顶：`take_stop()` 仍是 `None`，`skill_actions()` 返回 `[]`，照常点 ATTACK，再走 `select_cards`。

Farm 的 `--replay` **不得**抄 `scene` 的 `honor_stop=False`。停机用例走 `honor_stop=True` 的 `SceneLoop`，或单测 `actor.apply` 的 `Act.stop`，不走 `_scene_replay`。

#### 2.3 `reset` 与弹窗：刷本光标不能跟 `_IN_FIGHT` 走

现码离开 `{BATTLE_SKILL, BATTLE_COMMAND, BATTLE_ANIM, DEFEAT}` 就 `self.turn = Turn()`。战斗中弹出 `DIALOG`（技能确认）或 `NETWORK`，以及 `is_battle_anim()` 恒 `False`（`fgo/detect/detect.py` 105–106）导致的 UNKNOWN，都会丢掉状态。对启发式只是少一次快照；对 ScriptTurn 等于光标回到 W1T1，可能把换人再放一遍。

新规则：

| Policy | 何时 `reset()` |
|---|---|
| `HeuristicPolicy` | 离开 `_IN_FIGHT`（保持现状，Risks 写明 DIALOG 会丢快照） |
| `ScriptTurn` | **仅** `RESULT`、`HOME`、或显式 `stop`。`DIALOG` / `NETWORK` / `UNKNOWN` 且上一屏是战斗 → 视为仍在场，**不清光标** |

`BattleActor._remember`：

```python
def _remember(self, screen: Screen) -> None:
    super()._remember(screen)
    if screen in (Screen.RESULT, Screen.HOME):
        self.policy.reset()
        self.battle_turn = 0
        self._skills_done = False
        self._turn_opened = False
        self._seen_setup = False
        return
    if self.policy.allows_mid_fight():
        if screen not in _IN_FIGHT:
            self.policy.reset()
            self.battle_turn = 0
            self._skills_done = False
            self._turn_opened = False
    elif screen is Screen.BATTLE_COMMAND:
        self._skills_done = False
        self._turn_opened = False
    # Script: DIALOG/NETWORK/UNKNOWN 不 reset，也不清 _turn_opened
```

`ScriptTurn` 单测必覆盖：技能阶段插入一帧 `DIALOG` 再回到 `BATTLE_SKILL`，光标不得回到 W1T1。

#### 2.4 `SkillAction` → KEYMAP

| kind | 点击序列 |
|---|---|
| `servant` | `SKILL_KEYS[servant][skill]`；`target>0` 再点 `ALLY_KEYS[target-1]` |
| `master` | `Q`（御主菜单，`(1200, 317)`）→ `W/E/R`；`target>0` 再点 `1–3` |
| `order_change` | `Q` → `R`（御主 3 技能，换人礼装惯例）→ `T Y U I O P`[`swap[0]`] → 同表[`swap[1]`] → **`Z`**（确认，KEYMAP `(640, 629)`，**暂定**） |
| `enemy` | `ENEMY_KEYS[enemy]`（`\x67–\x69,\x64–\x66`） |

换人槽 `T–P` 已在 `fgo/device/keymap.py` 44–49 行，对应编队 6 人从左到右。确认键 `Z` 是文档约定，PR 5 只测点击顺序（Fake tap），不测实机。F0 仓库示例**不得**含 `order_change`（避免未标定确认键进默认作业）。实机标定后只改 Actor 常量表，不改 schema。

技能间隔继续 `SKILL_GAP = 0.45`。

### 3. 入口绑定：主线硬编码，刷本显式

```mermaid
sequenceDiagram
    participant CLI
    participant Loop as SceneLoop
    participant Actor as BattleActor or FarmWalkActor
    participant P as BattlePolicy

    alt python -m fgo scene
        CLI->>Actor: BattleActor(policy=HeuristicPolicy())
        Note over CLI: 不读 config/farm，不看环境变量
    else python -m fgo farm --template qp-20ap
        CLI->>CLI: load_template("qp-20ap")<br/>失败则 exit 2，不启动 loop
        CLI->>Actor: FarmWalkActor(tap, swipe, policy=ScriptTurn(tpl), support=...)
    else python -m fgo scene --template x
        CLI-->>CLI: 拒绝。scene 不注册 --template
    end
    CLI->>Loop: run()
    Loop->>Actor: apply(BATTLE_SKILL)
    Actor->>P: begin_turn
    Actor->>P: take_stop
    alt take_stop 有值
        Actor-->>Loop: Act(..., stop=reason) 不点 ATTACK
    else 继续
        Actor->>P: skill_actions
        P-->>Actor: list[SkillAction]
    end
```

#### 3.1 CLI 契约

| 入口 | Policy / Actor | HOME | 模板 |
|---|---|---|---|
| `python -m fgo scene` | `BattleActor` + `HeuristicPolicy` | 主线「下一个」 | **无** `--template`。该 flag 未注册 → argparse 报错 |
| `python -m fgo story` | **未实现。** P2 后作为 `scene` 的别名，行为同上 | 同上 | 同上 |
| `python -m fgo farm --template NAME` | `FarmWalkActor` + `ScriptTurn` | F0：误入则 `farm_home_skip` | **必填**，手动校验（不用 `argparse(required=True)`，以便打印 hint） |
| `python -m fgo farm-editor [--host 127.0.0.1] [--port 8765]` | 无 | 无 | 只读写磁盘 |

`python -m fgo farm` 无 `--template` 时（手动校验，exit 2）：

```
error: farm requires --template <name-or-path>
hint: python -m fgo farm-editor   # edit config/farm/*.json
      python -m fgo scene         # story, never reads farm templates
```

禁止事项：

- 禁止全局 `skill_mode`、禁止 `FGO_FARM_TEMPLATE` 隐式绑定。
- 编辑器 `config/farm/_last.json` **任何 runner 入口都不读**。
- 禁止 `--from-wave` / `--from-turn`（与否决的 OCR 半路对齐一致）。

#### 3.2 `farm` 旗标（与 `scene` 对齐，一次写死）

| Flag | F0 | 说明 |
|---|---|---|
| `--template` | **必填** | slug 或路径 |
| `--serial` | 继承 | 与 scene 相同 |
| `--region` | 继承，默认 CN | |
| `--interval` / `--ticks` / `--seconds` / `--unknown-limit` | 继承 | |
| `--dry` | 继承 | `tap=None`，但 `take_stop` / 半路拒绝仍在短接之前执行 |
| `--replay PATH` | 继承 | **`honor_stop=True`**（不抄 `_scene_replay`） |
| `--on-exhausted {cards_only,stop}` | 可选 | 覆盖模板字段；默认跟模板 |
| `--loops N` | 可选，默认 **1** | 成功结算序列次数后 `farm_done` |
| `--support PATH` | 可选 | 默认 `load_support_config()`（区域 `support.json`）。**不**写进 3T 模板 |
| `--from-wave` | **不加** | |

构造写死：

```python
tpl = load_template(args.template)
if args.on_exhausted:
    tpl = replace(tpl, on_exhausted=args.on_exhausted)
policy = ScriptTurn(tpl)
actor = FarmWalkActor(
    tap, swipe,
    policy=policy,
    support=load_support_config(args.support),
    loops=args.loops,
)
loop = SceneLoop(
    screenshot, actor=actor, region=..., interval=...,
    unknown_limit=..., honor_stop=True,
)
```

### 4. 模板 schema（源文件 = JSON）

路径：`config/farm/<slug>.json`，`slug = [A-Za-z0-9][A-Za-z0-9_-]{0,63}`。

```json
{
  "schema": "fgo.farm/v1",
  "name": "qp-20ap",
  "notes": "20AP QP 3T",
  "on_exhausted": "cards_only",
  "on_desync": "cards_only",
  "max_desync": 2,
  "strict": false,
  "nav": {"home": "skip"},
  "waves": [
    {
      "turns": [
        {
          "target_enemy": 0,
          "skills": [
            {"slot": 0, "skill": 0},
            {"slot": 1, "skill": 2, "target": 0},
            {"kind": "master", "skill": 0}
          ],
          "np": [0, 1]
        },
        {"skills": [], "np": []}
      ]
    },
    {"turns": [{"skills": [{"slot": 2, "skill": 0}], "np": [2]}]},
    {"turns": [{"skills": [
      {"slot": 0, "skill": 1}, {"slot": 1, "skill": 1}, {"slot": 2, "skill": 1}
    ], "np": [0, 1, 2]}]}
  ]
}
```

F0 仓库示例 `fgo/data/farm/example.json` **不含** `order_change`。上例给用户文档用；示例文件用更短的三波纯从者技能。

字段语义：

| 字段 | 含义 | 缺省 |
|---|---|---|
| `waves[i].turns[j]` | 第 i+1 波第 j+1 回合 | 由列表长度决定 |
| `skills` | 有序列表 | `[]` = 空回合，合法 |
| `slot` / `skill` | 从者 0–2，技能 0–2 = `A S D F G H J K L` | `kind` 省略或 `servant` 时必填 |
| `target` | 友方 **0-based** 槽。加载器 +1 写成 `SkillAction.target` | 省略 = 不点人（`SkillAction.target=0`） |
| `kind: master` + `skill` 0–2 | 御主 j/k/l。`target` 同样 0-based → +1 | |
| `kind: order_change` + `a,b` | 换人槽 0–5 → `swap=(a,b)` | F0 示例不用 |
| `target_enemy` | 回合级。`compile_turn` 编成列表**第一条** `SkillAction(kind="enemy")` | 省略 = 技能阶段不切目标；`policy.target = -1` |
| `np` | 宝具场上槽 0–2 | `[]` = 不主动放。不跑 `SERVANT_DATA` 阈值 |
| `on_exhausted` | `cards_only` \| `stop` | `cards_only` |
| `on_desync` | `cards_only` \| `stop`。**`stop` = 当回合立刻停，忽略 `max_desync`** | `cards_only` |
| `max_desync` | 仅 `on_desync=cards_only` 时有意义，连续次数触顶才停 | `2` |
| `strict` | 技能没亮也算一次 desync | `false` |
| `nav.home` | F1 才用。F0 忽略（HOME 一律 `farm_home_skip`） | `skip` |

#### 4.1 类型与加载器

```python
# fgo/farm/schema.py
from dataclasses import dataclass
from pathlib import Path
from typing import Literal

class FarmSchemaError(ValueError):
    """schema / 槽位 / slug 非法。CLI 捕获后 exit 2。"""

@dataclass(frozen=True)
class FarmSkill:
    kind: Literal["servant", "master", "order_change"]
    slot: int = 0
    skill: int = 0
    target: int | None = None   # 文件里 0-based；None = 不点人
    a: int = 0
    b: int = 0

@dataclass(frozen=True)
class FarmTurn:
    skills: tuple[FarmSkill, ...]
    np: tuple[int, ...]
    target_enemy: int | None = None

@dataclass(frozen=True)
class FarmTemplate:
    name: str
    waves: tuple[tuple[FarmTurn, ...], ...]
    on_exhausted: Literal["cards_only", "stop"]
    on_desync: Literal["cards_only", "stop"]
    max_desync: int
    strict: bool
    notes: str = ""
    nav_home: Literal["skip", "free", "daily"] = "skip"  # F0 读了不用；HOME 一律停

    def lookup(self, stage: int, stage_turn: int) -> FarmTurn | None:
        """stage / stage_turn 均为 1-based。越界返回 None（= 耗尽，不是 desync）。"""
        if stage < 1 or stage > len(self.waves):
            return None
        turns = self.waves[stage - 1]
        if stage_turn < 1 or stage_turn > len(turns):
            return None
        return turns[stage_turn - 1]

def load_template(
    name_or_path: str | Path,
    *,
    config_dir: Path = Path("config/farm"),
) -> FarmTemplate:
    """查找顺序（命中即停）：
    1. `Path(name_or_path).is_file()` → 当路径（绝对或相对 cwd）
    2. 字符串含 `/` 或后缀为 `.json` → 当路径；不存在 → FileNotFoundError
    3. 否则当 slug：只找 `config_dir / f"{slug}.json"`（相对 **cwd**，与 artifacts 一致）
    不搜索 `fgo/data/farm/`。仓库示例必须写路径：
       --template fgo/data/farm/example.json
    `.yaml` / `.yml` → FarmSchemaError（v1 只认 JSON）。
    JSON 坏了 → json.JSONDecodeError；schema/槽位 → FarmSchemaError。
    CLI 三类一律打印 error 行、exit 2，不进 SceneLoop。
    未知键忽略（不拒绝）。`notes` / `nav.home` 入库；其余未列字段丢弃。
    """

def compile_turn(turn: FarmTurn) -> list[SkillAction]:
    """回合级 target_enemy 编成第一条 enemy 动作。
    文件 target 0-based → SkillAction.target 1-based。
    master 的 target 同样 +1。省略 target → 0。
    order_change 的 a,b → swap=(a,b)。"""
```

`compile_turn` 由 `ScriptTurn.skill_actions` 调用，Actor **不**另读 `FarmTurn` 字段。加载期不调用 Detect / Turn / Device。

#### 4.2 面向编辑器的 FGA 风格文本视图（非源文件）

只作为网页「文本」页签。读写都先变成上面的 JSON。自写双向转换，不引入 FGA 解析器。

| 文本 | 结构化 |
|---|---|
| `a`…`i` | 从者技能 0–8（`slot = n//3`, `skill = n%3`） |
| `j` `k` `l` | 御主 0–2 |
| `x` 后跟两个 `1`–`6` | `order_change` |
| `t1` `t2` `t3`（或 `e1`–`e3`） | `target_enemy` |
| `4` `5` `6` 或 `n1` `n2` `n3` | `np` 槽 0–2 |
| `,` | 下一回合 |
| `#`（行首） | 下一波 |
| 空回合 | 两个逗号之间无技能 |

**数字冲突必须写在 UI 上：** 文本里的 `4/5/6` 是 FGA 宝具习惯；执行 KEYMAP 宝具是 `6/7/8`。预览同时显示「文本 4 = 槽 0 = KEYMAP 6」。JSON 源文件只用 `np: [0]`，禁用 `4/5/6`。

#### 4.3 光标状态机

`begin_turn(vision, turn)` 的 **`turn` 是 `BattleActor.battle_turn`**（每场全局递增，跨波不归零，见现 `fgo/scene/battle.py` 85–86 行）。它只给启发式 `Turn.begin_turn(..., turn==1)` 做场上快照用。

**`ScriptTurn` 必须忽略参数 `turn`，禁止 `lookup(turn)`，禁止用 `battle_turn` 当 W/T。**

```
# ScriptTurn 内部：prev_stage, stage_turn, desync_streak, _stop, _first, _row
# reset() 全部清零；prev_stage 初始 0

def begin_turn(self, vision, turn) -> None:   # turn 故意不用
    stage = vision.get_stage()                # 1-based OCR
    # 禁止读 get_stage_total()：失败默认 1（detect/battle.py 223–224），
    # W1→W2 会被判 stage>total，抵消「+1 进波不是 desync」。
    desynced = False

    if self._first:
        self._first = False
        if stage != 1:
            self._stop = "farm_not_at_start"
            self._row = None
            return
        self.prev_stage, self.stage_turn = 1, 1
    elif stage < self.prev_stage:             # OCR 回跳
        desynced = True
    elif stage == self.prev_stage:
        self.stage_turn += 1
    elif stage == self.prev_stage + 1:        # 正常进波，含 W1 提前斩杀
        self.prev_stage = stage
        self.stage_turn = 1                   # 上一波剩余行丢弃，不算 exhausted/desync
        self.desync_streak = 0
    else:                                     # stage >= prev+2
        desynced = True

    if desynced:
        self._mark_desync()                   # 可能设置 _stop；_row = None
        return                                # 当回合不 lookup

    self._row = self.template.lookup(self.prev_stage, self.stage_turn)
    if self._row is None and self.template.on_exhausted == "stop":
        self._stop = "farm_script_exhausted"

def _mark_desync(self) -> None:
    self._row = None                          # 当回合 cards-only（若未立刻停）
    if self.template.on_desync == "stop":
        self._stop = "farm_desync"            # 立刻停，忽略 max_desync
        return
    self.desync_streak += 1
    if self.desync_streak >= self.template.max_desync:
        self._stop = "farm_desync"

def take_stop(self) -> str | None:
    return self._stop

def skill_actions(self, vision):
    if self._stop or self._row is None:
        return []
    actions = compile_turn(self._row)
    # is_skill_ready=False → 默认跳过该条；strict 则 _mark_desync
    ...

def select_cards(self, vision):
    planned = [] if self._row is None else list(self._row.np)
    ready = vision.is_hougu_ready()
    np_slots = [i for i in planned if i < 3 and ready[i]]
    field_ids = [vision.get_field_servant(i) for i in range(3)]
    groups = card_groups(vision, field_ids)
    enemy_hp = [vision.get_enemy_hp(i) for i in range(6)]
    return pick_command_order(
        vision, np_slots=np_slots, groups=groups,
        target=self.target,            # 可 <0；仅打分回退，Actor 仍不点敌人
        enemy_hp=enemy_hp,
    )

@property
def target(self) -> int:
    # 省略 target_enemy → -1，Actor 指令卡阶段不点敌人。不复用启发式 argmax(HP)
    if self._row is None or self._row.target_enemy is None:
        return -1
    return self._row.target_enemy
```

同波与 `stage == prev+1` 都用更新后的 `prev_stage` 做 `lookup`。desync 当回合不查表。`_mark_desync` 不改 `prev_stage`，下一帧若 OCR 仍乱跳会再计一次。

必测：W1 模板有 T1+T2，第一回合就死光、`get_stage()` 变为 2 → 执行 `waves[1].turns[0]`，**不是** desync，也**不是** exhausted。

| 情况 | 行为 |
|---|---|
| `lookup` 命中 | 执行该回合 `compile_turn` + 指定 np |
| `lookup` 为 None | `on_exhausted`：默认 cards-only；`stop` → `take_stop=farm_script_exhausted` |
| 正常 `stage == prev+1` | 新波 T1，丢弃旧波剩余行 |
| `stage < prev` 或 `stage >= prev+2` | desync（见上） |
| 技能没亮 | 默认跳过；`strict` 计入 desync |
| 宝具没亮 | 跳过该宝具，指令卡补满 3 张 |
| 战斗在脚本演完前结束 | 走 RESULT → `farm_done`。剩余行丢弃 |
| 空模板 | 合法：整场 cards-only |

**主线没有光标。** `HeuristicPolicy` 不实现 `lookup`。

`get_stage()` 失败默认 1（`fgo/detect/battle.py:219`）。连续 desync 兜不住「稳定读成 1」。缓解：拒绝半路（首帧必须是 1，此后只允许 +0/+1）。**不要**用 `get_stage_total()` 交叉校验：它同样 `default=1`，无法区分「真读到 1」和「没读到」，会把正常 W1→W2 打成 desync。F1 阶段数字模板若能返回「未识别」再考虑校验。**不**因此放宽到启发式技能。

### 5. 网页：本地 sidecar

```
python -m fgo farm-editor [--host 127.0.0.1] [--port 8765]
```

`fgo/farm/editor/server.py`：`http.server.ThreadingHTTPServer` 托管 `fgo/farm/editor/static/`。零 npm。默认 `127.0.0.1`；`0.0.0.0` 启动前打印无鉴权警告。

```mermaid
flowchart LR
    browser["浏览器 localhost:8765"]
    srv["farm-editor HTTP"]
    disk["config/farm/*.json"]

    browser -->|"GET /"| srv
    browser -->|"GET/PUT /api/templates"| srv
    srv --> disk
    device["Device / SceneLoop / Turn"]
    browser -.->|禁止| device
    srv -.->|禁止 import| device
```

v1 API（仅本机；**GET/PUT body 都是 JSON**，磁盘也写 JSON）：

| 方法 | 路径 | 作用 |
|---|---|---|
| `GET` | `/` | 静态编辑器 |
| `GET` | `/api/templates` | 列出 `config/farm/*.json` 的 `name` + mtime。**不含**仓库示例 |
| `GET` | `/api/templates/<slug>` | 用户模板 JSON |
| `PUT` | `/api/templates/<slug>` | 校验后写入。slug 白名单。目录不存在则 `mkdir` |
| `GET` | `/api/examples/example` | 只读仓库示例 `fgo/data/farm/example.json` |
| `GET` / `PUT` | `/api/last` | `_last.json`，见下 |
| `POST` | `/api/preview` | body = 模板 JSON → 逐步预览 |
| `POST` | `/api/text/parse` | FGA 文本 → 结构化 JSON（不落盘） |
| `POST` | `/api/text/render` | 结构化 JSON → FGA 文本 |

校验失败：HTTP 400，`{"error": "<中文>", "path": "<JSON Pointer 或字段名>"}`。成功 PUT：`{"ok": true, "slug": "..."}`。

`config/farm/_last.json`（**仅编辑器**读写）：

```json
{"slug": "qp-20ap", "tab": "grid"}
```

`tab` ∈ `grid` \| `text`。缺文件当没选过。

`POST /api/preview` 响应：

```json
{
  "steps": [
    {
      "wave": 1,
      "turn": 1,
      "line": "W1T1",
      "keys": ["A", "S", "1", "Q", "W", "ATTACK"],
      "np": ["6", "7"],
      "cards": "CARD?"
    }
  ]
}
```

`keys` 是技能阶段 KEYMAP 名（含 ATTACK）；`np` 是计划宝具对应的 KEYMAP `6/7/8`；`cards` 恒 `"CARD?"`（预览不调用 `pick_command_order`）。

v1 UI：左侧用户列表 + 「载入示例」（打 `/api/examples/example`，另存才进用户目录）；中间波×回合网格；右侧 `a–i` / `jkl` / `x` / `t1–t3` / `n1–n3` / 空回合；底部预览；文本页签失焦 parse，失败红字不覆盖网格。

明确不做（v1）：实机镜像、ADB、网页里跑 `Turn`、素材停刷、登录。

### 6. 共享与隔离

```
                    ┌─────────────────────────────────────┐
                    │ Detect（双方都读，都不写语义）        │
                    └──────────────┬──────────────────────┘
           ┌───────────────────────┼───────────────────────┐
           ▼                       ▼                       ▼
   HeuristicPolicy            ScriptTurn              farm-editor
   拥有 SERVANT_DATA          拥有 FarmTemplate        只懂 schema
   类型 0–9 + NP 门槛         不查 servantData         不 import Turn
           └───────────┬───────────┘
                       ▼
              pick_command_order + card_groups
```

```python
# fgo/battle/cards.py
def pick_command_order(
    vision: BattleVision,
    *,
    np_slots: list[int],
    groups: list[int],
    target: int,
    enemy_hp: list[int],
) -> str:
    """5P3 打分（现 turn.py evaluate + 排列，约 186–223 行）。
    自己读 vision：get_card_color / is_card_sealed /
    get_card_critical_rate / get_card_resist / get_field_servant_np（needs_np，Arts 链）。
    不决定放谁的宝具，不改写 target，不读 SERVANT_DATA。
    np_slots：场上 0–2，调用方已决定。
    target：调用方传入。`<0` 表示「不指定敌人」——打分把敌槽视为 0，
    **不**改写调用方的 target，Actor 仍以 policy.target<0 决定不点敌人。
    enemy_hp：启发式可传估算后 HP；脚本传原始 HP。
    返回 5 位 KEYMAP：宝具 6/7/8，指令卡 1–5。
    """

def card_groups(
    vision: BattleVision,
    field_ids: list[int] | None = None,
) -> list[int]:
    """hint = field_ids，或 [get_field_servant(i) for i in 0..2 if id]。
    再 vision.get_card_servant(hint) 映射回场上槽。禁止 SERVANT_DATA。
    """
```

- `Turn.select_cards`：**保留** 158–185 的类型门槛与 `self.target` / 估算 HP，再调用 `pick_command_order(..., np_slots=hougu场上槽, groups=card_groups(vision, field_ids), target=self.target, enemy_hp=估算后)`。`Turn._card_groups` 删掉，改调 `fgo.battle.cards.card_groups`（hint 仍用场上 id）。
- `ScriptTurn`：见 §4.3。省略 `target_enemy` 时 `policy.target == -1`，原样传入 `pick_command_order`；Actor 指令卡阶段不点敌人。`field_ids` 用 `vision.get_field_servant`。Brave 链在 id 全 0 时退化（groups 全 0），可接受。
- 网页预览不调用这两函数。

`is_servant_dead` 目前恒 `False`。ScriptTurn 不靠死人跳过技能——脚本写了就点，没亮就跳过。

### 7. 失败、不同步、半路接手、F0 一场

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> InFight: BATTLE_SKILL 且本场已见过 FORMATION/SUPPORT/QUEST
    Idle --> StopFarm: 刷本且未见编成/助战/详情\n或 get_stage()!=1
    InFight --> Skill: BATTLE_SKILL
    Skill --> Command: take_stop 为空，点完 ATTACK
    Skill --> StopFarm: take_stop 有值（点技能之前）
    Command --> InFight: 下回合
    InFight --> ResultSeq: RESULT
    ResultSeq --> ResultSeq: RESULT / DIALOG / FRIEND_REQUEST
    ResultSeq --> StopFarm: 离开结算且 fights_done >= loops\nstop=farm_done（先于 SUPPORT）
    ResultSeq --> Idle: fights_done < loops 且下一屏是\nQUEST_DETAIL/SUPPORT/FORMATION
    ResultSeq --> StopFarm: 离开结算落到 HOME\n仍 farm_home_skip（与 loops 无关）
    Idle --> StopFarm: 见到 HOME → farm_home_skip
    InFight --> StopStory: DEFEAT（STOP_SCREENS，Actor 看不到）
```

| 场景 | 主线 `HeuristicPolicy` | 刷本 `ScriptTurn` + `FarmWalkActor` |
|---|---|---|
| 从战斗中间启动 | 允许 | **停** `farm_not_at_start` |
| 识别从者全是 0 | **不放技能**（`test_unknown_servants_degrade`）+ 颜色 5P3 | 不看 id。脚本写了就点；没亮跳过 |
| 第 1 波提前斩杀进第 2 波 | last-stage / 换目标用 `get_stage()` | 执行 W2T1，不是 desync |
| 波 OCR 回跳或跳两波 | 不念作业 | 当回合按 `on_desync`；触顶则技能阶段立刻停 |
| 脚本比战斗短 | N/A | 缺省 cards-only 收到 `RESULT` → `farm_done` |
| 战败 | `STOP_SCREENS` → `defeat`，Actor 看不到这屏 | F0 同样。F2 要改 `STOP_SCREENS`，见 §8 |
| 通关 | 继续走路 | **一场结束** `farm_done`。默认不进下一场助战 |
| 误入 HOME | 点主线章节 | 立刻 `farm_home_skip` |
| 技能阶段插入 DIALOG | 现码会 `reset` Turn（已知） | **不** reset 光标 |

`_seen_setup`（K13）：

```python
# apply() 见到 QUEST_DETAIL | SUPPORT | FORMATION → True
# 见到 RESULT 或 HOME → False（每场独立）
# 禁止「RESULT 后保持 True 直到回 HOME」
```

同一次 `farm` 进程、`--loops 1`（缺省）：第一场结算序列结束后停，不会把上一场的 `_seen_setup` 带到一场「跳过助战直进战斗」。`--loops > 1` 时每一场都必须重新见到 `_SETUP` 才允许 `BATTLE_*`。

#### 7.1 `FarmWalkActor.apply`（与 §2.2 同级，PR 6）

现 `BattleActor.apply` 只拦 `RESULT` / `BATTLE_*`。`DIALOG` / `FRIEND_REQUEST` 走 `WalkActor`。`WalkActor.apply` 对 `FRIEND_REQUEST` 落到 `return Act(intended(screen), None)`（`fgo/scene/walk.py` 87）——`INTENDED` 是 `"decline"`，**没有点击**。`Detect.is_friend_request()` 目前恒 `False`，一旦探针落地或画面被标成该屏，F0 会空转在 `"decline"`，`farm_done` 永不触发。

```python
_SETTLE = frozenset({Screen.RESULT, Screen.DIALOG, Screen.FRIEND_REQUEST})
# 暂定 CN「拒绝」；有 friend_decline 探针则改用 hit.center
FRIEND_DECLINE: Point = (420, 560)

class FarmWalkActor(BattleActor):
    def apply(self, screen, detect, streak):
        if screen is Screen.RESULT:
            self._settling = True
            return super().apply(screen, detect, streak)   # 继承连点
        if self._settling:
            if screen is Screen.UNKNOWN:
                return Act("wait", None)                   # 黑帧：不算离开结算
            if screen in _SETTLE:
                if screen is Screen.FRIEND_REQUEST:
                    return self._decline_friend(detect)    # 必须点，禁止只回 Act("decline")
                return super().apply(screen, detect, streak)  # DIALOG → SafeActor
            # 离开结算集合
            self._settling = False
            self._fights_done += 1
            if self._fights_done >= self._loops:
                return Act("farm_done", None, stop="farm_done")  # 先于 SUPPORT 选人
            if screen is Screen.HOME:
                return Act("farm_home_skip", None, stop="farm_home_skip")
            # --loops>1 且回到 QUEST_DETAIL|SUPPORT|FORMATION：交给继承
        if screen is Screen.HOME:
            return Act("farm_home_skip", None, stop="farm_home_skip")
        if screen is Screen.STORY_MAP:
            return Act("farm_wrong_nav", None, stop="farm_wrong_nav")
        return super().apply(screen, detect, streak)

    def _decline_friend(self, detect) -> Act:
        try:
            hit = detect.hit("friend_decline")
        except KeyError:
            hit = None
        pos = hit.center if hit is not None and hit.found else FRIEND_DECLINE
        return self._press("decline", pos)
```

规则：

- `--loops>1` **只**在离开结算后落到 `QUEST_DETAIL|SUPPORT|FORMATION` 时继续下一场。落到 `HOME` 仍 `farm_home_skip`。
- `_settling` / `_fights_done` 在 `policy.reset()` 对应的 `RESULT` 进入时不要清 `_fights_done`；`HOME` / 进程启动时清零。

### 8. HOME 导航与 `STOP_SCREENS`

| Screen | 主线 `WalkActor` / `BattleActor` | 刷本 `FarmWalkActor` |
|---|---|---|
| `HOME` | `open_chapter` | F0：**立刻** `Act("farm_home_skip", None, stop="farm_home_skip")`。不空转。F1：点 Free 探针 |
| `STORY_MAP` | Glow / NEW | `stop=farm_wrong_nav` |
| `QUEST_DETAIL` / `SUPPORT` / `FORMATION` | 现实现 | 继承 `BattleActor`。助战走 `SupportConfig` |
| `RESULT` | 连点 | 连点；进入 `_settling`。见 §7.1 |
| `FRIEND_REQUEST` | `Act("decline")` **不点**（现码） | **必须点**拒绝（探针或 `FRIEND_DECLINE`）。算结算序列 |
| `AP_EMPTY` | `stop_reason` 在 `apply` **之前**停（`STOP_SCREENS`） | F0 同样。**F2 吃苹果必须改 `fgo/scene/policy.py` 的 `STOP_SCREENS`**（按入口或给 `stop_reason` 注入策略），不是只换 Actor。现测试 `test_ap_empty_stops_without_taps` 锁死「Actor 看不到这屏」 |
| `DEFEAT` | 同上 | F0 同样。F2 重开同样要改 `STOP_SCREENS`。`test_defeat_stops_without_taps` |

F0 验收：用户把游戏停在助战或编队，`python -m fgo farm --template fgo/data/farm/example.json` 打完一场 → `farm_done`。不依赖 Free 地图，不周回。

### 9. 模块与依赖方向

```
fgo/battle/turn.py          # 启发式内核。禁止 import fgo.farm
fgo/battle/cards.py         # 5P3 打分 + card_groups。禁止 import fgo.farm
fgo/battle/policy.py        # Protocol + SkillAction + HeuristicPolicy
fgo/scene/battle.py         # BattleActor(policy=)。默认 HeuristicPolicy。无 farm 字符串
fgo/scene/loop.py           # 不改分类表；不 import farm
fgo/cli.py                  # scene → Heuristic；farm / farm-editor 延迟 import
fgo/farm/schema.py          # JSON 校验 / load_template / compile_turn
fgo/farm/script.py          # ScriptTurn
fgo/farm/text.py            # FGA 风格视图 ↔ 结构化
fgo/farm/nav.py             # class FarmWalkActor(BattleActor)
fgo/farm/editor/            # static + stdlib server
config/farm/*.json          # 用户数据，.gitignore
fgo/data/farm/example.json  # 仓库只读示例（不在 slug 链）
```

`fgo/cli.py` 仅在 `_farm_cmd` / `_farm_editor_cmd` 内 `from fgo.farm...`。PR 3 起就加 import-lint：`fgo.scene`、`fgo.battle.turn`、`fgo.cli` 模块顶层不得出现 `fgo.farm`。

### 10. 延迟与体量

| 项目 | 目标 |
|---|---|
| `HeuristicPolicy.skill_actions` | 与现在相同，≪ 450ms tick。5P3 `P(5,3)=60` |
| `ScriptTurn` 查表 | O(回合技能数) ≤ 20，≪ 1ms |
| 模板体积 | 一份 3T JSON ≈ 1–3 KB |
| 热路径禁止 | 编辑器 HTTP、JSON 解析不得出现在 `tick` 决策里（解析在进程启动） |

---

## API / Interface Changes

### 现在（主线已实现）

```python
loop = SceneLoop(device.screenshot, tap=tap, swipe=swipe)
# → BattleActor(tap, swipe) → Turn()
actions = self.turn.skill_actions(detect)   # list[tuple[int,int,int]]
```

### 以后：主线（对外行为不变）

```python
loop = SceneLoop(
    device.screenshot, tap=tap, swipe=swipe,
    actor=BattleActor(tap, swipe, policy=HeuristicPolicy()),
)
# 测试：
actor = BattleActor(tap, policy=HeuristicPolicy.from_turn(FakeTurn()))
assert actor.policy is not None
# 无 actor.turn
```

`python -m fgo scene --dry` / `--replay` 语义不变（replay 仍 `honor_stop=False`，只为分类）。

### 以后：刷本（新，唯一构造）

```python
tpl = load_template(args.template)
policy = ScriptTurn(tpl)
actor = FarmWalkActor(
    tap, swipe, policy=policy,
    support=load_support_config(args.support),
    loops=args.loops,
)
loop = SceneLoop(screenshot, actor=actor, honor_stop=True, ...)
```

没有 `nav="farm"`，没有「实现时再选」。

### 以后：编辑器

见 §5。不暴露 Device / `Turn` / 截图。

### 明确不出现的接口

```python
skill_mode: Literal["off", "all", "script", "auto"]
use_sim_planner: bool
LiveBattlePolicy.plan_skills()
BattleActor(..., nav="farm")
```

`INTENDED[BATTLE_SKILL]` 仍是 `"dispatch_skill"`（`fgo/scene/policy.py`）。刷本 `act.name` 可以是 `farm_done` / `farm_desync` 等，不改界面表。

---

## Data Model Changes

无数据库。新增磁盘 JSON。

| 路径 | 生命周期 | 谁读 |
|---|---|---|
| `config/farm/<slug>.json` | 用户创建，gitignore | 仅 `farm` 与 `farm-editor` |
| `config/farm/_last.json` | 编辑器 UI：`{"slug","tab"}` | **仅编辑器** |
| `fgo/data/farm/example.json` | 仓库示例 | `GET /api/examples/example`；测试用路径加载 |

### 迁移

- 旧 `main` `config/teams/*.yaml` + `skill_script` **不迁移**。
- 不读旧 `navigation.skill_mode`。
- `SERVANT_DATA` 不改；刷本不依赖它。
- 不引入 PyYAML。

### `.gitignore`

```
/config/farm/
!/config/farm/.gitkeep
```

---

## Alternatives Considered

### A. 一个 `Turn` 里加 `mode=`（否决）

正好是旧 `LiveBattlePolicy.plan_skills` 的再现。主线热路径会出现模板字段。**否决。**

### B. FGA 字符串作为源文件 + 主线也可选挂脚本（否决）

字符串汤难校验；挂在 scene 上会再变成混合器。文本只做视图。**否决。**

### C. 刷本单独循环（部分否决）

断线 / 弹窗 / 结算会分叉。**否决独立循环；接受独立入口。**

### D. 脚本耗尽后切启发式放技能（否决）

3T 故意留的技能会被类型 1/4/5/6 打光。**否决。**

### E. React/Vite SPA（否决 v1）

本仓库没有 JS 构建链。**否决。**

### F. 刷本靠 OCR 半路对齐脚本（否决 v1）

`get_stage()` 默认 1，`stage_turn` 无视觉真相。**否决。** 以后若做必须是显式 `--from-wave`，且仍禁止倒灌启发式。

### G. JSON 源文件 vs YAML（**采用 JSON**）

- YAML：手改稍好看，但 `requirements.txt` 无解析器；为模板加 PyYAML 与 K8「stdlib」不一致；自研 YAML 子集不值得。
- JSON：`json` 已在 `cli.py` / `SupportConfig` 使用；编辑器网格本来就是 JSON；API 与磁盘同一形状。
- **选择 JSON。** FGA 文本视图覆盖「想手打作业」的人。

### H. F0 单场 `farm_done` vs 默认循环到 AP 空（**采用单场**）

- 循环到 AP 空：更像 FGA 周回，但现 `WalkActor` 会在 RESULT→SUPPORT 自动开下一场，F0 尚未处理苹果 / 助战耗尽 / 战败重开，默许循环等于把 F2 范围偷渡进来。
- 单场：验收「Policy 缝 + 一场 3T」足够；`--loops N` 给显式多场，默认 1。
- **选择单场。** 无限周回是 F2，且必须先改 `STOP_SCREENS`。

---

## Security & Privacy Considerations

| 威胁 | 严重度 | 缓解 |
|---|---|---|
| 编辑器绑在 `0.0.0.0` | 中 | 默认 `127.0.0.1`；非本机绑定打印警告 |
| `PUT /api/templates/../../etc/passwd` | 高 | slug 白名单；写入根 `config/farm/` 且 `is_relative_to` |
| 网页触发 ADB | 高 | 编辑器不 import Device |
| 模板被主线误执行 | 高 | 绑定只在 `farm`；scene 无 flag |
| 把 FGA / FGO-py 源码粘进仓库 | 高 | 自研 schema；`Turn` 走已移植文件 |
| 账号风险 | 已有声明 | 只截屏+点击 |

---

## Observability

logger：`fgo.battle`、`fgo.farm`。tick 行仍走 `fgo.scene`。

| 事件 | 级别 | 字段 | 谁打 |
|---|---|---|---|
| 进程启动 | INFO | `policy=heuristic\|script template= path= loops=` | CLI |
| `begin_turn` | INFO | 主线：`turn stage servants`；刷本：`wave= stage_turn= line=W{i}T{j}`（**不用 battle_turn 当 W/T**） | Policy |
| `farm.script_exhausted` / `farm.desync` | WARNING | `ocr_stage ocr_turn` | ScriptTurn |
| `farm.skill_skipped` | INFO | `slot skill reason=not_ready` | ScriptTurn |
| `stop=farm_*` | WARNING | 落 PNG 到 `artifacts/` | SceneLoop |
| 主线 tick | INFO | **禁止** `template=` | scene |

回归信号：主线日志出现 `fgo.farm` logger。

---

## Rollout Plan

不挡 `story-and-battle.md` P0–P2。

| 阶段 | 对主线的影响 | 回滚 |
|---|---|---|
| P0–P2 | 无 farm，或只有 Heuristic 适配 | — |
| PR-Policy | `BattleActor` 改注入；测试锁行为 | revert；`Turn` 不动 |
| F0 | 新入口；scene 零 import farm | 删子命令 |
| F0.1 编辑器 | 独立进程 | 停进程 |
| F1 Free HOME | 只影响 farm 的 HOME | 退回 F0 |
| F2 苹果 / 多轮 / 重开 | **改 `STOP_SCREENS` / `stop_reason`**，按入口分支；主线仍一败即停、AP 空即停 | 默认停 |

入口本身就是开关。禁止 `Turn.__init__` 读环境变量切脚本。

---

## Risks

| 风险 | 严重度 | 缓解 |
|---|---|---|
| `get_stage()` 默认 1，第 2 波被当成第 1 波 | 高 | 首帧必须 stage=1；此后只允许 +0/+1。**不用** `get_stage_total()`（同样默认 1）。不倒灌启发式 |
| 文本 `4/5/6` 被理解成 KEYMAP 卡 | 高 | JSON 禁用；UI 双标 |
| DIALOG 插入导致启发式丢快照 | 中（主线已知） | 保持现状；刷本 overlay 不 reset。见 §2.3 |
| `BattleActor` 重构弄坏主线点技能 | 高 | PR 1 先着陆；测 `actor.policy` |
| 换人确认键 `Z` 与实机不符 | 中 | F0 示例不含 OC；PR 5 只测顺序；标定后改常量表 |
| FarmWalk 误点主线 NEW | 中 | `STORY_MAP` 直接停 |
| F2 作者只改 Actor 去吃苹果 | 中 | §8 写明必须改 `STOP_SCREENS` |
| 旧用户要 `skill_mode=all` | 低 | 不提供 |

---

## Open Questions

已在本文拍板、不再悬空：F0 单场（K13 / Alternative H）；`--on-exhausted` CLI 覆盖（§3.2）；换人槽 `T–P` + 确认 `Z` 暂定（§2.4）；JSON 源文件（K4 / G）。

仍可以后再选、不挡 F0：

1. **助战筛选是否写进模板。** v1 否，继续 `SupportConfig` / `--support`。
2. **P0 目标服**仍默认 CN。编辑器不按服分模板。
3. **F1 Free / 日常探针**的具体模板图，等做 F1 再采。

---

## Alignment with `docs/design/story-and-battle.md`

本文是该文件的**后期附加**，不改 P0–P2 完成标准。

| 原文档 | 本文 |
|---|---|
| §1 主线不做 3T DSL | 维持。3T 只活在 `fgo.farm` + `farm` 入口 |
| §2 砍掉主线 Atlas sim | 维持 |
| §3 `BattlePolicy` 只在 `BATTLE_*` 进入 | 落实为 Protocol（含 `take_stop`） |
| §4 刷本挂同一张表，只改 HOME | `FarmWalkActor._home`；F0 误入即停 |
| §6 主线用启发式 | 维持 |
| §8 P5「切 Policy」 | 切的是入口，不是运行时 enum |
| §12 只截屏+点击 | 维持 |

### 分期

| 期 | 目标 | 验收 | 不做 |
|---|---|---|---|
| **P0–P2** | 主线走路 + `Turn` | 当前章连续过战斗节点 | 任何模板 |
| **P-policy** | `BattlePolicy` + `HeuristicPolicy` | 现有测试全绿；`scene --help` 无 `--template` | 脚本 |
| **F0** | `ScriptTurn` + `FarmWalkActor` + `python -m fgo farm --template` | 从助战/编队打完**一场** → `farm_done`；无模板 exit 2；`scene` 不读该文件 | 网页、Free 地图、默认周回 |
| **F0.1** | `farm-editor` | 本机新建/保存/预览 | 镜像、素材停 |
| **F1** | HOME → Free | 从 HOME 进指定日常/Free | 主线地图当 Free |
| **F2** | 苹果 / `--loops` 默认提高 / 战败重开 | 改 `STOP_SCREENS`；主线仍一败即停 | 开关泄漏到 scene |

---

## References

- 主线设计：`docs/design/story-and-battle.md`
- 决策核：`fgo/battle/turn.py`
- 战斗胶水：`fgo/scene/battle.py`（`apply` 的 `tap is None` 短接、`battle_turn`、`_IN_FIGHT`）
- 界面表：`fgo/detect/screens.py`；`fgo/scene/loop.py`；`fgo/scene/policy.py`（`STOP_SCREENS`）
- 视觉：`fgo/detect/detect.py`、`fgo/detect/battle.py`（`get_stage` 默认 1；`is_battle_anim` 恒 False）
- KEYMAP：`fgo/device/keymap.py`（`T–P` 换人槽，`Z` 确认暂定，`Q/W/E/R` 御主，`6–8` 宝具）
- 入口：`fgo/cli.py`（`scene --replay` 的 `honor_stop=False` 不得抄到 farm）
- 现有 JSON 配置：`fgo/support/config.py` `load_support_config`
- 测试锚点：`tests/test_battle.py`、`tests/test_scene_battle.py`
- 旧 `main` `1ada7bc` `core/battle/live_policy.py` ——反面教材

### Doc errata（`story-and-battle.md` 相对 `turn.py`）

1. **§6.1 缺类型 0。** `_dispatch_one` 在 `skill_type` 不是 1–9 时返回 `None`。应补：`0 | 不自动放 | 永远 skip`。类型 4/5/6 同一分支返回 `0`。治疗 HP&lt;6600；类型 9 = 敌 NP 满 **或** 自身 HP&lt;3300；类型 8 仅敌 NP 满。
2. **§6.2「识别失败 → 全放技能」与源码相反。** `servant[i][0]` 为假则不放；`test_unknown_servants_degrade` 断言 `[]`。正确退化：**不放技能 + 颜色 5P3**。「全放」是旧 `skill_mode=all`。
3. **宝具门槛（与源码同构）：**
   - `allow_area = last_stage or (living > 1 and sum_hp > 12000)`
   - `allow_single = last_stage or (max_hp > 23000 + 8000 * len(hougu_area))`
   - `last_stage` **短路跳过** HP 条件，不是「last_stage 也要过 12000」。
   - 辅助宝具优先。这些只属于启发式，刷本不得隐式加塞。
4. **御主/换人。** 上游 Turn 注释掉；P0 跳过正确。它们属于刷本 `SkillAction`。

---

## PR Plan

每条可独立审查、独立合并；主线测试保持绿色。

### PR 1 — 抽出 `BattlePolicy`，主线行为不变

- **标题：** `battle: introduce BattlePolicy and HeuristicPolicy adapter`
- **影响：** `fgo/battle/policy.py`（新）、`fgo/battle/__init__.py`、`fgo/scene/battle.py`、`tests/test_scene_battle.py`
- **依赖：** 无
- **内容：** `SkillAction` + Protocol（含 `take_stop` / `allows_mid_fight`）+ `HeuristicPolicy.from_turn`。`BattleActor` 改持 `policy`，删除 `self.turn`。`apply` 按 §2.2：**唯一**一处 `battle_turn += 1` / `begin_turn`（守卫 `_turn_opened`）；`_skill` 禁止再开回合；`tap is None` 之前拉第一次 `take_stop`，`skill_actions` 后再拉一次。测试改为 `from_turn(FakeTurn)`，`test_two_skill_ticks_same_turn` 仍断言 `begin_turn` 一次。`Turn` 三元组 API 与 `tests/test_battle.py` 不动。不加 CLI flag。

### PR 2 — 抽出 `pick_command_order`（仅打分段）

- **标题：** `battle: extract pick_command_order for shared 5P3 scoring`
- **影响：** `fgo/battle/cards.py`、`fgo/battle/turn.py` `select_cards`、`tests/test_battle.py`
- **依赖：** 无（可与 PR 1 并行）
- **内容：** 抽出约 186–223 行的 `evaluate` + 排列，**不要**抽出 146–185 的宝具门槛。`card_groups` **必须**进 `fgo/battle/cards.py`（PR 4 禁止 import `Turn`）。`Turn._card_groups` 改为调用它，hint 仍用场上 id。`pick_command_order` 允许 `target<0`（打分视作槽 0）。断言与 `test_support_np_leads` / `test_command_cards_only` 相同。

### PR 3 — Farm schema + 加载器 + 文本互转 + import-lint

- **标题：** `farm: add fgo.farm/v1 JSON schema and FGA-like text view`
- **影响：** `fgo/farm/schema.py`、`fgo/farm/text.py`、`fgo/data/farm/example.json`、`tests/test_farm_schema.py`、`tests/test_farm_import_lint.py`、`.gitignore`
- **依赖：** PR 1（`SkillAction` / `compile_turn`）
- **内容：** §4.1 的类型（含 `notes` / `nav_home`）、未知键忽略、`load_template` 查找顺序、错误类型。示例**不含**换人。非法 slug / 越界 / `.yaml` 后缀要有测试。**本 PR 装上** import-lint：`fgo.scene` / `fgo.battle.turn` / `fgo.cli` 顶层不得 `import fgo.farm`。

### PR 4 — `ScriptTurn`（纯决策）

- **标题：** `farm: ScriptTurn cursor and fail-safe desync`
- **影响：** `fgo/farm/script.py`、`tests/test_farm_script.py`
- **依赖：** PR 1、PR 2、PR 3
- **内容：** §4.3 状态机。FakeVision：W1 提前死 → W2T1 不是 desync；忽略 `begin_turn` 的 `turn` 参数；`DIALOG` 不在本 PR（无 Actor）。`take_stop` 实现。禁止 import `Turn` / `SERVANT_DATA`。`target` 省略为 `-1`。

### PR 5 — Actor 执行四种 `SkillAction.kind`

- **标题：** `scene: execute master/OC/enemy SkillActions`
- **影响：** `fgo/scene/battle.py`、`tests/test_scene_battle.py`
- **依赖：** PR 1
- **内容：** 只接线 §2.4 点击表（`T–P` + 暂定 `Z`）。用假 Policy 吐 `order_change` 测点击顺序，**不**测实机；可不进 F0 示例。半路拒绝 / `FarmWalkActor` **不在本 PR**。

### PR 6 — `FarmWalkActor` + CLI `farm`

- **标题：** `cli: add python -m fgo farm --template`
- **影响：** `fgo/farm/nav.py`、`fgo/cli.py`、`README.md`、`tests/test_farm_cli.py`、`tests/test_farm_nav.py`
- **依赖：** PR 4、PR 5
- **内容：** `class FarmWalkActor(BattleActor)` 按 §7.1：`_settling`、`FRIEND_REQUEST` 必须点拒绝、`UNKNOWN` 不算离开结算、`farm_done` 先于 SUPPORT；HOME 一律 `farm_home_skip`。CLI 旗标表见 §3.2；无参手动校验 exit 2；`--replay` 用 `honor_stop=True`。构造写死 `FarmWalkActor(...)`。合并条件另含：`python -m fgo scene --help` 不含 `--template`；`python -m fgo farm` 无参 exit 2；主线 log 无 `template=`。

### PR 7 — 本地 `farm-editor`

- **标题：** `farm: localhost static editor for 3T templates`
- **影响：** `fgo/farm/editor/`、`fgo/cli.py` `farm-editor`、`tests/test_farm_editor.py`
- **依赖：** PR 3
- **内容：** §5 API。PUT 创建目录。示例走 `/api/examples/example`。路径穿越测试。不 import `Turn` / Device。

### PR 8 — F1 Free HOME（可更晚）

- **标题：** `farm: HOME navigates to free quest instead of story banner`
- **影响：** `fgo/farm/nav.py`、`fgo/detect/probes.py`、模板 `nav.home`
- **依赖：** PR 6
- **内容：** 只改 farm 的 HOME。误入 `STORY_MAP` 仍停。主线 `_home` 一行不改。

每条 PR 合并条件：`python -m unittest` 现有 suite 全绿；PR 3 起 import-lint 绿。
