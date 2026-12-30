#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ -z "${ADS_PLUGIN_HOST_PATH:-}" ]]; then
  if [[ -x "$REPO_ROOT/../angryscan/target/debug/ads-plugin-host" ]]; then
    export ADS_PLUGIN_HOST_PATH="$REPO_ROOT/../angryscan/target/debug/ads-plugin-host"
  elif [[ -x "$REPO_ROOT/../angryscan/target/release/ads-plugin-host" ]]; then
    export ADS_PLUGIN_HOST_PATH="$REPO_ROOT/../angryscan/target/release/ads-plugin-host"
  fi
fi

VITE_PID=""

cleanup() {
  local exit_code=$?
  if [[ -n "$VITE_PID" ]] && kill -0 "$VITE_PID" 2>/dev/null; then
    kill -TERM -- "-$VITE_PID" 2>/dev/null || kill -TERM "$VITE_PID" 2>/dev/null || true
    wait "$VITE_PID" 2>/dev/null || true
  fi
  exit "$exit_code"
}
trap cleanup EXIT INT TERM

if [[ ! -f "$REPO_ROOT/app/dist/index.html" ]]; then
  (cd "$REPO_ROOT/app" && npm run build)
fi

set -m
(cd "$REPO_ROOT/app" && exec npm run dev) &
VITE_PID=$!
set +m

TIMEOUT_SECS="${ADS_DEV_START_TIMEOUT_SECS:-60}"
ELAPSED=0
VITE_READY=0

while (( ELAPSED < TIMEOUT_SECS * 10 )); do
  if ! kill -0 "$VITE_PID" 2>/dev/null; then
    echo "Vite dev server exited unexpectedly." >&2
    exit 1
  fi

  if curl -fsS "http://127.0.0.1:5173" >/dev/null 2>&1; then
    VITE_READY=1
    break
  fi

  sleep 0.1
  ELAPSED=$((ELAPSED + 1))
done

if (( VITE_READY == 0 )); then
  echo "Timed out waiting for Vite dev server on http://127.0.0.1:5173." >&2
  exit 1
fi

cargo run \
  --manifest-path "$REPO_ROOT/rust/Cargo.toml" \
  -p ads-desktop-tauri \
  --bin angryscan-desktop \
  -- "$@"
