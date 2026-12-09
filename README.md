# Angry Data Scanner Desktop

Cross-platform Flutter Desktop application for Angry Data Scanner (ADS) powered by the pure-Rust `angryscan` core via `flutter_rust_bridge` v2.

## Layout

- `app/` — Flutter Desktop UI (live byte-weighted & per-object progress, non-jumping streaming findings table, `RoaringBitmap` faceted filters, Stage A built-in charts, dynamic JSON Schema plugin forms, `On-Demand Reveal` & `Transactional Masker` UI).
- `rust/` — Thin `flutter_rust_bridge` v2 FFI facade connecting Flutter to `angryscan`.
- `packaging/` — Self-contained distribution builds across two orthogonal axes: `(Slim | Full Offline Bundle) × (Installer | Portable)`.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
