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

LOG_FILE="$(mktemp)"
HOST_PID=""

cleanup() {
  local exit_code=$?
  if [[ -n "$HOST_PID" ]] && kill -0 "$HOST_PID" 2>/dev/null; then
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
  fi
  rm -f "$LOG_FILE"
  exit "$exit_code"
}
trap cleanup EXIT INT TERM

cargo run \
  --manifest-path "$REPO_ROOT/rust/Cargo.toml" \
  -p ads-desktop-host \
  --no-default-features \
  --bin angryscan-web \
  -- --no-open "$@" >"$LOG_FILE" &
HOST_PID=$!

API_URL=""
TIMEOUT_SECS="${ADS_DEV_START_TIMEOUT_SECS:-180}"
ELAPSED=0

while (( ELAPSED < TIMEOUT_SECS * 10 )); do
  if ! kill -0 "$HOST_PID" 2>/dev/null; then
    echo "angryscan-web exited unexpectedly before printing its listen URL." >&2
    cat "$LOG_FILE" >&2
    exit 1
  fi

  MATCH="$(grep -Eo 'http://127\.0\.0\.1:[0-9]+' "$LOG_FILE" | head -n 1 || true)"
  if [[ -n "$MATCH" ]]; then
    API_URL="$MATCH"
    break
  fi

  sleep 0.1
  ELAPSED=$((ELAPSED + 1))
done

if [[ -z "$API_URL" ]]; then
  echo "Timed out waiting for angryscan-web to print http://127.0.0.1:<port>." >&2
  cat "$LOG_FILE" >&2
  exit 1
fi

export ADS_DEV_API_URL="$API_URL"
echo "angryscan-web listening at $ADS_DEV_API_URL (proxied via Vite on http://127.0.0.1:5173)"

cd "$REPO_ROOT/app"
npm run dev
