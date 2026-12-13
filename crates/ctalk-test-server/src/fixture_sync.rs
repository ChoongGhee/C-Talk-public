use super::{authorized, bearer, synthetic_id, timestamp, ApiError, AppState, TokenKey};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    BatchSyncRequest, BatchSyncResponse, CacheRange, ErrorCode, MemberView, MessageKind,
    MessagePage, MessageView, ReadState, RoomAnnouncement, RoomCover, RoomEvent, RoomEventBody,
    RoomKind, RoomRole, RoomSnapshot, RoomSummary, Rooms, Seq, ServerFrame, SnapshotReason,
    SyncRoomResult, SYNC_EVENT_LIMIT, SYNC_ROOM_LIMIT,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use time::OffsetDateTime;
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Fixture {
    pub data: Arc<Mutex<Catalog>>,
    pub push: broadcast::Sender<Live>,
    #[cfg(test)]
    pub drop_next_ack: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Debug)]
pub(super) enum Live {
    Event(RoomEvent),
    Inventory(Seq),
    Read(Uuid, ctalk_protocol::MemberReadCursor),
    Presence { user_id: Uuid, online: bool },
}

pub(super) struct Catalog {
    pub epoch: Seq,
    pub rooms: Vec<FixtureRoom>,
    pub receipts: HashMap<(Uuid, Uuid), (String, ctalk_protocol::CommandReceipt)>,
}

pub(super) struct FixtureRoom {
    pub id: Uuid,
    pub name: String,
    pub announcement: Option<String>,
    pub cover_jpeg: Option<String>,
    pub members: Vec<MemberView>,
    pub messages: Vec<MessageView>,
    pub events: Vec<RoomEvent>,
    pub retained_from: Seq,
    pub archived: bool,
    pub kind: RoomKind,
    pub reads: HashMap<Uuid, Seq>,
}

impl Fixture {
    pub fn new() -> Self {
        let rooms = ["연결 검증", "세션 검증"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let mut room = FixtureRoom {
                    id: synthetic_id(10 + index as u128),
                    name: name.into(),
                    announcement: None,
                    cover_jpeg: None,
                    members: vec![
                        MemberView {
                            user_id: synthetic_id(1),
                            display_name: "테스트 앨리스".into(),
                            membership_id: synthetic_id(20 + index as u128),
                            room_role: RoomRole::Owner,
                        },
                        MemberView {
                            user_id: synthetic_id(2),
                            display_name: "테스트 밥".into(),
                            membership_id: synthetic_id(22 + index as u128),
                            room_role: RoomRole::Member,
                        },
                    ],
                    messages: Vec::new(),
                    events: Vec::new(),
                    retained_from: Seq(1),
                    archived: false,
                    kind: RoomKind::Group,
                    reads: HashMap::new(),
                };
                for number in 1..=3 {
                    room.append(format!("동기화 샘플 {number}"));
                }
                room
            })
            .collect();
        Self {
            data: Arc::new(Mutex::new(Catalog {
                epoch: Seq(1),
                rooms,
                receipts: HashMap::new(),
            })),
            push: broadcast::channel(256).0,
            #[cfg(test)]
            drop_next_ack: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn frame_for(&self, user: Uuid, event: RoomEvent) -> Option<ServerFrame> {
        let data = self.data.lock().unwrap();
        let membership = data
            .rooms
            .iter()
            .find(|room| room.id == event.room_id)?
            .member(user)?;
        Some(ServerFrame::RoomEvent {
            membership_id: membership.membership_id,
            event: Box::new(event),
        })
    }
}

impl FixtureRoom {
    pub fn append(&mut self, text: String) -> RoomEvent {
        let message = MessageView {
            room_id: self.id,
            message_id: Uuid::new_v4(),
            message_seq: Seq(self.messages.len() as i64 + 1),
            sender_id: synthetic_id(1),
            kind: MessageKind::Text,
            system: false,
            imported_byline: None,
            created_at: timestamp(OffsetDateTime::now_utc()),
            edited_at: None,
            deleted_at: None,
            text: Some(text),
            reply_to_message_id: None,
            mentions: vec![],
            reactions: vec![],
            poll: None,
            attachments: vec![],
        };
        let event = RoomEvent {
            event_id: Uuid::new_v4(),
            room_id: self.id,
            event_seq: Seq(self.events.len() as i64 + 1),
            actor_user_id: Some(message.sender_id),
            command_id: None,
            occurred_at: message.created_at.clone(),
            payload: RoomEventBody::MessageCreated {
                message: message.clone(),
            },
        };
        self.messages.push(message);
        self.events.push(event.clone());
        event
    }
    pub fn member(&self, user: Uuid) -> Option<&MemberView> {
        self.members.iter().find(|member| member.user_id == user)
    }
    pub fn summary(&self, user: Uuid) -> Option<RoomSummary> {
        let membership_id = self.member(user)?.membership_id;
        Some(RoomSummary {
            import_count: 0,
            room_id: self.id,
            kind: self.kind,
            multiple_polls: true,
            everyone_mentions: self.kind == RoomKind::Group,
            announcement: (self.kind == RoomKind::Group).then(|| RoomAnnouncement {
                text: self.announcement.clone(),
                ..RoomAnnouncement::default()
            }),
            cover: (self.kind == RoomKind::Group).then(|| RoomCover {
                jpeg: self.cover_jpeg.clone(),
            }),
            self_chat: self.kind == RoomKind::Direct && self.members.len() == 1,
            member_reads: Some(
                self.members
                    .iter()
                    .map(|member| ctalk_protocol::MemberReadCursor {
                        user_id: member.user_id,
                        membership_id: member.membership_id,
                        last_read_message_seq: self
                            .reads
                            .get(&member.user_id)
                            .copied()
                            .unwrap_or_default(),
                    })
                    .collect(),
            ),
            name: if self.kind == RoomKind::Direct {
                self.members
                    .iter()
                    .find(|member| member.user_id != user)
                    .map(|member| member.display_name.clone())
                    .unwrap_or_else(|| self.name.clone())
            } else {
                self.name.clone()
            },
            membership_id,
            head_event_seq: Seq(self.events.len() as i64),
            head_message_seq: Seq(self.messages.len() as i64),
            archived: self.archived,
            read_state: ReadState {
                room_id: self.id,
                membership_id,
                last_read_message_seq: self.reads.get(&user).copied().unwrap_or_default(),
            },
            unread_count: self
                .messages
                .iter()
                .filter(|message| {
                    message.sender_id != user
                        && message.kind != MessageKind::Deleted
                        && message.message_seq > self.reads.get(&user).copied().unwrap_or_default()
                })
                .count() as u64,
        })
    }
}

pub(super) fn user(state: &AppState, token: TokenKey) -> Result<Uuid, ApiError> {
    Ok(authorized(&mut state.records.lock().unwrap(), token)?
        .user
        .user_id)
}

pub(super) fn public_message(message: &MessageView) -> MessageView {
    let mut copy = message.clone();
    if let Some(poll) = copy.poll.as_mut().filter(|poll| poll.anonymous) {
        for vote in poll.votes.drain(..) {
            *poll.counts.entry(vote.option_id).or_default() += 1;
        }
    }
    copy
}

pub(super) async fn own_poll_vote(
    State(state): State<AppState>,
    Path((room, message)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<Option<Uuid>>, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let data = state.fixture.data.lock().unwrap();
    let room = data.rooms.iter().find(|entry| entry.id == room && entry.member(actor).is_some())
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    let poll = room.messages.iter().find(|item| item.message_id == message)
        .and_then(|item| item.poll.as_ref()).ok_or(ApiError(ErrorCode::MessageNotFound))?;
    Ok(Json(poll.votes.iter().find(|vote| vote.user_id == actor).map(|vote| vote.option_id)))
}

pub(super) async fn own_poll_votes(
    State(state): State<AppState>,
    Path((room, message)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<Vec<Uuid>>, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let data = state.fixture.data.lock().unwrap();
    let room = data.rooms.iter().find(|entry| entry.id == room && entry.member(actor).is_some())
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    let poll = room.messages.iter().find(|item| item.message_id == message)
        .and_then(|item| item.poll.as_ref()).ok_or(ApiError(ErrorCode::MessageNotFound))?;
    Ok(Json(poll.votes.iter().filter(|vote| vote.user_id == actor).map(|vote| vote.option_id).collect()))
}

pub(super) async fn inventory(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Rooms>, ApiError> {
    let user = user(&state, bearer(&headers)?)?;
    let data = state.fixture.data.lock().unwrap();
    Ok(Json(Rooms {
        membership_version: data.epoch,
        rooms: data
            .rooms
            .iter()
            .filter_map(|room| room.summary(user))
            .collect(),
    }))
}

pub(super) async fn sync(
    State(state): State<AppState>,
    headers: HeaderMap,
    input: Result<Json<BatchSyncRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<BatchSyncResponse>, ApiError> {
    let user = user(&state, bearer(&headers)?)?;
    let Json(input) = input.map_err(|_| ApiError(ErrorCode::InvalidRequest))?;
    let mut ids = HashSet::new();
    if input.rooms.len() > SYNC_ROOM_LIMIT
        || input.rooms.iter().any(|cursor| {
            !ids.insert(cursor.room_id)
                || cursor
                    .limit
                    .is_some_and(|limit| !(1..=SYNC_EVENT_LIMIT).contains(&limit))
        })
    {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let data = state.fixture.data.lock().unwrap();
    let inventory_changed = data.epoch != input.membership_version;
    let rooms = if inventory_changed {
        vec![]
    } else {
        input
            .rooms
            .into_iter()
            .map(|cursor| {
                let room_id = cursor.room_id;
                let Some(room) = data.rooms.iter().find(|room| room.id == room_id) else {
                    return SyncRoomResult::Revoked { room_id };
                };
                let Some(summary) = room
                    .summary(user)
                    .filter(|summary| summary.membership_id == cursor.membership_id)
                else {
                    return SyncRoomResult::Revoked { room_id };
                };
                let membership_id = summary.membership_id;
                let through_event_seq = summary.head_event_seq;
                let after = cursor.after_event_seq;
                let reason = if after > through_event_seq {
                    Some(SnapshotReason::CursorAhead)
                } else if after.0 < room.retained_from.0 - 1 {
                    Some(SnapshotReason::CursorExpired)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    return SyncRoomResult::SnapshotRequired {
                        room_id,
                        membership_id,
                        reason,
                    };
                }
                let events: Vec<_> = room
                    .events
                    .iter()
                    .skip(after.0 as usize)
                    .take(cursor.limit.unwrap_or(SYNC_EVENT_LIMIT))
                    .cloned()
                    .collect();
                let next_after_event_seq = events.last().map_or(after, |event| event.event_seq);
                SyncRoomResult::Ok {
                    room_id,
                    membership_id,
                    through_event_seq,
                    events,
                    next_after_event_seq,
                    has_more: next_after_event_seq < through_event_seq,
                    read_state: summary.read_state,
                    unread_count: summary.unread_count,
                }
            })
            .collect()
    };
    Ok(Json(BatchSyncResponse {
        membership_version: data.epoch,
        inventory_changed,
        rooms,
    }))
}

fn limit(query: &HashMap<String, String>) -> Result<usize, ApiError> {
    query
        .get("limit")
        .map(|value| {
            value
                .parse::<usize>()
                .ok()
                .filter(|value| (1..=100).contains(value))
                .ok_or(ApiError(ErrorCode::InvalidRequest))
        })
        .unwrap_or(Ok(50))
}

pub(super) fn range(messages: &[MessageView]) -> Option<CacheRange> {
    messages
        .first()
        .zip(messages.last())
        .map(|(start, end)| CacheRange {
            start_message_seq: start.message_seq,
            end_message_seq: end.message_seq,
        })
}

pub(super) async fn snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<RoomSnapshot>, ApiError> {
    let user = user(&state, bearer(&headers)?)?;
    let limit = limit(&query)?;
    let data = state.fixture.data.lock().unwrap();
    let room = data
        .rooms
        .iter()
        .find(|room| room.id == room_id)
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    let summary = room
        .summary(user)
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    let messages = room.messages[room.messages.len().saturating_sub(limit)..].iter().map(public_message).collect::<Vec<_>>();
    Ok(Json(RoomSnapshot {
        membership_version: data.epoch,
        snapshot_event_seq: summary.head_event_seq,
        room: summary,
        members: room.members.clone(),
        covered_range: range(&messages),
        messages,
    }))
}

pub(super) async fn history(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<MessagePage>, ApiError> {
    let user = user(&state, bearer(&headers)?)?;
    let limit = limit(&query)?;
    let boundary = |key: &str| {
        query
            .get(key)
            .map(|value| {
                Seq::try_from(value.clone()).map_err(|_| ApiError(ErrorCode::InvalidRequest))
            })
            .transpose()
    };
    let before = boundary("beforeMessageSeq")?;
    let after = boundary("afterMessageSeq")?;
    if before.is_some() && after.is_some() {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let data = state.fixture.data.lock().unwrap();
    let room = data
        .rooms
        .iter()
        .find(|room| room.id == room_id)
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    let summary = room
        .summary(user)
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    let start = after.map_or(0, |after| {
        room.messages
            .partition_point(|message| message.message_seq <= after)
    });
    let end = before.map_or(room.messages.len(), |before| {
        room.messages
            .partition_point(|message| message.message_seq < before)
    });
    let (start, end) = if after.is_some() {
        (start, end.min(start + limit))
    } else {
        (start.max(end.saturating_sub(limit)), end)
    };
    let messages = room.messages[start..end].iter().map(public_message).collect::<Vec<_>>();
    Ok(Json(MessagePage {
        room_id,
        membership_id: summary.membership_id,
        as_of_event_seq: summary.head_event_seq,
        covered_range: range(&messages),
        next_before_message_seq: messages
            .first()
            .filter(|_| start > 0)
            .map(|message| message.message_seq),
        next_after_message_seq: messages
            .last()
            .filter(|_| end < room.messages.len())
            .map(|message| message.message_seq),
        messages,
    }))
}
