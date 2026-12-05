use super::*;

#[cfg(windows)]
#[tokio::test]
async fn opens_and_reuses_cache_past_windows_path_limit() {
    let root = tempfile::tempdir().unwrap();
    let path = root
        .path()
        .join("profile-".repeat(16))
        .join("directory-".repeat(14))
        .join("account.sqlite3");
    assert!(path.as_os_str().len() > 260);
    let user = Uuid::new_v4();
    let cache = Cache::open(path.clone(), "fixture".into(), user, 200)
        .await
        .unwrap();
    let snapshot = DirectorySnapshot {
        organizations: vec![],
        members: vec![ctalk_protocol::DirectoryMember {
            user: ctalk_protocol::UserView {
                user_id: user,
                display_name: "Directory fixture".into(),
                role: ctalk_protocol::Role::User,
            },
            profile: ctalk_protocol::UserProfile::default(),
            avatar_jpeg: None,
        }],
    };
    cache
        .write_directory("\"fixture\"".into(), snapshot.clone())
        .await
        .unwrap();
    assert_eq!(
        cache.directory().await.unwrap(),
        Some(("\"fixture\"".into(), snapshot.clone()))
    );
    cache.shutdown().await.unwrap();

    let cache = Cache::open(path, "fixture".into(), user, 200)
        .await
        .unwrap();
    assert_eq!(
        cache.directory().await.unwrap(),
        Some(("\"fixture\"".into(), snapshot))
    );
    cache.shutdown().await.unwrap();
}

#[tokio::test]
async fn upgrades_cache_and_preserves_history_and_cursor() {
    for old_version in [1, 2] {
        verify_upgrade(old_version).await;
    }
}

async fn verify_upgrade(old_version: i64) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("account.sqlite3");
    let user = Uuid::new_v4();
    let room_id = Uuid::new_v4();
    let room = summary(room_id, Uuid::new_v4(), 1);
    let original = message(room_id, 1);
    {
        let mut db = Connection::open(&path).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute_batch(include_str!("schema.sql")).unwrap();
        if old_version == 2 {
            tx.execute_batch("ALTER TABLE pending_messages ADD COLUMN receipt TEXT;")
                .unwrap();
        }
        tx.pragma_update(None, "user_version", old_version).unwrap();
        tx.execute(
            "INSERT INTO local_settings VALUES ('account',?1),('membership_version','1')",
            [format!("fixture:{user}")],
        )
        .unwrap();
        super::projection::save_room(&tx, &room).unwrap();
        tx.execute(
            "INSERT INTO room_sync_state VALUES (?1,1)",
            [room_id.to_string()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO messages VALUES (?1,?2,1,?3)",
            (
                room_id.to_string(),
                original.message_id.to_string(),
                serde_json::to_string(&original).unwrap(),
            ),
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let cache = Cache::open(path.clone(), "fixture".into(), user, 200)
        .await
        .unwrap();
    assert_eq!(
        cache.messages(room_id, None, 10).await.unwrap()[0].message_id,
        original.message_id
    );
    assert_eq!(cache.cursors().await.unwrap()[0].after_event_seq, Seq(1));
    assert!(cache
        .pending(Some(room_id), false)
        .await
        .unwrap()
        .is_empty());
    assert!(cache.directory().await.unwrap().is_none());
    let directory = DirectorySnapshot {
        organizations: vec![],
        members: vec![ctalk_protocol::DirectoryMember {
            user: ctalk_protocol::UserView {
                user_id: user,
                display_name: "Directory fixture".into(),
                role: ctalk_protocol::Role::User,
            },
            profile: ctalk_protocol::UserProfile::default(),
            avatar_jpeg: None,
        }],
    };
    cache.observe_epoch(Seq(2));
    assert!(
        cache
            .write_directory("\"fixture\"".into(), directory.clone())
            .await
            .unwrap()
            .changed
    );
    assert!(
        !cache
            .write_directory("\"fixture\"".into(), directory.clone())
            .await
            .unwrap()
            .changed
    );
    cache.shutdown().await.unwrap();
    assert_eq!(
        Connection::open(&path)
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        3
    );
    let cache = Cache::open(path, "fixture".into(), user, 200)
        .await
        .unwrap();
    assert_eq!(
        cache.directory().await.unwrap(),
        Some(("\"fixture\"".into(), directory))
    );
    assert_eq!(cache.cursors().await.unwrap()[0].after_event_seq, Seq(1));
    cache.shutdown().await.unwrap();
}
use ctalk_protocol::{CacheRange, MessageKind, ReadState, RoomEventBody, RoomKind, RoomSummary};

fn summary(room_id: Uuid, membership_id: Uuid, head: i64) -> RoomSummary {
    RoomSummary {
        room_id,
        membership_id,
        kind: RoomKind::Group,
        self_chat: false,
        member_reads: None,
        name: "fixture".into(),
        head_event_seq: Seq(head),
        head_message_seq: Seq(head),
        archived: false,
        read_state: ReadState {
            room_id,
            membership_id,
            last_read_message_seq: Seq(0),
        },
        unread_count: 0,
    }
}

fn message(room_id: Uuid, seq: i64) -> MessageView {
    MessageView {
        room_id,
        message_id: Uuid::new_v4(),
        message_seq: Seq(seq),
        sender_id: Uuid::new_v4(),
        kind: MessageKind::Text,
        system: false,
        imported_byline: None,
        created_at: "2026-12-01T00:00:00.000Z".into(),
        edited_at: None,
        deleted_at: None,
        text: Some(format!("m{seq}")),
        reply_to_message_id: None,
        mentions: vec![],
        reactions: vec![],
        poll: None,
        attachments: vec![],
    }
}
fn event(message: MessageView, seq: i64) -> RoomEvent {
    RoomEvent {
        event_id: Uuid::new_v4(),
        room_id: message.room_id,
        event_seq: Seq(seq),
        actor_user_id: Some(message.sender_id),
        command_id: None,
        occurred_at: message.created_at.clone(),
        payload: RoomEventBody::MessageCreated { message },
    }
}
async fn init(cache: &Cache, room: RoomSummary, seq: i64) {
    cache.observe_epoch(Seq(1));
    cache
        .write(
            Seq(1),
            Change::Inventory(Rooms {
                membership_version: Seq(1),
                rooms: vec![room.clone()],
            }),
        )
        .await
        .unwrap();
    let messages = (1..=seq).map(|seq| message(room.room_id, seq)).collect();
    cache
        .write(
            Seq(1),
            Change::Snapshot(
                Box::new(RoomSnapshot {
                    membership_version: Seq(1),
                    room,
                    snapshot_event_seq: Seq(seq),
                    members: vec![],
                    messages,
                    covered_range: (seq > 0).then_some(CacheRange {
                        start_message_seq: Seq(1),
                        end_message_seq: Seq(seq),
                    }),
                }),
                false,
            ),
        )
        .await
        .unwrap();
}
fn events(room_id: Uuid, membership_id: Uuid, events: Vec<RoomEvent>) -> Change {
    Change::Events {
        room_id,
        membership_id,
        events,
        read_state: None,
        live: true,
    }
}

#[tokio::test]
async fn failed_batch_rolls_back_messages_and_cursor_then_reopens_at_last_commit() {
    let root = tempfile::tempdir().unwrap();
    let legacy_path = root.path().join("moa.sqlite3");
    Connection::open(&legacy_path).unwrap().execute_batch(
        "PRAGMA user_version=3; CREATE TABLE messages(text); INSERT INTO messages VALUES('MOA fixture');"
    ).unwrap();
    let legacy = fs::read(&legacy_path).unwrap();
    assert!(matches!(
        Cache::open(legacy_path.clone(), "scope".into(), Uuid::new_v4(), 200).await,
        Err(StoreError::Invalid)
    ));
    assert_eq!(fs::read(&legacy_path).unwrap(), legacy);
    let path = root.path().join("account.sqlite3");
    let user = Uuid::new_v4();
    let room = Uuid::new_v4();
    let member = Uuid::new_v4();
    let cache = Cache::open(path.clone(), "scope".into(), user, 200)
        .await
        .unwrap();
    init(&cache, summary(room, member, 0), 0).await;
    let first = event(message(room, 1), 1);
    let invalid = event(message(room, 1), 2); // duplicate message sequence under a different message ID
    let result = cache
        .write(Seq(1), events(room, member, vec![first.clone(), invalid]))
        .await;
    assert!(matches!(result, Err(StoreError::Database)));
    assert_eq!(cache.cursors().await.unwrap()[0].after_event_seq, Seq(0));
    assert!(cache.messages(room, None, 100).await.unwrap().is_empty());
    let mut blocker = Connection::open(&path).unwrap();
    let transaction = blocker
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    transaction
        .execute(
            "INSERT INTO local_settings VALUES('before_commit','fixture')",
            [],
        )
        .unwrap();
    let queued = {
        let cache = cache.clone();
        let first = first.clone();
        tokio::spawn(async move { cache.write(Seq(1), events(room, member, vec![first])).await })
    };
    let rows = tokio::time::timeout(Duration::from_millis(350), cache.messages(room, None, 100))
        .await
        .unwrap()
        .unwrap();
    assert!(rows.is_empty());
    assert!(!queued.is_finished());
    transaction.rollback().unwrap();
    queued.await.unwrap().unwrap();
    cache.shutdown().await.unwrap();
    assert!(matches!(
        Cache::open(path.clone(), "scope".into(), Uuid::new_v4(), 200).await,
        Err(StoreError::Invalid)
    ));
    let reopened = Cache::open(path, "scope".into(), user, 200).await.unwrap();
    assert_eq!(reopened.cursors().await.unwrap()[0].after_event_seq, Seq(1));
    assert_eq!(reopened.messages(room, None, 100).await.unwrap().len(), 1);
    assert!(
        !reopened
            .write(Seq(1), events(room, member, vec![first]))
            .await
            .unwrap()
            .changed
    );
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn trims_cache_independently_and_rejects_stale_pages_and_old_memberships() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("account.sqlite3");
    let room = Uuid::new_v4();
    let member = Uuid::new_v4();
    let cache = Cache::open(path.clone(), "scope".into(), Uuid::new_v4(), 2)
        .await
        .unwrap();
    init(&cache, summary(room, member, 1), 1).await;
    let next = event(message(room, 2), 2);
    let extra = event(message(room, 3), 3);
    assert!(
        cache
            .write(Seq(1), events(room, member, vec![extra.clone()]))
            .await
            .unwrap()
            .gap
    );
    assert_eq!(cache.cursors().await.unwrap()[0].after_event_seq, Seq(1));
    cache
        .write(Seq(1), events(room, member, vec![next, extra]))
        .await
        .unwrap();
    let data = cache.messages(room, None, 100).await.unwrap();
    assert_eq!(
        data.iter().map(|m| m.message_seq.0).collect::<Vec<_>>(),
        [2, 3]
    );
    let range: (i64, i64) = Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT start_message_seq,end_message_seq FROM room_cache_ranges",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(range, (2, 3));
    assert_eq!(cache.cursors().await.unwrap()[0].after_event_seq, Seq(3));
    let stale = cache
        .write(
            Seq(1),
            Change::Page(Box::new(MessagePage {
                room_id: room,
                membership_id: member,
                as_of_event_seq: Seq(2),
                messages: vec![],
                covered_range: None,
                next_before_message_seq: None,
                next_after_message_seq: None,
            })),
        )
        .await;
    assert!(matches!(stale, Err(StoreError::Stale)));
    cache.observe_epoch(Seq(2));
    cache
        .write(
            Seq(2),
            Change::Inventory(Rooms {
                membership_version: Seq(2),
                rooms: vec![summary(room, Uuid::new_v4(), 3)],
            }),
        )
        .await
        .unwrap();
    assert!(
        !cache
            .write(
                Seq(2),
                events(room, member, vec![event(message(room, 4), 4)])
            )
            .await
            .unwrap()
            .changed
    );
    assert!(cache.messages(room, None, 100).await.unwrap().is_empty());
    assert!(cache.cursors().await.unwrap().is_empty());
    cache.shutdown().await.unwrap();
}
