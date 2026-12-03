use crate::{restore_window, Desktop, IpcError};
use ctalk_client::{CommittedNotice, NoticeKind, SessionManager};
use std::{
    ffi::c_void,
    ptr,
    sync::{Arc, OnceLock, Weak},
};
use tauri::{AppHandle, Manager};
use tauri_winrt_notification::{Sound, Toast};
use windows_sys::Win32::{
    System::Power::{
        PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
    },
    UI::Shell::ShellExecuteW,
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC},
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_NAME: &str = "CTalk";
pub(super) const STARTUP_FLAG: &str = "--autostart";

pub(super) fn is_foreground(window: &tauri::WebviewWindow) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, IsIconic, IsWindowVisible,
    };
    // Keyboard focus can belong to a WebView2 child HWND within the foreground window.
    window.hwnd().is_ok_and(|handle| unsafe {
        GetForegroundWindow() == handle.0
            && IsWindowVisible(handle.0) != 0
            && IsIconic(handle.0) == 0
    })
}

pub(super) fn open_web_url(url: &tauri::Url) -> Result<(), IpcError> {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let address: Vec<u16> = url.as_str().encode_utf16().chain([0]).collect();
    // The URL was validated by the IPC handler. Pass it as data with no command parameters.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            windows_sys::w!("open"),
            address.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(IpcError {
            code: "browser_unavailable",
            message: "기본 브라우저에서 링크를 열 수 없습니다.".into(),
        })
    }
}

static RESUME_MANAGER: OnceLock<Weak<SessionManager>> = OnceLock::new();

pub(super) struct ResumeRegistration(isize);

impl ResumeRegistration {
    pub fn subscribe(manager: &Arc<SessionManager>) -> std::io::Result<Self> {
        RESUME_MANAGER.set(Arc::downgrade(manager)).map_err(|_| {
            std::io::Error::other("Power resume notifications were already configured")
        })?;
        let mut recipient = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(on_power_event),
            Context: ptr::null_mut(),
        };
        let mut registration = ptr::null_mut();
        // Windows records the callback and context values passed in the subscription.
        let status = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                (&mut recipient as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast(),
                &mut registration,
            )
        };
        if status == 0 {
            Ok(Self(registration as isize))
        } else {
            Err(std::io::Error::from_raw_os_error(status as i32))
        }
    }
}

impl Drop for ResumeRegistration {
    fn drop(&mut self) {
        // This handle is owned by this registration and is unregistered once.
        unsafe { PowerUnregisterSuspendResumeNotification(self.0) };
    }
}

unsafe extern "system" fn on_power_event(
    _context: *const c_void,
    kind: u32,
    _setting: *const c_void,
) -> u32 {
    if kind == PBT_APMRESUMEAUTOMATIC {
        if let Some(manager) = RESUME_MANAGER.get().and_then(Weak::upgrade) {
            manager.revalidate_after_resume();
        }
    }
    0
}

fn read_startup() -> std::io::Result<bool> {
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let result = root
        .open_subkey(RUN)
        .and_then(|key| key.get_value::<String, _>(STARTUP_NAME));
    match result {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[tauri::command]
pub(super) fn windows_autostart(enabled: Option<bool>) -> Result<bool, IpcError> {
    let apply = || -> std::io::Result<bool> {
        if let Some(enabled) = enabled {
            let root = RegKey::predef(HKEY_CURRENT_USER);
            if enabled {
                let path = std::env::current_exe()?;
                let command = format!("\"{}\" {STARTUP_FLAG}", path.display());
                let (key, _) = root.create_subkey(RUN)?;
                key.set_value(STARTUP_NAME, &command)?;
            } else if read_startup()? {
                let key = root.open_subkey_with_flags(RUN, winreg::enums::KEY_SET_VALUE)?;
                key.delete_value(STARTUP_NAME)?;
            }
        }
        read_startup()
    };
    apply().map_err(|_| IpcError {
        code: "autostart",
        message: "Windows 시작 설정을 변경하거나 확인하지 못했습니다.".into(),
    })
}

pub(super) fn notify(app: &AppHandle, notice: CommittedNotice, sound: bool) {
    use ctalk_client::diagnostics::{self as diag, Event, Level, Module};
    let title = match notice.kind {
        NoticeKind::Message => "새 메시지",
        NoticeKind::Mention => "나를 멘션했습니다",
        NoticeKind::Reply => "내 메시지에 답장했습니다",
    };
    let copy = app.clone();
    let body = format!("{} · {}", notice.sender, notice.excerpt);
    // An installed NSIS shortcut supplies the application's Windows identity.
    let id = if tauri::is_dev() {
        Toast::POWERSHELL_APP_ID
    } else {
        &app.config().identifier
    };
    let result = Toast::new(id)
        .sound(sound.then_some(Sound::Default))
        .title(title)
        .text1(&body)
        .on_activated(move |_| {
            let app = copy.clone();
            let route = notice.clone();
            let _ = copy.run_on_main_thread(move || {
                let state = app.state::<Desktop>();
                if state
                    .manager()
                    .is_ok_and(|manager| manager.accepts_notice(&route))
                {
                    state.updates.0.lock().unwrap().open_message = Some(route);
                    restore_window(&app);
                }
            });
            Ok(())
        })
        .show();
    if let Err(error) = result {
        eprintln!("C:Talk Windows toast: {error}");
    } else {
        diag::note(
            Level::Info,
            Module::App,
            if sound {
                Event::DesktopNotificationShown
            } else {
                Event::SilentDesktopNotificationShown
            },
        );
    }
}
