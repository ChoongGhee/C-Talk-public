use crate::{
    ErrorBody, ErrorCode, MentionView, MessagePage, PollOptionView, ReadState, RoomKind, Seq,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub command_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room_id: Option<Uuid>,
    #[serde(flatten)]
    pub body: CommandBody,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all_fields = "camelCase")]
pub enum CommandBody {
    #[serde(rename = "room.create")]
    RoomCreate {
        kind: RoomKind,
        name: Option<String>,
        member_ids: Vec<Uuid>,
    },
    #[serde(rename = "room.members.set")]
    RoomMembersSet {
        add_user_ids: Vec<Uuid>,
        remove_user_ids: Vec<Uuid>,
    },
    #[serde(rename = "room.rename")]
    RoomRename { name: String },
    #[serde(rename = "room.announcement.set")]
    RoomAnnouncementSet { text: Option<String> },
    #[serde(rename = "room.announcement.pin")]
    RoomAnnouncementPin {
        text: Option<String>,
        source_message_id: Option<Uuid>,
        #[serde(default)]
        notify: bool,
    },
    #[serde(rename = "room.announcement.unpin")]
    RoomAnnouncementUnpin { announcement_id: Uuid },
    #[serde(rename = "thread.message.create")]
    ThreadMessageCreate { target: crate::ThreadTarget, message_id: Uuid, text: String },
    #[serde(rename = "thread.message.edit")]
    ThreadMessageEdit { thread_id: Uuid, message_id: Uuid, text: String },
    #[serde(rename = "thread.message.delete")]
    ThreadMessageDelete { thread_id: Uuid, message_id: Uuid },
    #[serde(rename = "thread.read.advance")]
    ThreadReadAdvance { thread_id: Uuid, last_read_seq: Seq },
    #[serde(rename = "room.cover.set")]
    RoomCoverSet { jpeg: Option<String> },
    #[serde(rename = "room.leave")]
    RoomLeave {},
    #[serde(rename = "room.archive")]
    RoomArchive { archived: bool },
    #[serde(rename = "message.create")]
    MessageCreate {
        message_id: Uuid,
        text: String,
        reply_to_message_id: Option<Uuid>,
        mentions: Vec<MentionView>,
        attachment_ids: Vec<Uuid>,
    },
    #[serde(rename = "message.gif.create")]
    MessageGifCreate {
        message_id: Uuid,
        name: String,
        reply_to_message_id: Option<Uuid>,
    },
    #[serde(rename = "message.direct.create")]
    DirectMessageCreate {
        peer_user_id: Uuid,
        message_id: Uuid,
        text: String,
        #[serde(default)]
        mentions: Vec<MentionView>,
    },
    #[serde(rename = "message.edit")]
    MessageEdit {
        message_id: Uuid,
        text: String,
        mentions: Vec<MentionView>,
    },
    #[serde(rename = "message.delete")]
    MessageDelete { message_id: Uuid },
    #[serde(rename = "reaction.set")]
    ReactionSet {
        message_id: Uuid,
        reaction_id: String,
        active: bool,
    },
    #[serde(rename = "poll.create")]
    PollCreate {
        message_id: Uuid,
        title: String,
        options: Vec<PollOptionView>,
    },
    #[serde(rename = "poll.create.anonymous")]
    PollCreateAnonymous {
        message_id: Uuid,
        title: String,
        options: Vec<PollOptionView>,
    },
    #[serde(rename = "poll.create.multiple")]
    PollCreateMultiple {
        message_id: Uuid,
        title: String,
        options: Vec<PollOptionView>,
        anonymous: bool,
    },
    #[serde(rename = "poll.choice.set")]
    PollChoiceSet {
        message_id: Uuid,
        option_id: Option<Uuid>,
        active: bool,
    },
    #[serde(rename = "poll.vote")]
    PollVote {
        message_id: Uuid,
        option_id: Option<Uuid>,
    },
    #[serde(rename = "poll.close")]
    PollClose { message_id: Uuid },
    #[serde(rename = "read.advance")]
    ReadAdvance { last_read_message_seq: Seq },
}


pub fn normalize_announcement(text: Option<&str>) -> Result<Option<&str>, ErrorCode> {
    let text = text.map(str::trim);
    if text.is_some_and(|value| value.is_empty() || value.len() > 4096 || value.contains('\0')) {
        return Err(ErrorCode::InvalidRequest);
    }
    Ok(text)
}
impl CommandBody {
    pub fn message_id(&self) -> Option<Uuid> {
        match self {
            Self::MessageCreate { message_id, .. }
            | Self::MessageGifCreate { message_id, .. }
            | Self::DirectMessageCreate { message_id, .. }
            | Self::MessageEdit { message_id, .. }
            | Self::MessageDelete { message_id }
            | Self::ReactionSet { message_id, .. }
            | Self::PollCreate { message_id, .. }
            | Self::PollCreateAnonymous { message_id, .. }
            | Self::PollCreateMultiple { message_id, .. }
            | Self::PollChoiceSet { message_id, .. }
            | Self::PollVote { message_id, .. }
            | Self::PollClose { message_id } => Some(*message_id),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ClientFrame {
    #[serde(rename = "command")]
    Command(Command),
    #[serde(rename = "presence.update")]
    PresenceUpdate { away: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Committed,
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandReceipt {
    pub command_id: Uuid,
    pub outcome: Outcome,
    pub room_id: Option<Uuid>,
    pub membership_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub message_seq: Option<Seq>,
    pub event_id: Option<Uuid>,
    pub event_seq: Option<Seq>,
    pub read_state: Option<ReadState>,
    #[serde(default)]
    pub unread_count: Option<u64>,
    #[serde(default)]
    pub read_head_message_seq: Option<Seq>,
    pub error: Option<ErrorBody>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommandLookup {
    Committed { receipt: CommandReceipt },
    Rejected { receipt: CommandReceipt },
    NotFound,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub room_id: Uuid,
    pub membership_id: Uuid,
    pub hits: Vec<SearchHit>,
    pub next_before_message_seq: Option<Seq>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub message_id: Uuid,
    pub message_seq: Seq,
    pub sender_id: Uuid,
    #[serde(default)]
    pub sender_name: Option<String>,
    pub created_at: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageContext {
    pub anchor_message_id: Uuid,
    #[serde(flatten)]
    pub page: MessagePage,
}
