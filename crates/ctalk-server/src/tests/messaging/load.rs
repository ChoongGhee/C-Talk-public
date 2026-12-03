use super::*;
use futures_util::stream;
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

const ROOMS: usize = 5;
const MEMBERS: usize = 12;
const MESSAGES_PER_MEMBER: usize = 4;
const MESSAGES_PER_ROOM: usize = MEMBERS * MESSAGES_PER_MEMBER;
const MARKER: &str = "동시 접속 #Load_13%";

fn p95(mut values: Vec<f64>) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    values[(values.len() * 95).div_ceil(100) - 1]
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_sixty_sessions_fan_out_without_loss_or_duplicates(pool: PgPool) {
    let users = ROOMS * MEMBERS;
    let seed = auth::create_user(&pool, "load-seed", "Load seed", PASSWORD, Role::User)
        .await
        .unwrap();
    let mut accounts = Vec::with_capacity(users);
    for index in 0..users {
        let (id, name) = (Uuid::new_v4(), format!("load-{index}"));
        sqlx::query(
            "INSERT INTO users (user_id, login, display_name, password_hash, role)
                     SELECT $1, $2, $2, password_hash, role FROM users WHERE user_id=$3",
        )
        .bind(id)
        .bind(&name)
        .bind(seed)
        .execute(&pool)
        .await
        .unwrap();
        accounts.push((id, name));
    }

    let network = network(&pool).await;
    let connected_at = Instant::now();
    // Keep the sign-in ramp within the server's four Argon2 verification slots.
    let sessions = stream::iter(accounts.iter().enumerate())
        .map(|(index, (_, name))| {
            let network = &network;
            async move {
                let session = login(&network.api, name).await;
                (index, session)
            }
        })
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
    let mut clients = stream::iter(sessions)
        .map(|(index, session)| {
            let network = &network;
            async move {
                let mut client = socket(
                    &network.url,
                    &network.tls,
                    &session.session_token,
                    SUBPROTOCOL,
                )
                .await
                .unwrap();
                ready(&mut client, session.session_id).await;
                (index, session.session_token, client)
            }
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(network.state.connections.connected_sessions().len(), users);
    let connection_seconds = connected_at.elapsed().as_secs_f64();
    clients.sort_unstable_by_key(|client| client.0);

    let mut rooms = Vec::new();
    for (group, first) in clients.chunks_exact_mut(MEMBERS).enumerate() {
        let member_ids = accounts[group * MEMBERS + 1..(group + 1) * MEMBERS]
            .iter()
            .map(|entry| entry.0)
            .collect();
        let receipt = submit(
            &mut first[0].2,
            None,
            CommandBody::RoomCreate {
                kind: RoomKind::Group,
                name: Some(format!("Load room {group}")),
                member_ids,
            },
        )
        .await;
        rooms.push(receipt.room_id.unwrap());
    }

    let started = Instant::now();
    let checked = stream::iter(clients.into_iter())
        .map(|(index, token, mut client)| {
            let room = rooms[index / MEMBERS];
            async move {
                let mut pending = BTreeMap::new();
                for _ in 0..MESSAGES_PER_MEMBER {
                    let command = command(Some(room), message(MARKER));
                    pending.insert(command.command_id, Instant::now());
                    send(&mut client, &command).await;
                }
                let mut received = BTreeMap::new();
                let mut latencies = Vec::new();
                while received.len() < MESSAGES_PER_ROOM || !pending.is_empty() {
                    match next(&mut client, Some).await {
                        ServerFrame::Ack { receipt } => {
                            assert_eq!(receipt.outcome, Outcome::Committed);
                            assert_eq!(receipt.room_id, Some(room));
                            let sent = pending
                                .remove(&receipt.command_id)
                                .expect("unknown or duplicate ACK");
                            latencies.push(sent.elapsed().as_secs_f64() * 1_000.0);
                        }
                        ServerFrame::RoomEvent { event, .. } => {
                            assert_eq!(event.room_id, room, "cross-room event");
                            if let RoomEventBody::MessageCreated { message } = event.payload {
                                assert_eq!(message.text.as_deref(), Some(MARKER));
                                assert!(
                                    received
                                        .insert(event.event_seq.0, message.message_id)
                                        .is_none(),
                                    "duplicate delivery"
                                );
                            }
                        }
                        ServerFrame::Error { error, .. } => {
                            panic!("unexpected server error {error:?}")
                        }
                        _ => (),
                    }
                }
                (room, token, client, received, latencies)
            }
        })
        .buffer_unordered(users)
        .collect::<Vec<_>>()
        .await;
    let burst_seconds = started.elapsed().as_secs_f64();

    let timelines = sqlx::query_as::<_, (Uuid, i64, Uuid)>(
        "SELECT room_id, message_seq, message_id FROM messages ORDER BY room_id, message_seq",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(timelines.len(), ROOMS * MESSAGES_PER_ROOM);
    let mut persisted_by_room = BTreeMap::<Uuid, BTreeMap<i64, Uuid>>::new();
    for (room, seq, id) in timelines {
        // The initial room creation is event 1, before any message.
        persisted_by_room
            .entry(room)
            .or_default()
            .insert(seq + 1, id);
    }
    let mut ack_ms = Vec::new();
    for (room, _, _, received, latencies) in &checked {
        let persisted = &persisted_by_room[room];
        assert_eq!(persisted.len(), MESSAGES_PER_ROOM);
        assert_eq!(received, persisted);
        assert_eq!(
            received.values().collect::<HashSet<_>>().len(),
            MESSAGES_PER_ROOM
        );
        ack_ms.extend(latencies);
    }
    assert_eq!(network.state.connections.connected_sessions().len(), users);

    let search_ms = stream::iter(checked.iter())
        .map(|(room, token, _, received, _)| {
            let api = &network.api;
            async move {
                let start = Instant::now();
                let hits = api
                    .search(token, *room, "#load_13%", None)
                    .await
                    .unwrap()
                    .hits;
                let elapsed = start.elapsed().as_secs_f64() * 1_000.0;
                assert!(!hits.is_empty());
                assert!(hits
                    .iter()
                    .all(|hit| received.get(&(hit.message_seq.0 + 1)) == Some(&hit.message_id)));
                elapsed
            }
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    let (room, token, _, received, _) = &checked[0];
    let inventory = network.api.rooms(token).await.unwrap();
    let room_info = inventory
        .rooms
        .iter()
        .find(|item| item.room_id == *room)
        .unwrap();
    let delta = network
        .api
        .sync(
            token,
            &BatchSyncRequest {
                membership_version: inventory.membership_version,
                rooms: vec![RoomCursor {
                    room_id: *room,
                    membership_id: room_info.membership_id,
                    after_event_seq: Seq(1),
                    limit: None,
                }],
            },
        )
        .await
        .unwrap();
    let [SyncRoomResult::Ok {
        events,
        has_more: false,
        ..
    }] = delta.rooms.as_slice()
    else {
        panic!("expected a complete room delta");
    };
    assert_eq!(events.len(), MESSAGES_PER_ROOM);
    for (entry, (seq, id)) in events.iter().zip(received) {
        assert_eq!(entry.event_seq.0, *seq);
        assert!(
            matches!(&entry.payload, RoomEventBody::MessageCreated { message } if message.message_id == *id)
        );
    }
    println!("sessions={users} rooms={ROOMS} messages={} deliveries={} connect_s={connection_seconds:.3} burst_s={burst_seconds:.3} ack_p95_ms={:.1} search_p95_ms={:.1}",
             ROOMS * MESSAGES_PER_ROOM, users * MESSAGES_PER_ROOM, p95(ack_ms), p95(search_ms));
    drop(checked);
    network.stop().await;
}
