# 无人值守登录奖励弹窗通用识别与 review 原因/释放闭环

## 1. 目标与问题 (Goal)
- 实机订单 `efeb660c-a7c3-4c2b-b7be-046a8388a0ee`（`player_a`, `Tiramisu64`）在拉起国服 FGO 后停留在「连续登录奖励」弹窗（背景露出 `终端`/`菜单`，底部居中 `关闭`），因 `fgo-scene::account_switch::login_surface` 仅白名单匹配 `游戏公告`/`游玩指引`/`友情点数`，将该弹窗判为 `Blocked` 并最终超时进入 `review`（`0/1`）。
- 同时 `fgo-dispatch` 丢弃了 `switch_verified_account` 的失败原因，`fgo_orders` 未持久化 `review_reason`，且 `/admin` 与 GPUI 面板缺少二次确认关闭 `review` 订单的能力。

## 2. 开源方案调研 (Prior Art)
- 参考 [MaaFramework](https://github.com/MaaXYZ/MaaFramework/blob/main/docs/en_us/3.1-PipelineProtocol.md) 的多锚点 ROI + 正反证节点判定思路，以及 [GitLab Runner](https://docs.gitlab.com/ci/runners/) 将失败原因回传到任务记录以便运维排查的模式。
- 不为单个弹窗标题写死点补丁，而是抽象所有安全「登录奖励」弹窗的共享结构契约，继续沿用 `switch_cached` 的连续两帧稳定门控与零凭证/零验证码硬停原则。

## 3. 范围与非目标 (Scope & Non-Goals)
- **要改（In Scope）**：
  - `fgo-scene/src/account_switch.rs`：`login_surface` 增加结构化「登录奖励」弹窗识别（标题含 `登录奖励` 且非 `登录记录`；正文含 `礼物盒`/`奖励`/`连续第`/`累计第` 之一；全屏无验证/凭证/协议/隐私/注销/购买/消耗/苹果/补充等敏感词；底部居中唯一 `关闭` 按钮且无 `取消`/`否`/`确认`/`同意`）。
  - `fgo-dispatch`：`schema.sql` 增加可空 `review_reason text`；`Report` 增加可选 `reason`；`live.rs` 保留并脱敏（剔除账号昵称）登录/导航失败原因；`server.rs` 落盘 `review_reason` 与超时原因 `lease_expired`；`server/admin.rs` 在 `overview` 返回 `reason` 并新增受管理鉴权保护的 `POST /api/admin/release`（与 CLI `release` 共用 SQL，仅关闭 `review` 且不重放）；`admin.html` 展示原因并支持二次确认关闭。
  - `fgo-gpui`：`dispatch_client.rs` 支持 `OrderRow.reason` 与 `release_order`；`tab_dispatch.rs` 展示 `review_reason` 并提供二次确认「关闭核查」按钮（提醒不会重放、且会立即释放队列给后续订单）。
- **不改（Non-Goals）**：
  - 不改动公网监听边界（仍仅限 `127.0.0.1`），不接入密码或验证码收集，不自动重放或自动关闭 `review` 订单。
  - 不修改战斗、选关或 `MainStory` 逻辑（多任务类型单独立项）。

## 4. 接口与状态契约 (Design Contract)
- Linear `rc:hud-misclick` 历史已达 28 例（≥ 3 阈值），已单开 `problem:root-fix` 根治工单追踪。
- 数据库迁移全部采用 `ADD COLUMN IF NOT EXISTS`，向后兼容旧版订单与旧版 Worker。
- `review_reason` 上限 160 字符、单行无控制字符，写入前剔除 `config.account` 避免昵称进入数据库或管理界面。
- `POST /api/admin/release` 仅在 `state = 'review'` 且属于当前 `profile` 时置为 `closed`，其他状态返回 `409`。

## 5. 验收标准 (Definition of Done)
- [x] `account_switch.rs` 单元测试覆盖本次实机「连续登录奖励」完整 OCR 坐标（含背景 `终端`/`菜单`），以及「累计登录奖励」变体、敏感词拦截、缺正文/缺按钮/双按钮拦截（9/9 通过）。
- [x] `fgo-dispatch` 单元测试（13/13）与 PostgreSQL 集成测试（5/5）覆盖 `review_reason` 持久化、换行清洗、`POST /api/admin/release` 鉴权（`401`）与 `409` 拦截。
- [x] `fgo-gpui` 单元测试（17/17）覆盖 `OrderRow.reason` 解析与 `release_order` HTTP 往返。
- [x] `cargo test --workspace --locked`（601 项通过、0 失败、17 项默认忽略）、`cargo check -p fgo-gpui` 与 `cargo build --release --locked -p fgo-dispatch -p fgo-gpui` 零警告通过。
- [x] Linear `SAK-93`（`problem:root-fix`, `rc:hud-misclick`）与 `SAK-94` 已更新为 `Done`。未擅自释放或重跑 `efeb660c`（需用户重启新版 `FGA` / `run_dispatch_live.sh` 后自行核实关闭，避免未确认消耗 AP）。

## 6. 止损规则
- 同一问题连续修 3 次未通过验收 → 立即停止并回滚到上一个可用 commit，重新定位根因。
