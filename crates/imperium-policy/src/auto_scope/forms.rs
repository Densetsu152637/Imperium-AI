//! Spellings the screen cannot resolve from the text: shell variables, and Windows' short (8.3)
//! names and stream suffixes, which name a file by another name.

/// The variables a path may start with that the screen resolves (the home folder, the working
/// directory), lower-cased; anything after one must be a separator.
const KNOWN: &[&str] = &[
    "$home",
    "${home}",
    "$pwd",
    "${pwd}",
    "$env:userprofile",
    "$env:home",
    "%userprofile%",
    "%cd%",
];

/// Whether `raw` (a word as written) holds a variable the screen does not resolve: when `posix`
/// (a word of the POSIX reading) a `$` outside single quotes (`$TEMP`, `${X}`, `$(...)`, `$env:X`), and, where `cmd`
/// runs the line, a `%NAME%` (substrings such as `%CD:~0,3%` included) or a `!NAME!`. One known
/// variable at the start of the word, followed by a separator or nothing, is resolved.
pub(super) fn unknown_variable(raw: &str, posix: bool, cmd_runs: bool) -> bool {
    let mut spans = if posix {
        posix_variables(raw)
    } else {
        Vec::new()
    };
    if cmd_runs {
        spans.extend(cmd_variables(raw, '%'));
        spans.extend(cmd_variables(raw, '!'));
    }
    match spans.as_slice() {
        [] => false,
        [start] => !known_at(raw, *start),
        _ => true,
    }
}

/// Where a known variable starts the word (after an opening quote) and ends at a separator.
fn known_at(raw: &str, start: usize) -> bool {
    let opening = raw.len() - raw.trim_start_matches(['"', '\'']).len();
    if start != opening {
        return false;
    }
    let lower = raw[start..].to_ascii_lowercase();
    KNOWN.iter().any(|known| {
        lower
            .strip_prefix(known)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\', '"', '\'']))
    })
}

/// The byte offsets of the `$` expansions in `raw`, read as `sh` reads quotes and backslashes:
/// a single quote inside double quotes is literal, and `$'...'` (ANSI-C quoting, whose escapes
/// can spell any path) and `$"..."` count as expansions.
fn posix_variables(raw: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let (mut single, mut double) = (false, false);
    let mut chars = raw.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '\\' if !single => {
                chars.next();
            }
            '$' if !single => {
                let next = chars.peek().map(|(_, next)| *next);
                if next.is_some_and(|n| n.is_alphanumeric() || "_{(?#@*!$-'\"".contains(n)) {
                    found.push(at);
                }
            }
            _ => {}
        }
    }
    found
}

/// Whether `raw` holds a wildcard (`*`, `?`, `[`) the shell would expand: outside quotes and
/// backslash escapes in the POSIX reading, outside double quotes in `cmd`'s (where an MSYS
/// program expands its own arguments).
pub(super) fn unquoted_wildcard(raw: &str, posix: bool) -> bool {
    let (mut single, mut double) = (false, false);
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' if posix && !double => single = !single,
            '"' if !single => double = !double,
            '\\' if posix && !single => {
                chars.next();
            }
            '*' | '?' | '[' if !single && !double => return true,
            _ => {}
        }
    }
    false
}

/// Whether `raw` (a word of the POSIX reading) holds an unquoted brace expansion (`{a,b}`,
/// `{1..3}`), which `bash` (also `sh` on macOS) expands into words the screen did not read.
/// Nested or not, any unquoted `{` that a later unquoted `}` closes with a `,` or `..` between
/// counts.
pub(super) fn brace_expansion(raw: &str) -> bool {
    let (mut single, mut double) = (false, false);
    let mut opens: Vec<String> = Vec::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '\\' if !single => {
                chars.next();
            }
            '{' if !single && !double => opens.push(String::new()),
            '}' if !single && !double => {
                if let Some(inside) = opens.pop() {
                    if inside.contains(',') || inside.contains("..") {
                        return true;
                    }
                    if let Some(outer) = opens.last_mut() {
                        outer.push_str(&inside);
                    }
                }
            }
            c if !single && !double => {
                if let Some(inside) = opens.last_mut() {
                    inside.push(c);
                }
            }
            _ => {}
        }
    }
    false
}

/// The byte offsets of `cmd` expansions delimited by `mark` (`%NAME%`, `!NAME!`): a pair with
/// at least one character between and no space; `%%` is a literal percent sign.
fn cmd_variables(raw: &str, mark: char) -> Vec<usize> {
    let mut found = Vec::new();
    let mut rest = raw
        .char_indices()
        .filter(|(_, c)| *c == mark)
        .map(|(at, _)| at);
    while let Some(open) = rest.next() {
        let Some(close) = rest.next() else {
            // A lone `%1` or `%~dp0` argument reference expands too.
            if mark == '%' && raw[open + 1..].starts_with(|c: char| c.is_ascii_digit() || c == '~')
            {
                found.push(open);
            }
            break;
        };
        let inside = &raw[open + 1..close];
        if !inside.is_empty() && !inside.contains(char::is_whitespace) {
            found.push(open);
        }
    }
    found
}

/// Whether `line` holds an unquoted escaped caret (`^^`), which one round of `cmd` turns into
/// a caret for the next round to read.
pub(super) fn nested_caret(line: &str) -> bool {
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '^' if !quoted && chars.next() == Some('^') => return true,
            _ => {}
        }
    }
    false
}

/// Whether a path names a file by an alias the screen cannot compare: an NTFS stream or index
/// suffix (`.git::$INDEX_ALLOCATION`, `x:$DATA`), or a short 8.3 name (`GIT~1\config`) in a
/// word that is plainly a path (it holds a separator, so a revision such as `HEAD~1` is not).
pub(super) fn alias_form(word: &str) -> bool {
    if word.contains(":$") {
        return true;
    }
    word.contains(['/', '\\']) && word.split(['/', '\\']).any(short_name)
}

/// A short 8.3 name: up to six characters, `~`, digits, and an extension of up to three.
fn short_name(part: &str) -> bool {
    let (base, extension) = part.rsplit_once('.').unwrap_or((part, ""));
    let Some((stem, number)) = base.split_once('~') else {
        return false;
    };
    (1..=6).contains(&stem.len())
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && extension.len() <= 3
}

/// What `normalise_path_for` does off Windows, written a second time over bytes. The P4 proof runs it
/// in place of the function, whose `format!` calls Kani cannot get through; the test here compares
/// the two on every path the proof covers, and `scripts/ci/kani-mutants.sh` runs it too.
#[cfg(any(kani, test))]
mod folding {
    pub(super) fn is_separator(byte: u8) -> bool {
        matches!(byte, b'/' | b'\\')
    }

    /// A folded path: at most two bytes for a drive, and one more than the path's own.
    pub(super) struct Folded {
        pub(super) bytes: [u8; 8],
        pub(super) length: usize,
    }

    impl Folded {
        fn push(&mut self, byte: u8) {
            self.bytes[self.length] = byte;
            self.length += 1;
        }
    }

    /// `normalise_path_for`'s reference off Windows, for a path without spaces: `/` between
    /// segments, `a:` spelt `/a`, and `.`, `..` and empty segments folded away.
    pub(super) fn folded(path: &[u8]) -> Folded {
        let mut out = Folded {
            bytes: [0; 8],
            length: 0,
        };
        let drive = path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':';
        if drive {
            out.push(b'/');
            out.push(path[0].to_ascii_lowercase());
        }
        let absolute = drive || (!path.is_empty() && is_separator(path[0]));
        let root = out.length;
        // Where each segment that `..` can remove starts, with the `/` before it.
        let mut names = [0_usize; 4];
        let mut depth = 0;
        let mut segment = root;
        let first = if drive { 2 } else { 0 };
        for at in first..=path.len() {
            let slash = absolute || segment > root;
            if at < path.len() && !is_separator(path[at]) {
                if slash && out.length == segment {
                    out.push(b'/');
                }
                out.push(path[at]);
                continue;
            }
            let start = if slash { segment + 1 } else { segment };
            let length = out.length.saturating_sub(start);
            if length == 1 && out.bytes[start] == b'.' {
                out.length = segment;
            } else if length == 2 && out.bytes[start] == b'.' && out.bytes[start + 1] == b'.' {
                if depth > 0 {
                    depth -= 1;
                    out.length = names[depth];
                } else if absolute {
                    out.length = segment;
                }
            } else if length > 0 {
                names[depth] = segment;
                depth += 1;
            }
            segment = out.length;
        }
        if absolute && out.length == root {
            out.push(b'/');
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::folded;
        use crate::rules::normalise_path_for;

        #[test]
        fn every_short_path_is_folded_as_the_reference_does() {
            let mut paths = vec![String::new()];
            let mut next = 0;
            while next < paths.len() {
                let path = paths[next].clone();
                next += 1;
                let reference = folded(path.as_bytes());
                assert_eq!(
                    normalise_path_for(&path, false).as_bytes(),
                    &reference.bytes[..reference.length],
                    "{path:?}"
                );
                let longer = ['/', '\\', '.', ':', 'a', 'b', '©'].map(|c| format!("{path}{c}"));
                paths.extend(longer.into_iter().filter(|path| path.len() <= 5));
            }
            assert!(paths.len() > 9_000, "{} paths", paths.len());
        }
    }
}

/// Kani proofs of this module's functions and of the folder check a path goes through.
///
/// Each harness covers every string of at most `N` bytes over the characters its function gives a
/// meaning to, one letter or digit, and `©` (two bytes, so a slice inside a character is caught).
/// Longer strings and other characters are left to the property tests. An unwinding bound that is
/// too low fails the harness, so no input within `N` is skipped silently.
///
/// Some functions are proven in two steps, because Kani runs out of time on both at once: a harness
/// shows that the inner function equals a reference (or returns what the next step assumes), and
/// the harness of the outer one runs that reference in its place. Three searches of the standard
/// library (`memchr`, `memrchr`, the vectorised substring search) are replaced by plain loops, and
/// some allocations by ones of a constant size, so they are trusted, not proven. Most harnesses also skip the standard library's UTF-8 check of
/// the generated text; the P1 and `short_name` harnesses keep it, and fail on text that is not.
///
/// Windows is excluded: Kani has no Windows build, so `kani.yml` runs on Linux only and the
/// Windows branches of path normalisation (`cfg!(windows)`) are not proven here.
///
/// `scripts/ci/kani-mutants.sh` runs them, checks that every `cover!` is reachable, and checks
/// that each harness fails on a mutant of the function it is about. A harness added here needs a
/// row in that script.
#[cfg(kani)]
mod proofs {
    use std::borrow::Cow;
    use std::path::{Path, PathBuf};
    use std::str::Utf8Error;

    use super::folding::{folded, is_separator};
    use super::{
        alias_form, brace_expansion, cmd_variables, known_at, nested_caret, posix_variables,
        short_name, unquoted_wildcard,
    };
    use crate::auto_scope::{Folders, Scope, words};

    /// The two bytes of `©`.
    const LEAD: u8 = 0xC2;
    const TAIL: u8 = 0xA9;

    /// A string of at most `N` bytes.
    struct Text<const N: usize> {
        bytes: [u8; N],
        length: usize,
    }

    impl<const N: usize> Text<N> {
        /// Any string over `©` and the ASCII characters `allowed` accepts.
        fn any(allowed: impl Fn(u8) -> bool) -> Self {
            let bytes: [u8; N] = kani::any();
            let length: usize = kani::any();
            kani::assume(length <= N);
            let mut in_letter = false;
            for at in 0..N {
                let byte = bytes[at];
                kani::assume(if in_letter {
                    byte == TAIL
                } else {
                    byte == LEAD || allowed(byte)
                });
                in_letter = byte == LEAD;
                kani::assume(!in_letter || at + 1 != length);
            }
            Text { bytes, length }
        }

        fn is(&self, text: &[u8; N]) -> bool {
            self.length == N && self.bytes == *text
        }

        fn holds_at(&self, at: usize, byte: u8) -> bool {
            at < self.length && self.bytes[at] == byte
        }

        fn as_bytes(&self) -> &[u8] {
            &self.bytes[..self.length]
        }

        fn as_str(&self) -> &str {
            match std::str::from_utf8(self.as_bytes()) {
                Ok(text) => text,
                Err(_) => unreachable!("only whole characters are generated"),
            }
        }
    }

    /// `memchr` as a plain loop: in blocks, so that a proof about four bytes can search the
    /// screen's own lists of characters without a higher unwinding bound.
    fn first_byte(byte: u8, text: &[u8]) -> Option<usize> {
        for block in 0..4 {
            for offset in 0..4 {
                let at = block * 4 + offset;
                if at >= text.len() {
                    return None;
                }
                if text[at] == byte {
                    return Some(at);
                }
            }
        }
        unreachable!("no text here has more than 15 bytes")
    }

    /// `memrchr` as a plain loop.
    fn last_byte(byte: u8, text: &[u8]) -> Option<usize> {
        let mut found = None;
        for block in 0..4 {
            for offset in 0..4 {
                let at = block * 4 + offset;
                if at >= text.len() {
                    return found;
                }
                if text[at] == byte {
                    found = Some(at);
                }
            }
        }
        unreachable!("no text here has more than 15 bytes")
    }

    /// The vectorised substring search as a plain loop, for the two-byte needles used here. It has
    /// always an answer, so the fallback search behind it is never needed (`never_searched`).
    fn holds_pair(needle: &str, haystack: &str) -> Option<bool> {
        let (needle, haystack) = (needle.as_bytes(), haystack.as_bytes());
        assert!(needle.len() == 2 && haystack.len() < 16);
        let mut found = false;
        for block in 0..4 {
            for offset in 0..4 {
                let at = block * 4 + offset;
                found |= at + 1 < haystack.len()
                    && haystack[at] == needle[0]
                    && haystack[at + 1] == needle[1];
            }
        }
        Some(found)
    }

    /// A step in setting up the fallback substring search. Kani follows that search although it is
    /// never needed; it stops here, and a proof that did need it would fail.
    fn never_searched(_needle: &[u8], _order_greater: bool) -> (usize, usize) {
        unreachable!("the plain loop answers every search")
    }

    /// `str::contains` for a character, as a plain loop. Not for `©` in a text that holds one.
    fn holds_char(character: char, text: &str) -> bool {
        let text = text.as_bytes();
        assert!(text.len() < 16);
        let mut found = false;
        for block in 0..4 {
            for offset in 0..4 {
                let at = block * 4 + offset;
                if at < text.len() {
                    assert!(character.is_ascii() || text[at].is_ascii());
                    found |= u32::from(text[at]) == u32::from(character);
                }
            }
        }
        found
    }

    /// `Vec::new` with room for all that a proof here pushes, so that no allocation has a size that
    /// depends on the input: Kani runs out of memory on those. `never_grown` checks the room.
    fn roomy<T>() -> Vec<T> {
        Vec::with_capacity(8)
    }

    /// A step that only a growing `Vec` takes.
    fn never_grown(_size: usize) -> usize {
        unreachable!("`roomy` leaves room for every item")
    }

    /// The UTF-8 check, for text that `Text::any` made of whole characters.
    fn is_whole(_text: &[u8]) -> Result<(), Utf8Error> {
        Ok(())
    }

    /// `String::from_utf8_lossy`, for text that `Text::any` made of whole characters.
    fn whole_text(text: &[u8]) -> Cow<'_, str> {
        match std::str::from_utf8(text) {
            Ok(text) => Cow::Borrowed(text),
            Err(_) => unreachable!("only whole characters are generated"),
        }
    }

    /// P1's reference: two carets side by side, the first outside quotes. A quote opens or closes
    /// quoting unless a caret outside quotes stands before it.
    fn has_unquoted_double_caret<const N: usize>(line: &Text<N>) -> bool {
        let mut quoted = false;
        let mut after_open_caret = false;
        let mut found = false;
        for at in 0..N {
            if at >= line.length {
                break;
            }
            let caret = line.bytes[at] == b'^';
            found |= caret && after_open_caret;
            if line.bytes[at] == b'"' && !after_open_caret {
                quoted = !quoted;
            }
            after_open_caret = caret && !quoted;
        }
        found
    }

    /// How far a path segment has been read as an 8.3 name.
    #[derive(Clone, Copy)]
    enum Part {
        Stem { length: usize, dotted: bool },
        Number { digits: usize, dotted: bool },
        Extension { length: usize },
        Other,
    }

    impl Part {
        const START: Part = Part::Stem {
            length: 0,
            dotted: false,
        };

        fn read(self, byte: u8) -> Part {
            match (self, byte) {
                (Part::Stem { length, dotted }, b'~') if (1..=6).contains(&length) => {
                    Part::Number { digits: 0, dotted }
                }
                (Part::Stem { .. }, b'~') => Part::Other,
                (Part::Stem { length, dotted }, _) => Part::Stem {
                    length: length + 1,
                    dotted: dotted || byte == b'.',
                },
                (Part::Number { digits, dotted }, b'0'..=b'9') => Part::Number {
                    digits: digits + 1,
                    dotted,
                },
                (Part::Number { digits, .. }, b'.') if digits > 0 => Part::Extension { length: 0 },
                (Part::Extension { length }, _) if length < 3 && byte != b'.' => {
                    Part::Extension { length: length + 1 }
                }
                _ => Part::Other,
            }
        }

        /// The last dot starts the extension, so a name with a dot only in its stem is no 8.3 name.
        fn is_short_name(self) -> bool {
            match self {
                Part::Number { digits, dotted } => digits > 0 && !dotted,
                Part::Extension { .. } => true,
                Part::Stem { .. } | Part::Other => false,
            }
        }
    }

    /// `short_name`'s reference.
    fn is_short_name(part: &str) -> bool {
        let mut read = Part::START;
        for byte in part.as_bytes() {
            read = read.read(*byte);
        }
        read.is_short_name()
    }

    /// P3's reference: a `:$`, or a separator and a segment that is an 8.3 name.
    fn names_an_alias<const N: usize>(word: &Text<N>) -> bool {
        let (mut stream, mut separated, mut short) = (false, false, false);
        let mut part = Part::START;
        for at in 0..N {
            if at >= word.length {
                break;
            }
            let byte = word.bytes[at];
            stream |= byte == b'$' && at > 0 && word.bytes[at - 1] == b':';
            if is_separator(byte) {
                separated = true;
                short |= part.is_short_name();
                part = Part::START;
            } else {
                part = part.read(byte);
            }
        }
        stream || (separated && (short || part.is_short_name()))
    }

    /// `normalise_path_for` by its reference.
    fn normalised_by_reference(path: &str, windows: bool) -> String {
        assert!(!windows, "the reference is for paths off Windows");
        let normal = folded(path.as_bytes());
        let mut bytes = normal.bytes.to_vec();
        bytes.truncate(normal.length);
        match String::from_utf8(bytes) {
            Ok(normal) => normal,
            Err(_) => unreachable!("whole characters stay whole"),
        }
    }

    /// `to_vec` for at most eight items, in an allocation whose size does not depend on the input:
    /// Kani runs out of memory on several that do.
    fn copied<T: Clone>(items: &[T]) -> Vec<T> {
        assert!(items.len() <= 8);
        let Some(first) = items.first() else {
            return Vec::new();
        };
        let mut copy = vec![first.clone(); 8];
        for block in 0..2 {
            for offset in 0..4 {
                let at = block * 4 + offset;
                if at < items.len() {
                    copy[at] = items[at].clone();
                }
            }
        }
        copy.truncate(items.len());
        copy
    }

    /// P4's reference: whether an absolute path without spaces is `/a` or lies below it once `.`,
    /// `..` and empty segments are folded away. `a:` is the drive spelling of `/a`.
    fn is_in_folder_a(path: &[u8]) -> bool {
        if path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':' {
            return path[0] == b'a';
        }
        if path.is_empty() || !is_separator(path[0]) {
            return false;
        }
        let (mut depth, mut top_is_a) = (0_usize, false);
        let mut start = 0;
        for at in 0..=path.len() {
            if at < path.len() && !is_separator(path[at]) {
                continue;
            }
            match &path[start..at] {
                [] | [b'.'] => {}
                [b'.', b'.'] => depth = depth.saturating_sub(1),
                name => {
                    depth += 1;
                    if depth == 1 {
                        top_is_a = matches!(name, [b'a']);
                    }
                }
            }
            start = at + 1;
        }
        depth > 0 && top_is_a
    }

    /// P1, and `nested_caret` does not panic.
    #[kani::proof]
    #[kani::unwind(8)]
    fn p1_nested_caret_is_an_unquoted_double_caret() {
        let line = Text::<6>::any(|byte| matches!(byte, b'^' | b'"' | b'a'));
        let nested = nested_caret(line.as_str());
        assert_eq!(nested, has_unquoted_double_caret(&line));
        kani::cover!(nested, "a nested caret is found");
        kani::cover!(!nested && line.is(b"\"^^\"aa"), "a quoted one is not");
    }

    /// P3 for one segment of a path, and `short_name` does not panic.
    #[kani::proof]
    #[kani::unwind(7)]
    #[kani::stub(core::slice::memchr::memchr, first_byte)]
    #[kani::stub(core::slice::memchr::memrchr, last_byte)]
    fn p3_short_name_is_an_8_3_name() {
        let part = Text::<5>::any(|byte| matches!(byte, b':' | b'$' | b'.' | b'~' | b'1' | b'a'));
        let short = short_name(part.as_str());
        assert_eq!(short, is_short_name(part.as_str()));
        kani::cover!(short && part.is(b"a~1.a"), "a short name is found");
        kani::cover!(!short && part.length == 5, "a plain name is not one");
    }

    /// P3, and `alias_form` does not panic. The segments are read by `short_name`'s reference.
    #[kani::proof]
    #[kani::unwind(6)]
    #[kani::stub(crate::auto_scope::forms::short_name, is_short_name)]
    #[kani::stub(core::slice::memchr::memchr, first_byte)]
    #[kani::stub(core::str::pattern::simd_contains, holds_pair)]
    #[kani::stub(core::str::pattern::TwoWaySearcher::maximal_suffix, never_searched)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    fn p3_alias_form_is_a_stream_or_a_short_name() {
        let word = Text::<4>::any(|byte| {
            matches!(byte, b':' | b'$' | b'/' | b'\\' | b'.' | b'~' | b'1' | b'a')
        });
        let alias = alias_form(word.as_str());
        assert_eq!(alias, names_an_alias(&word));
        kani::cover!(alias && word.is(b"a:$a"), "a stream suffix is found");
        kani::cover!(alias && word.is(b"/a~1"), "a short name is found");
        kani::cover!(!alias && word.length == 4, "a plain word is not an alias");
    }

    /// Counts every name as a short one.
    fn always_short(_part: &str) -> bool {
        true
    }

    /// P3 for a git revision, which no separator makes a path: it is no alias even if
    /// every name counted as short.
    #[kani::proof]
    #[kani::unwind(8)]
    #[kani::stub(crate::auto_scope::forms::short_name, always_short)]
    #[kani::stub(core::str::pattern::simd_contains, holds_pair)]
    #[kani::stub(core::str::pattern::TwoWaySearcher::maximal_suffix, never_searched)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    fn p3_a_revision_is_not_an_alias() {
        let digit: u8 = kani::any();
        kani::assume(digit.is_ascii_digit());
        let bytes = [b'H', b'E', b'A', b'D', b'~', digit];
        let revision = Text { bytes, length: 6 };
        assert!(!alias_form(revision.as_str()));
        kani::cover!(digit == b'1', "HEAD~1 is checked");
    }

    /// Assumes no word is an alias, so more paths reach the folder check than in use.
    fn never_an_alias(_word: &str) -> bool {
        false
    }

    /// P4: the folder check lets a path through only if it is the working folder or below it. The
    /// path is folded by `normalise_path_for`'s reference (see `folding`).
    #[kani::proof]
    #[kani::unwind(8)]
    #[kani::stub(crate::auto_scope::forms::alias_form, never_an_alias)]
    #[kani::stub(crate::rules::paths::normalise_path_for, normalised_by_reference)]
    #[kani::stub(alloc::string::String::from_utf8_lossy, whole_text)]
    #[kani::stub(<[u8]>::to_vec, copied)]
    #[kani::stub(core::slice::memchr::memchr, first_byte)]
    #[kani::stub(core::slice::memchr::memrchr, last_byte)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    fn p4_a_path_let_through_is_in_the_folder() {
        let scope = Scope {
            folders: Folders::new([Path::new("/a")], false),
            cwd: PathBuf::new(),
            home: None,
            local: false,
        };
        let path = Text::<5>::any(|byte| matches!(byte, b'/' | b'\\' | b'.' | b':' | b'a' | b'b'));
        let passed = words::check_path(path.as_str(), &scope).is_ok();
        assert!(!passed || is_in_folder_a(path.as_bytes()));
        kani::cover!(passed && path.length == 5, "a path below the folder passes");
        kani::cover!(
            !passed && path.is(b"/a/.."),
            "a path that climbs out does not"
        );
    }

    /// `unquoted_wildcard` does not panic.
    #[kani::proof]
    #[kani::unwind(7)]
    fn unquoted_wildcard_does_not_panic() {
        let word =
            Text::<5>::any(|byte| matches!(byte, b'\'' | b'"' | b'\\' | b'*' | b'?' | b'[' | b'a'));
        let posix: bool = kani::any();
        let wildcard = unquoted_wildcard(word.as_str(), posix);
        kani::cover!(wildcard && posix, "a wildcard is found as sh reads it");
        kani::cover!(wildcard && !posix, "a wildcard is found as cmd reads it");
        kani::cover!(!wildcard && word.length == 5, "a plain word has none");
    }

    /// `brace_expansion` does not panic.
    #[kani::proof]
    #[kani::unwind(5)]
    #[kani::stub(core::slice::memchr::memchr, first_byte)]
    #[kani::stub(core::str::pattern::simd_contains, holds_pair)]
    #[kani::stub(core::str::pattern::TwoWaySearcher::maximal_suffix, never_searched)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    #[kani::stub(alloc::vec::Vec::new, roomy)]
    #[kani::stub(alloc::raw_vec::min_non_zero_cap, never_grown)]
    fn brace_expansion_does_not_panic() {
        let word =
            Text::<4>::any(|byte| matches!(byte, b'\'' | b'"' | b'\\' | b'{' | b'}' | b',' | b'.'));
        let expands = brace_expansion(word.as_str());
        kani::cover!(expands && word.is(b"{..}"), "a range is found");
        kani::cover!(!expands && word.length == 4, "a word without one is not");
    }

    // `unknown_variable` only passes an offset from one of the two finders to `known_at`, so the
    // three harnesses below cover it: the finders return offsets of a mark, and `known_at` does
    // not panic at one.

    /// `posix_variables` does not panic and returns offsets of a `$`.
    #[kani::proof]
    #[kani::unwind(5)]
    #[kani::stub(<char as core::str::pattern::Pattern>::is_contained_in, holds_char)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    #[kani::stub(alloc::vec::Vec::new, roomy)]
    #[kani::stub(alloc::raw_vec::min_non_zero_cap, never_grown)]
    fn posix_variables_are_offsets_of_a_dollar() {
        let word =
            Text::<3>::any(|byte| matches!(byte, b'\'' | b'"' | b'\\' | b'$' | b'{' | b'/' | b'a'));
        let found = posix_variables(word.as_str());
        assert!(found.iter().all(|at| word.holds_at(*at, b'$')));
        kani::cover!(found.len() == 2, "two variables are found");
        kani::cover!(
            found.is_empty() && word.is(b"'$'"),
            "a quoted one is not a variable"
        );
    }

    /// `cmd_variables` does not panic and returns offsets of its mark.
    #[kani::proof]
    #[kani::unwind(5)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    #[kani::stub(alloc::vec::Vec::new, roomy)]
    #[kani::stub(alloc::raw_vec::min_non_zero_cap, never_grown)]
    fn cmd_variables_are_offsets_of_the_mark() {
        let word =
            Text::<3>::any(|byte| matches!(byte, b'%' | b'!' | b'~' | b' ' | b'1' | b'c' | b'd'));
        let percent: bool = kani::any();
        let mark = if percent { b'%' } else { b'!' };
        let found = cmd_variables(word.as_str(), char::from(mark));
        assert!(found.iter().all(|at| word.holds_at(*at, mark)));
        kani::cover!(found.len() == 1 && word.is(b"%c%"), "a variable is found");
        kani::cover!(
            found.is_empty() && word.length == 3,
            "a plain word has none"
        );
    }

    /// `known_at` does not panic at the offset of a mark.
    #[kani::proof]
    #[kani::unwind(10)]
    #[kani::stub(core::str::validations::run_utf8_validation, is_whole)]
    fn known_at_does_not_panic_at_a_mark() {
        let word = Text::<4>::any(|byte| {
            matches!(byte, b'\'' | b'"' | b'$' | b'%' | b'!' | b'/' | b'c' | b'd')
        });
        let start: usize = kani::any();
        kani::assume(
            [b'$', b'%', b'!']
                .iter()
                .any(|mark| word.holds_at(start, *mark)),
        );
        let known = known_at(word.as_str(), start);
        kani::cover!(known && word.is(b"%cd%"), "a known one is resolved");
        kani::cover!(!known && word.length == 4, "another is not");
    }
}
