use crate::{
    auth,
    http::{bearer, ApiError},
    rooms,
};
use axum::{
    body::{Body, Bytes},
    extract::{
        rejection::{PathRejection, QueryRejection},
        Path, Query, Request, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use ctalk_protocol::{AttachmentView, ErrorCode as Code, Seq, ATTACHMENTS_PER_MESSAGE};
use futures_util::{stream, StreamExt};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt, BufWriter},
    sync::Semaphore,
    time::timeout,
};
use uuid::Uuid;

pub(crate) mod emoji;

const MAX_BYTES: i64 = 1024 * 1024 * 1024 - 1;
const CHUNK_BYTES: usize = 64 * 1024;
const BODY_IDLE: Duration = Duration::from_secs(30);

pub struct Storage {
    root: PathBuf,
    uploads: Semaphore,
    downloads: Arc<Semaphore>,
}

impl Storage {
    pub fn open(root: PathBuf) -> Result<Arc<Self>, &'static str> {
        if !root.is_absolute() {
            return Err("CTALK_ATTACHMENT_DIR must be an absolute path");
        }
        let root = root
            .canonicalize()
            .map_err(|_| "CTALK_ATTACHMENT_DIR is unavailable")?;
        if !root.is_dir() {
            return Err("CTALK_ATTACHMENT_DIR must be a directory");
        }
        Ok(Arc::new(Self {
            root,
            uploads: Semaphore::new(4),
            downloads: Arc::new(Semaphore::new(8)),
        }))
    }

    fn path(&self, key: Uuid) -> PathBuf {
        self.root.join(key.to_string())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Upload {
    name: String,
    size_bytes: Seq,
}

#[derive(sqlx::FromRow)]
struct Entry {
    attachment_id: Uuid,
    room_id: Uuid,
    uploader_id: Uuid,
    membership_id: Uuid,
    file_key: Uuid,
    name: String,
    media_type: String,
    size_bytes: i64,
    content_digest: Vec<u8>,
}

impl Entry {
    fn view(&self) -> AttachmentView {
        AttachmentView {
            attachment_id: self.attachment_id,
            name: self.name.clone(),
            media_type: self.media_type.clone(),
            size_bytes: Seq(self.size_bytes),
        }
    }

    fn check_retry(
        &self,
        room: Uuid,
        uploader: Uuid,
        member: Uuid,
        form: &Upload,
    ) -> Result<(), ApiError> {
        if (self.room_id, self.uploader_id, self.membership_id) != (room, uploader, member) {
            return Err(ApiError(Code::NotFound));
        }
        if self.name != form.name || self.size_bytes != form.size_bytes.0 {
            return Err(ApiError(Code::InvalidRequest));
        }
        Ok(())
    }
}

async fn entry(db: &mut PgConnection, id: Uuid) -> Result<Option<Entry>, ApiError> {
    Ok(sqlx::query_as("SELECT attachment_id,room_id,uploader_id,membership_id,coalesce(file_key,gif_file_key) AS file_key,name,media_type,size_bytes,content_digest
                      FROM attachments WHERE attachment_id=$1")
        .bind(id).fetch_optional(db).await?)
}

fn storage(state: &auth::State) -> Result<&Storage, ApiError> {
    state
        .attachments
        .as_deref()
        .ok_or(ApiError(Code::UnsupportedCommand))
}

fn valid_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name == name.trim()
        && !matches!(name, "." | "..")
        && !name
            .chars()
            .any(|ch| ch.is_control() || ch == '/' || ch == '\\')
}

fn file_error(error: io::Error) -> ApiError {
    tracing::warn!(kind = ?error.kind(), "Attachment storage I/O failed");
    ApiError(Code::Unavailable)
}

async fn readable_file(path: &std::path::Path, size: i64) -> Result<(), ApiError> {
    let info = fs::symlink_metadata(path).await.map_err(file_error)?;
    if !info.is_file() || info.len() != size as u64 {
        return Err(ApiError(Code::Unavailable));
    }
    Ok(())
}

pub(super) fn raster_type(prefix: &[u8]) -> &'static str {
    match prefix {
        bytes if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        bytes if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") => "image/gif",
        bytes if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => "image/webp",
        _ => "application/octet-stream",
    }
}

async fn remove_file(path: PathBuf) {
    if let Err(error) = fs::remove_file(path).await {
        if error.kind() != io::ErrorKind::NotFound {
            tracing::warn!(kind = ?error.kind(), "Attachment cleanup failed");
        }
    }
}

struct UncommittedFile(Option<PathBuf>);

impl Drop for UncommittedFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            tokio::spawn(remove_file(path));
        }
    }
}

async fn write_upload(
    path: PathBuf,
    body: Body,
    size: i64,
) -> Result<(UncommittedFile, [u8; 32], &'static str), ApiError> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(file_error)?;
    let pending = UncommittedFile(Some(path));
    let mut file = BufWriter::with_capacity(CHUNK_BYTES, file);
    let mut stream = body.into_data_stream();
    let mut remaining = size as usize;
    let mut prefix = Vec::with_capacity(12);
    let mut hash = Sha256::new();
    while let Some(data) = timeout(BODY_IDLE, stream.next())
        .await
        .map_err(|_| ApiError(Code::Unavailable))?
    {
        let data = data.map_err(|_| ApiError(Code::InvalidRequest))?;
        remaining = remaining
            .checked_sub(data.len())
            .ok_or(ApiError(Code::PayloadTooLarge))?;
        prefix.extend_from_slice(&data[..(12 - prefix.len()).min(data.len())]);
        hash.update(&data);
        file.write_all(&data).await.map_err(file_error)?;
    }
    if remaining != 0 {
        return Err(ApiError(Code::InvalidRequest));
    }
    file.flush().await.map_err(file_error)?;
    file.get_ref().sync_all().await.map_err(file_error)?;
    Ok((pending, hash.finalize().into(), raster_type(&prefix)))
}

async fn locked_scope(
    db: &mut PgConnection,
    digest: &[u8],
    room: Uuid,
) -> Result<(Uuid, Uuid, bool), ApiError> {
    let actor = auth::lock_account(db, digest).await?.user_id;
    let room = rooms::lock(db, room).await?;
    let (member, _) = rooms::membership(db, room.room_id, actor)
        .await?
        .ok_or(ApiError(Code::RoomNotFound))?;
    Ok((actor, member, room.archived))
}

pub async fn upload(
    State(state): State<auth::State>,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    query: Result<Query<Upload>, QueryRejection>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    let digest = bearer(request.headers())?;
    let Path((room, id)) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let Query(form) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let size = form.size_bytes.0;
    if !valid_name(&form.name) || id.get_version_num() != 4 || size < 0 {
        return Err(ApiError(Code::InvalidRequest));
    }
    if size > MAX_BYTES {
        return Err(ApiError(Code::PayloadTooLarge));
    }
    if let Some(length) = request.headers().get(header::CONTENT_LENGTH) {
        if length
            .to_str()
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            != Some(size)
        {
            return Err(ApiError(Code::InvalidRequest));
        }
    }
    let (actor, member) = {
        let (mut db, principal) = rooms::authenticated_snapshot(&state, request.headers()).await?;
        let actor = principal.user_id;
        let summary = rooms::summary(&mut db, actor, room).await?;
        if summary.archived {
            return Err(ApiError(Code::RoomArchived));
        }
        if let Some(existing) = entry(&mut db, id).await? {
            existing.check_retry(room, actor, summary.membership_id, &form)?;
        }
        (actor, summary.membership_id)
    };
    let storage = storage(&state)?;
    let _slot = storage
        .uploads
        .try_acquire()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let file_key = Uuid::new_v4();
    let (mut pending, content_digest, media_type) =
        write_upload(storage.path(file_key), request.into_body(), size).await?;

    let mut tx = state.pool.begin().await?;
    let (current_actor, current_member, archived) = locked_scope(&mut tx, &digest, room).await?;
    if (current_actor, current_member) != (actor, member) {
        return Err(ApiError(Code::RoomNotFound));
    }
    if archived {
        return Err(ApiError(Code::RoomArchived));
    }
    let committed = sqlx::query("INSERT INTO attachments (attachment_id,room_id,uploader_id,membership_id,
                                      file_key,name,media_type,size_bytes,content_digest)
                                  VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (attachment_id) DO NOTHING")
        .bind(id).bind(room).bind(actor).bind(member).bind(file_key).bind(&form.name)
        .bind(media_type).bind(size).bind(content_digest.as_slice()).execute(&mut *tx).await?.rows_affected() == 1;
    let saved = entry(&mut tx, id)
        .await?
        .ok_or(ApiError(Code::Unavailable))?;
    saved.check_retry(room, actor, member, &form)?;
    if saved.content_digest != content_digest {
        return Err(ApiError(Code::InvalidRequest));
    }
    if committed {
        // Losing the DB commit response can leave a committed row that needs this file.
        pending.0 = None;
    }
    tx.commit().await?;
    if !committed {
        readable_file(&storage.path(saved.file_key), saved.size_bytes).await?;
    }
    let status = if committed {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(saved.view())))
}

pub async fn download(
    State(state): State<auth::State>,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Path((room, id)) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let file = {
        let (mut db, actor) = rooms::authenticated_snapshot(&state, &headers).await?;
        rooms::membership(&mut db, room, actor.user_id)
            .await?
            .ok_or(ApiError(Code::RoomNotFound))?;
        sqlx::query_as::<_, (Uuid, String, String, i64)>(
            "SELECT coalesce(a.file_key,a.gif_file_key),a.name,a.media_type,a.size_bytes FROM attachments a
             JOIN messages m ON m.room_id=a.room_id AND m.message_id=a.message_id
             WHERE a.room_id=$1 AND a.attachment_id=$2 AND m.deleted_at IS NULL",
        )
        .bind(room)
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(ApiError(Code::NotFound))?
    };
    let (key, name, media, size) = file;
    let storage = storage(&state)?;
    let slot = storage
        .downloads
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError(Code::Unavailable))?;
    let path = storage.path(key);
    readable_file(&path, size).await?;
    let input = File::open(path).await.map_err(file_error)?;
    let stream = stream::try_unfold(
        (input, size as usize, slot),
        |(mut input, remaining, slot)| async move {
            if remaining == 0 {
                return Ok::<_, io::Error>(None);
            }
            let mut buffer = vec![0; remaining.min(CHUNK_BYTES)];
            let read = input.read(&mut buffer).await?;
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buffer.truncate(read);
            Ok(Some((Bytes::from(buffer), (input, remaining - read, slot))))
        },
    );
    let filename: String = name.bytes().map(|byte| format!("%{byte:02X}")).collect();
    Ok((
        [
            (header::CONTENT_TYPE, media),
            (header::CONTENT_LENGTH, size.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{filename}"),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

pub async fn discard(
    State(state): State<auth::State>,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let digest = bearer(&headers)?;
    let Path((room, id)) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let storage = storage(&state)?;
    let mut tx = state.pool.begin().await?;
    let (actor, member, _) = locked_scope(&mut tx, &digest, room).await?;
    let key: Uuid = sqlx::query_scalar(
        "DELETE FROM attachments WHERE attachment_id=$1 AND room_id=$2
        AND uploader_id=$3 AND membership_id=$4 AND message_id IS NULL RETURNING file_key",
    )
    .bind(id)
    .bind(room)
    .bind(actor)
    .bind(member)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError(Code::NotFound))?;
    tx.commit().await?;
    remove_file(storage.path(key)).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn attach(
    db: &mut PgConnection,
    room: Uuid,
    actor: Uuid,
    message: Uuid,
    ids: &[Uuid],
) -> Result<(), ApiError> {
    if ids.is_empty() {
        return Ok(());
    }
    if ids.len() > ATTACHMENTS_PER_MESSAGE {
        return Err(ApiError(Code::InvalidRequest));
    }
    let updated = sqlx::query(
        "UPDATE attachments a SET message_id=$3,ordinal=p.ordinal::integer
        FROM unnest($4::uuid[]) WITH ORDINALITY AS p(id,ordinal)
        JOIN room_members m ON m.room_id=$1 AND m.user_id=$2 AND m.left_at IS NULL
        WHERE a.attachment_id=p.id AND a.room_id=$1 AND a.uploader_id=$2
          AND a.membership_id=m.membership_id AND a.message_id IS NULL",
    )
    .bind(room)
    .bind(actor)
    .bind(message)
    .bind(ids)
    .execute(db)
    .await?;
    if updated.rows_affected() != ids.len() as u64 {
        return Err(ApiError(Code::InvalidRequest));
    }
    Ok(())
}
