//! Where a text holds something to redact, and replacing it. Everything here works on one string
//! at a time and knows nothing of sessions.

use std::ops::Range;
use std::path::{Component, Path};

use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use imperium_api::secrets::{self, Certainty};
use imperium_protocol::methods::{RedactionClass, RedactionStrength};

use super::encoding::{form_decoded, percent_decoded};
use super::known::Known;

/// What replaces a secret or a credential.
pub(super) const MASK: &str = "[redacted]";

/// The shortest base64 run whose decoded text can hold a known value (8 bytes).
const SHORTEST_RUN: usize = 11;

/// How many times over a text may be URL-encoded, as an address inside an address is, and still be
/// read.
const URL_LAYERS: usize = 3;

/// Base64 as tools print it: padded or not, and cut wherever the run around it began.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// One stretch of text to replace.
#[derive(Debug, Clone)]
pub(super) struct Hit {
    pub(super) span: Range<usize>,
    pub(super) class: RedactionClass,
    pub(super) strength: RedactionStrength,
    /// The kind of thing it is. Never the text itself.
    pub(super) what: &'static str,
    /// What to put there instead.
    pub(super) marker: &'static str,
}

/// How much of a string may be replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    /// Text people and tools wrote: everything.
    Text,
    /// An id, a tool or a field name, which other records refer to by its exact text: only a
    /// certain secret or a folder of this computer.
    Name,
}

/// A folder of this computer and what stands in for it.
#[derive(Debug)]
struct Folder {
    /// The folder as tools print it, in lower case.
    spellings: Vec<String>,
    marker: &'static str,
    what: &'static str,
}

/// What names this computer and its user.
#[derive(Debug, Default)]
pub(super) struct Places {
    folders: Vec<Folder>,
    /// The user's and the computer's names, in lower case, with what replaces them.
    names: Vec<(String, &'static str, &'static str)>,
}

impl Places {
    /// Replaces `folder` with `marker`. A drive or the file system's root is left alone.
    pub(super) fn add_folder(&mut self, folder: &str, marker: &'static str, what: &'static str) {
        let mut spellings = folder_spellings(folder);
        // A tool may print the folder with its links and short names resolved.
        if let Ok(real) = Path::new(folder).canonicalize() {
            spellings.extend(folder_spellings(&real.to_string_lossy()));
        }
        spellings.sort();
        spellings.dedup();
        if !spellings.is_empty() {
            self.folders.push(Folder {
                spellings,
                marker,
                what,
            });
        }
    }

    pub(super) fn add_user(&mut self, name: &str) {
        self.add_name(name, "[user]", "the user's name");
    }

    pub(super) fn add_computer(&mut self, name: &str) {
        self.add_name(name, "[computer]", "this computer's name");
    }

    fn add_name(&mut self, name: &str, marker: &'static str, what: &'static str) {
        // Names that say nothing about a person, and that ordinary text is full of.
        const GENERIC: [&str; 9] = [
            "root",
            "user",
            "admin",
            "administrator",
            "guest",
            "runner",
            "ubuntu",
            "localhost",
            "home",
        ];
        let name = name.trim().to_ascii_lowercase();
        if name.chars().count() >= 3 && !GENERIC.contains(&name.as_str()) {
            self.names.push((name, marker, what));
        }
    }
}

/// `folder` in lower case with each separator a tool may use: its own, `/`, `\` escaped, and the
/// forms Git Bash and WSL give a drive.
fn folder_spellings(folder: &str) -> Vec<String> {
    let folder = folder.strip_prefix(r"\\?\").unwrap_or(folder);
    let folder = folder.trim_end_matches(['/', '\\']);
    let named = Path::new(folder)
        .components()
        .any(|part| matches!(part, Component::Normal(_)));
    if !named || !Path::new(folder).is_absolute() {
        return Vec::new();
    }
    let lower = folder.to_ascii_lowercase();
    let drive = matches!(lower.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    if drive {
        let slashes = lower.replace('\\', "/");
        let backslashes = lower.replace('/', "\\");
        let mounted = format!("/{}{}", &slashes[..1], &slashes[2..]);
        vec![
            backslashes.replace('\\', r"\\"),
            backslashes,
            format!("/mnt{mounted}"),
            mounted,
            slashes,
        ]
    } else {
        vec![lower]
    }
}

/// Finds what to redact in one text after another, for one call.
pub(super) struct Finder<'a> {
    pub(super) known: &'a Known,
    pub(super) places: &'a Places,
    pub(super) keep_personal: bool,
    pub(super) keep_memories: bool,
}

impl Finder<'_> {
    /// What to replace in `text`, in order and never overlapping.
    pub(super) fn hits(&self, text: &str, field: Field) -> Vec<Hit> {
        let mut hits = Vec::new();
        let lower = text.to_ascii_lowercase();
        let certain = |text: &str, hits: &mut Vec<Hit>| {
            self.known_values(text, hits);
            self.folders(&text.to_ascii_lowercase(), hits);
        };
        find_url_encoded(text, URL_LAYERS, &certain, &mut hits);
        for finding in secrets::find(text) {
            let strength = match finding.certainty {
                Certainty::Certain => RedactionStrength::Certain,
                Certainty::Heuristic if field == Field::Name => continue,
                Certainty::Heuristic => RedactionStrength::Heuristic,
            };
            hits.push(secret(finding.span, strength, finding.what));
        }
        if field == Field::Text {
            url_credentials(text, &mut hits);
            authorization(text, &lower, &mut hits);
            if !self.keep_personal {
                self.names(&lower, &mut hits);
                emails(text, &mut hits);
            }
            if !self.keep_memories {
                memories(text, &mut hits);
            }
        }
        merge(hits)
    }

    /// Whether a binary file's bytes hold a known secret or a credential's certain shape.
    pub(super) fn in_bytes(&self, bytes: &[u8]) -> bool {
        // The second reading finds text stored two bytes to a character.
        let narrowed: Vec<u8> = bytes.iter().copied().filter(|byte| *byte != 0).collect();
        [bytes, narrowed.as_slice()].into_iter().any(|bytes| {
            let text: String = String::from_utf8_lossy(bytes)
                .chars()
                .map(|c| match c {
                    '\n' => c,
                    c if c.is_control() || c == char::REPLACEMENT_CHARACTER => ' ',
                    c => c,
                })
                .collect();
            self.hits(&text, Field::Name)
                .iter()
                .any(|hit| hit.class == RedactionClass::Secret)
        })
    }

    fn known_values(&self, text: &str, hits: &mut Vec<Hit>) {
        let certain = |span, what| secret(span, RedactionStrength::Certain, what);
        for form in self.known.forms() {
            hits.extend(
                text.match_indices(form)
                    .map(|(at, form)| certain(at..at + form.len(), "a stored secret")),
            );
        }
        hits.extend(
            hex_tokens(text)
                .filter(|span| self.known.is_phone_token(&text[span.clone()]))
                .map(|span| certain(span, "a paired phone's token")),
        );
        hits.extend(
            base64_runs(text)
                .filter(|span| self.in_base64(&text[span.clone()]))
                .map(|span| certain(span, "a stored secret in base64")),
        );
    }

    /// Whether `run` decodes to text that holds a known value. Characters that only happen to
    /// stand before the encoded text shift it, so it is read from each of the four alignments.
    fn in_base64(&self, run: &str) -> bool {
        let run = run
            .trim_end_matches('=')
            .replace('-', "+")
            .replace('_', "/");
        (0..4).any(|skip| {
            let Some(aligned) = run.get(skip..) else {
                return false;
            };
            // One character left over encodes nothing.
            let whole = aligned.len() - usize::from(aligned.len() % 4 == 1);
            LENIENT
                .decode(&aligned[..whole])
                .is_ok_and(|bytes| self.holds_known(&String::from_utf8_lossy(&bytes)))
        })
    }

    /// Whether `text` holds a known value, as written or URL-encoded.
    fn holds_known(&self, text: &str) -> bool {
        self.known.is_in(text)
            || [percent_decoded(text), form_decoded(text)]
                .iter()
                .flatten()
                .any(|decoded| self.known.is_in(&decoded.text))
    }

    fn folders(&self, lower: &str, hits: &mut Vec<Hit>) {
        for folder in &self.places.folders {
            for spelling in &folder.spellings {
                hits.extend(
                    lower
                        .match_indices(spelling.as_str())
                        .map(|(at, spelling)| at..at + spelling.len())
                        // `/home/al` is not `/home/alice`.
                        .filter(|span| {
                            !lower[span.end..]
                                .starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '-')
                        })
                        .map(|span| Hit {
                            span,
                            class: RedactionClass::Path,
                            strength: RedactionStrength::Certain,
                            what: folder.what,
                            marker: folder.marker,
                        }),
                );
            }
        }
    }

    fn names(&self, lower: &str, hits: &mut Vec<Hit>) {
        for &(ref name, marker, what) in &self.places.names {
            hits.extend(
                lower
                    .match_indices(name.as_str())
                    .map(|(at, name)| at..at + name.len())
                    .filter(|span| {
                        !lower[..span.start].ends_with(char::is_alphanumeric)
                            && !lower[span.end..].starts_with(char::is_alphanumeric)
                    })
                    .map(|span| personal(span, marker, what)),
            );
        }
    }
}

/// Adds what `find` finds in `text`, and in what `text` says once it is URL-decoded up to `layers`
/// times.
fn find_url_encoded(
    text: &str,
    layers: usize,
    find: &dyn Fn(&str, &mut Vec<Hit>),
    hits: &mut Vec<Hit>,
) {
    find(text, hits);
    let Some(below) = layers.checked_sub(1) else {
        return;
    };
    // A `+` is a space only in the innermost text, so that reading is not decoded further.
    for (decoded, below) in [(percent_decoded(text), below), (form_decoded(text), 0)] {
        let Some(decoded) = decoded else { continue };
        let mut inner = Vec::new();
        find_url_encoded(&decoded.text, below, find, &mut inner);
        hits.extend(inner.into_iter().map(|hit| Hit {
            span: decoded.source(&hit.span),
            ..hit
        }));
    }
}

fn secret(span: Range<usize>, strength: RedactionStrength, what: &'static str) -> Hit {
    Hit {
        span,
        class: RedactionClass::Secret,
        strength,
        what,
        marker: MASK,
    }
}

fn personal(span: Range<usize>, marker: &'static str, what: &'static str) -> Hit {
    Hit {
        span,
        class: RedactionClass::Personal,
        strength: RedactionStrength::Certain,
        what,
        marker,
    }
}

pub(super) fn remote(span: Range<usize>, what: &'static str) -> Hit {
    Hit {
        span,
        class: RedactionClass::Remote,
        strength: RedactionStrength::Certain,
        what,
        marker: MASK,
    }
}

/// The longest runs of ASCII bytes that `belongs` accepts.
fn runs(text: &str, belongs: fn(u8) -> bool) -> impl Iterator<Item = Range<usize>> + '_ {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + bytes[at..].iter().position(|byte| belongs(*byte))?;
        let length = bytes[start..]
            .iter()
            .position(|byte| !belongs(*byte))
            .unwrap_or(bytes.len() - start);
        at = start + length;
        Some(start..at)
    })
}

/// The runs of exactly 64 hexadecimal characters: a phone's token, or any SHA-256.
pub(super) fn hex_tokens(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    runs(text, |byte| byte.is_ascii_hexdigit()).filter(|span| span.len() == 64)
}

/// The runs that may be base64 or base64url, with their padding.
fn base64_runs(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    runs(text, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_')
    })
    .filter(|span| span.len() >= SHORTEST_RUN)
    .map(move |span| {
        let padding = text[span.end..].bytes().take_while(|byte| *byte == b'=');
        span.start..span.end + padding.count()
    })
}

/// Whether a URL parameter called `name` carries a credential.
fn credential_name(name: &str) -> bool {
    const NAMES: [&str; 14] = [
        "auth",
        "authorization",
        "code",
        "jwt",
        "key",
        "apikey",
        "pass",
        "passwd",
        "password",
        "pwd",
        "secret",
        "sig",
        "signature",
        "token",
    ];
    let name = name.to_ascii_lowercase().replace('-', "_");
    NAMES.iter().any(|known| {
        name.strip_suffix(known)
            .is_some_and(|before| before.is_empty() || before.ends_with('_'))
    }) || matches!(
        name.as_str(),
        "accesstoken" | "x_amz_credential" | "sid" | "sessionid" | "jsessionid"
    )
}

/// The user part of a URL, and the values of its parameters that carry a credential.
fn url_credentials(text: &str, hits: &mut Vec<Hit>) {
    for (at, separator) in text.match_indices("://") {
        let start = at + separator.len();
        let rest = &text[start..];
        let authority = secrets::authority_end(rest);
        if let Some((user, _)) = rest[..authority].rsplit_once('@') {
            // `ssh://git@host` says who connects, and holds no credential.
            let ssh = text[..at].ends_with("ssh");
            let bare = !user.contains(':') && (ssh || user == "git");
            if !user.is_empty() && !bare && !user.starts_with(MASK) {
                hits.push(remote(start..start + user.len(), "a credential in a URL"));
            }
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || "\"'`<>\\".contains(c))
            .unwrap_or(rest.len());
        let mut from = start + authority.min(end);
        for part in text[from..start + end].split(['?', '&', '#', ';']) {
            if let Some((name, value)) = part.split_once('=')
                && credential_name(name)
                && !value.is_empty()
                && !value.starts_with(MASK)
            {
                let value_at = from + name.len() + 1;
                hits.push(remote(
                    value_at..value_at + value.len(),
                    "a credential in a URL",
                ));
            }
            from += part.len() + 1;
        }
    }
}

/// What an `Authorization` header (or `Proxy-Authorization`) in the text sends: the credential
/// after its scheme, to the end of the line for the schemes that have more than one part.
fn authorization(text: &str, lower: &str, hits: &mut Vec<Hit>) {
    const HEADER: &str = "authorization";
    // Quotes, and the backslashes that escape them inside another string.
    const AROUND: [char; 5] = [' ', '\t', '"', '\'', '\\'];
    let word = |from: usize| -> Range<usize> {
        let end = text[from..]
            .find(|c: char| c.is_whitespace() || "\"'\\`,<>".contains(c))
            .unwrap_or(text.len() - from);
        from..from + end
    };
    let skip = |from: usize| text.len() - text[from..].trim_start_matches(AROUND).len();
    for (at, _) in lower.match_indices(HEADER) {
        let after = skip(at + HEADER.len());
        if !text[after..].starts_with([':', '=']) {
            continue;
        }
        let first = word(skip(after + 1));
        let span = match &lower[first.clone()] {
            "bearer" | "basic" | "token" | "negotiate" | "ntlm" | "apikey" => word(skip(first.end)),
            "digest" | "aws4-hmac-sha256" | "hawk" | "signature" => {
                let from = skip(first.end);
                let line = text[from..].find(['\n', '\r']);
                from..line.map_or(text.len(), |line| from + line)
            }
            // A bare value, unless it reads as an ordinary word.
            value if value.len() >= 16 => first,
            value if value.len() >= 8 && value.contains(|c: char| c.is_ascii_digit()) => first,
            _ => continue,
        };
        if !span.is_empty() && !text[span.clone()].starts_with(MASK) {
            hits.push(remote(span, "an Authorization header"));
        }
    }
}

fn emails(text: &str, hits: &mut Vec<Hit>) {
    for (at, _) in text.match_indices('@') {
        let before = text[..at]
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "._%+-".contains(c))
            .len();
        let domain = &text[at + 1..];
        let length = domain
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-')))
            .unwrap_or(domain.len());
        let domain = domain[..length].trim_end_matches(['.', '-']);
        let ends_in_a_name = domain.rsplit_once('.').is_some_and(|(host, last)| {
            !host.is_empty() && last.len() >= 2 && last.bytes().all(|b| b.is_ascii_alphabetic())
        });
        // The user part of a URL is a credential there, and what follows it a host.
        let word = text[..at]
            .rfind(char::is_whitespace)
            .map_or(&text[..at], |space| &text[space..at]);
        let in_url = word
            .rsplit_once("://")
            .is_some_and(|(_, authority)| !authority.contains(['/', '?', '#']));
        // `git@host` is how a repository is reached, for everyone.
        if ends_in_a_name && !in_url && before < at && &text[before..at] != "git" {
            hits.push(personal(
                before..at + 1 + domain.len(),
                "[email]",
                "an email address",
            ));
        }
    }
}

/// The blocks of saved memories the engine puts before a message.
fn memories(text: &str, hits: &mut Vec<Hit>) {
    const OPEN: &str = "<relevant-memories>";
    const CLOSE: &str = "</relevant-memories>";
    let mut from = 0;
    while let Some(open) = text[from..].find(OPEN) {
        let start = from + open;
        // A block cut short runs to the end.
        let end = text[start..]
            .find(CLOSE)
            .map_or(text.len(), |close| start + close + CLOSE.len());
        hits.push(Hit {
            span: start..end,
            class: RedactionClass::Memory,
            strength: RedactionStrength::Certain,
            what: "saved memories",
            marker: "[memories left out]",
        });
        from = end;
    }
}

/// `hits` in order with every overlap made one: the one around the others is kept, and of two
/// that only share an edge, the more sensitive.
fn merge(mut hits: Vec<Hit>) -> Vec<Hit> {
    hits.sort_by_key(|hit| {
        (
            hit.span.start,
            std::cmp::Reverse(hit.span.end),
            hit.class,
            hit.strength,
        )
    });
    let mut merged: Vec<Hit> = Vec::with_capacity(hits.len());
    for hit in hits {
        let Some(last) = merged
            .last_mut()
            .filter(|last| hit.span.start < last.span.end)
        else {
            merged.push(hit);
            continue;
        };
        let end = last.span.end.max(hit.span.end);
        let sticks_out = hit.span.end > last.span.end;
        let surer = last.class == hit.class && hit.strength < last.strength;
        let strength = last.strength.min(hit.strength);
        if (sticks_out && hit.class < last.class) || surer {
            let start = last.span.start;
            *last = Hit {
                span: start..end,
                ..hit
            };
        }
        last.span.end = end;
        last.strength = strength;
    }
    merged
}

/// `text`, cut into pieces of these `lengths`, with every hit replaced. A hit across pieces leaves
/// its marker in the first and nothing of itself in the others, so there are as many pieces after
/// as before.
pub(super) fn replace(text: &str, hits: &[Hit], lengths: &[usize]) -> Vec<String> {
    let mut start = 0;
    lengths
        .iter()
        .map(|length| {
            let end = start + length;
            let mut piece = String::with_capacity(*length);
            let mut at = start;
            for hit in hits
                .iter()
                .filter(|hit| hit.span.start < end && hit.span.end > start)
            {
                if hit.span.start >= start {
                    piece.push_str(&text[at..hit.span.start]);
                    piece.push_str(hit.marker);
                }
                at = hit.span.end.min(end);
            }
            piece.push_str(&text[at..end]);
            start = end;
            piece
        })
        .collect()
}

/// For each hit, the end of the text before it and the start of the text after it, both as they
/// are once every hit is replaced.
pub(super) fn contexts(text: &str, hits: &[Hit]) -> Vec<(String, String)> {
    const WIDTH: usize = 40;
    let redacted = replace(text, hits, &[text.len()]).concat();
    // How far the replacements before a hit moved it.
    let (mut removed, mut added) = (0, 0);
    hits.iter()
        .map(|hit| {
            let start = hit.span.start - removed + added;
            let before = &redacted[..start];
            let after = &redacted[start + hit.marker.len()..];
            removed += hit.span.len();
            added += hit.marker.len();
            let from = before
                .char_indices()
                .rev()
                .nth(WIDTH - 1)
                .map_or(0, |(at, _)| at);
            let to = after
                .char_indices()
                .nth(WIDTH)
                .map_or(after.len(), |(at, _)| at);
            // A cut can make a harmless hash look like a token, so the matcher has a last look.
            let shown = |text| secrets::redact(text).into_owned();
            (shown(&before[from..]), shown(&after[..to]))
        })
        .collect()
}
