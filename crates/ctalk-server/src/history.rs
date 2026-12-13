use crate::{auth, http::ApiError, messages, rooms};
use axum::{
    extract::{
        rejection::{PathRejection, QueryRejection},
        Path, Query, State,
    },
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    CacheRange, ErrorCode as Code, MessageContext, MessagePage, MessageView, RoomSummary, Seq,
};
use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;

pub enum Window {
    Before(Option<Seq>),
    After(Seq),
}

pub fn bounded(input: Option<i64>, default: i64, min: i64, max: i64) -> Result<i64, ApiError> {
    let count = input.unwrap_or(default);
    (min..=max)
        .contains(&count)
        .then_some(count)
        .ok_or(ApiError(Code::InvalidRequest))
}

pub async fn own_poll_vote(
    State(state): State<auth::State>,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
) -> Result<Json<Option<Uuid>>, ApiError> {
    let Path((room, message)) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let (mut db, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
    rooms::membership(&mut db, room, actor.user_id)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    let option = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT v.option_id FROM polls p
         JOIN messages m USING(room_id,message_id)
         LEFT JOIN poll_votes v ON v.room_id=p.room_id AND v.message_id=p.message_id AND v.user_id=$3
         WHERE p.room_id=$1 AND p.message_id=$2 AND m.deleted_at IS NULL",
    ).bind(room).bind(message).bind(actor.user_id).fetch_optional(&mut *db).await?
        .ok_or(ApiError(Code::MessageNotFound))?;
    Ok(Json(option))
}

pub async fn own_poll_votes(
    State(state): State<auth::State>,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
) -> Result<Json<Vec<Uuid>>, ApiError> {
    let Path((room, message)) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let (mut db, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
    rooms::membership(&mut db, room, actor.user_id)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    let option = sqlx::query_scalar::<_, Vec<Uuid>>(
        "SELECT ARRAY(SELECT option_id FROM poll_votes WHERE room_id=$1 AND message_id=$2 AND user_id=$3 ORDER BY option_id) FROM polls p
         JOIN messages m USING(room_id,message_id)
         WHERE p.room_id=$1 AND p.message_id=$2 AND m.deleted_at IS NULL",
    ).bind(room).bind(message).bind(actor.user_id).fetch_optional(&mut *db).await?
        .ok_or(ApiError(Code::MessageNotFound))?;
    Ok(Json(option))
}

pub fn range(messages: &[MessageView]) -> Option<CacheRange> {
    messages
        .first()
        .zip(messages.last())
        .map(|(first, last)| CacheRange {
            start_message_seq: first.message_seq,
            end_message_seq: last.message_seq,
        })
}

// Sequence is a stable anchor, not a chronological offset. Resolve its timestamp
// within this same room and snapshot. Match the millisecond precision of the wire.
pub(crate) async fn chronological_ids(
    db: &mut PgConnection,
    room: Uuid,
    window: Window,
    limit: i64,
) -> Result<Vec<Uuid>, ApiError> {
    let (sql, boundary) = match window {
        Window::Before(seq) => (
            "SELECT message_id FROM messages WHERE room_id=$1
             AND ($2::bigint IS NULL OR (date_trunc('milliseconds',created_at AT TIME ZONE 'UTC'),message_seq) <
                (SELECT date_trunc('milliseconds',created_at AT TIME ZONE 'UTC'),message_seq FROM messages WHERE room_id=$1 AND message_seq=$2))
             ORDER BY date_trunc('milliseconds',created_at AT TIME ZONE 'UTC') DESC,message_seq DESC LIMIT $3", seq),
        Window::After(seq) => (
            "SELECT message_id FROM messages WHERE room_id=$1
             AND (date_trunc('milliseconds',created_at AT TIME ZONE 'UTC'),message_seq) >
                (SELECT date_trunc('milliseconds',created_at AT TIME ZONE 'UTC'),message_seq FROM messages WHERE room_id=$1 AND message_seq=$2)
             ORDER BY date_trunc('milliseconds',created_at AT TIME ZONE 'UTC'),message_seq LIMIT $3", Some(seq)),
    };
    Ok(sqlx::query_scalar(sql)
        .bind(room)
        .bind(boundary.map(|b| b.0))
        .bind(limit)
        .fetch_all(db)
        .await?)
}

pub(crate) async fn ordered_views(
    db: &mut PgConnection,
    room: Uuid,
    ids: &[Uuid],
) -> Result<Vec<MessageView>, ApiError> {
    let mut rows = messages::views(db, room, ids).await?;
    rows.sort_by(|a, b| (&a.created_at, a.message_seq).cmp(&(&b.created_at, b.message_seq)));
    Ok(rows)
}

async fn timeline_page(
    db: &mut PgConnection,
    room: RoomSummary,
    ids: &[Uuid],
) -> Result<MessagePage, ApiError> {
    let messages = ordered_views(db, room.room_id, ids).await?;
    let mut earlier = None;
    let mut later = None;
    if let Some(bounds) = range(&messages) {
        let start = bounds.start_message_seq;
        let end = bounds.end_message_seq;
        earlier = (!chronological_ids(db, room.room_id, Window::Before(Some(start)), 1)
            .await?
            .is_empty())
        .then_some(start);
        later = (!chronological_ids(db, room.room_id, Window::After(end), 1)
            .await?
            .is_empty())
        .then_some(end);
    }
    Ok(MessagePage {
        room_id: room.room_id,
        membership_id: room.membership_id,
        as_of_event_seq: room.head_event_seq,
        covered_range: None,
        messages,
        next_before_message_seq: earlier,
        next_after_message_seq: later,
    })
}

async fn ids(
    db: &mut PgConnection,
    room: Uuid,
    window: Window,
    limit: i64,
) -> Result<Vec<Uuid>, ApiError> {
    let (sql, boundary) = match window {
        Window::Before(None) => return Ok(sqlx::query_scalar(
            "SELECT message_id FROM messages WHERE room_id=$1 ORDER BY message_seq DESC LIMIT $2",
        ).bind(room).bind(limit).fetch_all(db).await?),
        Window::Before(Some(before)) => (
            "SELECT message_id FROM messages WHERE room_id=$1 AND message_seq<$2 ORDER BY message_seq DESC LIMIT $3",before,
        ),
        Window::After(after) => (
            "SELECT message_id FROM messages WHERE room_id=$1 AND message_seq>$2 ORDER BY message_seq LIMIT $3",after,
        ),
    };
    Ok(sqlx::query_scalar(sql)
        .bind(room)
        .bind(boundary.0)
        .bind(limit)
        .fetch_all(db)
        .await?)
}

pub async fn load(
    db: &mut PgConnection,
    room: Uuid,
    window: Window,
    limit: i64,
) -> Result<Vec<MessageView>, ApiError> {
    let selected = ids(db, room, window, limit).await?;
    messages::views(db, room, &selected).await
}

async fn build_page(
    db: &mut PgConnection,
    room: RoomSummary,
    messages: Vec<MessageView>,
) -> Result<MessagePage, ApiError> {
    let covered_range = range(&messages);
    let (next_before_message_seq, next_after_message_seq) = if let Some(bounds) = covered_range {
        let (earlier, later) = sqlx::query_as::<_, (bool, bool)>(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE room_id=$1 AND message_seq<$2),
                    EXISTS(SELECT 1 FROM messages WHERE room_id=$1 AND message_seq>$3)",
        )
        .bind(room.room_id)
        .bind(bounds.start_message_seq.0)
        .bind(bounds.end_message_seq.0)
        .fetch_one(db)
        .await?;
        (
            earlier.then_some(bounds.start_message_seq),
            later.then_some(bounds.end_message_seq),
        )
    } else {
        (None, None)
    };
    Ok(MessagePage {
        room_id: room.room_id,
        membership_id: room.membership_id,
        as_of_event_seq: room.head_event_seq,
        messages,
        covered_range,
        next_before_message_seq,
        next_after_message_seq,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQuery {
    #[serde(default)]
    chronological: bool,
    before_message_seq: Option<Seq>,
    after_message_seq: Option<Seq>,
    limit: Option<i64>,
}

pub async fn page(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<MessagePage>, ApiError> {
    let (mut tx, user) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Path(room_id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let Query(query) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let window = match (query.before_message_seq, query.after_message_seq) {
        (Some(_), Some(_)) => return Err(ApiError(Code::InvalidRequest)),
        (None, Some(after)) => Window::After(after),
        (before, None) => Window::Before(before),
    };
    let limit = bounded(query.limit, 50, 1, 100)?;
    let room = rooms::summary(&mut tx, user.user_id, room_id).await?;
    if query.chronological && room.import_count > 0 {
        let selected = chronological_ids(&mut tx, room_id, window, limit).await?;
        return Ok(Json(timeline_page(&mut tx, room, &selected).await?));
    }
    let messages = load(&mut tx, room_id, window, limit).await?;
    Ok(Json(build_page(&mut tx, room, messages).await?))
}

#[derive(Deserialize)]
pub struct ContextQuery {
    #[serde(default)]
    chronological: bool,
    before: Option<i64>,
    after: Option<i64>,
}

pub async fn context(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    query: Result<Query<ContextQuery>, QueryRejection>,
) -> Result<Json<MessageContext>, ApiError> {
    let (mut tx, user) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Path((room_id, anchor)) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let Query(query) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let before = bounded(query.before, 25, 0, 50)?;
    let after = bounded(query.after, 25, 0, 50)?;
    let room = rooms::summary(&mut tx, user.user_id, room_id).await?;
    let seq = Seq(sqlx::query_scalar(
        "SELECT message_seq FROM messages WHERE room_id=$1 AND message_id=$2",
    )
    .bind(room_id)
    .bind(anchor)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError(Code::MessageNotFound))?);
    if query.chronological && room.import_count > 0 {
        let mut selected =
            chronological_ids(&mut tx, room_id, Window::Before(Some(seq)), before).await?;
        selected.push(anchor);
        selected.extend(chronological_ids(&mut tx, room_id, Window::After(seq), after).await?);
        return Ok(Json(MessageContext {
            anchor_message_id: anchor,
            page: timeline_page(&mut tx, room, &selected).await?,
        }));
    }
    let mut selected = ids(&mut tx, room_id, Window::Before(Some(seq)), before).await?;
    selected.push(anchor);
    selected.extend(ids(&mut tx, room_id, Window::After(seq), after).await?);
    let messages = messages::views(&mut tx, room_id, &selected).await?;
    Ok(Json(MessageContext {
        anchor_message_id: anchor,
        page: build_page(&mut tx, room, messages).await?,
    }))
}
