use axum::http::Request;
use axum_server::{accept::Accept, tls_rustls::RustlsAcceptor};
use io::{BufRead, Read, Write};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::OnceLock,
    task::{Context, Poll},
    time::Instant,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::server::TlsStream;
use tower_service::Service;
use uuid::Uuid;
use x509_parser::extensions::GeneralName;

pub(crate) fn run_id() -> Uuid {
    static RUN: OnceLock<Uuid> = OnceLock::new();
    *RUN.get_or_init(Uuid::new_v4)
}

pub(crate) fn filter_journal(shared: bool) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::BufWriter::new(io::stdout().lock());
    let mut line = Vec::new();
    loop {
        line.clear();
        if input
            .by_ref()
            .take(16 * 1024)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() == 16 * 1024 && !line.ends_with(b"\n") {
            input.skip_until(b'\n')?;
            continue;
        }
        if let Some(event) = export_entry(&line, shared) {
            serde_json::to_writer(&mut output, &event)?;
            output.write_all(b"\n")?;
        }
    }
    output.flush()
}

fn export_entry(line: &[u8], shared: bool) -> Option<serde_json::Value> {
    let mut entry: serde_json::Value = serde_json::from_slice(line).ok()?;
    let object = entry.as_object_mut()?;
    let target = object.get("target")?.as_str()?;
    if target != "ctalk_server" && !target.starts_with("ctalk_server::") {
        return None;
    }
    let fields = object.get_mut("fields")?.as_object_mut()?;
    if !fields.contains_key("event") {
        if fields.get("message")?.as_str()? != "HTTP request" {
            return None;
        }
        fields.insert("event".into(), "http_request_completed".into());
    }
    const SAFE: &[&str] = &[
        "event",
        "run_id",
        "connection_id",
        "request_id",
        "method",
        "route",
        "kind",
        "status",
        "elapsed_ms",
        "error_code",
        "reason",
        "alert",
        "socket_error",
        "tls_version",
        "alpn",
        "version",
        "policy",
        "fingerprint_sha256",
        "valid_from_unix",
        "valid_until_unix",
        "ready_sent",
    ];
    const LOCAL: &[&str] = &["address", "remote_address", "local_address", "san"];
    fields
        .retain(|key, _| SAFE.contains(&key.as_str()) || !shared && LOCAL.contains(&key.as_str()));
    object.retain(|key, _| matches!(key.as_str(), "timestamp" | "level" | "target" | "fields"));
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::export_entry;

    #[test]
    fn exports_only_diagnostic_fields_and_masks_shared_network_details() {
        let input = br#"{"timestamp":"2026-12-03T05:01:22Z","level":"INFO","target":"ctalk_server::http","fields":{"event":"http_request_received","route":"/api/protocol","remote_address":"private-marker","authorization":"synthetic-token"},"span":{"password":"synthetic-password"}}"#;
        let local = export_entry(input, false).unwrap().to_string();
        assert!(local.contains("private-marker"));
        assert!(!local.contains("synthetic-"));
        let shared = export_entry(input, true).unwrap().to_string();
        assert!(shared.contains("/api/protocol"));
        assert!(!shared.contains("private-marker"));
        assert!(!shared.contains("synthetic-"));
    }
}

pub(crate) fn certificate(pem: &[u8]) {
    let Some(Ok(der)) = rustls_pemfile::certs(&mut io::Cursor::new(pem)).next() else {
        return;
    };
    let Ok((_, cert)) = x509_parser::parse_x509_certificate(der.as_ref()) else {
        return;
    };
    let san = cert
        .subject_alternative_name()
        .ok()
        .flatten()
        .map(|extension| {
            extension
                .value
                .general_names
                .iter()
                .take(32)
                .filter_map(|name| match name {
                    GeneralName::DNSName(host) => Some(host.to_string()),
                    GeneralName::IPAddress(ip) => match *ip {
                        [a, b, c, d] => Some(std::net::Ipv4Addr::new(*a, *b, *c, *d).to_string()),
                        bytes => <[u8; 16]>::try_from(bytes)
                            .ok()
                            .map(|addr| std::net::Ipv6Addr::from(addr).to_string()),
                    },
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let hash = Sha256::digest(der.as_ref())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    tracing::info!(
        event = "tls_certificate_loaded", run_id = %run_id(), fingerprint_sha256 = %hash,
        san = %json!(san), valid_from_unix = cert.validity().not_before.timestamp(),
        valid_until_unix = cert.validity().not_after.timestamp(), "TLS certificate loaded",
    );
}

#[derive(Clone, Copy)]
pub(crate) struct ConnectionId(pub Uuid);

#[derive(Clone)]
pub(crate) struct ObservedAcceptor(pub RustlsAcceptor);

struct Connection {
    id: ConnectionId,
    peer: Option<SocketAddr>,
    local: Option<SocketAddr>,
    accepted: Instant,
    reason: &'static str,
}

impl Drop for Connection {
    fn drop(&mut self) {
        tracing::info!(
            event = "tcp_connection_closed", run_id = %run_id(), connection_id = %self.id.0,
            remote_address = ?self.peer, local_address = ?self.local,
            elapsed_ms = self.accepted.elapsed().as_millis() as u64, reason = self.reason, "TCP connection closed",
        );
    }
}

impl<S: Send + 'static> Accept<TcpStream, S> for ObservedAcceptor {
    type Stream = TrackedStream;
    type Service = WithConnection<<RustlsAcceptor as Accept<TcpStream, S>>::Service>;
    type Future = Pin<Box<dyn Future<Output = io::Result<(Self::Stream, Self::Service)>> + Send>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let mut connection = Connection {
            id: ConnectionId(Uuid::new_v4()),
            peer: stream.peer_addr().ok(),
            local: stream.local_addr().ok(),
            accepted: Instant::now(),
            reason: "tls_cancelled",
        };
        let id = connection.id;
        tracing::info!(
            event = "tcp_connection_accepted", run_id = %run_id(), connection_id = %id.0,
            remote_address = ?connection.peer, local_address = ?connection.local, "TCP connection accepted",
        );
        let acceptor = self.0.clone();
        Box::pin(async move {
            let start = Instant::now();
            tracing::info!(event = "tls_handshake_started", run_id = %run_id(), connection_id = %id.0, "TLS handshake started");
            match acceptor.accept(stream, service).await {
                Ok((io, service)) => {
                    let tls = io.get_ref().1;
                    let alpn = match tls.alpn_protocol() {
                        Some(b"h2") => "h2",
                        Some(b"http/1.1") => "http/1.1",
                        Some(_) => "other",
                        None => "none",
                    };
                    tracing::info!(
                        event = "tls_handshake_completed", run_id = %run_id(), connection_id = %id.0,
                        tls_version = ?tls.protocol_version(), alpn, elapsed_ms = start.elapsed().as_millis() as u64,
                        "TLS handshake completed",
                    );
                    connection.reason = "transport_closed";
                    Ok((
                        TrackedStream { io, connection },
                        WithConnection { service, id },
                    ))
                }
                Err(error) => {
                    let timed_out = error.kind() == io::ErrorKind::TimedOut;
                    connection.reason = if timed_out {
                        "tls_timeout"
                    } else {
                        "tls_failed"
                    };
                    let alert = error
                        .get_ref()
                        .and_then(|cause| cause.downcast_ref::<rustls::Error>())
                        .and_then(|error| match error {
                            rustls::Error::AlertReceived(alert) => Some(alert),
                            _ => None,
                        });
                    tracing::warn!(
                        event = if timed_out { "tls_handshake_timeout" } else { "tls_handshake_failed" },
                        run_id = %run_id(), connection_id = %id.0, reason = ?error.kind(),
                        socket_error = error.raw_os_error(), alert = ?alert,
                        elapsed_ms = start.elapsed().as_millis() as u64, "TLS handshake failed",
                    );
                    drop(connection);
                    Err(error)
                }
            }
        })
    }
}

#[derive(Clone)]
pub(crate) struct WithConnection<S> {
    service: S,
    id: ConnectionId,
}

impl<S: Service<Request<B>>, B> Service<Request<B>> for WithConnection<S> {
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.service.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<B>) -> Self::Future {
        request.extensions_mut().insert(self.id);
        self.service.call(request)
    }
}

pub(crate) struct TrackedStream {
    io: TlsStream<TcpStream>,
    connection: Connection,
}

impl AsyncRead for TrackedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.io).poll_read(cx, buf);
        self.connection.reason = match &result {
            Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::ConnectionReset => {
                "connection_reset"
            }
            Poll::Ready(Err(_)) => "read_error",
            Poll::Ready(Ok(())) if buf.filled().len() == before && buf.remaining() > 0 => {
                "peer_eof"
            }
            _ => self.connection.reason,
        };
        result
    }
}

impl AsyncWrite for TrackedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
