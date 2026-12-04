use ctalk_client::diagnostics::{
    self as diag, Command, Event, Failure, Fields, Level, Module, State as Status,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    future::Future,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed},
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use uuid::Uuid;

mod storage;
use storage::{Disk, Run};

const BUFFER_LIMIT: usize = 5000;
const QUEUE_LIMIT: usize = 2048;
const BATCH_LIMIT: usize = 128;
const BATCH_WINDOW: Duration = Duration::from_millis(50);
const FLUSH_LIMIT: Duration = Duration::from_secs(2);
static LOG: OnceLock<Logger> = OnceLock::new();

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Rust,
    React,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entry {
    timestamp: u64,
    sequence: u64,
    level: Level,
    source: Source,
    module: Module,
    event: Event,
    fields: Fields,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    run_id: Uuid,
    app_version: String,
    level: Detail,
    dropped: u64,
    storage_error: bool,
    entries: Vec<Entry>,
}

struct Logger {
    run: Run,
    app_version: String,
    directory: Option<PathBuf>,
    level: AtomicU8,
    dropped: AtomicU64,
    storage_error: AtomicBool,
    queue: SyncSender<Work>,
    recent: Mutex<VecDeque<Entry>>,
}

enum Work {
    Entry(Entry),
    Flush {
        finished: SyncSender<()>,
        stop: bool,
    },
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn start(app: &AppHandle) {
    if LOG.get().is_some() {
        return;
    }
    let (queue, receiver) = mpsc::sync_channel(QUEUE_LIMIT);
    let version = &app.package_info().version;
    let logger = Logger {
        run: Run {
            run_id: Uuid::new_v4(),
            started_at: timestamp(),
            app_version: [version.major, version.minor, version.patch],
        },
        app_version: version.to_string(),
        directory: app
            .path()
            .app_log_dir()
            .ok()
            .map(|path| path.join("diagnostics")),
        level: AtomicU8::new(Level::Info as u8),
        dropped: AtomicU64::new(0),
        storage_error: AtomicBool::new(false),
        queue,
        recent: Mutex::new(VecDeque::with_capacity(BUFFER_LIMIT)),
    };
    let _ = LOG.set(logger);
    if std::thread::Builder::new()
        .name("ctalk-diagnostics".into())
        .spawn(move || consume(LOG.get().unwrap(), receiver))
        .is_err()
    {
        LOG.get().unwrap().storage_error.store(true, Relaxed);
    }
    diag::install(|level, module, event, fields| {
        record(Source::Rust, level, module, event, fields, timestamp())
    });
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        diag::note(Level::Error, Module::App, Event::Panic);
        previous(info);
    }));
    diag::note(Level::Info, Module::App, Event::AppStarted);
}

fn consume(logger: &Logger, receiver: Receiver<Work>) {
    let mut disk = logger
        .directory
        .clone()
        .and_then(|path| Disk::open(path, logger.run).ok());
    logger.storage_error.store(disk.is_none(), Relaxed);
    let mut sequence = 0;
    let mut reported_drops = 0;
    let mut batch = Vec::with_capacity(BATCH_LIMIT + 1);
    while let Ok(first) = receiver.recv() {
        let deadline = Instant::now() + BATCH_WINDOW;
        let mut work = Some(first);
        let mut barrier = None;
        while let Some(item) = work.take() {
            match item {
                Work::Entry(entry) => batch.push(entry),
                Work::Flush { finished, stop } => {
                    barrier = Some((finished, stop));
                    break;
                }
            }
            if batch.len() == BATCH_LIMIT || Instant::now() >= deadline {
                break;
            }
            work = receiver
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .ok();
        }
        let dropped = logger.dropped.load(Relaxed);
        if dropped > reported_drops {
            batch.push(Entry {
                timestamp: timestamp(),
                sequence: 0,
                level: Level::Warn,
                source: Source::Rust,
                module: Module::Log,
                event: Event::DroppedLogs,
                fields: Fields {
                    count: Some(dropped - reported_drops),
                    ..Fields::default()
                },
                local: None,
            });
            reported_drops = dropped;
        }
        {
            let mut recent = logger.recent.lock().unwrap();
            for entry in &mut batch {
                sequence += 1;
                entry.sequence = sequence;
                if recent.len() == BUFFER_LIMIT {
                    recent.pop_front();
                }
                recent.push_back(entry.clone());
            }
        }
        if let Some(disk) = &mut disk {
            if disk.write(&batch).is_err() || barrier.is_some() && disk.flush().is_err() {
                logger.storage_error.store(true, Relaxed);
            }
        }
        batch.clear();
        if let Some((finished, stop)) = barrier {
            let _ = finished.send(());
            if stop {
                return;
            }
        }
    }
}

fn flush(logger: &Logger, stop: bool) -> bool {
    let (finished, wait) = mpsc::sync_channel(1);
    let deadline = Instant::now() + FLUSH_LIMIT;
    let mut work = Work::Flush { finished, stop };
    loop {
        match logger.queue.try_send(work) {
            Ok(()) => {
                return wait
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .is_ok()
            }
            Err(TrySendError::Full(next)) if Instant::now() < deadline => work = next,
            Err(_) => return false,
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(windows)]
pub(super) fn flush_before_update() {
    if let Some(logger) = LOG.get() {
        flush(logger, false);
    }
}

pub(super) fn shutdown() {
    if let Some(logger) = LOG.get() {
        diag::note(Level::Info, Module::App, Event::AppExiting);
        let _ = flush(logger, true);
    }
}

fn record(
    source: Source,
    level: Level,
    module: Module,
    event: Event,
    fields: Fields,
    timestamp: u64,
) {
    record_entry(source, level, module, event, fields, timestamp, None);
}

pub(super) fn configuration(level: Level, event: Event, fields: Fields, local: Option<String>) {
    let local = local.map(|detail| {
        detail
            .chars()
            .filter(|c| !c.is_control())
            .take(512)
            .collect()
    });
    record_entry(
        Source::Rust,
        level,
        Module::App,
        event,
        fields,
        timestamp(),
        local,
    );
}

fn record_entry(
    source: Source,
    level: Level,
    module: Module,
    event: Event,
    fields: Fields,
    timestamp: u64,
    local: Option<String>,
) {
    if let Some(logger) = LOG.get() {
        if (level as u8) < logger.level.load(Relaxed) {
            return;
        }
        let entry = Entry {
            timestamp,
            sequence: 0,
            level,
            source,
            module,
            event,
            fields,
            local,
        };
        if logger.queue.try_send(Work::Entry(entry)).is_err() {
            logger.dropped.fetch_add(1, Relaxed);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct FrontendEvent {
    event: Event,
    timestamp: Option<u64>,
    operation_id: Option<Uuid>,
    command: Option<Command>,
    duration_ms: Option<u64>,
    from: Option<Status>,
    to: Option<Status>,
}

#[tauri::command]
pub(super) fn diagnostic_record(entries: Vec<FrontendEvent>, dropped: Option<u64>) {
    if let Some(logger) = LOG.get() {
        logger
            .dropped
            .fetch_add(dropped.unwrap_or_default().min(256), Relaxed);
    }
    for entry in entries.into_iter().take(48) {
        let (level, module) = match entry.event {
            Event::IpcInvoked | Event::IpcCompleted => (
                if entry.to == Some(Status::Failed) {
                    Level::Warn
                } else {
                    Level::Info
                },
                Module::Ipc,
            ),
            Event::AuthStateChanged => (Level::Info, Module::Auth),
            Event::RenderFailed | Event::ScriptError | Event::PromiseRejected => {
                (Level::Error, Module::Ui)
            }
            Event::ReactReady
            | Event::LoginClicked
            | Event::LogoutClicked
            | Event::CheckServerClicked
            | Event::RoomSelected
            | Event::MessageSend
            | Event::ReactionSelected
            | Event::ReplySelected
            | Event::AttachmentPicker
            | Event::MenuSelected
            | Event::DialogOpened
            | Event::DialogClosed
            | Event::LoginMounted
            | Event::MainRequested
            | Event::MainMounted
            | Event::RoomMounted
            | Event::ViewUnmounted => (Level::Info, Module::Ui),
            _ => continue,
        };
        let now = timestamp();
        let received = entry
            .timestamp
            .filter(|time| time.abs_diff(now) < 10 * 60 * 1000)
            .unwrap_or(now);
        record(
            Source::React,
            level,
            module,
            entry.event,
            Fields {
                operation_id: entry.operation_id,
                command: entry.command,
                duration_ms: entry.duration_ms,
                from: entry.from,
                to: entry.to,
                ..Fields::default()
            },
            received,
        );
    }
}

#[tauri::command]
pub(super) fn diagnostic_snapshot(after: Option<u64>, limit: Option<usize>) -> Option<Snapshot> {
    let logger = LOG.get()?;
    let recent = logger.recent.lock().unwrap();
    let limit = limit.unwrap_or(512).clamp(1, BUFFER_LIMIT);
    let start = recent.partition_point(|entry| entry.sequence <= after.unwrap_or_default());
    let start = if after.is_none() {
        recent.len().saturating_sub(limit)
    } else {
        start
    };
    Some(Snapshot {
        run_id: logger.run.run_id,
        app_version: logger.app_version.clone(),
        level: match logger.level.load(Relaxed) {
            value if value == Level::Debug as u8 => Detail::Debug,
            value if value == Level::Trace as u8 => Detail::Trace,
            _ => Detail::Info,
        },
        dropped: logger.dropped.load(Relaxed),
        storage_error: logger.storage_error.load(Relaxed),
        entries: recent.iter().skip(start).take(limit).cloned().collect(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct History {
    directory: Option<String>,
    runs: Vec<Run>,
}

#[tauri::command]
pub(super) async fn diagnostic_runs() -> Result<History, &'static str> {
    let logger = LOG.get().ok_or("진단 로그를 사용할 수 없습니다.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let directory = logger.directory.as_ref();
        let runs = match directory.filter(|path| path.is_dir()) {
            Some(path) => storage::runs(path, logger.run.run_id)
                .map_err(|_| "이전 실행 로그를 읽을 수 없습니다.")?,
            None => Vec::new(),
        };
        Ok(History {
            directory: directory.map(|path| path.display().to_string()),
            runs,
        })
    })
    .await
    .map_err(|_| "진단 로그를 읽을 수 없습니다.")?
}

#[tauri::command]
pub(super) async fn diagnostic_history(run_id: Uuid) -> Result<Vec<Entry>, &'static str> {
    let directory = LOG
        .get()
        .and_then(|logger| logger.directory.as_deref())
        .ok_or("진단 로그 폴더를 열 수 없습니다.")?;
    tauri::async_runtime::spawn_blocking(move || storage::history(directory, run_id))
        .await
        .map_err(|_| "진단 로그를 읽을 수 없습니다.")?
        .map_err(|_| "이전 실행 로그를 읽을 수 없습니다.")
}

#[tauri::command]
pub(super) async fn diagnostic_export(
    app: AppHandle,
    run_id: Option<Uuid>,
    all: bool,
    options: Option<storage::ExportOptions>,
) -> Result<String, &'static str> {
    let logger = LOG.get().ok_or("진단 로그를 사용할 수 없습니다.")?;
    let downloads = app
        .path()
        .download_dir()
        .map_err(|_| "다운로드 폴더를 찾을 수 없습니다.")?;
    tauri::async_runtime::spawn_blocking(move || {
        let finished = flush(logger, false);
        let recent: Vec<_> = logger.recent.lock().unwrap().iter().cloned().collect();
        let run_id = if all {
            None
        } else {
            Some(run_id.unwrap_or(logger.run.run_id))
        };
        storage::export(
            logger.directory.as_deref(),
            &downloads,
            run_id,
            logger.run,
            &recent,
            logger.dropped.load(Relaxed),
            logger.storage_error.load(Relaxed) || !finished,
            options.unwrap_or_default(),
        )
        .map(|path| path.display().to_string())
        .map_err(|_| "진단 로그 파일을 내보낼 수 없습니다.")
    })
    .await
    .map_err(|_| "진단 로그 파일을 내보낼 수 없습니다.")?
}

pub(super) fn show(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("diagnostics") {
        window.show()?;
        window.unminimize()?;
        return window.set_focus();
    }
    WebviewWindowBuilder::new(
        app,
        "diagnostics",
        WebviewUrl::App("diagnostics.html".into()),
    )
    .title("C:Talk · 진단")
    .inner_size(1000.0, 660.0)
    .min_inner_size(680.0, 420.0)
    .build()?;
    Ok(())
}

#[tauri::command]
pub(super) async fn open_diagnostics(app: AppHandle) -> Result<(), &'static str> {
    show(&app).map_err(|_| "진단 창을 열 수 없습니다.")
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub(super) enum Detail {
    Info,
    Debug,
    Trace,
}

#[tauri::command]
pub(super) fn diagnostic_level(level: Detail) {
    if let Some(logger) = LOG.get() {
        let level = match level {
            Detail::Info => Level::Info,
            Detail::Debug => Level::Debug,
            Detail::Trace => Level::Trace,
        };
        logger.level.store(level as u8, Relaxed);
    }
}

pub(super) async fn ipc<T>(
    command: Command,
    operation: Option<Uuid>,
    action: impl Future<Output = super::CommandResult<T>>,
) -> super::CommandResult<T> {
    diag::operation(operation, async {
        let start = Instant::now();
        let fields = Fields {
            command: Some(command),
            ..Fields::default()
        };
        diag::emit(Level::Info, Module::Ipc, Event::IpcReceived, fields);
        let result = action.await;
        diag::emit(
            if result.is_ok() {
                Level::Info
            } else {
                Level::Warn
            },
            Module::Ipc,
            Event::IpcReturned,
            Fields {
                to: Some(if result.is_ok() {
                    Status::Ok
                } else {
                    Status::Failed
                }),
                failure: result.as_ref().err().map(|error| match error.code {
                    "timeout" => Failure::Timeout,
                    "dns" => Failure::Dns,
                    "connect" => Failure::Connect,
                    "ca_untrusted" => Failure::CaUntrusted,
                    "tls_name" => Failure::TlsName,
                    "tls_time" => Failure::TlsTime,
                    "tls_changed" => Failure::TlsChanged,
                    "tls" => Failure::Tls,
                    "storage" => Failure::Storage,
                    "configuration" => Failure::Configuration,
                    _ => Failure::Ipc,
                }),
                error_code: result.as_ref().err().and_then(|error| match error.code {
                    "auth_failed" => Some(ctalk_protocol::ErrorCode::AuthFailed),
                    "session_active" => Some(ctalk_protocol::ErrorCode::SessionActive),
                    "password_change_required" => {
                        Some(ctalk_protocol::ErrorCode::PasswordChangeRequired)
                    }
                    "unsupported_version" => Some(ctalk_protocol::ErrorCode::UnsupportedVersion),
                    _ => None,
                }),
                duration_ms: diag::elapsed(start),
                ..fields
            },
        );
        result
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_worker_flushes_full_queue_with_drop_marker() {
        let directory = tempfile::tempdir().unwrap();
        let (queue, receiver) = mpsc::sync_channel(1);
        let logger = Logger {
            run: Run {
                run_id: Uuid::new_v4(),
                started_at: timestamp(),
                app_version: [0, 1, 6],
            },
            app_version: "0.1.6".into(),
            directory: Some(directory.path().into()),
            level: AtomicU8::new(Level::Info as u8),
            dropped: AtomicU64::new(0),
            storage_error: AtomicBool::new(false),
            queue,
            recent: Mutex::new(VecDeque::new()),
        };
        let entry = Entry {
            timestamp: timestamp(),
            sequence: 0,
            level: Level::Info,
            source: Source::Rust,
            module: Module::App,
            event: Event::AppStarted,
            fields: Fields::default(),
            local: None,
        };
        assert!(logger.queue.try_send(Work::Entry(entry.clone())).is_ok());
        assert!(matches!(
            logger.queue.try_send(Work::Entry(entry)),
            Err(TrySendError::Full(_))
        ));
        logger.dropped.fetch_add(1, Relaxed);
        std::thread::scope(|scope| {
            scope.spawn(|| consume(&logger, receiver));
            assert!(flush(&logger, true));
        });
        let entries = storage::history(directory.path(), logger.run.run_id).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].event, Event::AppStarted);
        assert_eq!(entries[1].event, Event::DroppedLogs);
        assert_eq!(entries[1].fields.count, Some(1));
        assert!(!logger.storage_error.load(Relaxed));
    }
}
