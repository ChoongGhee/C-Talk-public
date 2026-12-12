use super::{CommandResult, Desktop, IpcError};
use ctalk_client::ClientError;
use ctalk_protocol::{AttachmentView, ErrorCode, Seq};
use serde::Deserialize;
use std::{
    collections::{hash_map::Entry, HashMap},
    io,
    sync::Mutex,
    time::Duration,
};
use tauri::{
    ipc::{Channel, InvokeBody, Request, Response},
    State, WebviewWindow,
};
use tokio::{io::AsyncReadExt, sync::mpsc};
use uuid::Uuid;

const CHUNK_SIZE: usize = 256 * 1024;
const MAX_FILE: u64 = 1024 * 1024 * 1024 - 1;
const MAX_PREVIEW: i64 = 12 * 1024 * 1024;

pub(super) mod chooser;
pub(super) mod downloads;
pub(super) mod media;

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
    selection_id: Option<Uuid>,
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
        message: "파일을 저장할 수 없습니다. 폴더 접근 권한과 남은 공간을 확인해 주세요.".into(),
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
pub(super) async fn clipboard_gif(window: WebviewWindow) -> CommandResult<Response> {
    main_window(&window)?;
    if !window.is_focused().unwrap_or(false) {
        return Ok(Response::new(Vec::<u8>::new()));
    }
    #[cfg(windows)]
    let bytes = tokio::task::spawn_blocking(read_clipboard_gif)
        .await
        .unwrap_or_default();
    #[cfg(not(windows))]
    let bytes = Vec::<u8>::new();
    Ok(Response::new(bytes))
}

#[cfg(windows)]
fn read_clipboard_gif() -> Vec<u8> {
    use std::{ptr, slice};
    use windows_sys::Win32::System::{
        DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    };

    struct Clipboard;
    impl Drop for Clipboard {
        fn drop(&mut self) {
            // This guard is created only after OpenClipboard succeeds on this thread.
            unsafe { CloseClipboard() };
        }
    }

    // Only inspect the two registered GIF formats, after an explicit paste.
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Vec::new();
        }
        let _clipboard = Clipboard;
        for name in ["image/gif", "GIF"] {
            let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let format = RegisterClipboardFormatW(name.as_ptr());
            if format == 0 || IsClipboardFormatAvailable(format) == 0 {
                continue;
            }
            let handle = GetClipboardData(format);
            if handle.is_null() {
                continue;
            }
            let size = GlobalSize(handle);
            if !(14..=MAX_PREVIEW as usize).contains(&size) {
                continue;
            }
            let data = GlobalLock(handle).cast::<u8>();
            if data.is_null() {
                continue;
            }
            // The clipboard stays open and the HGLOBAL stays locked until the copy finishes.
            let bytes = slice::from_raw_parts(data, size);
            let gif = gif_stream(bytes).map(<[u8]>::to_vec);
            GlobalUnlock(handle);
            if let Some(bytes) = gif {
                return bytes;
            }
        }
    }
    Vec::new()
}

#[cfg(windows)]
fn gif_stream(bytes: &[u8]) -> Option<&[u8]> {
    if !matches!(bytes.get(..6)?, b"GIF87a" | b"GIF89a") {
        return None;
    }
    let table_size = |flags: u8| {
        if flags & 0x80 == 0 { 0 } else { 3 << ((flags & 7) + 1) }
    };
    let mut pos = 13 + table_size(*bytes.get(10)?);
    loop {
        // A clipboard memory allocation can include bytes beyond the GIF trailer.
        match *bytes.get(pos)? {
            0x3b => return bytes.get(..=pos),
            0x21 => pos += 2,
            0x2c => pos += 11 + table_size(*bytes.get(pos + 9)?),
            _ => return None,
        }
        loop {
            let len = usize::from(*bytes.get(pos)?);
            pos += len + 1;
            if len == 0 {
                break;
            }
        }
    }
}

#[cfg(all(windows, test))]
#[test]
fn clipboard_gif_preserves_the_stream_without_allocation_padding() {
    let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0;";
    let padded = [gif.as_slice(), b"\0\x3b\xff"].concat();
    assert_eq!(gif_stream(&padded), Some(gif.as_slice()));
    assert_eq!(gif_stream(&gif[..gif.len() - 1]), None);
}

fn profile_error(error: ClientError) -> IpcError {
    let (code, message) = match error.code() {
        ErrorCode::InvalidRequest => ("invalid_input", "프로필 이미지의 형식과 해상도를 확인하세요."),
        ErrorCode::PayloadTooLarge => ("payload_too_large", "프로필 원본은 10 MiB 이하여야 합니다."),
        ErrorCode::CommandIdConflict => ("command_id_conflict", "이미 처리된 요청입니다. 이미지를 다시 선택하세요."),
        _ => return error.into(),
    };
    IpcError { code, message: message.into() }
}

fn profile_upload<'a>(request: &'a Request<'_>) -> CommandResult<(String, Vec<u8>)> {
    let thumbnail = request.headers().get("x-ctalk-thumbnail").and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty() && value.len() <= ctalk_protocol::AVATAR_BASE64_LIMIT)
        .ok_or_else(invalid)?.to_owned();
    match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes)
            if !bytes.is_empty() && bytes.len() <= ctalk_protocol::PROFILE_IMAGE_MAX_BYTES =>
        {
            Ok((thumbnail, bytes.clone()))
        }
        _ => Err(invalid()),
    }
}

#[tauri::command]
pub(super) async fn save_avatar_original(
    window: WebviewWindow, state: State<'_, Desktop>, request: Request<'_>,
) -> CommandResult<bool> {
    main_window(&window)?;
    let (thumbnail, bytes) = profile_upload(&request)?;
    state.manager()?.save_avatar_original(thumbnail, bytes).await.map_err(profile_error)
}

#[tauri::command]
pub(super) async fn save_cover_original(
    window: WebviewWindow, state: State<'_, Desktop>, request: Request<'_>,
) -> CommandResult<Option<ctalk_protocol::CommandReceipt>> {
    main_window(&window)?;
    let uuid = |header: &str| request.headers().get(header).and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok()).ok_or_else(invalid);
    let room = uuid("x-ctalk-room")?;
    let command = uuid("x-ctalk-command")?;
    let retry = request.headers().get("x-ctalk-retry").is_some_and(|value| value == "1");
    let (thumbnail, bytes) = profile_upload(&request)?;
    state.manager()?.save_cover_original(room, command, thumbnail, bytes, retry).await.map_err(profile_error)
}

#[tauri::command]
pub(super) async fn profile_image(
    window: WebviewWindow, state: State<'_, Desktop>, id: Uuid, room: bool,
) -> CommandResult<Response> {
    main_window(&window)?;
    let (media, bytes) = state.manager()?.profile_image(id, room).await?;
    Ok(Response::new([media.as_bytes(), b"\0", &bytes].concat()))
}

#[tauri::command]
pub(super) async fn custom_emoji(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    kind: Option<ctalk_protocol::CustomContentKind>,
) -> CommandResult<Vec<ctalk_protocol::CustomEmoji>> {
    main_window(&window)?;
    Ok(state.manager()?.custom_content(kind.unwrap_or_default()).await?)
}

#[tauri::command]
pub(super) async fn register_emoji(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    request: Request<'_>,
) -> CommandResult<ctalk_protocol::CustomEmoji> {
    main_window(&window)?;
    let name = request.headers().get("x-ctalk-emoji-name")
        .and_then(|name| name.to_str().ok())
        .ok_or_else(invalid)?;
    use ctalk_protocol::CustomContentKind;
    let kind = match request.headers().get("x-ctalk-content-kind").map(|value| value.as_bytes()) {
        None | Some(b"emoji") => CustomContentKind::Emoji,
        Some(b"gif") => CustomContentKind::Gif,
        _ => return Err(invalid()),
    };
    let InvokeBody::Raw(bytes) = request.body() else { return Err(invalid()) };
    if bytes.len() > kind.max_bytes() {
        return Err(attachment_error(ClientError::Remote(ErrorCode::PayloadTooLarge)));
    }
    Ok(state.manager()?.register_content(kind, name, bytes.clone()).await?)
}

#[tauri::command]
pub(super) async fn emoji_image(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    name: String,
    kind: Option<ctalk_protocol::CustomContentKind>,
) -> CommandResult<Response> {
    main_window(&window)?;
    Ok(Response::new(state.manager()?.content_image(kind.unwrap_or_default(), &name).await?))
}

#[tauri::command]
pub(super) async fn upload_attachment(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    uploads: State<'_, Uploads>,
    selections: State<'_, chooser::Selections>,
    input: UploadInput,
    progress: Channel<u64>,
) -> CommandResult<AttachmentView> {
    main_window(&window)?;
    if input.size > MAX_FILE || input.name.is_empty() || input.name.len() > 255 {
        return Err(invalid());
    }
    let manager = state.manager()?;
    let native_file = if let Some(id) = input.selection_id {
        let session = manager.snapshot().session_id.ok_or_else(invalid)?;
        let file = selections.open(session, id, &input.name, input.size).await?;
        if manager.snapshot().session_id != Some(session) {
            return Err(invalid());
        }
        Some(file)
    } else {
        None
    };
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
    let source = futures_util::stream::try_unfold(
        (receiver, native_file, 0),
        move |(mut reader, mut file, sent)| {
            let progress = progress.clone();
            async move {
                if sent == size {
                    return Ok(None);
                }
                let chunk = if let Some(file) = &mut file {
                    let mut buffer = vec![0; (size - sent).min(CHUNK_SIZE as u64) as usize];
                    tokio::select! {
                        biased;
                        _ = reader.recv() => return Err(io::ErrorKind::Interrupted.into()),
                        read = file.read_exact(&mut buffer) => { read?; }
                    }
                    buffer
                } else {
                    tokio::time::timeout(Duration::from_secs(30), reader.recv())
                        .await
                        .map_err(|_| io::ErrorKind::TimedOut)?
                        .ok_or(io::ErrorKind::UnexpectedEof)?
                };
                let end = sent + chunk.len() as u64;
                if end > size {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let _ = progress.send(end);
                Ok(Some((chunk, (reader, file, end))))
            }
        },
    );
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
        || (!matches!(file.media_type.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp")
            && media::video_type(&file).is_none())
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

async fn fetch_to_temp(
    manager: &ctalk_client::SessionManager,
    room_id: Uuid,
    file: &AttachmentView,
    temp: &tempfile::NamedTempFile,
    progress: Channel<u64>,
) -> CommandResult<()> {
    let mut output = tokio::fs::File::from_std(temp.reopen().map_err(|_| storage())?);
    manager
        .fetch_attachment(room_id, file, &mut output, |size| {
            let _ = progress.send(size);
        })
        .await
        .map_err(|error| match error {
            ClientError::Storage => storage(),
            _ => attachment_error(error),
        })
}
