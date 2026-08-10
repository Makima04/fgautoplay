# 下一步计划

> 更新于 2026-08-10。P0 实机闭环 + P1 加速 + P2 主线链路已落地主路径。
> **界面层 ScreenClassifier 已接入**（主线再跑前的 P0 基础设施）。

## 已完成

| 项 | 说明 |
|----|------|
| ATK/HP 来源 | 编队卡面（含礼装），不再读详情页 |
| 数值 OCR | `pponnxcr` 整栏分槽 + 模板/Tesseract 兜底 |
| 空槽 | `_is_empty_card`，全链路跳过 |
| 详情技能 | 仅「持有技能」段；自机长按 / 助战列表缓存 |
| P0 闭环 | `read_party_details_once` → YAML → `simulate_battle`（live ATK/HP） |
| P1 SIFT | 粗筛描述子磁盘缓存 + fine 多尺度会话缓存 + 职阶预筛 + 自适应 topN/尺度 |
| P1 等级 | `parse_level_text`：「00级」→100（不伤 60级） |
| P1 卡宽 | `DEFAULT_CARD.w` 285 → 298 |
| P2 编队 | `StoryFlowController` 队伍确认读队 → `story_live.yaml` → 出击 |
| P2 战斗 | 前排技能点击 + 宝具光优先选卡 |
| P2 助战 | `collection` + `servants/all/{cno}_*` 脸补充；写出 `last_support_pick.yaml` |
| 界面状态机 | `core/vision/screen_classifier.py`：ScreenState + 优先级互斥；`StoryFlow.tick` / Home / Battle 门禁 |

## 两层状态

1. **界面层** `ScreenState`：瞬时可观测（HOME / STORY_MAP / SUPPORT / FORMATION / PARTY_DIALOG / BATTLE_* / …）
2. **流程层** `StoryFlowController.phase`：业务进度（boot→home→map→setup→battle→result）

规则：界面驱动动作；UNKNOWN 只安全等待/关闭；禁止多套 `is_xxx` 分叉决定点击。

```bash
# 分类器回归（debug 截图）
.venv/bin/python scripts/test_screen_classifier.py
```

## 可选后续

- 详情 skill3 OCR 仍偶发漏读：继续滚 / 分栏 ROI  
- 助战角标仍有假阳性时再调 HSV  
- 战斗技能：按 CD / 目标智能释放（现为全开简化）  
- SIFT fine 灰度也做 mmap 缓存，进一步压冷启动  
- 把 `StateDetector` / FSM `State` 与 `ScreenState` 进一步对齐  
- 分类器模板匹配加 ROI / 缓存，压每 tick 耗时  
- 再实机 `run_story` 验证助战→编队→战斗 

## 不要做

- 不要从详情页读 ATK/HP（礼装加成不对）。  
- 不要把 `assets/debug/` 当资料库（gitignore，随时可清空）。  
- 不要提交 `tools/platform-tools/`、全量 `servants/all/*/` 二进制、`assets/cache/*.pkl` 可选。

## 关键命令备忘

```bash
# 编队只读身份+卡面数值
.venv/bin/python scripts/read_formation_once.py

# 编队 + 详情技能（需停在队伍确认）
.venv/bin/python scripts/read_party_details_once.py \
  --out-team config/teams/p0_party_detail_live.yaml --quest 1000511 --phase 1

# 用 YAML 模拟
.venv/bin/python scripts/simulate_battle.py --team config/teams/p0_party_detail_live.yaml

# 主线自动（含编队读数 / 技能 / 宝具优先）
.venv/bin/python scripts/run_story.py --max-ticks 200
```
