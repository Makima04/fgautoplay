# 成员旧租约状态恢复与网页会话持久化

## 1. 目标与问题 (Goal)
- 桌面端重启或异常退出后，若名下仍有未过期的 `running` 租约占满并发（如订单 `a6c640a4`），`fgo-gpui` 仍误显示「在线空闲，正在等待新订单」，且租约过期后需额外等待最长 15s 的后台回收周期。
- `/admin` 与 `/member` 网页端仅将登录令牌/密钥存放在 JS 内存变量（`let token=''` / `let key=''`）中，每次刷新页面都会清空登录态并强制重新登录，同时在 `fgo_admin_sessions` 留下孤儿会话。

## 2. 开源方案调研 (Prior Art)
- **Web 会话**：参考 [OWASP Session Management Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html) —— 使用 `HttpOnly; SameSite=Strict; Path=/` Cookie（HTTPS 下附加 `Secure`）避免 JS 暴露凭证，并在 Cookie 鉴权的非 GET/HEAD 请求上强制自定义头（`X-Requested-With`）防御 CSRF。
- **分布式租约**：遵循 PostgreSQL 租约语义 —— 不强抢尚未过期的 `running` 租约（避免双开窗口互相抢单），但允许在重连/领单时主动回收已过期租约（`expires_at <= clock_timestamp()`），并在桌面端明确区分 `LeaseBusy`（等待旧租约过期回收）与真正空闲。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-server`: `auth.rs`（支持 `HttpOnly` Cookie + Cookie 写请求 CSRF 头校验；成员 Cookie 严格仅限 `GET /api/member/me`）、`admin.rs`（登录下发/登出清除 Cookie，保留 JSON `token` 兼容桌面端）、`member.rs`（新增 `/api/member/session` 与 `/api/member/logout`；在 `recover_review` 心跳与 `claim` 中主动触发已过期租约回收）、`main.rs`（抽出 `reap_expired_leases` 与注册路由）、`admin.html` & `member.html`（移除内存 token/key，页面加载静默探测已有会话）。
  - `fgo-gpui`: `member_runner.rs`（新增 `IdleNotice::LeaseBusy` 与纯函数 `classify_idle_notice` 及单测）。
  - `fgo-server/tests/server.rs`（补 Cookie 鉴权、CSRF 拒绝、登出清除、成员 Cookie 越权拒绝与过期租约回收测试）。
- **不改（Non-Goals）**：
  - 不修改 `fgo-gpui` 的 Bearer Token 鉴权方式。
  - 不强行抢占未过期的 `running` 租约。
  - 不触碰已有的 `ocr_screen`、`ephemeral_login` 等其他未提交改动。

## 4. 接口与状态契约 (Design Contract)
- `/api/admin/login`：继续返回 `{ token, username, ... }`，同时下发 `Set-Cookie: fgo_admin_session=<token>; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`（`x-forwarded-proto: https` 时附加 `; Secure`）。
- `/api/admin/logout`：删除 DB 会话并下发 `Max-Age=0` 清空 Cookie。
- `require_admin`：优先读 `Authorization: Bearer`，回退读 `fgo_admin_session` Cookie；走 Cookie 且非 `GET/HEAD` 时必须携带 `X-Requested-With: fgo-admin`，否则返回 `403`。
- `/api/member/session`（需 `X-Requested-With: fgo-member`）：校验成员密钥并下发 `fgo_member_session` Cookie（`Max-Age=604800`）。`/api/member/logout`（需同头）清除 Cookie。
- `require_member`：优先读 `Authorization: Bearer`；Cookie 仅在 `GET /api/member/me` 上放行，禁止用于 `claim`/`report`/`heartbeat`/`login-input`/`login-event`。
- `reap_expired_leases`：在后台定时任务、`heartbeat(recover_review: true)` 及 `claim` 无可抢订单时按 `expires_at <= clock_timestamp()` 安全回收过期租约。
- `classify_idle_notice`：优先判断 `BlockedReview`，其次判断 `LeaseBusy`（`active_running > 0 && used >= max_concurrency`），其余为 `WaitingQueue`。

## 5. 验收标准 (Definition of Done)
- [ ] `fgo-server` 单测覆盖 Cookie 解析/构造、HTTPS `Secure` 标记。
- [ ] `fgo-server` 集成测试覆盖：admin Cookie 刷新会话复用、无 CSRF 头返回 403、logout 清除 Cookie、member Cookie 仅放行 `/api/member/me` 且拒绝 `claim`、过期租约在 `claim`/`heartbeat` 中立即回收。
- [ ] `fgo-gpui` 单测覆盖 `classify_idle_notice` 三态分支。
- [ ] `cargo test --workspace` 通过，且 `fgo-server` / `fgo-gpui` release 构建成功。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚本次改动，重新定位根因。
