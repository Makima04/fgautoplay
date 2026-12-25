# 登录切换三层解耦：统一战斗状态识别与强退重开策略

## 1. 目标与问题 (Goal)
- 成员订单进入 `ephemeral_login.rs` 登录时，若模拟器正处于活跃战斗（如技能目标选择框「请选择对象」），现有代码在登录前置里做临时判断却漏掉了 `Screen::BattleSkill` 和战斗弹窗，导致每 `800ms` 空转打印 `surface=Other` 直至 `600s` 超时并可能被自动重排。
- 按三层职责重构：
  1. **接口层 (`fgo-device`)**：负责截屏、点击与 App 生命周期控制（强退 / 启动 / 前台检测 / 重开）。
  2. **状态机层 (`fgo-scene` 统一分类器)**：唯一权威地判断当前画面状态（补齐 `Screen::BattleSkill` 与战斗弹窗识别，不再在登录流程里私有补丁）。
  3. **服务层 (`fgo-scene::ephemeral_login` / `fgo-gpui::member_runner`)**：只负责执行编排动作（登录、关游戏重开、遇不可恢复中断弹窗时安全暂停并禁止无限重排）。

## 2. 开源方案调研 (Prior Art)
- 参考 **Fate-Grand-Automata (FGA)** 与 **FGO-py** 的经典分层架构：Capture/Device 层（`MediaProjection` / ADB）→ CV/State 分类层（ROI + 模板/OCR 特征签名）→ FSM/编排层 → Input/Lifecycle 控制层（`am force-stop` + `am start`）。
- 借鉴 FGO 强退重开后的典型处理路径：重开后会在标题页弹出「欢迎回来 · 切换账号」或登录态弹窗，以及若进入旧账号会触发「继续上次中断的战斗？」弹窗。
- 不采用 FGA 的纯 OpenCV 模板匹配方案，遵循本项目 **OCR-First** 约束，继续以 macOS Vision OCR + `classify_ocr_with_frame` 为文本/弹窗唯一入口（`ATTACK` 模板仅作无遮挡快路径）。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-device`：收口可复用的 Android 应用生命周期接口（`force_stop_package` / `launch_package` / `restart_package` / `is_package_focused`，以 `com.bilibili.fatego` 为常量调用），消除 `member_runner.rs` 内的私有 ADB shell 拼接。
  - `fgo-scene/src/ocr_screen/mod.rs`：在唯一分类器 `classify_ocr_with_frame` 中补齐 `Screen::BattleSkill` 分支（覆盖 `is_battle_modal` 弹窗与 `战斗菜单`/`御主技能`/`战斗场次`/`敌方单位` 等战斗 HUD OCR 锚点，排除左上角 `返回`/`关闭` 菜单画面与教学聚光灯绕过分支），同时让 `summarize_ocr_boxes` 在含弹窗标题时不被顶部血条挤掉诊断信息（可选小改）。
  - `fgo-scene/src/battle_recorder/reconstruct.rs`：评估复用统一战斗 HUD OCR 判定函数，避免两套关键词分叉。
  - `fgo-scene/src/ephemeral_login.rs` & `fgo-gpui/src/member_runner.rs`：删除登录前置对战斗画面的临时补丁思路，改为消费统一状态机结果；当状态机判定为活跃战斗或中断战斗恢复弹窗时，交给服务层调用 `device.restart_app`（默认最多 1 次）；**在 `submitted == false`（尚未完成本次订单账号认证）期间，绝不盲目点击标题页「请点击游戏界面」**，而是高频等待 `欢迎回来 · 切换账号` / `登录记录` / 登录表单以确保切到目标账号；若超时未见切号入口且未重开过则强退重开一次，重开后仍落入战斗/中断弹窗或超时未见切号入口则显式报错交人工，不静默点「否」放弃旧账号战斗/AP。
  - `member_runner.rs::should_auto_requeue_error`：排除不可靠自动重试恢复的终态错误（`battle_restart_limit_exceeded` / `interrupted_battle_prompt` / `account_switch_banner_not_seen` / `active_battle_cannot_switch_login`）。
  - 本次按用户要求暂不写入 Linear。
- **不改（Non-Goals）**：
  - 不改动战斗规划器 / 模拟器 (`fgo-battle`) 逻辑。
  - 不在登录切号前自动点击「否」放弃旧账号战斗进度，也不强行代打旧账号战斗。
  - 不改动验证码、短信登录与凭据内存擦除安全边界。
  - 不改动本地 `worker.rs` 的 `logs/latest.log` 写盘格式（是否同步落盘 `[成员]` 日志可单独拆单）。

## 4. 接口与状态契约 (Design Contract)
- **接口层 (`fgo-device`)**：在 `adb.rs` 或新增 `app_lifecycle.rs` 提供 `is_package_focused(adb, serial, pkg)`、`force_stop_package(adb, serial, pkg)`、`launch_package(adb, serial, pkg)`、`restart_package(adb, serial, pkg)`（校验包名与 Activity 字符白名单，沿用现有 `member_runner::launch_fgo` 安全检查）。
- **状态机层 (`fgo-scene::ocr_screen`)**：
  - `classify_ocr_with_frame` 在 `Screen::BattleSkill` 分支识别：
    1. 战斗内弹窗：`技能使用`、`使用技能`、`请选择对象`、`状态数值`、`状态变化`、`宝具详细`（与已有 `is_battle_modal` 共用单一定义，同时确保不抢占教学聚光灯 `match_tutorial_spotlight` 与 `Screen::Network`/`ApEmpty`/`Defeat`）；
    2. 战斗 HUD OCR 锚点：无左上角 `返回`/`关闭` 时，右侧 `战斗菜单`/`御主技能` 或顶部/底部组合（`战斗场次` + `敌方单位`/`暴击星`/`充能`）。
  - 区分「可安全推进的战后结算」与「不可直接退登的活跃战斗」（复用同一 `Screen` 枚举，不在 `ephemeral_login.rs` 重写检测规则）。
- **服务层 (`ephemeral_login` + `member_runner`)**：
  - `login_with_ephemeral_credentials`（或上层编排）在登录前遇到 `BattleSkill` / `BattleCommand` / `Defeat` 时，触发注入的回调/动作 `restart_app`（最多 1 次）；若未注入或重开后仍卡战斗/遇到「继续上次战斗」弹窗，立即返回显式错误（如 `battle_restart_limit_exceeded` / `interrupted_battle_prompt`）而非空转 `600s`。
  - **重要边界**：确认 Bilibili SDK 强退重开时「欢迎回来 · 切换账号」横幅出现时机；在横幅尚未消失的窗口内优先点「切换账号」，避免盲点 `请点击游戏界面` 直接闯进旧账号的战斗恢复弹窗。
  - 非 macOS 回退：Vision OCR 不可用时保持返回 `None`，不触发误强退。

## 5. 验收标准 (Definition of Done)
- [ ] 单测：真实/构造 `请选择对象`、`技能使用`、`战斗菜单+御主技能` 帧均在 `classify_ocr_boxes` 返回 `Screen::BattleSkill`；且不误伤 `Support` / `Formation` / `Result` / `FriendRequest` / `Menu` / 教学聚光灯 / 登录表单 / 验证码。
- [ ] 单测：`ephemeral_login` 遇活跃战斗时最多触发 1 次 `restart_app` 回调，第 2 次仍遇战斗则立即终止并返回明确错误（不空转 `600s`）。
- [ ] 单测：`should_auto_requeue_error` 对上述终态错误返回 `false`。
- [ ] 真机截图回归：`artifacts/raw/` 中战斗截图（如 `10_attack.png` 及技能弹窗样本）识别结果正确。
- [ ] `cargo test --workspace` 全部通过，且 `cargo build --release -p fgo-gpui` 无新增警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚本次改动，重新定位根因。
