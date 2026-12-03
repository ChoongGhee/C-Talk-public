mod admin;
mod auth;
mod directory;
mod history;
mod history_archive;
mod http;
mod messages;
mod messaging;
mod monitoring;
mod rooms;
mod search;
mod socket;
mod synchronization;

#[cfg(test)]
mod tests;

use axum_server::{tls_rustls::RustlsConfig, Handle};
use ctalk_protocol::Role;
use sqlx::{postgres::PgPoolOptions, ConnectOptions};
use std::{env, error::Error, net::SocketAddr, time::Duration};

type MainError = Box<dyn Error>;

enum Action {
    Serve,
    CreateUser {
        login: String,
        display_name: String,
        role: Role,
    },
}

fn action() -> Result<Action, MainError> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => Ok(Action::Serve),
        [command] if command == "serve" => Ok(Action::Serve),
        [command, login, display_name, role] if command == "create-user" => {
            Ok(Action::CreateUser {
                login: login.clone(),
                display_name: display_name.clone(),
                role: match role.as_str() {
                    "USER" => Role::User,
                    "ADMIN" => Role::Admin,
                    _ => return Err("Role must be USER or ADMIN".into()),
                },
            })
        }
        _ => Err(
            "Usage: ctalk-server [serve | create-user <login> <display-name> <USER|ADMIN>]".into(),
        ),
    }
}

#[tokio::main]
async fn main() -> Result<(), MainError> {
    tracing_subscriber::fmt().json().init();
    let action = action()?;
    let options = env::var("DATABASE_URL")
        .map_err(|_| "Set DATABASE_URL for PostgreSQL")?
        .parse::<sqlx::postgres::PgConnectOptions>()
        .map_err(|_| "Invalid DATABASE_URL")?
        .disable_statement_logging();
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(options)
        .await
        .map_err(|error| {
            http::log_database_error(&error);
            "PostgreSQL connection failed"
        })?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .map_err(|_| "PostgreSQL migration failed")?;

    match action {
        Action::CreateUser {
            login,
            display_name,
            role,
        } => {
            let password = rpassword::prompt_password("New password: ")?;
            if password != rpassword::prompt_password("Confirm password: ")? {
                return Err("Passwords do not match".into());
            }
            let user_id = auth::create_user(&pool, &login, &display_name, &password, role).await?;
            tracing::info!(%user_id, "Account created");
        }
        Action::Serve => {
            let policy = match env::var("CTALK_DUPLICATE_LOGIN").as_deref() {
                Err(env::VarError::NotPresent) | Ok("reject") => auth::DuplicateLogin::Reject,
                Ok("replace") => auth::DuplicateLogin::Replace,
                _ => return Err("CTALK_DUPLICATE_LOGIN must be reject or replace".into()),
            };
            let addr = env::var("CTALK_BIND")
                .unwrap_or_else(|_| "127.0.0.1:18443".into())
                .parse::<SocketAddr>()
                .map_err(|_| "Invalid CTALK_BIND")?;
            rustls::crypto::ring::default_provider()
                .install_default()
                .map_err(|_| "TLS provider is already configured")?;
            let tls = RustlsConfig::from_pem_file(
                env::var_os("CTALK_TLS_CERT")
                    .ok_or("Set CTALK_TLS_CERT to the PEM certificate path")?,
                env::var_os("CTALK_TLS_KEY").ok_or("Set CTALK_TLS_KEY to the PEM key path")?,
            )
            .await
            .map_err(|_| "Could not load TLS certificate and key")?;
            let indexed = search::backfill(&pool).await?;
            if indexed > 0 {
                tracing::info!(rows = indexed, "Message search keys initialized");
            }
            let session_max_seconds = match env::var("CTALK_SESSION_MAX_SECONDS") {
                Ok(value) => value
                    .parse()
                    .map_err(|_| "Invalid CTALK_SESSION_MAX_SECONDS")?,
                Err(env::VarError::NotPresent) => auth::DEFAULT_SESSION_MAX_SECONDS,
                Err(_) => return Err("Invalid CTALK_SESSION_MAX_SECONDS".into()),
            };
            let state =
                auth::State::new(pool, policy)?.with_session_lifetime(session_max_seconds)?;
            let listener = std::net::TcpListener::bind(addr)?;
            listener.set_nonblocking(true)?;
            let handle = Handle::new();
            let shutdown = handle.clone();
            let connections = state.connections.clone();
            tokio::spawn(async move {
                shutdown_signal().await;
                connections.stop_all();
                shutdown.graceful_shutdown(Some(Duration::from_secs(5)));
            });
            tracing::info!(address = %listener.local_addr()?, ?policy, "C:Talk HTTPS ready");
            axum_server::from_tcp_rustls(listener, tls)?
                .handle(handle)
                .serve(http::router(state).into_make_service())
                .await?;
        }
    }
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => (),
            _ = terminate.recv() => (),
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
