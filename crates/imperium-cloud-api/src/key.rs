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

use std::borrow::Cow;

use serde::{Deserialize, Deserializer, Serializer};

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

/// `serialize_with` helper that writes the full key. `ApiKey` deliberately has no `Serialize`
/// impl, so a key can only be written where this is named: on the token response's
/// `access_token`, and nowhere else.
pub fn expose_for_token_response<S: Serializer>(
    key: &ApiKey,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&key.raw)
}

/// The shortest run of base62 characters after `imk_live_` or `imk_test_` that [`redact`]
/// masks. The secret is the 32-character body (the checksum is public), so a key cut short,
/// with part of its body, is masked as well as a whole one.
pub const MIN_MASKED_RUN: usize = 16;

/// Length of the base62 run at the start of `bytes`. A run ends where another key's prefix
/// begins: `imk` is base62 itself, so without this a run would swallow the start of a key
/// placed right after it (`{key}{key}`) and leave that key in the clear.
fn base62_run(bytes: &[u8]) -> usize {
    let mut length = 0;
    while length < bytes.len() && bytes[length].is_ascii_alphanumeric() {
        if length > 0 && starts_a_key(&bytes[length..]) {
            break;
        }
        length += 1;
    }
    length
}

/// Whether `bytes` begins with `imk_live_` or `imk_test_`.
fn starts_a_key(bytes: &[u8]) -> bool {
    bytes.starts_with(LIVE_PREFIX.as_bytes()) || bytes.starts_with(TEST_PREFIX.as_bytes())
}

/// Masks every key-shaped substring: `imk_live_` or `imk_test_` followed by a run of
/// [`MIN_MASKED_RUN`] or more base62 characters, taken greedily. A whole key (a run of exactly
/// 38) keeps its prefix and last four characters (`imk_live_...abcd`, what `Display` prints);
/// any other run keeps the prefix alone (`imk_live_...`). For error messages, logs, events and
/// what is sent to a model.
pub fn redact(text: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = [LIVE_PREFIX, TEST_PREFIX]
        .iter()
        .filter_map(|prefix| text[search..].find(prefix).map(|at| search + at))
        .min()
    {
        let start = found + LIVE_PREFIX.len();
        let run = base62_run(&text.as_bytes()[start..]);
        let end = start + run;
        if run >= MIN_MASKED_RUN {
            out.push_str(&text[copied..start]);
            out.push_str("...");
            if run == BODY_LEN + CHECKSUM_LEN {
                out.push_str(&text[end - 4..end]);
            }
            copied = end;
        }
        // After a masked run, carry on past it. After a run too short to mask, carry on just past
        // this prefix's first byte, so a prefix that begins inside it (`imk_live_imk_live_{key}`)
        // is still found.
        search = if run >= MIN_MASKED_RUN {
            end
        } else {
            found + 1
        };
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// [`redact`] for a window cut out of longer text (a page of a command's output), whose edges
/// may cut a key in two: a window cut at its start (`cut_front`) also masks a leading run of
/// [`MIN_MASKED_RUN`] or more base62 characters, with any end of a prefix before it (the rest of
/// a key whose prefix was cut off), and one cut at its end (`cut_back`) also masks a trailing
/// prefix followed by a shorter run (the start of a key). Over-masking at a cut only hides text.
pub fn redact_window(text: &str, cut_front: bool, cut_back: bool) -> Cow<'_, str> {
    let mut masked = redact(text).into_owned();
    if cut_front {
        let lead = masked
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || *b == b'_')
            .count()
            .min(LIVE_PREFIX.len() - 1);
        let lead = (0..=lead).rev().find(|len| {
            let head = &masked[..*len];
            (*len == 0 || LIVE_PREFIX.ends_with(head) || TEST_PREFIX.ends_with(head))
                && base62_run(&masked.as_bytes()[*len..]) >= MIN_MASKED_RUN
        });
        if let Some(lead) = lead {
            let end = lead + base62_run(&masked.as_bytes()[lead..]);
            masked.replace_range(..end, "...");
        }
    }
    if cut_back && let Some(at) = partial_key_start(&masked) {
        let tail = &masked[at..];
        if let Some(prefix) = [LIVE_PREFIX, TEST_PREFIX]
            .iter()
            .find(|prefix| tail.starts_with(**prefix) && tail.len() > prefix.len())
        {
            let prefix = prefix.to_string();
            masked.replace_range(at.., &format!("{prefix}..."));
        }
    }
    if masked == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(masked)
    }
}

/// [`redact`] for text that arrives in pieces (a streamed reply), where a key can be split
/// across two pieces and neither piece alone looks like one. [`StreamRedactor::push`] returns
/// what may be shown now, masked, and holds back a tail that could still grow into a key (at
/// most [`KEY_LEN`] - 1 characters); [`StreamRedactor::finish`] returns that tail when the
/// stream ends or something else interrupts it (the tail is then not a key).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamRedactor {
    held: String,
}

impl StreamRedactor {
    /// A redactor holding nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the next piece; returns the masked text that is safe to show now (possibly empty).
    pub fn push(&mut self, piece: &str) -> String {
        let mut text = std::mem::take(&mut self.held);
        text.push_str(piece);
        // What could still grow into a key is held raw (masking it now would let the rest of
        // its body through, unmasked, in the next piece); what comes before it is complete.
        let hold_from = partial_key_start(&text).unwrap_or(text.len());
        self.held = text[hold_from..].to_string();
        redact(&text[..hold_from]).into_owned()
    }

    /// Whether a tail is held back.
    pub fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// Ends the stream: the held tail, masked like any text (a key cut short by the end of the
    /// stream still holds part of its body).
    pub fn finish(&mut self) -> String {
        redact(&std::mem::take(&mut self.held)).into_owned()
    }
}

/// Where the earliest suffix of `text` begins that could still become a key with more text: a
/// proper prefix of `imk_live_` or `imk_test_`, or one of those followed by fewer than 38
/// base62 characters and nothing else.
fn partial_key_start(text: &str) -> Option<usize> {
    let window = text.len().saturating_sub(KEY_LEN - 1);
    (window..text.len())
        .filter(|at| text.is_char_boundary(*at))
        .find(|at| {
            let tail = &text[*at..];
            [LIVE_PREFIX, TEST_PREFIX].iter().any(|prefix| {
                if tail.len() < prefix.len() {
                    prefix.starts_with(tail)
                } else {
                    tail.starts_with(prefix)
                        && tail.len() < KEY_LEN
                        && tail[prefix.len()..]
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric())
                }
            })
        })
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
    fn deserialising_validates() {
        let key = ApiKey::parse(&key_text(TEST_PREFIX)).unwrap();
        let json = format!("\"{}\"", key.expose_secret());
        assert_eq!(serde_json::from_str::<ApiKey>(&json).unwrap(), key);
        assert!(serde_json::from_str::<ApiKey>("\"imk_test_nope\"").is_err());
    }

    #[test]
    fn redact_masks_every_key_and_nothing_else() {
        let live = key_text(LIVE_PREFIX);
        let test = key_text(TEST_PREFIX);
        let text = format!("a {live} b {test}, \"{test}\" c imk_live_short imk_test_");
        let shown = redact(&text);
        assert!(!shown.contains(&BODY[..8]), "{shown}");
        assert!(shown.contains("imk_live_...") && shown.contains("imk_test_..."));
        assert!(shown.contains("imk_live_short imk_test_"), "{shown}");
        assert_eq!(redact("nothing to hide"), "nothing to hide");
        assert!(matches!(redact("nothing to hide"), Cow::Borrowed(_)));
        // The masked form is what Display prints.
        let key = ApiKey::parse(&live).unwrap();
        assert_eq!(redact(&live), key.to_string());
    }

    /// No 16 characters of the body in a row show in `text`.
    fn hides_the_body(text: &str) -> bool {
        (0..=BODY_LEN - MIN_MASKED_RUN).all(|at| !text.contains(&BODY[at..at + MIN_MASKED_RUN]))
    }

    /// A key cut short (its checksum or the end of its body lost to a truncation) still holds
    /// the secret body, so it is masked too: cut at every length from 41 to 46 characters, and
    /// followed by more text or not.
    #[test]
    fn a_truncated_key_is_masked() {
        let key = key_text(LIVE_PREFIX);
        for cut in 41..=46 {
            for after in ["", "…", " and more", "\"}"] {
                let text = format!("see {}{after}", &key[..cut]);
                let shown = redact(&text);
                assert!(hides_the_body(&shown), "{cut}: {shown}");
                assert!(shown.contains("imk_live_..."), "{cut}: {shown}");
                assert!(shown.ends_with(after), "{cut}: {shown}");
            }
        }
        // Down to 16 body characters; fewer are left as they are (too little to matter).
        let sixteen = &key[..LIVE_PREFIX.len() + MIN_MASKED_RUN];
        assert_eq!(redact(sixteen), "imk_live_...");
        let fifteen = &key[..LIVE_PREFIX.len() + MIN_MASKED_RUN - 1];
        assert_eq!(redact(fifteen), fifteen);
        // A run longer than a key is masked whole.
        let longer = format!("{key}EXTRA");
        assert_eq!(redact(&longer), "imk_live_...");
    }

    /// Keys placed right after a base62 run (another key, or the start of one) are masked
    /// too: a run ends where the next key's prefix begins. Checked whole, and streamed split at
    /// every position.
    #[test]
    fn keys_back_to_back_are_each_masked() {
        let live = key_text(LIVE_PREFIX);
        let test = key_text(TEST_PREFIX);
        let partial = format!("imk_test_{}", "x".repeat(20));
        for text in [
            format!("{live}{live}"),
            format!("{live}{test}{live}"),
            format!("{partial}{live}"),
            format!("a {test}{partial}{live} z"),
            format!("{LIVE_PREFIX}{live}"),
            format!("{TEST_PREFIX}{live}"),
            format!("{LIVE_PREFIX}{TEST_PREFIX}{test}"),
        ] {
            let shown = redact(&text);
            assert!(hides_the_body(&shown), "{shown}");
            assert!(!shown.contains("xxxxxxxxxxxxxxxx"), "{shown}");
            for cut in 0..=text.len() {
                let mut redactor = StreamRedactor::new();
                let mut streamed = redactor.push(&text[..cut]);
                streamed.push_str(&redactor.push(&text[cut..]));
                streamed.push_str(&redactor.finish());
                assert!(hides_the_body(&streamed), "{cut}: {streamed}");
                assert!(!streamed.contains("xxxxxxxxxxxxxxxx"), "{cut}: {streamed}");
            }
            for cut in 0..text.len() {
                let first = redact_window(&text[..cut], false, true);
                let second = redact_window(&text[cut..], true, false);
                assert!(
                    hides_the_body(&format!("{first}{second}")),
                    "{cut}: {first} | {second}"
                );
            }
        }
        // Each whole key keeps its own last four characters.
        assert_eq!(
            redact(&format!("{live}{live}")),
            format!("{0}{0}", ApiKey::parse(&live).unwrap())
        );
    }

    /// A stream that ends inside a key: what was held is masked on the way out.
    #[test]
    fn finish_masks_a_partial_key() {
        let key = key_text(TEST_PREFIX);
        for cut in [9 + MIN_MASKED_RUN, 41, 44, 46] {
            let mut redactor = StreamRedactor::new();
            let mut shown = redactor.push("x ");
            shown.push_str(&redactor.push(&key[..cut]));
            shown.push_str(&redactor.finish());
            assert!(hides_the_body(&shown), "{cut}: {shown}");
            assert_eq!(shown, "x imk_test_...", "{cut}");
        }
    }

    /// The body of a key split between two pieces is never let out, not even its second half
    /// after the first was masked.
    #[test]
    fn the_rest_of_a_key_is_not_let_out_after_its_start() {
        let key = key_text(LIVE_PREFIX);
        let mut redactor = StreamRedactor::new();
        let mut shown = redactor.push(&key[..30]);
        assert_eq!(shown, "");
        shown.push_str(&redactor.push(&key[30..]));
        shown.push_str(&redactor.push(" end"));
        shown.push_str(&redactor.finish());
        assert!(hides_the_body(&shown), "{shown}");
    }

    /// Pages cut out of longer output: a key split between two pages shows in neither.
    #[test]
    fn a_key_split_between_pages_is_masked_in_both() {
        let key = key_text(LIVE_PREFIX);
        let text = format!("start {key} end");
        for cut in 6..text.len() {
            let first = redact_window(&text[..cut], false, true);
            let second = redact_window(&text[cut..], true, false);
            let both = format!("{first}{second}");
            assert!(hides_the_body(&both), "{cut}: {first} | {second}");
        }
        assert_eq!(redact_window("plain page", true, true), "plain page");
    }

    /// A key split across streamed pieces, at every pair of split points, never shows in what
    /// the redactor lets out, and the text around it comes out whole.
    #[test]
    fn a_key_split_across_pieces_is_masked() {
        let key = key_text(LIVE_PREFIX);
        let text = format!("before {key} after imk_ done");
        for cut in 0..=text.len() {
            for second in cut..=text.len() {
                let mut redactor = StreamRedactor::new();
                let mut shown = redactor.push(&text[..cut]);
                shown.push_str(&redactor.push(&text[cut..second]));
                shown.push_str(&redactor.push(&text[second..]));
                shown.push_str(&redactor.finish());
                assert!(!shown.contains(&BODY[..8]), "{cut}/{second}: {shown}");
                assert_eq!(shown, redact(&text), "{cut}/{second}");
            }
        }
    }

    #[test]
    fn the_redactor_holds_back_only_what_could_become_a_key() {
        let mut redactor = StreamRedactor::new();
        assert_eq!(redactor.push("hello imk_li"), "hello ");
        assert!(redactor.is_holding());
        assert_eq!(redactor.push("ver"), "imk_liver");
        assert!(!redactor.is_holding());
        assert_eq!(redactor.push("plain text"), "plain text");
        assert_eq!(redactor.push("imk_test_abc"), "");
        assert_eq!(redactor.finish(), "imk_test_abc");
        assert_eq!(redactor.finish(), "");
    }
}
