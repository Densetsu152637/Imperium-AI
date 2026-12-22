//! The device token never leaves the command layer. A session is scripted with a token that is
//! easy to find, against a computer that repeats it wherever it can; every result, event and
//! error the page would get is written out as the page gets it and searched.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_phone_link::fake::FakeListener;
use imperium_phone_link::{LinkError, Token};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::{ErrorObject, Notification, Request, Response};
use serde::Serialize;
use serde_json::{Value, json};

use super::tests::{Fixture, HOST, NOW, entry, fixture};
use super::*;

const SENTINEL: &str = "SENTINEL-device-token-4f1c";

/// Everything that left the bridge, as JSON text and as debug text.
#[derive(Default)]
struct Seen(Vec<String>);

impl Seen {
    fn add<T: Serialize + std::fmt::Debug>(&mut self, value: &T) {
        self.0.push(serde_json::to_string(value).unwrap());
        self.0.push(format!("{value:?}"));
    }

    fn add_result<T, E>(&mut self, result: &Result<T, E>)
    where
        T: Serialize + std::fmt::Debug,
        E: Serialize + std::fmt::Debug,
    {
        match result {
            Ok(value) => self.add(value),
            Err(error) => self.add(error),
        }
    }
}

/// A computer that puts the token it was given into every answer, error and notification.
async fn repeat_the_token(mut listener: FakeListener) {
    while let Some(mut link) = listener.accept().await {
        tokio::spawn(async move {
            let token = link.token().expose().to_string();
            while let Some(frame) = link.recv().await {
                let request: Request = serde_json::from_str(&frame).unwrap();
                let response = match request.method.as_str() {
                    "system.handshake" => Response::success(
                        request.id,
                        json!({
                            "daemon": {"name": token, "version": token},
                            "protocol": PROTOCOL_VERSION,
                            "server": false,
                        }),
                    ),
                    "fails" => {
                        let mut error = ErrorObject::new(-32000, format!("no: {token}"));
                        error.data = Some(json!({"token": token}));
                        Response::failure(Some(request.id), error)
                    }
                    "breaks" => {
                        link.send(format!("not JSON {token}"));
                        continue;
                    }
                    _ => {
                        let mut params = serde_json::Map::new();
                        params.insert(token.clone(), json!([token]));
                        let note = Notification::new(format!("x.{token}"), Value::Object(params));
                        link.send(serde_json::to_string(&note).unwrap());
                        Response::success(request.id, json!({"echo": [token]}))
                    }
                };
                link.send(serde_json::to_string(&response).unwrap());
            }
        });
    }
}

async fn restart(f: &Fixture, id: &str) {
    f.bridge.shared.registry().links.remove(id);
    f.bridge.reconnect(id).unwrap();
}

#[tokio::test(start_paused = true)]
async fn no_result_event_or_error_holds_the_token() {
    let f = fixture();
    let mut seen = Seen::default();
    let (transport, listener) = f.dialer.computer(HOST);
    tokio::spawn(repeat_the_token(listener));

    // A refused pairing, then one that works.
    f.dialer
        .answer_pairing(Err(LinkError::PairingRefused("the code is wrong".into())));
    seen.add_result(&f.bridge.pair(entry(HOST, "aa"), "Phone", NOW).await);
    f.dialer.answer_pairing(Ok(SENTINEL));
    let paired = f.bridge.pair(entry(HOST, "aa"), "Phone", NOW).await;
    seen.add_result(&paired);
    let id = paired.unwrap().id;
    f.wait_for(&id, LinkStatus::Connected).await;
    assert_eq!(
        f.credentials.load(&id).unwrap().unwrap().expose(),
        SENTINEL,
        "the sentinel is the stored token"
    );

    // Pairing again is refused, by a computer that repeats the token, whole or cut off.
    let start = &SENTINEL[..SENTINEL.len() - 1];
    for text in [SENTINEL, start] {
        f.dialer
            .answer_pairing(Err(LinkError::PairingRefused(format!("no {text}"))));
        let refused = f.bridge.pair(entry(HOST, "aa"), "Phone", NOW).await;
        let message = &refused.as_ref().unwrap_err().message;
        assert!(!message.contains(start), "{message}");
        seen.add_result(&refused);
    }
    assert_eq!(f.status(&id), LinkStatus::Connected, "the pairing stands");

    // Calls that work, fail, and break the connection.
    for method in ["session.list", "fails", "breaks"] {
        seen.add_result(&f.bridge.call(&id, method.into(), json!({})).await);
        seen.add(&f.bridge.computers());
    }
    f.wait_for(&id, LinkStatus::Connected).await;

    // Attempts that fail with text from outside, then a changed key and a revocation.
    for error in [
        LinkError::Io(format!("reset by {SENTINEL}")),
        LinkError::Protocol(format!("bad answer {SENTINEL}")),
        LinkError::PinMismatch,
    ] {
        transport.fail_next(error);
        restart(&f, &id).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        seen.add(&f.bridge.computers());
        seen.add_result(&f.bridge.call(&id, "session.list".into(), json!({})).await);
    }
    assert_eq!(f.status(&id), LinkStatus::CertificateChanged);
    transport.require_token(Token::new("another"));
    restart(&f, &id).await;
    f.wait_for(&id, LinkStatus::Unpaired).await;
    seen.add(&f.bridge.computers());
    seen.add_result(&f.bridge.call(&id, "session.list".into(), json!({})).await);
    seen.add_result(&f.bridge.unpair(&id));

    let events = std::mem::take(&mut *f.events.lock().unwrap());
    let kinds = |wanted: fn(&BridgeEvent) -> bool| events.iter().filter(|e| wanted(e)).count();
    assert!(kinds(|e| matches!(e, BridgeEvent::Notification { .. })) > 0);
    assert!(kinds(|e| matches!(e, BridgeEvent::Status { .. })) > 0);
    events.iter().for_each(|event| seen.add(event));

    let removed = seen.0.iter().filter(|text| text.contains("<removed>"));
    assert!(removed.count() > 0, "the computer did repeat the token");
    for text in &seen.0 {
        assert!(!text.contains(SENTINEL), "{text}");
    }
}
