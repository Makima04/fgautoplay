# 委托订单阶段检查点（Write-Ahead Checkpoint）与安全重试

## 1. 目标与问题 (Goal)
- 此前 `fgo_orders` 只记录已结算通关数 `done`，无法判断 `review` 订单究竟停在「肯定未扣 AP 的启动/登录/导航阶段」还是「可能已扣 AP 的出击/战斗阶段」，导致运维端不敢提供重试，只能关闭旧单、重发新码。
- 通过单调阶段检查点（`phase` + `ap_committed`）与「先落盘、后出击」写前顺序，在不引入自动重跑或重复扣 AP 风险的前提下，支持管理员对安全失败订单一键「安全重试（原单重排）」。

## 2. 开源方案调研 (Prior Art)
- 参考分布式任务队列的 **Write-Ahead Checkpoint / Fencing** 模式（先持久化不可逆副作用标记，确认 ACK 后才执行外部动作），以及 [GitLab Runner](https://docs.gitlab.com/ci/runners/) 仅在明确无副作用或人工确认后重排任务的原则。
- 复用 `fgo_device::DeviceIo` 增加默认空实现钩子 `before_sortie`，避免给 `SceneRunner` 引入跨线程回调或改造既有设备实现。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-device/src/adb.rs`：`DeviceIo` 增加默认空方法 `fn before_sortie(&mut self, _kind: &str) -> Result<(), DeviceError> { Ok(()) }`。
  - `fgo-scene/src/loop_runner/apply.rs`：在 `Formation start_quest` 与 `repeat_quest`（「连续出击」）真正发送点击前调用 `device.before_sortie(...)`；若返回 `Err` 则绝不点击。
  - `fgo-dispatch`：
    - `schema.sql` 增加 `phase text NOT NULL DEFAULT 'queued'`、`ap_committed boolean NOT NULL DEFAULT false`（兼容历史订单）。
    - `Report` 增加可选 `phase` 与 `ap_committed`；服务端强制单调保护（同场次内 `ap_committed` 不可从 `true` 回退到 `false`，仅当 `done` 实际增加确认结算后才复位为 `false` / `navigate`）。
    - `worker.rs` / `live.rs` 在各阶段推进前上报 `boot` → `login` → `navigate` →（点击出击前同步 ACK）`sortie` → 结算 `done + 1` → `completed`。
    - 新增受管理鉴权保护的 `POST /api/admin/retry`：仅限 `state = 'review'`；默认要求 `ap_committed = false`（零 AP 安全重排），若 `ap_committed = true` 且未显式携带 `force_ap_risk: true` 则返回 `409 Conflict` 强拦截；重排时将 `state` 置为 `'queued'`、`lease`/`expires_at`/`instance`/`review_reason` 清空、`phase = 'queued'`、保留已确认的 `done`（仅跑剩余 `runs - done` 场）。
    - `overview` 与 `admin.html` 返回并展示阶段徽章、`可能已扣 AP` 告警，以及「安全重试」（`ap_committed = false`）或高风险二次确认「强行重排」（`ap_committed = true`）。
  - `fgo-gpui`：`dispatch_client.rs`、`main.rs`、`worker.rs`、`views/tab_dispatch.rs` 同步显示阶段徽章（启动/登录/导航/已出击）、`可能已扣 AP` 提示及二次确认「安全重试」/「强行重排」按钮。
- **不改（Non-Goals）**：
  - 不做自动重试或自动重放；不改变单机 `127.0.0.1` 边界；不改战斗 AI 与选关逻辑。
  - 注意：`claim` 后若 `done > 0`（跨场部分完成重试），Worker 执行时必须只跑剩余 `runs - done` 场（`initial_done = job.done`）！

## 4. 接口与状态契约 (Design Contract)
- **关键防重扣不变式**：
  1. `before_sortie` 同步向服务端发送 `phase = 'sortie', ap_committed = true`，仅收到 HTTP `204` 后才点击 `start_quest` / `repeat_quest`。
  2. `claim` 返回的 `Job` 携带当前已确认的 `done`（默认 `0`），`Progress` 从 `job.done` 起算，Worker 只执行 `job.runs - job.done` 场，杜绝多打已完成场次。
  3. 历史旧 `review` 订单若无 `phase` 检查点（迁移默认值 `phase='queued', ap_committed=false`）：不对旧 `review` 行误判！迁移 SQL 将既有 `state IN ('running','review')` 的历史行保守标为 `phase = 'legacy_unknown', ap_committed = true`！新订单从 `queued` / `boot` 正常走精确检查点。
- `POST /api/admin/retry` 请求体：`{ "id": "<uuid>", "force_ap_risk": false }`。

## 5. 验收标准 (Definition of Done)
- [x] `fgo-scene` 单元测试 `before_sortie_fence_aborts_repeat_and_start_quest_taps` 覆盖 `start_quest` 与 `repeat_quest` 在 `before_sortie` 失败时绝对不调用 `device.tap`。
- [x] `fgo-dispatch` PostgreSQL 集成测试 `checkpoints_fence_ap_risk_and_retry_only_remaining_runs` 覆盖：`boot`/`login`/`navigate` 失败后 `ap_committed=false` 可安全重排、`sortie` 后 `ap_committed=true` 禁止普通 retry（返回 `409`）、`force_ap_risk=true` 显式确认可重排、同一场次内拒绝把 `ap_committed` 回退为 `false`、`done` 结算推进后复位为 `false` 且重排只执行剩余 `runs - done` 场（6/6 集成测试全部通过）。
- [x] `fgo-gpui` 单元测试覆盖 `OrderRow.phase` / `ap_committed` 解析与 `retry_order` HTTP 往返（17/17 通过）。
- [x] `cargo check -p fgo-gpui` 与 `cargo build --release --locked -p fgo-dispatch -p fgo-gpui` 零警告通过（注：本次 `fgo-scene` 仅跑了新增定向测试 `before_sortie_fence_aborts_repeat_and_start_quest_taps`，如需全量回归可另跑 `cargo test --workspace --locked`）。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
