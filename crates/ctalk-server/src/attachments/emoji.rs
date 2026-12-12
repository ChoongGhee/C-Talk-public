use super::{file_error, raster_type, readable_file, storage, write_upload};
use crate::{
    auth,
    http::{bearer, ApiError},
    rooms,
};
use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, FromRequest, Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Extension, Json, Router,
};
use ctalk_protocol::{valid_custom_emoji_name, CustomContentKind, CustomEmoji, ErrorCode as Code};
use sqlx::PgConnection;
use std::time::Duration;
use uuid::Uuid;

const MAX_CANVAS_PIXELS: u32 = 8 * 1024 * 1024;

fn policy(kind: CustomContentKind) -> (&'static str, i64) {
    match kind {
        CustomContentKind::Emoji => ("emoji", 128),
        CustomContentKind::Gif => ("gif", 64),
    }
}

pub fn router(kind: CustomContentKind) -> Router<auth::State> {
    Router::new()
        .route(kind.path(), get(catalog))
        .route(
            &format!("{}/{{name}}", kind.path()),
            get(image).put(register),
        )
        .layer(DefaultBodyLimit::max(kind.max_bytes()))
        .layer(Extension(kind))
}

async fn catalog(
    State(state): State<auth::State>,
    Extension(kind): Extension<CustomContentKind>,
    headers: HeaderMap,
) -> Result<Json<Vec<CustomEmoji>>, ApiError> {
    let (mut db, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    storage(&state)?;
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT name,media_type FROM custom_emoji WHERE kind=$1 ORDER BY name",
    )
    .bind(policy(kind).0)
    .fetch_all(&mut *db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(name, media_type)| CustomEmoji { name, media_type })
            .collect(),
    ))
}

async fn register(
    State(state): State<auth::State>,
    Extension(kind): Extension<CustomContentKind>,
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
    if bytes.len() > kind.max_bytes() {
        return Err(ApiError(Code::PayloadTooLarge));
    }
    let media = raster_type(&bytes);
    let allowed = match kind {
        CustomContentKind::Emoji => matches!(media, "image/png" | "image/gif" | "image/webp"),
        CustomContentKind::Gif => media == "image/gif",
    };
    if !allowed || !decodable_canvas(media, &bytes) {
        return Err(ApiError(Code::InvalidRequest));
    }
    let key = Uuid::new_v4();
    let size = bytes.len() as i32;
    let (mut pending, content_digest, _) =
        write_upload(storage.path(key), Body::from(bytes), i64::from(size)).await?;
    let mut tx = state.pool.begin().await?;
    let user = auth::lock_account(&mut tx, &digest).await?.user_id;
    // Serialize registration across instances so the server-wide quota stays exact.
    sqlx::query("SELECT pg_advisory_xact_lock(6385142342259557601)")
        .execute(&mut *tx)
        .await?;
    let (kind, limit) = policy(kind);
    let inserted = sqlx::query(
        "INSERT INTO custom_emoji(name,media_type,file_key,size_bytes,uploader_id,kind,content_digest)
         SELECT $1,$2,$3,$4,$5,$6,$7 WHERE (SELECT count(*) FROM custom_emoji WHERE kind=$6) < $8
         ON CONFLICT (kind,name) DO NOTHING",
    )
    .bind(&name)
    .bind(media)
    .bind(key)
    .bind(size)
    .bind(user)
    .bind(kind)
    .bind(content_digest.as_slice())
    .bind(limit)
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

async fn image(
    State(state): State<auth::State>,
    Extension(kind): Extension<CustomContentKind>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (mut db, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    if !valid_custom_emoji_name(&name) {
        return Err(ApiError(Code::NotFound));
    }
    let storage = storage(&state)?;
    let (key, media, size) = sqlx::query_as::<_, (Uuid, String, i32)>(
        "SELECT file_key,media_type,size_bytes FROM custom_emoji WHERE kind=$1 AND name=$2",
    )
    .bind(policy(kind).0)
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
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM custom_emoji WHERE kind='emoji' AND name=$1)",
    )
    .bind(name)
    .fetch_one(db)
    .await?)
}

pub async fn attach_gif(
    db: &mut PgConnection,
    room: Uuid,
    actor: Uuid,
    message: Uuid,
    name: &str,
) -> Result<(), ApiError> {
    if !valid_custom_emoji_name(name) {
        return Err(ApiError(Code::InvalidRequest));
    }
    let attachment = sqlx::query(
        "INSERT INTO attachments(attachment_id,room_id,uploader_id,membership_id,gif_file_key,
                                 name,media_type,size_bytes,content_digest,message_id,ordinal)
         SELECT $1,$2,$3,member.membership_id,gif.file_key,gif.name || '.gif',
                gif.media_type,gif.size_bytes,gif.content_digest,$4,1
         FROM custom_emoji gif
         JOIN room_members member ON member.room_id=$2 AND member.user_id=$3 AND member.left_at IS NULL
         WHERE gif.kind='gif' AND gif.name=$5",
    )
    .bind(Uuid::new_v4())
    .bind(room)
    .bind(actor)
    .bind(message)
    .bind(name)
    .execute(db)
    .await?;
    if attachment.rows_affected() == 0 {
        return Err(ApiError(Code::NotFound));
    }
    Ok(())
}

fn decodable_canvas(media: &str, bytes: &[u8]) -> bool {
    dimensions(media, bytes)
        .and_then(|(width, height)| width.checked_mul(height))
        .is_some_and(|pixels| (1..=MAX_CANVAS_PIXELS).contains(&pixels))
}

pub(crate) fn dimensions(media: &str, bytes: &[u8]) -> Option<(u32, u32)> {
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
        "image/gif" => gif_dimensions(bytes),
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
                    Some((le16(bytes, 26)? & 0x3fff, le16(bytes, 28)? & 0x3fff))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn le16(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    )))
}

fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = (le16(bytes, 6)?, le16(bytes, 8)?);
    let table_size = |flags: u8| {
        if flags & 0x80 == 0 {
            0
        } else {
            3 << ((flags & 7) + 1)
        }
    };
    let mut pos = 13 + table_size(*bytes.get(10)?);
    let mut image = false;
    loop {
        match *bytes.get(pos)? {
            0x3b => return (image && pos + 1 == bytes.len()).then_some((width, height)),
            0x21 => pos += 2,
            0x2c => {
                let left = le16(bytes, pos + 1)?;
                let top = le16(bytes, pos + 3)?;
                let frame_width = le16(bytes, pos + 5)?;
                let frame_height = le16(bytes, pos + 7)?;
                if frame_width == 0
                    || frame_height == 0
                    || left + frame_width > width
                    || top + frame_height > height
                {
                    return None;
                }
                let code_size = pos + 10 + table_size(*bytes.get(pos + 9)?);
                if !matches!(*bytes.get(code_size)?, 2..=8) {
                    return None;
                }
                pos = code_size + 1;
                image = true;
            }
            _ => return None,
        }
        loop {
            let size = usize::from(*bytes.get(pos)?);
            pos += size + 1;
            if size == 0 {
                break;
            }
        }
    }
}
