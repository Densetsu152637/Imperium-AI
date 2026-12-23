//! Reading URL-encoded text. Encoders differ in which characters they leave as they are, so text
//! is decoded and searched instead of being compared with one encoder's spelling.

use std::ops::Range;

/// A text with its `%XX` escapes decoded, and where each part of it came from.
#[derive(Debug)]
pub(super) struct Decoded {
    pub(super) text: String,
    /// Just after each escape: the offset in `text`, and the same place in the source.
    shifts: Vec<(usize, usize)>,
}

impl Decoded {
    /// The part of the source that `span` of the decoded text was read from.
    pub(super) fn source(&self, span: &Range<usize>) -> Range<usize> {
        let place = |offset: usize| {
            let before = self.shifts.partition_point(|(at, _)| *at <= offset);
            self.shifts[..before]
                .last()
                .map_or(offset, |(at, source)| source + (offset - at))
        };
        place(span.start)..place(span.end)
    }
}

/// `text` with its escapes decoded; `None` when it has none.
pub(super) fn percent_decoded(text: &str) -> Option<Decoded> {
    if !text.contains('%') {
        return None;
    }
    Some(decode(text, false)).filter(|decoded| !decoded.shifts.is_empty())
}

/// `text` read as a form's: its escapes decoded and each `+` a space. `None` when it has no `+`,
/// and so reads as [`percent_decoded`] has it.
pub(super) fn form_decoded(text: &str) -> Option<Decoded> {
    text.contains('+').then(|| decode(text, true))
}

fn decode(text: &str, form: bool) -> Decoded {
    let source = text.as_bytes();
    let mut bytes = Vec::with_capacity(source.len());
    let mut shifts = Vec::new();
    let mut at = 0;
    while at < source.len() {
        if let Some(byte) = escaped(&source[at..]) {
            bytes.push(byte);
            at += 3;
            shifts.push((bytes.len(), at));
        } else {
            let space = form && source[at] == b'+';
            bytes.push(if space { b' ' } else { source[at] });
            at += 1;
        }
    }
    blank_invalid(&mut bytes);
    Decoded {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        shifts,
    }
}

/// The byte that an escape at the start of `bytes` stands for.
fn escaped(bytes: &[u8]) -> Option<u8> {
    let [b'%', high, low, ..] = bytes else {
        return None;
    };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()
}

/// Puts a NUL in place of each byte that is not part of valid UTF-8, so the text keeps its length
/// and its offsets stay true.
fn blank_invalid(bytes: &mut [u8]) {
    let mut from = 0;
    while let Err(error) = std::str::from_utf8(&bytes[from..]) {
        let start = from + error.valid_up_to();
        let end = error
            .error_len()
            .map_or(bytes.len(), |length| start + length);
        bytes[start..end].fill(0);
        from = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decoded_span_points_at_its_source() {
        let text = "é%C3%A9 %zz%FF%2fkey%3D7% x";
        let decoded = percent_decoded(text).unwrap();
        assert_eq!(decoded.text, "éé %zz\0/key=7% x");
        for (found, source) in [
            ("é ", "%C3%A9 "),
            ("/key=7", "%2fkey%3D7"),
            ("key", "key"),
            ("% x", "% x"),
        ] {
            let at = decoded.text.find(found).unwrap();
            let span = decoded.source(&(at..at + found.len()));
            assert_eq!(&text[span], source);
        }
    }

    #[test]
    fn a_plus_is_a_space_only_in_a_form() {
        assert_eq!(percent_decoded("a+b%2Bc").unwrap().text, "a+b+c");
        assert_eq!(form_decoded("a+b%2Bc").unwrap().text, "a b+c");
        assert!(percent_decoded("a+b 100% %zz").is_none());
        assert!(form_decoded("a%20b").is_none());
    }
}
