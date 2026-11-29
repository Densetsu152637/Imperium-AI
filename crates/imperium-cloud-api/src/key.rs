//! The API key format: `imk_live_<32 base62><6 checksum>` and `imk_test_<...>`.
//!
//! The 32 random base62 characters are the secret. The 6 characters after them are a checksum
//! of those 32: the **CRC-32 (IEEE 802.3, the zlib/PNG polynomial) of the 32 ASCII bytes of the
//! body, written in base62 with the digits `0-9A-Za-z`, most significant digit first and padded
//! with `0` to 6 characters** (a `u32` is below 62^6, so 6 digits always suffice). The checksum
//! is not a secret: it lets secret scanners match the pattern with almost no false positives and
//! lets a client reject a mistyped or truncated key before sending it.
//!
//! [`ApiKey`] never prints the secret: `Debug` and `Display` show the prefix and the last four
//! characters only. Serialising it (as the token response must) writes the full key.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Prefix of a live key.
pub const LIVE_PREFIX: &str = "imk_live_";
/// Prefix of a test key.
pub const TEST_PREFIX: &str = "imk_test_";
/// Number of random base62 characters in a key.
pub const BODY_LEN: usize = 32;
/// Number of checksum characters after the body.
pub const CHECKSUM_LEN: usize = 6;
/// Total length of a key.
pub const KEY_LEN: usize = 9 + BODY_LEN + CHECKSUM_LEN;

const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Whether a key works against the real ledger or the test environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyKind {
    /// `imk_live_`.
    Live,
    /// `imk_test_`.
    Test,
}

impl KeyKind {
    /// The prefix text, including the trailing underscore.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Live => LIVE_PREFIX,
            Self::Test => TEST_PREFIX,
        }
    }
}

/// Why a string is not a valid key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// The text does not start with `imk_live_` or `imk_test_`.
    #[error("not an Imperium key: unknown prefix")]
    WrongPrefix,
    /// The text is not exactly 47 characters long.
    #[error("not an Imperium key: expected {KEY_LEN} characters, found {0}")]
    WrongLength(usize),
    /// The body or checksum holds a character outside `0-9A-Za-z`.
    #[error("not an Imperium key: a character outside base62")]
    NotBase62,
    /// The checksum does not match the body (a mistyped or truncated key).
    #[error("not an Imperium key: checksum mismatch")]
    BadChecksum,
}

/// CRC-32 (IEEE 802.3, reflected, polynomial `0xEDB88320`) of `data`.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The 6-character checksum of a key body: [`crc32`] of its bytes in padded base62.
pub fn checksum(body: &str) -> String {
    let mut value = crc32(body.as_bytes());
    let mut digits = [b'0'; CHECKSUM_LEN];
    for slot in digits.iter_mut().rev() {
        *slot = ALPHABET[(value % 62) as usize];
        value /= 62;
    }
    digits.iter().map(|&b| char::from(b)).collect()
}

fn is_base62(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A validated Imperium API key. `Debug` and `Display` print the prefix and last four characters.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ApiKey {
    kind: KeyKind,
    raw: String,
}

impl ApiKey {
    /// Parses and validates a key: prefix, length, base62 alphabet and checksum.
    pub fn parse(text: &str) -> Result<Self, KeyError> {
        let (kind, rest) = if let Some(rest) = text.strip_prefix(LIVE_PREFIX) {
            (KeyKind::Live, rest)
        } else if let Some(rest) = text.strip_prefix(TEST_PREFIX) {
            (KeyKind::Test, rest)
        } else {
            return Err(KeyError::WrongPrefix);
        };
        if text.chars().count() != KEY_LEN {
            return Err(KeyError::WrongLength(text.chars().count()));
        }
        if !is_base62(rest) {
            return Err(KeyError::NotBase62);
        }
        let (body, check) = rest.split_at(BODY_LEN);
        if checksum(body) != check {
            return Err(KeyError::BadChecksum);
        }
        Ok(Self {
            kind,
            raw: text.to_string(),
        })
    }

    /// Builds a key from 32 base62 body characters, appending the checksum.
    pub fn from_body(kind: KeyKind, body: &str) -> Result<Self, KeyError> {
        if body.chars().count() != BODY_LEN {
            return Err(KeyError::WrongLength(
                kind.prefix().len() + body.chars().count() + CHECKSUM_LEN,
            ));
        }
        if !is_base62(body) {
            return Err(KeyError::NotBase62);
        }
        Ok(Self {
            kind,
            raw: format!("{}{body}{}", kind.prefix(), checksum(body)),
        })
    }

    /// Live or test.
    pub fn kind(&self) -> KeyKind {
        self.kind
    }

    /// The full secret, for the `Authorization` header and nothing else.
    pub fn expose_secret(&self) -> &str {
        &self.raw
    }

    /// The last four characters (they belong to the checksum, not to the random body).
    pub fn last4(&self) -> &str {
        &self.raw[self.raw.len() - 4..]
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}...{}", self.kind.prefix(), self.last4())
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ApiKey({self})")
    }
}

impl FromStr for ApiKey {
    type Err = KeyError;

    fn from_str(text: &str) -> Result<Self, KeyError> {
        Self::parse(text)
    }
}

impl Serialize for ApiKey {
    /// Writes the full key: only the token response should serialise one.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for ApiKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345";

    fn key_text(prefix: &str) -> String {
        format!("{prefix}{BODY}{}", checksum(BODY))
    }

    #[test]
    fn body_fixture_has_the_body_length() {
        assert_eq!(BODY.len(), BODY_LEN);
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn checksum_is_six_base62_characters() {
        let sum = checksum(BODY);
        assert_eq!(sum.len(), CHECKSUM_LEN);
        assert!(is_base62(&sum));
        // Zero pads on the left: the empty body has CRC 0.
        assert_eq!(checksum(""), "000000");
    }

    #[test]
    fn valid_live_and_test_keys_parse() {
        for (prefix, kind) in [(LIVE_PREFIX, KeyKind::Live), (TEST_PREFIX, KeyKind::Test)] {
            let key = ApiKey::parse(&key_text(prefix)).expect("valid key");
            assert_eq!(key.kind(), kind);
            assert_eq!(key.expose_secret(), key_text(prefix));
        }
        let built = ApiKey::from_body(KeyKind::Test, BODY).unwrap();
        assert_eq!(built.expose_secret(), key_text(TEST_PREFIX));
    }

    #[test]
    fn wrong_checksum_is_refused() {
        let mut text = key_text(TEST_PREFIX);
        let last = text.pop().unwrap();
        text.push(if last == 'a' { 'b' } else { 'a' });
        assert_eq!(ApiKey::parse(&text), Err(KeyError::BadChecksum));
        // A changed body character breaks it as well.
        let mut text = key_text(TEST_PREFIX);
        let swap = if &text[9..10] == "a" { "b" } else { "a" };
        text.replace_range(9..10, swap);
        assert_eq!(ApiKey::parse(&text), Err(KeyError::BadChecksum));
    }

    #[test]
    fn wrong_prefix_is_refused() {
        let text = key_text("imk_dead_");
        assert_eq!(ApiKey::parse(&text), Err(KeyError::WrongPrefix));
        assert_eq!(ApiKey::parse("sk-abc"), Err(KeyError::WrongPrefix));
        assert_eq!(ApiKey::parse(""), Err(KeyError::WrongPrefix));
    }

    #[test]
    fn wrong_length_is_refused() {
        let text = key_text(LIVE_PREFIX);
        assert_eq!(
            ApiKey::parse(&text[..text.len() - 1]),
            Err(KeyError::WrongLength(KEY_LEN - 1))
        );
        assert_eq!(
            ApiKey::parse(&format!("{text}x")),
            Err(KeyError::WrongLength(KEY_LEN + 1))
        );
        assert!(matches!(
            ApiKey::from_body(KeyKind::Live, "short"),
            Err(KeyError::WrongLength(_))
        ));
    }

    #[test]
    fn non_base62_is_refused() {
        let mut text = key_text(LIVE_PREFIX);
        text.replace_range(10..11, "-");
        assert_eq!(ApiKey::parse(&text), Err(KeyError::NotBase62));
    }

    #[test]
    fn debug_and_display_show_prefix_and_last_four_only() {
        let key = ApiKey::parse(&key_text(LIVE_PREFIX)).unwrap();
        let tail = &key.expose_secret()[KEY_LEN - 4..];
        for shown in [format!("{key}"), format!("{key:?}"), format!("{key:#?}")] {
            assert!(shown.contains(LIVE_PREFIX), "{shown}");
            assert!(shown.contains(tail), "{shown}");
            assert!(!shown.contains(&BODY[..8]), "{shown} leaks the body");
            assert!(!shown.contains(&key.expose_secret()[9..13]), "{shown}");
        }
        assert_eq!(format!("{key}"), format!("imk_live_...{tail}"));
    }

    #[test]
    fn serde_round_trips_and_validates() {
        let key = ApiKey::parse(&key_text(TEST_PREFIX)).unwrap();
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(serde_json::from_str::<ApiKey>(&json).unwrap(), key);
        assert!(serde_json::from_str::<ApiKey>("\"imk_test_nope\"").is_err());
    }
}
