use ctalk_client::{Policy, ServerApiClient, SessionManager};
use serde::Deserialize;
use std::{
    error::Error,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    server_url: String,
    ca_certificate: Option<PathBuf>,
}

pub(super) fn load(app: &AppHandle) -> Result<SessionManager, String> {
    let directory = data_directory(app).map_err(|_| "설정 폴더를 열 수 없습니다.".to_string())?;
    let path = directory.join("server.json");
    if let Some(override_path) = std::env::var_os("CTALK_CONFIG").map(PathBuf::from) {
        return read(&override_path, &directory);
    }
    let configured = if path.is_file() {
        path.clone()
    } else {
        app.path()
            .resource_dir()
            .map(|root| root.join("deployment/server.json"))
            .unwrap_or_else(|_| path.clone())
    };
    if !configured.is_file() {
        return Err(format!("서버 설정 파일이 필요합니다. {}", path.display()));
    }
    read(&configured, &directory)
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

fn read(path: &Path, directory: &Path) -> Result<SessionManager, String> {
    let config = fs::read(path).map_err(|_| "서버 설정 파일을 읽을 수 없습니다.")?;
    let settings: Settings = serde_json::from_slice(&config)
        .map_err(|_| "server.json 형식과 serverUrl, caCertificate 항목을 확인하세요.")?;
    let cert = settings
        .ca_certificate
        .map(|certificate| fs::read(path.with_file_name(certificate)))
        .transpose()
        .map_err(|_| "caCertificate에 지정한 공개 CA 파일을 읽을 수 없습니다.")?;
    let api = ServerApiClient::new(&settings.server_url, cert.as_deref())
        .map_err(|_| "HTTPS 서버 주소와 공개 CA 파일 형식을 확인하세요.")?;
    let client_instance_id = instance_id(directory)
        .map_err(|_| "이 PC의 설정 폴더에 클라이언트 ID를 확인하거나 저장할 수 없습니다.")?;
    Ok(SessionManager::new(
        api,
        client_instance_id,
        Policy::default(),
        directory.join("ctalk-cache"),
    ))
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
