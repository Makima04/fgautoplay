# SAK-99 订单登录凭据生命周期

## 1. 目标与问题
用户已明确要求直接修复。排队、重启及重排会让一次性内存凭据消失。未结束订单应保留加密凭据，登录时按租约取用一次。禁止用当前模拟器账号替代。

## 2. 开源方案调研
- 参考 [Vault response wrapping](https://developer.hashicorp.com/vault/docs/concepts/response-wrapping) 的单次领取语义。本机已有 PostgreSQL，用条件更新兑现租约，无需部署额外服务。
- 使用 [ring](https://docs.rs/ring/latest/ring/aead/struct.LessSafeKey.html) 的 HKDF 和 AES-256-GCM，独立用途密钥及订单关联数据防止串单。[zeroize](https://docs.rs/zeroize/latest/zeroize/) 负责应用持有的敏感缓冲区清除。
- 用 [PostgreSQL 行触发器](https://www.postgresql.org/docs/current/trigger-definition.html) 统一处理终态，覆盖普通订单和包月父单。

## 3. 范围与非目标
服务端、兑换页、GPUI 成员、登录表单和 ADB 输入。沿用回环限制和人工验证码，不保存短信码到数据库，不修改战斗策略、第三方 SDK 会话或历史备份。

## 4. 接口与状态契约
- 订单保存绑定密文和登录方式。领取只发元数据，旧成员禁止领取带凭据订单。旧单缺失可凭原码补录，待核查仍需管理员重排。
- 登录表单就绪后，已认证成员以有效租约在 login 阶段取一次。登录失败/核查保留密文，新租约重新授权。完成、关闭或删除即清除在线绑定。短信挑战仅内存，按租约隔离。
- 输入后即清理程序内凭据。禁止打印凭据、将口令置于本机命令行或自动重复输入。

## 5. 验收标准
- 测试密钥用途隔离、串单拒绝、重启和重排、重复/错误租约、终态清理、旧单补录、验证码隔离、客户端延迟取用。
- 隔离 PostgreSQL 集成测试及 cargo test --workspace。不使用真实密码或重排用户订单。

## 6. 止损规则
同一问题连续三次修复失败即停止并回到本次修改前的可用状态，保护已有工作区变更。
