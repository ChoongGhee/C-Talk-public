use crate::{
    attachments, auth, directory,
    http::{bearer, ApiError},
    messaging, rooms,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, put},
    Json, Router,
};
use ctalk_protocol::{
    Command, CommandBody, CommandReceipt, ErrorCode as Code, AVATAR_BASE64_LIMIT,
    PROFILE_AVATAR_UPLOAD_PATH, PROFILE_IMAGE_PAYLOAD_LIMIT, ROOM_PROFILE_IMAGE_ROUTE,
    ROOM_PROFILE_UPLOAD_ROUTE, USER_PROFILE_IMAGE_ROUTE,
};
use std::time::Duration;
use tokio::sync::Semaphore;
use uuid::Uuid;

const MAX_PIXELS: u32 = 24 * 1024 * 1024;
static UPLOADS: Semaphore = Semaphore::const_new(4);
static DOWNLOADS: Semaphore = Semaphore::const_new(8);

pub(crate) fn router() -> Router<auth::State> {
    Router::new()
        .route(PROFILE_AVATAR_UPLOAD_PATH, put(save_user))
        .route(ROOM_PROFILE_UPLOAD_ROUTE, put(save_room))
        .route(USER_PROFILE_IMAGE_ROUTE, get(user_image))
        .route(ROOM_PROFILE_IMAGE_ROUTE, get(room_image))
        .layer(DefaultBodyLimit::max(PROFILE_IMAGE_PAYLOAD_LIMIT))
}

async fn payload(request: Request, state: &auth::State) -> Result<Bytes, ApiError> {
    tokio::time::timeout(Duration::from_secs(20), Bytes::from_request(request, state))
        .await
        .map_err(|_| ApiError(Code::Unavailable))?
        .map_err(|error| {
            ApiError(if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                Code::PayloadTooLarge
            } else {
                Code::InvalidRequest
            })
        })
}

fn parse(bytes: &[u8]) -> Result<(&str, &[u8]), ApiError> {
    let invalid = || ApiError(Code::InvalidRequest);
    let separator = bytes
        .iter()
        .take(AVATAR_BASE64_LIMIT + 1)
        .position(|byte| *byte == b'\n')
        .ok_or_else(invalid)?;
    let (thumbnail, original) = (&bytes[..separator], &bytes[separator + 1..]);
    let thumbnail = std::str::from_utf8(thumbnail).map_err(|_| invalid())?;
    if original.len() > ctalk_protocol::PROFILE_IMAGE_MAX_BYTES {
        return Err(ApiError(Code::PayloadTooLarge));
    }
    let media = attachments::raster_type(original);
    let dimensions = match media {
        "image/jpeg" => {
            let mut decoder = jpeg_decoder::Decoder::new(original);
            decoder.read_info().map_err(|_| invalid())?;
            decoder
                .info()
                .map(|info| (u32::from(info.width), u32::from(info.height)))
        }
        "image/png" | "image/webp" => attachments::emoji::dimensions(media, original),
        _ => None,
    };
    if !dimensions
        .and_then(|(w, h)| w.checked_mul(h))
        .is_some_and(|n| (1..=MAX_PIXELS).contains(&n))
    {
        return Err(invalid());
    }
    Ok((thumbnail, original))
}

async fn save_user(
    State(state): State<auth::State>,
    request: Request,
) -> Result<StatusCode, ApiError> {
    let digest = bearer(request.headers())?;
    drop(rooms::authenticated_snapshot(&state, request.headers()).await?);
    let _slot = UPLOADS
        .try_acquire()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let bytes = payload(request, &state).await?;
    let (thumbnail, original) = parse(&bytes)?;
    let mut db = state.pool.begin().await?;
    let user = auth::lock_account(&mut db, &digest).await?;
    directory::update_avatar(&mut db, user.user_id, Some(thumbnail), Some(original)).await?;
    db.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn save_room(
    State(state): State<auth::State>,
    Path((id, command_id)): Path<(Uuid, Uuid)>,
    request: Request,
) -> Result<Json<CommandReceipt>, ApiError> {
    let digest = bearer(request.headers())?;
    let (mut db, user) = rooms::authenticated_snapshot(&state, request.headers()).await?;
    let actor = user.user_id;
    match rooms::membership(&mut db, id, actor).await? {
        Some((_, true)) => {}
        Some(_) => return Err(ApiError(Code::Forbidden)),
        None => return Err(ApiError(Code::RoomNotFound)),
    }
    drop(db);
    let _slot = UPLOADS
        .try_acquire()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let bytes = payload(request, &state).await?;
    let (thumbnail, original) = parse(&bytes)?;
    let command = Command {
        command_id,
        room_id: Some(id),
        body: CommandBody::RoomCoverSet {
            jpeg: Some(thumbnail.to_owned()),
        },
    };
    let _order = state.connections.mutations.lock().await;
    let (receipt, delivery) =
        messaging::submit_with_cover(&state, &digest, command, Some(original)).await?;
    state.connections.publish(actor, receipt.clone(), delivery);
    Ok(Json(receipt))
}

async fn user_image(
    State(state): State<auth::State>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (mut db, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    let _slot = DOWNLOADS
        .try_acquire()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let image: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT avatar_original FROM users WHERE user_id=$1 AND disabled_at IS NULL AND avatar_original IS NOT NULL",
    ).bind(id).fetch_optional(&mut *db).await?;
    image_response(image)
}

async fn room_image(
    State(state): State<auth::State>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (mut db, user) = rooms::authenticated_snapshot(&state, &headers).await?;
    let _slot = DOWNLOADS
        .try_acquire()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let image: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT r.cover_original FROM rooms r
         JOIN room_members m ON m.room_id=r.room_id AND m.user_id=$2 AND m.left_at IS NULL
         WHERE r.room_id=$1 AND r.cover_original IS NOT NULL",
    )
    .bind(id)
    .bind(user.user_id)
    .fetch_optional(&mut *db)
    .await?;
    image_response(image)
}

fn image_response(image: Option<Vec<u8>>) -> Result<Response, ApiError> {
    let image = image.ok_or(ApiError(Code::NotFound))?;
    let media = attachments::raster_type(&image);
    Ok((
        [
            (header::CONTENT_TYPE, media),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        image,
    )
        .into_response())
}
