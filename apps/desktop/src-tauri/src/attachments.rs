use super::{CommandResult, Desktop, IpcError};
use ctalk_client::ClientError;
use ctalk_protocol::{AttachmentView, ErrorCode, Seq};
use serde::Deserialize;
use std::{
    collections::{hash_map::Entry, HashMap},
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tauri::{
    ipc::{Channel, InvokeBody, Request, Response},
    AppHandle, Manager, State, WebviewWindow,
};
use tokio::sync::mpsc;
use uuid::Uuid;

const CHUNK_SIZE: usize = 256 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024 - 1;
const MAX_PREVIEW: i64 = 12 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Uploads(Mutex<HashMap<Uuid, mpsc::Sender<Vec<u8>>>>);

struct ActiveUpload<'a> {
    uploads: &'a Uploads,
    id: Uuid,
}

impl Drop for ActiveUpload<'_> {
    fn drop(&mut self) {
        self.uploads.0.lock().unwrap().remove(&self.id);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UploadInput {
    transfer_id: Uuid,
    room_id: Uuid,
    attachment_id: Uuid,
    name: String,
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PostedAttachment {
    room_id: Uuid,
    message_id: Uuid,
    attachment_id: Uuid,
}

fn invalid() -> IpcError {
    IpcError {
        code: "invalid_input",
        message: "첨부파일 정보를 확인해 주세요.".into(),
    }
}

fn storage() -> IpcError {
    IpcError {
        code: "storage",
        message: "다운로드 폴더에 파일을 저장할 수 없습니다.".into(),
    }
}

fn attachment_error(error: ClientError) -> IpcError {
    let (code, message) = match error.code() {
        ErrorCode::UnsupportedCommand => (
            "attachment_disabled",
            "서버에서 파일 공유를 사용할 수 없습니다.",
        ),
        ErrorCode::PayloadTooLarge => {
            ("attachment_too_large", "첨부파일 크기 제한을 초과했습니다.")
        }
        ErrorCode::Unavailable => (
            "attachment_connection",
            "파일 전송이 중단되었습니다. 연결을 확인하고 다시 시도해 주세요.",
        ),
        ErrorCode::Unknown => ("attachment_error", "파일 전송을 완료하지 못했습니다."),
        _ => return error.into(),
    };
    IpcError {
        code,
        message: message.into(),
    }
}

fn main_window(window: &WebviewWindow) -> CommandResult<()> {
    if window.label() != "main" {
        return Err(invalid());
    }
    Ok(())
}

#[tauri::command]
pub(super) async fn upload_attachment(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    uploads: State<'_, Uploads>,
    input: UploadInput,
    progress: Channel<u64>,
) -> CommandResult<AttachmentView> {
    main_window(&window)?;
    if input.size > MAX_FILE || input.name.is_empty() || input.name.len() > 255 {
        return Err(invalid());
    }
    let manager = state.manager()?;
    let (sender, receiver) = mpsc::channel(1);
    {
        let mut active = uploads.0.lock().unwrap();
        if active.len() >= 4 {
            return Err(IpcError {
                code: "busy",
                message: "다른 파일이 전송된 뒤 다시 시도해 주세요.".into(),
            });
        }
        match active.entry(input.transfer_id) {
            Entry::Vacant(slot) => {
                slot.insert(sender);
            }
            Entry::Occupied(_) => return Err(invalid()),
        }
    }
    let _active = ActiveUpload {
        uploads: &uploads,
        id: input.transfer_id,
    };
    progress.send(0).map_err(|_| invalid())?;
    let size = input.size;
    let source = futures_util::stream::try_unfold((receiver, 0), move |(mut reader, sent)| {
        let progress = progress.clone();
        async move {
            if sent == size {
                return Ok(None);
            }
            let chunk = tokio::time::timeout(Duration::from_secs(30), reader.recv())
                .await
                .map_err(|_| io::ErrorKind::TimedOut)?
                .ok_or(io::ErrorKind::UnexpectedEof)?;
            let end = sent + chunk.len() as u64;
            if end > size {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let _ = progress.send(end);
            Ok(Some((chunk, (reader, end))))
        }
    });
    let file = AttachmentView {
        attachment_id: input.attachment_id,
        name: input.name,
        media_type: String::new(),
        size_bytes: Seq(size as i64),
    };
    manager
        .upload_attachment(input.room_id, &file, source)
        .await
        .map_err(attachment_error)
}

#[tauri::command]
pub(super) async fn attachment_chunk(
    window: WebviewWindow,
    uploads: State<'_, Uploads>,
    request: Request<'_>,
) -> CommandResult<()> {
    main_window(&window)?;
    let transfer = request
        .headers()
        .get("x-ctalk-transfer-id")
        .and_then(|id| id.to_str().ok())
        .and_then(|id| id.parse::<Uuid>().ok())
        .ok_or_else(invalid)?;
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(invalid());
    };
    if bytes.is_empty() || bytes.len() > CHUNK_SIZE {
        return Err(invalid());
    }
    let sender = uploads
        .0
        .lock()
        .unwrap()
        .get(&transfer)
        .cloned()
        .ok_or_else(invalid)?;
    sender.send(bytes.clone()).await.map_err(|_| invalid())
}

#[tauri::command]
pub(super) fn cancel_attachment_upload(
    window: WebviewWindow,
    uploads: State<'_, Uploads>,
    transfer_id: Uuid,
) -> CommandResult<()> {
    main_window(&window)?;
    uploads.0.lock().unwrap().remove(&transfer_id);
    Ok(())
}

#[tauri::command]
pub(super) async fn discard_attachment(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    room_id: Uuid,
    attachment_id: Uuid,
) -> CommandResult<()> {
    main_window(&window)?;
    Ok(state
        .manager()?
        .discard_attachment(room_id, attachment_id)
        .await?)
}

async fn metadata(
    manager: &ctalk_client::SessionManager,
    reference: &PostedAttachment,
) -> CommandResult<AttachmentView> {
    let file = manager
        .message(reference.room_id, reference.message_id)
        .await?
        .and_then(|message| {
            message
                .attachments
                .into_iter()
                .find(|file| file.attachment_id == reference.attachment_id)
        });
    file.ok_or_else(|| IpcError {
        code: "attachment_not_found",
        message: "첨부파일을 불러올 수 없습니다.".into(),
    })
}

#[tauri::command]
pub(super) async fn preview_attachment(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    reference: PostedAttachment,
) -> CommandResult<Response> {
    main_window(&window)?;
    let manager = state.manager()?;
    let file = metadata(manager, &reference).await?;
    if !(0..=MAX_PREVIEW).contains(&file.size_bytes.0)
        || !matches!(
            file.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        )
    {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(file.size_bytes.0 as usize);
    manager
        .fetch_attachment(reference.room_id, &file, &mut bytes, |_| {})
        .await
        .map_err(attachment_error)?;
    Ok(Response::new(bytes))
}

fn download_name(name: &str) -> PathBuf {
    let clean = name.replace(
        |ch: char| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        },
        "_",
    );
    let clean = clean.trim_matches([' ', '.']);
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    if clean.is_empty() {
        "attachment".into()
    } else if device {
        format!("_{clean}").into()
    } else {
        clean.into()
    }
}

fn persist_download(
    temp: tempfile::NamedTempFile,
    directory: &Path,
    name: &Path,
) -> CommandResult<String> {
    match temp.persist_noclobber(directory.join(name)) {
        Ok(_) => Ok(name.to_string_lossy().into_owned()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            let stem = name
                .file_stem()
                .unwrap_or(name.as_os_str())
                .to_string_lossy();
            let extension = name
                .extension()
                .map(|part| format!(".{}", part.to_string_lossy()))
                .unwrap_or_default();
            let unique = format!("{stem}-{}{extension}", &Uuid::new_v4().to_string()[..8]);
            error
                .file
                .persist_noclobber(directory.join(&unique))
                .map_err(|_| storage())?;
            Ok(unique)
        }
        Err(_) => Err(storage()),
    }
}

#[tauri::command]
pub(super) async fn download_attachment(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, Desktop>,
    reference: PostedAttachment,
    progress: Channel<u64>,
) -> CommandResult<String> {
    main_window(&window)?;
    let manager = state.manager()?;
    let file = metadata(manager, &reference).await?;
    let directory = app.path().download_dir().map_err(|_| storage())?;
    let temp = tempfile::Builder::new()
        .prefix(".ctalk-")
        .tempfile_in(&directory)
        .map_err(|_| storage())?;
    let mut output = tokio::fs::File::from_std(temp.reopen().map_err(|_| storage())?);
    manager
        .fetch_attachment(reference.room_id, &file, &mut output, |size| {
            let _ = progress.send(size);
        })
        .await
        .map_err(|error| match error {
            ClientError::Storage => storage(),
            _ => attachment_error(error),
        })?;
    drop(output);
    persist_download(temp, &directory, &download_name(&file.name))
}
