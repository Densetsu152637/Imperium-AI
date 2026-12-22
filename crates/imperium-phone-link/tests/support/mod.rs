//! A test server with its own self-signed certificates and keys: nothing here comes from the
//! daemon. The servers record what the device sent, so a test can show that a failed attempt
//! never wrote the token or an HTTP request.

#![allow(dead_code)]

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures_util::{SinkExt, StreamExt};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

pub const TOKEN: &str = "SENTINEL-DEVICE-TOKEN-7f3a9c";

const OID_ECDSA_SHA256: &[u8] = &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
const OID_P256: &[u8] = &[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const OID_COMMON_NAME: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        length if length < 0x80 => out.push(length as u8),
        length if length < 0x100 => out.extend([0x81, length as u8]),
        length => out.extend([0x82, (length >> 8) as u8, length as u8]),
    }
    out.extend(content);
    out
}

fn name(common_name: &str) -> Vec<u8> {
    let attribute = der(
        0x30,
        &[OID_COMMON_NAME.to_vec(), der(0x0C, common_name.as_bytes())].concat(),
    );
    der(0x30, &der(0x31, &attribute))
}

/// A fresh Ed25519 key (PKCS#8): a signing key of another type than the identities' P-256.
pub fn ed25519_pkcs8() -> Vec<u8> {
    ring::signature::Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .expect("key generation")
        .as_ref()
        .to_vec()
}

/// A P-256 key and a self-signed certificate for it.
pub struct Identity {
    pub pkcs8: Vec<u8>,
    pub certificate: Vec<u8>,
    pub spki: Vec<u8>,
}

impl Identity {
    pub fn new(common_name: &str) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .expect("key generation")
            .as_ref()
            .to_vec();
        let mut identity = Identity {
            pkcs8,
            certificate: Vec::new(),
            spki: Vec::new(),
        };
        identity.certificate = identity.renew(common_name, 1);
        identity.spki = identity.spki_der();
        identity
    }

    fn key_pair(&self) -> EcdsaKeyPair {
        EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            &self.pkcs8,
            &SystemRandom::new(),
        )
        .expect("the key loads")
    }

    fn spki_der(&self) -> Vec<u8> {
        let key = self.key_pair();
        let algorithm = der(0x30, &[OID_EC_PUBLIC_KEY, OID_P256].concat());
        let public = der(0x03, &[&[0u8][..], key.public_key().as_ref()].concat());
        der(0x30, &[algorithm, public].concat())
    }

    /// A new self-signed certificate for the same key (another name and serial number): what a
    /// renewal looks like. The SPKI is unchanged.
    pub fn renew(&self, common_name: &str, serial: u8) -> Vec<u8> {
        let algorithm = der(0x30, OID_ECDSA_SHA256);
        let validity = der(
            0x30,
            &[der(0x17, b"200101000000Z"), der(0x17, b"491231235959Z")].concat(),
        );
        let tbs = der(
            0x30,
            &[
                der(0xA0, &der(0x02, &[2])),
                der(0x02, &[serial]),
                algorithm.clone(),
                name(common_name),
                validity,
                name(common_name),
                self.spki_der(),
            ]
            .concat(),
        );
        let signature = self
            .key_pair()
            .sign(&SystemRandom::new(), &tbs)
            .expect("signing");
        der(
            0x30,
            &[
                tbs,
                algorithm,
                der(0x03, &[&[0u8][..], signature.as_ref()].concat()),
            ]
            .concat(),
        )
    }

    pub fn pin(&self) -> imperium_phone_link::SpkiPin {
        imperium_phone_link::SpkiPin::of_spki(&self.spki)
    }
}

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);

impl ResolvesServerCert for Fixed {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

/// A server configuration that presents `certificate` and signs with the key `signing_key`
/// (PKCS#8). The two need not belong together: that is how a test serves a certificate without
/// its private key.
pub fn server_config(
    certificate: &[u8],
    signing_key: &[u8],
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Arc<ServerConfig> {
    // The test server uses the same provider as the crate under test.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let key = provider
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            signing_key.to_vec(),
        )))
        .expect("the signing key loads");
    let certified = Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(certificate.to_vec())],
        key,
    ));
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .expect("protocol versions")
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Fixed(certified))),
    )
}

/// Counts and keeps every byte read from the device.
struct Recording {
    inner: TcpStream,
    seen: Arc<Mutex<Vec<u8>>>,
}

impl AsyncRead for Recording {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if matches!(poll, Poll::Ready(Ok(()))) {
            self.seen
                .lock()
                .unwrap()
                .extend_from_slice(&buf.filled()[before..]);
        }
        poll
    }
}

impl AsyncWrite for Recording {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// What a server saw from the device.
#[derive(Clone, Default)]
pub struct Seen {
    /// Every byte read from the socket (TLS records, when the server speaks TLS).
    pub raw: Arc<Mutex<Vec<u8>>>,
    /// The `Authorization` header of each WebSocket upgrade request that reached the server
    /// after a completed TLS handshake.
    pub authorizations: Arc<Mutex<Vec<String>>>,
    /// How many TLS handshakes completed on the server's side.
    pub completed_handshakes: Arc<AtomicUsize>,
}

impl Seen {
    pub fn raw_contains(&self, needle: &str) -> bool {
        let raw = self.raw.lock().unwrap();
        raw.windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    pub fn authorizations(&self) -> Vec<String> {
        self.authorizations.lock().unwrap().clone()
    }

    pub fn completed_handshakes(&self) -> usize {
        self.completed_handshakes.load(Ordering::SeqCst)
    }

    /// Nothing that identifies the device and no HTTP request reached the server.
    pub fn assert_no_token_or_request(&self) {
        assert!(!self.raw_contains(TOKEN), "the token was written");
        assert!(!self.raw_contains("GET "), "an HTTP request was written");
        assert!(!self.raw_contains("Authorization"), "a header was written");
        assert!(self.authorizations().is_empty());
    }
}

pub struct Server {
    pub address: SocketAddr,
    pub seen: Seen,
    task: JoinHandle<()>,
}

impl Server {
    pub fn url(&self) -> String {
        format!("wss://127.0.0.1:{}/rpc", self.address.port())
    }

    /// Gives the server's tasks a moment to read what the device had already written.
    pub async fn settle(&self) {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn listen() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    (listener, address)
}

/// A TLS server that completes a WebSocket upgrade and answers `system.handshake`.
pub async fn tls_server(config: Arc<ServerConfig>) -> Server {
    let (listener, address) = listen().await;
    let seen = Seen::default();
    let shared = seen.clone();
    let task = tokio::spawn(async move {
        let acceptor = TlsAcceptor::from(config);
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let seen = shared.clone();
            tokio::spawn(async move {
                let recording = Recording {
                    inner: tcp,
                    seen: Arc::clone(&seen.raw),
                };
                let Ok(tls) = acceptor.accept(recording).await else {
                    return;
                };
                seen.completed_handshakes.fetch_add(1, Ordering::SeqCst);
                let authorizations = Arc::clone(&seen.authorizations);
                // The handshake callback's signature is tungstenite's, so its error type cannot be boxed.
                #[allow(clippy::result_large_err)]
                let callback = move |request: &Request,
                                     response: Response|
                      -> Result<Response, ErrorResponse> {
                    if let Some(value) = request.headers().get("Authorization") {
                        authorizations
                            .lock()
                            .unwrap()
                            .push(value.to_str().unwrap_or_default().to_string());
                    }
                    Ok(response)
                };
                let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(tls, callback).await
                else {
                    return;
                };
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(request) = serde_json::from_str::<serde_json::Value>(text.as_str())
                    else {
                        continue;
                    };
                    let reply = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": request["id"],
                        "result": {
                            "daemon": {"name": "test-server", "version": "0"},
                            "protocol": {"major": 0, "minor": 1},
                            "server": false,
                        },
                    });
                    if socket
                        .send(Message::Text(reply.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });
    Server {
        address,
        seen,
        task,
    }
}

/// What a non-TLS server does with a connection.
#[derive(Clone, Copy)]
pub enum Plain {
    /// Answers whatever it reads with an HTTP response and closes.
    Http,
    /// Writes a banner before reading anything.
    WritesFirst,
}

/// A server that does not speak TLS at all.
pub async fn plain_server(behaviour: Plain) -> Server {
    let (listener, address) = listen().await;
    let seen = Seen::default();
    let shared = seen.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = listener.accept().await else {
                return;
            };
            let seen = shared.clone();
            tokio::spawn(async move {
                if matches!(behaviour, Plain::WritesFirst) {
                    let _ = tcp.write_all(b"SSH-2.0-banner\r\n").await;
                }
                let mut buffer = [0u8; 4096];
                while let Ok(read) = tcp.read(&mut buffer).await {
                    if read == 0 {
                        break;
                    }
                    seen.raw.lock().unwrap().extend_from_slice(&buffer[..read]);
                    if matches!(behaviour, Plain::Http) {
                        let _ = tcp
                            .write_all(
                                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        break;
                    }
                }
            });
        }
    });
    Server {
        address,
        seen,
        task,
    }
}
