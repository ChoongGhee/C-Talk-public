use super::*;
use ctalk_client::{Phase, Policy, SessionManager};

fn cursor(room: &RoomSummary, after: i64, limit: Option<usize>) -> RoomCursor {
    RoomCursor {
        room_id: room.room_id,
        membership_id: room.membership_id,
        after_event_seq: Seq(after),
        limit,
    }
}

pub(super) async fn ready_client(client: &SessionManager) -> Rooms {
    let mut updates = client.subscribe();
    let snapshot = timeout(
        DEADLINE,
        updates.wait_for(|view| matches!(view.phase, Phase::Ready | Phase::Blocked | Phase::Ended)),
    )
    .await
    .expect("native client readiness")
    .unwrap();
    assert_eq!(snapshot.phase, Phase::Ready, "{:?}", snapshot.reason);
    snapshot.rooms.clone().unwrap()
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_sync_search_and_native_cache(pool: PgPool) {
    let mut ids = Vec::new();
    for login in ["alice", "bob", "carol"] {
        ids.push(
            auth::create_user(&pool, login, login, PASSWORD, Role::User)
                .await
                .unwrap(),
        );
    }
    let network = network(&pool).await;
    let Network {
        api, app, url, tls, ..
    } = &network;
    let login = |name: &str| {
        let api = api.clone();
        let input = LoginRequest {
            login: name.into(),
            password: PASSWORD.into(),
            client_instance_id: Uuid::new_v4(),
        };
        async move { api.login(&input).await.unwrap() }
    };
    let alice = login("alice").await;
    let carol = login("carol").await;
    let at = &alice.session_token;
    let ct = &carol.session_token;
    let mut a = socket(url, tls, at, SUBPROTOCOL).await.unwrap();
    ready(&mut a, alice.session_id).await;
    let created = submit(
        &mut a,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("동기화".into()),
            member_ids: vec![ids[1]],
        },
    )
    .await;
    assert_eq!(created.outcome, Outcome::Committed);
    let room = created.room_id.unwrap();
    let direct = submit(
        &mut a,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Direct,
            name: None,
            member_ids: vec![ids[1]],
        },
    )
    .await
    .room_id
    .unwrap();
    let original = submit(&mut a, Some(room), message("기술 #API_42(한글)% ÉTAT"))
        .await
        .message_id
        .unwrap();
    let unrelated = submit(&mut a, Some(room), message("기술 #APIx42(한글)Z"))
        .await
        .message_id
        .unwrap();
    let recent = submit(&mut a, Some(room), message("기술 #api_42(한글)% état"))
        .await
        .message_id
        .unwrap();
    let other = submit(&mut a, Some(direct), message("기술 #api_42(한글)%"))
        .await
        .message_id
        .unwrap();
    let reaction = |active| CommandBody::ReactionSet {
        message_id: original,
        reaction_id: "thumbs_up".into(),
        active,
    };
    assert!(submit(&mut a, Some(room), reaction(true))
        .await
        .event_id
        .is_some());

    // A pre-STEP 10 text row has NULL in its newly added search key.
    sqlx::query("UPDATE messages SET search_text=NULL WHERE room_id=$1 AND message_id=$2")
        .bind(room)
        .bind(original)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(crate::search::backfill(&pool).await.unwrap(), 1);
    assert_eq!(crate::search::backfill(&pool).await.unwrap(), 0);
    let results = api
        .search(at, room, "  기술 #Api_42(한글)%  ", None)
        .await
        .unwrap();
    assert_eq!(
        results
            .hits
            .iter()
            .map(|hit| hit.message_id)
            .collect::<Vec<_>>(),
        [recent, original]
    );
    assert_eq!(
        api.search(at, room, "e\u{301}tat", None)
            .await
            .unwrap()
            .hits
            .len(),
        2
    );
    assert_eq!(api.search(at, room, "#", None).await.unwrap().hits.len(), 3);
    assert_eq!(api.search(at, room, "_", None).await.unwrap().hits.len(), 2);
    assert_eq!(
        api.search(at, direct, "기술", None).await.unwrap().hits[0].message_id,
        other
    );
    let first: SearchResult = decode(
        call(
            app,
            Method::GET,
            &format!("/api/v1/rooms/{room}/messages/search?q=%25&limit=1"),
            Some(at),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(first.hits[0].message_id, recent);
    let second = api
        .search(at, room, "%", first.next_before_message_seq)
        .await
        .unwrap();
    assert_eq!(
        second
            .hits
            .iter()
            .map(|hit| hit.message_id)
            .collect::<Vec<_>>(),
        [original]
    );
    assert!(matches!(
        api.search(ct, room, "기술", None).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    assert!(matches!(
        api.context(ct, room, original).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    assert!(matches!(
        api.context(at, room, other).await,
        Err(ClientError::Remote(ErrorCode::MessageNotFound))
    ));

    let inventory = api.rooms(at).await.unwrap();
    let summary = inventory.rooms.iter().find(|r| r.room_id == room).unwrap();
    let dm = inventory
        .rooms
        .iter()
        .find(|r| r.room_id == direct)
        .unwrap();
    let snap = api.snapshot(at, room).await.unwrap();
    assert_eq!(snap.snapshot_event_seq, summary.head_event_seq);
    assert_eq!(snap.messages[0].message_id, original);
    assert_eq!(snap.messages[0].reactions[0].user_ids, [ids[0]]);
    assert_eq!(snap.members.len(), 2);
    let path = format!("/api/v1/rooms/{room}/messages");
    let page: MessagePage = decode(
        call(
            app,
            Method::GET,
            &format!("{path}?beforeMessageSeq=3&limit=1"),
            Some(at),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(page.messages[0].message_id, unrelated);
    assert_eq!(
        (page.next_before_message_seq, page.next_after_message_seq),
        (Some(Seq(2)), Some(Seq(2)))
    );
    let ctx: MessageContext = decode(
        call(
            app,
            Method::GET,
            &format!("{path}/{unrelated}/context?before=1&after=0"),
            Some(at),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        ctx.page
            .messages
            .iter()
            .map(|row| row.message_id)
            .collect::<Vec<_>>(),
        [original, unrelated]
    );
    assert_eq!(ctx.page.covered_range.unwrap().end_message_seq, Seq(2));
    assert_eq!(
        api.newer(at, room, Seq(2)).await.unwrap().messages[0].message_id,
        recent
    );
    for query in [
        "beforeMessageSeq=3&afterMessageSeq=1",
        "beforeMessageSeq=03",
        "limit=101",
    ] {
        assert_eq!(
            call(app, Method::GET, &format!("{path}?{query}"), Some(at), None)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }

    let batch = |rooms| BatchSyncRequest {
        membership_version: inventory.membership_version,
        rooms,
    };
    let both = api
        .sync(
            at,
            &batch(vec![cursor(dm, 0, Some(1)), cursor(summary, 0, Some(2))]),
        )
        .await
        .unwrap();
    assert!(
        matches!(&both.rooms[0],SyncRoomResult::Ok{room_id,events,through_event_seq,next_after_event_seq,has_more:true,..}
        if *room_id==direct && *through_event_seq==Seq(2) && *next_after_event_seq==Seq(1) && events.len()==1)
    );
    assert!(
        matches!(&both.rooms[1],SyncRoomResult::Ok{room_id,events,next_after_event_seq,has_more:true,..}
        if *room_id==room && *next_after_event_seq==Seq(2) && events.iter().map(|event|event.event_seq.0).eq(1..=2))
    );
    let changed = api
        .sync(
            at,
            &BatchSyncRequest {
                membership_version: Seq(0),
                rooms: vec![cursor(summary, 0, None)],
            },
        )
        .await
        .unwrap();
    assert!(changed.inventory_changed && changed.rooms.is_empty());
    let outsider = api
        .sync(
            ct,
            &BatchSyncRequest {
                membership_version: Seq(0),
                rooms: vec![cursor(summary, 0, None)],
            },
        )
        .await
        .unwrap();
    assert!(
        matches!(outsider.rooms.as_slice(),[SyncRoomResult::Revoked {room_id}] if *room_id==room)
    );
    let wrong = RoomCursor {
        membership_id: Uuid::new_v4(),
        ..cursor(summary, 1, None)
    };
    let denied = api.sync(at, &batch(vec![wrong])).await.unwrap();
    assert!(matches!(
        denied.rooms.as_slice(),
        [SyncRoomResult::Revoked { .. }]
    ));
    assert!(matches!(
        api.sync(
            at,
            &batch(vec![cursor(summary, 0, None), cursor(summary, 1, None)])
        )
        .await,
        Err(ClientError::Remote(ErrorCode::InvalidRequest))
    ));
    let ahead = api
        .sync(at, &batch(vec![cursor(summary, i64::MAX, None)]))
        .await
        .unwrap();
    assert!(matches!(
        ahead.rooms.as_slice(),
        [SyncRoomResult::SnapshotRequired {
            reason: SnapshotReason::CursorAhead,
            ..
        }]
    ));

    let directory = tempfile::tempdir().unwrap();
    let b = SessionManager::new(
        api.clone(),
        Uuid::new_v4(),
        Policy::default(),
        directory.path().into(),
    );
    b.sign_in("bob".into(), PASSWORD.into()).await.unwrap();
    ready_client(&b).await;
    let initial = b.message(room, original).await.unwrap().unwrap();
    assert_eq!(initial.reactions.len(), 1);
    b.logout().await.unwrap();
    let edit = submit(
        &mut a,
        Some(room),
        CommandBody::MessageEdit {
            message_id: original,
            text: "편집 #새키_2026%".into(),
            mentions: vec![],
        },
    )
    .await;
    assert!(edit.event_id.is_some());
    let cancelled = submit(&mut a, Some(room), reaction(false)).await;
    let delta = api
        .sync(
            at,
            &batch(vec![cursor(summary, summary.head_event_seq.0, None)]),
        )
        .await
        .unwrap();
    assert!(
        matches!(&delta.rooms[0],SyncRoomResult::Ok{events,has_more:false,..}
        if events.len()==2 && events[0].event_id==edit.event_id.unwrap() && events[1].event_id==cancelled.event_id.unwrap())
    );
    b.sign_in("bob".into(), PASSWORD.into()).await.unwrap();
    ready_client(&b).await;
    let recovered = b.message(room, original).await.unwrap().unwrap();
    assert_eq!(recovered.text.as_deref(), Some("편집 #새키_2026%"));
    assert!(recovered.reactions.is_empty());
    assert_eq!(
        api.search(at, room, "api_42", None)
            .await
            .unwrap()
            .hits
            .len(),
        1
    );
    b.logout().await.unwrap();

    let latest = submit(&mut a, Some(room), message("보존 범위 이동 후 Snapshot")).await;
    let head = latest.event_seq.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM room_events WHERE room_id=$1 AND event_seq<$2")
        .bind(room)
        .bind(head.0)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE rooms SET min_retained_event_seq=$2 WHERE room_id=$1")
        .bind(room)
        .bind(head.0)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let expired = api
        .sync(
            at,
            &batch(vec![cursor(summary, summary.head_event_seq.0, None)]),
        )
        .await
        .unwrap();
    assert!(matches!(
        &expired.rooms[0],
        SyncRoomResult::SnapshotRequired {
            reason: SnapshotReason::CursorExpired,
            ..
        }
    ));
    let boundary = api
        .sync(at, &batch(vec![cursor(summary, head.0 - 1, None)]))
        .await
        .unwrap();
    assert!(
        matches!(&boundary.rooms[0],SyncRoomResult::Ok{events,has_more:false,..} if events.len()==1 && events[0].event_seq==head)
    );
    // Leave the retention floor in place but hide a persisted event. The server must not advance this cursor.
    sqlx::query("UPDATE room_events SET kind='future.event' WHERE room_id=$1 AND event_seq=$2")
        .bind(room)
        .bind(head.0)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        api.sync(at, &batch(vec![cursor(summary, head.0 - 1, None)]))
            .await,
        Err(ClientError::Remote(ErrorCode::Unavailable))
    ));
    sqlx::query("UPDATE room_events SET kind='message.created' WHERE room_id=$1 AND event_seq=$2")
        .bind(room)
        .bind(head.0)
        .execute(&pool)
        .await
        .unwrap();
    b.sign_in("bob".into(), PASSWORD.into()).await.unwrap();
    let restored = ready_client(&b).await;
    assert_eq!(
        restored
            .rooms
            .iter()
            .find(|r| r.room_id == room)
            .unwrap()
            .head_event_seq,
        head
    );
    assert!(b
        .message(room, latest.message_id.unwrap())
        .await
        .unwrap()
        .is_some());
    b.logout().await.unwrap();

    let bob = login("bob").await;
    let bt = &bob.session_token;
    let prior = api.rooms(bt).await.unwrap();
    let old = prior.rooms.iter().find(|r| r.room_id == room).unwrap();
    assert!(submit(
        &mut a,
        Some(room),
        CommandBody::RoomMembersSet {
            add_user_ids: vec![],
            remove_user_ids: vec![ids[1]]
        }
    )
    .await
    .event_id
    .is_some());
    assert!(matches!(
        api.snapshot(bt, room).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    assert!(matches!(
        api.search(bt, room, "새키", None).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    assert!(submit(
        &mut a,
        Some(room),
        CommandBody::RoomMembersSet {
            add_user_ids: vec![ids[1]],
            remove_user_ids: vec![]
        }
    )
    .await
    .event_id
    .is_some());
    let after = api.rooms(bt).await.unwrap();
    let stale = api
        .sync(
            bt,
            &BatchSyncRequest {
                membership_version: after.membership_version,
                rooms: vec![cursor(old, head.0, None)],
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        stale.rooms.as_slice(),
        [SyncRoomResult::Revoked { .. }]
    ));

    let deleted = submit(
        &mut a,
        Some(room),
        CommandBody::MessageDelete {
            message_id: original,
        },
    )
    .await;
    assert!(deleted.event_id.is_some());
    assert!(api
        .search(at, room, "새키", None)
        .await
        .unwrap()
        .hits
        .is_empty());
    let tombstone = api.context(at, room, original).await.unwrap();
    assert!(tombstone
        .page
        .messages
        .iter()
        .any(|m| m.message_id == original && m.kind == MessageKind::Deleted && m.text.is_none()));
    drop(a);
    network.stop().await;
}
