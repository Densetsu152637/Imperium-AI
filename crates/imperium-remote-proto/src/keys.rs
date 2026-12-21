//! Keys and identifiers: relay keys, Noise static keys, the relay address and the pairing secret.
//!
//! Relay keys (Ed25519) and Noise keys (X25519) are separate types, so a relay identity is never
//! an end-to-end identity. Private keys and pairing material are zeroized on drop, and their
//! `Debug` output is redacted. Public keys print only a short fingerprint.

use std::fmt;

use blake2::{Blake2s256, Digest as _};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
use zeroize::{Zeroize as _, Zeroizing};

use crate::{DecodeError, random_bytes};

/// Length of an X25519 or Ed25519 public key, a private key seed, the pairing secret and its
/// derived outputs.
pub const KEY_LEN: usize = 32;

/// Length of the relay address.
pub const ADDR_LEN: usize = 16;

/// Length of an Ed25519 signature.
pub const SIGNATURE_LEN: usize = 64;

fn fingerprint(f: &mut fmt::Formatter<'_>, name: &str, bytes: &[u8]) -> fmt::Result {
    write!(f, "{name}(")?;
    for b in bytes.iter().take(6) {
        write!(f, "{b:02x}")?;
    }
    write!(f, "..)")
}

/// A daemon's or phone's Ed25519 relay key. It signs registrations, connects, tickets,
/// revocations and push requests; it never authenticates the end-to-end channel.
pub struct RelaySigningKey(SigningKey);

impl RelaySigningKey {
    /// A fresh key from the operating system's random source.
    #[must_use]
    pub fn generate() -> Self {
        let seed = Zeroizing::new(random_bytes::<KEY_LEN>());
        Self(SigningKey::from_bytes(&seed))
    }

    /// The key from its stored 32-byte seed.
    #[must_use]
    pub fn from_seed(seed: &[u8; KEY_LEN]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    /// The 32-byte seed, for storage in the platform's secret store.
    #[must_use]
    pub fn to_seed(&self) -> Zeroizing<[u8; KEY_LEN]> {
        Zeroizing::new(self.0.to_bytes())
    }

    /// The public half.
    #[must_use]
    pub fn public(&self) -> RelayPublicKey {
        RelayPublicKey(self.0.verifying_key())
    }

    pub(crate) fn sign_raw(&self, message: &[u8]) -> [u8; SIGNATURE_LEN] {
        self.0.sign(message).to_bytes()
    }
}

impl fmt::Debug for RelaySigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RelaySigningKey(<redacted>)")
    }
}

/// The public half of a relay key. Only keys that decode to a valid curve point are accepted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RelayPublicKey(VerifyingKey);

impl RelayPublicKey {
    /// Parses a public key, refusing bytes that are not a valid Ed25519 point or that are a
    /// small-order (weak) point.
    pub fn from_bytes(bytes: &[u8; KEY_LEN]) -> Result<Self, DecodeError> {
        let key = VerifyingKey::from_bytes(bytes)
            .map_err(|_| DecodeError::Invalid("relay public key"))?;
        if key.is_weak() {
            return Err(DecodeError::Invalid("relay public key"));
        }
        Ok(Self(key))
    }

    /// The 32 encoded bytes.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; KEY_LEN] {
        self.0.to_bytes()
    }

    /// Verifies a raw signature with the strict rules (no malleable or small-order forms).
    pub(crate) fn verify_raw(&self, message: &[u8], signature: &[u8; SIGNATURE_LEN]) -> bool {
        let signature = Signature::from_bytes(signature);
        self.0.verify_strict(message, &signature).is_ok()
    }
}

impl fmt::Debug for RelayPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fingerprint(f, "RelayPublicKey", self.0.as_bytes())
    }
}

/// A daemon's relay address: BLAKE2s-256 of its relay public key, truncated to 16 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Addr(pub [u8; ADDR_LEN]);

impl Addr {
    /// The address of the daemon holding `key`.
    #[must_use]
    pub fn of_daemon(key: &RelayPublicKey) -> Self {
        let digest = Blake2s256::digest(key.to_bytes());
        let mut out = [0u8; ADDR_LEN];
        out.copy_from_slice(&digest[..ADDR_LEN]);
        Self(out)
    }
}

impl fmt::Debug for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fingerprint(f, "Addr", &self.0)
    }
}

/// An X25519 Noise static public key.
#[derive(Clone, Copy)]
pub struct NoisePublicKey(pub [u8; KEY_LEN]);

impl NoisePublicKey {
    /// Constant-time comparison, for matching a peer's static key against stored device keys.
    #[must_use]
    pub fn ct_eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0).into()
    }
}

impl PartialEq for NoisePublicKey {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other)
    }
}

impl Eq for NoisePublicKey {}

impl fmt::Debug for NoisePublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fingerprint(f, "NoisePublicKey", &self.0)
    }
}

/// A daemon's or phone's X25519 Noise static key pair: the end-to-end identity.
pub struct NoiseKeypair {
    private: Zeroizing<[u8; KEY_LEN]>,
    public: NoisePublicKey,
}

impl NoiseKeypair {
    /// A fresh key pair from the operating system's random source.
    ///
    /// # Panics
    ///
    /// Panics if the Noise library cannot generate a key (no random source).
    #[must_use]
    pub fn generate() -> Self {
        let builder = snow::Builder::new(
            crate::noise::PAIRING_PATTERN
                .parse()
                .expect("pattern parses"),
        );
        let mut pair = builder.generate_keypair().expect("X25519 key generation");
        let mut private = Zeroizing::new([0u8; KEY_LEN]);
        private.copy_from_slice(&pair.private);
        pair.private.zeroize();
        let mut public = [0u8; KEY_LEN];
        public.copy_from_slice(&pair.public);
        Self {
            private,
            public: NoisePublicKey(public),
        }
    }

    /// The key pair from a stored private key.
    #[must_use]
    pub fn from_private(private: &[u8; KEY_LEN]) -> Self {
        let public = x25519_public(private);
        Self {
            private: Zeroizing::new(*private),
            public: NoisePublicKey(public),
        }
    }

    /// The private key, for storage in the platform's secret store.
    #[must_use]
    pub fn private_bytes(&self) -> Zeroizing<[u8; KEY_LEN]> {
        self.private.clone()
    }

    /// The public half.
    #[must_use]
    pub fn public(&self) -> NoisePublicKey {
        self.public
    }

    pub(crate) fn private(&self) -> &[u8; KEY_LEN] {
        &self.private
    }
}

impl fmt::Debug for NoiseKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoiseKeypair")
            .field("public", &self.public)
            .field("private", &"<redacted>")
            .finish()
    }
}

/// The X25519 public key of a private key, computed by running the Noise library's own key
/// derivation (a one-way `N` handshake would need a peer; snow derives it when the key is set).
fn x25519_public(private: &[u8; KEY_LEN]) -> [u8; KEY_LEN] {
    use snow::resolvers::{CryptoResolver as _, DefaultResolver};
    let mut dh = DefaultResolver
        .resolve_dh(&snow::params::DHChoice::Curve25519)
        .expect("X25519 is built in");
    dh.set(private);
    let mut out = [0u8; KEY_LEN];
    out.copy_from_slice(dh.pubkey());
    out
}

/// The 32-byte secret carried only in the pairing QR code. It is never used as a key: it is the
/// input keying material for the Noise PSK and the relay pairing proof.
pub struct PairingSecret(Zeroizing<[u8; KEY_LEN]>);

const PAIRING_SALT: &[u8] = b"imperium-remote/v1/pairing";
const DIRECT_PAIRING_SALT: &[u8] = b"imperium-remote/v1/pairing-direct";
const PSK_INFO: &[u8] = b"noise-psk1";
const PROOF_INFO: &[u8] = b"relay-pairing-proof";

impl PairingSecret {
    /// A fresh secret from the operating system's random source.
    #[must_use]
    pub fn generate() -> Self {
        Self(Zeroizing::new(random_bytes()))
    }

    /// The secret as read from a QR code.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(*bytes))
    }

    /// The secret's bytes, for encoding into the QR code.
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<[u8; KEY_LEN]> {
        self.0.clone()
    }

    /// HKDF-SHA-256 with `salt = "imperium-remote/v1/pairing" || addr`: the Noise PSK
    /// (`info = "noise-psk1"`) and the relay pairing proof (`info = "relay-pairing-proof"`).
    /// The two labels are distinct, so the relay learning the proof learns nothing of the PSK.
    #[must_use]
    pub fn derive(&self, addr: &Addr) -> (Psk, PairingProof) {
        let mut salt = Vec::with_capacity(PAIRING_SALT.len() + ADDR_LEN);
        salt.extend_from_slice(PAIRING_SALT);
        salt.extend_from_slice(&addr.0);
        let hk = Hkdf::<Sha256>::new(Some(&salt), self.0.as_slice());
        let mut psk = Zeroizing::new([0u8; KEY_LEN]);
        let mut proof = Zeroizing::new([0u8; KEY_LEN]);
        hk.expand(PSK_INFO, psk.as_mut_slice())
            .expect("32 bytes is a valid HKDF-SHA-256 length");
        hk.expand(PROOF_INFO, proof.as_mut_slice())
            .expect("32 bytes is a valid HKDF-SHA-256 length");
        (Psk(psk), PairingProof(proof))
    }

    /// The Noise PSK for a pairing with no relay (a QR with no relay fields, used on the LAN and
    /// overlay paths): HKDF-SHA-256 with `salt = "imperium-remote/v1/pairing-direct"` and
    /// `info = "noise-psk1"`. There is no relay pairing proof, since no relay ticket exists. The
    /// salt differs from the relay derivation's, so the two PSKs of one secret are unrelated.
    #[must_use]
    pub fn derive_direct(&self) -> Psk {
        let hk = Hkdf::<Sha256>::new(Some(DIRECT_PAIRING_SALT), self.0.as_slice());
        let mut psk = Zeroizing::new([0u8; KEY_LEN]);
        hk.expand(PSK_INFO, psk.as_mut_slice())
            .expect("32 bytes is a valid HKDF-SHA-256 length");
        Psk(psk)
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret(<redacted>)")
    }
}

/// The Noise pre-shared key for an `IKpsk1` pairing handshake.
pub struct Psk(Zeroizing<[u8; KEY_LEN]>);

impl Psk {
    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// The PSK's bytes, for publishing test vectors and for storing a pending pairing.
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<[u8; KEY_LEN]> {
        self.0.clone()
    }

    /// The PSK from stored bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(*bytes))
    }
}

impl fmt::Debug for PairingProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingProof(<redacted>)")
    }
}

/// What a phone shows the relay to use a pairing ticket. The ticket carries only its SHA-256.
pub struct PairingProof(Zeroizing<[u8; KEY_LEN]>);

impl PairingProof {
    /// The proof as received on the wire.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(*bytes))
    }

    /// The proof's bytes, for sending to the relay.
    #[must_use]
    pub fn to_bytes(&self) -> Zeroizing<[u8; KEY_LEN]> {
        self.0.clone()
    }

    /// SHA-256 of the proof, as a pairing ticket carries it.
    #[must_use]
    pub fn hash(&self) -> [u8; KEY_LEN] {
        Sha256::digest(self.0.as_slice()).into()
    }

    /// Whether this proof hashes to `expected`, compared in constant time.
    #[must_use]
    pub fn matches_hash(&self, expected: &[u8; KEY_LEN]) -> bool {
        self.hash().ct_eq(expected).into()
    }
}

impl PartialEq for PairingProof {
    fn eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&*other.0).into()
    }
}

impl Eq for PairingProof {}

impl fmt::Debug for Psk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Psk(<redacted>)")
    }
}
