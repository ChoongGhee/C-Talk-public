use super::*;
use ctalk_client::{Phase, Policy, SessionManager};

async fn phase(manager: &SessionManager, phase: Phase) {
    let mut update = manager.subscribe();
    timeout(DEADLINE, update.wait_for(|state| state.phase == phase))
        .await
        .unwrap_or_else(|_| panic!("expected {phase:?}, current {:?}", manager.snapshot().phase))
        .unwrap();
}

async fn admin<T: DeserializeOwned>(client: &SessionManager, request: AdminRequest) -> T {
    serde_json::from_value(client.admin(request).await.unwrap()).unwrap()
}

fn list(resource: AdminResource) -> AdminRequest {
    AdminRequest::List {
        resource,
        cursor: None,
    }
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_admin_enforces_roles_and_audits_changes(pool: PgPool) {
    let aid = auth::create_user(&pool, "operator", "Operator", PASSWORD, Role::Admin)
        .await
        .unwrap();
    let owner = auth::create_user(&pool, "owner", "Room Owner", PASSWORD, Role::User)
        .await
        .unwrap();
    let target = auth::create_user(&pool, "target", "Target User", PASSWORD, Role::User)
        .await
        .unwrap();
    let network = network(&pool).await;
    let Network {
        app, api, url, tls, ..
    } = &network;
    let directory = tempfile::tempdir().unwrap();
    let operator = SessionManager::new(
        api.clone(),
        Uuid::new_v4(),
        Policy::default(),
        directory.path().into(),
    );
    operator
        .sign_in("operator".into(), PASSWORD.into())
        .await
        .unwrap();
    phase(&operator, Phase::Ready).await;
    let alice = login(api, "owner").await;
    let bob = login(api, "target").await;
    let at = &alice.session_token;
    let bt = &bob.session_token;
    let mut a = socket(url, tls, at, SUBPROTOCOL).await.unwrap();
    let mut b = socket(url, tls, bt, SUBPROTOCOL).await.unwrap();
    ready(&mut a, alice.session_id).await;
    ready(&mut b, bob.session_id).await;
    let created = submit(
        &mut a,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("Admin contract".into()),
            member_ids: vec![target],
        },
    )
    .await;
    let room = created.room_id.unwrap();
    event(&mut b, created.command_id).await;

    for path in ["status", "users", "sessions", "rooms", "audit", "errors"] {
        let res = call(
            app,
            Method::GET,
            &format!("/api/v1/admin/{path}"),
            Some(bt),
            None,
        )
        .await;
        let body: ErrorBody = decode(res, StatusCode::FORBIDDEN).await;
        assert_eq!(body.code, ErrorCode::Forbidden);
    }
    for (method, path, body) in [
        (
            Method::PATCH,
            format!("users/{owner}"),
            Some(json!({"role":"ADMIN"})),
        ),
        (
            Method::DELETE,
            format!("sessions/{}", alice.session_id),
            None,
        ),
        (
            Method::PATCH,
            format!("rooms/{room}"),
            Some(json!({"archived":true})),
        ),
    ] {
        assert_eq!(
            call(
                app,
                method,
                &format!("/api/v1/admin/{path}"),
                Some(bt),
                body
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        call(app, Method::GET, "/api/v1/admin/status", None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let status: AdminStatus = admin(&operator, AdminRequest::Status).await;
    assert!(status.database_ok && status.ram_used_bytes.0 > 0 && status.disk_total_bytes.0 > 0);
    assert!(
        status.disk_used_bytes <= status.disk_total_bytes
            && (0.0..=100.0).contains(&status.cpu_percent)
    );
    tokio::time::sleep(Duration::from_millis(1150)).await;
    let updated: AdminStatus = admin(&operator, AdminRequest::Status).await;
    assert!(updated.uptime_seconds > status.uptime_seconds);
    let sessions: AdminPage<AdminSession> = admin(&operator, list(AdminResource::Sessions)).await;
    assert!(sessions
        .items
        .iter()
        .any(|s| s.session_id == bob.session_id && s.connected));
    let rooms: AdminPage<AdminRoom> = admin(&operator, list(AdminResource::Rooms)).await;
    assert!(rooms
        .items
        .iter()
        .any(|r| r.room_id == room && r.member_count == 2 && !r.archived));
    assert!(matches!(
        operator
            .admin(AdminRequest::UpdateUser {
                user_id: aid,
                changes: AdminUserPatch {
                    role: Some(Role::User),
                    ..AdminUserPatch::default()
                }
            })
            .await,
        Err(ClientError::Remote(ErrorCode::Forbidden))
    ));

    let archive = || AdminRequest::UpdateRoom {
        room_id: room,
        changes: AdminRoomPatch { archived: true },
    };
    sqlx::query("ALTER TABLE admin_audit_logs ADD CONSTRAINT injected_audit_failure CHECK (action <> 'room.archive.set')")
        .execute(&pool).await.unwrap();
    assert!(matches!(
        operator.admin(archive()).await,
        Err(ClientError::Remote(ErrorCode::Unavailable))
    ));
    let row: (bool, i64) =
        sqlx::query_as("SELECT archived_at IS NOT NULL,last_event_seq FROM rooms WHERE room_id=$1")
            .bind(room)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (false, 1));
    let errors: AdminPage<AdminError> = admin(&operator, list(AdminResource::Errors)).await;
    assert!(errors
        .items
        .iter()
        .any(|r| r.method == "PATCH" && r.route == "/api/v1/admin/rooms/{id}" && r.status == 503));
    sqlx::query("ALTER TABLE admin_audit_logs DROP CONSTRAINT injected_audit_failure")
        .execute(&pool)
        .await
        .unwrap();
    operator.admin(archive()).await.unwrap();
    operator.admin(archive()).await.unwrap(); // Idempotent and produces no second audit row.
    let archived=next(&mut b,|frame|matches!(&frame,ServerFrame::RoomEvent{event,..}
        if event.room_id==room && matches!(event.payload,RoomEventBody::RoomUpdated{archived:true,..})).then_some(frame)).await;
    assert!(
        matches!(archived,ServerFrame::RoomEvent{event,..} if event.event_seq==Seq(2) && event.command_id.is_none() && event.actor_user_id==Some(aid))
    );
    let rejected = submit(&mut a, Some(room), message("archived")).await;
    assert_eq!(rejected.error.unwrap().code, ErrorCode::RoomArchived);

    let revoked_session = bob.session_id;
    operator
        .admin(AdminRequest::RevokeSession {
            session_id: revoked_session,
        })
        .await
        .unwrap();
    closed(&mut b, SESSION_ENDED).await;
    assert!(matches!(
        api.rooms(bt).await,
        Err(ClientError::Remote(ErrorCode::SessionRevoked))
    ));
    let bob = login(api, "target").await;
    let mut b = socket(url, tls, &bob.session_token, SUBPROTOCOL)
        .await
        .unwrap();
    ready(&mut b, bob.session_id).await;
    operator
        .admin(AdminRequest::UpdateUser {
            user_id: target,
            changes: AdminUserPatch {
                role: Some(Role::Admin),
                ..AdminUserPatch::default()
            },
        })
        .await
        .unwrap();
    closed(&mut b, SESSION_ENDED).await;
    assert!(matches!(
        api.rooms(&bob.session_token).await,
        Err(ClientError::Remote(ErrorCode::SessionRevoked))
    ));
    let promoted = login(api, "target").await;
    assert_eq!(promoted.user.role, Role::Admin);
    operator
        .admin(AdminRequest::UpdateUser {
            user_id: target,
            changes: AdminUserPatch {
                disabled: Some(true),
                ..AdminUserPatch::default()
            },
        })
        .await
        .unwrap();
    assert!(matches!(
        api.rooms(&promoted.session_token).await,
        Err(ClientError::Remote(ErrorCode::SessionRevoked))
    ));
    let accounts: AdminPage<AdminUser> = admin(&operator, list(AdminResource::Users)).await;
    assert!(accounts
        .items
        .iter()
        .any(|u| u.user.user_id == target && u.disabled));

    let audit: AdminPage<AdminAudit> = admin(&operator, list(AdminResource::Audit)).await;
    assert_eq!(audit.items.len(), 4);
    assert!(audit.items.iter().all(|r| r.actor_user_id == aid));
    assert_eq!(
        audit
            .items
            .iter()
            .map(|r| r.action.as_str())
            .collect::<Vec<_>>(),
        [
            "user.update",
            "user.update",
            "session.revoke",
            "room.archive.set"
        ]
    );
    assert_eq!(audit.items[2].target_id, revoked_session);
    operator.logout().await.unwrap();
    drop((a, b));
    network.stop().await;
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_restart_recovers_native_session_and_unpublished_event(pool: PgPool) {
    auth::create_user(&pool, "author", "Author", PASSWORD, Role::User)
        .await
        .unwrap();
    let reader_id = auth::create_user(&pool, "reader", "Reader", PASSWORD, Role::User)
        .await
        .unwrap();
    let network = network(&pool).await;
    let author = login(&network.api, "author").await;
    let token = &author.session_token;
    let mut wire = socket(&network.url, &network.tls, token, SUBPROTOCOL)
        .await
        .unwrap();
    ready(&mut wire, author.session_id).await;
    let room = submit(
        &mut wire,
        None,
        CommandBody::RoomCreate {
            kind: RoomKind::Group,
            name: Some("Restart".into()),
            member_ids: vec![reader_id],
        },
    )
    .await
    .room_id
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let reader = SessionManager::new(
        network.api.clone(),
        Uuid::new_v4(),
        Policy::default(),
        directory.path().into(),
    );
    reader
        .sign_in("reader".into(), PASSWORD.into())
        .await
        .unwrap();
    phase(&reader, Phase::Ready).await;
    let original_session = reader.snapshot().session_id;
    let input = command(Some(room), message("서버 재시작 후 복구 #sync_11%"));
    let (receipt, unpublished) =
        crate::messaging::submit(&network.state, &auth::digest(token), input.clone())
            .await
            .unwrap();
    assert!(unpublished.is_some());
    let message_id = receipt.message_id.unwrap();
    assert!(reader.message(room, message_id).await.unwrap().is_none());
    let address = network.url.strip_prefix("wss://").unwrap().to_owned();
    let server_tls = network.server_tls.clone();
    let api = network.api.clone();
    let tls = network.tls.clone();
    drop(wire);
    network.stop().await;
    phase(&reader, Phase::Reconnecting).await;
    let network = serve(
        &pool,
        TcpListener::bind(address).unwrap(),
        server_tls,
        api,
        tls,
    );
    phase(&reader, Phase::Ready).await;
    assert_eq!(reader.snapshot().session_id, original_session);
    let restored = reader.message(room, message_id).await.unwrap().unwrap();
    assert_eq!(
        restored.text.as_deref(),
        Some("서버 재시작 후 복구 #sync_11%")
    );
    let hits = reader
        .search(room, "#SYNC_11%".into(), None)
        .await
        .unwrap()
        .hits;
    assert_eq!(hits[0].message_id, message_id);
    assert!(
        matches!(network.api.lookup(token,input.command_id).await.unwrap(),CommandLookup::Committed{receipt:found}
        if found.event_id==receipt.event_id)
    );
    reader.logout().await.unwrap();
    network.stop().await;
}
