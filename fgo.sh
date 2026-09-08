#!/bin/sh
# Run the project CLI with the repo venv (this Mac has no `python` on PATH).
ROOT="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
PY="$ROOT/.venv/bin/python"
if [ ! -x "$PY" ]; then
  echo "missing $PY — create it with: python3 -m venv .venv && .venv/bin/pip install -r requirements.txt" >&2
  exit 1
fi
exec "$PY" -m fgo "$@"
