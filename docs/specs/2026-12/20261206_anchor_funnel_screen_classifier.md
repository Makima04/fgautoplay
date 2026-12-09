# Spec: 正交锚点 3 层界面确认漏斗与 Liveness 按钮守卫根治

## 1. 目标与问题 (Goal)
- 根治 `logs/latest.log` (`T528`–`T978`, 样本包 `artifacts/regression/1796484661_unknown`) 在 2.1 永久冻土帝国（雪景 + 弥诺陶洛斯白毛背景）下，`BattleCommand` 指令卡界面被误判为 `UNKNOWN` 并空转 450 帧（~4.5 分钟）后停机的结构性缺陷：
  1. `fgo-detect/src/cardstrip.rs` 中 `has_top_left_menu_back_button` 用纯 RGB 银白像素阈值（≥ 35%）做跨界面一票否决，雪景左上角实测达 `54.4%`，直接否决了全部正向信号（`strip=true, dense=5/5, cyan=0.10` + OCR `《返回`/`技击×3`/`迅击`）。
  2. `fgo-scene/src/ocr_screen.rs` 虽有 `has_command_back_button` 却未将 `BattleCommand` 纳入 OCR 分类兜底，且缺少「局部纯图形 → 单次局部锚点 OCR → 全局 OCR 兜底 + 同屏停滞弹窗穿透」的清晰分层。
  3. `fgo-scene/src/liveness.rs` 在 `has_menu_or_button_ui == true`（明确看到 `返回`/`关闭` 等交互按钮）时仍允许 `visual_motion`（暴风雪/光晕特效）反复清零 `static_streak`，把卡死 UI 当成过场动画续命 450 帧。

## 2. 开源方案调研 (Prior Art)
- **Fate-Grand-Automata (FGA) / FGO-py**：底层图形检测仅聚焦目标区域的正向特征（卡条/颜色/右下角返回钮），通过明确状态机上下文区分菜单与战斗，不在指令卡颜色检测里做跨界面背景像素否决。
- **MAA / ZenlessZoneZero-OneDragon**：采用声明式正交 UI 锚点（顶栏/左上返回/右下操作键/居中弹窗）与特征事实分离，局部锚点快判失败后统一回落全局识别，避免在各探测器内部写互相冲突的局部否决补丁。
- **结合本项目 macOS Vision OCR + Rust 约束**：保留 `<3ms` 纯图形热路径覆盖 80%+ 战斗帧，并用最多 1 次轻量局部锚点 ROI OCR（~20ms）与全图 Vision OCR 形成 3 层漏斗，不引入需维护样本集的深度学习分类器。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  1. `rust/crates/fgo-detect/src/cardstrip.rs`：移除 `has_top_left_menu_back_button` 固定 RGB 像素否决，让 `has_command_cards` 只诚实输出正向指令卡图形事实；补充雪景真机样本回归单测。
  2. `rust/crates/fgo-scene/src/ocr_screen.rs`：新增正交锚点谓词 `has_top_left_menu_button`（语义替代左上角 RGB 否决）、`has_command_card_labels`，并将 `Screen::BattleCommand` 纳入 `classify_ocr_boxes`（按 `SCREEN_PRIORITY` 排在弹窗/菜单之后、且受 `!is_battle_modal && !has_top_left_menu_button` 约束）。
  3. `rust/crates/fgo-scene/src/loop_runner/mod.rs`：将 `SceneRunner::tick` 重构为清晰 3 层锚点漏斗：
     - Tier 1（`<3ms` 局部图形快判）：`BattleSkill` (`attack`) 与 `Battle:Cmd` 下的 `BattleCommand` (`cardstrip`)；新增同屏停滞穿透标志 `force_modal_check`（`BattleCommand` 连续 `>= 2` 帧或 `BattleSkill` 连续 `>= 3` 帧时强制先跑全图 OCR 拦截 `Network`/`Dialog`/`ApEmpty` 等半透明弹窗，未命中弹窗再落回图形结果）。
     - Tier 2（`~20ms` 单次局部锚点 ROI OCR）：`Battle:Cmd` 下图形未命中时，仅切右下角 `(1050..1280, 620..720)` 跑 1 次轻量 OCR 查 `返回` 并结合 `dense_slots >= 3 || has_strip` 快判 `BattleCommand`。
     - Tier 3（全局 OCR 兜底 + 图形兜底）：全局 `ocr_image` → `classify_ocr_boxes` → 模板兜底；`BattleCommand` 图形兜底使用语义 `!has_top_left_menu_button(&ocr_boxes)`（`Init` 态额外要求 `has_command_back_button(&ocr_boxes)`）；并在 `UNKNOWN` 诊断日志中附加正交锚点状态 `anchors(tl_menu=... br_back=...)`。
  4. `rust/crates/fgo-scene/src/liveness.rs`：当 `has_menu_ui == true` 时，`visual_motion` 不得将 `is_alive` 置为 `true`（防止有交互按钮的未知/卡死画面被雪花或特效续命 450 帧）。
- **不改（Non-Goals）**：
  - 本次不修改 `fgo-battle` 战斗策略 / Lookahead 剪枝、`story_progress` 短名匹配、助战筛选或伤害校准逻辑（留待后续独立 Spec 讨论推进）。
  - 本次不合并 `Screen` 与 `NavScreen` 枚举定义。

## 4. 接口与状态契约 (Design Contract)
- 涉及文件：
  - `rust/crates/fgo-detect/src/cardstrip.rs`
  - `rust/crates/fgo-scene/src/ocr_screen.rs`
  - `rust/crates/fgo-scene/src/liveness.rs`
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs`
- 边界情况处理：
  - **助战蓝底页 (`08_support.png`)**：`Support` 在 `SCREEN_PRIORITY` 中早于 `BattleCommand`，且 `SelectingSupport` 白名单不含 `BattleCommand`；在 `Init` 态下，左上角语义 OCR `返回`（`has_top_left_menu_button`）与顶栏 `助战选择` 均优先于且显式排斥 `BattleCommand`。
  - **弹窗盖住指令卡/技能页**（如「无法使用宝具」「通信失败」）：同屏停滞时 `force_modal_check` 穿透至 Tier 3 全图 OCR，按 `SCREEN_PRIORITY` 先命中的 `Network`/`Dialog`/`ApEmpty` 接管处理；若为技能使用/选对象战斗内弹窗（`is_battle_modal == true`），不劫持给通用 `Dialog`，继续由 `BattleSkill` 正常处理。
  - **非 macOS / 无 Vision OCR 回退**：`ocr_boxes` 为空时，`Battle:Cmd` 仍可通过 Tier 1 `cardstrip::has_command_cards` 正常识别；`Init` 态保持原有 `reject_init_cmd` 安全门禁。

## 5. 验收标准 (Definition of Done)
- [x] `fgo-detect` 单测：
  - `snowy_top_left_command_cards_are_not_vetoed`：合成雪景与真机 `artifacts/regression/1796484661_unknown/frame.png` 通过 `cardstrip::has_command_cards`；
  - `real_support_and_lostbelt_snow_command_classify_correctly`：真机 `08_support.png` 识别为 `Support`，`1796484661_unknown/frame.png` 识别为 `BattleCommand`。
- [x] `fgo-scene` 单测：
  - `classifies_battle_command_from_real_lostbelt_snow_regression_pack_and_rejects_menus`：真实 `ocr_boxes.json` 分类为 `BattleCommand`，左上角 `返回` 语义排斥，且 `无法使用宝具`/`通信失败` 弹窗优先胜出；
  - `blizzard_motion_with_ui_back_button_does_not_spoof_liveness`：剧烈背景动态 + `《返回` 按钮在 35 帧正常停机；
  - `lostbelt_snow_battle_command_regression_recovers_and_support_never_false_positives`：覆盖 Tier 1 快判、青色钮失活时的 Tier 2 单次右下角局部 OCR 兜底、`Init` 态接管与 `08_support.png` 零误判；
  - `stall_through_modal_penetration_catches_dialog_over_command_cards`：验证停滞穿透在底层指令卡仍露出时仍能捕捉覆盖弹窗。
- [x] `cargo test -p fgo-detect -p fgo-scene` 相关用例零回归，`cargo check --workspace --all-targets` 在 `fgo-detect`/`fgo-scene`/`fgo-gui` 编译零新增警告（注：工作区原有 `logs/last_unknown.png` 易变样本等 5 个既有基线失败保持不变，未引入新失败）。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
