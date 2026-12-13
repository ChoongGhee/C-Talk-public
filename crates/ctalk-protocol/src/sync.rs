use super::{ReadState, RoomSummary};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const SYNC_PATH: &str = "/api/v1/sync/rooms";
pub const SYNC_ROOM_LIMIT: usize = 16;
pub const SYNC_EVENT_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Seq(pub i64);

impl TryFrom<String> for Seq {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let n: i64 = value.parse().map_err(|_| "invalid sequence")?;
        if n < 0 || n.to_string() != value {
            return Err("sequence must be a canonical nonnegative decimal string");
        }
        Ok(Self(n))
    }
}

impl From<Seq> for String {
    fn from(value: Seq) -> Self {
        value.0.to_string()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSyncRequest {
    pub membership_version: Seq,
    pub rooms: Vec<RoomCursor>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomCursor {
    pub room_id: Uuid,
    pub membership_id: Uuid,
    pub after_event_seq: Seq,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSyncResponse {
    pub membership_version: Seq,
    pub inventory_changed: bool,
    pub rooms: Vec<SyncRoomResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum SyncRoomResult {
    Ok {
        room_id: Uuid,
        membership_id: Uuid,
        through_event_seq: Seq,
        events: Vec<RoomEvent>,
        next_after_event_seq: Seq,
        has_more: bool,
        read_state: ReadState,
        unread_count: u64,
    },
    SnapshotRequired {
        room_id: Uuid,
        membership_id: Uuid,
        reason: SnapshotReason,
    },
    Revoked {
        room_id: Uuid,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotReason {
    CursorExpired,
    CursorAhead,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSnapshot {
    pub membership_version: Seq,
    pub room: RoomSummary,
    pub snapshot_event_seq: Seq,
    pub members: Vec<MemberView>,
    pub messages: Vec<MessageView>,
    pub covered_range: Option<CacheRange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheRange {
    pub start_message_seq: Seq,
    pub end_message_seq: Seq,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePage {
    pub room_id: Uuid,
    pub membership_id: Uuid,
    pub as_of_event_seq: Seq,
    pub messages: Vec<MessageView>,
    pub covered_range: Option<CacheRange>,
    pub next_before_message_seq: Option<Seq>,
    pub next_after_message_seq: Option<Seq>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub user_id: Uuid,
    pub display_name: String,
    pub membership_id: Uuid,
    pub room_role: RoomRole,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomRole {
    Owner,
    Member,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub room_id: Uuid,
    pub message_id: Uuid,
    pub message_seq: Seq,
    pub sender_id: Uuid,
    pub kind: MessageKind,
    #[serde(default)]
    pub system: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_byline: Option<crate::ImportedAuthor>,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub deleted_at: Option<String>,
    pub text: Option<String>,
    pub reply_to_message_id: Option<Uuid>,
    pub mentions: Vec<MentionView>,
    pub reactions: Vec<ReactionView>,
    pub poll: Option<PollView>,
    pub attachments: Vec<AttachmentView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    Poll,
    Deleted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionView {
    pub user_id: Uuid,
    pub start: u32,
    pub end: u32,
}

impl MentionView {
    pub fn valid_everyone_token(&self, text: &str) -> bool {
        self.end.checked_sub(self.start) == Some(9)
            && text
                .chars()
                .skip(self.start as usize)
                .take(9)
                .eq("@everyone".chars())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionView {
    pub reaction_id: String,
    pub user_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollView {
    #[serde(default)]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant_count: Option<u32>,
    pub title: String,
    pub options: Vec<PollOptionView>,
    pub votes: Vec<VoteView>,
    pub closed_event_seq: Option<Seq>,
    #[serde(default)]
    pub anonymous: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub counts: std::collections::BTreeMap<Uuid, u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollOptionView {
    pub option_id: Uuid,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoteView {
    pub user_id: Uuid,
    pub option_id: Uuid,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentView {
    pub attachment_id: Uuid,
    pub name: String,
    pub media_type: String,
    pub size_bytes: Seq,
}

pub const ATTACHMENTS_PER_MESSAGE: usize = 10;

pub fn attachment_path(room_id: Uuid, attachment_id: Uuid) -> String {
    format!("/api/v1/rooms/{room_id}/attachments/{attachment_id}")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomEvent {
    pub event_id: Uuid,
    pub room_id: Uuid,
    pub event_seq: Seq,
    pub actor_user_id: Option<Uuid>,
    pub command_id: Option<Uuid>,
    pub occurred_at: String,
    #[serde(flatten)]
    pub payload: RoomEventBody,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all_fields = "camelCase")]
pub enum RoomEventBody {
    #[serde(rename = "room.created")]
    RoomCreated {
        kind: super::RoomKind,
        name: String,
        archived: bool,
    },
    #[serde(rename = "room.updated")]
    RoomUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_change: Option<Box<crate::ThreadChange>>,
        name: String,
        archived: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        announcement: Option<super::RoomAnnouncement>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cover: Option<super::RoomCover>,
    },
    #[serde(rename = "room.members.changed")]
    MembersChanged {
        added: Vec<MemberView>,
        removed_user_ids: Vec<Uuid>,
    },
    #[serde(rename = "message.created")]
    MessageCreated { message: MessageView },
    #[serde(rename = "message.updated")]
    MessageUpdated { message: MessageView },
    #[serde(rename = "message.deleted")]
    MessageDeleted { message: MessageView },
    #[serde(rename = "reaction.changed")]
    ReactionChanged {
        message_id: Uuid,
        user_id: Uuid,
        reaction_id: String,
        active: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_author_id: Option<Uuid>,
    },
    #[serde(rename = "poll.vote.changed")]
    PollVoteChanged {
        message_id: Uuid,
        user_id: Uuid,
        option_id: Option<Uuid>,
    },
    #[serde(rename = "poll.closed")]
    PollClosed {
        message_id: Uuid,
        closed_event_seq: Seq,
    },
}

impl RoomEventBody {
    pub fn is_anonymous_poll_update(&self) -> bool {
        matches!(self, Self::MessageUpdated { message } if message.poll.as_ref().is_some_and(|poll| poll.anonymous))
    }
}
