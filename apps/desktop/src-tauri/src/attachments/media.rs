use super::{
    downloads::account, fetch_to_temp, invalid, main_window, metadata, storage, Desktop,
    PostedAttachment,
};
use crate::{CommandResult, IpcError};
use ctalk_protocol::AttachmentView;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tauri::{
    http::{self, header, Method, Request, Response, StatusCode},
    ipc::Channel,
    Manager, State, UriSchemeContext, UriSchemeResponder, WebviewWindow, Wry,
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::oneshot,
};
use uuid::Uuid;

const RANGE_BLOCK: u64 = 1024 * 1024;

pub(super) fn video_type(file: &AttachmentView) -> Option<&'static str> {
    match file.media_type.as_str() {
        "video/mp4" => Some("video/mp4"),
        "video/webm" => Some("video/webm"),
        "application/octet-stream" => {
            let extension = Path::new(&file.name).extension()?.to_str()?;
            if extension.eq_ignore_ascii_case("mp4") {
                Some("video/mp4")
            } else if extension.eq_ignore_ascii_case("webm") {
                Some("video/webm")
            } else {
                None
            }
        }
        _ => None,
    }
}

struct Asset {
    file: tempfile::NamedTempFile,
    media_type: &'static str,
    size: u64,
}

struct Preview {
    id: Uuid,
    account: Uuid,
    _cancel: oneshot::Sender<()>,
    asset: Option<Arc<Asset>>,
}

#[derive(Default)]
pub(crate) struct Media(Mutex<Option<Preview>>);

fn interrupted() -> IpcError {
    IpcError {
        code: "preview_interrupted",
        message: "영상 재생 준비가 취소되었습니다.".into(),
    }
}

#[tauri::command]
pub(crate) async fn prepare_attachment_media(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    media: State<'_, Media>,
    id: Uuid,
    reference: PostedAttachment,
    progress: Channel<u64>,
) -> CommandResult<()> {
    main_window(&window)?;
    let owner = account(&state)?;
    let (cancel, cancelled) = oneshot::channel();
    *media.0.lock().unwrap() = Some(Preview {
        id,
        account: owner,
        _cancel: cancel,
        asset: None,
    });
    let work = async {
        let manager = state.manager()?;
        let file = metadata(manager, &reference).await?;
        let media_type = video_type(&file).ok_or_else(invalid)?;
        let size = u64::try_from(file.size_bytes.0).map_err(|_| invalid())?;
        if !(1..=super::MAX_FILE).contains(&size) || account(&state)? != owner {
            return Err(invalid());
        }
        let temp = tempfile::Builder::new()
            .prefix("ctalk-media-")
            .tempfile()
            .map_err(|_| storage())?;
        fetch_to_temp(manager, reference.room_id, &file, &temp, progress).await?;
        Ok(Arc::new(Asset {
            file: temp,
            media_type,
            size,
        }))
    };
    let result = tokio::select! {
        _ = cancelled => return Err(interrupted()),
        result = work => result,
    };
    let mut active = media.0.lock().unwrap();
    let preview = active
        .as_mut()
        .filter(|item| item.id == id)
        .ok_or_else(interrupted)?;
    match result {
        Ok(asset) if account(&state).ok() == Some(owner) => {
            preview.asset = Some(asset);
            Ok(())
        }
        Err(error) => {
            *active = None;
            Err(error)
        }
        Ok(_) => {
            *active = None;
            Err(interrupted())
        }
    }
}

#[tauri::command]
pub(crate) fn release_attachment_media(
    window: WebviewWindow,
    media: State<'_, Media>,
    id: Uuid,
) -> CommandResult<()> {
    main_window(&window)?;
    let mut active = media.0.lock().unwrap();
    if active.as_ref().is_some_and(|item| item.id == id) {
        *active = None;
    }
    Ok(())
}

pub(crate) fn serve(
    ctx: UriSchemeContext<'_, Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let asset = (|| {
        if ctx.webview_label() != "main" {
            return None;
        }
        let id = Uuid::parse_str(request.uri().path().strip_prefix('/')?).ok()?;
        let state = ctx.app_handle().state::<Desktop>();
        let owner = account(&state).ok()?;
        let media = ctx.app_handle().state::<Media>();
        let active = media.0.lock().ok()?;
        active
            .as_ref()
            .filter(|item| item.id == id && item.account == owner)?
            .asset
            .clone()
    })();
    tauri::async_runtime::spawn(async move {
        let response = match asset {
            Some(asset) => video_response(&request, asset).await,
            None => empty(StatusCode::NOT_FOUND),
        };
        responder.respond(response);
    });
}

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder().status(status).body(Vec::new()).unwrap()
}

fn range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (first, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = if first.is_empty() {
        let suffix = last.parse::<u64>().ok()?;
        (size.saturating_sub(suffix), size - 1)
    } else {
        let start = first.parse::<u64>().ok()?;
        let end = if last.is_empty() {
            size - 1
        } else {
            last.parse::<u64>().ok()?.min(size - 1)
        };
        (start, end)
    };
    (start <= end).then(|| (start, end.min(start + RANGE_BLOCK - 1)))
}

async fn video_response(request: &Request<Vec<u8>>, asset: Arc<Asset>) -> Response<Vec<u8>> {
    let size = asset.size;
    let mut response = http::Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, asset.media_type)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if request.method() == Method::HEAD {
        return response
            .header(header::CONTENT_LENGTH, size)
            .body(Vec::new())
            .unwrap();
    }
    if request.method() != Method::GET {
        return empty(StatusCode::METHOD_NOT_ALLOWED);
    }
    let partial = request.headers().get(header::RANGE);
    let (start, end) = match partial {
        Some(value) => {
            let Some(bounds) = value.to_str().ok().and_then(|value| range(value, size)) else {
                return response
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                    .body(Vec::new())
                    .unwrap();
            };
            bounds
        }
        None if size <= RANGE_BLOCK => (0, size - 1),
        None => (0, RANGE_BLOCK - 1),
    };
    if partial.is_some() || end + 1 < size {
        response = response
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    let count = end + 1 - start;
    let read = async {
        let mut file = tokio::fs::File::open(asset.file.path()).await?;
        file.seek(std::io::SeekFrom::Start(start)).await?;
        let mut bytes = vec![0; count as usize];
        file.read_exact(&mut bytes).await?;
        Ok::<_, std::io::Error>(bytes)
    };
    match read.await {
        Ok(bytes) => response
            .header(header::CONTENT_LENGTH, count)
            .body(bytes)
            .unwrap(),
        Err(_) => empty(StatusCode::NOT_FOUND),
    }
}

#[test]
fn video_range_is_bounded_and_seekable() {
    assert_eq!(range("bytes=0-", 2_000_000), Some((0, RANGE_BLOCK - 1)));
    assert_eq!(
        range("bytes=1500000-", 2_000_000),
        Some((1_500_000, 1_999_999))
    );
    assert_eq!(range("bytes=-2", 100), Some((98, 99)));
    assert_eq!(range("bytes=20-21", 10), None);
    assert_eq!(range("bytes=0-4,5-8", 10), None);
}
