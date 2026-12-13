//! C:Talk v1 DTOs shared by the native client and servers.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod admin;
mod commands;
mod directory;
mod history_archive;
mod sync;
mod threads;
pub use threads::*;
pub use admin::*;
pub use commands::*;
pub use directory::*;
pub use history_archive::*;
pub use sync::*;

pub const VERSION: u32 = 1;
pub const REQUEST_ID_HEADER: &str = "x-request-id";
pub const DIAGNOSTIC_HEADER: &str = "x-ctalk-diagnostic";
pub const READ_UPDATES_HEADER: &str = "x-ctalk-read-updates";
pub const SUBPROTOCOL: &str = "ctalk.v1";
pub const DISCOVERY_PATH: &str = "/api/protocol";
pub const LOGIN_PATH: &str = "/api/v1/auth/login";
pub const INITIAL_PASSWORD_PATH: &str = "/api/v1/auth/password/change";
pub const RENEW_PATH: &str = "/api/v1/auth/renew";
pub const SESSION_PATH: &str = "/api/v1/auth/session";
pub const ROOMS_PATH: &str = "/api/v1/rooms";
pub const WS_PATH: &str = "/api/v1/ws";
pub const EMOJI_PATH: &str = "/api/v1/emoji";
pub const CUSTOM_EMOJI_MAX_BYTES: usize = 256 * 1024;
pub const CUSTOM_GIF_MAX_BYTES: usize = 4 * 1024 * 1024;
pub const FRAME_LIMIT: usize = 256 * 1024;
pub const SESSION_ENDED: u16 = 4401;
pub const CONNECTION_REPLACED: u16 = 4409;
pub const RESYNC_REQUIRED: u16 = 4410;

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustomContentKind {
    #[default]
    Emoji,
    Gif,
}

impl CustomContentKind {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Emoji => EMOJI_PATH,
            Self::Gif => "/api/v1/gif",
        }
    }

    pub const fn max_bytes(self) -> usize {
        match self {
            Self::Emoji => CUSTOM_EMOJI_MAX_BYTES,
            Self::Gif => CUSTOM_GIF_MAX_BYTES,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEmoji {
    pub name: String,
    pub media_type: String,
}

pub fn valid_custom_emoji_name(name: &str) -> bool {
    (2..=24).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

#[derive(Serialize, Deserialize)]
pub struct Discovery {
    pub versions: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub login: String,
    pub password: String,
    pub client_instance_id: Uuid,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitialPasswordChange {
    pub login: String,
    pub current_password: String,
    pub new_password: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PasswordChange {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserView {
    pub user_id: Uuid,
    pub display_name: String,
    pub role: Role,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Role {
    User,
    Admin,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    pub session_id: Uuid,
    pub session_token: String,
    pub expires_at: String,
    pub absolute_expires_at: String,
    pub user: UserView,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    pub expires_at: String,
    pub absolute_expires_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rooms {
    pub membership_version: Seq,
    pub rooms: Vec<RoomSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSummary {
    #[serde(default)]
    pub import_count: u64,
    pub room_id: Uuid,
    pub kind: RoomKind,
    #[serde(default)]
    pub self_chat: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement: Option<RoomAnnouncement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<RoomCover>,
    pub membership_id: Uuid,
    pub head_event_seq: Seq,
    pub head_message_seq: Seq,
    pub archived: bool,
    #[serde(default)]
    pub everyone_mentions: bool,
    #[serde(default)]
    pub multiple_polls: bool,
    pub read_state: ReadState,
    pub unread_count: u64,
    #[serde(default)]
    pub member_reads: Option<Vec<MemberReadCursor>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomAnnouncement {
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announcement_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub managed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementEntry {
    pub announcement_id: Uuid,
    pub author_id: Option<Uuid>,
    pub author_name: Option<String>,
    pub created_at: Option<String>,
    pub source_message_id: Option<Uuid>,
    pub source_available: bool,
    pub text: String,
    pub active: bool,
    pub can_unpin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_count: Option<Seq>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementPage {
    pub entries: Vec<AnnouncementEntry>,
    pub next_before: Option<Seq>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomCover {
    pub jpeg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberReadCursor {
    pub user_id: Uuid,
    pub membership_id: Uuid,
    pub last_read_message_seq: Seq,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomKind {
    Direct,
    Group,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadState {
    pub room_id: Uuid,
    pub membership_id: Uuid,
    pub last_read_message_seq: Seq,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    UnsupportedCommand,
    AuthRequired,
    AuthFailed,
    PasswordChangeRequired,
    InvalidPassword,
    SessionExpired,
    SessionRevoked,
    SessionActive,
    Forbidden,
    RoomNotFound,
    MessageNotFound,
    CommandIdConflict,
    MessageIdConflict,
    PollClosed,
    RoomArchived,
    NotFound,
    PayloadTooLarge,
    UnsupportedMediaType,
    Unavailable,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum ServerFrame {
    #[serde(rename = "ack")]
    Ack { receipt: CommandReceipt },
    #[serde(rename = "ready")]
    Ready {
        session_id: Uuid,
        membership_version: Seq,
        #[serde(default)]
        online_user_ids: Vec<Uuid>,
        // Absent on servers that only support online/offline presence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        away_user_ids: Option<Vec<Uuid>>,
    },
    #[serde(rename = "session.ended")]
    SessionEnded { reason: ErrorCode },
    #[serde(rename = "membership.changed")]
    MembershipChanged { membership_version: Seq },
    #[serde(rename = "room.event")]
    RoomEvent {
        membership_id: Uuid,
        event: Box<RoomEvent>,
    },
    #[serde(rename = "presence.changed")]
    PresenceChanged {
        user_id: Uuid,
        online: bool,
        #[serde(default)]
        away: bool,
    },
    #[serde(rename = "room.read.changed")]
    RoomReadChanged {
        room_id: Uuid,
        membership_id: Uuid,
        reader: MemberReadCursor,
    },
    #[serde(rename = "error")]
    Error {
        command_id: Option<Uuid>,
        error: ErrorBody,
    },
}
