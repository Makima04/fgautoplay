# 个人本机 Demo：兑换页一次性内存态 B 站账密 / 短信登录

## 1. 目标与问题 (Goal)
- 在你本机个人 Demo 场景下，允许 `/`（兑换页）在提交委托时可选填写 **B 站账号 + 密码** 或 **手机号 + 短信验证码**，由 `fgo-server` 通过**纯内存一次性通道**交给本机 `fgo-gpui`（实机模式）填入模拟器内的 B 站 SDK 登录框，免去每次手动进模拟器切新号。
- 变更现有 [20261222_account_switching.md](20261222_account_switching.md) 与 [20261223_server_worker_split_and_member_auth.md](20261223_server_worker_split_and_member_auth.md) 中“默认零凭据”边界：仅在显式开启开关且本机回环监听时生效。

## 2. 开源方案调研 (Prior Art)
- **Android 文本输入**：
  - `adb shell input text` 会经过宿主机与 Android `sh` 双层解析，遇到空格（需转 `%s`）及 `&`、`$`、`?`、`!`、引号等字符易被截断或误解释；在 Rust 中通过 `Command::args` 传参 + Android 端 POSIX 单引号安全转义（仅允许可打印 ASCII，拒绝控制字符）可避免注入与常见截断。
  - 若密码含非 ASCII 或复杂符号，备选方案是通过 `scrcpy` 剪贴板同步 + `KEYCODE_PASTE` (279) 粘贴；首期先支持可打印 ASCII 的安全转义输入，遇到不支持字符直接提示切换短信登录或剪贴板方案。
- **B 站 SDK 风控边界**：
  - B 站登录通常触发极验滑动/点选验证码或设备风控。按工程与安全底线，**绝不接入打码平台、绝不自动破解/绕过人机验证**；一旦 OCR 检测到人机/安全验证画面，立刻暂停并等待你在模拟器可见窗口手动完成验证。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-server`：
    - 新增显式开关环境变量 `FGO_ALLOW_EPHEMERAL_LOGIN=1`（**默认关闭**）；若开启且 `FGO_BIND` 不是回环地址（`127.0.0.1` / `::1`），启动直接报错拒绝，防止个人 Demo 误暴露到公网。
    - `App` 新增内存态 `Mutex<HashMap<String, EphemeralLogin>>`（不写 PostgreSQL、不建新列、不写日志、不落盘），记录 TTL（默认 180 秒，到期或消费一次后立即 `remove` 并覆盖清零）。
    - `/api/info` 返回 `ephemeral_login: bool`；`/` 仅在 `ephemeral_login == true` 时显示可选登录折叠区（切换「已缓存昵称（默认）」/「B 站账号+密码」/「手机号+短信验证码」）。
    - 新增 `POST /api/order/login`（带兑换码 + 登录模式 + 凭据）与 `POST /api/order/sms-code`（在脚本已点「获取验证码」后回填短信码）；`/api/member/claim` 仅在开启开关时随任务一次性 `take()` 下发并立刻从服务端内存移除。
    - 后台 `expire_and_prune` 定时清理超时未消费的内存凭据。
  - `fgo-device`：
    - `AdbDevice` 与 `DeviceIo` 增加默认返回不支持的 `input_text_ascii(&mut self, text: &str)` 方法（避免破坏其他测试 mock），封装严格的 Android shell 单引号转义与 `%s` 空格编码，日志绝不打印输入内容。
  - `fgo-scene` (`account_switch.rs`)：
    - 保留现有 `switch_verified_account`（零凭据已缓存切换）不变；新增独立入口 `login_with_ephemeral_credentials(...)`：
      - 支持从 `登录记录` 点「切换其他账号」进入 B 站 SDK 登录表单（仍严格拉黑 `账号注销`、`清除缓存`、`区服选择`）。
      - 密码模式：OCR 精确识别「密码登录」页的账号框、密码框、协议勾选（如有未勾选提示/确认）及「登录」按钮，逐项填写后点击登录。
      - 短信模式：OCR 精确识别「短信登录」页手机号框、「获取验证码」、验证码框与「登录」按钮；点完「获取验证码」进入 `waiting_sms` 等你回填短信码。
      - **遇到滑动/点选/安全验证（人机验证）**：立即进入 `waiting_human_captcha` 等待你在模拟器窗口手动点完（轮询画面，验证弹窗消失后自动继续；超过 120 秒未完成则转 `review`）。
  - `fgo-gpui`：
    - `server_client.rs` 与 `member_runner.rs`（仅实机模式生效）：消费一次性凭据后即刻丢弃；密码/短信码绝不写入 `worker_logs` 或 `logs/latest.log`；若遇到「待你过验证」或「待你填短信码」，在界面清晰提示。
    - **顺手修复前置误触隐患**：`runner_demo` 日志与状态行明确区分「演示模拟完成」，避免再把演示结果看成实机完成（可选单独提交）。
- **不改（Non-Goals）**：
  - 不做密码持久化存储（数据库/文件/配置一律零凭据）。
  - 不做任何滑块/点选/图形人机验证码的自动识别、求解或绕过。
  - 不做公网明文传输；不把此模式默认开启给多成员远程队列。
  - 不绕过 B 站设备风控或修改 SDK/客户端二进制。

## 4. 接口与状态契约 (Design Contract)
- **前置开关**：`FGO_ALLOW_EPHEMERAL_LOGIN=1` 且 `FGO_BIND` 为 loopback（默认 `127.0.0.1:8732`）。未开启时相关端点返回 `404`，页面不展示输入框。
- **数据结构（纯内存）**：
  ```rust
  enum LoginInput {
      Password { account: String, password: String },
      SmsRequest { phone: String }, // 阶段1：填手机号并触发获取验证码
  }
  struct EphemeralEntry {
      input: LoginInput,
      sms_code: Option<String>,     // 阶段2：客户通过 /api/order/sms-code 回填
      expires_at: Instant,          // 默认 +180s
  }
  ```
- **边界情况**：
  - 离开 B 站 SDK 登录表单（OCR 不再命中）立即停止输入，防止把密码误输到游戏内聊天/搜索框。
  - 账号已登录但昵称不同：先走现有「个人空间 → 返回标题画面 → 登录记录 → 切换其他账号」。
  - 同一订单重复提交/重放：旧内存凭据覆盖或拒绝，已 `running` 且离开登录态时拒绝写入。
  - 服务端重启：内存态自然清空，订单停留在 `queued`/`review`，不残留密码。
  - 日志脱敏：所有错误文案、`sanitize_reason`、`worker_logs` 一律不得回显 `account`、`phone`、`password`、`sms_code`。

## 5. 验收标准 (Definition of Done)
- [x] `fgo-server` 单测/集成测试：开关关闭时端点 `404`；非回环绑定拒绝开启；凭据在 `claim` 后立即从内存清除、超时自动清理，且 `fgo_srv_orders` 表与日志无任何明文凭据。
- [x] `fgo-device` 单测：`encode_android_input_text` 正确转义单引号、空格（`%s`）、`$`、`&`、`\`、`;`、`?`、`!`，拒绝控制字符与非 ASCII。
- [x] `fgo-scene` 单测：合成 `OcrBox` 覆盖密码登录页定位、短信登录页定位、非登录页拒填、以及检测到人机验证时返回人工等待状态（不点击验证区域）。
- [x] `fgo-gpui` 实机模式：演示模式拒绝消耗真实登录凭据；`logs/latest.log` 与 UI 日志无任何凭据回显（`cargo test -p fgo-gpui --locked` 19 项通过，未新增警告）。
- [ ] 在你的模拟器上用实机模式跑一次真实登录验证（遇人机验证手动完成后确认进入终端）。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 停止并回滚到上一个可用 commit，重新定位根因。
- 实机调试时如发现 B 站 SDK 页面改版或存在多层风控控件无法稳定用 OCR 定位，立即停在安全报错位置，不盲点未知坐标。
