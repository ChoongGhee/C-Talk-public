use super::*;

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_history_import_keeps_order_and_authorizes_room(pool: PgPool) {
    for (name, role) in [
        ("owner", Role::Admin),
        ("reader", Role::User),
        ("outsider", Role::Admin),
    ] {
        auth::create_user(&pool, name, name, PASSWORD, role)
            .await
            .unwrap();
    }
    let network = network(&pool).await;
    let Network {
        api, app, url, tls, ..
    } = &network;
    let owner = login(api, "owner").await;
    let reader = login(api, "reader").await;
    let outsider = login(api, "outsider").await;
    let ot = &owner.session_token;
    let rt = &reader.session_token;
    let xt = &outsider.session_token;
    let mut owner_ws = socket(url, tls, ot, SUBPROTOCOL).await.unwrap();
    ready(&mut owner_ws, owner.session_id).await;
    let room = submit(
        &mut owner_ws,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("이력 검증".into()),
            member_ids: vec![reader.user.user_id],
        },
    )
    .await
    .room_id
    .unwrap();
    let original = submit(&mut owner_ws, Some(room), message("기존 메시지")).await;
    let mut reader_ws = socket(url, tls, rt, SUBPROTOCOL).await.unwrap();
    ready(&mut reader_ws, reader.session_id).await;
    let inventory = api.rooms(rt).await.unwrap();
    let before = &inventory.rooms[0];

    let key = json!({"target":{"kind":"existing","roomId":room},"fileSha256":"a".repeat(64)});
    let long = "합성 기록\n".repeat(930);
    let input = json!({"key":key,"document":{
        "schemaVersion":1,"format":"hiworks_txt","roomName":"원본",
        "authors":[{"key":"old","name":"원본 발신자"},{"key":"map","name":"표시 이름","userId":reader.user.user_id}],
        "messages":[
            {"authorKey":"old","createdAt":"2020-01-03T01:00:00Z","text":long},
            {"authorKey":"map","createdAt":"2020-01-02T01:00:00Z","text":"같은 메시지"},
            {"authorKey":"map","createdAt":"2020-01-02T01:00:00Z","text":"같은 메시지"}
        ]
    }});
    for (auth, expected) in [(None, StatusCode::UNAUTHORIZED), (Some(xt.as_str()), StatusCode::NOT_FOUND)] {
        let res = call(
            app,
            Method::POST,
            HISTORY_IMPORT_PATH,
            auth,
            Some(input.clone()),
        )
        .await;
        assert_eq!(res.status(), expected);
    }
    let export_path = format!("/api/v1/rooms/{room}/history/export");
    assert_eq!(
        call(app, Method::GET, &export_path, Some(xt), None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let check = || {
        call(
            app,
            Method::POST,
            HISTORY_CHECK_PATH,
            Some(rt),
            Some(key.clone()),
        )
    };
    let previous: Option<HistoryImportResult> = decode(check().await, StatusCode::OK).await;
    assert!(previous.is_none());

    let import = || {
        call(
            app,
            Method::POST,
            HISTORY_IMPORT_PATH,
            Some(rt),
            Some(input.clone()),
        )
    };
    let (a, b) = tokio::join!(import(), import());
    let a: HistoryImportResult = decode(a, StatusCode::OK).await;
    let b: HistoryImportResult = decode(b, StatusCode::OK).await;
    assert_ne!(a.duplicate, b.duplicate);
    assert_eq!(
        (a.room_id, a.imported_count, b.imported_count),
        (room, 3, 3)
    );
    let previous: Option<HistoryImportResult> = decode(check().await, StatusCode::OK).await;
    assert!(previous.unwrap().duplicate);
    assert!(matches!(
        next(&mut reader_ws, |frame| {
            (!matches!(frame, ServerFrame::PresenceChanged { .. })).then_some(frame)
        })
        .await,
        ServerFrame::MembershipChanged { .. }
    ));
    let unexpected = timeout(Duration::from_millis(200), async {
        loop {
            let Some(Ok(frame)) = reader_ws.next().await else {
                return true;
            };
            if let Message::Text(text) = frame {
                let frame: ServerFrame = serde_json::from_str(&text).unwrap();
                if matches!(
                    frame,
                    ServerFrame::RoomEvent { .. } | ServerFrame::MembershipChanged { .. }
                ) {
                    return true;
                }
            }
        }
    })
    .await;
    assert!(unexpected.is_err());

    let sync = api
        .sync(
            rt,
            &BatchSyncRequest {
                membership_version: inventory.membership_version,
                rooms: vec![RoomCursor {
                    room_id: room,
                    membership_id: before.membership_id,
                    after_event_seq: before.head_event_seq,
                    limit: None,
                }],
            },
        )
        .await
        .unwrap();
    let SyncRoomResult::Ok {
        events,
        unread_count,
        next_after_event_seq,
        ..
    } = &sync.rooms[0]
    else {
        panic!("expected contiguous room sync");
    };
    assert_eq!(*unread_count, before.unread_count);
    assert_eq!(*next_after_event_seq, Seq(before.head_event_seq.0 + 3));
    let imported: Vec<_> = events
        .iter()
        .map(|event| {
            let RoomEventBody::MessageCreated { message } = &event.payload else {
                panic!("expected message")
            };
            message
        })
        .collect();
    assert_eq!(
        imported[0].message_seq,
        Seq(original.message_seq.unwrap().0 + 1)
    );
    assert!(imported[0].created_at > imported[1].created_at);
    assert_eq!(imported[1].created_at, imported[2].created_at);
    assert_ne!(imported[1].message_id, imported[2].message_id);
    assert_eq!(imported[0].text.as_deref(), Some(long.as_str()));
    assert_eq!(
        imported[0].imported_byline.as_ref().unwrap().name,
        "원본 발신자"
    );
    assert_eq!(
        imported[0].imported_byline.as_ref().unwrap().source,
        Some(HistoryFormat::HiworksTxt)
    );
    assert_eq!(
        imported[1].imported_byline.as_ref().unwrap().user_id,
        Some(reader.user.user_id)
    );
    assert_eq!(
        api.search(rt, room, "같은 메시지", None)
            .await
            .unwrap()
            .hits
            .len(),
        2
    );

    let mut invalid = input.clone();
    invalid["key"] = json!({
        "target":{"kind":"archive","name":"저장 실패"},
        "fileSha256":"c".repeat(64)
    });
    invalid["document"]["authors"][1]["userId"] = json!(Uuid::new_v4());
    let denied = call(
        app,
        Method::POST,
        HISTORY_IMPORT_PATH,
        Some(ot),
        Some(invalid),
    )
    .await;
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    assert_eq!(api.rooms(ot).await.unwrap().rooms.len(), 1);

    let export = call(app, Method::GET, &export_path, Some(rt), None).await;
    assert_eq!(export.status(), StatusCode::OK);
    let bytes = to_bytes(export.into_body(), HISTORY_FILE_LIMIT)
        .await
        .unwrap();
    let mut exported: HistoryDocument = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(exported.room_id, Some(room));
    let messages = &mut exported.messages;
    assert_eq!(
        messages.last().unwrap().message_id,
        Some(imported[2].message_id)
    );
    let latest = messages.len() - 1;
    messages[latest].reply_to_message_id = Some(imported[1].message_id);

    let copy = json!({
        "key":{"target":{"kind":"archive","name":"이관본"},"fileSha256":"b".repeat(64)},
        "document":exported
    });
    let result: HistoryImportResult = decode(
        call(
            app,
            Method::POST,
            HISTORY_IMPORT_PATH,
            Some(ot),
            Some(copy.clone()),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    let repeated: HistoryImportResult = decode(
        call(app, Method::POST, HISTORY_IMPORT_PATH, Some(ot), Some(copy)).await,
        StatusCode::OK,
    )
    .await;
    assert!(repeated.duplicate);
    assert_eq!(repeated.room_id, result.room_id);
    let snapshot = api.snapshot(ot, result.room_id).await.unwrap();
    assert_eq!(snapshot.members.len(), 1);
    assert_eq!(
        snapshot.messages[latest].reply_to_message_id,
        Some(snapshot.messages[latest - 1].message_id)
    );
    assert_ne!(
        snapshot.messages[latest - 1].message_id,
        imported[1].message_id
    );
    assert_eq!(
        snapshot.messages[latest]
            .imported_byline
            .as_ref()
            .unwrap()
            .source,
        Some(HistoryFormat::HiworksTxt)
    );
    assert!(matches!(
        api.snapshot(rt, result.room_id).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));

    let next = submit(&mut owner_ws, Some(room), message("새 실시간 메시지")).await;
    assert_eq!(next.outcome, Outcome::Committed);
    assert_eq!(next.message_seq, Some(Seq(imported[2].message_seq.0 + 1)));
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_history_import_appends_only_new_records(pool: PgPool) {
    auth::create_user(&pool, "importer", "importer", PASSWORD, Role::User)
        .await
        .unwrap();
    auth::create_user(&pool, "peer", "peer", PASSWORD, Role::User)
        .await
        .unwrap();
    let network = network(&pool).await;
    let Network { api, app, url, tls, .. } = &network;
    let importer = login(api, "importer").await;
    let peer = login(api, "peer").await;
    let token = &importer.session_token;
    let mut ws = socket(url, tls, token, SUBPROTOCOL).await.unwrap();
    ready(&mut ws, importer.session_id).await;
    let room = submit(
        &mut ws,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("원본과 같은 이름".into()),
            member_ids: vec![peer.user.user_id],
        },
    )
    .await
    .room_id
    .unwrap();
    let live = submit(&mut ws, Some(room), message("실시간 메시지")).await;
    let live_id = live.message_id.unwrap();
    let body = |filename: char, format: &str, messages: Vec<serde_json::Value>| {
        json!({
            "key":{"target":{"kind":"existing","roomId":room},"fileSha256":filename.to_string().repeat(64)},
            "document":{"schemaVersion":1,"roomName":"원본과 같은 이름",
                "format":format,"authors":[{"key":"old","name":"원본 발신자"}],"messages":messages}
        })
    };
    let add = |input| async {
        decode::<HistoryImportResult>(
            call(app, Method::POST, HISTORY_IMPORT_PATH, Some(token), Some(input)).await,
            StatusCode::OK,
        )
        .await
    };
    let entry = |text: &str| json!({"authorKey":"old","createdAt":"2020-01-01T09:00:00+09:00","text":text});
    let same = entry("반복");
    assert_eq!(add(body('1', "hiworks_txt", vec![same.clone(), same.clone()])).await.imported_count, 2);
    let incremental = vec![same.clone(), same.clone(), same, entry("새 이력")];
    let mut mapped = body('2', "hiworks_txt", incremental.clone());
    mapped["document"]["authors"][0]["userId"] = json!(importer.user.user_id);
    assert_eq!(add(mapped).await.imported_count, 2);
    assert_eq!(add(body('3', "hiworks_txt", incremental)).await.imported_count, 0);

    let source = Uuid::new_v4();
    let mut exact = entry("원본 ID가 있는 메시지");
    exact["messageId"] = json!(source);
    exact["replyToMessageId"] = json!(live_id);
    let mut native = entry("복사본으로 중복될 실시간 메시지");
    native["messageId"] = json!(live_id);
    assert_eq!(add(body('4', "ctalk", vec![native, exact.clone()])).await.imported_count, 1);
    let mut reply = entry("이미 가져온 원문에 답장");
    reply["messageId"] = json!(Uuid::new_v4());
    reply["replyToMessageId"] = json!(source);
    assert_eq!(add(body('5', "ctalk", vec![exact, reply])).await.imported_count, 1);

    let snapshot = api.snapshot(token, room).await.unwrap();
    let messages = snapshot.messages;
    assert_eq!(messages.len(), 7);
    assert_eq!(messages[0].message_id, live_id);
    assert_eq!(messages[0].text.as_deref(), Some("실시간 메시지"));
    assert_eq!(messages[1..4].iter().filter(|entry| entry.text.as_deref() == Some("반복")).count(), 3);
    assert_eq!(messages[4].text.as_deref(), Some("새 이력"));
    assert_eq!(messages[1].imported_byline.as_ref().unwrap().user_id, None);
    assert_eq!(messages[4].imported_byline.as_ref().unwrap().user_id, Some(importer.user.user_id));
    assert_eq!(messages[5].reply_to_message_id, Some(live_id));
    assert_ne!(messages[5].message_id, source);
    assert_eq!(messages[6].reply_to_message_id, Some(messages[5].message_id));
    assert!(messages.iter().enumerate().all(|(index, message)| message.message_seq == Seq(index as i64 + 1)));
    let chronological = api.history(token, room, Seq(1)).await.unwrap();
    assert_eq!(chronological.messages.len(), 6);
    assert_eq!(chronological.next_before_message_seq, None);
    assert!(chronological.covered_range.is_none());
    let next = api.newer(token, room, Seq(7)).await.unwrap();
    assert_eq!(next.messages[0].message_id, live_id);
    let context = api.context(token, room, live_id).await.unwrap();
    assert_eq!(context.page.messages.last().unwrap().message_id, live_id);
    let mut different = body('6', "hiworks_txt", vec![entry("새 이력")]);
    different["document"]["authors"][0]["userId"] = json!(peer.user.user_id);
    assert_eq!(add(different).await.imported_count, 1);
    let private = json!({
        "key":{"target":{"kind":"archive","name":"원본과 같은 이름"},"fileSha256":"a".repeat(64)},
        "document":{"schemaVersion":1,"roomName":"원본과 같은 이름","format":"hiworks_txt",
            "authors":[{"key":"old","name":"원본 발신자"}],"messages":[entry("개인 이력")]}
    });
    let mut shared = private.clone();
    shared["key"]["fileSha256"] = json!("e".repeat(64));
    shared["inviteUserIds"] = json!([peer.user.user_id]);
    shared["document"]["authors"][0]["userId"] = json!(peer.user.user_id);
    let group = add(shared).await.room_id;
    assert_eq!(
        api.snapshot(&peer.session_token, group)
            .await
            .unwrap()
            .members
            .len(),
        2
    );
    let mut denied = private.clone();
    denied["key"]["target"] = json!({"kind":"existing","roomId":room});
    denied["inviteUserIds"] = json!([importer.user.user_id]);
    denied["document"]["authors"][0]["userId"] = json!(importer.user.user_id);
    let rejected = call(
        app,
        Method::POST,
        HISTORY_IMPORT_PATH,
        Some(&peer.session_token),
        Some(denied),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    let private = add(private).await;
    assert_ne!(private.room_id, room);
    assert!(matches!(
        api.snapshot(&peer.session_token, private.room_id).await,
        Err(ClientError::Remote(ErrorCode::RoomNotFound))
    ));
}
