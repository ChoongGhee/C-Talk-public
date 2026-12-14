pub(crate) mod setup;

use ctalk_client::{
    diagnostics::{self as diag, ConfigSource, Event, Failure, Fields, Level, ProbePhase},
    ClientError, Policy, ProbeReport, ProbeStep, ServerApiClient, ServerSettings, SessionManager,
};
use std::{
    error::Error,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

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
    let settings: ServerSettings = serde_json::from_slice(&config).map_err(|_| {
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
            let der =
                ServerSettings::decode_certificate(pin).ok_or(ClientError::InvalidCertificate)?;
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
