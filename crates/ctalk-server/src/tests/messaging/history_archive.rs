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
    for (auth, expected) in [(rt, StatusCode::FORBIDDEN), (xt, StatusCode::NOT_FOUND)] {
        let res = call(
            app,
            Method::POST,
            HISTORY_IMPORT_PATH,
            Some(auth),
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
            Some(ot),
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
            Some(ot),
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
