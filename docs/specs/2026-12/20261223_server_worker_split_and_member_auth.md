# 服务端与脚本用户端彻底拆分 + 管理员/成员双角色登录模式

## 1. 目标与问题 (Goal)
- 目前 `fgo-dispatch` 把无头服务端（Axum + PostgreSQL）和本机执行端（`fgo-device`/`fgo-detect`/`fgo-scene` + BlueStacks 控制）混在同一个 crate 与 `127.0.0.1` 单令牌进程里，无法独立部署服务端，也无法支持多个脚本用户端（成员）各自接入、上报在线/空闲并被分配任务。
- 拆分后形成清晰的三角色模型：
  1. **兑换用户（免登录）**：打开 `/` 输入兑换码下单（1–3 场）与查进度，无需登录。
  2. **管理员（Admin 登录）**：管理成员与成员密钥、查看所有成员在线/空闲状态、发码、分配任务（自动派给空闲成员或指定成员）、查看 `review_reason`/检查点、执行安全重试或关闭核查。
  3. **成员 / 脚本用户端（Member 登录 / 独立密钥）**：运行脚本的成员直接在 `FGA` 桌面端（`fgo-gpui` 内置成员接单线程）中用服务器地址 + 成员密钥接入，上报在线/空闲槽位，与本机手动任务互斥（共享 `local_busy_flag`），主动拉取已分配给自己的订单并回传 Write-Ahead Checkpoint 与进度。

## 2. 开源方案调研 (Prior Art)
- 参考 [GitLab Runner](https://docs.gitlab.com/ci/runners/long_polling/) 与 **Buildkite Agent**：每台 Worker 使用服务端管理员签发的**独立哈希令牌**（`token_hash`），通过主动出站心跳维护 `online` / `busy` / `offline` 状态。
- 沿用本仓库现有的 **PostgreSQL `FOR UPDATE SKIP LOCKED` + 部分唯一索引** 做原子领单与并发互斥，沿用已落地的 Write-Ahead Checkpoint（`phase` + `ap_committed`）防止重复扣 AP。
- 不引入 `sqlx` 或独立消息队列，保持 `axum 0.8` + `tokio-postgres 0.7` 最小依赖面。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - **Crate 拆分（彻底解耦）**：
    - `rust/crates/fgo-server`（新）：纯无头 HTTP + PostgreSQL 服务端，**零 `fgo-device` / `fgo-detect` / `fgo-scene` / `gpui` / macOS Vision 依赖**，可独立编译部署到 Linux / Docker / 云服务器。
    - `rust/crates/fgo-gpui`（合并用户端/成员端）：保留桌面控制面板并内置成员接单线程（`src/member_runner.rs` + `src/server_client.rs`），通过 `FGO_SERVER_URL`（本机 `http` / 远程强制 `https`）+ 成员密钥主动出站连服务端，**不连数据库、不含服务端路由**，并与本机手动任务共享 `AtomicBool`（`local_busy_flag`）防止抢占同一模拟器。原独立 `fgo-worker` crate 已合并移除。
  - **数据库 Schema（新增成员与任务分配）**：
    - `fgo_members`：`id`, `name`（唯一别名）, `token_hash`（SHA-256 摘要，仅创建/重置时返回一次明文密钥）, `status`（`enabled` / `revoked`）, `max_concurrency`（默认 1，支持多模拟器 2）, `last_heartbeat`, `idle_slots`, `active_count`, `created_at`。
    - `fgo_orders` 新增：`assigned_member_id`（可空；为空时进公共池派给任一在线空闲成员，非空时仅该成员可领），保留已有 `phase` / `ap_committed` / `review_reason` / `done` / `runs` / `state`。
    - `fgo_admins`（或环境变量 `FGO_ADMIN_TOKEN` 起步）：管理员凭据独立于成员密钥与数据库配置；后续可扩展多管理员表。
  - **鉴权与网页路由（三权彻底隔离）**：
    - 公开免登录：`GET /`、`GET /api/info`、`POST /api/order`（仅凭兑换码查/下单）。
    - 管理员（`Authorization: Bearer <admin_token>`）：`GET /admin`、`GET /api/admin/overview`、`POST /api/admin/members`（新增/启用/吊销/重置密钥）、`POST /api/admin/issue`（发码，可选 `target_member_id` 与任务信息）、`POST /api/admin/assign`（手动改派未出击/排队订单给某成员或公共池）、`POST /api/admin/retry`、`POST /api/admin/release`。
    - 成员/脚本用户端（`Authorization: Bearer <member_token>`）：`GET /member`（成员只读网页工作台，可选）、`POST /api/member/heartbeat`（上报 `idle_slots` / `busy_slots`）、`POST /api/member/claim`（仅领取 `assigned_member_id = me` 或公共池订单）、`POST /api/member/report`（校验订单归属 `assigned_member_id = me` 并推进检查点/进度）。
  - **网络与监听**：
    - `fgo-server` 支持 `FGO_BIND`（默认 `127.0.0.1:8732`，显式配置可绑 `0.0.0.0:8732` 放反向代理后）。
    - `fgo-gpui` 放开为可配置 `FGO_SERVER_URL`（本机允许 `http://127.0.0.1` / `localhost`；远程地址强制 `https://`）。
- **不改（Non-Goals）**：
  - 本期不收集游戏账号密码、短信或验证码；成员端游戏账号仍由各成员本地已授权会话管理。
  - 本期不接入主线推进/多 `task_kind`（拆分稳固后单独立项）。
  - 本期不写 Dockerfile/公网证书自动化（只确保 `fgo-server` 在 Linux 无 macOS 依赖可编译运行）。

## 4. 接口与状态契约 (Design Contract)
- **已确认设计决策（2026-12-23）**：
  1. **先提交存档**：拆分前已将上一轮登录弹窗、OCR 大小写、检查点与安全重试提交为干净 checkpoint。
  2. **恢复 `订单编号 ≠ 兑换码`，且仅管理员可查看明码**：数据库保留 `code_hash`（SHA-256 索引查单）与 `code_enc`（AES-256-GCM 随机 nonce 加密存储，密钥来自 `FGO_CODE_KEY` 32 字节 Base64/Hex）。游客与成员/Worker 日志永远看不到未用兑换码；管理员登录后可通过 `overview` 显式查看/复制。
  3. **管理员账户名 + 密码登录**：新增 `fgo_admins`（Argon2id 加盐哈希）与 `fgo_admin_sessions`（随机不透明令牌的 SHA-256 摘要，带过期时间与登出吊销）；CLI 提供 `fgo-server init-admin <username>`（从 `FGO_ADMIN_PASSWORD` 或 stdin 读取，不写死、不记日志）。成员仍由管理员创建并签发/重置/吊销独立成员密钥（仅存 `token_hash`）。
  4. **自动分配给在线空闲成员**：订单默认进入公共池（`assigned_member_id IS NULL`），由在线且有空闲槽位的启用成员通过 `FOR UPDATE SKIP LOCKED` 原子领取并绑定 `assigned_member_id = member.id`。
- **在线与空闲判定**：服务端按 `now() - last_heartbeat < 30s` 判定 `online`（超时显示 `offline`），按 `online && enabled && idle_slots > 0 && active_count < max_concurrency` 判定 `idle`；后台清理或重启过期检查将失联租约保守置入 `review`（绝不自动重放）。
- **防串单/越权**：成员密钥 A 无法调用 `/api/admin/*`，无法上报或操控分配给成员 B 的订单；被吊销（`revoked`）后立即返回 `401`。
- **保留兼容**：既有 `fgo-dispatch` 单机包在过渡期保留不破坏已有命令（待确认切换完毕后再决定是否归档）。

## 5. 验收标准 (Definition of Done)
- [x] `fgo-server` 的 `Cargo.toml` 零 `fgo-device`/`fgo-detect`/`fgo-scene`/`gpui` 依赖，可独立构建运行（仅依赖 `axum`/`tokio`/`tokio-postgres`/`ring`/`sha2`/`base64`/`serde`/`uuid`）。
- [x] `fgo-gpui` 已合并内置成员接单线程（原 `fgo-worker` 已移除），不含数据库与服务端依赖，通过服务端地址（本机 `http` / 远程强制 `https`）+ 成员密钥连接 `fgo-server`，并与本机手动任务共享 `local_busy_flag` 互斥。
- [x] PostgreSQL 集成测试 `admin_login_member_keys_auto_assign_code_privacy_and_checkpoints` 覆盖：免登录兑换、管理员账号名+密码登录与登出、成员创建与吊销立即 `401`、成员鉴权隔离（不能访问 `/api/admin/*`、不能上报他人订单）、心跳在线/空闲切换、公共池自动分配与并发上限、`order_id != code` 且仅管理员解密查看明码、检查点与安全重试。
- [x] 网页 `/`（免登录兑换）、`/admin`（账号密码登录、成员与密钥管理、明码查看、自动分配与检查点操作）、`/member`（只读工作台）与 `fgo-gpui` 双模式面板均已落地并构建通过。
- [x] `fgo-server` 与 `fgo-gpui` 单元测试、PG 集成测试及 `release` 构建通过。

## 6. 止损规则
- **2026-12-23 调整**：按用户要求取消独立 `fgo-worker` 二进制，将成员接单执行端合并进 `fgo-gpui`，仅保留 `fgo-server` 单独无头部署。
