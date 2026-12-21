//! Pinned TLS against a test server with its own certificates: what is accepted, and the five
//! ways a connection is closed before the device token or any HTTP request byte is written.

mod support;

use imperium_phone_link::{Connection, LinkError, PinnedTls, SpkiPin, Token};
use imperium_protocol::methods::Peer;
use rustls::version::{TLS12, TLS13};
use support::{Identity, Plain, TOKEN, ed25519_pkcs8, plain_server, server_config, tls_server};

fn client() -> Peer {
    Peer {
        name: "pinning-test".into(),
        version: "0".into(),
    }
}

async fn open(url: &str, pin: SpkiPin) -> Result<Connection, LinkError> {
    let transport = PinnedTls::new(url, pin).expect("transport");
    Connection::open(&transport, &Token::new(TOKEN), client()).await
}

#[tokio::test]
async fn the_pinned_key_is_accepted_and_only_then_is_the_token_sent() {
    let identity = Identity::new("computer");
    let server = tls_server(server_config(
        &identity.certificate,
        &identity.pkcs8,
        &[&TLS13],
    ))
    .await;

    let connection = open(&server.url(), identity.pin())
        .await
        .expect("pinned key");
    assert_eq!(connection.daemon().daemon.name, "test-server");
    assert_eq!(connection.daemon_minor(), 1);
    assert_eq!(
        server.seen.authorizations(),
        vec![format!("Bearer {TOKEN}")]
    );
}

#[tokio::test]
async fn a_renewed_certificate_with_the_same_key_still_matches() {
    let identity = Identity::new("computer");
    let renewed = identity.renew("a different name", 9);
    assert_ne!(renewed, identity.certificate);
    let server = tls_server(server_config(&renewed, &identity.pkcs8, &[&TLS13])).await;

    open(&server.url(), identity.pin())
        .await
        .expect("the SPKI is unchanged");
}

#[tokio::test]
async fn a_certificate_with_another_key_fails() {
    let paired = Identity::new("computer");
    let other = Identity::new("computer");
    let server = tls_server(server_config(&other.certificate, &other.pkcs8, &[&TLS13])).await;

    let error = open(&server.url(), paired.pin())
        .await
        .err()
        .expect("refused");
    assert!(matches!(error, LinkError::PinMismatch), "{error:?}");
    assert!(!error.is_retryable());
    server.settle().await;
    server.seen.assert_no_token_or_request();
}

#[tokio::test]
async fn the_pinned_certificate_served_with_the_wrong_private_key_fails() {
    let paired = Identity::new("computer");
    let thief = Identity::new("thief");
    // The server holds the paired certificate (which is public) and signs with another key.
    let server = tls_server(server_config(&paired.certificate, &thief.pkcs8, &[&TLS13])).await;

    let error = open(&server.url(), paired.pin())
        .await
        .err()
        .expect("refused");
    assert!(matches!(error, LinkError::HandshakeSignature), "{error:?}");
    assert!(!error.is_retryable());
    server.settle().await;
    assert_eq!(server.seen.completed_handshakes(), 0);
    server.seen.assert_no_token_or_request();
}

#[tokio::test]
async fn the_pinned_certificate_served_with_a_key_of_another_type_fails() {
    let paired = Identity::new("computer");
    let thief = ed25519_pkcs8();
    let server = tls_server(server_config(&paired.certificate, &thief, &[&TLS13])).await;

    let error = open(&server.url(), paired.pin())
        .await
        .err()
        .expect("refused");
    assert!(matches!(error, LinkError::HandshakeSignature), "{error:?}");
    assert!(!error.is_retryable());
    server.settle().await;
    assert_eq!(server.seen.completed_handshakes(), 0);
    server.seen.assert_no_token_or_request();
}

#[tokio::test]
async fn tls_1_2_offered_alone_fails() {
    let identity = Identity::new("computer");
    let server = tls_server(server_config(
        &identity.certificate,
        &identity.pkcs8,
        &[&TLS12],
    ))
    .await;

    let error = open(&server.url(), identity.pin())
        .await
        .err()
        .expect("refused");
    // The server's own protocol_version alert, not just any TLS failure.
    assert!(
        matches!(&error, LinkError::Tls(reason) if reason.contains("ProtocolVersion")),
        "{error:?}"
    );
    server.settle().await;
    assert_eq!(server.seen.completed_handshakes(), 0);
    server.seen.assert_no_token_or_request();
}

#[tokio::test]
async fn plain_http_fails() {
    let identity = Identity::new("computer");
    let server = plain_server(Plain::Http).await;

    let error = open(&server.url(), identity.pin())
        .await
        .err()
        .expect("refused");
    assert!(
        matches!(error, LinkError::Tls(_) | LinkError::Io(_)),
        "{error:?}"
    );
    server.settle().await;
    server.seen.assert_no_token_or_request();
}

#[tokio::test]
async fn a_server_that_writes_first_fails() {
    let identity = Identity::new("computer");
    let server = plain_server(Plain::WritesFirst).await;

    let error = open(&server.url(), identity.pin())
        .await
        .err()
        .expect("refused");
    assert!(
        matches!(error, LinkError::Tls(_) | LinkError::Io(_)),
        "{error:?}"
    );
    server.settle().await;
    server.seen.assert_no_token_or_request();
}

#[tokio::test]
async fn a_ws_address_is_refused_before_connecting() {
    let identity = Identity::new("computer");
    let error = PinnedTls::new("ws://127.0.0.1:9", identity.pin())
        .err()
        .expect("refused");
    assert!(matches!(error, LinkError::InvalidUrl(_)), "{error:?}");
}
