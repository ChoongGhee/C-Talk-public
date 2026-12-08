use crate::{auth, http};
use axum::{
    body::{to_bytes, Body},
    http::{header, Method, Request, StatusCode},
    response::Response,
    Router,
};
use ctalk_protocol::{
    AdminPage, AdminUser, ErrorBody, ErrorCode, Lease, LoginResponse, Role, REQUEST_ID_HEADER,
};
use serde::de::DeserializeOwned;
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "synthetic-step08!";

mod attachments;
mod messaging;

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> Response {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
}

async fn sign_in(app: &Router, login: &str, password: &str) -> Response {
    call(
        app,
        Method::POST,
        ctalk_protocol::LOGIN_PATH,
        None,
        Some(json!({
            "login": login, "password": password, "clientInstanceId": Uuid::new_v4(),
        })),
    )
    .await
}

async fn decode<T: DeserializeOwned>(res: Response, status: StatusCode) -> T {
    assert_eq!(res.status(), status);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    if status == StatusCode::UNAUTHORIZED {
        assert_eq!(res.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
    serde_json::from_slice(&to_bytes(res.into_body(), 8192).await.unwrap()).unwrap()
}

#[tokio::test]
async fn correlates_requests_without_echoing_unvalidated_headers() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://fixture@127.0.0.1/fixture")
        .unwrap();
    let app = http::router(auth::State::new(pool, auth::DuplicateLogin::Reject).unwrap());
    let id = Uuid::new_v4().to_string();
    for (headers, preserve) in [
        (vec![id.as_str()], true),
        (vec![], false),
        (vec!["synthetic-non-uuid-header"], false),
        (vec!["00000000-0000-0000-0000-000000000000"], false),
        (vec![id.as_str(), "duplicate-header"], false),
    ] {
        let mut request = Request::post(ctalk_protocol::RENEW_PATH);
        for value in headers {
            request = request.header(REQUEST_ID_HEADER, value);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let echoed = response.headers()[REQUEST_ID_HEADER].to_str().unwrap();
        assert_eq!(Uuid::parse_str(echoed).unwrap().get_version_num(), 4);
        assert_eq!(echoed == id, preserve);
        assert_eq!(
            response.extensions().get::<ErrorCode>(),
            Some(&ErrorCode::AuthRequired)
        );
        let body: ErrorBody = decode(response, StatusCode::UNAUTHORIZED).await;
        assert_eq!(body.code, ErrorCode::AuthRequired);
    }
}

#[sqlx::test]
#[ignore = "requires a disposable PostgreSQL test cluster with CREATE DATABASE"]
async fn postgres_session_and_role_contract(pool: PgPool) {
    let alice = auth::create_user(&pool, "alice", "Test Alice", PASSWORD, Role::User)
        .await
        .unwrap();
    auth::create_user(&pool, "admin", "Test Admin", PASSWORD, Role::Admin)
        .await
        .unwrap();
    let app = http::router(auth::State::new(pool.clone(), auth::DuplicateLogin::Reject).unwrap());
    let users = "/api/v1/admin/users";
    let renew = ctalk_protocol::RENEW_PATH;
    let logout = ctalk_protocol::SESSION_PATH;
    let wrong: ErrorBody = decode(
        sign_in(&app, "alice", "incorrect").await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let unknown: ErrorBody = decode(
        sign_in(&app, "unknown", "incorrect").await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(wrong, unknown);
    assert_eq!(wrong.code, ErrorCode::AuthFailed);
    let missing: ErrorBody = decode(
        call(&app, Method::GET, users, None, None).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(missing.code, ErrorCode::AuthRequired);

    // One DB row wins concurrent logins, even across separate application states.
    let peer = http::router(auth::State::new(pool.clone(), auth::DuplicateLogin::Reject).unwrap());
    let (a, b) = tokio::join!(
        sign_in(&app, "alice", PASSWORD),
        sign_in(&peer, "alice", PASSWORD)
    );
    let (winner, loser) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    let first: LoginResponse = decode(winner, StatusCode::OK).await;
    let time_to_cap = |login: &LoginResponse| {
        use time::{format_description::well_known::Rfc3339, OffsetDateTime};
        (OffsetDateTime::parse(&login.absolute_expires_at, &Rfc3339).unwrap()
            - OffsetDateTime::parse(&login.expires_at, &Rfc3339).unwrap())
        .whole_seconds()
    };
    assert_eq!(time_to_cap(&first), 43_200 - 300);
    let duplicate: ErrorBody = decode(loser, StatusCode::CONFLICT).await;
    assert_eq!(duplicate.code, ErrorCode::SessionActive);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sessions WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(alice)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    let digest: Vec<u8> =
        sqlx::query_scalar("SELECT token_digest FROM sessions WHERE session_id = $1")
            .bind(first.session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(digest, auth::digest(&first.session_token));

    let first_token = Some(first.session_token.as_str());
    let forbidden: ErrorBody = decode(
        call(&app, Method::GET, users, first_token, None).await,
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(forbidden.code, ErrorCode::Forbidden);
    // Shorten the absolute lease, then prove renew preserves the token and caps the next expiry.
    sqlx::query(
        "UPDATE sessions SET expires_at = now() + interval '40 seconds',
        absolute_expires_at = now() + interval '60 seconds' WHERE session_id = $1",
    )
    .bind(first.session_id)
    .execute(&pool)
    .await
    .unwrap();
    let lease: Lease = decode(
        call(&peer, Method::POST, renew, first_token, None).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(lease.expires_at, lease.absolute_expires_at);

    let replace = http::router(
        auth::State::new(pool.clone(), auth::DuplicateLogin::Replace)
            .unwrap()
            .with_session_lifetime(28_800)
            .unwrap(),
    );
    let second: LoginResponse =
        decode(sign_in(&replace, "alice", PASSWORD).await, StatusCode::OK).await;
    assert_eq!(time_to_cap(&second), 28_800 - 300);
    assert_ne!(first.session_id, second.session_id);
    let old: ErrorBody = decode(
        call(&app, Method::POST, renew, first_token, None).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(old.code, ErrorCode::SessionRevoked);
    let second_token = Some(second.session_token.as_str());
    sqlx::query(
        "UPDATE sessions SET expires_at = now() - interval '1 second' WHERE session_id = $1",
    )
    .bind(second.session_id)
    .execute(&pool)
    .await
    .unwrap();
    let expired: ErrorBody = decode(
        call(&app, Method::POST, renew, second_token, None).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(expired.code, ErrorCode::SessionExpired);
    let third: LoginResponse = decode(sign_in(&app, "alice", PASSWORD).await, StatusCode::OK).await;
    let third_token = Some(third.session_token.as_str());
    assert_eq!(
        call(&app, Method::DELETE, logout, third_token, None)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let revoked: ErrorBody = decode(
        call(&app, Method::POST, renew, third_token, None).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(revoked.code, ErrorCode::SessionRevoked);
    sqlx::query("UPDATE users SET disabled_at = now() WHERE user_id = $1")
        .bind(alice)
        .execute(&pool)
        .await
        .unwrap();
    let disabled: ErrorBody = decode(
        sign_in(&app, "alice", PASSWORD).await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(disabled, unknown);

    let admin: LoginResponse = decode(sign_in(&app, "admin", PASSWORD).await, StatusCode::OK).await;
    let token = Some(admin.session_token.as_str());
    let page: AdminPage<AdminUser> = decode(
        call(&app, Method::GET, &format!("{users}?limit=1"), token, None).await,
        StatusCode::OK,
    )
    .await;
    let next = format!("{users}?limit=1&cursor={}", page.next_cursor.unwrap());
    let other: AdminPage<AdminUser> = decode(
        call(&app, Method::GET, &next, token, None).await,
        StatusCode::OK,
    )
    .await;
    assert!(other.next_cursor.is_none());
    assert_ne!(page.items[0].user.user_id, other.items[0].user.user_id);
    assert!(page
        .items
        .iter()
        .chain(&other.items)
        .any(|row| row.user.user_id == alice && row.disabled));

    assert_eq!(
        call(&app, Method::GET, "/readyz", None, None)
            .await
            .status(),
        StatusCode::OK
    );
    pool.close().await;
    let down: ErrorBody = decode(
        call(&app, Method::GET, "/readyz", None, None).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert!(down.retryable);
    assert_eq!(
        call(&app, Method::GET, "/healthz", None, None)
            .await
            .status(),
        StatusCode::OK
    );
}
