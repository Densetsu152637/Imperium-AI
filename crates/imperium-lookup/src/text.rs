//! Text hygiene (pack text is third-party prose) and the id scheme.

/// True for characters the server never emits: control characters other than newline and tab,
/// zero-width characters, bidi controls and the tag block.
fn is_stripped(c: char) -> bool {
    match c {
        '\n' | '\t' => false,
        c if c.is_control() => true,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{180E}' | '\u{FEFF}' => true,
        '\u{FE00}'..='\u{FE0F}' => true,
        '\u{E0100}'..='\u{E01EF}' => true,
        '\u{200B}'..='\u{200F}' => true,
        '\u{2028}'..='\u{202E}' => true,
        '\u{2060}'..='\u{2064}' => true,
        '\u{2066}'..='\u{206F}' => true,
        '\u{FFF9}'..='\u{FFFB}' => true,
        '\u{E0000}'..='\u{E007F}' => true,
        _ => false,
    }
}

/// Removes control, zero-width, bidi and tag characters.
pub fn strip(text: &str) -> String {
    text.chars().filter(|c| !is_stripped(*c)).collect()
}

/// [`strip`] plus a defang of markdown image and link syntax, so a client never renders pack
/// text as a link or an image under its own rules.
pub fn sanitise(text: &str) -> String {
    let mut out = strip(text)
        .replace("![", "! [")
        .replace("](", "] (")
        .replace("][", "] [")
        .replace("]:", "] :");
    // An autolink: `<` followed by a URI scheme (two to 32 characters, as CommonMark has it) and
    // a colon. A one-letter generic such as `<P: Pattern>` is not one and stays as it is.
    let chars: Vec<char> = out.chars().collect();
    let mut fixed = String::with_capacity(out.len() + 4);
    for (i, c) in chars.iter().enumerate() {
        fixed.push(*c);
        if *c == '<' && starts_scheme(&chars[i + 1..]) {
            fixed.push(' ');
        }
    }
    out = fixed;
    out
}

fn starts_scheme(rest: &[char]) -> bool {
    for (n, c) in rest.iter().enumerate() {
        if *c == ':' {
            return (2..=32).contains(&n);
        }
        if n > 32 {
            return false;
        }
        let ok = if n == 0 {
            c.is_ascii_alphabetic()
        } else {
            c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')
        };
        if !ok {
            return false;
        }
    }
    false
}

/// The normal form of a headword for exact matching: lower case.
pub fn norm(text: &str) -> String {
    text.trim().to_lowercase()
}

/// The last path segment of a headword (`vec::push` gives `push`), lower case.
pub fn last_segment(norm_text: &str) -> String {
    let seg = norm_text.rsplit("::").next().unwrap_or(norm_text);
    let seg = seg.rsplit('.').next().unwrap_or(seg);
    if seg.is_empty() {
        norm_text.to_owned()
    } else {
        seg.to_owned()
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Percent-encodes an entry key so `:` and `#` cannot break the id separators.
pub fn encode_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for b in key.bytes() {
        if is_unreserved(b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_key(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = encoded.get(i + 1..i + 3)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A parsed passage id: `<pack>:<version>:<entry-key>#<ordinal>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryId {
    /// Pack name.
    pub pack: String,
    /// Pack version.
    pub version: String,
    /// The decoded entry key (the headword).
    pub key: String,
    /// The entry's ordinal under that key.
    pub ordinal: i64,
}

impl EntryId {
    /// Formats the id with the key percent-encoded.
    pub fn format(&self) -> String {
        format!(
            "{}:{}:{}#{}",
            self.pack,
            self.version,
            encode_key(&self.key),
            self.ordinal
        )
    }

    /// Parses an id produced by [`EntryId::format`].
    pub fn parse(id: &str) -> Option<Self> {
        let (pack, rest) = id.split_once(':')?;
        let (version, rest) = rest.split_once(':')?;
        let (key, ordinal) = rest.rsplit_once('#')?;
        let parsed = Self {
            pack: pack.to_owned(),
            version: version.to_owned(),
            key: decode_key(key)?,
            ordinal: ordinal.parse().ok()?,
        };
        // Only the canonical spelling is an id: no `+3`, no lower-case hex, no leading zeros.
        (parsed.ordinal >= 0 && parsed.format() == id).then_some(parsed)
    }
}
