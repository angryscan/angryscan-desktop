# AGENTS.md — `angryscan-desktop`

## Verification Commands

- **Rust host-only (without `app/dist`):**
  ```bash
  cd rust && cargo fmt --all -- --check && cargo deny --config ../deny.toml check licenses bans && cargo clippy -p ads-desktop-host --no-default-features --all-targets -- -D warnings && cargo test -p ads-desktop-host --no-default-features
  ```
- **Web UI:**
  ```bash
  cd app && npm ci && npm run typecheck && npm run lint && npm test && npm run build
  ```
- **Full workspace (after `app/dist` is built):**
  ```bash
  cd rust && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace && cargo build --release -p ads-desktop-host --bin angryscan-web
  ```
  Plus Linux `ldd` audit on `rust/target/release/angryscan-web`: must link 0 `webkit2gtk`, `gtk`, `appindicator`, and `dbus` shared libraries.

## Non-Obvious Invariants

- **Two-crate Rust host boundary:**
  - `rust/ads-desktop-host`: `#![forbid(unsafe_code)]`; zero GTK, WebKitGTK, `libappindicator`, `libdbus-sys`, `rusqlite`, or `online-registry` in M4a.
  - `rust/ads-desktop-tauri`: thin Tauri v2 shell (~300 LOC) without `tauri/tray-icon` on Linux. The only allowed `unsafe` block is `std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1")` on Linux before spawning threads.
- **Unified localhost HTTP/SSE (`127.0.0.1:0`):**
  - Enforce `Host` validation on all routes, place `CorsLayer` outside auth (never add debug CORS bypasses — use Vite `server.proxy` in dev), set `Cache-Control: no-store`, maintain strict HTTP status separation (`401`/`403`/`422`/`423`/`409`/`429`), and keep `focus_token != session_token`.
- **Wire DTOs (`ts-rs`):**
  - `app/src/api/generated.ts` must contain no `bigint`, no `u64` nanoseconds, and no `raw_value`; enforce via a read-only CI drift test.
- **Privacy defaults:**
  - Never emit raw PII, full filesystem paths, or secrets in logs, tray tooltips, OS notifications, or M4a DTOs. Store passwords in `Zeroizing<String>` without `Debug`.
- **External OpenSpec store:**
  - Never create a local `openspec/` directory in this repository; always use `--store ads-plans`.
- **Commit & PR hygiene:**
  - Author: `StellaLupus <soulofpain.k@gmail.com>`. Never add `Co-Authored-By` or AI attribution. Never track machine-local files (`.llm-loop*`, `.agents/mcp_config.json`, `ads-plans` symlinks, local caches).
- **Protected guardrails:**
  - Do not modify `.github/workflows/`, `deny.toml`, or `.agents/hooks*` without an explicit maintainer request.
