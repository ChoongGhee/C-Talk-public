mod admin;
mod announcements;
mod threads;
mod attachments;
mod auth;
mod diagnostics;
mod directory;
mod profile_images;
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

use axum_server::{
    tls_rustls::{RustlsAcceptor, RustlsConfig},
    Handle,
};
use ctalk_protocol::Role;
use sqlx::{postgres::PgPoolOptions, ConnectOptions};
use std::{env, error::Error, fs::File, io::BufReader, net::SocketAddr, time::Duration};
use tokio_rustls::rustls::{
    client::{danger::ServerCertVerifier, WebPkiServerVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    RootCertStore,
};
use tracing_subscriber::{filter::filter_fn, prelude::*};

type MainError = Box<dyn Error>;

fn database_options() -> Result<sqlx::postgres::PgConnectOptions, MainError> {
    Ok(env::var("DATABASE_URL")
        .map_err(|_| "Set DATABASE_URL for PostgreSQL")?
        .parse::<sqlx::postgres::PgConnectOptions>()
        .map_err(|_| "Invalid DATABASE_URL")?
        .disable_statement_logging())
}

fn read_certificates(path: &str) -> Result<Vec<CertificateDer<'static>>, MainError> {
    Ok(rustls_pemfile::certs(&mut BufReader::new(File::open(path)?))
        .collect::<Result<_, _>>()?)
}

fn check_certificate(leaf: &str, ca: &str, name: &str, time: UnixTime) -> Result<(), MainError> {
    let chain = read_certificates(leaf)?;
    let (leaf, intermediates) = chain.split_first().ok_or("Missing TLS leaf certificate")?;
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(read_certificates(ca)?);
    let verifier = WebPkiServerVerifier::builder_with_provider(
        roots.into(),
        tokio_rustls::rustls::crypto::ring::default_provider().into(),
    )
    .build()?;
    verifier.verify_server_cert(leaf, intermediates, &ServerName::try_from(name)?, &[], time)?;
    Ok(())
}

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
    if env::args().skip(1).eq(["--version"]) {
        println!("ctalk-server {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if let [command, leaf, ca, name, timestamp @ ..] =
        env::args().skip(1).collect::<Vec<_>>().as_slice()
    {
        if command == "check-certificate" {
            let time = match timestamp {
                [] => UnixTime::now(),
                [seconds] => UnixTime::since_unix_epoch(Duration::from_secs(seconds.parse()?)),
                _ => return Err("Expected at most one verification timestamp".into()),
            };
            return check_certificate(leaf, ca, name, time);
        }
    }
    if env::args().skip(1).eq(["check-database"]) {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(database_options()?)
            .await
            .map_err(|_| "PostgreSQL connection failed")?;
        let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::integer")
            .fetch_one(&pool)
            .await
            .map_err(|_| "Could not read PostgreSQL version")?;
        println!("{version}");
        return Ok(());
    }
    if env::args().skip(1).eq(["filter-diagnostic-logs"]) {
        return Ok(diagnostics::filter_journal(false)?);
    }
    if env::args()
        .skip(1)
        .eq(["filter-diagnostic-logs", "--shared"])
    {
        return Ok(diagnostics::filter_journal(true)?);
    }
    let level = match env::var("CTALK_LOG_LEVEL").as_deref() {
        Ok("TRACE") => tracing::Level::TRACE,
        Ok("DEBUG") => tracing::Level::DEBUG,
        _ => tracing::Level::INFO,
    };
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_filter(filter_fn(move |meta| {
                    if meta.target() == "ctalk_server"
                        || meta.target().starts_with("ctalk_server::")
                    {
                        *meta.level() <= level
                    } else {
                        *meta.level() <= tracing::Level::WARN
                    }
                })),
        )
        .init();
    let action = action()?;
    tracing::info!(event = "server_starting", run_id = %diagnostics::run_id(), version = env!("CARGO_PKG_VERSION"), "Server starting");
    let db_started = std::time::Instant::now();
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(database_options()?)
        .await
        .map_err(|error| {
            tracing::error!(event = "database_connection_failed", run_id = %diagnostics::run_id(), "PostgreSQL connection failed");
            http::log_database_error(&error);
            "PostgreSQL connection failed"
        })?;
    tracing::info!(event = "database_connected", run_id = %diagnostics::run_id(), elapsed_ms = db_started.elapsed().as_millis() as u64, "PostgreSQL connected");
    let migrate_started = std::time::Instant::now();
    sqlx::migrate!()
        .run(&pool)
        .await
        .map_err(|_| {
            tracing::error!(event = "database_migration_failed", run_id = %diagnostics::run_id(), "PostgreSQL migration failed");
            "PostgreSQL migration failed"
        })?;
    tracing::info!(event = "database_migrated", run_id = %diagnostics::run_id(), elapsed_ms = migrate_started.elapsed().as_millis() as u64, "PostgreSQL migrations checked");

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
            let cert = env::var_os("CTALK_TLS_CERT")
                .ok_or("Set CTALK_TLS_CERT to the PEM certificate path")?;
            let key =
                env::var_os("CTALK_TLS_KEY").ok_or("Set CTALK_TLS_KEY to the PEM key path")?;
            let tls_error = |reason: &'static str| {
                tracing::error!(event = "tls_configuration_failed", run_id = %diagnostics::run_id(), reason, "TLS configuration failed");
                "Could not load TLS certificate and key"
            };
            let certificate = std::fs::read(cert).map_err(|_| tls_error("certificate_read"))?;
            let key = std::fs::read(key).map_err(|_| tls_error("key_read"))?;
            let tls = RustlsConfig::from_pem(certificate.clone(), key)
                .await
                .map_err(|_| tls_error("certificate_or_key_parse"))?;
            diagnostics::certificate(&certificate);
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
            let mut state =
                auth::State::new(pool, policy)?.with_session_lifetime(session_max_seconds)?;
            if let Some(path) = env::var_os("CTALK_ATTACHMENT_DIR") {
                state.attachments = Some(attachments::Storage::open(path.into())?);
            }
            let listener = std::net::TcpListener::bind(addr).map_err(|error| {
                tracing::error!(event = "listen_failed", run_id = %diagnostics::run_id(), address = %addr, reason = ?error.kind(), "Server bind failed");
                error
            })?;
            listener.set_nonblocking(true)?;
            let handle = Handle::new();
            let shutdown = handle.clone();
            let connections = state.connections.clone();
            tokio::spawn(async move {
                shutdown_signal().await;
                connections.stop_all();
                shutdown.graceful_shutdown(Some(Duration::from_secs(5)));
            });
            let router = http::router(state);
            tracing::info!(event = "http_router_initialized", run_id = %diagnostics::run_id(), "HTTP router initialized");
            tracing::info!(event = "server_ready", run_id = %diagnostics::run_id(), address = %listener.local_addr()?, ?policy, "C:Talk HTTPS ready");
            axum_server::from_tcp(listener)?
                .acceptor(diagnostics::ObservedAcceptor(RustlsAcceptor::new(tls)))
                .handle(handle)
                .serve(router.into_make_service())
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
