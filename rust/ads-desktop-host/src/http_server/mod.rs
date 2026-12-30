//! Unified localhost (`127.0.0.1:0`) Axum 0.8 HTTP/SSE server, security perimeter, and SPA serving.

pub mod auth;
mod routes;
mod spa;

#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower_http::cors::CorsLayer;

use crate::HostError;
use crate::dto::ApiErrorDto;
use crate::state::HostState;

pub use auth::{BOOTSTRAP_TOKEN_TTL, MAX_BOOTSTRAP_TOKENS, SessionAuth};
use routes::ApiErrorResponse;

/// Default keep-alive interval for multiplexed SSE heartbeats (`<= 15s`).
pub const SSE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Strict Tauri `WebView` origin allowlist (no dev-server CORS bypasses).
const TAURI_ORIGINS: [&str; 3] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

/// Callback invoked when `POST /internal/focus` passes token and debounce checks.
pub type FocusCallback = Arc<dyn Fn() + Send + Sync>;

/// Configuration for [`BoundServer::bind`].
pub struct ServerConfig {
    /// Optional callback invoked when a secondary instance requests window focus.
    pub on_focus: Option<FocusCallback>,
    /// Interval between typed `SseEventDto::Heartbeat` events on `GET /api/v1/events`.
    pub heartbeat_interval: Duration,
    /// Optional directory on disk from which SPA static assets are served.
    pub spa_dir: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            on_focus: None,
            heartbeat_interval: SSE_HEARTBEAT_INTERVAL,
            spa_dir: None,
        }
    }
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfig")
            .field("has_on_focus", &self.on_focus.is_some())
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("has_spa_dir", &self.spa_dir.is_some())
            .finish()
    }
}

#[derive(Clone)]
pub(super) struct ServerContext {
    pub(super) state: Arc<HostState>,
    pub(super) auth: Arc<SessionAuth>,
    pub(super) port: u16,
    pub(super) expected_host: String,
    pub(super) same_origin: String,
    pub(super) on_focus: Option<FocusCallback>,
    pub(super) heartbeat_interval: Duration,
    pub(super) spa_dir: Option<Arc<PathBuf>>,
    pub(super) shutdown_tx: Arc<watch::Sender<bool>>,
}

/// Bound localhost HTTP/SSE server ready to serve requests or be exercised via [`Self::router`].
pub struct BoundServer {
    listener: TcpListener,
    port: u16,
    auth: Arc<SessionAuth>,
    router: Router,
    shutdown_tx: Arc<watch::Sender<bool>>,
}

impl fmt::Debug for BoundServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundServer")
            .field("port", &self.port)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

impl BoundServer {
    /// Binds strictly to `127.0.0.1:0`, generates per-process [`SessionAuth`], and builds the Axum router.
    pub async fn bind(state: Arc<HostState>, config: ServerConfig) -> Result<Self, HostError> {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let port = listener.local_addr()?.port();
        let auth = Arc::new(SessionAuth::generate()?);
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let shutdown_tx = Arc::new(shutdown_tx);

        let ctx = ServerContext {
            state,
            auth: Arc::clone(&auth),
            port,
            expected_host: format!("127.0.0.1:{port}"),
            same_origin: format!("http://127.0.0.1:{port}"),
            on_focus: config.on_focus,
            heartbeat_interval: config.heartbeat_interval,
            spa_dir: config.spa_dir.map(Arc::new),
            shutdown_tx: Arc::clone(&shutdown_tx),
        };

        let router = build_router(ctx);

        Ok(Self {
            listener,
            port,
            auth,
            router,
            shutdown_tx,
        })
    }

    /// Returns the ephemeral TCP port bound on `127.0.0.1`.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Returns the loopback base URL (`http://127.0.0.1:<port>`).
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Returns the shared [`SessionAuth`] handle for issuing short-lived bootstrap tokens.
    #[must_use]
    pub fn auth(&self) -> Arc<SessionAuth> {
        Arc::clone(&self.auth)
    }

    /// Returns the per-process 256-bit session bearer token (for Tauri IPC bootstrap).
    #[must_use]
    pub fn session_token(&self) -> &str {
        self.auth.session_token()
    }

    /// Issues a single-use 256-bit bootstrap token for browser cookie exchange.
    #[must_use]
    pub fn issue_bootstrap_token(&self) -> String {
        self.auth.issue_bootstrap_token()
    }

    /// Issues a single-use bootstrap token and formats the browser launch URL (`#bootstrap=...`).
    #[must_use]
    pub fn bootstrap_url(&self) -> String {
        let token = self.issue_bootstrap_token();
        format!("http://127.0.0.1:{}/#bootstrap={token}", self.port)
    }

    /// Clones the underlying Axum [`Router`] (useful for `tower::ServiceExt::oneshot` tests).
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// Serves incoming HTTP/SSE connections until `shutdown` resolves, closing active SSE streams cleanly.
    pub async fn serve_with_shutdown<F>(self, shutdown: F) -> Result<(), HostError>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let shutdown_tx = self.shutdown_tx;
        axum::serve(self.listener, self.router)
            .with_graceful_shutdown(async move {
                shutdown.await;
                shutdown_tx.send_replace(true);
            })
            .await
            .map_err(HostError::Io)
    }
}

fn build_router(ctx: ServerContext) -> Router {
    let cors_layer = CorsLayer::new()
        .allow_origin(TAURI_ORIGINS.map(HeaderValue::from_static))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("x-ads-trust-pubkey"),
        ])
        .expose_headers([header::RETRY_AFTER]);

    let api_router = routes::build_api_router(&ctx);
    let internal_router = routes::build_internal_router();

    // Layer order (outermost -> innermost):
    // 1. security_headers_middleware (all responses)
    // 2. host_validation_middleware (all routes)
    // 3. cors_layer (outside auth middleware so OPTIONS preflight never returns 401)
    // 4. routes (with auth_middleware on protected /api/v1/*)
    Router::new()
        .nest("/api", api_router)
        .nest("/internal", internal_router)
        .fallback(spa::serve_spa)
        .layer(cors_layer)
        .layer(middleware::from_fn_with_state(
            ctx.clone(),
            host_validation_middleware,
        ))
        .layer(middleware::from_fn(security_headers_middleware))
        .with_state(ctx)
}

async fn security_headers_middleware(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

async fn host_validation_middleware(
    State(ctx): State<ServerContext>,
    req: Request,
    next: Next,
) -> Response {
    let host_ok = extract_single_header(req.headers(), &header::HOST)
        .ok()
        .flatten()
        .is_some_and(|host| host.eq_ignore_ascii_case(&ctx.expected_host));

    if !host_ok {
        return ApiErrorResponse::new(
            StatusCode::FORBIDDEN,
            ApiErrorDto::forbidden("invalid Host header"),
        )
        .into_response();
    }

    next.run(req).await
}

pub(super) async fn auth_middleware(
    State(ctx): State<ServerContext>,
    req: Request,
    next: Next,
) -> Response {
    let Ok(origin) = extract_single_header(req.headers(), &header::ORIGIN) else {
        return ApiErrorResponse::new(
            StatusCode::FORBIDDEN,
            ApiErrorDto::forbidden("invalid Origin header"),
        )
        .into_response();
    };

    if req.headers().contains_key(header::AUTHORIZATION) {
        if let Some(orig) = origin {
            let allowed = orig == ctx.same_origin || TAURI_ORIGINS.contains(&orig);
            if !allowed {
                return ApiErrorResponse::new(
                    StatusCode::FORBIDDEN,
                    ApiErrorDto::forbidden("Origin header is not allowed"),
                )
                .into_response();
            }
        }

        let bearer_ok = extract_single_header(req.headers(), &header::AUTHORIZATION)
            .ok()
            .flatten()
            .is_some_and(|val| ctx.auth.verify_bearer(val));

        if !bearer_ok {
            return ApiErrorResponse::new(
                StatusCode::UNAUTHORIZED,
                ApiErrorDto::unauthorized("invalid authorization token"),
            )
            .into_response();
        }

        return next.run(req).await;
    }

    // Cookie-authenticated or unauthenticated request: enforce strict Origin rules.
    let is_mutating = matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::DELETE | Method::PATCH
    );
    if is_mutating {
        if origin != Some(ctx.same_origin.as_str()) {
            return ApiErrorResponse::new(
                StatusCode::FORBIDDEN,
                ApiErrorDto::forbidden("Origin header must match localhost origin"),
            )
            .into_response();
        }
    } else if let Some(orig) = origin {
        if orig != ctx.same_origin {
            return ApiErrorResponse::new(
                StatusCode::FORBIDDEN,
                ApiErrorDto::forbidden("Origin header must match localhost origin"),
            )
            .into_response();
        }
    }

    let cookie_ok = req
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|cookie_hdr| ctx.auth.verify_session_cookie(cookie_hdr, ctx.port));

    if !cookie_ok {
        return ApiErrorResponse::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorDto::unauthorized("missing or invalid session credentials"),
        )
        .into_response();
    }

    next.run(req).await
}

/// Extracts at most one valid UTF-8 header value for `name`.
///
/// Returns `Err(())` if multiple headers with `name` exist or the value is not valid UTF-8.
pub(super) fn extract_single_header<'a>(
    headers: &'a HeaderMap,
    name: &HeaderName,
) -> Result<Option<&'a str>, ()> {
    let mut iter = headers.get_all(name).iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    if iter.next().is_some() {
        return Err(());
    }
    first.to_str().map(Some).map_err(|_| ())
}
