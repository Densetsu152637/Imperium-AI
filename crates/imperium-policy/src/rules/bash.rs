//! `Bash(...)` rules: whole-text wildcard patterns, and the shell reader that splits a command
//! line into the commands a rule is matched against.
//!
//! The reader is not a shell. It finds, in one pass, every command the line may run: the parts
//! of a compound command (`&&`, `||`, `;`, `|`, `|&`, `&`, newline), the commands inside `$( )`,
//! backticks, `<( )`, `>( )`, `( )` groups, and control-flow bodies, and the files the line
//! redirects to or from. A line it cannot read fully (an open quote or substitution, a dangling
//! `&&`, `||` or `|`, a stray `)`) is marked unparseable: no pattern allows it, though deny and
//! ask rules still match whatever it could read.
//!
//! A part is matched in every form that remains as fixed wrappers and leading assignments are
//! stripped: `NODE_ENV=test timeout 30 npm test` is matched as written, as `timeout 30 npm test`
//! and as `npm test`. An allow rule matches past an assignment only for the names in
//! [`SAFE_ASSIGNMENTS`]; deny and ask rules match past any. Deny and ask rules also match a
//! program written with a path or `.exe` (`/bin/rm`), which Claude Code's rules do not; allow
//! rules never do.

use super::RuleKind;

/// Variables an allow rule matches past: `NODE_ENV=test npm test` is `npm test`.
///
/// Claude Code strips "certain known-safe" variables but does not publish the list, so this is
/// a conservative subset: locale, terminal and colour settings, log levels and runtime flags
/// that cannot change which program runs, load code, or redirect output. A name not listed
/// (`PATH`, `LD_PRELOAD`, `NODE_OPTIONS`, `GIT_*`, `HOME`, proxies, ...) stops an allow rule.
/// Source: <https://code.claude.com/docs/en/permissions> (wrappers).
pub const SAFE_ASSIGNMENTS: &[&str] = &[
    "NODE_ENV",
    "CI",
    "TZ",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_TIME",
    "LC_MESSAGES",
    "TERM",
    "NO_COLOR",
    "FORCE_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "RUST_LOG",
    "RUST_BACKTRACE",
    "RUST_LIB_BACKTRACE",
    "RUST_TEST_THREADS",
    "CARGO_TERM_COLOR",
    "GOOS",
    "GOARCH",
    "CGO_ENABLED",
    "PYTHONUNBUFFERED",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONHASHSEED",
    "NODE_NO_WARNINGS",
];

/// Wrappers stripped before matching, each with the flags that take a value. `time`'s `-f` and
/// `-o` are GNU `time`'s. `command -v` and `command -V` look a command up instead of running
/// it and are not stripped; `xargs` is stripped only with no flags.
/// Source: <https://code.claude.com/docs/en/permissions> (wrappers).
pub const WRAPPERS: &[&str] = &[
    "timeout", "time", "nice", "nohup", "stdbuf", "command", "builtin", "noglob", "xargs",
];

/// The longest command line a part is read from; a longer line is unparseable.
pub const MAX_LINE: usize = 10_000;

/// Where a redirect or `tee` points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectKind {
    /// `>`, `>>`, `>|`, `&>`, `2>`, and the files `tee` writes: checked as `Edit` calls.
    Output,
    /// `<`: checked as a `Read` call.
    Input,
}

/// A file the line redirects to or reads from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub kind: RedirectKind,
    /// The target as written, quotes removed.
    pub target: String,
    /// The target cannot be known from the text: it starts with `~`, holds a glob character or
    /// a substitution, or is empty. Such a target needs the user's approval.
    pub uncertain: bool,
}

/// One command of a line, in each form its wrappers strip to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPart {
    /// The command as written (redirections removed, whitespace collapsed).
    pub text: String,
    /// Names assigned before the program, in order (`NODE_ENV` for `NODE_ENV=x cmd`).
    pub assigned: Vec<String>,
    /// The words of the innermost command, after every wrapper and assignment.
    pub core: Vec<String>,
    forms: Vec<Form>,
    /// Forms whose program is reduced to its file name, for deny and ask rules only.
    named_forms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Form {
    text: String,
    /// An allow rule may match this form (no unsafe assignment was stripped to reach it).
    allow: bool,
}

/// A command line read into its commands and redirects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandAnalysis {
    /// Every command the line may run, in order, nested ones included.
    pub parts: Vec<CommandPart>,
    /// Whether the whole line was read. An unparseable line is never allowed by a pattern.
    pub parseable: bool,
    /// Files redirected to or from, and the files `tee` writes.
    pub redirects: Vec<Redirect>,
}

/// Reads `line` into its commands and redirects.
#[must_use]
pub fn analyse(line: &str) -> CommandAnalysis {
    let mut scanner = Scanner::new(line);
    let closed = scanner.list(Close::Eof);
    let mut parseable = scanner.ok && closed && line.chars().count() <= MAX_LINE;
    if !scanner.heredocs.is_empty() {
        parseable = false;
    }
    let mut redirects = scanner.redirects;
    for part in &scanner.parts {
        redirects.extend(tee_targets(&part.core));
    }
    CommandAnalysis {
        parts: scanner.parts,
        parseable,
        redirects,
    }
}

/// The files a `tee` command writes: every argument that is not an option.
fn tee_targets(core: &[String]) -> Vec<Redirect> {
    if core.first().map(String::as_str) != Some("tee") {
        return Vec::new();
    }
    let mut targets = Vec::new();
    let mut options_done = false;
    for word in &core[1..] {
        if !options_done && word == "--" {
            options_done = true;
        } else if !options_done && word.starts_with('-') && word.len() > 1 {
            // `-a`, `-i`, `-p`, `--append`, `--output-error=...`: no file.
        } else {
            let target = unquote(word);
            targets.push(Redirect {
                kind: RedirectKind::Output,
                uncertain: uncertain(&target),
                target,
            });
        }
    }
    targets
}

fn unquote(word: &str) -> String {
    let mut out = String::new();
    let mut chars = word.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\'' | '"', None) => quote = Some(c),
            (q, Some(open)) if q == open => quote = None,
            ('\\', None) => out.extend(chars.next()),
            ('\\', Some('"')) if matches!(chars.peek(), Some('"' | '\\' | '$' | '`')) => {
                out.extend(chars.next());
            }
            _ => out.push(c),
        }
    }
    out
}

fn uncertain(target: &str) -> bool {
    target.is_empty()
        || target.starts_with('~')
        || target
            .chars()
            .any(|c| matches!(c, '*' | '?' | '[' | '{' | '$' | '`'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Close {
    Eof,
    Paren,
    Backtick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Out,
    In,
    HereString,
    HereDoc { strip_tabs: bool },
    DupOut,
    DupIn,
}

#[derive(Default)]
struct Cmd {
    words: Vec<String>,
    word: String,
    has_word: bool,
}

impl Cmd {
    fn push(&mut self, c: char) {
        self.word.push(c);
        self.has_word = true;
    }
    fn push_str(&mut self, text: &str) {
        self.word.push_str(text);
        self.has_word = true;
    }
    fn end_word(&mut self) {
        if self.has_word {
            self.words.push(std::mem::take(&mut self.word));
            self.has_word = false;
        }
    }
    fn is_empty(&self) -> bool {
        self.words.is_empty() && !self.has_word
    }
}

struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    /// The delimiter was unquoted, so the body expands substitutions.
    expands: bool,
}

struct Scanner {
    chars: Vec<char>,
    pos: usize,
    parts: Vec<CommandPart>,
    redirects: Vec<Redirect>,
    ok: bool,
    heredocs: Vec<Heredoc>,
}

impl Scanner {
    fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
            parts: Vec::new(),
            redirects: Vec::new(),
            ok: true,
            heredocs: Vec::new(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    /// Reads commands until `close` (consumed) or the end. Returns whether `close` was found
    /// (always true for `Eof`).
    fn list(&mut self, close: Close) -> bool {
        let mut cmd = Cmd::default();
        // The last separator needs a command after it (`&&`, `||`, `|`, `|&`).
        let mut dangling = false;
        // A command or group came before the cursor since the last separator.
        let mut left = false;
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\r' => {
                    cmd.end_word();
                    self.pos += 1;
                }
                '\n' => {
                    self.pos += 1;
                    if !cmd.is_empty() {
                        dangling = false;
                    }
                    self.end_part(&mut cmd);
                    left = false;
                    self.read_heredoc_bodies();
                }
                '\\' => {
                    if self.peek_at(1) == Some('\n') {
                        cmd.end_word();
                        self.pos += 2;
                    } else {
                        cmd.push('\\');
                        if let Some(next) = self.peek_at(1) {
                            cmd.push(next);
                        }
                        self.pos += 2;
                    }
                }
                '\'' => self.single_quoted(&mut cmd),
                '"' => self.double_quoted(&mut cmd),
                '`' => {
                    if close == Close::Backtick {
                        self.pos += 1;
                        self.finish(&mut cmd, dangling);
                        return true;
                    }
                    self.backtick(&mut cmd);
                }
                '$' => {
                    if self.peek_at(1) == Some('(') {
                        self.dollar_paren(&mut cmd);
                    } else {
                        cmd.push('$');
                        self.pos += 1;
                    }
                }
                '#' if !cmd.has_word => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.pos += 1;
                    }
                }
                ';' => {
                    self.pos += 1;
                    if self.peek() == Some(';') {
                        self.pos += 1;
                    }
                    self.sequence(&mut cmd, &mut dangling, &mut left);
                }
                '&' => {
                    if self.peek_at(1) == Some('&') {
                        self.pos += 2;
                        self.operator(&mut cmd, &mut dangling, &mut left);
                    } else if self.peek_at(1) == Some('>') {
                        self.pos += 1;
                        let op = self.read_operator();
                        self.redirect(&mut cmd, op);
                    } else {
                        self.pos += 1;
                        self.sequence(&mut cmd, &mut dangling, &mut left);
                    }
                }
                '|' => {
                    self.pos += 1;
                    if matches!(self.peek(), Some('|' | '&')) {
                        self.pos += 1;
                    }
                    self.operator(&mut cmd, &mut dangling, &mut left);
                }
                '(' => {
                    if cmd.is_empty() {
                        self.pos += 1;
                        if !self.list(Close::Paren) {
                            self.ok = false;
                        }
                        dangling = false;
                        left = true;
                    } else {
                        // A function definition or an array assignment: not read.
                        self.ok = false;
                        cmd.end_word();
                        self.end_part(&mut cmd);
                        self.pos += 1;
                        if !self.list(Close::Paren) {
                            self.ok = false;
                        }
                    }
                }
                ')' => {
                    self.pos += 1;
                    if close == Close::Paren {
                        self.finish(&mut cmd, dangling);
                        return true;
                    }
                    self.ok = false;
                    self.end_part(&mut cmd);
                }
                '<' | '>' => {
                    if self.peek_at(1) == Some('(') {
                        self.process_substitution(&mut cmd);
                    } else {
                        let op = self.read_operator();
                        self.redirect(&mut cmd, op);
                    }
                }
                _ => {
                    cmd.push(c);
                    self.pos += 1;
                }
            }
            if !cmd.is_empty() {
                dangling = false;
                left = true;
            }
        }
        self.finish(&mut cmd, dangling);
        close == Close::Eof
    }

    /// Ends the list: a last part, and an error for a dangling operator.
    fn finish(&mut self, cmd: &mut Cmd, dangling: bool) {
        let had_words = !cmd.is_empty();
        self.end_part(cmd);
        if dangling && !had_words {
            self.ok = false;
        }
    }

    /// `;` or a lone `&` was read: ends the part. A separator right after `&&`, `||` or `|`
    /// leaves that operator without a right side.
    fn sequence(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        if *dangling && cmd.is_empty() {
            self.ok = false;
        }
        self.end_part(cmd);
        *dangling = false;
        *left = false;
    }

    /// `&&`, `||`, `|` or `|&` was read: ends the part, and a missing left side is an error.
    fn operator(&mut self, cmd: &mut Cmd, dangling: &mut bool, left: &mut bool) {
        if !*left && cmd.is_empty() {
            self.ok = false;
        }
        self.end_part(cmd);
        *dangling = true;
        *left = false;
    }

    fn single_quoted(&mut self, cmd: &mut Cmd) {
        cmd.push('\'');
        self.pos += 1;
        while let Some(c) = self.peek() {
            cmd.push(c);
            self.pos += 1;
            if c == '\'' {
                return;
            }
        }
        self.ok = false;
    }

    fn double_quoted(&mut self, cmd: &mut Cmd) {
        cmd.push('"');
        self.pos += 1;
        while let Some(c) = self.peek() {
            match c {
                '"' => {
                    cmd.push('"');
                    self.pos += 1;
                    return;
                }
                '\\' => {
                    cmd.push('\\');
                    if let Some(next) = self.peek_at(1) {
                        cmd.push(next);
                    }
                    self.pos += 2;
                }
                '$' if self.peek_at(1) == Some('(') => self.dollar_paren(cmd),
                '`' => self.backtick(cmd),
                _ => {
                    cmd.push(c);
                    self.pos += 1;
                }
            }
        }
        self.ok = false;
    }

    /// `$(...)` or `$((...))` at `pos`: the inner commands become parts, the raw text joins the
    /// word.
    fn dollar_paren(&mut self, cmd: &mut Cmd) {
        let start = self.pos;
        if self.peek_at(2) == Some('(') {
            // Arithmetic: no commands, unless a substitution sits inside.
            self.pos += 3;
            let mut depth = 2usize;
            while let Some(c) = self.peek() {
                if c == '$' && self.peek_at(1) == Some('(') && self.peek_at(2) != Some('(') {
                    let mut scratch = Cmd::default();
                    self.dollar_paren(&mut scratch);
                    continue;
                }
                self.pos += 1;
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            cmd.push_str(&self.slice(start));
                            return;
                        }
                    }
                    _ => {}
                }
            }
            self.ok = false;
            cmd.push_str(&self.slice(start));
            return;
        }
        self.pos += 2;
        if !self.list(Close::Paren) {
            self.ok = false;
        }
        cmd.push_str(&self.slice(start));
    }

    fn backtick(&mut self, cmd: &mut Cmd) {
        let start = self.pos;
        self.pos += 1;
        if !self.list(Close::Backtick) {
            self.ok = false;
        }
        cmd.push_str(&self.slice(start));
    }

    fn process_substitution(&mut self, cmd: &mut Cmd) {
        let start = self.pos;
        self.pos += 2;
        if !self.list(Close::Paren) {
            self.ok = false;
        }
        cmd.push_str(&self.slice(start));
    }

    fn slice(&self, start: usize) -> String {
        self.chars[start..self.pos.min(self.chars.len())]
            .iter()
            .collect()
    }

    fn read_operator(&mut self) -> Op {
        let first = self.chars[self.pos];
        self.pos += 1;
        let next = self.peek();
        if first == '>' {
            match next {
                Some('>' | '|') => {
                    self.pos += 1;
                    Op::Out
                }
                Some('&') => {
                    self.pos += 1;
                    Op::DupOut
                }
                _ => Op::Out,
            }
        } else {
            match next {
                Some('<') => {
                    self.pos += 1;
                    if self.peek() == Some('<') {
                        self.pos += 1;
                        Op::HereString
                    } else if self.peek() == Some('-') {
                        self.pos += 1;
                        Op::HereDoc { strip_tabs: true }
                    } else {
                        Op::HereDoc { strip_tabs: false }
                    }
                }
                Some('&') => {
                    self.pos += 1;
                    Op::DupIn
                }
                Some('>') => {
                    self.pos += 1;
                    Op::In
                }
                _ => Op::In,
            }
        }
    }

    /// A redirect operator was read; reads its target. The redirect is removed from the
    /// command's words.
    fn redirect(&mut self, cmd: &mut Cmd, op: Op) {
        // A bare number just before the operator is the file descriptor.
        if cmd.has_word && cmd.word.chars().all(|c| c.is_ascii_digit()) {
            cmd.word.clear();
            cmd.has_word = false;
        } else {
            cmd.end_word();
        }
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
        let (raw, value) = self.read_target();
        match op {
            Op::Out => self.record(RedirectKind::Output, &value),
            Op::In => self.record(RedirectKind::Input, &value),
            Op::DupOut => {
                let descriptor = value.chars().all(|c| c.is_ascii_digit()) || value == "-";
                if !descriptor {
                    self.record(RedirectKind::Output, &value);
                }
            }
            Op::DupIn | Op::HereString => {}
            Op::HereDoc { strip_tabs } => {
                self.heredocs.push(Heredoc {
                    delimiter: value,
                    strip_tabs,
                    expands: !raw.contains(['\'', '"', '\\']),
                });
            }
        }
    }

    fn record(&mut self, kind: RedirectKind, target: &str) {
        if kind == RedirectKind::Output && matches!(target, "/dev/null" | "nul" | "NUL") {
            return;
        }
        self.redirects.push(Redirect {
            kind,
            uncertain: uncertain(target),
            target: target.to_string(),
        });
    }

    /// Reads a redirect target word: its raw text and its value with quotes removed.
    fn read_target(&mut self) -> (String, String) {
        let mut word = Cmd::default();
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
                '\'' => self.single_quoted(&mut word),
                '"' => self.double_quoted(&mut word),
                '`' => self.backtick(&mut word),
                '$' if self.peek_at(1) == Some('(') => self.dollar_paren(&mut word),
                '\\' => {
                    word.push('\\');
                    if let Some(next) = self.peek_at(1) {
                        word.push(next);
                    }
                    self.pos += 2;
                }
                _ => {
                    word.push(c);
                    self.pos += 1;
                }
            }
        }
        let raw = word.word;
        let value = unquote(&raw);
        (raw, value)
    }

    /// After a newline: consumes the bodies of the here-documents the line started, running
    /// their substitutions through the reader when the delimiter was unquoted.
    fn read_heredoc_bodies(&mut self) {
        let pending = std::mem::take(&mut self.heredocs);
        for heredoc in pending {
            let mut body = String::new();
            loop {
                if self.pos >= self.chars.len() {
                    self.ok = false;
                    break;
                }
                let start = self.pos;
                while self.peek().is_some_and(|c| c != '\n') {
                    self.pos += 1;
                }
                let line: String = self.chars[start..self.pos].iter().collect();
                if self.peek() == Some('\n') {
                    self.pos += 1;
                }
                let mut trimmed = line.trim_end_matches('\r');
                if heredoc.strip_tabs {
                    trimmed = trimmed.trim_start_matches('\t');
                }
                if trimmed == heredoc.delimiter {
                    break;
                }
                body.push_str(&line);
                body.push('\n');
            }
            if heredoc.expands {
                self.scan_expansions(&body);
            }
        }
    }

    /// Runs the substitutions inside text that is not itself a command list.
    fn scan_expansions(&mut self, body: &str) {
        let mut inner = Scanner::new(body);
        while let Some(c) = inner.peek() {
            let mut scratch = Cmd::default();
            match c {
                '\\' => inner.pos += 2,
                '$' if inner.peek_at(1) == Some('(') => inner.dollar_paren(&mut scratch),
                '`' => inner.backtick(&mut scratch),
                _ => inner.pos += 1,
            }
        }
        self.ok &= inner.ok;
        self.parts.extend(inner.parts);
        self.redirects.extend(inner.redirects);
    }

    /// Closes the current command and records it as a part.
    fn end_part(&mut self, cmd: &mut Cmd) {
        cmd.end_word();
        let mut words = std::mem::take(&mut cmd.words);
        // Control-flow keywords are not commands.
        let mut start = 0;
        while words.get(start).is_some_and(|w| {
            matches!(
                w.as_str(),
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "do"
                    | "done"
                    | "while"
                    | "until"
                    | "esac"
                    | "!"
                    | "{"
                    | "}"
            )
        }) {
            start += 1;
        }
        words.drain(..start);
        let header = words
            .first()
            .is_some_and(|w| matches!(w.as_str(), "for" | "select" | "case" | "function"));
        if words.is_empty() || header {
            return;
        }
        self.parts.push(CommandPart::new(&words));
    }
}

impl CommandPart {
    fn new(words: &[String]) -> Self {
        let mut forms = vec![Form {
            text: words.join(" "),
            allow: true,
        }];
        let mut assigned = Vec::new();
        let mut rest = words;
        let mut allow = true;
        loop {
            let consumed = if let Some(name) = rest.first().and_then(|w| assignment_name(w)) {
                if !SAFE_ASSIGNMENTS.contains(&name) {
                    allow = false;
                }
                assigned.push(name.to_string());
                1
            } else {
                wrapper_len(rest)
            };
            if consumed == 0 || consumed >= rest.len() {
                break;
            }
            rest = &rest[consumed..];
            forms.push(Form {
                text: rest.join(" "),
                allow,
            });
        }
        let named_forms = forms
            .iter()
            .filter_map(|form| name_the_program(&form.text))
            .collect();
        Self {
            text: words.join(" "),
            assigned,
            core: rest.to_vec(),
            forms,
            named_forms,
        }
    }

    /// The texts a pattern of `kind` is tried against.
    fn candidates(&self, kind: RuleKind) -> impl Iterator<Item = &str> {
        let forms = self
            .forms
            .iter()
            .filter(move |form| kind != RuleKind::Allow || form.allow)
            .map(|form| form.text.as_str());
        let named = self
            .named_forms
            .iter()
            .filter(move |_| kind != RuleKind::Allow)
            .map(String::as_str);
        forms.chain(named)
    }
}

/// `NAME` of a leading `NAME=value` or `NAME+=value` word.
fn assignment_name(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let name = name.strip_suffix('+').unwrap_or(name);
    let mut chars = name.chars();
    let first = chars.next()?;
    ((first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then_some(name)
}

/// How many words a leading wrapper takes, itself and its arguments; 0 when `words` does not
/// start with a wrapper, or the wrapper has nothing to run.
fn wrapper_len(words: &[String]) -> usize {
    let Some(first) = words.first() else {
        return 0;
    };
    let after = |value_flags: &[&str], extra: usize| -> usize {
        let mut at = 1;
        while let Some(word) = words.get(at) {
            if word == "--" {
                at += 1;
                break;
            }
            if !word.starts_with('-') || word == "-" {
                break;
            }
            at += if value_flags.contains(&word.as_str()) {
                2
            } else {
                1
            };
        }
        at += extra;
        if at < words.len() { at } else { 0 }
    };
    match first.as_str() {
        "timeout" => after(&["-k", "-s", "--kill-after", "--signal"], 1),
        "time" => after(&["-f", "-o", "--format", "--output"], 0),
        "nice" => after(&["-n", "--adjustment"], 0),
        "stdbuf" => after(&["-i", "-o", "-e", "--input", "--output", "--error"], 0),
        "command" => {
            let looks_up = words
                .get(1)
                .is_some_and(|w| w.starts_with('-') && w.contains(['v', 'V']));
            if looks_up { 0 } else { after(&[], 0) }
        }
        "nohup" | "builtin" | "noglob" => usize::from(words.len() > 1),
        "xargs" => usize::from(words.get(1).is_some_and(|w| !w.starts_with('-'))),
        _ => 0,
    }
}

/// `text` with its program reduced to a file name (`/bin/rm -rf x` is `rm -rf x`, `RM.EXE` is
/// `rm`), or `None` when the program is already a bare name.
fn name_the_program(text: &str) -> Option<String> {
    let (program, rest) = match text.split_once(' ') {
        Some((program, rest)) => (program, Some(rest)),
        None => (text, None),
    };
    let program = program.trim_matches(['"', '\'']);
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = name.to_ascii_lowercase();
    let name = [".exe", ".cmd", ".bat"]
        .iter()
        .find(|suffix| lower.ends_with(*suffix))
        .map_or(name, |suffix| &name[..name.len() - suffix.len()]);
    if name == program {
        return None;
    }
    Some(match rest {
        Some(rest) => format!("{name} {rest}"),
        None => name.to_string(),
    })
}

/// A parsed `Bash(...)` specifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPattern {
    tokens: Vec<Token>,
    /// For a rule whose only wildcard is a trailing ` *` (or `:*`): the command without it,
    /// which the rule also matches.
    bare: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Literal(Vec<char>),
    Star,
}

impl CommandPattern {
    /// Parses the text between the parentheses of a `Bash(...)` rule. `*` stands for any text,
    /// spaces included; `\*` is a literal star and `\\` a backslash. A trailing ` *` or `:*`
    /// also matches the bare command; `:*` elsewhere is literal.
    ///
    /// # Errors
    ///
    /// Returns a message when the pattern is empty.
    pub fn parse(specifier: &str) -> Result<Self, String> {
        let specifier = specifier.trim();
        if specifier.is_empty() {
            return Err("a Bash pattern cannot be empty".to_string());
        }
        let (body, colon) = match specifier.strip_suffix(":*") {
            Some(body) if !body.ends_with('\\') => (body, true),
            _ => (specifier, false),
        };
        let mut tokens: Vec<Token> = Vec::new();
        let mut chars = body.chars().peekable();
        let mut literal: Vec<char> = Vec::new();
        let mut stars = 0usize;
        while let Some(c) = chars.next() {
            match c {
                '\\' if matches!(chars.peek(), Some('*' | '\\')) => {
                    literal.extend(chars.next());
                }
                '*' => {
                    if !literal.is_empty() {
                        tokens.push(Token::Literal(std::mem::take(&mut literal)));
                    }
                    if tokens.last() != Some(&Token::Star) {
                        tokens.push(Token::Star);
                    }
                    stars += 1;
                }
                other => literal.push(other),
            }
        }
        if colon {
            literal.push(' ');
        }
        if !literal.is_empty() {
            tokens.push(Token::Literal(literal));
        }
        if colon {
            tokens.push(Token::Star);
            stars += 1;
        }
        // `Bash(ls *)`, `Bash(ls:*)`: the only wildcard is a trailing ` *`.
        let bare = match tokens.as_slice() {
            [Token::Literal(head), Token::Star] if stars == 1 && head.last() == Some(&' ') => {
                Some(head[..head.len() - 1].iter().collect::<String>())
            }
            _ => None,
        };
        if tokens.is_empty() {
            return Err("a Bash pattern cannot be empty".to_string());
        }
        Ok(Self { tokens, bare })
    }

    /// Whether the pattern matches `text` as a whole.
    #[must_use]
    pub fn matches_text(&self, text: &str) -> bool {
        if self.bare.as_deref() == Some(text) {
            return true;
        }
        wildcard(&self.tokens, text)
    }

    /// Whether the pattern matches a command in any form its wrappers strip to. `kind` decides
    /// what may be stripped and matched (see the module docs).
    #[must_use]
    pub fn matches_part(&self, part: &CommandPart, kind: RuleKind) -> bool {
        part.candidates(kind).any(|text| self.matches_text(text))
    }
}

/// Whether `pattern`, where `*` stands for any text, matches all of `text`.
#[must_use]
pub fn star_match(pattern: &str, text: &str) -> bool {
    let mut tokens = Vec::new();
    for (index, piece) in pattern.split('*').enumerate() {
        if index > 0 && tokens.last() != Some(&Token::Star) {
            tokens.push(Token::Star);
        }
        if !piece.is_empty() {
            tokens.push(Token::Literal(piece.chars().collect()));
        }
    }
    wildcard(&tokens, text)
}

fn wildcard(tokens: &[Token], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let n = text.len();
    let mut states = vec![false; n + 1];
    states[0] = true;
    for token in tokens {
        let mut next = vec![false; n + 1];
        match token {
            Token::Star => {
                let mut open = false;
                for j in 0..=n {
                    open |= states[j];
                    next[j] = open;
                }
            }
            Token::Literal(literal) => {
                for j in 0..=n {
                    if states[j]
                        && j + literal.len() <= n
                        && text[j..j + literal.len()] == literal[..]
                    {
                        next[j + literal.len()] = true;
                    }
                }
            }
        }
        states = next;
    }
    states[n]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(text: &str) -> CommandPattern {
        CommandPattern::parse(text).unwrap()
    }

    fn allows(rule: &str, line: &str) -> bool {
        let analysis = analyse(line);
        let pattern = pattern(rule);
        analysis.parseable
            && !analysis.parts.is_empty()
            && analysis
                .parts
                .iter()
                .all(|part| pattern.matches_part(part, RuleKind::Allow))
    }

    fn denies(rule: &str, line: &str) -> bool {
        let analysis = analyse(line);
        let pattern = pattern(rule);
        analysis
            .parts
            .iter()
            .any(|part| pattern.matches_part(part, RuleKind::Deny))
    }

    #[test]
    fn the_wildcard_table() {
        // (rule, matches, does not match)
        let table: &[(&str, &[&str], &[&str])] = &[
            (
                "npm run build",
                &["npm run build"],
                &["npm run build --watch"],
            ),
            (
                "npm run *",
                &["npm run build", "npm run test --watch", "npm run"],
                &["npm install"],
            ),
            (
                "git log * main",
                &[
                    "git log --oneline main",
                    "git log -5 main",
                    "git log --output=f main",
                ],
                &["git log main", "git push origin main"],
            ),
            (
                "git * main",
                &[
                    "git merge main",
                    "git push origin main",
                    "git -c core.fsmonitor=x diff main",
                ],
                &["git log"],
            ),
            (
                "* --version",
                &["node --version", "bash -c 'echo hi' --version"],
                &["node -v"],
            ),
            ("ls *", &["ls -la", "ls"], &["lsof"]),
            ("ls*", &["ls -la", "lsof"], &[]),
            ("* --help *", &["npm --help x"], &["npm --help"]),
            ("ls:*", &["ls -la", "ls"], &["lsof"]),
        ];
        for (rule, yes, no) in table {
            for line in *yes {
                assert!(allows(rule, line), "`{rule}` should match `{line}`");
            }
            for line in *no {
                assert!(!allows(rule, line), "`{rule}` should not match `{line}`");
            }
        }
    }

    #[test]
    fn colon_star_is_only_special_at_the_end() {
        assert!(!allows("git:* push", "git status push"));
        assert!(allows("git:* push", "git:* push"));
    }

    #[test]
    fn escaped_stars_are_literal() {
        assert!(allows(r"echo \*", "echo *"));
        assert!(!allows(r"echo \*", "echo hi"));
    }

    #[test]
    fn an_empty_pattern_is_an_error() {
        assert!(CommandPattern::parse("  ").is_err());
    }

    #[test]
    fn every_separator_splits_and_every_part_must_match() {
        for line in [
            "safe && other",
            "safe || other",
            "safe ; other",
            "safe | other",
            "safe |& other",
            "safe & other",
            "safe\nother",
        ] {
            assert_eq!(analyse(line).parts.len(), 2, "{line}");
            assert!(!allows("safe *", line), "{line}");
            assert!(denies("other", line), "{line}");
        }
        assert!(allows("safe *", "safe a && safe b | safe c"));
    }

    #[test]
    fn substitutions_and_bodies_are_commands_for_deny_and_ask() {
        for line in [
            "echo \"$(git clean -f)\"",
            "echo `git clean -f`",
            "cat <(git clean -f)",
            "(cd /tmp && git clean -f)",
            "for f in a b; do git clean -f; done",
            "if true; then git clean -f; fi",
            "while true; do git clean -f; done",
            "cd /tmp && git clean -f",
        ] {
            assert!(denies("git clean *", line), "{line}");
            assert!(analyse(line).parseable, "{line}");
        }
        assert!(!allows("echo *", "echo $(git clean -f)"));
        assert!(!denies("git clean *", "echo 'git clean -f'"));
    }

    #[test]
    fn a_for_loop_header_is_not_a_command() {
        let analysis = analyse("for f in $(ls); do echo $f; done");
        let texts: Vec<_> = analysis.parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["ls", "echo $f"]);
    }

    #[test]
    fn dangling_operators_and_open_quotes_are_unparseable() {
        for line in [
            "npm test &&",
            "npm test ||",
            "npm test |",
            "npm test &&\n",
            "&& npm test",
            "echo 'open",
            "echo \"open",
            "echo $(open",
            "echo `open",
            "echo )",
            "a && && b",
        ] {
            let analysis = analyse(line);
            assert!(!analysis.parseable, "{line}");
            assert!(!allows("npm *", line), "{line}");
            assert!(!allows("echo *", line), "{line}");
        }
        // A deny rule still sees what could be read.
        assert!(denies("npm test", "npm test &&"));
        // A trailing `;` or `&`, and an operator continued on the next line, are fine.
        for line in [
            "npm test;",
            "npm test &",
            "npm test &&\n npm run x",
            "npm test \\\n --x",
        ] {
            assert!(analyse(line).parseable, "{line}");
        }
        let long = format!("echo {}", "a".repeat(MAX_LINE));
        assert!(!analyse(&long).parseable);
    }

    #[test]
    fn wrappers_are_stripped_before_matching() {
        for line in [
            "timeout 30 npm test",
            "timeout -k 5 30 npm test",
            "timeout --signal=KILL 30 npm test",
            "time npm test",
            "time -p npm test",
            "nice npm test",
            "nice -n 5 npm test",
            "nohup npm test",
            "stdbuf -o0 npm test",
            "stdbuf -o L npm test",
            "command npm test",
            "builtin npm test",
            "noglob npm test",
            "nohup timeout 5 nice -n 3 npm test",
            "NODE_ENV=test npm test",
            "CI=1 timeout 5 npm test",
        ] {
            assert!(allows("npm test *", line), "{line}");
        }
        assert!(allows("grep *", "xargs grep pattern"));
        assert!(!allows("grep *", "xargs -n1 grep pattern"));
        assert!(!allows("npm test *", "command -v npm test"));
        assert!(!allows("npm test *", "devbox run npm test"));
        assert!(!allows("npm test *", "npx npm test"));
        assert!(!allows("npm test *", "timeout 30"));
    }

    #[test]
    fn allow_rules_match_past_only_safe_assignments() {
        assert!(allows("npm test *", "NODE_ENV=test npm test"));
        assert!(allows("npm test *", "NODE_ENV=test CI=1 npm test"));
        assert!(!allows("npm test *", "FOO=bar npm test"));
        assert!(!allows("npm test *", "NODE_ENV=test FOO=bar npm test"));
        assert!(!allows("npm test *", "PATH=/evil:$PATH npm test"));
        assert!(!allows("npm test *", "LD_PRELOAD=/x.so npm test"));
        // Deny and ask match past any assignment.
        assert!(denies("rm *", "FOO=bar rm -rf tmp/"));
        assert!(denies("rm *", "FOO=bar timeout 5 rm -rf tmp/"));
        // A rule that names the assignment matches the line as written.
        assert!(allows("FOO=bar npm *", "FOO=bar npm test"));
        let part = &analyse("A=1 B=2 timeout 5 npm test").parts[0];
        assert_eq!(part.assigned, ["A", "B"]);
        assert_eq!(part.core, ["npm", "test"]);
    }

    #[test]
    fn deny_rules_also_match_a_program_written_with_a_path() {
        assert!(denies("rm *", "/bin/rm -rf build"));
        assert!(denies("rm *", "RM.EXE -rf build"));
        assert!(denies("curl *", "/usr/bin/curl https://example.com"));
        assert!(!allows("rm *", "/bin/rm build"));
        // Neither kind of rule sees through `sh -c` or `git -C`.
        assert!(!denies("rm *", "bash -c 'rm -rf build/'"));
        assert!(!denies("git push *", "git -C . push origin main"));
    }

    #[test]
    fn redirections_are_removed_from_the_command_and_listed() {
        let analysis = analyse("npm test > out.txt 2>&1");
        assert_eq!(analysis.parts[0].text, "npm test");
        assert_eq!(
            analysis.redirects,
            [Redirect {
                kind: RedirectKind::Output,
                target: "out.txt".into(),
                uncertain: false
            }]
        );
        assert!(allows("npm test", "npm test > out.txt"));
        assert!(allows("npm test", "npm test 2>&1"));
        assert!(allows("npm test", "npm test>out.txt"));
    }

    #[test]
    fn every_redirect_form_is_found() {
        let cases: &[(&str, RedirectKind, &str)] = &[
            ("a > f", RedirectKind::Output, "f"),
            ("a >> f", RedirectKind::Output, "f"),
            ("a 2> f", RedirectKind::Output, "f"),
            ("a 2>> f", RedirectKind::Output, "f"),
            ("a &> f", RedirectKind::Output, "f"),
            ("a &>> f", RedirectKind::Output, "f"),
            ("a >| f", RedirectKind::Output, "f"),
            ("a >& f", RedirectKind::Output, "f"),
            ("a > 'my file'", RedirectKind::Output, "my file"),
            ("a < f", RedirectKind::Input, "f"),
            ("a 0< f", RedirectKind::Input, "f"),
        ];
        for (line, kind, target) in cases {
            let analysis = analyse(line);
            assert!(analysis.parseable, "{line}");
            assert_eq!(analysis.parts[0].text, "a", "{line}");
            assert_eq!(analysis.redirects.len(), 1, "{line}");
            assert_eq!(analysis.redirects[0].kind, *kind, "{line}");
            assert_eq!(analysis.redirects[0].target, *target, "{line}");
        }
    }

    #[test]
    fn redirects_that_name_no_file_are_not_listed() {
        for line in [
            "a > /dev/null",
            "a 2>&1",
            "a >&2",
            "a 2>/dev/null",
            "a <&3",
            "a <<< 'text'",
            "a >&-",
        ] {
            assert!(analyse(line).redirects.is_empty(), "{line}");
        }
    }

    #[test]
    fn uncertain_targets_are_flagged() {
        for line in [
            "a > ~/x",
            "a > *.log",
            "a > $OUT",
            "a > $(pwd)/x",
            "a < ~/in",
        ] {
            let analysis = analyse(line);
            assert!(
                analysis.redirects.iter().any(|r| r.uncertain),
                "{line}: {:?}",
                analysis.redirects
            );
        }
        assert!(!analyse("a > out.txt").redirects[0].uncertain);
    }

    #[test]
    fn tee_destinations_are_output_targets() {
        let analysis = analyse("make | tee build.log");
        assert_eq!(analysis.redirects.len(), 1);
        assert_eq!(analysis.redirects[0].target, "build.log");
        assert_eq!(analysis.redirects[0].kind, RedirectKind::Output);
        let analysis = analyse("make | tee -a one two");
        assert_eq!(
            analysis
                .redirects
                .iter()
                .map(|r| r.target.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert!(analyse("echo hi | tee").redirects.is_empty());
        assert!(analyse("timeout 5 tee ~/x").redirects[0].uncertain);
    }

    #[test]
    fn here_documents_are_skipped_and_their_substitutions_read() {
        let analysis = analyse("cat <<EOF\nline one\nrm -rf /\nEOF\nnpm test");
        let texts: Vec<_> = analysis.parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["cat", "npm test"]);
        assert!(analysis.parseable);
        assert!(analysis.redirects.is_empty());

        let expanding = analyse("cat <<EOF\nhello $(git clean -f)\nEOF\n");
        assert!(denies(
            "git clean *",
            "cat <<EOF\nhello $(git clean -f)\nEOF\n"
        ));
        assert!(expanding.parseable);

        // A quoted delimiter does not expand.
        let quoted = analyse("cat <<'EOF'\nhello $(git clean -f)\nEOF\n");
        assert_eq!(quoted.parts.len(), 1);

        let tabs = analyse("cat <<-EOF\n\tbody\n\tEOF\nls");
        assert_eq!(tabs.parts.len(), 2);

        // A document that never ends is not fully read.
        assert!(!analyse("cat <<EOF\nbody\n").parseable);
    }

    #[test]
    fn quotes_hide_separators_and_comments_are_ignored() {
        let analysis = analyse("echo 'a && b' \"c ; d\" # && rm -rf /");
        assert_eq!(analysis.parts.len(), 1);
        assert!(analysis.parseable);
        assert!(!denies("rm *", "echo 'a ; rm x'"));
        assert!(denies("rm *", "echo 'a' ; rm x"));
    }

    #[test]
    fn arithmetic_is_not_a_command() {
        let analysis = analyse("echo $((1 + 2)) && ls");
        assert_eq!(analysis.parts.len(), 2);
        assert!(analysis.parseable);
        assert!(denies("git clean *", "echo $(( $(git clean -f) + 1 ))"));
    }
}
