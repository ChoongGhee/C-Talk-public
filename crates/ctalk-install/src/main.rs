use ctalk_client::{
    certificate_fingerprint, inspect_certificate, ClientError, LoginFailure, ServerApiClient,
    ServerSettings,
};
use std::{
    env, fs, io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
};
use url::Url;

// NSIS maps these exit codes to messages in the installer.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Status {
    Ok = 0,
    Existing = 10,
    Address = 11,
    Port = 12,
    Connect = 13,
    Timeout = 14,
    Name = 15,
    Time = 16,
    Changed = 17,
    Certificate = 18,
    Protocol = 19,
    File = 20,
}

impl From<io::Error> for Status {
    fn from(_: io::Error) -> Self {
        Self::File
    }
}

impl From<serde_json::Error> for Status {
    fn from(_: serde_json::Error) -> Self {
        Self::File
    }
}

fn failure(error: ClientError) -> Status {
    match error {
        ClientError::Login { failure, .. } => match failure {
            LoginFailure::Connection | LoginFailure::Network | LoginFailure::Dns => Status::Connect,
            LoginFailure::Timeout => Status::Timeout,
            LoginFailure::TlsName => Status::Name,
            LoginFailure::TlsTime => Status::Time,
            LoginFailure::TlsChanged => Status::Changed,
            LoginFailure::Tls | LoginFailure::TlsUntrusted => Status::Certificate,
            LoginFailure::HttpStatus(_) | LoginFailure::InvalidResponse => Status::Protocol,
        },
        ClientError::InvalidCertificate => Status::Certificate,
        _ => Status::Protocol,
    }
}

fn existing(settings: &Path) -> Option<ServerSettings> {
    serde_json::from_slice(&fs::read(settings).ok()?).ok()
}

fn load(work: &Path, settings: &Path) -> Result<Status, Status> {
    let origin = existing(settings).and_then(|settings| Url::parse(&settings.server_url).ok());
    let host = origin
        .as_ref()
        .and_then(Url::host_str)
        .unwrap_or("")
        .trim_matches(['[', ']']);
    let port = origin
        .as_ref()
        .and_then(Url::port_or_known_default)
        .unwrap_or(443);
    fs::write(work.join("host.txt"), host)?;
    fs::write(work.join("port.txt"), port.to_string())?;
    Ok(if settings.is_file() {
        Status::Existing
    } else {
        Status::Ok
    })
}

async fn preview(work: &Path, settings: &Path) -> Result<Status, Status> {
    let candidate = work.join("candidate.json");
    if candidate.exists() {
        fs::remove_file(&candidate)?;
    }
    let host = fs::read_to_string(work.join("host.txt")).map_err(|_| Status::Address)?;
    let address = host.trim().parse::<IpAddr>().map_err(|_| Status::Address)?;
    let port = fs::read_to_string(work.join("port.txt")).map_err(|_| Status::Port)?;
    let port = port
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&value| value != 0)
        .ok_or(Status::Port)?;
    let origin = Url::parse(&format!("https://{}", SocketAddr::new(address, port)))
        .map_err(|_| Status::Address)?;
    let der = inspect_certificate(origin.as_str())
        .await
        .map_err(failure)?;
    let fingerprint = certificate_fingerprint(&der);
    let previous = existing(settings)
        .filter(|saved| Url::parse(&saved.server_url).ok().as_ref() == Some(&origin))
        .and_then(|saved| ServerSettings::decode_certificate(&saved.server_certificate?))
        .map(|der| certificate_fingerprint(&der))
        .filter(|old| old != &fingerprint)
        .unwrap_or_default();
    fs::write(
        work.join("address.txt"),
        origin.origin().ascii_serialization(),
    )?;
    fs::write(work.join("fingerprint.txt"), &fingerprint)?;
    fs::write(work.join("previous.txt"), previous)?;
    fs::write(
        candidate,
        serde_json::to_vec(&ServerSettings::pinned(origin.into(), &der))?,
    )?;
    Ok(Status::Ok)
}

async fn save(work: &Path, settings: &Path) -> Result<Status, Status> {
    let path = work.join("candidate.json");
    let candidate: ServerSettings = serde_json::from_slice(&fs::read(&path)?)?;
    fs::remove_file(path)?;
    let der = candidate
        .server_certificate
        .as_deref()
        .and_then(ServerSettings::decode_certificate)
        .ok_or(Status::Certificate)?;
    // A second handshake confirms the selected fingerprint before committing the profile.
    ServerApiClient::new_pinned(&candidate.server_url, &der)
        .map_err(failure)?
        .check_server()
        .await
        .map_err(failure)?;
    let dir = settings
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(file.as_file_mut(), &candidate)?;
    file.as_file().sync_all()?;
    file.persist(settings).map_err(|_| Status::File)?;
    Ok(Status::Ok)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [command, work, settings] = args.as_slice() else {
        return ExitCode::from(Status::File as u8);
    };
    let work = Path::new(work);
    let settings =
        env::var_os("CTALK_CONFIG").map_or_else(|| PathBuf::from(settings), PathBuf::from);
    let result = match command.to_str() {
        Some("load") => load(work, &settings),
        Some("preview") => preview(work, &settings).await,
        Some("save") => save(work, &settings).await,
        _ => Err(Status::File),
    };
    ExitCode::from(result.unwrap_or_else(|status| status) as u8)
}
