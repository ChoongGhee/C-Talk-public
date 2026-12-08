use crate::http::ApiError;
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ctalk_protocol::{
    ErrorCode, InitialPasswordChange, Lease, LoginRequest, LoginResponse, PasswordChange, Role,
    UserView,
};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use time::{macros::format_description, OffsetDateTime, UtcOffset};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

const MAX_PASSWORD_BYTES: usize = 1024;
const IDLE_SECONDS: u32 = 300;
pub(crate) const DEFAULT_SESSION_MAX_SECONDS: u32 = 12 * 60 * 60;

#[derive(Clone, Copy, Debug)]
pub enum DuplicateLogin {
    Reject,
    Replace,
}

#[derive(Clone)]
pub struct State {
    pub pool: PgPool,
    pub attachments: Option<Arc<crate::attachments::Storage>>,
    pub connections: Arc<crate::socket::Registry>,
    pub monitor: Arc<crate::monitoring::Monitor>,
    policy: DuplicateLogin,
    max_session_seconds: u32,
    dummy_hash: Arc<str>,
    verification_slots: Arc<Semaphore>,
}

impl State {
    pub fn new(pool: PgPool, policy: DuplicateLogin) -> Result<Self, ApiError> {
        Ok(Self {
            pool,
            attachments: None,
            connections: Arc::default(),
            monitor: Arc::default(),
            policy,
            max_session_seconds: DEFAULT_SESSION_MAX_SECONDS,
            dummy_hash: hash_password(&random::<32>()?)?.into(),
            verification_slots: Arc::new(Semaphore::new(4)),
        })
    }

    pub(crate) fn with_session_lifetime(mut self, seconds: u32) -> Result<Self, &'static str> {
        if !(IDLE_SECONDS..=604_800).contains(&seconds) {
            return Err("CTALK_SESSION_MAX_SECONDS must be between 300 and 604800");
        }
        self.max_session_seconds = seconds;
        Ok(self)
    }

    fn password_slot(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        self.verification_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError(ErrorCode::Unavailable))
    }

    pub(crate) async fn temporary_password_hash(&self, password: &str) -> Result<String, ApiError> {
        new_password_hash(password, Some(self.password_slot()?)).await
    }
}

fn random<const N: usize>() -> Result<[u8; N], ApiError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| ApiError(ErrorCode::Unavailable))?;
    Ok(bytes)
}

fn hash_password(password: &[u8]) -> Result<String, ApiError> {
    let salt =
        SaltString::encode_b64(&random::<16>()?).map_err(|_| ApiError(ErrorCode::Unavailable))?;
    Argon2::default()
        .hash_password(password, &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| ApiError(ErrorCode::Unavailable))
}

fn valid_login(login: &str) -> bool {
    (1..=128).contains(&login.len()) && !login.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub(crate) fn display_name(value: &str) -> Result<&str, ApiError> {
    let value = value.trim();
    if !(1..=256).contains(&value.len()) || value.chars().any(char::is_control) {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    Ok(value)
}

pub async fn create_user<'e>(
    db: impl sqlx::PgExecutor<'e>,
    login: &str,
    display_name: &str,
    password: &str,
    role: Role,
) -> Result<Uuid, ApiError> {
    let hash = new_password_hash(password, None).await?;
    insert_user(db, login, display_name, &hash, role).await
}

fn validate_new_password(password: &str) -> Result<(), ApiError> {
    if password.len() > MAX_PASSWORD_BYTES || password.trim().is_empty() {
        return Err(ApiError(ErrorCode::InvalidPassword));
    }
    Ok(())
}

async fn new_password_hash(
    password: &str,
    slot: Option<OwnedSemaphorePermit>,
) -> Result<String, ApiError> {
    validate_new_password(password)?;
    let secret = password.as_bytes().to_vec();
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        hash_password(&secret)
    })
    .await
    .map_err(|_| ApiError(ErrorCode::Unavailable))?
}

pub(crate) async fn insert_user<'e>(
    db: impl sqlx::PgExecutor<'e>,
    login: &str,
    display_name: &str,
    hash: &str,
    role: Role,
) -> Result<Uuid, ApiError> {
    let display_name = self::display_name(display_name)?;
    if !valid_login(login) {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let id = Uuid::new_v4();
    let inserted = sqlx::query(
        "INSERT INTO users (user_id,login,display_name,password_hash,role) VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT (login) DO NOTHING",
    )
    .bind(id)
    .bind(login)
    .bind(display_name)
    .bind(hash)
    .bind(if role == Role::Admin { "ADMIN" } else { "USER" })
    .execute(db)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    Ok(id)
}

#[derive(sqlx::FromRow)]
struct Account {
    user_id: Uuid,
    display_name: String,
    is_admin: bool,
    disabled: bool,
    password_hash: String,
    must_change_password: bool,
}

pub fn role(is_admin: bool) -> Role {
    if is_admin {
        Role::Admin
    } else {
        Role::User
    }
}

async fn verified_hash(
    state: &State,
    login: &str,
    password: String,
    replacement: Option<String>,
) -> Result<(Arc<str>, Option<String>), ApiError> {
    if !valid_login(login) || !(1..=MAX_PASSWORD_BYTES).contains(&password.len()) {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let slot = state.password_slot()?;
    let hash = sqlx::query_scalar::<_, String>("SELECT password_hash FROM users WHERE login = $1")
        .bind(login)
        .fetch_optional(&state.pool)
        .await?;
    let hash: Arc<str> = hash
        .map(Into::into)
        .unwrap_or_else(|| state.dummy_hash.clone());
    let replacement_hash = verify_password_hash(hash.clone(), password, replacement, slot).await?;
    Ok((hash, replacement_hash))
}

async fn verify_password_hash(
    hash: Arc<str>,
    password: String,
    replacement: Option<String>,
    slot: OwnedSemaphorePermit,
) -> Result<Option<String>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let parsed = PasswordHash::new(&hash).map_err(|_| ApiError(ErrorCode::Unavailable))?;
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .map_err(|_| ApiError(ErrorCode::AuthFailed))?;
        replacement
            .map(|replacement| {
                if replacement == password {
                    return Err(ApiError(ErrorCode::InvalidPassword));
                }
                hash_password(replacement.as_bytes())
            })
            .transpose()
    })
    .await
    .map_err(|_| ApiError(ErrorCode::Unavailable))?
}

async fn checked_account(
    db: &mut PgConnection,
    login: &str,
    hash: &str,
) -> Result<Account, ApiError> {
    sqlx::query_as::<_, Account>(
        "SELECT user_id, display_name, role = 'ADMIN' AS is_admin,
                disabled_at IS NOT NULL AS disabled, password_hash, must_change_password
         FROM users WHERE login = $1 FOR UPDATE",
    )
    .bind(login)
    .fetch_optional(db)
    .await?
    .filter(|account| !account.disabled && account.password_hash == hash)
    .ok_or(ApiError(ErrorCode::AuthFailed))
}

pub async fn change_initial_password(
    state: &State,
    input: InitialPasswordChange,
) -> Result<(), ApiError> {
    validate_new_password(&input.new_password)?;
    let (hash, replacement) = verified_hash(
        state,
        &input.login,
        input.current_password,
        Some(input.new_password),
    )
    .await?;
    let mut tx = state.pool.begin().await?;
    let account = checked_account(&mut tx, &input.login, &hash).await?;
    if !account.must_change_password {
        return Err(ApiError(ErrorCode::AuthFailed));
    }
    sqlx::query("UPDATE users SET password_hash=$2,must_change_password=false WHERE user_id=$1")
        .bind(account.user_id)
        .bind(replacement.ok_or(ApiError(ErrorCode::Unavailable))?)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn change_password(
    state: &State,
    digest: &[u8],
    input: PasswordChange,
) -> Result<(), ApiError> {
    validate_new_password(&input.new_password)?;
    if !(1..=MAX_PASSWORD_BYTES).contains(&input.current_password.len()) {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let hash: Arc<str> = {
        let mut db = state.pool.acquire().await?;
        let principal = authenticate(&mut db, digest).await?;
        sqlx::query_scalar::<_, String>("SELECT password_hash FROM users WHERE user_id=$1")
            .bind(principal.user_id)
            .fetch_one(&mut *db)
            .await?
            .into()
    };
    let replacement = verify_password_hash(
        hash.clone(),
        input.current_password,
        Some(input.new_password),
        state.password_slot()?,
    )
    .await?
    .ok_or(ApiError(ErrorCode::Unavailable))?;

    let mut tx = state.pool.begin().await?;
    let principal = lock_account(&mut tx, digest).await?;
    let changed = sqlx::query(
        "UPDATE users SET password_hash=$2 WHERE user_id=$1 AND password_hash=$3 AND NOT must_change_password",
    )
    .bind(principal.user_id)
    .bind(replacement)
    .bind(hash.as_ref())
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError(ErrorCode::AuthFailed));
    }
    tx.commit().await?;
    Ok(())
}

pub async fn login(state: &State, input: LoginRequest) -> Result<LoginResponse, ApiError> {
    if input.client_instance_id.get_version_num() != 4 {
        return Err(ApiError(ErrorCode::InvalidRequest));
    }
    let (hash, _) = verified_hash(state, &input.login, input.password, None).await?;
    let mut tx = state.pool.begin().await?;
    let account = checked_account(&mut tx, &input.login, &hash).await?;
    if account.must_change_password {
        return Err(ApiError(ErrorCode::PasswordChangeRequired));
    }

    // All session mutations take the account lock before touching session rows.
    let existing = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT session_id, expires_at > statement_timestamp() FROM sessions
         WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(account.user_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((session_id, active)) = existing {
        if active && matches!(state.policy, DuplicateLogin::Reject) {
            return Err(ApiError(ErrorCode::SessionActive));
        }
        revoke(&mut tx, session_id).await?;
    }

    let session_id = Uuid::new_v4();
    let session_token = URL_SAFE_NO_PAD.encode(random::<32>()?);
    let (expires, absolute) = sqlx::query_as::<_, (OffsetDateTime, OffsetDateTime)>(
        "INSERT INTO sessions (session_id, user_id, token_digest, client_instance_id, expires_at, absolute_expires_at)
         VALUES ($1, $2, $3, $4, statement_timestamp() + make_interval(secs => $5),
                 statement_timestamp() + make_interval(secs => $6))
         RETURNING expires_at, absolute_expires_at",
    ).bind(session_id).bind(account.user_id).bind(digest(&session_token)).bind(input.client_instance_id)
        .bind(f64::from(IDLE_SECONDS)).bind(f64::from(state.max_session_seconds)).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    if let Some((previous, _)) = existing {
        state.connections.end_session(previous);
    }
    Ok(LoginResponse {
        session_id,
        session_token,
        expires_at: timestamp(expires),
        absolute_expires_at: timestamp(absolute),
        user: UserView {
            user_id: account.user_id,
            display_name: account.display_name,
            role: role(account.is_admin),
        },
    })
}

pub fn digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

#[derive(sqlx::FromRow)]
pub struct Principal {
    pub session_id: Uuid,
    pub user_id: Uuid,
    pub membership_version: i64,
    pub seconds_left: f64,
    pub is_admin: bool,
    expired: bool,
    revoked: bool,
    disabled: bool,
}

pub async fn authenticate(db: &mut PgConnection, digest: &[u8]) -> Result<Principal, ApiError> {
    let principal = sqlx::query_as::<_, Principal>(
        "SELECT s.session_id, u.user_id, u.membership_version, u.role = 'ADMIN' AS is_admin,
                EXTRACT(EPOCH FROM (s.expires_at - statement_timestamp()))::double precision AS seconds_left,
                s.expires_at <= statement_timestamp() AS expired,
                s.revoked_at IS NOT NULL AS revoked, u.disabled_at IS NOT NULL AS disabled
         FROM sessions s JOIN users u ON u.user_id = s.user_id WHERE s.token_digest = $1",
    )
    .bind(digest)
    .fetch_optional(db)
    .await?
    .ok_or(ApiError(ErrorCode::AuthRequired))?;
    if principal.disabled {
        return Err(ApiError(ErrorCode::SessionRevoked));
    }
    if principal.expired {
        return Err(ApiError(ErrorCode::SessionExpired));
    }
    if principal.revoked {
        return Err(ApiError(ErrorCode::SessionRevoked));
    }
    Ok(principal)
}

pub async fn lock_account(db: &mut PgConnection, digest: &[u8]) -> Result<Principal, ApiError> {
    sqlx::query(
        "SELECT u.user_id FROM users u JOIN sessions s ON s.user_id = u.user_id
         WHERE s.token_digest = $1 FOR UPDATE OF u",
    )
    .bind(digest)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ApiError(ErrorCode::AuthRequired))?;
    authenticate(db, digest).await
}

pub async fn renew(state: &State, digest: &[u8]) -> Result<Lease, ApiError> {
    let mut tx = state.pool.begin().await?;
    let principal = lock_account(&mut tx, digest).await?;
    let (expires, absolute) = sqlx::query_as::<_, (OffsetDateTime, OffsetDateTime)>(
        "UPDATE sessions SET expires_at = LEAST(absolute_expires_at, statement_timestamp() + make_interval(secs => $2))
         WHERE session_id = $1 AND expires_at > statement_timestamp()
         RETURNING expires_at, absolute_expires_at",
    ).bind(principal.session_id).bind(f64::from(IDLE_SECONDS)).fetch_optional(&mut *tx).await?
        .ok_or(ApiError(ErrorCode::SessionExpired))?;
    tx.commit().await?;
    Ok(Lease {
        expires_at: timestamp(expires),
        absolute_expires_at: timestamp(absolute),
    })
}

pub async fn logout(state: &State, digest: &[u8]) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let principal = lock_account(&mut tx, digest).await?;
    revoke(&mut tx, principal.session_id).await?;
    tx.commit().await?;
    state.connections.end_session(principal.session_id);
    Ok(())
}

async fn revoke(db: &mut PgConnection, session_id: Uuid) -> Result<(), ApiError> {
    sqlx::query("UPDATE sessions SET revoked_at = statement_timestamp() WHERE session_id = $1")
        .bind(session_id)
        .execute(db)
        .await?;
    Ok(())
}

pub fn timestamp(value: OffsetDateTime) -> String {
    value
        .to_offset(UtcOffset::UTC)
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .expect("format PostgreSQL UTC lease")
}
