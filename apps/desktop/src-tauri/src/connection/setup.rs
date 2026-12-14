use super::{data_directory, settings_file};
use crate::{CommandResult, Desktop, IpcError};
use ctalk_client::{certificate_fingerprint, inspect_certificate, ServerApiClient, ServerSettings};
use std::{
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
};
use tauri::{AppHandle, State, Url, WebviewWindow};

#[derive(serde::Serialize)]
pub(crate) struct ServerAddress {
    host: String,
    port: u16,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CertificatePreview {
    origin: String,
    fingerprint: String,
    previous_fingerprint: Option<String>,
}

fn setup_error(code: &'static str, message: &'static str) -> IpcError {
    IpcError {
        code,
        message: message.into(),
    }
}

fn require_main(window: &WebviewWindow) -> CommandResult<()> {
    if window.label() != "main" {
        return Err(setup_error(
            "unsupported",
            "메인 창에서 서버 설정을 열어 주세요.",
        ));
    }
    Ok(())
}

fn read_settings(app: &AppHandle) -> Option<ServerSettings> {
    let (path, _) = settings_file(app).ok()?;
    serde_json::from_reader(fs::File::open(path).ok()?).ok()
}

fn origin_for(host: &str, port: u16) -> CommandResult<Url> {
    let ip: IpAddr = host
        .trim()
        .parse()
        .map_err(|_| setup_error("invalid_address", "서버 IPv4 또는 IPv6 주소를 입력하세요."))?;
    if port == 0 {
        return Err(setup_error(
            "invalid_port",
            "포트는 1~65535 사이여야 합니다.",
        ));
    }
    Url::parse(&format!("https://{}", SocketAddr::new(ip, port)))
        .map_err(|_| setup_error("invalid_address", "서버 IP 주소와 포트를 확인하세요."))
}

#[tauri::command]
pub(crate) fn current_server_address(
    app: AppHandle,
    window: WebviewWindow,
) -> CommandResult<Option<ServerAddress>> {
    require_main(&window)?;
    Ok(read_settings(&app)
        .and_then(|saved| Url::parse(&saved.server_url).ok())
        .and_then(|url| {
            Some(ServerAddress {
                host: url.host_str()?.trim_matches(['[', ']']).to_owned(),
                port: url.port_or_known_default()?,
            })
        }))
}

#[tauri::command]
pub(crate) async fn preview_server_certificate(
    app: AppHandle,
    window: WebviewWindow,
    host: String,
    port: u16,
) -> CommandResult<CertificatePreview> {
    require_main(&window)?;
    let origin = origin_for(&host, port)?;
    let certificate = inspect_certificate(origin.as_str()).await?;
    let fingerprint = certificate_fingerprint(&certificate);
    let previous_fingerprint = read_settings(&app)
        .filter(|saved| {
            Url::parse(&saved.server_url)
                .ok()
                .is_some_and(|url| url.origin() == origin.origin())
        })
        .and_then(|saved| ServerSettings::decode_certificate(&saved.server_certificate?))
        .map(|previous| certificate_fingerprint(&previous))
        .filter(|previous| *previous != fingerprint);
    Ok(CertificatePreview {
        origin: origin.origin().ascii_serialization(),
        fingerprint,
        previous_fingerprint,
    })
}

fn persist_settings(path: &Path, settings: &ServerSettings) -> CommandResult<()> {
    let write_error = || {
        setup_error(
            "configuration_write",
            "서버 설정 파일을 저장할 수 없습니다. 폴더 권한을 확인하세요.",
        )
    };
    let directory = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory).map_err(|_| write_error())?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|_| write_error())?;
    serde_json::to_writer_pretty(file.as_file_mut(), settings).map_err(|_| write_error())?;
    file.as_file().sync_all().map_err(|_| write_error())?;
    file.persist(path).map_err(|_| write_error())?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn save_server_settings(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, Desktop>,
    host: String,
    port: u16,
    fingerprint: String,
) -> CommandResult<()> {
    require_main(&window)?;
    static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _save = SAVING
        .try_lock()
        .map_err(|_| setup_error("busy", "서버 설정을 저장하고 있습니다."))?;
    let origin = origin_for(&host, port)?;
    let certificate = inspect_certificate(origin.as_str()).await?;
    if certificate_fingerprint(&certificate) != fingerprint {
        return Err(setup_error(
            "certificate_changed",
            "인증서가 바뀌었습니다. 최신 지문을 다시 확인하세요.",
        ));
    }
    // Verify the confirmed leaf again before committing the connection profile.
    ServerApiClient::new_pinned(origin.as_str(), &certificate)?
        .check_server()
        .await?;
    let settings = ServerSettings::pinned(origin.into(), &certificate);
    let path = match std::env::var_os("CTALK_CONFIG") {
        Some(path) => path.into(),
        None => data_directory(&app)
            .map_err(|_| setup_error("configuration_write", "설정 폴더를 열 수 없습니다."))?
            .join("server.json"),
    };
    tauri::async_runtime::spawn_blocking(move || persist_settings(&path, &settings))
        .await
        .map_err(|_| {
            setup_error(
                "configuration_write",
                "서버 설정 파일을 저장할 수 없습니다.",
            )
        })??;
    if let Ok(manager) = state.manager() {
        // Close the existing socket and flush its cache before starting the new profile.
        let _ = manager.logout().await;
    }
    app.request_restart();
    Ok(())
}
