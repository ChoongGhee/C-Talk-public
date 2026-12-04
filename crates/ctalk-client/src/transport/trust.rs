use super::{
    error_chain, server_origin, tls_failure, ClientError, LoginFailure, LoginStage, HTTP_TIMEOUT,
};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        verify_server_name, Resumption,
    },
    crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
    CertificateError, ClientConfig, DigitallySignedStruct, Error, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::{io, sync::Arc};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;

pub fn certificate_fingerprint(certificate: &[u8]) -> String {
    Sha256::digest(certificate)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Retrieve the verified handshake's leaf without sending HTTP or credentials.
pub async fn inspect_certificate(server_url: &str) -> Result<Vec<u8>, ClientError> {
    let origin = server_origin(server_url)?;
    let host = origin
        .host_str()
        .ok_or(ClientError::Configuration)?
        .trim_matches(['[', ']']);
    let port = origin
        .port_or_known_default()
        .ok_or(ClientError::Configuration)?;
    let name = ServerName::try_from(host.to_owned()).map_err(|_| ClientError::Configuration)?;
    let connector = TlsConnector::from(Arc::new(tls(None)?));
    timeout(HTTP_TIMEOUT, async {
        let socket = TcpStream::connect((host, port))
            .await
            .map_err(|_| LoginStage::Discovery.failed(LoginFailure::Connection))?;
        let stream = connector
            .connect(name, socket)
            .await
            .map_err(inspect_error)?;
        stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|certs| certs.first())
            .map(|cert| cert.as_ref().to_vec())
            .ok_or_else(|| LoginStage::Discovery.failed(LoginFailure::Tls))
    })
    .await
    .map_err(|_| LoginStage::Discovery.failed(LoginFailure::Timeout))?
}

fn inspect_error(error: io::Error) -> ClientError {
    let failure = error_chain(&error)
        .find_map(|cause| cause.downcast_ref::<Error>())
        .map(tls_failure)
        .unwrap_or(LoginFailure::Tls);
    LoginStage::Discovery.failed(failure)
}

pub(super) fn tls(pin: Option<&[u8]>) -> Result<ClientConfig, ClientError> {
    if let Some(pin) = pin {
        let der = CertificateDer::from(pin);
        ParsedCertificate::try_from(&der).map_err(|_| ClientError::InvalidCertificate)?;
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(LeafVerifier {
        pin: pin.map(|certificate| Sha256::digest(certificate).into()),
        algorithms: provider.signature_verification_algorithms,
    });
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| ClientError::Configuration)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    // Require the peer to present its leaf on every new connection.
    tls.resumption = Resumption::disabled();
    Ok(tls)
}

#[derive(Debug)]
struct LeafVerifier {
    pin: Option<[u8; 32]>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for LeafVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        _: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if self
            .pin
            .is_some_and(|pin| pin != <[u8; 32]>::from(Sha256::digest(end_entity)))
        {
            return Err(CertificateError::ApplicationVerificationFailure.into());
        }
        verify_server_name(&ParsedCertificate::try_from(end_entity)?, name)?;
        let (rest, cert) = x509_parser::parse_x509_certificate(end_entity)
            .map_err(|_| CertificateError::BadEncoding)?;
        if !rest.is_empty() {
            return Err(CertificateError::BadEncoding.into());
        }
        let now = i64::try_from(now.as_secs()).map_err(|_| CertificateError::Expired)?;
        if now < cert.validity().not_before.timestamp() {
            return Err(CertificateError::NotValidYet.into());
        }
        if now > cert.validity().not_after.timestamp() {
            return Err(CertificateError::Expired.into());
        }
        if cert
            .key_usage()
            .map_err(|_| CertificateError::BadEncoding)?
            .is_some_and(|usage| !usage.value.digital_signature())
            || cert
                .extended_key_usage()
                .map_err(|_| CertificateError::BadEncoding)?
                .is_some_and(|usage| !usage.value.server_auth && !usage.value.any)
        {
            return Err(CertificateError::InvalidPurpose.into());
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
