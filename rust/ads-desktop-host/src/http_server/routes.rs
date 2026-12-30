//! M4a HTTP/SSE API route handlers and JSON error conversion.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use futures_core::Stream;
use serde::Deserialize;
use tokio::sync::watch;
use tokio::time::{Interval, MissedTickBehavior};
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::{BroadcastStream, WatchStream};

use super::auth::SessionAuth;
use super::{ServerContext, auth_middleware, extract_single_header};
use crate::HostError;
use crate::dto::{
    ApiErrorDto, DesktopPrefsDto, FocusRequest, FsListResponseDto, LockResponseDto,
    PackDeleteResponseDto, PackImportResponseDto, PacksListResponseDto, ScanActionResponseDto,
    ScanOverviewDto, ScansListResponseDto, SessionBootstrapRequest, SessionBootstrapResponse,
    SseEventDto, StartScanRequestDto, StartScanResponseDto, SystemStatusDto, UnlockRequest,
    UnlockResponseDto, UpdateDesktopPrefsRequest,
};
use crate::instance::FocusGateOutcome;
use crate::packs::MAX_PACK_IMPORT_BYTES;

const AUTH_SESSION_BODY_LIMIT: usize = 1024;
const FOCUS_BODY_LIMIT: usize = 1024;
const UNLOCK_BODY_LIMIT: usize = 4 * 1024;
const PREFS_BODY_LIMIT: usize = 16 * 1024;
const START_SCAN_BODY_LIMIT: usize = 64 * 1024;

const HEADER_TRUST_PUBKEY: HeaderName = HeaderName::from_static("x-ads-trust-pubkey");

/// Structured HTTP error response rendering [`ApiErrorDto`] as JSON (and `Retry-After` on `429`).
pub(super) struct ApiErrorResponse {
    status: StatusCode,
    body: ApiErrorDto,
    retry_after_secs: Option<u64>,
}

impl ApiErrorResponse {
    pub(super) fn new(status: StatusCode, body: ApiErrorDto) -> Self {
        Self {
            status,
            body,
            retry_after_secs: None,
        }
    }

    fn custom(status: StatusCode, code: &str, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            status,
            body: ApiErrorDto {
                code: code.to_owned(),
                message: message.into(),
                retryable,
                details: BTreeMap::new(),
            },
            retry_after_secs: None,
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::custom(StatusCode::BAD_REQUEST, "bad_request", message, false)
    }

    fn payload_too_large() -> Self {
        Self::custom(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Payload exceeds maximum allowed size",
            false,
        )
    }

    fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self::custom(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            message,
            false,
        )
    }

    fn from_json_rejection(rej: &JsonRejection) -> Self {
        match rej {
            JsonRejection::JsonDataError(_) => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ApiErrorDto::validation("invalid JSON payload"),
            ),
            JsonRejection::JsonSyntaxError(_) => Self::bad_request("malformed JSON payload"),
            JsonRejection::MissingJsonContentType(_) => {
                Self::bad_request("Content-Type must be application/json")
            }
            JsonRejection::BytesRejection(bytes_rej) => Self::from_bytes_rejection(bytes_rej),
            _ => Self::bad_request("invalid JSON request"),
        }
    }

    fn from_bytes_rejection(rej: &BytesRejection) -> Self {
        if rej.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Self::payload_too_large()
        } else {
            Self::bad_request("failed to read request body")
        }
    }
}

impl From<HostError> for ApiErrorResponse {
    fn from(err: HostError) -> Self {
        let retry_after_secs = err.retry_after_secs();
        let (status, body) = err.to_http_response_parts();
        Self {
            status,
            body,
            retry_after_secs,
        }
    }
}

impl IntoResponse for ApiErrorResponse {
    fn into_response(self) -> Response {
        let mut resp = (self.status, Json(self.body)).into_response();
        if let Some(secs) = self.retry_after_secs {
            if let Ok(val) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, val);
            }
        }
        resp
    }
}

/// Builds the `/api` nested router (`/api/v1/*` + JSON 404 fallback).
pub(super) fn build_api_router(ctx: &ServerContext) -> Router<ServerContext> {
    let protected_v1 = Router::new()
        .route("/system/status", get(system_status))
        .route(
            "/desktop/prefs",
            get(get_desktop_prefs)
                .put(put_desktop_prefs)
                .layer(DefaultBodyLimit::max(PREFS_BODY_LIMIT)),
        )
        .route(
            "/auth/unlock",
            post(auth_unlock).layer(DefaultBodyLimit::max(UNLOCK_BODY_LIMIT)),
        )
        .route("/auth/lock", post(auth_lock))
        .route("/packs", get(list_packs))
        .route(
            "/packs/import",
            post(import_pack)
                .layer(DefaultBodyLimit::max(MAX_PACK_IMPORT_BYTES))
                .layer(middleware::from_fn(require_octet_stream_middleware)),
        )
        .route("/packs/{file_name}", delete(delete_pack))
        .route("/fs/list", get(fs_list))
        .route(
            "/scans",
            get(list_scans)
                .post(start_scan)
                .layer(DefaultBodyLimit::max(START_SCAN_BODY_LIMIT)),
        )
        .route("/scans/{ulid}", get(get_scan).delete(delete_scan))
        .route("/scans/{ulid}/pause", post(pause_scan))
        .route("/scans/{ulid}/resume", post(resume_scan))
        .route("/scans/{ulid}/cancel", post(cancel_scan))
        .route("/events", get(sse_events))
        .fallback(api_not_found)
        .layer(middleware::from_fn_with_state(ctx.clone(), auth_middleware));

    let api_v1 = Router::new()
        .route(
            "/auth/session",
            post(auth_session).layer(DefaultBodyLimit::max(AUTH_SESSION_BODY_LIMIT)),
        )
        .merge(protected_v1);

    Router::new().nest("/v1", api_v1).fallback(api_not_found)
}

/// Builds the `/internal` nested router (`POST /internal/focus` + JSON 404 fallback).
pub(super) fn build_internal_router() -> Router<ServerContext> {
    Router::new()
        .route(
            "/focus",
            post(internal_focus).layer(DefaultBodyLimit::max(FOCUS_BODY_LIMIT)),
        )
        .fallback(api_not_found)
}

async fn require_octet_stream_middleware(req: Request, next: Next) -> Response {
    let Ok(content_type) = extract_single_header(req.headers(), &header::CONTENT_TYPE) else {
        return ApiErrorResponse::bad_request("invalid Content-Type header").into_response();
    };
    let media_type = content_type
        .and_then(|raw| raw.split(';').next())
        .map(str::trim);
    if !media_type.is_some_and(|mt| mt.eq_ignore_ascii_case("application/octet-stream")) {
        return ApiErrorResponse::unsupported_media_type(
            "Content-Type must be application/octet-stream",
        )
        .into_response();
    }
    next.run(req).await
}

#[derive(Deserialize)]
struct LocaleQuery {
    locale: Option<String>,
}

#[derive(Deserialize)]
struct FsListQuery {
    path: Option<String>,
    #[serde(default)]
    show_hidden: bool,
}

#[allow(clippy::unused_async, clippy::needless_pass_by_value)]
async fn auth_session(
    State(ctx): State<ServerContext>,
    headers: HeaderMap,
    payload: Result<Json<SessionBootstrapRequest>, JsonRejection>,
) -> Result<Response, ApiErrorResponse> {
    let origin = extract_single_header(&headers, &header::ORIGIN).map_err(|()| {
        ApiErrorResponse::new(
            StatusCode::FORBIDDEN,
            ApiErrorDto::forbidden("invalid Origin header"),
        )
    })?;
    if origin != Some(ctx.same_origin.as_str()) {
        return Err(ApiErrorResponse::new(
            StatusCode::FORBIDDEN,
            ApiErrorDto::forbidden("Origin header must match localhost origin"),
        ));
    }

    let Json(req) = payload.map_err(|rej| ApiErrorResponse::from_json_rejection(&rej))?;

    if !ctx.auth.exchange_bootstrap_token(&req.token) {
        return Err(ApiErrorResponse::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorDto::unauthorized("invalid or expired bootstrap token"),
        ));
    }

    let set_cookie = SessionAuth::build_set_cookie_header(ctx.port, ctx.auth.session_token());
    let cookie_header = HeaderValue::from_str(&set_cookie).map_err(|_| {
        ApiErrorResponse::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ApiErrorDto::internal("failed to construct session cookie"),
        )
    })?;

    let body = SessionBootstrapResponse {
        authenticated: true,
        transport: ctx.state.transport,
    };
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, cookie_header);
    Ok(resp)
}

#[allow(clippy::unused_async)]
async fn internal_focus(
    State(ctx): State<ServerContext>,
    payload: Result<Json<FocusRequest>, JsonRejection>,
) -> Result<StatusCode, ApiErrorResponse> {
    let Json(req) = payload.map_err(|rej| ApiErrorResponse::from_json_rejection(&rej))?;

    match ctx
        .state
        .focus_gate
        .verify_and_try_trigger(&req.focus_token)
    {
        FocusGateOutcome::InvalidToken => Err(ApiErrorResponse::new(
            StatusCode::UNAUTHORIZED,
            ApiErrorDto::unauthorized("invalid focus token"),
        )),
        FocusGateOutcome::Debounced => Ok(StatusCode::ACCEPTED),
        FocusGateOutcome::Triggered => {
            if let Some(cb) = &ctx.on_focus {
                cb();
            }
            Ok(StatusCode::OK)
        }
    }
}

#[allow(clippy::unused_async)]
async fn system_status(State(ctx): State<ServerContext>) -> Json<SystemStatusDto> {
    Json(ctx.state.system_status())
}

async fn get_desktop_prefs(
    State(ctx): State<ServerContext>,
) -> Result<Json<DesktopPrefsDto>, ApiErrorResponse> {
    let state = Arc::clone(&ctx.state);
    let prefs = tokio::task::spawn_blocking(move || state.prefs.load_or_default())
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("load prefs task failed")))??;
    Ok(Json(prefs))
}

async fn put_desktop_prefs(
    State(ctx): State<ServerContext>,
    payload: Result<Json<UpdateDesktopPrefsRequest>, JsonRejection>,
) -> Result<Json<DesktopPrefsDto>, ApiErrorResponse> {
    let Json(req) = payload.map_err(|rej| ApiErrorResponse::from_json_rejection(&rej))?;
    let state = Arc::clone(&ctx.state);
    let saved = tokio::task::spawn_blocking(move || state.prefs.save(&req))
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("save prefs task failed")))??;
    Ok(Json(saved))
}

async fn auth_unlock(
    State(ctx): State<ServerContext>,
    payload: Result<Json<UnlockRequest>, JsonRejection>,
) -> Result<Json<UnlockResponseDto>, ApiErrorResponse> {
    let Json(req) = payload.map_err(|rej| ApiErrorResponse::from_json_rejection(&rej))?;
    let key_status = ctx.state.unlock(req.passphrase).await?;
    Ok(Json(UnlockResponseDto { key_status }))
}

#[allow(clippy::unused_async)]
async fn auth_lock(
    State(ctx): State<ServerContext>,
) -> Result<Json<LockResponseDto>, ApiErrorResponse> {
    let key_status = ctx.state.lock()?;
    Ok(Json(LockResponseDto { key_status }))
}

#[allow(clippy::unused_async)]
async fn list_packs(
    State(ctx): State<ServerContext>,
    query: Result<Query<LocaleQuery>, QueryRejection>,
) -> Result<Json<PacksListResponseDto>, ApiErrorResponse> {
    let Query(query) =
        query.map_err(|_| ApiErrorResponse::bad_request("invalid query parameters"))?;
    let items = crate::packs::list_workspace_packs(&ctx.state.workspace, query.locale.as_deref());
    Ok(Json(PacksListResponseDto { items }))
}

#[allow(clippy::needless_pass_by_value)]
async fn import_pack(
    State(ctx): State<ServerContext>,
    headers: HeaderMap,
    query: Result<Query<LocaleQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<PackImportResponseDto>, ApiErrorResponse> {
    let Query(query) =
        query.map_err(|_| ApiErrorResponse::bad_request("invalid query parameters"))?;

    let trust_pubkey = extract_single_header(&headers, &HEADER_TRUST_PUBKEY)
        .map_err(|()| ApiErrorResponse::bad_request("invalid X-ADS-Trust-Pubkey header"))?
        .map(ToOwned::to_owned);

    let bytes = body.map_err(|rej| ApiErrorResponse::from_bytes_rejection(&rej))?;

    let imported = crate::packs::import_pack(
        Arc::clone(&ctx.state.workspace),
        Arc::clone(&ctx.state.packs_lock),
        bytes.to_vec(),
        trust_pubkey,
        query.locale,
    )
    .await?;

    let packs_count = u32::try_from(ctx.state.workspace.packs().len()).unwrap_or(u32::MAX);
    ctx.state
        .events
        .publish(SseEventDto::PacksChanged { packs_count });

    Ok(Json(imported))
}

async fn delete_pack(
    State(ctx): State<ServerContext>,
    file_name: Result<Path<String>, PathRejection>,
) -> Result<Json<PackDeleteResponseDto>, ApiErrorResponse> {
    let Path(file_name) =
        file_name.map_err(|_| ApiErrorResponse::bad_request("invalid pack file name"))?;

    let deleted = crate::packs::delete_pack(
        Arc::clone(&ctx.state.workspace),
        Arc::clone(&ctx.state.packs_lock),
        file_name,
    )
    .await?;

    let packs_count = u32::try_from(ctx.state.workspace.packs().len()).unwrap_or(u32::MAX);
    ctx.state
        .events
        .publish(SseEventDto::PacksChanged { packs_count });

    Ok(Json(deleted))
}

async fn fs_list(
    query: Result<Query<FsListQuery>, QueryRejection>,
) -> Result<Json<FsListResponseDto>, ApiErrorResponse> {
    let Query(query) =
        query.map_err(|_| ApiErrorResponse::bad_request("invalid query parameters"))?;
    let listing = crate::fs_browser::list_directory(query.path, query.show_hidden).await?;
    Ok(Json(listing))
}

async fn list_scans(
    State(ctx): State<ServerContext>,
) -> Result<Json<ScansListResponseDto>, ApiErrorResponse> {
    let items = ctx
        .state
        .scans
        .list_scans(Arc::clone(&ctx.state.workspace))
        .await?;
    Ok(Json(ScansListResponseDto { items }))
}

async fn start_scan(
    State(ctx): State<ServerContext>,
    payload: Result<Json<StartScanRequestDto>, JsonRejection>,
) -> Result<Json<StartScanResponseDto>, ApiErrorResponse> {
    let Json(req) = payload.map_err(|rej| ApiErrorResponse::from_json_rejection(&rej))?;
    let started = ctx
        .state
        .scans
        .start_local_scan(Arc::clone(&ctx.state.workspace), req)
        .await?;
    Ok(Json(started))
}

async fn get_scan(
    State(ctx): State<ServerContext>,
    ulid: Result<Path<String>, PathRejection>,
) -> Result<Json<ScanOverviewDto>, ApiErrorResponse> {
    let Path(ulid) = ulid.map_err(|_| ApiErrorResponse::bad_request("invalid scan ULID"))?;
    let overview = ctx
        .state
        .scans
        .get_scan_overview(Arc::clone(&ctx.state.workspace), ulid)
        .await?;
    Ok(Json(overview))
}

#[allow(clippy::unused_async)]
async fn pause_scan(
    State(ctx): State<ServerContext>,
    ulid: Result<Path<String>, PathRejection>,
) -> Result<Json<ScanActionResponseDto>, ApiErrorResponse> {
    let Path(ulid) = ulid.map_err(|_| ApiErrorResponse::bad_request("invalid scan ULID"))?;
    let res = ctx.state.scans.pause_scan(&ulid)?;
    Ok(Json(res))
}

async fn resume_scan(
    State(ctx): State<ServerContext>,
    ulid: Result<Path<String>, PathRejection>,
) -> Result<Json<ScanActionResponseDto>, ApiErrorResponse> {
    let Path(ulid) = ulid.map_err(|_| ApiErrorResponse::bad_request("invalid scan ULID"))?;
    let res = ctx
        .state
        .scans
        .resume_scan(Arc::clone(&ctx.state.workspace), ulid)
        .await?;
    Ok(Json(res))
}

#[allow(clippy::unused_async)]
async fn cancel_scan(
    State(ctx): State<ServerContext>,
    ulid: Result<Path<String>, PathRejection>,
) -> Result<Json<ScanActionResponseDto>, ApiErrorResponse> {
    let Path(ulid) = ulid.map_err(|_| ApiErrorResponse::bad_request("invalid scan ULID"))?;
    let res = ctx.state.scans.cancel_scan(&ulid)?;
    Ok(Json(res))
}

async fn delete_scan(
    State(ctx): State<ServerContext>,
    ulid: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiErrorResponse> {
    let Path(ulid) = ulid.map_err(|_| ApiErrorResponse::bad_request("invalid scan ULID"))?;
    ctx.state
        .scans
        .delete_scan(Arc::clone(&ctx.state.workspace), ulid)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[allow(clippy::unused_async)]
async fn sse_events(State(ctx): State<ServerContext>) -> Sse<SseEventStream> {
    let rx = ctx.state.events.subscribe();
    let shutdown_rx = ctx.shutdown_tx.subscribe();
    Sse::new(SseEventStream::new(rx, shutdown_rx, ctx.heartbeat_interval))
}

#[allow(clippy::unused_async)]
async fn api_not_found() -> ApiErrorResponse {
    ApiErrorResponse::new(
        StatusCode::NOT_FOUND,
        ApiErrorDto::not_found("endpoint not found"),
    )
}

struct SseEventStream {
    rx: BroadcastStream<SseEventDto>,
    shutdown: WatchStream<bool>,
    heartbeat: Interval,
}

impl SseEventStream {
    fn new(
        rx: tokio::sync::broadcast::Receiver<SseEventDto>,
        shutdown_rx: watch::Receiver<bool>,
        heartbeat_interval: Duration,
    ) -> Self {
        let period = heartbeat_interval.max(Duration::from_millis(1));
        let start = tokio::time::Instant::now() + period;
        let mut heartbeat = tokio::time::interval_at(start, period);
        heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            rx: BroadcastStream::new(rx),
            shutdown: WatchStream::new(shutdown_rx),
            heartbeat,
        }
    }
}

impl Stream for SseEventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match Pin::new(&mut self.shutdown).poll_next(cx) {
                Poll::Ready(Some(true)) => return Poll::Ready(None),
                Poll::Ready(Some(false)) => {}
                Poll::Ready(None) | Poll::Pending => break,
            }
        }

        loop {
            match Pin::new(&mut self.rx).poll_next(cx) {
                Poll::Ready(Some(Ok(event))) => {
                    if let Ok(json) = serde_json::to_string(&event) {
                        return Poll::Ready(Some(Ok(Event::default().data(json))));
                    }
                }
                Poll::Ready(Some(Err(BroadcastStreamRecvError::Lagged(_)))) => {
                    // Skip lagged gap and keep streaming.
                }
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => break,
            }
        }

        match self.heartbeat.poll_tick(cx) {
            Poll::Ready(_) => {
                let heartbeat = SseEventDto::Heartbeat {
                    server_time_ms: now_unix_ms(),
                };
                if let Ok(json) = serde_json::to_string(&heartbeat) {
                    Poll::Ready(Some(Ok(Event::default().data(json))))
                } else {
                    Poll::Pending
                }
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

fn now_unix_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}
