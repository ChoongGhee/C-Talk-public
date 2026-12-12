use crate::{auth, http::ApiError, messages, rooms};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    CommandBody, ErrorCode as Code, RoomEventBody, Seq, Thread, ThreadChange, ThreadMessage,
    ThreadPage, ThreadTarget, THREAD_PAGE_SIZE,
};
use serde::Deserialize;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Head {
    thread_id: Uuid,
    announcement_id: Uuid,
    head_seq: i64,
    message_count: i64,
}

impl From<Head> for Thread {
    fn from(value: Head) -> Self {
        Thread {
            thread_id: value.thread_id,
            target: ThreadTarget::Announcement(value.announcement_id),
            head_seq: Seq(value.head_seq),
            message_count: Seq(value.message_count),
        }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    message_id: Uuid,
    seq: i64,
    sender_id: Uuid,
    display_name: String,
    text: Option<String>,
    created_at: OffsetDateTime,
    edited_at: Option<OffsetDateTime>,
    deleted_at: Option<OffsetDateTime>,
}

impl From<Row> for ThreadMessage {
    fn from(row: Row) -> Self {
        Self {
            message_id: row.message_id,
            seq: Seq(row.seq),
            sender_id: row.sender_id,
            sender_name: row.display_name,
            text: row.text,
            created_at: auth::timestamp(row.created_at),
            edited_at: row.edited_at.map(auth::timestamp),
            deleted_at: row.deleted_at.map(auth::timestamp),
        }
    }
}

// messaging::submit already holds the room lock and verified active membership.
// Creating the root and first message shares the command transaction and receipt.
pub(crate) async fn apply(
    db: &mut PgConnection,
    room: &rooms::Room,
    actor: Uuid,
    body: &CommandBody,
) -> Result<Option<RoomEventBody>, ApiError> {
    use CommandBody::*;
    let (head, id) = match body {
        ThreadMessageCreate {
            target: ThreadTarget::Announcement(root),
            message_id,
            text,
        } => {
            if message_id.get_version_num() != 4 {
                return Err(ApiError(Code::InvalidRequest));
            }
            messages::validate_text(db, room, text, &[], false).await?;
            let head = sqlx::query_as::<_, Head>(
                "INSERT INTO threads(thread_id,room_id,target_kind,target_id,head_seq,message_count)
                 SELECT $1,room_id,'announcement',announcement_id,1,1 FROM room_announcements WHERE room_id=$2 AND announcement_id=$3
                 ON CONFLICT(room_id,target_kind,target_id) DO UPDATE SET head_seq=threads.head_seq+1,message_count=threads.message_count+1
                 RETURNING thread_id,announcement_id,head_seq,message_count")
                .bind(Uuid::new_v4())
                .bind(room.room_id)
                .bind(root)
                .fetch_optional(&mut *db)
                .await?
                .ok_or(ApiError(Code::NotFound))?;
            let created = sqlx::query(
                "INSERT INTO thread_messages(thread_id,seq,message_id,sender_id,text) VALUES($1,$2,$3,$4,$5)
                 ON CONFLICT(thread_id,message_id) DO NOTHING")
                .bind(head.thread_id)
                .bind(head.head_seq)
                .bind(message_id)
                .bind(actor)
                .bind(text)
                .execute(&mut *db)
                .await?;
            if created.rows_affected() == 0 {
                return Err(ApiError(Code::MessageIdConflict));
            }
            (head, *message_id)
        }
        ThreadMessageEdit {
            thread_id,
            message_id,
            ..
        }
        | ThreadMessageDelete {
            thread_id,
            message_id,
        } => {
            let (sender, old) = sqlx::query_as::<_, (Uuid, Option<String>)>(
                "SELECT m.sender_id,m.text FROM thread_messages m JOIN threads t USING(thread_id)
                 WHERE t.room_id=$1 AND t.thread_id=$2 AND m.message_id=$3",
            )
            .bind(room.room_id)
            .bind(thread_id)
            .bind(message_id)
            .fetch_optional(&mut *db)
            .await?
            .ok_or(ApiError(Code::MessageNotFound))?;
            messages::require_author(sender, actor)?;
            let deleting = matches!(body, ThreadMessageDelete { .. });
            let Some(old) = old else {
                return if deleting {
                    Ok(None)
                } else {
                    Err(ApiError(Code::MessageNotFound))
                };
            };
            if let ThreadMessageEdit { text, .. } = body {
                messages::validate_text(db, room, text, &[], false).await?;
                if text == &old {
                    return Ok(None);
                }
                sqlx::query("UPDATE thread_messages SET text=$3,edited_at=statement_timestamp() WHERE thread_id=$1 AND message_id=$2")
                    .bind(thread_id)
                    .bind(message_id)
                    .bind(text)
                    .execute(&mut *db)
                    .await?;
            } else {
                sqlx::query("UPDATE thread_messages SET text=NULL,deleted_at=statement_timestamp() WHERE thread_id=$1 AND message_id=$2")
                    .bind(thread_id)
                    .bind(message_id)
                    .execute(&mut *db)
                    .await?;
                sqlx::query("UPDATE threads SET message_count=message_count-1 WHERE thread_id=$1")
                    .bind(thread_id)
                    .execute(&mut *db)
                    .await?;
            }
            let head = sqlx::query_as::<_, Head>("SELECT thread_id,announcement_id,head_seq,message_count FROM threads WHERE thread_id=$1")
                .bind(thread_id)
                .fetch_one(&mut *db)
                .await?;
            (head, *message_id)
        }
        _ => return Err(ApiError(Code::UnsupportedCommand)),
    };
    let message = sqlx::query_as::<_, Row>(
        "SELECT m.*,u.display_name FROM thread_messages m JOIN users u ON u.user_id=m.sender_id WHERE thread_id=$1 AND message_id=$2")
        .bind(head.thread_id)
        .bind(id)
        .fetch_one(db)
        .await?;
    // v1 readers ignore the optional change and still advance the room event cursor.
    Ok(Some(RoomEventBody::RoomUpdated {
        name: room.name.clone(),
        archived: room.archived,
        cover: None,
        announcement: None,
        thread_change: Some(Box::new(ThreadChange {
            thread: head.into(),
            message: message.into(),
        })),
    }))
}

pub(crate) async fn read(
    db: &mut PgConnection,
    room: Uuid,
    actor: Uuid,
    membership: Uuid,
    thread: Uuid,
    last: Seq,
) -> Result<(), ApiError> {
    let saved = sqlx::query(
        "INSERT INTO thread_reads(room_id,thread_id,user_id,membership_id,last_read_seq)
         SELECT room_id,thread_id,$3,$4,$5 FROM threads WHERE room_id=$1 AND thread_id=$2 AND $5 BETWEEN 0 AND head_seq
         ON CONFLICT(thread_id,membership_id) DO UPDATE SET last_read_seq=GREATEST(thread_reads.last_read_seq,excluded.last_read_seq)")
        .bind(room)
        .bind(thread)
        .bind(actor)
        .bind(membership)
        .bind(last.0)
        .execute(db)
        .await?;
    if saved.rows_affected() == 0 {
        return Err(ApiError(Code::InvalidRequest));
    }
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct PageQuery {
    before: Option<Seq>,
}

pub(crate) async fn page(
    State(state): State<auth::State>,
    Path((room_id, root)): Path<(Uuid, Uuid)>,
    Query(query): Query<PageQuery>,
    headers: HeaderMap,
) -> Result<Json<Option<ThreadPage>>, ApiError> {
    let (mut db, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
    let (membership_id, _) = rooms::membership(&mut db, room_id, actor.user_id)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    let cursor: i64 = sqlx::query_scalar(
        "SELECT r.last_event_seq FROM room_announcements a JOIN rooms r USING(room_id) WHERE a.room_id=$1 AND a.announcement_id=$2")
        .bind(room_id)
        .bind(root)
        .fetch_optional(&mut *db)
        .await?.ok_or(ApiError(Code::NotFound))?;
    let before = query.before.map(|s| s.0);
    if before.is_some_and(|seq| seq <= 0) {
        return Err(ApiError(Code::InvalidRequest));
    }
    let Some(head) = sqlx::query_as::<_, Head>(
        "SELECT thread_id,announcement_id,head_seq,message_count FROM threads WHERE room_id=$1 AND target_kind='announcement' AND target_id=$2")
        .bind(room_id)
        .bind(root)
        .fetch_optional(&mut *db)
        .await? else {
        return Ok(Json(None));
    };
    let read = sqlx::query_scalar::<_, i64>(
        "SELECT last_read_seq FROM thread_reads WHERE thread_id=$1 AND membership_id=$2",
    )
    .bind(head.thread_id)
    .bind(membership_id)
    .fetch_optional(&mut *db)
    .await?
    .unwrap_or_default();
    let mut rows = sqlx::query_as::<_, Row>(
        "SELECT m.*,u.display_name FROM thread_messages m JOIN users u ON u.user_id=m.sender_id
         WHERE thread_id=$1 AND ($2::bigint IS NULL OR m.seq<$2) ORDER BY m.seq DESC LIMIT $3",
    )
    .bind(head.thread_id)
    .bind(before)
    .bind(THREAD_PAGE_SIZE as i64)
    .fetch_all(&mut *db)
    .await?;
    rows.reverse();
    let next_before = rows.first().filter(|r| r.seq > 1).map(|r| Seq(r.seq));
    Ok(Json(Some(ThreadPage {
        room_id,
        membership_id,
        as_of_event_seq: Seq(cursor),
        thread: head.into(),
        last_read_seq: Seq(read),
        messages: rows.into_iter().map(Into::into).collect(),
        next_before,
    })))
}
