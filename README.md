# Angry Data Scanner Desktop

Cross-platform Desktop application for Angry Data Scanner (ADS) powered by **Tauri v2** + a lightweight Web UI (SPA) over the pure-Rust `angryscan` (`ads-app`) host.

## Architecture & Layout

- **Dual-transport `ApiClient` (single SPA frontend, zero direct FS access):**
  - **Desktop mode (primary):** native Tauri v2 window (`invoke` / `Channel`; sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` on Linux for VDI compatibility; never bundles LGPL `WebKitGTK`).
  - **Universal `--app` / `--web` fallback:** serves the embedded SPA from the Rust host on `127.0.0.1:0` (one-time CSPRNG token, strict `Host`/`Origin` validation, `Cache-Control: no-store`) and opens the system browser in `--app` mode for corporate Linux/VDI without `libwebkit2gtk-4.1` or Windows without `WebView2`. Forward-compatible with future remote/server management.
- **Rust-hosted system tray & OS notifications:** work in both Tauri and `--app` fallback modes even when the window is closed (pure-Rust `ksni`/`zbus` on Linux without GTK/`libappindicator`/`libdbus-sys`; privacy-safe aggregated status only — never raw PII or sensitive paths).
- `app/` — Web UI SPA (live byte-weighted & per-object progress, non-jumping virtualized findings table, `RoaringBitmap` faceted filters, Stage A built-in charts, dynamic JSON Schema plugin forms, `On-Demand Reveal` & `Transactional Masker` UI).
- `rust/` — Thin Rust host (`Tauri v2` commands/channels, localhost `--app` HTTP/SSE fallback, tray & OS notifications) delegating to `ads-app`.
- `packaging/` — Self-contained distribution builds across two orthogonal axes: `(Slim | Full Offline Bundle) × (Installer | Portable)`.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
