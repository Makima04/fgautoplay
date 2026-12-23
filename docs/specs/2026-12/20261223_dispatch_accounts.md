# 网页账号管理和本机接单客户端

## 1. 目标与问题
管理员可在 /admin 添加账号、调整账号允许使用的模拟器，并直接发码。页面能解释哪台主机接单、哪些实例可调度。修正服务端和 Worker 各自持有启动时账号快照的问题。

## 2. 开源方案调研
借鉴 [GitLab Runner](https://docs.gitlab.com/ci/runners/configure_runners/) 按条件匹配执行端，结合实际轮询和进度回报判断连接状态。沿用本机配置，通过 [tempfile](https://docs.rs/tempfile/latest/tempfile/struct.NamedTempFile.html) 同目录原子替换，避免维护两套账号数据。

## 3. 范围与非目标
双实例后台增加账号列表、新增、修改绑定和本机客户端状态。管理员录入唯一别名与完整 B 站登录昵称，勾选一台或两台已授权的模拟器。公开页面只显示所持兑换码的别名。首次登录仍在游戏内完成。此次不采集密码、验证码，不改昵称归属，不增加跨主机接单或独立桌面客户端。

## 4. 接口与状态契约
- 使用独立管理密钥，配置只允许写入账号字段。实机持久保存到原配置，演示使用临时副本。校验唯一性、实例白名单、写入冲突。排队、执行或待核查的账号禁止换绑。
- 保存后发码、兑换、调度和客户端按新配置工作。客户端在操作设备前再次核对绑定。旧码不能转给其他身份。现有单实例功能保留。
- 后台按实例显示最近接单联系、任务占用和已绑账号。区分客户端连接、模拟器启动和游戏登录。模拟进度明确标识。

## 5. 验收标准
- [x] 运行中的客户端无需重启即可领取新账号订单，换绑后只允许目标实例执行，旧码和重启后配置有效。
- [x] 权限、无效输入、换绑冲突、离线提示和演示隔离有测试。临时数据库验证、工作区测试与 `fgo-gpui` 零警告编译均已通过（零 AP）。

## 6. 止损规则
同一问题连续三次失败时撤回本次相关修改并重新定位。保留用户正在运行的服务与实机数据。

## 7. 验证记录
- 按用户确认停止旧版 `8732` 实机服务（数据库保留 1 条 `review` 与 1 条 `unused` 订单，无 `running`/`queued`）。
- `cargo test --locked -p fgo-dispatch` 13 项单元测试通过（含 `polls_and_heartbeats_expire_independently_of_orders`）。
- `cargo test --locked -p fgo-dispatch --test dispatch -- --ignored` 4 项 PostgreSQL 集成测试全部通过，含 `admin_account_changes_reach_an_already_running_worker`（覆盖鉴权、参数校验、运行中免重启接单、忙时 `423`、换绑生效、重启持久化与外部修改 `412` 保护）。
- 已重新构建 `release` 版 `fgo-dispatch`，并通过 `cargo test --workspace`（600 项通过，16 项默认忽略）与 `cargo check -p fgo-gpui` 零警告验证。后续可在 [GPUI 委托调度面板](20261223_gpui_dispatch_panel.md) 中直接操作 `/api/admin/accounts` 与查看实例在线状态（零 AP）。
