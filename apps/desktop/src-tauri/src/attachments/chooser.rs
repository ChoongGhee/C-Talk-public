use super::{invalid, main_window, CommandResult, Desktop, IpcError, MAX_FILE, MAX_PREVIEW};
use serde::Serialize;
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
    if !(1..=ctalk_protocol::ATTACHMENTS_PER_MESSAGE).contains(&limit)
        || !window.is_focused().unwrap_or(false)
    {
        return Err(invalid());
    }
    let selected_session = session(&state)?;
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

    let paths = show(&window).await?;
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

#[cfg(not(windows))]
async fn show(_window: &WebviewWindow) -> CommandResult<Vec<PathBuf>> {
    Err(selection_error("Windows 파일 선택창을 열 수 없습니다."))
}

#[cfg(windows)]
async fn show(window: &WebviewWindow) -> CommandResult<Vec<PathBuf>> {
    let owned = window.clone();
    let (sent, received) = tokio::sync::oneshot::channel();
    window
        .run_on_main_thread(move || {
            let result = owned
                .hwnd()
                .map_err(|_| unavailable())
                .and_then(|owner| native::show(owner.0));
            let _ = sent.send(result);
        })
        .map_err(|_| unavailable())?;
    received.await.map_err(|_| unavailable())?
}

#[cfg(windows)]
mod native {
    use super::{selection_error, CommandResult, PathBuf};
    use std::{ffi::OsString, mem::size_of, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        },
        UI::{
            Controls::Dialogs::{
                CommDlgExtendedError, GetOpenFileNameW, CDN_INITDONE, OFNOTIFYW,
                OFN_ALLOWMULTISELECT, OFN_ENABLEHOOK, OFN_ENABLESIZING, OFN_EXPLORER,
                OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            },
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                GetParent, GetWindowRect, IsZoomed, SetWindowPos, ShowWindow, SWP_NOACTIVATE,
                SWP_NOZORDER, SW_RESTORE, WM_NOTIFY,
            },
        },
    };

    pub(super) fn show(owner: HWND) -> CommandResult<Vec<PathBuf>> {
        let mut buffer = vec![0u16; 65536];
        let title: Vec<u16> = "첨부할 파일 선택\0".encode_utf16().collect();
        let mut dialog = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: owner,
            lpstrFile: buffer.as_mut_ptr(),
            nMaxFile: buffer.len() as u32,
            lpstrTitle: title.as_ptr(),
            Flags: OFN_ALLOWMULTISELECT
                | OFN_ENABLEHOOK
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
            let dialog = GetParent(child);
            let owner = (*notice.lpOFN).hwndOwner;
            if dialog.is_null() || owner.is_null() {
                return 0;
            }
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
                return 0;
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
        0
    }
}
