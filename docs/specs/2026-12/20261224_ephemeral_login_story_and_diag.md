# 登录前战后剧情与弹窗推进及诊断日志

## 1. 目标与问题 (Goal)
- 成员订单进入 `ephemeral_login.rs` 的登录前置阶段时，在点完好友申请「结束」后若进入战后剧情画面（`Screen::Story`，如 `跳过` + 对话框），`classify_pre_login_battle_action` 未处理 `Story` 及跳过/战后奖励确认弹窗，导致再次每 `800ms` 静默空转直至 `600s` 超时。
- 同时登录前置阶段在遇到未知画面时没有任何 UI 日志输出，难以第一时间定位卡点。

## 2. 开源方案调研 (Prior Art)
- 复用项目内现有 `ocr_screen::classify_ocr_boxes` 单帧 Vision OCR 分类器与 `match_story` / `match_dialog` 规则，不新增重复关键词表；仅通过严格白名单（action reason）放行安全推进动作。
- 参考最小权限原则：所有诊断预览仅在 `!form_entered && !is_credential_or_captcha_screen(&boxes)` 时输出，严禁打印账密、验证码或表单内容。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-scene/src/ephemeral_login.rs`：扩展 `classify_pre_login_battle_action` 安全放行 `Screen::Story`（含 `ocr_story_skip` / `ocr_story_choice` / `ocr_story_controls`）与白名单 `Screen::Dialog`（`ocr_dialog_skip` / `ocr_dialog_skip_movie` / `ocr_dialog_reward` / `ocr_dialog_daily_mission` / `ocr_dialog_repeat`），并前置排除 `is_credential_or_captcha_screen` / `is_login_history_modal` / 欢迎页与切号按钮；新增 `LoginEvent::Status(String)` 做节流诊断日志。
  - `fgo-gpui/src/member_runner.rs`：将 `LoginEvent::Status(msg)` 转发到 UI `运行日志`。
- **不改（Non-Goals）**：
  - 不改动登录提交后的 `submitted == true` 认证流程。
  - 不放行任何消费 AP、购买、充值、账号注销、验证码或凭据表单动作。

## 4. 接口与状态契约 (Design Contract)
- `LoginEvent` 移除 `Copy`，新增 `Status(String)`（保留 `Debug, Clone, PartialEq, Eq`）。
- `PreLoginBattleAction` 新增 `AdvanceStory((i32, i32), &'static str)` 与 `DismissSafeDialog((i32, i32), &'static str)`。
- 诊断日志节流：动作变化时输出一次；未匹配兜底等待按相同状态每 `10s` 至多输出一次，且严格跳过凭据/验证码画面。

## 5. 验收标准 (Definition of Done)
- [ ] 单测覆盖：`Screen::Story`（含真实 `跳过` + 对话场景）、`ocr_dialog_skip`、`ocr_dialog_skip_movie`、`ocr_dialog_reward`、`ocr_dialog_repeat` 放行；凭据表单 / 验证码 / 未知弹窗拒绝放行；活动战斗仍返回 `AbortActiveBattle`。
- [ ] `cargo test --workspace` 通过且 `cargo build --release -p fgo-gpui` 无警告。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚本次改动，重新定位根因。
