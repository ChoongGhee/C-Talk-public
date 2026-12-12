mod pending;
mod projection;
mod threads;
pub use pending::{Delivery, Pending};
#[cfg(test)]
mod tests;

use crate::diagnostics::{self as diag, Event, Failure, Fields, Level, Module};
use crate::{RoomPreview, RoomPreviewMessage};
use ctalk_protocol::{
    DirectorySnapshot, MemberView, MessageKind, MessagePage, MessageView, ReadState, RoomCursor,
    RoomEvent, RoomSnapshot, Rooms, Seq,
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::{
    fmt,
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{timeout_at, Instant},
};
use uuid::Uuid;

const QUEUE_CAPACITY: usize = 4096;
const MAX_BATCH: usize = 100;
const BATCH_WINDOW: Duration = Duration::from_millis(20);
const SCHEMA_VERSION: i64 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    Io,
    Database,
    Busy,
    Invalid,
    Stale,
    Closed,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "local cache: {self:?}")
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                Self::Busy
            }
            _ => Self::Database,
        }
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}

pub(crate) type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub changed: bool,
    pub gap: bool,
    pub notices: Vec<NoticeDraft>,
}

#[derive(Debug)]
pub(crate) struct NoticeDraft {
    pub message_id: Option<Uuid>,
    pub message_seq: Option<Seq>,
    pub kind: crate::NoticeKind,
    pub sender: String,
    pub excerpt: String,
}

pub(crate) enum Change {
    Inventory(Rooms),
    Directory {
        etag: String,
        snapshot: DirectorySnapshot,
    },
    Snapshot(Box<RoomSnapshot>, bool),
    Events {
        room_id: Uuid,
        membership_id: Uuid,
        events: Vec<RoomEvent>,
        read_state: Option<(ReadState, u64)>,
        live: bool,
    },
    Page(Box<MessagePage>),
    ThreadPage(Box<ctalk_protocol::ThreadPage>),
    Stage(Box<Pending>),
    Receipt(Box<ctalk_protocol::CommandReceipt>),
    MemberRead {
        room_id: Uuid,
        membership_id: Uuid,
        reader: ctalk_protocol::MemberReadCursor,
    },
    MarkUnknown,
    Stop,
}

impl Change {
    fn weight(&self) -> usize {
        match self {
            Self::Events { events, .. } => events.len().max(1),
            _ => 1,
        }
    }

    fn immediate(&self) -> bool {
        matches!(
            self,
            Self::Inventory(_)
                | Self::Directory { .. }
                | Self::Snapshot(..)
                | Self::Page(_)
                | Self::ThreadPage(_)
                | Self::Stage(_)
                | Self::Stop
        )
    }
}

struct Job {
    epoch: Option<Seq>,
    change: Change,
    done: oneshot::Sender<Result<Applied>>,
}

#[derive(Clone)]
pub(crate) struct Cache {
    pub directory_refresh: Arc<tokio::sync::Mutex<()>>,
    path: Arc<PathBuf>,
    jobs: mpsc::Sender<Job>,
    latest_epoch: Arc<AtomicI64>,
}

impl Cache {
    pub async fn open(path: PathBuf, scope: String, user: Uuid, limit: usize) -> Result<Self> {
        let (jobs, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let (opened, ready) = oneshot::channel();
        let latest_epoch = Arc::new(AtomicI64::new(0));
        let epoch = latest_epoch.clone();
        let operation_id = diag::operation_id();
        diag::note(Level::Info, Module::Db, Event::DatabaseOpening);
        std::thread::Builder::new()
            .name("ctalk-sqlite-writer".into())
            .spawn(move || {
                let start = std::time::Instant::now();
                let result = prepare_path(path).and_then(|path| {
                    initialize(&path, &scope, user, operation_id)
                        .map(|(db, lock, persisted_epoch)| (path, db, lock, persisted_epoch))
                });
                match result {
                    Ok((path, db, lock, persisted_epoch)) => {
                        epoch.store(persisted_epoch.0, Ordering::Release);
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .enable_time()
                            .build();
                        let Ok(runtime) = runtime else {
                            let _ = opened.send(Err(StoreError::Io));
                            return;
                        };
                        diag::emit(
                            Level::Info,
                            Module::Db,
                            Event::DatabaseOpened,
                            Fields {
                                operation_id,
                                duration_ms: diag::elapsed(start),
                                ..Fields::default()
                            },
                        );
                        if opened.send(Ok(path)).is_ok() {
                            runtime.block_on(write_loop(db, lock, receiver, epoch, limit));
                        }
                    }
                    Err(error) => {
                        diag::emit(
                            Level::Error,
                            Module::Db,
                            Event::DatabaseFailed,
                            Fields {
                                operation_id,
                                duration_ms: diag::elapsed(start),
                                failure: Some(if error == StoreError::Busy {
                                    Failure::Busy
                                } else {
                                    Failure::Storage
                                }),
                                ..Fields::default()
                            },
                        );
                        let _ = opened.send(Err(error));
                    }
                }
            })
            .map_err(|_| StoreError::Io)?;
        let path = ready.await.map_err(|_| StoreError::Closed)??;
        Ok(Self {
            directory_refresh: Arc::default(),
            path: Arc::new(path),
            jobs,
            latest_epoch,
        })
    }

    pub fn observe_epoch(&self, epoch: Seq) {
        self.latest_epoch.fetch_max(epoch.0, Ordering::AcqRel);
    }

    pub fn epoch(&self) -> Seq {
        Seq(self.latest_epoch.load(Ordering::Acquire))
    }

    pub fn same_writer(&self, other: &Self) -> bool {
        self.jobs.same_channel(&other.jobs)
    }

    pub async fn write(&self, epoch: Seq, change: Change) -> Result<Applied> {
        self.submit(Some(epoch), change).await
    }

    pub async fn write_directory(
        &self,
        etag: String,
        snapshot: DirectorySnapshot,
    ) -> Result<Applied> {
        // This account's directory is independent of the room membership epoch.
        self.submit(None, Change::Directory { etag, snapshot })
            .await
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.submit(None, Change::Stop).await.map(|_| ())
    }

    fn reader(path: &Path) -> Result<Connection> {
        let db = open_database(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(3))?;
        Ok(db)
    }

    pub async fn directory(&self) -> Result<Option<(String, DirectorySnapshot)>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            use rusqlite::OptionalExtension;
            let db = Self::reader(&path)?;
            let row: Option<(String, String)> = db
                .query_row(
                    "SELECT etag,snapshot FROM directory_cache WHERE singleton=1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            row.map(|(etag, raw)| Ok((etag, serde_json::from_str(&raw)?)))
                .transpose()
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn rooms(&self) -> Result<Rooms> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = Self::reader(&path)?;
            let tx = db.transaction()?;
            let epoch = projection::epoch(&tx)?;
            let mut stmt = tx.prepare("SELECT summary FROM rooms ORDER BY room_id")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let rooms = rows
                .map(|row| Ok(serde_json::from_str(&row?)?))
                .collect::<Result<_>>()?;
            Ok(Rooms {
                membership_version: epoch,
                rooms,
            })
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn cursors(&self) -> Result<Vec<RoomCursor>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let db = Self::reader(&path)?;
            let mut stmt = db.prepare(
                "SELECT r.room_id,r.membership_id,s.last_event_seq FROM rooms r
                 JOIN room_sync_state s USING(room_id) ORDER BY r.room_id",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            rows.map(|row| {
                let (room, membership, seq) = row?;
                Ok(RoomCursor {
                    room_id: room.parse().map_err(|_| StoreError::Invalid)?,
                    membership_id: membership.parse().map_err(|_| StoreError::Invalid)?,
                    after_event_seq: Seq(seq),
                    limit: None,
                })
            })
            .collect()
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn room_previews(&self, user_id: Uuid, epoch: Seq) -> Result<Vec<RoomPreview>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = Self::reader(&path)?;
            let tx = db.transaction()?;
            if projection::epoch(&tx)? != epoch {
                return Err(StoreError::Stale);
            }
            let mut stmt = tx.prepare(
                "SELECT r.room_id, peer.view, latest.view FROM rooms r
                 LEFT JOIN room_members peer ON peer.rowid=(
                     SELECT rowid FROM room_members WHERE room_id=r.room_id AND user_id<>?1
                         AND json_extract(r.summary,'$.kind')='direct' ORDER BY user_id LIMIT 1
                 )
                 LEFT JOIN messages latest ON latest.rowid=(
                     SELECT rowid FROM messages WHERE room_id=r.room_id
                     ORDER BY json_extract(view,'$.createdAt') DESC,message_seq DESC LIMIT 1
                 )
                 ORDER BY r.room_id",
            )?;
            let rows = stmt.query_map([user_id.to_string()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?;
            rows.map(|row| {
                let (room, peer, latest) = row?;
                let peer: Option<MemberView> =
                    peer.map(|peer| serde_json::from_str(&peer)).transpose()?;
                let latest: Option<MessageView> =
                    latest.map(|latest| serde_json::from_str(&latest)).transpose()?;
                Ok(RoomPreview {
                    room_id: room.parse().map_err(|_| StoreError::Invalid)?,
                    peer_user_id: peer.as_ref().map(|member| member.user_id),
                    peer_name: peer.map(|member| member.display_name),
                    latest_message: latest.map(|message| {
                        let text = match message.kind {
                            MessageKind::Text => message.text,
                            MessageKind::Poll => message.poll.map(|poll| poll.title),
                            MessageKind::Deleted => None,
                        };
                        RoomPreviewMessage {
                            created_at: message.created_at,
                            edited_at: message.edited_at,
                            kind: message.kind,
                            text: text.map(|text| text.chars().take(160).collect()),
                        }
                    }),
                })
            })
            .collect()
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn messages(
        &self,
        room_id: Uuid,
        before: Option<Seq>,
        limit: usize,
    ) -> Result<Vec<MessageView>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let db = Self::reader(&path)?;
            let ordered: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM rooms WHERE room_id=?1 AND json_extract(summary,'$.importCount')>0)",
                [room_id.to_string()], |r|r.get(0))?;
            let mut stmt = db.prepare(if ordered {
                "SELECT view FROM messages WHERE room_id=?1 AND (?2 IS NULL OR
                   (json_extract(view,'$.createdAt'), message_seq) <
                   (SELECT json_extract(view,'$.createdAt'),message_seq FROM messages WHERE room_id=?1 AND message_seq=?2))
                 ORDER BY json_extract(view,'$.createdAt') DESC,message_seq DESC LIMIT ?3"
            } else {
                "SELECT view FROM messages WHERE room_id=?1 AND (?2 IS NULL OR message_seq<?2)
                 ORDER BY message_seq DESC LIMIT ?3"
            })?;
            let rows = stmt.query_map(
                (
                    room_id.to_string(),
                    before.map(|seq| seq.0),
                    limit.clamp(1, 100) as i64,
                ),
                |r| r.get::<_, String>(0),
            )?;
            let mut messages = rows
                .map(|row| Ok(serde_json::from_str(&row?)?))
                .collect::<Result<Vec<_>>>()?;
            messages.reverse();
            Ok(messages)
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn pending(&self, room: Option<Uuid>, unresolved: bool) -> Result<Vec<Pending>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let db = Self::reader(&path)?;
            let mut stmt = db.prepare(
                "SELECT payload,state,receipt FROM pending_messages
                WHERE ((?1 IS NULL AND room_id IS NULL) OR room_id=?1 OR ?2)
                AND (NOT ?2 OR state IN ('pending','unknown','sent')) ORDER BY rowid",
            )?;
            let rows = stmt.query_map((room.map(|id| id.to_string()), unresolved), |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            rows.map(|row| {
                let (payload, state, receipt) = row?;
                pending::decode(payload, state, receipt)
            })
            .collect()
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn members(&self, room: Uuid) -> Result<Vec<ctalk_protocol::MemberView>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let db = Self::reader(&path)?;
            let mut stmt =
                db.prepare("SELECT view FROM room_members WHERE room_id=?1 ORDER BY user_id")?;
            let rows = stmt.query_map([room.to_string()], |r| r.get::<_, String>(0))?;
            rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    pub async fn message(&self, room: Uuid, id: Uuid) -> Result<Option<MessageView>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            use rusqlite::OptionalExtension;
            let db = Self::reader(&path)?;
            let raw: Option<String> = db
                .query_row(
                    "SELECT view FROM messages WHERE room_id=?1 AND message_id=?2",
                    (room.to_string(), id.to_string()),
                    |row| row.get(0),
                )
                .optional()?;
            Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
        })
        .await
        .map_err(|_| StoreError::Closed)?
    }

    async fn submit(&self, epoch: Option<Seq>, change: Change) -> Result<Applied> {
        let (done, result) = oneshot::channel();
        self.jobs
            .send(Job {
                epoch,
                change,
                done,
            })
            .await
            .map_err(|_| StoreError::Closed)?;
        result.await.map_err(|_| StoreError::Closed)?
    }
}

fn prepare_path(path: PathBuf) -> Result<PathBuf> {
    let parent = path.parent().ok_or(StoreError::Io)?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(parent).map_err(|_| StoreError::Io)?;
    #[cfg(windows)]
    {
        // Canonicalizing the parent supplies an extended-length path even before the database exists.
        let parent = parent.canonicalize().map_err(|_| StoreError::Io)?;
        let file = path.file_name().ok_or(StoreError::Io)?;
        Ok(parent.join(file))
    }
    #[cfg(not(windows))]
    Ok(path)
}

fn open_database(path: &Path, flags: OpenFlags) -> rusqlite::Result<Connection> {
    #[cfg(windows)]
    return Connection::open_with_flags_and_vfs(path, flags, "win32-longpath");
    #[cfg(not(windows))]
    Connection::open_with_flags(path, flags)
}

fn initialize(
    path: &Path,
    scope: &str,
    user: Uuid,
    operation_id: Option<Uuid>,
) -> Result<(Connection, fs::File, Seq)> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(|_| StoreError::Io)?;
    lock.try_lock().map_err(|_| StoreError::Io)?;
    let mut db = open_database(path, OpenFlags::default())?;
    db.busy_timeout(Duration::from_secs(3))?;
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(StoreError::Invalid);
    }
    let identity = format!("{scope}:{user}");
    if version != 0 {
        let stored: String = db
            .query_row(
                "SELECT value FROM local_settings WHERE key='account'",
                [],
                |r| r.get(0),
            )
            .map_err(|_| StoreError::Invalid)?;
        if stored != identity {
            return Err(StoreError::Invalid);
        }
    }
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if version == 0 {
        tx.execute_batch(include_str!("schema.sql"))?;
        tx.execute(
            "INSERT INTO local_settings VALUES('account',?1)",
            [identity],
        )?;
    }
    if version < 2 {
        tx.execute_batch("ALTER TABLE pending_messages ADD COLUMN receipt TEXT;")?;
    }
    if version < 3 {
        tx.execute_batch(include_str!("directory.sql"))?;
    }
    if version < 4 {
        tx.execute_batch(include_str!("threads.sql"))?;
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS messages_by_time
        ON messages(room_id, json_extract(view,'$.createdAt'), message_seq)")?;
    if version < SCHEMA_VERSION {
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    let epoch = projection::epoch(&tx)?;
    tx.commit()?;
    if version < SCHEMA_VERSION {
        diag::emit(
            Level::Info,
            Module::Db,
            Event::DatabaseMigrated,
            Fields {
                operation_id,
                sequence: Some(SCHEMA_VERSION),
                ..Fields::default()
            },
        );
    }
    Ok((db, lock, epoch))
}

async fn write_loop(
    mut db: Connection,
    lock: fs::File,
    mut rx: mpsc::Receiver<Job>,
    epoch: Arc<AtomicI64>,
    limit: usize,
) {
    let mut deferred = None;
    while let Some(first) = match deferred.take() {
        Some(job) => Some(job),
        None => rx.recv().await,
    } {
        if matches!(first.change, Change::Stop) {
            drop(db);
            drop(lock);
            let _ = first.done.send(Ok(Applied::default()));
            return;
        }
        let deadline = Instant::now() + BATCH_WINDOW;
        let mut count = first.change.weight();
        let immediate = first.change.immediate();
        let mut batch = vec![first];
        while !immediate && count < MAX_BATCH {
            let Ok(Some(job)) = timeout_at(deadline, rx.recv()).await else {
                break;
            };
            if job.change.immediate() || count + job.change.weight() > MAX_BATCH {
                deferred = Some(job);
                break;
            }
            count += job.change.weight();
            batch.push(job);
        }
        let current_epoch = Seq(epoch.load(Ordering::Acquire));
        let mut accepted = Vec::with_capacity(batch.len());
        for job in batch {
            if job
                .epoch
                .is_some_and(|job_epoch| job_epoch != current_epoch)
            {
                let _ = job.done.send(Err(StoreError::Stale));
            } else {
                accepted.push(job);
            }
        }
        if accepted.is_empty() {
            continue;
        }
        let start = std::time::Instant::now();
        let fields = Fields {
            count: Some(accepted.len() as u64),
            ..Fields::default()
        };
        diag::emit(Level::Trace, Module::Db, Event::TransactionStarted, fields);
        let result = (|| -> Result<Vec<Applied>> {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut dirty = std::collections::BTreeSet::new();
            let outputs = accepted
                .iter()
                .map(|job| projection::apply(&tx, current_epoch, &job.change, &mut dirty))
                .collect::<Result<Vec<_>>>()?;
            for room in dirty {
                projection::trim_and_ranges(&tx, room, limit)?;
            }
            if accepted[0].epoch.is_some() && epoch.load(Ordering::Acquire) != current_epoch.0 {
                return Err(StoreError::Stale);
            }
            tx.commit()?;
            Ok(outputs)
        })();
        diag::emit(
            if result.is_ok() {
                Level::Debug
            } else {
                Level::Warn
            },
            Module::Db,
            if result.is_ok() {
                Event::TransactionCommitted
            } else {
                Event::TransactionFailed
            },
            Fields {
                duration_ms: diag::elapsed(start),
                failure: result.as_ref().err().map(|error| {
                    if *error == StoreError::Busy {
                        Failure::Busy
                    } else {
                        Failure::Storage
                    }
                }),
                ..fields
            },
        );
        match result {
            Ok(outputs) => {
                for (job, applied) in accepted.into_iter().zip(outputs) {
                    let _ = job.done.send(Ok(applied));
                }
            }
            Err(error) => {
                for job in accepted {
                    let _ = job.done.send(Err(error));
                }
            }
        }
    }
}
