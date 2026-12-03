use ctalk_test_server::{DuplicateLogin, Settings, TestServer};
use std::{
    error::Error,
    path::{Path, PathBuf},
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else {
        return preview().await;
    };
    let config = PathBuf::from(first);
    if config.extension().and_then(|ext| ext.to_str()) != Some("json") {
        return Err("the test configuration path must end in .json".into());
    }
    let port = args
        .next()
        .map(|p| p.to_string_lossy().parse::<u16>())
        .transpose()?
        .unwrap_or(18443);
    let duplicate_login = match args.next() {
        None => DuplicateLogin::Reject,
        Some(mode) if mode == "reject" => DuplicateLogin::Reject,
        Some(mode) if mode == "replace" => DuplicateLogin::Replace,
        Some(_) => return Err("duplicate login policy must be reject or replace".into()),
    };
    let server = TestServer::start(
        ([127, 0, 0, 1], port).into(),
        Settings {
            duplicate_login,
            ..Settings::default()
        },
    )
    .await?;
    write_config(&server, &config)?;
    println!("{} ({})", server.url(), config.display());
    tokio::signal::ctrl_c().await?;
    server.shutdown().await?;
    Ok(())
}

fn write_config(server: &TestServer, config: &Path) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = config
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let certificate = config.with_extension("pem");
    let certificate_name = certificate
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("certificate file name must be UTF-8")?;
    std::fs::write(&certificate, server.certificate())?;
    std::fs::write(
        config,
        serde_json::to_vec_pretty(&serde_json::json!({
            "serverUrl": server.url(),
            "caCertificate": certificate_name,
        }))?,
    )?;
    Ok(())
}

async fn preview() -> Result<(), Box<dyn Error>> {
    let exe = std::env::current_exe()?.with_file_name("CTalk-multi-test.exe");
    if !exe.is_file() {
        return Err("Place the desktop executable built with multi-client-test beside the test server as CTalk-multi-test.exe.".into());
    }
    let root = tempfile::Builder::new()
        .prefix("ctalk-preview-")
        .tempdir()?;
    let server = TestServer::start(([127, 0, 0, 1], 0).into(), Settings::default()).await?;
    let launch = |profile: &str| -> Result<tokio::process::Child, Box<dyn Error>> {
        let dir = root.path().join(profile);
        let config = dir.join("server.json");
        write_config(&server, &config)?;
        Ok(tokio::process::Command::new(&exe)
            .env("CTALK_CONFIG", config)
            .env("WEBVIEW2_USER_DATA_FOLDER", dir.join("webview"))
            .kill_on_drop(true)
            .spawn()?)
    };
    println!("C:Talk preview | Sign in as alice and bob | Password: ctalk-test");
    println!("Exit both clients from their tray menus or press Ctrl+C here.");
    let mut first = launch("first")?;
    let mut second = launch("second")?;
    tokio::select! {
        result = async { tokio::try_join!(first.wait(), second.wait()) } => {
            let (a, b) = result?;
            if !a.success() || !b.success() { return Err("A preview client exited with an error.".into()); }
        }
        result = tokio::signal::ctrl_c() => {
            result?;
            let _ = first.kill().await;
            let _ = second.kill().await;
        }
    }
    server.shutdown().await?;
    Ok(())
}
