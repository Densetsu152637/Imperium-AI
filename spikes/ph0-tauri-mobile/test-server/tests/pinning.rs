//! Host-side check of the pinning verifier against the real test server: the right pin connects
//! over TLS 1.3 and echoes; a wrong pin fails as `PinMismatch`; the same certificate served with
//! another key fails the handshake-signature check.

use std::time::Duration;

use ph0_core::{LinkError, probe};

async fn start() -> (String, u16, u16) {
    let m = ph0_test_server::generate();
    let b = ph0_test_server::bind("127.0.0.1", 0, 0).await.unwrap();
    let good = b.good.local_addr().unwrap().port();
    let bad = b.impostor.local_addr().unwrap().port();
    let pin = m.pin.clone();
    tokio::spawn(async move { ph0_test_server::serve(&m, b).await });
    (pin, good, bad)
}

const T: Duration = Duration::from_secs(10);

#[tokio::test]
async fn right_pin_connects_over_tls13_and_echoes() {
    let (pin, good, _) = start().await;
    let ok = probe("127.0.0.1", good, &pin, T).await.expect("probe");
    assert_eq!(ok.tls_version, "Some(TLSv1_3)");
    assert_eq!(ok.echo, "ph0-echo");
}

#[tokio::test]
async fn wrong_pin_is_pin_mismatch() {
    let (pin, good, _) = start().await;
    let mut wrong = pin.into_bytes();
    wrong[0] = if wrong[0] == b'0' { b'1' } else { b'0' };
    let err = probe("127.0.0.1", good, std::str::from_utf8(&wrong).unwrap(), T)
        .await
        .expect_err("must fail");
    assert!(matches!(err, LinkError::PinMismatch), "{err:?}");
}

#[tokio::test]
async fn certificate_without_its_key_fails_signature_check() {
    let (pin, _, bad) = start().await;
    let err = probe("127.0.0.1", bad, &pin, T).await.expect_err("must fail");
    assert!(matches!(err, LinkError::Tls(_)), "{err:?}");
    let msg = err.to_string();
    assert!(
        msg.contains("ecrypt") || msg.contains("ignature"),
        "expected a signature failure, got {msg}"
    );
}
