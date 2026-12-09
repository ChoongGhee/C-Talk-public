use super::*;
use axum::body::Bytes;
use ctalk_protocol::{
    attachment_path, AttachmentView, Command, CommandBody, HistoryDocument, Outcome, RoomEventBody,
    RoomKind,
};

async fn put(app: &Router, uri: &str, token: &str, bytes: &[u8]) -> Response {
    let parts: Vec<_> = bytes
        .chunks(64 * 1024)
        .map(|chunk| Ok::<_, std::io::Error>(Bytes::copy_from_slice(chunk)))
        .collect();
    app.clone()
        .oneshot(
            Request::put(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from_stream(futures_util::stream::iter(parts)))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn create_room(state: &auth::State, digest: &[u8], name: &str, members: Vec<Uuid>) -> Uuid {
    let (receipt, _) = crate::messaging::submit(
        state,
        digest,
        Command {
            command_id: Uuid::new_v4(),
            room_id: None,
            body: CommandBody::RoomCreate {
                kind: RoomKind::Group,
                name: Some(name.into()),
                member_ids: members,
            },
        },
    )
    .await
    .unwrap();
    receipt.room_id.unwrap()
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_attachment_stream_and_room_permissions(pool: PgPool) {
    for name in ["uploader", "peer", "outsider"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let root = tempfile::tempdir().unwrap();
    let mut state = auth::State::new(pool.clone(), auth::DuplicateLogin::Reject).unwrap();
    state.attachments = Some(crate::attachments::Storage::open(root.path().to_owned()).unwrap());
    let app = http::router(state.clone());
    let user: LoginResponse =
        decode(sign_in(&app, "uploader", PASSWORD).await, StatusCode::OK).await;
    let peer: LoginResponse = decode(sign_in(&app, "peer", PASSWORD).await, StatusCode::OK).await;
    let outsider: LoginResponse =
        decode(sign_in(&app, "outsider", PASSWORD).await, StatusCode::OK).await;
    let token = user.session_token.as_str();
    let digest = auth::digest(token);
    let room = create_room(&state, &digest, "attachments", vec![peer.user.user_id]).await;
    let other_room = create_room(&state, &digest, "other room", vec![outsider.user.user_id]).await;
    let id = Uuid::new_v4();
    let path = attachment_path(room, id);
    let mut payload = vec![7; 3 * 1024 * 1024];
    payload[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let uri = format!("{path}?name=fixture.png&sizeBytes={}", payload.len());

    assert_eq!(
        call(&app, Method::PUT, &uri, None, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        put(&app, &uri, &outsider.session_token, &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        put(
            &app,
            &format!("{path}?name=..%2Foutside&sizeBytes=0"),
            token,
            &[]
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        put(&app, &uri, token, &payload[..1024]).await.status(),
        StatusCode::BAD_REQUEST
    );
    let saved: AttachmentView =
        decode(put(&app, &uri, token, &payload).await, StatusCode::CREATED).await;
    assert_eq!(saved.attachment_id, id);
    assert_eq!(saved.size_bytes.0, payload.len() as i64);
    assert_eq!(saved.media_type, "image/png");
    assert_eq!(
        put(&app, &uri, &peer.session_token, &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    let retry: AttachmentView =
        decode(put(&app, &uri, token, &payload).await, StatusCode::OK).await;
    assert_eq!(retry.attachment_id, id);
    let mut changed = payload.clone();
    changed[8] = 8;
    assert_eq!(
        put(&app, &uri, token, &changed).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(&app, Method::GET, &path, Some(token), None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let file_message = |room| Command {
        command_id: Uuid::new_v4(),
        room_id: Some(room),
        body: CommandBody::MessageCreate {
            message_id: Uuid::new_v4(),
            text: String::new(),
            reply_to_message_id: None,
            mentions: vec![],
            attachment_ids: vec![id],
        },
    };
    for (room, digest) in [
        (other_room, digest.clone()),
        (room, auth::digest(&peer.session_token)),
    ] {
        let (receipt, delivered) = crate::messaging::submit(&state, &digest, file_message(room))
            .await
            .unwrap();
        assert_eq!(receipt.outcome, Outcome::Rejected);
        assert!(delivered.is_none());
    }
    let command = file_message(room);
    let (receipt, delivered) = crate::messaging::submit(&state, &digest, command.clone())
        .await
        .unwrap();
    assert_eq!(receipt.outcome, Outcome::Committed);
    let delivered = delivered.unwrap();
    let RoomEventBody::MessageCreated { message } = &delivered.events[0].payload else {
        panic!("expected file message")
    };
    assert_eq!(message.attachments[0].attachment_id, id);
    let (retry_receipt, duplicate) = crate::messaging::submit(&state, &digest, command)
        .await
        .unwrap();
    assert_eq!(retry_receipt.event_id, receipt.event_id);
    assert!(duplicate.is_none());
    let export: HistoryDocument = decode(
        call(
            &app,
            Method::GET,
            &format!("/api/v1/rooms/{room}/history/export"),
            Some(token),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert!(export
        .messages
        .iter()
        .any(|entry| entry.text.contains("fixture.png")));

    for (path, token) in [
        (&path, outsider.session_token.as_str()),
        (&attachment_path(other_room, id), token),
    ] {
        assert_eq!(
            call(&app, Method::GET, path, Some(token), None)
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    let downloaded = call(&app, Method::GET, &path, Some(&peer.session_token), None).await;
    assert_eq!(downloaded.status(), StatusCode::OK);
    assert_eq!(
        downloaded.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(downloaded.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        &to_bytes(downloaded.into_body(), payload.len())
            .await
            .unwrap()[..],
        &payload
    );
    assert_eq!(
        call(&app, Method::DELETE, &path, Some(token), None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let (deleted, delivered) = crate::messaging::submit(
        &state,
        &digest,
        Command {
            command_id: Uuid::new_v4(),
            room_id: Some(room),
            body: CommandBody::MessageDelete {
                message_id: message.message_id,
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(deleted.outcome, Outcome::Committed);
    let delivered = delivered.unwrap();
    let RoomEventBody::MessageDeleted { message } = &delivered.events[0].payload else {
        panic!("expected deletion")
    };
    assert!(message.attachments.is_empty());
    assert_eq!(
        call(&app, Method::GET, &path, Some(token), None)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_custom_content_uses_separate_catalogs_and_shared_gif_files(pool: PgPool) {
    for name in ["registrar", "peer", "outsider"] {
        auth::create_user(&pool, name, name, PASSWORD, Role::User)
            .await
            .unwrap();
    }
    let root = tempfile::tempdir().unwrap();
    let mut state = auth::State::new(pool.clone(), auth::DuplicateLogin::Reject).unwrap();
    state.attachments = Some(crate::attachments::Storage::open(root.path().to_owned()).unwrap());
    let app = http::router(state.clone());
    let registrar: LoginResponse =
        decode(sign_in(&app, "registrar", PASSWORD).await, StatusCode::OK).await;
    let peer: LoginResponse = decode(sign_in(&app, "peer", PASSWORD).await, StatusCode::OK).await;
    let outsider: LoginResponse =
        decode(sign_in(&app, "outsider", PASSWORD).await, StatusCode::OK).await;

    // A valid GIF with a 512×64 canvas and one 1×1 frame.
    let gif =
        b"GIF89a\0\x02\x40\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0;";
    let mut oversized_canvas = gif.to_vec();
    oversized_canvas[6..10].copy_from_slice(&[0, 16, 0, 16]);
    let mut larger_gif = gif[..19].to_vec();
    larger_gif.extend([0x21, 0xfe]);
    for _ in 0..1100 {
        larger_gif.push(255);
        larger_gif.extend([b'x'; 255]);
    }
    larger_gif.push(0);
    larger_gif.extend_from_slice(&gif[19..]);

    let token = registrar.session_token.as_str();
    for path in ["/api/v1/emoji/wide", "/api/v1/gif/wide"] {
        assert_eq!(
            put(&app, path, token, gif).await.status(),
            StatusCode::CREATED
        );
        assert_eq!(
            put(&app, path, token, gif).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        put(&app, "/api/v1/emoji/large", token, &larger_gif)
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        put(&app, "/api/v1/gif/large", token, &larger_gif)
            .await
            .status(),
        StatusCode::CREATED
    );
    for rejected in [&oversized_canvas[..], &gif[..gif.len() - 1]] {
        assert_eq!(
            put(&app, "/api/v1/gif/invalid", token, rejected)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }

    for (path, names) in [
        ("/api/v1/emoji", vec!["wide"]),
        ("/api/v1/gif", vec!["large", "wide"]),
    ] {
        let items: Vec<ctalk_protocol::CustomEmoji> = decode(
            call(&app, Method::GET, path, Some(&peer.session_token), None).await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            names
        );
        assert!(items.iter().all(|item| item.media_type == "image/gif"));
    }

    let digest = auth::digest(token);
    let room = create_room(&state, &digest, "catalog gifs", vec![peer.user.user_id]).await;
    let mut parent = None;
    let mut downloads = Vec::new();
    for _ in 0..2 {
        let message_id = Uuid::new_v4();
        let command = Command {
            command_id: Uuid::new_v4(),
            room_id: Some(room),
            body: CommandBody::MessageGifCreate {
                message_id,
                name: "large".into(),
                reply_to_message_id: parent,
            },
        };
        let (receipt, delivered) = crate::messaging::submit(&state, &digest, command.clone())
            .await
            .unwrap();
        assert_eq!(receipt.outcome, Outcome::Committed);
        let delivered = delivered.unwrap();
        let RoomEventBody::MessageCreated { message } = &delivered.events[0].payload else {
            panic!("expected a regular attachment event")
        };
        assert_eq!(message.reply_to_message_id, parent);
        assert_eq!(message.attachments[0].name, "large.gif");
        assert_eq!(message.attachments[0].media_type, "image/gif");
        downloads.push(attachment_path(room, message.attachments[0].attachment_id));
        let (repeat, duplicate) = crate::messaging::submit(&state, &digest, command)
            .await
            .unwrap();
        assert_eq!(repeat.event_id, receipt.event_id);
        assert!(duplicate.is_none());
        parent = Some(message_id);
    }

    assert_ne!(downloads[0], downloads[1]);
    let unique_files: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT gif_file_key) FROM attachments")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unique_files, 1);
    let message_id = parent.unwrap();
    for (name, outcome) in [("large", Outcome::Rejected), ("wide", Outcome::Committed)] {
        let (receipt, _) = crate::messaging::submit(
            &state,
            &digest,
            Command {
                command_id: Uuid::new_v4(),
                room_id: Some(room),
                body: CommandBody::ReactionSet {
                    message_id,
                    reaction_id: format!("custom:{name}"),
                    active: true,
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(receipt.outcome, outcome);
    }
    for path in downloads {
        let received = call(&app, Method::GET, &path, Some(&peer.session_token), None).await;
        assert_eq!(received.status(), StatusCode::OK);
        assert_eq!(
            &to_bytes(received.into_body(), larger_gif.len())
                .await
                .unwrap()[..],
            &larger_gif
        );
        assert_eq!(
            call(
                &app,
                Method::GET,
                &path,
                Some(&outsider.session_token),
                None
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
    }
}
