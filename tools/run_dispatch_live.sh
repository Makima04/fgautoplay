#!/bin/bash
# Foreground launcher for an already provisioned local BlueStacks pool.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../rust"

fail() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# -eq 0 ]] || fail "用法 ./tools/run_dispatch_live.sh"
for tool in cargo pg_ctl uuidgen curl; do
    command -v "$tool" >/dev/null || fail "缺少命令 $tool"
done

live="$HOME/.local/share/fgo-dispatch/live"
data="$live/pgdata"
unset FGO_DATABASE_URL FGO_ADMIN_TOKEN FGO_WORKER_TOKEN
export FGO_MODE=live FGO_LOGIN=cached FGO_PORT=8732
export FGO_POOL="$PWD/../config/dispatch_pool.json"
url="http://127.0.0.1:$FGO_PORT"
for file in "$FGO_POOL" "$live/admin.txt" "$data/PG_VERSION"; do
    [[ -s "$file" && -r "$file" ]] || fail "缺少或无法读取 $file"
done
if pg_ctl -D "$data" status >/dev/null; then
    fail "实机数据库已在运行，请检查已有的启动终端，避免重复启动。"
fi

cargo build --release --locked -p fgo-dispatch
bin="${CARGO_TARGET_DIR:-target}/release/fgo-dispatch"
"$bin" accounts

server=
worker=
cleanup() {
    trap - EXIT
    trap '' INT TERM HUP
    for pid in "$worker" "$server"; do
        if [[ -n "$pid" ]]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    pg_ctl -D "$data" -w -m fast stop
    echo '实机服务已停止，订单和兑换码已保留。'
}

# Only take ownership of a database we successfully started ourselves.
pg_ctl -D "$data" -l "$live/pg.log" \
    -o "-k $live -p 5432 -c listen_addresses='' -c unix_socket_permissions=0700" -w start
trap cleanup EXIT
trap 'exit 130' INT TERM HUP

FGO_WORKER_TOKEN="$(uuidgen)"
export FGO_WORKER_TOKEN
FGO_DATABASE_URL="host=$live port=5432 dbname=postgres" \
FGO_ADMIN_TOKEN="$(cat "$live/admin.txt")" "$bin" serve &
server=$!

ready=false
for i in {1..50}; do
    sleep 0.2
    kill -0 "$server" 2>/dev/null || fail "请检查上方错误及端口 ${FGO_PORT}。"
    if info=$(curl --noproxy '*' -fs --max-time 1 "$url/api/info"); then
        [[ "$info" == *'"live":true'* && "$info" == *'"pool":true'* && "$info" == *'"admin":true'* ]] \
            || fail "服务模式异常，未启动自动接单。"
        ready=true
        break
    fi
done
[[ "$ready" == true ]] || fail "等待网页服务就绪超时。"

echo '即将自动领取实机订单，包括之前排队的订单。执行周回会消耗自然 AP。'
"$bin" worker &
worker=$!
sleep 1
kill -0 "$worker" 2>/dev/null || fail "自动接单进程启动失败。"
printf '\n实机下单  %s/\n管理后台  %s/admin\n密钥文件  %s/admin.txt\n' "$url" "$url" "$live"
echo '请保留此终端，订单结束后按 Ctrl+C 停止。'
while kill -0 "$server" 2>/dev/null && kill -0 "$worker" 2>/dev/null; do
    sleep 1
done
fail "网页服务或自动接单进程提前退出，请检查上方日志。"
