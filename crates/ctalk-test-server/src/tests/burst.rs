use super::*;
use ctalk_protocol::{CommandBody, Seq};
use futures_util::future::try_join_all;
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;

fn read_cache(client: &LocalManager) -> Connection {
    let path = std::fs::read_dir(client._directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "sqlite3"))
        .unwrap();
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_room_burst_preserves_ids_cursors_and_evicted_history() {
    let (server, api) = fixture(Settings::default()).await;
    let alice = manager(api.clone());
    let bob = manager(api);
    for (client, login) in [(&alice, "alice"), (&bob, "bob")] {
        client
            .sign_in(login.into(), "ctalk-test".into())
            .await
            .unwrap();
        expect_phase(&mut client.subscribe(), Phase::Ready).await;
    }
    let rooms = [synthetic_id(10), synthetic_id(11)];
    let db = read_cache(&bob);
    let mut expected = [HashSet::new(), HashSet::new()];
    let mut concurrent_reads = 0;
    for wave in 0..28 {
        let mut requests = Vec::new();
        for n in 0..16 {
            let index = n % 2;
            let id = Uuid::new_v4();
            expected[index].insert(id);
            let sender = if (n / 2) % 2 == 0 { &alice } else { &bob };
            requests.push(sender.command(
                Some(rooms[index]),
                CommandBody::MessageCreate {
                    message_id: id,
                    text: format!("burst {wave} #기술_검색(7)%"),
                    reply_to_message_id: None,
                    mentions: vec![],
                    attachment_ids: vec![],
                },
            ));
        }
        let sends = try_join_all(requests);
        tokio::pin!(sends);
        loop {
            tokio::select! {
                result = &mut sends => { result.unwrap(); break; }
                _ = sleep(Duration::from_millis(1)) => {
                    // One WAL read snapshot contains the cursor and the corresponding latest row.
                    let (cursor, last): (i64,i64) = db.query_row(
                        "SELECT last_event_seq,(SELECT MAX(message_seq) FROM messages WHERE room_id=?1)
                         FROM room_sync_state WHERE room_id=?1", [rooms[0].to_string()],
                        |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
                    assert_eq!(cursor, last); // This fixture emits one create event per message.
                    concurrent_reads += 1;
                }
            }
        }
        // Bound the number of outstanding user commands while preserving each wave's burst.
        let last = Seq(3 + (wave + 1) * 8);
        eventually(|| async {
            [&alice, &bob].iter().all(|client| {
                client
                    .snapshot()
                    .rooms
                    .is_some_and(|view| view.rooms.iter().all(|r| r.head_event_seq == last))
            })
        })
        .await;
    }
    assert!(concurrent_reads > 0);
    for (index, room) in rooms.into_iter().enumerate() {
        let (event_ids, oldest) = {
            let data = server.state.fixture.data.lock().unwrap();
            let fixture_room = data.rooms.iter().find(|r| r.id == room).unwrap();
            let ids: HashSet<_> = fixture_room.messages[3..]
                .iter()
                .map(|m| m.message_id)
                .collect();
            assert_eq!(ids, expected[index]);
            assert_eq!(fixture_room.messages.len(), 227);
            (
                fixture_room.events[3..]
                    .iter()
                    .map(|e| (e.event_seq.0, e.event_id.to_string()))
                    .collect::<Vec<_>>(),
                fixture_room.messages[3].message_id,
            )
        };
        for client in [&alice, &bob] {
            let db = read_cache(client);
            let key = room.to_string();
            let (cursor, rows): (i64, i64) = db
                .query_row(
                    "SELECT last_event_seq,(SELECT COUNT(*) FROM messages WHERE room_id=?1)
                 FROM room_sync_state WHERE room_id=?1",
                    [&key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((cursor, rows), (227, 200));
            let seen = db.prepare("SELECT event_seq,event_id FROM recent_events WHERE room_id=?1 AND event_seq>3 ORDER BY event_seq")
                .unwrap().query_map([&key], |r| Ok((r.get(0)?,r.get(1)?))).unwrap()
                .collect::<rusqlite::Result<Vec<_>>>().unwrap();
            assert_eq!(event_ids, seen);
            assert!(client.message(room, oldest).await.unwrap().is_none());
            let matches = client
                .search(room, "burst 0 #기술_검색(7)%".into(), None)
                .await
                .unwrap();
            assert_eq!(matches.hits.len(), 8);
            assert!(matches.hits.iter().any(|m| m.message_id == oldest));
            let context = client.context(room, oldest).await.unwrap();
            assert!(context.page.messages.iter().any(|m| m.message_id == oldest));
            assert_eq!(
                db.query_row(
                    "SELECT last_event_seq FROM room_sync_state WHERE room_id=?1",
                    [&key],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                cursor
            );
        }
    }
    println!("448 message creates, 2 rooms, 2 independent SQLite databases, {concurrent_reads} concurrent reads");
    alice.logout().await.unwrap();
    bob.logout().await.unwrap();
    server.shutdown().await.unwrap();
}
