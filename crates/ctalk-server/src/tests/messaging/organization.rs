use super::*;
use ctalk_client::{Phase, Policy, SessionManager};

const ORGANIZATIONS: &str = "/api/v1/admin/organizations";
const USERS: &str = "/api/v1/admin/users";

fn organization(name: &str, parent: Option<Uuid>) -> serde_json::Value {
    json!({"name": name, "parentId": parent, "sortOrder": 0, "active": true})
}

async fn cached_directory(manager: &SessionManager) -> DirectorySnapshot {
    let mut updates = manager.subscribe();
    timeout(
        DEADLINE,
        updates.wait_for(|state| state.phase == Phase::Ready && state.directory_revision > 0),
    )
    .await
    .unwrap()
    .unwrap();
    manager.cached_directory().await.unwrap().unwrap()
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_cached_directory_survives_relogin(pool: PgPool) {
    auth::create_user(&pool, "member", "Directory member", PASSWORD, Role::User)
        .await
        .unwrap();
    let network = network(&pool).await;
    let local = tempfile::tempdir().unwrap();
    let instance_id = Uuid::new_v4();
    let new_client = || {
        SessionManager::new(
            network.api.clone(),
            instance_id,
            Policy::default(),
            local.path().into(),
        )
    };
    let first = new_client();
    first
        .sign_in("member".into(), PASSWORD.into())
        .await
        .unwrap();
    let original = cached_directory(&first).await;
    assert_eq!(original.members.len(), 1);
    first.logout().await.unwrap();
    drop(first);

    let second = new_client();
    second
        .sign_in("member".into(), PASSWORD.into())
        .await
        .unwrap();
    timeout(
        DEADLINE,
        second
            .subscribe()
            .wait_for(|state| state.phase == Phase::Ready),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(second.cached_directory().await.unwrap(), Some(original));
    // The directory is unchanged. Ready does not require a new snapshot revision.
    assert_eq!(second.snapshot().directory_revision, 0);
    second.logout().await.unwrap();
    drop(second);
    network.stop().await;
}

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_organization_directory_upgrade(pool: PgPool) {
    let migrator = sqlx::migrate!();
    migrator.run_to(4, &pool).await.unwrap();
    let operator = auth::create_user(&pool, "operator", "Operator", PASSWORD, Role::Admin)
        .await
        .unwrap();
    let user = auth::create_user(&pool, "member", "Existing member", PASSWORD, Role::User)
        .await
        .unwrap();
    let room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO rooms(room_id,kind,name,last_event_seq) VALUES($1,'group','Existing room',1)",
    )
    .bind(room)
    .execute(&pool)
    .await
    .unwrap();
    for (id, role) in [(operator, "owner"), (user, "member")] {
        sqlx::query("INSERT INTO room_members(room_id,user_id,membership_id,role,joined_event_seq) VALUES($1,$2,$3,$4,1)")
            .bind(room).bind(id).bind(Uuid::new_v4()).bind(role).execute(&pool).await.unwrap();
    }
    let old_message = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messages(room_id,message_id,message_seq,sender_id,kind,text,search_text)
                 VALUES($1,$2,1,$3,'text','Existing message','existing message')",
    )
    .bind(room)
    .bind(old_message)
    .bind(operator)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE rooms SET last_message_seq=1 WHERE room_id=$1")
        .bind(room)
        .execute(&pool)
        .await
        .unwrap();
    migrator.run(&pool).await.unwrap();
    let network = network(&pool).await;
    let Network { app, api, .. } = &network;
    let admin_session = login(api, "operator").await;
    let token = admin_session.session_token.as_str();

    let local = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(
        api.clone(),
        Uuid::new_v4(),
        Policy::default(),
        local.path().into(),
    );
    manager
        .sign_in("member".into(), PASSWORD.into())
        .await
        .unwrap();
    let original = cached_directory(&manager).await;
    assert!(original.organizations.is_empty());
    assert!(original
        .members
        .iter()
        .any(|m| { m.user.user_id == user && m.profile.organization_id.is_none() }));
    assert_eq!(
        api.context(token, room, old_message)
            .await
            .unwrap()
            .page
            .messages[0]
            .text
            .as_deref(),
        Some("Existing message")
    );

    assert_eq!(manager.snapshot().user.unwrap().role, Role::User);
    assert_eq!(manager.snapshot().rooms.unwrap().rooms[0].room_id, room);

    let first = call(app, Method::GET, DIRECTORY_PATH, Some(token), None).await;
    let etag = first.headers()[header::ETAG].clone();
    let not_modified = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(DIRECTORY_PATH)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::IF_NONE_MATCH, etag.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        call(app, Method::GET, DIRECTORY_PATH, None, None)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let root: Organization = decode(
        call(
            app,
            Method::POST,
            ORGANIZATIONS,
            Some(token),
            Some(organization("Root", None)),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let child: Organization = decode(
        call(
            app,
            Method::POST,
            ORGANIZATIONS,
            Some(token),
            Some(organization("Engineering", Some(root.organization_id))),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let invalid = call(
        app,
        Method::PUT,
        &format!("{ORGANIZATIONS}/{}", root.organization_id),
        Some(token),
        Some(organization("Root", Some(child.organization_id))),
    )
    .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let moved: Organization = decode(
        call(
            app,
            Method::PUT,
            &format!("{ORGANIZATIONS}/{}", child.organization_id),
            Some(token),
            Some(organization("Engineering", None)),
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(moved.organization_id, child.organization_id);
    assert_eq!(moved.details.parent_id, None);

    let account = json!({
        "login": "new-member", "displayName": "New colleague", "password": PASSWORD, "role": "USER",
        "profile": {
            "organizationId": child.organization_id, "jobGrade": "Engineer",
            "position": "Lead", "email": "colleague@example.invalid",
        }
    });
    let new: AdminUser = decode(
        call(app, Method::POST, USERS, Some(token), Some(account.clone())).await,
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(new.login.as_deref(), Some("new-member"));
    assert_eq!(new.user.role, Role::User);
    assert_eq!(new.profile.organization_id, Some(child.organization_id));
    let password = "synthetic-profile-new!";
    api.change_initial_password(&InitialPasswordChange {
        login: "new-member".into(),
        current_password: PASSWORD.into(),
        new_password: password.into(),
    })
    .await
    .unwrap();
    let new_session = api
        .login(&LoginRequest {
            login: "new-member".into(),
            password: password.into(),
            client_instance_id: Uuid::new_v4(),
        })
        .await
        .unwrap();
    let member_token = new_session.session_token.as_str();
    for (path, body) in [
        (USERS, account),
        (ORGANIZATIONS, organization("Forbidden", None)),
    ] {
        assert_eq!(
            call(app, Method::POST, path, Some(member_token), Some(body))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let members: Vec<DirectoryMember> = decode(
        call(
            app,
            Method::GET,
            &format!(
                "{DIRECTORY_PATH}/members?organizationId={}&q=COLLEAGUE",
                child.organization_id
            ),
            Some(member_token),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].user.user_id, new_session.user.user_id);
    let member: DirectoryMember = decode(
        call(
            app,
            Method::GET,
            &format!("{DIRECTORY_PATH}/members/{}", new.user.user_id),
            Some(member_token),
            None,
        )
        .await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(member.profile.position.as_deref(), Some("Lead"));
    assert_eq!(
        call(
            app,
            Method::PATCH,
            &format!("{USERS}/{user}"),
            Some(token),
            Some(json!({
                "displayName": "Moved member",
                "profile": {"organizationId": child.organization_id}
            }))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert!(manager
        .direct_room(new.user.user_id)
        .await
        .unwrap()
        .is_none());
    let updated = call(app, Method::GET, DIRECTORY_PATH, Some(token), None).await;
    assert_ne!(updated.headers()[header::ETAG], etag);

    manager.logout().await.unwrap();
    manager
        .sign_in("member".into(), PASSWORD.into())
        .await
        .unwrap();
    let refreshed = cached_directory(&manager).await;
    assert_eq!(refreshed.organizations.len(), 2);
    assert!(refreshed.organizations.contains(&moved));
    assert!(refreshed.members.iter().any(|m| {
        m.user.user_id == user
            && m.user.display_name == "Moved member"
            && m.profile.organization_id == Some(child.organization_id)
    }));
    assert_eq!(
        manager.cached_messages(room, None).await.unwrap()[0].message_id,
        old_message
    );
    let records: AdminPage<AdminAudit> = decode(
        call(app, Method::GET, "/api/v1/admin/audit", Some(token), None).await,
        StatusCode::OK,
    )
    .await;
    assert!(records
        .items
        .iter()
        .any(|entry| entry.action == "user.create" && entry.target_id == new.user.user_id));
    manager.logout().await.unwrap();
    network.stop().await;
}

fn direct(peer_user_id: Uuid, text: &str) -> CommandBody {
    CommandBody::DirectMessageCreate {
        peer_user_id,
        message_id: Uuid::new_v4(),
        text: text.into(),
        mentions: vec![],
    }
}

async fn exchange(
    socket: &mut Client,
    sent: Uuid,
    incoming: Uuid,
) -> (CommandReceipt, Box<RoomEvent>) {
    let mut receipt = None;
    let mut delivered = None;
    while receipt.is_none() || delivered.is_none() {
        match next(socket, Some).await {
            ServerFrame::Ack { receipt: ack } if ack.command_id == sent => receipt = Some(ack),
            ServerFrame::RoomEvent { event, .. } if event.command_id == Some(incoming) => {
                delivered = Some(event)
            }
            _ => {}
        }
    }
    (receipt.unwrap(), delivered.unwrap())
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_direct_first_message_is_atomic_and_idempotent(pool: PgPool) {
    let a_id = auth::create_user(&pool, "alice", "Alice", PASSWORD, Role::User)
        .await
        .unwrap();
    let b_id = auth::create_user(&pool, "bob", "Bob", PASSWORD, Role::User)
        .await
        .unwrap();
    let network = network(&pool).await;
    let Network { api, url, tls, .. } = &network;
    let alice = login(api, "alice").await;
    let bob = login(api, "bob").await;
    let at = &alice.session_token;
    let bt = &bob.session_token;
    assert!(api.direct_room(at, b_id).await.unwrap().is_none());
    let mut a = socket(url, tls, at, SUBPROTOCOL).await.unwrap();
    let mut b = socket(url, tls, bt, SUBPROTOCOL).await.unwrap();
    ready(&mut a, alice.session_id).await;
    ready(&mut b, bob.session_id).await;

    let rejected = submit(&mut a, None, direct(b_id, " ")).await;
    assert_eq!(rejected.outcome, Outcome::Rejected);
    assert!(rejected.room_id.is_none());
    assert!(api.direct_room(at, b_id).await.unwrap().is_none());

    let x = command(None, direct(b_id, "First from Alice"));
    let y = command(None, direct(a_id, "First from Bob"));
    tokio::join!(send(&mut a, &x), send(&mut b, &y));
    let ((ax, b_event), (by, a_event)) = tokio::join!(
        exchange(&mut a, x.command_id, y.command_id),
        exchange(&mut b, y.command_id, x.command_id)
    );
    let room = ax.room_id.unwrap();
    assert_eq!(by.room_id, Some(room));
    assert_eq!(ax.outcome, Outcome::Committed);
    assert_eq!(by.outcome, Outcome::Committed);
    assert_eq!(ax.event_id, Some(a_event.event_id));
    assert_eq!(by.event_id, Some(b_event.event_id));
    assert_eq!(
        api.direct_room(bt, a_id).await.unwrap().unwrap().room_id,
        room
    );

    send(&mut a, &x).await;
    assert_eq!(ack(&mut a, x.command_id).await.event_id, ax.event_id);
    let snapshot = api.snapshot(at, room).await.unwrap();
    assert_eq!(snapshot.room.head_event_seq, Seq(3));
    assert_eq!(snapshot.room.head_message_seq, Seq(2));
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(snapshot.members.len(), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM rooms")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    drop((a, b));
    network.stop().await;
}
