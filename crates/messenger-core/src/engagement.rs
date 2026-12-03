use crate::{require_uuid, Delivery, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mention {
    pub user_id: String,
    pub start: usize,
    pub end: usize,
}

pub(crate) fn validate_mentions(text: &str, mentions: &[Mention]) -> Result<()> {
    if mentions.len() > 32 {
        return Err(Error::Invalid("too many mentions"));
    }
    if mentions.is_empty() {
        return Ok(());
    }
    let chars: Vec<_> = text.chars().collect();
    let mut previous_end = 0;
    for mention in mentions {
        let token = chars
            .get(mention.start..mention.end)
            .ok_or(Error::Invalid("mention range"))?;
        if mention.user_id.is_empty()
            || mention.start < previous_end
            || token.len() < 2
            || token[0] != '@'
            || token.last().is_some_and(|c| c.is_whitespace())
            || token
                .iter()
                .collect::<String>()
                .eq_ignore_ascii_case("@all")
        {
            return Err(Error::Invalid("mention range or target"));
        }
        previous_end = mention.end;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollOption {
    pub id: Uuid,
    pub label: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollBody {
    pub title: String,
    pub options: Vec<PollOption>,
}
impl PollBody {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.title.trim().is_empty()
            || self.title.chars().count() > 200
            || !(2..=12).contains(&self.options.len())
        {
            return Err(Error::Invalid("poll title or option count"));
        }
        let mut ids = HashSet::new();
        let mut labels = HashSet::new();
        for option in &self.options {
            require_uuid(option.id)?;
            let label = option.label.trim();
            if label.is_empty()
                || label.chars().count() > 100
                || !ids.insert(option.id)
                || !labels.insert(label)
            {
                return Err(Error::Invalid("poll option"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollOptionTotal {
    pub id: Uuid,
    pub label: String,
    pub count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PollSnapshot {
    pub title: String,
    pub options: Vec<PollOptionTotal>,
    pub mine: Option<Uuid>,
    pub closed: bool,
    pub can_vote: bool,
    pub can_close: bool,
    pub own_delivery: Option<Delivery>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    Message,
    Mention,
    Reply,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub event_id: Uuid,
    pub room_id: String,
    pub sender_name: String,
    pub text: String,
    pub category: NoticeKind,
}
