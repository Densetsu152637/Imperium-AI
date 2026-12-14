//! The Noise handshakes and the transport channel.

use imperium_remote_proto::frame::PeerKind;
use imperium_remote_proto::keys::{Addr, NoiseKeypair, PairingSecret, Psk, RelaySigningKey};
use imperium_remote_proto::limits::{MAX_CHUNK_PAYLOAD, MAX_REASSEMBLED};
use imperium_remote_proto::noise::{Channel, Initiator, Mode, NoiseError, Responder};
use proptest::prelude::*;

struct Setup {
    daemon: NoiseKeypair,
    phone: NoiseKeypair,
    addr: Addr,
    psk: Psk,
}

fn setup() -> Setup {
    let addr = Addr::of_daemon(&RelaySigningKey::generate().public());
    let (psk, _) = PairingSecret::generate().derive(&addr);
    Setup {
        daemon: NoiseKeypair::generate(),
        phone: NoiseKeypair::generate(),
        addr,
        psk,
    }
}

fn handshake(s: &Setup, mode: Mode<'_>) -> (Channel, Channel) {
    let (init, m1) = Initiator::start(mode, &s.phone, &s.daemon.public(), &s.addr).unwrap();
    let responder = Responder::read(mode, &s.daemon, &s.addr, &m1).unwrap();
    assert!(responder.remote_static().ct_eq(&s.phone.public()));
    let (daemon_side, m2) = responder.accept().unwrap();
    let phone_side = init.finish(&m2).unwrap();
    assert_eq!(phone_side.handshake_hash(), daemon_side.handshake_hash());
    assert_eq!(phone_side.remote_static(), s.daemon.public());
    (phone_side, daemon_side)
}

fn send(from: &mut Channel, to: &mut Channel, message: &[u8]) -> Vec<u8> {
    let chunks = from.seal(message).unwrap();
    let mut result = None;
    for (i, chunk) in chunks.iter().enumerate() {
        let opened = to.open(chunk).unwrap();
        assert_eq!(opened.is_some(), i == chunks.len() - 1);
        result = opened;
    }
    result.unwrap()
}

#[test]
fn pairing_handshake_round_trip() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Pairing(&s.psk));
    assert_eq!(
        send(&mut phone, &mut daemon, b"{\"jsonrpc\":\"2.0\"}"),
        b"{\"jsonrpc\":\"2.0\"}"
    );
    assert_eq!(send(&mut daemon, &mut phone, b"reply"), b"reply");
    assert_eq!(send(&mut phone, &mut daemon, b""), b"");
}

#[test]
fn bound_handshake_round_trip() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    assert_eq!(send(&mut phone, &mut daemon, b"hello"), b"hello");
    assert_eq!(send(&mut daemon, &mut phone, b"world"), b"world");
}

#[test]
fn keys_survive_storage() {
    let s = setup();
    let restored = NoiseKeypair::from_private(&s.daemon.private_bytes());
    assert_eq!(restored.public(), s.daemon.public());
    let relay = RelaySigningKey::generate();
    assert_eq!(
        RelaySigningKey::from_seed(&relay.to_seed()).public(),
        relay.public()
    );
}

#[test]
fn large_messages_are_chunked_and_reassembled() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let big: Vec<u8> = (0..(3 * MAX_CHUNK_PAYLOAD + 17))
        .map(|i| (i % 251) as u8)
        .collect();
    let chunks = phone.seal(&big).unwrap();
    assert_eq!(chunks.len(), 4);
    let opened: Vec<_> = chunks.iter().map(|c| daemon.open(c).unwrap()).collect();
    assert!(opened[..3].iter().all(Option::is_none));
    assert_eq!(opened[3].as_deref(), Some(big.as_slice()));
    let max = vec![1u8; MAX_REASSEMBLED];
    assert_eq!(send(&mut daemon, &mut phone, &max).len(), MAX_REASSEMBLED);
    assert_eq!(
        phone.seal(&vec![0u8; MAX_REASSEMBLED + 1]),
        Err(NoiseError::TooLarge)
    );
}

#[test]
fn wrong_psk_is_refused_before_any_answer() {
    let s = setup();
    let (other_psk, _) = PairingSecret::generate().derive(&s.addr);
    let (_, m1) = Initiator::start(
        Mode::Pairing(&other_psk),
        &s.phone,
        &s.daemon.public(),
        &s.addr,
    )
    .unwrap();
    assert_eq!(
        Responder::read(Mode::Pairing(&s.psk), &s.daemon, &s.addr, &m1).unwrap_err(),
        NoiseError::Handshake
    );
}

#[test]
fn a_bound_handshake_cannot_pass_as_pairing() {
    let s = setup();
    let (_, m1) = Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), &s.addr).unwrap();
    assert!(Responder::read(Mode::Pairing(&s.psk), &s.daemon, &s.addr, &m1).is_err());
    let (_, m1) =
        Initiator::start(Mode::Pairing(&s.psk), &s.phone, &s.daemon.public(), &s.addr).unwrap();
    assert!(Responder::read(Mode::Bound, &s.daemon, &s.addr, &m1).is_err());
}

#[test]
fn wrong_daemon_key_is_refused() {
    let s = setup();
    let impostor = NoiseKeypair::generate();
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (_, m1) = Initiator::start(mode, &s.phone, &impostor.public(), &s.addr).unwrap();
        assert_eq!(
            Responder::read(mode, &s.daemon, &s.addr, &m1).unwrap_err(),
            NoiseError::Handshake
        );
    }
    // A responder that is not the daemon the phone expects cannot answer message 1 either: the
    // phone sent message 1 to the daemon's key, so an impostor cannot read it.
    let (_, m1) = Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), &s.addr).unwrap();
    assert!(Responder::read(Mode::Bound, &impostor, &s.addr, &m1).is_err());
}

#[test]
fn mismatched_prologue_fails_the_handshake() {
    let s = setup();
    let other_addr = Addr::of_daemon(&RelaySigningKey::generate().public());
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (_, m1) = Initiator::start(mode, &s.phone, &s.daemon.public(), &other_addr).unwrap();
        assert_eq!(
            Responder::read(mode, &s.daemon, &s.addr, &m1).unwrap_err(),
            NoiseError::Handshake
        );
    }
    // Version and kind are in the prologue too.
    let pairing = imperium_remote_proto::noise::prologue(&s.addr, PeerKind::Pairing);
    let bound = imperium_remote_proto::noise::prologue(&s.addr, PeerKind::Bound);
    assert_ne!(pairing, bound);
    assert_eq!(
        &pairing[18..20],
        &imperium_remote_proto::PROTOCOL_VERSION.to_be_bytes()
    );
}

#[test]
fn tampered_handshake_messages_are_refused() {
    let s = setup();
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (init, m1) = Initiator::start(mode, &s.phone, &s.daemon.public(), &s.addr).unwrap();
        for i in 0..m1.len() {
            let mut bad = m1.clone();
            bad[i] ^= 0x01;
            assert!(
                Responder::read(mode, &s.daemon, &s.addr, &bad).is_err(),
                "byte {i} of message 1"
            );
        }
        let (_, m2) = Responder::read(mode, &s.daemon, &s.addr, &m1)
            .unwrap()
            .accept()
            .unwrap();
        let mut bad = m2.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x80;
        assert_eq!(init.finish(&bad).unwrap_err(), NoiseError::Handshake);
    }
}

#[test]
fn replayed_message_one_gives_a_session_the_phone_cannot_finish() {
    // A relay replaying an old message 1 gets a fresh message 2 from the daemon, but the old
    // initiator state is gone, so no session forms; a new initiator never accepts it.
    let s = setup();
    let (_, m1) = Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), &s.addr).unwrap();
    let (_, m2_replayed) = Responder::read(Mode::Bound, &s.daemon, &s.addr, &m1)
        .unwrap()
        .accept()
        .unwrap();
    let (fresh, _) = Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), &s.addr).unwrap();
    assert_eq!(
        fresh.finish(&m2_replayed).unwrap_err(),
        NoiseError::Handshake
    );
}

#[test]
fn flipped_transport_message_closes_the_channel() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let mut msg = phone.seal(b"approve").unwrap().remove(0);
    msg[5] ^= 0x04;
    assert_eq!(daemon.open(&msg), Err(NoiseError::Integrity));
    assert!(daemon.is_poisoned());
    let next = phone.seal(b"next").unwrap().remove(0);
    assert_eq!(daemon.open(&next), Err(NoiseError::Poisoned));
}

#[test]
fn replayed_transport_message_closes_the_channel() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let msg = phone.seal(b"approve").unwrap().remove(0);
    assert_eq!(daemon.open(&msg).unwrap().unwrap(), b"approve");
    assert_eq!(daemon.open(&msg), Err(NoiseError::Integrity));
    assert!(daemon.is_poisoned());
}

#[test]
fn reordered_or_dropped_transport_messages_close_the_channel() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let first = phone.seal(b"one").unwrap().remove(0);
    let second = phone.seal(b"two").unwrap().remove(0);
    assert_eq!(daemon.open(&second), Err(NoiseError::Integrity));
    assert_eq!(daemon.open(&first), Err(NoiseError::Poisoned));

    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let _dropped = phone.seal(b"one").unwrap();
    let second = phone.seal(b"two").unwrap().remove(0);
    assert_eq!(daemon.open(&second), Err(NoiseError::Integrity));
}

#[test]
fn a_message_from_another_session_is_refused() {
    let s = setup();
    let (mut phone_a, _) = handshake(&s, Mode::Bound);
    let (_, mut daemon_b) = handshake(&s, Mode::Bound);
    let msg = phone_a.seal(b"cross").unwrap().remove(0);
    assert_eq!(daemon_b.open(&msg), Err(NoiseError::Integrity));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn responder_never_panics_on_random_message_one(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let s = setup();
        prop_assert!(Responder::read(Mode::Bound, &s.daemon, &s.addr, &bytes).is_err());
        prop_assert!(Responder::read(Mode::Pairing(&s.psk), &s.daemon, &s.addr, &bytes).is_err());
    }

    #[test]
    fn channel_never_panics_on_random_transport_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let s = setup();
        let (_, mut daemon) = handshake(&s, Mode::Bound);
        prop_assert!(daemon.open(&bytes).is_err());
    }
}
