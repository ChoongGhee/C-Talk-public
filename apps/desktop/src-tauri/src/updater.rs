use std::time::Duration;
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

#[derive(Default)]
pub(super) struct PendingUpdate(Mutex<Option<Update>>);

#[tauri::command]
pub(super) async fn check_client_update(
    app: AppHandle,
    window: WebviewWindow,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<String>, &'static str> {
    if window.label() != "main" || !app.config().plugins.0.contains_key("updater") {
        return Ok(None);
    }
    let mut pending = pending.0.try_lock().map_err(|_| "update_busy")?;
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| "update_unavailable")?;
    *pending = updater.check().await.map_err(|_| "update_check_failed")?;
    Ok(pending.as_ref().map(|update| update.version.clone()))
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
    let pending = pending.0.try_lock().map_err(|_| "update_busy")?;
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
