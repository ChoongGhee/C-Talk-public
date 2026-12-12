use super::{account, authorized, bearer, timestamp, ApiError, AppState, Session, TokenKey};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, patch},
    Json, Router,
};
use ctalk_protocol::*;
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct AdminFixture {
    started: Instant,
    pub data: Arc<Mutex<AdminData>>,
}

pub(super) struct AdminData {
    pub users: Vec<AdminUser>,
    pub avatars: HashMap<Uuid, String>,
    pub passwords: HashMap<Uuid, TokenKey>,
    audit: Vec<AdminAudit>,
}

impl AdminFixture {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            data: Arc::new(Mutex::new(AdminData {
                users: ["alice", "bob", "charlie", "admin"]
                    .into_iter()
                    .map(|name| AdminUser {
                        user: account(name, "ctalk-test").expect("defined fixture account"),
                        disabled: false,
                        login: Some(name.into()),
                        profile: UserProfile::default(),
                    })
                    .collect(),
                audit: vec![],
                avatars: HashMap::new(),
                passwords: HashMap::new(),
            })),
        }
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/admin/status", get(status))
        .route("/api/v1/admin/{resource}", get(list))
        .route("/api/v1/admin/users/{id}", patch(update_user))
        .route("/api/v1/admin/sessions/{id}", delete(revoke_session))
        .route("/api/v1/admin/rooms/{id}", patch(update_room))
}

fn actor(records: &mut HashMap<TokenKey, Session>, headers: &HeaderMap) -> Result<Uuid, ApiError> {
    let session = authorized(records, bearer(headers)?)?;
    if session.user.role != Role::Admin {
        return Err(ApiError(ErrorCode::Forbidden));
    }
    Ok(session.user.user_id)
}

async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<AdminStatus>, ApiError> {
    actor(&mut state.records.lock().unwrap(), &headers)?;
    // Fixed values exercise the contract without exposing host metrics.
    Ok(Json(AdminStatus {
        uptime_seconds: Seq(state.admin.started.elapsed().as_secs() as i64),
        cpu_percent: 3.0,
        ram_used_bytes: Seq(64 * 1024 * 1024),
        disk_used_bytes: Seq(128 * 1024 * 1024),
        disk_total_bytes: Seq(1024 * 1024 * 1024),
        database_ok: true,
    }))
}

fn page<T: Serialize>(
    mut rows: Vec<(Uuid, T)>,
    cursor: Option<Uuid>,
    limit: usize,
) -> Result<Json<serde_json::Value>, ApiError> {
    rows.sort_unstable_by_key(|(id, _)| *id);
    if let Some(cursor) = cursor {
        rows.retain(|(id, _)| *id > cursor);
    }
    let next_cursor = (rows.len() > limit).then(|| rows[limit - 1].0.to_string());
    let items = rows.into_iter().take(limit).map(|(_, row)| row).collect();
    let value = serde_json::to_value(AdminPage::<T> { items, next_cursor })
        .map_err(|_| ApiError(ErrorCode::Unknown))?;
    Ok(Json(value))
}

async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(resource): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut records = state.records.lock().unwrap();
    actor(&mut records, &headers)?;
    let invalid = || ApiError(ErrorCode::InvalidRequest);
    let cursor = query
        .get("cursor")
        .map(|text| text.parse())
        .transpose()
        .map_err(|_| invalid())?;
    let limit = query
        .get("limit")
        .map(|text| text.parse())
        .transpose()
        .map_err(|_| invalid())?
        .unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(invalid());
    }
    match resource.as_str() {
        "users" => page(
            state
                .admin
                .data
                .lock()
                .unwrap()
                .users
                .iter()
                .map(|user| (user.user.user_id, user.clone()))
                .collect(),
            cursor,
            limit,
        ),
        "sessions" => page(
            records
                .values()
                .filter(|session| session.validate().is_ok())
                .map(|session| {
                    (
                        session.id,
                        AdminSession {
                            session_id: session.id,
                            user_id: session.user.user_id,
                            expires_at: timestamp(session.expires),
                            connected: session.connection.is_some(),
                        },
                    )
                })
                .collect(),
            cursor,
            limit,
        ),
        "rooms" => page(
            state
                .fixture
                .data
                .lock()
                .unwrap()
                .rooms
                .iter()
                .map(|room| {
                    (
                        room.id,
                        AdminRoom {
                            room_id: room.id,
                            kind: room.kind,
                            name: room.name.clone(),
                            archived: room.archived,
                            member_count: room.members.len(),
                        },
                    )
                })
                .collect(),
            cursor,
            limit,
        ),
        "audit" => page(
            state
                .admin
                .data
                .lock()
                .unwrap()
                .audit
                .iter()
                .map(|entry| (entry.audit_id, entry.clone()))
                .collect(),
            cursor,
            limit,
        ),
        "errors" => page::<AdminError>(vec![], cursor, limit),
        _ => Err(invalid()),
    }
}

fn audit(data: &mut AdminData, actor: Uuid, action: &str, target: Uuid) {
    data.audit.push(AdminAudit {
        audit_id: Uuid::new_v4(),
        actor_user_id: actor,
        action: action.into(),
        target_id: target,
        occurred_at: timestamp(OffsetDateTime::now_utc()),
        result: "OK".into(),
    });
}

async fn update_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    input: Result<Json<AdminUserPatch>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let mut records = state.records.lock().unwrap();
    let actor = actor(&mut records, &headers)?;
    let Json(input) = input.map_err(|_| ApiError(ErrorCode::InvalidRequest))?;
    let mut data = state.admin.data.lock().unwrap();
    let user = data
        .users
        .iter_mut()
        .find(|user| user.user.user_id == id)
        .ok_or(ApiError(ErrorCode::InvalidRequest))?;
    let disabled = input.disabled.unwrap_or(user.disabled);
    let role = input.role.unwrap_or(user.user.role);
    if actor == id && (disabled || role != Role::Admin) {
        return Err(ApiError(ErrorCode::Forbidden));
    }
    if disabled != user.disabled || role != user.user.role {
        user.disabled = disabled;
        user.user.role = role;
        for session in records
            .values_mut()
            .filter(|session| session.user.user_id == id)
        {
            session.revoke();
        }
        audit(&mut data, actor, "user.update", id);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let mut records = state.records.lock().unwrap();
    let actor = actor(&mut records, &headers)?;
    let session = records
        .values_mut()
        .find(|session| session.id == id)
        .ok_or(ApiError(ErrorCode::InvalidRequest))?;
    if !session.revoked {
        session.revoke();
        audit(
            &mut state.admin.data.lock().unwrap(),
            actor,
            "session.revoke",
            id,
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn update_room(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    input: Result<Json<AdminRoomPatch>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let mut records = state.records.lock().unwrap();
    let actor = actor(&mut records, &headers)?;
    let Json(input) = input.map_err(|_| ApiError(ErrorCode::InvalidRequest))?;
    let mut admin = state.admin.data.lock().unwrap();
    let mut data = state.fixture.data.lock().unwrap();
    let room = data
        .rooms
        .iter_mut()
        .find(|room| room.id == id)
        .ok_or(ApiError(ErrorCode::RoomNotFound))?;
    if room.archived != input.archived {
        room.archived = input.archived;
        let event = RoomEvent {
            event_id: Uuid::new_v4(),
            room_id: id,
            event_seq: Seq(room.events.len() as i64 + 1),
            actor_user_id: Some(actor),
            command_id: None,
            occurred_at: timestamp(OffsetDateTime::now_utc()),
            payload: RoomEventBody::RoomUpdated {
                thread_change: None,
                name: room.name.clone(),
                archived: room.archived,
                announcement: None,
                cover: None,
            },
        };
        room.events.push(event.clone());
        audit(&mut admin, actor, "room.archive.set", id);
        state
            .fixture
            .push
            .send(super::fixture_sync::Live::Event(event))
            .ok();
    }
    Ok(StatusCode::NO_CONTENT)
}
