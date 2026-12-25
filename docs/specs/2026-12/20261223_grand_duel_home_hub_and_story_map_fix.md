# [Root-Fix] Home / StoryMap 按模式穷举路由 + 冠位戴冠战大厅导航

## 1. 目标与问题 (Goal)
- 真机复现截图（2026-12-23，`FGA` 成员端接单 `戴冠战 · Caster`）：
  1. `Screen::Home` 仅特判了 `ChaldeaGate`，`GrandDuel` 静默跌入 `MainStory` 的 `tmpl_chapter_next=(1104,284)`，误点「终章 下一个」进入 `Ordeal Call`（奏章白地球）。
  2. `ocr_screen/mod.rs` 仅在 `ChaldeaGate` 下启用了 `match_chaldea_story_map`，且 `apply.rs` 的 `Screen::StoryMap` 也仅特判 `ChaldeaGate`，导致 `GrandDuel` 在白地球上判为 `Unknown` 并触发 `unknown_close`。
  3. 实机点击 `冠位戴冠战` 后进入职阶轮播大厅（`grand_duel_hub.png`），此前无该界面识别与职阶选择逻辑。
- Linear 查重：`rc:ocr-gap` 45 条、`rc:hud-misclick` 17 条，已超 3 次门槛 → 按架构根治（`problem:root-fix`）方案处理，禁止再加单点 `if` 补丁。

## 2. 开源方案调研 (Prior Art)
- 沿用显式有限状态机 + **穷举模式路由**（exhaustive `match nav_mode`），参考 Alas / MAA 声明式导航目标表思路：不同模式共用同一套 Banner 查找与双向滚动组件，禁止未知模式隐式回退到主线推图。
- 针对 Vision OCR 对 `Grand Duel （Caste.r］` 等花体字夹杂标点的噪声，采用仅保留 ASCII 字母的小写归一化（`"grandduelcaster"`）+ 职阶中文词，避免穷举错字表。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-scene/src/loop_runner/map_nav.rs`：抽取共享 `find_home_banner_in_ocr`，新增 `find_grand_duel_in_home_ocr` 与 `home_scroll_prefers_up_for_grand_duel`，并修正 `冠位戴冠战` 在 `home_scroll_prefers_up_for_chaldea_gate` 中错置于 `ABOVE_GATE` 的问题（实测位于 `迦勒底之门` 下方）。
  - `fgo-scene/src/ocr_screen/mod.rs` & `chaldea.rs`：
    - `Screen::StoryMap` 的 OCR 出口识别放开给 `ChaldeaGate | GrandDuel | FreeFarm`。
    - `Screen::QuestDetail`（`GrandDuel`）新增 `match_grand_duel_hub` 与 `grand_duel_hub_class_action`（识别 `返回` + `冠位戴冠战`/`Grand Duel` + 右下 `挑战` 按钮，按 `farm_quest_keyword` 匹配职阶或直点 `挑战`）。
  - `fgo-scene/src/loop_runner/apply.rs`：
    - `Screen::Home` 改为穷举 `match self.config.nav_mode`（`MainStory` / `ChaldeaGate` / `GrandDuel` / `FreeFarm`），**彻底消除非主线模式跌入主线 `NEXT` 的隐患**。
    - `Screen::StoryMap` 改为对 `ChaldeaGate | GrandDuel | FreeFarm` 统一走左上 `管理室` / `返回` 退出回 `Home`（`前往幕间物语` 仅保留给 `ChaldeaGate`）。
    - `Screen::QuestDetail`（`GrandDuel`）在 `ocr_reason == Some("ocr_grand_duel_hub")` 时执行职阶对齐与点击 `挑战`。
  - `fgo-gpui/src/member_runner.rs`：在 `GrandDuel` 模式下把 `quest` 传入 `farm_quest_keyword`，使 `戴冠战 · Caster` 能自动选中 `Caster` / `魔术师`。
- **不改（Non-Goals）**：
  - 不改变 `MainStory` 现有推图行为与 `ChaldeaGate` 现有清本顺序。
  - 本期不扩展 `GrandDuel` 通关 VII 后重复刷单节点的逻辑（仍属 Phase 2）。

## 4. 验收标准 (Definition of Done)
- [x] 真机样本 `artifacts/raw/home_grand_duel.png`：在 `GrandDuel` 模式下命中 `冠位戴冠战` Banner（而非 `终章 下一个`）。
- [x] 真机样本 `artifacts/raw/ordeal_call_map.png`：在 `GrandDuel` / `FreeFarm` 模式下识别为 `Screen::StoryMap` 并点击左上 `管理室` 返回 `Home`。
- [x] 真机样本 `artifacts/raw/grand_duel/grand_duel_hub.png`：在 `GrandDuel` 模式下识别为 `ocr_grand_duel_hub`，目标 `Caster` 命中居中卡片并点击 `挑战`（目标 `Archer` 不误点 `Caster` 的 `挑战`，改为滚动左轮播）。
- [x] `FreeFarm` 在 `Home` 绝不跌入主线 `tmpl_chapter_next`。
- [x] `cargo test --workspace --locked` 全部通过且零新增警告（`fgo-scene` `384 passed; 0 failed; 7 ignored`；`fgo-gpui` release 编译通过）。

## 5. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
