use super::*;

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_admin_password_reset_and_organization_removal(pool: PgPool) {
    auth::create_user(&pool, "operator", "Operator", PASSWORD, Role::Admin)
        .await
        .unwrap();
    let network = network(&pool).await;
    let Network {
        app, api, url, tls, ..
    } = &network;
    let operator = login(api, "operator").await;
    let token = Some(operator.session_token.as_str());
    let orgs = "/api/v1/admin/organizations";
    let org_data = |name, parent: Option<Uuid>| json!({"name":name,"parentId":parent,"sortOrder":0,"active":true});
    let source: Organization = decode(
        call(
            app,
            Method::POST,
            orgs,
            token,
            Some(org_data("Source", None)),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let child: Organization = decode(
        call(
            app,
            Method::POST,
            orgs,
            token,
            Some(org_data("Child", Some(source.organization_id))),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let temporary = "one";
    let user: AdminUser = decode(
        call(
            app,
            Method::POST,
            "/api/v1/admin/users",
            token,
            Some(json!({
                "login":"managed","displayName":"Managed","password":temporary,"role":"USER",
                "profile":{"organizationId":source.organization_id}
            })),
        )
        .await,
        StatusCode::CREATED,
    )
    .await;
    let blocked: ErrorBody = decode(
        sign_in(app, "managed", temporary).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(blocked.code, ErrorCode::PasswordChangeRequired);
    let session_count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id=$1")
        .bind(user.user.user_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(session_count, 0);
    let fresh = "새로";
    let change = |old: &str, new: &str| {
        json!({
            "login":"managed","currentPassword":old,"newPassword":new,
        })
    };
    for (old, new, status, code) in [
        (
            "wrong old password",
            fresh,
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthFailed,
        ),
        (
            temporary,
            temporary,
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidPassword,
        ),
    ] {
        let denied: ErrorBody = decode(
            call(
                app,
                Method::POST,
                INITIAL_PASSWORD_PATH,
                None,
                Some(change(old, new)),
            )
            .await,
            status,
        )
        .await;
        assert_eq!(denied.code, code);
    }
    assert_eq!(
        call(
            app,
            Method::POST,
            INITIAL_PASSWORD_PATH,
            None,
            Some(change(temporary, fresh))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let logged: LoginResponse = decode(sign_in(app, "managed", fresh).await, StatusCode::OK).await;
    let user_token = Some(logged.session_token.as_str());
    let mut conn = socket(url, tls, &logged.session_token, SUBPROTOCOL)
        .await
        .unwrap();
    ready(&mut conn, logged.session_id).await;

    let changed = "x";
    let password_change = |old, new| json!({"currentPassword":old,"newPassword":new});
    for (authorization, old, new, status, code) in [
        (
            None,
            fresh,
            changed,
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthRequired,
        ),
        (
            user_token,
            "incorrect",
            changed,
            StatusCode::UNAUTHORIZED,
            ErrorCode::AuthFailed,
        ),
        (
            user_token,
            fresh,
            " ",
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidPassword,
        ),
        (
            user_token,
            fresh,
            fresh,
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidPassword,
        ),
    ] {
        let denied: ErrorBody = decode(
            call(
                app,
                Method::PUT,
                INITIAL_PASSWORD_PATH,
                authorization,
                Some(password_change(old, new)),
            )
            .await,
            status,
        )
        .await;
        assert_eq!(denied.code, code);
    }
    assert_eq!(
        call(
            app,
            Method::PUT,
            INITIAL_PASSWORD_PATH,
            user_token,
            Some(password_change(fresh, changed))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT,
    );
    assert!(api.rooms(&logged.session_token).await.is_ok());
    let old: ErrorBody = decode(
        sign_in(app, "managed", fresh).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(old.code, ErrorCode::AuthFailed);

    let reset = format!("/api/v1/admin/users/{}/password", user.user.user_id);
    let delete = format!("{orgs}/{}", source.organization_id);
    let replacement = "two";
    let move_to = json!({"moveMembersTo":child.organization_id});
    assert_eq!(
        call(
            app,
            Method::POST,
            &reset,
            user_token,
            Some(json!({"password":replacement}))
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            app,
            Method::DELETE,
            &delete,
            user_token,
            Some(move_to.clone())
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            app,
            Method::DELETE,
            &delete,
            token,
            Some(json!({"moveMembersTo":source.organization_id}))
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        call(app, Method::DELETE, &delete, token, Some(move_to))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let destination: Option<Uuid> =
        sqlx::query_scalar("SELECT organization_id FROM users WHERE user_id=$1")
            .bind(user.user.user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(destination, Some(child.organization_id));
    let parent: Option<Uuid> =
        sqlx::query_scalar("SELECT parent_id FROM organizations WHERE organization_id=$1")
            .bind(child.organization_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(parent, None);
    assert_eq!(
        call(
            app,
            Method::DELETE,
            &format!("{orgs}/{}", child.organization_id),
            token,
            Some(json!({"moveMembersTo":null}))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let destination: Option<Uuid> =
        sqlx::query_scalar("SELECT organization_id FROM users WHERE user_id=$1")
            .bind(user.user.user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(destination, None);

    assert_eq!(
        call(
            app,
            Method::POST,
            &reset,
            token,
            Some(json!({"password":replacement}))
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    closed(&mut conn, SESSION_ENDED).await;
    assert!(matches!(
        api.rooms(&logged.session_token).await,
        Err(ClientError::Remote(ErrorCode::SessionRevoked))
    ));
    let old: ErrorBody = decode(
        sign_in(app, "managed", changed).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(old.code, ErrorCode::AuthFailed);
    let blocked_again: ErrorBody = decode(
        sign_in(app, "managed", replacement).await,
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(blocked_again.code, ErrorCode::PasswordChangeRequired);
    let audit: AdminPage<AdminAudit> = decode(
        call(app, Method::GET, "/api/v1/admin/audit", token, None).await,
        StatusCode::OK,
    )
    .await;
    assert!(
        audit
            .items
            .iter()
            .any(|entry| entry.action == "user.password.reset"
                && entry.target_id == user.user.user_id)
    );
    assert_eq!(
        audit
            .items
            .iter()
            .filter(|entry| entry.action == "organization.delete")
            .count(),
        2
    );
    drop(conn);
    network.stop().await;
}
