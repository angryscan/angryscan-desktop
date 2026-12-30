//! Router and security-perimeter unit tests for `http_server`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ads_config::{KeyProviderSetting, WorkspaceConfig, WorkspaceMode, WorkspaceStore};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tower::ServiceExt as _;

use super::{BoundServer, ServerConfig};
use crate::dto::{
    ApiErrorDto, DesktopPrefsDto, FsListResponseDto, LocaleDto, ShellLayoutDto, SseEventDto,
    ThemeDto, TransportModeDto, UpdateDesktopPrefsRequest,
};
use crate::instance::generate_hex_token_256;
use crate::state::HostState;

async fn setup_server(
    passphrase_provider: bool,
    config: ServerConfig,
) -> (tempfile::TempDir, Arc<HostState>, String, BoundServer) {
    let dir = tempdir().expect("temp workspace");
    let mode = WorkspaceMode::Portable {
        root: dir.path().to_path_buf(),
    };
    if passphrase_provider {
        let store = WorkspaceStore::from_mode(mode.clone());
        store.init_dirs().expect("init dirs");
        let cfg = WorkspaceConfig {
            key_provider: KeyProviderSetting::Passphrase { meta_path: None },
            ..WorkspaceConfig::default()
        };
        store.save_config(&cfg).expect("save passphrase config");
    }

    let focus_token = generate_hex_token_256().expect("focus token");
    let state = Arc::new(
        HostState::open_with_passphrase(
            mode,
            TransportModeDto::Web,
            false,
            focus_token.clone(),
            None,
        )
        .expect("open host state"),
    );
    let server = BoundServer::bind(Arc::clone(&state), config)
        .await
        .expect("bind server");
    (dir, state, focus_token, server)
}

async fn response_json<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("parse JSON body")
}

#[tokio::test]
async fn host_validation_and_security_headers_apply_on_all_routes() {
    let (_dir, _state, _focus_token, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());

    // Missing Host -> 403 + security headers
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        resp.headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        resp.headers()
            .get(header::REFERRER_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
    let err: ApiErrorDto = response_json(resp).await;
    assert_eq!(err.code, "forbidden");

    // Wrong Host -> 403 on /api/v1/system/status
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, "evil.example.com:80")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", server.session_token()),
                )
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Valid Host on `/` -> 200 HTML with security headers
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/")
                .header(header::HOST, &valid_host)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        resp.headers()
            .get(header::REFERRER_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
}

#[tokio::test]
async fn cors_options_preflight_and_exposed_retry_after_header() {
    let (_dir, _state, _focus_token, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());

    for (uri, method) in [
        ("/api/v1/desktop/prefs", "PUT"),
        ("/api/v1/scans/01ABC", "DELETE"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri(uri)
                    .header(header::HOST, &valid_host)
                    .header(header::ORIGIN, "tauri://localhost")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, method)
                    .header(
                        header::ACCESS_CONTROL_REQUEST_HEADERS,
                        "authorization, content-type",
                    )
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_ne!(resp.status(), StatusCode::UNAUTHORIZED);
        assert!(resp.status().is_success());
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("tauri://localhost")
        );
    }

    // Actual cross-origin Tauri response exposes `retry-after`.
    let actual = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, "tauri://localhost")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", server.session_token()),
                )
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(actual.status(), StatusCode::OK);
    let exposed = actual
        .headers()
        .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        exposed.eq_ignore_ascii_case("retry-after"),
        "expected retry-after exposed, got {exposed:?}"
    );

    // Foreign origin (including localhost:5173) must NOT receive ACAO.
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, "http://localhost:5173")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PUT")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert!(
        resp.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn origin_enforcement_and_session_bootstrap_single_use_and_focus_isolation() {
    let focus_hits = Arc::new(AtomicUsize::new(0));
    let focus_hits_cb = Arc::clone(&focus_hits);
    let config = ServerConfig {
        on_focus: Some(Arc::new(move || {
            focus_hits_cb.fetch_add(1, Ordering::SeqCst);
        })),
        ..ServerConfig::default()
    };
    let (_dir, _state, focus_token, server) = setup_server(false, config).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let same_origin = server.base_url();

    // focus_token must NEVER unlock /api/v1/* (401).
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, format!("Bearer {focus_token}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // POST /internal/focus triggers callback once, then debounces with 202.
    let focus_body = serde_json::json!({ "focus_token": focus_token }).to_string();
    let resp1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/focus")
                .header(header::HOST, &valid_host)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(focus_body.clone()))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp1.status(), StatusCode::OK);
    assert_eq!(focus_hits.load(Ordering::SeqCst), 1);

    let resp2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/focus")
                .header(header::HOST, &valid_host)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(focus_body))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp2.status(), StatusCode::ACCEPTED);
    assert_eq!(focus_hits.load(Ordering::SeqCst), 1);

    // Bootstrap exchange: foreign Origin -> 403.
    let boot_token = server.issue_bootstrap_token();
    let boot_body = serde_json::json!({ "token": boot_token }).to_string();
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/session")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, "null")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(boot_body.clone()))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Bootstrap exchange with valid same-origin -> 200 + Set-Cookie ads_session_<port>.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/session")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, &same_origin)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(boot_body.clone()))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie header")
        .to_owned();
    let expected_prefix = format!("ads_session_{}=", server.port());
    assert!(set_cookie.starts_with(&expected_prefix));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(!set_cookie.contains("Secure"));
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned();

    // Reusing the same bootstrap token -> 401 (single-use).
    let resp_reuse = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/session")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, &same_origin)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(boot_body))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp_reuse.status(), StatusCode::UNAUTHORIZED);

    // Cookie GET with Origin: null -> 403.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, "null")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Cookie POST without Origin -> 403.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/lock")
                .header(header::HOST, &valid_host)
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Cookie GET without Origin -> 200.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &valid_host)
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);

    // Cookie POST with same-origin on Auto provider -> 409 Conflict.
    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/lock")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, &same_origin)
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn status_separation_422_423_429_and_unknown_api_404() {
    let (_dir, _state, _focus_token, server) = setup_server(true, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    // Unauthenticated unknown /api/v1/* -> 401 (covered by auth_middleware).
    let unauth_unknown = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/does-not-exist")
                .header(header::HOST, &valid_host)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(unauth_unknown.status(), StatusCode::UNAUTHORIZED);

    // Authenticated unknown /api/v1/* -> 404 JSON.
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/does-not-exist")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let err: ApiErrorDto = response_json(resp).await;
    assert_eq!(err.code, "not_found");

    // Starting a scan while passphrase workspace is locked -> 423 Locked.
    let scan_target = tempdir().expect("target dir");
    let start_body = serde_json::json!({
        "targets": [scan_target.path().to_string_lossy()],
        "display_name": null,
        "profile_selector": null,
        "fast_scan": true
    })
    .to_string();
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/scans")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(start_body))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::LOCKED);

    // Initialize passphrase then lock it so wrong passphrase triggers 422 and then 429 + Retry-After.
    let unlock_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/unlock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"passphrase":"good-password-123"}"#))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(unlock_ok.status(), StatusCode::OK);

    let lock_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/lock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(lock_ok.status(), StatusCode::OK);

    for idx in 0..5 {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/auth/unlock")
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"passphrase":"wrong-{idx}"}}"#)))
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    let throttled = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/unlock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"passphrase":"wrong-again"}"#))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(throttled.headers().contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn sse_emits_typed_heartbeat_and_cleans_up_receiver_on_drop() {
    let config = ServerConfig {
        heartbeat_interval: Duration::from_millis(25),
        ..ServerConfig::default()
    };
    let (_dir, state, _focus_token, server) = setup_server(false, config).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    let resp = router
        .oneshot(
            Request::builder()
                .uri("/api/v1/events")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(content_type.starts_with("text/event-stream"));

    // Publish a broadcast event and also wait for a Heartbeat frame.
    state
        .events
        .publish(SseEventDto::PacksChanged { packs_count: 3 });

    let mut body = resp.into_body();
    let mut saw_packs_changed = false;
    let mut saw_heartbeat = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);

    while !(saw_packs_changed && saw_heartbeat) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for SSE frames");
        let frame = tokio::time::timeout(remaining, body.frame())
            .await
            .expect("frame timeout")
            .expect("stream ended")
            .expect("frame ok");
        if let Ok(data) = frame.into_data() {
            let text = String::from_utf8_lossy(&data);
            if text.contains("\"type\":\"packs_changed\"") {
                saw_packs_changed = true;
            }
            if text.contains("\"type\":\"heartbeat\"") {
                saw_heartbeat = true;
            }
        }
    }

    // Dropping the SSE response body must drop the broadcast::Receiver cleanly.
    drop(body);
    assert!(
        format!("{:?}", state.events).contains("receiver_count: 0"),
        "expected receiver_count: 0 after SSE drop, got {:?}",
        state.events
    );
}

#[tokio::test]
async fn serve_with_shutdown_closes_open_sse_connections() {
    let (_dir, _state, _focus_token, server) = setup_server(false, ServerConfig::default()).await;
    let port = server.port();
    let token = server.session_token().to_owned();
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let server_handle = tokio::spawn(async move {
        server
            .serve_with_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
    });

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to bound server");
    let req = format!(
        "GET /api/v1/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.expect("write req");

    let mut buf = [0u8; 256];
    let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .expect("header timeout")
        .expect("read headers");
    let header_text = String::from_utf8_lossy(&buf[..n]);
    assert!(header_text.starts_with("HTTP/1.1 200 OK"));

    // Trigger graceful shutdown while SSE connection is still open.
    shutdown_tx.send(()).expect("send shutdown");
    let res = tokio::time::timeout(Duration::from_secs(2), server_handle)
        .await
        .expect("graceful shutdown must not hang on open SSE")
        .expect("server task join");
    assert!(res.is_ok());
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn prefs_fs_pack_import_limits_and_spa_dir_fallback() {
    let spa_dir = tempdir().expect("spa dir");
    std::fs::write(spa_dir.path().join("index.html"), b"<html>SPA</html>").expect("index");
    std::fs::write(spa_dir.path().join("app.js"), b"console.log(1);").expect("app.js");

    let outside_dir = tempdir().expect("outside dir");
    std::fs::write(outside_dir.path().join("secret.txt"), b"TOP_SECRET").expect("secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside_dir.path(), spa_dir.path().join("linked")).expect("create symlink subdir");
    }

    let config = ServerConfig {
        spa_dir: Some(spa_dir.path().to_path_buf()),
        ..ServerConfig::default()
    };
    let (_dir, _state, _focus_token, server) = setup_server(false, config).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    // SPA static asset and client-side route fallback.
    let js_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/app.js")
                .header(header::HOST, &valid_host)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(js_resp.status(), StatusCode::OK);
    assert_eq!(
        js_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/javascript; charset=utf-8")
    );

    let fallback_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/scans/01ABC")
                .header(header::HOST, &valid_host)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(fallback_resp.status(), StatusCode::OK);
    let fallback_bytes = fallback_resp
        .into_body()
        .collect()
        .await
        .expect("collect")
        .to_bytes();
    assert_eq!(&fallback_bytes[..], b"<html>SPA</html>");

    // Symlink intermediate directory inside spa_dir must NOT leak outside files.
    #[cfg(unix)]
    {
        let sym_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/linked/secret.txt")
                    .header(header::HOST, &valid_host)
                    .body(Body::empty())
                    .expect("req"),
            )
            .await
            .expect("resp");
        let sym_bytes = sym_resp
            .into_body()
            .collect()
            .await
            .expect("collect")
            .to_bytes();
        assert_eq!(&sym_bytes[..], b"<html>SPA</html>");
    }

    // GET/PUT/GET desktop prefs roundtrip.
    let prefs_get = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(prefs_get.status(), StatusCode::OK);
    let initial_prefs: DesktopPrefsDto = response_json(prefs_get).await;
    assert_eq!(initial_prefs.theme, ThemeDto::Dark);

    let update_req = UpdateDesktopPrefsRequest {
        theme: ThemeDto::Light,
        locale: LocaleDto::En,
        shell: ShellLayoutDto::Topbar,
        sidebar_collapsed: true,
        close_to_tray: false,
        notifications_enabled: false,
        hide_values_on_blur: false,
    };
    let prefs_put = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_string(&update_req).expect("serialize prefs"),
                ))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(prefs_put.status(), StatusCode::OK);
    let saved_prefs: DesktopPrefsDto = response_json(prefs_put).await;
    assert_eq!(saved_prefs.theme, ThemeDto::Light);
    assert_eq!(saved_prefs.locale, LocaleDto::En);

    let prefs_get_after = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(prefs_get_after.status(), StatusCode::OK);
    let reloaded_prefs: DesktopPrefsDto = response_json(prefs_get_after).await;
    assert_eq!(reloaded_prefs, saved_prefs);

    // GET /api/v1/fs/list returns entries for a local directory.
    let fs_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/fs/list?path={}&show_hidden=false",
                    outside_dir.path().to_string_lossy()
                ))
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(fs_resp.status(), StatusCode::OK);
    let fs_list: FsListResponseDto = response_json(fs_resp).await;
    assert!(fs_list.entries.iter().any(|e| e.name == "secret.txt"));

    // Pack import wrong Content-Type -> 415 JSON (rejected before reading body).
    let bad_ct = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(bad_ct.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let err: ApiErrorDto = response_json(bad_ct).await;
    assert_eq!(err.code, "unsupported_media_type");

    // Duplicate X-ADS-Trust-Pubkey header -> 400 JSON.
    let dup_hdr = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header("x-ads-trust-pubkey", "aaaa")
                .header("x-ads-trust-pubkey", "bbbb")
                .body(Body::from("abc"))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(dup_hdr.status(), StatusCode::BAD_REQUEST);

    // Pack import oversized body -> 413 JSON.
    let oversized = vec![0u8; crate::packs::MAX_PACK_IMPORT_BYTES + 1];
    let too_large = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(oversized))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let err: ApiErrorDto = response_json(too_large).await;
    assert_eq!(err.code, "payload_too_large");
}
