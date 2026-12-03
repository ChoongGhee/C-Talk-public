use crate::{
    auth::{self, timestamp},
    directory::{self, UserRow},
    history,
    http::{bearer, json_input, ApiError},
    messaging::{self, Delivery},
    rooms,
};
use axum::{
    extract::{
        rejection::{JsonRejection, PathRejection, QueryRejection},
        Path, Query, State,
    },
    http::{HeaderMap, StatusCode},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use ctalk_protocol::{
    AdminAudit, AdminOrganizationDelete, AdminPage, AdminPasswordReset, AdminResource, AdminRoom,
    AdminRoomPatch, AdminSession, AdminStatus, AdminUser, AdminUserCreate, AdminUserPatch,
    ErrorCode as Code, Organization, OrganizationDetails, Role, RoomKind, UserView,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

pub fn routes() -> Router<auth::State> {
    Router::new()
        .route("/status", get(status))
        .route("/{resource}", get(list))
        .route(
            "/users",
            get(|state, headers, query| {
                list(state, headers, Ok(Path(AdminResource::Users)), query)
            })
            .post(create_user),
        )
        .route("/users/{id}", patch(update_user))
        .route("/users/{id}/password", post(reset_password))
        .route(
            "/organizations",
            get(organizations).post(create_organization),
        )
        .route(
            "/organizations/{id}",
            put(update_organization).delete(delete_organization),
        )
        .route("/sessions/{id}", delete(revoke_session))
        .route("/rooms/{id}", patch(update_room))
}

async fn read<'a>(
    state: &'a auth::State,
    headers: &HeaderMap,
) -> Result<Transaction<'a, Postgres>, ApiError> {
    let (tx, user) = rooms::authenticated_snapshot(state, headers).await?;
    if !user.is_admin {
        return Err(ApiError(Code::Forbidden));
    }
    Ok(tx)
}

async fn lock<'a>(
    state: &'a auth::State,
    headers: &HeaderMap,
) -> Result<(Transaction<'a, Postgres>, Uuid), ApiError> {
    let digest = bearer(headers)?;
    let mut tx = state.pool.begin().await?;
    let user = auth::lock_account(&mut tx, &digest).await?;
    if !user.is_admin {
        return Err(ApiError(Code::Forbidden));
    }
    Ok((tx, user.user_id))
}

async fn status(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Json<AdminStatus>, ApiError> {
    read(&state, &headers).await?.commit().await?;
    let monitor = state.monitor.clone();
    Ok(Json(
        tokio::task::spawn_blocking(move || monitor.status())
            .await
            .map_err(|_| ApiError(Code::Unavailable))??,
    ))
}

#[derive(Deserialize)]
struct PageQuery {
    limit: Option<i64>,
    cursor: Option<Uuid>,
}

fn page<T: Serialize>(
    rows: impl IntoIterator<Item = (Uuid, T)>,
    limit: usize,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut rows: Vec<_> = rows.into_iter().collect();
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = rows.last().filter(|_| more).map(|(id, _)| id.to_string());
    json(AdminPage {
        items: rows.into_iter().map(|(_, row)| row).collect(),
        next_cursor,
    })
}

fn json(value: impl Serialize) -> Result<Json<serde_json::Value>, ApiError> {
    serde_json::to_value(value)
        .map(Json)
        .map_err(|_| ApiError(Code::Unavailable))
}

async fn list(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<AdminResource>, PathRejection>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut tx = read(&state, &headers).await?;
    let Path(resource) = path.map_err(|_| ApiError(Code::NotFound))?;
    let Query(query) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let limit = history::bounded(query.limit, 50, 1, 100)?;
    let fetch = limit + 1;
    let cursor = query.cursor;
    let limit = limit as usize;
    match resource {
        AdminResource::Users => {
            let rows = sqlx::query_as::<_, UserRow>(
                "SELECT user_id,login,display_name,role='ADMIN' AS is_admin,
                        disabled_at IS NOT NULL AS disabled,organization_id,email,job_grade,position,bio
                 FROM users WHERE $1::uuid IS NULL OR user_id>$1 ORDER BY user_id LIMIT $2",
            )
            .bind(cursor)
            .bind(fetch)
            .fetch_all(&mut *tx)
            .await?;
            page(
                rows.into_iter().map(|row| {
                    let user = AdminUser::from(row);
                    (user.user.user_id, user)
                }),
                limit,
            )
        }
        AdminResource::Sessions => {
            let rows=sqlx::query_as::<_,(Uuid,Uuid,OffsetDateTime)>(
                "SELECT s.session_id,s.user_id,s.expires_at FROM sessions s JOIN users u USING(user_id)
                 WHERE ($1::uuid IS NULL OR s.session_id>$1) AND s.revoked_at IS NULL
                   AND s.expires_at>statement_timestamp() AND u.disabled_at IS NULL
                 ORDER BY s.session_id LIMIT $2",
            ).bind(cursor).bind(fetch).fetch_all(&mut *tx).await?;
            let connected = state.connections.connected_sessions();
            page(
                rows.into_iter().map(|(session_id, user_id, expires)| {
                    (
                        session_id,
                        AdminSession {
                            session_id,
                            user_id,
                            expires_at: timestamp(expires),
                            connected: connected.contains(&session_id),
                        },
                    )
                }),
                limit,
            )
        }
        AdminResource::Rooms => {
            let rows=sqlx::query_as::<_,(Uuid,bool,String,bool,i64)>(
                "SELECT r.room_id,r.kind='direct',r.name,r.archived_at IS NOT NULL,
                   (SELECT count(*) FROM room_members m WHERE m.room_id=r.room_id AND m.left_at IS NULL)
                 FROM rooms r WHERE $1::uuid IS NULL OR r.room_id>$1 ORDER BY r.room_id LIMIT $2",
            ).bind(cursor).bind(fetch).fetch_all(&mut *tx).await?;
            page(
                rows.into_iter()
                    .map(|(room_id, direct, name, archived, count)| {
                        (
                            room_id,
                            AdminRoom {
                                room_id,
                                kind: if direct {
                                    RoomKind::Direct
                                } else {
                                    RoomKind::Group
                                },
                                name,
                                archived,
                                member_count: count as usize,
                            },
                        )
                    }),
                limit,
            )
        }
        AdminResource::Audit => {
            let before = if let Some(id) = cursor {
                Some(
                    sqlx::query_scalar::<_, OffsetDateTime>(
                        "SELECT occurred_at FROM admin_audit_logs WHERE audit_id=$1",
                    )
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .ok_or(ApiError(Code::InvalidRequest))?,
                )
            } else {
                None
            };
            let rows=sqlx::query_as::<_,(Uuid,Uuid,String,Uuid,OffsetDateTime,String)>(
                "SELECT audit_id,actor_user_id,action,target_id,occurred_at,result FROM admin_audit_logs
                 WHERE $1::uuid IS NULL OR (occurred_at,audit_id)<($2,$1)
                 ORDER BY occurred_at DESC,audit_id DESC LIMIT $3",
            ).bind(cursor).bind(before).bind(fetch).fetch_all(&mut *tx).await?;
            page(
                rows.into_iter()
                    .map(|(audit_id, actor_user_id, action, target_id, at, result)| {
                        (
                            audit_id,
                            AdminAudit {
                                audit_id,
                                actor_user_id,
                                action,
                                target_id,
                                occurred_at: timestamp(at),
                                result,
                            },
                        )
                    }),
                limit,
            )
        }
        AdminResource::Errors => json(state.monitor.errors(cursor, limit)?),
    }
}

async fn audit(
    db: &mut PgConnection,
    actor: Uuid,
    action: &str,
    target: Uuid,
    result: &str,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO admin_audit_logs(audit_id,actor_user_id,action,target_id,result) VALUES($1,$2,$3,$4,$5)")
        .bind(Uuid::new_v4()).bind(actor).bind(action).bind(target).bind(result).execute(db).await?;
    Ok(())
}

async fn create_user(
    State(state): State<auth::State>,
    headers: HeaderMap,
    input: Result<Json<AdminUserCreate>, JsonRejection>,
) -> Result<(StatusCode, Json<AdminUser>), ApiError> {
    read(&state, &headers).await?.commit().await?;
    let input = json_input(input)?;
    let display_name = auth::display_name(&input.display_name)?;
    let hash = state.temporary_password_hash(&input.password).await?;
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let profile = directory::validate_profile(&mut tx, input.profile).await?;
    let user_id =
        auth::insert_user(&mut *tx, &input.login, display_name, &hash, input.role).await?;
    sqlx::query("UPDATE users SET must_change_password=true WHERE user_id=$1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    directory::write_profile(&mut tx, user_id, display_name, &profile).await?;
    audit(&mut tx, actor, "user.create", user_id, "created").await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(AdminUser {
            user: UserView {
                user_id,
                display_name: display_name.into(),
                role: input.role,
            },
            disabled: false,
            login: Some(input.login),
            profile,
        }),
    ))
}

async fn reset_password(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    input: Result<Json<AdminPasswordReset>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    read(&state, &headers).await?.commit().await?;
    let Path(target) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let hash = state
        .temporary_password_hash(&json_input(input)?.password)
        .await?;
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    if actor == target {
        return Err(ApiError(Code::Forbidden));
    }
    let changed =
        sqlx::query("UPDATE users SET password_hash=$2,must_change_password=true WHERE user_id=$1")
            .bind(target)
            .bind(hash)
            .execute(&mut *tx)
            .await?;
    if changed.rows_affected() == 0 {
        return Err(ApiError(Code::NotFound));
    }
    let revoked = revoke_user_sessions(&mut tx, target).await?;
    audit(&mut tx, actor, "user.password.reset", target, "reset").await?;
    tx.commit().await?;
    for session in revoked {
        state.connections.end_session(session);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_user_sessions(db: &mut PgConnection, user: Uuid) -> Result<Vec<Uuid>, ApiError> {
    Ok(sqlx::query_scalar(
        "UPDATE sessions SET revoked_at=statement_timestamp() WHERE user_id=$1 AND revoked_at IS NULL RETURNING session_id",
    ).bind(user).fetch_all(db).await?)
}

async fn update_user(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    input: Result<Json<AdminUserPatch>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let Path(target) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let patch = json_input(input)?;
    if actor == target && (patch.role.is_some() || patch.disabled.is_some()) {
        return Err(ApiError(Code::Forbidden));
    }
    if patch.role.is_none()
        && patch.disabled.is_none()
        && patch.display_name.is_none()
        && patch.profile.is_none()
    {
        return Err(ApiError(Code::InvalidRequest));
    }
    let user = AdminUser::from(
        sqlx::query_as::<_, UserRow>(
            "SELECT user_id,login,display_name,role='ADMIN' AS is_admin,
                    disabled_at IS NOT NULL AS disabled,organization_id,email,job_grade,position,bio
             FROM users WHERE user_id=$1 FOR UPDATE",
        )
        .bind(target)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError(Code::NotFound))?,
    );
    let role = patch.role.unwrap_or(user.user.role);
    let disabled = patch.disabled.unwrap_or(user.disabled);
    let display_name = patch
        .display_name
        .as_deref()
        .map(auth::display_name)
        .transpose()?
        .unwrap_or(&user.user.display_name);
    let profile = match patch.profile {
        Some(profile) => directory::validate_profile(&mut tx, profile).await?,
        None => user.profile.clone(),
    };
    let profile_changed = display_name != user.user.display_name || profile != user.profile;
    let access_changed = (role, disabled) != (user.user.role, user.disabled);
    if !profile_changed && !access_changed {
        return Ok(StatusCode::NO_CONTENT);
    }
    if profile_changed {
        directory::write_profile(&mut tx, target, display_name, &profile).await?;
    }
    let label = if role == Role::Admin { "ADMIN" } else { "USER" };
    let revoked = if access_changed {
        sqlx::query(
            "UPDATE users SET role=$2,disabled_at=CASE WHEN $3 THEN COALESCE(disabled_at,statement_timestamp()) ELSE NULL END WHERE user_id=$1",
        ).bind(target).bind(label).bind(disabled).execute(&mut *tx).await?;
        revoke_user_sessions(&mut tx, target).await?
    } else {
        Vec::new()
    };
    audit(
        &mut tx,
        actor,
        "user.update",
        target,
        &format!("role={label}, disabled={disabled}"),
    )
    .await?;
    tx.commit().await?;
    for session in revoked {
        state.connections.end_session(session);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn organizations(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Json<Vec<Organization>>, ApiError> {
    let mut tx = read(&state, &headers).await?;
    Ok(Json(directory::organizations(&mut tx).await?))
}

async fn create_organization(
    State(state): State<auth::State>,
    headers: HeaderMap,
    input: Result<Json<OrganizationDetails>, JsonRejection>,
) -> Result<(StatusCode, Json<Organization>), ApiError> {
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let id = Uuid::new_v4();
    let org = directory::save_organization(&mut tx, id, json_input(input)?, true).await?;
    audit(&mut tx, actor, "organization.create", id, "created").await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(org)))
}

async fn update_organization(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    input: Result<Json<OrganizationDetails>, JsonRejection>,
) -> Result<Json<Organization>, ApiError> {
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let Path(id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let org = directory::save_organization(&mut tx, id, json_input(input)?, false).await?;
    audit(&mut tx, actor, "organization.update", id, "updated").await?;
    tx.commit().await?;
    Ok(Json(org))
}

async fn delete_organization(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    input: Result<Json<AdminOrganizationDelete>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let Path(id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    directory::remove_organization(&mut tx, id, json_input(input)?.move_members_to).await?;
    audit(&mut tx, actor, "organization.delete", id, "deleted").await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_session(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let Path(target) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    sqlx::query(
        "SELECT u.user_id FROM users u JOIN sessions s USING(user_id) WHERE s.session_id=$1 FOR UPDATE OF u",
    ).bind(target).fetch_optional(&mut *tx).await?.ok_or(ApiError(Code::NotFound))?;
    let changed=sqlx::query(
        "UPDATE sessions SET revoked_at=statement_timestamp() WHERE session_id=$1 AND revoked_at IS NULL AND expires_at>statement_timestamp()",
    ).bind(target).execute(&mut *tx).await?;
    if changed.rows_affected() > 0 {
        audit(&mut tx, actor, "session.revoke", target, "revoked").await?;
    }
    tx.commit().await?;
    state.connections.end_session(target);
    Ok(StatusCode::NO_CONTENT)
}

async fn update_room(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    input: Result<Json<AdminRoomPatch>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let _order = state.connections.mutations.lock().await;
    let (mut tx, actor) = lock(&state, &headers).await?;
    let Path(target) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    let patch = json_input(input)?;
    let room = rooms::lock(&mut tx, target).await?;
    let Some(updated) = rooms::set_archived(&mut tx, &room, patch.archived).await? else {
        return Ok(StatusCode::NO_CONTENT);
    };
    let event = messaging::record_event(&mut tx, target, actor, None, updated).await?;
    audit(
        &mut tx,
        actor,
        "room.archive.set",
        target,
        if patch.archived { "archived" } else { "active" },
    )
    .await?;
    let participants = rooms::participants(&mut tx, target).await?;
    tx.commit().await?;
    state.connections.broadcast(Delivery {
        events: vec![event],
        participants,
        inventory: vec![],
        read: None,
    });
    Ok(StatusCode::NO_CONTENT)
}
