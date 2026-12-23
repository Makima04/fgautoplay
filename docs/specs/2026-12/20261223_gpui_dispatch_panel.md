# GPUI 原生「委托调度」管理面板

> 对应依赖：[20261223_dispatch_accounts.md](20261223_dispatch_accounts.md)（`/api/admin/accounts` 与 `management` 字段）。

## 1. 目标与问题 (Goal)
- 目前 `fgo-dispatch` 需要单独在终端运行脚本、再打开浏览器 `http://127.0.0.1:8732/admin` 管理，与 `fgo-gpui` 桌面端入口分散。
- 保持 `fgo-dispatch` 独立进程与依赖边界不变（不往 `fgo-gpui` 引入 `axum` / `tokio` / `tokio-postgres`），在 `fgo-gpui` 新增「委托调度」Tab，通过本机 HTTP API 封装管理面板，并按需接入现有启动脚本状态检测。

## 2. 开源方案调研 (Prior Art)
- **Local Daemon Wrapper Pattern（Docker Desktop / Ollama / OrbStack）**：桌面 GUI 只作薄控制面，通过本机 HTTP API（`reqwest::blocking` + `.no_proxy()` 或轻量同步客户端）与守护进程通信，UI 崩溃、重启或关窗不影响后台队列和正在执行的周回租约。
- **GPUI 事件桥接模式**：沿用本仓库 `fgo-gpui/src/worker.rs` 的「独立工作线程 + `async_channel::Sender<AppEvent>`」模式，不引入 `tokio` 运行时；配合 `app_visible` 与当前 Tab 门控，切走页面或最小化后停止轮询，保持低 CPU 占用。
- **不直接合并 crate 的原因**：避免桌面端背上 Web 框架、PostgreSQL 与异步运行时依赖，保留 `serve`（持有 `FGO_DATABASE_URL`、`FGO_ADMIN_TOKEN`）与 `worker`（`env -u FGO_DATABASE_URL`）的权限隔离，以及未来拆分部署的空间。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-gpui` 新增 `Tab::Dispatch`（标签「委托调度」，归入 `核心作业` 侧边栏，遵循 [gui-design-system.md](../../design/gui-design-system.md) 愚人节四格漫画风配色、卡片和四档字号）。
  - 服务连接与鉴权：支持选择预设地址（实机 `127.0.0.1:8732` / 演示 `127.0.0.1:8731`）或自定义本机回环地址；管理密钥仅存内存（输入框掩码显示，且不写入 `config/` 配置文件、不进 URL、不记日志）；实机模式下可一键从 `~/.local/share/fgo-dispatch/live/admin.txt` 读入内存（不回显明文）。
  - 概览与订单列表：调用 `GET /api/info` 与 `GET /api/admin/overview?state=&page=`，展示运行模式（实机/演示、单/双实例）、各状态计数、筛选、分页，以及实例在线/占用状态。
  - 批量发码：调用 `POST /api/admin/issue`，按账号别名生成 1–100 张兑换码，仅在内存中展示当批明码，支持单条复制、全部复制、导出 TXT（收起/切换服务/重新生成时提醒并清空）。
  - 账号管理：调用 `POST /api/admin/accounts`，展示账号别名、已绑实例、忙闲状态，支持新增账号（别名、完整昵称、勾选实例）与修改实例绑定，准确翻译 `409`（重复）/ `412`（过期或外部修改）/ `423`（有排队/运行/待核查订单）错误提示。
  - 本机启停（可选确认项）：支持一键在后台启动/停止 `tools/run_dispatch_live.sh` 或 `tools/run_dispatch_demo.sh --pool`，仅管理本窗口拉起的进程（退出时安全终止并清理）；启动实机前强提示「会自动领取排队订单并消耗自然 AP」，且当 GPUI 本地正在运行自动化任务时阻止启动以防争抢模拟器。
  - `fgo-gpui/src/input.rs`：`TextInput` 增加可选密码掩码模式（`masked: bool`），用于管理密钥和昵称保护（密钥不回显、不进 `Cmd+C`）。
- **不改（Non-Goals）**：
  - 不合并 `fgo-dispatch` 与 `fgo-gpui` crate，不删除或改动网页 `/` 与 `/admin`。
  - 不往 `fgo-gpui` 引入 `axum`、`tokio` 或 `tokio-postgres`。
  - 不采集游戏密码、手机号或验证码，不实现跨主机远程管理（强校验仅允许 `127.0.0.1` / `localhost`）。
  - 本期不新增 `release` HTTP 接口（待核查订单仍提示在终端使用 `fgo-dispatch release '<订单编号>'` 处理，防止误点关闭）。

## 4. 接口与状态契约 (Design Contract)
- **涉及 crate / 文件**：
  - `rust/crates/fgo-gpui/Cargo.toml`：新增轻量同步 HTTP 客户端（建议复用 `Cargo.lock` 已有的 `reqwest = { version = "0.12", default-features = false, features = ["blocking", "json"] }`，强制 `.no_proxy()`；或 `ureq` 避免引入 `tokio` 子依赖）。
  - `rust/crates/fgo-gpui/src/dispatch_client.rs`：仅面向回环地址的强类型 API 客户端（`fetch_info`、`fetch_overview`、`issue_codes`、`save_account`）与输入校验单元测试。
  - `rust/crates/fgo-gpui/src/input.rs`：增加可选掩码选项 `with_masked(bool)`。
  - `rust/crates/fgo-gpui/src/views/tab_dispatch.rs` & `views/mod.rs` & `main.rs`：注册 `Tab::Dispatch`、面板 UI、状态机及仅在页签可见时激活的后台轮询线程（每 5 秒刷新一次）。
- **安全与边界约束**：
  - 目标 URL 强制限定 `http://127.0.0.1:<port>`（拒绝非回环主机与 HTTPS 外网请求，避免误发密钥）。
  - 管理密钥只存 `FgoGpuiApp` 运行期内存字段，切回空值/退出即销毁，严禁序列化到 `UiSettings`。
  - 切换地址或服务从 `live` 变 `demo` 时清空旧订单、当批明码与账号表单，防止跨模式误操作。
  - 对外报错只显示结构化中文原因，不把 `Authorization` header 或请求体里的昵称/明码写入 `logs/latest.log`。
  - `fgo-dispatch` 旧版（缺少 `management` 字段）时优雅降级提示「当前服务版本较旧，请重启新版 fgo-dispatch」。
- **轮询与零空转**：
  - 沿用 `needs_idle_preview` 的可见性思路：仅当 `active_tab == Tab::Dispatch && app_visible && 已连接` 时轮询，且页面操作后立即触发一次刷新。
- **前置衔接**：
  - 需先完成 [20261223_dispatch_accounts.md](20261223_dispatch_accounts.md) 的测试验收并重新编译 `release` 版 `fgo-dispatch`，确保 `8732` 实机服务包含 `/api/admin/accounts` 与 `management` 字段。

## 5. 验收标准 (Definition of Done)
- [x] `dispatch_client.rs` 单元测试覆盖：回环地址校验（拒绝非 `127.0.0.1`）、`401`/`409`/`412`/`423` 错误映射、旧版无 `management` 字段降级、回环 HTTP 往返/禁重定向、脱敏捕获演示密钥与别名/CST 时间格式化。
- [x] `input.rs` 掩码测试：密钥输入不回显明文且 `masked` 模式下禁用 `Cmd+C` 复制明文。
- [x] 轮询门控测试：非 `Tab::Dispatch` 或 `app_visible == false` 或未连接时不触发轮询。
- [ ] 在 `FGA` 桌面窗口中手动实测 `./tools/run_dispatch_demo.sh --pool`（`8731`）与 `8732` 实机面板交互（连接、筛选/分页、发码复制导出、新增与改绑账号、托管启停与断开清空，全程零 AP）。
- [x] 运行 `cargo test --workspace`（600 项通过、0 失败、16 项默认忽略）及 `cargo check -p fgo-gpui` / `cargo build --release --locked -p fgo-gpui` 零警告通过。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。

## 7. 验证记录
- `fgo-gpui` 单元测试 17/17 通过，含 `client_roundtrip_sends_bearer_refuses_redirects_and_maps_errors`、`masked_input_hides_secret_text`、`poll_gate_and_mode_change_reset`、`launcher_sanitizer_redacts_secrets_and_captures_demo_key`。
- `fgo-dispatch` 单元测试 13/13 与默认忽略的 4/4 PostgreSQL 端到端集成测试通过（零 AP）。
- `fgo-gpui` 的 `dev` 检查与 `release` 构建均零警告通过（`8732` 旧版服务已安全停止；`8731` 当前未在运行，待启动窗口做界面交互核对）。
