//! Whether `edit_file` or `write_file` left a file with broken syntax it did not have before:
//! brackets, strings and comments that do not close. It reads the two texts it is given and
//! nothing else, and its line is made of fixed words, a line number and a bracket or literal
//! kind, never of the file's content.

/// Largest text, in bytes, that is checked.
const MAX_BYTES: usize = 512 * 1024;
/// A longer line marks a minified or generated file.
const MAX_LINE_BYTES: usize = 5000;
/// Folders whose files are built or fetched, not written.
const GENERATED_FOLDERS: [&str; 4] = ["node_modules", "target", "dist", "vendor"];
/// Words after which a `/` in a script starts a regular expression, not a division.
const BEFORE_REGEX: [&[u8]; 14] = [
    b"return",
    b"typeof",
    b"case",
    b"of",
    b"in",
    b"delete",
    b"void",
    b"throw",
    b"new",
    b"yield",
    b"await",
    b"else",
    b"do",
    b"instanceof",
];
/// Bytes after which a `/` in JSX is code, so it cannot be a tag's or a path's in the text.
const CODE_BEFORE_REGEX: &[u8] = b"(,=:[!&|?{;";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    Script,
    /// A script with JSX: only braces are counted, since text between tags may hold the rest.
    Jsx,
    Python,
    Json,
    Toml,
}

#[derive(Clone, Copy)]
enum Problem {
    Unclosed {
        open: u8,
        line: usize,
    },
    Unopened {
        close: u8,
        line: usize,
    },
    Mismatched {
        close: u8,
        line: usize,
        open: u8,
        opened: usize,
    },
    Literal {
        kind: &'static str,
        missing: &'static str,
        line: usize,
    },
}

/// The line to add to a result when `after` has a problem that `before` did not. `before` is
/// empty for a new file. No line for an unknown language, a huge or generated file, or a file
/// that was already broken.
pub(crate) fn syntax_note(path: &str, before: &str, after: &str) -> Option<String> {
    let language = language(path, before, after)?;
    if skipped(path, before) || skipped(path, after) || problem(language, before).is_some() {
        return None;
    }
    problem(language, after).map(describe)
}

/// The problem to report for `text`, if any. Nothing tells the text between JSX tags from code
/// for certain, so a JSX problem counts only when the plain reading finds one too.
fn problem(language: Language, text: &str) -> Option<Problem> {
    let found = scan(language, text, false)?;
    (language != Language::Jsx || scan(language, text, true).is_some()).then_some(found)
}

fn language(path: &str, before: &str, after: &str) -> Option<Language> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (_, extension) = name.rsplit_once('.')?;
    let tags = |text: &str| text.contains("</") || text.contains("/>");
    Some(match extension.to_ascii_lowercase().as_str() {
        "rs" => Language::Rust,
        "ts" | "mts" | "cts" => Language::Script,
        "tsx" | "jsx" => Language::Jsx,
        "js" | "mjs" | "cjs" if tags(before) || tags(after) => Language::Jsx,
        "js" | "mjs" | "cjs" => Language::Script,
        "py" | "pyi" => Language::Python,
        "json" => Language::Json,
        "toml" => Language::Toml,
        _ => return None,
    })
}

fn skipped(path: &str, text: &str) -> bool {
    let mut parts = path.rsplit(['/', '\\']);
    let name = parts.next().unwrap_or(path);
    name.ends_with(".min.js")
        || name == "package-lock.json"
        || parts.any(|part| GENERATED_FOLDERS.contains(&part))
        || text.len() > MAX_BYTES
        || text.lines().any(|line| line.len() > MAX_LINE_BYTES)
        || text
            .lines()
            .take(5)
            .any(|line| line.contains("@generated") || line.contains("DO NOT EDIT"))
}

fn closer(open: u8) -> char {
    match open {
        b'(' => ')',
        b'[' => ']',
        _ => '}',
    }
}

fn opener(close: u8) -> u8 {
    match close {
        b')' => b'(',
        b']' => b'[',
        _ => b'{',
    }
}

fn describe(problem: Problem) -> String {
    let what = match problem {
        Problem::Unclosed { open, line } => format!(
            "the `{}` on line {line} without its closing `{}`",
            char::from(open),
            closer(open)
        ),
        Problem::Unopened { close, line } => format!(
            "a `{}` on line {line} with no opening `{}`",
            char::from(close),
            char::from(opener(close))
        ),
        Problem::Mismatched {
            close,
            line,
            open,
            opened,
        } => format!(
            "a `{}` on line {line} where `{}` was expected for the `{}` on line {opened}",
            char::from(close),
            closer(open),
            char::from(open)
        ),
        Problem::Literal {
            kind,
            missing,
            line,
        } => format!("the {kind} opened on line {line} without its closing {missing}"),
    };
    format!("syntax check: this change left {what}")
}

struct Open {
    byte: u8,
    line: usize,
    /// The indentation of the line it is on.
    indent: usize,
    /// For the `${` of a template literal, the line the literal started on.
    template: Option<usize>,
}

struct Scanner<'a> {
    language: Language,
    text: &'a [u8],
    at: usize,
    line: usize,
    line_start: usize,
    indent: usize,
    open: Vec<Open>,
    /// The first opener closed by a less indented line: the likely one to have lost its own
    /// closer, when something stays open at the end.
    suspect: Option<(u8, usize)>,
    /// Whether the last token was a value, after which `/` divides.
    after_value: bool,
    /// The second reading of JSX: every quote is text and no `/` starts a regular expression.
    plain: bool,
}

/// The first problem of `text`, if any.
fn scan(language: Language, text: &str, plain: bool) -> Option<Problem> {
    let mut scanner = Scanner {
        language,
        text: text.as_bytes(),
        at: 0,
        line: 1,
        line_start: 0,
        indent: 0,
        open: Vec::new(),
        suspect: None,
        after_value: false,
        plain,
    };
    scanner.indent = scanner.indentation();
    while let Some(byte) = scanner.peek(0) {
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            scanner.bump();
        } else if let Some(problem) = scanner.token(byte) {
            return Some(problem);
        }
    }
    let top = scanner.open.last()?;
    let line = match scanner.suspect {
        Some((byte, line)) if byte == top.byte => line,
        _ => top.line,
    };
    Some(Problem::Unclosed {
        open: top.byte,
        line,
    })
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80
}

impl Scanner<'_> {
    fn peek(&self, ahead: usize) -> Option<u8> {
        self.text.get(self.at + ahead).copied()
    }

    fn previous(&self) -> Option<u8> {
        self.at
            .checked_sub(1)
            .and_then(|at| self.text.get(at))
            .copied()
    }

    fn indentation(&self) -> usize {
        self.text
            .iter()
            .skip(self.line_start)
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count()
    }

    /// One byte on, counting lines.
    fn bump(&mut self) {
        let newline = self.peek(0) == Some(b'\n');
        self.at += 1;
        if newline {
            self.line += 1;
            self.line_start = self.at;
            self.indent = self.indentation();
        }
    }

    fn skip(&mut self, count: usize) {
        for _ in 0..count {
            self.bump();
        }
    }

    fn starts(&self, pattern: &[u8]) -> bool {
        self.text
            .get(self.at..)
            .is_some_and(|rest| rest.starts_with(pattern))
    }

    fn line_comment(&mut self) {
        while self.peek(0).is_some_and(|byte| byte != b'\n') {
            self.bump();
        }
    }

    /// Rust nests block comments; the other languages do not.
    fn block_comment(&mut self) -> Option<Problem> {
        let line = self.line;
        let mut depth = 0usize;
        while self.peek(0).is_some() {
            if self.starts(b"/*") && (depth == 0 || self.language == Language::Rust) {
                depth += 1;
                self.skip(2);
            } else if self.starts(b"*/") {
                depth = depth.saturating_sub(1);
                self.skip(2);
                if depth == 0 {
                    return None;
                }
            } else {
                self.bump();
            }
        }
        Some(Problem::Literal {
            kind: "block comment",
            missing: "`*/`",
            line,
        })
    }

    /// Consumes a literal up to `end`, which starts after its opening mark. False when the
    /// text, or for a `single_line` literal the line, stops first.
    fn until(&mut self, end: &[u8], escapes: bool, single_line: bool) -> bool {
        while let Some(byte) = self.peek(0) {
            if escapes && byte == b'\\' {
                // A backslash before CRLF continues the line, so both bytes go with it.
                self.skip(if self.starts(b"\\\r\n") { 3 } else { 2 });
            } else if self.starts(end) {
                self.skip(end.len());
                return true;
            } else if single_line && byte == b'\n' {
                return false;
            } else {
                self.bump();
            }
        }
        false
    }

    fn quoted(&mut self, quote: u8) -> Option<Problem> {
        let line = self.line;
        let python_like = matches!(self.language, Language::Python | Language::Toml);
        let triple = [quote; 3];
        let (closed, kind) = if python_like && self.starts(&triple) {
            self.skip(3);
            let escapes = self.language == Language::Python || quote == b'"';
            (self.until(&triple, escapes, false), "triple-quoted string")
        } else {
            let escapes = !(self.language == Language::Toml && quote == b'\'');
            let single_line = self.language != Language::Rust;
            self.bump();
            (self.until(&[quote], escapes, single_line), "string")
        };
        (!closed).then_some(Problem::Literal {
            kind,
            missing: "quote",
            line,
        })
    }

    /// In JSX a quote in the text between tags is an apostrophe, not a string.
    fn jsx_quote(&mut self, quote: u8) {
        // Code never puts a string right after these; the `>` of `=>` is not a tag's.
        let apostrophe = self.plain
            || self.previous().is_some_and(|byte| match byte {
                b'}' | b')' | b']' | b'.' | b'%' | b'"' => true,
                b'>' => !self
                    .text
                    .get(..self.at)
                    .unwrap_or_default()
                    .ends_with(b"=>"),
                _ => is_word(byte),
            });
        let saved = (self.at, self.line, self.line_start, self.indent);
        self.bump();
        if apostrophe || !self.until(&[quote], true, true) {
            (self.at, self.line, self.line_start, self.indent) = saved;
            self.bump();
        }
    }

    /// The text of a template literal, up to its end or the next `${`.
    fn template(&mut self, started: usize) -> Option<Problem> {
        while let Some(byte) = self.peek(0) {
            if byte == b'\\' {
                self.skip(2);
            } else if byte == b'`' {
                self.bump();
                self.after_value = true;
                return None;
            } else if self.starts(b"${") {
                self.skip(2);
                self.open.push(Open {
                    byte: b'{',
                    line: self.line,
                    indent: self.indent,
                    template: Some(started),
                });
                self.after_value = false;
                return None;
            } else {
                self.bump();
            }
        }
        Some(Problem::Literal {
            kind: "template literal",
            missing: "backtick",
            line: started,
        })
    }

    /// A Rust `'`: a character literal, or else a lifetime or label.
    fn rust_quote(&mut self) {
        match self.peek(1) {
            Some(b'\\') => {
                self.bump();
                while let Some(byte) = self.peek(0) {
                    if byte == b'\n' {
                        break;
                    }
                    self.skip(if byte == b'\\' { 2 } else { 1 });
                    if byte == b'\'' {
                        break;
                    }
                }
            }
            Some(first) => {
                let length = match first {
                    0..=0x7f => 1,
                    0xf0.. => 4,
                    0xe0.. => 3,
                    _ => 2,
                };
                let is_char = self.peek(1 + length) == Some(b'\'');
                self.skip(if is_char { 2 + length } else { 1 });
            }
            None => self.bump(),
        }
    }

    /// `r"..."`, `br#"..."#` and the like, when one starts here.
    fn raw_string(&mut self) -> Option<Option<Problem>> {
        if self.previous().is_some_and(is_word) {
            return None;
        }
        let r = usize::from(matches!(self.peek(0), Some(b'b' | b'c')));
        if self.peek(r) != Some(b'r') {
            return None;
        }
        let mut hashes = 0;
        while self.peek(r + 1 + hashes) == Some(b'#') {
            hashes += 1;
        }
        if self.peek(r + 1 + hashes) != Some(b'"') {
            return None;
        }
        let line = self.line;
        self.skip(r + hashes + 2);
        let mut end = vec![b'"'];
        end.resize(hashes + 1, b'#');
        let closed = self.until(&end, false, false);
        Some((!closed).then_some(Problem::Literal {
            kind: "raw string",
            missing: "quote",
            line,
        }))
    }

    /// The text before this place, without the white space that ends it.
    fn before(&self) -> &[u8] {
        self.text
            .get(..self.at)
            .unwrap_or_default()
            .trim_ascii_end()
    }

    /// Whether the text before is one that only code puts before a `/`.
    fn follows_code(&self) -> bool {
        let before = self.before();
        before.ends_with(b"=>")
            || before
                .last()
                .is_none_or(|byte| CODE_BEFORE_REGEX.contains(byte))
    }

    /// Consumes a regular expression that closes on this line, when one starts here.
    fn regex(&mut self) -> bool {
        if self.plain || self.after_value || self.previous() == Some(b'<') {
            return false;
        }
        // In JSX, unless code leads up to it, a `/` after `}`, a tag or punctuation is text or
        // a tag: only a keyword or a comment may stand before a regular expression there.
        let tags = self.language == Language::Jsx && !self.follows_code();
        if tags {
            let before = self.before();
            let code = before.ends_with(b"*/") || before.last().copied().is_some_and(is_word);
            // The `/` of `/>` belongs to a tag.
            if !code || self.peek(1) == Some(b'>') {
                return false;
            }
        }
        let mut ahead = 1;
        let mut class = false;
        while let Some(byte) = self.peek(ahead) {
            match byte {
                b'\n' => return false,
                b'\\' => ahead += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => {
                    let tag =
                        self.peek(ahead - 1) == Some(b'<') || self.peek(ahead + 1) == Some(b'>');
                    if tags && tag {
                        return false;
                    }
                    self.skip(ahead + 1);
                    return true;
                }
                _ => {}
            }
            ahead += 1;
        }
        false
    }

    fn word(&mut self) {
        let start = self.at;
        while self.peek(0).is_some_and(is_word) {
            self.bump();
        }
        let word = self.text.get(start..self.at).unwrap_or_default();
        self.after_value = !BEFORE_REGEX.contains(&word);
    }

    fn open_bracket(&mut self, byte: u8) {
        if self.language != Language::Jsx || byte == b'{' {
            self.open.push(Open {
                byte,
                line: self.line,
                indent: self.indent,
                template: None,
            });
        }
        self.after_value = false;
        self.bump();
    }

    fn close_bracket(&mut self, close: u8) -> Option<Problem> {
        self.after_value = close != b'}';
        if self.language == Language::Jsx && close != b'}' {
            self.bump();
            return None;
        }
        let line = self.line;
        let leading = self.at == self.line_start + self.indent;
        let Some(top) = self.open.pop() else {
            return Some(Problem::Unopened { close, line });
        };
        if top.byte != opener(close) {
            return Some(Problem::Mismatched {
                close,
                line,
                open: top.byte,
                opened: top.line,
            });
        }
        if leading && self.indent < top.indent && self.suspect.is_none() {
            self.suspect = Some((top.byte, top.line));
        }
        self.bump();
        top.template.and_then(|started| self.template(started))
    }

    /// Consumes what starts at `byte`, which is not white space.
    fn token(&mut self, byte: u8) -> Option<Problem> {
        use Language::{Json, Jsx, Python, Rust, Script, Toml};
        let language = self.language;
        let slashes = matches!(language, Rust | Script | Jsx | Json);
        let script = matches!(language, Script | Jsx);
        match byte {
            b'#' if matches!(language, Python | Toml) => self.line_comment(),
            // `://` is an address in the text between tags.
            b'/' if slashes
                && self.peek(1) == Some(b'/')
                && !(script && self.previous() == Some(b':')) =>
            {
                self.line_comment();
            }
            b'/' if slashes && self.peek(1) == Some(b'*') => return self.block_comment(),
            b'/' if script && self.regex() => self.after_value = true,
            b'\'' if language == Rust => {
                self.rust_quote();
                self.after_value = true;
            }
            b'"' | b'\'' => {
                self.after_value = true;
                if language == Jsx {
                    self.jsx_quote(byte);
                } else {
                    return self.quoted(byte);
                }
            }
            b'`' if script => {
                let line = self.line;
                self.bump();
                return self.template(line);
            }
            b'{' | b'(' | b'[' => self.open_bracket(byte),
            b'}' | b')' | b']' => return self.close_bracket(byte),
            b'r' | b'b' | b'c' if language == Rust => match self.raw_string() {
                Some(problem) => return problem,
                None => self.word(),
            },
            _ if is_word(byte) => self.word(),
            _ => {
                self.after_value = false;
                self.bump();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broken(path: &str, after: &str) -> Option<String> {
        syntax_note(path, "", after)
    }

    #[test]
    fn brackets_inside_literals_and_comments_are_not_counted() {
        let rust = "fn a<'x>(s: &'x str) -> char {\n    // }\n    /* { /* ( */ */\n    \
                    let _ = (\"}\", r#\"{\"#, br\"(\", '{', b'}', '\\'', '\u{e9}');\n    'l: loop \
                    { break 'l; }\n}\n";
        assert_eq!(broken("a.rs", rust), None);
        let script = "const a = /[{(]\\//g;\nconst b = `x ${ {c: `}`}.c } {`;\nif (x) { y = a / \
                      2 / 3; } // }\nreturn /\\)/.test(s);\n";
        assert_eq!(broken("a.ts", script), None);
        let jsx = "const A = () => (\n  <p>\n    Don't {name} stop 1) at http://x.test {more}\n  \
                   </p>\n);\n";
        assert_eq!(broken("a.tsx", jsx), None);
        let python = "a = '{'\nb = \"\"\"\n}\n\"\"\"\nc = f\"{a}\"  # (\n";
        assert_eq!(broken("a.py", python), None);
        let toml = "a = '\\'\nb = \"\"\"\n[\n\"\"\"\n# {\n[t]\nc = [1, { d = 2 }]\n";
        assert_eq!(broken("a.toml", toml), None);
        assert_eq!(broken("a.json", "// {\n{\"a\": \"}\\\"\"}\n"), None);
        for path in ["a.ts", "a.py"] {
            assert_eq!(broken(path, "s = 'a\\\r\nb'\r\n"), None, "{path}");
        }
    }

    #[test]
    fn a_slash_of_a_jsx_tag_or_text_does_not_start_a_regular_expression() {
        for line in [
            "<p>{a && <I n={a} />}</p>",
            "<p>{a ? <I n={a} /> : \"x\"}</p>",
            "<p>{a && <I of />}</p>",
            "{on && <p>{a} /{b && <i>x</i>}</p>}",
            "<code>/{a && <I n={a} />}</code>",
            "s.replace(/{</g, \"\");",
            "<p>{used} / {limit ?? \"n/a\"}</p>",
            "<p>{used}/{limit ? limit : \"n/a\"}</p>",
            "<p>{a} / {`${b}/s`}</p>",
            "<p>50% / {limit ?? \"n/a\"}</p>",
            "<p>approx. / {limit ?? \"n/a\"}</p>",
            "<p>used<br/> / {limit ?? \"n/a\"}</p>",
        ] {
            let before = format!("function f() {{\n  {line}\n}}\n");
            assert_eq!(broken("a.tsx", &before), None, "{line}");
            let after = format!("function f() {{\n  {line}\n");
            assert!(syntax_note("a.tsx", &before, &after).is_some(), "{line}");
        }
    }

    #[test]
    fn an_apostrophe_after_a_jsx_tag_or_expression_does_not_start_a_string() {
        for line in [
            "<p>{name}'s {n === 1 ? 'file' : 'files'}</p>",
            "<p><b>{name}</b>'s {n === 1 ? 'file' : 'files'}</p>",
            "<p>the 1990's {n === 1 ? 'file' : 'files'}</p>",
            "<p>({name})'s {n === 1 ? 'file' : 'files'}</p>",
            "const g = () =>'{';",
        ] {
            let before = format!("function f() {{\n  {line}\n}}\n");
            assert_eq!(broken("a.tsx", &before), None, "{line}");
            let after = format!("function f() {{\n  {line}\n");
            assert!(syntax_note("a.tsx", &before, &after).is_some(), "{line}");
        }
    }

    #[test]
    fn valid_jsx_that_one_reading_takes_as_broken_gives_no_line() {
        for line in [
            r#"<p>Delete "{name || "untitled"}"?</p>"#,
            "<p>Delete '{n ? 'x' : 'y'}'?</p>",
            r#"<p>{used}&nbsp;/&nbsp;{limit ?? "n/a"}</p>"#,
            "<p>{used}&nbsp;/ {a && <I n={a} />}</p>",
            r#"<p>Path: /{x ?? "n/a"}</p>"#,
            // A lone brace in a regular expression: the plain reading balances a lost brace.
            "s.split(/>}/);",
            "const g = () => /}/.test(s);",
            "const g = () => />}/.test(s);",
        ] {
            let before = format!("function f() {{\n  {line}\n}}\n");
            assert_eq!(broken("a.tsx", &before), None, "{line}");
            // Such a file is not taken as already broken.
            let after = format!("{before}function g() {{\n");
            assert!(syntax_note("a.tsx", &before, &after).is_some(), "{line}");
        }
    }

    #[test]
    fn each_kind_of_problem_has_its_words() {
        let note = |path, after| broken(path, after).unwrap_or_default();
        assert_eq!(
            note("a.rs", "fn a() {}\n}\n"),
            "syntax check: this change left a `}` on line 2 with no opening `{`"
        );
        assert_eq!(
            note("a.ts", "f(() => {\n  g();\n);\n"),
            "syntax check: this change left a `)` on line 3 where `}` was expected for the `{` \
             on line 1"
        );
        assert_eq!(
            note("a.py", "x = 1\ny = 'ab\n"),
            "syntax check: this change left the string opened on line 2 without its closing quote"
        );
        assert_eq!(
            note("a.js", "const a = `b\n"),
            "syntax check: this change left the template literal opened on line 1 without its \
             closing backtick"
        );
        assert_eq!(
            note("a.rs", "/* a\n"),
            "syntax check: this change left the block comment opened on line 1 without its \
             closing `*/`"
        );
    }

    #[test]
    fn huge_and_generated_files_are_not_checked() {
        for path in [
            "node_modules/a/b.js",
            "web\\dist\\a.js",
            "a.min.js",
            "package-lock.json",
            "a.txt",
            "Makefile",
        ] {
            assert_eq!(broken(path, "{\n"), None, "{path}");
        }
        assert_eq!(broken("a.rs", "// @generated\n{\n"), None);
        assert_eq!(broken("a.rs", &"{\n".repeat(MAX_BYTES)), None);
        assert_eq!(broken("a.json", &format!("{{{}", "1".repeat(6000))), None);
    }

    #[test]
    fn two_thousand_lines_are_checked_in_under_fifty_milliseconds() {
        let before = "fn a(x: &str) -> usize { x.len() } // one\n".repeat(2000);
        let after = format!("{before}fn b() {{\n");
        let started = std::time::Instant::now();
        let note = syntax_note("a.rs", &before, &after);
        let took = started.elapsed();
        assert!(note.is_some());
        assert!(took < std::time::Duration::from_millis(50), "{took:?}");
    }
}
