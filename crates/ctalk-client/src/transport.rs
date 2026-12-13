use crate::diagnostics::{self as diag, Event, Failure, Fields, Level, Method, Module, Route};
use ctalk_protocol::{
    AdminAudit, AdminError, AdminPage, AdminRequest, AdminResource, AdminRoom, AdminSession,
    AdminStatus, AdminUser, BatchSyncRequest, BatchSyncResponse, DirectorySnapshot, Discovery,
    ErrorBody, ErrorCode, Lease, LoginRequest, LoginResponse, MessagePage, RoomSnapshot,
    RoomSummary, Rooms, Seq, ServerFrame, DIRECTORY_PATH, DIRECT_ROOM_PATH, DISCOVERY_PATH,
    FRAME_LIMIT, LOGIN_PATH, RENEW_PATH, REQUEST_ID_HEADER, ROOMS_PATH, SESSION_PATH, SUBPROTOCOL,
    SYNC_PATH, VERSION, WS_PATH,
};
use ctalk_protocol::{InitialPasswordChange, Organization, INITIAL_PASSWORD_PATH};
use futures_util::{SinkExt, StreamExt};
use reqwest::{header, Client, RequestBuilder, Response, StatusCode, Url};
use rustls::{ClientConfig, RootCertStore};
use serde::de::DeserializeOwned;
use std::{
    error::Error as StdError,
    fmt, io,
    ops::Deref,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig, Error, Message},
    Connector, MaybeTlsStream, WebSocketStream,
};
use uuid::Uuid;

mod probe;
mod trust;
pub use probe::{ProbeReport, ProbeStep};
pub use trust::{certificate_fingerprint, inspect_certificate};
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Debug)]
pub enum ClientError {
    Configuration,
    InvalidCertificate,
    Network,
    Protocol,
    Storage,
    Remote(ErrorCode),
    Login {
        stage: LoginStage,
        failure: LoginFailure,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginStage {
    Discovery,
    Authentication,
    PasswordChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginFailure {
    Timeout,
    Dns,
    Connection,
    Network,
    TlsUntrusted,
    TlsName,
    TlsTime,
    TlsChanged,
    Tls,
    HttpStatus(u16),
    InvalidResponse,
}

impl LoginStage {
    fn failed(self, failure: LoginFailure) -> ClientError {
        ClientError::Login {
            stage: self,
            failure,
        }
    }
}

impl ClientError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Configuration | Self::InvalidCertificate => ErrorCode::InvalidRequest,
            Self::Network => ErrorCode::Unavailable,
            Self::Protocol => ErrorCode::Unknown,
            Self::Storage => ErrorCode::Unknown,
            Self::Remote(code) => *code,
            Self::Login { failure, .. } => match failure {
                LoginFailure::InvalidResponse => ErrorCode::Unknown,
                LoginFailure::HttpStatus(status) if *status < 500 => ErrorCode::Unknown,
                _ => ErrorCode::Unavailable,
            },
        }
    }

    pub(crate) fn session_ended(&self) -> bool {
        matches!(
            self.code(),
            ErrorCode::AuthRequired | ErrorCode::SessionExpired | ErrorCode::SessionRevoked
        )
    }

    pub(crate) fn recoverable(&self) -> bool {
        self.code() == ErrorCode::Unavailable
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.code())
    }
}

impl std::error::Error for ClientError {}

#[derive(Clone)]
pub struct ServerApiClient {
    base: Url,
    http: Client,
    tls: Arc<ClientConfig>,
}

impl ServerApiClient {
    pub(crate) async fn own_poll_vote(&self, token: &str, room: Uuid, message: Uuid) -> Result<Option<Uuid>, ClientError> {
        let path = format!("/api/v1/rooms/{room}/messages/{message}/poll/vote");
        json(self.http.get(self.url(&path)).bearer_auth(token)).await
    }

    pub(crate) async fn own_poll_votes(&self, token: &str, room: Uuid, message: Uuid) -> Result<Vec<Uuid>, ClientError> {
        let path = format!("/api/v1/rooms/{room}/messages/{message}/poll/votes");
        json(self.http.get(self.url(&path)).bearer_auth(token)).await
    }

    pub(crate) async fn custom_content(
        &self, token: &str, kind: ctalk_protocol::CustomContentKind,
    ) -> Result<Vec<ctalk_protocol::CustomEmoji>, ClientError> {
        json(self.http.get(self.url(kind.path())).bearer_auth(token)).await
    }

    pub(crate) async fn register_content(
        &self, token: &str, kind: ctalk_protocol::CustomContentKind, name: &str, bytes: Vec<u8>,
    ) -> Result<ctalk_protocol::CustomEmoji, ClientError> {
        if bytes.len() > kind.max_bytes() {
            return Err(ClientError::Remote(ErrorCode::PayloadTooLarge));
        }
        let url = self.content_url(kind, name)?;
        json(self.http.put(url).bearer_auth(token).body(bytes)).await
    }

    pub(crate) async fn content_image(
        &self, token: &str, kind: ctalk_protocol::CustomContentKind, name: &str,
    ) -> Result<Vec<u8>, ClientError> {
        let mut response = response(self.http.get(self.content_url(kind, name)?).bearer_auth(token)).await?.response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| ClientError::Network)? {
            if bytes.len() + chunk.len() > kind.max_bytes() {
                return Err(ClientError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    fn content_url(&self, kind: ctalk_protocol::CustomContentKind, name: &str) -> Result<Url, ClientError> {
        if !ctalk_protocol::valid_custom_emoji_name(name) {
            return Err(ClientError::Remote(ErrorCode::InvalidRequest));
        }
        Ok(self.url(&format!("{}/{name}", kind.path())))
    }

    pub(crate) async fn upload_attachment(
        &self, token: &str, room: Uuid, file: &ctalk_protocol::AttachmentView,
        stream: impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send + 'static,
    ) -> Result<ctalk_protocol::AttachmentView, ClientError> {
        let path = ctalk_protocol::attachment_path(room, file.attachment_id);
        let mut url = self.url(&path);
        url.query_pairs_mut().append_pair("name", &file.name)
            .append_pair("sizeBytes", &String::from(file.size_bytes));
        let request = self.http.put(url).bearer_auth(token)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, file.size_bytes.0.to_string())
            .timeout(Duration::from_secs(3600))
            .body(reqwest::Body::wrap_stream(stream));
        let saved: ctalk_protocol::AttachmentView = json(request).await?;
        if saved.attachment_id != file.attachment_id || saved.name != file.name || saved.size_bytes != file.size_bytes {
            return Err(ClientError::Protocol);
        }
        Ok(saved)
    }

    pub(crate) async fn fetch_attachment(
        &self, token: &str, room: Uuid, file: &ctalk_protocol::AttachmentView,
        output: &mut (impl tokio::io::AsyncWrite + Unpin + Send), mut progress: impl FnMut(u64) + Send,
    ) -> Result<(), ClientError> {
        use tokio::io::AsyncWriteExt;
        let path = ctalk_protocol::attachment_path(room, file.attachment_id);
        let request = self.http.get(self.url(&path)).bearer_auth(token).timeout(Duration::from_secs(3600));
        let mut response = response(request).await?.response;
        let size = u64::try_from(file.size_bytes.0).map_err(|_| ClientError::Protocol)?;
        if response.content_length() != Some(size) {
            return Err(ClientError::Protocol);
        }
        let mut received = 0;
        let mut reported = 0;
        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(30), response.chunk()).await
            .map_err(|_| ClientError::Network)?.map_err(|_| ClientError::Network)? {
            received += chunk.len() as u64;
            if received > size { return Err(ClientError::Protocol); }
            output.write_all(&chunk).await.map_err(|_| ClientError::Storage)?;
            if received == size || received - reported >= 256 * 1024 {
                reported = received;
                progress(received);
            }
        }
        if received != size { return Err(ClientError::Network); }
        output.flush().await.map_err(|_| ClientError::Storage)
    }

    pub(crate) async fn discard_attachment(&self, token: &str, room: Uuid, id: Uuid) -> Result<(), ClientError> {
        let path = ctalk_protocol::attachment_path(room, id);
        response(self.http.delete(self.url(&path)).bearer_auth(token)).await?;
        Ok(())
    }

    pub(crate) async fn admin(
        &self,
        token: &str,
        request: &AdminRequest,
    ) -> Result<serde_json::Value, ClientError> {
        async fn read<T: DeserializeOwned + serde::Serialize>(
            request: RequestBuilder,
        ) -> Result<serde_json::Value, ClientError> {
            serde_json::to_value(json::<T>(request).await?).map_err(|_| ClientError::Protocol)
        }

        let path = |resource: &str| self.url(&format!("/api/v1/admin/{resource}"));
        let mutation = match request {
            AdminRequest::Status => {
                return read::<AdminStatus>(self.http.get(path("status")).bearer_auth(token)).await
            }
            AdminRequest::List { resource, cursor } => {
                let mut url = path(resource.path());
                if let Some(cursor) = cursor {
                    url.query_pairs_mut().append_pair("cursor", cursor);
                }
                let get = self.http.get(url).bearer_auth(token);
                return match resource {
                    AdminResource::Users => read::<AdminPage<AdminUser>>(get).await,
                    AdminResource::Sessions => read::<AdminPage<AdminSession>>(get).await,
                    AdminResource::Rooms => read::<AdminPage<AdminRoom>>(get).await,
                    AdminResource::Audit => read::<AdminPage<AdminAudit>>(get).await,
                    AdminResource::Errors => read::<AdminPage<AdminError>>(get).await,
                };
            }
            AdminRequest::UpdateUser { user_id, changes } => self
                .http
                .patch(path(&format!("users/{user_id}")))
                .json(changes),
            AdminRequest::CreateUser { user } => {
                return read::<AdminUser>(
                    self.http.post(path("users")).bearer_auth(token).json(user),
                )
                .await
            }
            AdminRequest::ResetPassword { user_id, changes } => self
                .http
                .post(path(&format!("users/{user_id}/password")))
                .json(changes),
            AdminRequest::Organizations => {
                return read::<Vec<Organization>>(
                    self.http.get(path("organizations")).bearer_auth(token),
                )
                .await
            }
            AdminRequest::CreateOrganization { organization } => {
                return read::<Organization>(
                    self.http
                        .post(path("organizations"))
                        .bearer_auth(token)
                        .json(organization),
                )
                .await
            }
            AdminRequest::UpdateOrganization {
                organization_id,
                organization,
            } => {
                return read::<Organization>(
                    self.http
                        .put(path(&format!("organizations/{organization_id}")))
                        .bearer_auth(token)
                        .json(organization),
                )
                .await
            }
            AdminRequest::DeleteOrganization {
                organization_id,
                changes,
            } => self
                .http
                .delete(path(&format!("organizations/{organization_id}")))
                .json(changes),
            AdminRequest::RevokeSession { session_id } => {
                self.http.delete(path(&format!("sessions/{session_id}")))
            }
            AdminRequest::UpdateRoom { room_id, changes } => self
                .http
                .patch(path(&format!("rooms/{room_id}")))
                .json(changes),
        };
        if response(mutation.bearer_auth(token)).await?.status() != reqwest::StatusCode::NO_CONTENT
        {
            return Err(ClientError::Protocol);
        }
        Ok(serde_json::Value::Null)
    }

    pub async fn lookup(
        &self,
        token: &str,
        id: Uuid,
    ) -> Result<ctalk_protocol::CommandLookup, ClientError> {
        json(
            self.http
                .get(self.url(&format!("/api/v1/commands/{id}")))
                .bearer_auth(token),
        )
        .await
    }
    pub async fn users(&self, token: &str) -> Result<Vec<ctalk_protocol::UserView>, ClientError> {
        json(self.http.get(self.url("/api/v1/users")).bearer_auth(token)).await
    }
    pub async fn search(
        &self,
        token: &str,
        room: Uuid,
        q: &str,
        before: Option<Seq>,
    ) -> Result<ctalk_protocol::SearchResult, ClientError> {
        let mut url = self.url(&format!("/api/v1/rooms/{room}/messages/search"));
        url.query_pairs_mut().append_pair("q", q);
        if let Some(before) = before {
            url.query_pairs_mut()
                .append_pair("beforeMessageSeq", &String::from(before));
        }
        json(self.http.get(url).bearer_auth(token)).await
    }
    pub async fn context(
        &self,
        token: &str,
        room: Uuid,
        id: Uuid,
    ) -> Result<ctalk_protocol::MessageContext, ClientError> {
        json(
            self.http
                .get(self.url(&format!("/api/v1/rooms/{room}/messages/{id}/context?chronological=true")))
                .bearer_auth(token),
        )
        .await
    }
    pub async fn newer(
        &self,
        token: &str,
        room: Uuid,
        after: Seq,
    ) -> Result<MessagePage, ClientError> {
        let mut url = self.url(&format!("/api/v1/rooms/{room}/messages"));
        url.query_pairs_mut()
            .append_pair("chronological", "true")
            .append_pair("afterMessageSeq", &String::from(after));
        json(self.http.get(url).bearer_auth(token)).await
    }
    pub fn new(server_url: &str, ca_pem: Option<&[u8]>) -> Result<Self, ClientError> {
        let base = server_origin(server_url)?;
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if let Some(pem) = ca_pem {
            let certs = rustls_pemfile::certs(&mut io::Cursor::new(pem))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| certificate_error())?;
            if certs.is_empty() {
                return Err(certificate_error());
            }
            let count = certs.len() as u64;
            for cert in certs {
                roots.add(cert).map_err(|_| certificate_error())?;
            }
            diag::emit(
                Level::Info,
                Module::Tls,
                Event::CaCertificateParsed,
                Fields {
                    count: Some(count),
                    ..Fields::default()
                },
            );
        }
        let tls =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| ClientError::Configuration)?
                .with_root_certificates(roots)
                .with_no_client_auth();
        Self::with_tls(base, tls)
    }

    pub fn new_pinned(server_url: &str, certificate: &[u8]) -> Result<Self, ClientError> {
        let base = server_origin(server_url)?;
        let tls = trust::tls(Some(certificate))?;
        Self::with_tls(base, tls)
    }

    fn with_tls(base: Url, tls: ClientConfig) -> Result<Self, ClientError> {
        let http = Client::builder()
            .tls_backend_preconfigured(tls.clone())
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(HTTP_TIMEOUT)
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|_| {
                diag::emit(
                    Level::Warn,
                    Module::Http,
                    Event::HttpClientCreated,
                    Fields {
                        failure: Some(Failure::Configuration),
                        ..Fields::default()
                    },
                );
                ClientError::Configuration
            })?;
        diag::note(Level::Info, Module::Http, Event::HttpClientCreated);
        Ok(Self {
            base,
            http,
            tls: Arc::new(tls),
        })
    }

    fn url(&self, path: &str) -> Url {
        self.base.join(path).expect("static absolute v1 API path")
    }

    pub(crate) fn scope(&self) -> &str {
        self.base.as_str()
    }

    pub fn configured_origin(&self) -> &str {
        self.scope()
    }

    pub async fn sync(
        &self,
        token: &str,
        input: &BatchSyncRequest,
    ) -> Result<BatchSyncResponse, ClientError> {
        json(
            self.http
                .post(self.url(SYNC_PATH))
                .bearer_auth(token)
                .json(input),
        )
        .await
    }

    pub async fn thread_page(
        &self, token: &str, room: Uuid, target: ctalk_protocol::ThreadTarget,
        before: Option<ctalk_protocol::Seq>,
    ) -> Result<Option<ctalk_protocol::ThreadPage>, ClientError> {
        let ctalk_protocol::ThreadTarget::Announcement(id) = target;
        let mut url = self.url(&format!("/api/v1/rooms/{room}/threads/announcement/{id}"));
        if let Some(before) = before {
            url.query_pairs_mut().append_pair("before", &String::from(before));
        }
        json(self.http.get(url).bearer_auth(token)).await
    }

    pub(crate) async fn announcement_history(
        &self, token: &str, room: Uuid, before: Option<ctalk_protocol::Seq>,
    ) -> Result<ctalk_protocol::AnnouncementPage, ClientError> {
        let mut url = self.url(&format!("/api/v1/rooms/{room}/announcements"));
        if let Some(before) = before {
            url.query_pairs_mut().append_pair("before", &String::from(before));
        }
        json(self.http.get(url).bearer_auth(token)).await
    }

    pub(crate) async fn timeline_snapshot(&self, token: &str, room: Uuid) -> Result<RoomSnapshot, ClientError> {
        json(self.http.get(self.url(&format!("/api/v1/rooms/{room}/snapshot?chronological=true"))).bearer_auth(token)).await
    }

    pub async fn snapshot(&self, token: &str, room: Uuid) -> Result<RoomSnapshot, ClientError> {
        json(
            self.http
                .get(self.url(&format!("/api/v1/rooms/{room}/snapshot")))
                .bearer_auth(token),
        )
        .await
    }

    pub async fn history(
        &self,
        token: &str,
        room: Uuid,
        before: Seq,
    ) -> Result<MessagePage, ClientError> {
        self.history_page(token, room, before, None).await
    }

    pub(crate) async fn history_page(
        &self,
        token: &str,
        room: Uuid,
        before: Seq,
        limit: Option<usize>,
    ) -> Result<MessagePage, ClientError> {
        let mut url = self.url(&format!("/api/v1/rooms/{room}/messages"));
        url.query_pairs_mut()
            .append_pair("chronological", "true")
            .append_pair("beforeMessageSeq", &String::from(before));
        if let Some(limit) = limit {
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
        }
        json(self.http.get(url).bearer_auth(token)).await
    }

    pub async fn check_server(&self) -> Result<(), ClientError> {
        let versions: Discovery = login_json(
            self.http.get(self.url(DISCOVERY_PATH)),
            LoginStage::Discovery,
        )
        .await?;
        if !versions.versions.contains(&VERSION) {
            return Err(ClientError::Remote(ErrorCode::UnsupportedVersion));
        }
        Ok(())
    }

    pub async fn login(&self, input: &LoginRequest) -> Result<LoginResponse, ClientError> {
        self.check_server().await?;
        login_json(
            self.http.post(self.url(LOGIN_PATH)).json(input),
            LoginStage::Authentication,
        )
        .await
    }

    pub(crate) async fn history_export(
        &self,
        token: &str,
        room: Uuid,
    ) -> Result<ctalk_protocol::HistoryDocument, ClientError> {
        json(
            self.http
                .get(self.url(&format!("/api/v1/rooms/{room}/history/export")))
                .bearer_auth(token)
                .timeout(Duration::from_secs(90)),
        )
        .await
    }

    pub(crate) async fn history_check(
        &self,
        token: &str,
        key: &ctalk_protocol::HistoryImportKey,
    ) -> Result<Option<ctalk_protocol::HistoryImportResult>, ClientError> {
        json(
            self.http
                .post(self.url(ctalk_protocol::HISTORY_CHECK_PATH))
                .bearer_auth(token)
                .json(key),
        )
        .await
    }

    pub(crate) async fn history_import(
        &self,
        token: &str,
        request: &ctalk_protocol::HistoryImportRequest,
    ) -> Result<ctalk_protocol::HistoryImportResult, ClientError> {
        json(
            self.http
                .post(self.url(ctalk_protocol::HISTORY_IMPORT_PATH))
                .bearer_auth(token)
                .json(request)
                .timeout(Duration::from_secs(90)),
        )
        .await
    }

    pub async fn change_initial_password(
        &self,
        input: &InitialPasswordChange,
    ) -> Result<(), ClientError> {
        let request = self.http.post(self.url(INITIAL_PASSWORD_PATH)).json(input);
        let stage = LoginStage::PasswordChange;
        if login_response(request, stage).await?.status() != StatusCode::NO_CONTENT {
            return Err(stage.failed(LoginFailure::InvalidResponse));
        }
        Ok(())
    }

    pub async fn rooms(&self, token: &str) -> Result<Rooms, ClientError> {
        json(self.http.get(self.url(ROOMS_PATH)).bearer_auth(token)).await
    }

    pub(crate) async fn change_password(
        &self,
        token: &str,
        input: &ctalk_protocol::PasswordChange,
    ) -> Result<(), ClientError> {
        let request = self
            .http
            .put(self.url(INITIAL_PASSWORD_PATH))
            .bearer_auth(token)
            .json(input);
        response(request).await?;
        Ok(())
    }

    pub async fn direct_room(
        &self,
        token: &str,
        peer_user_id: Uuid,
    ) -> Result<Option<RoomSummary>, ClientError> {
        let mut url = self.url(DIRECT_ROOM_PATH);
        url.query_pairs_mut()
            .append_pair("peerUserId", &peer_user_id.to_string());
        json(self.http.get(url).bearer_auth(token)).await
    }

    pub(crate) async fn save_avatar_original(
        &self, token: &str, thumbnail: &str, original: Vec<u8>,
    ) -> Result<(), ClientError> {
        response(self.profile_upload(token, ctalk_protocol::PROFILE_AVATAR_UPLOAD_PATH, thumbnail, original)).await?;
        Ok(())
    }

    pub(crate) async fn save_cover_original(
        &self, token: &str, room: Uuid, command: Uuid, thumbnail: &str, original: Vec<u8>,
    ) -> Result<ctalk_protocol::CommandReceipt, ClientError> {
        let path = format!("/api/v1/rooms/{room}/cover/original/{command}");
        json(self.profile_upload(token, &path, thumbnail, original)).await
    }

    fn profile_upload(&self, token: &str, path: &str, thumbnail: &str, original: Vec<u8>) -> RequestBuilder {
        let body = [thumbnail.as_bytes(), b"\n", &original].concat();
        self.http.put(self.url(path)).bearer_auth(token).body(body).timeout(Duration::from_secs(30))
    }

    pub(crate) async fn profile_image(
        &self, token: &str, id: Uuid, room: bool,
    ) -> Result<(String, Vec<u8>), ClientError> {
        let path = if room {
            format!("/api/v1/rooms/{id}/cover/original")
        } else {
            format!("/api/v1/directory/members/{id}/avatar/original")
        };
        let mut response = response(self.http.get(self.url(&path)).bearer_auth(token)).await?.response;
        let media = response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok())
            .filter(|media| matches!(*media, "image/jpeg" | "image/png" | "image/webp"))
            .ok_or(ClientError::Protocol)?.to_owned();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| ClientError::Network)? {
            if bytes.len() + chunk.len() > ctalk_protocol::PROFILE_IMAGE_MAX_BYTES {
                return Err(ClientError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok((media, bytes))
    }

    pub(crate) async fn set_avatar(
        &self,
        token: &str,
        avatar: Option<String>,
    ) -> Result<(), ClientError> {
        response(
            self.http
                .put(self.url(ctalk_protocol::PROFILE_AVATAR_PATH))
                .bearer_auth(token)
                .json(&avatar),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn directory_snapshot(
        &self,
        token: &str,
        etag: Option<&str>,
    ) -> Result<Option<(String, DirectorySnapshot)>, ClientError> {
        let mut request = self.http.get(self.url(DIRECTORY_PATH)).bearer_auth(token);
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let result = send(request).await.map_err(|_| ClientError::Network)?;
        if matches!(
            result.status(),
            StatusCode::NOT_MODIFIED | StatusCode::NOT_FOUND
        ) {
            let hit = result.status() == StatusCode::NOT_MODIFIED && etag.is_some();
            diag::emit(
                if hit { Level::Info } else { Level::Debug },
                Module::Http,
                Event::DirectoryCache,
                Fields {
                    to: Some(if hit {
                        diag::State::Hit
                    } else {
                        diag::State::Miss
                    }),
                    ..result.fields
                },
            );
            return Ok(None);
        }
        let result = checked_response(result).await?;
        let etag = result
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .ok_or(ClientError::Protocol)?
            .to_owned();
        let snapshot = result.json().await.map_err(|_| ClientError::Protocol)?;
        Ok(Some((etag, snapshot)))
    }

    pub async fn renew(&self, token: &str) -> Result<Lease, ClientError> {
        json(self.http.post(self.url(RENEW_PATH)).bearer_auth(token)).await
    }

    pub async fn logout(&self, token: &str) -> Result<(), ClientError> {
        response(self.http.delete(self.url(SESSION_PATH)).bearer_auth(token)).await?;
        Ok(())
    }

    pub(crate) async fn open_socket(
        &self,
        token: &str,
        session_id: Uuid,
        request_id: Uuid,
    ) -> Result<(Socket, Seq, Vec<Uuid>, Option<Vec<Uuid>>), ClientError> {
        let mut address = self.url(WS_PATH);
        address
            .set_scheme("wss")
            .map_err(|_| ClientError::Configuration)?;
        let mut request = address
            .as_str()
            .into_client_request()
            .map_err(|_| ClientError::Protocol)?;
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {token}")
                .parse()
                .map_err(|_| ClientError::Protocol)?,
        );
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            SUBPROTOCOL.parse().expect("v1 protocol"),
        );
        request.headers_mut().insert(
            ctalk_protocol::READ_UPDATES_HEADER,
            "1".parse().expect("static header"),
        );
        request
            .headers_mut()
            .insert(REQUEST_ID_HEADER, request_id_header(request_id));
        let config = WebSocketConfig::default()
            .max_message_size(Some(FRAME_LIMIT))
            .max_frame_size(Some(FRAME_LIMIT));
        let (mut socket, _) = connect_async_tls_with_config(
            request,
            Some(config),
            false,
            Some(Connector::Rustls(self.tls.clone())),
        )
        .await
        .map_err(|error| match error {
            Error::Http(response) => response
                .body()
                .as_deref()
                .and_then(|body| serde_json::from_slice::<ErrorBody>(body).ok())
                .map(|body| ClientError::Remote(body.code))
                .unwrap_or_else(|| {
                    if response.status().is_server_error() {
                        ClientError::Network
                    } else if response.status() == reqwest::StatusCode::UNAUTHORIZED {
                        ClientError::Remote(ErrorCode::AuthRequired)
                    } else {
                        ClientError::Protocol
                    }
                }),
            Error::Protocol(_) => ClientError::Protocol,
            Error::Io(ref cause)
                if error_chain(cause).any(|error| {
                    error
                        .downcast_ref::<rustls::Error>()
                        .is_some_and(|error| matches!(tls_failure(error), LoginFailure::TlsChanged))
                }) =>
            {
                LoginStage::Discovery.failed(LoginFailure::TlsChanged)
            }
            _ => ClientError::Network,
        })?;
        while let Some(frame) = socket.next().await {
            match frame.map_err(|_| ClientError::Network)? {
                Message::Ping(_) => socket.flush().await.map_err(|_| ClientError::Network)?,
                Message::Text(text) => match serde_json::from_str::<ServerFrame>(&text) {
                    Ok(ServerFrame::Ready {
                        session_id: received,
                        membership_version,
                        online_user_ids,
                        away_user_ids,
                    }) if received == session_id => {
                        return Ok((socket, membership_version, online_user_ids, away_user_ids))
                    }
                    Ok(ServerFrame::SessionEnded { reason }) => {
                        return Err(ClientError::Remote(reason))
                    }
                    _ => return Err(ClientError::Protocol),
                },
                Message::Close(_) => return Err(ClientError::Network),
                _ => return Err(ClientError::Protocol),
            }
        }
        Err(ClientError::Network)
    }
}

fn server_origin(server_url: &str) -> Result<Url, ClientError> {
    let base = Url::parse(server_url).map_err(|_| ClientError::Configuration)?;
    if base.scheme() != "https"
        || base.host().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.path() != "/"
        || base.query().is_some()
        || base.fragment().is_some()
    {
        return Err(ClientError::Configuration);
    }
    Ok(base)
}

fn certificate_error() -> ClientError {
    diag::emit(
        Level::Warn,
        Module::Tls,
        Event::CaCertificateParsed,
        Fields {
            failure: Some(Failure::InvalidCertificate),
            ..Fields::default()
        },
    );
    ClientError::InvalidCertificate
}

fn tls_failure(tls: &rustls::Error) -> LoginFailure {
    use rustls::CertificateError as Cert;
    match tls {
        rustls::Error::InvalidCertificate(Cert::UnknownIssuer) => LoginFailure::TlsUntrusted,
        rustls::Error::InvalidCertificate(Cert::ApplicationVerificationFailure) => {
            LoginFailure::TlsChanged
        }
        rustls::Error::InvalidCertificate(
            Cert::NotValidForName | Cert::NotValidForNameContext { .. },
        ) => LoginFailure::TlsName,
        rustls::Error::InvalidCertificate(
            Cert::Expired
            | Cert::ExpiredContext { .. }
            | Cert::NotValidYet
            | Cert::NotValidYetContext { .. },
        ) => LoginFailure::TlsTime,
        _ => LoginFailure::Tls,
    }
}

fn error_chain<'a>(
    error: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(error), |&next| {
        next.downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
            .map(|inner| inner as &(dyn StdError + 'static))
            .or_else(|| next.source())
    })
    .take(12)
}

fn cause_fields(error: &(dyn StdError + 'static)) -> Fields {
    use diag::Cause;
    let mut fields = Fields::default();
    for cause in error_chain(error) {
        if let Some(socket) = cause.downcast_ref::<io::Error>() {
            fields.socket_error = fields.socket_error.or(socket.raw_os_error());
            let kind = match socket.kind() {
                io::ErrorKind::ConnectionRefused => Cause::ConnectionRefused,
                io::ErrorKind::ConnectionReset => Cause::ConnectionReset,
                io::ErrorKind::ConnectionAborted => Cause::ConnectionAborted,
                io::ErrorKind::NetworkUnreachable => Cause::NetworkUnreachable,
                io::ErrorKind::HostUnreachable => Cause::HostUnreachable,
                io::ErrorKind::TimedOut => Cause::TimedOut,
                io::ErrorKind::UnexpectedEof => Cause::UnexpectedEof,
                _ => Cause::Io,
            };
            if fields.cause.is_none() || !matches!(kind, Cause::Io) {
                fields.cause = Some(kind);
            }
        }
        if let Some(tls) = cause.downcast_ref::<rustls::Error>() {
            fields.cause = Some(match tls {
                rustls::Error::InvalidCertificate(_) => Cause::TlsCertificate,
                rustls::Error::PeerIncompatible(_) => Cause::TlsNegotiation,
                rustls::Error::AlertReceived(_) => Cause::TlsAlert,
                _ => Cause::Tls,
            });
        }
    }
    fields
}

fn login_failure(error: &reqwest::Error) -> LoginFailure {
    if let Some(tls) = error_chain(error).find_map(|cause| cause.downcast_ref::<rustls::Error>()) {
        return tls_failure(tls);
    }
    if error.is_timeout() {
        LoginFailure::Timeout
    } else if error.is_dns() {
        LoginFailure::Dns
    } else if error.is_connect() {
        LoginFailure::Connection
    } else if error.is_decode() {
        LoginFailure::InvalidResponse
    } else {
        LoginFailure::Network
    }
}

impl From<LoginFailure> for Failure {
    fn from(failure: LoginFailure) -> Self {
        match failure {
            LoginFailure::Timeout => Self::Timeout,
            LoginFailure::Dns => Self::Dns,
            LoginFailure::Connection => Self::Connect,
            LoginFailure::Network => Self::Network,
            LoginFailure::TlsUntrusted => Self::CaUntrusted,
            LoginFailure::TlsName => Self::TlsName,
            LoginFailure::TlsTime => Self::TlsTime,
            LoginFailure::TlsChanged => Self::TlsChanged,
            LoginFailure::Tls => Self::Tls,
            LoginFailure::HttpStatus(_) => Self::HttpStatus,
            LoginFailure::InvalidResponse => Self::InvalidResponse,
        }
    }
}

struct ObservedResponse {
    response: Response,
    fields: Fields,
}

impl Deref for ObservedResponse {
    type Target = Response;

    fn deref(&self) -> &Response {
        &self.response
    }
}

impl ObservedResponse {
    async fn json<T: DeserializeOwned>(self) -> Result<T, reqwest::Error> {
        let start = Instant::now();
        let result = self.response.json().await;
        let failure = result
            .as_ref()
            .err()
            .map(|error| login_failure(error).into());
        diag::emit(
            if failure.is_some() {
                Level::Warn
            } else if authentication_route(self.fields.route) {
                Level::Info
            } else {
                Level::Debug
            },
            Module::Http,
            if failure.is_none() {
                Event::HttpParsed
            } else {
                Event::HttpParseFailed
            },
            Fields {
                duration_ms: diag::elapsed(start),
                failure,
                ..self.fields
            },
        );
        result
    }
}

fn diagnostic_route(path: &str) -> Route {
    match path {
        DISCOVERY_PATH => Route::Discovery,
        LOGIN_PATH => Route::Login,
        RENEW_PATH => Route::Renew,
        INITIAL_PASSWORD_PATH => Route::Password,
        SESSION_PATH => Route::Session,
        DIRECTORY_PATH => Route::Directory,
        ctalk_protocol::PROFILE_AVATAR_PATH | ctalk_protocol::PROFILE_AVATAR_UPLOAD_PATH => Route::ProfileAvatar,
        path if path.ends_with("/avatar/original") || path.contains("/cover/original") => Route::ProfileAvatar,
        ROOMS_PATH => Route::Rooms,
        DIRECT_ROOM_PATH => Route::Direct,
        SYNC_PATH => Route::Sync,
        "/api/v1/users" => Route::Users,
        path if path.starts_with("/api/v1/rooms/") => Route::Room,
        path if path.starts_with("/api/v1/commands/") => Route::Command,
        path if path.starts_with("/api/v1/admin/") => Route::Admin,
        path if path.starts_with("/api/v1/history/") => Route::History,
        _ => Route::Other,
    }
}

async fn send(builder: RequestBuilder) -> Result<ObservedResponse, reqwest::Error> {
    let (client, request) = builder.build_split();
    let mut request = request?;
    let request_id = Uuid::new_v4();
    request
        .headers_mut()
        .insert(REQUEST_ID_HEADER, request_id_header(request_id));
    let method = match request.method().as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PATCH" => Method::PATCH,
        "PUT" => Method::PUT,
        "DELETE" => Method::DELETE,
        _ => Method::Other,
    };
    let fields = Fields {
        method: Some(method),
        route: Some(diagnostic_route(request.url().path())),
        request_id: Some(request_id),
        connect_timeout_ms: Some(HTTP_TIMEOUT.as_millis() as u64),
        timeout_ms: Some(request.timeout().unwrap_or(&HTTP_TIMEOUT).as_millis() as u64),
        ..Fields::default()
    };
    let important = authentication_route(fields.route);
    let level = if important { Level::Info } else { Level::Debug };
    let start = Instant::now();
    diag::emit(level, Module::Http, Event::HttpRequest, fields);
    match client.execute(request).await {
        Ok(response) => {
            let status = response.status();
            let fields = Fields {
                status: Some(status.as_u16()),
                duration_ms: diag::elapsed(start),
                ..fields
            };
            let level = if status.is_client_error() || status.is_server_error() {
                Level::Warn
            } else {
                level
            };
            diag::emit(level, Module::Http, Event::HttpResponse, fields);
            Ok(ObservedResponse { response, fields })
        }
        Err(error) => {
            let details = cause_fields(&error);
            diag::emit(
                Level::Warn,
                Module::Http,
                Event::HttpFailed,
                Fields {
                    failure: Some(login_failure(&error).into()),
                    duration_ms: diag::elapsed(start),
                    cause: details.cause,
                    socket_error: details.socket_error,
                    ..fields
                },
            );
            Err(error)
        }
    }
}

fn request_id_header(id: Uuid) -> header::HeaderValue {
    let mut buffer = Uuid::encode_buffer();
    header::HeaderValue::from_str(id.hyphenated().encode_lower(&mut buffer))
        .expect("UUID is a valid HTTP header value")
}

fn authentication_route(route: Option<Route>) -> bool {
    matches!(
        route,
        Some(Route::Login | Route::Discovery | Route::Password | Route::Renew)
    )
}

async fn login_response(
    request: RequestBuilder,
    stage: LoginStage,
) -> Result<ObservedResponse, ClientError> {
    let result = send(request)
        .await
        .map_err(|error| stage.failed(login_failure(&error)))?;
    let status = result.status();
    if status.is_success() {
        return Ok(result);
    }
    if status.is_server_error() {
        return Err(stage.failed(LoginFailure::HttpStatus(status.as_u16())));
    }
    match result.json::<ErrorBody>().await {
        Ok(body) => Err(ClientError::Remote(body.code)),
        Err(error) if error.is_decode() => {
            Err(stage.failed(LoginFailure::HttpStatus(status.as_u16())))
        }
        Err(error) => Err(stage.failed(login_failure(&error))),
    }
}

async fn login_json<T: DeserializeOwned>(
    request: RequestBuilder,
    stage: LoginStage,
) -> Result<T, ClientError> {
    login_response(request, stage)
        .await?
        .json()
        .await
        .map_err(|error| stage.failed(login_failure(&error)))
}

async fn response(request: RequestBuilder) -> Result<ObservedResponse, ClientError> {
    let result = send(request).await.map_err(|_| ClientError::Network)?;
    checked_response(result).await
}

async fn checked_response(result: ObservedResponse) -> Result<ObservedResponse, ClientError> {
    if result.status().is_success() {
        return Ok(result);
    }
    let temporary = result.status().is_server_error();
    match result.json::<ErrorBody>().await {
        Ok(body) => Err(ClientError::Remote(body.code)),
        Err(_) if temporary => Err(ClientError::Network),
        Err(_) => Err(ClientError::Protocol),
    }
}

async fn json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, ClientError> {
    response(request)
        .await?
        .json()
        .await
        .map_err(|_| ClientError::Protocol)
}
