//! PH/0 spike core: a TLS 1.3 WebSocket link pinned to the server's SPKI SHA-256 (plan D3).
//!
//! The verifier accepts the end-entity certificate only when SHA-256(SPKI) equals the pin and
//! ignores CA chain, host name and expiry, but it does verify the TLS 1.3 handshake signature, so
//! a peer holding the certificate without its private key fails.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;

#[cfg(all(feature = "aws-lc", feature = "ring"))]
compile_error!("enable exactly one of the `aws-lc` and `ring` features");

/// The crypto provider compiled into this build.
#[cfg(feature = "aws-lc")]
pub const PROVIDER_NAME: &str = "aws-lc-rs";
#[cfg(all(feature = "ring", not(feature = "aws-lc")))]
pub const PROVIDER_NAME: &str = "ring";

/// The crypto provider compiled into this build.
#[must_use]
pub fn provider() -> Arc<CryptoProvider> {
    #[cfg(feature = "aws-lc")]
    let p = rustls::crypto::aws_lc_rs::default_provider();
    #[cfg(all(feature = "ring", not(feature = "aws-lc")))]
    let p = rustls::crypto::ring::default_provider();
    Arc::new(p)
}

#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("pin is not 64 hex digits")]
    BadPin,
    #[error("certificate SPKI does not match the pin")]
    PinMismatch,
    #[error("tls: {0}")]
    Tls(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("websocket: {0}")]
    Ws(String),
    #[error("timed out")]
    Timeout,
}

/// SHA-256 of the certificate's DER-encoded SubjectPublicKeyInfo (outer SEQUENCE included).
pub fn spki_sha256(cert: &CertificateDer<'_>) -> Result<[u8; 32], webpki::Error> {
    let ee = webpki::EndEntityCert::try_from(cert)?;
    Ok(Sha256::digest(ee.subject_public_key_info().as_ref()).into())
}

#[must_use]
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn parse_pin(hex: &str) -> Result<[u8; 32], LinkError> {
    let hex = hex.trim();
    if hex.len() != 64 {
        return Err(LinkError::BadPin);
    }
    let mut out = [0u8; 32];
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).map_err(|_| LinkError::BadPin)?;
        out[i] = u8::from_str_radix(s, 16).map_err(|_| LinkError::BadPin)?;
    }
    Ok(out)
}

#[derive(Debug)]
struct SpkiPinVerifier {
    pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for SpkiPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let got = spki_sha256(end_entity)
            .map_err(|_| rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        // Not secret material; a plain comparison is fine for a public-key hash.
        if got == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        // TLS 1.3 only: a TLS 1.2 handshake never gets here, refuse it if it does.
        Err(rustls::Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A TLS 1.3-only client config pinned to `pin`.
pub fn pinned_config(pin: [u8; 32]) -> Result<ClientConfig, LinkError> {
    let provider = provider();
    let verifier = Arc::new(SpkiPinVerifier {
        pin,
        provider: provider.clone(),
    });
    Ok(ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| LinkError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

/// What a successful probe saw.
#[derive(Debug, Clone)]
pub struct ProbeOk {
    pub tls_version: String,
    pub cipher_suite: String,
    pub echo: String,
}

/// Connect to `wss://host:port/`, check the pin, send one text frame and read its echo.
pub async fn probe(host: &str, port: u16, pin_hex: &str, timeout: Duration) -> Result<ProbeOk, LinkError> {
    tokio::time::timeout(timeout, probe_inner(host, port, pin_hex))
        .await
        .map_err(|_| LinkError::Timeout)?
}

async fn probe_inner(host: &str, port: u16, pin_hex: &str) -> Result<ProbeOk, LinkError> {
    let pin = parse_pin(pin_hex)?;
    let connector = TlsConnector::from(Arc::new(pinned_config(pin)?));
    let tcp = TcpStream::connect((host, port)).await?;
    // The name only feeds SNI; the pin verifier ignores it.
    let name = ServerName::try_from("ph0.invalid").expect("static name").to_owned();
    let tls = connector.connect(name, tcp).await.map_err(|e| {
        let pin_failed = e
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>())
            .is_some_and(|r| {
                matches!(
                    r,
                    rustls::Error::InvalidCertificate(
                        rustls::CertificateError::ApplicationVerificationFailure
                    )
                )
            });
        if pin_failed {
            LinkError::PinMismatch
        } else {
            LinkError::Tls(e.to_string())
        }
    })?;
    let (_, conn) = tls.get_ref();
    let tls_version = format!("{:?}", conn.protocol_version());
    let cipher_suite = format!("{:?}", conn.negotiated_cipher_suite().map(|s| s.suite()));
    let url = format!("wss://{host}:{port}/");
    let (mut ws, _) = tokio_tungstenite::client_async(url, tls)
        .await
        .map_err(|e| LinkError::Ws(e.to_string()))?;
    ws.send(Message::text("ph0-echo"))
        .await
        .map_err(|e| LinkError::Ws(e.to_string()))?;
    let echo = loop {
        match ws.next().await {
            Some(Ok(Message::Text(t))) => break t.to_string(),
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(LinkError::Ws(e.to_string())),
            None => return Err(LinkError::Ws("closed before echo".into())),
        }
    };
    let _ = ws.close(None).await;
    Ok(ProbeOk {
        tls_version,
        cipher_suite,
        echo,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_parsing() {
        assert!(parse_pin(&"ab".repeat(32)).is_ok());
        assert!(matches!(parse_pin("abc"), Err(LinkError::BadPin)));
        assert!(matches!(parse_pin(&"zz".repeat(32)), Err(LinkError::BadPin)));
    }
}
