use crate::{auth, history, http::ApiError, rooms};
use axum::{
    extract::{
        rejection::{PathRejection, QueryRejection},
        Path, Query, State,
    },
    http::HeaderMap,
    Json,
};
use ctalk_protocol::{ErrorCode as Code, SearchHit, SearchResult, Seq};
use serde::Deserialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

pub fn key(text: &str) -> String {
    text.nfc()
        .collect::<String>()
        .to_lowercase()
        .nfc()
        .collect()
}

pub async fn backfill(pool: &PgPool) -> Result<u64, ApiError> {
    let mut updated = 0;
    let mut after = (Uuid::nil(), Uuid::nil());
    loop {
        let mut tx = pool.begin().await?;
        let rows = sqlx::query_as::<_, (Uuid, Uuid, String)>(
            "SELECT room_id,message_id,text FROM messages
             WHERE (room_id,message_id)>($1,$2) AND kind='text' AND search_text IS NULL
             ORDER BY room_id,message_id LIMIT 256 FOR UPDATE",
        )
        .bind(after.0)
        .bind(after.1)
        .fetch_all(&mut *tx)
        .await?;
        let Some((room, id, _)) = rows.last() else {
            return Ok(updated);
        };
        after = (*room, *id);
        let rooms: Vec<_> = rows.iter().map(|(room, _, _)| *room).collect();
        let ids: Vec<_> = rows.iter().map(|(_, id, _)| *id).collect();
        let keys: Vec<_> = rows.into_iter().map(|(_, _, text)| key(&text)).collect();
        let result = sqlx::query(
            "UPDATE messages m SET search_text=v.search_text
             FROM unnest($1::uuid[],$2::uuid[],$3::text[]) v(room_id,message_id,search_text)
             WHERE m.room_id=v.room_id AND m.message_id=v.message_id",
        )
        .bind(rooms)
        .bind(ids)
        .bind(keys)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        updated += result.rows_affected();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    q: String,
    before_message_seq: Option<Seq>,
    limit: Option<i64>,
}

pub async fn find(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<SearchQuery>, QueryRejection>,
) -> Result<Json<SearchResult>, ApiError> {
    let (mut tx, user) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Path(room_id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let (membership_id, _) = rooms::membership(&mut tx, room_id, user.user_id)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    let Query(query) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let text = query.q.trim();
    if !(1..=128).contains(&text.chars().count()) || text.contains('\0') {
        return Err(ApiError(Code::InvalidRequest));
    }
    let limit = history::bounded(query.limit, 30, 1, 100)?;
    let through = query.before_message_seq.map_or(i64::MAX, |seq| seq.0 - 1);
    let mut hits = sqlx::query_as::<_, (Uuid, i64, Uuid, String, OffsetDateTime, String)>(
        "SELECT m.message_id,m.message_seq,COALESCE(mapped.user_id,m.sender_id),
                COALESCE(mapped.display_name,m.imported_byline->>'name',u.display_name),m.created_at,left(m.text,240)
         FROM messages m JOIN users u ON u.user_id=m.sender_id
         LEFT JOIN users mapped ON mapped.user_id=(m.imported_byline->>'userId')::uuid
         WHERE m.room_id=$1 AND m.message_seq<=$2 AND m.kind='text'
           AND strpos(m.search_text COLLATE \"C\",$3)>0
         ORDER BY m.message_seq DESC LIMIT $4",
    )
    .bind(room_id)
    .bind(through)
    .bind(key(text))
    .bind(limit + 1)
    .fetch_all(&mut *tx)
    .await?;
    let more = hits.len() > limit as usize;
    hits.truncate(limit as usize);
    Ok(Json(SearchResult {
        room_id,
        membership_id,
        next_before_message_seq: hits.last().filter(|_| more).map(|hit| Seq(hit.1)),
        hits: hits
            .into_iter()
            .map(
                |(message_id, seq, sender_id, sender_name, created, snippet)| SearchHit {
                    message_id,
                    message_seq: Seq(seq),
                    sender_id,
                    sender_name: Some(sender_name),
                    created_at: auth::timestamp(created),
                    snippet,
                },
            )
            .collect(),
    }))
}
