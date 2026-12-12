use crate::Seq;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const THREAD_PAGE_SIZE: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum ThreadTarget {
    Announcement(Uuid),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub thread_id: Uuid,
    pub target: ThreadTarget,
    pub head_seq: Seq,
    pub message_count: Seq,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessage {
    pub message_id: Uuid,
    pub seq: Seq,
    pub sender_id: Uuid,
    pub sender_name: String,
    pub text: Option<String>,
    pub created_at: String,
    pub edited_at: Option<String>,
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadChange {
    pub thread: Thread,
    pub message: ThreadMessage,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPage {
    pub room_id: Uuid,
    pub membership_id: Uuid,
    pub as_of_event_seq: Seq,
    pub thread: Thread,
    pub last_read_seq: Seq,
    pub messages: Vec<ThreadMessage>,
    pub next_before: Option<Seq>,
}
