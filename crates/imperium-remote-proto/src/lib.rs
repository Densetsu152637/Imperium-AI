//! The remote relay's wire protocol and the end-to-end Noise channel.
//!
//! A phone reaches its computer's daemon through a blind frame relay. The relay matches a phone
//! link to a daemon link and copies opaque frames; phone and daemon run a Noise session inside
//! those frames, so the relay can neither read nor forge content. This crate holds everything
//! both ends and the relay agree on, with no app dependency:
//!
//! - [`frame`]: the relay envelope (`open`, `data`, `close`, `credit`, `ping`, `push`) and its
//!   typed bodies;
//! - [`control`]: the messages exchanged before framing starts (challenge, daemon registration,
//!   phone connect, accept, refuse) and the daemon's signed revocation;
//! - [`ticket`]: pairing and bound tickets, signed by the daemon's relay key;
//! - [`sign`]: domain-separated Ed25519 signatures, one type per message kind;
//! - [`keys`]: relay keys, Noise static keys, the relay address, and the pairing secret with its
//!   HKDF outputs (the Noise PSK and the relay proof);
//! - [`noise`]: the `Noise_IKpsk1_25519_ChaChaPoly_BLAKE2s` (pairing) and
//!   `Noise_IK_25519_ChaChaPoly_BLAKE2s` (bound) handshakes, the prologue that binds a session
//!   to one daemon (through the relay) or to the direct path (LAN or overlay, with no relay
//!   address), a kind and a protocol version, and the transport channel with chunking, a bounded
//!   reassembly buffer and key confirmation.
//!
//! Every decoder bounds every length field before it allocates, rejects trailing bytes, and
//! returns an error rather than panicking on any input. Secret material (private keys, the
//! pairing secret, the PSK and the proof) is zeroized on drop and never printed by `Debug`.
//! The wire format, limits and test vectors are described in the crate README.

#![warn(unreachable_pub)]

mod codec;
pub mod control;
mod error;
pub mod frame;
pub mod keys;
pub mod limits;
pub mod noise;
pub mod sign;
pub mod ticket;

pub use error::DecodeError;

/// The protocol version, carried in the Noise prologue. Version 1 is the first.
pub const PROTOCOL_VERSION: u16 = 1;

/// Fills a fresh array from the operating system's random source.
///
/// # Panics
///
/// Panics if the operating system has no usable random source: no key, nonce or challenge can
/// be made safely without one.
#[must_use]
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).expect("the operating system's random source failed");
    out
}
