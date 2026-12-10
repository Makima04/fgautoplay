# Spec: 自动识别并关闭右上角 `×` 教学弹窗（解决 `unknown_limit` 停机）

## 1. 目标与问题 (Goal)
- 解决进入「终局特异点 所罗门」助战界面等场景时，游戏弹出带右上角图形 `×` 按钮的教学/功能说明弹窗（如 [latest.log](file:///Users/makima/program/fgo_autoplay/logs/latest.log) `T653..T687` 与 [last_unknown.png](file:///Users/makima/program/fgo_autoplay/logs/last_unknown.png)），导致连续 35 帧被判为 `UNKNOWN`、兜底 `unknown_close_miss` 并触发 `unknown_limit` 停机的问题。

## 2. 开源方案调研 (Prior Art)
- **已调研项目/资料**：
  - `Fate-Grand-Automata (FGA)` / `FGO-py`：主要依赖固定模板匹配关闭按钮或要求用户手动点掉一次性教学弹窗，对未录入模板的新活动/新系统教学弹窗无法自动处理。
  - 本项目现有架构（`AGENTS.md` Rule 4: OCR-First for Text UI + `Screen::Banner` 机制）：[ocr_screen.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/ocr_screen.rs#L382-L422) 已支持活动公告/章节解锁横幅返回 `Screen::Banner` 并点击右上角 `(1245, 34)`，且 [fsm.rs](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/fsm.rs#L84) 在 `SelectingSupport` 等状态已允许 `Screen::Banner` 并保持当前状态。
- **采用/借鉴的核心思路**：
  1. **OCR 优先识别教学弹窗（Layer 2）**：扩展 `match_banner`，识别 FGO 教学弹窗特征（如 `Mission Tutorial` / `Tutorial`、右上角区域 `×`/`X`、以及 `攻击威力提升`+`羁绊等级` 等机制教学文案），统一归类为 `Screen::Banner` 并点击右上角 `×`。
  2. **图形 `×` 按钮兜底检测（Layer 3 / `unknown_close`）**：为应对未来未见过的新机制教学弹窗（或 OCR 漏检纯图标 `×`），在 `fgo-detect` 增加对右上角标准 FGO 方形白底深蓝 `×` 关闭图标的纯图形校验（`find_banner_close`），仅在 `UNKNOWN` 连续 `>= 6` 帧且非加载画面时作为 `unknown_close` 的补充候选，避免盲点误触游戏顶部按钮。
- **不采用某些方案的原因**：
  - 不采用“在 `UNKNOWN` 状态直接盲点 `(1245, 34)`”，因为在 `Story`（右上角 `跳过`）、`BattleAnim` 过渡或加载界面会误触跳过/菜单。
  - 不只靠硬编码单条文案关键词，确保后续其他特异点/系统的同款 `×` 教学框也能通用关闭。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/ocr_screen.rs`：扩展 `match_banner` 覆盖教学/机制提示弹窗；增加单元测试。
  - `rust/crates/fgo-detect/src/lib.rs`：新增纯图形右上角 `×` 按钮检测 `find_banner_close(frame)`（检查亮白方框外框 + 内部深色交叉斜线特征），并验证不误报现有正常画面。
  - `rust/crates/fgo-scene/src/loop_runner/mod.rs`：`unknown_close` 在 `find_close` 未命中且非加载帧时，追加尝试 `find_banner_close`。
  - `rust/crates/fgo-scene/src/loop_runner/tests.rs`：补充基于 `logs/last_unknown.png` 与 `artifacts/raw/*.png` 的真机回归测试。
- **不改（Non-Goals）**：
  - 不修改战斗策略、FSM 状态转移表及 `unknown_limit` 停机阈值。
  - 不修改底部对话框模板（`confirm_close` / `confirm_exit`）的搜索范围与既有逻辑。

## 4. 接口与状态契约 (Design Contract)
- **涉及 crate / 文件**：
  - `fgo-detect`: `rust/crates/fgo-detect/src/lib.rs`
  - `fgo-scene`: `rust/crates/fgo-scene/src/ocr_screen.rs`, `rust/crates/fgo-scene/src/loop_runner/mod.rs`, `rust/crates/fgo-scene/src/loop_runner/tests.rs`
- **边界情况处理**：
  - 若画面同时包含 `助战选择`、`队伍编成`、`开始任务`、`战斗结果`、`消费AP`、`消耗AP`、`推荐等级`、`管理室`、`跳过`、`SKIP` 等正常界面标志，绝不误判为 `Banner` 或触发右上角 `find_banner_close`。
  - 加载/战斗过渡帧（`is_loading_or_battle_transition`）不触发 `unknown_close` 兜底点击。
  - 若连续点击后仍无变化，依然按 `unknown_limit` 正常安全停机。

## 5. 验收标准 (Definition of Done)
- [ ] `ocr_screen.rs` 新增单元测试：覆盖所罗门羁绊教学弹窗、`Mission Tutorial` 通用弹窗识别为 `Screen::Banner`，以及正常界面不被误触发。
- [ ] `fgo-detect` / `loop_runner` 新增真机截图回归测试：
  - `logs/last_unknown.png` 能被正确识别并定位右上角 `×`（`x ∈ [1220, 1265], y ∈ [15, 60]`）；
  - `artifacts/raw/{01_home,03_map,05_skip,07_quest,08_support,09_formation,10_attack,11_result}.png` 均不会误命中 `find_banner_close`。
- [ ] `cargo test --workspace` 全部通过且 `cargo build --release -p fgo-gui` 编译无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
