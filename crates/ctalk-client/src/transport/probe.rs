use super::{cause_fields, error_chain, request_id_header, tls_failure, ServerApiClient};
use crate::diagnostics::{self as diag, Event, Failure, Fields, Level, Module, ProbePhase};
use ctalk_protocol::{Discovery, DIAGNOSTIC_HEADER, DISCOVERY_PATH, REQUEST_ID_HEADER, VERSION};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{body::Bytes, client::conn::http1, Request};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use serde::Serialize;
use std::{
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::{lookup_host, TcpStream},
    time::timeout,
};
use tokio_rustls::{client::TlsStream, TlsConnector};
use uuid::Uuid;

const LIMIT: Duration = Duration::from_secs(5);

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    pub operation_id: Option<Uuid>,
    pub steps: Vec<ProbeStep>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeStep {
    pub phase: ProbePhase,
    pub duration_ms: u64,
    pub fields: Fields,
}

fn failed(failure: Failure) -> Fields {
    Fields {
        failure: Some(failure),
        ..Fields::default()
    }
}

fn connect_error(error: io::Error, fallback: Failure) -> Fields {
    let details = cause_fields(&error);
    let failure = error_chain(&error)
        .find_map(|cause| cause.downcast_ref::<rustls::Error>())
        .map(|tls| tls_failure(tls).into())
        .unwrap_or(fallback);
    Fields {
        failure: Some(failure),
        ..details
    }
}

impl ProbeReport {
    async fn step<T>(
        &mut self,
        phase: ProbePhase,
        module: Module,
        request_id: Option<Uuid>,
        work: impl Future<Output = Result<T, Fields>>,
    ) -> Option<T> {
        let started = Instant::now();
        let fields = Fields {
            probe_phase: Some(phase),
            request_id,
            route: request_id.map(|_| diag::Route::Discovery),
            timeout_ms: Some(LIMIT.as_millis() as u64),
            ..Fields::default()
        };
        diag::emit(Level::Info, module, Event::ProbeStageStarted, fields);
        let result = timeout(LIMIT, work)
            .await
            .unwrap_or_else(|_| Err(failed(Failure::Timeout)));
        let error = result.as_ref().err().copied().unwrap_or_default();
        let duration_ms = started.elapsed().as_millis() as u64;
        let fields = Fields {
            duration_ms: Some(duration_ms),
            failure: error.failure,
            cause: error.cause,
            socket_error: error.socket_error,
            status: error.status,
            ..fields
        };
        if result.is_ok() {
            diag::emit(Level::Info, module, Event::ProbeStageCompleted, fields);
        } else {
            diag::emit(Level::Warn, module, Event::ProbeStageFailed, fields);
        }
        self.steps.push(ProbeStep {
            phase,
            duration_ms,
            fields,
        });
        result.ok()
    }
}

impl ServerApiClient {
    /// An independent HTTP/1.1 connection to the configured HTTPS origin.
    pub async fn probe_network(&self) -> ProbeReport {
        let mut report = ProbeReport {
            operation_id: diag::operation_id(),
            ..ProbeReport::default()
        };
        let host = self
            .base
            .host_str()
            .expect("validated origin")
            .trim_matches(['[', ']']);
        let port = self.base.port_or_known_default().expect("HTTPS port");
        let Some(addresses) = report
            .step(ProbePhase::Dns, Module::Dns, None, async {
                if let Ok(ip) = host.parse::<IpAddr>() {
                    return Ok(vec![SocketAddr::new(ip, port)]);
                }
                let addresses: Vec<_> = lookup_host((host, port))
                    .await
                    .map_err(|err| connect_error(err, Failure::Dns))?
                    .take(8)
                    .collect();
                if addresses.is_empty() {
                    Err(failed(Failure::Dns))
                } else {
                    Ok(addresses)
                }
            })
            .await
        else {
            return report;
        };

        let Some(socket) = report
            .step(ProbePhase::Tcp, Module::Tcp, None, async {
                TcpStream::connect(addresses.as_slice())
                    .await
                    .map_err(|err| connect_error(err, Failure::Connect))
            })
            .await
        else {
            return report;
        };

        let Some(tls) = report
            .step(ProbePhase::Tls, Module::Tls, None, async {
                let name = ServerName::try_from(host.to_owned())
                    .map_err(|_| failed(Failure::Configuration))?;
                let mut config = (*self.tls).clone();
                config.alpn_protocols = vec![b"http/1.1".to_vec()];
                TlsConnector::from(Arc::new(config))
                    .connect(name, socket)
                    .await
                    .map_err(|err| connect_error(err, Failure::Tls))
            })
            .await
        else {
            return report;
        };

        let id = Uuid::new_v4();
        let Some(body) = report
            .step(
                ProbePhase::Http,
                Module::Http,
                Some(id),
                self.probe_http(tls, id),
            )
            .await
        else {
            return report;
        };
        let Some(discovery) = report
            .step(ProbePhase::Parse, Module::Http, Some(id), async {
                serde_json::from_slice::<Discovery>(&body)
                    .map_err(|_| failed(Failure::InvalidResponse))
            })
            .await
        else {
            return report;
        };
        report
            .step(ProbePhase::Version, Module::Http, Some(id), async {
                if discovery.versions.contains(&VERSION) {
                    Ok(())
                } else {
                    Err(failed(Failure::UnsupportedVersion))
                }
            })
            .await;
        report
    }

    async fn probe_http(&self, tls: TlsStream<TcpStream>, id: Uuid) -> Result<Bytes, Fields> {
        let started = Instant::now();
        let (mut connection, driver) = http1::Builder::new()
            .max_headers(32)
            .handshake(TokioIo::new(tls))
            .await
            .map_err(http_error)?;
        let driver = tokio::spawn(driver);
        struct Abort(tokio::task::JoinHandle<Result<(), hyper::Error>>);
        impl Drop for Abort {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _driver = Abort(driver);
        let request = Request::get(DISCOVERY_PATH)
            .header("host", self.base.authority())
            .header("connection", "close")
            .header(REQUEST_ID_HEADER, request_id_header(id))
            .header(DIAGNOSTIC_HEADER, "network")
            .body(Empty::<Bytes>::new())
            .map_err(|_| failed(Failure::Configuration))?;
        let response = connection.send_request(request).await.map_err(http_error)?;
        diag::emit(
            Level::Info,
            Module::Http,
            Event::HttpResponse,
            Fields {
                request_id: Some(id),
                route: Some(diag::Route::Discovery),
                method: Some(diag::Method::GET),
                probe_phase: Some(ProbePhase::Http),
                status: Some(response.status().as_u16()),
                duration_ms: diag::elapsed(started),
                ..Fields::default()
            },
        );
        if !response.status().is_success() {
            return Err(Fields {
                status: Some(response.status().as_u16()),
                ..failed(Failure::HttpStatus)
            });
        }
        Limited::new(response.into_body(), 64 * 1024)
            .collect()
            .await
            .map(|body| body.to_bytes())
            .map_err(|_| failed(Failure::InvalidResponse))
    }
}

fn http_error(error: hyper::Error) -> Fields {
    let mut fields = cause_fields(&error);
    fields.cause = fields.cause.or(Some(diag::Cause::Http));
    fields.failure = Some(if error.is_parse() {
        Failure::InvalidResponse
    } else {
        Failure::Network
    });
    fields
}
