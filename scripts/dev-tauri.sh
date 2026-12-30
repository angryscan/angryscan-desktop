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

(cd "$REPO_ROOT/app" && npm run build)

exec cargo run \
  --manifest-path "$REPO_ROOT/rust/Cargo.toml" \
  -p ads-desktop-tauri \
  --features tauri/custom-protocol \
  --bin angryscan-desktop \
  -- "$@"
