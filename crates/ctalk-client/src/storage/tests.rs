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
    for old_version in [1, 2, 3] {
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
        if old_version == 3 {
            tx.execute_batch(include_str!("directory.sql")).unwrap();
        }
        if old_version >= 2 {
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
        super::SCHEMA_VERSION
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
        import_count: 0,
        announcement: None,
        cover: None,
        multiple_polls: true,
        everyone_mentions: true,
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
async fn thread_tail_is_bounded_and_replay_does_not_restore_deleted_text() {
    use ctalk_protocol::{RoomEventBody, Thread, ThreadTarget, ThreadMessage, ThreadChange, ThreadPage, THREAD_PAGE_SIZE};
    let root = tempfile::tempdir().unwrap();
    let room = Uuid::new_v4();
    let membership = Uuid::new_v4();
    let sender = Uuid::new_v4();
    let user = Uuid::new_v4();
    let target = ThreadTarget::Announcement(Uuid::new_v4());
    let thread_id = Uuid::new_v4();
    let path = root.path().join("cache.sqlite3");
    let cache = Cache::open(path.clone(), "threads".into(), user, 200).await.unwrap();
    init(&cache, summary(room, membership, 0), 0).await;
    let mut changes = Vec::new();
    let limit = THREAD_PAGE_SIZE as i64;
    for seq in 1..=limit+1 {
        let change = ThreadChange {
            thread: Thread { thread_id, target, head_seq: Seq(seq), message_count: Seq(seq) },
            message: ThreadMessage {
                message_id: Uuid::new_v4(), seq: Seq(seq), sender_id: sender, sender_name: "Bob".into(),
                text: Some("original".into()), created_at: String::new(), edited_at: None, deleted_at: None,
            },
        };
        let mut entry = event(message(room, seq), seq);
        entry.payload = RoomEventBody::RoomUpdated {
            name: "unchanged".into(), archived: false, announcement: None, cover: None,
            thread_change: Some(Box::new(change)),
        };
        changes.push(entry);
    }
    let mut removed = changes.last().unwrap().clone();
    let RoomEventBody::RoomUpdated { thread_change: Some(delta), .. } = &mut removed.payload else {unreachable!()};
    delta.message.text = None;
    delta.message.deleted_at = Some("deleted".into());
    delta.thread.message_count = Seq(limit);
    removed.event_seq = Seq(limit+2);
    removed.event_id = Uuid::new_v4();
    let applied = cache.write(Seq(1), events(room, membership, changes)).await.unwrap();
    assert!(applied.notices.is_empty());
    assert!(cache.messages(room, None, 100).await.unwrap().is_empty());
    let old: ThreadPage = cache.thread_page(room, target).await.unwrap().unwrap();
    assert_eq!(old.messages.len(), THREAD_PAGE_SIZE);
    assert_eq!(old.next_before, Some(Seq(2)));
    cache.write(Seq(1), events(room, membership, vec![removed.clone(),removed])).await.unwrap();
    let late = cache.write(Seq(1), Change::ThreadPage(Box::new(old))).await.unwrap();
    assert!(!late.changed);
    cache.shutdown().await.unwrap();
    let cache = Cache::open(path, "threads".into(), user, 200).await.unwrap();
    let restored = cache.thread_page(room, target).await.unwrap().unwrap();
    assert!(restored.messages.last().unwrap().text.is_none());
    assert_eq!(restored.thread.message_count, Seq(limit));
    cache.observe_epoch(Seq(2));
    cache.write(Seq(2), Change::Inventory(Rooms {
        membership_version: Seq(2), rooms: vec![summary(room, Uuid::new_v4(), 0)],
    })).await.unwrap();
    assert!(cache.thread_page(room, target).await.unwrap().is_none());
    cache.shutdown().await.unwrap();
}

#[tokio::test]
async fn live_notices_target_everyone_and_ignore_replayed_or_own_reactions() {
    use crate::NoticeKind;
    use ctalk_protocol::MentionView;

    let root = tempfile::tempdir().unwrap();
    let owner = Uuid::new_v4();
    let room = Uuid::new_v4();
    let member = Uuid::new_v4();
    let cache = Cache::open(
        root.path().join("notice.sqlite3"),
        "scope".into(),
        owner,
        200,
    )
    .await
    .unwrap();
    init(&cache, summary(room, member, 0), 0).await;
    let mut all = message(room, 1);
    all.text = Some("@everyone".into());
    all.mentions.push(MentionView {
        user_id: Uuid::nil(),
        start: 0,
        end: 9,
    });
    let sender = all.sender_id;
    let result = cache
        .write(Seq(1), events(room, member, vec![event(all, 1)]))
        .await
        .unwrap();
    assert_eq!(result.notices[0].kind, NoticeKind::Mention);
    assert_eq!(result.notices[0].message_seq, Some(Seq(1)));

    let target = Uuid::new_v4(); // The message author is known from the event even when its body has been evicted.
    let reaction = |seq, actor| RoomEvent {
        event_id: Uuid::new_v4(),
        room_id: room,
        event_seq: Seq(seq),
        actor_user_id: Some(actor),
        command_id: None,
        occurred_at: String::new(),
        payload: RoomEventBody::ReactionChanged {
            message_id: target,
            user_id: actor,
            reaction_id: "heart".into(),
            active: true,
            target_author_id: Some(owner),
        },
    };
    let other = reaction(2, sender);
    let applied = cache
        .write(Seq(1), events(room, member, vec![other.clone()]))
        .await
        .unwrap();
    assert_eq!(applied.notices.len(), 1);
    assert_eq!(applied.notices[0].kind, NoticeKind::Reaction);
    assert!(applied.notices[0].message_seq.is_none());
    let replay = cache
        .write(
            Seq(1),
            events(room, member, vec![other, reaction(3, owner)]),
        )
        .await
        .unwrap();
    assert!(replay.notices.is_empty());
    let historical = Change::Events {
        room_id: room,
        membership_id: member,
        events: vec![reaction(4, sender)],
        read_state: None,
        live: false,
    };
    assert!(cache
        .write(Seq(1), historical)
        .await
        .unwrap()
        .notices
        .is_empty());
    cache.shutdown().await.unwrap();
}

#[tokio::test]
async fn announcement_notices_only_target_live_opt_in_updates_once() {
    use crate::NoticeKind;
    use ctalk_protocol::RoomAnnouncement;

    let root = tempfile::tempdir().unwrap();
    let user = Uuid::new_v4();
    let other = Uuid::new_v4();
    let room = Uuid::new_v4();
    let member = Uuid::new_v4();
    let cache = Cache::open(root.path().join("announcement.sqlite3"), "scope".into(), user, 200)
        .await
        .unwrap();
    init(&cache, summary(room, member, 0), 0).await;
    let pin = |seq, actor, notify| RoomEvent {
        event_id: Uuid::new_v4(),
        room_id: room,
        event_seq: Seq(seq),
        actor_user_id: Some(actor),
        command_id: None,
        occurred_at: String::new(),
        payload: RoomEventBody::RoomUpdated {
            thread_change: None,
            name: "Room".into(),
            archived: false,
            announcement: Some(RoomAnnouncement {
                text: Some("Test announcement".into()),
                announcement_id: Some(Uuid::new_v4()),
                managed: true,
                notify,
            }),
            cover: None,
        },
    };
    let incoming = pin(1, other, true);
    let seen = cache.write(Seq(1), events(room, member, vec![incoming.clone()]))
        .await.unwrap();
    let summary = cache.rooms().await.unwrap().rooms.remove(0);
    let current = summary.announcement.unwrap();
    assert_eq!(seen.notices.len(), 1);
    assert_eq!(seen.notices[0].kind, NoticeKind::Announcement(current.announcement_id.unwrap()));
    assert!(seen.notices[0].message_id.is_none());
    assert!(!current.notify);
    assert_eq!(summary.head_message_seq, Seq(0));
    assert!(cache.write(Seq(1), events(room, member, vec![incoming, pin(2, user, true), pin(3, other, false)]))
        .await.unwrap().notices.is_empty());
    let catch_up = Change::Events {
        room_id: room,
        membership_id: member,
        events: vec![pin(4, other, true)],
        read_state: None,
        live: false,
    };
    assert!(cache.write(Seq(1), catch_up).await.unwrap().notices.is_empty());
    cache.shutdown().await.unwrap();
}

#[tokio::test]
async fn room_details_preserve_legacy_updates_and_persist_clear() {
    use ctalk_protocol::{RoomAnnouncement, RoomCover};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("account.sqlite3");
    let user = Uuid::new_v4();
    let room = Uuid::new_v4();
    let member = Uuid::new_v4();
    let cache = Cache::open(path.clone(), "scope".into(), user, 200)
        .await
        .unwrap();
    init(&cache, summary(room, member, 0), 0).await;
    let updated = |sequence, payload| RoomEvent {
        event_id: Uuid::new_v4(),
        room_id: room,
        event_seq: Seq(sequence),
        actor_user_id: Some(user),
        command_id: None,
        occurred_at: "2026-12-01T00:00:00.000Z".into(),
        payload,
    };
    let details = |text, jpeg| RoomEventBody::RoomUpdated {
        thread_change: None,
        name: "fixture".into(),
        archived: false,
        announcement: Some(RoomAnnouncement { text, ..RoomAnnouncement::default() }),
        cover: Some(RoomCover { jpeg }),
    };
    let legacy = serde_json::from_str(
        r#"{"kind":"room.updated","data":{"name":"renamed","archived":false}}"#,
    )
    .unwrap();
    cache
        .write(
            Seq(1),
            events(
                room,
                member,
                vec![
                    updated(
                        1,
                        details(Some("Meeting".into()), Some("fixture-cover".into())),
                    ),
                    updated(2, legacy),
                ],
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        cache.rooms().await.unwrap().rooms[0].announcement,
        Some(RoomAnnouncement {
            text: Some("Meeting".into()),
            ..RoomAnnouncement::default()
        })
    );
    assert_eq!(
        cache.rooms().await.unwrap().rooms[0].cover,
        Some(RoomCover {
            jpeg: Some("fixture-cover".into())
        })
    );

    let mut latest = summary(room, member, 4);
    latest.name = "Latest room name".into();
    latest.announcement = Some(RoomAnnouncement { text: None, ..RoomAnnouncement::default() });
    latest.cover = Some(RoomCover { jpeg: None });
    cache
        .write(
            Seq(1),
            Change::Inventory(Rooms {
                membership_version: Seq(1),
                rooms: vec![latest],
            }),
        )
        .await
        .unwrap();
    cache
        .write(
            Seq(1),
            events(
                room,
                member,
                vec![updated(
                    3,
                    details(Some("Older".into()), Some("older-cover".into())),
                )],
            ),
        )
        .await
        .unwrap();
    cache.shutdown().await.unwrap();
    let reopened = Cache::open(path, "scope".into(), user, 200).await.unwrap();
    let rooms = reopened.rooms().await.unwrap();
    assert_eq!(rooms.rooms[0].name, "Latest room name");
    assert_eq!(rooms.rooms[0].cover, Some(RoomCover { jpeg: None }));
    assert_eq!(
        rooms.rooms[0].announcement,
        Some(RoomAnnouncement { text: None, ..RoomAnnouncement::default() })
    );
    reopened.shutdown().await.unwrap();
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
