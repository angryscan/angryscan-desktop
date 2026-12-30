//! Embedded and disk-backed Single-Page Application (SPA) asset serving.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::ServerContext;

/// Minimal HTML fallback served when `embed-spa` is disabled and no `spa_dir` is configured.
const MINIMAL_FALLBACK_HTML: &[u8] = b"<!doctype html><html><body>Angry Data Scanner</body></html>";

#[cfg(feature = "embed-spa")]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../app/dist"]
struct EmbeddedSpaAssets;

/// Serves static SPA assets or falls back to `index.html` for client-side routes.
#[allow(clippy::needless_pass_by_value)]
pub(super) async fn serve_spa(
    State(ctx): State<ServerContext>,
    method: Method,
    uri: Uri,
) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let is_head = method == Method::HEAD;
    let raw_path = uri.path().trim_start_matches('/');
    let requested = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some(spa_dir) = ctx.spa_dir.as_ref().map(Arc::clone) {
        let requested_owned = requested.to_owned();
        return tokio::task::spawn_blocking(move || {
            serve_from_dir(&spa_dir, &requested_owned, is_head)
        })
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    #[cfg(feature = "embed-spa")]
    {
        serve_from_embedded(requested, is_head)
    }

    #[cfg(not(feature = "embed-spa"))]
    {
        build_asset_response("index.html", MINIMAL_FALLBACK_HTML.to_vec(), is_head)
    }
}

#[cfg(feature = "embed-spa")]
fn serve_from_embedded(requested: &str, is_head: bool) -> Response {
    if is_safe_relative_asset_path(requested) {
        if let Some(asset) = EmbeddedSpaAssets::get(requested) {
            return build_asset_response(requested, asset.data.into_owned(), is_head);
        }
    }

    if let Some(index) = EmbeddedSpaAssets::get("index.html") {
        return build_asset_response("index.html", index.data.into_owned(), is_head);
    }

    build_asset_response("index.html", MINIMAL_FALLBACK_HTML.to_vec(), is_head)
}

fn serve_from_dir(spa_dir: &Path, requested: &str, is_head: bool) -> Response {
    if let Some(rel) = safe_relative_path(requested) {
        if let Some(bytes) = read_regular_file_under(spa_dir, &rel) {
            return build_asset_response(requested, bytes, is_head);
        }
    }

    if let Some(bytes) = read_regular_file_under(spa_dir, Path::new("index.html")) {
        return build_asset_response("index.html", bytes, is_head);
    }

    build_asset_response("index.html", MINIMAL_FALLBACK_HTML.to_vec(), is_head)
}

/// Reads a regular file strictly inside `base_dir`, rejecting any symlink on intermediate
/// directories as well as on the target file itself.
fn read_regular_file_under(base_dir: &Path, rel: &Path) -> Option<Vec<u8>> {
    let mut current = base_dir.to_path_buf();
    let components: Vec<_> = rel.components().collect();
    if components.is_empty() {
        return None;
    }

    for (idx, component) in components.iter().enumerate() {
        let Component::Normal(part) = component else {
            return None;
        };
        current.push(part);
        let meta = std::fs::symlink_metadata(&current).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        let is_last = idx + 1 == components.len();
        if is_last {
            if !meta.is_file() {
                return None;
            }
        } else if !meta.is_dir() {
            return None;
        }
    }

    std::fs::read(&current).ok()
}

#[cfg(feature = "embed-spa")]
fn is_safe_relative_asset_path(raw: &str) -> bool {
    safe_relative_path(raw).is_some()
}

fn safe_relative_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') {
        return None;
    }
    let mut out = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn build_asset_response(path: &str, bytes: Vec<u8>, is_head: bool) -> Response {
    let mime = mime_for_path(path);
    let body = if is_head {
        Body::empty()
    } else {
        Body::from(bytes)
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Returns the MIME `Content-Type` for a static SPA asset path by file extension.
#[must_use]
pub(super) fn mime_for_path(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);

    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") => "application/json; charset=utf-8",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::{mime_for_path, safe_relative_path};

    #[test]
    fn mime_lookup_covers_expected_extensions() {
        assert_eq!(mime_for_path("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            mime_for_path("assets/app.js"),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(
            mime_for_path("assets/chunk.mjs"),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(mime_for_path("assets/app.css"), "text/css; charset=utf-8");
        assert_eq!(mime_for_path("logo.svg"), "image/svg+xml");
        assert_eq!(mime_for_path("icon.png"), "image/png");
        assert_eq!(mime_for_path("favicon.ico"), "image/x-icon");
        assert_eq!(
            mime_for_path("manifest.json"),
            "application/json; charset=utf-8"
        );
        assert_eq!(mime_for_path("font.woff2"), "font/woff2");
        assert_eq!(mime_for_path("mod.wasm"), "application/wasm");
        assert_eq!(mime_for_path("unknown.bin"), "application/octet-stream");
    }

    #[test]
    fn safe_relative_path_rejects_traversal() {
        assert!(safe_relative_path("../secret.txt").is_none());
        assert!(safe_relative_path("a/../../secret.txt").is_none());
        assert!(safe_relative_path("/etc/passwd").is_none());
        assert!(safe_relative_path(r"assets\app.js").is_none());
        assert!(safe_relative_path("bad\0.js").is_none());
        assert!(safe_relative_path("assets/app.js").is_some());
    }
}
