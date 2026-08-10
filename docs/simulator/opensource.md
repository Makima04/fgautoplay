# 开源战斗模拟器：借鉴与边界

本文说明完整战斗引擎从社区项目 **学什么概念**、**绝不复制什么代码**。  
（技术笔记，非法律意见。）

---

## 1. 一句话

**公开规则与 Atlas 公式对齐社区权威；Chaldea / 旧 FGOSimulator 等 AGPL 产品只作架构参考书，不进仓库、不「翻译粘贴」实现。**

本引擎在 Python 侧 **独立重实现** 卡组、状态机、buff、敌伤与规划；伤害 / NP / 星只走自研 `core/battle/formulas.py`。

---

## 2. 对照总表

| 项目 | 许可 / 状态 | 范围 | 本仓库用法 |
|------|-------------|------|------------|
| [Chaldea Laplace](https://github.com/chaldea-center/chaldea) | **AGPL-3.0**，活跃 | 完整交互式战斗模拟 | 分层思路参考；**禁止** vendoring / 结构照搬 |
| [SharpnelXu/FGOSimulator](https://github.com/SharpnelXu/FGOSimulator) | 归档，并入 Chaldea | Effect / Buff / Condition 模型 | **概念**可学：效果→状态→结算 |
| [maketakunai](https://maketakunai.github.io/) NP calc | 前端计算器 | 单次宝具填表 | 数字交叉验证 |
| [gakiloroth 3T sim](https://gakiloroth.github.io/) | 前端 3T | NP 循环，无完整 15 卡 | refund 思路对照 |
| [atlasacademy/fgo-docs](https://github.com/atlasacademy/fgo-docs) | 文档 | 伤害等权威口径 | **公式权威** |
| FGA / FGO-py 等 | 自动化 | 截图点按 | 仅 autoplay 路径同类；**不是** sim |

---

## 3. 我们重实现的概念（非源码）

以下来自社区通识与公开文档，在本仓库用 **自己的类型与模块** 落地（见 [`architecture.md`](architecture.md)）：

| 概念 | 本仓库落点 | 不做什么 |
|------|------------|----------|
| 战斗状态机（波次→回合→阶段） | `sim/engine.py` + `state.py` | 不移植 Dart/C# 状态图代码 |
| Effect → Buff → 公式字段 | `effects.py` / `buffs.py` → `formulas.DamageInput` | 不复制 AGPL 的 Buff 类层次与注释 |
| Condition（职阶/特性/HP…） | 渐进自研；Partial | 不整文件搬运条件 DSL |
| 15 卡组 / 发 5 选 3 / Brave Extra | `deck.py` + `combat.py` | 不依赖外部模拟器运行时 |
| 敌方可选逻辑 | `enemy.py`（充能 + 粗技能 + 公式反演） | 不嵌入 Laplace 敌 AI |
| 关卡驱动 | Atlas Nice 导出 JSON + `loader.py` | 只用数据，不用对方打包器 |

**公式权威**固定为 fgo-docs + NiceConstant / 相性表，中文映射见 [`docs/formulas/combat.md`](../formulas/combat.md)。

---

## 4. 许可证红线

| 做法 | 是否允许 |
|------|----------|
| 阅读 Chaldea / 旧 FGOSimulator 的公开架构与文档 | 可以 |
| 将 AGPL 源码拷入仓库，或大段「翻译」仍保留其结构/标识符/注释 | **禁止** |
| 按公开规则与 Atlas 公式在 Python **独立实现** | 可以 |
| 使用 Atlas Nice API **导出 JSON 数据** | 可以（遵守其使用说明） |
| 以 AGPL 模拟器为 git 子模块并进发布物 | **避免**（传染与合规成本） |

原则：**不 vendoring AGPL；规则与公式自研自测。** 若将来必须链接 AGPL 组件，需单独评估整包许可证——当前默认 **不引入**。

---

## 5. 与 autoplay 的分工

| 路径 | 类似项目 | 本仓库 |
|------|----------|--------|
| 真机自动化 | FGA、FGO-py | 视觉 + 状态机 + `scorer`/`selector` |
| 离线数值 | Laplace 类 | `core/battle/sim/` + `formulas` |

模板与 ROI 可参考第三方 **资源与流程**；战斗内核与 AGPL 实现隔离。

---

## 6. 自己建设清单（完整引擎）

| 模块 | 说明 |
|------|------|
| Python 状态与卡组 | 15 卡、3 回合重洗、死替、目标锁 |
| Buff / 效果引擎 | 回合·次数·净化；常用 function 映射 |
| 攻击与星 | 3 卡 + Extra、逐 hit OK、吸星暴击 |
| 敌方 | 默认吃伤、充能、粗技能 |
| 规划与 CLI | 贪心/搜索、多 seed、`simulate_battle.py` |
| 与 autoplay 共享公式 | 禁止第二套伤害乘法 |

细节与实现状态：[`mechanics.md`](mechanics.md)。  
包布局与回合序：[`architecture.md`](architecture.md)。
