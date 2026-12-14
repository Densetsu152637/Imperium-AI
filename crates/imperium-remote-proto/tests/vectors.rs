//! Published test vectors (`tests/vectors/v1.txt`): the relay address, both HKDF outputs, the
//! prologues, one signature of every type, and both ticket encodings, all from fixed inputs.
//! Another implementation of the protocol must reproduce every line.
//!
//! Regenerate after a deliberate protocol change with
//! `IMPERIUM_WRITE_VECTORS=1 cargo test -p imperium-remote-proto --test vectors`, and bump
//! `PROTOCOL_VERSION` with it.

use imperium_remote_proto::frame::PeerKind;
use imperium_remote_proto::keys::{Addr, PairingSecret, RelaySigningKey};
use imperium_remote_proto::noise::prologue;
use imperium_remote_proto::sign::{self, SignatureType};
use imperium_remote_proto::ticket::Ticket;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn vectors() -> String {
    let daemon = RelaySigningKey::from_seed(&[0x11; 32]);
    let phone = RelaySigningKey::from_seed(&[0x22; 32]);
    let addr = Addr::of_daemon(&daemon.public());
    let secret = PairingSecret::from_bytes(&[0x33; 32]);
    let (psk, proof) = secret.derive(&addr);
    let fields = b"imperium test vector fields";

    let mut lines = vec![
        ("daemon_relay_seed", hex(&[0x11; 32])),
        ("daemon_relay_public", hex(&daemon.public().to_bytes())),
        ("phone_relay_seed", hex(&[0x22; 32])),
        ("phone_relay_public", hex(&phone.public().to_bytes())),
        ("addr", hex(&addr.0)),
        ("pairing_secret", hex(&[0x33; 32])),
        ("psk", hex(psk.to_bytes().as_slice())),
        ("pairing_proof", hex(proof.to_bytes().as_slice())),
        ("pairing_proof_sha256", hex(&proof.hash())),
        ("prologue_pairing", hex(&prologue(&addr, PeerKind::Pairing))),
        ("prologue_bound", hex(&prologue(&addr, PeerKind::Bound))),
        ("signed_fields", hex(fields)),
    ];
    for ty in SignatureType::ALL {
        lines.push((ty.label(), hex(&sign::sign(&daemon, ty, fields))));
    }
    let pairing = Ticket::pairing(&daemon, &proof, 1_800_000_300, [0x44; 16]);
    let bound = Ticket::bound(&daemon, phone.public(), 1_802_592_000, [0x55; 16]);
    lines.push(("ticket_pairing", hex(&pairing.encode())));
    lines.push(("ticket_bound", hex(&bound.encode())));

    let mut out = String::new();
    for (name, value) in lines {
        let name = match name {
            "register" | "connect" | "ticket-pairing" | "ticket-bound" | "revoke" | "push" => {
                format!("signature_{name}")
            }
            other => other.to_owned(),
        };
        out.push_str(&format!("{name} = {value}\n"));
    }
    out
}

#[test]
fn published_vectors_match() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/v1.txt");
    let computed = vectors();
    if std::env::var_os("IMPERIUM_WRITE_VECTORS").is_some() {
        std::fs::write(path, &computed).unwrap();
    }
    let published = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    assert_eq!(computed, published);
}
