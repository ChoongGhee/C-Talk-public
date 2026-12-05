use super::*;
use ctalk_client::{Phase, Policy, SessionManager};

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_away_presence_is_shared_and_survives_reconnect(pool: PgPool) {
    for name in ["active-member", "observer", "legacy"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let local = tempfile::tempdir().unwrap();
    let make_client = |name| {
        SessionManager::new(
            network.api.clone(),
            Uuid::new_v4(),
            Policy::default(),
            local.path().join(name),
        )
    };
    let member = make_client("member");
    member
        .sign_in("active-member".into(), PASSWORD.into())
        .await
        .unwrap();
    let mut member_view = member.subscribe();
    timeout(DEADLINE, member_view.wait_for(|s| s.phase == Phase::Ready))
        .await
        .unwrap()
        .unwrap();
    let member_id = member.snapshot().user.unwrap().user_id;
    let member_session = member.snapshot().session_id.unwrap();
    let legacy = login(&network.api, "legacy").await;
    let mut legacy_socket = socket(
        &network.url,
        &network.tls,
        &legacy.session_token,
        SUBPROTOCOL,
    )
    .await
    .unwrap();
    ready(&mut legacy_socket, legacy.session_id).await;
    member.set_away(member_session, true).await;
    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all_fields = "camelCase")]
    enum LegacyFrame {
        #[serde(rename = "presence.changed")]
        PresenceChanged { user_id: Uuid, online: bool },
    }
    let frame = timeout(DEADLINE, legacy_socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(wire) = frame else {
        panic!("expected presence update")
    };
    let LegacyFrame::PresenceChanged { user_id, online } = serde_json::from_str(&wire).unwrap();
    assert_eq!(user_id, member_id);
    assert!(online, "a legacy peer still sees an away user as online");
    timeout(
        DEADLINE,
        member_view.wait_for(|s| s.away_user_ids.contains(&member_id)),
    )
    .await
    .unwrap()
    .unwrap();

    let observer = make_client("observer");
    observer
        .sign_in("observer".into(), PASSWORD.into())
        .await
        .unwrap();
    let mut observed = observer.subscribe();
    let initial = timeout(DEADLINE, observed.wait_for(|s| s.phase == Phase::Ready))
        .await
        .unwrap()
        .unwrap();
    assert!(initial.away_user_ids.contains(&member_id));
    assert!(initial.online_user_ids.contains(&member_id));
    drop(initial);
    next(&mut legacy_socket, |frame| {
        matches!(&frame, ServerFrame::PresenceChanged { online: true, .. }).then_some(frame)
    })
    .await;

    member.revalidate_after_resume();
    timeout(
        DEADLINE,
        member_view.wait_for(|s| s.phase == Phase::Reconnecting),
    )
    .await
    .unwrap()
    .unwrap();
    let reconnected = timeout(DEADLINE, member_view.wait_for(|s| s.phase == Phase::Ready))
        .await
        .unwrap()
        .unwrap();
    assert!(reconnected.away_user_ids.contains(&member_id));
    drop(reconnected);
    assert!(timeout(Duration::from_millis(160), legacy_socket.next())
        .await
        .is_err());

    member.set_away(Uuid::new_v4(), false).await;
    assert!(timeout(Duration::from_millis(160), legacy_socket.next())
        .await
        .is_err());

    member.set_away(member_session, false).await;
    timeout(
        DEADLINE,
        observed.wait_for(|s| {
            s.online_user_ids.contains(&member_id) && !s.away_user_ids.contains(&member_id)
        }),
    )
    .await
    .unwrap()
    .unwrap();
    member.set_away(member_session, true).await;
    timeout(
        DEADLINE,
        observed.wait_for(|s| s.away_user_ids.contains(&member_id)),
    )
    .await
    .unwrap()
    .unwrap();
    member.logout().await.unwrap();
    let offline = timeout(
        DEADLINE,
        observed.wait_for(|s| !s.online_user_ids.contains(&member_id)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!offline.away_user_ids.contains(&member_id));
    drop(offline);
    observer.logout().await.unwrap();
    drop(legacy_socket);
    network.stop().await;
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_read_cursors_and_presence_contract(pool: PgPool) {
    for name in ["read-owner", "reader", "directory-peer"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let Network { api, url, tls, .. } = &network;
    let author = login(api, "read-owner").await;
    let reader = login(api, "reader").await;
    let other = login(api, "directory-peer").await;
    let rt = &reader.session_token;
    let mut a = socket_with_reads(url, tls, &author.session_token, SUBPROTOCOL, true)
        .await
        .unwrap();
    ready(&mut a, author.session_id).await;
    let mut b = socket(url, tls, rt, SUBPROTOCOL).await.unwrap();
    ready(&mut b, reader.session_id).await;
    let mut outsider = socket_with_reads(url, tls, &other.session_token, SUBPROTOCOL, true)
        .await
        .unwrap();
    let ServerFrame::Ready {
        online_user_ids, ..
    } = next(&mut outsider, Some).await
    else {
        panic!("expected ready");
    };
    assert!(
        online_user_ids.contains(&reader.user.user_id),
        "presence is visible in the directory before joining a room"
    );
    let created = submit(
        &mut a,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("Read test".into()),
            member_ids: vec![reader.user.user_id],
        },
    )
    .await;
    let room = created.room_id.unwrap();
    submit(&mut a, Some(room), message("First unread")).await;
    submit(&mut a, Some(room), message("Second unread")).await;
    let read = submit(
        &mut b,
        Some(room),
        CommandBody::ReadAdvance {
            last_read_message_seq: Seq(1),
        },
    )
    .await;
    assert_eq!(read.unread_count, Some(1));
    assert_eq!(read.read_head_message_seq, Some(Seq(2)));
    assert!(read.event_seq.is_none());
    let ServerFrame::RoomReadChanged {
        membership_id,
        reader: changed,
        ..
    } = next(&mut a, |frame| {
        matches!(&frame, ServerFrame::RoomReadChanged { room_id, .. } if *room_id == room)
            .then_some(frame)
    })
    .await
    else {
        panic!("expected peer read cursor");
    };
    assert_eq!(Some(membership_id), created.membership_id);
    assert_eq!(changed.user_id, reader.user.user_id);
    assert_eq!(changed.last_read_message_seq, Seq(1));
    assert!(timeout(Duration::from_millis(160), outsider.next())
        .await
        .is_err());
    let stale = submit(
        &mut b,
        Some(room),
        CommandBody::ReadAdvance {
            last_read_message_seq: Seq(0),
        },
    )
    .await;
    assert_eq!(stale.read_state.unwrap().last_read_message_seq, Seq(1));
    b.close(None).await.unwrap();
    drop(b);
    // The old transport can disappear without declaring the employee offline.
    assert!(timeout(Duration::from_millis(200), outsider.next())
        .await
        .is_err());
    let mut b = socket(url, tls, rt, SUBPROTOCOL).await.unwrap();
    ready(&mut b, reader.session_id).await;
    assert_eq!(
        api.rooms(rt).await.unwrap().rooms[0]
            .read_state
            .last_read_message_seq,
        Seq(1)
    );
    assert!(timeout(Duration::from_millis(160), outsider.next())
        .await
        .is_err());
    b.close(None).await.unwrap();
    drop(b);
    tokio::time::sleep(Duration::from_secs(1)).await;
    next(&mut outsider, |frame| {
        matches!(&frame, ServerFrame::PresenceChanged { user_id, online: false, .. }
        if *user_id == reader.user.user_id)
        .then_some(frame)
    })
    .await;
    drop((a, outsider));
    network.stop().await;
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_group_owner_invite_rename_and_leave(pool: PgPool) {
    for name in ["owner", "member", "invitee"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let Network { api, url, tls, .. } = &network;
    let owner = login(api, "owner").await;
    let member = login(api, "member").await;
    let invitee = login(api, "invitee").await;
    let ot = &owner.session_token;
    let mt = &member.session_token;
    let it = &invitee.session_token;
    let mut a = socket(url, tls, ot, SUBPROTOCOL).await.unwrap();
    let mut b = socket(url, tls, mt, SUBPROTOCOL).await.unwrap();
    ready(&mut a, owner.session_id).await;
    ready(&mut b, member.session_id).await;
    let room = submit(
        &mut a,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("Initial group".into()),
            member_ids: vec![member.user.user_id],
        },
    )
    .await
    .room_id
    .unwrap();
    let rename = || CommandBody::RoomRename {
        name: "Renamed group".into(),
    };
    assert_eq!(
        submit(&mut b, Some(room), rename())
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        submit(&mut a, Some(room), rename()).await.outcome,
        Outcome::Committed
    );
    let retained = Uuid::new_v4();
    assert_eq!(
        submit(
            &mut a,
            Some(room),
            CommandBody::MessageCreate {
                message_id: retained,
                text: "Group history before invitation".into(),
                reply_to_message_id: None,
                mentions: vec![],
                attachment_ids: vec![],
            }
        )
        .await
        .outcome,
        Outcome::Committed
    );
    let invite = || CommandBody::RoomMembersSet {
        add_user_ids: vec![invitee.user.user_id],
        remove_user_ids: vec![],
    };
    assert_eq!(
        submit(&mut b, Some(room), invite())
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        submit(&mut a, Some(room), invite()).await.outcome,
        Outcome::Committed
    );
    let repeated = submit(&mut a, Some(room), invite()).await;
    assert_eq!(repeated.outcome, Outcome::Committed);
    assert!(repeated.event_id.is_none());
    let joined = api.snapshot(it, room).await.unwrap();
    assert_eq!(joined.members.len(), 3);
    assert!(joined
        .messages
        .iter()
        .any(|message| message.message_id == retained));
    assert_eq!(
        api.search(it, room, "history before", None)
            .await
            .unwrap()
            .hits[0]
            .message_id,
        retained
    );
    let departure = command(Some(room), CommandBody::RoomLeave {});
    send(&mut a, &departure).await;
    assert_eq!(
        ack(&mut a, departure.command_id).await.outcome,
        Outcome::Committed
    );
    assert!(matches!(
        api.lookup(ot, departure.command_id).await.unwrap(),
        CommandLookup::Committed { .. }
    ));
    assert!(matches!(
        api.snapshot(ot, room).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    let current = api.snapshot(mt, room).await.unwrap();
    assert_eq!(current.room.name, "Renamed group");
    assert_eq!(current.members.len(), 2);
    assert!(current
        .members
        .iter()
        .any(|m| m.user_id == member.user.user_id && matches!(m.room_role, RoomRole::Owner)));
    let notices = current
        .messages
        .iter()
        .filter(|message| message.system)
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 3);
    assert_eq!(current.room.unread_count, 1);
    let attempt = submit(
        &mut b,
        Some(room),
        CommandBody::MessageDelete {
            message_id: notices[2].message_id,
        },
    )
    .await;
    assert_eq!(attempt.error.unwrap().code, ErrorCode::Forbidden);
    drop((a, b));
    network.stop().await;
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_self_chat_is_unique_private_and_searchable(pool: PgPool) {
    for name in ["note-owner", "another-user"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let Network { api, url, tls, .. } = &network;
    let owner = login(api, "note-owner").await;
    let other = login(api, "another-user").await;
    let token = &owner.session_token;
    let outsider = &other.session_token;
    let own_id = owner.user.user_id;
    let mut client = socket(url, tls, token, SUBPROTOCOL).await.unwrap();
    ready(&mut client, owner.session_id).await;
    assert!(api.direct_room(token, own_id).await.unwrap().is_none());
    let create = || CommandBody::RoomCreate {
        kind: RoomKind::Direct,
        name: None,
        member_ids: vec![own_id],
    };
    let first = submit(&mut client, None, create()).await;
    let room = first.room_id.unwrap();
    let repeated = submit(&mut client, None, create()).await;
    assert_eq!(repeated.room_id, Some(room));
    assert_eq!(repeated.membership_id, first.membership_id);
    assert!(repeated.event_id.is_none());
    assert!(api.direct_room(outsider, own_id).await.unwrap().is_none());
    assert!(api.rooms(outsider).await.unwrap().rooms.is_empty());
    assert!(matches!(
        api.snapshot(outsider, room).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    let invite = CommandBody::RoomMembersSet {
        add_user_ids: vec![other.user.user_id],
        remove_user_ids: vec![],
    };
    assert_eq!(
        submit(&mut client, Some(room), invite)
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::Forbidden
    );
    let id = Uuid::new_v4();
    let note = CommandBody::MessageCreate {
        message_id: id,
        text: "내 개인 검색 메모".into(),
        reply_to_message_id: None,
        mentions: vec![],
        attachment_ids: vec![],
    };
    assert_eq!(
        submit(&mut client, Some(room), note).await.outcome,
        Outcome::Committed
    );
    let hits = api
        .search(token, room, "개인 검색", None)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits[0].message_id, id);
    assert_eq!(hits[0].sender_name.as_deref(), Some("note-owner"));
    assert!(matches!(
        api.search(outsider, room, "개인 검색", None).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
    api.logout(token).await.unwrap();
    let signed_in = login(api, "note-owner").await;
    let token = &signed_in.session_token;
    let found = api.direct_room(token, own_id).await.unwrap().unwrap();
    assert!(found.self_chat);
    assert_eq!(found.room_id, room);
    assert_eq!(found.unread_count, 0);
    let snapshot = api.snapshot(token, room).await.unwrap();
    assert_eq!(snapshot.members.len(), 1);
    assert_eq!(snapshot.members[0].user_id, own_id);
    assert_eq!(snapshot.messages[0].message_id, id);
    drop(client);
    network.stop().await;
}
