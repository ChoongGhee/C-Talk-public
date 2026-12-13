use super::{
    account, bearer,
    fixture_sync::{range, user, Catalog, Fixture, FixtureRoom, Live},
    timestamp, ApiError, AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use ctalk_protocol::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use time::OffsetDateTime;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

type ApplicationResult<T> = Result<T, ErrorCode>;
type Effects = (Option<RoomEvent>, bool);

fn directory_users() -> Vec<UserView> {
    ["alice", "bob", "charlie", "admin"]
        .into_iter()
        .filter_map(|name| account(name, "ctalk-test"))
        .collect()
}

fn room_member(id: Uuid, role: RoomRole) -> ApplicationResult<MemberView> {
    let profile = directory_users()
        .into_iter()
        .find(|entry| entry.user_id == id)
        .ok_or(ErrorCode::InvalidRequest)?;
    Ok(MemberView {
        user_id: id,
        display_name: profile.display_name,
        membership_id: Uuid::new_v4(),
        room_role: role,
    })
}

fn reject(command: &Command, error: ErrorCode) -> CommandReceipt {
    CommandReceipt {
        command_id: command.command_id,
        outcome: Outcome::Rejected,
        room_id: command.room_id,
        membership_id: None,
        message_id: command.body.message_id(),
        message_seq: None,
        event_id: None,
        event_seq: None,
        read_state: None,
        unread_count: None,
        read_head_message_seq: None,
        error: Some(ErrorBody {
            code: error,
            message: format!("{error:?}"),
            retryable: false,
        }),
    }
}

impl Fixture {
    pub fn command(&self, actor: Uuid, command: Command) -> CommandReceipt {
        let mut data = self.data.lock().unwrap();
        let key = (actor, command.command_id);
        let shape = serde_json::to_string(&command).expect("typed v1 command");
        if command.command_id.get_version_num() != 4 {
            return reject(&command, ErrorCode::InvalidRequest);
        }
        if let Some((previous, receipt)) = data.receipts.get(&key) {
            if !receipt_access(&data, actor, receipt) {
                return reject(&command, ErrorCode::RoomNotFound);
            }
            if *previous != shape {
                return reject(&command, ErrorCode::CommandIdConflict);
            }
            return receipt.clone();
        }
        let mut receipt = CommandReceipt {
            outcome: Outcome::Committed,
            error: None,
            ..reject(&command, ErrorCode::InvalidRequest)
        };
        match apply(&mut data, actor, &command, &mut receipt) {
            Ok((event, inventory)) => {
                data.receipts.insert(key, (shape, receipt.clone()));
                if inventory {
                    let _ = self.push.send(Live::Inventory(data.epoch));
                }
                if let Some(event) = event {
                    let _ = self.push.send(Live::Event(event));
                }
                if let Some(read) = &receipt.read_state {
                    let _ = self.push.send(Live::Read(
                        read.room_id,
                        MemberReadCursor {
                            user_id: actor,
                            membership_id: read.membership_id,
                            last_read_message_seq: read.last_read_message_seq,
                        },
                    ));
                }
            }
            Err(error) => {
                receipt.outcome = Outcome::Rejected;
                receipt.error = reject(&command, error).error;
                if receipt.room_id.is_none() || receipt.membership_id.is_some() {
                    data.receipts.insert(key, (shape, receipt.clone()));
                }
            }
        }
        receipt
    }
}

fn receipt_access(data: &Catalog, actor: Uuid, receipt: &CommandReceipt) -> bool {
    match receipt.room_id {
        None => true,
        Some(room) => data
            .rooms
            .iter()
            .find(|item| item.id == room)
            .and_then(|room| room.member(actor))
            .is_some_and(|member| Some(member.membership_id) == receipt.membership_id),
    }
}
fn append_event(
    room: &mut FixtureRoom,
    actor: Uuid,
    command: Uuid,
    body: RoomEventBody,
    receipt: &mut CommandReceipt,
) -> RoomEvent {
    let event = RoomEvent {
        event_id: Uuid::new_v4(),
        room_id: room.id,
        event_seq: Seq(room.events.len() as i64 + 1),
        actor_user_id: (!body.is_anonymous_poll_update()).then_some(actor),
        command_id: (!body.is_anonymous_poll_update()).then_some(command),
        occurred_at: timestamp(OffsetDateTime::now_utc()),
        payload: body,
    };
    receipt.event_id = Some(event.event_id);
    receipt.event_seq = Some(event.event_seq);
    room.events.push(event.clone());
    event
}
fn create_room(
    data: &mut Catalog,
    actor: Uuid,
    command: &Command,
    kind: RoomKind,
    name: &Option<String>,
    ids: &[Uuid],
    receipt: &mut CommandReceipt,
) -> ApplicationResult<Effects> {
    if command.room_id.is_some()
        || ids.is_empty()
        || ids.len() > 59
        || (kind == RoomKind::Group && ids.contains(&actor))
        || ids.iter().copied().collect::<HashSet<_>>().len() != ids.len()
        || (kind == RoomKind::Direct && (ids.len() != 1 || name.is_some()))
    {
        return Err(ErrorCode::InvalidRequest);
    }
    let self_chat = kind == RoomKind::Direct && ids[0] == actor;
    let other = ids
        .iter()
        .filter(|&&id| id != actor)
        .map(|id| room_member(*id, RoomRole::Member))
        .collect::<ApplicationResult<Vec<_>>>()?;
    let name = match kind {
        RoomKind::Direct if self_chat => "나와 대화하기".into(),
        RoomKind::Direct => other[0].display_name.clone(),
        RoomKind::Group => name
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty() && text.chars().count() <= 80)
            .ok_or(ErrorCode::InvalidRequest)?
            .to_owned(),
    };
    if kind == RoomKind::Direct {
        if let Some(room) = data.rooms.iter().find(|room| {
            room.kind == RoomKind::Direct
                && room.member(actor).is_some()
                && room.member(ids[0]).is_some()
                && room.members.len() == if self_chat { 1 } else { 2 }
        }) {
            receipt.room_id = Some(room.id);
            receipt.membership_id = room.member(actor).map(|entry| entry.membership_id);
            return Ok((None, false));
        }
    }
    let owner = room_member(actor, RoomRole::Owner)?;
    receipt.membership_id = Some(owner.membership_id);
    let mut members = vec![owner];
    members.extend(other);
    let mut room = FixtureRoom {
        id: Uuid::new_v4(),
        name: name.clone(),
        announcement: None,
        cover_jpeg: None,
        members,
        messages: vec![],
        events: vec![],
        retained_from: Seq(1),
        archived: false,
        kind,
        reads: HashMap::new(),
    };
    receipt.room_id = Some(room.id);
    let event = append_event(
        &mut room,
        actor,
        command.command_id,
        RoomEventBody::RoomCreated {
            kind,
            name,
            archived: false,
        },
        receipt,
    );
    data.rooms.push(room);
    data.epoch.0 += 1;
    Ok((Some(event), true))
}
fn apply(
    data: &mut Catalog,
    actor: Uuid,
    command: &Command,
    receipt: &mut CommandReceipt,
) -> ApplicationResult<Effects> {
    if let CommandBody::RoomCreate {
        kind,
        name,
        member_ids,
    } = &command.body
    {
        return create_room(data, actor, command, *kind, name, member_ids, receipt);
    }
    let room_id = command.room_id.ok_or(ErrorCode::InvalidRequest)?;
    let room = data
        .rooms
        .iter_mut()
        .find(|room| room.id == room_id)
        .ok_or(ErrorCode::RoomNotFound)?;
    let member = room.member(actor).cloned().ok_or(ErrorCode::RoomNotFound)?;
    receipt.membership_id = Some(member.membership_id);
    if room.archived
        && !matches!(
            command.body,
            CommandBody::RoomArchive { .. }
                | CommandBody::RoomMembersSet { .. }
                | CommandBody::ReadAdvance { .. }
        )
    {
        return Err(ErrorCode::RoomArchived);
    }
    let (body, inventory) = match &command.body {
        CommandBody::RoomMembersSet {
            add_user_ids,
            remove_user_ids,
        } => {
            if room.kind != RoomKind::Group
                || !matches!(member.room_role, RoomRole::Owner)
                || remove_user_ids.contains(&actor)
            {
                return Err(ErrorCode::Forbidden);
            }
            let mut seen = HashSet::new();
            if add_user_ids
                .iter()
                .chain(remove_user_ids)
                .any(|id| !seen.insert(id))
            {
                return Err(ErrorCode::InvalidRequest);
            }
            let added = add_user_ids
                .iter()
                .filter(|id| room.member(**id).is_none())
                .map(|id| room_member(*id, RoomRole::Member))
                .collect::<ApplicationResult<Vec<_>>>()?;
            let removed: Vec<_> = remove_user_ids
                .iter()
                .filter(|id| room.member(**id).is_some())
                .copied()
                .collect();
            if added.is_empty() && removed.is_empty() {
                return Ok((None, false));
            }
            room.members
                .retain(|entry| !removed.contains(&entry.user_id));
            room.reads.retain(|user, _| !removed.contains(user));
            room.members.extend(added.clone());
            (
                RoomEventBody::MembersChanged {
                    added,
                    removed_user_ids: removed,
                },
                true,
            )
        }
        CommandBody::RoomArchive { archived } => {
            if !matches!(member.room_role, RoomRole::Owner) {
                return Err(ErrorCode::Forbidden);
            }
            if room.archived == *archived {
                return Ok((None, false));
            }
            room.archived = *archived;
            (
                RoomEventBody::RoomUpdated {
                    thread_change: None,
                    name: room.name.clone(),
                    archived: *archived,
                    announcement: None,
                    cover: None,
                },
                false,
            )
        }
        CommandBody::RoomAnnouncementSet { text } => {
            if room.kind != RoomKind::Group || !matches!(member.room_role, RoomRole::Owner) {
                return Err(ErrorCode::Forbidden);
            }
            let text = normalize_announcement(text.as_deref())?;
            if room.announcement.as_deref() == text {
                return Ok((None, false));
            }
            room.announcement = text.map(str::to_owned);
            (
                RoomEventBody::RoomUpdated {
                    thread_change: None,
                    name: room.name.clone(),
                    archived: room.archived,
                    announcement: Some(RoomAnnouncement {
                        text: room.announcement.clone(),
                        ..RoomAnnouncement::default()
                    }),
                    cover: None,
                },
                false,
            )
        }
        CommandBody::RoomCoverSet { jpeg } => {
            if room.kind != RoomKind::Group || !matches!(member.room_role, RoomRole::Owner) {
                return Err(ErrorCode::Forbidden);
            }
            if jpeg
                .as_ref()
                .is_some_and(|jpeg| jpeg.len() > AVATAR_BASE64_LIMIT || !jpeg.starts_with("/9j/"))
            {
                return Err(ErrorCode::InvalidRequest);
            }
            if &room.cover_jpeg == jpeg {
                return Ok((None, false));
            }
            room.cover_jpeg.clone_from(jpeg);
            (
                RoomEventBody::RoomUpdated {
                    thread_change: None,
                    name: room.name.clone(),
                    archived: room.archived,
                    announcement: None,
                    cover: Some(RoomCover { jpeg: jpeg.clone() }),
                },
                false,
            )
        }
        CommandBody::ReadAdvance {
            last_read_message_seq,
        } => {
            if last_read_message_seq.0 > room.messages.len() as i64 {
                return Err(ErrorCode::InvalidRequest);
            }
            let read = room.reads.entry(actor).or_default();
            *read = (*read).max(*last_read_message_seq);
            receipt.read_state = Some(ReadState {
                room_id,
                membership_id: member.membership_id,
                last_read_message_seq: *read,
            });
            let summary = room.summary(actor).expect("validated active membership");
            receipt.unread_count = Some(summary.unread_count);
            receipt.read_head_message_seq = Some(summary.head_message_seq);
            return Ok((None, false));
        }
        CommandBody::MessageCreate {
            message_id,
            text,
            reply_to_message_id,
            mentions,
            attachment_ids,
        } => {
            validate_text(room, text, mentions)?;
            if !attachment_ids.is_empty() {
                return Err(ErrorCode::UnsupportedCommand);
            }
            if reply_to_message_id.is_some_and(|id| {
                !room
                    .messages
                    .iter()
                    .any(|item| item.message_id == id && item.kind != MessageKind::Deleted)
            }) {
                return Err(ErrorCode::MessageNotFound);
            }
            let mut message = create_message(room, actor, *message_id)?;
            message.text = Some(text.clone());
            message.reply_to_message_id = *reply_to_message_id;
            message.mentions = mentions.clone();
            put_message(room, &message, receipt);
            (RoomEventBody::MessageCreated { message }, false)
        }
        CommandBody::PollCreateMultiple { message_id, title, options, .. } | CommandBody::PollCreate {
            message_id,
            title,
            options,
        } | CommandBody::PollCreateAnonymous {
            message_id,
            title,
            options,
        } => {
            let title = title.trim();
            let mut ids = HashSet::new();
            let mut labels = HashSet::new();
            if title.is_empty()
                || title.chars().count() > 200
                || !(2..=12).contains(&options.len())
                || options.iter().any(|option| {
                    option.option_id.get_version_num() != 4
                        || !ids.insert(option.option_id)
                        || option.label.trim().is_empty()
                        || option.label.chars().count() > 100
                        || !labels.insert(option.label.trim())
                })
            {
                return Err(ErrorCode::InvalidRequest);
            }
            let mut message = create_message(room, actor, *message_id)?;
            message.kind = MessageKind::Poll;
            message.poll = Some(PollView {
                title: title.into(),
                options: options.clone(),
                votes: vec![],
                closed_event_seq: None,
                multiple: matches!(&command.body, CommandBody::PollCreateMultiple { .. }),
                participant_count: matches!(&command.body, CommandBody::PollCreateMultiple { .. }).then_some(0),
                anonymous: matches!(&command.body, CommandBody::PollCreateAnonymous { .. }
                    | CommandBody::PollCreateMultiple { anonymous: true, .. }),
                counts: Default::default(),
            });
            put_message(room, &message, receipt);
            (RoomEventBody::MessageCreated { message }, false)
        }
        body => {
            if let CommandBody::MessageEdit { text, mentions, .. } = body {
                validate_text(room, text, mentions)?;
            }
            let id = body.message_id().ok_or(ErrorCode::UnsupportedCommand)?;
            let next_event = Seq(room.events.len() as i64 + 1);
            let message = room
                .messages
                .iter_mut()
                .find(|item| item.message_id == id)
                .ok_or(ErrorCode::MessageNotFound)?;
            receipt.message_seq = Some(message.message_seq);
            let Some(change) = change_message(message, actor, body, next_event)? else {
                return Ok((None, false));
            };
            (change, false)
        }
    };
    let event = append_event(room, actor, command.command_id, body, receipt);
    if inventory {
        data.epoch.0 += 1;
    }
    Ok((Some(event), inventory))
}

fn validate_text(
    room: &FixtureRoom,
    text: &str,
    mentions: &[MentionView],
) -> ApplicationResult<()> {
    let size = text.chars().count();
    if text.trim().is_empty() || size > 4096 {
        return Err(ErrorCode::InvalidRequest);
    }
    let mut end = 0;
    for mark in mentions {
        if mark.start < end
            || mark.start >= mark.end
            || mark.end as usize > size
            || if mark.user_id.is_nil() {
                room.kind != RoomKind::Group || !mark.valid_everyone_token(text)
            } else {
                room.member(mark.user_id).is_none()
            }
        {
            return Err(ErrorCode::InvalidRequest);
        }
        end = mark.end;
    }
    Ok(())
}
fn create_message(room: &FixtureRoom, actor: Uuid, id: Uuid) -> ApplicationResult<MessageView> {
    if id.get_version_num() != 4 {
        return Err(ErrorCode::InvalidRequest);
    }
    if room.messages.iter().any(|item| item.message_id == id) {
        return Err(ErrorCode::MessageIdConflict);
    }
    Ok(MessageView {
        room_id: room.id,
        message_id: id,
        message_seq: Seq(room.messages.len() as i64 + 1),
        sender_id: actor,
        kind: MessageKind::Text,
        system: false,
        imported_byline: None,
        created_at: timestamp(OffsetDateTime::now_utc()),
        edited_at: None,
        deleted_at: None,
        text: None,
        reply_to_message_id: None,
        mentions: vec![],
        reactions: vec![],
        poll: None,
        attachments: vec![],
    })
}
fn put_message(room: &mut FixtureRoom, message: &MessageView, receipt: &mut CommandReceipt) {
    receipt.message_seq = Some(message.message_seq);
    room.messages.push(message.clone());
}
fn change_message(
    message: &mut MessageView,
    actor: Uuid,
    body: &CommandBody,
    next_event: Seq,
) -> ApplicationResult<Option<RoomEventBody>> {
    let id = message.message_id;
    if matches!(
        body,
        CommandBody::MessageEdit { .. } | CommandBody::MessageDelete { .. }
    ) && message.sender_id != actor
    {
        return Err(ErrorCode::Forbidden);
    }
    if message.kind == MessageKind::Deleted {
        return if matches!(body, CommandBody::MessageDelete { .. }) {
            Ok(None)
        } else {
            Err(ErrorCode::MessageNotFound)
        };
    }
    let change = match body {
        CommandBody::MessageEdit { text, mentions, .. } => {
            if message.kind != MessageKind::Text {
                return Err(ErrorCode::InvalidRequest);
            }
            message.text = Some(text.clone());
            message.mentions = mentions.clone();
            message.edited_at = Some(timestamp(OffsetDateTime::now_utc()));
            RoomEventBody::MessageUpdated {
                message: message.clone(),
            }
        }
        CommandBody::MessageDelete { .. } => {
            message.kind = MessageKind::Deleted;
            message.deleted_at = Some(timestamp(OffsetDateTime::now_utc()));
            message.text = None;
            message.reply_to_message_id = None;
            message.mentions.clear();
            message.reactions.clear();
            message.poll = None;
            message.attachments.clear();
            RoomEventBody::MessageDeleted {
                message: message.clone(),
            }
        }
        CommandBody::ReactionSet {
            reaction_id,
            active,
            ..
        } => {
            if reaction_id.is_empty()
                || reaction_id.len() > 64
                || !reaction_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err(ErrorCode::InvalidRequest);
            }
            let exists = message
                .reactions
                .iter()
                .any(|entry| entry.reaction_id == *reaction_id && entry.user_ids.contains(&actor));
            if exists == *active {
                return Ok(None);
            }
            if let Some(entry) = message
                .reactions
                .iter_mut()
                .find(|entry| entry.reaction_id == *reaction_id)
            {
                if *active {
                    entry.user_ids.push(actor);
                } else {
                    entry.user_ids.retain(|user| *user != actor);
                }
            } else {
                message.reactions.push(ReactionView {
                    reaction_id: reaction_id.clone(),
                    user_ids: vec![actor],
                });
            }
            message.reactions.retain(|entry| !entry.user_ids.is_empty());
            RoomEventBody::ReactionChanged {
                message_id: id,
                user_id: actor,
                reaction_id: reaction_id.clone(),
                active: *active,
                target_author_id: message.imported_byline.is_none().then_some(message.sender_id),
            }
        }
        CommandBody::PollChoiceSet { option_id, active, .. } => {
            let poll = message.poll.as_mut().ok_or(ErrorCode::InvalidRequest)?;
            if poll.closed_event_seq.is_some() {
                return Err(ErrorCode::PollClosed);
            }
            if !poll.multiple || (*active && option_id.is_none())
                || option_id.is_some_and(|id| !poll.options.iter().any(|o| o.option_id == id)) {
                return Err(ErrorCode::InvalidRequest);
            }
            let previous = poll.votes.len();
            poll.votes.retain(|v| v.user_id != actor || option_id.is_some_and(|id| id != v.option_id));
            if let Some(option_id) = option_id.filter(|_| *active) {
                poll.votes.push(VoteView { user_id: actor, option_id });
            }
            if previous == poll.votes.len() {
                return Ok(None);
            }
            poll.participant_count = Some(poll.votes.iter().map(|v| v.user_id).collect::<HashSet<_>>().len() as u32);
            RoomEventBody::MessageUpdated { message: super::fixture_sync::public_message(message) }
        }
        CommandBody::PollVote { option_id, .. } => {
            let poll = message.poll.as_mut().ok_or(ErrorCode::InvalidRequest)?;
            if poll.closed_event_seq.is_some() {
                return Err(ErrorCode::PollClosed);
            }
            if poll.multiple || option_id
                .is_some_and(|option| !poll.options.iter().any(|entry| entry.option_id == option))
            {
                return Err(ErrorCode::InvalidRequest);
            }
            let before = poll
                .votes
                .iter()
                .find(|vote| vote.user_id == actor)
                .map(|entry| entry.option_id);
            if before == *option_id {
                return Ok(None);
            }
            poll.votes.retain(|entry| entry.user_id != actor);
            if let Some(option) = option_id {
                poll.votes.push(VoteView {
                    user_id: actor,
                    option_id: *option,
                });
            }
            if poll.anonymous {
                RoomEventBody::MessageUpdated { message: super::fixture_sync::public_message(message) }
            } else {
                RoomEventBody::PollVoteChanged { message_id: id, user_id: actor, option_id: *option_id }
            }
        }
        CommandBody::PollClose { .. } => {
            if message.sender_id != actor {
                return Err(ErrorCode::Forbidden);
            }
            let poll = message.poll.as_mut().ok_or(ErrorCode::InvalidRequest)?;
            if poll.closed_event_seq.is_some() {
                return Ok(None);
            }
            poll.closed_event_seq = Some(next_event);
            RoomEventBody::PollClosed {
                message_id: id,
                closed_event_seq: next_event,
            }
        }
        _ => return Err(ErrorCode::UnsupportedCommand),
    };
    Ok(Some(change))
}

pub(super) async fn directory(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<UserView>>, ApiError> {
    user(&state, bearer(&headers)?)?;
    Ok(Json(
        state
            .admin
            .data
            .lock()
            .unwrap()
            .users
            .iter()
            .filter(|user| !user.disabled)
            .map(|user| user.user.clone())
            .collect(),
    ))
}
pub(super) async fn directory_snapshot(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    user(&state, bearer(&headers)?)?;
    let directory = state.admin.data.lock().unwrap();
    let members = directory
        .users
        .iter()
        .filter(|user| !user.disabled)
        .map(|user| DirectoryMember {
            user: user.user.clone(),
            profile: user.profile.clone(),
            avatar_jpeg: directory.avatars.get(&user.user.user_id).cloned(),
        })
        .collect();
    let body = serde_json::to_vec(&DirectorySnapshot {
        organizations: vec![],
        members,
    })
    .expect("serializable fixture directory");
    let digest: String = Sha256::digest(&body)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let etag = format!("\"{digest}\"");
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|value| value == etag.as_str())
    {
        return Ok((StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response());
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".into()),
            (header::ETAG, etag),
        ],
        body,
    )
        .into_response())
}

pub(super) async fn set_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(avatar): Json<Option<String>>,
) -> Result<StatusCode, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let mut directory = state.admin.data.lock().unwrap();
    if let Some(avatar) = avatar {
        if avatar.len() > AVATAR_BASE64_LIMIT || !avatar.starts_with("/9j/") {
            return Err(ApiError(ErrorCode::InvalidRequest));
        }
        directory.avatars.insert(actor, avatar);
    } else {
        directory.avatars.remove(&actor);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn lookup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<CommandLookup>, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let data = state.fixture.data.lock().unwrap();
    let Some((_, receipt)) = data.receipts.get(&(actor, id)) else {
        return Ok(Json(CommandLookup::NotFound));
    };
    if !receipt_access(&data, actor, receipt) {
        return Err(ApiError(ErrorCode::RoomNotFound));
    }
    Ok(Json(match receipt.outcome {
        Outcome::Committed => CommandLookup::Committed {
            receipt: receipt.clone(),
        },
        Outcome::Rejected => CommandLookup::Rejected {
            receipt: receipt.clone(),
        },
    }))
}
fn view(
    data: &Catalog,
    actor: Uuid,
    room_id: Uuid,
) -> Result<(&FixtureRoom, RoomSummary), ApiError> {
    let room = data
        .rooms
        .iter()
        .find(|entry| entry.id == room_id)
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    Ok((
        room,
        room.summary(actor)
            .ok_or(ApiError(ErrorCode::RoomNotFound))?,
    ))
}
pub(super) async fn members(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let data = state.fixture.data.lock().unwrap();
    let (room, summary) = view(&data, actor, room_id)?;
    Ok(Json(
        serde_json::json!({"roomId":room_id,"membershipId":summary.membership_id,
        "asOfEventSeq":summary.head_event_seq,"members":room.members}),
    ))
}
fn text_key(value: &str) -> String {
    value
        .nfc()
        .collect::<String>()
        .to_lowercase()
        .nfc()
        .collect()
}
fn query_integer(
    query: &HashMap<String, String>,
    field: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, ApiError> {
    query.get(field).map_or(Ok(default), |value| {
        value
            .parse::<usize>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or(ApiError(ErrorCode::InvalidRequest))
    })
}
pub(super) async fn search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<SearchResult>, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let text = query
        .get("q")
        .map(|text| text.trim())
        .filter(|text| (1..=128).contains(&text.chars().count()))
        .ok_or(ApiError(ErrorCode::InvalidRequest))?;
    let key = text_key(text);
    let limit = query_integer(&query, "limit", 30, 1, 100)?;
    let before = query
        .get("beforeMessageSeq")
        .map(|value| Seq::try_from(value.clone()))
        .transpose()
        .map_err(|_| ApiError(ErrorCode::InvalidRequest))?;
    let data = state.fixture.data.lock().unwrap();
    let (room, summary) = view(&data, actor, room_id)?;
    let mut hits: Vec<_> = room
        .messages
        .iter()
        .rev()
        .filter(|message| {
            message.kind != MessageKind::Deleted
                && before.is_none_or(|before| message.message_seq < before)
        })
        .filter_map(|message| {
            let text = message
                .text
                .as_ref()
                .filter(|text| text_key(text).contains(&key))?;
            Some(SearchHit {
                message_id: message.message_id,
                message_seq: message.message_seq,
                sender_id: message.sender_id,
                sender_name: room
                    .member(message.sender_id)
                    .map(|member| member.display_name.clone()),
                created_at: message.created_at.clone(),
                snippet: text.chars().take(240).collect(),
            })
        })
        .take(limit + 1)
        .collect();
    let more = hits.len() > limit;
    hits.truncate(limit);
    Ok(Json(SearchResult {
        room_id,
        membership_id: summary.membership_id,
        next_before_message_seq: hits.last().filter(|_| more).map(|item| item.message_seq),
        hits,
    }))
}
pub(super) async fn context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((room_id, anchor)): Path<(Uuid, Uuid)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<MessageContext>, ApiError> {
    let actor = user(&state, bearer(&headers)?)?;
    let before = query_integer(&query, "before", 25, 0, 50)?;
    let after = query_integer(&query, "after", 25, 0, 50)?;
    let data = state.fixture.data.lock().unwrap();
    let (room, summary) = view(&data, actor, room_id)?;
    let index = room
        .messages
        .iter()
        .position(|message| message.message_id == anchor)
        .ok_or(ApiError(ErrorCode::MessageNotFound))?;
    let start = index.saturating_sub(before);
    let end = (index + 1 + after).min(room.messages.len());
    let messages = room.messages[start..end].iter().map(super::fixture_sync::public_message).collect::<Vec<_>>();
    Ok(Json(MessageContext {
        anchor_message_id: anchor,
        page: MessagePage {
            room_id,
            membership_id: summary.membership_id,
            as_of_event_seq: summary.head_event_seq,
            covered_range: range(&messages),
            next_before_message_seq: messages
                .first()
                .filter(|_| start > 0)
                .map(|entry| entry.message_seq),
            next_after_message_seq: messages
                .last()
                .filter(|_| end < room.messages.len())
                .map(|entry| entry.message_seq),
            messages,
        },
    }))
}
