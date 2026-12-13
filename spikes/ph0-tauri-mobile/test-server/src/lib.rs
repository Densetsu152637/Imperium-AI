//! Self-signed TLS 1.3-only WSS echo server for the PH/0 pinning probe.
//!
//! Two listeners share one certificate: `good` signs with the certificate's key; `impostor`
//! presents the same certificate but signs with a different key, so a client that pins the SPKI
//! but skipped the handshake-signature check would wrongly accept it.

use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use rcgen::{KeyPair, PublicKeyData};
use rustls::ServerConfig;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

pub struct Material {
    pub cert_der: CertificateDer<'static>,
    pub cert_pem: String,
    pub key: KeyPair,
    pub impostor_key: KeyPair,
    /// SHA-256 of the SPKI, as hex (the pin).
    pub pin: String,
}

/// Generate the server certificate (SAN `localhost`, `127.0.0.1`) and an unrelated impostor key.
pub fn generate() -> Material {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()])
        .expect("generate certificate");
    let cert_der = ck.cert.der().clone();
    let pin_bytes = ph0_core::spki_sha256(&cert_der).expect("parse own cert");
    // Cross-check the verifier's SPKI extraction against the key generator's own SPKI encoding.
    let direct = ph0_core::sha256(&ck.signing_key.subject_public_key_info());
    assert_eq!(pin_bytes, direct, "SPKI extraction disagrees with the key's SPKI");
    Material {
        cert_pem: ck.cert.pem(),
        cert_der,
        key: ck.signing_key,
        impostor_key: KeyPair::generate().expect("impostor key"),
        pin: ph0_core::to_hex(&pin_bytes),
    }
}

#[derive(Debug)]
struct Fixed(Arc<CertifiedKey>);
impl ResolvesServerCert for Fixed {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

fn config(cert: &CertificateDer<'static>, key: &KeyPair) -> Arc<ServerConfig> {
    let provider = ph0_core::provider();
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let signer = provider
        .key_provider
        .load_private_key(key_der)
        .expect("load key");
    // CertifiedKey::new does not check that the key matches the certificate, which is what the
    // impostor listener needs.
    let ck = Arc::new(CertifiedKey::new(vec![cert.clone()], signer));
    let cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("tls13")
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Fixed(ck)));
    Arc::new(cfg)
}

pub struct Bound {
    pub good: TcpListener,
    pub impostor: TcpListener,
}

pub async fn bind(addr: &str, good_port: u16, impostor_port: u16) -> std::io::Result<Bound> {
    Ok(Bound {
        good: TcpListener::bind((addr, good_port)).await?,
        impostor: TcpListener::bind((addr, impostor_port)).await?,
    })
}

/// Serve both listeners forever.
pub async fn serve(m: &Material, b: Bound) {
    let good = TlsAcceptor::from(config(&m.cert_der, &m.key));
    let bad = TlsAcceptor::from(config(&m.cert_der, &m.impostor_key));
    tokio::join!(accept_loop(b.good, good), accept_loop(b.impostor, bad));
}

async fn accept_loop(l: TcpListener, acc: TlsAcceptor) {
    loop {
        let Ok((tcp, peer)) = l.accept().await else {
            continue;
        };
        let acc = acc.clone();
        tokio::spawn(async move {
            let tls = match acc.accept(tcp).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("ph0-server: tls from {peer} failed: {e}");
                    return;
                }
            };
            let Ok(mut ws) = tokio_tungstenite::accept_async(tls).await else {
                eprintln!("ph0-server: ws upgrade from {peer} failed");
                return;
            };
            eprintln!("ph0-server: ws session from {peer}");
            while let Some(Ok(msg)) = ws.next().await {
                if msg.is_text() || msg.is_binary() {
                    if ws.send(msg).await.is_err() {
                        break;
                    }
                } else if msg.is_close() {
                    break;
                }
            }
        });
    }
}
