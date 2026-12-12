use crate::{restore_window, Desktop, IpcError};
use ::windows::{
    core::{h, HSTRING},
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager, ToastNotifier,
    },
};
use ctalk_client::{CommittedNotice, NoticeKind, SessionManager};
use std::{
    ffi::c_void,
    ptr,
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::{
    System::Power::{
        PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
    },
    System::SystemInformation::GetTickCount,
    UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    UI::Shell::ShellExecuteW,
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC},
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_NAME: &str = "CTalk";
pub(super) const STARTUP_FLAG: &str = "--autostart";
const AWAY_AFTER_MS: u32 = 5 * 60 * 1_000;
const PRESENCE_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

fn idle_is_away(now: u32, last_input: u32) -> bool {
    now.wrapping_sub(last_input) >= AWAY_AFTER_MS
}

fn input_is_idle() -> Option<bool> {
    let mut last = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // Both values are Windows uptime ticks. No input contents are read.
    unsafe { (GetLastInputInfo(&mut last) != 0).then(|| idle_is_away(GetTickCount(), last.dwTime)) }
}

pub(super) fn start_presence_monitor(manager: &Arc<SessionManager>) {
    let mut snapshots = manager.subscribe();
    let manager = Arc::downgrade(manager);
    tauri::async_runtime::spawn(async move {
        loop {
            let session_id = match snapshots.wait_for(|view| view.session_id.is_some()).await {
                Ok(view) => view.session_id.unwrap(),
                Err(_) => return,
            };
            let mut samples = tokio::time::interval(PRESENCE_SAMPLE_INTERVAL);
            samples.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last = None;
            loop {
                tokio::select! {
                    biased;
                    changed = async {
                        snapshots.wait_for(|view| view.session_id != Some(session_id)).await.map(drop)
                    } => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    _ = samples.tick() => {
                        if let Some(away) = input_is_idle().filter(|away| Some(*away) != last) {
                            let Some(manager) = manager.upgrade() else { return };
                            manager.set_away(session_id, away).await;
                            last = Some(away);
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
#[test]
fn detects_five_minutes_idle_and_handles_uptime_wrap() {
    let last = u32::MAX - 80;
    assert!(!idle_is_away(last.wrapping_add(AWAY_AFTER_MS - 1), last));
    assert!(idle_is_away(last.wrapping_add(AWAY_AFTER_MS), last));
    assert!(!idle_is_away(10, 9));
}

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
    if shell_open(url.as_str().encode_utf16()) {
        Ok(())
    } else {
        Err(IpcError {
            code: "browser_unavailable",
            message: "기본 브라우저에서 링크를 열 수 없습니다.".into(),
        })
    }
}

pub(super) fn open_local_file(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    shell_open(path.as_os_str().encode_wide())
}

fn shell_open(value: impl Iterator<Item = u16>) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let value: Vec<u16> = value.chain([0]).collect();
    // Pass the validated URL or saved local file as the sole target.
    let result = unsafe {
        ShellExecuteW(ptr::null_mut(), windows_sys::w!("open"), value.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL)
    };
    result as isize > 32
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
    if cfg!(feature = "multi-client-test") {
        return if enabled.is_none() {
            Ok(false)
        } else {
            Err(IpcError {
                code: "autostart",
                message: "로컬 테스트에서는 Windows 자동 실행을 변경할 수 없습니다.".into(),
            })
        };
    }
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

pub(super) struct ActiveToast {
    pub notice: CommittedNotice,
    notifier: ToastNotifier,
    toast: ToastNotification,
    app_id: HSTRING,
    tag: HSTRING,
    group: HSTRING,
}

impl ActiveToast {
    pub fn dismiss(self) {
        use ctalk_client::diagnostics::{self as diag, Event, Level, Module};
        let hidden = self.notifier.Hide(&self.toast);
        let removed = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupedTagWithId(&self.tag, &self.group, &self.app_id)
        });
        if hidden.is_ok() && removed.is_ok() {
            diag::note(
                Level::Debug,
                Module::App,
                Event::DesktopNotificationWithdrawn,
            );
        } else {
            diag::note(Level::Warn, Module::App, Event::DesktopNotificationOsFailed);
        }
    }
}

pub(super) fn notify(app: &AppHandle, notice: CommittedNotice, sound: bool) -> Option<ActiveToast> {
    use ctalk_client::diagnostics::{self as diag, Event, Level, Module};
    let title = match notice.kind {
        NoticeKind::Message => "새 메시지",
        NoticeKind::Mention => "나를 멘션했습니다",
        NoticeKind::Reply => "내 메시지에 답장했습니다",
        NoticeKind::Reaction => "내 메시지에 리액션을 달았습니다",
    };
    let copy = app.clone();
    let route = notice.clone();
    let body = format!("{} · {}", notice.sender, notice.excerpt);
    // An installed NSIS shortcut supplies the application's Windows identity.
    let app_id = HSTRING::from(if tauri::is_dev() {
        r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe"
    } else {
        &app.config().identifier
    });
    let show = || -> ::windows::core::Result<Option<ActiveToast>> {
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&app_id)?;
        if notifier.Setting()? != NotificationSetting::Enabled {
            diag::note(
                Level::Info,
                Module::App,
                Event::DesktopNotificationOsDisabled,
            );
            return Ok(None);
        }
        let xml = XmlDocument::new()?;
        xml.LoadXml(if sound {
            h!(r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual></toast>"#)
        } else {
            h!(r#"<toast><visual><binding template="ToastGeneric"><text/><text/></binding></visual><audio silent="true"/></toast>"#)
        })?;
        let text = xml.GetElementsByTagName(h!("text"))?;
        text.Item(0)?.SetInnerText(&HSTRING::from(title))?;
        text.Item(1)?.SetInnerText(&HSTRING::from(body))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        let tag = HSTRING::from(notice.session_id.simple().to_string());
        let group = HSTRING::from(notice.room_id.simple().to_string());
        toast.SetTag(&tag)?;
        toast.SetGroup(&group)?;
        toast.Activated(&TypedEventHandler::new(move |_, _| {
            let app = copy.clone();
            let route = route.clone();
            let _ = copy.run_on_main_thread(move || {
                let state = app.state::<Desktop>();
                if state
                    .manager()
                    .is_ok_and(|manager| manager.accepts_notice(&route))
                {
                    let mut updates = state.updates.0.lock().unwrap();
                    let cleared = route.kind == ctalk_client::NoticeKind::Reaction
                        && updates.reaction_rooms.remove(&route.room_id).is_some();
                    updates.open_message = Some(route);
                    drop(updates);
                    if cleared {
                        super::refresh_tray_badge(&app);
                    }
                    restore_window(&app);
                }
            });
            Ok(())
        }))?;
        toast.Failed(&TypedEventHandler::new(|_, _| {
            diag::note(Level::Warn, Module::App, Event::DesktopNotificationOsFailed);
            Ok(())
        }))?;
        notifier.Show(&toast)?;
        diag::note(
            Level::Info,
            Module::App,
            if sound {
                Event::DesktopNotificationShown
            } else {
                Event::SilentDesktopNotificationShown
            },
        );
        Ok(Some(ActiveToast {
            notice,
            notifier,
            toast,
            app_id,
            tag,
            group,
        }))
    };
    match show() {
        Ok(toast) => toast,
        Err(error) => {
            diag::note(Level::Warn, Module::App, Event::DesktopNotificationOsFailed);
            eprintln!("C:Talk Windows toast: {error}");
            None
        }
    }
}
