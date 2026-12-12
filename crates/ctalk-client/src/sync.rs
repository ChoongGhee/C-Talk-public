use super::{
    transport::Socket, ClientError, CommittedNotice, Phase, Policy, ServerApiClient, Snapshot,
};
use crate::diagnostics::{self as diag, Event, Fields, Level, Module};
use crate::storage::{Cache, Change, StoreError};
use ctalk_protocol::{
    BatchSyncRequest, ErrorCode, RoomEvent, Rooms, Seq, ServerFrame, SnapshotReason,
    SyncRoomResult, SYNC_EVENT_LIMIT, SYNC_ROOM_LIMIT,
};
use futures_util::{SinkExt, StreamExt};
use std::{sync::RwLock, time::Duration};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    time::timeout,
};
use tokio_tungstenite::tungstenite::{protocol::frame::coding::CloseCode, Message};
use uuid::Uuid;

const CHECK_INTERVAL: Duration = Duration::from_secs(60);

pub(crate) struct QueryRequest {
    pub kind: QueryKind,
    pub done: oneshot::Sender<Result<serde_json::Value, ClientError>>,
}

pub(crate) enum QueryKind {
    OlderExists {
        room: Uuid,
        before: Seq,
    },
    History {
        room: Uuid,
        boundary: Seq,
        after: bool,
    },
    Context {
        room: Uuid,
        message: Uuid,
    },
    Search {
        room: Uuid,
        text: String,
        before: Option<Seq>,
    },
    Directory,
    DirectRoom {
        peer_user_id: Uuid,
    },
}
enum Incoming {
    Inventory,
    Receipt(ctalk_protocol::CommandReceipt),
    MemberRead {
        room_id: Uuid,
        membership_id: Uuid,
        reader: ctalk_protocol::MemberReadCursor,
    },
    Event {
        membership: Uuid,
        event: Box<RoomEvent>,
    },
}
impl From<StoreError> for ClientError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Stale => Self::Network,
            StoreError::Invalid => Self::Protocol,
            _ => Self::Storage,
        }
    }
}

pub(crate) async fn drive(
    api: &ServerApiClient,
    token: &str,
    socket: Socket,
    cache: &Cache,
    ready_epoch: Seq,
    state: &watch::Sender<Snapshot>,
    policy: Policy,
    history: &mut mpsc::Receiver<QueryRequest>,
    outgoing: &RwLock<Option<mpsc::Sender<ctalk_protocol::Command>>>,
    notices: &broadcast::Sender<CommittedNotice>,
    receipts: &broadcast::Sender<ctalk_protocol::CommandReceipt>,
    presence: Option<(watch::Receiver<bool>, bool)>,
) -> ClientError {
    observe_epoch(cache, state, ready_epoch);
    let (tx, rx) = mpsc::channel(256);
    let (sends, queued) = mpsc::channel(32);
    *outgoing.write().unwrap() = Some(sends);
    tokio::select! {
        biased;
        error = receive(socket, tx, queued, cache, state, policy, receipts, presence) => error,
        result = synchronize(api, token, cache, state, rx, history, notices) => result.err().unwrap_or(ClientError::Network),
        error = sync_directory(api, token, cache, state) => error,
    }
}

async fn sync_directory(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
) -> ClientError {
    let mut check = tokio::time::interval(CHECK_INTERVAL);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        check.tick().await;
        if let Err(error) = refresh_directory(api, token, cache, state).await {
            if error.session_ended() {
                return error;
            }
        }
    }
}

pub(crate) async fn refresh_directory(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
) -> Result<(), ClientError> {
    let _refresh = cache.directory_refresh.lock().await;
    let session_id = state.borrow().session_id;
    let cached = cache.directory().await.ok().flatten();
    let etag = cached.as_ref().map(|(etag, _)| etag.as_str());
    if let Some((etag, snapshot)) = api.directory_snapshot(token, etag).await? {
        if cache.write_directory(etag, snapshot).await?.changed {
            state.send_if_modified(|view| {
                if view.session_id != session_id {
                    return false;
                }
                view.directory_revision = view.directory_revision.wrapping_add(1);
                true
            });
        }
    }
    Ok(())
}
fn observe_epoch(cache: &Cache, state: &watch::Sender<Snapshot>, value: Seq) {
    if value > cache.epoch() {
        cache.observe_epoch(value);
        state.send_modify(|view| {
            // A newer ACL revision makes the displayed room list provisional.
            view.rooms = None;
            view.phase = Phase::Connecting;
        });
    }
}
async fn receive(
    mut socket: Socket,
    tx: mpsc::Sender<Incoming>,
    mut queued: mpsc::Receiver<ctalk_protocol::Command>,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
    policy: Policy,
    receipts: &broadcast::Sender<ctalk_protocol::CommandReceipt>,
    mut presence: Option<(watch::Receiver<bool>, bool)>,
) -> ClientError {
    loop {
        let update = if let Some((activity, sent_away)) = &mut presence {
            let away = *activity.borrow_and_update();
            (*sent_away != away).then(|| {
                *sent_away = away;
                ctalk_protocol::ClientFrame::PresenceUpdate { away }
            })
        } else {
            None
        };
        if let Some(update) = update {
            let json = serde_json::to_string(&update).expect("presence is a boolean");
            if !matches!(
                timeout(
                    policy.connect_timeout,
                    socket.send(Message::Text(json.into()))
                )
                .await,
                Ok(Ok(()))
            ) {
                return ClientError::Network;
            }
        }
        let frame = tokio::select! {
            biased;
            frame=timeout(policy.heartbeat_timeout,socket.next())=>frame,
            changed = async {
                match &mut presence {
                    Some((activity, _)) => activity.changed().await,
                    None => std::future::pending().await,
                }
            } => {
                if changed.is_err() { return ClientError::Network; }
                continue;
            }
            Some(command)=queued.recv()=>{
                let json=match serde_json::to_string(&ctalk_protocol::ClientFrame::Command(command)){
                    Ok(json)=>json,Err(_)=>return ClientError::Protocol,
                };
                if !matches!(timeout(policy.connect_timeout,socket.send(Message::Text(json.into()))).await,Ok(Ok(()))){
                    return ClientError::Network;
                }
                continue;
            }
        };
        match frame {
            Ok(Some(Ok(Message::Ping(_)))) => {
                diag::note(Level::Trace, Module::Ws, Event::SocketPing);
                if !matches!(
                    timeout(policy.connect_timeout, socket.flush()).await,
                    Ok(Ok(()))
                ) {
                    return ClientError::Network;
                }
                diag::note(Level::Trace, Module::Ws, Event::SocketPong);
            }
            Ok(Some(Ok(Message::Text(json)))) => {
                let item = match serde_json::from_str::<ServerFrame>(&json) {
                    Ok(ServerFrame::Ack { receipt }) => {
                        diag::note(Level::Debug, Module::Ws, Event::SocketAck);
                        let _ = receipts.send(receipt.clone());
                        Incoming::Receipt(receipt)
                    }
                    Ok(ServerFrame::SessionEnded { reason }) => return ClientError::Remote(reason),
                    Ok(ServerFrame::MembershipChanged { membership_version }) => {
                        observe_epoch(cache, state, membership_version);
                        Incoming::Inventory
                    }
                    Ok(ServerFrame::RoomEvent {
                        membership_id,
                        event,
                    }) => {
                        diag::emit(
                            Level::Trace,
                            Module::Ws,
                            Event::SocketEvent,
                            Fields {
                                sequence: Some(event.event_seq.0),
                                change: Some((&event.payload).into()),
                                ..Fields::default()
                            },
                        );
                        Incoming::Event {
                            membership: membership_id,
                            event,
                        }
                    }
                    Ok(ServerFrame::PresenceChanged {
                        user_id,
                        online,
                        away,
                    }) => {
                        state.send_if_modified(|view| {
                            let connected_changed = if online {
                                view.online_user_ids.insert(user_id)
                            } else {
                                view.online_user_ids.remove(&user_id)
                            };
                            let activity_changed = if online && away {
                                view.away_user_ids.insert(user_id)
                            } else {
                                view.away_user_ids.remove(&user_id)
                            };
                            connected_changed || activity_changed
                        });
                        continue;
                    }
                    Ok(ServerFrame::RoomReadChanged {
                        room_id,
                        membership_id,
                        reader,
                    }) => Incoming::MemberRead {
                        room_id,
                        membership_id,
                        reader,
                    },
                    Ok(ServerFrame::Error { .. }) => continue,
                    Ok(ServerFrame::Ready { .. }) | Err(_) => return ClientError::Protocol,
                };
                if tx.try_send(item).is_err() {
                    return ClientError::Network;
                }
            }
            Ok(Some(Ok(Message::Close(frame)))) => {
                return match frame.map(|frame| (u16::from(frame.code), frame.reason)) {
                    Some((ctalk_protocol::SESSION_ENDED, reason))
                        if reason.as_str() == "SESSION_EXPIRED" =>
                    {
                        ClientError::Remote(ErrorCode::SessionExpired)
                    }
                    Some((ctalk_protocol::SESSION_ENDED, _)) => {
                        ClientError::Remote(ErrorCode::SessionRevoked)
                    }
                    Some((ctalk_protocol::CONNECTION_REPLACED, _)) => {
                        ClientError::Remote(ErrorCode::SessionActive)
                    }
                    Some((code, _)) if code == u16::from(CloseCode::Protocol) => {
                        ClientError::Protocol
                    }
                    _ => ClientError::Network,
                };
            }
            Ok(Some(Ok(Message::Pong(_)))) => (),
            _ => return ClientError::Network,
        }
    }
}
async fn synchronize(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
    mut rx: mpsc::Receiver<Incoming>,
    history: &mut mpsc::Receiver<QueryRequest>,
    notices: &broadcast::Sender<CommittedNotice>,
) -> Result<(), ClientError> {
    catch_up(api, token, cache, state).await?;
    reconcile_receipts(api, token, cache, state).await?;
    let mut check =
        tokio::time::interval_at(tokio::time::Instant::now() + CHECK_INTERVAL, CHECK_INTERVAL);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut deferred = None;
    loop {
        let item = if let Some(item) = deferred.take() {
            item
        } else {
            tokio::select! {
                item=rx.recv() => item.ok_or(ClientError::Network)?,
                _=check.tick() => Incoming::Inventory,
                Some(request)=history.recv() => {
                    let result=load_query(api,token,cache,state,request.kind).await;
                    let _=request.done.send(result);
                    continue;
                }
            }
        };
        match item {
            Incoming::Inventory => catch_up(api, token, cache, state).await?,
            Incoming::Receipt(receipt) => {
                if cache.rooms().await?.membership_version != cache.epoch() {
                    catch_up(api, token, cache, state).await?;
                }
                let applied = cache
                    .write(cache.epoch(), Change::Receipt(Box::new(receipt)))
                    .await?;
                if applied.changed {
                    publish(cache, state).await?;
                }
            }
            Incoming::MemberRead {
                room_id,
                membership_id,
                reader,
            } => {
                if cache.rooms().await?.membership_version != cache.epoch() {
                    catch_up(api, token, cache, state).await?;
                }
                if cache
                    .write(
                        cache.epoch(),
                        Change::MemberRead {
                            room_id,
                            membership_id,
                            reader,
                        },
                    )
                    .await?
                    .changed
                {
                    let rooms = cache.rooms().await?;
                    state.send_if_modified(|view| {
                        if rooms.membership_version != cache.epoch() {
                            return false;
                        }
                        view.rooms = Some(rooms);
                        true
                    });
                }
            }
            Incoming::Event { membership, event } => {
                let room_id = event.room_id;
                let mut events = vec![*event];
                while events.len() < SYNC_EVENT_LIMIT {
                    match rx.try_recv() {
                        Ok(Incoming::Event {
                            membership: next,
                            event,
                        }) if next == membership && event.room_id == room_id => events.push(*event),
                        Ok(item) => {
                            deferred = Some(item);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if cache.rooms().await?.membership_version != cache.epoch() {
                    catch_up(api, token, cache, state).await?;
                }
                let result = cache
                    .write(
                        cache.epoch(),
                        Change::Events {
                            room_id,
                            membership_id: membership,
                            events: events.clone(),
                            read_state: None,
                            live: true,
                        },
                    )
                    .await?;
                let gap = result.gap;
                publish_live(cache, state, notices, room_id, membership, result).await?;
                if gap {
                    catch_up(api, token, cache, state).await?;
                    let retry = cache
                        .write(
                            cache.epoch(),
                            Change::Events {
                                room_id,
                                membership_id: membership,
                                events,
                                read_state: None,
                                live: true,
                            },
                        )
                        .await?;
                    if retry.gap {
                        return Err(ClientError::Network);
                    }
                    publish_live(cache, state, notices, room_id, membership, retry).await?;
                }
            }
        }
    }
}
async fn catch_up(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
) -> Result<(), ClientError> {
    let start = std::time::Instant::now();
    diag::note(Level::Debug, Module::Sync, Event::SyncStarted);
    let result = catch_up_rooms(api, token, cache, state).await;
    diag::emit(
        if result.is_ok() {
            Level::Debug
        } else {
            Level::Warn
        },
        Module::Sync,
        if result.is_ok() {
            Event::SyncFinished
        } else {
            Event::SyncFailed
        },
        Fields {
            duration_ms: diag::elapsed(start),
            error_code: result.as_ref().err().map(ClientError::code),
            ..Fields::default()
        },
    );
    result
}

async fn catch_up_rooms(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
) -> Result<(), ClientError> {
    for _ in 0..3 {
        let rooms = api.rooms(token).await?;
        let epoch = rooms.membership_version;
        observe_epoch(cache, state, epoch);
        if epoch != cache.epoch() {
            continue;
        }
        match reconcile(api, token, cache, rooms).await {
            Ok(true) => return publish(cache, state).await,
            Ok(false) => continue,
            Err(ClientError::Remote(ErrorCode::RoomNotFound)) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(ClientError::Network)
}
async fn reconcile(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    rooms: Rooms,
) -> Result<bool, ClientError> {
    let epoch = rooms.membership_version;
    cache.write(epoch, Change::Inventory(rooms.clone())).await?;
    let have = cache.cursors().await?;
    for room in &rooms.rooms {
        if !have.iter().any(|cursor| cursor.room_id == room.room_id) {
            cache
                .write(
                    epoch,
                    Change::Snapshot(Box::new(api.timeline_snapshot(token, room.room_id).await?), false),
                )
                .await?;
        }
    }
    for group in cache.cursors().await?.chunks(SYNC_ROOM_LIMIT) {
        let mut pending = group.to_vec();
        while !pending.is_empty() {
            let response = api
                .sync(
                    token,
                    &BatchSyncRequest {
                        membership_version: epoch,
                        rooms: pending.clone(),
                    },
                )
                .await?;
            if response.membership_version != epoch || response.inventory_changed {
                cache.observe_epoch(response.membership_version);
                return Ok(false);
            }
            if response.rooms.len() != pending.len() {
                return Err(ClientError::Protocol);
            }
            let mut remaining = Vec::new();
            for (cursor, result) in pending.into_iter().zip(response.rooms) {
                match result {
                    SyncRoomResult::Ok {
                        room_id,
                        membership_id,
                        through_event_seq,
                        events,
                        next_after_event_seq,
                        has_more,
                        read_state,
                        unread_count,
                    } if room_id == cursor.room_id && membership_id == cursor.membership_id => {
                        let after = cursor.after_event_seq;
                        let last = events.last().map_or(after, |event| event.event_seq);
                        if events.len() > SYNC_EVENT_LIMIT
                            || last != next_after_event_seq
                            || last > through_event_seq
                            || has_more != (last < through_event_seq)
                            || (has_more && last == after)
                            || read_state.room_id != room_id
                            || read_state.membership_id != membership_id
                            || events.iter().enumerate().any(|(i, event)| {
                                event.room_id != room_id
                                    || after.0.checked_add(i as i64 + 1) != Some(event.event_seq.0)
                            })
                        {
                            return Err(ClientError::Protocol);
                        }
                        let outcome = cache
                            .write(
                                epoch,
                                Change::Events {
                                    room_id,
                                    membership_id,
                                    events,
                                    read_state: (!has_more).then_some((read_state, unread_count)),
                                    live: false,
                                },
                            )
                            .await?;
                        if outcome.gap {
                            return Err(ClientError::Protocol);
                        }
                        diag::emit(
                            Level::Trace,
                            Module::Sync,
                            Event::CursorApplied,
                            Fields {
                                sequence: Some(last.0),
                                count: Some((last.0 - after.0) as u64),
                                ..Fields::default()
                            },
                        );
                        if has_more {
                            remaining.push(ctalk_protocol::RoomCursor {
                                after_event_seq: last,
                                ..cursor
                            });
                        }
                    }
                    SyncRoomResult::SnapshotRequired {
                        room_id,
                        membership_id,
                        reason,
                    } if room_id == cursor.room_id && membership_id == cursor.membership_id => {
                        let reset = matches!(reason, SnapshotReason::CursorAhead);
                        cache
                            .write(
                                epoch,
                                Change::Snapshot(
                                    Box::new(api.timeline_snapshot(token, room_id).await?),
                                    reset,
                                ),
                            )
                            .await?;
                    }
                    SyncRoomResult::Revoked { room_id } if room_id == cursor.room_id => {
                        return Ok(false)
                    }
                    _ => return Err(ClientError::Protocol),
                }
            }
            pending = remaining;
        }
    }
    Ok(true)
}
async fn reconcile_receipts(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
) -> Result<(), ClientError> {
    let mut changed = false;
    for pending in cache.pending(None, true).await? {
        if pending.delivery == crate::Delivery::Pending {
            continue;
        }
        match api.lookup(token, pending.command.command_id).await {
            Ok(
                ctalk_protocol::CommandLookup::Committed { receipt }
                | ctalk_protocol::CommandLookup::Rejected { receipt },
            ) => {
                changed |= cache
                    .write(cache.epoch(), Change::Receipt(Box::new(receipt)))
                    .await?
                    .changed;
            }
            Ok(ctalk_protocol::CommandLookup::NotFound)
            | Err(ClientError::Remote(ErrorCode::RoomNotFound)) => (),
            Err(error) => return Err(error),
        }
    }
    if changed {
        publish(cache, state).await?;
    }
    Ok(())
}

async fn load_query(
    api: &ServerApiClient,
    token: &str,
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
    kind: QueryKind,
) -> Result<serde_json::Value, ClientError> {
    match &kind {
        QueryKind::OlderExists { room, before } => {
            let page = api.history_page(token, *room, *before, Some(1)).await?;
            check_query_membership(cache, *room, page.room_id, page.membership_id).await?;
            return Ok(serde_json::Value::Bool(!page.messages.is_empty()));
        }
        QueryKind::Directory => {
            return serde_json::to_value(api.users(token).await?).map_err(|_| ClientError::Protocol)
        }
        QueryKind::DirectRoom { peer_user_id } => {
            return serde_json::to_value(api.direct_room(token, *peer_user_id).await?)
                .map_err(|_| ClientError::Protocol);
        }
        QueryKind::Search { room, text, before } => {
            let result = api.search(token, *room, text, *before).await?;
            check_query_membership(cache, *room, result.room_id, result.membership_id).await?;
            return serde_json::to_value(result).map_err(|_| ClientError::Protocol);
        }
        _ => (),
    }
    for _ in 0..2 {
        let (room, page, anchor) = match kind {
            QueryKind::History {
                room,
                boundary,
                after,
            } => {
                let page = if after {
                    api.newer(token, room, boundary).await?
                } else {
                    api.history(token, room, boundary).await?
                };
                (room, page, None)
            }
            QueryKind::Context { room, message } => {
                let result = api.context(token, room, message).await?;
                if result.anchor_message_id != message
                    || !result
                        .page
                        .messages
                        .iter()
                        .any(|entry| entry.message_id == message)
                {
                    return Err(ClientError::Protocol);
                }
                (room, result.page, Some(message))
            }
            _ => unreachable!(),
        };
        if page.room_id != room {
            return Err(ClientError::Protocol);
        }
        match cache
            .write(cache.epoch(), Change::Page(Box::new(page.clone())))
            .await
        {
            Ok(_) => {
                return match anchor {
                    Some(anchor_message_id) => {
                        serde_json::to_value(ctalk_protocol::MessageContext {
                            anchor_message_id,
                            page,
                        })
                    }
                    None => serde_json::to_value(page),
                }
                .map_err(|_| ClientError::Protocol)
            }
            Err(StoreError::Stale) => catch_up(api, token, cache, state).await?,
            Err(error) => return Err(error.into()),
        }
    }
    Err(ClientError::Network)
}

async fn check_query_membership(
    cache: &Cache,
    room: Uuid,
    response_room: Uuid,
    membership: Uuid,
) -> Result<(), ClientError> {
    let rooms = cache.rooms().await?;
    if response_room != room
        || rooms.membership_version != cache.epoch()
        || !rooms
            .rooms
            .iter()
            .any(|entry| entry.room_id == room && entry.membership_id == membership)
    {
        return Err(ClientError::Remote(ErrorCode::RoomNotFound));
    }
    Ok(())
}
async fn publish(cache: &Cache, state: &watch::Sender<Snapshot>) -> Result<(), ClientError> {
    let rooms = cache.rooms().await?;
    if cache.epoch() != rooms.membership_version {
        return Err(ClientError::Network);
    }
    state.send_modify(|view| {
        if cache.epoch() == rooms.membership_version {
            view.rooms = Some(rooms);
            view.phase = Phase::Ready;
            view.cache_revision = view.cache_revision.wrapping_add(1);
        }
    });
    Ok(())
}

async fn publish_live(
    cache: &Cache,
    state: &watch::Sender<Snapshot>,
    notices: &broadcast::Sender<CommittedNotice>,
    room_id: Uuid,
    membership_id: Uuid,
    applied: crate::storage::Applied,
) -> Result<(), ClientError> {
    if applied.changed {
        publish(cache, state).await?;
    }
    if let Some(session_id) = state.borrow().session_id {
        for draft in applied.notices {
            crate::diagnostics::note(crate::diagnostics::Level::Debug, crate::diagnostics::Module::App,
                crate::diagnostics::Event::DesktopNotificationCommitted);
            let _ = notices.send(CommittedNotice {
                session_id,
                room_id,
                membership_id,
                message_id: draft.message_id,
                message_seq: draft.message_seq,
                kind: draft.kind,
                sender: draft.sender,
                excerpt: draft.excerpt,
            });
        }
    }
    Ok(())
}
