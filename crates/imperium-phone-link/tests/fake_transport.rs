//! The connection logic over the in-memory transport: handshake, protocol skew, notifications,
//! credentials and reconnection, then a pair-and-approve flow, with no network.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_phone_link::fake::{pair, serve_daemon};
use imperium_phone_link::{Backoff, Connection, Credential, LinkError, MemoryCredential, Token};
use imperium_protocol::jsonrpc::{ErrorObject, Notification};
use imperium_protocol::methods::Peer;
use imperium_protocol::{PROTOCOL_VERSION, ProtocolVersion};
use serde_json::{Value, json};

fn client() -> Peer {
    Peer {
        name: "phone-test".into(),
        version: "1".into(),
    }
}

fn quick() -> Backoff {
    Backoff {
        initial: Duration::from_millis(100),
        cap: Duration::from_millis(800),
        jitter: 0.0,
        max_attempts: None,
    }
}

#[tokio::test]
async fn the_handshake_names_the_caller_and_exposes_the_daemons_minor() {
    let (transport, listener) = pair();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let mut link_listener = listener;
    let server = tokio::spawn(async move {
        let mut link = link_listener.accept().await.unwrap();
        let frame = link.recv().await.unwrap();
        sink.lock().unwrap().push(frame.clone());
        let request: Value = serde_json::from_str(&frame).unwrap();
        let minor = PROTOCOL_VERSION.minor + 3;
        link.send(
            json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {
                    "daemon": {"name": "d", "version": "9"},
                    "protocol": {"major": PROTOCOL_VERSION.major, "minor": minor},
                    "server": true,
                },
            })
            .to_string(),
        );
        link
    });

    let connection = Connection::open(&transport, &Token::new("t"), client())
        .await
        .unwrap();
    assert_eq!(connection.daemon_minor(), PROTOCOL_VERSION.minor + 3);
    assert!(connection.supports(PROTOCOL_VERSION.minor + 3));
    assert!(!connection.supports(PROTOCOL_VERSION.minor + 4));
    assert!(connection.daemon().server);
    let sent: Value = serde_json::from_str(&seen.lock().unwrap()[0]).unwrap();
    assert_eq!(sent["method"], "system.handshake");
    assert_eq!(sent["params"]["client"]["name"], "phone-test");
    assert_eq!(sent["params"]["client"]["version"], "1");
    let _link = server.await.unwrap();
}

#[tokio::test]
async fn a_major_version_mismatch_is_refused() {
    let (transport, listener) = pair();
    let newer = ProtocolVersion {
        major: PROTOCOL_VERSION.major + 1,
        minor: 0,
    };
    let _daemon = serve_daemon(listener, newer, |_, _| Ok(Value::Null));

    let error = Connection::open(&transport, &Token::new("t"), client())
        .await
        .err()
        .expect("refused");
    assert!(
        matches!(error, LinkError::IncompatibleProtocol { daemon: Some(daemon), .. } if daemon == newer),
        "{error:?}"
    );
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn a_daemon_that_refuses_the_protocol_with_its_error_code_is_refused() {
    let (transport, mut listener) = pair();
    tokio::spawn(async move {
        let mut link = listener.accept().await.unwrap();
        let request: Value = serde_json::from_str(&link.recv().await.unwrap()).unwrap();
        link.send(
            json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": {"code": -32001, "message": "incompatible"},
            })
            .to_string(),
        );
        // Keep the link open until the client has read the refusal.
        while link.recv().await.is_some() {}
    });

    let error = Connection::open(&transport, &Token::new("t"), client())
        .await
        .err()
        .expect("refused");
    assert!(
        matches!(error, LinkError::IncompatibleProtocol { daemon: None, .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn notifications_that_arrive_during_a_call_are_kept_in_order() {
    let (transport, mut listener) = pair();
    tokio::spawn(async move {
        let mut link = listener.accept().await.unwrap();
        loop {
            let Some(frame) = link.recv().await else {
                return;
            };
            let request: Value = serde_json::from_str(&frame).unwrap();
            if request["method"] == "system.handshake" {
                link.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": request["id"],
                        "result": {
                            "daemon": {"name": "d", "version": "9"},
                            "protocol": PROTOCOL_VERSION,
                            "server": false,
                        },
                    })
                    .to_string(),
                );
            } else {
                for n in 1..=2 {
                    let note = Notification::new("session.event", json!({"n": n}));
                    link.send(serde_json::to_string(&note).unwrap());
                }
                link.send(
                    json!({"jsonrpc": "2.0", "id": request["id"], "result": "done"}).to_string(),
                );
            }
        }
    });

    let mut connection = Connection::open(&transport, &Token::new("t"), client())
        .await
        .unwrap();
    let result = connection
        .call_value("session.list", json!({}))
        .await
        .unwrap();
    assert_eq!(result, "done");
    assert_eq!(connection.next_notification().await.unwrap().params["n"], 1);
    assert_eq!(connection.next_notification().await.unwrap().params["n"], 2);
}

#[tokio::test]
async fn an_rpc_error_is_returned_not_retried() {
    let (transport, listener) = pair();
    let _daemon = serve_daemon(listener, PROTOCOL_VERSION, |method, _| {
        Err(ErrorObject::new(-32005, format!("{method} is not allowed")))
    });
    let mut connection = Connection::open(&transport, &Token::new("t"), client())
        .await
        .unwrap();
    let error = connection
        .call_value("session.send", json!({}))
        .await
        .err()
        .expect("refused");
    assert!(
        matches!(&error, LinkError::Rpc(object) if object.code == -32005),
        "{error:?}"
    );
}

#[test]
fn the_backoff_doubles_to_the_cap_and_jitter_only_shortens() {
    let backoff = Backoff {
        initial: Duration::from_millis(100),
        cap: Duration::from_secs(1),
        jitter: 0.5,
        max_attempts: None,
    };
    let waits: Vec<_> = (0..6).map(|retry| backoff.delay(retry, 0.0)).collect();
    assert_eq!(
        waits,
        [100, 200, 400, 800, 1000, 1000].map(Duration::from_millis)
    );
    assert_eq!(backoff.delay(3, 1.0), Duration::from_millis(400));
    assert_eq!(backoff.delay(200, 0.3), backoff.delay(200, 0.3));
    assert!(backoff.delay(200, 1.0) <= backoff.cap);
}

#[test]
fn a_non_finite_jitter_or_random_value_counts_as_none() {
    let backoff = Backoff {
        initial: Duration::from_millis(100),
        cap: Duration::from_secs(1),
        jitter: 0.5,
        max_attempts: None,
    };
    for unit in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(backoff.delay(2, unit), Duration::from_millis(400));
    }
    for jitter in [f64::NAN, f64::INFINITY] {
        let backoff = Backoff {
            jitter,
            ..backoff.clone()
        };
        assert_eq!(backoff.delay(2, 0.7), Duration::from_millis(400));
    }
}

#[test]
fn an_out_of_range_jitter_or_random_value_is_clamped() {
    let backoff = Backoff {
        initial: Duration::from_millis(100),
        cap: Duration::from_secs(1),
        jitter: 0.5,
        max_attempts: None,
    };
    assert_eq!(backoff.delay(2, -3.0), Duration::from_millis(400));
    assert_eq!(backoff.delay(2, 2.0), Duration::from_millis(200));
    let negative = Backoff {
        jitter: -0.5,
        ..backoff.clone()
    };
    assert_eq!(negative.delay(2, 0.7), Duration::from_millis(400));
    let whole = Backoff {
        jitter: 3.0,
        ..backoff.clone()
    };
    assert_eq!(whole.delay(2, 1.0), Duration::ZERO);
}

#[test]
fn the_longest_backoff_stays_a_finite_wait_within_the_cap() {
    let longest = Backoff {
        initial: Duration::MAX,
        cap: Duration::MAX,
        jitter: 0.5,
        max_attempts: None,
    };
    // Shaving next to nothing off `Duration::MAX` overflows the f64 round trip.
    assert_eq!(longest.delay(31, 1e-300), Duration::MAX);
    assert_eq!(longest.delay(0, 0.0), Duration::MAX);
    assert!(longest.delay(5, 0.5) < Duration::MAX);
}

#[tokio::test(start_paused = true)]
async fn reconnection_retries_network_failures_with_backoff_then_connects() {
    let (transport, listener) = pair();
    let _daemon = serve_daemon(listener, PROTOCOL_VERSION, |_, _| Ok(Value::Null));
    let credentials = MemoryCredential::new();
    credentials.store("pc", Token::new("t")).unwrap();
    for _ in 0..3 {
        transport.fail_next(LinkError::Io("unreachable".into()));
    }

    let started = tokio::time::Instant::now();
    let connection = imperium_phone_link::connect_with_retry(
        &transport,
        &credentials,
        "pc",
        &client(),
        &quick(),
        &mut || 0.0,
    )
    .await
    .unwrap();
    assert_eq!(transport.attempts(), 4);
    // 100 + 200 + 400 ms of waiting, with the paused clock advanced by exactly that.
    assert_eq!(started.elapsed(), Duration::from_millis(700));
    assert!(connection.supports(0));
}

#[tokio::test(start_paused = true)]
async fn reconnection_gives_up_after_the_attempt_limit() {
    let (transport, _listener) = pair();
    let credentials = MemoryCredential::new();
    credentials.store("pc", Token::new("t")).unwrap();
    for _ in 0..5 {
        transport.fail_next(LinkError::Timeout);
    }
    let backoff = Backoff {
        max_attempts: Some(3),
        ..quick()
    };

    let error = imperium_phone_link::connect_with_retry(
        &transport,
        &credentials,
        "pc",
        &client(),
        &backoff,
        &mut || 0.0,
    )
    .await
    .err()
    .expect("gave up");
    assert!(matches!(error, LinkError::Timeout), "{error:?}");
    assert_eq!(transport.attempts(), 3);
}

#[tokio::test(start_paused = true)]
async fn reconnection_never_retries_a_refusal_or_a_missing_credential() {
    let (transport, _listener) = pair();
    let credentials = MemoryCredential::new();

    let error = imperium_phone_link::connect_with_retry(
        &transport,
        &credentials,
        "pc",
        &client(),
        &quick(),
        &mut || 0.0,
    )
    .await
    .err()
    .expect("not paired");
    assert!(matches!(error, LinkError::NotPaired), "{error:?}");
    assert_eq!(transport.attempts(), 0);

    credentials.store("pc", Token::new("old")).unwrap();
    transport.require_token(Token::new("new"));
    let error = imperium_phone_link::connect_with_retry(
        &transport,
        &credentials,
        "pc",
        &client(),
        &quick(),
        &mut || 0.0,
    )
    .await
    .err()
    .expect("refused");
    assert!(matches!(error, LinkError::Unauthorized), "{error:?}");
    assert_eq!(transport.attempts(), 1);

    for fatal in [LinkError::PinMismatch, LinkError::HandshakeSignature] {
        transport.fail_next(fatal);
        let error = imperium_phone_link::connect_with_retry(
            &transport,
            &credentials,
            "pc",
            &client(),
            &quick(),
            &mut || 0.0,
        )
        .await
        .err()
        .expect("refused");
        assert!(!error.is_retryable(), "{error:?}");
    }
    assert_eq!(transport.attempts(), 3);
}

#[test]
fn the_credential_store_keeps_one_token_per_computer_and_never_prints_it() {
    let credentials = MemoryCredential::new();
    credentials.store("a", Token::new("secret-a")).unwrap();
    credentials.store("b", Token::new("secret-b")).unwrap();
    assert_eq!(credentials.load("a").unwrap().unwrap().expose(), "secret-a");
    credentials.delete("a").unwrap();
    assert!(credentials.load("a").unwrap().is_none());
    assert!(credentials.load("b").unwrap().is_some());
    let shown = format!("{:?}", credentials.load("b").unwrap());
    assert!(!shown.contains("secret-b"), "{shown}");
}

/// Pair-and-approve over the fake: the token a pairing produced is stored, the app connects
/// with it, lists the queued approval and answers it, and the fake daemon sees the answer.
#[tokio::test]
async fn pair_and_approve_flow() {
    let (transport, listener) = pair();
    let answers = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&answers);
    let _daemon = serve_daemon(
        listener,
        PROTOCOL_VERSION,
        move |method, params| match method {
            "approvals.list" => Ok(json!([{"id": "ap-1", "summary": "run the tests"}])),
            "approvals.respond" => {
                log.lock().unwrap().push(params);
                Ok(json!({}))
            }
            other => Err(ErrorObject::new(-32601, format!("no method {other}"))),
        },
    );

    // The pairing step ends with the device token in the store.
    let credentials = MemoryCredential::new();
    credentials.store("pc", Token::new("device-token")).unwrap();
    transport.require_token(Token::new("device-token"));

    let mut connection = imperium_phone_link::connect_with_retry(
        &transport,
        &credentials,
        "pc",
        &client(),
        &Backoff::default(),
        &mut imperium_phone_link::random_unit,
    )
    .await
    .unwrap();
    let pending = connection
        .call_value("approvals.list", json!({}))
        .await
        .unwrap();
    assert_eq!(pending[0]["id"], "ap-1");
    connection
        .call_value("approvals.respond", json!({"id": "ap-1", "approved": true}))
        .await
        .unwrap();
    assert_eq!(
        answers.lock().unwrap().as_slice(),
        [json!({"id": "ap-1", "approved": true})]
    );
}
