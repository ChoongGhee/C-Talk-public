use super::{invalid, main_window, CommandResult, Desktop, IpcError, MAX_FILE, MAX_PREVIEW};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::SystemTime,
};
use tauri::{ipc::Response, State, WebviewWindow};
use tokio::{fs::File, io::AsyncReadExt};
use uuid::Uuid;

const MAX_SELECTIONS: usize = 128;

#[derive(Default)]
pub(crate) struct Selections {
    picking: AtomicBool,
    files: Mutex<HashMap<Uuid, Selection>>,
}

#[derive(Clone)]
struct Selection {
    session: Uuid,
    path: PathBuf,
    info: SelectedFile,
    modified: Option<SystemTime>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectedFile {
    selection_id: Uuid,
    name: String,
    size: u64,
    #[serde(rename = "type")]
    media_type: &'static str,
}

fn selection_error(message: &'static str) -> IpcError {
    IpcError {
        code: "attachment_selection",
        message: message.into(),
    }
}

fn unavailable() -> IpcError {
    selection_error("선택한 파일을 읽을 수 없습니다. 파일을 다시 선택하세요.")
}

impl Selection {
    fn inspect(session: Uuid, path: PathBuf) -> CommandResult<Self> {
        let path = path.canonicalize().map_err(|_| unavailable())?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(unavailable)?
            .to_owned();
        let info = path.metadata().map_err(|_| unavailable())?;
        if !info.is_file() {
            return Err(unavailable());
        }
        if info.len() > MAX_FILE || name.len() > 255 {
            return Err(selection_error(
                "첨부는 파일당 1 GiB 미만이며 이름은 255바이트 이하여야 합니다.",
            ));
        }
        let media_type = match path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            _ => "application/octet-stream",
        };
        Ok(Self {
            session,
            path,
            info: SelectedFile {
                selection_id: Uuid::new_v4(),
                name,
                size: info.len(),
                media_type,
            },
            modified: info.modified().ok(),
        })
    }

    async fn open(&self) -> CommandResult<File> {
        let file = File::open(&self.path).await.map_err(|_| unavailable())?;
        let info = file.metadata().await.map_err(|_| unavailable())?;
        if !info.is_file() || info.len() != self.info.size || info.modified().ok() != self.modified
        {
            return Err(selection_error(
                "선택한 파일이 변경되었습니다. 첨부를 제거한 뒤 다시 선택하세요.",
            ));
        }
        Ok(file)
    }
}

impl Selections {
    fn get(&self, session: Uuid, id: Uuid) -> CommandResult<Selection> {
        self.files
            .lock()
            .unwrap()
            .get(&id)
            .filter(|entry| entry.session == session)
            .cloned()
            .ok_or_else(unavailable)
    }

    pub(super) async fn open(
        &self,
        session: Uuid,
        id: Uuid,
        name: &str,
        size: u64,
    ) -> CommandResult<File> {
        let entry = self.get(session, id)?;
        if entry.info.name.trim() != name || entry.info.size != size {
            return Err(invalid());
        }
        entry.open().await
    }
}

fn session(state: &Desktop) -> CommandResult<Uuid> {
    state.manager()?.snapshot().session_id.ok_or_else(invalid)
}

#[tauri::command]
pub(crate) async fn choose_attachment_files(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    selections: State<'_, Selections>,
    limit: usize,
) -> CommandResult<Vec<SelectedFile>> {
    main_window(&window)?;
    if !(1..=ctalk_protocol::ATTACHMENTS_PER_MESSAGE).contains(&limit) {
        return Err(invalid());
    }
    let selected_session = session(&state)?;
    let paths = pick(&window, &selections, Dialog::Files(None)).await?;
    if paths.len() > limit {
        return Err(selection_error(
            "메시지에 파일을 최대 10개 첨부할 수 있습니다.",
        ));
    }
    let entries = tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| Selection::inspect(selected_session, path))
            .collect::<CommandResult<Vec<_>>>()
    })
    .await
    .map_err(|_| unavailable())??;
    if session(&state)? != selected_session {
        return Ok(Vec::new());
    }
    let mut retained = selections.files.lock().unwrap();
    retained.retain(|_, entry| entry.session == selected_session);
    if retained.len() + entries.len() > MAX_SELECTIONS {
        return Err(selection_error(
            "선택해 둔 파일이 많습니다. 기존 첨부를 보내거나 제거한 뒤 다시 선택하세요.",
        ));
    }
    let mut response = Vec::with_capacity(entries.len());
    for entry in entries {
        response.push(entry.info.clone());
        retained.insert(entry.info.selection_id, entry);
    }
    Ok(response)
}

#[tauri::command]
pub(crate) async fn selected_attachment_preview(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    selections: State<'_, Selections>,
    selection_id: Uuid,
) -> CommandResult<Response> {
    main_window(&window)?;
    let entry = selections.get(session(&state)?, selection_id)?;
    if !entry.info.media_type.starts_with("image/") || entry.info.size > MAX_PREVIEW as u64 {
        return Err(invalid());
    }
    let mut file = entry.open().await?;
    let mut bytes = vec![0; entry.info.size as usize];
    file.read_exact(&mut bytes)
        .await
        .map_err(|_| unavailable())?;
    if session(&state)? != entry.session {
        return Err(invalid());
    }
    Ok(Response::new(bytes))
}

#[tauri::command]
pub(crate) fn release_attachment_selections(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    selections: State<'_, Selections>,
    selection_ids: Vec<Uuid>,
) -> CommandResult<()> {
    main_window(&window)?;
    let current = session(&state)?;
    let mut retained = selections.files.lock().unwrap();
    for id in selection_ids {
        if retained
            .get(&id)
            .is_some_and(|entry| entry.session == current)
        {
            retained.remove(&id);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum FileKind {
    Profile,
    History,
    Emoji,
    Gif,
}

impl FileKind {
    fn options(self) -> (&'static str, &'static str, usize) {
        match self {
            Self::Profile => (
                "프로필 이미지 선택",
                "*.jpg;*.jpeg;*.png;*.webp",
                ctalk_protocol::PROFILE_IMAGE_MAX_BYTES,
            ),
            Self::History => (
                "대화 이력 파일 선택",
                "*.md;*.markdown;*.html;*.htm;*.txt;*.json",
                16 * 1024 * 1024,
            ),
            Self::Emoji => (
                "커스텀 이모지 이미지 선택",
                "*.png;*.gif;*.webp",
                ctalk_protocol::CUSTOM_EMOJI_MAX_BYTES,
            ),
            Self::Gif => (
                "커스텀 GIF 이미지 선택",
                "*.gif",
                ctalk_protocol::CUSTOM_GIF_MAX_BYTES,
            ),
        }
    }
}

#[tauri::command]
pub(crate) async fn choose_messenger_file(
    window: WebviewWindow,
    state: State<'_, Desktop>,
    selections: State<'_, Selections>,
    kind: FileKind,
) -> CommandResult<Response> {
    main_window(&window)?;
    let selected_session = session(&state)?;
    let Some(path) = pick(&window, &selections, Dialog::Files(Some(kind)))
        .await?
        .pop()
    else {
        return Ok(Response::new(Vec::<u8>::new()));
    };
    let (_, extensions, limit) = kind.options();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    if !extension
        .as_deref()
        .is_some_and(|ext| extensions.split(';').any(|pattern| &pattern[2..] == ext))
    {
        return Err(selection_error("지원하는 형식의 파일을 선택하세요."));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(unavailable)?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|_| unavailable())?;
    if !metadata.is_file() {
        return Err(unavailable());
    }
    let too_large = || selection_error("선택한 파일이 이 기능의 용량 제한을 초과합니다.");
    if metadata.len() > limit as u64 {
        return Err(too_large());
    }
    let file = File::open(&path).await.map_err(|_| unavailable())?;
    // Frame the filename and bytes in one binary response. The file size is checked
    // again while reading in case the file grew after metadata was inspected.
    let mut response = Vec::with_capacity(name.len() + 1 + metadata.len() as usize);
    response.extend_from_slice(name.as_bytes());
    response.push(0);
    let size = file
        .take(limit as u64 + 1)
        .read_to_end(&mut response)
        .await
        .map_err(|_| unavailable())?;
    if size > limit {
        return Err(too_large());
    }
    if session(&state)? != selected_session {
        return Err(invalid());
    }
    Ok(Response::new(response))
}

pub(super) enum Dialog {
    Files(Option<FileKind>),
    Folder(PathBuf),
}

pub(super) async fn pick(
    window: &WebviewWindow,
    selections: &Selections,
    dialog: Dialog,
) -> CommandResult<Vec<PathBuf>> {
    if !window.is_focused().unwrap_or(false) {
        return Err(invalid());
    }
    if selections.picking.swap(true, Ordering::AcqRel) {
        return Err(selection_error("파일 선택창이 열려 있습니다."));
    }
    struct PickGuard<'a>(&'a AtomicBool);
    impl Drop for PickGuard<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _guard = PickGuard(&selections.picking);

    show(window, dialog).await
}

#[cfg(target_os = "linux")]
async fn show(_window: &WebviewWindow, dialog: Dialog) -> CommandResult<Vec<PathBuf>> {
    use std::{ffi::OsString, io::ErrorKind, os::unix::ffi::OsStringExt, process::Command};
    let Dialog::Folder(initial) = dialog else {
        return Err(selection_error(
            "이 플랫폼에서는 WebView 파일 선택창을 사용합니다.",
        ));
    };
    tokio::task::spawn_blocking(move || {
        let mut start = initial.as_os_str().to_os_string();
        start.push("/");
        let mut command = Command::new("zenity");
        let result = command
            .args([
                "--file-selection",
                "--directory",
                "--title=다운로드 폴더 선택",
                "--filename",
            ])
            .arg(start)
            .output();
        let output = match result {
            Err(error) if error.kind() == ErrorKind::NotFound => Command::new("kdialog")
                .arg("--getexistingdirectory")
                .arg(initial)
                .output(),
            result => result,
        }
        .map_err(|_| selection_error("다운로드 폴더 선택에는 Zenity 또는 KDialog가 필요합니다."))?;
        match output.status.code() {
            Some(0) if !output.stdout.is_empty() => {
                let mut path = output.stdout;
                if path.last() == Some(&b'\n') {
                    path.pop();
                }
                Ok(vec![PathBuf::from(OsString::from_vec(path))])
            }
            Some(1) if output.stderr.is_empty() => Ok(Vec::new()),
            _ => Err(selection_error("다운로드 폴더 선택창을 열 수 없습니다.")),
        }
    })
    .await
    .map_err(|_| unavailable())?
}

#[cfg(not(any(windows, target_os = "linux")))]
async fn show(_window: &WebviewWindow, _dialog: Dialog) -> CommandResult<Vec<PathBuf>> {
    Err(selection_error(
        "이 플랫폼에서는 다운로드 폴더 선택창을 지원하지 않습니다.",
    ))
}

#[cfg(windows)]
async fn show(window: &WebviewWindow, dialog: Dialog) -> CommandResult<Vec<PathBuf>> {
    let owned = window.clone();
    let (sent, received) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let result = owned
                .hwnd()
                .map_err(|_| unavailable())
                .and_then(|owner| match dialog {
                    Dialog::Files(kind) => native::files(owner.0, kind),
                    Dialog::Folder(initial) => {
                        native::folder(owner.0, &initial).map(|path| path.into_iter().collect())
                    }
                });
            let _ = sent.send(result);
        })
        .map_err(|_| unavailable())?;
    received.await.map_err(|_| unavailable())?
}

#[cfg(windows)]
mod native {
    use super::{selection_error, unavailable, CommandResult, FileKind, PathBuf};
    use std::{
        ffi::OsString,
        mem::size_of,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::Path,
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        },
        System::Com::CoTaskMemFree,
        UI::{
            Controls::Dialogs::{
                CommDlgExtendedError, GetOpenFileNameW, CDN_INITDONE, OFNOTIFYW,
                OFN_ALLOWMULTISELECT, OFN_ENABLEHOOK, OFN_ENABLESIZING, OFN_EXPLORER,
                OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            },
            HiDpi::GetDpiForWindow,
            Shell::{
                SHBrowseForFolderW, SHGetPathFromIDListEx, BFFM_INITIALIZED, BFFM_SETSELECTIONW,
                BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW,
            },
            WindowsAndMessaging::{
                GetParent, GetWindow, GetWindowRect, IsZoomed, SendMessageW, SetWindowPos,
                SetWindowTextW, ShowWindow, GW_OWNER, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
                WM_NOTIFY,
            },
        },
    };

    pub(super) fn files(owner: HWND, kind: Option<FileKind>) -> CommandResult<Vec<PathBuf>> {
        let mut buffer = vec![0u16; 65536];
        let (caption, extensions) = kind
            .map(|kind| {
                let (title, extensions, _) = kind.options();
                (title, extensions)
            })
            .unwrap_or(("첨부할 파일 선택", "*.*"));
        let title: Vec<u16> = format!("{caption}\0").encode_utf16().collect();
        let filter: Vec<u16> = format!("{extensions}\0{extensions}\0\0")
            .encode_utf16()
            .collect();
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: owner,
            lpstrFile: buffer.as_mut_ptr(),
            nMaxFile: buffer.len() as u32,
            lpstrTitle: title.as_ptr(),
            lpstrFilter: filter.as_ptr(),
            Flags: if kind.is_none() {
                OFN_ALLOWMULTISELECT
            } else {
                0
            } | OFN_ENABLEHOOK
                | OFN_ENABLESIZING
                | OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_HIDEREADONLY
                | OFN_NOCHANGEDIR
                | OFN_PATHMUSTEXIST,
            lpfnHook: Some(initialize_size),
            ..Default::default()
        };
        // The owner and UTF-16 buffers remain valid for the modal call.
        if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
            return if unsafe { CommDlgExtendedError() } == 0 {
                Ok(Vec::new())
            } else {
                Err(selection_error(
                    "Windows 파일 선택창을 사용할 수 없습니다. 다시 시도해 주세요.",
                ))
            };
        }
        let mut values = buffer
            .split(|unit| *unit == 0)
            .take_while(|part| !part.is_empty())
            .map(|part| PathBuf::from(OsString::from_wide(part)));
        let Some(first) = values.next() else {
            return Ok(Vec::new());
        };
        let rest: Vec<_> = values.map(|name| first.join(name)).collect();
        Ok(if rest.is_empty() { vec![first] } else { rest })
    }

    unsafe extern "system" fn initialize_size(
        child: HWND,
        message: u32,
        _: WPARAM,
        param: LPARAM,
    ) -> usize {
        if message != WM_NOTIFY || param == 0 {
            return 0;
        }
        // WM_NOTIFY supplies a live OFNOTIFYW during this call.
        unsafe {
            let notice = &*(param as *const OFNOTIFYW);
            if notice.hdr.code != CDN_INITDONE || notice.lpOFN.is_null() {
                return 0;
            }
            position(GetParent(child), (*notice.lpOFN).hwndOwner);
        }
        0
    }

    pub(super) fn folder(owner: HWND, initial: &Path) -> CommandResult<Option<PathBuf>> {
        let initial: Vec<u16> = initial.as_os_str().encode_wide().chain([0]).collect();
        let title: Vec<u16> = "다운로드할 파일을 저장할 폴더를 선택하세요.\0"
            .encode_utf16()
            .collect();
        let mut display_name = [0u16; 260];
        let dialog = BROWSEINFOW {
            hwndOwner: owner,
            pszDisplayName: display_name.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: Some(initialize_folder),
            lParam: initial.as_ptr() as LPARAM,
            ..Default::default()
        };
        // Runs on Tauri's Windows UI thread, where OLE is initialized. The
        // callback buffers outlive the modal dialog and its callbacks.
        unsafe {
            let id = SHBrowseForFolderW(&dialog);
            if id.is_null() {
                return Ok(None);
            }
            let mut path = vec![0; 32768];
            let found = SHGetPathFromIDListEx(id, path.as_mut_ptr(), path.len() as u32, 0);
            CoTaskMemFree(id.cast());
            if found == 0 {
                return Err(unavailable());
            }
            let end = path
                .iter()
                .position(|unit| *unit == 0)
                .ok_or_else(unavailable)?;
            Ok(Some(PathBuf::from(OsString::from_wide(&path[..end]))))
        }
    }

    unsafe extern "system" fn initialize_folder(
        dialog: HWND,
        message: u32,
        _: LPARAM,
        initial: LPARAM,
    ) -> i32 {
        if message == BFFM_INITIALIZED {
            let title: Vec<u16> = "다운로드 폴더 선택\0".encode_utf16().collect();
            unsafe {
                SetWindowTextW(dialog, title.as_ptr());
                SendMessageW(dialog, BFFM_SETSELECTIONW, 1, initial);
                position(dialog, GetWindow(dialog, GW_OWNER));
            }
        }
        0
    }

    fn position(dialog: HWND, owner: HWND) {
        if dialog.is_null() || owner.is_null() {
            return;
        }
        unsafe {
            let mut owner_rect = RECT::default();
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetWindowRect(owner, &mut owner_rect) == 0
                || GetMonitorInfoW(
                    MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST),
                    &mut monitor,
                ) == 0
            {
                return;
            }
            let work = monitor.rcWork;
            let dpi = GetDpiForWindow(dialog).max(96) as i32;
            let width = (740 * dpi / 96).min(work.right - work.left);
            let height = (510 * dpi / 96).min(work.bottom - work.top);
            let x = ((owner_rect.left + owner_rect.right - width) / 2)
                .clamp(work.left, work.right - width);
            let y = ((owner_rect.top + owner_rect.bottom - height) / 2)
                .clamp(work.top, work.bottom - height);
            if IsZoomed(dialog) != 0 {
                ShowWindow(dialog, SW_RESTORE);
            }
            SetWindowPos(
                dialog,
                std::ptr::null_mut(),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
}
