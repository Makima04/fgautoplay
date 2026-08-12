# 从者技能图标

来源：[Atlas Academy](https://atlasacademy.io) `static.atlasacademy.io/{region}/SkillIcons/`

由 `scripts/fetch_servant_skill_icons.py` 生成。

## 布局

```
skills/
  atlas/                 # 全局去重 skill_XXXXX.png
  by_servant/
    355_berserker/
      meta.json          # skillId / name / atlas 映射
      skill_1.png
      skill_2.png
      skill_3.png
  index.json
```

- 每个从者取 **强化后** 技能（同 `num` 取最大 skill id）
- 多个从者可共享同一 atlas 图标（如通用「加攻」）

## 代码

```python
from core.data.skill_icons import resolve_servant_skill_icons
from core.battle.skill_vision import SkillBarLocator

info = resolve_servant_skill_icons(355)
paths = info.as_list()  # [skill_1, skill_2, skill_3] Path

# 战斗定位：先找底栏 3 个从者锚点（职阶金框），再按偏移推技能
loc = SkillBarLocator()
loc.refresh_layout(screenshot)  # 锚点检测
hit = loc.locate(screenshot, servant_slot=2, skill_index=0, refresh=False)
# hit.x, hit.y, hit.usable, hit.method  # method=anchor_offset|fixed|...
```

**不靠技能图标认人**（同图标/双同从者会混）。主路径：

1. 底栏职阶金框 → 按 X 排序 = 前排左中右
2. `skill = 标定 skill_points + (锚点 - 参考锚点)`
3. sat/val 判冷却/空槽

Atlas 技能图仅可选邻域精修（默认关）。

## 重新拉取

```bash
.venv/bin/python scripts/fetch_servant_skill_icons.py --from-data --from-team config/teams/story_live.yaml
.venv/bin/python scripts/fetch_servant_skill_icons.py --collection 355 418
.venv/bin/python scripts/fetch_servant_skill_icons.py --all
```
