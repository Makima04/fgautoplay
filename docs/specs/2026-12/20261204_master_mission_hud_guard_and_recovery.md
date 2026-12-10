# Fix Spec: StoryMap 御主任务 HUD 防误触与御主任务界面自动退出

> Date: 2026-12-04  
> Log Evidence: `logs/latest.log` L78782–L78805 (`[T1712]`–`[T2973]`), User Screenshot `media_1796349388344_9f3d75bb.jpg`

## 1. 目标与问题 (Goal)
- 解决 `StoryMap` 寻路时把底部「御主任务」HUD 角标与 OCR 错字倒计时（`縣余16日` ← `剩余16日`）误判为关卡节点并点击 `(535, 572)` 进入「御主任务」界面的问题。
- 解决进入国服「御主任务」完整页面后，被 `ocr_result_mission` 误判为战后 `RESULT`（仅排除了 `全部领取/返回`，漏掉了国服实际按钮 `统一领取/关闭`）并在点击任务行 `(640, 400)` ↔ 关闭任务详情弹窗 `(639, 512)` 之间无限死循环的问题；进入该界面时应直接点击左上角 `关闭` 退出。

## 2. 开源方案调研 (Prior Art)
- **已调研项目**：`Fate-Grand-Automata (FGA)`、`hgjazhgj/FGO-py` 以及本项目已有的 `ocr_dialog_master_equip_close`（[ocr_screen.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/ocr_screen.rs#L331-L343)）和 `pick_map_node_from_boxes`（[map_nav.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/loop_runner/map_nav.rs#L670-L673)）。
- **采用/借鉴的核心思路**：
  1. FGA / FGO-py 对地图底部常驻 HUD（御主头像、礼物盒、御主任务栏、菜单按钮）采用统一坐标排除区，避免将其通知角标或活动横幅识别为可点击关卡。
  2. 沿用本项目 `ocr_dialog_master_equip_close` 的“误入全屏子菜单即点左上角 `关闭/返回` 退出”模式，通过单次 Vision OCR 的语义特征区分“战后任务进度弹窗”与“完整御主任务菜单”。
- **不采用某些方案的原因**：
  - 不采用 FGA 的纯固定坐标盲点或新增御主任务 PNG 模板（受活动背景、角标数字变动影响大；本项目遵循 OCR-First 原则处理文字界面）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `rust/crates/fgo-scene/src/loop_runner/map_nav.rs`：
     - 统一并扩大 `find_map_quest_badges` 和 `pick_badged_spot_from_boxes` 的底部 HUD 排除区，覆盖礼物盒 + 御主任务红底倒计时气泡与右上角标（`375..=635, y >= 520/550`），同时保留 `IV之座 (340, 560)` 等左侧合法关卡。
     - 将 `pick_badged_spot_from_boxes` 的 `IGNORE_UI` 与 `pick_map_node_from_boxes` 同步（补齐 `限时/限日/冠位/开幕/应援/任务`），并新增通用的倒计时文案过滤 `is_countdown_label`（拦截 `<数字>日/天/小时/分钟`，无论前缀「剩余」是否被 OCR 错认成「縣余」等）。
  2. `rust/crates/fgo-scene/src/ocr_screen.rs`：
     - 新增 `is_master_mission_menu(boxes, full_text)`，精准识别完整「御主任务」菜单（含 `御主任务`/`Master Mission` 且命中 `统一领取`/`全部领取`/`已完成任务`/`圣晶片交换`、左上角 `关闭/返回` 按钮、或顶部多标签页 `日常/周常/特殊/限定` 至少 2 个）。
     - 在 `match_result`（`ocr_result_mission`）中用 `!is_master_mission_menu` 防护，杜绝将完整御主任务页误判为战后 `RESULT`。
     - 在 `match_dialog` 的 `ocr_dialog_close_btn`（规则 5）之后新增 `6c. ocr_dialog_master_mission_close`，优先保留对任务详情居中弹窗 `关闭` 的清理，弹窗关闭后下一帧直接点击左上角 `关闭/返回` 退出御主任务页。
  3. 对应单元测试补充（`map_nav.rs` / `loop_runner/tests.rs` / `ocr_screen.rs`）。
- **不改（Non-Goals）**：
  - 不实现自动领取御主任务奖励功能。
  - 不修改 `fgo-fsm` 状态转换表、不修改战斗策略或模板匹配逻辑。

## 4. 接口与状态契约 (Design Contract)
- **涉及的 crate / 文件**：
  - `rust/crates/fgo-scene/src/loop_runner/map_nav.rs`
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs`
  - `rust/crates/fgo-scene/src/ocr_screen.rs`
- **新增或变更的辅助函数**：
  - `is_countdown_label(text: &str) -> bool`（纯函数，判断是否为 `<数字>+空白*(日|天|小时|分钟)` 倒计时文本）。
  - `is_master_mission_menu(boxes: &[OcrBox], full_text: &str) -> bool`（纯函数，不改变 `OcrScreenHit` 或任何公开配置结构）。
- **边界情况处理**：
  - **战后任务完成横幅（`御主任务 + 周常 + -完成-` 或 `Mission`）**：无 `统一领取/已完成任务/圣晶片交换`、无左上角 `关闭/返回`、且最多只有 1 个分类标签 → `is_master_mission_menu == false`，继续由 `ocr_result_mission` 正常点过。
  - **御主任务页上叠着任务详情弹窗**：弹窗居中 `关闭` 位于 `(420..860, 410..650)`，先由规则 5 `ocr_dialog_close_btn` 关闭详情弹窗，下一帧由规则 6c `ocr_dialog_master_mission_close` 点左上角 `关闭` 退出菜单，彻底打破乒乓死循环。
  - **真机左下地图节点（如 `IV之座` at `(340, 560)` 和 `03_map.png` 的 `得梅因` at `(684, 321)`）**：均位于 HUD 排除区外，不受影响。

## 5. 验收标准 (Definition of Done)
- [ ] `ocr_screen.rs` 单元测试：
  - 战后 `mission_popup`、`garbled_mission_popup` 仍命中 `Screen::Result` (`ocr_result_mission`)。
  - 真实国服「御主任务」菜单样本（含 `关闭` 左上角、`御主任务`、`Master Mission`、`日常/周常/特殊/限定`、`已完成任务`、`统一领取`）在 `&[Screen::Result]` 下返回 `None`，在 `SCREEN_PRIORITY` 下命中 `Screen::Dialog` (`ocr_dialog_master_mission_close`) 且点击左上角 `关闭` 坐标。
  - 叠有居中 `关闭` 的任务详情弹窗时优先命中 `ocr_dialog_close_btn`。
- [ ] `loop_runner/tests.rs` 单元测试：
  - 复现 `[T1712]`：底部 `(575, 565)` 橙色角标与 `(535, 607)` `縣余16日` 被 `find_map_quest_badges` 和 `pick_badged_spot_from_boxes` 彻底过滤，不再触发误点。
  - 真机样本 `artifacts/raw/03_map.png` 回归测试继续通过且不把底部御主任务红底气泡识别为关卡角标。
- [ ] `cargo test --workspace` 全部通过且无新增编译警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
