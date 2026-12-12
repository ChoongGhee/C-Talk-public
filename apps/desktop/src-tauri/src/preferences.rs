use crate::{
    connection, refresh_tray_badge, restore_window, sync_tray_visibility, Desktop, IpcError,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::PathBuf,
    sync::Mutex,
    time::SystemTime,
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
    pub reaction_notifications: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OptionsPatch {
    show_tray: Option<bool>,
    close_to_tray: Option<bool>,
    unread_badge: Option<bool>,
    desktop_notifications: Option<bool>,
    notification_sound: Option<bool>,
    reaction_notifications: Option<bool>,
}

impl OptionsPatch {
    fn apply(self, saved: &mut Options) {
        *saved = Options {
            show_tray: self.show_tray.unwrap_or(saved.show_tray),
            close_to_tray: self.close_to_tray.unwrap_or(saved.close_to_tray),
            unread_badge: self.unread_badge.unwrap_or(saved.unread_badge),
            desktop_notifications: self.desktop_notifications.unwrap_or(saved.desktop_notifications),
            notification_sound: self.notification_sound.unwrap_or(saved.notification_sound),
            reaction_notifications: self.reaction_notifications.unwrap_or(saved.reaction_notifications),
        };
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            show_tray: true,
            close_to_tray: true,
            unread_badge: true,
            desktop_notifications: true,
            notification_sound: true,
            reaction_notifications: true,
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum StandaloneEmojiSize {
    Small,
    #[default]
    Standard,
    Large,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    options: Options,
    standalone_emoji_sizes: BTreeMap<Uuid, StandaloneEmojiSize>,
    muted_rooms: BTreeMap<Uuid, BTreeSet<Uuid>>,
    room_lists: BTreeMap<Uuid, RoomListPreferences>,
    download_directory: Option<PathBuf>,
    downloads: BTreeMap<Uuid, BTreeMap<Uuid, DownloadedAttachment>>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct DownloadedAttachment {
    pub room_id: Uuid,
    pub message_id: Uuid,
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct RoomListPreferences {
    favorites: Vec<Uuid>,
    folders: Vec<RoomFolder>,
    folder_by_room: BTreeMap<Uuid, Uuid>,
    folder_order: BTreeMap<Uuid, Vec<Uuid>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct RoomFolder {
    id: Uuid,
    name: String,
    collapsed: bool,
}

impl RoomListPreferences {
    fn valid(&self) -> bool {
        let mut folders = BTreeSet::new();
        self.folders.iter().all(|folder| {
            let name = folder.name.trim();
            !name.is_empty() && name.encode_utf16().count() <= 40 && folders.insert(folder.id)
        }) && self.favorites.iter().collect::<BTreeSet<_>>().len() == self.favorites.len()
            && self.folder_by_room.values().all(|id| folders.contains(id))
            && self.folder_order.iter().all(|(folder, rooms)| {
                folders.contains(folder)
                    && rooms.iter().collect::<BTreeSet<_>>().len() == rooms.len()
                    && rooms.iter().all(|room| self.folder_by_room.get(room) == Some(folder))
            })
    }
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

    pub(super) fn configured_download_directory(&self) -> Option<PathBuf> {
        self.saved.lock().unwrap().download_directory.clone()
    }

    pub(super) fn set_download_directory(&self, directory: Option<PathBuf>) -> io::Result<()> {
        self.update(|saved| saved.download_directory = directory)
    }

    pub(super) fn download(&self, account: Uuid, attachment: Uuid) -> Option<DownloadedAttachment> {
        self.saved.lock().unwrap().downloads.get(&account)?.get(&attachment).cloned()
    }

    pub(super) fn record_download(&self, account: Uuid, attachment: Uuid, record: DownloadedAttachment) -> io::Result<()> {
        self.update(|saved| { saved.downloads.entry(account).or_default().insert(attachment, record); })
    }

    pub fn toast_sound(
        &self,
        user: Uuid,
        room: Uuid,
        kind: ctalk_client::NoticeKind,
    ) -> Option<bool> {
        let saved = self.saved.lock().unwrap();
        (saved.options.desktop_notifications
            && !is_muted(&saved, user, room)
            && (kind != ctalk_client::NoticeKind::Reaction || saved.options.reaction_notifications))
            .then_some(saved.options.notification_sound)
    }

    fn update_desktop(
        &self,
        options: Option<OptionsPatch>,
        room: Option<(Uuid, Uuid, bool)>,
        emoji: Option<(Uuid, StandaloneEmojiSize)>,
    ) -> io::Result<()> {
        self.update(|next| {
            if let Some(options) = options {
                options.apply(&mut next.options);
            }
            if let Some((user, size)) = emoji {
                match size {
                    StandaloneEmojiSize::Standard => { next.standalone_emoji_sizes.remove(&user); }
                    _ => { next.standalone_emoji_sizes.insert(user, size); }
                }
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
        })
    }

    fn update(&self, edit: impl FnOnce(&mut Saved)) -> io::Result<()> {
        let mut saved = self.saved.lock().unwrap();
        let mut next = saved.clone();
        edit(&mut next);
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
    muted_room_ids: BTreeSet<Uuid>,
    standalone_emoji_size: StandaloneEmojiSize,
}

#[tauri::command]
pub(super) fn desktop_settings(
    app: AppHandle,
    state: State<'_, Desktop>,
    account_id: Option<Uuid>,
    room_id: Option<Uuid>,
    options: Option<OptionsPatch>,
    room_notifications: Option<bool>,
    standalone_emoji_size: Option<StandaloneEmojiSize>,
) -> Result<SettingsView, IpcError> {
    let snapshot = state.manager().ok().map(|manager| manager.snapshot());
    let user = snapshot.as_ref().and_then(|snapshot| snapshot.user.as_ref()).map(|user| user.user_id);
    if account_id.is_some() && account_id != user {
        return Err(IpcError {
            code: "desktop_settings_account_changed",
            message: "현재 계정의 환경설정을 확인할 수 없습니다.".into(),
        });
    }
    let room = room_id.zip(user).filter(|(id, _)| {
        snapshot.as_ref().and_then(|snapshot| snapshot.rooms.as_ref()).is_some_and(|rooms| {
            rooms.rooms.iter().any(|room| room.room_id == *id && !room.self_chat)
        })
    }).map(|(id, user)| (user, id));
    let room_change = room_notifications
        .map(|enabled| {
            room.map(|(user, id)| (user, id, enabled)).ok_or(IpcError {
                code: "room_not_found",
                message: "대화방 알림 설정을 열 수 없습니다.".into(),
            })
        })
        .transpose()?;
    let emoji_change = standalone_emoji_size.map(|size| {
        user.map(|user| (user, size)).ok_or(IpcError {
            code: "desktop_settings_account_changed",
            message: "현재 계정의 환경설정을 확인할 수 없습니다.".into(),
        })
    }).transpose()?;
    let options_changed = options.is_some();
    if options_changed || room_change.is_some() || emoji_change.is_some() {
        state
            .preferences
            .update_desktop(options, room_change, emoji_change)
            .map_err(|_| IpcError {
                code: "desktop_settings",
                message: "환경설정을 저장하지 못했습니다.".into(),
            })?;
    }
    if options_changed {
        if !state.preferences.options().show_tray
            && app
                .get_webview_window("main")
                .is_some_and(|window| !window.is_visible().unwrap_or(false))
        {
            restore_window(&app);
        }
        sync_tray_visibility(&app);
    }
    if options_changed || room_change.is_some() {
        refresh_tray_badge(&app);
        #[cfg(windows)]
        crate::notifications::refresh(&app);
    }
    let saved = state.preferences.saved.lock().unwrap();
    Ok(SettingsView {
        options: saved.options,
        standalone_emoji_size: user.and_then(|id| saved.standalone_emoji_sizes.get(&id)).copied().unwrap_or_default(),
        room_notifications: room.map(|(user, id)| !is_muted(&saved, user, id)),
        tray_available: app.tray_by_id(crate::TRAY_ID).is_some(),
        muted_room_ids: user.and_then(|account| saved.muted_rooms.get(&account)).cloned().unwrap_or_default(),
    })
}

#[tauri::command]
pub(super) fn room_list_preferences(
    state: State<'_, Desktop>,
    account_id: Uuid,
    change: Option<RoomListPreferences>,
) -> Result<RoomListPreferences, IpcError> {
    if !state
        .manager()?
        .snapshot()
        .user
        .is_some_and(|user| user.user_id == account_id)
    {
        return Err(IpcError {
            code: "room_list_account_changed",
            message: "현재 계정의 대화방 설정을 확인할 수 없습니다.".into(),
        });
    }
    if let Some(change) = change {
        if !change.valid() {
            return Err(IpcError {
                code: "room_list_invalid",
                message: "대화방 분류 정보를 확인해 주세요.".into(),
            });
        }
        state
            .preferences
            .update(|saved| {
                saved.room_lists.insert(account_id, change);
            })
            .map_err(|_| IpcError {
                code: "room_list_save_failed",
                message: "대화방 분류를 저장하지 못했습니다.".into(),
            })?;
    }
    let saved = state.preferences.saved.lock().unwrap();
    Ok(saved
        .room_lists
        .get(&account_id)
        .cloned()
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctalk_client::NoticeKind;

    #[test]
    fn persists_desktop_options_and_isolates_room_mutes_by_user() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        let store = Preferences::read(Some(path.clone()));
        let user = Uuid::new_v4();
        let other = Uuid::new_v4();
        let muted = Uuid::new_v4();
        let normal = Uuid::new_v4();
        let options = serde_json::from_str::<OptionsPatch>(
            r#"{"showTray":false,"notificationSound":false,"reactionNotifications":false}"#,
        ).unwrap();
        store
            .update_desktop(Some(options), Some((user, muted, false)), None)
            .unwrap();
        let store = Preferences::read(Some(path.clone()));
        assert!(!store.options().show_tray);
        assert_eq!(store.toast_sound(user, muted, NoticeKind::Mention), None);
        assert_eq!(
            store.toast_sound(user, normal, NoticeKind::Message),
            Some(false)
        );
        assert_eq!(
            store.toast_sound(other, muted, NoticeKind::Message),
            Some(false)
        );
        assert_eq!(store.toast_sound(user, normal, NoticeKind::Reaction), None);
        store
            .update_desktop(None, Some((user, muted, true)), None)
            .unwrap();
        assert_eq!(
            Preferences::read(Some(path)).toast_sound(user, muted, NoticeKind::Message),
            Some(false)
        );
    }

    #[test]
    fn room_lists_survive_reopening_legacy_settings_and_stay_per_account() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(FILE);
        let account = Uuid::new_v4();
        let room = Uuid::from_u128(2);
        let other_room = Uuid::from_u128(1);
        let folder = Uuid::new_v4();
        let legacy = serde_json::json!({
            "options": { "showTray": false },
            "roomLists": {
                (account.to_string()): { "favorites": [other_room, room] }
            }
        });
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let store = Preferences::read(Some(path.clone()));
        {
            let saved = store.saved.lock().unwrap();
            let organization = &saved.room_lists[&account];
            assert_eq!(organization.favorites, vec![other_room, room]);
            assert!(organization.folder_order.is_empty());
        }
        let organization = RoomListPreferences {
            favorites: vec![room, other_room],
            folders: vec![RoomFolder {
                id: folder,
                name: "업무".into(),
                collapsed: true,
            }],
            folder_by_room: BTreeMap::from([(room, folder), (other_room, folder)]),
            folder_order: BTreeMap::from([(folder, vec![room, other_room])]),
        };
        assert!(organization.valid());
        store
            .update(|saved| {
                saved.room_lists.insert(account, organization);
            })
            .unwrap();

        let reopened = Preferences::read(Some(path));
        let saved = reopened.saved.lock().unwrap();
        assert!(!saved.options.show_tray);
        let organization = &saved.room_lists[&account];
        assert_eq!(organization.favorites, vec![room, other_room]);
        assert!(organization.folders[0].collapsed);
        assert_eq!(organization.folder_by_room[&room], folder);
        assert_eq!(organization.folder_order[&folder], vec![room, other_room]);
        assert!(!saved.room_lists.contains_key(&Uuid::new_v4()));
    }
}
