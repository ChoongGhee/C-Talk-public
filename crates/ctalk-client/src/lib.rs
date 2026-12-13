//! C:Talk session runtime. Its lifetime is independent of the desktop window.
pub mod diagnostics;
pub mod link_preview;
mod server_settings;
pub use server_settings::ServerSettings;
mod storage;
mod sync;
mod transport;
pub use transport::{ProbeReport, ProbeStep};

pub use storage::{Delivery, Pending};
pub use transport::{
    certificate_fingerprint, inspect_certificate, ClientError, LoginFailure, LoginStage,
    ServerApiClient,
};

use ctalk_protocol::{
    Command, CommandBody, CommandLookup, CommandReceipt, DirectorySnapshot, ErrorCode, Lease,
    LoginRequest, LoginResponse, MemberView, MessageContext, MessagePage, MessageView, RoomSummary,
    Rooms, SearchResult, Seq, UserView,
};
use diagnostics::{self as diag, Event, Fields, Level, Module};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Duration,
};
use storage::Cache;
use sync::{QueryKind, QueryRequest};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch, Mutex},
    task::JoinHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    SignedOut,
    Connecting,
    Ready,
    Reconnecting,
    Ended,
    Blocked,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub phase: Phase,
    pub user: Option<UserView>,
    pub rooms: Option<Rooms>,
    pub reason: Option<ErrorCode>,
    pub certificate_changed: bool,
    pub cache_revision: u32,
    pub directory_revision: u32,
    pub online_user_ids: std::collections::BTreeSet<Uuid>,
    pub away_user_ids: std::collections::BTreeSet<Uuid>,
    #[serde(skip)]
    pub session_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomPreview {
    pub room_id: Uuid,
    pub peer_user_id: Option<Uuid>,
    pub peer_name: Option<String>,
    pub latest_message: Option<RoomPreviewMessage>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomPreviewMessage {
    pub created_at: String,
    pub edited_at: Option<String>,
    pub kind: ctalk_protocol::MessageKind,
    pub text: Option<String>,
}

impl Snapshot {
    fn signed_out() -> Self {
        Self {
            phase: Phase::SignedOut,
            user: None,
            rooms: None,
            reason: None,
            certificate_changed: false,
            cache_revision: 0,
            directory_revision: 0,
            online_user_ids: Default::default(),
            away_user_ids: Default::default(),
            session_id: None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Policy {
    pub connect_timeout: Duration,
    pub heartbeat_timeout: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(8),
            heartbeat_timeout: Duration::from_secs(32),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
        }
    }
}

struct Worker {
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), ClientError>>,
    history: mpsc::Sender<QueryRequest>,
    session: Arc<LoginResponse>,
    away: watch::Sender<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Message,
    Mention,
    Reply,
    Reaction,
    Announcement(Uuid),
}

#[derive(Clone, Debug)]
pub struct CommittedNotice {
    pub session_id: Uuid,
    pub room_id: Uuid,
    pub membership_id: Uuid,
    pub message_id: Option<Uuid>,
    pub message_seq: Option<Seq>,
    pub kind: NoticeKind,
    pub sender: String,
    pub excerpt: String,
}

pub struct SessionManager {
    api: ServerApiClient,
    instance_id: Uuid,
    policy: Policy,
    state: watch::Sender<Snapshot>,
    notices: broadcast::Sender<CommittedNotice>,
    receipts: broadcast::Sender<CommandReceipt>,
    revalidation: watch::Sender<()>,
    worker: Mutex<Option<Worker>>,
    cache_dir: PathBuf,
    cache: Arc<RwLock<Option<Cache>>>,
    outgoing: Arc<RwLock<Option<mpsc::Sender<Command>>>>,
}

impl SessionManager {
    pub async fn check_server(&self) -> Result<(), ClientError> {
        self.api.check_server().await
    }

    pub async fn change_initial_password(
        &self,
        input: ctalk_protocol::InitialPasswordChange,
    ) -> Result<(), ClientError> {
        self.api.change_initial_password(&input).await
    }

    pub fn new(
        api: ServerApiClient,
        instance_id: Uuid,
        policy: Policy,
        cache_dir: PathBuf,
    ) -> Self {
        let (state, _) = watch::channel(Snapshot::signed_out());
        Self {
            api,
            instance_id,
            policy,
            state,
            notices: broadcast::channel(128).0,
            receipts: broadcast::channel(128).0,
            revalidation: watch::channel(()).0,
            worker: Mutex::new(None),
            cache_dir,
            cache: Arc::new(RwLock::new(None)),
            outgoing: Arc::new(RwLock::new(None)),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.state.subscribe()
    }

    pub fn revalidate_after_resume(&self) {
        self.revalidation.send_replace(());
        diag::note(
            Level::Info,
            Module::Auth,
            Event::SessionRevalidationRequested,
        );
    }

    /// Reports presence for the current sign-in. The latest state is kept across socket reconnects.
    pub async fn set_away(&self, session_id: Uuid, away: bool) {
        let worker = self.worker.lock().await;
        if let Some(worker) = worker
            .as_ref()
            .filter(|worker| worker.session.session_id == session_id)
        {
            worker.away.send_if_modified(|current| {
                if *current == away {
                    return false;
                }
                *current = away;
                true
            });
        }
    }

    pub fn subscribe_notices(&self) -> broadcast::Receiver<CommittedNotice> {
        self.notices.subscribe()
    }

    pub fn accepts_notice(&self, notice: &CommittedNotice) -> bool {
        let snapshot = self.snapshot();
        snapshot.session_id == Some(notice.session_id)
            && snapshot.rooms.as_ref().is_some_and(|rooms| {
                rooms.rooms.iter().any(|room| {
                    room.room_id == notice.room_id && room.membership_id == notice.membership_id
                })
            })
    }

    pub fn notice_obsolete(&self, notice: &CommittedNotice) -> bool {
        let snapshot = self.snapshot();
        snapshot.session_id != Some(notice.session_id)
            || snapshot.rooms.as_ref().is_some_and(|rooms| {
                !rooms.rooms.iter().any(|room| {
                    room.room_id == notice.room_id && room.membership_id == notice.membership_id
                        && notice.message_seq.is_none_or(|seq| seq > room.read_state.last_read_message_seq)
                        && match notice.kind {
                            NoticeKind::Announcement(id) => room.announcement.as_ref()
                                .and_then(|announcement| announcement.announcement_id) == Some(id),
                            _ => true,
                        }
                })
            })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.borrow().clone()
    }

    pub async fn thread_page(
        &self, room: Uuid, target: ctalk_protocol::ThreadTarget, before: Option<Seq>,
    ) -> Result<Option<ctalk_protocol::ThreadPage>, ClientError> {
        let session = self.ready_session(false).await?;
        let (cache, epoch) = self.visible_cache(room)?;
        let page = self.api.thread_page(&session.session_token, room, target, before).await?;
        self.finish_session(session.session_id, ())?;
        if let Some(page) = &page {
            if page.room_id != room || page.thread.target != target
                || page.messages.len() > ctalk_protocol::THREAD_PAGE_SIZE {
                return Err(ClientError::Protocol);
            }
            if before.is_none() {
                let result = cache.write(epoch, storage::Change::ThreadPage(Box::new(page.clone()))).await?;
                if !result.changed {
                    let latest = self.cached_thread_page(room, target).await?;
                    return self.finish_session(session.session_id, latest);
                }
            }
        }
        if cache.epoch() != epoch {
            return Err(ClientError::Remote(ErrorCode::RoomNotFound));
        }
        if page.is_none() && before.is_none() {
            // The first reply may have arrived over WSS while this GET was in flight.
            let latest = self.cached_thread_page(room, target).await?;
            return self.finish_session(session.session_id, latest);
        }
        self.finish_session(session.session_id, page)
    }

    pub async fn cached_thread_page(
        &self, room: Uuid, target: ctalk_protocol::ThreadTarget,
    ) -> Result<Option<ctalk_protocol::ThreadPage>, ClientError> {
        let (cache, epoch) = self.visible_cache(room)?;
        let result = cache.thread_page(room, target).await?;
        let (current, current_epoch) = self.visible_cache(room)?;
        if current_epoch != epoch || !current.same_writer(&cache) {
            return Err(ClientError::Remote(ErrorCode::RoomNotFound));
        }
        Ok(result)
    }

    pub async fn announcement_history(
        &self, room: Uuid, before: Option<Seq>,
    ) -> Result<ctalk_protocol::AnnouncementPage, ClientError> {
        let session = self.ready_session(false).await?;
        let result = self.api.announcement_history(&session.session_token, room, before).await?;
        self.finish_session(session.session_id, result)
    }

    pub async fn cached_messages(
        &self,
        room: Uuid,
        before: Option<Seq>,
    ) -> Result<Vec<MessageView>, ClientError> {
        self.cached_message_window(room, before, 100).await
    }

    async fn cached_message_window(
        &self,
        room: Uuid,
        before: Option<Seq>,
        limit: usize,
    ) -> Result<Vec<MessageView>, ClientError> {
        let (cache, epoch) = self.visible_cache(room)?;
        let messages = cache.messages(room, before, limit).await?;
        if cache.epoch() != epoch
            || !self
                .cache
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|current| current.same_writer(&cache))
        {
            return Err(ClientError::Remote(ErrorCode::RoomNotFound));
        }
        Ok(messages)
    }

    pub async fn has_older_messages(&self, room: Uuid, before: Seq) -> Result<bool, ClientError> {
        if !self.cached_message_window(room, Some(before), 1).await?.is_empty() {
            return Ok(true);
        }
        if self.snapshot().phase != Phase::Ready {
            return Ok(false);
        }
        self.query(QueryKind::OlderExists { room, before }).await
    }

    pub async fn room_previews(&self) -> Result<Vec<RoomPreview>, ClientError> {
        let view = self.snapshot();
        let session_id = view.session_id.ok_or(ClientError::Network)?;
        let user = view.user.ok_or(ClientError::Network)?;
        let epoch = view.rooms.ok_or(ClientError::Network)?.membership_version;
        let cache = self
            .cache
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Network)?;
        if cache.epoch() != epoch {
            return Err(ClientError::Network);
        }
        let previews = cache.room_previews(user.user_id, epoch).await?;
        if cache.epoch() != epoch
            || self.snapshot().session_id != Some(session_id)
            || !self
                .cache
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|current| current.same_writer(&cache))
        {
            return Err(ClientError::Network);
        }
        Ok(previews)
    }

    pub async fn load_history(&self, room: Uuid, before: Seq) -> Result<MessagePage, ClientError> {
        self.query(QueryKind::History {
            room,
            boundary: before,
            after: false,
        })
        .await
    }

    pub async fn load_newer(&self, room: Uuid, after: Seq) -> Result<MessagePage, ClientError> {
        self.query(QueryKind::History {
            room,
            boundary: after,
            after: true,
        })
        .await
    }

    pub async fn context(&self, room: Uuid, message: Uuid) -> Result<MessageContext, ClientError> {
        self.query(QueryKind::Context { room, message }).await
    }

    pub async fn search(
        &self,
        room: Uuid,
        text: String,
        before: Option<Seq>,
    ) -> Result<SearchResult, ClientError> {
        self.query(QueryKind::Search { room, text, before }).await
    }

    pub async fn directory(&self) -> Result<Vec<UserView>, ClientError> {
        self.query(QueryKind::Directory).await
    }

    pub async fn cached_directory(&self) -> Result<Option<DirectorySnapshot>, ClientError> {
        let session_id = self.snapshot().session_id.ok_or(ClientError::Network)?;
        let cache = self
            .cache
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Network)?;
        let cached = cache.directory().await?;
        if self.snapshot().session_id != Some(session_id) {
            return Err(ClientError::Remote(ErrorCode::SessionRevoked));
        }
        Ok(cached.map(|(_, snapshot)| snapshot))
    }

    pub async fn own_poll_vote(&self, room: Uuid, message: Uuid) -> Result<Option<Uuid>, ClientError> {
        let session = self.ready_session(false).await?;
        self.api.own_poll_vote(&session.session_token, room, message).await
    }

    pub async fn own_poll_votes(&self, room: Uuid, message: Uuid) -> Result<Vec<Uuid>, ClientError> {
        let session = self.ready_session(false).await?;
        self.api.own_poll_votes(&session.session_token, room, message).await
    }

    pub async fn custom_content(
        &self, kind: ctalk_protocol::CustomContentKind,
    ) -> Result<Vec<ctalk_protocol::CustomEmoji>, ClientError> {
        let session = self.ready_session(false).await?;
        let catalog = self.api.custom_content(&session.session_token, kind).await?;
        self.finish_session(session.session_id, catalog)
    }

    pub async fn register_content(
        &self, kind: ctalk_protocol::CustomContentKind, name: &str, bytes: Vec<u8>,
    ) -> Result<ctalk_protocol::CustomEmoji, ClientError> {
        let session = self.ready_session(false).await?;
        let saved = self.api.register_content(&session.session_token, kind, name, bytes).await?;
        self.finish_session(session.session_id, saved)
    }

    pub async fn content_image(
        &self, kind: ctalk_protocol::CustomContentKind, name: &str,
    ) -> Result<Vec<u8>, ClientError> {
        let session = self.ready_session(false).await?;
        let image = self.api.content_image(&session.session_token, kind, name).await?;
        self.finish_session(session.session_id, image)
    }

    pub async fn set_avatar(&self, avatar: Option<String>) -> Result<(), ClientError> {
        let session = self.ready_session(false).await?;
        let cache = self
            .cache
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Network)?;
        self.api.set_avatar(&session.session_token, avatar).await?;
        self.refresh_avatar(session.session_id, &session.session_token, &cache).await
    }

    pub async fn save_avatar_original(
        &self, thumbnail: String, original: Vec<u8>,
    ) -> Result<bool, ClientError> {
        let session = self.ready_session(false).await?;
        let cache = self.cache.read().unwrap().clone().ok_or(ClientError::Network)?;
        let saved = match self.api.save_avatar_original(&session.session_token, &thumbnail, original).await {
            Ok(()) => true,
            Err(ClientError::Remote(ErrorCode::NotFound)) => {
                self.finish_session(session.session_id, ())?;
                self.api.set_avatar(&session.session_token, Some(thumbnail)).await?;
                false
            }
            Err(error) => return Err(error),
        };
        self.refresh_avatar(session.session_id, &session.session_token, &cache).await?;
        Ok(saved)
    }

    pub async fn save_cover_original(
        &self, room: Uuid, command_id: Uuid, thumbnail: String, original: Vec<u8>, retry: bool,
    ) -> Result<Option<CommandReceipt>, ClientError> {
        let session = self.ready_session(false).await?;
        if retry {
            match self.api.lookup(&session.session_token, command_id).await? {
                CommandLookup::Committed { receipt } | CommandLookup::Rejected { receipt } => {
                    return self.finish_session(session.session_id, Some(receipt));
                }
                CommandLookup::NotFound => {}
            }
        }
        let result = self.api.save_cover_original(&session.session_token, room, command_id, &thumbnail, original).await;
        self.finish_session(session.session_id, ())?;
        match result {
            Ok(receipt) => Ok(Some(receipt)),
            Err(ClientError::Remote(ErrorCode::NotFound)) => self.tracked_command(Command {
                command_id,
                room_id: Some(room),
                body: CommandBody::RoomCoverSet { jpeg: Some(thumbnail) },
            }, retry).await,
            Err(error) => Err(error),
        }
    }

    pub async fn profile_image(&self, id: Uuid, room: bool) -> Result<(String, Vec<u8>), ClientError> {
        let session = self.ready_session(false).await?;
        let image = self.api.profile_image(&session.session_token, id, room).await?;
        self.finish_session(session.session_id, image)
    }

    async fn refresh_avatar(
        &self, session_id: Uuid, token: &str, cache: &storage::Cache,
    ) -> Result<(), ClientError> {
        self.finish_session(session_id, ())?;
        let _ = sync::refresh_directory(&self.api, token, cache, &self.state).await;
        self.finish_session(session_id, ())
    }

    pub async fn upload_attachment(
        &self,
        room: Uuid,
        file: &ctalk_protocol::AttachmentView,
        stream: impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static,
    ) -> Result<ctalk_protocol::AttachmentView, ClientError> {
        let session = self.running_session().await?;
        let mut state = self.subscribe();
        // Creating a first direct room can invalidate the cached membership before upload starts.
        let phase = timeout(
            Duration::from_secs(12),
            state.wait_for(|view| {
                view.session_id != Some(session.session_id) || view.phase != Phase::Connecting
            }),
        )
        .await
        .map_err(|_| ClientError::Network)?
        .map_err(|_| ClientError::Network)?
        .phase;
        self.finish_session(session.session_id, ())?;
        if phase != Phase::Ready {
            return Err(ClientError::Network);
        }
        let saved = self
            .api
            .upload_attachment(&session.session_token, room, file, stream)
            .await?;
        self.finish_session(session.session_id, saved)
    }

    pub async fn fetch_attachment(
        &self,
        room: Uuid,
        file: &ctalk_protocol::AttachmentView,
        output: &mut (impl tokio::io::AsyncWrite + Unpin + Send),
        progress: impl FnMut(u64) + Send,
    ) -> Result<(), ClientError> {
        let session = self.ready_session(false).await?;
        self.api
            .fetch_attachment(&session.session_token, room, file, output, progress)
            .await?;
        self.finish_session(session.session_id, ())
    }

    pub async fn discard_attachment(&self, room: Uuid, id: Uuid) -> Result<(), ClientError> {
        let session = self.ready_session(false).await?;
        self.api.discard_attachment(&session.session_token, room, id).await?;
        self.finish_session(session.session_id, ())
    }

    pub async fn change_password(
        &self,
        input: ctalk_protocol::PasswordChange,
    ) -> Result<(), ClientError> {
        let session = self.ready_session(false).await?;
        self.api
            .change_password(&session.session_token, &input)
            .await?;
        self.finish_session(session.session_id, ())
    }

    pub async fn direct_room(
        &self,
        peer_user_id: Uuid,
    ) -> Result<Option<RoomSummary>, ClientError> {
        self.query(QueryKind::DirectRoom { peer_user_id }).await
    }

    pub async fn admin(
        &self,
        request: ctalk_protocol::AdminRequest,
    ) -> Result<serde_json::Value, ClientError> {
        let session = self.ready_session(true).await?;
        let reply = self.api.admin(&session.session_token, &request).await?;
        self.finish_session(session.session_id, reply)
    }

    async fn running_session(&self) -> Result<Arc<LoginResponse>, ClientError> {
        self.worker
            .lock()
            .await
            .as_ref()
            .map(|worker| worker.session.clone())
            .ok_or(ClientError::Network)
    }

    async fn ready_session(&self, admin: bool) -> Result<Arc<LoginResponse>, ClientError> {
        let session = self.running_session().await?;
        let view = self.snapshot();
        if view.phase != Phase::Ready || view.session_id != Some(session.session_id) {
            return Err(ClientError::Network);
        }
        if admin
            && !view
                .user
                .as_ref()
                .is_some_and(|user| user.role == ctalk_protocol::Role::Admin)
        {
            return Err(ClientError::Remote(ErrorCode::Forbidden));
        }
        Ok(session)
    }

    fn finish_session<T>(&self, session_id: Uuid, reply: T) -> Result<T, ClientError> {
        if self.snapshot().session_id != Some(session_id) {
            return Err(ClientError::Remote(ErrorCode::SessionRevoked));
        }
        Ok(reply)
    }

    pub async fn history_check(
        &self,
        key: ctalk_protocol::HistoryImportKey,
    ) -> Result<Option<ctalk_protocol::HistoryImportResult>, ClientError> {
        let session = self.ready_session(false).await?;
        let reply = self.api.history_check(&session.session_token, &key).await?;
        self.finish_session(session.session_id, reply)
    }

    pub async fn history_import(
        &self,
        request: ctalk_protocol::HistoryImportRequest,
    ) -> Result<ctalk_protocol::HistoryImportResult, ClientError> {
        let session = self.ready_session(false).await?;
        let reply = self
            .api
            .history_import(&session.session_token, &request)
            .await?;
        self.finish_session(session.session_id, reply)
    }

    pub async fn history_export(
        &self,
        room: Uuid,
    ) -> Result<ctalk_protocol::HistoryDocument, ClientError> {
        let session = self.ready_session(false).await?;
        let reply = self
            .api
            .history_export(&session.session_token, room)
            .await?;
        self.finish_session(session.session_id, reply)
    }

    async fn query<T: serde::de::DeserializeOwned>(
        &self,
        kind: QueryKind,
    ) -> Result<T, ClientError> {
        if self.snapshot().phase != Phase::Ready {
            return Err(ClientError::Network);
        }
        let sender = self
            .worker
            .lock()
            .await
            .as_ref()
            .map(|worker| worker.history.clone())
            .ok_or(ClientError::Network)?;
        let (done, result) = oneshot::channel();
        sender
            .try_send(QueryRequest { kind, done })
            .map_err(|_| ClientError::Network)?;
        let reply = timeout(Duration::from_secs(12), result)
            .await
            .map_err(|_| ClientError::Network)?
            .map_err(|_| ClientError::Network)??;
        serde_json::from_value(reply).map_err(|_| ClientError::Protocol)
    }

    fn visible_cache(&self, room: Uuid) -> Result<(Cache, Seq), ClientError> {
        let cache = self
            .cache
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Network)?;
        let rooms = self.snapshot().rooms.ok_or(ClientError::Network)?;
        if cache.epoch() != rooms.membership_version
            || !rooms.rooms.iter().any(|entry| entry.room_id == room)
        {
            return Err(ClientError::Remote(ErrorCode::RoomNotFound));
        }
        Ok((cache, rooms.membership_version))
    }

    pub async fn message(&self, room: Uuid, id: Uuid) -> Result<Option<MessageView>, ClientError> {
        let (cache, epoch) = self.visible_cache(room)?;
        let result = cache.message(room, id).await?;
        if cache.epoch() != epoch
            || !self
                .cache
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|current| current.same_writer(&cache))
        {
            return Err(ClientError::Network);
        }
        Ok(result)
    }

    pub async fn room_members(&self, room: Uuid) -> Result<Vec<MemberView>, ClientError> {
        let (cache, epoch) = self.visible_cache(room)?;
        let result = cache.members(room).await?;
        if cache.epoch() != epoch
            || !self
                .cache
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|current| current.same_writer(&cache))
        {
            return Err(ClientError::Network);
        }
        Ok(result)
    }

    pub async fn pending(&self, room: Uuid) -> Result<Vec<Pending>, ClientError> {
        let (cache, epoch) = self.visible_cache(room)?;
        let result = cache.pending(Some(room), false).await?;
        if cache.epoch() != epoch
            || !self
                .cache
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|current| current.same_writer(&cache))
        {
            return Err(ClientError::Network);
        }
        Ok(result)
    }

    pub async fn command(
        &self,
        room: Option<Uuid>,
        body: CommandBody,
    ) -> Result<Pending, ClientError> {
        self.queue_command(Command {
            command_id: Uuid::new_v4(),
            room_id: room,
            body,
        })
        .await
    }

    pub async fn tracked_command(
        &self,
        command: Command,
        retry: bool,
    ) -> Result<Option<CommandReceipt>, ClientError> {
        let session = self
            .worker
            .lock()
            .await
            .as_ref()
            .map(|worker| worker.session.clone())
            .ok_or(ClientError::Network)?;
        let session_id = Some(session.session_id);
        if self.snapshot().session_id != session_id {
            return Err(ClientError::Remote(ErrorCode::SessionRevoked));
        }
        let receipt_cache = if matches!(
            &command.body,
            CommandBody::ThreadMessageCreate { .. }
                | CommandBody::ThreadMessageEdit { .. }
                | CommandBody::ThreadMessageDelete { .. }
                | CommandBody::ThreadReadAdvance { .. }
                | CommandBody::ReactionSet { .. }
                | CommandBody::PollCreate { .. }
                | CommandBody::PollCreateAnonymous { .. }
                | CommandBody::PollCreateMultiple { .. }
                | CommandBody::PollChoiceSet { .. }
                | CommandBody::PollVote { .. }
                | CommandBody::PollClose { .. }
        ) {
            Some(self.visible_cache(command.room_id.ok_or(ClientError::Protocol)?)?)
        } else {
            None
        };
        let settle_receipt = |receipt: CommandReceipt| async {
            self.finish_session(session.session_id, ())?;
            if let Some((cache, epoch)) = &receipt_cache {
                // A socket ACK can arrive before the writer. A lookup can be the only ACK.
                let applied = cache
                    .write(*epoch, storage::Change::Receipt(Box::new(receipt.clone())))
                    .await?;
                if applied.changed {
                    self.state.send_if_modified(|view| {
                        if view.session_id != session_id {
                            return false;
                        }
                        view.cache_revision = view.cache_revision.wrapping_add(1);
                        true
                    });
                }
            }
            self.finish_session(session.session_id, Some(receipt))
        };
        let command_id = command.command_id;
        let lookup = || async {
            let outcome = self.api.lookup(&session.session_token, command_id).await?;
            if self.snapshot().session_id != session_id {
                return Err(ClientError::Remote(ErrorCode::SessionRevoked));
            }
            Ok(match outcome {
                CommandLookup::Committed { receipt } | CommandLookup::Rejected { receipt } => {
                    Some(receipt)
                }
                CommandLookup::NotFound => None,
            })
        };
        if retry {
            if let Some(receipt) = lookup().await? {
                return settle_receipt(receipt).await;
            }
        }
        let mut receipts = self.receipts.subscribe();
        self.queue_command(command).await?;
        let received = timeout(Duration::from_secs(4), async {
            while let Ok(receipt) = receipts.recv().await {
                if receipt.command_id == command_id {
                    return Some(receipt);
                }
            }
            None
        })
        .await;
        if self.snapshot().session_id != session_id {
            return Err(ClientError::Remote(ErrorCode::SessionRevoked));
        }
        if let Ok(Some(receipt)) = received {
            return settle_receipt(receipt).await;
        }
        match lookup().await {
            Ok(Some(receipt)) => settle_receipt(receipt).await,
            Err(error) if error.recoverable() => Ok(None),
            result => result,
        }
    }

    async fn queue_command(&self, command: Command) -> Result<Pending, ClientError> {
        let view = self.snapshot();
        if view.phase != Phase::Ready {
            return Err(ClientError::Network);
        }
        let user = view.user.ok_or(ClientError::Network)?;
        let rooms = view.rooms.ok_or(ClientError::Network)?;
        let membership_id = command
            .room_id
            .map(|id| {
                rooms
                    .rooms
                    .iter()
                    .find(|entry| entry.room_id == id)
                    .map(|entry| entry.membership_id)
                    .ok_or(ClientError::Remote(ErrorCode::RoomNotFound))
            })
            .transpose()?;
        let cache = self
            .cache
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Network)?;
        let sender = self
            .outgoing
            .read()
            .unwrap()
            .clone()
            .ok_or(ClientError::Network)?;
        let slot = sender
            .clone()
            .try_reserve_owned()
            .map_err(|_| ClientError::Network)?;
        let mut pending = Pending {
            command,
            user_id: user.user_id,
            membership_id,
            created_at: OffsetDateTime::now_utc()
                .format(&Rfc3339)
                .map_err(|_| ClientError::Protocol)?,
            delivery: Delivery::Pending,
            receipt: None,
        };
        cache
            .write(
                rooms.membership_version,
                storage::Change::Stage(Box::new(pending.clone())),
            )
            .await?;
        if sender.is_closed() {
            let _ = cache
                .write(cache.epoch(), storage::Change::MarkUnknown)
                .await;
            pending.delivery = Delivery::Unknown;
        } else {
            slot.send(pending.command.clone());
        }
        self.state
            .send_modify(|view| view.cache_revision = view.cache_revision.wrapping_add(1));
        Ok(pending)
    }

    async fn prepare_session(
        &self,
        session: &LoginResponse,
    ) -> Result<(OffsetDateTime, OffsetDateTime, Cache), ClientError> {
        let expires_at = parse_time(&session.expires_at)?;
        let absolute = parse_time(&session.absolute_expires_at)?;
        let scope = self.api.scope();
        let scope_key: String = Sha256::digest(scope.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let name = format!("{scope_key}-{}.sqlite3", session.user.user_id);
        let cache = Cache::open(
            self.cache_dir.join(name),
            scope.into(),
            session.user.user_id,
            200,
        )
        .await?;
        if let Err(error) = cache
            .write(cache.epoch(), storage::Change::MarkUnknown)
            .await
        {
            let _ = cache.shutdown().await;
            return Err(error.into());
        }
        Ok((expires_at, absolute, cache))
    }

    pub async fn sign_in(&self, login: String, password: String) -> Result<(), ClientError> {
        let mut worker = self.worker.lock().await;
        if worker
            .as_ref()
            .is_some_and(|worker| !worker.task.is_finished())
        {
            return Err(ClientError::Remote(ErrorCode::SessionActive));
        }
        let session = self
            .api
            .login(&LoginRequest {
                login,
                password,
                client_instance_id: self.instance_id,
            })
            .await?;
        let (expires_at, absolute, cache) = match self.prepare_session(&session).await {
            Ok(prepared) => prepared,
            Err(error) => {
                diag::emit(
                    Level::Error,
                    Module::Auth,
                    Event::SessionInitializationFailed,
                    Fields {
                        error_code: Some(error.code()),
                        failure: matches!(error, ClientError::Storage)
                            .then_some(diag::Failure::Storage),
                        ..Fields::default()
                    },
                );
                // The server has already committed the session.
                let _ = self.api.logout(&session.session_token).await;
                return Err(error);
            }
        };
        diag::note(Level::Info, Module::Auth, Event::SessionInitialized);
        *self.cache.write().unwrap() = Some(cache.clone());
        let active_cache = self.cache.clone();
        let outgoing = self.outgoing.clone();
        let (history, history_rx) = mpsc::channel(8);
        let (stop, stop_rx) = oneshot::channel();
        let (away, activity) = watch::channel(false);
        self.state.send_replace(Snapshot {
            phase: Phase::Connecting,
            user: Some(session.user.clone()),
            rooms: None,
            reason: None,
            certificate_changed: false,
            cache_revision: 0,
            directory_revision: 0,
            online_user_ids: Default::default(),
            away_user_ids: Default::default(),
            session_id: Some(session.session_id),
        });
        let api = self.api.clone();
        let policy = self.policy;
        let state = self.state.clone();
        let notices = self.notices.clone();
        let receipts = self.receipts.clone();
        let lease_wake = self.revalidation.subscribe();
        let socket_wake = self.revalidation.subscribe();
        let session = Arc::new(session);
        let active_session = session.clone();
        let task = tokio::spawn(async move {
            let session = active_session;
            let token = session.session_token.as_str();
            let (phase, reason, result) = tokio::select! {
                biased;
                _ = stop_rx => {
                    // Dropping the receiver loop releases its physical socket before revocation.
                    let result = match api.logout(token).await {
                        Err(error) if error.session_ended() => Ok(()),
                        result => result,
                    };
                    (Phase::SignedOut, None, result)
                }
                reason = maintain_lease(&api, token, expires_at, absolute, lease_wake) => (Phase::Ended, Some(reason), Ok(())),
                reason = maintain_socket(&api, &session, &state, policy, &cache, history_rx, &outgoing, &notices, &receipts, socket_wake, activity) => {
                    let phase = match reason {
                        ErrorCode::AuthRequired | ErrorCode::SessionExpired | ErrorCode::SessionRevoked => Phase::Ended,
                        _ => Phase::Blocked,
                    };
                    if phase == Phase::Blocked && reason != ErrorCode::SessionActive && !state.borrow().certificate_changed {
                        let _ = api.logout(token).await;
                    }
                    (phase, Some(reason), Ok(()))
                }
            };
            outgoing.write().unwrap().take();
            active_cache.write().unwrap().take();
            let _ = cache
                .write(cache.epoch(), storage::Change::MarkUnknown)
                .await;
            let _ = cache.shutdown().await;
            let certificate_changed = state.borrow().certificate_changed;
            state.send_replace(Snapshot {
                phase,
                reason,
                certificate_changed,
                ..Snapshot::signed_out()
            });
            result
        });
        *worker = Some(Worker {
            stop,
            task,
            history,
            session,
            away,
        });
        Ok(())
    }

    pub async fn logout(&self) -> Result<(), ClientError> {
        let mut worker = self.worker.lock().await;
        let result = if let Some(worker) = worker.take() {
            self.state.send_modify(|view| view.session_id = None);
            let _ = worker.stop.send(());
            worker.task.await.map_err(|_| ClientError::Protocol)?
        } else {
            Ok(())
        };
        self.state.send_replace(Snapshot::signed_out());
        result
    }
}

fn parse_time(value: &str) -> Result<OffsetDateTime, ClientError> {
    OffsetDateTime::parse(value, &Rfc3339).map_err(|_| ClientError::Protocol)
}

fn remaining(deadline: OffsetDateTime) -> Duration {
    (deadline - OffsetDateTime::now_utc())
        .try_into()
        .unwrap_or(Duration::ZERO)
}

async fn maintain_lease(
    api: &ServerApiClient,
    token: &str,
    mut expires: OffsetDateTime,
    absolute: OffsetDateTime,
    mut wake: watch::Receiver<()>,
) -> ErrorCode {
    let mut retry = None;
    let mut backoff = Duration::from_secs(1);
    loop {
        let time_left = remaining(expires.min(absolute));
        let wait = retry.unwrap_or(if expires >= absolute {
            time_left
        } else {
            time_left / 2
        });
        tokio::select! {
            _ = sleep(wait) => (),
            Ok(()) = wake.changed() => (),
        }
        // Probe the server even if the local lease looks expired. A lost response may have renewed it.
        let error = match api.renew(token).await {
            Ok(Lease {
                expires_at,
                absolute_expires_at,
            }) => match (parse_time(&expires_at), parse_time(&absolute_expires_at)) {
                (Ok(next), Ok(cap)) if next >= expires && next <= absolute && cap == absolute => {
                    expires = next;
                    diag::note(Level::Info, Module::Auth, Event::LeaseRenewed);
                    if !remaining(next).is_zero() {
                        retry = None;
                        backoff = Duration::from_secs(1);
                        continue;
                    }
                    ClientError::Network
                }
                _ => ClientError::Protocol,
            },
            Err(error) if error.session_ended() => return error.code(),
            Err(error) => error,
        };
        diag::emit(
            Level::Warn,
            Module::Auth,
            Event::LeaseRenewalRetry,
            Fields {
                error_code: Some(error.code()),
                duration_ms: Some(backoff.as_millis() as u64),
                ..Fields::default()
            },
        );
        retry = Some(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

async fn maintain_socket(
    api: &ServerApiClient,
    session: &LoginResponse,
    state: &watch::Sender<Snapshot>,
    policy: Policy,
    cache: &Cache,
    mut history: mpsc::Receiver<QueryRequest>,
    outgoing: &RwLock<Option<mpsc::Sender<Command>>>,
    notices: &broadcast::Sender<CommittedNotice>,
    receipts: &broadcast::Sender<CommandReceipt>,
    mut wake: watch::Receiver<()>,
    activity: watch::Receiver<bool>,
) -> ErrorCode {
    let mut backoff = policy.backoff_min;
    loop {
        let request_id = Uuid::new_v4();
        let fields = Fields {
            request_id: Some(request_id),
            ..Fields::default()
        };
        diag::emit(Level::Info, Module::Ws, Event::SocketConnecting, fields);
        let started = std::time::Instant::now();
        let running = async {
            match timeout(
                policy.connect_timeout,
                api.open_socket(&session.session_token, session.session_id, request_id),
            )
            .await
            {
                Ok(Ok((socket, epoch, online_user_ids, away_user_ids))) => {
                    let presence = away_user_ids
                        .as_ref()
                        .map(|away| (activity.clone(), away.contains(&session.user.user_id)));
                    state.send_modify(|view| {
                        view.online_user_ids = online_user_ids.into_iter().collect();
                        view.away_user_ids = away_user_ids
                            .into_iter()
                            .flatten()
                            .filter(|id| view.online_user_ids.contains(id))
                            .collect();
                    });
                    diag::emit(
                        Level::Info,
                        Module::Ws,
                        Event::SocketReady,
                        Fields {
                            duration_ms: diag::elapsed(started),
                            ..fields
                        },
                    );
                    let error = sync::drive(
                        api,
                        &session.session_token,
                        socket,
                        cache,
                        epoch,
                        state,
                        policy,
                        &mut history,
                        outgoing,
                        notices,
                        receipts,
                        presence,
                    )
                    .await;
                    if state.borrow().phase == Phase::Ready {
                        backoff = policy.backoff_min;
                    }
                    (error, None)
                }
                Ok(Err(error)) => (error, None),
                Err(_) => (ClientError::Network, Some(diag::Failure::Timeout)),
            }
        };
        let stopped = tokio::select! {
            biased;
            Ok(()) = wake.changed() => None,
            result = running => Some(result),
        };
        let resumed = stopped.is_none();
        outgoing.write().unwrap().take();
        if let Some((error, failure)) = stopped {
            let certificate_changed = matches!(
                error,
                ClientError::Login {
                    failure: LoginFailure::TlsChanged,
                    ..
                }
            );
            diag::emit(
                Level::Warn,
                Module::Ws,
                Event::SocketLost,
                Fields {
                    error_code: Some(error.code()),
                    failure: if certificate_changed {
                        Some(diag::Failure::TlsChanged)
                    } else {
                        failure
                    },
                    duration_ms: diag::elapsed(started),
                    ..fields
                },
            );
            if certificate_changed {
                state.send_modify(|view| view.certificate_changed = true);
                return error.code();
            }
            if !error.recoverable() {
                return error.code();
            }
        } else {
            diag::note(Level::Info, Module::Ws, Event::SocketRevalidating);
        }
        state.send_modify(|view| view.phase = Phase::Reconnecting);
        if let Ok(result) = cache
            .write(cache.epoch(), storage::Change::MarkUnknown)
            .await
        {
            if result.changed {
                state.send_modify(|view| view.cache_revision = view.cache_revision.wrapping_add(1));
            }
        }
        if resumed {
            backoff = policy.backoff_min;
            continue;
        }
        let jitter = 0.5 + fastrand::f64() * 0.5;
        let delay = backoff.mul_f64(jitter);
        diag::emit(
            Level::Info,
            Module::Ws,
            Event::SocketRetry,
            Fields {
                duration_ms: Some(delay.as_millis() as u64),
                ..Fields::default()
            },
        );
        tokio::select! {
            _ = sleep(delay) => (),
            Ok(()) = wake.changed() => (),
        }
        backoff = backoff.saturating_mul(2).min(policy.backoff_max);
    }
}
