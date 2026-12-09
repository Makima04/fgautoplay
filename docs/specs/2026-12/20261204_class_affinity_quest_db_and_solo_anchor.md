# Spec: 完整职阶相性表、本地敌方职阶库补全与数据驱动单挑/特殊战术 (`SoloAnchor`)

- **关联 Linear Issue**: `SAK-13` (`rc:battle-vision`)
- **日期**: 2026-12-04

## 1. Goal（目标）
1. **补全 FGO 职阶相性表（攻防双向）**：
   - 将可操控特殊职阶 `UnBeast`（`class_id = 15`，如 `#444 U-奥尔加玛丽`）与常规可操控 `Beast`（`class_id = 14`，如 `#377 德拉科`）分离。
   - 新增敌方兽阶常量与相性：`Beast I`（`20`，盖提亚/魔神柱）、`Beast II`（`21`，提亚马特）、`Beast III`（`22`，杀生院/迦摩）。
   - 在 `fgo-battle` 中提供 `defensive_class_mul(defender_class, enemy_class)`，与 `class_advantage_mul` 一同接入 `SupportConfig::score_row` 与 `counter_support_tab`，彻底杜绝选出被敌方职阶攻防双克制的助战（例如面对 `Beast I` 盖提亚时 `UnBeast` 攻击 0.5×、受击 1.5×）。
2. **补全本地主线关卡敌方职阶数据库**：
   - 增强 `tools/sync_quest_waves.py`，从 Atlas Academy API 同步全 30 章主线关卡的 `enemy_class` 字段到 `data/quests/main/*.json`。
   - 补全 `data/quests/main/0108_终局特异点.json` 中魔神柱与盖提亚的真实 `enemy_class`（`20` = Beast I）、波次 HP（如 `未来 (1/2)` `1,500,000`）以及数据驱动的 `tactic` 配置。
   - `QuestIntelBank` 直接从 `data/quests/main/*.json` 加载 `enemy_class` 与 `tactic`，零硬编码关卡名/从者 ID。
3. **数据驱动特殊关卡战术（`QuestTactic::SoloAnchor`）**：
   - 基于真机实测流程（已于 `队伍编队 II` 验证），在 `data/quests/main/*.json` 中通过声明式 `tactic` 字段描述「前 3 送死 + 第 4 助战单挑」战术（目标助战职阶、偏好从者名、目标槽位 `support_slot = 3`、可选预设队 `party_preset`）。
   - 助战选择阶段优先切换至战术指定职阶页并加权偏好从者（如雪城赫拉克勒斯）；编队确认阶段通过实测坐标与手势（`队伍编成`/`变更配置` 拖动交换槽位 + `决定`）自动将 `+ 助战` 移至目标槽位。

## 2. Prior Art（先例调研）
- **Mooncell / Atlas Academy FGO 职阶相性表**：区分 `Beast I`（对三骑士攻 2.0×/受 1.0×，对四骑士+AE 攻 0.5×/受 2.0×，对复仇者攻 1.0×/受 2.0×）、`Beast II`（全等倍）、`Beast III`（对 AE 攻 1.0×/受 1.5× 等）与 `UnBeast`（对常规 `Beast` 攻 0.5×、受 1.5×）。
- **Fate-Grand-Automata (FGA) / FGO-py**：支持按预设队伍号（Party Index）切换与助战偏好过滤，但缺少基于关卡敌方职阶数据库自动判定克制及自动拖动交换助战槽位的能力。本方案将两者统一为声明式 JSON 驱动。

## 3. Scope & Non-Goals
- **Scope**:
  - `rust/crates/fgo-battle/src/skill_effects.rs`、`lib.rs`
  - `rust/crates/fgo-scene/src/support.rs`、`quest_intel.rs`、`formation.rs`、`loop_runner/map_nav.rs`、`loop_runner/mod.rs`
  - `tools/sync_quest_waves.py`、`data/quests/main/*.json`
- **Non-Goals**:
  - 不在 `fgo-battle` 战斗求解器内编写针对特定从者或特定 Boss 的硬编码技能顺序规则（遵守 AGENTS.md Rule 1）。
  - 不修改用户原有的 `队伍编队 I`。

## 4. Acceptance Criteria（验收标准）
1. `class_advantage_mul` 与 `defensive_class_mul` 单元测试覆盖 `UnBeast`、`Beast I/II/III`、三骑士、四骑士、AE、Avenger、Berserker 攻防倍率。
2. `SupportConfig::score_row` 单元测试验证面对 `Beast I` 时 `#444 U-奥尔加玛丽` 分数被大幅扣减且不触发 `SMART_PICK_THRESHOLD`，而克制从者/雪城 B 叔得分领先。
3. `QuestIntelBank` 单元测试验证从 `0108_终局特异点.json` 正确读取 `enemy_class = Some(20)` 与 `QuestTactic::SoloAnchor`。
4. `formation` 单元测试使用模拟 `DeviceIo` 验证 `SoloAnchor` 自动检测 `+ 助战` 槽位并执行拖动换位与确认流程。
5. `cargo check --release -p fgo-gui` 0 警告，目标单元测试全部通过，更新并关闭 Linear `SAK-13`。
