use crate::{auth, http::{bearer, json_input, ApiError}, rooms};
use axum::{
    extract::{
        rejection::{JsonRejection, PathRejection, QueryRejection},
        Path, Query, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use ctalk_protocol::{
    AdminUser, DirectoryMember, DirectorySnapshot, ErrorCode as Code, Organization,
    OrganizationDetails, UserProfile, UserView, AVATAR_BASE64_LIMIT,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct UserRow {
    user_id: Uuid,
    login: Option<String>,
    display_name: String,
    is_admin: bool,
    disabled: bool,
    organization_id: Option<Uuid>,
    email: Option<String>,
    job_grade: Option<String>,
    position: Option<String>,
    bio: Option<String>,
}

#[derive(sqlx::FromRow)]
struct DirectoryRow {
    #[sqlx(flatten)]
    user: UserRow,
    avatar_jpeg: Option<String>,
}

impl From<UserRow> for AdminUser {
    fn from(row: UserRow) -> Self {
        Self {
            user: UserView {
                user_id: row.user_id,
                display_name: row.display_name,
                role: auth::role(row.is_admin),
            },
            disabled: row.disabled,
            login: row.login,
            profile: UserProfile {
                organization_id: row.organization_id,
                email: row.email,
                job_grade: row.job_grade,
                position: row.position,
                bio: row.bio,
            },
        }
    }
}

pub(crate) async fn organizations(db: &mut PgConnection) -> Result<Vec<Organization>, ApiError> {
    Ok(
        sqlx::query_as::<_, (Uuid, Option<Uuid>, String, i32, bool)>(
            "SELECT organization_id,parent_id,name,sort_order,active FROM organizations
             ORDER BY parent_id NULLS FIRST,sort_order,name,organization_id",
        )
        .fetch_all(db)
        .await?
        .into_iter()
        .map(
            |(organization_id, parent_id, name, sort_order, active)| Organization {
                organization_id,
                details: OrganizationDetails {
                    parent_id,
                    name,
                    sort_order,
                    active,
                },
            },
        )
        .collect(),
    )
}

async fn listed_members(
    db: &mut PgConnection,
    organization_id: Option<Uuid>,
    user_id: Option<Uuid>,
    name: Option<&str>,
) -> Result<Vec<DirectoryMember>, ApiError> {
    Ok(sqlx::query_as::<_, DirectoryRow>(
        "SELECT user_id,NULL::text AS login,display_name,role='ADMIN' AS is_admin,
                false AS disabled,organization_id,email,job_grade,position,bio,avatar_jpeg FROM users
         WHERE disabled_at IS NULL
           AND ($1::uuid IS NULL OR organization_id=$1)
           AND ($2::uuid IS NULL OR user_id=$2)
           AND ($3::text IS NULL OR strpos(lower(display_name),lower($3))>0)
         ORDER BY display_name,user_id",
    )
    .bind(organization_id)
    .bind(user_id)
    .bind(name)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| {
        let AdminUser { user, profile, .. } = row.user.into();
        DirectoryMember { user, profile, avatar_jpeg: row.avatar_jpeg }
    })
    .collect())
}

pub async fn set_avatar(
    State(state): State<auth::State>,
    headers: HeaderMap,
    body: Result<Json<Option<String>>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let digest = bearer(&headers)?;
    let mut tx = state.pool.begin().await?;
    let user = auth::authenticate(&mut tx, &digest).await?;
    let avatar = json_input(body)?;
    update_avatar(&mut tx, user.user_id, avatar.as_deref(), None).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn update_avatar(
    db: &mut PgConnection,
    user: Uuid,
    avatar: Option<&str>,
    original: Option<&[u8]>,
) -> Result<(), ApiError> {
    if let Some(encoded) = avatar {
        validate_avatar_jpeg(encoded)?;
    }
    let updated = sqlx::query(
        "UPDATE users SET avatar_jpeg=$2,
            avatar_original=CASE WHEN $3::bytea IS NOT NULL OR avatar_jpeg IS DISTINCT FROM $2
                                 THEN $3 ELSE avatar_original END
         WHERE user_id=$1 AND disabled_at IS NULL",
    )
        .bind(user)
        .bind(avatar)
        .bind(original)
        .execute(db)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError(Code::SessionRevoked));
    }
    Ok(())
}

pub(crate) fn validate_avatar_jpeg(encoded: &str) -> Result<(), ApiError> {
    let invalid = || ApiError(Code::InvalidRequest);
    if encoded.len() > AVATAR_BASE64_LIMIT {
        return Err(invalid());
    }
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
    let mut decoder = jpeg_decoder::Decoder::new(bytes.as_slice());
    const SIDE: u16 = 96;
    decoder.set_max_decoding_buffer_size(usize::from(SIDE) * usize::from(SIDE) * 4);
    decoder.read_info().map_err(|_| invalid())?;
    if !decoder.info().is_some_and(|info| info.width == SIDE && info.height == SIDE) {
        return Err(invalid());
    }
    decoder.decode().map_err(|_| invalid())?;
    Ok(())
}

pub async fn snapshot(
    State(state): State<auth::State>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (mut tx, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    let snapshot = DirectorySnapshot {
        organizations: organizations(&mut tx).await?,
        members: listed_members(&mut tx, None, None, None).await?,
    };
    tx.commit().await?;

    let bytes = serde_json::to_vec(&snapshot).map_err(|_| ApiError(Code::Unavailable))?;
    let fingerprint: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let etag = HeaderValue::from_str(&format!("\"{fingerprint}\""))
        .map_err(|_| ApiError(Code::Unavailable))?;
    let mut response = if headers.get(header::IF_NONE_MATCH) == Some(&etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, "application/json")], bytes).into_response()
    };
    response.headers_mut().insert(header::ETAG, etag);
    Ok(response)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MembersQuery {
    organization_id: Option<Uuid>,
    q: Option<String>,
}

pub async fn members(
    State(state): State<auth::State>,
    headers: HeaderMap,
    query: Result<Query<MembersQuery>, QueryRejection>,
) -> Result<Json<Vec<DirectoryMember>>, ApiError> {
    let (mut tx, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Query(query) = query.map_err(|_| ApiError(Code::InvalidRequest))?;
    let name = normalize(query.q, 256)?;
    Ok(Json(
        listed_members(&mut tx, query.organization_id, None, name.as_deref()).await?,
    ))
}

pub async fn member(
    State(state): State<auth::State>,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<DirectoryMember>, ApiError> {
    let (mut tx, _) = rooms::authenticated_snapshot(&state, &headers).await?;
    let Path(id) = path.map_err(|_| ApiError(Code::InvalidRequest))?;
    listed_members(&mut tx, None, Some(id), None)
        .await?
        .pop()
        .map(Json)
        .ok_or(ApiError(Code::NotFound))
}

fn normalize(value: Option<String>, max_bytes: usize) -> Result<Option<String>, ApiError> {
    let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(ApiError(Code::InvalidRequest));
    }
    Ok(Some(value.into()))
}

pub(crate) async fn validate_profile(
    db: &mut PgConnection,
    mut profile: UserProfile,
) -> Result<UserProfile, ApiError> {
    profile.email = normalize(profile.email, 254)?;
    if let Some(email) = &profile.email {
        if email.chars().any(char::is_whitespace)
            || !email.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty() && !domain.is_empty() && !domain.contains('@')
            })
        {
            return Err(ApiError(Code::InvalidRequest));
        }
    }
    profile.job_grade = normalize(profile.job_grade, 128)?;
    profile.position = normalize(profile.position, 128)?;
    profile.bio = normalize(profile.bio, 1024)?;
    if let Some(id) = profile.organization_id {
        sqlx::query("SELECT 1 FROM organizations WHERE organization_id=$1 FOR KEY SHARE")
            .bind(id)
            .fetch_optional(db)
            .await?
            .ok_or(ApiError(Code::InvalidRequest))?;
    }
    Ok(profile)
}

pub(crate) async fn write_profile(
    db: &mut PgConnection,
    user: Uuid,
    display_name: &str,
    profile: &UserProfile,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE users SET display_name=$2,organization_id=$3,email=$4,job_grade=$5,position=$6,bio=$7
         WHERE user_id=$1",
    )
    .bind(user)
    .bind(display_name)
    .bind(profile.organization_id)
    .bind(profile.email.as_deref())
    .bind(profile.job_grade.as_deref())
    .bind(profile.position.as_deref())
    .bind(profile.bio.as_deref())
    .execute(db)
    .await?;
    Ok(())
}

pub(crate) async fn save_organization(
    db: &mut PgConnection,
    id: Uuid,
    mut details: OrganizationDetails,
    create: bool,
) -> Result<Organization, ApiError> {
    details.name = normalize(Some(details.name), 256)?.ok_or(ApiError(Code::InvalidRequest))?;
    if details.sort_order < 0 {
        return Err(ApiError(Code::InvalidRequest));
    }
    // Serialize hierarchy writes so concurrent moves cannot introduce a cycle.
    sqlx::query("LOCK TABLE organizations IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *db)
        .await?;
    if let Some(parent) = details.parent_id {
        let (exists, cycle): (bool, bool) = sqlx::query_as(
            "WITH RECURSIVE ancestors AS (
                 SELECT organization_id,parent_id FROM organizations WHERE organization_id=$1
                 UNION
                 SELECT o.organization_id,o.parent_id FROM organizations o
                 JOIN ancestors a ON a.parent_id=o.organization_id
             )
             SELECT count(*) > 0,COALESCE(bool_or(organization_id=$2),false) FROM ancestors",
        )
        .bind(parent)
        .bind(id)
        .fetch_one(&mut *db)
        .await?;
        if !exists || cycle {
            return Err(ApiError(Code::InvalidRequest));
        }
    }
    let sql = if create {
        "INSERT INTO organizations (organization_id,parent_id,name,sort_order,active) VALUES ($1,$2,$3,$4,$5)"
    } else {
        "UPDATE organizations SET parent_id=$2,name=$3,sort_order=$4,active=$5 WHERE organization_id=$1"
    };
    let result = sqlx::query(sql)
        .bind(id)
        .bind(details.parent_id)
        .bind(&details.name)
        .bind(details.sort_order)
        .bind(details.active)
        .execute(db)
        .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError(Code::NotFound));
    }
    Ok(Organization {
        organization_id: id,
        details,
    })
}

pub(crate) async fn remove_organization(
    db: &mut PgConnection,
    id: Uuid,
    move_members_to: Option<Uuid>,
) -> Result<(), ApiError> {
    sqlx::query("LOCK TABLE organizations IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *db)
        .await?;
    let parent = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT parent_id FROM organizations WHERE organization_id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ApiError(Code::NotFound))?;
    if let Some(target) = move_members_to {
        if target == id
            || sqlx::query("SELECT 1 FROM organizations WHERE organization_id=$1 AND active")
                .bind(target)
                .fetch_optional(&mut *db)
                .await?
                .is_none()
        {
            return Err(ApiError(Code::InvalidRequest));
        }
    }
    sqlx::query("UPDATE organizations SET parent_id=$2 WHERE parent_id=$1")
        .bind(id)
        .bind(parent)
        .execute(&mut *db)
        .await?;
    sqlx::query("UPDATE users SET organization_id=$2 WHERE organization_id=$1")
        .bind(id)
        .bind(move_members_to)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM organizations WHERE organization_id=$1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}
