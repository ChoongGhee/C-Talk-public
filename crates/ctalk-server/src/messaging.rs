use crate::{
    announcements,
    auth::{self, timestamp},
    http::{bearer, error_body, ApiError},
    messages, rooms,
};
use axum::{
    extract::{rejection::PathRejection, Path, State},
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    Command, CommandBody, CommandLookup, CommandReceipt, ErrorCode as Code, MemberReadCursor,
    Outcome, ReadState, RoomEvent, RoomEventBody, RoomKind, Seq,
};
use sha2::{Digest, Sha256};
use sqlx::{types::Json as DbJson, Acquire, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

pub struct Delivery {
    pub events: Vec<RoomEvent>,
    pub participants: Vec<(Uuid, Uuid)>,
    pub inventory: Vec<(Uuid, i64)>,
    pub read: Option<(Uuid, MemberReadCursor)>,
}

fn receipt(command: &Command, membership_id: Option<Uuid>) -> CommandReceipt {
    CommandReceipt {
        command_id: command.command_id,
        outcome: Outcome::Committed,
        room_id: command.room_id,
        membership_id,
        message_id: command.body.message_id(),
        message_seq: None,
        event_id: None,
        event_seq: None,
        read_state: None,
        unread_count: None,
        read_head_message_seq: None,
        error: None,
    }
}

pub async fn submit(
    state: &auth::State,
    token_digest: &[u8],
    command: Command,
) -> Result<(CommandReceipt, Option<Delivery>), ApiError> {
    submit_with_cover(state, token_digest, command, None).await
}

pub(crate) async fn submit_with_cover(
    state: &auth::State,
    token_digest: &[u8],
    command: Command,
    original: Option<&[u8]>,
) -> Result<(CommandReceipt, Option<Delivery>), ApiError> {
    use CommandBody::*;
    let without_room = matches!(command.body, RoomCreate { .. } | DirectMessageCreate { .. });
    if command.command_id.get_version_num() != 4 || command.room_id.is_none() != without_room {
        return Err(ApiError(Code::InvalidRequest));
    }
    let bytes = serde_json::to_vec(&command).map_err(|_| ApiError(Code::InvalidRequest))?;
    let mut digest = Sha256::new();
    digest.update(bytes);
    if let Some(original) = original {
        digest.update([0]);
        digest.update(original);
    }
    let digest = digest.finalize().to_vec();
    let mut tx = state.pool.begin().await?;
    let peer = match &command.body {
        DirectMessageCreate { peer_user_id, .. } => Some(*peer_user_id),
        RoomCreate {
            kind: RoomKind::Direct,
            member_ids,
            ..
        } if member_ids.len() == 1 => member_ids.first().copied(),
        _ => None,
    };
    if let Some(peer) = peer {
        let actor = auth::authenticate(&mut tx, token_digest).await?.user_id;
        // The first send can change both users' inventories. Lock the pair in a stable order.
        sqlx::query("SELECT user_id FROM users WHERE user_id=ANY($1) ORDER BY user_id FOR UPDATE")
            .bind([actor, peer].as_slice())
            .fetch_all(&mut *tx)
            .await?;
    }
    let user = auth::lock_account(&mut tx, token_digest).await?;
    let actor = user.user_id;
    if let Some((previous, DbJson(receipt))) =
        sqlx::query_as::<_, (Vec<u8>, DbJson<CommandReceipt>)>(
            "SELECT request_digest,result FROM command_receipts WHERE user_id=$1 AND command_id=$2",
        )
        .bind(actor)
        .bind(command.command_id)
        .fetch_optional(&mut *tx)
        .await?
    {
        check_receipt_access(&mut tx, &receipt, actor).await?;
        if previous != digest {
            return Err(ApiError(Code::CommandIdConflict));
        }
        return Ok((receipt, None));
    }
    let room = match command.room_id {
        Some(room) => Some(rooms::lock(&mut tx, room).await?),
        None => None,
    };
    let member = match &room {
        Some(room) => Some(
            rooms::membership(&mut tx, room.room_id, actor)
                .await?
                .ok_or(ApiError(Code::RoomNotFound))?,
        ),
        None => None,
    };
    let initial = receipt(&command, member.map(|(id, _)| id));
    let mut result = initial.clone();
    let mut save = tx.begin().await?;
    let uses_storage = matches!(&command.body, MessageGifCreate { .. })
        || matches!(&command.body, MessageCreate { attachment_ids, .. } if !attachment_ids.is_empty());
    let applied = if state.attachments.is_none() && uses_storage {
        Err(ApiError(Code::UnsupportedCommand))
    } else {
        apply(&mut save, actor, &command.body, room.zip(member), &mut result, original).await
    };
    let delivery = match applied {
        Ok(delivery) => {
            save.commit().await?;
            delivery
        }
        Err(ApiError(Code::Unavailable)) => return Err(ApiError(Code::Unavailable)),
        Err(ApiError(code)) => {
            save.rollback().await?;
            result = initial;
            result.outcome = Outcome::Rejected;
            result.error = Some(error_body(code));
            None
        }
    };
    sqlx::query("INSERT INTO command_receipts(user_id,command_id,room_id,membership_id,request_digest,outcome,result)
                 VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(actor).bind(command.command_id).bind(result.room_id).bind(result.membership_id).bind(digest)
        .bind(if result.outcome == Outcome::Committed {"committed"} else {"rejected"})
        .bind(DbJson(&result)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((result, delivery))
}

async fn apply(
    db: &mut PgConnection,
    actor: Uuid,
    body: &CommandBody,
    context: Option<(rooms::Room, (Uuid, bool))>,
    result: &mut CommandReceipt,
    original: Option<&[u8]>,
) -> Result<Option<Delivery>, ApiError> {
    use CommandBody::*;
    let mut events = Vec::new();
    let (event, inventory) = if let RoomCreate {
        kind,
        name,
        member_ids,
    } = body
    {
        let (room, membership, event, inventory) =
            rooms::create(db, actor, *kind, name.as_deref(), member_ids).await?;
        result.room_id = Some(room);
        result.membership_id = Some(membership);
        (event, inventory)
    } else if let DirectMessageCreate {
        peer_user_id,
        message_id,
        text,
        mentions,
    } = body
    {
        let (room_id, membership, created, inventory) =
            rooms::create(db, actor, RoomKind::Direct, None, &[*peer_user_id]).await?;
        let room = rooms::lock(db, room_id).await?;
        if room.archived {
            return Err(ApiError(Code::RoomArchived));
        }
        if let Some(created) = created {
            events.push(record_event(db, room_id, actor, None, created).await?);
        }
        let first_message = MessageCreate {
            message_id: *message_id,
            text: text.clone(),
            reply_to_message_id: None,
            mentions: mentions.clone(),
            attachment_ids: Vec::new(),
        };
        let (seq, event) = messages::apply(db, &room, actor, &first_message).await?;
        result.room_id = Some(room_id);
        result.membership_id = Some(membership);
        result.message_seq = Some(seq);
        (event, inventory)
    } else {
        let (room, (membership_id, owner)) = context.ok_or(ApiError(Code::InvalidRequest))?;
        let room_id = room.room_id;
        if room.archived && !matches!(body, RoomArchive { .. } | ReadAdvance { .. } | ThreadReadAdvance { .. } | RoomLeave {})
        {
            return Err(ApiError(Code::RoomArchived));
        }
        match body {
            ThreadMessageCreate { .. } | ThreadMessageEdit { .. } | ThreadMessageDelete { .. } =>
                (crate::threads::apply(db, &room, actor, body).await?, vec![]),
            ThreadReadAdvance { thread_id, last_read_seq } => {
                crate::threads::read(db, room_id, actor, membership_id, *thread_id, *last_read_seq).await?;
                return Ok(None);
            }
            RoomRename { name } => (rooms::rename(db, &room, owner, name).await?, vec![]),
            RoomAnnouncementSet { text } => {
                let event = match text {
                    Some(text) => announcements::pin(db, &room, actor, Some(text), None, false).await?,
                    None => announcements::unpin(db, &room, actor, owner, None).await?,
                };
                (event, vec![])
            }
            RoomAnnouncementPin { text, source_message_id, notify } => (
                announcements::pin(db, &room, actor, text.as_deref(), *source_message_id, *notify).await?,
                vec![],
            ),
            RoomAnnouncementUnpin { announcement_id } => (
                announcements::unpin(db, &room, actor, owner, Some(*announcement_id)).await?,
                vec![],
            ),
            RoomCoverSet { jpeg } => (
                rooms::set_cover(db, &room, owner, jpeg.as_deref(), original).await?,
                vec![],
            ),
            RoomLeave {} => (
                Some(rooms::leave(db, &room, actor, owner).await?),
                vec![actor],
            ),
            RoomMembersSet {
                add_user_ids,
                remove_user_ids,
            } => {
                rooms::update_members(db, &room, actor, owner, add_user_ids, remove_user_ids)
                    .await?
            }
            RoomArchive { archived } => {
                if !owner {
                    return Err(ApiError(Code::Forbidden));
                }
                (rooms::set_archived(db, &room, *archived).await?, vec![])
            }
            ReadAdvance {
                last_read_message_seq,
            } => {
                if last_read_message_seq.0 > room.last_message_seq {
                    return Err(ApiError(Code::InvalidRequest));
                }
                let last: i64 = sqlx::query_scalar(
                    "INSERT INTO read_states(room_id,user_id,membership_id,last_read_message_seq) VALUES($1,$2,$3,$4)
                     ON CONFLICT(room_id,user_id) DO UPDATE
                       SET last_read_message_seq=GREATEST(read_states.last_read_message_seq,EXCLUDED.last_read_message_seq),
                           updated_at=statement_timestamp() RETURNING last_read_message_seq",
                ).bind(room_id).bind(actor).bind(membership_id).bind(last_read_message_seq.0).fetch_one(&mut *db).await?;
                result.read_state = Some(ReadState {
                    room_id,
                    membership_id,
                    last_read_message_seq: Seq(last),
                });
                let unread: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM messages WHERE room_id=$1 AND message_seq>$2
                     AND sender_id<>$3 AND deleted_at IS NULL AND NOT system AND imported_byline IS NULL",
                ).bind(room_id).bind(last).bind(actor).fetch_one(&mut *db).await?;
                result.unread_count = Some(unread as u64);
                result.read_head_message_seq = Some(Seq(room.last_message_seq));
                return Ok(Some(Delivery {
                    events: vec![],
                    participants: rooms::participants(db, room_id).await?,
                    inventory: vec![],
                    read: Some((
                        room_id,
                        MemberReadCursor {
                            user_id: actor,
                            membership_id,
                            last_read_message_seq: Seq(last),
                        },
                    )),
                }));
            }
            _ => {
                let (message_seq, event) = messages::apply(db, &room, actor, body).await?;
                result.message_seq = Some(message_seq);
                (event, vec![])
            }
        }
    };
    let Some(payload) = event else {
        return Ok(None);
    };
    let notice = match (body, &payload) {
        (RoomRename { name }, _) => Some(format!(
            "대화방 이름을 ‘{}’(으)로 변경했습니다.",
            name.trim()
        )),
        (RoomMembersSet { .. }, RoomEventBody::MembersChanged { added, .. })
            if !added.is_empty() =>
        {
            let names = added
                .iter()
                .map(|member| member.display_name.as_str())
                .collect::<Vec<_>>();
            Some(format!("{} 님을 초대했습니다.", names.join(", ")))
        }
        (RoomLeave {}, _) => Some("대화방에서 나갔습니다.".into()),
        _ => None,
    };
    let room_id = result.room_id.ok_or(ApiError(Code::Unavailable))?;
    let event = record_event(db, room_id, actor, Some(result.command_id), payload).await?;
    result.event_id = Some(event.event_id);
    result.event_seq = Some(event.event_seq);
    events.push(event);
    if let Some(notice) = notice {
        let payload = messages::system_message(db, room_id, actor, &notice).await?;
        events.push(record_event(db, room_id, actor, None, payload).await?);
    }
    let versions = if inventory.is_empty() {
        vec![]
    } else {
        sqlx::query_as(
            "UPDATE users SET membership_version=membership_version+1 WHERE user_id=ANY($1)
                        RETURNING user_id,membership_version",
        )
        .bind(inventory)
        .fetch_all(&mut *db)
        .await?
    };
    if matches!(body, RoomLeave {}) {
        // The actor can still look up this receipt after losing access to the room.
        result.room_id = None;
        result.membership_id = None;
        result.event_id = None;
        result.event_seq = None;
    }
    Ok(Some(Delivery {
        events,
        participants: rooms::participants(db, room_id).await?,
        inventory: versions,
        read: None,
    }))
}

pub async fn record_event(
    db: &mut PgConnection,
    room_id: Uuid,
    actor: Uuid,
    command_id: Option<Uuid>,
    payload: RoomEventBody,
) -> Result<RoomEvent, ApiError> {
    let msg = match &payload {
        RoomEventBody::MessageCreated { message } => Some(message.message_seq.0),
        _ => None,
    };
    let event_seq: i64 = sqlx::query_scalar(
        "UPDATE rooms SET last_event_seq=last_event_seq+1,last_message_seq=COALESCE($2,last_message_seq)
         WHERE room_id=$1 RETURNING last_event_seq",
    ).bind(room_id).bind(msg).fetch_one(&mut *db).await?;
    let now = OffsetDateTime::now_utc();
    let anonymous = payload.is_anonymous_poll_update();
    let event = RoomEvent {
        event_id: Uuid::new_v4(),
        room_id,
        event_seq: Seq(event_seq),
        actor_user_id: (!anonymous).then_some(actor),
        command_id: command_id.filter(|_| !anonymous),
        occurred_at: timestamp(now),
        payload,
    };
    let body = serde_json::to_value(&event.payload).map_err(|_| ApiError(Code::Unavailable))?;
    let kind = body
        .get("kind")
        .and_then(|value| value.as_str())
        .ok_or(ApiError(Code::Unavailable))?;
    let data = body.get("data").ok_or(ApiError(Code::Unavailable))?;
    sqlx::query("INSERT INTO room_events(room_id,event_seq,event_id,actor_user_id,command_id,occurred_at,kind,data)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(room_id).bind(event_seq).bind(event.event_id).bind(event.actor_user_id).bind(event.command_id)
        .bind(now).bind(kind).bind(DbJson(data)).execute(&mut *db).await?;
    Ok(event)
}

async fn check_receipt_access(
    db: &mut PgConnection,
    receipt: &CommandReceipt,
    actor: Uuid,
) -> Result<(), ApiError> {
    if let Some(room) = receipt.room_id {
        let current = rooms::membership(db, room, actor).await?.map(|(id, _)| id);
        if current.is_none() || current != receipt.membership_id {
            return Err(ApiError(Code::RoomNotFound));
        }
    }
    Ok(())
}

pub async fn lookup(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<CommandLookup>, ApiError> {
    let mut tx = rooms::read_snapshot(&state).await?;
    let user = auth::authenticate(&mut tx, &bearer(&headers)?).await?;
    let Path(id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let receipt = sqlx::query_scalar::<_, DbJson<CommandReceipt>>(
        "SELECT result FROM command_receipts WHERE user_id=$1 AND command_id=$2",
    )
    .bind(user.user_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(DbJson(receipt)) = receipt else {
        return Ok(Json(CommandLookup::NotFound));
    };
    check_receipt_access(&mut tx, &receipt, user.user_id).await?;
    Ok(Json(match receipt.outcome {
        Outcome::Committed => CommandLookup::Committed { receipt },
        Outcome::Rejected => CommandLookup::Rejected { receipt },
    }))
}
