use super::{fetch_to_temp, main_window, metadata, storage, Desktop, PostedAttachment};
use crate::{preferences::DownloadedAttachment, CommandResult, IpcError};
use serde::Serialize;
use std::{
    io,
    path::{Path, PathBuf},
};
use tauri::{ipc::Channel, AppHandle, Manager, State, WebviewWindow};
use uuid::Uuid;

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
) -> CommandResult<PathBuf> {
    let path = directory.join(name);
    match temp.persist_noclobber(&path) {
        Ok(_) => Ok(path),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            let stem = name
                .file_stem()
                .unwrap_or(name.as_os_str())
                .to_string_lossy();
            let extension = name
                .extension()
                .map(|part| format!(".{}", part.to_string_lossy()))
                .unwrap_or_default();
            let unique = directory.join(format!(
                "{stem}-{}{extension}",
                &Uuid::new_v4().to_string()[..8]
            ));
            error
                .file
                .persist_noclobber(&unique)
                .map_err(|_| storage())?;
            Ok(unique)
        }
        Err(_) => Err(storage()),
    }
}

fn directory(app: &AppHandle, state: &Desktop) -> CommandResult<PathBuf> {
    if let Some(directory) = state.preferences.configured_download_directory() {
        return Ok(directory);
    }
    app.path().download_dir().map_err(|_| storage())
}

pub(super) fn account(state: &Desktop) -> CommandResult<Uuid> {
    state
        .manager()?
        .snapshot()
        .user
        .map(|user| user.user_id)
        .ok_or_else(|| IpcError {
            code: "auth_required",
            message: "로그인한 계정이 없습니다.".into(),
        })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadDirectory {
    path: String,
    use_default: bool,
}

#[tauri::command]
pub(crate) async fn attachment_download_directory(
    window: WebviewWindow,
    app: AppHandle,
    change: Option<String>,
) -> CommandResult<DownloadDirectory> {
    main_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Desktop>();
        if let Some(change) = change {
            let selected = (!change.trim().is_empty()).then(|| PathBuf::from(change.trim()));
            if let Some(path) = &selected {
                if !path.is_absolute() {
                    return Err(IpcError {
                        code: "download_directory",
                        message: "다운로드 폴더의 전체 경로를 입력해 주세요.".into(),
                    });
                }
                tempfile::Builder::new()
                    .prefix(".ctalk-check-")
                    .tempfile_in(path)
                    .map_err(|_| storage())?;
            }
            state
                .preferences
                .set_download_directory(selected)
                .map_err(|_| IpcError {
                    code: "desktop_settings",
                    message: "다운로드 경로를 저장하지 못했습니다.".into(),
                })?;
        }
        Ok(DownloadDirectory {
            path: directory(&app, &state)?.to_string_lossy().into_owned(),
            use_default: state.preferences.configured_download_directory().is_none(),
        })
    })
    .await
    .map_err(|_| storage())?
}

#[tauri::command]
pub(crate) async fn download_attachment(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, Desktop>,
    reference: PostedAttachment,
    progress: Channel<u64>,
) -> CommandResult<String> {
    main_window(&window)?;
    let owner = account(&state)?;
    let manager = state.manager()?;
    let file = metadata(manager, &reference).await?;
    let directory = directory(&app, &state)?;
    let staging = directory.clone();
    let temp = tauri::async_runtime::spawn_blocking(move || {
        tempfile::Builder::new()
            .prefix(".ctalk-")
            .tempfile_in(staging)
    })
    .await
    .map_err(|_| storage())?
    .map_err(|_| storage())?;
    if account(&state)? != owner {
        return Err(invalid_session());
    }
    fetch_to_temp(manager, reference.room_id, &file, &temp, progress).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let path = persist_download(temp, &directory, &download_name(&file.name))?;
        let info = std::fs::symlink_metadata(&path).map_err(|_| storage())?;
        let name = path
            .file_name()
            .ok_or_else(storage)?
            .to_string_lossy()
            .into_owned();
        let record = DownloadedAttachment {
            room_id: reference.room_id,
            message_id: reference.message_id,
            path,
            size: info.len(),
            modified: info.modified().map_err(|_| storage())?,
        };
        app.state::<Desktop>()
            .preferences
            .record_download(owner, reference.attachment_id, record)
            .map_err(|_| IpcError {
                code: "download_record",
                message: "파일은 저장했지만 다운로드 기록을 저장하지 못했습니다.".into(),
            })?;
        Ok(name)
    })
    .await
    .map_err(|_| storage())?
}

fn invalid_session() -> IpcError {
    IpcError {
        code: "auth_required",
        message: "로그인한 계정이 변경되었습니다.".into(),
    }
}

async fn saved_file(
    state: &Desktop,
    reference: &PostedAttachment,
) -> CommandResult<Option<PathBuf>> {
    let owner = account(state)?;
    let Some(record) = state.preferences.download(owner, reference.attachment_id) else {
        return Ok(None);
    };
    if (record.room_id, record.message_id) != (reference.room_id, reference.message_id) {
        return Ok(None);
    }
    Ok(tokio::fs::symlink_metadata(&record.path)
        .await
        .ok()
        .filter(|info| {
            info.is_file()
                && info.len() == record.size
                && info.modified().ok() == Some(record.modified)
        })
        .map(|_| record.path))
}

#[tauri::command]
pub(crate) async fn downloaded_attachment(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    reference: PostedAttachment,
) -> CommandResult<bool> {
    main_window(&window)?;
    Ok(saved_file(&state, &reference).await?.is_some())
}

#[tauri::command]
pub(crate) async fn open_downloaded_attachment(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    reference: PostedAttachment,
) -> CommandResult<bool> {
    main_window(&window)?;
    let owner = account(&state)?;
    let Some(path) = saved_file(&state, &reference).await? else {
        return Ok(false);
    };
    if account(&state)? != owner {
        return Ok(false);
    }
    #[cfg(windows)]
    if tauri::async_runtime::spawn_blocking(move || crate::windows::open_local_file(&path))
        .await
        .unwrap_or(false)
    {
        return Ok(true);
    }
    #[cfg(not(windows))]
    let _ = path;
    Err(IpcError {
        code: "open_attachment",
        message: "이 파일을 기본 앱으로 열 수 없습니다.".into(),
    })
}
