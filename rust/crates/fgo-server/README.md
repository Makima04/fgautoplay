# `fgo-server` — 独立无头多成员调度服务端

完全脱离 `fgo-device` / `fgo-detect` / `fgo-scene` / `gpui` 和 macOS Vision，可在任意 Linux / macOS / 云服务器独立编译运行。

## 三角色鉴权模型
- **兑换用户（免登录）**：`GET /` + `POST /api/order`，凭兑换码提交 1–3 场委托并查看进度。
- **管理员（账号名 + 密码）**：`GET /admin` + `/api/admin/*`（PBKDF2-HMAC-SHA256 加盐哈希 + 随机随机会话令牌 + 登出吊销 + 登录失败限流）。管理成员与成员密钥、查看在线/空闲、批量发码（订单编号与兑换码分离；AES-256-GCM 加密存库，仅管理员登录后可查看明码）、检查点徽章、`安全重试 / 强行重排 / 关闭核查`。
- **成员 / 脚本用户端（独立成员密钥）**：`/api/member/*`（及只读 `GET /member`）。由管理员创建并签发/重置/吊销独立密钥（数据库仅存 SHA-256 摘要），通过心跳汇报在线与空闲槽位，系统自动把公共队列订单分配给在线空闲成员；成员永远无法访问 `/api/admin/*` 或看到兑换码。

## 启动步骤
推荐直接使用仓库根目录脚本（自动校验/建库、持久化密钥并构建启动）：
```bash
./tools/run_server.sh
```
支持通过环境变量覆盖 `FGO_BIND`、`FGO_PG_HOST`、`FGO_DB_NAME`、`FGO_DATABASE_URL`、`FGO_SERVER_STATE`；加 `--no-build` 可跳过 `cargo build`。

手动启动方式：
```bash
# 1. 首次创建数据库（只需执行一次）
createdb -h /tmp fgo_server

# 2. 首次生成并持久化 32 字节加密密钥（重启必须沿用同一密钥，否则无法解密历史兑换码）
mkdir -p ~/.local/share/fgo-server && chmod 700 ~/.local/share/fgo-server
[ -f ~/.local/share/fgo-server/code.key ] || (cargo run --release -p fgo-server -- gen-key > ~/.local/share/fgo-server/code.key && chmod 600 ~/.local/share/fgo-server/code.key)

export FGO_CODE_KEY="$(cat ~/.local/share/fgo-server/code.key)"
export FGO_DATABASE_URL="host=/tmp dbname=fgo_server"
export FGO_BIND="127.0.0.1:8732"   # 公网请放在 HTTPS 反向代理后

# 3. 启动服务
# - 本机回环 (127.0.0.1) 且管理员表为空时，会自动初始化默认账号 admin / admin，登录后请在「账号与密码」中立即修改。
# - 非回环地址 (如 0.0.0.0) 拒绝默认账号，必须先执行：
#   FGO_ADMIN_PASSWORD='请替换为强密码(至少8位)' cargo run --release -p fgo-server -- init-admin admin
cargo run --release -p fgo-server -- serve
```

## 客户端接入
成员接单执行端已合并到 `FGA` 桌面端（`fgo-gpui`），无需再运行独立 worker：
1. 打开 `FGA` → `委托调度` → `多成员服务端 (fgo-server)`。
2. 填入服务端地址（本机允许 `http://127.0.0.1:8732`，远程强制 `https://`）。
3. 成员端填入管理员签发的成员密钥上线接单（与本机手动任务共享互斥标志）；管理员端使用上方 `init-admin` 创建的账号密码登录。

## 订单登录凭据

同一台机器上的兑换页、服务端和 FGA 应同步升级。启动脚本在回环地址默认启用订单登录。手动启动时需要在启动前设置 `FGO_ALLOW_EPHEMERAL_LOGIN=1`。保留原有 `FGO_CODE_KEY`，服务端据此派生独立的登录加密密钥。不要把开启此功能的服务经代理暴露给外部网络。只向可信的本机成员进程发放成员密钥，首次使用前请更改默认管理员密码。

- 兑换页通过 `POST /api/order/login` 提交 `confirm=true` 和登录信息，在同一次更新中加密绑定并排队。旧版两步提交在确认前最多暂存三分钟。确认后不再按排队时长过期。
- 订单保存 AES-256-GCM 密文，认证数据绑定订单和登录方式。重启、待核查、重排和包月单日结束时保留。完成、关闭时在同一事务清空登录字段，删除时随订单移除。旧版未保存的密码无法恢复，请凭原兑换码补录。待核查订单补录后由管理员刷新并重试，已绑定订单不允许在兑换页换号。
- 新版成员领单声明 `deferred_login=true`，只收到登录方式。识别到目标表单后，成员通过 `POST /api/member/login-input` 用当前订单编号和有效租约取用一次。请求失败后需要核查并重新派单。短信验证码仍由客户提供，在内存中按租约单次中转。
- 客户端只向配置的设备输入，清理受控的明文缓冲区，不保存账号密码到文件或钥匙串。服务端在登录请求时解密，经本机回环传给受信成员。登录程序和设备在输入时可以接触明文。上述清理不涵盖第三方 SDK 的登录记录、系统或浏览器缓存、PostgreSQL 历史页、WAL 或备份。应独立保护数据库备份和密钥。
