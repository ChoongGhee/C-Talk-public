use crate::{
    auth::{self, Principal},
    diagnostics::{run_id, ConnectionId},
    http::{bearer, error_body, ApiError, RequestId},
    messaging::{self, Delivery},
    rooms,
};
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
    Extension,
};
use ctalk_protocol::{
    ClientFrame, ErrorCode as Code, Seq, ServerFrame, CONNECTION_REPLACED, FRAME_LIMIT,
    READ_UPDATES_HEADER, RESYNC_REQUIRED, SESSION_ENDED, SUBPROTOCOL,
};
use std::{
    collections::HashMap,
    future::pending,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore},
    time::{interval_at, sleep_until, timeout, Instant, MissedTickBehavior},
};
use uuid::Uuid;

const QUEUE_FRAMES: usize = 256;
const QUEUE_BYTES: usize = 2 * 1024 * 1024;
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
const PING_INTERVAL: Duration = Duration::from_secs(20);
const PONG_TIMEOUT: Duration = Duration::from_secs(10);
const PRESENCE_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Close {
    Session(Code),
    Replaced,
    Resync,
    Shutdown,
    HeartbeatTimeout,
    PeerClosed,
    Transport,
}

#[derive(Clone, Copy)]
enum Access {
    Session,
    Room(Uuid, Uuid),
}

struct Outgoing {
    wire: String,
    access: Access,
    _budget: OwnedSemaphorePermit,
}

struct Connection {
    session: Uuid,
    generation: Uuid,
    queue: mpsc::Sender<Outgoing>,
    budget: Arc<Semaphore>,
    close: watch::Sender<Option<Close>>,
    read_updates: bool,
    away: bool,
}

impl Connection {
    fn close(&self, reason: Close) {
        self.close.send_if_modified(|current| {
            if current.is_none() || matches!(reason, Close::Session(_)) {
                *current = Some(reason);
                true
            } else {
                false
            }
        });
    }

    fn enqueue(&self, frame: &ServerFrame, access: Access) {
        if self.close.borrow().is_some() {
            return;
        }
        let Some(wire) = encode(frame) else {
            self.close(Close::Resync);
            return;
        };
        let Ok(budget) = self
            .budget
            .clone()
            .try_acquire_many_owned(wire.len() as u32)
        else {
            self.close(Close::Resync);
            return;
        };
        if self
            .queue
            .try_send(Outgoing {
                wire,
                access,
                _budget: budget,
            })
            .is_err()
        {
            self.close(Close::Resync);
        }
    }
}

#[derive(Default)]
struct Connections {
    closing: bool,
    users: HashMap<Uuid, Connection>,
    reconnecting: HashMap<Uuid, Reconnecting>,
}

struct Reconnecting {
    session: Uuid,
    generation: Uuid,
    away: bool,
}

impl Connections {
    // Presence uses the same signed-in employee scope as the directory.
    fn presence(&self, user: Uuid, online: bool, away: bool, echo: bool) {
        let frame = ServerFrame::PresenceChanged {
            user_id: user,
            online,
            away,
        };
        for (&peer, connection) in &self.users {
            if echo || peer != user {
                connection.enqueue(&frame, Access::Session);
            }
        }
    }
}

#[derive(Default)]
pub struct Registry {
    active: Mutex<Connections>,
    // Order DB commit, enqueue, and socket generation replacement within this server process.
    pub(crate) mutations: tokio::sync::Mutex<()>,
}

impl Registry {
    pub fn connected_sessions(&self) -> std::collections::HashSet<Uuid> {
        self.active
            .lock()
            .unwrap()
            .users
            .values()
            .filter(|conn| conn.close.borrow().is_none())
            .map(|conn| conn.session)
            .collect()
    }

    fn register(&self, user: Uuid, mut connection: Connection) -> bool {
        let mut active = self.active.lock().unwrap();
        if active.closing {
            return false;
        }
        let grace = active.reconnecting.remove(&user);
        let previous = active
            .users
            .remove(&user)
            .and_then(|previous| {
                previous.close(Close::Replaced);
                (!matches!(*previous.close.borrow(), Some(Close::Session(_))))
                    .then_some((previous.session, previous.away))
            })
            .or_else(|| grace.map(|previous| (previous.session, previous.away)));
        connection.away = previous == Some((connection.session, true));
        let away = connection.away;
        active.users.insert(user, connection);
        if previous.is_none_or(|(_, was_away)| was_away != away) {
            active.presence(user, true, away, false);
        }
        true
    }

    fn current(&self, user: Uuid, generation: Uuid) -> bool {
        self.active
            .lock()
            .unwrap()
            .users
            .get(&user)
            .is_some_and(|conn| conn.generation == generation && conn.close.borrow().is_none())
    }

    fn remove(&self, user: Uuid, generation: Uuid, grace: bool) -> bool {
        let mut active = self.active.lock().unwrap();
        if !active
            .users
            .get(&user)
            .is_some_and(|connection| connection.generation == generation)
        {
            return false;
        }
        let connection = active.users.remove(&user).unwrap();
        if active.closing {
            return false;
        }
        if grace && !matches!(*connection.close.borrow(), Some(Close::Session(_))) {
            active.reconnecting.insert(
                user,
                Reconnecting {
                    session: connection.session,
                    generation,
                    away: connection.away,
                },
            );
            return true;
        }
        active.presence(user, false, false, false);
        false
    }

    pub fn end_session(&self, session: Uuid) {
        let mut active = self.active.lock().unwrap();
        if let Some(conn) = active.users.values().find(|conn| conn.session == session) {
            conn.close(Close::Session(Code::SessionRevoked));
        } else if let Some(user) = active
            .reconnecting
            .iter()
            .find_map(|(&user, conn)| (conn.session == session).then_some(user))
        {
            active.reconnecting.remove(&user);
            active.presence(user, false, false, false);
        }
    }

    pub fn stop_all(&self) {
        let mut active = self.active.lock().unwrap();
        active.closing = true;
        for connection in active.users.values() {
            connection.close(Close::Shutdown);
        }
    }

    pub(crate) fn publish(
        &self,
        sender: Uuid,
        receipt: ctalk_protocol::CommandReceipt,
        delivery: Option<Delivery>,
    ) {
        if let Some(connection) = self.active.lock().unwrap().users.get(&sender) {
            let access = match (receipt.room_id, receipt.membership_id) {
                (Some(room), Some(membership)) => Access::Room(room, membership),
                _ => Access::Session,
            };
            connection.enqueue(&ServerFrame::Ack { receipt }, access);
        }
        if let Some(delivery) = delivery {
            self.broadcast(delivery);
        }
    }

    pub fn broadcast(&self, delivery: Delivery) {
        let active = self.active.lock().unwrap();
        for (user, version) in delivery.inventory {
            if let Some(connection) = active.users.get(&user) {
                connection.enqueue(
                    &ServerFrame::MembershipChanged {
                        membership_version: Seq(version),
                    },
                    Access::Session,
                );
            }
        }
        for (user, membership) in delivery.participants {
            if let Some(connection) = active.users.get(&user) {
                if let Some((room_id, reader)) = &delivery.read {
                    if connection.read_updates && user != reader.user_id {
                        connection.enqueue(
                            &ServerFrame::RoomReadChanged {
                                room_id: *room_id,
                                membership_id: membership,
                                reader: reader.clone(),
                            },
                            Access::Room(*room_id, membership),
                        );
                    }
                }
                for event in &delivery.events {
                    connection.enqueue(
                        &ServerFrame::RoomEvent {
                            membership_id: membership,
                            event: Box::new(event.clone()),
                        },
                        Access::Room(event.room_id, membership),
                    );
                }
            }
        }
    }

    fn set_away(&self, user: Uuid, generation: Uuid, away: bool) -> Result<(), Close> {
        let mut active = self.active.lock().unwrap();
        let connection = active
            .users
            .get_mut(&user)
            .filter(|conn| conn.generation == generation && conn.close.borrow().is_none())
            .ok_or(Close::Replaced)?;
        if connection.away != away {
            connection.away = away;
            active.presence(user, true, away, true);
        }
        Ok(())
    }

    fn presence_snapshot(&self) -> (Vec<Uuid>, Vec<Uuid>) {
        let active = self.active.lock().unwrap();
        let mut online = Vec::new();
        let mut away = Vec::new();
        for (id, is_away) in active
            .users
            .iter()
            .filter(|(_, conn)| conn.close.borrow().is_none())
            .map(|(&id, conn)| (id, conn.away))
            .chain(
                active
                    .reconnecting
                    .iter()
                    .map(|(&id, conn)| (id, conn.away)),
            )
        {
            online.push(id);
            if is_away {
                away.push(id);
            }
        }
        (online, away)
    }

    fn finish_reconnect_grace(&self, user: Uuid, generation: Uuid) {
        let mut active = self.active.lock().unwrap();
        if active
            .reconnecting
            .get(&user)
            .is_some_and(|conn| conn.generation == generation)
        {
            active.reconnecting.remove(&user);
            if !active.closing {
                active.presence(user, false, false, false);
            }
        }
    }
}

pub async fn upgrade(
    State(state): State<auth::State>,
    Extension(RequestId(request_id)): Extension<RequestId>,
    connection: Option<Extension<ConnectionId>>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let connection_id = connection.map(|Extension(id)| id.0);
    tracing::info!(event = "websocket_upgrade_received", run_id = %run_id(), %request_id, connection_id = connection_id.map(tracing::field::display), "WebSocket upgrade received");
    let digest = bearer(&headers)?;
    let read_updates = headers
        .get(READ_UPDATES_HEADER)
        .is_some_and(|value| value == "1");
    auth::authenticate(&mut *state.pool.acquire().await?, &digest).await?;
    let ws = ws.map_err(|_| ApiError(Code::InvalidRequest))?;
    if !headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim() == SUBPROTOCOL)
    {
        return Err(ApiError(Code::UnsupportedVersion));
    }
    Ok(ws
        .protocols([SUBPROTOCOL])
        .max_message_size(FRAME_LIMIT)
        .max_frame_size(FRAME_LIMIT)
        .write_buffer_size(0)
        .max_write_buffer_size(FRAME_LIMIT * 2)
        .on_upgrade(move |socket| {
            connect(
                state,
                digest,
                socket,
                request_id,
                connection_id,
                read_updates,
            )
        })
        .into_response())
}

async fn connect(
    state: auth::State,
    digest: Vec<u8>,
    mut socket: WebSocket,
    request_id: Uuid,
    connection_id: Option<Uuid>,
    read_updates: bool,
) {
    let started = Instant::now();
    let run_id = run_id();
    let connection_id = connection_id.map(tracing::field::display);
    tracing::info!(event = "websocket_connected", %run_id, %request_id, connection_id, "WebSocket connected");
    let log_end = |reason: Close, ready_sent| {
        if reason == Close::HeartbeatTimeout {
            tracing::warn!(event = "websocket_heartbeat_timeout", %run_id, %request_id, connection_id, "WebSocket heartbeat timed out");
        }
        tracing::info!(event = "websocket_disconnected", %run_id, %request_id, connection_id, ready_sent, ?reason,
            elapsed_ms = started.elapsed().as_millis() as u64, "WebSocket disconnected");
    };
    let connections = &state.connections;
    let generation = Uuid::new_v4();
    let (queue, mut outgoing) = mpsc::channel(QUEUE_FRAMES);
    let (close, mut shutdown) = watch::channel(None);
    let (user, (online_user_ids, away_user_ids)) = {
        let _order = connections.mutations.lock().await;
        let user = match principal(&state, &digest).await {
            Ok(user) => user,
            Err(reason) => {
                drop(_order);
                log_end(reason, false);
                close_socket(&mut socket, reason).await;
                return;
            }
        };
        if !connections.register(
            user.user_id,
            Connection {
                session: user.session_id,
                generation,
                queue,
                budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
                close,
                read_updates,
                away: false,
            },
        ) {
            log_end(Close::Shutdown, false);
            return;
        }
        (user, connections.presence_snapshot())
    };
    let ready = ServerFrame::Ready {
        session_id: user.session_id,
        membership_version: Seq(user.membership_version),
        online_user_ids,
        away_user_ids: Some(away_user_ids),
    };
    let closing = *shutdown.borrow_and_update();
    let mut ready_sent = false;
    let reason = if let Some(reason) = closing {
        reason
    } else if write_frame(&mut socket, &ready).await {
        ready_sent = true;
        tracing::info!(event = "websocket_ready", %run_id, %request_id, connection_id, elapsed_ms = started.elapsed().as_millis() as u64, "WebSocket ready");
        run(
            &state,
            &digest,
            generation,
            &user,
            &mut socket,
            &mut outgoing,
            &mut shutdown,
        )
        .await
    } else {
        Close::Transport
    };
    let reason = (*shutdown.borrow()).unwrap_or(reason);
    {
        let _order = connections.mutations.lock().await;
        let grace = !matches!(reason, Close::Session(_));
        if connections.remove(user.user_id, generation, grace) {
            let connections = connections.clone();
            tokio::spawn(async move {
                tokio::time::sleep(PRESENCE_GRACE).await;
                let _order = connections.mutations.lock().await;
                connections.finish_reconnect_grace(user.user_id, generation);
            });
        }
    }
    close_socket(&mut socket, reason).await;
    log_end(reason, ready_sent);
}

async fn principal(state: &auth::State, digest: &[u8]) -> Result<Principal, Close> {
    let mut conn = state.pool.acquire().await.map_err(|_| Close::Resync)?;
    auth::authenticate(&mut conn, digest)
        .await
        .map_err(close_for_auth)
}

fn close_for_auth(ApiError(code): ApiError) -> Close {
    match code {
        Code::SessionExpired | Code::SessionRevoked => Close::Session(code),
        Code::AuthRequired => Close::Session(Code::SessionRevoked),
        _ => Close::Resync,
    }
}

async fn run(
    state: &auth::State,
    digest: &[u8],
    generation: Uuid,
    user: &Principal,
    socket: &mut WebSocket,
    outgoing: &mut mpsc::Receiver<Outgoing>,
    shutdown: &mut watch::Receiver<Option<Close>>,
) -> Close {
    let mut pings = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    pings.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut awaiting = None;
    let mut expires = lease_deadline(user);
    loop {
        if let Some(reason) = *shutdown.borrow() {
            return reason;
        }
        tokio::select! {
            _ = shutdown.changed() => return shutdown.borrow().unwrap_or(Close::Shutdown),
            _ = sleep_until(expires) => match principal(state,digest).await {
                Ok(user) => expires=lease_deadline(&user), Err(reason) => return reason,
            },
            _ = pong_deadline(awaiting) => return Close::HeartbeatTimeout,
            _ = pings.tick(), if awaiting.is_none() => {
                match principal(state,digest).await {
                    Ok(user) => expires=lease_deadline(&user), Err(reason) => return reason,
                }
                let nonce = Uuid::new_v4();
                if !write(socket,Message::Ping(nonce.as_bytes().to_vec().into())).await {return Close::Transport;}
                awaiting=Some((nonce,Instant::now()+PONG_TIMEOUT));
            }
            Some(entry) = outgoing.recv() => {
                if !state.connections.current(user.user_id,generation) {
                    return shutdown.borrow().unwrap_or(Close::Replaced);
                }
                match permits(state,digest,user.user_id,entry.access).await {
                    Ok(true) => {
                        if !state.connections.current(user.user_id,generation) {
                            return shutdown.borrow().unwrap_or(Close::Replaced);
                        }
                        if !write(socket,Message::Text(entry.wire.into())).await {return Close::Resync;}
                    }
                    Ok(false) => (),
                    Err(reason) => return reason,
                }
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(frame))) => {
                    if let Err(reason) = handle(state,digest,user.user_id,generation,&frame,socket).await {return reason;}
                }
                Some(Ok(Message::Pong(value))) => {
                    if awaiting.is_some_and(|(nonce,_)| value.as_ref()==nonce.as_bytes()) {awaiting=None;}
                }
                Some(Ok(Message::Ping(_))) => (),
                Some(Ok(Message::Binary(_))) => {
                    if !write_frame(socket,&error_frame(None,Code::InvalidRequest)).await {return Close::Resync;}
                }
                Some(Ok(Message::Close(_))) | None => return Close::PeerClosed,
                Some(Err(_)) => return Close::Transport,
            }
        }
    }
}

fn lease_deadline(principal: &Principal) -> Instant {
    Instant::now() + Duration::from_secs_f64(principal.seconds_left.max(0.0))
}

async fn pong_deadline(awaiting: Option<(Uuid, Instant)>) {
    match awaiting {
        Some((_, at)) => sleep_until(at).await,
        None => pending().await,
    }
}

async fn permits(
    state: &auth::State,
    digest: &[u8],
    user: Uuid,
    access: Access,
) -> Result<bool, Close> {
    let mut conn = state.pool.acquire().await.map_err(|_| Close::Resync)?;
    auth::authenticate(&mut conn, digest)
        .await
        .map_err(close_for_auth)?;
    match access {
        Access::Session => Ok(true),
        Access::Room(room, membership) => Ok(rooms::membership(&mut conn, room, user)
            .await
            .map_err(close_for_auth)?
            .is_some_and(|(now, _)| now == membership)),
    }
}

async fn handle(
    state: &auth::State,
    digest: &[u8],
    user: Uuid,
    generation: Uuid,
    text: &str,
    socket: &mut WebSocket,
) -> Result<(), Close> {
    let command = match serde_json::from_str(text) {
        Ok(ClientFrame::Command(command)) => command,
        Ok(ClientFrame::PresenceUpdate { away }) => {
            let _order = state.connections.mutations.lock().await;
            principal(state, digest).await?;
            return state.connections.set_away(user, generation, away);
        }
        Err(err) => {
            let partial = serde_json::from_str::<serde_json::Value>(text).ok();
            let id = partial
                .as_ref()
                .and_then(|value| value["commandId"].as_str())
                .and_then(|s| Uuid::parse_str(s).ok());
            let code = if partial
                .as_ref()
                .is_some_and(|value| value["type"] == "command" && value["kind"].is_string())
                && err.to_string().starts_with("unknown variant")
            {
                Code::UnsupportedCommand
            } else {
                Code::InvalidRequest
            };
            return write_frame(socket, &error_frame(id, code))
                .await
                .then_some(())
                .ok_or(Close::Resync);
        }
    };
    let id = command.command_id;
    let error = {
        let _order = state.connections.mutations.lock().await;
        if !state.connections.current(user, generation) {
            return Err(Close::Replaced);
        }
        match messaging::submit(state, digest, command).await {
            Ok((receipt, delivery)) => {
                state.connections.publish(user, receipt, delivery);
                return Ok(());
            }
            Err(ApiError(code)) => code,
        }
    };
    if matches!(
        error,
        Code::AuthRequired | Code::SessionExpired | Code::SessionRevoked
    ) {
        return Err(close_for_auth(ApiError(error)));
    }
    write_frame(socket, &error_frame(Some(id), error))
        .await
        .then_some(())
        .ok_or(Close::Resync)
}

fn error_frame(command_id: Option<Uuid>, code: Code) -> ServerFrame {
    ServerFrame::Error {
        command_id,
        error: error_body(code),
    }
}

fn encode(frame: &ServerFrame) -> Option<String> {
    serde_json::to_string(frame)
        .ok()
        .filter(|wire| wire.len() <= FRAME_LIMIT)
}

async fn write_frame(socket: &mut WebSocket, frame: &ServerFrame) -> bool {
    match encode(frame) {
        Some(wire) => write(socket, Message::Text(wire.into())).await,
        None => false,
    }
}

async fn write(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        timeout(SEND_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn close_socket(socket: &mut WebSocket, reason: Close) {
    let (code, detail) = match reason {
        Close::Session(reason) => {
            write_frame(socket, &ServerFrame::SessionEnded { reason }).await;
            (
                SESSION_ENDED,
                if reason == Code::SessionExpired {
                    "SESSION_EXPIRED"
                } else {
                    "SESSION_REVOKED"
                },
            )
        }
        Close::Replaced => (CONNECTION_REPLACED, "CONNECTION_REPLACED"),
        Close::Resync | Close::HeartbeatTimeout | Close::Transport => {
            (RESYNC_REQUIRED, "RESYNC_REQUIRED")
        }
        Close::Shutdown | Close::PeerClosed => (1001, "GOING_AWAY"),
    };
    write(
        socket,
        Message::Close(Some(CloseFrame {
            code,
            reason: detail.into(),
        })),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctalk_protocol::{MessageKind, MessageView, RoomEvent, RoomEventBody};

    fn connection() -> (
        Connection,
        mpsc::Receiver<Outgoing>,
        watch::Receiver<Option<Close>>,
    ) {
        let (queue, rx) = mpsc::channel(QUEUE_FRAMES);
        let (close, reason) = watch::channel(None);
        (
            Connection {
                session: Uuid::new_v4(),
                generation: Uuid::new_v4(),
                queue,
                budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
                close,
                read_updates: false,
                away: false,
            },
            rx,
            reason,
        )
    }

    #[test]
    fn bounded_queues_isolate_slow_connection_by_count_and_bytes() {
        for body_size in [10, 200_000] {
            let (slow, mut stalled, reason) = connection();
            let (fast, mut draining, healthy) = connection();
            let frame = ServerFrame::RoomEvent {
                membership_id: Uuid::new_v4(),
                event: Box::new(RoomEvent {
                    event_id: Uuid::new_v4(),
                    room_id: Uuid::new_v4(),
                    event_seq: Seq(1),
                    actor_user_id: None,
                    command_id: None,
                    occurred_at: "2026-12-02T00:00:00.000Z".into(),
                    payload: RoomEventBody::MessageCreated {
                        message: MessageView {
                            room_id: Uuid::new_v4(),
                            message_id: Uuid::new_v4(),
                            message_seq: Seq(1),
                            sender_id: Uuid::new_v4(),
                            kind: MessageKind::Text,
                            system: false,
                            imported_byline: None,
                            created_at: String::new(),
                            edited_at: None,
                            deleted_at: None,
                            text: Some("x".repeat(body_size)),
                            reply_to_message_id: None,
                            mentions: vec![],
                            reactions: vec![],
                            poll: None,
                            attachments: vec![],
                        },
                    },
                }),
            };
            let count = QUEUE_FRAMES.min(QUEUE_BYTES / encode(&frame).unwrap().len());
            for _ in 0..=count {
                slow.enqueue(&frame, Access::Session);
                fast.enqueue(&frame, Access::Session);
                assert!(draining.try_recv().is_ok());
            }
            assert_eq!(*reason.borrow(), Some(Close::Resync));
            assert_eq!(*healthy.borrow(), None);
            assert_eq!(stalled.len(), count);
            while stalled.try_recv().is_ok() {}
            assert_eq!(slow.budget.available_permits(), QUEUE_BYTES);
        }
    }
}
