use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header, Client, Url};
use serde::Serialize;
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, OnceLock},
    time::Duration,
};

const LIMIT: usize = 512 * 1024;
static REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

#[derive(Serialize)]
pub struct Page {
    pub url: String,
    pub html: String,
}

pub async fn page(url: &str) -> Option<Page> {
    let (url, _, bytes) = load(url, false).await?;
    Some(Page {
        url: url.to_string(),
        html: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

pub async fn image(url: &str) -> Option<String> {
    let (_, media, bytes) = load(url, true).await?;
    let valid = match media.as_str() {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        _ => false,
    };
    valid.then(|| format!("data:{media};base64,{}", STANDARD.encode(bytes)))
}

async fn load(url: &str, image: bool) -> Option<(Url, String, Vec<u8>)> {
    if url.len() > 2048 {
        return None;
    }
    let _slot = tokio::time::timeout(Duration::from_secs(2), REQUESTS.acquire())
        .await
        .ok()?
        .ok()?;
    tokio::time::timeout(Duration::from_secs(5), fetch(Url::parse(url).ok()?, image))
        .await
        .ok()?
}

fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            !address.is_private()
                && !address.is_loopback()
                && !address.is_link_local()
                && !address.is_broadcast()
                && !address.is_documentation()
                && !matches!(
                    address.octets(),
                    [0 | 224..=255, ..] | [100, 64..=127, ..] | [192, 0, 0, _] | [198, 18 | 19, ..]
                )
        }
        IpAddr::V6(address) => {
            let s = address.segments();
            s[0] & 0xe000 == 0x2000
                && s[0] != 0x2002
                && s[0] != 0x3fff
                && !(s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0x0db8))
        }
    }
}

fn preview_port(url: &Url) -> Option<u16> {
    if !url.username().is_empty() || url.password().is_some() || url.as_str().len() > 2048 {
        return None;
    }
    match (url.scheme(), url.port_or_known_default()?) {
        ("https", 443) => Some(443),
        ("http", 80) => Some(80),
        _ => None,
    }
}

async fn fetch(mut url: Url, image: bool) -> Option<(Url, String, Vec<u8>)> {
    static TLS: OnceLock<Option<rustls::ClientConfig>> = OnceLock::new();
    let tls = TLS
        .get_or_init(|| {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            Some(
                rustls::ClientConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth(),
            )
        })
        .as_ref()?;
    for _ in 0..=3 {
        let port = preview_port(&url)?;
        url.set_fragment(None);
        let mut client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tls_backend_preconfigured(tls.clone());
        let domain = url.host_str()?;
        match domain.trim_matches(['[', ']']).parse::<IpAddr>() {
            Ok(ip) if public_address(ip) => {}
            Ok(_) => return None,
            Err(_) => {
                let domain_name = domain.trim_end_matches('.').to_ascii_lowercase();
                if !domain_name.contains('.')
                    || [
                        ".local",
                        ".internal",
                        ".localhost",
                        ".home.arpa",
                        ".test",
                        ".invalid",
                        ".onion",
                        ".lan",
                    ]
                    .iter()
                    .any(|suffix| domain_name.ends_with(suffix))
                {
                    return None;
                }
                let resolved: Vec<SocketAddr> = tokio::net::lookup_host((domain, port))
                    .await
                    .ok()?
                    .take(16)
                    .collect();
                if resolved.is_empty()
                    || resolved.iter().any(|address| !public_address(address.ip()))
                {
                    return None;
                }
                client = client.resolve_to_addrs(domain, &resolved);
            }
        }
        let mut response = client
            .build()
            .ok()?
            .get(url.clone())
            .header(header::USER_AGENT, "CTalk Link Preview")
            .header(
                header::ACCEPT,
                if image {
                    "image/png,image/jpeg,image/webp,image/gif"
                } else {
                    "text/html,application/xhtml+xml"
                },
            )
            .send()
            .await
            .ok()?;
        if response.status().is_redirection() {
            let next = url
                .join(response.headers().get(header::LOCATION)?.to_str().ok()?)
                .ok()?;
            if url.scheme() == "https" && next.scheme() != "https" {
                return None;
            }
            url = next;
            continue;
        }
        if !response.status().is_success() {
            return None;
        }
        let media = response
            .headers()
            .get(header::CONTENT_TYPE)?
            .to_str()
            .ok()?
            .split(';')
            .next()?
            .trim()
            .to_ascii_lowercase();
        if image {
            if !matches!(
                media.as_str(),
                "image/png" | "image/jpeg" | "image/webp" | "image/gif"
            ) || response
                .content_length()
                .is_some_and(|size| size > LIMIT as u64)
            {
                return None;
            }
        } else if !matches!(media.as_str(), "text/html" | "application/xhtml+xml") {
            return None;
        }

        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > LIMIT - bytes.len() {
                if image {
                    return None;
                }
                bytes.extend_from_slice(&chunk[..LIMIT - bytes.len()]);
                break;
            }
            bytes.extend_from_slice(&chunk);
            if !image
                && bytes
                    .windows(7)
                    .any(|part| part.eq_ignore_ascii_case(b"</head>"))
            {
                break;
            }
        }
        return Some((url, media, bytes));
    }
    None
}

#[test]
fn rejects_non_public_hosts_and_non_web_ports() {
    for address in [
        "127.0.0.1",
        "10.0.0.1",
        "100.64.0.7",
        "169.254.169.254",
        "::1",
        "fd00::1",
        "::ffff:192.168.0.1",
    ] {
        assert!(!public_address(address.parse().unwrap()));
    }
    assert!(public_address("1.1.1.1".parse().unwrap()));
    assert!(public_address("2606:4700::1111".parse().unwrap()));
    assert_eq!(
        preview_port(&Url::parse("https://example.com:8443").unwrap()),
        None
    );
    assert_eq!(
        preview_port(&Url::parse("https://user:pass@example.com").unwrap()),
        None
    );
    assert_eq!(
        preview_port(&Url::parse("https://example.com/a").unwrap()),
        Some(443)
    );
}
