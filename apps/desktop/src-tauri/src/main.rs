#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ctalk_client::diagnostics::{
    self as diag, Command as LoggedCommand, Event, Fields, Level, Module,
};
use ctalk_client::{
    ClientError, CommittedNotice, LoginFailure, LoginStage, Phase, SessionManager, Snapshot,
};
use ctalk_protocol::{
    CommandBody, DirectorySnapshot, ErrorCode, HistoryDocument, HistoryImportKey,
    HistoryImportRequest, HistoryImportResult, MemberView, MessageContext, MessagePage,
    MessageView, RoomSummary, SearchResult, Seq, UserView,
};
use messenger_core::{
    Error, Member, Mention, Message, MessengerService, Notice, NoticeKind, NotificationPort, Page,
    PollSnapshot, ReactionSummary, Room, Update,
};
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{mpsc::SyncSender, Arc, Mutex},
};
use tauri::{
    ipc::Channel,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager, State, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_notification::NotificationExt;
use uuid::Uuid;

mod attachments;
mod connection;
mod diagnostics;
mod preferences;
#[cfg(windows)]
mod updater;
#[cfg(windows)]
mod windows;

#[derive(serde::Serialize)]
#[serde(untagged)]
enum DesktopUpdate {
    Messenger(Update),
    Network {
        kind: &'static str,
        snapshot: Option<Snapshot>,
        #[serde(rename = "configurationError")]
        configuration_error: Option<String>,
    },
    OpenMessage {
        kind: &'static str,
        #[serde(rename = "roomId")]
        room_id: Uuid,
        #[serde(rename = "messageId")]
        message_id: Uuid,
    },
    ClientUpdate {
        kind: &'static str,
        version: Option<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReactionRoom {
    session_id: Uuid,
    room_id: Uuid,
    membership_id: Uuid,
}

impl ReactionRoom {
    fn is_current(self, snapshot: &Snapshot) -> bool {
        snapshot.session_id == Some(self.session_id)
            && snapshot.rooms.as_ref().is_none_or(|rooms| {
                rooms.rooms.iter().any(|room| {
                    room.room_id == self.room_id && room.membership_id == self.membership_id
                })
            })
    }
}

#[derive(Default)]
struct StreamState {
    hidden: bool,
    online: bool,
    exiting: bool,
    unread_session: Option<Uuid>,
    has_unread: bool,
    reaction_rooms: HashMap<Uuid, ReactionRoom>,
    viewed_room: Option<ReactionRoom>,
    tray_badged: bool,
    subscriber: Option<(String, Channel<DesktopUpdate>)>,
    open_message: Option<CommittedNotice>,
    client_version: Option<String>,
}

impl StreamState {
    fn publish_client_update(&mut self) {
        self.push(DesktopUpdate::ClientUpdate {
            kind: "client_update",
            version: self.client_version.clone(),
        });
    }

    fn send(&mut self, update: Update) {
        self.push(DesktopUpdate::Messenger(update));
    }

    fn push(&mut self, update: DesktopUpdate) {
        if !self.hidden
            && self
                .subscriber
                .as_ref()
                .is_some_and(|(_, channel)| channel.send(update).is_err())
        {
            self.subscriber = None;
        }
    }
}

struct Updates(Mutex<StreamState>, AppHandle);

impl NotificationPort for Updates {
    fn committed(&self, update: Update) {
        let mut state = self.0.lock().unwrap();
        if let Update::Connection { online } = update {
            if state.online == online {
                return;
            }
            state.online = online;
        }
        state.send(update);
    }

    fn notify(&self, notice: Notice) {
        {
            let mut state = self.0.lock().unwrap();
            if !state.hidden && state.subscriber.is_some() {
                state.send(Update::Notice { notice });
                return;
            }
        }
        let title = match notice.category {
            NoticeKind::Message => "새 메시지",
            NoticeKind::Mention => "나를 멘션했습니다",
            NoticeKind::Reply => "내 메시지에 답장했습니다",
        };
        let excerpt: String = notice.text.chars().take(120).collect();
        if let Err(error) = self
            .1
            .notification()
            .builder()
            .title(title)
            .body(format!("{} · {excerpt}", notice.sender_name))
            .show()
        {
            eprintln!("Desktop notification: {error}");
        }
    }
}

struct Desktop {
    session: Option<LocalSession>,
    network: Option<Result<Arc<SessionManager>, String>>,
    updates: Arc<Updates>,
    preferences: preferences::Preferences,
}

struct LocalSession {
    service: Arc<MessengerService>,
    wake_worker: SyncSender<()>,
}

impl Desktop {
    fn publish_open_message(&self, updates: &mut StreamState) {
        if updates.hidden || updates.subscriber.is_none() {
            return;
        }
        if let Some(route) = updates.open_message.take() {
            if self
                .manager()
                .is_ok_and(|manager| manager.accepts_notice(&route))
            {
                updates.push(DesktopUpdate::OpenMessage {
                    kind: "open_message",
                    room_id: route.room_id,
                    message_id: route.message_id,
                });
            }
        }
    }

    fn service(&self) -> CommandResult<&MessengerService> {
        self.session
            .as_ref()
            .map(|session| session.service.as_ref())
            .ok_or(IpcError {
                code: "not_connected",
                message: "서버에 연결된 계정이 없습니다.".into(),
            })
    }

    fn mutation_service(&self) -> CommandResult<&MessengerService> {
        if let Some(Ok(network)) = &self.network {
            if network.snapshot().phase == Phase::Ready {
                return Err(IpcError {
                    code: "legacy_only",
                    message: "이 호출은 이전 시험 빌드에서만 사용할 수 있습니다.".into(),
                });
            }
        }
        if self.session.is_none() {
            return Err(Error::Offline.into());
        }
        self.service()
    }

    fn publish_network(&self, updates: &mut StreamState) {
        if let Some(network) = &self.network {
            let (snapshot, configuration_error) = match network {
                Ok(manager) => (Some(manager.snapshot()), None),
                Err(error) => (None, Some(error.clone())),
            };
            updates.push(DesktopUpdate::Network {
                kind: "network",
                snapshot,
                configuration_error,
            });
        }
    }

    fn manager(&self) -> CommandResult<&SessionManager> {
        self.network
            .as_ref()
            .and_then(|network| network.as_ref().ok())
            .map(Arc::as_ref)
            .ok_or(IpcError {
                code: "configuration",
                message: "서버 설정을 확인하세요.".into(),
            })
    }

    fn wake_worker(&self) {
        if let Some(session) = &self.session {
            let _ = session.wake_worker.try_send(());
        }
    }
}

#[derive(serde::Serialize)]
struct Session {
    user: Option<Member>,
    online: bool,
}

#[derive(serde::Serialize)]
struct IpcError {
    code: &'static str,
    message: Cow<'static, str>,
}

impl From<Error> for IpcError {
    fn from(error: Error) -> Self {
        let (code, message) = match error {
            Error::Invalid(_) => ("invalid_input", "입력값이 올바르지 않습니다."),
            Error::Forbidden => ("forbidden", "이 대화방에 접근할 수 없습니다."),
            Error::MissingReference => (
                "missing_reference",
                "이 대화방에서 원문을 찾을 수 없습니다.",
            ),
            Error::Unsupported(_) => ("unsupported", "이 기능은 현재 지원되지 않습니다."),
            Error::Blocked(_) => ("blocked", "현재 이 기능을 사용할 수 없습니다."),
            Error::PollClosed => ("poll_closed", "이미 종료된 투표입니다."),
            Error::Conflict => ("conflict", "계정 또는 메시지 식별자가 충돌했습니다."),
            Error::Offline => ("offline", "서버에 연결할 수 없습니다."),
            Error::Unknown => ("unknown", "전송 확인을 받지 못했습니다."),
            Error::Storage(_) => ("storage", "로컬 메시지 저장소를 읽거나 쓸 수 없습니다."),
        };
        Self {
            code,
            message: message.into(),
        }
    }
}
type CommandResult<T> = Result<T, IpcError>;

#[tauri::command]
fn current_client_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
fn open_message_link(url: String) -> CommandResult<()> {
    let parsed = tauri::Url::parse(&url).map_err(|_| Error::Invalid("message link".into()))?;
    if url.chars().any(char::is_control)
        || !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
    {
        return Err(Error::Invalid("message link".into()).into());
    }
    #[cfg(windows)]
    return windows::open_web_url(&parsed);

    #[cfg(not(windows))]
    Err(Error::Unsupported("message link".into()).into())
}

#[tauri::command]
async fn link_preview_page(window: tauri::WebviewWindow, url: String) -> Option<ctalk_client::link_preview::Page> {
    if window.label() != "main" { return None; }
    ctalk_client::link_preview::page(&url).await
}

#[tauri::command]
async fn link_preview_image(window: tauri::WebviewWindow, url: String) -> Option<String> {
    if window.label() != "main" { return None; }
    ctalk_client::link_preview::image(&url).await
}

impl From<ClientError> for IpcError {
    fn from(error: ClientError) -> Self {
        if matches!(error, ClientError::Storage) {
            return Self {
                code: "storage",
                message: "로컬 메시지 저장소를 확인하세요.".into(),
            };
        }
        if let ClientError::Login { stage, failure } = error {
            let stage = match stage {
                LoginStage::Discovery => "서버 정보 확인",
                LoginStage::Authentication => "로그인",
                LoginStage::PasswordChange => "임시 비밀번호 변경",
            };
            let (code, detail) = match failure {
                LoginFailure::Timeout => (
                    "timeout",
                    "응답 시간 초과. 서버 주소와 네트워크를 확인하세요.",
                ),
                LoginFailure::Dns => (
                    "dns",
                    "서버 이름을 찾을 수 없습니다. 서버 주소를 확인하세요.",
                ),
                LoginFailure::Connection => (
                    "connect",
                    "서버에 연결하지 못했습니다. 주소, 포트, 방화벽을 확인하세요.",
                ),
                LoginFailure::Network => ("network", "서버와의 통신이 중단됐습니다."),
                LoginFailure::TlsUntrusted => (
                    "ca_untrusted",
                    "서버 인증서의 발급 CA를 신뢰할 수 없습니다. server-ca.pem을 확인하세요.",
                ),
                LoginFailure::TlsName => (
                    "tls_name",
                    "서버 주소가 인증서에 등록된 주소와 일치하지 않습니다.",
                ),
                LoginFailure::TlsTime => (
                    "tls_time",
                    "인증서 유효 기간 또는 PC의 날짜와 시간을 확인하세요.",
                ),
                LoginFailure::TlsChanged => (
                    "tls_changed",
                    "서버 인증서가 바뀌었습니다. 설치 프로그램에서 관리자에게 확인한 지문을 다시 승인하세요.",
                ),
                LoginFailure::Tls => (
                    "tls",
                    "보안 연결을 맺지 못했습니다. 서버의 TLS 설정을 확인하세요.",
                ),
                LoginFailure::HttpStatus(status) => {
                    return Self {
                        code: "http_status",
                        message: format!(
                            "{stage} 실패 · 서버에서 HTTP {status} 응답을 받았습니다."
                        )
                        .into(),
                    }
                }
                LoginFailure::InvalidResponse => (
                    "invalid_response",
                    "서버 응답 형식이 올바르지 않습니다. 서버 주소와 버전을 확인하세요.",
                ),
            };
            return Self {
                code,
                message: format!("{stage} 실패 · {detail} ({code})").into(),
            };
        }
        let (code, message) = match error.code() {
            ErrorCode::AuthFailed => ("auth_failed", "계정 이름이나 비밀번호를 확인하세요."),
            ErrorCode::PasswordChangeRequired => {
                ("password_change_required", "임시 비밀번호를 변경해 주세요.")
            }
            ErrorCode::InvalidPassword => (
                "invalid_password",
                "새 비밀번호는 1,024바이트 이내로, 공백만 사용하지 말고 현재 비밀번호와 다르게 입력하세요.",
            ),
            ErrorCode::InvalidRequest => (
                "invalid_input",
                "입력값 또는 이미 사용 중인 로그인 ID를 확인하세요.",
            ),
            ErrorCode::NotFound => ("not_found", "해당 항목을 찾을 수 없습니다."),
            ErrorCode::SessionActive => ("session_active", "이미 로그인된 세션이 있습니다."),
            ErrorCode::UnsupportedVersion => (
                "unsupported_version",
                "서버와 호환되는 앱 버전이 필요합니다.",
            ),
            ErrorCode::Unavailable => ("offline", "서버 연결이나 인증서를 확인하세요."),
            ErrorCode::RoomNotFound => ("room_not_found", "이 채팅방에 접근할 수 없습니다."),
            ErrorCode::MessageNotFound => ("message_not_found", "메시지를 찾을 수 없습니다."),
            ErrorCode::Forbidden => ("forbidden", "이 작업을 수행할 권한이 없습니다."),
            ErrorCode::PollClosed => ("poll_closed", "이미 종료된 투표입니다."),
            ErrorCode::RoomArchived => ("room_archived", "보관된 방에는 보낼 수 없습니다."),
            ErrorCode::PayloadTooLarge => (
                "payload_too_large",
                "대화 이력이 한 번에 처리할 수 있는 용량이나 메시지 수를 초과했습니다.",
            ),
            _ => (
                "session_error",
                "서버에서 로그인 요청을 처리하지 못했습니다.",
            ),
        };
        Self {
            code,
            message: message.into(),
        }
    }
}

#[tauri::command]
async fn check_server(state: State<'_, Desktop>, operation_id: Option<Uuid>) -> CommandResult<()> {
    diagnostics::ipc(LoggedCommand::CheckServer, operation_id, async {
        Ok(state.manager()?.check_server().await?)
    })
    .await
}

#[tauri::command]
async fn login(
    state: State<'_, Desktop>,
    account: String,
    password: String,
    operation_id: Option<Uuid>,
) -> CommandResult<()> {
    diagnostics::ipc(LoggedCommand::Login, operation_id, async {
        state.manager()?.sign_in(account, password).await?;
        Ok(())
    })
    .await
}

#[tauri::command]
async fn change_initial_password(
    state: State<'_, Desktop>,
    request: ctalk_protocol::InitialPasswordChange,
    operation_id: Option<Uuid>,
) -> CommandResult<()> {
    diagnostics::ipc(LoggedCommand::ChangeInitialPassword, operation_id, async {
        Ok(state.manager()?.change_initial_password(request).await?)
    })
    .await
}

#[tauri::command]
async fn change_password(
    state: State<'_, Desktop>,
    request: ctalk_protocol::PasswordChange,
) -> CommandResult<()> {
    Ok(state.manager()?.change_password(request).await?)
}

#[tauri::command]
async fn logout(state: State<'_, Desktop>, operation_id: Option<Uuid>) -> CommandResult<()> {
    diagnostics::ipc(LoggedCommand::Logout, operation_id, async {
        state.manager()?.logout().await.map_err(|_| IpcError {
            code: "logout_unconfirmed",
            message: "이 앱에서 로그아웃했습니다. 서버의 세션 종료 여부는 확인하지 못했습니다."
                .into(),
        })
    })
    .await
}

#[tauri::command]
async fn admin_request(
    state: State<'_, Desktop>,
    request: ctalk_protocol::AdminRequest,
) -> CommandResult<serde_json::Value> {
    Ok(state.manager()?.admin(request).await?)
}

#[tauri::command]
async fn get_cached_messages(
    state: State<'_, Desktop>,
    room_id: Uuid,
    before: Option<Seq>,
    operation_id: Option<Uuid>,
) -> CommandResult<Vec<MessageView>> {
    diagnostics::ipc(LoggedCommand::GetCachedMessages, operation_id, async {
        Ok(state.manager()?.cached_messages(room_id, before).await?)
    })
    .await
}

#[tauri::command]
async fn native_room_previews(
    state: State<'_, Desktop>,
    operation_id: Option<Uuid>,
) -> CommandResult<Vec<ctalk_client::RoomPreview>> {
    diagnostics::ipc(LoggedCommand::NativeRoomPreviews, operation_id, async {
        Ok(state.manager()?.room_previews().await?)
    })
    .await
}

#[tauri::command]
async fn get_history_page(
    state: State<'_, Desktop>,
    room_id: Uuid,
    before: Seq,
) -> CommandResult<MessagePage> {
    Ok(state.manager()?.load_history(room_id, before).await?)
}

#[tauri::command]
async fn has_older_messages(
    state: State<'_, Desktop>,
    room_id: Uuid,
    before: Seq,
) -> CommandResult<bool> {
    Ok(state.manager()?.has_older_messages(room_id, before).await?)
}

#[tauri::command]
async fn native_command(
    state: State<'_, Desktop>,
    room_id: Option<Uuid>,
    body: CommandBody,
    operation_id: Option<Uuid>,
) -> CommandResult<ctalk_client::Pending> {
    diagnostics::ipc(LoggedCommand::NativeCommand, operation_id, async {
        Ok(state.manager()?.command(room_id, body).await?)
    })
    .await
}

#[tauri::command]
async fn native_tracked_command(
    state: State<'_, Desktop>,
    window: tauri::WebviewWindow,
    command: ctalk_protocol::Command,
    retry: bool,
    operation_id: Option<Uuid>,
) -> CommandResult<Option<ctalk_protocol::CommandReceipt>> {
    diagnostics::ipc(LoggedCommand::NativeTrackedCommand, operation_id, async {
        if matches!(&command.body, CommandBody::ReadAdvance { .. })
            && (window.label() != "main" || !windows::is_foreground(&window))
        {
            return Ok(None);
        }
        Ok(state.manager()?.tracked_command(command, retry).await?)
    })
    .await
}

#[tauri::command]
async fn native_pending(
    state: State<'_, Desktop>,
    room_id: Uuid,
) -> CommandResult<Vec<ctalk_client::Pending>> {
    Ok(state.manager()?.pending(room_id).await?)
}

#[tauri::command]
async fn native_members(
    state: State<'_, Desktop>,
    room_id: Uuid,
) -> CommandResult<Vec<MemberView>> {
    Ok(state.manager()?.room_members(room_id).await?)
}

#[tauri::command]
async fn native_own_poll_vote(state: State<'_, Desktop>, room_id: Uuid, id: Uuid) -> CommandResult<Option<Uuid>> {
    Ok(state.manager()?.own_poll_vote(room_id, id).await?)
}

#[tauri::command]
async fn native_message(
    state: State<'_, Desktop>,
    room_id: Uuid,
    id: Uuid,
) -> CommandResult<Option<MessageView>> {
    Ok(state.manager()?.message(room_id, id).await?)
}

#[tauri::command]
async fn native_directory(state: State<'_, Desktop>) -> CommandResult<Vec<UserView>> {
    Ok(state.manager()?.directory().await?)
}

#[tauri::command]
async fn native_cached_directory(
    state: State<'_, Desktop>,
) -> CommandResult<Option<DirectorySnapshot>> {
    Ok(state.manager()?.cached_directory().await?)
}

#[tauri::command]
async fn native_set_avatar(
    state: State<'_, Desktop>,
    avatar_jpeg: Option<String>,
) -> CommandResult<()> {
    Ok(state.manager()?.set_avatar(avatar_jpeg).await?)
}

#[tauri::command]
async fn native_direct_room(
    state: State<'_, Desktop>,
    peer_user_id: Uuid,
) -> CommandResult<Option<RoomSummary>> {
    Ok(state.manager()?.direct_room(peer_user_id).await?)
}

#[tauri::command]
async fn native_history_check(
    state: State<'_, Desktop>,
    key: HistoryImportKey,
) -> CommandResult<Option<HistoryImportResult>> {
    Ok(state.manager()?.history_check(key).await?)
}

#[tauri::command]
async fn native_history_import(
    state: State<'_, Desktop>,
    request: HistoryImportRequest,
) -> CommandResult<HistoryImportResult> {
    Ok(state.manager()?.history_import(request).await?)
}

#[tauri::command]
async fn native_history_export(
    state: State<'_, Desktop>,
    room_id: Uuid,
) -> CommandResult<HistoryDocument> {
    Ok(state.manager()?.history_export(room_id).await?)
}

#[tauri::command]
async fn native_search(
    state: State<'_, Desktop>,
    room_id: Uuid,
    text: String,
    before: Option<Seq>,
) -> CommandResult<SearchResult> {
    Ok(state.manager()?.search(room_id, text, before).await?)
}

#[tauri::command]
async fn native_context(
    state: State<'_, Desktop>,
    room_id: Uuid,
    id: Uuid,
) -> CommandResult<MessageContext> {
    Ok(state.manager()?.context(room_id, id).await?)
}

#[tauri::command]
async fn native_newer(
    state: State<'_, Desktop>,
    room_id: Uuid,
    after: Seq,
) -> CommandResult<MessagePage> {
    Ok(state.manager()?.load_newer(room_id, after).await?)
}

#[tauri::command]
fn get_session(state: State<'_, Desktop>) -> Session {
    Session {
        user: state
            .service()
            .ok()
            .map(|service| service.account().user.clone()),
        online: state.updates.0.lock().unwrap().online,
    }
}

#[tauri::command]
fn get_rooms(state: State<'_, Desktop>) -> CommandResult<Vec<Room>> {
    Ok(state.service()?.rooms()?)
}

#[tauri::command]
fn get_room_members(state: State<'_, Desktop>, room_id: String) -> CommandResult<Vec<Member>> {
    Ok(state.service()?.members(&room_id)?)
}

#[tauri::command]
fn get_messages(
    state: State<'_, Desktop>,
    room_id: String,
    before: Option<i64>,
    limit: u32,
) -> CommandResult<Page> {
    Ok(state.service()?.messages(&room_id, before, limit)?)
}

#[tauri::command]
fn send_message(
    state: State<'_, Desktop>,
    room_id: String,
    text: String,
    reply_to: Option<Uuid>,
    mentions: Option<Vec<Mention>>,
) -> CommandResult<Message> {
    let pending = state.mutation_service()?.send_text(
        &room_id,
        &text,
        reply_to,
        mentions.unwrap_or_default(),
    )?;
    state.wake_worker();
    Ok(pending)
}

#[tauri::command]
fn create_poll(
    state: State<'_, Desktop>,
    room_id: String,
    title: String,
    options: Vec<String>,
) -> CommandResult<Message> {
    let message = state
        .mutation_service()?
        .create_poll(&room_id, &title, options)?;
    state.wake_worker();
    Ok(message)
}

#[tauri::command]
fn get_poll(state: State<'_, Desktop>, room_id: String, id: Uuid) -> CommandResult<PollSnapshot> {
    Ok(state.service()?.poll(&room_id, id)?)
}

#[tauri::command]
fn vote_poll(
    state: State<'_, Desktop>,
    room_id: String,
    id: Uuid,
    option_id: Option<Uuid>,
) -> CommandResult<Uuid> {
    let event = state.mutation_service()?.vote(&room_id, id, option_id)?;
    state.wake_worker();
    Ok(event)
}

#[tauri::command]
fn close_poll(state: State<'_, Desktop>, room_id: String, id: Uuid) -> CommandResult<Uuid> {
    let event = state.mutation_service()?.close_poll(&room_id, id)?;
    state.wake_worker();
    Ok(event)
}

#[tauri::command]
fn get_message(
    state: State<'_, Desktop>,
    room_id: String,
    id: Uuid,
) -> CommandResult<Option<Message>> {
    Ok(state.service()?.message(&room_id, id)?)
}

#[tauri::command]
fn get_reactions(
    state: State<'_, Desktop>,
    room_id: String,
    id: Uuid,
) -> CommandResult<Vec<ReactionSummary>> {
    Ok(state.service()?.reactions(&room_id, id)?)
}

#[tauri::command]
fn toggle_reaction(
    state: State<'_, Desktop>,
    room_id: String,
    id: Uuid,
    reaction: String,
) -> CommandResult<Uuid> {
    let event = state
        .mutation_service()?
        .toggle_reaction(&room_id, id, &reaction)?;
    state.wake_worker();
    Ok(event)
}

#[tauri::command]
fn subscribe_updates(
    state: State<'_, Desktop>,
    token: String,
    channel: Channel<DesktopUpdate>,
    operation_id: Option<Uuid>,
) {
    let fields = Fields {
        operation_id,
        command: Some(LoggedCommand::SubscribeUpdates),
        ..Fields::default()
    };
    diag::emit(Level::Info, Module::Ipc, Event::IpcReceived, fields);
    let mut updates = state.updates.0.lock().unwrap();
    updates.subscriber = Some((token, channel));
    let online = updates.online;
    updates.send(Update::Connection { online });
    state.publish_network(&mut updates);
    state.publish_open_message(&mut updates);
    updates.publish_client_update();
    diag::emit(Level::Info, Module::Ipc, Event::IpcReturned, fields);
}

#[tauri::command]
fn unsubscribe_updates(state: State<'_, Desktop>, token: String) {
    let mut updates = state.updates.0.lock().unwrap();
    if updates
        .subscriber
        .as_ref()
        .is_some_and(|(active, _)| active == &token)
    {
        updates.subscriber = None;
    }
}

fn restore_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        resume(app);
    }
}

const TRAY_ID: &str = "ctalk";
const TRAY_TOOLTIP: &str = "C:Talk";
const TRAY_UNREAD_TOOLTIP: &str = "C:Talk · 미확인 알림";

fn tray_available(app: &AppHandle) -> bool {
    let state = app.state::<Desktop>();
    if !state.preferences.options().show_tray {
        return false;
    }
    let badged = state.updates.0.lock().unwrap().tray_badged;
    app.tray_by_id(TRAY_ID).is_some_and(|tray| {
        // The Windows tray backend can retain its handle while Explorer is starting.
        // An unchanged tooltip probes registration even when the overflow panel is closed.
        !cfg!(windows)
            || tray
                .set_tooltip(Some(if badged {
                    TRAY_UNREAD_TOOLTIP
                } else {
                    TRAY_TOOLTIP
                }))
                .is_ok()
    })
}

fn exit_app(app: &AppHandle) {
    let state = app.state::<Desktop>();
    {
        let mut updates = state.updates.0.lock().unwrap();
        if updates.exiting {
            return;
        }
        updates.exiting = true;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(manager) = app.state::<Desktop>().manager() {
            let _ = manager.logout().await;
        }
        app.exit(0);
    });
}

fn install_tray(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(feature = "multi-client-test")]
    if std::env::var_os("CTALK_TEST_TRAY_FAILURE").is_some() {
        return Err(std::io::Error::other("synthetic tray registration failure").into());
    }
    let open = MenuItem::with_id(app, "open", "창 열기", true, None::<&str>)?;
    let diagnosis = MenuItem::with_id(app, "diagnostics", "진단 열기", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "C:Talk 종료", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &diagnosis, &quit])?;
    let icon = app
        .default_window_icon()
        .ok_or_else(|| std::io::Error::other("C:Talk tray icon is missing"))?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon.clone())
        .tooltip(TRAY_TOOLTIP)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                restore_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn sync_tray_visibility(app: &AppHandle) {
    let state = app.state::<Desktop>();
    if !state.preferences.options().show_tray {
        drop(app.remove_tray_by_id(TRAY_ID));
        state.updates.0.lock().unwrap().tray_badged = false;
    } else if app.tray_by_id(TRAY_ID).is_none() {
        if let Err(error) = install_tray(app) {
            diag::note(Level::Warn, Module::App, Event::TrayUnavailable);
            eprintln!("C:Talk tray unavailable: {error}");
        }
    }
}

fn badged_icon(base: &tauri::image::Image<'_>) -> tauri::image::Image<'static> {
    let (width, height) = (base.width(), base.height());
    let mut rgba = base.rgba().to_vec();
    let radius = f64::from(width.min(height)) / 5.5;
    let center_x = f64::from(width) - radius - 0.5;
    let center_y = radius + 0.5;
    for y in 0..height {
        for x in 0..width {
            let distance = (f64::from(x) - center_x).hypot(f64::from(y) - center_y);
            if distance <= radius {
                let offset = (y as usize * width as usize + x as usize) * 4;
                let color = if distance <= radius * 0.76 {
                    [217, 48, 76, 255]
                } else {
                    [255, 255, 255, 255]
                };
                rgba[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
    tauri::image::Image::new_owned(rgba, width, height)
}

#[tauri::command]
fn set_viewed_notification_room(
    app: AppHandle,
    state: State<'_, Desktop>,
    account_id: Uuid,
    room_id: Option<Uuid>,
    confirmed: Option<bool>,
) -> CommandResult<()> {
    let snapshot = state.manager()?.snapshot();
    if !snapshot.user.as_ref().is_some_and(|user| user.user_id == account_id) {
        return Ok(());
    }
    let viewed = room_id.zip(snapshot.session_id).and_then(|(room_id, session_id)| {
        let room = snapshot.rooms.as_ref()?.rooms.iter().find(|room| room.room_id == room_id)?;
        Some(ReactionRoom {
            session_id,
            room_id,
            membership_id: room.membership_id,
        })
    });
    state.updates.0.lock().unwrap().viewed_room = viewed;
    acknowledge_viewed_reactions(&app, confirmed == Some(true));
    Ok(())
}

fn acknowledge_viewed_reactions(app: &AppHandle, confirmed: bool) {
    let visible = app.get_webview_window("main").is_some_and(|window| {
        if confirmed {
            window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
        } else {
            windows::is_foreground(&window)
        }
    });
    if !visible {
        return;
    }
    let state = app.state::<Desktop>();
    let mut updates = state.updates.0.lock().unwrap();
    let cleared = updates.viewed_room.is_some_and(|room| {
        updates.reaction_rooms.get(&room.room_id) == Some(&room)
            && updates.reaction_rooms.remove(&room.room_id).is_some()
    });
    drop(updates);
    if cleared {
        refresh_tray_badge(app);
    }
}

fn start_reaction_badges(manager: Arc<SessionManager>, stream: Arc<Updates>) {
    let mut notices = manager.subscribe_notices();
    tauri::async_runtime::spawn(async move {
        loop {
            let notice = match notices.recv().await {
                Ok(notice) => notice,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            if notice.kind != ctalk_client::NoticeKind::Reaction {
                continue;
            }
            let app = stream.1.clone();
            let _ = stream.1.run_on_main_thread(move || {
                let state = app.state::<Desktop>();
                let Ok(manager) = state.manager() else { return };
                let snapshot = manager.snapshot();
                let Some(user) = snapshot.user.as_ref() else { return };
                let room = ReactionRoom {
                    session_id: notice.session_id,
                    room_id: notice.room_id,
                    membership_id: notice.membership_id,
                };
                if snapshot.rooms.is_none() || !room.is_current(&snapshot)
                    || state.preferences.toast_sound(user.user_id, room.room_id, notice.kind).is_none()
                {
                    return;
                }
                let foreground = app.get_webview_window("main").is_some_and(|window| windows::is_foreground(&window));
                let mut updates = state.updates.0.lock().unwrap();
                if foreground && updates.viewed_room == Some(room) {
                    return;
                }
                let added = updates.reaction_rooms.insert(room.room_id, room) != Some(room);
                drop(updates);
                if added {
                    refresh_tray_badge(&app);
                }
            });
        }
    });
}

fn refresh_tray_badge(app: &AppHandle) {
    let state = app.state::<Desktop>();
    let options = state.preferences.options();
    let snapshot = state.manager().ok().map(SessionManager::snapshot);
    let (has_attention, badged) = {
        let mut updates = state.updates.0.lock().unwrap();
        updates.reaction_rooms.retain(|room_id, room| {
            snapshot.as_ref().is_some_and(|snapshot| {
                room.is_current(snapshot) && snapshot.user.as_ref().is_some_and(|user| {
                    state.preferences.toast_sound(user.user_id, *room_id, ctalk_client::NoticeKind::Reaction).is_some()
                })
            })
        });
        (updates.has_unread || !updates.reaction_rooms.is_empty(), updates.tray_badged)
    };
    if !options.show_tray {
        return;
    }
    let next = has_attention && options.unread_badge;
    if next == badged {
        return;
    }
    if let (Some(tray), Some(base)) = (app.tray_by_id(TRAY_ID), app.default_window_icon()) {
        let icon = if next {
            badged_icon(base)
        } else {
            base.clone()
        };
        if tray.set_icon(Some(icon)).is_ok() {
            state.updates.0.lock().unwrap().tray_badged = next;
            let _ = tray.set_tooltip(Some(if next {
                TRAY_UNREAD_TOOLTIP
            } else {
                TRAY_TOOLTIP
            }));
            diag::note(
                Level::Info,
                Module::App,
                if next {
                    Event::TrayUnreadShown
                } else {
                    Event::TrayUnreadCleared
                },
            );
        }
    }
}

fn resume(app: &AppHandle) {
    let state = app.state::<Desktop>();
    let mut updates = state.updates.0.lock().unwrap();
    if updates.hidden {
        diag::note(Level::Info, Module::App, Event::WindowRestored);
        updates.hidden = false;
        let online = updates.online;
        updates.send(Update::Connection { online });
        state.publish_network(&mut updates);
        updates.send(Update::Resumed);
        updates.publish_client_update();
    }
    state.publish_open_message(&mut updates);
    drop(updates);
    acknowledge_viewed_reactions(app, false);
}

#[cfg(windows)]
fn start_windows_notices(manager: Arc<SessionManager>, stream: Arc<Updates>) {
    use std::{collections::HashMap, time::Duration};

    let mut notices = manager.subscribe_notices();
    let mut snapshots = manager.subscribe();
    let shown = Arc::new(Mutex::new(HashMap::<Uuid, windows::ActiveToast>::new()));
    tauri::async_runtime::spawn(async move {
        let mut batch = HashMap::new();
        let mut flush = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                received = notices.recv() => {
                    let notice = match received {
                        Ok(notice) => notice,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    let state = stream.1.state::<Desktop>();
                    if !manager.snapshot().user.is_some_and(|user| {
                        state.preferences.toast_sound(user.user_id, notice.room_id, notice.kind).is_some()
                    }) {
                        diag::note(Level::Debug, Module::App, Event::DesktopNotificationSuppressedBySettings);
                        continue;
                    }
                    if stream.1.get_webview_window("main").is_some_and(|window| windows::is_foreground(&window)) {
                        diag::note(Level::Debug, Module::App, Event::DesktopNotificationSuppressedInForeground);
                        continue;
                    }
                    if batch.is_empty() { flush.reset(); }
                    batch.insert(notice.room_id, notice);
                }
                changed = snapshots.changed() => {
                    if changed.is_err() { break; }
                    if shown.lock().unwrap().values().any(|toast| manager.notice_obsolete(&toast.notice)) {
                        let shown = shown.clone();
                        let manager = manager.clone();
                        let _ = stream.1.run_on_main_thread(move || {
                            let mut shown = shown.lock().unwrap();
                            let obsolete: Vec<_> = shown.iter().filter_map(|(room, toast)|
                                manager.notice_obsolete(&toast.notice).then_some(*room)).collect();
                            for room in obsolete {
                                if let Some(toast) = shown.remove(&room) { toast.dismiss(); }
                            }
                        });
                    }
                }
                _ = flush.tick(), if !batch.is_empty() => {
                    let batch = std::mem::take(&mut batch);
                    let shown = shown.clone();
                    let app = stream.1.clone();
                    let _ = stream.1.run_on_main_thread(move || {
                        let state = app.state::<Desktop>();
                        let Ok(manager) = state.manager() else { return };
                        let Some(user) = manager.snapshot().user else { return };
                        for (room, notice) in batch {
                            if !manager.accepts_notice(&notice) || manager.notice_obsolete(&notice) {
                                diag::note(Level::Debug, Module::App, Event::DesktopNotificationObsolete);
                                continue;
                            }
                            let Some(sound) = state.preferences.toast_sound(user.user_id, room, notice.kind) else {
                                diag::note(Level::Debug, Module::App, Event::DesktopNotificationSuppressedBySettings);
                                continue;
                            };
                            if let Some(prior) = shown.lock().unwrap().remove(&room) { prior.dismiss(); }
                            if let Some(toast) = windows::notify(&app, notice, sound) {
                                let mut shown = shown.lock().unwrap();
                                if manager.notice_obsolete(&toast.notice) { toast.dismiss(); }
                                else { shown.insert(room, toast); }
                            }
                        }
                    });
                }
            }
        }
    });
}

#[cfg(not(windows))]
mod windows {
    pub const STARTUP_FLAG: &str = "--autostart";

    pub fn is_foreground(window: &tauri::WebviewWindow) -> bool {
        window.is_focused().unwrap_or(false)
            && window.is_visible().unwrap_or(false)
            && !window.is_minimized().unwrap_or(true)
    }

    #[tauri::command]
    pub fn windows_autostart(enabled: Option<bool>) -> Result<bool, super::IpcError> {
        let _ = enabled;
        Err(super::IpcError {
            code: "unsupported",
            message: "Windows에서 사용할 수 있습니다.".into(),
        })
    }
}

fn main() {
    #[cfg(windows)]
    static ACTIVATE_ON_START: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = if cfg!(feature = "multi-client-test") {
        builder
    } else {
        builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if app.get_webview_window("main").is_some() {
                restore_window(app);
            } else {
                ACTIVATE_ON_START.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }))
    };
    #[cfg(windows)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::PendingUpdate::default());
    builder
        .plugin(tauri_plugin_notification::init())
        .manage(attachments::media::Media::default())
        .register_asynchronous_uri_scheme_protocol("ctalk-media", attachments::media::serve)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => restore_window(app),
            "diagnostics" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = diagnostics::show(&app);
                });
            }
            "quit" => exit_app(app),
            _ => (),
        })
        .setup(|app| {
            diagnostics::start(app.handle());
            let updates = Arc::new(Updates(
                Mutex::new(StreamState::default()),
                app.handle().clone(),
            ));
            let session = None;
            let window = WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?;
            let title = session
                .as_ref()
                .map(|session: &LocalSession| {
                    format!("C:Talk · {}", session.service.account().user.name)
                })
                .unwrap_or_else(|| "C:Talk · 메시지".into());
            let network = session
                .is_none()
                .then(|| connection::load(app.handle()).map(Arc::new));
            if let Some(Ok(manager)) = &network {
                start_reaction_badges(manager.clone(), updates.clone());
                #[cfg(windows)]
                {
                    start_windows_notices(manager.clone(), updates.clone());
                    windows::start_presence_monitor(manager);
                    match windows::ResumeRegistration::subscribe(manager) {
                        Ok(registration) => {
                            app.manage(registration);
                        }
                        Err(error) => {
                            eprintln!("C:Talk power resume notifications unavailable: {error}")
                        }
                    }
                }
                let mut session_updates = manager.subscribe();
                let stream = updates.clone();
                tauri::async_runtime::spawn(async move {
                    let mut previous = Phase::SignedOut;
                    while session_updates.changed().await.is_ok() {
                        let mut state = stream.0.lock().unwrap();
                        let snapshot = session_updates.borrow_and_update().clone();
                        if previous != snapshot.phase {
                            diag::emit(
                                Level::Info,
                                Module::App,
                                Event::ConnectionStateChanged,
                                Fields {
                                    from: Some(previous.into()),
                                    to: Some(snapshot.phase.into()),
                                    error_code: snapshot.reason,
                                    ..Fields::default()
                                },
                            );
                            previous = snapshot.phase;
                        }
                        let unread = if snapshot.session_id.is_none() {
                            false
                        } else if let Some(rooms) = &snapshot.rooms {
                            rooms.rooms.iter().any(|room| room.unread_count > 0)
                        } else {
                            state.unread_session == snapshot.session_id && state.has_unread
                        };
                        state.unread_session = snapshot.session_id;
                        let unread_changed = state.has_unread != unread;
                        state.has_unread = unread;
                        let previous_reactions = state.reaction_rooms.len();
                        state.reaction_rooms.retain(|_, room| room.is_current(&snapshot));
                        if state.viewed_room.is_some_and(|room| !room.is_current(&snapshot)) {
                            state.viewed_room = None;
                        }
                        let reaction_changed = state.reaction_rooms.len() != previous_reactions;
                        state.push(DesktopUpdate::Network {
                            kind: "network",
                            snapshot: Some(snapshot),
                            configuration_error: None,
                        });
                        drop(state);
                        if unread_changed || reaction_changed {
                            let app = stream.1.clone();
                            let _ = stream
                                .1
                                .run_on_main_thread(move || refresh_tray_badge(&app));
                        }
                    }
                });
            }
            app.manage(attachments::Uploads::default());
            app.manage(attachments::chooser::Selections::default());
            app.manage(Desktop {
                session,
                network,
                updates,
                preferences: preferences::Preferences::load(app.handle()),
            });

            sync_tray_visibility(app.handle());
            let start_hidden = cfg!(windows)
                && std::env::args_os().any(|arg| arg == windows::STARTUP_FLAG)
                && tray_available(app.handle());
            app.state::<Desktop>().updates.0.lock().unwrap().hidden = start_hidden;
            window.title(&title).visible(!start_hidden).build()?;
            #[cfg(windows)]
            updater::start(app.handle());
            diag::note(Level::Info, Module::App, Event::WindowCreated);
            if start_hidden {
                diag::note(Level::Info, Module::App, Event::WindowHidden);
            }
            diag::note(Level::Info, Module::App, Event::AppReady);
            #[cfg(windows)]
            if ACTIVATE_ON_START.swap(false, std::sync::atomic::Ordering::Relaxed) {
                restore_window(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let state = window.state::<Desktop>();
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    if state.preferences.options().close_to_tray
                        && tray_available(window.app_handle())
                        && window.hide().is_ok()
                    {
                        state.updates.0.lock().unwrap().hidden = true;
                        diag::note(Level::Info, Module::App, Event::WindowHidden);
                    } else {
                        exit_app(window.app_handle());
                    }
                }
                WindowEvent::Focused(focused) => {
                    let minimized = window.is_minimized().unwrap_or(false);
                    {
                        let mut updates = state.updates.0.lock().unwrap();
                        updates.hidden |= minimized;
                    }
                    if *focused && window.is_visible().unwrap_or(false) && !minimized {
                        resume(window.app_handle());
                        #[cfg(windows)]
                        updater::check_on_focus(window.app_handle());
                    }
                }
                WindowEvent::Resized(_) if window.is_minimized().unwrap_or(false) => {
                    state.updates.0.lock().unwrap().hidden = true;
                }
                WindowEvent::Resized(_) if window.is_visible().unwrap_or(false) => {
                    resume(window.app_handle());
                }
                _ => (),
            }
        })
        .invoke_handler(tauri::generate_handler![
            attachments::custom_emoji,
            attachments::register_emoji,
            attachments::emoji_image,
            attachments::clipboard_gif,
            attachments::chooser::choose_attachment_files,
            attachments::chooser::selected_attachment_preview,
            attachments::chooser::release_attachment_selections,
            attachments::upload_attachment,
            attachments::attachment_chunk,
            attachments::cancel_attachment_upload,
            attachments::discard_attachment,
            attachments::preview_attachment,
            attachments::downloads::download_attachment,
            attachments::downloads::downloaded_attachment,
            attachments::downloads::open_downloaded_attachment,
            attachments::downloads::attachment_download_directory,
            attachments::media::prepare_attachment_media,
            attachments::media::release_attachment_media,
            diagnostics::diagnostic_record,
            diagnostics::diagnostic_snapshot,
            diagnostics::diagnostic_level,
            diagnostics::diagnostic_runs,
            diagnostics::diagnostic_history,
            diagnostics::diagnostic_export,
            connection::diagnostic_network,
            diagnostics::open_diagnostics,
            #[cfg(windows)]
            updater::install_client_update,
            check_server,
            login,
            change_initial_password,
            change_password,
            logout,
            admin_request,
            windows::windows_autostart,
            preferences::desktop_settings,
            set_viewed_notification_room,
            preferences::room_list_preferences,
            open_message_link,
            current_client_version,
            link_preview_page,
            link_preview_image,
            get_cached_messages,
            native_room_previews,
            get_history_page,
            has_older_messages,
            native_command,
            native_tracked_command,
            native_pending,
            native_members,
            native_message,
            native_own_poll_vote,
            native_directory,
            native_cached_directory,
            native_set_avatar,
            native_history_check,
            native_history_import,
            native_history_export,
            native_direct_room,
            native_search,
            native_context,
            native_newer,
            get_session,
            get_rooms,
            get_room_members,
            get_messages,
            get_message,
            get_reactions,
            toggle_reaction,
            create_poll,
            get_poll,
            vote_poll,
            close_poll,
            send_message,
            subscribe_updates,
            unsubscribe_updates
        ])
        .build(tauri::generate_context!())
        .expect("C:Talk desktop runtime failed")
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                diagnostics::shutdown();
            }
        });
}
