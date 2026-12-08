use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::{Mutex, Notify};

const CHECK_INTERVAL: Duration = Duration::from_secs(300);
const MIN_CHECK_GAP: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct PendingUpdate {
    update: Mutex<Option<Update>>,
    focus: Notify,
}

pub(super) fn start(app: &AppHandle) {
    let configured = app.config().plugins.0.get("updater")
        .and_then(|plugin| plugin.get("endpoints"))
        .and_then(|endpoints| endpoints.as_array())
        .is_some_and(|endpoints| !endpoints.is_empty());
    if !configured {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let pending = app.state::<PendingUpdate>();
        let mut timer = tokio::time::interval(CHECK_INTERVAL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last = None::<Instant>;
        loop {
            tokio::select! {
                _ = timer.tick() => {},
                _ = pending.focus.notified() => {},
            }
            if last.is_some_and(|previous| previous.elapsed() < MIN_CHECK_GAP) {
                continue;
            }
            let Ok(mut candidate) = pending.update.try_lock() else { continue };
            last = Some(Instant::now());
            let Ok(updater) = app.updater_builder().timeout(Duration::from_secs(8)).build() else { continue };
            let Ok(found) = updater.check().await else { continue };
            let version = found.as_ref().map(|update| update.version.clone());
            *candidate = found;
            let desktop = app.state::<super::Desktop>();
            let mut updates = desktop.updates.0.lock().unwrap();
            if updates.client_version != version {
                updates.client_version = version;
                updates.publish_client_update();
            }
        }
    });
}

pub(super) fn check_on_focus(app: &AppHandle) {
    app.state::<PendingUpdate>().focus.notify_one();
}

#[tauri::command]
pub(super) async fn install_client_update(
    app: AppHandle,
    window: WebviewWindow,
    pending: State<'_, PendingUpdate>,
    version: String,
) -> Result<(), &'static str> {
    if window.label() != "main" {
        return Err("update_unavailable");
    }
    let pending = pending.update.try_lock().map_err(|_| "update_busy")?;
    let mut update = pending
        .as_ref()
        .filter(|update| update.version == version)
        .cloned()
        .ok_or("update_changed")?;
    update.timeout = Some(Duration::from_secs(180));
    // Keep the active session until a valid, signed installer has been downloaded.
    let bytes = update
        .download(|_, _| {}, || {})
        .await
        .map_err(|_| "update_download_failed")?;
    if let Ok(manager) = app.state::<super::Desktop>().manager() {
        let _ = manager.logout().await;
    }
    tauri::async_runtime::spawn_blocking(move || {
        super::diagnostics::flush_before_update();
        update.install(bytes)
    })
    .await
    .map_err(|_| "update_install_failed")?
    .map_err(|_| "update_install_failed")
}
