use super::*;
use ctalk_client::{Policy, SessionManager};

async fn cached_at(
    client: &SessionManager,
    room: Uuid,
    target: ThreadTarget,
    at: Seq,
) -> ThreadPage {
    timeout(DEADLINE, async {
        loop {
            if let Some(page) = client.cached_thread_page(room, target).await.unwrap() {
                if page.as_of_event_seq >= at {
                    return page;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("thread event projected by native client")
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_threads(pool: PgPool) {
    use CommandBody::*;
    for name in ["alice", "bob", "carol"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let Network { api, tls, url, .. } = &network;
    let alice = login(api, "alice").await;
    let carol = login(api, "carol").await;
    let bob: Uuid = sqlx::query_scalar("SELECT user_id FROM users WHERE display_name='bob'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let at = &alice.session_token;
    let mut a = socket(url, tls, at, SUBPROTOCOL).await.unwrap();
    ready(&mut a, alice.session_id).await;
    let new_room = || RoomCreate {
        kind: RoomKind::Group,
        name: Some("group".into()),
        member_ids: vec![bob],
    };
    let rid = submit(&mut a, None, new_room()).await.room_id.unwrap();
    let other = submit(&mut a, None, new_room()).await.room_id.unwrap();
    let room = Some(rid);
    let normal = submit(&mut a, room, message("regular")).await;
    let pin = submit(
        &mut a,
        room,
        RoomAnnouncementPin {
            text: None,
            source_message_id: normal.message_id,
            notify: false,
        },
    )
    .await;
    assert_eq!(pin.outcome, Outcome::Committed);
    let initial = api.snapshot(at, rid).await.unwrap();
    let root = initial
        .room
        .announcement
        .as_ref()
        .unwrap()
        .announcement_id
        .unwrap();
    let target = ThreadTarget::Announcement(root);
    assert!(api
        .thread_page(at, rid, target, None)
        .await
        .unwrap()
        .is_none());
    let dir = tempfile::tempdir().unwrap();
    let client = || {
        SessionManager::new(
            api.clone(),
            Uuid::new_v4(),
            Policy::default(),
            dir.path().into(),
        )
    };
    let b = client();
    b.sign_in("bob".into(), PASSWORD.into()).await.unwrap();
    let inventory = synchronization::ready_client(&b).await;
    let before = inventory.rooms.iter().find(|r| r.room_id == rid).unwrap();
    let announcements = b.announcement_history(rid, None).await.unwrap();
    assert_eq!(announcements.entries[0].announcement_id, root);
    assert_eq!(announcements.entries[0].comment_count, Some(Seq(0)));
    let create = |message_id| ThreadMessageCreate {
        target,
        message_id,
        text: "first".into(),
    };
    let id = Uuid::new_v4();
    let request = command(room, create(id));
    send(&mut a, &request).await;
    let first = ack(&mut a, request.command_id).await;
    assert_eq!(first.outcome, Outcome::Committed);
    assert!(first.message_id.is_none() && first.message_seq.is_none());
    let page = cached_at(&b, rid, target, first.event_seq.unwrap()).await;
    assert_eq!(page.messages[0].text.as_deref(), Some("first"));
    assert_eq!(page.thread.head_seq, Seq(1));
    let thread_id = page.thread.thread_id;
    let announcements = b.announcement_history(rid, None).await.unwrap();
    assert_eq!(announcements.entries[0].comment_count, Some(Seq(1)));
    send(&mut a, &request).await;
    assert_eq!(
        ack(&mut a, request.command_id).await.event_id,
        first.event_id
    );
    assert_eq!(
        submit(&mut a, room, create(id)).await.error.unwrap().code,
        ErrorCode::MessageIdConflict
    );
    assert_eq!(
        submit(&mut a, Some(other), create(id))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::NotFound
    );
    assert!(matches!(
        api.thread_page(at, other, target, None).await,
        Err(ClientError::Remote(ErrorCode::NotFound))
    ));
    assert!(matches!(
        api.thread_page(&carol.session_token, rid, target, None)
            .await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    let mut outsider = socket(url, tls, &carol.session_token, SUBPROTOCOL)
        .await
        .unwrap();
    ready(&mut outsider, carol.session_id).await;
    let denied = command(room, create(id));
    send(&mut outsider, &denied).await;
    error(&mut outsider, denied.command_id, ErrorCode::RoomNotFound).await;
    let edit = || ThreadMessageEdit {
        thread_id,
        message_id: id,
        text: "edited".into(),
    };
    let delete = || ThreadMessageDelete {
        thread_id,
        message_id: id,
    };
    for body in [edit(), delete()] {
        let result = b
            .tracked_command(command(room, body), false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.error.unwrap().code, ErrorCode::Forbidden);
    }
    assert_eq!(
        submit(&mut a, Some(other), delete())
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::MessageNotFound
    );
    let edited = submit(&mut a, room, edit()).await;
    let page = cached_at(&b, rid, target, edited.event_seq.unwrap()).await;
    assert_eq!(page.messages[0].text.as_deref(), Some("edited"));
    let read = |n| ThreadReadAdvance {
        thread_id,
        last_read_seq: Seq(n),
    };
    for n in [1, 0, 2] {
        let receipt = b
            .tracked_command(command(room, read(n)), false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.outcome,
            if n == 2 {
                Outcome::Rejected
            } else {
                Outcome::Committed
            }
        );
        assert!(receipt.event_seq.is_none() && receipt.read_state.is_none());
    }
    assert_eq!(
        b.cached_thread_page(rid, target)
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        Seq(1)
    );
    assert_eq!(
        api.thread_page(at, rid, target, None)
            .await
            .unwrap()
            .unwrap()
            .last_read_seq,
        Seq(0)
    );
    let view = b.snapshot().rooms.unwrap();
    let after = view.rooms.iter().find(|r| r.room_id == rid).unwrap();
    assert_eq!(before.unread_count, after.unread_count);
    assert_eq!(before.head_message_seq, after.head_message_seq);
    assert_eq!(
        before.read_state.last_read_message_seq,
        after.read_state.last_read_message_seq
    );
    b.logout().await.unwrap();
    drop(b);
    let removed = submit(&mut a, room, delete()).await;
    assert!(removed.event_seq.is_some());
    assert_eq!(
        submit(&mut a, room, edit()).await.error.unwrap().code,
        ErrorCode::MessageNotFound
    );
    let unpin = submit(
        &mut a,
        room,
        RoomAnnouncementUnpin {
            announcement_id: root,
        },
    )
    .await;
    assert_eq!(unpin.outcome, Outcome::Committed);
    let b = client();
    b.sign_in("bob".into(), PASSWORD.into()).await.unwrap();
    synchronization::ready_client(&b).await;
    let restored = cached_at(&b, rid, target, removed.event_seq.unwrap()).await;
    assert!(restored.messages[0].text.is_none());
    assert_eq!(restored.thread.message_count, Seq(0));
    assert_eq!(restored.last_read_seq, Seq(1));
    let announcements = b.announcement_history(rid, None).await.unwrap();
    assert!(!announcements.entries[0].active);
    assert_eq!(announcements.entries[0].comment_count, Some(Seq(0)));
    let posted = b
        .tracked_command(command(room, create(Uuid::new_v4())), false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(posted.outcome, Outcome::Committed);
    let received = event(&mut a, posted.command_id).await.1;
    assert!(
        matches!(received.payload,RoomEventBody::RoomUpdated{thread_change:Some(change),..} if change.message.seq==Seq(2))
    );
    let page = b.thread_page(rid, target, None).await.unwrap().unwrap();
    assert_eq!(page.last_read_seq, Seq(1));
    assert_eq!(page.thread.thread_id, thread_id);
    assert_eq!(page.thread.message_count, Seq(1));
    assert_eq!(page.messages[1].sender_id, bob);
    let old = b
        .thread_page(rid, target, Some(Seq(2)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.messages.len(), 1);
    assert!(old.messages[0].deleted_at.is_some());
    let final_room = api.snapshot(at, rid).await.unwrap();
    assert_eq!(
        final_room.room.head_message_seq,
        initial.room.head_message_seq
    );
    assert_eq!(final_room.messages.len(), 1);
    b.logout().await.unwrap();
    for _ in 0..THREAD_PAGE_SIZE {
        let receipt = submit(&mut a, room, create(Uuid::new_v4())).await;
        assert_eq!(receipt.outcome, Outcome::Committed);
    }
    let tail = api
        .thread_page(at, rid, target, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tail.messages.len(), THREAD_PAGE_SIZE);
    assert_eq!(tail.next_before, Some(Seq(3)));
    let first_page = api
        .thread_page(at, rid, target, tail.next_before)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_page.messages.len(), 2);
    assert!(first_page.next_before.is_none());
    let bob_login = login(api, "bob").await;
    let token = &bob_login.session_token;
    let remove = RoomMembersSet {
        add_user_ids: vec![],
        remove_user_ids: vec![bob],
    };
    assert_eq!(
        submit(&mut a, room, remove).await.outcome,
        Outcome::Committed
    );
    assert!(matches!(
        api.thread_page(token, rid, target, None).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    let add = RoomMembersSet {
        add_user_ids: vec![bob],
        remove_user_ids: vec![],
    };
    assert_eq!(submit(&mut a, room, add).await.outcome, Outcome::Committed);
    let rejoined = api
        .thread_page(token, rid, target, None)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(rejoined.membership_id, page.membership_id);
    assert_eq!(rejoined.last_read_seq, Seq(0));
    drop(a);
    drop(outsider);
    network.stop().await;
}
