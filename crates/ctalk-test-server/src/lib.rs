//! Loopback-only contract server for STEP 03. All accounts and rooms are synthetic.
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use axum_server::{tls_rustls::RustlsConfig, Handle};
use ctalk_protocol::{
    Discovery, ErrorBody, ErrorCode, Lease, LoginRequest, LoginResponse, PasswordChange, Role,
    ServerFrame, UserView, CONNECTION_REPLACED, DIRECTORY_PATH, DISCOVERY_PATH, FRAME_LIMIT,
    INITIAL_PASSWORD_PATH, LOGIN_PATH, PROFILE_AVATAR_PATH, RENEW_PATH, RESYNC_REQUIRED,
    ROOMS_PATH, SESSION_ENDED, SESSION_PATH, SUBPROTOCOL, SYNC_PATH, VERSION, WS_PATH,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    error::Error,
    net::{SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    time::Duration,
};
use time::{macros::format_description, OffsetDateTime};
use tokio::{
    sync::{broadcast, watch},
    task::JoinHandle,
    time::{interval, timeout, Instant},
};
use uuid::Uuid;

mod admin;
mod fixture_sync;
mod messaging;
#[cfg(test)]
mod tests;

type TokenKey = [u8; 32];

#[derive(Clone, Copy)]
pub enum DuplicateLogin {
    Reject,
    Replace,
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub duplicate_login: DuplicateLogin,
    pub idle_lease: time::Duration,
    pub absolute_lease: time::Duration,
    pub ping_interval: Duration,
    pub pong_timeout: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            duplicate_login: DuplicateLogin::Reject,
            idle_lease: time::Duration::minutes(5),
            absolute_lease: time::Duration::hours(1),
            ping_interval: Duration::from_secs(20),
            pong_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Clone)]
struct AppState {
    settings: Settings,
    records: Arc<Mutex<HashMap<TokenKey, Session>>>,
    #[cfg(test)]
    lose_renewal_response: Arc<std::sync::atomic::AtomicBool>,
    fixture: fixture_sync::Fixture,
    admin: admin::AdminFixture,
}

struct Session {
    id: Uuid,
    user: UserView,
    expires: OffsetDateTime,
    absolute: OffsetDateTime,
    revoked: bool,
    connection: Option<Connection>,
}

struct Connection {
    id: Uuid,
    stop: watch::Sender<Option<Shutdown>>,
}

#[derive(Clone, Copy)]
enum Shutdown {
    SessionEnded(ErrorCode),
    Replaced,
    Resync,
    #[cfg(test)]
    Interrupt,
}

impl Session {
    fn validate(&self) -> Result<(), ApiError> {
        if self.revoked {
            Err(ApiError(ErrorCode::SessionRevoked))
        } else if self.expires <= OffsetDateTime::now_utc() {
            Err(ApiError(ErrorCode::SessionExpired))
        } else {
            Ok(())
        }
    }

    fn revoke(&mut self) {
        self.revoked = true;
        if let Some(connection) = self.connection.take() {
            connection
                .stop
                .send_replace(Some(Shutdown::SessionEnded(ErrorCode::SessionRevoked)));
        }
    }
}

#[derive(Debug)]
struct ApiError(ErrorCode);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self.0 {
            ErrorCode::AuthRequired => (StatusCode::UNAUTHORIZED, "Bearer session required"),
            ErrorCode::AuthFailed => (StatusCode::UNAUTHORIZED, "Login failed"),
            ErrorCode::SessionExpired => (StatusCode::UNAUTHORIZED, "Session expired"),
            ErrorCode::SessionRevoked => (StatusCode::UNAUTHORIZED, "Session revoked"),
            ErrorCode::SessionActive => (StatusCode::CONFLICT, "An active session exists"),
            ErrorCode::UnsupportedVersion => {
                (StatusCode::BAD_REQUEST, "Unsupported protocol version")
            }
            ErrorCode::Forbidden => (StatusCode::FORBIDDEN, "Permission denied"),
            ErrorCode::RoomNotFound => (StatusCode::NOT_FOUND, "Room not found"),
            _ => (StatusCode::BAD_REQUEST, "Invalid request"),
        };
        let mut response = (
            status,
            Json(ErrorBody {
                code: self.0,
                message: message.into(),
                retryable: false,
            }),
        )
            .into_response();
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

pub struct TestServer {
    addr: SocketAddr,
    pem: String,
    handle: Handle<SocketAddr>,
    serving: JoinHandle<std::io::Result<()>>,
    #[cfg(test)]
    state: AppState,
}

impl TestServer {
    pub async fn start(addr: SocketAddr, settings: Settings) -> Result<Self, Box<dyn Error>> {
        if addr.ip() != std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST) {
            return Err("test server requires 127.0.0.1".into());
        }
        if settings.idle_lease < time::Duration::milliseconds(100)
            || settings.absolute_lease < settings.idle_lease
            || settings.ping_interval.is_zero()
            || settings.pong_timeout.is_zero()
        {
            return Err("invalid test timing".into());
        }
        let _ = rustls::crypto::ring::default_provider().install_default();
        let identity = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])?;
        let pem = identity.cert.pem();
        let tls = RustlsConfig::from_pem(
            pem.as_bytes().to_vec(),
            identity.signing_key.serialize_pem().into_bytes(),
        )
        .await?;
        let listener = TcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        let state = AppState {
            settings,
            records: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(test)]
            lose_renewal_response: Arc::default(),
            fixture: fixture_sync::Fixture::new(),
            admin: admin::AdminFixture::new(),
        };
        let app = Router::new()
            .route(
                DISCOVERY_PATH,
                get(|| async {
                    Json(Discovery {
                        versions: vec![VERSION],
                    })
                }),
            )
            .route(LOGIN_PATH, post(login))
            .route(INITIAL_PASSWORD_PATH, put(change_password))
            .route(RENEW_PATH, post(renew))
            .route(SESSION_PATH, delete(logout))
            .route(ROOMS_PATH, get(fixture_sync::inventory))
            .route(SYNC_PATH, post(fixture_sync::sync))
            .route("/api/v1/users", get(messaging::directory))
            .route(DIRECTORY_PATH, get(messaging::directory_snapshot))
            .route(PROFILE_AVATAR_PATH, put(messaging::set_avatar))
            .route("/api/v1/commands/{commandId}", get(messaging::lookup))
            .route("/api/v1/rooms/{roomId}/members", get(messaging::members))
            .route("/api/v1/rooms/{roomId}/messages/{messageId}/poll/vote", get(fixture_sync::own_poll_vote))
            .route("/api/v1/rooms/{roomId}/messages/{messageId}/poll/votes", get(fixture_sync::own_poll_votes))
            .route(
                "/api/v1/rooms/{roomId}/messages/search",
                get(messaging::search),
            )
            .route(
                "/api/v1/rooms/{roomId}/messages/{messageId}/context",
                get(messaging::context),
            )
            .route(
                "/api/v1/rooms/{roomId}/snapshot",
                get(fixture_sync::snapshot),
            )
            .route(
                "/api/v1/rooms/{roomId}/messages",
                get(fixture_sync::history),
            )
            .route(WS_PATH, get(upgrade))
            .merge(admin::routes())
            .layer(DefaultBodyLimit::max(16 * 1024))
            .with_state(state.clone());
        let handle = Handle::new();
        let server = axum_server::from_tcp_rustls(listener, tls)?.handle(handle.clone());
        let serving = tokio::spawn(server.serve(app.into_make_service()));
        Ok(Self {
            addr,
            pem,
            handle,
            serving,
            #[cfg(test)]
            state,
        })
    }

    pub fn url(&self) -> String {
        format!("https://{}", self.addr)
    }

    pub fn certificate(&self) -> &str {
        &self.pem
    }

    pub async fn shutdown(self) -> std::io::Result<()> {
        self.handle.shutdown();
        self.serving.await.map_err(std::io::Error::other)?
    }
}

fn token_digest(token: &str) -> TokenKey {
    Sha256::digest(token.as_bytes()).into()
}

fn bearer(headers: &HeaderMap) -> Result<TokenKey, ApiError> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, token)| scheme.eq_ignore_ascii_case("bearer") && !token.is_empty())
        .ok_or(ApiError(ErrorCode::AuthRequired))?;
    Ok(token_digest(value.1))
}

fn timestamp(value: OffsetDateTime) -> String {
    value
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .expect("format UTC test lease")
}

fn account(login: &str, password: &str) -> Option<UserView> {
    // Fixed and public test credentials. The listener cannot bind to an external interface.
    if password != "ctalk-test" {
        return None;
    }
    let (key, name) = match login {
        "alice" => (1, "테스트 앨리스"),
        "bob" => (2, "테스트 밥"),
        "charlie" => (3, "테스트 찰리"),
        "admin" => (4, "테스트 관리자"),
        _ => return None,
    };
    Some(UserView {
        user_id: synthetic_id(key),
        display_name: name.into(),
        role: if matches!(key, 1 | 4) {
            Role::Admin
        } else {
            Role::User
        },
    })
}

fn synthetic_id(key: u128) -> Uuid {
    Uuid::from_u128(0x00000000_0000_4000_8000_000000000000 | key)
}

async fn login(
    State(state): State<AppState>,
    input: Result<Json<LoginRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<LoginResponse>, ApiError> {
    let Json(input) = input.map_err(|_| ApiError(ErrorCode::InvalidRequest))?;
    if input.client_instance_id.get_version_num() != 4 {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let mut records = state.records.lock().unwrap();
    let account = account(&input.login, "ctalk-test").ok_or(ApiError(ErrorCode::AuthFailed))?;
    let directory = state.admin.data.lock().unwrap();
    let expected = directory
        .passwords
        .get(&account.user_id)
        .copied()
        .unwrap_or_else(|| token_digest("ctalk-test"));
    if token_digest(&input.password) != expected {
        return Err(ApiError(ErrorCode::AuthFailed));
    }
    let user = directory
        .users
        .iter()
        .find(|user| user.user.user_id == account.user_id && !user.disabled)
        .map(|user| user.user.clone())
        .ok_or(ApiError(ErrorCode::AuthFailed))?;
    for old in records
        .values_mut()
        .filter(|old| old.user.user_id == user.user_id && old.validate().is_ok())
    {
        match state.settings.duplicate_login {
            DuplicateLogin::Reject => return Err(ApiError(ErrorCode::SessionActive)),
            DuplicateLogin::Replace => old.revoke(),
        }
    }
    let now = OffsetDateTime::now_utc();
    let session = Session {
        id: Uuid::new_v4(),
        user,
        expires: now + state.settings.idle_lease,
        absolute: now + state.settings.absolute_lease,
        revoked: false,
        connection: None,
    };
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let reply = LoginResponse {
        session_id: session.id,
        session_token: token.clone(),
        expires_at: timestamp(session.expires),
        absolute_expires_at: timestamp(session.absolute),
        user: session.user.clone(),
    };
    records.insert(token_digest(&token), session);
    Ok(Json(reply))
}

async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<PasswordChange>,
) -> Result<StatusCode, ApiError> {
    let token = bearer(&headers)?;
    let mut records = state.records.lock().unwrap();
    let user = authorized(&mut records, token)?.user.user_id;
    if input.new_password.trim().is_empty()
        || input.new_password.len() > 1024
        || input.current_password == input.new_password
    {
        return Err(ApiError(ErrorCode::InvalidPassword));
    }
    let mut directory = state.admin.data.lock().unwrap();
    let expected = directory
        .passwords
        .get(&user)
        .copied()
        .unwrap_or_else(|| token_digest("ctalk-test"));
    if token_digest(&input.current_password) != expected {
        return Err(ApiError(ErrorCode::AuthFailed));
    }
    directory
        .passwords
        .insert(user, token_digest(&input.new_password));
    Ok(StatusCode::NO_CONTENT)
}

fn authorized(
    records: &mut HashMap<TokenKey, Session>,
    token: TokenKey,
) -> Result<&mut Session, ApiError> {
    let session = records
        .get_mut(&token)
        .ok_or(ApiError(ErrorCode::AuthRequired))?;
    session.validate()?;
    Ok(session)
}

async fn renew(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Lease>, ApiError> {
    let token = bearer(&headers)?;
    let mut records = state.records.lock().unwrap();
    let session = authorized(&mut records, token)?;
    session.expires = (OffsetDateTime::now_utc() + state.settings.idle_lease).min(session.absolute);
    #[cfg(test)]
    if state
        .lose_renewal_response
        .swap(false, std::sync::atomic::Ordering::AcqRel)
    {
        return Err(ApiError(ErrorCode::Unavailable));
    }
    Ok(Json(Lease {
        expires_at: timestamp(session.expires),
        absolute_expires_at: timestamp(session.absolute),
    }))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let token = bearer(&headers)?;
    authorized(&mut state.records.lock().unwrap(), token)?.revoke();
    Ok(StatusCode::NO_CONTENT)
}

async fn upgrade(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let token = bearer(&headers)?;
    authorized(&mut state.records.lock().unwrap(), token)?;
    let ws = ws.protocols([SUBPROTOCOL]);
    if ws.selected_protocol().is_none() {
        return Err(ApiError(ErrorCode::UnsupportedVersion));
    }
    Ok(ws
        .max_frame_size(FRAME_LIMIT)
        .max_message_size(FRAME_LIMIT)
        .on_upgrade(move |socket| run_socket(state, token, socket)))
}

async fn send(socket: &mut WebSocket, frame: ServerFrame) -> bool {
    let json = serde_json::to_string(&frame).expect("serializable v1 frame");
    matches!(
        timeout(
            Duration::from_secs(2),
            socket.send(Message::Text(json.into()))
        )
        .await,
        Ok(Ok(()))
    )
}

async fn run_socket(state: AppState, token: TokenKey, mut socket: WebSocket) {
    let connection_id = Uuid::new_v4();
    let registered = {
        let mut records = state.records.lock().unwrap();
        let live = state.fixture.push.subscribe();
        let registered = authorized(&mut records, token).map(|session| {
            let (stop, shutdown) = watch::channel(None);
            if let Some(old) = session.connection.replace(Connection {
                id: connection_id,
                stop,
            }) {
                old.stop.send_replace(Some(Shutdown::Replaced));
            }
            (session.id, session.user.user_id, shutdown)
        });
        registered.map(|(session_id, user_id, shutdown)| {
            let online = records
                .values()
                .filter(|session| session.connection.is_some() && session.validate().is_ok())
                .map(|session| session.user.user_id)
                .collect();
            let _ = state.fixture.push.send(fixture_sync::Live::Presence {
                user_id,
                online: true,
            });
            (session_id, user_id, shutdown, live, online)
        })
    };
    let Ok((session_id, user_id, shutdown, live, online_user_ids)) = registered else {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: SESSION_ENDED,
                reason: "SESSION_REVOKED".into(),
            })))
            .await;
        return;
    };
    let membership_version = state.fixture.data.lock().unwrap().epoch;
    if send(
        &mut socket,
        ServerFrame::Ready {
            session_id,
            membership_version,
            online_user_ids,
            away_user_ids: None,
        },
    )
    .await
    {
        if let Some(reason) =
            serve_socket(&state, token, connection_id, &mut socket, shutdown, live).await
        {
            let (code, message) = match reason {
                Shutdown::SessionEnded(reason) => {
                    let _ = send(&mut socket, ServerFrame::SessionEnded { reason }).await;
                    let detail = if reason == ErrorCode::SessionExpired {
                        "SESSION_EXPIRED"
                    } else {
                        "SESSION_REVOKED"
                    };
                    (SESSION_ENDED, detail)
                }
                Shutdown::Replaced => (CONNECTION_REPLACED, "CONNECTION_REPLACED"),
                Shutdown::Resync => (RESYNC_REQUIRED, "RESYNC_REQUIRED"),
                #[cfg(test)]
                Shutdown::Interrupt => (0, ""),
            };
            if code != 0 {
                let _ = timeout(
                    Duration::from_secs(2),
                    socket.send(Message::Close(Some(CloseFrame {
                        code,
                        reason: message.into(),
                    }))),
                )
                .await;
            }
        }
    }
    let mut records = state.records.lock().unwrap();
    if let Some(session) = records.get_mut(&token) {
        if session
            .connection
            .as_ref()
            .is_some_and(|active| active.id == connection_id)
        {
            session.connection = None;
        }
    }
    if !records.values().any(|session| {
        session.user.user_id == user_id
            && session.connection.is_some()
            && session.validate().is_ok()
    }) {
        let _ = state.fixture.push.send(fixture_sync::Live::Presence {
            user_id,
            online: false,
        });
    }
}

async fn serve_socket(
    state: &AppState,
    token: TokenKey,
    id: Uuid,
    socket: &mut WebSocket,
    mut shutdown: watch::Receiver<Option<Shutdown>>,
    mut live: broadcast::Receiver<fixture_sync::Live>,
) -> Option<Shutdown> {
    let mut pings = interval(state.settings.ping_interval);
    pings.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut expected_pong = None;
    loop {
        let (expires, user_id) = {
            let mut records = state.records.lock().unwrap();
            let session = match authorized(&mut records, token) {
                Ok(session) => session,
                Err(error) => return Some(Shutdown::SessionEnded(error.0)),
            };
            if session
                .connection
                .as_ref()
                .is_none_or(|connection| connection.id != id)
            {
                return Some(Shutdown::Replaced);
            }
            (session.expires, session.user.user_id)
        };
        let expires_in = (expires - OffsetDateTime::now_utc())
            .try_into()
            .unwrap_or(Duration::ZERO);
        tokio::select! {
            biased;
            _ = shutdown.changed() => return *shutdown.borrow(),
            _ = tokio::time::sleep(expires_in) => (),
            _ = wait_for_pong_deadline(expected_pong.map(|(_, deadline)| deadline)) => return Some(Shutdown::Resync),
            _ = pings.tick(), if expected_pong.is_none() => {
                let nonce = Uuid::new_v4();
                if !matches!(timeout(Duration::from_secs(2), socket.send(Message::Ping(nonce.as_bytes().to_vec().into()))).await, Ok(Ok(()))) {
                    return None;
                }
                expected_pong = Some((nonce, Instant::now() + state.settings.pong_timeout));
            }
            entry = live.recv() => match entry {
                Ok(fixture_sync::Live::Inventory(membership_version)) => {
                    if !send(socket,ServerFrame::MembershipChanged { membership_version }).await {return None;}
                }
                Ok(fixture_sync::Live::Event(event)) => {
                    if let Some(frame) = state.fixture.frame_for(user_id, event) {
                        if !send(socket, frame).await {return None;}
                    }
                }
                Ok(fixture_sync::Live::Read(room_id, reader)) => {
                    let membership_id = state.fixture.data.lock().unwrap().rooms.iter()
                        .find(|room| room.id == room_id)
                        .and_then(|room| room.member(user_id))
                        .map(|member| member.membership_id);
                    if let Some(membership_id) = membership_id.filter(|_| reader.user_id != user_id) {
                        if !send(socket, ServerFrame::RoomReadChanged { room_id, membership_id, reader }).await {return None;}
                    }
                }
                Ok(fixture_sync::Live::Presence { user_id: peer, online }) => {
                    if peer != user_id && !send(socket, ServerFrame::PresenceChanged { user_id: peer, online, away: false }).await {return None;}
                }
                Err(broadcast::error::RecvError::Lagged(_)) => return Some(Shutdown::Resync),
                Err(broadcast::error::RecvError::Closed) => return None,
            },
            frame = socket.recv() => match frame {
                Some(Ok(Message::Pong(bytes))) if expected_pong.is_some_and(|(nonce, _)| bytes.as_ref() == nonce.as_bytes()) => expected_pong = None,
                Some(Ok(Message::Text(text))) => {
                    let frame = match serde_json::from_str::<ctalk_protocol::ClientFrame>(&text) {
                        Ok(ctalk_protocol::ClientFrame::Command(command)) => {
                            let receipt={
                                let mut records=state.records.lock().unwrap();
                                let session=match authorized(&mut records,token) {
                                    Ok(session) if session.connection.as_ref().is_some_and(|conn|conn.id==id) => session,
                                    _ => return Some(Shutdown::Replaced),
                                };
                                state.fixture.command(session.user.user_id,command)
                            };
                            #[cfg(test)]
                            if state.fixture.drop_next_ack.swap(false,std::sync::atomic::Ordering::SeqCst) {
                                return None;
                            }
                            ServerFrame::Ack { receipt }
                        }
                        Ok(ctalk_protocol::ClientFrame::PresenceUpdate { .. }) | Err(_) => {
                            let command_id=serde_json::from_str::<Value>(&text).ok()
                                .and_then(|json|json.get("commandId")?.as_str()?.parse().ok());
                            ServerFrame::Error{command_id,error:ErrorBody{code:ErrorCode::InvalidRequest,message:"Invalid command".into(),retryable:false}}
                        }
                    };
                    if !send(socket,frame).await {return None;}
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => (),
                _ => return None,
            }
        }
    }
}

async fn wait_for_pong_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}
