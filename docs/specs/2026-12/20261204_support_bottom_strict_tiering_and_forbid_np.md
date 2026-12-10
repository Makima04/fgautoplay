# Spec: 助战真·滑底检测、特定关卡严格分档寻人与盖提亚禁宝具策略

- **关联 Linear 任务**: `SAK-14`（`problem:root-fix`）
- **日期**: 2026-12-04

## 1. 目标与问题 (Goal)
1. **助战列表真·滑到底部再刷新**：消除固定 `max_scrolls_per_refresh = 8` + 短步长 `267px` 导致列表未到底即提前刷新的问题（见 `logs/latest.log` `T009–T043`）。
2. **特定关卡严格寻人不换人、支持同从者分档降级**：在配置了 `prefer_servants` 的特定战术关卡（如 `SoloAnchor` 寻赫拉克勒斯）中，**禁止降级选非目标从者或回退 `first`**；允许同目标从者从第 1 轮高配（`Lv.120 + 5宝 + 10/10/10`）在第 2 轮起放宽等级至 **`Lv.100 + 5宝 + 10/10/10`**（仍容忍 FGO 技能轮播单帧 `sk?`）。
3. **修复 `［Alter］` 括号归一化错配**：OCR 识别的 `阿周那 ［Alter］` 因方括号 `[]` 与库中六角括号 `〔〕` 不一致，错误回退为 `#84` 弓周那而非 `#247` 狂周那。
4. **物理优先的客观敌方宝具耐性建模（零硬规则）**：遵循 `AGENTS.md` Rule 1，不写 `forbid_np` 硬禁规则；而是在 `data/quests/main/0108_终局特异点.json` 的 150w 盖提亚关卡录入客观 FGO 机制——「否定召唤 (`Nega-Summon`)」前 3 回合 100% 宝具耐性（`enemy_np_resist_pct: 100, enemy_np_resist_turns: 3`），接入 `SimEnemy` / `BattleSimEnv` / `turn/mod.rs`。前 3 回合宝具伤害折损为 0 时策略机自然放弃宝具改出红链，第 4 回合耐性到期后自动恢复释放宝具。

## 2. 开源方案调研 (Prior Art)
- **hgjazhgj/FGO-py (`isListEnd`)**：基于右侧滚动条滑块贴底像素 + 翻页前后画面对比判断是否到达列表底部，避免硬编码翻页次数。
- **Fate-Grand-Automata (FGA)**：区分翻页/刷新上限与严格目标防错选策略，防止在严格模式下误点无关助战。
- **采用思路**：结合真机样本实测（`artifacts/raw/08_support.png`、`logs/test_support.png`：滑块轨 `x∈[1245..1264], y∈[175..705]`），实现「滚动条贴底 + 左侧卡片区帧差停滞」双信号到底检测，并扩大单次有效滑动幅至 `y: 610 → 230`（约 2 行，保留重叠防漏行）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/support.rs`（滚动参数、滚动条贴底检测、卡片区帧差检测、严格分档判定）
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`、`map_nav.rs`（双信号到底判定、严格不换人分档寻人、停机保护）
  - `rust/crates/fgo-battle/src/skill_effects.rs`（`normalize_name` 剥离各类括号）
  - `data/quests/main/0108_终局特异点.json`、`rust/crates/fgo-scene/src/quest_intel.rs`（`SoloAnchor.forbid_np`）
  - `rust/crates/fgo-battle/src/policy.rs`、`sim_env.rs`、`turn/mod.rs`、`rust/crates/fgo-scene/src/loop_runner/battle_vision.rs`、`battle_exec.rs`（`is_np_forbidden` 全链路接入）
- **不改（Non-Goals）**：
  - 不编写任何 `if servant_id == ...` 的从者硬编码战斗规则。
  - 不改动普通非战术关卡的自动编队或非助战页面识别逻辑。

## 4. 接口与状态契约 (Design Contract)
- `SupportConfig::default()`：`scroll_start=(467, 610)`，`scroll_end=(467, 230)`，`scroll_duration_ms=800`，`max_scrolls_per_refresh=24`。
- `support_scrollbar_at_bottom(frame) -> Option<bool>`：无可见滚动条（含空白单测帧）返回 `None`；有滚动条时 `max_thumb_ly >= 682` 返回 `Some(true)`。
- `support_list_card_diff(prev, cur) -> Option<f64>`：仅采样左半卡片区 `x∈[60..680], y∈[200..690]`（避开右侧 1.5s 轮播技能区），平场单测帧返回 `None`。
- `QuestTactic::SoloAnchor`：新增 `#[serde(default)] pub forbid_np: bool`。
- `BattleVision::is_np_forbidden(&self) -> bool`（默认 `false`）：为 `true` 时 `BattleSimEnv` 将全员 `np_sealed_turns = 99`，`turn/mod.rs` 与 `FrameBattleVision` 强制 `is_hougu_ready() == [false; 3]`。

## 5. 验收标准 (Definition of Done)
- [ ] 单测：`08_support.png` / `test_support.png` 顶部滚动条返回 `Some(false)`，合成底端滚动条返回 `Some(true)`，空白帧返回 `None`。
- [ ] 单测：严格 `SoloAnchor` 模式下第 1 轮（`refresh=0`）跳过 Lv.100 B 叔与非目标 Lv.120 助战，滑到底后刷新；第 2 轮（`refresh>=1`）命中 `Lv.100 + 5宝 + 10/10/10` 赫拉克勒斯并选中，若彻底耗尽绝不降级选其他从者。
- [ ] 单测：`lookup_servant_id_by_ocr("阿周那 ［Alter］", "berserker") == Some(247)`。
- [ ] 单测：`forbid_np = true` 时，满 100%+ NP 从者在 `LookaheadPolicy` 与 `select_cards` 中永不选出宝具键 `'6'/'7'/'8'`。
- [ ] `cargo test --workspace` 全绿，编译无新增警告。
