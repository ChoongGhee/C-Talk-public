use crate::{
    auth::{self, timestamp},
    history,
    http::{json_input, ApiError},
    rooms,
};
use axum::{
    extract::{
        rejection::{JsonRejection, PathRejection, QueryRejection},
        Path, Query, State,
    },
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{
    BatchSyncRequest, BatchSyncResponse, ErrorCode as Code, RoomCursor, RoomEvent, RoomEventBody,
    RoomSnapshot, RoomSummary, Seq, SnapshotReason, SyncRoomResult, SYNC_EVENT_LIMIT,
    SYNC_ROOM_LIMIT,
};
use serde::Deserialize;
use sqlx::{types::Json as DbJson, PgConnection};
use std::collections::{HashMap, HashSet};
use time::OffsetDateTime;
use uuid::Uuid;

pub async fn batch(
    State(state): State<auth::State>,
    headers: HeaderMap,
    body: Result<Json<BatchSyncRequest>, JsonRejection>,
) -> Result<Json<BatchSyncResponse>, ApiError> {
    let (mut tx, user) = rooms::authenticated_snapshot(&state, &headers).await?;
    let input = json_input(body)?;
    let mut seen = HashSet::new();
    if input.rooms.len() > SYNC_ROOM_LIMIT
        || input.rooms.iter().any(|cursor| {
            !seen.insert(cursor.room_id)
                || cursor
                    .limit
                    .is_some_and(|size| !(1..=SYNC_EVENT_LIMIT).contains(&size))
        })
    {
        return Err(ApiError(Code::InvalidRequest));
    }
    let membership_version = Seq(user.membership_version);
    let inventory_changed = input.membership_version != membership_version;
    let mut results = Vec::new();
    if !inventory_changed {
        let ids: Vec<_> = input.rooms.iter().map(|cursor| cursor.room_id).collect();
        let mut visible: HashMap<_, _> = rooms::summaries(&mut tx, user.user_id, Some(&ids))
            .await?
            .into_iter()
            .map(|room| (room.room_id(), room))
            .collect();
        for cursor in input.rooms {
            let room_id = cursor.room_id;
            let result = match visible.remove(&room_id) {
                Some(room) => {
                    let retained = room.min_retained_event_seq;
                    let room = room.into_view();
                    if cursor.membership_id == room.membership_id {
                        delta(&mut tx, cursor, room, retained).await?
                    } else {
                        SyncRoomResult::Revoked { room_id }
                    }
                }
                None => SyncRoomResult::Revoked { room_id },
            };
            results.push(result);
        }
    }
    Ok(Json(BatchSyncResponse {
        membership_version,
        inventory_changed,
        rooms: results,
    }))
}

#[derive(sqlx::FromRow)]
struct StoredEvent {
    event_seq: i64,
    event_id: Uuid,
    actor_user_id: Option<Uuid>,
    command_id: Option<Uuid>,
    occurred_at: OffsetDateTime,
    payload: DbJson<RoomEventBody>,
}

async fn delta(
    db: &mut PgConnection,
    cursor: RoomCursor,
    room: RoomSummary,
    retained: i64,
) -> Result<SyncRoomResult, ApiError> {
    let room_id = room.room_id;
    let membership_id = room.membership_id;
    let head = room.head_event_seq;
    let after = cursor.after_event_seq;
    let reason = if after > head {
        Some(SnapshotReason::CursorAhead)
    } else if after.0 < retained - 1 {
        Some(SnapshotReason::CursorExpired)
    } else {
        None
    };
    if let Some(reason) = reason {
        return Ok(SyncRoomResult::SnapshotRequired {
            room_id,
            membership_id,
            reason,
        });
    }
    let limit = cursor.limit.unwrap_or(SYNC_EVENT_LIMIT) as i64;
    let rows = if after < head {
        sqlx::query_as::<_, StoredEvent>(
            "SELECT event_seq,event_id,actor_user_id,command_id,occurred_at,
                    jsonb_build_object('kind',kind,'data',data) AS payload
             FROM room_events WHERE room_id=$1 AND event_seq>$2 AND event_seq<=$3
             ORDER BY event_seq LIMIT $4",
        )
        .bind(room_id)
        .bind(after.0)
        .bind(head.0)
        .bind(limit)
        .fetch_all(db)
        .await?
    } else {
        Vec::new()
    };
    if rows.len() as i64 != (head.0 - after.0).min(limit)
        || rows
            .iter()
            .enumerate()
            .any(|(index, row)| row.event_seq != after.0 + index as i64 + 1)
    {
        tracing::error!(%room_id, after_seq=after.0, head_seq=head.0, "Room event history has a gap");
        return Err(ApiError(Code::Unavailable));
    }
    let next = rows.last().map_or(after, |row| Seq(row.event_seq));
    let events = rows
        .into_iter()
        .map(|row| RoomEvent {
            room_id,
            event_seq: Seq(row.event_seq),
            event_id: row.event_id,
            actor_user_id: row.actor_user_id,
            command_id: row.command_id,
            occurred_at: timestamp(row.occurred_at),
            payload: row.payload.0,
        })
        .collect();
    Ok(SyncRoomResult::Ok {
        room_id,
        membership_id,
        through_event_seq: head,
        events,
        next_after_event_seq: next,
        has_more: next < head,
        read_state: room.read_state,
        unread_count: room.unread_count,
    })
}

#[derive(Deserialize)]
pub struct SnapshotQuery {
    #[serde(default)]
    chronological: bool,
    limit: Option<i64>,
}

pub async fn snapshot(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<SnapshotQuery>, QueryRejection>,
) -> Result<Json<RoomSnapshot>, ApiError> {
    let (mut tx, user) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Path(room_id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let Query(query) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let limit = history::bounded(query.limit, 50, 1, 100)?;
    let room = rooms::summary(&mut tx, user.user_id, room_id).await?;
    let members = rooms::member_views(&mut tx, room_id).await?;
    let ordered = query.chronological && room.import_count > 0;
    let messages = if ordered {
        let ids = history::chronological_ids(&mut tx,room_id,history::Window::Before(None),limit).await?;
        history::ordered_views(&mut tx,room_id,&ids).await?
    } else {
        history::load(&mut tx, room_id, history::Window::Before(None), limit).await?
    };
    Ok(Json(RoomSnapshot {
        membership_version: Seq(user.membership_version),
        snapshot_event_seq: room.head_event_seq,
        room,
        members,
        covered_range: if ordered { None } else { history::range(&messages) },
        messages,
    }))
}
