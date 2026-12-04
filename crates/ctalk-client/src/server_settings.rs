use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    pub server_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_certificate: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_certificate: Option<String>,
}

impl ServerSettings {
    pub fn pinned(server_url: String, der: &[u8]) -> Self {
        Self {
            server_url,
            ca_certificate: None,
            server_certificate: Some(STANDARD.encode(der)),
        }
    }

    pub fn decode_certificate(value: &str) -> Option<Vec<u8>> {
        if value.len() > 128 * 1024 {
            return None;
        }
        STANDARD.decode(value).ok()
    }
}
