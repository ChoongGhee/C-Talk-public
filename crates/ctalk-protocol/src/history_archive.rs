use crate::{AttachmentView, Seq};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const HISTORY_IMPORT_PATH: &str = "/api/v1/history/import";
pub const HISTORY_CHECK_PATH: &str = "/api/v1/history/import/check";
pub const HISTORY_VERSION: u16 = 1;
pub const HISTORY_FILE_LIMIT: usize = 16 * 1024 * 1024;
pub const HISTORY_MESSAGE_LIMIT: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryFormat {
    Ctalk,
    DoorayMd,
    DoorayHtml,
    HiworksTxt,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedAuthor {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<HistoryFormat>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryAuthor {
    pub key: String,
    #[serde(flatten)]
    pub author: ImportedAuthor,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryDocument {
    pub schema_version: u16,
    pub format: HistoryFormat,
    pub room_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room_id: Option<Uuid>,
    pub authors: Vec<HistoryAuthor>,
    pub messages: Vec<HistoryMessage>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMessage {
    pub author_key: String,
    pub created_at: String,
    pub text: String,
    #[serde(default)]
    pub system: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<Seq>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<HistoryReaction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentView>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryReaction {
    pub reaction_id: String,
    pub author_keys: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum HistoryTarget {
    Existing { room_id: Uuid },
    Archive { name: String },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportKey {
    pub target: HistoryTarget,
    pub file_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportRequest {
    pub key: HistoryImportKey,
    pub document: HistoryDocument,
    #[serde(default)]
    pub invite_user_ids: Vec<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryImportResult {
    pub room_id: Uuid,
    pub imported_count: usize,
    pub duplicate: bool,
}
