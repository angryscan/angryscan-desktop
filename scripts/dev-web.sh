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

WATCH_PID=""

cleanup() {
  local exit_code=$?
  if [[ -n "$WATCH_PID" ]] && kill -0 "$WATCH_PID" 2>/dev/null; then
    kill -TERM -- "-$WATCH_PID" 2>/dev/null || kill -TERM "$WATCH_PID" 2>/dev/null || true
    wait "$WATCH_PID" 2>/dev/null || true
  fi
  exit "$exit_code"
}
trap cleanup EXIT INT TERM

(cd "$REPO_ROOT/app" && npm run build)

set -m
(cd "$REPO_ROOT/app" && exec npx vite build --watch) </dev/null &
WATCH_PID=$!
set +m

cargo run \
  --manifest-path "$REPO_ROOT/rust/Cargo.toml" \
  -p ads-desktop-host \
  --no-default-features \
  --bin angryscan-web \
  -- --spa-dir "$REPO_ROOT/app/dist" "$@"
