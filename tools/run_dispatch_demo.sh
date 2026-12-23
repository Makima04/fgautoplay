#!/bin/bash
# Local demonstration only. All database files live in a private temporary directory.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../rust"
for tool in cargo pg_ctl initdb uuidgen curl; do
    command -v "$tool" >/dev/null || { echo "缺少命令 $tool" >&2; exit 1; }
done
unset FGO_POOL FGO_ADMIN_TOKEN
case "${1:-}" in
    --pool) ;;
    "") ;;
    *) echo "用法 $0 [--pool]" >&2; exit 2 ;;
esac
export FGO_MODE=demo FGO_PORT="${FGO_PORT:-8731}"
export FGO_WORKER_TOKEN="$(uuidgen)"
cargo build --locked -p fgo-dispatch
bin="${CARGO_TARGET_DIR:-target}/debug/fgo-dispatch"
work="$(mktemp -d /tmp/fgo-demo.XXXXXX)"
export FGO_DATABASE_URL="host=$work port=5432 dbname=postgres"
cleanup() {
    trap - EXIT INT TERM
    for pid in "${worker:-}" "${server:-}"; do
        if [[ -n "$pid" ]]; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    if [[ -f "$work/db/postmaster.pid" ]]; then
        pg_ctl -D "$work/db" -w -m fast stop || return 1
    fi
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
if [[ "${1:-}" == --pool ]]; then
    export FGO_POOL="$work/pool.json"
    cp crates/fgo-dispatch/pool.example.json "$FGO_POOL"
fi
initdb -D "$work/db" --no-locale -E UTF8 -A trust >/dev/null
pg_ctl -D "$work/db" -l "$work/log" -o "-k $work -p 5432 -c listen_addresses=''" -w start
if [[ -n "${FGO_POOL:-}" ]]; then
    "$bin" accounts
    for account in player_a player_b player_c player_a; do
        code=$("$bin" issue "$account")
        printf '演示兑换码  %s  %s\n' "$account" "$code"
    done
else
    code=$("$bin" issue)
    printf '演示兑换码  %s\n' "$code"
fi
admin_token="$(uuidgen)"
FGO_ADMIN_TOKEN="$admin_token" "$bin" serve &
server=$!
url="http://127.0.0.1:$FGO_PORT"
for i in {1..50}; do
    sleep 0.2
    kill -0 "$server" 2>/dev/null || exit 1
    if curl --noproxy '*' -fs "$url/api/info" >/dev/null; then
        "$bin" worker &
        worker=$!
        printf '\n管理后台  %s/admin\n管理密钥  %s\n' "$url" "$admin_token"
        printf '\n打开 %s\n按 Ctrl+C 结束演示并清理临时订单。\n\n' "$url"
        while kill -0 "$server" && kill -0 "$worker"; do sleep 1; done
        exit 1
    fi
done
echo '演示服务未能启动' >&2
exit 1
