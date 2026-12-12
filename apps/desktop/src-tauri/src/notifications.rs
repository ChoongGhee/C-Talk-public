use crate::{
    refresh_tray_badge, restore_window, windows, CommandResult, Desktop, IpcError, NotificationRoom,
};
use ctalk_client::{
    diagnostics::{self as diag, Event, Level, Module},
    CommittedNotice, NoticeKind, SessionManager, Snapshot,
};
use ctalk_protocol::{RoomKind, Seq};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{
    ipc::Channel, AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use uuid::Uuid;

pub(super) const LABEL: &str = "desktop-notifications";
const BATCH_INTERVAL: Duration = Duration::from_millis(300);
const BATCH_LIMIT: usize = 8;
const CARD_LIMIT: usize = 3;
const CARD_LIFETIME: Duration = Duration::from_secs(7);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Card {
    id: Uuid,
    room_name: String,
    sender: String,
    excerpt: String,
    kind: &'static str,
}

#[derive(Serialize)]
pub(super) struct Panel {
    revision: u32,
    cards: Vec<Card>,
}

struct Popup {
    notice: CommittedNotice,
    card: Card,
    expires: Instant,
    presented: bool,
}

struct Attention {
    room: NotificationRoom,
    through: Seq,
}

#[derive(Default)]
struct Inbox {
    cards: VecDeque<Popup>,
    attention: HashMap<Uuid, Attention>,
    highlighted: bool,
    revision: u32,
    creating_window: bool,
    subscriber: Option<Channel<Panel>>,
}

#[derive(Default)]
pub(super) struct Notifications(Mutex<Inbox>);

fn note(level: Level, event: Event) {
    diag::note(level, Module::App, event);
}

pub(super) fn start(app: &AppHandle, manager: Arc<SessionManager>) {
    let app = app.clone();
    let mut incoming = manager.subscribe_notices();
    let mut snapshots = manager.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut batch = VecDeque::<CommittedNotice>::new();
        let mut flush = tokio::time::interval(BATCH_INTERVAL);
        loop {
            tokio::select! {
                received = incoming.recv() => match received {
                    Ok(notice) => {
                        if batch.is_empty() { flush.reset(); }
                        batch.retain(|previous| previous.room_id != notice.room_id
                            || notice_class(previous.kind) != notice_class(notice.kind));
                        batch.push_front(notice);
                        batch.truncate(BATCH_LIMIT);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                changed = snapshots.changed() => {
                    if changed.is_err() { break; }
                    let active = {
                        let state = app.state::<Notifications>();
                        let inbox = state.0.lock().unwrap();
                        !inbox.cards.is_empty() || !inbox.attention.is_empty()
                    };
                    if active {
                        let app = app.clone();
                        let dispatch = app.clone();
                        let _ = dispatch.run_on_main_thread(move || refresh(&app));
                    }
                }
                _ = flush.tick(), if !batch.is_empty() => {
                    let notices = std::mem::take(&mut batch);
                    let app = app.clone();
                    let dispatch = app.clone();
                    let _ = dispatch.run_on_main_thread(move || receive(&app, notices));
                }
            }
        }
    });
}

fn notice_class(kind: NoticeKind) -> u8 {
    match kind {
        NoticeKind::Reaction => 1,
        NoticeKind::Announcement(_) => 2,
        _ => 0,
    }
}

fn receive(app: &AppHandle, batch: VecDeque<CommittedNotice>) {
    let desktop = app.state::<Desktop>();
    let Ok(manager) = desktop.manager() else {
        return;
    };
    let snapshot = manager.snapshot();
    let (Some(user), Some(rooms)) = (&snapshot.user, &snapshot.rooms) else {
        return;
    };
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let foreground = windows::is_foreground(&main);
    let has_taskbar = main.is_visible().unwrap_or(false);
    let expires = Instant::now() + CARD_LIFETIME;
    let state = app.state::<Notifications>();
    let mut inbox = state.0.lock().unwrap();
    let mut added = false;
    // Insert from the oldest entry so the latest room leads the stack.
    for notice in batch.into_iter().rev() {
        if !manager.accepts_notice(&notice) || manager.notice_obsolete(&notice) {
            note(Level::Debug, Event::DesktopNotificationObsolete);
            continue;
        }
        if desktop
            .preferences
            .toast_sound(user.user_id, notice.room_id, notice.kind)
            .is_none()
        {
            note(Level::Debug, Event::DesktopNotificationSuppressedBySettings);
            continue;
        }
        if foreground {
            note(
                Level::Debug,
                Event::DesktopNotificationSuppressedInForeground,
            );
            continue;
        }
        let Some(room) = rooms
            .rooms
            .iter()
            .find(|room| room.room_id == notice.room_id)
        else {
            continue;
        };
        let kind = match notice.kind {
            NoticeKind::Message => "message",
            NoticeKind::Mention => "mention",
            NoticeKind::Reply => "reply",
            NoticeKind::Reaction => "reaction",
            NoticeKind::Announcement(_) => "announcement",
        };
        if has_taskbar && notice.kind != NoticeKind::Reaction {
            if let Some(through) = notice.message_seq {
                inbox.attention.insert(
                    notice.room_id,
                    Attention {
                        room: NotificationRoom {
                            session_id: notice.session_id,
                            room_id: notice.room_id,
                            membership_id: notice.membership_id,
                        },
                        through,
                    },
                );
            }
        }
        let room_name = if room.kind == RoomKind::Direct && !room.self_chat {
            &notice.sender
        } else {
            &room.name
        };
        let card = Card {
            id: Uuid::new_v4(),
            room_name: room_name.clone(),
            sender: notice.sender.clone(),
            excerpt: notice.excerpt.clone(),
            kind,
        };
        inbox
            .cards
            .retain(|previous| previous.notice.room_id != notice.room_id);
        inbox.cards.push_front(Popup {
            notice,
            card,
            expires,
            presented: false,
        });
        inbox.cards.truncate(CARD_LIMIT);
        added = true;
    }
    if added {
        publish(app, &mut inbox);
    }
    drop(inbox);
    if added {
        update_taskbar(app);
        ensure_window(app);
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep_until(expires.into()).await;
            let dispatch = app.clone();
            let _ = dispatch.run_on_main_thread(move || refresh(&app));
        });
    }
}

fn ensure_window(app: &AppHandle) {
    if app.get_webview_window(LABEL).is_some() {
        return;
    }
    {
        let state = app.state::<Notifications>();
        let mut inbox = state.0.lock().unwrap();
        if inbox.creating_window || inbox.cards.is_empty() {
            return;
        }
        inbox.creating_window = true;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Create outside the synchronous WebView2 event handlers.
        let result =
            WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::App("notifications.html".into()))
                .title("C:Talk 알림")
                .visible(false)
                .focused(false)
                .focusable(false)
                .skip_taskbar(true)
                .decorations(false)
                .resizable(false)
                .always_on_top(true)
                .on_navigation(|url| {
                    url.path() == "/notifications.html"
                        && matches!(
                            url.host_str(),
                            Some("tauri.localhost" | "localhost" | "127.0.0.1")
                        )
                })
                .inner_size(windows::NOTIFICATION_WIDTH.into(), 96.0)
                .build();
        app.state::<Notifications>()
            .0
            .lock()
            .unwrap()
            .creating_window = false;
        if result.is_err() {
            note(Level::Warn, Event::DesktopNotificationPopupFailed);
        }
    });
}

fn publish(app: &AppHandle, inbox: &mut Inbox) {
    inbox.revision = inbox.revision.wrapping_add(1);
    if inbox.cards.is_empty() {
        if let Some(window) = app.get_webview_window(LABEL) {
            windows::hide_notifications(&window);
        }
    }
    if let Some(channel) = inbox.subscriber.as_ref() {
        let panel = Panel {
            revision: inbox.revision,
            cards: inbox.cards.iter().map(|item| item.card.clone()).collect(),
        };
        if channel.send(panel).is_err() {
            inbox.subscriber = None;
        }
    }
}

fn attention_current(snapshot: &Snapshot, item: &Attention) -> bool {
    item.room.is_current(snapshot)
        && snapshot.rooms.as_ref().is_none_or(|rooms| {
            rooms.rooms.iter().any(|room| {
                room.room_id == item.room.room_id
                    && item.through > room.read_state.last_read_message_seq
            })
        })
}

pub(super) fn refresh(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    let Ok(manager) = desktop.manager() else {
        return;
    };
    let snapshot = manager.snapshot();
    let user = snapshot.user.as_ref().map(|user| user.user_id);
    let allowed = |room, kind| {
        user.is_some_and(|user| desktop.preferences.toast_sound(user, room, kind).is_some())
    };
    let state = app.state::<Notifications>();
    let mut inbox = state.0.lock().unwrap();
    let before = inbox.cards.len();
    let now = Instant::now();
    inbox.cards.retain(|item| {
        item.expires > now
            && allowed(item.notice.room_id, item.notice.kind)
            && !manager.notice_obsolete(&item.notice)
    });
    inbox
        .attention
        .retain(|id, item| attention_current(&snapshot, item) && allowed(*id, NoticeKind::Message));
    if before != inbox.cards.len() {
        publish(app, &mut inbox);
        note(Level::Debug, Event::DesktopNotificationWithdrawn);
    }
    drop(inbox);
    update_taskbar(app);
}

fn update_taskbar(app: &AppHandle) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    let state = app.state::<Notifications>();
    let mut inbox = state.0.lock().unwrap();
    let highlight = !inbox.attention.is_empty()
        && main.is_visible().unwrap_or(false)
        && !windows::is_foreground(&main);
    if highlight != inbox.highlighted && windows::set_taskbar_attention(&main, highlight) {
        inbox.highlighted = highlight;
        note(
            Level::Info,
            if highlight {
                Event::TaskbarAttentionShown
            } else {
                Event::TaskbarAttentionCleared
            },
        );
    }
}

pub(super) fn clear_taskbar(app: &AppHandle) {
    app.state::<Notifications>()
        .0
        .lock()
        .unwrap()
        .attention
        .clear();
    update_taskbar(app);
}

pub(super) fn view_room(app: &AppHandle, room_id: Uuid) {
    let state = app.state::<Notifications>();
    let mut inbox = state.0.lock().unwrap();
    let before = inbox.cards.len();
    inbox.cards.retain(|item| item.notice.room_id != room_id);
    inbox.attention.remove(&room_id);
    if before != inbox.cards.len() {
        publish(app, &mut inbox);
        note(Level::Debug, Event::DesktopNotificationWithdrawn);
    }
    drop(inbox);
    update_taskbar(app);
}

pub(super) fn window_closed(app: &AppHandle) {
    let state = app.state::<Notifications>();
    let mut inbox = state.0.lock().unwrap();
    inbox.subscriber = None;
    inbox.cards.clear();
}

fn check_window(window: &WebviewWindow) -> CommandResult<()> {
    (window.label() == LABEL).then_some(()).ok_or(IpcError {
        code: "notification_window",
        message: "알림 창에서만 사용할 수 있습니다.".into(),
    })
}

#[tauri::command]
pub(super) fn notification_subscribe(
    window: WebviewWindow,
    state: State<'_, Notifications>,
    channel: Channel<Panel>,
) -> CommandResult<()> {
    check_window(&window)?;
    refresh(window.app_handle());
    let mut inbox = state.0.lock().unwrap();
    inbox.subscriber = Some(channel);
    publish(window.app_handle(), &mut inbox);
    Ok(())
}

#[tauri::command]
pub(super) fn notification_painted(
    window: WebviewWindow,
    state: State<'_, Notifications>,
    revision: u32,
) -> CommandResult<()> {
    check_window(&window)?;
    let app = window.app_handle();
    refresh(app);
    let mut inbox = state.0.lock().unwrap();
    if inbox.revision != revision || inbox.cards.is_empty() {
        return Ok(());
    }
    let Some(main) = app.get_webview_window("main") else {
        return Ok(());
    };
    if !windows::present_notifications(&main, &window, inbox.cards.len()) {
        note(Level::Warn, Event::DesktopNotificationPopupFailed);
        return Ok(());
    }
    let desktop = app.state::<Desktop>();
    let user = desktop
        .manager()
        .ok()
        .and_then(|manager| manager.snapshot().user);
    let mut beep = false;
    for item in &mut inbox.cards {
        if item.presented {
            continue;
        }
        item.presented = true;
        let sound = user
            .as_ref()
            .and_then(|user| {
                desktop
                    .preferences
                    .toast_sound(user.user_id, item.notice.room_id, item.notice.kind)
            })
            .unwrap_or(false);
        beep |= sound;
        note(
            Level::Info,
            if sound {
                Event::DesktopNotificationShown
            } else {
                Event::SilentDesktopNotificationShown
            },
        );
    }
    if beep {
        windows::notification_sound();
    }
    Ok(())
}

#[tauri::command]
pub(super) fn notification_activate(
    window: WebviewWindow,
    state: State<'_, Notifications>,
    id: Uuid,
) -> CommandResult<()> {
    check_window(&window)?;
    let app = window.app_handle();
    refresh(app);
    let notice = state
        .0
        .lock()
        .unwrap()
        .cards
        .iter()
        .find(|item| item.card.id == id)
        .map(|item| item.notice.clone());
    let Some(notice) = notice else { return Ok(()) };
    let desktop = app.state::<Desktop>();
    if !desktop.manager()?.accepts_notice(&notice) {
        return Ok(());
    }
    view_room(app, notice.room_id);
    clear_taskbar(app);
    let mut updates = desktop.updates.0.lock().unwrap();
    let cleared = notice.kind == NoticeKind::Reaction
        && updates.reaction_rooms.remove(&notice.room_id).is_some();
    updates.open_message = Some(notice);
    drop(updates);
    if cleared {
        refresh_tray_badge(app);
    }
    restore_window(app);
    Ok(())
}

#[tauri::command]
pub(super) fn notification_dismiss(
    window: WebviewWindow,
    state: State<'_, Notifications>,
    id: Uuid,
) -> CommandResult<()> {
    check_window(&window)?;
    let app = window.app_handle();
    let mut inbox = state.0.lock().unwrap();
    if let Some(index) = inbox.cards.iter().position(|item| item.card.id == id) {
        let item = inbox.cards.remove(index).unwrap();
        let room_id = item.notice.room_id;
        if inbox
            .attention
            .get(&room_id)
            .is_some_and(|attention| item.notice.message_seq == Some(attention.through))
        {
            inbox.attention.remove(&room_id);
        }
        publish(app, &mut inbox);
    }
    drop(inbox);
    update_taskbar(app);
    Ok(())
}
