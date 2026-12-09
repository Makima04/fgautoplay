# Feature Spec: 同从者同立绘指令卡区分（助战 `+ 助战` / `SUPPORT` 角标约束）

> Date: 2026-12-04

## 1. 目标与问题 (Goal)
- 当我方自带从者与助战从者为同一从者且使用相同再临立绘（如双 C 呆、双杀狐、双奥尔加玛丽）时，原有 `match_card_groups_to_slots` 仅按指令卡头像像素聚类，会把自带卡与助战卡合并到同一槽位，导致 Brave Chain 误判以及单拐 Buff / 不同礼装下的选卡伤害计算偏差。
- 本需求利用 FGO 战斗界面与选卡界面的 `+ 助战` / `SUPPORT` 角标，在指令卡归属聚类阶段硬性隔离助战卡与自带卡，实现同从者同立绘 100% 精准区分。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata (FGA)`（选卡阶段识别指令卡 `Support` 角标并与普通从者隔离）、`hgjazhgj/FGO-py`（Issue #38 同卡面冲突问题及 `friend_mark.png` 在 `187 + 318*pos, 394..412` 的前排助战标记定位）。
- **采用/借鉴的核心思路**：
  1. `BattleSkill` 阶段：优先采用编队扫描记录的 `frontline_stats[pos].is_support`，中途接管时用 `friend_mark.png` + 白底红十字特征自动检测助战槽位（`detect_support_field_slot`）。
  2. `BattleCommand` 阶段：仅在存在同从者（同 ID 或前排头像距离 `< 0.16`）且已知 `support_slot` 时，触发一次单条裁剪带 `(0, 360, 1280, 520)` Vision OCR（识别 `"助战"` / `"SUPPORT"`）+ `friend_mark.png` 模板与白底校验作为兜底，零额外开销影响常规异从者队伍。
  3. `match_card_groups_to_slots_with_support`：将 `card_is_support == true` 的卡直接锁定到 `support_slot`，其余非助战卡只在 `slot != support_slot` 的槽位中聚类分配。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-detect/src/battle_vision.rs` & `lib.rs`：新增 `detect_support_field_slot`、`detect_support_command_cards`、`has_similar_field_portraits`、`match_card_groups_to_slots_with_support`。
  - `rust/crates/fgo-scene/src/loop_runner/battle_vision.rs`、`battle_exec.rs`、`mod.rs`：传递 `support_field_slot`，在 `peek_cards` 与 `step_battle_command` 启用助战卡区分。
- **不改（Non-Goals）**：
  - 不改动 `fgo-battle` 物理打分与选卡策略接口（`BattleVision::get_card_groups` 返回值契约不变）。

## 4. 验收标准 (Definition of Done)
- [x] 真机截图 `artifacts/raw/10_attack.png`：`detect_support_field_slot` 准确识别 `Some(2)`（3 号位助战伊吹童子），不误报 0/1 号位。
- [x] `fgo-detect` 单元测试：双同立绘从者（如 0 号位自带 C 呆 + 2 号位助战 C 呆，像素完全一致）下，`match_card_groups_to_slots_with_support` 精准把助战卡绑定到 2 号位、自带卡绑定到 0 号位、1 号位绑定到 1 号位。
- [x] `fgo-scene` 单元测试：`detect_support_cards_from_ocr_boxes` 正确把 5 张卡上的 `助战` / `+助战` / `SUPPORT` OCR 框映射到对应卡位 `0..5`。
- [x] `cargo test -p fgo-detect -p fgo-scene` 相关测试全部通过，且 `cargo check --release -p fgo-gui` 0 警告。
