//! Only diagnostic metadata crosses this boundary. Never add request or UI payloads here.
use ctalk_protocol::ErrorCode;
use serde::{Deserialize, Serialize};
use std::{future::Future, sync::OnceLock, time::Instant};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "UPPERCASE")]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Module {
    App,
    Ui,
    Ipc,
    Auth,
    Dns,
    Tcp,
    Tls,
    Http,
    Ws,
    Db,
    Sync,
    Log,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    AppStarted,
    AppReady,
    AppExiting,
    ConfigurationLoaded,
    ConfigurationFailed,
    ConfigurationLoadStarted,
    ConfigurationFileResolved,
    ConfigurationFileRead,
    ConfigurationParsed,
    CaFileResolved,
    CaFileRead,
    CaCertificateParsed,
    HttpClientCreated,
    ProbeStageStarted,
    ProbeStageCompleted,
    ProbeStageFailed,
    WindowCreated,
    WindowHidden,
    WindowRestored,
    TrayUnavailable,
    TrayUnreadShown,
    TrayUnreadCleared,
    DesktopNotificationShown,
    SilentDesktopNotificationShown,
    DesktopNotificationCommitted,
    DesktopNotificationSuppressedBySettings,
    DesktopNotificationSuppressedInForeground,
    DesktopNotificationObsolete,
    DesktopNotificationOsDisabled,
    DesktopNotificationOsFailed,
    DesktopNotificationWithdrawn,
    DesktopNotificationPopupFailed,
    TaskbarAttentionShown,
    TaskbarAttentionCleared,
    Panic,
    ReactReady,
    LoginClicked,
    LogoutClicked,
    CheckServerClicked,
    RoomSelected,
    MessageSend,
    ReactionSelected,
    ReplySelected,
    AttachmentPicker,
    MenuSelected,
    DialogOpened,
    DialogClosed,
    LoginMounted,
    MainRequested,
    MainMounted,
    RoomMounted,
    ViewUnmounted,
    RenderFailed,
    ScriptError,
    PromiseRejected,
    IpcInvoked,
    IpcReceived,
    IpcReturned,
    IpcCompleted,
    AuthStateChanged,
    ConnectionStateChanged,
    SessionInitialized,
    SessionInitializationFailed,
    SessionRevalidationRequested,
    LeaseRenewed,
    LeaseRenewalRetry,
    HttpRequest,
    HttpResponse,
    HttpFailed,
    HttpParsed,
    HttpParseFailed,
    DirectoryCache,
    SocketConnecting,
    SocketReady,
    SocketLost,
    SocketRetry,
    SocketRevalidating,
    SocketPing,
    SocketPong,
    SocketEvent,
    SocketAck,
    DatabaseOpening,
    DatabaseOpened,
    DatabaseMigrated,
    DatabaseFailed,
    TransactionStarted,
    TransactionCommitted,
    TransactionFailed,
    SyncStarted,
    SyncFinished,
    SyncFailed,
    CursorApplied,
    DroppedLogs,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    CheckServer,
    Login,
    ChangeInitialPassword,
    Logout,
    SubscribeUpdates,
    NativeCommand,
    NativeTrackedCommand,
    NativeRoomPreviews,
    GetCachedMessages,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    SignedOut,
    Authenticating,
    Authenticated,
    Connecting,
    Ready,
    Reconnecting,
    Ended,
    Blocked,
    Hit,
    Miss,
    Changed,
    Ok,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Timeout,
    Dns,
    Connect,
    Network,
    CaUntrusted,
    TlsName,
    TlsTime,
    TlsChanged,
    Tls,
    HttpStatus,
    InvalidResponse,
    Storage,
    Busy,
    Configuration,
    Ipc,
    FileMissing,
    FileRead,
    InvalidConfiguration,
    InvalidCertificate,
    UnsupportedVersion,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbePhase {
    Configuration,
    Dns,
    Tcp,
    Tls,
    Http,
    Parse,
    Version,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Default,
    Environment,
    Bundle,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    ConnectionRefused,
    ConnectionReset,
    ConnectionAborted,
    NetworkUnreachable,
    HostUnreachable,
    TimedOut,
    UnexpectedEof,
    Io,
    TlsAlert,
    TlsNegotiation,
    TlsCertificate,
    Tls,
    Http,
    Dns,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum Method {
    GET,
    POST,
    PATCH,
    PUT,
    DELETE,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum Route {
    #[serde(rename = "/api/protocol")]
    Discovery,
    #[serde(rename = "/api/v1/auth/login")]
    Login,
    #[serde(rename = "/api/v1/auth/renew")]
    Renew,
    #[serde(rename = "/api/v1/auth/password/change")]
    Password,
    #[serde(rename = "/api/v1/auth/session")]
    Session,
    #[serde(rename = "/api/v1/directory")]
    Directory,
    #[serde(rename = "/api/v1/profile/avatar")]
    ProfileAvatar,
    #[serde(rename = "/api/v1/rooms")]
    Rooms,
    #[serde(rename = "/api/v1/rooms/{roomId}/…")]
    Room,
    #[serde(rename = "/api/v1/sync/rooms")]
    Sync,
    #[serde(rename = "/api/v1/commands/{commandId}")]
    Command,
    #[serde(rename = "/api/v1/admin/…")]
    Admin,
    #[serde(rename = "/api/v1/users")]
    Users,
    #[serde(rename = "/api/v1/history/…")]
    History,
    #[serde(rename = "/api/v1/rooms/direct")]
    Direct,
    #[serde(rename = "other")]
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    RoomCreated,
    RoomUpdated,
    MembersChanged,
    MessageCreated,
    MessageUpdated,
    MessageDeleted,
    ReactionChanged,
    PollVoteChanged,
    PollClosed,
}

impl From<&ctalk_protocol::RoomEventBody> for Change {
    fn from(payload: &ctalk_protocol::RoomEventBody) -> Self {
        use ctalk_protocol::RoomEventBody as Body;
        match payload {
            Body::RoomCreated { .. } => Self::RoomCreated,
            Body::RoomUpdated { .. } => Self::RoomUpdated,
            Body::MembersChanged { .. } => Self::MembersChanged,
            Body::MessageCreated { .. } => Self::MessageCreated,
            Body::MessageUpdated { .. } => Self::MessageUpdated,
            Body::MessageDeleted { .. } => Self::MessageDeleted,
            Body::ReactionChanged { .. } => Self::ReactionChanged,
            Body::PollVoteChanged { .. } => Self::PollVoteChanged,
            Body::PollClosed { .. } => Self::PollClosed,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Fields {
    pub operation_id: Option<Uuid>,
    pub request_id: Option<Uuid>,
    pub command: Option<Command>,
    pub method: Option<Method>,
    pub route: Option<Route>,
    pub status: Option<u16>,
    pub duration_ms: Option<u64>,
    pub count: Option<u64>,
    pub sequence: Option<i64>,
    pub change: Option<Change>,
    pub from: Option<State>,
    pub to: Option<State>,
    pub failure: Option<Failure>,
    pub error_code: Option<ErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_phase: Option<ProbePhase>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_source: Option<ConfigSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket_error: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Cause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

tokio::task_local! {
    static OPERATION: Option<Uuid>;
}
type Sink = fn(Level, Module, Event, Fields);
static SINK: OnceLock<Sink> = OnceLock::new();

pub fn install(sink: Sink) {
    let _ = SINK.set(sink);
}

pub async fn operation<T>(id: Option<Uuid>, action: impl Future<Output = T>) -> T {
    OPERATION.scope(id, action).await
}

pub fn operation_sync<T>(id: Option<Uuid>, action: impl FnOnce() -> T) -> T {
    OPERATION.sync_scope(id, action)
}

pub fn operation_id() -> Option<Uuid> {
    OPERATION.try_with(|value| *value).ok().flatten()
}

pub fn elapsed(start: Instant) -> Option<u64> {
    Some(start.elapsed().as_millis().min(u64::MAX as u128) as u64)
}

pub fn emit(level: Level, module: Module, event: Event, mut fields: Fields) {
    if let Some(sink) = SINK.get() {
        fields.operation_id = fields.operation_id.or_else(operation_id);
        sink(level, module, event, fields);
    }
}

pub fn note(level: Level, module: Module, event: Event) {
    emit(level, module, event, Fields::default());
}

impl From<super::Phase> for State {
    fn from(phase: super::Phase) -> Self {
        match phase {
            super::Phase::SignedOut => Self::SignedOut,
            super::Phase::Connecting => Self::Connecting,
            super::Phase::Ready => Self::Ready,
            super::Phase::Reconnecting => Self::Reconnecting,
            super::Phase::Ended => Self::Ended,
            super::Phase::Blocked => Self::Blocked,
        }
    }
}
