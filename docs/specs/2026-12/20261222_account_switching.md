# FGO 国服游戏内切换账号（已确认）

## 1. 目标与问题
当前 `编队与配置 -> 账号资产` 仅切换本地 `StoryProgressTracker::active_account()`，不会切换模拟器内 `com.bilibili.fatego` 的实际登录账号。通过 ADB 实测确认，国服账号切换走「个人空间 → 返回标题画面 → Bilibili SDK `登录记录` 下拉选择 → 登录」。实现零凭据、OCR 优先的安全切换流程，并在成功进入新账号后再切换本地账号上下文。

## 2. 开源方案调研
- [FGA](https://github.com/Fate-Grand-Automata/FGA) 仅覆盖日/美/台/韩等非 Bilibili 渠道战斗自动化，不提供 Bilibili SDK 账号切换。
- 本项目已具备 [Vision OCR](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/vision_ocr.rs)、[ScreenGraph](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/screen_graph.rs)、[StoryProgressTracker](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/story_progress.rs) 与 [RosterCache](file:///Users/makima/program/fgo_autoplay/rust/crates/fgo-scene/src/formation.rs) 的按账号分桶机制，直接复用即可，无需引入 `uiautomator` 或外部脚本。

## 3. 范围与非目标
- **范围**：在 `fgo-scene` 新增 `account_switch.rs`（纯 OCR 状态判断、安全护栏与 `switch_account_in_game` 流程），在 `fgo-gpui` 新增 `RunKind::AccountSwitch`、`spawn_account_switch_worker` 及 `账号切换与进度` 面板内的游戏内切换控件。
- **非目标**：不保存/读取/输入任何账号密码、短信验证码或 token；不点击 `切换其他账号` 添加新号；不绕过任何验证码或风控；不在切换失败或取消时修改本地 `active_account`。

## 4. 接口与状态契约
- **严禁触碰**：`账号注销`、`清除缓存`、`区服选择`、`切换其他账号`、以及 `登录记录` 下拉列表右侧 `×` 删除历史图标（`x >= 765`，1280×720 逻辑坐标）。
- **安全停机**：若当前处于战斗界面，返回错误拒绝切换；若出现密码/短信/扫码/验证码页面，立即停机等待人工处理；若目标昵称未出现在 `登录记录` 列表中，安全收起/停止并报告可见历史账号昵称。
- **原子提交**：仅在确认点击 `登录` 并完成进入终端（或检测到欢迎回来切换完成）后，由 Worker 发送 `AppEvent::AccountSwitched(target)`，主线程再更新 `story_progress.set_active_account(target)` 并落盘。
- **凭据隐私**：不将含个人昵称的原始截图提交至仓库；单元测试使用合成 `OcrBox` 覆盖所有识别、避坑与停机分支。

## 5. 验收标准
- [x] `account_switch` 单测覆盖：`登录记录` 弹窗检测、欢迎回来顶栏识别、返回标题识别与拉黑 `账号注销`、下拉列表精确匹配与排除右侧 `×`、密码/验证码界面停机、未命中目标停机且列出可见昵称。
- [x] `fgo-gpui` 接入 `RunKind::AccountSwitch`、`AppEvent::AccountSwitched` 及 `tab_config.rs` 输入框与启停按钮。
- [x] `cargo test --workspace` 全绿，`cargo check -p fgo-gpui` 无自有警告，重新打包 `dist/FGA.app` 并校验一致。

## 6. 止损规则
连续三次验收失败则停止并回滚本项修改，保留之前已提交的成果。
