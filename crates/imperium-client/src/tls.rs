//! TLS for `wss://` remotes: the connection to a server's remote TLS listener
//! (`remote.tls.listen`, docs/02-architecture.md#remote-tls-listener).
//!
//! A remote is trusted in one of two ways, chosen when it is added and never changed by what the
//! server shows later:
//!
//! - with a **pin** (`sha256/<base64>` of the certificate's SubjectPublicKeyInfo, as `imperium
//!   server info` prints it), the server's certificate is accepted only when its key hashes to the
//!   pin, whatever its chain, host name or dates, and the TLS 1.3 handshake must be signed by that
//!   key. A self-signed listener is reachable this way and no other;
//! - without one, the platform's certificate verifier decides (an operator certificate from a
//!   public CA), including the host name.
//!
//! There is no trust on first use: nothing here records or learns a pin. TLS 1.3 only. Nothing is
//! written to the socket but the TLS handshake until the server has been verified, so the bearer
//! token is never sent to an unverified server, and a failed verification is an error, never a
//! retry over a weaker connection.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, OtherError,
    SignatureScheme,
};
use rustls_platform_verifier::BuilderVerifierExt as _;
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// The prefix of a written pin.
const PIN_PREFIX: &str = "sha256/";

/// A certificate key's pin: the SHA-256 of its DER `SubjectPublicKeyInfo`, written
/// `sha256/<base64>`. It survives certificate renewal for as long as the key is kept.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SpkiPin([u8; 32]);

/// A pin that is not `sha256/` followed by the base64 of 32 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a pin is `sha256/` followed by the base64 of a SHA-256 (44 characters ending in `=`)")]
pub struct PinError;

impl SpkiPin {
    /// The pin of a DER certificate's key, or `None` when the bytes are not a certificate.
    pub fn of_certificate(certificate: &[u8]) -> Option<Self> {
        let digest = Sha256::digest(spki_of_certificate(certificate)?);
        Some(SpkiPin(digest.into()))
    }
}

impl FromStr for SpkiPin {
    type Err = PinError;

    fn from_str(text: &str) -> Result<Self, PinError> {
        let encoded = text.trim().strip_prefix(PIN_PREFIX).ok_or(PinError)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| PinError)?;
        Ok(SpkiPin(bytes.try_into().map_err(|_| PinError)?))
    }
}

impl fmt::Display for SpkiPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{PIN_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(self.0)
        )
    }
}

impl fmt::Debug for SpkiPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpkiPin({self})")
    }
}

/// Why a TLS connection could not be made, apart from the network failing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TlsFailure {
    /// The server's key is not the pinned one. Nothing but the handshake was sent.
    #[error(
        "the server's key is not the pinned key (the pin may be wrong, the server's key may have changed, or this is not the server); nothing was sent to it"
    )]
    PinMismatch,
    /// The server holds the pinned certificate but could not sign the handshake with its key.
    #[error("the server could not prove it holds the pinned key; nothing was sent to it")]
    HandshakeSignature,
    /// The platform's verifier, or the handshake itself, refused the server.
    #[error("the TLS handshake failed: {0}")]
    Handshake(String),
}

#[derive(Debug)]
struct PinMismatch;

impl fmt::Display for PinMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the server's key is not the pinned key")
    }
}

impl std::error::Error for PinMismatch {}

#[derive(Debug)]
struct BadHandshakeSignature;

impl fmt::Display for BadHandshakeSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the handshake signature is not valid for the pinned key")
    }
}

impl std::error::Error for BadHandshakeSignature {}

/// Accepts the end-entity certificate only when its key hashes to the pin, ignoring the chain,
/// the host name and the validity dates (a self-signed listener cannot satisfy them), and checks
/// the TLS 1.3 handshake signature against that certificate, so holding the certificate without
/// its private key gets nowhere. TLS 1.2 signatures are refused.
#[derive(Debug)]
struct PinVerifier {
    pin: SpkiPin,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if SpkiPin::of_certificate(end_entity.as_ref()) == Some(self.pin) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(RustlsError::InvalidCertificate(CertificateError::Other(
                OtherError(Arc::new(PinMismatch)),
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General("TLS 1.2 is not accepted".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms).map_err(|_| {
            RustlsError::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(
                BadHandshakeSignature,
            ))))
        })
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// The client configuration for a remote: TLS 1.3 only, trusting `pin` alone when there is one and
/// the platform's verifier otherwise. No client certificate; ALPN `http/1.1`, as the listener
/// speaks.
fn client_config(pin: Option<SpkiPin>) -> Result<ClientConfig, TlsFailure> {
    let provider = provider();
    let wanted = |error: RustlsError| TlsFailure::Handshake(error.to_string());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(wanted)?;
    let mut config = match pin {
        Some(pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinVerifier {
                pin,
                algorithms: provider.signature_verification_algorithms,
            }))
            .with_no_client_auth(),
        None => builder
            .with_platform_verifier()
            .map_err(wanted)?
            .with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// A TCP connection to `host:port` with a completed, verified TLS 1.3 handshake. When this
/// returns an error nothing but the TLS handshake has been written to the peer.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    pin: Option<SpkiPin>,
) -> Result<Result<TlsStream<TcpStream>, TlsFailure>, std::io::Error> {
    let config = match client_config(pin) {
        Ok(config) => config,
        Err(failure) => return Ok(Err(failure)),
    };
    let Ok(name) = ServerName::try_from(host.to_string()) else {
        return Ok(Err(TlsFailure::Handshake(
            "the address's host is not a valid name".into(),
        )));
    };
    let tcp = TcpStream::connect((host, port)).await?;
    match TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
    {
        Ok(stream) => Ok(Ok(stream)),
        Err(error) => match failure_of(&error) {
            Some(failure) => Ok(Err(failure)),
            None => Err(error),
        },
    }
}

/// The reason in a failed handshake's error, when rustls refused the server (as opposed to the
/// network failing, which stays an I/O error a caller may retry).
fn failure_of(error: &std::io::Error) -> Option<TlsFailure> {
    let inner = error.get_ref()?.downcast_ref::<RustlsError>()?;
    Some(match inner {
        RustlsError::InvalidCertificate(CertificateError::Other(other))
            if other.0.downcast_ref::<PinMismatch>().is_some() =>
        {
            TlsFailure::PinMismatch
        }
        RustlsError::InvalidCertificate(CertificateError::Other(other))
            if other.0.downcast_ref::<BadHandshakeSignature>().is_some() =>
        {
            TlsFailure::HandshakeSignature
        }
        RustlsError::InvalidCertificate(CertificateError::BadSignature) => {
            TlsFailure::HandshakeSignature
        }
        other => TlsFailure::Handshake(other.to_string()),
    })
}

struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
    whole: &'a [u8],
    rest: &'a [u8],
}

fn read_tlv(input: &[u8]) -> Option<Tlv<'_>> {
    let tag = *input.first()?;
    if tag & 0x1f == 0x1f {
        // High tag numbers do not occur in the fields walked here.
        return None;
    }
    let first = *input.get(1)?;
    let (length, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let bytes = input.get(2..2 + count)?;
        let length = bytes
            .iter()
            .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte));
        (length, 2 + count)
    };
    let end = header.checked_add(length)?;
    Some(Tlv {
        tag,
        content: input.get(header..end)?,
        whole: input.get(..end)?,
        rest: input.get(end..)?,
    })
}

/// The DER bytes of a certificate's `SubjectPublicKeyInfo` (tag and length included), or `None`
/// when the bytes are not shaped like an X.509 certificate. Only the fields before it are walked.
fn spki_of_certificate(certificate: &[u8]) -> Option<&[u8]> {
    let outer = read_tlv(certificate)?;
    if outer.tag != 0x30 || !outer.rest.is_empty() {
        return None;
    }
    let tbs = read_tlv(outer.content)?;
    if tbs.tag != 0x30 {
        return None;
    }
    let mut field = read_tlv(tbs.content)?;
    if field.tag == 0xA0 {
        // The explicit version, then the serial number.
        field = read_tlv(field.rest)?;
    }
    if field.tag != 0x02 {
        return None;
    }
    // Signature algorithm, issuer, validity, subject.
    let mut rest = field.rest;
    for _ in 0..4 {
        let skipped = read_tlv(rest)?;
        if skipped.tag != 0x30 {
            return None;
        }
        rest = skipped.rest;
    }
    let spki = read_tlv(rest)?;
    (spki.tag == 0x30).then_some(spki.whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_round_trips_and_refuses_anything_else() {
        let pin = SpkiPin([7; 32]);
        let text = pin.to_string();
        assert!(text.starts_with("sha256/"));
        assert_eq!(text.parse::<SpkiPin>(), Ok(pin));
        assert_eq!(format!(" {text}\n").parse::<SpkiPin>(), Ok(pin));
        for bad in [
            "",
            "sha256/",
            "sha256/AAAA",
            "SHA256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            &text["sha256/".len()..],
            &format!("sha1/{}", &text["sha256/".len()..]),
        ] {
            assert_eq!(bad.parse::<SpkiPin>(), Err(PinError), "{bad:?}");
        }
    }

    #[test]
    fn a_pin_of_something_that_is_not_a_certificate_is_none() {
        assert_eq!(SpkiPin::of_certificate(b""), None);
        assert_eq!(
            SpkiPin::of_certificate(&[0x30, 0x03, 0x01, 0x01, 0xff]),
            None
        );
        assert_eq!(SpkiPin::of_certificate(&[0xff; 64]), None);
    }
}
