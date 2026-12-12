use crate::{auth, http::ApiError, rooms};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    normalize_announcement, AnnouncementEntry, AnnouncementPage, ErrorCode as Code,
    RoomAnnouncement, RoomEventBody, Seq,
};
use serde::Deserialize;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

fn room_event(
    room: &rooms::Room,
    text: Option<String>,
    id: Option<Uuid>,
    notify: bool,
) -> RoomEventBody {
    RoomEventBody::RoomUpdated {
        thread_change: None,
        name: room.name.clone(),
        archived: room.archived,
        announcement: Some(RoomAnnouncement {
            text,
            announcement_id: id,
            managed: true,
            notify,
        }),
        cover: None,
    }
}

// The caller holds the room lock and owns the command receipt transaction.
pub(crate) async fn pin(
    db: &mut PgConnection,
    room: &rooms::Room,
    actor: Uuid,
    text: Option<&str>,
    source: Option<Uuid>,
    notify: bool,
) -> Result<Option<RoomEventBody>, ApiError> {
    let text = match (text, source) {
        (Some(text), None) => normalize_announcement(Some(text))
            .map_err(ApiError)?
            .ok_or(ApiError(Code::InvalidRequest))?
            .to_owned(),
        (None, Some(source)) => sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(NULLIF(btrim(m.text), ''), p.title, '첨부파일')
               FROM messages m LEFT JOIN polls p USING (room_id, message_id)
              WHERE m.room_id=$1 AND m.message_id=$2 AND m.deleted_at IS NULL AND NOT m.system",
        )
        .bind(room.room_id)
        .bind(source)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(ApiError(Code::MessageNotFound))?,
        _ => return Err(ApiError(Code::InvalidRequest)),
    };
    sqlx::query("UPDATE room_announcements SET active=false WHERE room_id=$1 AND active")
        .bind(room.room_id)
        .execute(&mut *db)
        .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO room_announcements(announcement_id,room_id,author_id,source_message_id,text,created_at)
         VALUES($1,$2,$3,$4,$5,statement_timestamp())",
    ).bind(id).bind(room.room_id).bind(actor).bind(source).bind(&text).execute(&mut *db).await?;
    // Keep the old summary column readable by existing clients.
    set_summary(db, room.room_id, Some(&text)).await?;
    Ok(Some(room_event(room, Some(text), Some(id), notify)))
}

fn may_unpin(actor: Uuid, owner: bool, author: Option<Uuid>) -> bool {
    author.map_or(owner, |author| author == actor)
}

pub(crate) async fn unpin(
    db: &mut PgConnection,
    room: &rooms::Room,
    actor: Uuid,
    owner: bool,
    expected: Option<Uuid>,
) -> Result<Option<RoomEventBody>, ApiError> {
    let active = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
        "SELECT announcement_id,author_id FROM room_announcements WHERE room_id=$1 AND active",
    )
    .bind(room.room_id)
    .fetch_optional(&mut *db)
    .await?;
    let Some((id, author)) = active else {
        return if expected.is_some() {
            Err(ApiError(Code::NotFound))
        } else {
            Ok(None)
        };
    };
    if expected.is_some_and(|expected| expected != id) {
        return Err(ApiError(Code::NotFound));
    }
    if !may_unpin(actor, owner, author) {
        return Err(ApiError(Code::Forbidden));
    }
    sqlx::query("UPDATE room_announcements SET active=false WHERE announcement_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    set_summary(db, room.room_id, None).await?;
    Ok(Some(room_event(room, None, None, false)))
}

async fn set_summary(
    db: &mut PgConnection,
    room: Uuid,
    text: Option<&str>,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE rooms SET announcement=$2 WHERE room_id=$1")
        .bind(room)
        .bind(text)
        .execute(db)
        .await?;
    Ok(())
}

#[derive(Deserialize)]
pub(crate) struct HistoryQuery {
    before: Option<Seq>,
}

#[derive(sqlx::FromRow)]
struct Record {
    announcement_id: Uuid,
    ordinal: i64,
    author_id: Option<Uuid>,
    author_name: Option<String>,
    created_at: Option<OffsetDateTime>,
    source_message_id: Option<Uuid>,
    source_available: bool,
    text: String,
    active: bool,
    archived: bool,
    comment_count: i64,
}

pub(crate) async fn history(
    State(state): State<auth::State>,
    Path(room): Path<Uuid>,
    Query(query): Query<HistoryQuery>,
    headers: HeaderMap,
) -> Result<Json<AnnouncementPage>, ApiError> {
    let (mut db, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
    let (_, owner) = rooms::membership(&mut db, room, actor.user_id)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    let before = query.before.map(|seq| seq.0);
    if before.is_some_and(|seq| seq <= 0) {
        return Err(ApiError(Code::InvalidRequest));
    }
    let mut rows = sqlx::query_as::<_, Record>(
        "SELECT a.announcement_id,a.ordinal,a.author_id,u.display_name AS author_name,a.created_at,
                a.source_message_id,(m.message_id IS NOT NULL AND m.deleted_at IS NULL) AS source_available,
                a.text,a.active,(r.archived_at IS NOT NULL) AS archived,
                COALESCE(t.message_count,0) AS comment_count
           FROM room_announcements a JOIN rooms r ON r.room_id=a.room_id
           LEFT JOIN threads t ON t.room_id=a.room_id AND t.announcement_id=a.announcement_id
           LEFT JOIN users u ON u.user_id=a.author_id
           LEFT JOIN messages m ON (m.room_id,m.message_id)=(a.room_id,a.source_message_id)
          WHERE a.room_id=$1 AND ($2::bigint IS NULL OR a.ordinal<$2)
          ORDER BY a.ordinal DESC LIMIT 26",
    ).bind(room).bind(before).fetch_all(&mut *db).await?;
    let next_before = (rows.len() > 25).then(|| Seq(rows[24].ordinal));
    rows.truncate(25);
    let entries = rows
        .into_iter()
        .map(|row| AnnouncementEntry {
            announcement_id: row.announcement_id,
            author_id: row.author_id,
            author_name: row.author_name,
            created_at: row.created_at.map(auth::timestamp),
            source_message_id: row.source_message_id,
            source_available: row.source_available,
            text: row.text,
            active: row.active,
            comment_count: Some(Seq(row.comment_count)),
            can_unpin: row.active && !row.archived && may_unpin(actor.user_id, owner, row.author_id),
        })
        .collect();
    Ok(Json(AnnouncementPage {
        entries,
        next_before,
    }))
}
