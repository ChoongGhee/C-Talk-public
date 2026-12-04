use base64::{engine::general_purpose::STANDARD, Engine};
use ctalk_client::{
    certificate_fingerprint,
    diagnostics::{self as diag, ConfigSource, Event, Failure, Fields, Level, ProbePhase},
    inspect_certificate, ClientError, Policy, ProbeReport, ProbeStep, ServerApiClient,
    SessionManager,
};
use serde::{Deserialize, Serialize};
use std::{
    error::Error,
    fs,
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use tauri::{AppHandle, Manager, State, Url, WebviewWindow};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    server_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca_certificate: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server_certificate: Option<String>,
}

pub(super) fn load(app: &AppHandle) -> Result<SessionManager, String> {
    let api = read_api(app, None).map_err(|(_, error)| error)?;
    let directory = data_directory(app).map_err(|_| "설정 폴더를 열 수 없습니다.".to_string())?;
    let client_instance_id = instance_id(&directory)
        .map_err(|_| "이 PC의 설정 폴더에 클라이언트 ID를 확인하거나 저장할 수 없습니다.")?;
    Ok(SessionManager::new(
        api,
        client_instance_id,
        Policy::default(),
        directory.join("ctalk-cache"),
    ))
}

pub(super) fn data_directory(app: &AppHandle) -> tauri::Result<PathBuf> {
    if let Some(path) = std::env::var_os("CTALK_CONFIG").map(PathBuf::from) {
        return Ok(path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned());
    }
    app.path().app_config_dir()
}

fn settings_file(app: &AppHandle) -> tauri::Result<(PathBuf, ConfigSource)> {
    if let Some(path) = std::env::var_os("CTALK_CONFIG") {
        return Ok((PathBuf::from(path), ConfigSource::Environment));
    }
    let default = data_directory(app)?.join("server.json");
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|root| root.join("deployment/server.json"));
    if let Some(path) = bundled.filter(|path| !default.is_file() && path.is_file()) {
        Ok((path, ConfigSource::Bundle))
    } else {
        Ok((default, ConfigSource::Default))
    }
}

pub(super) fn installer_setup() -> bool {
    std::env::args_os().any(|arg| arg == "--configure-server")
}

pub(super) fn has_settings(app: &AppHandle) -> bool {
    settings_file(app).is_ok_and(|(path, _)| path.is_file())
}

fn read_api(
    app: &AppHandle,
    operation: Option<Uuid>,
) -> Result<ServerApiClient, (Failure, String)> {
    let mut fields = Fields {
        operation_id: operation,
        ..Fields::default()
    };
    let log =
        |event, fields, local| super::diagnostics::configuration(Level::Info, event, fields, local);
    let fail = |event, fields, failure, message| {
        super::diagnostics::configuration(
            Level::Warn,
            event,
            Fields {
                failure: Some(failure),
                ..fields
            },
            None,
        );
        (failure, message)
    };
    log(Event::ConfigurationLoadStarted, fields, None);
    let (path, source) = settings_file(app).map_err(|_| {
        fail(
            Event::ConfigurationFileResolved,
            fields,
            Failure::FileRead,
            "설정 폴더를 열 수 없습니다.".into(),
        )
    })?;
    fields.config_source = Some(source);
    log(
        Event::ConfigurationFileResolved,
        fields,
        Some(path.display().to_string()),
    );
    let read_failure = |error: &std::io::Error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Failure::FileMissing
        } else {
            Failure::FileRead
        }
    };
    let config = fs::read(&path).map_err(|error| {
        fail(
            Event::ConfigurationFileRead,
            fields,
            read_failure(&error),
            format!("서버 설정 파일을 읽을 수 없습니다. {}", path.display()),
        )
    })?;
    log(Event::ConfigurationFileRead, fields, None);
    let settings: Settings = serde_json::from_slice(&config).map_err(|_| {
        fail(
            Event::ConfigurationParsed,
            fields,
            Failure::InvalidConfiguration,
            "server.json 형식과 serverUrl, caCertificate 항목을 확인하세요.".into(),
        )
    })?;
    log(Event::ConfigurationParsed, fields, None);
    let ca = settings
        .ca_certificate
        .filter(|_| settings.server_certificate.is_none())
        .map(|certificate| {
            let ca_path = path.with_file_name(certificate);
            log(
                Event::CaFileResolved,
                fields,
                Some(ca_path.display().to_string()),
            );
            let bytes = fs::read(&ca_path).map_err(|error| {
                fail(
                    Event::CaFileRead,
                    fields,
                    read_failure(&error),
                    "caCertificate에 지정한 공개 CA 파일을 읽을 수 없습니다.".into(),
                )
            })?;
            log(Event::CaFileRead, fields, None);
            Ok(bytes)
        })
        .transpose()?;
    let api = diag::operation_sync(operation, || {
        if let Some(pin) = settings.server_certificate.as_deref() {
            let der = decode_certificate(pin).ok_or(ClientError::InvalidCertificate)?;
            let api = ServerApiClient::new_pinned(&settings.server_url, &der)?;
            diag::emit(
                Level::Info,
                diag::Module::Tls,
                Event::CaCertificateParsed,
                Fields {
                    count: Some(1),
                    ..Fields::default()
                },
            );
            Ok(api)
        } else {
            ServerApiClient::new(&settings.server_url, ca.as_deref())
        }
    })
    .map_err(|error| {
        let failure = if matches!(error, ClientError::InvalidCertificate) {
            Failure::InvalidCertificate
        } else {
            Failure::InvalidConfiguration
        };
        fail(
            Event::ConfigurationFailed,
            fields,
            failure,
            "HTTPS 서버 주소와 저장된 인증서를 확인하세요.".into(),
        )
    })?;
    log(
        Event::ConfigurationLoaded,
        fields,
        Some(api.configured_origin().to_owned()),
    );
    Ok(api)
}

fn decode_certificate(value: &str) -> Option<Vec<u8>> {
    if value.len() > 128 * 1024 {
        return None;
    }
    STANDARD.decode(value).ok()
}

#[derive(Default)]
pub(super) struct PendingServer(tauri::async_runtime::Mutex<Option<Candidate>>);

struct Candidate {
    id: Uuid,
    origin: Url,
    der: Vec<u8>,
}

#[derive(Serialize)]
pub(super) struct SavedServer {
    host: String,
    port: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CertificatePreview {
    id: Uuid,
    address: String,
    fingerprint: String,
    previous_fingerprint: Option<String>,
}

fn current_settings(app: &AppHandle) -> Option<Settings> {
    let (path, _) = settings_file(app).ok()?;
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

#[tauri::command]
pub(super) fn saved_server(app: AppHandle) -> Option<SavedServer> {
    let origin = Url::parse(&current_settings(&app)?.server_url).ok()?;
    Some(SavedServer {
        host: origin.host_str()?.trim_matches(['[', ']']).to_owned(),
        port: origin.port_or_known_default()?,
    })
}

#[tauri::command]
pub(super) async fn preview_server_certificate(
    app: AppHandle,
    window: WebviewWindow,
    pending: State<'_, PendingServer>,
    address: String,
    port: u16,
) -> Result<CertificatePreview, String> {
    if window.label() != "main" {
        return Err("메인 창에서 서버를 설정하세요.".into());
    }
    let mut pending = pending
        .0
        .try_lock()
        .map_err(|_| "서버를 확인하고 있습니다.")?;
    pending.take();
    let address = address
        .trim()
        .parse::<IpAddr>()
        .map_err(|_| "올바른 서버 IP 주소를 입력하세요.")?;
    if port == 0 {
        return Err("포트는 1~65535 사이로 입력하세요.".into());
    }
    let origin = Url::parse(&format!(
        "https://{}",
        std::net::SocketAddr::new(address, port)
    ))
    .map_err(|_| "올바른 서버 주소를 입력하세요.")?;
    let der = inspect_certificate(origin.as_str())
        .await
        .map_err(connection_message)?;
    let fingerprint = certificate_fingerprint(&der);
    let previous_fingerprint = current_settings(&app)
        .and_then(|settings| {
            if Url::parse(&settings.server_url).ok().as_ref() != Some(&origin) {
                return None;
            }
            decode_certificate(&settings.server_certificate?)
                .map(|der| certificate_fingerprint(&der))
        })
        .filter(|old| old != &fingerprint);
    let id = Uuid::new_v4();
    let address = origin.origin().ascii_serialization();
    *pending = Some(Candidate { id, origin, der });
    Ok(CertificatePreview {
        id,
        address,
        fingerprint,
        previous_fingerprint,
    })
}

fn connection_message(error: ClientError) -> String {
    super::IpcError::from(error).message.into_owned()
}

#[tauri::command]
pub(super) async fn save_server_trust(
    app: AppHandle,
    window: WebviewWindow,
    pending: State<'_, PendingServer>,
    id: Uuid,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("메인 창에서 서버를 설정하세요.".into());
    }
    if app
        .state::<super::Desktop>()
        .manager()
        .is_ok_and(|manager| manager.snapshot().session_id.is_some())
    {
        return Err("로그아웃한 뒤 서버를 변경하세요.".into());
    }
    let mut pending = pending
        .0
        .try_lock()
        .map_err(|_| "서버를 확인하고 있습니다.")?;
    let candidate = pending
        .take()
        .filter(|candidate| candidate.id == id)
        .ok_or("서버 인증서를 다시 확인하세요.")?;
    let origin = candidate.origin.as_str();
    // A second connection confirms the approved leaf and the C:Talk protocol before persisting trust.
    ServerApiClient::new_pinned(origin, &candidate.der)
        .map_err(connection_message)?
        .check_server()
        .await
        .map_err(connection_message)?;
    let (selected, source) = settings_file(&app).map_err(|_| "설정 폴더를 열 수 없습니다.")?;
    let path = if matches!(source, ConfigSource::Bundle) {
        data_directory(&app)
            .map_err(|_| "설정 폴더를 열 수 없습니다.")?
            .join("server.json")
    } else {
        selected
    };
    let settings = Settings {
        server_url: origin.to_owned(),
        ca_certificate: None,
        server_certificate: Some(STANDARD.encode(candidate.der)),
    };
    tauri::async_runtime::spawn_blocking(move || -> std::io::Result<()> {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(file.as_file_mut(), &settings)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    })
    .await
    .map_err(|_| "서버 설정을 저장하지 못했습니다.")?
    .map_err(|_| "서버 설정을 저장하지 못했습니다.")?;
    if installer_setup() {
        app.exit(0);
    } else {
        app.request_restart();
    }
    Ok(())
}

#[tauri::command]
pub(super) fn skip_installer_setup(app: AppHandle, window: WebviewWindow) {
    if installer_setup() && window.label() == "main" {
        app.exit(0);
    }
}

#[tauri::command]
pub(super) async fn diagnostic_network(app: AppHandle) -> Result<ProbeReport, &'static str> {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::Release);
        }
    }
    if RUNNING.swap(true, Ordering::AcqRel) {
        return Err("네트워크 상세 진단이 이미 실행 중입니다.");
    }
    let _run = Running;
    let operation = Uuid::new_v4();
    let start = Instant::now();
    let api = tauri::async_runtime::spawn_blocking(move || read_api(&app, Some(operation)))
        .await
        .map_err(|_| "설정을 확인할 수 없습니다.")?;
    let config = ProbeStep {
        phase: ProbePhase::Configuration,
        duration_ms: start.elapsed().as_millis() as u64,
        fields: Fields {
            failure: api.as_ref().err().map(|(failure, _)| *failure),
            ..Fields::default()
        },
    };
    let mut report = match api {
        Ok(api) => diag::operation(Some(operation), api.probe_network()).await,
        Err(_) => ProbeReport {
            operation_id: Some(operation),
            ..ProbeReport::default()
        },
    };
    report.steps.insert(0, config);
    Ok(report)
}

fn instance_id(directory: &Path) -> Result<Uuid, Box<dyn Error>> {
    fs::create_dir_all(directory)?;
    let target = directory.join("client-instance-id");
    if !target.exists() {
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        writeln!(file, "{}", Uuid::new_v4())?;
        match file.persist_noclobber(&target) {
            Ok(_) => (),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.error.into()),
        }
    }
    Ok(fs::read_to_string(target)?.trim().parse()?)
}
