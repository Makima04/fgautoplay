#!/bin/bash
# Foreground launcher for the standalone headless `fgo-server`.
set -euo pipefail
umask 077

cd "$(dirname "$0")/../rust"

fail() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# -le 1 ]] || fail "用法: ./tools/run_server.sh [--no-build]"
no_build=false
if [[ $# -eq 1 ]]; then
    case "$1" in
        --no-build) no_build=true ;;
        *) fail "未知参数: $1 (用法: ./tools/run_server.sh [--no-build])" ;;
    esac
fi

state_dir="${FGO_SERVER_STATE:-$HOME/.local/share/fgo-server}"
key_file="$state_dir/code.key"
export FGO_BIND="${FGO_BIND:-127.0.0.1:8732}"
pg_host="${FGO_PG_HOST:-/tmp}"
db_name="${FGO_DB_NAME:-fgo_server}"
using_custom_dsn=false
if [[ -n "${FGO_DATABASE_URL:-}" ]]; then
    using_custom_dsn=true
else
    export FGO_DATABASE_URL="host=$pg_host dbname=$db_name"
fi

bin="${CARGO_TARGET_DIR:-target}/release/fgo-server"
if [[ "$no_build" == false || ! -x "$bin" ]]; then
    command -v cargo >/dev/null || fail "缺少命令 cargo"
    cargo build --release --locked -p fgo-server
fi
[[ -x "$bin" ]] || fail "未找到可执行文件: $bin"

if [[ "$using_custom_dsn" == false ]]; then
    command -v psql >/dev/null || fail "缺少命令 psql（请先安装 PostgreSQL）"
    command -v createdb >/dev/null || fail "缺少命令 createdb（请先安装 PostgreSQL）"
    psql -h "$pg_host" -d postgres -tAc "SELECT 1" >/dev/null 2>&1 \
        || fail "无法连接 PostgreSQL ($pg_host)，请先启动本地 PostgreSQL 服务。"
    if [[ "$(psql -h "$pg_host" -d postgres -tAc "SELECT 1 FROM pg_database WHERE datname = '$db_name'" 2>/dev/null)" != "1" ]]; then
        [[ "$db_name" =~ ^[a-zA-Z0-9_]+$ ]] || fail "数据库名仅支持字母、数字与下划线: $db_name"
        createdb -h "$pg_host" "$db_name"
        echo "已创建数据库: $db_name"
    fi
fi

mkdir -p "$state_dir"
chmod 700 "$state_dir"
if [[ ! -s "$key_file" ]]; then
    "$bin" gen-key > "$key_file"
    chmod 600 "$key_file"
    echo "已生成并保存持久化密钥: $key_file"
fi
export FGO_CODE_KEY
FGO_CODE_KEY="$(cat "$key_file")"

display_host="${FGO_BIND%:*}"
display_port="${FGO_BIND##*:}"
if [[ "$display_host" == "0.0.0.0" ]]; then
    url="http://127.0.0.1:$display_port"
    echo "提示: 监听 0.0.0.0，公网请务必放在 HTTPS 反向代理后，并先用 init-admin 创建强密码。"
else
    url="http://$FGO_BIND"
    if [[ "$display_host" == "127.0.0.1" || "$display_host" == "localhost" || "$display_host" == "[::1]" ]]; then
        export FGO_ALLOW_EPHEMERAL_LOGIN="${FGO_ALLOW_EPHEMERAL_LOGIN:-1}"
    fi
fi

printf '\n免登录兑换页  %s/\n管理员后台    %s/admin\n成员工作台    %s/member\n密钥文件      %s\n' \
    "$url" "$url" "$url" "$key_file"
echo "数据库        已配置"
if [[ "${FGO_ALLOW_EPHEMERAL_LOGIN:-0}" == "1" ]]; then
    echo '订单加密登录  已开启（仅本机回环，完成或关闭后清除；可用 FGO_ALLOW_EPHEMERAL_LOGIN=0 关闭）'
fi
if [[ "$display_host" == "127.0.0.1" || "$display_host" == "localhost" ]]; then
    echo '本机首次启动自动初始化默认管理员 admin / admin，登录后请在「账号与密码」修改。'
fi
echo '按 Ctrl+C 停止服务（数据与密钥会保留）。'
echo

exec "$bin" serve
