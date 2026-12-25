# 一次性登录冷启动从者介绍误判为战斗结算（`active_battle_cannot_switch_login`）根治

## 1. 目标与问题 (Goal)
- 在 `fgo-gpui` 实机成员接单模式下，订单 `a6c640a4-f952-4f79-b4dc-09e04e54b45d` 触发 `ephemeral_login_failed: active_battle_cannot_switch_login` 并转入「待核查」，占满成员并发（`1/1`）导致后续无法接单。
- 实机截图 [28_startup_servant_intro.png](file:///Users/makima/program/fgo_autoplay/artifacts/raw/28_startup_servant_intro.png) 显示模拟器实际停留在冷启动从者介绍页（顶部居中「从者」、正文「瑟坦特 / 职阶：剑士 / …」、底部「请点击游戏界面」），并非战斗或结算界面。
- 这是 `SAK-91` / `SAK-92`（`rc:ocr-gap`）的同类复发：当时只在 `account_switch.rs` 中把 `is_startup_prompt` 挪到了 `classify_ocr_boxes` 之前，但 `ocr_screen::match_result` 本身仍把带「请点击游戏界面」的冷启动页直接判为 `Screen::Result`（`ocr_result_card`），新写的 `ephemeral_login.rs` 又把 `is_startup_prompt` 放在了第 5 步 `classify_ocr_boxes` 之后，导致复发。

## 2. 开源方案调研 (Prior Art)
- 本仓既有 `account_switch::is_startup_prompt` 已通过严格的语义合取（底部居中「请点击游戏界面」+ 顶部居中「从者/小贴士/游戏提示」+ 中部正文，且显式排除「战斗结果/战利品/与从者的牵绊/获得经验值/下一步/撤退/续关」及登录/验证关键词）区分冷启动介绍页与战斗结算卡。
- 相比在每个调用方复制「先查 `is_startup_prompt` 再查 `classify_ocr_boxes`」的顺序约定，把互斥语义下沉到唯一真相源 `ocr_screen::match_result`（并同步修正 `ephemeral_login.rs` 流程顺序）可以从结构上阻止后续任意调用方再踩同类回归。
- 不采用的方案：放宽或删除 `ephemeral_login.rs` 的战斗保护；或仅靠 `am force-stop` 强杀游戏（可能误伤真实未结算战斗）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `rust/crates/fgo-scene/src/ocr_screen/mod.rs`：`match_result` 入口增加 `if crate::account_switch::is_startup_prompt(boxes) { return None; }`，确保冷启动从者介绍/小贴士/游戏提示页不再被判为 `Screen::Result`（`小贴士` 页随后正常落入 `Screen::Loading`）。
  - `rust/crates/fgo-scene/src/ephemeral_login.rs`：将 `is_startup_prompt(&boxes)` 前移至第 5 步战斗保护 `classify_ocr_boxes` 之前（限定 `!form_entered`），并移除第 7 步中重复/不可达的分支。
  - `rust/crates/fgo-scene/native/vision_ocr.m`：排查真机卡在 `登录记录` 时复现 macOS 27.3.1 (M5) 在磁盘仅剩 `12Gi`（`98%`）时 Vision `Revision3` 触发 `CRImageReaderError.e5rtError`（code 13）并永久污染进程会话；清理至 `96Gi` 可用后 `Revision3` 交替调用恢复 `ok=1`，故恢复默认 `Revision3` 并保留 `stderr` 错误日志以便下次即时暴露。
  - `rust/crates/fgo-gpui/src/main.rs` & `views/ui_chrome.rs`：将 `member_runner` 日志同步镜像到控制台「实时动态」（`[成员] ...`），顶栏区分「成员接单中」而非误报「自动运行中」，控制台「停止运行」在无本地任务时安全停止成员接单。
  - `rust/crates/fgo-scene/src/ocr_screen/tests.rs` & `ephemeral_login.rs`：补齐真机截图与单测回归。
  - 重建 `fgo-gpui`（release），并在 Linear 登记/更新 `SAK-98`。
- **不改（Non-Goals）**：
  - 不改变真实战斗/结算/战败画面拒绝切号的安全保护。
  - 不改动服务端待核查订单并发占满的既有策略，也不擅自关闭或重放数据库中的历史订单。
  - 不改动无关的 `fgo-scene` / `fgo-gpui` / `fgo-server` 功能代码。

## 4. 接口与状态契约 (Design Contract)
- `ocr_screen::match_result(boxes)`:
  - 当 `account_switch::is_startup_prompt(boxes) == true` 时返回 `None`。
  - 仅包含「请点击游戏界面」但缺少冷启动标题/正文的真实结算卡仍正常返回 `Screen::Result` (`ocr_result_card`)。
- `ephemeral_login::login_with_ephemeral_credentials`:
  - 在 `!form_entered` 分支中，先识别并点击推进 `is_startup_prompt`（`(640, 420)`），再执行 `classify_ocr_boxes` 的战斗/结算拦截。
- 边界情况：若 Vision OCR 对金色/半透明标题「从者」有漏检或空格切分，以真机截图 `28_startup_servant_intro.png` 实测框结果校准，不做盲目放宽。

## 5. 验收标准 (Definition of Done)
- [ ] `28_startup_servant_intro.png` 实测通过 Vision OCR：`is_startup_prompt(&boxes) == true` 且 `classify_ocr_boxes(&boxes, SCREEN_PRIORITY)` 不再返回 `Screen::Result`。
- [ ] 合成 `小贴士` + 正文 + `请点击游戏界面` 命中 `Screen::Loading` 而非 `Screen::Result`；单独 `请点击游戏界面` 仍命中 `ocr_result_card`。
- [ ] `ephemeral_login` 单测：首帧冷启动介绍页会点击 `(640, 420)` 推进而不是报 `active_battle_cannot_switch_login`；首帧真实结算页仍报 `active_battle_cannot_switch_login`。
- [ ] `cargo test --workspace` 全部通过（且 `fgo-gpui` release 构建成功）。
- [ ] 真机确认当前模拟器状态并在必要时重启 `fgo-gpui`。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
