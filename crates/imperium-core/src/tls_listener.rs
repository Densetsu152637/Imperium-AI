//! A TLS listener for a network bind: a self-signed certificate kept on disk, and an accept loop
//! that serves an axum [`Router`] over it with WebSocket upgrades.
//!
//! The module knows nothing about phones or any other service. A caller opens a [`TlsServer`]
//! (the certificate and key under a folder it names), shows the user [`TlsServer::fingerprint`] so
//! they can compare it with what the browser reports before accepting the certificate warning,
//! and hands a bound `TcpListener` to [`serve`]. Only HTTP/1.1 over TLS 1.2 or 1.3 is offered
//! (ALPN `http/1.1`), which is what WebSocket upgrades need; a plain-HTTP client fails the
//! handshake and is never answered.
//!
//! The certificate is ECDSA P-256, valid for a year, regenerated when it is older than
//! [`MAX_AGE`], when the names it must cover change, when its files do not load, or on request
//! ([`TlsServer::regenerate`]). The key is written readable by its owner only on Unix; on Windows
//! it relies on the folder inheriting the user profile's access list.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;
use tower_service::Service;

/// How long a certificate is kept before a new one is made: a year, less a margin, so the one in
/// use never lapses (it is valid for 365 days).
pub const MAX_AGE: Duration = Duration::from_secs(300 * 24 * 60 * 60);
/// How long a client has to finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections served at once; a further one waits to be accepted.
const MAX_CONNECTIONS: usize = 256;

const CERT_FILE: &str = "cert.pem";
const KEY_FILE: &str = "key.pem";
const NAMES_FILE: &str = "names.txt";

/// Why the certificate could not be made, stored or loaded.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("the TLS certificate folder {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("making the TLS certificate: {0}")]
    Generate(#[from] rcgen::Error),
    #[error("the TLS configuration: {0}")]
    Config(#[from] rustls::Error),
}

impl From<TlsError> for std::io::Error {
    fn from(error: TlsError) -> Self {
        std::io::Error::other(error)
    }
}

/// A certificate and key kept under one folder, and the acceptor built from them.
pub struct TlsServer {
    dir: PathBuf,
    names: Vec<String>,
    current: RwLock<Current>,
}

#[derive(Clone)]
struct Current {
    acceptor: TlsAcceptor,
    fingerprint: String,
}

impl std::fmt::Debug for TlsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsServer")
            .field("dir", &self.dir)
            .field("names", &self.names)
            .finish_non_exhaustive()
    }
}

impl TlsServer {
    /// Opens the certificate under `dir`, making one when there is none, when it is old, when it
    /// does not cover exactly `names` (host names and IP addresses; `localhost` and the like), or
    /// when it does not load.
    pub fn open(dir: impl Into<PathBuf>, names: Vec<String>) -> Result<Self, TlsError> {
        let dir = dir.into();
        let mut names = names;
        names.sort();
        names.dedup();
        let current = match load(&dir, &names) {
            Some(current) => current,
            None => generate(&dir, &names)?,
        };
        Ok(TlsServer {
            dir,
            names,
            current: RwLock::new(current),
        })
    }

    /// The certificate's SHA-256 fingerprint as a browser shows it: uppercase hex pairs joined by
    /// colons. A user compares it with the certificate details before accepting the warning.
    pub fn fingerprint(&self) -> String {
        self.current().fingerprint
    }

    /// Replaces the certificate and key with new ones; connections accepted from now on use them,
    /// and the old fingerprint stops being valid. Returns the new fingerprint.
    pub fn regenerate(&self) -> Result<String, TlsError> {
        let fresh = generate(&self.dir, &self.names)?;
        let fingerprint = fresh.fingerprint.clone();
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = fresh;
        Ok(fingerprint)
    }

    fn current(&self) -> Current {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The acceptor for the certificate in use now.
    pub fn acceptor(&self) -> TlsAcceptor {
        self.current().acceptor
    }
}

/// `AA:BB:...` for the SHA-256 of a DER certificate.
fn fingerprint_of(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The fingerprint with colons and case dropped, for comparing what a person typed or a tool
/// printed with [`TlsServer::fingerprint`].
pub fn normalise_fingerprint(fingerprint: &str) -> String {
    fingerprint
        .chars()
        .filter(|c| *c != ':' && !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn acceptor_for(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Result<Current, TlsError> {
    let fingerprint = fingerprint_of(cert.as_ref());
    let mut config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?;
    // WebSocket upgrades are an HTTP/1.1 feature.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Current {
        acceptor: TlsAcceptor::from(Arc::new(config)),
        fingerprint,
    })
}

/// The certificate on disk, when it covers `names`, is young enough and loads.
fn load(dir: &Path, names: &[String]) -> Option<Current> {
    if std::fs::read_to_string(dir.join(NAMES_FILE)).ok()? != names.join("\n") {
        return None;
    }
    let cert_path = dir.join(CERT_FILE);
    let age = SystemTime::now()
        .duration_since(std::fs::metadata(&cert_path).ok()?.modified().ok()?)
        .unwrap_or_default();
    if age > MAX_AGE {
        return None;
    }
    let cert = CertificateDer::from_pem_slice(&std::fs::read(&cert_path).ok()?).ok()?;
    let key = PrivateKeyDer::from_pem_slice(&std::fs::read(dir.join(KEY_FILE)).ok()?).ok()?;
    // A key that does not belong to the certificate is refused here.
    acceptor_for(cert, key).ok()
}

fn generate(dir: &Path, names: &[String]) -> Result<Current, TlsError> {
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| TlsError::Io { path, source }
    };
    let key_pair = rcgen::KeyPair::generate()?;
    let mut params = rcgen::CertificateParams::new(names.to_vec())?;
    let today = chrono::Utc::now().date_naive();
    let day = |date: chrono::NaiveDate| {
        use chrono::Datelike;
        rcgen::date_time_ymd(date.year(), date.month() as u8, date.day() as u8)
    };
    // From yesterday, so a phone with a slow clock still accepts it; for a year.
    params.not_before = day(today - chrono::Days::new(1));
    params.not_after = day(today + chrono::Days::new(365));
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Imperium listener");
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params.self_signed(&key_pair)?;

    std::fs::create_dir_all(dir).map_err(io(dir))?;
    restrict_folder(dir).map_err(io(dir))?;
    // The key first and the names last, so a partial write is made again on the next open.
    write_private(&dir.join(KEY_FILE), key_pair.serialize_pem().as_bytes())
        .map_err(io(&dir.join(KEY_FILE)))?;
    std::fs::write(dir.join(CERT_FILE), cert.pem()).map_err(io(&dir.join(CERT_FILE)))?;
    std::fs::write(dir.join(NAMES_FILE), names.join("\n")).map_err(io(&dir.join(NAMES_FILE)))?;

    let key = PrivateKeyDer::try_from(key_pair.serialize_der())
        .map_err(|error| rustls::Error::General(error.to_string()))?;
    acceptor_for(cert.der().clone(), key)
}

#[cfg(unix)]
fn restrict_folder(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn restrict_folder(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Writes `bytes` to `path` through a sibling file, readable by the owner only on Unix, so the key
/// is never visible with wider access and a crash never leaves half a key.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)
}

/// Serves `app` over TLS on `listener` until the task is dropped or the listener fails for good.
///
/// Each connection completes its handshake within ten seconds or is dropped; at most 256 are
/// served at once. Handlers get [`ConnectInfo<SocketAddr>`] (the peer) and may upgrade to
/// WebSocket. A client that does not speak TLS never reaches the router.
pub async fn serve(listener: TcpListener, tls: Arc<TlsServer>, app: Router) -> std::io::Result<()> {
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let permit = Arc::clone(&permits)
            .acquire_owned()
            .await
            .map_err(std::io::Error::other)?;
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) if is_per_connection(&error) => continue,
            Err(error) => {
                // Out of descriptors and the like: back off rather than spin.
                tracing::warn!(%error, "accepting a TLS connection failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let acceptor = tls.acceptor();
        let app = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let Ok(Ok(stream)) =
                tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await
            else {
                return;
            };
            let service = service_fn(move |mut request: hyper::Request<Incoming>| {
                request.extensions_mut().insert(ConnectInfo(peer));
                let mut app = app.clone();
                async move { app.call(request.map(Body::new)).await }
            });
            // A connection that ends badly is the peer's business.
            let _ = Builder::new(TokioExecutor::new())
                .serve_connection_with_upgrades(TokioIo::new(stream), service)
                .await;
        });
    }
}

/// An accept error that is about the one connection (reset before accepted), not the listener.
fn is_per_connection(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    matches!(
        error.kind(),
        ConnectionAborted | ConnectionRefused | ConnectionReset
    )
}

/// A client configuration that trusts exactly one certificate, by its fingerprint: what a phone
/// does after the user accepts the certificate. For tests of a listener.
#[cfg(any(test, feature = "testing"))]
pub fn pinned_client_config(fingerprint: &str) -> Arc<rustls::ClientConfig> {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier};
    use rustls::pki_types::{ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};

    #[derive(Debug)]
    struct Pinned {
        fingerprint: String,
        provider: Arc<rustls::crypto::CryptoProvider>,
    }

    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            if normalise_fingerprint(&fingerprint_of(end_entity.as_ref())) == self.fingerprint {
                Ok(rustls::client::danger::ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General(
                    "the certificate is not the pinned one".into(),
                ))
            }
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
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

    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("the default protocol versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned {
            fingerprint: normalise_fingerprint(fingerprint),
            provider,
        }))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::net::SocketAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn names() -> Vec<String> {
        vec!["localhost".into(), "127.0.0.1".into(), "::1".into()]
    }

    #[test]
    fn the_certificate_is_kept_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        let again = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        assert_eq!(first.fingerprint(), again.fingerprint());
        // Hex pairs joined by colons, as a browser shows a SHA-256 fingerprint.
        let fingerprint = first.fingerprint();
        assert_eq!(fingerprint.len(), 32 * 3 - 1);
        assert!(
            fingerprint
                .split(':')
                .all(|pair| pair.len() == 2 && pair.chars().all(|c| c.is_ascii_hexdigit()))
        );
    }

    #[test]
    fn regenerating_or_changing_the_names_makes_a_new_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let tls = TlsServer::open(dir.path().join("tls"), names()).unwrap();
        let before = tls.fingerprint();
        let after = tls.regenerate().unwrap();
        assert_ne!(before, after);
        assert_eq!(tls.fingerprint(), after);
        // What is on disk is the new one.
        assert_eq!(
            TlsServer::open(dir.path().join("tls"), names())
                .unwrap()
                .fingerprint(),
            after
        );
        let mut more = names();
        more.push("192.168.1.20".into());
        let wider = TlsServer::open(dir.path().join("tls"), more).unwrap();
        assert_ne!(
            wider.fingerprint(),
            after,
            "a new name needs a new certificate"
        );
    }

    #[test]
    fn a_damaged_or_old_certificate_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        let before = TlsServer::open(&path, names()).unwrap().fingerprint();
        std::fs::write(path.join(CERT_FILE), "not a certificate").unwrap();
        let repaired = TlsServer::open(&path, names()).unwrap().fingerprint();
        assert_ne!(before, repaired);
        // A key from another certificate does not pair with this one.
        let other = tempfile::tempdir().unwrap();
        TlsServer::open(other.path().join("tls"), names()).unwrap();
        std::fs::copy(other.path().join("tls").join(KEY_FILE), path.join(KEY_FILE)).unwrap();
        let replaced = TlsServer::open(&path, names()).unwrap().fingerprint();
        assert_ne!(repaired, replaced);
        // Older than MAX_AGE: the file's own age, set back past the limit.
        let file = std::fs::File::options()
            .write(true)
            .open(path.join(CERT_FILE))
            .unwrap();
        file.set_modified(SystemTime::now() - MAX_AGE - Duration::from_secs(60))
            .unwrap();
        drop(file);
        let renewed = TlsServer::open(&path, names()).unwrap().fingerprint();
        assert_ne!(replaced, renewed);
    }

    #[cfg(unix)]
    #[test]
    fn the_key_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls");
        TlsServer::open(&path, names()).unwrap();
        let mode = |file: &Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path.join(KEY_FILE)), 0o600);
        assert_eq!(mode(&path), 0o700);
    }

    async fn listening() -> (SocketAddr, Arc<TlsServer>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let tls = Arc::new(TlsServer::open(dir.path().join("tls"), names()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/who",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }),
        );
        tokio::spawn(serve(listener, Arc::clone(&tls), app));
        (address, tls, dir)
    }

    async fn get_who(address: SocketAddr, config: Arc<rustls::ClientConfig>) -> String {
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let mut stream = tokio_rustls::TlsConnector::from(config)
            .connect(name, tcp)
            .await
            .unwrap();
        stream
            .write_all(b"GET /who HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test]
    async fn a_client_that_pins_the_fingerprint_is_served_with_its_address() {
        let (address, tls, _dir) = listening().await;
        let reply = get_who(address, pinned_client_config(&tls.fingerprint())).await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.contains("127.0.0.1:"), "{reply}");
    }

    #[tokio::test]
    async fn a_client_that_pins_another_fingerprint_is_refused() {
        let (address, _tls, _dir) = listening().await;
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let other = pinned_client_config(&"00:".repeat(32));
        let refused = tokio_rustls::TlsConnector::from(other)
            .connect(name, tcp)
            .await;
        assert!(refused.is_err());
    }

    #[tokio::test]
    async fn plain_http_is_never_answered() {
        let (address, _tls, _dir) = listening().await;
        let mut tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        tcp.write_all(b"GET /who HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut reply = Vec::new();
        let _ = tcp.read_to_end(&mut reply).await;
        assert!(
            !String::from_utf8_lossy(&reply).contains("HTTP/1.1 200"),
            "{reply:?}"
        );
        assert!(!reply.windows(8).any(|window| window == b"127.0.0."));
    }

    #[tokio::test]
    async fn a_regenerated_certificate_is_used_by_new_connections() {
        let (address, tls, _dir) = listening().await;
        let old = tls.fingerprint();
        let new = tls.regenerate().unwrap();
        assert!(
            get_who(address, pinned_client_config(&new))
                .await
                .starts_with("HTTP/1.1 200")
        );
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        assert!(
            tokio_rustls::TlsConnector::from(pinned_client_config(&old))
                .connect(name, tcp)
                .await
                .is_err()
        );
    }
}
