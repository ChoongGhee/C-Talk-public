use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    sync::{Arc, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
mod engagement;
pub use engagement::{
    Mention, Notice, NoticeKind, PollBody, PollOption, PollOptionTotal, PollSnapshot,
};

pub const NAMESPACE: &str = "moa.messenger";
pub const TEXT_LIMIT: usize = 4_096;
pub const SYNC_LIMIT: usize = 32;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Invalid input: {0}")]
    Invalid(&'static str),
    #[error("Room membership required")]
    Forbidden,
    #[error("Unsupported: {0}")]
    Unsupported(&'static str),
    #[error("Authorized provider interface unavailable: {0}")]
    Blocked(&'static str),
    #[error("Event or message identity conflict")]
    Conflict,
    #[error("The message is unavailable in this room")]
    MissingReference,
    #[error("The poll is closed")]
    PollClosed,
    #[error("Relay is offline")]
    Offline,
    #[error("Relay did not confirm the request")]
    Unknown,
    #[error("Storage error: {0}")]
    Storage(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageEvent {
    pub namespace: String,
    pub schema_version: u32,
    pub event_id: Uuid,
    pub workspace_id: String,
    pub room_id: String,
    pub sender_id: String,
    #[serde(flatten)]
    pub body: EventBody,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub enum EventBody {
    #[serde(rename = "message.create")]
    MessageCreate { message_id: Uuid, data: MessageBody },
    #[serde(rename = "reaction.set")]
    ReactionSet {
        target_message_id: Uuid,
        reaction: String,
        active: bool,
        revision: u32,
    },
    #[serde(rename = "poll.create")]
    PollCreate { message_id: Uuid, data: PollBody },
    #[serde(rename = "poll.vote")]
    PollVote {
        target_message_id: Uuid,
        option_id: Option<Uuid>,
    },
    #[serde(rename = "poll.close")]
    PollClose { target_message_id: Uuid },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MessageBody {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Mention>,
}

impl MessageEvent {
    pub fn validate(&self) -> Result<()> {
        if self.namespace != NAMESPACE || self.event_id.get_version_num() != 4 {
            return Err(Error::Invalid("event namespace or UUID"));
        }
        match &self.body {
            EventBody::MessageCreate { message_id, data } => {
                if self.schema_version != data.version() {
                    return Err(Error::Unsupported("message schema version"));
                }
                require_uuid(*message_id)?;
                if let Some(target) = data.reply_to {
                    require_uuid(target)?;
                    if target == *message_id {
                        return Err(Error::Invalid("self reply"));
                    }
                }
                validate_text(&data.text)?;
                engagement::validate_mentions(&data.text, &data.mentions)
            }
            EventBody::ReactionSet {
                target_message_id,
                reaction,
                revision,
                ..
            } => {
                if self.schema_version != 2 {
                    return Err(Error::Unsupported("reaction schema version"));
                }
                require_uuid(*target_message_id)?;
                if *revision == 0 || !is_reaction(reaction) {
                    return Err(Error::Invalid("reaction or revision"));
                }
                Ok(())
            }
            EventBody::PollCreate { message_id, data } => {
                self.require_poll_version()?;
                require_uuid(*message_id)?;
                data.validate()
            }
            EventBody::PollVote {
                target_message_id,
                option_id,
            } => {
                self.require_poll_version()?;
                require_uuid(*target_message_id)?;
                if let Some(id) = option_id {
                    require_uuid(*id)?;
                }
                Ok(())
            }
            EventBody::PollClose { target_message_id } => {
                self.require_poll_version()?;
                require_uuid(*target_message_id)
            }
        }
    }

    fn require_poll_version(&self) -> Result<()> {
        if self.schema_version == 3 {
            Ok(())
        } else {
            Err(Error::Unsupported("poll schema version"))
        }
    }

    pub fn reference(&self) -> Option<Uuid> {
        match &self.body {
            EventBody::MessageCreate { data, .. } => data.reply_to,
            EventBody::ReactionSet {
                target_message_id, ..
            }
            | EventBody::PollVote {
                target_message_id, ..
            }
            | EventBody::PollClose { target_message_id } => Some(*target_message_id),
            EventBody::PollCreate { .. } => None,
        }
    }

    pub fn reaction_update(&self) -> Update {
        Update::Reaction {
            room_id: self.room_id.clone(),
            target_message_id: self.reference().expect("reaction event has a target"),
        }
    }
    pub fn poll_update(&self) -> Update {
        Update::Poll {
            room_id: self.room_id.clone(),
            target_message_id: self.reference().expect("poll action has a target"),
        }
    }
}

impl MessageBody {
    fn version(&self) -> u32 {
        if !self.mentions.is_empty() {
            3
        } else if self.reply_to.is_some() {
            2
        } else {
            1
        }
    }
}

fn require_uuid(id: Uuid) -> Result<()> {
    if id.get_version_num() == 4 {
        Ok(())
    } else {
        Err(Error::Invalid("version 4 UUID required"))
    }
}

fn is_reaction(id: &str) -> bool {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
    }
    static IDS: OnceLock<HashSet<String>> = OnceLock::new();
    IDS.get_or_init(|| {
        serde_json::from_str::<Vec<Entry>>(include_str!("../reactions.json"))
            .expect("bundled reaction catalog")
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    })
    .contains(id)
}

pub struct ReactionIntent {
    pub workspace_id: String,
    pub room_id: String,
    pub sender_id: String,
    pub target_message_id: Uuid,
    pub reaction: String,
}

impl ReactionIntent {
    pub fn into_event(self, active: bool, revision: u32) -> MessageEvent {
        MessageEvent {
            namespace: NAMESPACE.into(),
            schema_version: 2,
            event_id: Uuid::new_v4(),
            workspace_id: self.workspace_id,
            room_id: self.room_id,
            sender_id: self.sender_id,
            body: EventBody::ReactionSet {
                target_message_id: self.target_message_id,
                reaction: self.reaction,
                active,
                revision,
            },
        }
    }
}

fn validate_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > TEXT_LIMIT {
        return Err(Error::Invalid(
            "message must contain 1–4096 UTF-8 bytes of content",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportRecord {
    pub server_seq: i64,
    pub workspace_id: String,
    pub room_id: String,
    pub sender_id: String,
    pub sent_at: i64,
    pub payload: String,
}

impl TransportRecord {
    fn decode(&self) -> Result<MessageEvent> {
        let event: MessageEvent =
            serde_json::from_str(&self.payload).map_err(|_| Error::Invalid("event JSON"))?;
        event.validate()?;
        self.validate_origin(&event)?;
        Ok(event)
    }

    pub fn validate_origin(&self, event: &MessageEvent) -> Result<()> {
        if self.server_seq <= 0
            || self.sent_at <= 0
            || self.workspace_id.trim().is_empty()
            || self.room_id.trim().is_empty()
            || self.sender_id.trim().is_empty()
            || event.workspace_id != self.workspace_id
            || event.room_id != self.room_id
            || event.sender_id != self.sender_id
        {
            return Err(Error::Invalid("transport metadata mismatch"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Room {
    pub id: String,
    pub name: String,
    pub description: String,
    pub member_count: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub provider: &'static str,
    pub workspace_id: String,
    pub user: Member,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Pending,
    Unknown,
    Sent,
    Failed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub position: i64,
    pub id: Uuid,
    pub event_id: Uuid,
    pub room_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub text: String,
    pub sent_at: i64,
    pub delivery: Delivery,
    pub reply_to: Option<Uuid>,
    pub mentions: Vec<Mention>,
    pub is_poll: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionSummary {
    pub reaction: String,
    pub members: Vec<Member>,
    pub own_delivery: Option<Delivery>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub items: Vec<Message>,
    pub before: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Supported,
    Blocked,
    NotSupported,
}

impl Availability {
    pub fn unavailable(self, operation: &'static str) -> Error {
        match self {
            Self::Blocked => Error::Blocked(operation),
            _ => Error::Unsupported(operation),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ProviderCapabilities {
    pub connect: Availability,
    pub disconnect: Availability,
    pub rooms: Availability,
    pub members: Availability,
    pub send: Availability,
    pub subscribe: Availability,
    pub sync: Availability,
}

impl ProviderCapabilities {
    pub fn uniform(status: Availability) -> Self {
        Self {
            connect: status,
            disconnect: status,
            rooms: status,
            members: status,
            send: status,
            subscribe: status,
            sync: status,
        }
    }
}

pub trait MessengerProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::uniform(Availability::NotSupported)
    }
    fn connect(&self) -> Result<()> {
        Err(self.capabilities().connect.unavailable("connect"))
    }
    fn disconnect(&self) -> Result<()> {
        Err(self.capabilities().disconnect.unavailable("disconnect"))
    }
    fn get_rooms(&self) -> Result<Vec<Room>> {
        Err(self.capabilities().rooms.unavailable("rooms"))
    }
    fn get_members(&self, _room: &str) -> Result<Vec<Member>> {
        Err(self.capabilities().members.unavailable("members"))
    }
    fn subscribe(&self) -> Result<std::sync::mpsc::Receiver<TransportRecord>> {
        Err(self.capabilities().subscribe.unavailable("subscribe"))
    }
    fn send(&self, _event: &MessageEvent) -> Result<TransportRecord> {
        Err(self.capabilities().send.unavailable("send"))
    }
    fn sync(&self, _after: i64) -> Result<Vec<TransportRecord>> {
        Err(self.capabilities().sync.unavailable("sync"))
    }
}

pub trait MessengerRepository: Send + Sync {
    fn rooms(&self) -> Result<Vec<Room>>;
    fn members(&self, room: &str) -> Result<Vec<Member>>;
    fn messages(&self, room: &str, before: Option<i64>, limit: u32) -> Result<Page>;
    fn message(&self, room: &str, id: Uuid) -> Result<Option<Message>>;
    fn reactions(&self, room: &str, id: Uuid) -> Result<Vec<ReactionSummary>>;
    fn toggle_reaction(&self, intent: ReactionIntent, now: i64) -> Result<MessageEvent>;
    fn poll(&self, room: &str, id: Uuid) -> Result<PollSnapshot>;
    fn enqueue_poll_action(&self, event: &MessageEvent, now: i64) -> Result<()>;
    fn take_notices(&self) -> Result<Vec<Notice>>;
    fn enqueue(&self, event: &MessageEvent, now: i64) -> Result<Message>;
    fn next_outbox(&self, now: i64) -> Result<Option<MessageEvent>>;
    fn defer(&self, event: &MessageEvent, error: &Error, now: i64) -> Result<Option<Update>>;
    fn cursor(&self) -> Result<i64>;
    /// Persist the event, projection, outbox acknowledgment and optional checkpoint together.
    fn apply(
        &self,
        record: &TransportRecord,
        event: &MessageEvent,
        advance: bool,
    ) -> Result<Option<Update>>;
    fn quarantine(&self, record: &TransportRecord, reason: &Error) -> Result<()>;
}

#[derive(Clone, Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Update {
    Message {
        message: Message,
    },
    Reaction {
        room_id: String,
        target_message_id: Uuid,
    },
    Poll {
        room_id: String,
        target_message_id: Uuid,
    },
    Notice {
        notice: Notice,
    },
    Connection {
        online: bool,
    },
    Resumed,
}

pub trait NotificationPort: Send + Sync {
    fn committed(&self, update: Update);
    fn notify(&self, _notice: Notice) {}
}

pub struct MessengerService {
    account: Account,
    repository: Arc<dyn MessengerRepository>,
    notifications: Arc<dyn NotificationPort>,
}

impl MessengerService {
    pub fn new(
        account: Account,
        repository: Arc<dyn MessengerRepository>,
        notifications: Arc<dyn NotificationPort>,
    ) -> Self {
        Self {
            account,
            repository,
            notifications,
        }
    }
    pub fn account(&self) -> &Account {
        &self.account
    }
    pub fn rooms(&self) -> Result<Vec<Room>> {
        self.repository.rooms()
    }
    pub fn members(&self, room: &str) -> Result<Vec<Member>> {
        self.repository.members(room)
    }
    pub fn messages(&self, room: &str, before: Option<i64>, limit: u32) -> Result<Page> {
        if !(1..=100).contains(&limit) || before.is_some_and(|value| value <= 0) {
            return Err(Error::Invalid("page cursor or limit"));
        }
        self.repository.messages(room, before, limit)
    }
    pub fn send_message(&self, room: &str, text: &str) -> Result<Message> {
        self.send_reply(room, text, None)
    }
    pub fn message(&self, room: &str, id: Uuid) -> Result<Option<Message>> {
        self.repository.message(room, id)
    }
    pub fn reactions(&self, room: &str, id: Uuid) -> Result<Vec<ReactionSummary>> {
        self.repository.reactions(room, id)
    }
    pub fn toggle_reaction(&self, room: &str, id: Uuid, reaction: &str) -> Result<Uuid> {
        require_uuid(id)?;
        if !is_reaction(reaction) {
            return Err(Error::Invalid("reaction"));
        }
        let event = self.repository.toggle_reaction(
            ReactionIntent {
                workspace_id: self.account.workspace_id.clone(),
                room_id: room.into(),
                sender_id: self.account.user.id.clone(),
                target_message_id: id,
                reaction: reaction.into(),
            },
            now_ms(),
        )?;
        self.publish(Some(event.reaction_update()));
        Ok(event.event_id)
    }
    pub fn send_reply(&self, room: &str, text: &str, reply_to: Option<Uuid>) -> Result<Message> {
        self.send_text(room, text, reply_to, Vec::new())
    }

    pub fn send_text(
        &self,
        room: &str,
        text: &str,
        reply_to: Option<Uuid>,
        mentions: Vec<Mention>,
    ) -> Result<Message> {
        let text = if mentions.is_empty() {
            text.trim()
        } else {
            text
        };
        let data = MessageBody {
            text: text.into(),
            reply_to,
            mentions,
        };
        self.enqueue_message(
            room,
            data.version(),
            EventBody::MessageCreate {
                message_id: Uuid::new_v4(),
                data,
            },
        )
    }

    pub fn create_poll(&self, room: &str, title: &str, labels: Vec<String>) -> Result<Message> {
        let data = PollBody {
            title: title.trim().into(),
            options: labels
                .into_iter()
                .map(|label| PollOption {
                    id: Uuid::new_v4(),
                    label: label.trim().into(),
                })
                .collect(),
        };
        self.enqueue_message(
            room,
            3,
            EventBody::PollCreate {
                message_id: Uuid::new_v4(),
                data,
            },
        )
    }
    pub fn poll(&self, room: &str, id: Uuid) -> Result<PollSnapshot> {
        self.repository.poll(room, id)
    }
    pub fn vote(&self, room: &str, target: Uuid, option_id: Option<Uuid>) -> Result<Uuid> {
        self.enqueue_poll_action(
            room,
            EventBody::PollVote {
                target_message_id: target,
                option_id,
            },
        )
    }
    pub fn close_poll(&self, room: &str, target: Uuid) -> Result<Uuid> {
        self.enqueue_poll_action(
            room,
            EventBody::PollClose {
                target_message_id: target,
            },
        )
    }
    fn enqueue_poll_action(&self, room: &str, body: EventBody) -> Result<Uuid> {
        let event = self.event(room, 3, body)?;
        self.repository.enqueue_poll_action(&event, now_ms())?;
        self.publish(Some(event.poll_update()));
        Ok(event.event_id)
    }
    fn enqueue_message(&self, room: &str, version: u32, body: EventBody) -> Result<Message> {
        let event = self.event(room, version, body)?;
        let message = self.repository.enqueue(&event, now_ms())?;
        self.publish(Some(Update::Message {
            message: message.clone(),
        }));
        Ok(message)
    }
    fn event(&self, room: &str, version: u32, body: EventBody) -> Result<MessageEvent> {
        let event = MessageEvent {
            namespace: NAMESPACE.into(),
            schema_version: version,
            event_id: Uuid::new_v4(),
            workspace_id: self.account.workspace_id.clone(),
            room_id: room.into(),
            sender_id: self.account.user.id.clone(),
            body,
        };
        event.validate()?;
        Ok(event)
    }

    /// One worker owns this cycle per account. Outbox retries always use the stored event.
    pub fn synchronize(&self, provider: &dyn MessengerProvider) -> Result<()> {
        if provider.name() != self.account.provider {
            return Err(Error::Conflict);
        }
        // Pull even if a push fails: an accepted event may be present after a missing ACK.
        let push = self.flush(provider);
        let pull = self.receive(provider);
        for notice in self.repository.take_notices()? {
            self.notifications.notify(notice);
        }
        pull.and(push)
    }

    fn flush(&self, provider: &dyn MessengerProvider) -> Result<()> {
        for _ in 0..SYNC_LIMIT {
            let Some(event) = self.repository.next_outbox(now_ms())? else {
                break;
            };
            let result = provider.send(&event).and_then(|record| {
                let decoded = record.decode().map_err(|_| Error::Unknown)?;
                if event != decoded {
                    return Err(Error::Unknown);
                }
                self.dispatch(&record, &decoded, false)
            });
            if let Err(error) = result {
                if matches!(error, Error::Storage(_) | Error::Blocked(_)) {
                    return Err(error);
                }
                self.publish(self.repository.defer(&event, &error, now_ms())?);
                if matches!(error, Error::Offline | Error::Unknown) {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn receive(&self, provider: &dyn MessengerProvider) -> Result<()> {
        let after = self.repository.cursor()?;
        for record in provider.sync(after)? {
            if record.workspace_id != self.account.workspace_id {
                return Err(Error::Invalid("transport workspace mismatch"));
            }
            let result = record
                .decode()
                .and_then(|event| self.dispatch(&record, &event, true));
            match result {
                Ok(()) => (),
                Err(
                    error @ (Error::Invalid(_)
                    | Error::Unsupported(_)
                    | Error::Conflict
                    | Error::MissingReference
                    | Error::PollClosed
                    | Error::Forbidden),
                ) => self.repository.quarantine(&record, &error)?,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn dispatch(
        &self,
        record: &TransportRecord,
        event: &MessageEvent,
        advance: bool,
    ) -> Result<()> {
        self.publish(self.repository.apply(record, event, advance)?);
        Ok(())
    }

    fn publish(&self, update: Option<Update>) {
        if let Some(update) = update {
            self.notifications.committed(update);
        }
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
