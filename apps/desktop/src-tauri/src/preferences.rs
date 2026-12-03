use crate::{
    connection, refresh_tray_badge, restore_window, sync_tray_visibility, Desktop, IpcError,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::PathBuf,
    sync::Mutex,
};
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

const FILE: &str = "desktop-settings.json";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Options {
    pub show_tray: bool,
    pub close_to_tray: bool,
    pub unread_badge: bool,
    pub desktop_notifications: bool,
    pub notification_sound: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            show_tray: true,
            close_to_tray: true,
            unread_badge: true,
            desktop_notifications: true,
            notification_sound: true,
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    options: Options,
    muted_rooms: BTreeMap<Uuid, BTreeSet<Uuid>>,
}

pub(super) struct Preferences {
    path: Option<PathBuf>,
    saved: Mutex<Saved>,
}

impl Preferences {
    pub fn load(app: &AppHandle) -> Self {
        Self::read(
            connection::data_directory(app)
                .ok()
                .map(|directory| directory.join(FILE)),
        )
    }

    fn read(path: Option<PathBuf>) -> Self {
        let saved = path.as_ref().map(|path| -> io::Result<Saved> {
            match fs::File::open(path) {
                Ok(file) => Ok(serde_json::from_reader(io::BufReader::new(file))?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
                Err(error) => Err(error),
            }
        });
        let saved = match saved {
            Some(Ok(saved)) => saved,
            Some(Err(_)) => {
                eprintln!("C:Talk desktop settings could not be read");
                Saved::default()
            }
            None => Saved::default(),
        };
        Self {
            path,
            saved: Mutex::new(saved),
        }
    }

    pub fn options(&self) -> Options {
        self.saved.lock().unwrap().options
    }

    pub fn toast_sound(&self, user: Uuid, room: Uuid) -> Option<bool> {
        let saved = self.saved.lock().unwrap();
        (saved.options.desktop_notifications && !is_muted(&saved, user, room))
            .then_some(saved.options.notification_sound)
    }

    fn update(&self, options: Option<Options>, room: Option<(Uuid, Uuid, bool)>) -> io::Result<()> {
        let mut saved = self.saved.lock().unwrap();
        let mut next = saved.clone();
        if let Some(options) = options {
            next.options = options;
        }
        if let Some((user, room, enabled)) = room {
            if enabled {
                if let Some(rooms) = next.muted_rooms.get_mut(&user) {
                    rooms.remove(&room);
                    if rooms.is_empty() {
                        next.muted_rooms.remove(&user);
                    }
                }
            } else {
                next.muted_rooms.entry(user).or_default().insert(room);
            }
        }
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| io::Error::other("Settings directory unavailable"))?;
        let directory = path
            .parent()
            .ok_or_else(|| io::Error::other("Settings directory unavailable"))?;
        fs::create_dir_all(directory)?;
        let mut tmp = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), &next)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        *saved = next;
        Ok(())
    }
}

fn is_muted(saved: &Saved, user: Uuid, room: Uuid) -> bool {
    saved
        .muted_rooms
        .get(&user)
        .is_some_and(|rooms| rooms.contains(&room))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SettingsView {
    options: Options,
    room_notifications: Option<bool>,
    tray_available: bool,
}

#[tauri::command]
pub(super) fn desktop_settings(
    app: AppHandle,
    state: State<'_, Desktop>,
    room_id: Option<Uuid>,
    options: Option<Options>,
    room_notifications: Option<bool>,
) -> Result<SettingsView, IpcError> {
    let room = room_id.and_then(|id| {
        let snapshot = state.manager().ok()?.snapshot();
        let user = snapshot.user?.user_id;
        snapshot
            .rooms?
            .rooms
            .iter()
            .any(|room| room.room_id == id && !room.self_chat)
            .then_some((user, id))
    });
    let room_change = room_notifications
        .map(|enabled| {
            room.map(|(user, id)| (user, id, enabled)).ok_or(IpcError {
                code: "room_not_found",
                message: "대화방 알림 설정을 열 수 없습니다.".into(),
            })
        })
        .transpose()?;
    if options.is_some() || room_change.is_some() {
        state
            .preferences
            .update(options, room_change)
            .map_err(|_| IpcError {
                code: "desktop_settings",
                message: "환경설정을 저장하지 못했습니다.".into(),
            })?;
    }
    if let Some(options) = options {
        if !options.show_tray
            && app
                .get_webview_window("main")
                .is_some_and(|window| !window.is_visible().unwrap_or(false))
        {
            restore_window(&app);
        }
        sync_tray_visibility(&app);
        refresh_tray_badge(&app);
    }
    let saved = state.preferences.saved.lock().unwrap();
    Ok(SettingsView {
        options: saved.options,
        room_notifications: room.map(|(user, id)| !is_muted(&saved, user, id)),
        tray_available: app.tray_by_id(crate::TRAY_ID).is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_desktop_options_and_isolates_room_mutes_by_user() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        let store = Preferences::read(Some(path.clone()));
        let user = Uuid::new_v4();
        let other = Uuid::new_v4();
        let muted = Uuid::new_v4();
        let normal = Uuid::new_v4();
        let options = Options {
            show_tray: false,
            notification_sound: false,
            ..Options::default()
        };
        store
            .update(Some(options), Some((user, muted, false)))
            .unwrap();
        let store = Preferences::read(Some(path.clone()));
        assert!(!store.options().show_tray);
        assert_eq!(store.toast_sound(user, muted), None);
        assert_eq!(store.toast_sound(user, normal), Some(false));
        assert_eq!(store.toast_sound(other, muted), Some(false));
        store.update(None, Some((user, muted, true))).unwrap();
        assert_eq!(
            Preferences::read(Some(path)).toast_sound(user, muted),
            Some(false)
        );
    }
}
