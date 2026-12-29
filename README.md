# Angry Data Scanner Desktop

Cross-platform Desktop application for Angry Data Scanner (ADS) built on a pure-Rust domain host (`ads-desktop-host` over `ads-app`), a thin **Tauri v2** native shell (`ads-desktop-tauri`), and a **React 19 + TypeScript + Tailwind CSS v4** SPA (`app/`).

## Architecture

- **Unified Localhost HTTP/SSE Transport (`127.0.0.1:0`, Axum 0.8):**
  A single typed `ApiClient` and shared REST/SSE API serves both desktop and headless browser modes with zero direct filesystem access from the SPA, remaining forward-compatible with a future remote server mode:
  - **Tauri v2 (`angryscan-desktop`):** native WebView window authenticating via `Authorization: Bearer <token>` (256-bit CSPRNG token retrieved from `get_bootstrap()` and kept strictly in JS memory), plus 5 thin native commands (`get_bootstrap`, `pick_directories`, `pick_files`, `save_file`, `reveal_in_folder`) and native path drag-and-drop. On Linux, sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` before spawning threads and never bundles LGPL `WebKitGTK`. Supports `--app [--no-open]` early dispatch before `tauri::Builder`.
  - **Headless `--app` (`angryscan-web`):** standalone pure-Rust binary (`#![forbid(unsafe_code)]`, 0 GTK / 0 WebKitGTK / 0 `libappindicator` / 0 `libdbus` for corporate Linux/VDI environments). Opens the system browser at `http://127.0.0.1:<port>/#bootstrap=<single_use_token>`, clears the URL fragment via `history.replaceState`, and exchanges it for an `HttpOnly; SameSite=Strict; Path=/` cookie (`ads_session_<port>`). Enforces strict `Host` and `Origin` checks, `CorsLayer` outside auth, and `Cache-Control: no-store`.
- **System Tray & OS Notifications:**
  Pure-Rust `ksni`/`zbus` on Linux (with `StatusNotifierWatcher` detection and conditional `close_to_tray`), `tray-icon` on Windows/macOS, and privacy-safe OS notifications (`notify-rust`, strictly `ScanTraySummary` — never raw PII or sensitive paths).

## Repository Layout

- `rust/ads-desktop-host` — Domain host (`#![forbid(unsafe_code)]`, `ads-app`, Wire DTOs via `ts-rs`, Axum HTTP/SSE server, `angryscan-web` binary).
- `rust/ads-desktop-tauri` — Thin Tauri v2 desktop shell (`angryscan-desktop` binary).
- `app/` — React 19 + TypeScript + Tailwind CSS v4 + Vite SPA (`npm ci`, generated types in `app/src/api/generated.ts`).
- `packaging/` — Orthogonal distribution builds: `(Slim | Full Offline Bundle) × (Installer | Portable)`.
- `deny.toml` — Root `cargo-deny` license, advisory, and dependency ban policy.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
