# 新版 Bilibili SDK 两步式登录弹窗识别与背景标题页遮挡修复

## 1. 目标与问题 (Goal)
- 真机成员订单重启回到标题页后，新版 Bilibili SDK 登录窗（`artifacts/raw/34_bilibili_login_phone.png` / `35_bilibili_agreement_modal.png` / `36_bilibili_login_password.png`）已正常弹出，但 `ephemeral_login.rs` 仍按旧版双 Tab 表单识别，导致：
  1. `34` 号码首屏（`+86` + `请输入手机号` + `下一步` + 下方图标 `账号密码` + `• 已阅读并同意…`）既不被 `is_bilibili_sms_form` 识别，也不被 `find_password_login_tab` 命中。
  2. `35` 协议确认弹窗虽含 `隐私政策` + `同意并继续`，但文案为 `用户使用协议`；且未排除弹窗态下的表单判定。
  3. 弹窗透明背景仍露出标题页的 `清除缓存` + `区服选择`，导致 `ephemeral_login.rs` 的 `is_title_or_tap_prompt` 在未排除 `is_credential_or_captcha_screen` 的情况下误报 `account_switch_banner_not_seen`。

## 2. 开源方案调研 (Prior Art)
- 复用本项目现有 **OCR-First** 方案（macOS Vision OCR + `ephemeral_login.rs` / `account_switch.rs`），不引入坐标硬编码或额外 CV 模板依赖；所有点击坐标严格来自 OCR 文本框锚点并经过真机 3 张 1080p 截图回归校验。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-scene/src/account_switch.rs`：`is_credential_or_captcha_screen` 补充 `"账号密码"`、`"账号密码登录"`、`"注册账号"`，确保协议确认窗/账密窗不被当作非登录页。
  - `fgo-scene/src/ephemeral_login.rs`：
    - `find_agreement_confirm_button` 补充 `"用户使用协议"`；命中时重置 `title_seen_since`。
    - `find_agreement_checkbox` 兼容 Vision 将勾选圆圈并入文本首字符（如 `"• 已阅读并同意…"`）的情况，避免 `b.x0 - 16` 偏出圆圈。
    - `is_bilibili_sms_form` 与 `is_bilibili_password_form` 排除协议确认弹窗（`find_agreement_confirm_button`），且 `is_bilibili_sms_form` 支持新版两步式手机号首屏（`请输入手机号` + `下一步` / `未注册绑定` / `账号密码`），`find_password_login_tab` 支持下方 `"账号密码"` 入口（`y: 360..560`）。
    - 新增 `find_sms_next_button`（`下一步`），供短信模式两步式首屏推进，不污染 `find_sdk_submit_button`（避免密码页误判）。
    - `is_title_or_tap_prompt` 等待分支前置排除 `is_credential_or_captcha_screen` 与 `is_login_history_modal`，避免登录窗覆盖标题页时误报 `account_switch_banner_not_seen`。
    - 补齐 `34_bilibili_login_phone.png` / `35_bilibili_agreement_modal.png` / `36_bilibili_login_password.png` 真机截图回归测试，以及「弹窗覆盖标题页不触发 `account_switch_banner_not_seen`」单测。
- **不改（Non-Goals）**：
  - 不输入任何真实账号、密码或验证码。
  - 不改动验证码被动等待逻辑、凭据内存擦除逻辑及非登录页安全守卫。
  - 不改动 `fgo-device` 与 `member_runner` 的重启策略。

## 4. 接口与状态契约 (Design Contract)
- `34_bilibili_login_phone.png`：`is_bilibili_sms_form == true`、`is_bilibili_password_form == false`、`find_password_login_tab.is_some()`、`find_sms_phone_field.is_some()`、`find_sms_next_button.is_some()`、`find_agreement_checkbox.is_some()`。
- `35_bilibili_agreement_modal.png`：`find_agreement_confirm_button.is_some()`、`is_bilibili_sms_form == false`、`is_bilibili_password_form == false`。
- `36_bilibili_login_password.png`：`is_bilibili_password_form == true`、`is_bilibili_sms_form == false`、`find_password_account_field.is_some()`、`find_password_secret_field.is_some()`、`find_sdk_submit_button.is_some()`。
- 短信模式两步式：`34` 页填完手机号后点击 `下一步` 进入验证码页（仅在 `sms_phone_typed && !sms_requested` 且 `find_get_sms_button` 为 `None` 时点 `下一步`，最多点击一次）；进入验证码页后沿用原有 `获取验证码` → `WaitingSms` → `登录` 流程。
- 遮挡标题页的未识别登录弹窗不得落入 `is_title_or_tap_prompt` 触发重开或报 `account_switch_banner_not_seen`。

## 5. 验收标准 (Definition of Done)
- [ ] `34` / `35` / `36` 三张真机截图通过 Vision OCR 回归测试。
- [ ] 单测验证：登录弹窗遮挡标题页时不触发 `account_switch_banner_not_seen`；密码模式在 `34` 页点击 `账号密码` -> `35` 页点击 `同意并继续` -> `36` 页进入账密识别。
- [ ] `cargo test --workspace` 全部通过且 `cargo build --release -p fgo-gpui` 成功。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚本次改动，重新定位根因。
