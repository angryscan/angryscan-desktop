#![forbid(unsafe_code)]

//! End-to-end integration test suite for `ads-desktop-host` (M4a task 3.7).

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ads_app::{ScanLifecycleState, ScanProgressSnapshot, ScanTraySummary, WorkspaceOpenOptions};
use ads_config::{KeyProviderSetting, WorkspaceConfig, WorkspaceMode, WorkspaceStore};
use ads_desktop_host::dto::{
    ActiveObjectProgressDto, ApiErrorDto, DesktopPrefsDto, FsListResponseDto, KeyProviderDto,
    LocaleDto, PackDeleteResponseDto, PackImportResponseDto, PackOriginDto, PacksListResponseDto,
    ScanOverviewDto, ScanStatusDto, ScansListResponseDto, SessionBootstrapResponse, ShellLayoutDto,
    SseEventDto, StartScanResponseDto, SystemStatusDto, ThemeDto, TransportModeDto,
    UnlockResponseDto, UpdateDesktopPrefsRequest, render_typescript_declarations,
};
use ads_desktop_host::fs_browser::FS_LIST_MAX_ENTRIES;
use ads_desktop_host::http_server::{BoundServer, ServerConfig};
use ads_desktop_host::instance::{
    FOCUS_FILE_NAME, InstanceAcquireResult, SingleInstanceLock, generate_hex_token_256,
    read_focus_record_with_retry, send_focus_request,
};
use ads_desktop_host::notifications::format_notification;
use ads_desktop_host::packs::MAX_PACK_IMPORT_BYTES;
use ads_desktop_host::prefs::{DESKTOP_PREFS_FILE_NAME, DESKTOP_PREFS_SCHEMA_VERSION};
use ads_desktop_host::state::{DISPLAY_LABEL_MAX_CHARS, HostState, sanitize_display_label};
use ads_desktop_host::tray::{format_tray_tooltip, should_close_to_tray};
use ads_pack::{ADSPACK_FIXED_HEADER_LEN, ADSPACK_MAGIC, compute_pack_key_id};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use ed25519_dalek::{Signer as _, SigningKey};
use http_body_util::BodyExt as _;
use tempfile::{TempDir, tempdir};
use tokio::sync::oneshot;
use tower::ServiceExt as _;

async fn setup_server_with_options(
    open_opts: WorkspaceOpenOptions,
    config: ServerConfig,
) -> (Arc<HostState>, String, BoundServer) {
    let focus_token = generate_hex_token_256().expect("generate focus token");
    let state = Arc::new(
        HostState::open_with_options(open_opts, TransportModeDto::Web, false, focus_token.clone())
            .expect("open host state"),
    );
    let server = BoundServer::bind(Arc::clone(&state), config)
        .await
        .expect("bind server");
    (state, focus_token, server)
}

async fn setup_server(
    passphrase_provider: bool,
    config: ServerConfig,
) -> (TempDir, Arc<HostState>, String, BoundServer) {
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

    let open_opts = WorkspaceOpenOptions::with_mode(mode);
    let (state, focus_token, server) = setup_server_with_options(open_opts, config).await;
    (dir, state, focus_token, server)
}

async fn response_bytes(resp: axum::response::Response) -> Vec<u8> {
    resp.into_body()
        .collect()
        .await
        .expect("collect response body")
        .to_bytes()
        .to_vec()
}

async fn response_json<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = response_bytes(resp).await;
    serde_json::from_slice(&bytes).expect("parse JSON response body")
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn cbor_text(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    assert!(bytes.len() < 24);
    buf.push(0x60 | u8::try_from(bytes.len()).expect("len < 24"));
    buf.extend_from_slice(bytes);
}

fn build_signed_pack_bytes(signing_key: &SigningKey, pack_id: &str, version: &str) -> Vec<u8> {
    let mut cbor = Vec::new();
    cbor.push(0xa5); // map(5)
    cbor_text(&mut cbor, "pack_id");
    cbor_text(&mut cbor, pack_id);
    cbor_text(&mut cbor, "pack_version");
    cbor_text(&mut cbor, version);
    cbor_text(&mut cbor, "detectors");
    cbor.push(0x80); // array(0)
    cbor_text(&mut cbor, "dictionaries");
    cbor.push(0xa2); // map(2)
    cbor_text(&mut cbor, "bin_tables");
    cbor.push(0xa0); // map(0)
    cbor_text(&mut cbor, "fst_sets");
    cbor.push(0xa0); // map(0)
    cbor_text(&mut cbor, "locales");
    cbor.push(0xa0); // map(0)

    assert!(cbor.len() < 256);

    let mut zstd_frame = Vec::with_capacity(9 + cbor.len());
    zstd_frame.extend_from_slice(&0xFD2F_B528u32.to_le_bytes());
    zstd_frame.push(0x20);
    zstd_frame.push(u8::try_from(cbor.len()).expect("cbor len < 256"));
    let block_header = (u32::try_from(cbor.len()).expect("fits u32") << 3) | 1;
    zstd_frame.extend_from_slice(&block_header.to_le_bytes()[..3]);
    zstd_frame.extend_from_slice(&cbor);

    let key_id = compute_pack_key_id(&signing_key.verifying_key().to_bytes());
    let mut header = Vec::with_capacity(ADSPACK_FIXED_HEADER_LEN);
    header.extend_from_slice(ADSPACK_MAGIC);
    header.extend_from_slice(
        &u32::try_from(ADSPACK_FIXED_HEADER_LEN)
            .expect("fits u32")
            .to_le_bytes(),
    );
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&key_id);
    header.extend_from_slice(&(cbor.len() as u64).to_le_bytes());
    header.extend_from_slice(&(zstd_frame.len() as u64).to_le_bytes());
    assert_eq!(header.len(), ADSPACK_FIXED_HEADER_LEN);

    let mut signed_msg = Vec::with_capacity(header.len() + zstd_frame.len());
    signed_msg.extend_from_slice(&header);
    signed_msg.extend_from_slice(&zstd_frame);
    let signature = signing_key.sign(&signed_msg);

    let mut out = Vec::with_capacity(header.len() + 64 + zstd_frame.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&signature.to_bytes());
    out.extend_from_slice(&zstd_frame);
    out
}

async fn exchange_cookie(server: &BoundServer) -> (String, String) {
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let same_origin = server.base_url();
    let boot = server.issue_bootstrap_token();
    let body = serde_json::json!({ "token": boot }).to_string();

    let resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/session")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, &same_origin)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .expect("bootstrap req"),
        )
        .await
        .expect("bootstrap resp");
    assert_eq!(resp.status(), StatusCode::OK);

    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie header")
        .to_owned();
    let cookie_pair = set_cookie
        .split(';')
        .next()
        .expect("cookie key=value")
        .to_owned();
    (set_cookie, cookie_pair)
}

fn assert_security_headers(resp: &axum::response::Response) {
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
}

// ---------------------------------------------------------------------------
// 1. CORS preflight (OPTIONS)
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn cors_preflight_allows_tauri_and_blocks_dev_origin() {
    let (_dir, _state, _focus_token, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());

    for (uri, req_method) in [
        ("/api/v1/desktop/prefs", "PUT"),
        ("/api/v1/scans/01TEST", "DELETE"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri(uri)
                    .header(header::HOST, &valid_host)
                    .header(header::ORIGIN, "tauri://localhost")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, req_method)
                    .header(
                        header::ACCESS_CONTROL_REQUEST_HEADERS,
                        "authorization, content-type",
                    )
                    .body(Body::empty())
                    .expect("options req"),
            )
            .await
            .expect("options resp");

        assert!(
            matches!(resp.status(), StatusCode::OK | StatusCode::NO_CONTENT),
            "expected 200/204 for {uri}, got {}",
            resp.status()
        );
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("tauri://localhost")
        );
        let allow_methods = resp
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            allow_methods.contains("PUT") && allow_methods.contains("DELETE"),
            "expected PUT and DELETE in Access-Control-Allow-Methods, got {allow_methods:?}"
        );
    }

    // OPTIONS /api/v1/packs/import allows x-ads-trust-pubkey header.
    let packs_opt = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, "tauri://localhost")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .header(
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    "authorization, content-type, x-ads-trust-pubkey",
                )
                .body(Body::empty())
                .expect("packs options req"),
        )
        .await
        .expect("packs options resp");
    assert!(matches!(
        packs_opt.status(),
        StatusCode::OK | StatusCode::NO_CONTENT
    ));
    assert_eq!(
        packs_opt
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("tauri://localhost")
    );
    let allow_headers = packs_opt
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        allow_headers.contains("x-ads-trust-pubkey"),
        "expected x-ads-trust-pubkey in Access-Control-Allow-Headers, got {allow_headers:?}"
    );

    // Debug dev origin http://localhost:5173 must NEVER receive Access-Control-Allow-Origin.
    let dev_opt = router
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, &valid_host)
                .header(header::ORIGIN, "http://localhost:5173")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PUT")
                .body(Body::empty())
                .expect("dev options req"),
        )
        .await
        .expect("dev options resp");
    assert!(
        dev_opt
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// 2. Host / Origin perimeter and security headers
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn host_and_origin_perimeter_and_security_headers() {
    let (_dir, _state, focus_token, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let wrong_port = if server.port() == 9999 { 9998 } else { 9999 };
    let wrong_port_host = format!("127.0.0.1:{wrong_port}");
    let auth_hdr = format!("Bearer {}", server.session_token());
    let (_, cookie_pair) = exchange_cookie(&server).await;

    // Foreign Host and wrong-port Host -> 403 on all route families.
    for bad_host in ["evil.example:1234", wrong_port_host.as_str()] {
        for (method, uri, body) in [
            (Method::GET, "/", Body::empty()),
            (Method::GET, "/api/v1/system/status", Body::empty()),
            (
                Method::POST,
                "/api/v1/auth/session",
                Body::from(r#"{"token":"x"}"#),
            ),
            (
                Method::POST,
                "/internal/focus",
                Body::from(serde_json::json!({ "focus_token": focus_token }).to_string()),
            ),
        ] {
            let resp = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .header(header::HOST, bad_host)
                        .header(header::CONTENT_TYPE, "application/json")
                        .header(header::AUTHORIZATION, &auth_hdr)
                        .body(body)
                        .expect("bad host req"),
                )
                .await
                .expect("bad host resp");
            assert_eq!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "expected 403 for Host={bad_host} on {uri}"
            );
            assert_security_headers(&resp);
        }
    }

    // Origin: null and missing Origin on cookie mutations -> 403.
    let prefs_body = serde_json::to_string(&UpdateDesktopPrefsRequest {
        theme: ThemeDto::Light,
        locale: LocaleDto::En,
        shell: ShellLayoutDto::Topbar,
        sidebar_collapsed: false,
        close_to_tray: true,
        notifications_enabled: true,
        hide_values_on_blur: true,
    })
    .expect("serialize prefs");
    let boot_body = serde_json::json!({ "token": server.issue_bootstrap_token() }).to_string();

    for origin_opt in [Some("null"), None] {
        let mut put_builder = Request::builder()
            .method(Method::PUT)
            .uri("/api/v1/desktop/prefs")
            .header(header::HOST, &valid_host)
            .header(header::COOKIE, &cookie_pair)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(orig) = origin_opt {
            put_builder = put_builder.header(header::ORIGIN, orig);
        }
        let put_resp = router
            .clone()
            .oneshot(
                put_builder
                    .body(Body::from(prefs_body.clone()))
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(put_resp.status(), StatusCode::FORBIDDEN);

        let mut sess_builder = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/auth/session")
            .header(header::HOST, &valid_host)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(orig) = origin_opt {
            sess_builder = sess_builder.header(header::ORIGIN, orig);
        }
        let sess_resp = router
            .clone()
            .oneshot(
                sess_builder
                    .body(Body::from(boot_body.clone()))
                    .expect("req"),
            )
            .await
            .expect("resp");
        assert_eq!(sess_resp.status(), StatusCode::FORBIDDEN);
    }

    // Foreign Origin on cookie-authenticated GET endpoints -> 403.
    for uri in ["/api/v1/system/status", "/api/v1/fs/list", "/api/v1/events"] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(header::HOST, &valid_host)
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::COOKIE, &cookie_pair)
                    .body(Body::empty())
                    .expect("foreign origin req"),
            )
            .await
            .expect("foreign origin resp");
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for foreign Origin on {uri}"
        );
    }

    // Security headers present on `/` and `/api/v1/*`.
    let root_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .header(header::HOST, &valid_host)
                .body(Body::empty())
                .expect("root req"),
        )
        .await
        .expect("root resp");
    assert_eq!(root_resp.status(), StatusCode::OK);
    assert_security_headers(&root_resp);

    let status_resp = router
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("status req"),
        )
        .await
        .expect("status resp");
    assert_eq!(status_resp.status(), StatusCode::OK);
    assert_security_headers(&status_resp);
}

// ---------------------------------------------------------------------------
// 3. Auth session cookie, port isolation, Bearer & focus_token isolation
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn auth_session_cookie_isolation_bearer_and_focus_token_separation() {
    let focus_hits = Arc::new(AtomicUsize::new(0));
    let focus_hits_cb = Arc::clone(&focus_hits);
    let config1 = ServerConfig {
        on_focus: Some(Arc::new(move || {
            focus_hits_cb.fetch_add(1, Ordering::SeqCst);
        })),
        ..ServerConfig::default()
    };

    let (_dir1, _state1, focus_token1, server1) = setup_server(false, config1).await;
    let (_dir2, _state2, _focus_token2, server2) =
        setup_server(false, ServerConfig::default()).await;
    assert_ne!(server1.port(), server2.port());

    let host1 = format!("127.0.0.1:{}", server1.port());
    let host2 = format!("127.0.0.1:{}", server2.port());
    let origin1 = server1.base_url();

    // Single-use bootstrap exchange.
    let boot_token = server1.issue_bootstrap_token();
    let boot_body = serde_json::json!({ "token": boot_token }).to_string();
    let resp1 = server1
        .router()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/session")
                .header(header::HOST, &host1)
                .header(header::ORIGIN, &origin1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(boot_body.clone()))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(resp1.status(), StatusCode::OK);

    let set_cookie1 = resp1
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("Set-Cookie")
        .to_owned();
    let expected_name1 = format!("ads_session_{}=", server1.port());
    assert!(set_cookie1.starts_with(&expected_name1));
    assert!(set_cookie1.contains("HttpOnly"));
    assert!(set_cookie1.contains("SameSite=Strict"));
    assert!(set_cookie1.contains("Path=/"));
    assert!(!set_cookie1.contains("Secure"));
    let body1: SessionBootstrapResponse = response_json(resp1).await;
    assert!(body1.authenticated);

    let cookie1 = set_cookie1
        .split(';')
        .next()
        .expect("cookie1 pair")
        .to_owned();

    // Second exchange of same bootstrap token -> 401.
    let replay = server1
        .router()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/session")
                .header(header::HOST, &host1)
                .header(header::ORIGIN, &origin1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(boot_body))
                .expect("replay req"),
        )
        .await
        .expect("replay resp");
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

    // Second parallel server issues a distinct port-scoped cookie name.
    let (set_cookie2, _cookie2) = exchange_cookie(&server2).await;
    assert!(set_cookie2.starts_with(&format!("ads_session_{}=", server2.port())));
    assert_ne!(set_cookie1.split('=').next(), set_cookie2.split('=').next());

    // Cookie from server1 does NOT authenticate on server2 (401).
    let cross_port = server2
        .router()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &host2)
                .header(header::COOKIE, &cookie1)
                .body(Body::empty())
                .expect("cross port req"),
        )
        .await
        .expect("cross port resp");
    assert_eq!(cross_port.status(), StatusCode::UNAUTHORIZED);

    // focus_token in Bearer or Cookie must NEVER authenticate `/api/v1/*` (401).
    let focus_as_bearer = server1
        .router()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &host1)
                .header(header::AUTHORIZATION, format!("Bearer {focus_token1}"))
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(focus_as_bearer.status(), StatusCode::UNAUTHORIZED);

    let focus_as_cookie = server1
        .router()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &host1)
                .header(
                    header::COOKIE,
                    format!("ads_session_{}={focus_token1}", server1.port()),
                )
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(focus_as_cookie.status(), StatusCode::UNAUTHORIZED);

    // POST /internal/focus succeeds with 200 and debounces repeats with 202.
    let focus_payload = serde_json::json!({ "focus_token": focus_token1 }).to_string();
    let f1 = server1
        .router()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/focus")
                .header(header::HOST, &host1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(focus_payload.clone()))
                .expect("focus1 req"),
        )
        .await
        .expect("focus1 resp");
    assert_eq!(f1.status(), StatusCode::OK);
    assert_eq!(focus_hits.load(Ordering::SeqCst), 1);

    let f2 = server1
        .router()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/internal/focus")
                .header(header::HOST, &host1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(focus_payload))
                .expect("focus2 req"),
        )
        .await
        .expect("focus2 resp");
    assert_eq!(f2.status(), StatusCode::ACCEPTED);
    assert_eq!(focus_hits.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 4. Lock / Unlock, 423/422/429/409, concurrency ceiling & no hard lockout
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn lock_unlock_rate_limiting_concurrency_and_provider_conflicts() {
    // Auto workspace rejects POST /api/v1/auth/lock with 409 Conflict.
    let (_auto_dir, _auto_state, _auto_focus, auto_server) =
        setup_server(false, ServerConfig::default()).await;
    let auto_lock = auto_server
        .router()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/lock")
                .header(header::HOST, format!("127.0.0.1:{}", auto_server.port()))
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", auto_server.session_token()),
                )
                .body(Body::empty())
                .expect("auto lock req"),
        )
        .await
        .expect("auto lock resp");
    assert_eq!(auto_lock.status(), StatusCode::CONFLICT);

    // Passphrase workspace starts locked.
    let (_dir, state, _focus, server) = setup_server(true, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    let status_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/system/status")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("status req"),
        )
        .await
        .expect("status resp");
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status: SystemStatusDto = response_json(status_resp).await;
    assert_eq!(status.key_status.provider, KeyProviderDto::Passphrase);
    assert!(!status.key_status.unlocked);

    // Starting a scan while locked -> 423 Locked.
    let scan_target = tempdir().expect("scan target");
    let start_body = serde_json::json!({
        "targets": [scan_target.path().to_string_lossy()],
        "display_name": null,
        "profile_selector": null,
        "fast_scan": true
    })
    .to_string();
    let locked_scan = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/scans")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(start_body))
                .expect("scan req"),
        )
        .await
        .expect("scan resp");
    assert_eq!(locked_scan.status(), StatusCode::LOCKED);

    // Initialize passphrase, then lock idempotently twice (200).
    let good_pass = "correct-passphrase-for-m4a";
    let init_unlock = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/unlock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "passphrase": good_pass }).to_string(),
                ))
                .expect("init unlock req"),
        )
        .await
        .expect("init unlock resp");
    assert_eq!(init_unlock.status(), StatusCode::OK);
    let init_body: UnlockResponseDto = response_json(init_unlock).await;
    assert!(init_body.key_status.unlocked);

    for _ in 0..2 {
        let lock_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/auth/lock")
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .expect("lock req"),
            )
            .await
            .expect("lock resp");
        assert_eq!(lock_resp.status(), StatusCode::OK);
    }

    // Concurrent unlock while Semaphore(1) is occupied -> 429 with Retry-After.
    let held_permit = state
        .unlock_limiter
        .try_acquire()
        .expect("acquire unlock semaphore permit");
    let busy_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/unlock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"passphrase":"any"}"#))
                .expect("busy unlock req"),
        )
        .await
        .expect("busy unlock resp");
    assert_eq!(busy_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(busy_resp.headers().contains_key(header::RETRY_AFTER));
    drop(held_permit);

    // 5 consecutive wrong passphrases -> 422 wrong_passphrase without leaking secret.
    for idx in 0..5 {
        let secret_attempt = format!("super-secret-wrong-attempt-{idx}");
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/auth/unlock")
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({ "passphrase": secret_attempt }).to_string(),
                    ))
                    .expect("wrong unlock req"),
            )
            .await
            .expect("wrong unlock resp");
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let raw_body = String::from_utf8(response_bytes(resp).await).expect("utf8 body");
        assert!(
            !raw_body.contains(&secret_attempt),
            "wrong passphrase leaked into HTTP error body"
        );
        let err: ApiErrorDto = serde_json::from_str(&raw_body).expect("parse error dto");
        assert_eq!(err.code, "wrong_passphrase");
        assert!(!format!("{state:?}").contains(&secret_attempt));
    }

    // 6th attempt triggers 429 Too Many Requests + Retry-After (soft backoff = 1s).
    let throttled = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/unlock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "passphrase": good_pass }).to_string(),
                ))
                .expect("throttled req"),
        )
        .await
        .expect("throttled resp");
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after: u64 = throttled
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse().ok())
        .expect("numeric Retry-After header");
    assert!(retry_after >= 1);

    // No hard lockout: once Retry-After elapses, correct passphrase unlocks -> 200 unlocked: true.
    tokio::time::sleep(Duration::from_secs(retry_after) + Duration::from_millis(100)).await;
    let recovered = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/unlock")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "passphrase": good_pass }).to_string(),
                ))
                .expect("recovered req"),
        )
        .await
        .expect("recovered resp");
    assert_eq!(recovered.status(), StatusCode::OK);
    let unlocked: UnlockResponseDto = response_json(recovered).await;
    assert!(unlocked.key_status.unlocked);
}

// ---------------------------------------------------------------------------
// 5. SSE multiplexing, sanitization, heartbeat & receiver cleanup
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn sse_multiplexing_sanitization_heartbeat_and_receiver_cleanup() {
    let config = ServerConfig {
        heartbeat_interval: Duration::from_millis(30),
        ..ServerConfig::default()
    };
    let (_dir, state, _focus, server) = setup_server(false, config).await;
    assert_eq!(state.events().receiver_count(), 0);

    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    let resp = server
        .router()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("sse req"),
        )
        .await
        .expect("sse resp");
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(state.events().receiver_count(), 1);

    let long_raw_uri = format!(
        "https://alice:hunter2@files.internal/secrets/{}.csv?token=secret123#frag",
        "x".repeat(200)
    );
    let sanitized_long = sanitize_display_label(&long_raw_uri);
    assert!(sanitized_long.chars().count() <= DISPLAY_LABEL_MAX_CHARS);
    assert!(!sanitized_long.contains("alice:hunter2@"));
    assert!(!sanitized_long.contains("token=secret123"));
    assert!(!sanitized_long.contains("/secrets/"));

    let make_progress = |ulid: &str| {
        let active_objects: Vec<ActiveObjectProgressDto> = (0..8)
            .map(|idx| ActiveObjectProgressDto {
                display_label: sanitize_display_label(&format!(
                    "/home/alice/private/dir_{idx}/report_{idx}.xlsx?token=abc"
                )),
                bytes_read: 50,
                total_bytes: Some(100),
            })
            .collect();
        SseEventDto::ScanProgress {
            scan_ulid: ulid.to_owned(),
            status: ScanStatusDto::Running,
            weighted_progress_pct: 50.0,
            discovery_finished: false,
            discovered_objects: 10,
            selected_objects: 10,
            scanned_objects: 5,
            affected_objects: 1,
            skipped_objects: 0,
            errored_objects: 0,
            total_findings: 2,
            bytes_scanned: 500,
            total_bytes: Some(1000),
            elapsed_ms: 100,
            bytes_per_sec: 5000.0,
            files_per_sec: 50.0,
            eta_secs: Some(0.1),
            active_objects,
        }
    };

    state
        .events()
        .publish(make_progress("01SCAN_A_00000000000000000"));
    state
        .events()
        .publish(make_progress("01SCAN_B_00000000000000000"));

    let mut body = resp.into_body();
    let mut saw_a = false;
    let mut saw_b = false;
    let mut saw_heartbeat = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);

    while !(saw_a && saw_b && saw_heartbeat) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for SSE events");
        let frame = tokio::time::timeout(remaining, body.frame())
            .await
            .expect("frame timeout")
            .expect("stream open")
            .expect("frame ok");
        if let Ok(data) = frame.into_data() {
            let chunk = String::from_utf8_lossy(&data);
            for line in chunk.lines() {
                if let Some(json_str) = line.strip_prefix("data:") {
                    let event: SseEventDto =
                        serde_json::from_str(json_str.trim()).expect("parse SSE event JSON");
                    match event {
                        SseEventDto::ScanProgress {
                            scan_ulid,
                            active_objects,
                            ..
                        } => {
                            assert!(active_objects.len() <= 8);
                            for obj in &active_objects {
                                assert!(
                                    obj.display_label.chars().count() <= DISPLAY_LABEL_MAX_CHARS
                                );
                                assert!(!obj.display_label.contains("/home/alice"));
                                assert!(!obj.display_label.contains("?token="));
                                assert!(!obj.display_label.contains("user:pass@"));
                            }
                            if scan_ulid == "01SCAN_A_00000000000000000" {
                                saw_a = true;
                            } else if scan_ulid == "01SCAN_B_00000000000000000" {
                                saw_b = true;
                            }
                        }
                        SseEventDto::Heartbeat { server_time_ms } => {
                            assert!(server_time_ms > 0);
                            saw_heartbeat = true;
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    drop(body);
    assert_eq!(state.events().receiver_count(), 0);
}

// ---------------------------------------------------------------------------
// 6. Single-instance .desktop.lock & stale .desktop.focus over real TCP
// ---------------------------------------------------------------------------

#[tokio::test]
async fn single_instance_lock_focus_handoff_over_tcp_and_stale_focus_overwrite() {
    let focus_hits = Arc::new(AtomicUsize::new(0));
    let focus_hits_cb = Arc::clone(&focus_hits);
    let config = ServerConfig {
        on_focus: Some(Arc::new(move || {
            focus_hits_cb.fetch_add(1, Ordering::SeqCst);
        })),
        ..ServerConfig::default()
    };
    let (_ws_dir, _state, focus_token, server) = setup_server(false, config).await;
    let port = server.port();

    let lock_dir = tempdir().expect("lock dir");
    let focus_path = lock_dir.path().join(FOCUS_FILE_NAME);

    // Seed a stale `.desktop.focus` left behind without a lock (simulating SIGKILL).
    fs::write(
        &focus_path,
        b"{\"port\":1,\"pid\":99999,\"focus_token\":\"stale\"}",
    )
    .expect("write stale focus file");

    let mut primary = match SingleInstanceLock::try_acquire(lock_dir.path()).expect("primary lock")
    {
        InstanceAcquireResult::Primary(guard) => guard,
        InstanceAcquireResult::Secondary { .. } => panic!("expected primary lock"),
    };

    // Secondary sees contended lock.
    let secondary = SingleInstanceLock::try_acquire(lock_dir.path()).expect("secondary lock");
    assert!(matches!(
        secondary,
        InstanceAcquireResult::Secondary { data_dir } if data_dir == lock_dir.path()
    ));

    // Primary overwrites stale `.desktop.focus` and starts serving real TCP loopback.
    primary
        .write_focus_record(port, &focus_token)
        .expect("overwrite stale focus file");

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server_handle = tokio::spawn(async move {
        server
            .serve_with_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
    });

    // Secondary reads `.desktop.focus` with retry and delivers POST /internal/focus over TCP.
    let data_dir_for_secondary = lock_dir.path().to_path_buf();
    let accepted = tokio::task::spawn_blocking(move || {
        let record =
            read_focus_record_with_retry(&data_dir_for_secondary, 5, Duration::from_millis(20))?;
        assert_eq!(record.port, port);
        send_focus_request(&record)
    })
    .await
    .expect("secondary task join")
    .expect("secondary focus handoff");

    assert!(accepted);
    assert_eq!(focus_hits.load(Ordering::SeqCst), 1);

    let _ = shutdown_tx.send(());
    server_handle
        .await
        .expect("server join")
        .expect("server clean shutdown");

    drop(primary);
    assert!(!focus_path.exists(), "focus file must be removed on drop");
}

// ---------------------------------------------------------------------------
// 7. HTTP end-to-end scan lifecycle, per-ULID RwLock & DELETE
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn http_scan_lifecycle_fast_scan_profile_selector_per_ulid_rwlock_and_delete() {
    let (_dir, state, _focus, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    let scan_target = tempdir().expect("scan target");
    fs::write(scan_target.path().join("doc.txt"), b"sample document body").expect("write file");

    // Invalid profile_selector with path traversal -> 422.
    let bad_profile = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/scans")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "targets": [scan_target.path().to_string_lossy()],
                        "display_name": "bad-profile",
                        "profile_selector": "../escape",
                        "fast_scan": true
                    })
                    .to_string(),
                ))
                .expect("bad profile req"),
        )
        .await
        .expect("bad profile resp");
    assert_eq!(bad_profile.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Start local scan with fast_scan: true and profile_selector: "default".
    let start_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/scans")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "targets": [scan_target.path().to_string_lossy()],
                        "display_name": "integration-scan",
                        "profile_selector": "default",
                        "fast_scan": true
                    })
                    .to_string(),
                ))
                .expect("start scan req"),
        )
        .await
        .expect("start scan resp");
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: StartScanResponseDto = response_json(start_resp).await;
    assert_eq!(started.status, ScanStatusDto::Running);
    let ulid = started.scan_ulid;

    // Wait for scan completion.
    let deadline = Instant::now() + Duration::from_secs(15);
    while !state.scans().active_scan_ulids().is_empty() {
        assert!(Instant::now() < deadline, "scan did not complete in time");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // GET /api/v1/scans includes our scan.
    let list_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/scans")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("list scans req"),
        )
        .await
        .expect("list scans resp");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list: ScansListResponseDto = response_json(list_resp).await;
    assert!(list.items.iter().any(|item| item.scan_ulid == ulid));

    // GET /api/v1/scans/{ulid} returns overview and populates OpenedScanCache.
    let get_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/scans/{ulid}"))
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("get scan req"),
        )
        .await
        .expect("get scan resp");
    assert_eq!(get_resp.status(), StatusCode::OK);
    let overview: ScanOverviewDto = response_json(get_resp).await;
    assert_eq!(overview.scan_ulid, ulid);
    assert!(!overview.active);

    // Per-ULID RwLock: holding read lock causes DELETE to return retryable 409 Conflict.
    let ulid_lock = state.scans().opened_cache().ulid_lock(&ulid);
    let read_guard = ulid_lock.read_owned().await;
    let conflict_del = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v1/scans/{ulid}"))
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("conflict delete req"),
        )
        .await
        .expect("conflict delete resp");
    assert_eq!(conflict_del.status(), StatusCode::CONFLICT);
    let conflict_err: ApiErrorDto = response_json(conflict_del).await;
    assert!(conflict_err.retryable);
    drop(read_guard);

    // Concurrent GET + DELETE after completion: both terminate cleanly (no panic/corruption).
    let get_fut = router.clone().oneshot(
        Request::builder()
            .uri(format!("/api/v1/scans/{ulid}"))
            .header(header::HOST, &valid_host)
            .header(header::AUTHORIZATION, &auth_hdr)
            .body(Body::empty())
            .expect("concurrent get req"),
    );
    let del_fut = router.clone().oneshot(
        Request::builder()
            .method(Method::DELETE)
            .uri(format!("/api/v1/scans/{ulid}"))
            .header(header::HOST, &valid_host)
            .header(header::AUTHORIZATION, &auth_hdr)
            .body(Body::empty())
            .expect("concurrent del req"),
    );
    let (get_res, del_res) = tokio::join!(get_fut, del_fut);
    let get_status = get_res.expect("get ok").status();
    let del_status = del_res.expect("del ok").status();
    assert!(matches!(get_status, StatusCode::OK | StatusCode::NOT_FOUND));
    assert!(matches!(
        del_status,
        StatusCode::NO_CONTENT | StatusCode::CONFLICT
    ));

    // If concurrent DELETE lost the race to GET, delete cleanly now.
    if del_status != StatusCode::NO_CONTENT {
        let final_del = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/api/v1/scans/{ulid}"))
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .expect("final del req"),
            )
            .await
            .expect("final del resp");
        assert_eq!(final_del.status(), StatusCode::NO_CONTENT);
    }

    // DELETE nonexistent ULID -> 404 Not Found.
    let missing_del = router
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v1/scans/01NONEXISTENT0000000000000")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("missing del req"),
        )
        .await
        .expect("missing del resp");
    assert_eq!(missing_del.status(), StatusCode::NOT_FOUND);
}

// ---------------------------------------------------------------------------
// 8. HTTP .adspack import, dedup, limits, Content-Type, delete & Explicit 409
// ---------------------------------------------------------------------------

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn http_pack_import_dedup_limits_content_type_delete_traversal_and_explicit_conflict() {
    let (_dir, state, _focus, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    let signing_key = SigningKey::from_bytes(&[77u8; 32]);
    let pubkey_bytes = signing_key.verifying_key().to_bytes();
    let pubkey_hex = hex::encode(pubkey_bytes);
    let expected_key_id_hex = hex::encode(compute_pack_key_id(&pubkey_bytes));
    let pack_bytes = build_signed_pack_bytes(&signing_key, "http-pack", "1.0.0");

    // Step 1: import without trust key -> 422 pack_untrusted_key with details.key_id_hex.
    let untrusted = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(pack_bytes.clone()))
                .expect("untrusted req"),
        )
        .await
        .expect("untrusted resp");
    assert_eq!(untrusted.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let err: ApiErrorDto = response_json(untrusted).await;
    assert_eq!(err.code, "pack_untrusted_key");
    assert_eq!(
        err.details.get("key_id_hex").map(String::as_str),
        Some(expected_key_id_hex.as_str())
    );

    // Step 2: import with X-ADS-Trust-Pubkey -> 200 trust_added: true.
    let imported1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header("x-ads-trust-pubkey", &pubkey_hex)
                .body(Body::from(pack_bytes.clone()))
                .expect("import1 req"),
        )
        .await
        .expect("import1 resp");
    assert_eq!(imported1.status(), StatusCode::OK);
    let res1: PackImportResponseDto = response_json(imported1).await;
    assert!(res1.trust_added);
    assert_eq!(res1.imported.file_name, "http-pack-1.0.0.adspack");
    assert_eq!(res1.imported.origin, PackOriginDto::Workspace);
    assert!(res1.imported.deletable);

    // Step 3: repeat import -> 200 trust_added: false (trust.toml deduplicated).
    let imported2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header("x-ads-trust-pubkey", pubkey_hex.to_ascii_uppercase())
                .body(Body::from(pack_bytes.clone()))
                .expect("import2 req"),
        )
        .await
        .expect("import2 resp");
    assert_eq!(imported2.status(), StatusCode::OK);
    let res2: PackImportResponseDto = response_json(imported2).await;
    assert!(!res2.trust_added);
    assert_eq!(
        state
            .workspace
            .store()
            .load_or_default_trust()
            .expect("load trust")
            .trusted_pubkeys
            .len(),
        1
    );

    // Corrupt .adspack -> 400 or 422.
    let corrupt = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(b"corrupt-pack-payload".to_vec()))
                .expect("corrupt req"),
        )
        .await
        .expect("corrupt resp");
    assert!(matches!(
        corrupt.status(),
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
    ));

    // Oversized body with application/octet-stream -> 413 Payload Too Large.
    let oversized_ok_ct = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(vec![0u8; MAX_PACK_IMPORT_BYTES + 1]))
                .expect("oversized req"),
        )
        .await
        .expect("oversized resp");
    assert_eq!(oversized_ok_ct.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // Oversized body with wrong Content-Type: application/json -> 415 (not 413; middleware runs first).
    let oversized_bad_ct = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![b'{'; MAX_PACK_IMPORT_BYTES + 1]))
                .expect("bad ct oversized req"),
        )
        .await
        .expect("bad ct oversized resp");
    assert_eq!(
        oversized_bad_ct.status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    // GET /api/v1/packs lists origin + deletable: true.
    let list_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/packs")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("list packs req"),
        )
        .await
        .expect("list packs resp");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list: PacksListResponseDto = response_json(list_resp).await;
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].origin, PackOriginDto::Workspace);
    assert!(list.items[0].deletable);

    // Path traversal & trust.toml delete attempts are rejected.
    for bad_uri in [
        "/api/v1/packs/..%2Fevil.adspack",
        "/api/v1/packs/../evil.adspack",
        "/api/v1/packs/trust.toml",
    ] {
        let bad_del = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(bad_uri)
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .expect("bad del req"),
            )
            .await
            .expect("bad del resp");
        assert!(
            matches!(
                bad_del.status(),
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "expected 400/404/422 for {bad_uri}, got {}",
            bad_del.status()
        );
    }

    // Valid DELETE removes pack file while preserving trust.toml.
    let del_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v1/packs/http-pack-1.0.0.adspack")
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("del pack req"),
        )
        .await
        .expect("del pack resp");
    assert_eq!(del_resp.status(), StatusCode::OK);
    let deleted: PackDeleteResponseDto = response_json(del_resp).await;
    assert_eq!(deleted.deleted_file_name, "http-pack-1.0.0.adspack");
    assert_eq!(
        state
            .workspace
            .store()
            .load_or_default_trust()
            .expect("trust preserved")
            .trusted_pubkeys,
        vec![pubkey_hex.clone()]
    );

    // Explicit packs mode -> 409 Conflict on both import and delete (without touching process env).
    let explicit_ws_dir = tempdir().expect("explicit workspace");
    let explicit_packs_dir = tempdir().expect("explicit packs dir");
    let explicit_pack_path = explicit_packs_dir.path().join("explicit-1.0.0.adspack");
    fs::write(&explicit_pack_path, &pack_bytes).expect("write explicit pack");

    let mode = WorkspaceMode::Portable {
        root: explicit_ws_dir.path().to_path_buf(),
    };
    let store = WorkspaceStore::from_mode(mode.clone());
    store.init_dirs().expect("init explicit dirs");
    let mut trust_cfg = store.load_or_default_trust().expect("load trust");
    trust_cfg.trusted_pubkeys.push(pubkey_hex.clone());
    store.save_trust(&trust_cfg).expect("save trust");

    let mut open_opts = WorkspaceOpenOptions::with_mode(mode);
    open_opts.pack_discovery.explicit_packs = vec![explicit_pack_path];
    let (_explicit_state, _explicit_focus, explicit_server) =
        setup_server_with_options(open_opts, ServerConfig::default()).await;
    let exp_host = format!("127.0.0.1:{}", explicit_server.port());
    let exp_auth = format!("Bearer {}", explicit_server.session_token());

    let exp_import = explicit_server
        .router()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/packs/import")
                .header(header::HOST, &exp_host)
                .header(header::AUTHORIZATION, &exp_auth)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(Body::from(pack_bytes))
                .expect("explicit import req"),
        )
        .await
        .expect("explicit import resp");
    assert_eq!(exp_import.status(), StatusCode::CONFLICT);

    let exp_delete = explicit_server
        .router()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v1/packs/explicit-1.0.0.adspack")
                .header(header::HOST, &exp_host)
                .header(header::AUTHORIZATION, &exp_auth)
                .body(Body::empty())
                .expect("explicit delete req"),
        )
        .await
        .expect("explicit delete resp");
    assert_eq!(exp_delete.status(), StatusCode::CONFLICT);
}

// ---------------------------------------------------------------------------
// 9. desktop.toml (GET / PUT /api/v1/desktop/prefs)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn desktop_prefs_roundtrip_reload_schema_version_and_no_pii() {
    let dir = tempdir().expect("prefs workspace");
    let mode = WorkspaceMode::Portable {
        root: dir.path().to_path_buf(),
    };

    let (_state1, _focus1, server1) = setup_server_with_options(
        WorkspaceOpenOptions::with_mode(mode.clone()),
        ServerConfig::default(),
    )
    .await;
    let host1 = format!("127.0.0.1:{}", server1.port());
    let auth1 = format!("Bearer {}", server1.session_token());

    let update_req = UpdateDesktopPrefsRequest {
        theme: ThemeDto::Light,
        locale: LocaleDto::En,
        shell: ShellLayoutDto::Topbar,
        sidebar_collapsed: true,
        close_to_tray: false,
        notifications_enabled: false,
        hide_values_on_blur: true,
    };

    let put_resp = server1
        .router()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, &host1)
                .header(header::AUTHORIZATION, &auth1)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_string(&update_req).expect("serialize update"),
                ))
                .expect("put prefs req"),
        )
        .await
        .expect("put prefs resp");
    assert_eq!(put_resp.status(), StatusCode::OK);
    let saved: DesktopPrefsDto = response_json(put_resp).await;
    assert_eq!(saved.schema_version, DESKTOP_PREFS_SCHEMA_VERSION);
    assert_eq!(saved.theme, ThemeDto::Light);
    assert_eq!(saved.locale, LocaleDto::En);
    assert_eq!(saved.shell, ShellLayoutDto::Topbar);
    assert!(!saved.close_to_tray);

    // Reload a fresh HostState + BoundServer on the same workspace directory.
    let (state2, _focus2, server2) = setup_server_with_options(
        WorkspaceOpenOptions::with_mode(mode),
        ServerConfig::default(),
    )
    .await;
    let get_resp = server2
        .router()
        .oneshot(
            Request::builder()
                .uri("/api/v1/desktop/prefs")
                .header(header::HOST, format!("127.0.0.1:{}", server2.port()))
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", server2.session_token()),
                )
                .body(Body::empty())
                .expect("get prefs req"),
        )
        .await
        .expect("get prefs resp");
    assert_eq!(get_resp.status(), StatusCode::OK);
    let reloaded: DesktopPrefsDto = response_json(get_resp).await;
    assert_eq!(reloaded, saved);

    // Verify raw desktop.toml contains schema_version = 1 and no filesystem paths or PII.
    let prefs_file = state2
        .workspace
        .paths()
        .config_dir()
        .join(DESKTOP_PREFS_FILE_NAME);
    let raw_toml = fs::read_to_string(&prefs_file).expect("read desktop.toml");
    assert!(raw_toml.contains("schema_version = 1"));
    assert!(!raw_toml.contains(&dir.path().display().to_string()));
}

// ---------------------------------------------------------------------------
// 10. GET /api/v1/fs/list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fs_list_truncation_non_dereferenced_symlinks_and_path_validation() {
    let (_dir, _state, _focus, server) = setup_server(false, ServerConfig::default()).await;
    let router = server.router();
    let valid_host = format!("127.0.0.1:{}", server.port());
    let auth_hdr = format!("Bearer {}", server.session_token());

    // Directory with > 1000 files -> entries.len() == 1000 and truncated == true.
    let big_dir = tempdir().expect("big dir");
    for idx in 0..(FS_LIST_MAX_ENTRIES + 15) {
        fs::write(big_dir.path().join(format!("item_{idx:04}.txt")), b"").expect("create file");
    }

    let big_uri = format!(
        "/api/v1/fs/list?path={}&show_hidden=false",
        percent_encode_query(&big_dir.path().to_string_lossy())
    );
    let big_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(&big_uri)
                .header(header::HOST, &valid_host)
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .expect("big fs list req"),
        )
        .await
        .expect("big fs list resp");
    assert_eq!(big_resp.status(), StatusCode::OK);
    let big_listing: FsListResponseDto = response_json(big_resp).await;
    assert_eq!(big_listing.entries.len(), FS_LIST_MAX_ENTRIES);
    assert!(big_listing.truncated);

    // Symlink is marked is_symlink == true and not dereferenced.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_dir = tempdir().expect("sym dir");
        let target_dir = sym_dir.path().join("real_dir");
        fs::create_dir(&target_dir).expect("create real_dir");
        symlink(&target_dir, sym_dir.path().join("dir_link")).expect("create symlink");

        let sym_uri = format!(
            "/api/v1/fs/list?path={}&show_hidden=false",
            percent_encode_query(&sym_dir.path().to_string_lossy())
        );
        let sym_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&sym_uri)
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .expect("sym fs list req"),
            )
            .await
            .expect("sym fs list resp");
        assert_eq!(sym_resp.status(), StatusCode::OK);
        let sym_listing: FsListResponseDto = response_json(sym_resp).await;
        let link = sym_listing
            .entries
            .iter()
            .find(|e| e.name == "dir_link")
            .expect("dir_link entry");
        assert!(link.is_symlink);
        assert!(!link.is_dir);
        assert_eq!(link.size_bytes, None);
    }

    // Reject UNC, device paths, and relative paths.
    for bad_path in [
        r"\\server\share",
        r"\\.\PhysicalDrive0",
        r"\\?\C:\Windows",
        "relative/path",
    ] {
        let uri = format!("/api/v1/fs/list?path={}", percent_encode_query(bad_path));
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&uri)
                    .header(header::HOST, &valid_host)
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .expect("bad fs req"),
            )
            .await
            .expect("bad fs resp");
        assert!(
            matches!(
                resp.status(),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "expected 400/422 for path {bad_path:?}, got {}",
            resp.status()
        );
    }
}

// ---------------------------------------------------------------------------
// 11. Tray close suppression & notification privacy
// ---------------------------------------------------------------------------

#[test]
fn tray_close_suppression_and_notification_privacy() {
    assert!(!should_close_to_tray(true, false));
    assert!(should_close_to_tray(true, true));
    assert!(!should_close_to_tray(false, true));

    let mut snapshot = ScanProgressSnapshot::default();
    snapshot.stats.completed_scanned.count = 18;
    snapshot.byte_progress_ratio = 0.75;
    snapshot.active_objects = serde_json::from_value(serde_json::json!([
        {
            "object_id": 1u64,
            "uri": "/home/secret_user/hr/passport_ivanov_4512_987654.xlsx",
            "scanned_bytes": 75u64,
            "total_bytes": 100u64,
            "preliminary_hits": 4u64
        }
    ]))
    .expect("active objects");

    let summary = ScanTraySummary::from_snapshot(
        Some("01PRIVACYTEST0000000000000".to_owned()),
        ScanLifecycleState::Completed,
        &snapshot,
        2,
        9,
        1,
    );

    for locale in [LocaleDto::Ru, LocaleDto::En] {
        let tooltip = format_tray_tooltip(Some(&summary), locale);
        let notification = format_notification(&summary, locale).expect("completed notification");

        for text in [&tooltip, &notification.title, &notification.body] {
            assert!(!text.contains("/home/secret_user"));
            assert!(!text.contains("passport_ivanov"));
            assert!(!text.contains("4512_987654"));
            assert!(!text.contains("01PRIVACYTEST0000000000000"));
        }
    }
}

// ---------------------------------------------------------------------------
// 12. ts-rs generated declarations drift & invariants
// ---------------------------------------------------------------------------

#[test]
fn ts_rs_generated_declarations_drift_and_invariants() {
    let rendered = render_typescript_declarations();
    assert!(!rendered.contains("bigint"));
    assert!(!rendered.contains("raw_value"));

    let api_error_start = rendered
        .find("export type ApiErrorDto")
        .expect("ApiErrorDto present");
    let api_error_block = &rendered[api_error_start..];
    let api_error_end = api_error_block.find("};").expect("ApiErrorDto end");
    assert!(api_error_block[..api_error_end].contains("retryable: boolean"));

    let generated_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("app")
        .join("src")
        .join("api")
        .join("generated.ts");
    let existing = fs::read_to_string(&generated_path).expect("read app/src/api/generated.ts");
    assert_eq!(existing, rendered);
}
