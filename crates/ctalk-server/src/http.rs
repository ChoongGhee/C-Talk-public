use crate::{
    admin, attachments, auth, directory, history, history_archive, messaging, rooms, search, socket,
    synchronization,
};
use axum::{
    extract::{rejection::JsonRejection, DefaultBodyLimit, MatchedPath, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use ctalk_protocol::{
    Discovery, ErrorBody, ErrorCode, InitialPasswordChange, Lease, LoginRequest, LoginResponse,
    DIRECTORY_PATH, DIRECT_ROOM_PATH, DISCOVERY_PATH, INITIAL_PASSWORD_PATH, LOGIN_PATH,
    PROFILE_AVATAR_PATH, RENEW_PATH, REQUEST_ID_HEADER, ROOMS_PATH, SESSION_PATH, SYNC_PATH,
    VERSION, WS_PATH,
};
use ctalk_protocol::{HISTORY_CHECK_PATH, HISTORY_FILE_LIMIT, HISTORY_IMPORT_PATH};
use serde::Serialize;
use std::time::Instant;
use tracing::Instrument;
use uuid::{Uuid, Variant, Version};

#[derive(Clone, Copy)]
pub(crate) struct RequestId(pub Uuid);

#[derive(Debug)]
pub struct ApiError(pub ErrorCode);

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl std::error::Error for ApiError {}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        log_database_error(&error);
        Self(ErrorCode::Unavailable)
    }
}

pub fn log_database_error(error: &sqlx::Error) {
    let sqlstate = error.as_database_error().and_then(|error| error.code());
    tracing::error!(
        sqlstate = sqlstate.as_deref(),
        "PostgreSQL operation failed"
    );
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0 {
            ErrorCode::AuthRequired
            | ErrorCode::AuthFailed
            | ErrorCode::SessionExpired
            | ErrorCode::SessionRevoked => StatusCode::UNAUTHORIZED,
            ErrorCode::SessionActive | ErrorCode::PasswordChangeRequired => StatusCode::CONFLICT,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::NotFound | ErrorCode::RoomNotFound | ErrorCode::MessageNotFound => {
                StatusCode::NOT_FOUND
            }
            ErrorCode::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_REQUEST,
        };
        let mut response = (status, Json(error_body(self.0))).into_response();
        response.extensions_mut().insert(self.0);
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

pub fn error_body(code: ErrorCode) -> ErrorBody {
    let message = match code {
        ErrorCode::AuthRequired => "Bearer session required",
        ErrorCode::AuthFailed => "Login failed",
        ErrorCode::PasswordChangeRequired => "Change the temporary password",
        ErrorCode::InvalidPassword => "The new password must meet the password policy",
        ErrorCode::SessionExpired => "Session expired",
        ErrorCode::SessionRevoked => "Session revoked",
        ErrorCode::SessionActive => "An active session exists",
        ErrorCode::Forbidden => "Permission denied",
        ErrorCode::NotFound => "Route not found",
        ErrorCode::RoomNotFound => "Room not found",
        ErrorCode::MessageNotFound => "Message not found",
        ErrorCode::PayloadTooLarge => "Request body is too large",
        ErrorCode::UnsupportedMediaType => "Expected application/json",
        ErrorCode::UnsupportedVersion => "Unsupported protocol version",
        ErrorCode::UnsupportedCommand => "Unsupported command",
        ErrorCode::CommandIdConflict => "Command ID is already in use",
        ErrorCode::MessageIdConflict => "Message ID is already in use",
        ErrorCode::RoomArchived => "Room is archived",
        ErrorCode::PollClosed => "Poll is closed",
        ErrorCode::Unavailable => "Service temporarily unavailable",
        _ => "Invalid request",
    };
    ErrorBody {
        code,
        message: message.into(),
        retryable: code == ErrorCode::Unavailable,
    }
}

pub fn router(state: auth::State) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(ready))
        .route(
            DISCOVERY_PATH,
            get(|| async {
                Json(Discovery {
                    versions: vec![VERSION],
                })
            }),
        )
        .route(LOGIN_PATH, post(login))
        .route(
            INITIAL_PASSWORD_PATH,
            post(change_initial_password).put(change_password),
        )
        .route(RENEW_PATH, post(renew))
        .route(SESSION_PATH, delete(logout))
        .route(WS_PATH, get(socket::upgrade))
        .route(ROOMS_PATH, get(rooms::inventory))
        .route(DIRECT_ROOM_PATH, get(rooms::direct))
        .route(DIRECTORY_PATH, get(directory::snapshot))
        .route(PROFILE_AVATAR_PATH, put(directory::set_avatar))
        .merge(crate::profile_images::router())
        .merge(attachments::emoji::router(ctalk_protocol::CustomContentKind::Emoji))
        .merge(attachments::emoji::router(ctalk_protocol::CustomContentKind::Gif))
        .route("/api/v1/directory/members", get(directory::members))
        .route(
            "/api/v1/directory/members/{user_id}",
            get(directory::member),
        )
        .route("/api/v1/users", get(rooms::directory))
        .route("/api/v1/rooms/{room_id}/members", get(rooms::members))
        .route("/api/v1/commands/{command_id}", get(messaging::lookup))
        .route(SYNC_PATH, post(synchronization::batch))
        .route(
            "/api/v1/rooms/{room_id}/snapshot",
            get(synchronization::snapshot),
        )
        .route("/api/v1/rooms/{room_id}/threads/announcement/{id}", get(crate::threads::page))
        .route("/api/v1/rooms/{room_id}/announcements", get(crate::announcements::history))
        .route("/api/v1/rooms/{room_id}/messages", get(history::page))
        .route(
            "/api/v1/rooms/{room_id}/messages/{message_id}/context",
            get(history::context),
        )
        .route("/api/v1/rooms/{room_id}/messages/search", get(search::find))
        .route("/api/v1/rooms/{room_id}/messages/{message_id}/poll/vote", get(history::own_poll_vote))
        .route("/api/v1/rooms/{room_id}/messages/{message_id}/poll/votes", get(history::own_poll_votes))
        .route(
            "/api/v1/rooms/{room_id}/attachments/{attachment_id}",
            put(attachments::upload).get(attachments::download).delete(attachments::discard),
        )
        .route(
            "/api/v1/rooms/{room_id}/history/export",
            get(history_archive::export),
        )
        .route(HISTORY_CHECK_PATH, post(history_archive::check))
        .route(
            HISTORY_IMPORT_PATH,
            post(history_archive::import).layer(DefaultBodyLimit::max(HISTORY_FILE_LIMIT)),
        )
        .nest("/api/v1/admin", admin::routes())
        .fallback(|| async { ApiError(ErrorCode::NotFound) })
        .method_not_allowed_fallback(|| async {
            (
                StatusCode::METHOD_NOT_ALLOWED,
                ApiError(ErrorCode::InvalidRequest),
            )
        })
        .layer(DefaultBodyLimit::max(8 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            record_request,
        ))
        .with_state(state)
}

fn request_id(headers: &HeaderMap) -> Uuid {
    let mut ids = headers.get_all(REQUEST_ID_HEADER).iter();
    let candidate = ids.next().and_then(|value| value.to_str().ok());
    if let Some(candidate) = candidate.filter(|value| value.len() == 36 && ids.next().is_none()) {
        if let Ok(id) = Uuid::parse_str(candidate) {
            if id.get_variant() == Variant::RFC4122 && id.get_version() == Some(Version::Random) {
                return id;
            }
        }
    }
    Uuid::new_v4()
}

async fn record_request(
    State(state): State<auth::State>,
    mut request: Request,
    next: Next,
) -> Response {
    let route = request.extensions().get::<MatchedPath>().cloned();
    let method = match *request.method() {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PATCH => "PATCH",
        Method::PUT => "PUT",
        Method::DELETE => "DELETE",
        Method::HEAD => "HEAD",
        _ => "OTHER",
    };
    let request_id = request_id(request.headers());
    request.extensions_mut().insert(RequestId(request_id));
    let connection_id = request
        .extensions()
        .get::<crate::diagnostics::ConnectionId>()
        .map(|id| id.0);
    let is_probe = request
        .headers()
        .get(ctalk_protocol::DIAGNOSTIC_HEADER)
        .is_some_and(|value| value == "network");
    let route = route.as_ref().map_or("<unmatched>", MatchedPath::as_str);
    let important = is_probe || matches!(route, DISCOVERY_PATH | LOGIN_PATH | RENEW_PATH);
    let kind = if is_probe { "diagnostic" } else { "service" };
    let start = Instant::now();
    let run_id = crate::diagnostics::run_id();
    if important {
        tracing::info!(event = "http_request_received", %run_id, %request_id, connection_id = connection_id.map(tracing::field::display), method, route, kind, "HTTP request received");
    } else {
        tracing::debug!(event = "http_request_received", %run_id, %request_id, connection_id = connection_id.map(tracing::field::display), method, route, kind, "HTTP request received");
    }
    let mut pending = PendingRequest {
        request_id,
        connection_id,
        method,
        route,
        start,
        kind,
        completed: false,
    };
    let mut response = next
        .run(request)
        .instrument(tracing::info_span!("http_request", %request_id))
        .await;
    pending.completed = true;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let mut header = Uuid::encode_buffer();
    let request_id_value = HeaderValue::from_str(request_id.hyphenated().encode_lower(&mut header))
        .expect("UUID is a valid HTTP header value");
    response
        .headers_mut()
        .insert(REQUEST_ID_HEADER, request_id_value);
    if response.status().is_server_error() {
        state
            .monitor
            .record_error(method, route, response.status().as_u16());
    }
    let status = response.status();
    let error_code = response.extensions().get::<ErrorCode>();
    tracing::info!(
        event = if status.is_client_error() || status.is_server_error() { "http_request_failed" } else { "http_request_completed" },
        %run_id, %request_id, connection_id = connection_id.map(tracing::field::display), %method, route, kind,
        error_code = error_code.map(tracing::field::debug),
        status = status.as_u16(), elapsed_ms = start.elapsed().as_millis() as u64,
        "HTTP request",
    );
    let transition = match (route, method, status.is_success(), error_code) {
        (LOGIN_PATH | ctalk_protocol::INITIAL_PASSWORD_PATH, "POST", true, _) => {
            Some("session_created")
        }
        (RENEW_PATH, "POST", true, _) => Some("session_renewed"),
        (SESSION_PATH, "DELETE", true, _) => Some("session_revoked"),
        (_, _, _, Some(ErrorCode::SessionExpired)) if important => Some("session_expired"),
        (_, _, _, Some(ErrorCode::SessionRevoked)) if important => Some("session_revoked"),
        _ => None,
    };
    if let Some(event) = transition {
        tracing::info!(event, %run_id, %request_id, connection_id = connection_id.map(tracing::field::display), route, "Session state observed");
    }
    response
}

struct PendingRequest<'a> {
    request_id: Uuid,
    connection_id: Option<Uuid>,
    method: &'static str,
    route: &'a str,
    start: Instant,
    kind: &'static str,
    completed: bool,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        if !self.completed {
            tracing::warn!(event = "http_request_cancelled", run_id = %crate::diagnostics::run_id(),
                request_id = %self.request_id, connection_id = self.connection_id.map(tracing::field::display),
                method = self.method, route = self.route, kind = self.kind,
                elapsed_ms = self.start.elapsed().as_millis() as u64, "HTTP handler cancelled");
        }
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health { status: "ok" })
}

async fn ready(State(state): State<auth::State>) -> Result<Json<Health>, ApiError> {
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        sqlx::query("SELECT 1").execute(&state.pool),
    )
    .await
    .map_err(|_| ApiError(ErrorCode::Unavailable))??;
    Ok(health().await)
}

async fn login(
    State(state): State<auth::State>,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Json<LoginResponse>, ApiError> {
    auth::login(&state, json_input(body)?).await.map(Json)
}

async fn change_initial_password(
    State(state): State<auth::State>,
    body: Result<Json<InitialPasswordChange>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    auth::change_initial_password(&state, json_input(body)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn change_password(
    State(state): State<auth::State>,
    headers: HeaderMap,
    body: Result<Json<ctalk_protocol::PasswordChange>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let digest = bearer(&headers)?;
    auth::change_password(&state, &digest, json_input(body)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub fn json_input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(input)| input).map_err(|error| {
        ApiError(match error.status() {
            StatusCode::PAYLOAD_TOO_LARGE => ErrorCode::PayloadTooLarge,
            StatusCode::UNSUPPORTED_MEDIA_TYPE => ErrorCode::UnsupportedMediaType,
            _ => ErrorCode::InvalidRequest,
        })
    })
}

pub fn bearer(headers: &HeaderMap) -> Result<Vec<u8>, ApiError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (scheme, token) = values
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .ok_or(ApiError(ErrorCode::AuthRequired))?;
    if values.next().is_some()
        || !scheme.eq_ignore_ascii_case("Bearer")
        || token.len() != 43
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ApiError(ErrorCode::AuthRequired));
    }
    Ok(auth::digest(token))
}

async fn renew(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Json<Lease>, ApiError> {
    auth::renew(&state, &bearer(&headers)?).await.map(Json)
}

async fn logout(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    auth::logout(&state, &bearer(&headers)?).await?;
    Ok(StatusCode::NO_CONTENT)
}
