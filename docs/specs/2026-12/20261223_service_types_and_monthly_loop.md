# 兑换码绑定业务类型（含每月周回订阅调度）

## 1. 目标与问题 (Goal)
- 现状问题（见 `rust/crates/fgo-server/src/index.html`、`admin.html`、`schema.sql` 与 `fgo-gpui/src/views/tab_server.rs`）：
  1. 管理员发码时只有可选的自由文本 `quest` / `note`，**没有必填业务类型**。
  2. 兑换页（`/`）让客户自己选择「1–3 场」，与实际业务套餐不符（客户截图 `127.0.0.1` 红框区域）。
  3. 数据库 `fgo_srv_orders` 硬编码了 `runs BETWEEN 1 AND 3`，且 `fgo-gpui/src/member_runner.rs` 固定走 `QuestNavMode::FreeFarm`，无法表达「主线通关」「自由本」「主线通关+自由」「戴冠战次数」「每月周回」。
- 目标：将任务类型改为**管理员发码时必选并与兑换码强绑定**的 5 类业务套餐，兑换页取消客户选场次下拉框、改为只读展示兑换码绑定内容并提交委托；其中「每月周回」建模为支持**动态修改配置**的 30 天每日调度任务。

## 2. 开源方案调研 (Prior Art)
- **PostgreSQL 周期任务 + 租约状态机 + 凭证履约**：
  - 采用经典的「父订阅/凭证表 + 每日子执行记录 `(order_id, run_date)` 唯一约束 + `FOR UPDATE SKIP LOCKED` 领单租约」模式：
    - 避免引入 Redis / 消息队列 / `pg_cron` 额外依赖，直接利用现有 `tokio-postgres`。
    - `UNIQUE (order_id, run_date)` 保证同一游戏日绝不重复执行。
- **AzurLaneAutoScript (Alas) / MaaAssistantArknights (MAA) 每日任务架构**：
  - **Alas**：以「独立任务生命周期 + 动态推迟下次执行时间（服务器日切重置）」驱动每日登录、领奖与刷本。
  - **MAA**：通过声明式任务流水线（启动登录 → 领签到/邮件/日常任务 → 消耗体力刷指定本）串联日常闭环。
  - **本项目取舍**：继续复用 Rust `fgo-scene` 的显式 FSM 与 macOS Vision OCR，不引入 Python/C++ 运行时；把「每月周回」拆解为服务端调度器（Phase 1）与成员端日常流水线（Phase 2），先确保数据契约、鉴权与 UI 完整闭环。

## 3. 范围与非目标 (Scope & Non-Goals)
- **本期建议分阶段落地**：
  - **Phase 1（服务端 Schema + API + 网页 `/`, `/admin`, `/member` + `fgo-gpui` 面板 + `member_runner` 模式路由）**：
    - 5 种必填 `service_type` 与兑换码强绑定；管理员后台（Web `/admin` 和 `fgo-gpui`）发码必填类型与对应参数。
    - 兑换页 `/` 移除「选择场次（1–3 场）」下拉框，只读展示绑定套餐与参数（若开启本机一次性登录，保留登录折叠区）。
    - 「每月周回」父订单 + `fgo_monthly_runs` 每日子任务表 + 配置实时修改接口（`POST /api/admin/order-config`，以及按需确认是否允许客户在兑换页修改每日刷本内容）。
    - `member_runner.rs` 解除 `FreeFarm` 与 `runs <= 3` 写死限制，按 `service_type` 路由到 `MainStory` / `FreeFarm` / `GrandDuel`。
  - **Phase 2（`fgo-scene` 真机执行能力补齐，单独 spec/提交验收）**：
    - `主线通关+自由` 的自动衔接与自由本大地图寻路。
    - `戴冠战次数` 按指定次数（而非仅推到 VII 通关）的重复出击计数。
    - `每月周回` 的 `PresentBox`（礼物箱一键领取）与 `MasterMission`（御主任务领奖）自动操作循环（目前 `screen_graph.rs` 仅支持画面识别与导航，尚无自动领奖点击闭环）。
- **不改（Non-Goals）**：
  - 不在服务端数据库/日志/配置中持久化任何游戏账号密码、手机号或短信验证码（维持零凭据原则）。
  - 不绕过 B 站人机验证或修改游戏客户端。
  - 不改动旧版 `fgo-dispatch` 单机包。

## 4. 接口与状态契约 (Design Contract)

### 4.1 枚举定义（5 种业务类型，必填）
| `service_type` | 中文名称 | 发码必填/默认参数（`service_config jsonb`） | 执行模型 |
| :--- | :--- | :--- | :--- |
| `main_story` | 主线通关 | `target_chapter`（可选，空=推到当前最新/止步） | 单次任务 |
| `free_quest` | 自由本 | `quest`（目标关卡关键字）、`runs`（或 `max_runs`） | 单次任务 |
| `main_and_free` | 主线通关+自由 | `target_chapter`（可选）+ 自由本范围/策略 | 单次复合任务 |
| `grand_duel` | 戴冠战次数 | `runs`（管理员指定次数，移除 1–3 上限，改为 e.g. `1..=999`） | 单次计次任务 |
| `monthly_loop` | 每月周回 | `duration_days`（默认 30）、`reset_hour`（默认 4，UTC+8）、`claim_login` / `claim_presents` / `claim_missions`（布尔，默认 true）、`daily_quests`（可修改的每日刷本列表：关卡 + 次数/体力上限） | 每日周期订阅 |

### 4.2 数据库变更（`rust/crates/fgo-server/src/schema.sql`）
- `fgo_srv_orders` 新增/调整：
  - `service_type text NOT NULL CHECK (service_type IN ('main_story', 'free_quest', 'main_and_free', 'grand_duel', 'monthly_loop'))`（老数据迁移时暂映射为 `free_quest`）。
  - `service_config jsonb NOT NULL DEFAULT '{}'::jsonb`（存目标关卡、章节、每月周回开关及每日副本列表等）。
  - 放宽 `runs` 约束：
    - `main_story` / `main_and_free` / `monthly_loop`：`runs` 可表示总天数（`monthly_loop` 为 `duration_days`）或 `1`（阶段单次）；`free_quest` / `grand_duel` 使用管理员指定的 `runs`（待确认上限，建议 `1..=999`）。
    - 移除 `CHECK ((state = 'unused') = (runs IS NULL))` 中假设“兑换时才定 `runs`”的语义，改为**发码时即确定**套餐与 `runs`。
  - `monthly_loop` 专用字段与子表：
    - `expires_date date` / `next_run_at timestamptz` / `account_alias text`（成员本机已缓存账号别名，服务端不存密码）。
    - 新表 `fgo_monthly_runs`：`id`, `order_id REFERENCES fgo_srv_orders(id)`, `run_date date NOT NULL`, `state`（`queued`/`running`/`completed`/`review`/`skipped`）, `snapshot_config jsonb`, `assigned_member_id`, `lease`, `expires_at`, `phase`, `ap_committed`, `review_reason`, `completed_at`，**`UNIQUE (order_id, run_date)`**。

### 4.3 API 契约变更
- `POST /api/admin/issue`：
  - `service_type` **必填**（缺失或非法直接 `400 Bad Request`）。
  - 对应 `service_config` 按类型校验（如 `free_quest` 必填 `quest` 与 `runs`；`grand_duel` 必填 `runs`；`monthly_loop` 必填/默认 `duration_days` 与每日刷本配置）。
- `POST /api/admin/order-config`（新增）：
  - 修改 `monthly_loop`（或尚未执行的 `unused`/`queued` 订单）的 `service_config` / `account_alias`，变更即时生效于**后续**尚未领取的每日任务（已 `running` 的当日任务保持 `snapshot_config` 不变，防止中途漂移）。
- `POST /api/order`（公开兑换/查单）：
  - **不再接收**客户传入的 `runs`（如传入非空 `runs` 直接拒绝 `400`，防止篡改套餐）；改为仅凭 `code` 查单，带 `confirm: true` 时将 `unused -> queued`（`monthly_loop` 同时激活首日 `fgo_monthly_runs`）。
  - 返回 `service_type`、`service_label`、`service_config`（脱敏）、进度（单次显示 `done / runs`；每月周回显示 `completed_days / duration_days` 与当日任务状态）。
- `POST /api/member/claim` / `POST /api/member/report`：
  - 领单下发 `service_type`、`service_config`、及可选 `run_date`（`monthly_loop` 当日执行）。
  - 放宽 `done > 3` 校验，改为 `done <= order.runs`（或 `monthly_loop` 当日任务单独回报完成）。

### 4.4 UI 变更
- `index.html`（`/` 兑换页）：
  - 删除 `选择场次（1–3 场，不补体力）` 下拉框与文案中的「1–3 场」。
  - 展示绑定的业务类型徽章（如 `戴冠战次数 · 10 次` / `每月周回 · 30 天`）及摘要（每月周回展示每日签到/任务/副本明细与每日打卡进度）。
- `admin.html`（`/admin`）与 `fgo-gpui/src/views/tab_server.rs`：
  - 发码表单增加必选下拉「业务类型」（5 项，不设空值占位为默认可提交项，未选禁止提交），并按所选类型动态显示对应参数区（关卡/次数/章节/每月周回每日任务配置）。
  - 订单列表中对 `monthly_loop` 提供「修改周回配置」入口（修改每日刷本列表、开关、剩余天数或暂停/恢复）。
- `member.html` 与 `fgo-gpui` 成员端列表：同步显示业务类型标签与参数摘要。

### 4.5 待确认边界（需用户拍板）
1. **「每月周回」谁可以修改配置？** 仅管理员后台可改，还是兑换用户凭兑换码也能在 `/` 修改每日刷本列表？
2. **「每月周回」每日如何切号/登录？** 成员本机模拟器缓存账号别名（零密码存服务端），还是单台模拟器固定跑指定账号？
3. **「自由本」「戴冠战次数」的参数范围**：次数上限（如 `1..=999`？），以及是否允许吃苹果补体力（默认继续不补体力/自然 AP？）。
4. **「主线通关」与「主线通关+自由」的交付粒度**：按「推到最新/指定章节」一次性挂单，还是支持填写目标特异点/异闻带？
5. **落地顺序**：是否先完成 Phase 1（服务端 Schema + API + Web/GPUI 面板 + `member_runner` 模式路由）并跑通测试，再单独立项 Phase 2（`fgo-scene` 补齐礼物箱/御主任务领奖闭环与主线后自由本大地图寻路）？

## 5. 验收标准 (Definition of Done)
- [x] `POST /api/admin/issue` 缺失或非法 `service_type` 时返回 `400`；5 种类型均可在 `/admin` 与 `fgo-gpui` 管理员面板发码并校验对应参数。
- [x] `/` 兑换页不再出现场次下拉框，正确只读展示兑换码绑定套餐；客户端若伪造 `runs` 调用 `/api/order` 返回 `400`。
- [x] PostgreSQL 集成测试覆盖：5 种类型发码/兑换、戴冠战次数（`runs = 15` 不再被 `<= 3` 拦下）、每月周回 `UNIQUE (order_id, run_date)` 幂等防重跑、暂停/恢复、动态修改配置后未领单日任务读到新配置且运行中快照不变。
- [x] `fgo-server`（6 单测 + 4 PG 集成测试）与 `fgo-gpui`（23 单测）全部通过；待执行 `cargo test --workspace`。

### 已采用的 Phase 1 默认决策（2026-12-23）
- 配置修改权限：暂定仅管理员后台（Web `/admin` 与 `fgo-gpui`）可调用 `POST /api/admin/order-config` 修改（含 `duration_days`、`reset_hour`、`claim_login` / `claim_presents` / `claim_missions`、`daily_quests`、`paused`、`account_alias`）。如需开放客户凭兑换码自改 `daily_quests`，可后续小步追加。
- 每日登录策略：服务端不存密码，使用可选 `account_alias` 标记成员端本地已缓存会话。
- 次数范围与体力策略：`free_quest` / `grand_duel` 上限提升至 `1..=999`，默认不自动吃苹果（`allow_apple: false` / `ApplePolicy::Stop`）。
- 执行端安全降级：`member_runner.rs` 已按 `service_type` 路由 `main_story` / `free_quest` / `grand_duel`（若提前打完 VII 而未满目标次数则转 `review`）；`main_and_free` 与 `monthly_loop` 在 Phase 2 补齐 `fgo-scene` 自动领奖/自由本衔接前诚实转 `review`，绝不虚假报完成。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
