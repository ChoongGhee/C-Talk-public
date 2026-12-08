use super::{file_error, raster_type, readable_file, storage, write_upload};
use crate::{
    auth,
    http::{bearer, ApiError},
    rooms,
};
use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use ctalk_protocol::{
    valid_custom_emoji_name, CustomEmoji, ErrorCode as Code, CUSTOM_EMOJI_MAX_BYTES,
};
use sqlx::PgConnection;
use std::time::Duration;
use uuid::Uuid;

const CATALOG_LIMIT: i64 = 128;

pub async fn catalog(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Json<Vec<CustomEmoji>>, ApiError> {
    let (mut db, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    storage(&state)?;
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT name,media_type FROM custom_emoji ORDER BY name",
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(name, media_type)| CustomEmoji { name, media_type })
            .collect(),
    ))
}

pub async fn register(
    State(state): State<auth::State>,
    Path(name): Path<String>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    let digest = bearer(request.headers())?;
    drop(rooms::authenticated_snapshot(&state, request.headers()).await?);
    if !valid_custom_emoji_name(&name) {
        return Err(ApiError(Code::InvalidRequest));
    }
    let storage = storage(&state)?;
    let _slot = storage
        .uploads
        .try_acquire()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let bytes = tokio::time::timeout(
        Duration::from_secs(15),
        Bytes::from_request(request, &state),
    )
    .await
    .map_err(|_| ApiError(Code::Unavailable))?
    .map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError(Code::PayloadTooLarge)
        } else {
            ApiError(Code::InvalidRequest)
        }
    })?;
    if bytes.len() > CUSTOM_EMOJI_MAX_BYTES {
        return Err(ApiError(Code::PayloadTooLarge));
    }
    let media = raster_type(&bytes);
    if !matches!(media, "image/png" | "image/gif" | "image/webp")
        || !valid_dimensions(media, &bytes)
    {
        return Err(ApiError(Code::InvalidRequest));
    }
    let key = Uuid::new_v4();
    let size = bytes.len() as i32;
    let (mut pending, _, _) =
        write_upload(storage.path(key), Body::from(bytes), i64::from(size)).await?;
    let mut tx = state.pool.begin().await?;
    let user = auth::lock_account(&mut tx, &digest).await?.user_id;
    // Serialize registration across instances so the server-wide quota stays exact.
    sqlx::query("SELECT pg_advisory_xact_lock(6385142342259557601)")
        .execute(&mut *tx)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO custom_emoji(name,media_type,file_key,size_bytes,uploader_id)
         SELECT $1,$2,$3,$4,$5 WHERE (SELECT count(*) FROM custom_emoji) < $6
         ON CONFLICT (name) DO NOTHING",
    )
    .bind(&name)
    .bind(media)
    .bind(key)
    .bind(size)
    .bind(user)
    .bind(CATALOG_LIMIT)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(ApiError(Code::InvalidRequest));
    }
    // A lost commit response can still leave a row referencing the file.
    pending.0 = None;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(CustomEmoji {
            name,
            media_type: media.into(),
        }),
    ))
}

pub async fn image(
    State(state): State<auth::State>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (mut db, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    if !valid_custom_emoji_name(&name) {
        return Err(ApiError(Code::NotFound));
    }
    let storage = storage(&state)?;
    let (key, media, size) = sqlx::query_as::<_, (Uuid, String, i32)>(
        "SELECT file_key,media_type,size_bytes FROM custom_emoji WHERE name=$1",
    )
    .bind(name)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ApiError(Code::NotFound))?;
    drop(db);
    let _slot = storage
        .downloads
        .acquire()
        .await
        .map_err(|_| ApiError(Code::Unavailable))?;
    let path = storage.path(key);
    readable_file(&path, i64::from(size)).await?;
    let bytes = tokio::fs::read(path).await.map_err(file_error)?;
    if bytes.len() != size as usize {
        return Err(ApiError(Code::Unavailable));
    }
    Ok((
        [
            (header::CONTENT_TYPE, media),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (header::CACHE_CONTROL, "private, no-store".into()),
        ],
        bytes,
    )
        .into_response())
}

pub async fn registered(db: &mut PgConnection, name: &str) -> Result<bool, ApiError> {
    if !valid_custom_emoji_name(name) {
        return Ok(false);
    }
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM custom_emoji WHERE name=$1)")
            .bind(name)
            .fetch_one(db)
            .await?,
    )
}

fn valid_dimensions(media: &str, bytes: &[u8]) -> bool {
    dimensions(media, bytes)
        .is_some_and(|(width, height)| (1..=256).contains(&width) && (1..=256).contains(&height))
}

fn dimensions(media: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    let le16 = |offset| {
        Some(u32::from(u16::from_le_bytes(
            bytes.get(offset..offset + 2)?.try_into().ok()?,
        )))
    };
    let be32 = |offset| {
        Some(u32::from_be_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let le32 = |offset| {
        Some(u32::from_le_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    match media {
        "image/png"
            if bytes.get(8..16)? == b"\0\0\0\x0dIHDR"
                && bytes.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82") =>
        {
            Some((be32(16)?, be32(20)?))
        }
        "image/gif" if bytes.len() > 14 && bytes.last() == Some(&0x3b) => {
            Some((le16(6)?, le16(8)?))
        }
        "image/webp" if le32(4)? as usize == bytes.len().checked_sub(8)? => {
            let size = le32(16)? as usize;
            bytes.get(20..20_usize.checked_add(size)?)?;
            match bytes.get(12..16)? {
                b"VP8X" if size == 10 => Some((1 + (le32(24)? & 0xff_ffff), 1 + (le32(26)? >> 8))),
                b"VP8L" if size > 5 && bytes[20] == 0x2f => {
                    let bits = le32(21)?;
                    Some((1 + (bits & 0x3fff), 1 + ((bits >> 14) & 0x3fff)))
                }
                b"VP8 " if size > 10 && bytes.get(23..26)? == b"\x9d\x01\x2a" => {
                    Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff))
                }
                _ => None,
            }
        }
        _ => None,
    }
}
